//! 收藏的路径：软件的配置文件常放在别处（`~/Library/Application Support`、`%APPDATA%`），
//! 收藏起来写上备注，随时备份进仓库，需要时恢复回去。
//!
//! 路径存成可移植的写法：家目录写成 `~`，Windows 上的常见位置写成 `%APPDATA%` 这样的环境变量。
//! 手动输入时可以直接写 `~`、`%NAME%`、`$NAME`、`${NAME}`，用的时候才展开。
//!
//! 备份放在 `.shibapack/paths/<id>/<时间>/`：`content/` 里是原样复制的文件或文件夹，`backup.json` 记着这次备份的情况。

use crate::{model::SavedPath, store::Repo, Error, Result};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const BACKUP_INFO: &str = "backup.json";
const CONTENT_DIR: &str = "content";
const MANIFEST_FILE: &str = "manifest.json";
/// 复制不了的文件最多记这么多个名字，再多只记个数。
const SKIPPED_NAMES: usize = 50;
/// 自动同步备份最多保留多少份（手动备份永不自动删除）。
const MAX_AUTO_BACKUPS: usize = 20;
const DIFF_SAMPLES: usize = 20;
const CONFLICT_SAMPLES: usize = 50;

/// 当前设备名称（用于标明是谁做的备份）。
pub fn device_name() -> String {
    sysinfo::System::host_name()
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown".to_string())
}

/// 一次备份。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathBackup {
    /// 文件夹名（时间），删除、恢复时用它指明是哪一份。
    #[serde(default)]
    pub name: String,
    pub created_at: String,
    /// 备份时展开后的完整路径。
    pub source: String,
    pub size: u64,
    pub files: u64,
    /// 复制不了的文件（没有权限、被占用），相对备份的那个文件夹。
    #[serde(default)]
    pub skipped: Vec<String>,
    #[serde(default)]
    pub skipped_count: u64,
    /// 恢复之前自动做的备份。
    #[serde(default)]
    pub before_restore: bool,
    /// 这份备份来自哪台电脑。
    #[serde(default)]
    pub device: String,
    /// 备份内容的 SHA-256 树指纹。
    #[serde(default)]
    pub fingerprint: String,
    /// 是否由自动同步创建。
    #[serde(default)]
    pub auto: bool,
}

/// 单个文件的摘要（用于三向对比与精确冲突检测）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDigest {
    pub size: u64,
    pub sha256: String,
}

/// 本机记住的上一次已同步基线（按“仓库路径|路径ID”存在本机配置目录下，不随仓库共享）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSyncBaseline {
    pub backup_name: String,
    pub fingerprint: String,
    pub synced_at: String,
    #[serde(default)]
    pub files: BTreeMap<String, FileDigest>,
}

/// 当前运行系统的标准名：`windows` / `macos` / `linux`。
pub fn current_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn looks_windows_only(text: &str) -> bool {
    let t = text.trim();
    if t.starts_with("\\\\") {
        return true;
    }
    let bytes = t.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/') {
        return true;
    }
    let upper = t.to_ascii_uppercase();
    [
        "%APPDATA%",
        "%LOCALAPPDATA%",
        "%PROGRAMDATA%",
        "%USERPROFILE%",
        "%PROGRAMFILES%",
        "%PROGRAMFILES(X86)%",
        "%SYSTEMROOT%",
    ]
    .iter()
    .any(|var| upper.contains(var))
}

fn looks_unix_only(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with('/') && !t.starts_with("//"))
        || t.eq_ignore_ascii_case("~/library")
        || t.to_ascii_lowercase().starts_with("~/library/")
}

/// 按系统解析这条收藏在 `os` 上应当使用的路径；仅限其他系统的条目返回 `None`。
pub fn effective_path_for<'a>(item: &'a SavedPath, os: &str) -> Option<&'a str> {
    if let Some(p) = item.platform_paths.get(os) {
        return Some(p);
    }
    if !item.platform_paths.is_empty() {
        return None;
    }
    let raw = item.path.trim();
    if raw.is_empty() {
        return None;
    }
    if os != "windows" && looks_windows_only(raw) {
        return None;
    }
    if os == "windows" && looks_unix_only(raw) {
        return None;
    }
    Some(raw)
}

pub fn effective_path(item: &SavedPath) -> Option<&str> {
    effective_path_for(item, current_os())
}

fn is_os_junk(name: &std::ffi::OsStr) -> bool {
    let s = name.to_string_lossy();
    let lower = s.to_ascii_lowercase();
    matches!(lower.as_str(), ".ds_store" | "thumbs.db" | "desktop.ini" | "ehthumbs.db" | "icon\r") || lower.starts_with("._")
}

/// 路径的同步状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncStatus {
    Synced,
    LocalChanged,
    RemoteNewer,
    Conflict,
    NeverBackedUp,
    Missing,
    UnsupportedOs,
}

/// 与基线或远端的差异摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncDiff {
    pub added: usize,
    pub modified: usize,
    pub deleted: usize,
    #[serde(default)]
    pub samples: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<String>,
}

/// 冲突解决策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictStrategy {
    UseLocal,
    UseRemote,
    Merge,
}

/// 一次同步操作的结果。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SyncOutcome {
    AlreadySynced,
    Pushed {
        backup: PathBackup,
    },
    Pulled {
        backup: PathBackup,
        #[serde(rename = "beforeRestore")]
        before_restore: Option<PathBackup>,
    },
    Merged {
        backup: PathBackup,
        #[serde(rename = "beforeRestore")]
        before_restore: Option<PathBackup>,
        #[serde(rename = "conflictCopies")]
        conflict_copies: Vec<String>,
    },
    Conflict {
        diff: SyncDiff,
        #[serde(rename = "initialMismatch")]
        initial_mismatch: bool,
        #[serde(rename = "remoteDevice")]
        remote_device: Option<String>,
        #[serde(rename = "remoteAt")]
        remote_at: Option<String>,
    },
    Skipped,
}

/// 一条收藏在这台电脑上的情况。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathState {
    /// 展开后的完整路径；有不认识的环境变量或未配置当前系统路径时是空的。
    pub full: String,
    pub exists: bool,
    pub is_dir: bool,
    /// 展开不了的原因，比如 `path_unknown_var: XDG_CONFIG_HOME`。
    pub error: Option<String>,
    pub backups: usize,
    pub last_backup: Option<String>,
    pub backup_size: u64,
    /// 这个路径能写成的几种样子（见 `forms`），在详情栏里切换。展开不了时是空的。
    pub forms: Vec<String>,
    pub sync_status: SyncStatus,
    pub latest_backup_name: Option<String>,
    pub latest_backup_device: Option<String>,
    pub latest_backup_at: Option<String>,
    pub last_synced_at: Option<String>,
    pub diff: SyncDiff,
    pub initial_mismatch: bool,
    /// 当前系统生效的写法（考虑了 `platform_paths`）；未配置当前系统时为 `None`。
    pub active_path: Option<String>,
    pub current_os: String,
}

/// 本机同步基线存储（存在本机配置目录下）。
#[derive(Debug, Clone)]
pub struct SyncBaselineStore {
    path: PathBuf,
    entries: BTreeMap<String, LocalSyncBaseline>,
    dirty: bool,
}

impl SyncBaselineStore {
    pub fn load(path: &Path) -> Self {
        let entries = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, LocalSyncBaseline>>(&bytes).ok())
            .unwrap_or_default();
        Self { path: path.to_path_buf(), entries, dirty: false }
    }

    pub fn save(&mut self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(&self.entries)?;
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &self.path)?;
        self.dirty = false;
        Ok(())
    }

    pub fn save_if_dirty(&mut self) -> Result<()> {
        if self.dirty {
            self.save()?;
        }
        Ok(())
    }

    pub fn get(&self, repo_root: &Path, id: &str) -> Option<&LocalSyncBaseline> {
        self.entries.get(&baseline_key(repo_root, id))
    }

    pub fn set(&mut self, repo_root: &Path, id: &str, baseline: LocalSyncBaseline) {
        self.entries.insert(baseline_key(repo_root, id), baseline);
        self.dirty = true;
    }

    pub fn remove(&mut self, repo_root: &Path, id: &str) {
        if self.entries.remove(&baseline_key(repo_root, id)).is_some() {
            self.dirty = true;
        }
    }
}

fn baseline_key(repo_root: &Path, path_id: &str) -> String {
    let cleaned = crate::store::clean_path(repo_root);
    let mut text = cleaned.to_string_lossy().trim_end_matches(['/', '\\']).to_string();
    if cfg!(windows) {
        text.make_ascii_lowercase();
    }
    format!("{text}|{path_id}")
}

// ── 路径的写法 ───────────────────────────────────────────────

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|h| !h.is_empty()).map(PathBuf::from)
}

