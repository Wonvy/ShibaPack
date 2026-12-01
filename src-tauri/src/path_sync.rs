//! 路径自动同步服务：监听开启了自动同步的本地路径变化并防抖推送，同时定时检查共享仓库是否有其他电脑的新备份并拉取。

use serde::Serialize;
use shibapack_core::{
    faillog,
    paths::{self, PathWatcher, SyncBaselineStore, SyncOutcome},
    Result, SavedPath,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::Ordering,
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

const DEBOUNCE: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_secs(15);
const SUPPRESS_AFTER_WRITE: Duration = Duration::from_secs(5);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathSyncEvent {
    pub id: String,
    pub kind: String,
    pub message: Option<String>,
    pub device: Option<String>,
    pub repo_revision: u32,
}

pub struct InFlightGuard {
    id: String,
    set: Arc<Mutex<HashSet<String>>>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.set.lock() {
            guard.remove(&self.id);
        }
    }
}

pub struct PathSyncManager {
    baseline_file: PathBuf,
    baseline_lock: Mutex<()>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    suppress_until: Mutex<HashMap<String, Instant>>,
    dirty: Arc<Mutex<HashMap<String, Instant>>>,
    watcher: Mutex<Option<PathWatcher>>,
    notified_conflicts: Mutex<HashMap<String, String>>,
    wake: Arc<(Mutex<bool>, Condvar)>,
}

