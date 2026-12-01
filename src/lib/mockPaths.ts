// 浏览器预览里的“路径”：收藏、备份、三向同步状态和跨系统路径都放在内存里。

import type {
  ConflictStrategy,
  Library,
  PathBackup,
  PathState,
  PathSyncBatchItem,
  PlatformOs,
  PlatformPaths,
  SavedPath,
  SyncDiff,
  SyncOutcome,
  SyncStatus,
} from "./types";

const HOME = "/Users/demo";
const THIS_OS: PlatformOs = "macos";
const THIS_DEVICE = "MACBOOK-DEMO";
let seeded = false;
const backups: Record<string, PathBackup[]> = {};
const missing = new Set(["/Users/demo/.config/nvim"]);
const syncStatuses: Record<string, SyncStatus> = {};
const syncDiffs: Record<string, SyncDiff> = {};

const EMPTY_DIFF: SyncDiff = { added: 0, modified: 0, deleted: 0, samples: [], conflicts: [] };

function expand(path: string): string {
  return path.replace(/^~/, HOME).replace(/\$HOME|\$\{HOME\}|%HOME%/g, HOME);
}

function portable(path: string): string {
  return path.startsWith(HOME) ? `~${path.slice(HOME.length)}` : path;
}

function effectivePath(item: SavedPath): string | null {
  const map = item.platformPaths;
  const direct = map?.[THIS_OS]?.trim();
  if (direct) return direct;
  if (map && (map.windows?.trim() || map.macos?.trim() || map.linux?.trim())) return null;
  if (/%[A-Z0-9_()]+%/i.test(item.path) && !item.path.includes("%HOME%")) return null;
  return item.path;
}

function makeBackup(source: string, beforeRestore = false, hoursAgo = 0, device = THIS_DEVICE, auto = false): PathBackup {
  const at = new Date(Date.now() - hoursAgo * 3600_000);
  return {
    name: `${at.toISOString().replace(/[-:.TZ]/g, "")}-${Math.floor(Math.random() * 1000)}`,
    createdAt: at.toISOString(),
    source,
    size: 180_000 + Math.round(Math.random() * 4_000_000),
    files: 12 + Math.round(Math.random() * 200),
    skipped: [],
    skippedCount: 0,
    beforeRestore,
    device,
    fingerprint: `fp-${at.getTime()}`,
    auto,
  };
}

export function seedPaths(lib: Library) {
  if (seeded) return;
  seeded = true;
  const now = new Date().toISOString();
  const items: SavedPath[] = [
    {
      id: "p1",
      path: "~/Library/Application Support/Code/User",
      note: "VS Code 的设置和快捷键",
      isDir: true,
      addedAt: now,
      autoSync: true,
      platformPaths: {
        windows: "%APPDATA%\\Code\\User",
        macos: "~/Library/Application Support/Code/User",
      },
    },
    { id: "p2", path: "~/.zshrc", note: "", isDir: false, addedAt: now, autoSync: false },
    { id: "p3", path: "~/.config/nvim", note: "Neovim 配置", isDir: true, addedAt: now, autoSync: false },
    {
      id: "p4",
      path: "%APPDATA%\\Typora\\themes",
      note: "Typora 主题（Windows 上用）",
      isDir: true,
      addedAt: now,
      autoSync: false,
      platformPaths: { windows: "%APPDATA%\\Typora\\themes" },
    },
    {
      id: "p5",
      path: "~/Library/Application Support/Aspire/My_PostP",
      note: "刀路文件备份",
      isDir: true,
      addedAt: now,
      autoSync: true,
    },
  ];
  lib.paths = items;
  backups.p1 = [
    makeBackup(expand(items[0].path), false, 2, "DESKTOP-HOME", true),
    makeBackup(expand(items[0].path), true, 30, THIS_DEVICE, false),
    makeBackup(expand(items[0].path), false, 200, THIS_DEVICE, false),
  ];
  backups.p2 = [makeBackup(expand(items[1].path), false, 12, THIS_DEVICE, false)];
  backups.p3 = [makeBackup(expand(items[2].path), false, 5, "MACBOOK-PRO", false)];
  backups.p5 = [makeBackup(expand(items[4].path), false, 1, "WORKSHOP-PC", true)];

  syncStatuses.p1 = "synced";
  syncStatuses.p2 = "localChanged";
  syncDiffs.p2 = { added: 0, modified: 1, deleted: 0, samples: [".zshrc"], conflicts: [] };
  syncStatuses.p3 = "remoteNewer";
  syncDiffs.p3 = { added: 14, modified: 0, deleted: 0, samples: ["init.lua", "lua/plugins.lua"], conflicts: [] };
  syncStatuses.p4 = "unsupportedOs";
  syncStatuses.p5 = "conflict";
  syncDiffs.p5 = {
    added: 0,
    modified: 2,
    deleted: 0,
    samples: ["Mach3_Arcs_mm.pp", "notes.txt"],
    conflicts: ["Mach3_Arcs_mm.pp"],
  };
}