fn env(name: &str) -> Option<String> {
    if name.eq_ignore_ascii_case("HOME") {
        return home().map(|h| h.to_string_lossy().to_string());
    }
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// 展开 `~`、`%NAME%`、`$NAME`、`${NAME}`。不认识的变量报 `path_unknown_var: NAME`；展开后不是绝对路径报 `path_not_absolute`。
pub fn expand(text: &str) -> Result<PathBuf> {
    expand_with(text, &env)
}

fn expand_with(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<PathBuf> {
    let text = text.trim().trim_matches('"');
    // 界面按 `代码: 补充` 翻译
    let unknown = |name: &str| Error::Io(std::io::Error::other(format!("path_unknown_var: {name}")));
    let mut out = String::new();
    let mut rest = text;
    if rest == "~" || rest.starts_with("~/") || rest.starts_with("~\\") {
        out.push_str(&lookup("HOME").ok_or_else(|| unknown("HOME"))?);
        rest = &rest[1..];
    }
    while let Some(at) = rest.find(['%', '$']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let (name, used) = if let Some(body) = tail.strip_prefix('%') {
            match body.find('%') {
                Some(end) if end > 0 && body[..end].chars().all(is_var_char) => (&body[..end], end + 2),
                _ => ("", 0),
            }
        } else if let Some(body) = tail.strip_prefix("${") {
            match body.find('}') {
                Some(end) if end > 0 => (&body[..end], end + 3),
                _ => ("", 0),
            }
        } else {
            let end = tail[1..].find(|c: char| !is_var_char(c)).unwrap_or(tail.len() - 1);
            (&tail[1..1 + end], end + 1)
        };
        if name.is_empty() {
            // 不是变量，比如文件名里的 `%` 或 `$`
            out.push_str(&tail[..1]);
            rest = &tail[1..];
            continue;
        }
        out.push_str(&lookup(name).ok_or_else(|| unknown(name))?);
        rest = &tail[used..];
    }
    out.push_str(rest);
    let path = PathBuf::from(&out);
    if !path.is_absolute() {
        return Err(Error::Code("path_not_absolute"));
    }
    Ok(crate::store::clean_path(&path))
}

fn is_var_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '(' || c == ')'
}

/// 把一个绝对路径换成可移植的写法：Windows 上用最贴近的环境变量（`%APPDATA%` 等），其余系统把家目录换成 `~`。
/// 已经带着变量（手动输入的）就原样留着。
pub fn portable(text: &str) -> String {
    let text = text.trim().trim_matches('"');
    if has_vars(text) {
        return text.to_string();
    }
    forms_with(text, cfg!(windows), &env).remove(0)
}

fn has_vars(text: &str) -> bool {
    text.starts_with('~') || text.contains('%') || text.contains('$')
}

/// 一个路径能写成的几种样子，最推荐的在前：用最贴近的变量、用范围大一点的变量……最后是完整路径。
/// 比如 `%LOCALAPPDATA%\x`、`%USERPROFILE%\AppData\Local\x`、`C:\Users\demo\AppData\Local\x`。
pub fn forms(full: &Path) -> Vec<String> {
    forms_with(&full.to_string_lossy(), cfg!(windows), &env)
}

fn forms_with(text: &str, windows: bool, lookup: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let names: &[&str] = if windows {
        &["LOCALAPPDATA", "APPDATA", "PROGRAMDATA", "USERPROFILE", "ProgramFiles(x86)", "ProgramFiles", "SystemRoot"]
    } else {
        &["HOME"]
    };
    let sep = if windows { '\\' } else { '/' };
    let mut found: Vec<(usize, String)> = Vec::new();
    for name in names {
        let Some(value) = lookup(name) else { continue };
        let value = value.trim_end_matches(['/', '\\']);
        if value.is_empty() || value.len() > text.len() || !text.is_char_boundary(value.len()) {
            continue;
        }
        let head = &text[..value.len()];
        let same = if windows { head.eq_ignore_ascii_case(value) } else { head == value };
        let boundary = text[value.len()..].is_empty() || text[value.len()..].starts_with(['/', '\\']);
        if !same || !boundary {
            continue;
        }
        let var = if windows { format!("%{name}%") } else { "~".to_string() };
        let tail = text[value.len()..].trim_start_matches(['/', '\\']);
        let form = if tail.is_empty() { var } else { format!("{var}{sep}{tail}") };
        if !found.iter().any(|(_, f)| *f == form) {
            found.push((value.len(), form));
        }
    }
    // 变量对应的文件夹越深越贴近，排在前面
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let mut list: Vec<String> = found.into_iter().map(|(_, form)| form).collect();
    list.push(text.to_string());
    list
}

/// 两个展开后的路径是不是同一个（Windows 上不分大小写）。
fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

// ── 收藏 ─────────────────────────────────────────────────────

/// 收藏一批路径（拖进来的、选的、手动输入的）。已经收藏过的跳过。返回新加的 id。
/// `convert` 时把绝对路径换成变量的写法（见 `portable`）；不换时原样记下。
pub fn add(repo: &mut Repo, inputs: &[String], convert: bool) -> Result<Vec<String>> {
    let mut added = Vec::new();
    for input in inputs {
        let text = if convert { portable(input) } else { input.trim().trim_matches('"').to_string() };
        if text.is_empty() {
            continue;
        }
        let full = expand(&text)?;
        let known = repo.lib.paths.iter().any(|p| {
            effective_path(p)
                .and_then(|ep| expand(ep).ok())
                .is_some_and(|other| same_path(&other, &full))
        });
        if known {
            continue;
        }
        let mut platform_paths = crate::model::PlatformPaths::default();
        if current_os() == "windows" && looks_windows_only(&text) {
            platform_paths.windows = Some(text.clone());
        } else if current_os() == "macos" && looks_unix_only(&text) {
            platform_paths.macos = Some(text.clone());
        }
        let id = crate::new_id();
        repo.lib.paths.push(SavedPath {
            id: id.clone(),
            path: text,
            note: String::new(),
            is_dir: full.is_dir(),
            added_at: crate::now(),
            auto_sync: false,
            platform_paths,
        });
        added.push(id);
    }
    if !added.is_empty() {
        repo.save()?;
    }
    Ok(added)
}

/// 改路径、备注、自动同步开关，或按系统设置对应路径。路径改了时重新看一下是不是文件夹。
/// `convert` 时把绝对路径换成变量的写法；不换时照写（切换写法时用，见 `forms`）。
pub fn edit(
    repo: &mut Repo,
    id: &str,
    path: Option<&str>,
    note: Option<&str>,
    convert: bool,
    auto_sync: Option<bool>,
    platform_os: Option<&str>,
) -> Result<()> {
    let item = repo.lib.paths.iter_mut().find(|p| p.id == id).ok_or(Error::Code("not_found"))?;
    if let Some(os) = platform_os {
        if let Some(raw) = path {
            let trimmed = raw.trim().trim_matches('"');
            if trimmed.is_empty() {
                item.platform_paths.set(os, None);
            } else {
                // 兼容旧版只填了单一 `path` 的条目：补全另一个系统时先把原有路径留给原系统，防止旧系统突然变成“未配本系统”。
                if item.platform_paths.is_empty() && !item.path.trim().is_empty() {
                    if looks_windows_only(&item.path) && os != "windows" {
                        item.platform_paths.windows = Some(item.path.clone());
                    } else if looks_unix_only(&item.path) && os != "macos" {
                        item.platform_paths.macos = Some(item.path.clone());
                    } else if os != current_os() {
                        item.platform_paths.set(current_os(), Some(item.path.clone()));
                    }
                }
                let text = if os == current_os() {
                    let converted = if convert { portable(trimmed) } else { trimmed.to_string() };
                    let full = expand(&converted)?;
                    if full.exists() {
                        item.is_dir = full.is_dir();
                    }
                    converted
                } else {
                    trimmed.to_string()
                };
                item.platform_paths.set(os, Some(text.clone()));
                if item.path.trim().is_empty() || os == current_os() && item.platform_paths.get(current_os()).as_deref() == Some(text.as_str()) && item.path == trimmed {
                    item.path = text;
                }
            }
        }
    } else if let Some(path) = path {
        let text = if convert { portable(path) } else { path.trim().trim_matches('"').to_string() };
        let full = expand(&text)?;
        item.path = text.clone();
        if item.platform_paths.get(current_os()).is_some() {
            item.platform_paths.set(current_os(), Some(text));
        }
        if full.exists() {
            item.is_dir = full.is_dir();
        }
    }
    if let Some(note) = note {
        item.note = note.trim().to_string();
    }
    if let Some(on) = auto_sync {
        item.auto_sync = on;
    }
    repo.save()
}

/// 取消收藏。`delete_backups` 时连同它的备份一起删掉（送进系统回收站）。
pub fn remove(repo: &mut Repo, ids: &[String], delete_backups: bool) -> Result<()> {
    let root = backups_root(repo);
    repo.lib.paths.retain(|p| !ids.contains(&p.id));
    repo.save_with_backup()?;
    if delete_backups {
        for id in ids {
            let dir = root.join(id_dir(id)?);
            if dir.exists() {
                let _ = trash::delete(&dir);
            }
        }
    }
    Ok(())
}

pub fn backups_root(repo: &Repo) -> PathBuf {
    repo.data_dir().join("paths")
}

/// id、备份名只能是一层普通的名字，不能借它跑出备份文件夹。
fn id_dir(name: &str) -> Result<&str> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']) {
        return Err(Error::Code("not_found"));
    }
    Ok(name)
}

// ── 清单与指纹 ───────────────────────────────────────────────