impl PathSyncManager {
    pub fn new(baseline_file: PathBuf) -> Self {
        Self {
            baseline_file,
            baseline_lock: Mutex::new(()),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            suppress_until: Mutex::new(HashMap::new()),
            dirty: Arc::new(Mutex::new(HashMap::new())),
            watcher: Mutex::new(None),
            notified_conflicts: Mutex::new(HashMap::new()),
            wake: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn with_baselines<T>(&self, run: impl FnOnce(&mut SyncBaselineStore) -> Result<T>) -> Result<T> {
        let _guard = self.baseline_lock.lock().map_err(|_| shibapack_core::Error::Code("internal"))?;
        let mut store = SyncBaselineStore::load(&self.baseline_file);
        let result = run(&mut store)?;
        store.save_if_dirty()?;
        Ok(result)
    }

    pub fn try_enter(&self, id: &str) -> Option<InFlightGuard> {
        let mut guard = self.in_flight.lock().ok()?;
        if guard.contains(id) {
            return None;
        }
        guard.insert(id.to_string());
        Some(InFlightGuard { id: id.to_string(), set: Arc::clone(&self.in_flight) })
    }

    pub fn suppress(&self, id: &str, duration: Duration) {
        if let Ok(mut guard) = self.suppress_until.lock() {
            guard.insert(id.to_string(), Instant::now() + duration);
        }
        if let Ok(mut dirty) = self.dirty.lock() {
            dirty.remove(id);
        }
    }

    fn is_suppressed(&self, id: &str) -> bool {
        let Ok(mut guard) = self.suppress_until.lock() else { return false };
        match guard.get(id).copied() {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                guard.remove(id);
                false
            }
            None => false,
        }
    }

    pub fn clear_conflict_notice(&self, id: &str) {
        if let Ok(mut guard) = self.notified_conflicts.lock() {
            guard.remove(id);
        }
    }

    pub fn trigger_check(&self) {
        let (lock, cvar) = &*self.wake;
        if let Ok(mut flag) = lock.lock() {
            *flag = true;
            cvar.notify_all();
        }
    }

    pub fn reload_watchers(&self, app: &AppHandle) {
        let state = app.state::<crate::AppState>();
        let items: Vec<SavedPath> = {
            let Ok(guard) = state.repo.lock() else { return };
            guard.as_ref().map(|r| r.lib.paths.clone()).unwrap_or_default()
        };
        let dirty = Arc::clone(&self.dirty);
        let manager = Arc::clone(&state.path_sync);
        let new_watcher = PathWatcher::start(&items, move |ids| {
            let now = Instant::now();
            if let Ok(mut map) = dirty.lock() {
                for id in ids {
                    if !manager.is_suppressed(&id) {
                        map.insert(id, now);
                    }
                }
            }
        });
        if let Ok(mut slot) = self.watcher.lock() {
            *slot = new_watcher;
        }
    }

    pub fn start(app: AppHandle) {
        let _ = std::thread::Builder::new().name("shibapack-path-sync".into()).spawn(move || {
            let mut last_poll = Instant::now() - POLL_INTERVAL;
            loop {
                let state = app.state::<crate::AppState>();
                let manager = Arc::clone(&state.path_sync);
                let woken = {
                    let (lock, cvar) = &*manager.wake;
                    let Ok(guard) = lock.lock() else {
                        std::thread::sleep(Duration::from_secs(1));
                        continue;
                    };
                    let (mut guard, _) = cvar.wait_timeout(guard, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner());
                    let flag = *guard;
                    *guard = false;
                    flag
                };

                if state.selftest.is_some() {
                    continue;
                }

                // 1) 处理本地防抖已到期的改动
                let due_ids: Vec<String> = {
                    let now = Instant::now();
                    let Ok(mut dirty) = manager.dirty.lock() else { continue };
                    let ready: Vec<String> = dirty
                        .iter()
                        .filter(|(id, at)| now.duration_since(**at) >= DEBOUNCE && !manager.is_suppressed(id))
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in &ready {
                        dirty.remove(id);
                    }
                    ready
                };
                for id in due_ids {
                    run_auto_sync_for(&app, &id);
                }

                // 2) 周期性或在主动唤醒时，从仓库比对所有开启自动同步的路径
                if woken || last_poll.elapsed() >= POLL_INTERVAL {
                    last_poll = Instant::now();
                    let auto_ids: Vec<String> = {
                        let Ok(mut guard) = state.repo.lock() else { continue };
                        let Some(repo) = guard.as_mut() else { continue };
                        let _ = repo.reload_if_changed();
                        repo.lib.paths.iter().filter(|p| p.auto_sync).map(|p| p.id.clone()).collect()
                    };
                    for id in auto_ids {
                        run_auto_sync_for(&app, &id);
                    }
                }
            }
        });
    }
}

fn run_auto_sync_for(app: &AppHandle, id: &str) {
    let state = app.state::<crate::AppState>();
    let manager = Arc::clone(&state.path_sync);
    let Some(_flight) = manager.try_enter(id) else { return };
    if manager.is_suppressed(id) {
        return;
    }

    let snapshot = {
        let Ok(guard) = state.repo.lock() else { return };
        let Some(repo) = guard.as_ref() else { return };
        let rev = state.repo_revision.load(Ordering::SeqCst);
        let Some(item) = repo.lib.paths.iter().find(|p| p.id == id && p.auto_sync).cloned() else { return };
        let dir = paths::backups_root(repo).join(&item.id);
        (item, dir, repo.root().to_path_buf(), rev)
    };
    let (item, dir, root, repo_revision) = snapshot;

    let outcome = manager.with_baselines(|baselines| paths::sync_one(&item, &dir, &root, baselines, true));
    match outcome {
        Ok(SyncOutcome::AlreadySynced | SyncOutcome::Skipped) => {
            manager.clear_conflict_notice(id);
        }
        Ok(SyncOutcome::Pushed { backup }) => {
            manager.clear_conflict_notice(id);
            let _ = app.emit(
                "paths://sync",
                PathSyncEvent {
                    id: id.to_string(),
                    kind: "pushed".into(),
                    message: None,
                    device: (!backup.device.is_empty()).then_some(backup.device),
                    repo_revision,
                },
            );
        }
        Ok(SyncOutcome::Pulled { backup, .. }) => {
            manager.suppress(id, SUPPRESS_AFTER_WRITE);
            manager.clear_conflict_notice(id);
            manager.reload_watchers(app);
            let _ = app.emit(
                "paths://sync",
                PathSyncEvent {
                    id: id.to_string(),
                    kind: "pulled".into(),
                    message: None,
                    device: (!backup.device.is_empty()).then_some(backup.device),
                    repo_revision,
                },
            );
        }
        Ok(SyncOutcome::Merged { .. }) => {
            manager.suppress(id, SUPPRESS_AFTER_WRITE);
            manager.clear_conflict_notice(id);
        }
        Ok(SyncOutcome::Conflict { diff, remote_device, remote_at, .. }) => {
            let sig = format!("{}|{:?}|{:?}", remote_at.as_deref().unwrap_or(""), diff.conflicts, diff.samples);
            let should_notify = manager
                .notified_conflicts
                .lock()
                .map(|mut map| {
                    if map.get(id).is_some_and(|prev| prev == &sig) {
                        false
                    } else {
                        map.insert(id.to_string(), sig);
                        true
                    }
                })
                .unwrap_or(false);
            if should_notify {
                let _ = app.emit(
                    "paths://sync",
                    PathSyncEvent {
                        id: id.to_string(),
                        kind: "conflict".into(),
                        message: None,
                        device: remote_device,
                        repo_revision,
                    },
                );
            }
        }
        Err(err) => {
            let msg = err.to_string();
            faillog::append(&state.log_dir, "paths", &msg, &item.path);
            let _ = app.emit(
                "paths://sync",
                PathSyncEvent {
                    id: id.to_string(),
                    kind: "error".into(),
                    message: Some(msg),
                    device: None,
                    repo_revision,
                },
            );
        }
    }
}