function state(item: SavedPath): PathState {
  const list = backups[item.id] ?? [];
  const head = list.find((b) => !b.beforeRestore) ?? null;
  const active = effectivePath(item);
  if (!active) {
    return {
      full: "",
      exists: false,
      isDir: item.isDir,
      error: null,
      backups: list.length,
      lastBackup: list[0]?.createdAt ?? null,
      backupSize: list.reduce((sum, b) => sum + b.size, 0),
      forms: [],
      syncStatus: "unsupportedOs",
      latestBackupName: head?.name ?? null,
      latestBackupDevice: head?.device ?? null,
      latestBackupAt: head?.createdAt ?? null,
      lastSyncedAt: null,
      diff: EMPTY_DIFF,
      initialMismatch: false,
      activePath: null,
      currentOs: THIS_OS,
    };
  }
  const unknown = active.includes("%APPDATA%");
  const full = unknown ? "" : expand(active);
  const exists = !unknown && !missing.has(full);
  const status: SyncStatus = unknown
    ? "missing"
    : syncStatuses[item.id] ?? (!exists && head ? "remoteNewer" : !exists ? "missing" : head ? "synced" : "neverBackedUp");
  const diff = syncDiffs[item.id] ?? EMPTY_DIFF;
  return {
    full,
    exists,
    isDir: item.isDir,
    error: unknown ? "path_unknown_var: APPDATA" : null,
    backups: list.length,
    lastBackup: list[0]?.createdAt ?? null,
    backupSize: list.reduce((sum, b) => sum + b.size, 0),
    forms: unknown ? [] : full.startsWith(HOME) ? [portable(full), full] : [full],
    syncStatus: status,
    latestBackupName: head?.name ?? null,
    latestBackupDevice: head?.device ?? null,
    latestBackupAt: head?.createdAt ?? null,
    lastSyncedAt: status === "synced" ? (head?.createdAt ?? null) : null,
    diff,
    initialMismatch: false,
    activePath: active,
    currentOs: THIS_OS,
  };
}

function syncOne(item: SavedPath): SyncOutcome {
  const cur = state(item);
  switch (cur.syncStatus) {
    case "neverBackedUp":
    case "localChanged": {
      const active = cur.activePath;
      if (!active) return { kind: "skipped" };
      const made = makeBackup(expand(active), false, 0, THIS_DEVICE, false);
      backups[item.id] = [made, ...(backups[item.id] ?? [])];
      syncStatuses[item.id] = "synced";
      syncDiffs[item.id] = EMPTY_DIFF;
      return { kind: "pushed", backup: made };
    }
    case "remoteNewer": {
      const list = backups[item.id] ?? [];
      const head = list.find((b) => !b.beforeRestore);
      if (!head || !cur.activePath) throw "not_found";
      const hadLocal = cur.exists;
      missing.delete(expand(cur.activePath));
      let beforeRestore: PathBackup | null = null;
      if (hadLocal) {
        beforeRestore = makeBackup(expand(cur.activePath), true, 0, THIS_DEVICE, false);
        backups[item.id] = [beforeRestore, ...list];
      }
      syncStatuses[item.id] = "synced";
      syncDiffs[item.id] = EMPTY_DIFF;
      return { kind: "pulled", backup: head, beforeRestore };
    }
    case "conflict":
      return {
        kind: "conflict",
        diff: cur.diff,
        initialMismatch: cur.initialMismatch,
        remoteDevice: cur.latestBackupDevice,
        remoteAt: cur.latestBackupAt,
      };
    case "synced":
      return { kind: "alreadySynced" };
    case "missing":
    case "unsupportedOs":
      return { kind: "skipped" };
  }
}