fn hash_file(path: &Path) -> Result<FileDigest> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    Ok(FileDigest { size, sha256: hex::encode(hasher.finalize()) })
}

fn collect_tree_manifest(root: &Path, rel: &Path, out: &mut BTreeMap<String, FileDigest>) -> Result<()> {
    let Ok(entries) = fs::read_dir(root) else { return Ok(()) };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        if is_os_junk(&file_name) {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        let child = entry.path();
        let next_rel = rel.join(file_name);
        if kind.is_dir() {
            collect_tree_manifest(&child, &next_rel, out)?;
        } else if let Ok(digest) = hash_file(&child) {
            let key = next_rel.to_string_lossy().replace('\\', "/");
            out.insert(key, digest);
        }
    }
    Ok(())
}

fn fingerprint_of(manifest: &BTreeMap<String, FileDigest>) -> String {
    let mut hasher = Sha256::new();
    for (rel, digest) in manifest {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(digest.size.to_string().as_bytes());
        hasher.update(b"\0");
        hasher.update(digest.sha256.as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

/// 扫描文件或文件夹，生成归一化文件清单和树指纹。
pub fn scan_manifest(path: &Path) -> Result<(BTreeMap<String, FileDigest>, String)> {
    let meta = fs::symlink_metadata(path)?;
    let mut map = BTreeMap::new();
    if meta.is_dir() {
        collect_tree_manifest(path, Path::new(""), &mut map)?;
    } else if !meta.file_type().is_symlink() {
        map.insert(".".to_string(), hash_file(path)?);
    }
    let fp = fingerprint_of(&map);
    Ok((map, fp))
}

fn backup_stored_root(backup_dir: &Path) -> Result<PathBuf> {
    let content = backup_dir.join(CONTENT_DIR);
    fs::read_dir(&content)
        .map_err(|_| Error::Code("not_found"))?
        .flatten()
        .next()
        .map(|e| e.path())
        .ok_or(Error::Code("not_found"))
}

/// 读取备份里的 `manifest.json`；旧版本建的备份没有它时现场扫一遍并补写缓存。
pub fn load_or_build_manifest(backup_dir: &Path) -> Result<(BTreeMap<String, FileDigest>, String)> {
    let manifest_path = backup_dir.join(MANIFEST_FILE);
    if let Ok(bytes) = fs::read(&manifest_path) {
        if let Ok(map) = serde_json::from_slice::<BTreeMap<String, FileDigest>>(&bytes) {
            let fp = fingerprint_of(&map);
            return Ok((map, fp));
        }
    }
    let stored = backup_stored_root(backup_dir)?;
    let (map, fp) = scan_manifest(&stored)?;
    if let Ok(bytes) = serde_json::to_vec(&map) {
        let _ = fs::write(&manifest_path, bytes);
    }
    let info_path = backup_dir.join(BACKUP_INFO);
    if let Ok(bytes) = fs::read(&info_path) {
        if let Ok(mut info) = serde_json::from_slice::<PathBackup>(&bytes) {
            if info.fingerprint.is_empty() {
                info.fingerprint = fp.clone();
                if let Ok(out) = serde_json::to_vec_pretty(&info) {
                    let _ = fs::write(&info_path, out);
                }
            }
        }
    }
    Ok((map, fp))
}

/// 一条收藏的所有备份，最新的在前。
pub fn list_backups(dir: &Path) -> Vec<PathBackup> {
    let mut list: Vec<PathBackup> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let text = fs::read(entry.path().join(BACKUP_INFO)).ok()?;
            let mut info: PathBackup = serde_json::from_slice(&text).ok()?;
            info.name = name;
            Some(info)
        })
        .collect();
    list.sort_by(|a, b| b.name.cmp(&a.name));
    list
}

/// 同步用的最新常规备份（必须跳过 `before_restore` 保护备份，免得恢复操作反过来变成“最新版本”）。
pub fn latest_sync_backup(dir: &Path) -> Option<PathBackup> {
    list_backups(dir).into_iter().find(|b| !b.before_restore)
}

// ── 差异与三向评估 ───────────────────────────────────────────

fn diff_maps(from: &BTreeMap<String, FileDigest>, to: &BTreeMap<String, FileDigest>) -> SyncDiff {
    let mut diff = SyncDiff::default();
    for (rel, digest) in to {
        match from.get(rel) {
            None => {
                diff.added += 1;
                if diff.samples.len() < DIFF_SAMPLES {
                    diff.samples.push(rel.clone());
                }
            }
            Some(prev) if prev != digest => {
                diff.modified += 1;
                if diff.samples.len() < DIFF_SAMPLES {
                    diff.samples.push(rel.clone());
                }
            }
            Some(_) => {}
        }
    }
    for rel in from.keys() {
        if !to.contains_key(rel) {
            diff.deleted += 1;
            if diff.samples.len() < DIFF_SAMPLES {
                diff.samples.push(rel.clone());
            }
        }
    }
    diff
}

fn diff_conflict(
    base: Option<&BTreeMap<String, FileDigest>>,
    local: &BTreeMap<String, FileDigest>,
    remote: &BTreeMap<String, FileDigest>,
) -> SyncDiff {
    let mut diff = SyncDiff::default();
    let mut keys: BTreeSet<&String> = BTreeSet::new();
    if let Some(b) = base {
        keys.extend(b.keys());
    }
    keys.extend(local.keys());
    keys.extend(remote.keys());

    for rel in keys {
        let in_l = local.get(rel);
        let in_r = remote.get(rel);
        if in_l == in_r {
            continue;
        }
        match base {
            None => {
                diff.modified += 1;
                if diff.conflicts.len() < CONFLICT_SAMPLES {
                    diff.conflicts.push(rel.clone());
                }
                if diff.samples.len() < DIFF_SAMPLES {
                    diff.samples.push(rel.clone());
                }
            }
            Some(b) => {
                let in_b = b.get(rel);
                if in_l == in_b {
                    // 仅远端改动
                    match (in_b, in_r) {
                        (None, Some(_)) => diff.added += 1,
                        (Some(_), None) => diff.deleted += 1,
                        _ => diff.modified += 1,
                    }
                    if diff.samples.len() < DIFF_SAMPLES {
                        diff.samples.push(rel.clone());
                    }
                } else if in_r == in_b {
                    // 仅本机改动
                    match (in_b, in_l) {
                        (None, Some(_)) => diff.added += 1,
                        (Some(_), None) => diff.deleted += 1,
                        _ => diff.modified += 1,
                    }
                    if diff.samples.len() < DIFF_SAMPLES {
                        diff.samples.push(rel.clone());
                    }
                } else {
                    // 两边都改过同一文件且内容不同
                    if in_b.is_none() {
                        diff.added += 1;
                    } else {
                        diff.modified += 1;
                    }
                    if diff.conflicts.len() < CONFLICT_SAMPLES {
                        diff.conflicts.push(rel.clone());
                    }
                    if diff.samples.len() < DIFF_SAMPLES {
                        diff.samples.push(rel.clone());
                    }
                }
            }
        }
    }
    diff
}

struct EvaluatedSync {
    full: String,
    exists: bool,
    is_dir: bool,
    error: Option<String>,
    forms: Vec<String>,
    backups: Vec<PathBackup>,
    head: Option<PathBackup>,
    sync_status: SyncStatus,
    diff: SyncDiff,
    initial_mismatch: bool,
    last_synced_at: Option<String>,
    active_path: Option<String>,
}

fn evaluate_sync(
    item: &SavedPath,
    backups_dir: &Path,
    repo_root: &Path,
    baselines: &mut SyncBaselineStore,
) -> EvaluatedSync {
    let backups = list_backups(backups_dir);
    let head = backups.iter().find(|b| !b.before_restore).cloned();
    let active_path = effective_path(item).map(str::to_string);
    let last_synced_at = baselines.get(repo_root, &item.id).map(|b| b.synced_at.clone());

    let Some(active) = active_path.as_deref() else {
        return EvaluatedSync {
            full: String::new(),
            exists: false,
            is_dir: item.is_dir,
            error: None,
            forms: Vec::new(),
            backups,
            head,
            sync_status: SyncStatus::UnsupportedOs,
            diff: SyncDiff::default(),
            initial_mismatch: false,
            last_synced_at,
            active_path: None,
        };
    };

    let remote_manifest = head.as_ref().and_then(|b| load_or_build_manifest(&backups_dir.join(&b.name)).ok());

    let (full, exists, is_dir, error, forms, local_manifest) = match expand(active) {
        Ok(full_path) => {
            let meta = fs::metadata(&full_path).ok();
            let exists = meta.is_some();
            let is_dir = meta.as_ref().map_or(item.is_dir, |m| m.is_dir());
            let local_manifest = if exists { scan_manifest(&full_path).ok() } else { None };
            (
                full_path.to_string_lossy().to_string(),
                exists,
                is_dir,
                None,
                forms(&full_path),
                local_manifest,
            )
        }
        Err(err) => (String::new(), false, item.is_dir, Some(err.to_string()), Vec::new(), None),
    };

    let mut initial_mismatch = false;
    let mut diff = SyncDiff::default();

    let sync_status = if error.is_some() {
        SyncStatus::Missing
    } else {
        match (&local_manifest, &remote_manifest, &head) {
            (None, None, _) => SyncStatus::Missing,
            (Some(_), None, _) => SyncStatus::NeverBackedUp,
            (None, Some((r_map, r_fp)), Some(_)) => {
                let base = baselines.get(repo_root, &item.id);
                if base.is_none_or(|b| b.fingerprint != *r_fp) {
                    diff = diff_maps(&BTreeMap::new(), r_map);
                    SyncStatus::RemoteNewer
                } else {
                    SyncStatus::Missing
                }
            }
            (Some((l_map, l_fp)), Some((r_map, r_fp)), Some(h)) => {
                if l_fp == r_fp {
                    let needs_adopt = baselines.get(repo_root, &item.id).is_none_or(|b| b.fingerprint != *r_fp || b.backup_name != h.name);
                    if needs_adopt {
                        baselines.set(
                            repo_root,
                            &item.id,
                            LocalSyncBaseline {
                                backup_name: h.name.clone(),
                                fingerprint: r_fp.clone(),
                                synced_at: crate::now(),
                                files: r_map.clone(),
                            },
                        );
                    }
                    SyncStatus::Synced
                } else if let Some(base) = baselines.get(repo_root, &item.id).cloned() {
                    if base.fingerprint == *r_fp {
                        diff = diff_maps(&base.files, l_map);
                        SyncStatus::LocalChanged
                    } else if base.fingerprint == *l_fp {
                        diff = diff_maps(l_map, r_map);
                        SyncStatus::RemoteNewer
                    } else {
                        diff = diff_conflict(Some(&base.files), l_map, r_map);
                        SyncStatus::Conflict
                    }
                } else {
                    initial_mismatch = true;
                    diff = diff_conflict(None, l_map, r_map);
                    SyncStatus::Conflict
                }
            }
            _ => SyncStatus::Missing,
        }
    };

    EvaluatedSync {
        full,
        exists,
        is_dir,
        error,
        forms,
        backups,
        head,
        sync_status,
        diff,
        initial_mismatch,
        last_synced_at,
        active_path,
    }
}

/// 每条收藏在这台电脑上的情况（含同步状态与差异摘要）。
pub fn states(
    items: &[SavedPath],
    backups_root: &Path,
    repo_root: &Path,
    baselines: &mut SyncBaselineStore,
) -> Vec<(String, PathState)> {
    let os = current_os().to_string();
    let list = items
        .iter()
        .map(|item| {
            let state = match id_dir(&item.id) {
                Ok(id) => {
                    let eval = evaluate_sync(item, &backups_root.join(id), repo_root, baselines);
                    PathState {
                        full: eval.full,
                        exists: eval.exists,
                        is_dir: eval.is_dir,
                        error: eval.error,
                        backups: eval.backups.len(),
                        last_backup: eval.backups.first().map(|b| b.created_at.clone()),
                        backup_size: eval.backups.iter().map(|b| b.size).sum(),
                        forms: eval.forms,
                        sync_status: eval.sync_status,
                        latest_backup_name: eval.head.as_ref().map(|b| b.name.clone()),
                        latest_backup_device: eval.head.as_ref().map(|b| b.device.clone()).filter(|d| !d.is_empty()),
                        latest_backup_at: eval.head.as_ref().map(|b| b.created_at.clone()),
                        last_synced_at: eval.last_synced_at,
                        diff: eval.diff,
                        initial_mismatch: eval.initial_mismatch,
                        active_path: eval.active_path,
                        current_os: os.clone(),
                    }
                }
                Err(err) => PathState {
                    full: String::new(),
                    exists: false,
                    is_dir: item.is_dir,
                    error: Some(err.to_string()),
                    backups: 0,
                    last_backup: None,
                    backup_size: 0,
                    forms: Vec::new(),
                    sync_status: SyncStatus::Missing,
                    latest_backup_name: None,
                    latest_backup_device: None,
                    latest_backup_at: None,
                    last_synced_at: None,
                    diff: SyncDiff::default(),
                    initial_mismatch: false,
                    active_path: None,
                    current_os: os.clone(),
                },
            };
            (item.id.clone(), state)
        })
        .collect();
    let _ = baselines.save_if_dirty();
    list
}

// ── 备份与恢复 ───────────────────────────────────────────────

/// 把一条收藏现在的样子复制一份到 `dir`（这条收藏的备份文件夹）。不占着仓库：复制可能要一会儿。
/// `repo_root` 用来拦住把仓库自己（或者仓库所在的文件夹）收藏进来再备份的情况。
pub fn backup(item: &SavedPath, dir: &Path, repo_root: &Path, before_restore: bool) -> Result<PathBackup> {
    backup_with_options(item, dir, repo_root, before_restore, false, device_name())
}

pub fn backup_with_options(
    item: &SavedPath,
    dir: &Path,
    repo_root: &Path,
    before_restore: bool,
    auto: bool,
    device: String,
) -> Result<PathBackup> {
    let raw = effective_path(item).ok_or(Error::Code("path_unsupported_os"))?;
    let source = expand(raw)?;
    let meta = fs::symlink_metadata(&source).map_err(|_| Error::Code("file_missing"))?;
    if repo_root.starts_with(&source) || source.starts_with(repo_root.join(crate::store::DATA_DIR)) {
        return Err(Error::Code("path_in_library"));
    }
    let name = loop {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
        if !dir.join(&stamp).exists() {
            break stamp;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    let target = dir.join(&name);
    let content = target.join(CONTENT_DIR);
    fs::create_dir_all(&content)?;
    let leaf = source.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "root".into());
    let stored_root = content.join(&leaf);
    let mut info = PathBackup {
        name: name.clone(),
        created_at: crate::now(),
        source: source.to_string_lossy().to_string(),
        size: 0,
        files: 0,
        skipped: Vec::new(),
        skipped_count: 0,
        before_restore,
        device,
        fingerprint: String::new(),
        auto,
    };
    let copied = if meta.is_dir() {
        copy_tree(&source, &stored_root, Path::new(""), &mut info);
        Ok(())
    } else {
        fs::copy(&source, &stored_root).map(|size| {
            info.size = size;
            info.files = 1;
        })
    };
    if let Err(err) = copied {
        let _ = fs::remove_dir_all(&target);
        return Err(err.into());
    }
    let (manifest, fp) = scan_manifest(&stored_root)?;
    info.fingerprint = fp;
    // 先写 manifest.json，最后再写 backup.json，保证其他设备看到备份时清单已经齐全。
    fs::write(target.join(MANIFEST_FILE), serde_json::to_vec(&manifest)?)?;
    fs::write(target.join(BACKUP_INFO), serde_json::to_vec_pretty(&info)?)?;
    if auto {
        prune_auto_backups(dir, before_restore);
    }
    Ok(info)
}

fn prune_auto_backups(dir: &Path, before_restore: bool) {
    let mut auto_list: Vec<PathBackup> = list_backups(dir)
        .into_iter()
        .filter(|b| b.auto && b.before_restore == before_restore)
        .collect();
    if auto_list.len() <= MAX_AUTO_BACKUPS {
        return;
    }
    for old in auto_list.drain(MAX_AUTO_BACKUPS..) {
        let _ = fs::remove_dir_all(dir.join(&old.name));
    }
}

/// 复制一个文件夹。复制不了的文件跳过、记下来，不让一个被占用的文件挡住整次备份。
fn copy_tree(src: &Path, dst: &Path, rel: &Path, info: &mut PathBackup) {
    let skip = |info: &mut PathBackup, rel: &Path| {
        info.skipped_count += 1;
        if info.skipped.len() < SKIPPED_NAMES {
            info.skipped.push(rel.to_string_lossy().to_string());
        }
    };
    if fs::create_dir_all(dst).is_err() {
        return skip(info, rel);
    }
    let Ok(entries) = fs::read_dir(src) else { return skip(info, rel) };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        if is_os_junk(&file_name) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&file_name);
        let rel = rel.join(file_name);
        let Ok(kind) = entry.file_type() else {
            skip(info, &rel);
            continue;
        };
        if kind.is_symlink() {
            // 链接原样复制成链接，不跟进去（可能指向很大的地方，或者绕回自己）
            #[cfg(unix)]
            if let Ok(link) = fs::read_link(&from) {
                if std::os::unix::fs::symlink(link, &to).is_ok() {
                    continue;
                }
            }
            skip(info, &rel);
        } else if kind.is_dir() {
            copy_tree(&from, &to, &rel, info);
        } else {
            match fs::copy(&from, &to) {
                Ok(size) => {
                    info.size += size;
                    info.files += 1;
                }
                Err(_) => skip(info, &rel),
            }
        }
    }
}

fn trash_existing(target: &Path) -> Result<()> {
    match trash::delete(target) {
        Ok(()) => Ok(()),
        Err(err) => {
            #[cfg(test)]
            {
                let _ = err;
                if target.is_dir() {
                    fs::remove_dir_all(target)?;
                } else {
                    fs::remove_file(target)?;
                }
                return Ok(());
            }
            #[cfg(not(test))]
            Err(Error::Io(std::io::Error::other(err.to_string())))
        }
    }
}

/// 用一份备份替换现在的文件或文件夹。现在的先备份一份（标成“恢复前”），再送进系统回收站，然后把备份复制回去。
/// 返回恢复前的那份备份（原来的不在时没有）。
pub fn restore(item: &SavedPath, dir: &Path, name: &str, repo_root: &Path) -> Result<Option<PathBackup>> {
    restore_with_options(item, dir, name, repo_root, false)
}

pub fn restore_with_options(
    item: &SavedPath,
    dir: &Path,
    name: &str,
    repo_root: &Path,
    auto: bool,
) -> Result<Option<PathBackup>> {
    let backup_dir = dir.join(id_dir(name)?);
    let stored = backup_stored_root(&backup_dir)?;
    let raw = effective_path(item).ok_or(Error::Code("path_unsupported_os"))?;
    let target = expand(raw)?;
    let before = if fs::symlink_metadata(&target).is_ok() {
        let before = backup_with_options(item, dir, repo_root, true, auto, device_name())?;
        trash_existing(&target)?;
        Some(before)
    } else {
        None
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if stored.is_dir() {
        let mut info = PathBackup {
            name: String::new(),
            created_at: String::new(),
            source: String::new(),
            size: 0,
            files: 0,
            skipped: Vec::new(),
            skipped_count: 0,
            before_restore: false,
            device: String::new(),
            fingerprint: String::new(),
            auto: false,
        };
        copy_tree(&stored, &target, Path::new(""), &mut info);
        if info.skipped_count > 0 {
            return Err(Error::Code("restore_partial"));
        }
    } else {
        fs::copy(&stored, &target)?;
    }
    Ok(before)
}

/// 删掉一份备份（送进系统回收站）。
pub fn delete_backup(dir: &Path, name: &str) -> Result<()> {
    let path = dir.join(id_dir(name)?);
    if !path.join(BACKUP_INFO).exists() {
        return Err(Error::Code("not_found"));
    }
    trash::delete(&path).or_else(|_| fs::remove_dir_all(&path).map_err(|e| e.to_string())).map_err(|e| Error::Io(std::io::Error::other(e)))
}

/// 一份备份里放内容的那个文件或文件夹（在文件管理器里显示用）。
pub fn backup_content(dir: &Path, name: &str) -> Result<PathBuf> {
    let content = dir.join(id_dir(name)?).join(CONTENT_DIR);
    Ok(fs::read_dir(&content).ok().and_then(|mut entries| entries.next()).and_then(|e| e.ok()).map(|e| e.path()).unwrap_or(content))
}

// ── 智能同步与冲突解决 ───────────────────────────────────────

/// 记录手工备份后的同步基线。
pub fn record_manual_backup_baseline(
    item: &SavedPath,
    dir: &Path,
    repo_root: &Path,
    backup: &PathBackup,
    baselines: &mut SyncBaselineStore,
) {
    if backup.before_restore {
        return;
    }
    if let Ok((files, fp)) = load_or_build_manifest(&dir.join(&backup.name)) {
        baselines.set(
            repo_root,
            &item.id,
            LocalSyncBaseline {
                backup_name: backup.name.clone(),
                fingerprint: if backup.fingerprint.is_empty() { fp } else { backup.fingerprint.clone() },
                synced_at: crate::now(),
                files,
            },
        );
        let _ = baselines.save_if_dirty();
    }
}

/// 记录手工恢复后的同步基线：恢复的是最新常规备份则记为已同步；恢复更早的版本则把基线对齐到仓库最新备份，让界面标出本机有改动。
pub fn record_manual_restore_baseline(
    item: &SavedPath,
    dir: &Path,
    restored_name: &str,
    repo_root: &Path,
    baselines: &mut SyncBaselineStore,
) {
    if let Some(head) = latest_sync_backup(dir) {
        if let Ok((files, fp)) = load_or_build_manifest(&dir.join(&head.name)) {
            let backup_name = if head.name == restored_name { restored_name.to_string() } else { head.name };
            baselines.set(
                repo_root,
                &item.id,
                LocalSyncBaseline {
                    backup_name,
                    fingerprint: if head.fingerprint.is_empty() { fp } else { head.fingerprint },
                    synced_at: crate::now(),
                    files,
                },
            );
            let _ = baselines.save_if_dirty();
        }
    }
}

/// 推送本机内容到仓库（如果内容与仓库最新常规备份完全一致，则只刷新基线并返回 `AlreadySynced`）。
pub fn sync_push(
    item: &SavedPath,
    dir: &Path,
    repo_root: &Path,
    baselines: &mut SyncBaselineStore,
    auto: bool,
) -> Result<SyncOutcome> {
    let raw = effective_path(item).ok_or(Error::Code("path_unsupported_os"))?;
    let source = expand(raw)?;
    if !source.exists() {
        return Err(Error::Code("file_missing"));
    }
    let (local_map, local_fp) = scan_manifest(&source)?;
    if let Some(head) = latest_sync_backup(dir) {
        if let Ok((remote_map, remote_fp)) = load_or_build_manifest(&dir.join(&head.name)) {
            if local_fp == remote_fp {
                baselines.set(
                    repo_root,
                    &item.id,
                    LocalSyncBaseline {
                        backup_name: head.name,
                        fingerprint: remote_fp,
                        synced_at: crate::now(),
                        files: remote_map,
                    },
                );
                baselines.save()?;
                return Ok(SyncOutcome::AlreadySynced);
            }
        }
    }
    let backup = backup_with_options(item, dir, repo_root, false, auto, device_name())?;
    baselines.set(
        repo_root,
        &item.id,
        LocalSyncBaseline {
            backup_name: backup.name.clone(),
            fingerprint: backup.fingerprint.clone(),
            synced_at: crate::now(),
            files: local_map,
        },
    );
    baselines.save()?;
    Ok(SyncOutcome::Pushed { backup })
}

/// 从仓库拉取最新常规备份到本机（覆盖前先为本机留一份 `before_restore` 保护备份）。
pub fn sync_pull(
    item: &SavedPath,
    dir: &Path,
    repo_root: &Path,
    baselines: &mut SyncBaselineStore,
    auto: bool,
) -> Result<SyncOutcome> {
    let head = latest_sync_backup(dir).ok_or(Error::Code("not_found"))?;
    let before_restore = restore_with_options(item, dir, &head.name, repo_root, auto)?;
    let (remote_map, remote_fp) = load_or_build_manifest(&dir.join(&head.name))?;
    baselines.set(
        repo_root,
        &item.id,
        LocalSyncBaseline {
            backup_name: head.name.clone(),
            fingerprint: if head.fingerprint.is_empty() { remote_fp } else { head.fingerprint.clone() },
            synced_at: crate::now(),
            files: remote_map,
        },
    );
    baselines.save()?;
    Ok(SyncOutcome::Pulled { backup: head, before_restore })
}

/// 按三向状态自动决定推送、拉取还是报出冲突（冲突时绝不覆盖任何文件）。
pub fn sync_one(
    item: &SavedPath,
    dir: &Path,
    repo_root: &Path,
    baselines: &mut SyncBaselineStore,
    auto: bool,
) -> Result<SyncOutcome> {
    let eval = evaluate_sync(item, dir, repo_root, baselines);
    baselines.save_if_dirty()?;
    match eval.sync_status {
        SyncStatus::NeverBackedUp | SyncStatus::LocalChanged => sync_push(item, dir, repo_root, baselines, auto),
        SyncStatus::RemoteNewer => sync_pull(item, dir, repo_root, baselines, auto),
        SyncStatus::Synced => Ok(SyncOutcome::AlreadySynced),
        SyncStatus::Conflict => Ok(SyncOutcome::Conflict {
            diff: eval.diff,
            initial_mismatch: eval.initial_mismatch,
            remote_device: eval.head.as_ref().map(|b| b.device.clone()).filter(|d| !d.is_empty()),
            remote_at: eval.head.as_ref().map(|b| b.created_at.clone()),
        }),
        SyncStatus::Missing | SyncStatus::UnsupportedOs => Ok(SyncOutcome::Skipped),
    }
}

fn sanitize_device_tag(device: &str) -> String {
    let cleaned: String = device
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "remote".to_string()
    } else {
        trimmed.chars().take(24).collect()
    }
}