export async function mockPathsCall(command: string, args: Record<string, unknown>, lib: Library, snapshot: () => Library): Promise<unknown> {
  seedPaths(lib);
  const items = (lib.paths ??= []);
  const find = (id: unknown) => {
    const item = items.find((p) => p.id === id);
    if (!item) throw "not_found";
    return item;
  };
  switch (command) {
    case "paths_add": {
      const added: string[] = [];
      for (const raw of args.paths as string[]) {
        const path = args.convert === false ? raw.trim() : portable(raw.trim());
        if (!path.startsWith("~") && !path.startsWith("/") && !path.includes("%") && !path.includes("$")) throw "path_not_absolute";
        if (items.some((p) => expand(p.path) === expand(path))) continue;
        const id = `p${Date.now()}${added.length}`;
        items.push({ id, path, note: "", isDir: !/\.[a-z0-9]+$/i.test(path), addedAt: new Date().toISOString(), autoSync: false });
        syncStatuses[id] = "neverBackedUp";
        added.push(id);
      }
      return { library: snapshot(), added };
    }
    case "path_edit": {
      const item = find(args.id);
      const platformOs = typeof args.platformOs === "string" ? (args.platformOs as PlatformOs) : null;
      if (platformOs && typeof args.path === "string") {
        const raw = args.path.trim();
        const map: PlatformPaths = { ...(item.platformPaths ?? {}) };
        if (!raw) {
          delete map[platformOs];
          item.platformPaths = map;
        } else {
          const text = platformOs === THIS_OS && args.convert !== false ? portable(raw) : raw;
          map[platformOs] = text;
          item.platformPaths = map;
        }
        if (platformOs === THIS_OS) {
          if (raw) {
            syncStatuses[item.id] = (backups[item.id]?.length ?? 0) > 0 ? "remoteNewer" : "neverBackedUp";
          } else {
            syncStatuses[item.id] = "unsupportedOs";
          }
        }
      } else if (typeof args.path === "string") {
        item.path = args.convert === false ? args.path.trim() : portable(args.path);
      }
      if (typeof args.note === "string") item.note = args.note.trim();
      if (typeof args.autoSync === "boolean") item.autoSync = args.autoSync;
      return snapshot();
    }
    case "paths_remove":
      lib.paths = items.filter((p) => !(args.ids as string[]).includes(p.id));
      return snapshot();
    case "path_states":
      return Object.fromEntries(items.map((item) => [item.id, state(item)]));
    case "path_backup": {
      const item = find(args.id);
      const cur = state(item);
      if (!cur.activePath) throw "path_unsupported_os";
      if (!cur.exists) throw "file_missing";
      await new Promise((r) => setTimeout(r, 400));
      const made = makeBackup(expand(cur.activePath));
      backups[item.id] = [made, ...(backups[item.id] ?? [])];
      syncStatuses[item.id] = "synced";
      syncDiffs[item.id] = EMPTY_DIFF;
      return made;
    }
    case "path_backups":
      return backups[String(args.id)] ?? [];
    case "path_restore": {
      const item = find(args.id);
      const cur = state(item);
      if (!cur.activePath) throw "path_unsupported_os";
      await new Promise((r) => setTimeout(r, 400));
      const exists = cur.exists;
      missing.delete(expand(cur.activePath));
      syncStatuses[item.id] = "synced";
      syncDiffs[item.id] = EMPTY_DIFF;
      if (!exists) return null;
      const before = makeBackup(expand(cur.activePath), true);
      backups[item.id] = [before, ...(backups[item.id] ?? [])];
      return before;
    }
    case "path_delete_backup": {
      const id = String(args.id);
      backups[id] = (backups[id] ?? []).filter((b) => b.name !== args.name);
      return backups[id];
    }
    case "path_sync": {
      const item = find(args.id);
      await new Promise((r) => setTimeout(r, 350));
      return syncOne(item);
    }
    case "path_sync_all": {
      const ids = (args.ids as string[] | null) ?? items.map((p) => p.id);
      await new Promise((r) => setTimeout(r, 400));
      const results: PathSyncBatchItem[] = ids.map((id) => {
        try {
          return { id, outcome: syncOne(find(id)), error: null };
        } catch (error) {
          return { id, outcome: null, error: String(error) };
        }
      });
      return results;
    }
    case "path_resolve_conflict": {
      const item = find(args.id);
      const cur = state(item);
      if (!cur.activePath) throw "path_unsupported_os";
      const strategy = args.strategy as ConflictStrategy;
      await new Promise((r) => setTimeout(r, 350));
      const list = backups[item.id] ?? [];
      const head = list.find((b) => !b.beforeRestore);
      if (strategy === "useLocal") {
        const made = makeBackup(expand(cur.activePath), false, 0, THIS_DEVICE, false);
        backups[item.id] = [made, ...list];
        syncStatuses[item.id] = "synced";
        syncDiffs[item.id] = EMPTY_DIFF;
        return { kind: "pushed", backup: made } satisfies SyncOutcome;
      }
      if (strategy === "useRemote") {
        if (!head) throw "not_found";
        const beforeRestore = makeBackup(expand(cur.activePath), true, 0, THIS_DEVICE, false);
        backups[item.id] = [beforeRestore, ...list];
        syncStatuses[item.id] = "synced";
        syncDiffs[item.id] = EMPTY_DIFF;
        return { kind: "pulled", backup: head, beforeRestore } satisfies SyncOutcome;
      }
      const beforeRestore = makeBackup(expand(cur.activePath), true, 0, THIS_DEVICE, false);
      const merged = makeBackup(expand(cur.activePath), false, 0, THIS_DEVICE, false);
      const conflictCopies = (syncDiffs[item.id]?.conflicts ?? []).map((name) => {
        const dot = name.lastIndexOf(".");
        const tag = head?.device || "remote";
        return dot > 0 ? `${name.slice(0, dot)}.conflict-${tag}${name.slice(dot)}` : `${name}.conflict-${tag}`;
      });
      backups[item.id] = [merged, beforeRestore, ...list];
      syncStatuses[item.id] = "synced";
      syncDiffs[item.id] = EMPTY_DIFF;
      return { kind: "merged", backup: merged, beforeRestore, conflictCopies } satisfies SyncOutcome;
    }
    case "path_check_auto_sync":
      return null;
    default:
      return null;
  }
}