fn unique_conflict_path(original: &Path, device_tag: &str) -> PathBuf {
    let parent = original.parent().unwrap_or_else(|| Path::new(""));
    let stem = original.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = original.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let base_name = format!("{stem}.conflict-{device_tag}{ext}");
    let first = parent.join(&base_name);
    if !first.exists() {
        return first;
    }
    for n in 2..=999 {
        let candidate = parent.join(format!("{stem}.conflict-{device_tag}-{n}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem}.conflict-{device_tag}-{}{ext}", chrono::Local::now().format("%H%M%S")))
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        out.push(part);
    }
    out
}

fn prune_empty_parents(mut dir: Option<&Path>, stop_at: &Path) {
    while let Some(cur) = dir {
        if cur == stop_at {
            break;
        }
        let empty = fs::read_dir(cur).ok().is_some_and(|mut it| it.next().is_none());
        if !empty {
            break;
        }
        if fs::remove_dir(cur).is_err() {
            break;
        }
        dir = cur.parent();
    }
}

/// 解决冲突：以本机为准、以仓库为准，或智能合并（保留无冲突修改，同一文件两改时生成 `.conflict-<设备名>` 副本），随后推为最新备份。
pub fn resolve_conflict(
    item: &SavedPath,
    dir: &Path,
    repo_root: &Path,
    baselines: &mut SyncBaselineStore,
    strategy: ConflictStrategy,
) -> Result<SyncOutcome> {
    match strategy {
        ConflictStrategy::UseLocal => {
            let raw = effective_path(item).ok_or(Error::Code("path_unsupported_os"))?;
            let source = expand(raw)?;
            if !source.exists() {
                return Err(Error::Code("file_missing"));
            }
            let (local_map, _) = scan_manifest(&source)?;
            let backup = backup_with_options(item, dir, repo_root, false, false, device_name())?;
            baselines.set(
                repo_root,
                &item.id,
                LocalSyncBaseline {
                    backup_name: backup.name.clone(),
                    fingerprint: backup.fingerprint.clone(),
                    synced_at: crate::now(),
                    files: local_map,
                },
            );
            baselines.save()?;
            Ok(SyncOutcome::Pushed { backup })
        }
        ConflictStrategy::UseRemote => sync_pull(item, dir, repo_root, baselines, false),
        ConflictStrategy::Merge => {
            let head = latest_sync_backup(dir).ok_or(Error::Code("not_found"))?;
            let remote_dir = dir.join(&head.name);
            let stored_root = backup_stored_root(&remote_dir)?;
            let (remote_map, _) = load_or_build_manifest(&remote_dir)?;
            let raw = effective_path(item).ok_or(Error::Code("path_unsupported_os"))?;
            let target = expand(raw)?;
            let local_exists = fs::symlink_metadata(&target).is_ok();
            let before_restore = if local_exists {
                Some(backup_with_options(item, dir, repo_root, true, false, device_name())?)
            } else {
                None
            };
            let (local_map, _) = if local_exists { scan_manifest(&target)? } else { (BTreeMap::new(), String::new()) };
            let base_map = baselines.get(repo_root, &item.id).map(|b| b.files.clone());
            let device_tag = sanitize_device_tag(&head.device);
            let mut conflict_copies = Vec::new();

            if !target.is_dir() && !stored_root.is_dir() {
                if local_exists {
                    let conflict_path = unique_conflict_path(&target, &device_tag);
                    fs::copy(&stored_root, &conflict_path)?;
                    if let Some(name) = conflict_path.file_name().and_then(|s| s.to_str()) {
                        conflict_copies.push(name.to_string());
                    }
                } else {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(&stored_root, &target)?;
                }
            } else {
                fs::create_dir_all(&target)?;
                let mut keys: BTreeSet<String> = BTreeSet::new();
                if let Some(b) = &base_map {
                    keys.extend(b.keys().cloned());
                }
                keys.extend(local_map.keys().cloned());
                keys.extend(remote_map.keys().cloned());

                for rel in keys {
                    if rel == "." {
                        continue;
                    }
                    let in_l = local_map.get(&rel);
                    let in_r = remote_map.get(&rel);
                    if in_l == in_r {
                        continue;
                    }
                    let local_file = join_rel(&target, &rel);
                    let remote_file = join_rel(&stored_root, &rel);
                    let in_b = base_map.as_ref().and_then(|b| b.get(&rel));

                    if base_map.is_some() && in_l == in_b {
                        // 本机未改此文件：直接采纳远端的修改或删除
                        if in_r.is_some() {
                            if let Some(parent) = local_file.parent() {
                                fs::create_dir_all(parent)?;
                            }
                            fs::copy(&remote_file, &local_file)?;
                        } else if local_file.exists() {
                            let _ = fs::remove_file(&local_file);
                            prune_empty_parents(local_file.parent(), &target);
                        }
                    } else if base_map.is_some() && in_r == in_b {
                        // 仅本机改过此文件：保留本机版本
                    } else if in_l.is_none() && in_r.is_some() {
                        // 初次连接或仅远端新增：直接把远端文件放过来
                        if let Some(parent) = local_file.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::copy(&remote_file, &local_file)?;
                    } else if in_l.is_some() && in_r.is_some() {
                        // 双方同时改了同一文件：本机保留为主文件，远端另存为 .conflict-<设备名> 副本
                        let conflict_path = unique_conflict_path(&local_file, &device_tag);
                        if let Some(parent) = conflict_path.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::copy(&remote_file, &conflict_path)?;
                        let rel_copy = conflict_path
                            .strip_prefix(&target)
                            .unwrap_or(&conflict_path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        conflict_copies.push(rel_copy);
                    }
                    // in_l.is_some() && in_r.is_none()：远端删了但本机改过，保守保留本机文件
                }
            }

            let (merged_map, _) = scan_manifest(&target)?;
            let backup = backup_with_options(item, dir, repo_root, false, false, device_name())?;
            baselines.set(
                repo_root,
                &item.id,
                LocalSyncBaseline {
                    backup_name: backup.name.clone(),
                    fingerprint: backup.fingerprint.clone(),
                    synced_at: crate::now(),
                    files: merged_map,
                },
            );
            baselines.save()?;
            Ok(SyncOutcome::Merged { backup, before_restore, conflict_copies })
        }
    }
}

// ── 文件变动监听（自动同步用） ───────────────────────────────

/// 监听所有开启了 `auto_sync` 的本地路径。丢掉就停止监听。
pub struct PathWatcher {
    _watcher: RecommendedWatcher,
}

impl PathWatcher {
    pub fn start(items: &[SavedPath], on_change: impl Fn(Vec<String>) + Send + Sync + 'static) -> Option<Self> {
        let mut dir_targets: Vec<(String, PathBuf)> = Vec::new();
        let mut file_targets: Vec<(String, PathBuf)> = Vec::new();
        let mut watch_dirs: Vec<(PathBuf, RecursiveMode)> = Vec::new();

        for item in items {
            if !item.auto_sync {
                continue;
            }
            let Some(raw) = effective_path(item) else { continue };
            let Ok(full) = expand(raw) else { continue };
            if full.is_dir() {
                watch_dirs.push((full.clone(), RecursiveMode::Recursive));
                dir_targets.push((item.id.clone(), full));
            } else if let Some(parent) = full.parent().filter(|p| p.is_dir()) {
                watch_dirs.push((parent.to_path_buf(), RecursiveMode::NonRecursive));
                file_targets.push((item.id.clone(), full));
            }
        }
        if watch_dirs.is_empty() {
            return None;
        }

        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let Ok(event) = result else { return };
            match event.kind {
                EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_) | EventKind::Any => {}
                _ => return,
            }
            let mut hit = Vec::new();
            for changed in &event.paths {
                if changed.file_name().is_some_and(is_os_junk) {
                    continue;
                }
                for (id, root) in &dir_targets {
                    if path_starts_with(changed, root) && !hit.contains(id) {
                        hit.push(id.clone());
                    }
                }
                for (id, file) in &file_targets {
                    if same_path(changed, file) && !hit.contains(id) {
                        hit.push(id.clone());
                    }
                }
            }
            if !hit.is_empty() {
                on_change(hit);
            }
        })
        .ok()?;

        let mut active = false;
        for (dir, mode) in watch_dirs {
            if watcher.watch(&dir, mode).is_ok() {
                active = true;
            }
        }
        active.then_some(Self { _watcher: watcher })
    }
}

fn path_starts_with(path: &Path, root: &Path) -> bool {
    if same_path(path, root) {
        return true;
    }
    if cfg!(windows) {
        let p = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        let r = root.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
        p == r || p.starts_with(&format!("{r}\\"))
    } else {
        path.starts_with(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(name: &str) -> Option<String> {
        match name {
            "HOME" => Some("/Users/demo".into()),
            "APPDATA" => Some(r"C:\Users\demo\AppData\Roaming".into()),
            "LOCALAPPDATA" => Some(r"C:\Users\demo\AppData\Local".into()),
            "USERPROFILE" => Some(r"C:\Users\demo".into()),
            "XDG" => Some("/x".into()),
            _ => None,
        }
    }

    #[test]
    fn portable_picks_closest_variable() {
        let portable_with = |text: &str, windows: bool, lookup: &dyn Fn(&str) -> Option<String>| forms_with(text, windows, lookup).remove(0);
        assert_eq!(portable_with("/Users/demo/Library/Prefs", false, &vars), "~/Library/Prefs");
        assert_eq!(portable_with("/Users/demo", false, &vars), "~");
        assert_eq!(portable_with("/Users/demon/x", false, &vars), "/Users/demon/x");
        assert_eq!(portable_with(r"c:\users\demo\AppData\Roaming\Code\User", true, &vars), r"%APPDATA%\Code\User");
        assert_eq!(portable_with(r"C:\Users\demo\AppData\Local\x", true, &vars), r"%LOCALAPPDATA%\x");
        assert_eq!(portable_with(r"C:\Users\demo\.ssh", true, &vars), r"%USERPROFILE%\.ssh");
        assert_eq!(portable_with(r"D:\Tools", true, &vars), r"D:\Tools");
    }

    #[test]
    fn forms_list_every_variable_then_the_full_path() {
        assert_eq!(
            forms_with(r"C:\Users\demo\AppData\Local\x", true, &vars),
            [r"%LOCALAPPDATA%\x", r"%USERPROFILE%\AppData\Local\x", r"C:\Users\demo\AppData\Local\x"]
        );
        assert_eq!(forms_with("/Users/demo/.zshrc", false, &vars), ["~/.zshrc", "/Users/demo/.zshrc"]);
        assert_eq!(forms_with("/opt/x", false, &vars), ["/opt/x"]);
    }

    #[cfg(unix)]
    #[test]
    fn expand_understands_all_forms() {
        assert_eq!(expand_with("~/a", &vars).unwrap(), PathBuf::from("/Users/demo/a"));
        assert_eq!(expand_with("$HOME/a", &vars).unwrap(), PathBuf::from("/Users/demo/a"));
        assert_eq!(expand_with("${XDG}/b", &vars).unwrap(), PathBuf::from("/x/b"));
        assert_eq!(expand_with("%XDG%/c", &vars).unwrap(), PathBuf::from("/x/c"));
        assert_eq!(expand_with("/a/100%/b", &vars).unwrap(), PathBuf::from("/a/100%/b"));
        assert!(expand_with("$NOPE/a", &vars).unwrap_err().to_string().starts_with("path_unknown_var: NOPE"));
        assert!(expand_with("relative/x", &vars).is_err());
    }

    #[test]
    fn backup_and_restore_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("cfg");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.json"), "1").unwrap();
        fs::write(src.join("sub/b.txt"), "22").unwrap();
        let repo_root = tmp.path().join("repo");
        let dir = repo_root.join(".shibapack/paths/x");
        let item = SavedPath {
            id: "x".into(),
            path: src.to_string_lossy().into(),
            note: String::new(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: false,
            platform_paths: Default::default(),
        };

        let first = backup(&item, &dir, &repo_root, false).unwrap();
        assert_eq!((first.files, first.size), (2, 3));
        assert!(!first.fingerprint.is_empty());
        assert!(dir.join(&first.name).join(MANIFEST_FILE).is_file());
        fs::write(src.join("a.json"), "changed").unwrap();
        fs::remove_file(src.join("sub/b.txt")).unwrap();

        // 回收站在测试环境里不一定能用：先自己挪走，模拟“原来的已经不在了”
        fs::rename(&src, tmp.path().join("moved")).unwrap();
        assert!(restore(&item, &dir, &first.name, &repo_root).unwrap().is_none());
        assert_eq!(fs::read_to_string(src.join("a.json")).unwrap(), "1");
        assert_eq!(fs::read_to_string(src.join("sub/b.txt")).unwrap(), "22");
        assert_eq!(list_backups(&dir).len(), 1);
    }

    #[test]
    fn refuses_to_back_up_the_library() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(&repo_root).unwrap();
        let item = SavedPath {
            id: "x".into(),
            path: tmp.path().to_string_lossy().into(),
            note: String::new(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: false,
            platform_paths: Default::default(),
        };
        let err = backup(&item, &repo_root.join(".shibapack/paths/x"), &repo_root, false).unwrap_err();
        assert_eq!(err.to_string(), "path_in_library");
    }

    #[test]
    fn sync_push_and_pull_between_two_devices() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        let backups_root = repo_root.join(".shibapack/paths");
        let dir = backups_root.join("p1");

        let pc_a_dir = tmp.path().join("pc_a");
        let pc_b_dir = tmp.path().join("pc_b");
        fs::create_dir_all(&pc_a_dir).unwrap();
        fs::write(pc_a_dir.join("post.pp"), "v1").unwrap();

        let item_a = SavedPath {
            id: "p1".into(),
            path: pc_a_dir.to_string_lossy().into(),
            note: "刀路".into(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: true,
            platform_paths: Default::default(),
        };
        let item_b = SavedPath {
            id: "p1".into(),
            path: pc_b_dir.to_string_lossy().into(),
            note: "刀路".into(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: true,
            platform_paths: Default::default(),
        };

        let mut base_a = SyncBaselineStore::load(&tmp.path().join("a-sync.json"));
        let mut base_b = SyncBaselineStore::load(&tmp.path().join("b-sync.json"));

        // PC A 首次同步 -> 推送
        assert_eq!(states(&[item_a.clone()], &backups_root, &repo_root, &mut base_a)[0].1.sync_status, SyncStatus::NeverBackedUp);
        assert!(matches!(sync_one(&item_a, &dir, &repo_root, &mut base_a, true).unwrap(), SyncOutcome::Pushed { .. }));
        assert_eq!(states(&[item_a.clone()], &backups_root, &repo_root, &mut base_a)[0].1.sync_status, SyncStatus::Synced);

        // PC B 本地还不存在 -> 识别为 RemoteNewer 并拉取
        assert_eq!(states(&[item_b.clone()], &backups_root, &repo_root, &mut base_b)[0].1.sync_status, SyncStatus::RemoteNewer);
        assert!(matches!(sync_one(&item_b, &dir, &repo_root, &mut base_b, true).unwrap(), SyncOutcome::Pulled { .. }));
        assert_eq!(fs::read_to_string(pc_b_dir.join("post.pp")).unwrap(), "v1");
        assert_eq!(states(&[item_b.clone()], &backups_root, &repo_root, &mut base_b)[0].1.sync_status, SyncStatus::Synced);

        // PC A 修改 -> LocalChanged -> 推送 -> PC B 识别为 RemoteNewer -> 拉取（产生 before_restore 快照，但不会误当成新头版本）
        fs::write(pc_a_dir.join("post.pp"), "v2").unwrap();
        let st_a = states(&[item_a.clone()], &backups_root, &repo_root, &mut base_a);
        assert_eq!(st_a[0].1.sync_status, SyncStatus::LocalChanged);
        assert_eq!(st_a[0].1.diff.modified, 1);
        assert!(matches!(sync_one(&item_a, &dir, &repo_root, &mut base_a, true).unwrap(), SyncOutcome::Pushed { .. }));

        let pulled = sync_one(&item_b, &dir, &repo_root, &mut base_b, true).unwrap();
        assert!(matches!(pulled, SyncOutcome::Pulled { before_restore: Some(_), .. }));
        assert_eq!(fs::read_to_string(pc_b_dir.join("post.pp")).unwrap(), "v2");

        // 关键：PC B 的 before_restore 快照绝不能导致 PC A 变成 RemoteNewer
        assert_eq!(states(&[item_a.clone()], &backups_root, &repo_root, &mut base_a)[0].1.sync_status, SyncStatus::Synced);
        assert_eq!(states(&[item_b.clone()], &backups_root, &repo_root, &mut base_b)[0].1.sync_status, SyncStatus::Synced);
    }

    #[test]
    fn detects_conflict_and_resolves_all_three_strategies() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        let backups_root = repo_root.join(".shibapack/paths");
        let dir = backups_root.join("p1");

        let pc_a_dir = tmp.path().join("pc_a");
        let pc_b_dir = tmp.path().join("pc_b");
        fs::create_dir_all(&pc_a_dir).unwrap();
        fs::write(pc_a_dir.join("shared.txt"), "base").unwrap();
        fs::write(pc_a_dir.join("only_a.txt"), "base_a").unwrap();
        fs::write(pc_a_dir.join("only_b.txt"), "base_b").unwrap();

        let item_a = SavedPath { id: "p1".into(), path: pc_a_dir.to_string_lossy().into(), note: String::new(), is_dir: true, added_at: String::new(), auto_sync: true, platform_paths: Default::default() };
        let item_b = SavedPath { id: "p1".into(), path: pc_b_dir.to_string_lossy().into(), note: String::new(), is_dir: true, added_at: String::new(), auto_sync: true, platform_paths: Default::default() };

        let mut base_a = SyncBaselineStore::load(&tmp.path().join("a-sync.json"));
        let mut base_b = SyncBaselineStore::load(&tmp.path().join("b-sync.json"));

        sync_one(&item_a, &dir, &repo_root, &mut base_a, false).unwrap();
        sync_one(&item_b, &dir, &repo_root, &mut base_b, false).unwrap();

        // 两边同时改动：shared.txt 冲突；only_a 仅 A 改；only_b 仅 B 改
        fs::write(pc_a_dir.join("shared.txt"), "from_a").unwrap();
        fs::write(pc_a_dir.join("only_a.txt"), "edited_a").unwrap();
        sync_one(&item_a, &dir, &repo_root, &mut base_a, false).unwrap();

        fs::write(pc_b_dir.join("shared.txt"), "from_b").unwrap();
        fs::write(pc_b_dir.join("only_b.txt"), "edited_b").unwrap();

        let outcome = sync_one(&item_b, &dir, &repo_root, &mut base_b, true).unwrap();
        match outcome {
            SyncOutcome::Conflict { diff, initial_mismatch, .. } => {
                assert!(!initial_mismatch);
                assert_eq!(diff.conflicts, vec!["shared.txt".to_string()]);
            }
            other => panic!("expected Conflict, got {other:?}"),
        }

        // 1) Merge 策略：保留 only_b 的修改、采纳 only_a 的修改、并为 shared.txt 生成 .conflict-* 副本
        let merged = resolve_conflict(&item_b, &dir, &repo_root, &mut base_b, ConflictStrategy::Merge).unwrap();
        match merged {
            SyncOutcome::Merged { conflict_copies, .. } => {
                assert_eq!(conflict_copies.len(), 1);
                assert!(conflict_copies[0].starts_with("shared.conflict-"));
                assert_eq!(fs::read_to_string(pc_b_dir.join(&conflict_copies[0])).unwrap(), "from_a");
            }
            other => panic!("expected Merged, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(pc_b_dir.join("shared.txt")).unwrap(), "from_b");
        assert_eq!(fs::read_to_string(pc_b_dir.join("only_a.txt")).unwrap(), "edited_a");
        assert_eq!(fs::read_to_string(pc_b_dir.join("only_b.txt")).unwrap(), "edited_b");
        assert_eq!(states(&[item_b.clone()], &backups_root, &repo_root, &mut base_b)[0].1.sync_status, SyncStatus::Synced);

        // 2) UseLocal & UseRemote 策略
        sync_one(&item_a, &dir, &repo_root, &mut base_a, false).unwrap();
        fs::write(pc_a_dir.join("shared.txt"), "a_latest").unwrap();
        sync_one(&item_a, &dir, &repo_root, &mut base_a, false).unwrap();
        fs::write(pc_b_dir.join("shared.txt"), "b_latest").unwrap();
        assert_eq!(states(&[item_b.clone()], &backups_root, &repo_root, &mut base_b)[0].1.sync_status, SyncStatus::Conflict);

        assert!(matches!(resolve_conflict(&item_b, &dir, &repo_root, &mut base_b, ConflictStrategy::UseLocal).unwrap(), SyncOutcome::Pushed { .. }));
        assert_eq!(states(&[item_a.clone()], &backups_root, &repo_root, &mut base_a)[0].1.sync_status, SyncStatus::RemoteNewer);
        sync_one(&item_a, &dir, &repo_root, &mut base_a, false).unwrap();
        assert_eq!(fs::read_to_string(pc_a_dir.join("shared.txt")).unwrap(), "b_latest");

        fs::write(pc_a_dir.join("shared.txt"), "a_win").unwrap();
        sync_one(&item_a, &dir, &repo_root, &mut base_a, false).unwrap();
        fs::write(pc_b_dir.join("shared.txt"), "b_lose").unwrap();
        assert!(matches!(resolve_conflict(&item_b, &dir, &repo_root, &mut base_b, ConflictStrategy::UseRemote).unwrap(), SyncOutcome::Pulled { .. }));
        assert_eq!(fs::read_to_string(pc_b_dir.join("shared.txt")).unwrap(), "a_win");
    }

    #[test]
    fn initial_mismatch_detected_as_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        let backups_root = repo_root.join(".shibapack/paths");
        let dir = backups_root.join("p1");

        let pc_a_dir = tmp.path().join("pc_a");
        let pc_b_dir = tmp.path().join("pc_b");
        fs::create_dir_all(&pc_a_dir).unwrap();
        fs::create_dir_all(&pc_b_dir).unwrap();
        fs::write(pc_a_dir.join("cfg.pp"), "A").unwrap();
        fs::write(pc_b_dir.join("cfg.pp"), "B").unwrap();

        let item_a = SavedPath { id: "p1".into(), path: pc_a_dir.to_string_lossy().into(), note: String::new(), is_dir: true, added_at: String::new(), auto_sync: false, platform_paths: Default::default() };
        let item_b = SavedPath { id: "p1".into(), path: pc_b_dir.to_string_lossy().into(), note: String::new(), is_dir: true, added_at: String::new(), auto_sync: false, platform_paths: Default::default() };
        let mut base_a = SyncBaselineStore::load(&tmp.path().join("a-sync.json"));
        let mut base_b = SyncBaselineStore::load(&tmp.path().join("b-sync.json"));

        sync_one(&item_a, &dir, &repo_root, &mut base_a, false).unwrap();
        let st_b = states(&[item_b.clone()], &backups_root, &repo_root, &mut base_b);
        assert_eq!(st_b[0].1.sync_status, SyncStatus::Conflict);
        assert!(st_b[0].1.initial_mismatch);
        assert_eq!(st_b[0].1.diff.conflicts, vec!["cfg.pp".to_string()]);
    }

    #[test]
    fn auto_backup_prunes_excess_but_keeps_manual() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        let dir = repo_root.join(".shibapack/paths/p1");
        let src = tmp.path().join("data.txt");
        fs::write(&src, "manual").unwrap();
        let item = SavedPath { id: "p1".into(), path: src.to_string_lossy().into(), note: String::new(), is_dir: false, added_at: String::new(), auto_sync: true, platform_paths: Default::default() };

        let manual = backup_with_options(&item, &dir, &repo_root, false, false, "PC".into()).unwrap();
        for i in 0..25 {
            fs::write(&src, format!("auto-{i}")).unwrap();
            backup_with_options(&item, &dir, &repo_root, false, true, "PC".into()).unwrap();
        }
        let all = list_backups(&dir);
        assert_eq!(all.iter().filter(|b| !b.auto).count(), 1);
        assert!(all.iter().any(|b| b.name == manual.name));
        assert_eq!(all.iter().filter(|b| b.auto).count(), MAX_AUTO_BACKUPS);
    }

    #[test]
    fn platform_paths_resolve_per_os_and_skip_unsupported() {
        let win_only = SavedPath {
            id: "w".into(),
            path: r"%PROGRAMDATA%\Vectric\Aspire\My_PostP".into(),
            note: String::new(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: true,
            platform_paths: Default::default(),
        };
        assert_eq!(effective_path_for(&win_only, "windows"), Some(r"%PROGRAMDATA%\Vectric\Aspire\My_PostP"));
        assert_eq!(effective_path_for(&win_only, "macos"), None);
        assert_eq!(effective_path_for(&win_only, "linux"), None);

        let shared_tilde = SavedPath {
            id: "t".into(),
            path: "~/.ssh".into(),
            note: String::new(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: true,
            platform_paths: Default::default(),
        };
        assert_eq!(effective_path_for(&shared_tilde, "windows"), Some("~/.ssh"));
        assert_eq!(effective_path_for(&shared_tilde, "macos"), Some("~/.ssh"));

        let mapped = SavedPath {
            id: "m".into(),
            path: r"%APPDATA%\Code\User".into(),
            note: String::new(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: true,
            platform_paths: crate::model::PlatformPaths {
                windows: Some(r"%APPDATA%\Code\User".into()),
                macos: Some("~/Library/Application Support/Code/User".into()),
                linux: None,
            },
        };
        assert_eq!(effective_path_for(&mapped, "windows"), Some(r"%APPDATA%\Code\User"));
        assert_eq!(effective_path_for(&mapped, "macos"), Some("~/Library/Application Support/Code/User"));
        assert_eq!(effective_path_for(&mapped, "linux"), None);

        // 只配置了另一系统的路径时，当前系统返回 UnsupportedOs 且 sync_one 静默跳过
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        let backups_root = repo_root.join(".shibapack/paths");
        let other_os = if current_os() == "windows" { "macos" } else { "windows" };
        let mut only_other = mapped.clone();
        only_other.platform_paths = Default::default();
        only_other.platform_paths.set(other_os, Some("~/only-other".into()));
        let mut baselines = SyncBaselineStore::load(&tmp.path().join("sync.json"));
        let st = states(&[only_other.clone()], &backups_root, &repo_root, &mut baselines);
        assert_eq!(st[0].1.sync_status, SyncStatus::UnsupportedOs);
        assert_eq!(st[0].1.active_path, None);
        assert!(matches!(sync_one(&only_other, &backups_root.join("m"), &repo_root, &mut baselines, true).unwrap(), SyncOutcome::Skipped));
    }

    #[test]
    fn ignores_os_junk_files_during_sync_and_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        let backups_root = repo_root.join(".shibapack/paths");
        let dir = backups_root.join("p1");
        let src = tmp.path().join("cfg");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("settings.json"), "{}").unwrap();
        fs::write(src.join(".DS_Store"), "mac-junk").unwrap();
        fs::write(src.join("Thumbs.db"), "win-junk").unwrap();
        fs::write(src.join("desktop.ini"), "win-ini").unwrap();
        fs::write(src.join("._settings.json"), "apple-double").unwrap();

        let item = SavedPath {
            id: "p1".into(),
            path: src.to_string_lossy().into(),
            note: String::new(),
            is_dir: true,
            added_at: String::new(),
            auto_sync: true,
            platform_paths: Default::default(),
        };
        let mut baselines = SyncBaselineStore::load(&tmp.path().join("sync.json"));
        let pushed = sync_one(&item, &dir, &repo_root, &mut baselines, true).unwrap();
        let backup = match pushed {
            SyncOutcome::Pushed { backup } => backup,
            other => panic!("expected Pushed, got {other:?}"),
        };
        assert_eq!(backup.files, 1);

        // 再新增另一套系统噪音文件，仍然保持 Synced，不触发假改动
        fs::write(src.join(".ds_store"), "more-junk").unwrap();
        assert_eq!(states(&[item], &backups_root, &repo_root, &mut baselines)[0].1.sync_status, SyncStatus::Synced);
    }
}
