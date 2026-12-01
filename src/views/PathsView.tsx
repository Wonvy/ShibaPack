// 路径：收藏软件的配置文件夹、配置文件这类放在别处的路径，写上备注，可以备份进仓库、从备份恢复。
// 从系统把文件或文件夹拖进这一页就收藏下来。右边是详情栏：备注、路径、备份列表。

import {
  AlertTriangle,
  Archive,
  ArrowDown,
  ArrowDownUp,
  ArrowUp,
  CheckSquare,
  ChevronDown,
  Copy,
  File,
  Folder,
  FolderHeart,
  FolderOpen,
  FolderSearch,
  GitMerge,
  Laptop,
  LoaderCircle,
  MousePointerClick,
  MoreHorizontal,
  PenLine,
  Plus,
  RefreshCw,
  RotateCcw,
  SearchX,
  Trash2,
  TextCursorInput,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { prompt } from "../components/dialogs";
import { Button, Chip, ContextMenu, Dropdown, EmptyState, IconButton, type MenuEntry, Modal, Switch, cx } from "../components/ui";
import { api, pickPaths } from "../lib/api";
import { formatDate, formatSize } from "../lib/library";
import { usePrefs } from "../lib/prefs";
import {
  addPaths,
  backupPaths,
  deleteBackup,
  pathTitle,
  removePaths,
  resolveConflict,
  restoreBackup,
  syncAllPaths,
  syncPath,
  toggleAutoSync,
  usePaths,
} from "../lib/paths";
import { useApp, useLanguage, useT } from "../lib/store";
import type { PathState, PlatformOs, SavedPath } from "../lib/types";

const EMPTY: SavedPath[] = [];

export function PathsView({ detailToggle }: { detailToggle: ReactNode }) {
  const t = useT();
  const items = useApp((state) => state.library?.paths ?? EMPTY);
  const search = useApp((state) => state.search);
  const route = useApp((state) => state.route);
  const states = usePaths((state) => state.states);
  const loading = usePaths((state) => state.loading);
  const selectedId = usePaths((state) => state.selectedId);
  const selectedIds = usePaths((state) => state.selectedIds);
  const select = usePaths((state) => state.select);
  const setSelection = usePaths((state) => state.setSelection);
  const load = usePaths((state) => state.load);
  const busyAny = usePaths((state) => Object.keys(state.busy).length > 0);

  // 进来时看一遍：在不在、有几份备份。收藏的路径变了（别处加的、删的）也重新看
  const ids = items.map((item) => item.id).join(",");
  useEffect(() => {
    void load();
  }, [load, ids]);

  const list = useMemo(() => {
    const query = search.trim().toLowerCase();
    const shown = items.filter((item) => !query || [item.note, item.path, states?.[item.id]?.full ?? ""].some((text) => text.toLowerCase().includes(query)));
    return [...shown].sort((a, b) => pathTitle(a).localeCompare(pathTitle(b), undefined, { numeric: true, sensitivity: "base" }));
  }, [items, search, states]);
  const chosen = selectedIds.length > 0 ? selectedIds : selectedId ? [selectedId] : [];

  const clickRow = (id: string, event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean }) => {
    if (event.metaKey || event.ctrlKey) {
      const next = chosen.includes(id) ? chosen.filter((x) => x !== id) : [...chosen, id];
      setSelection(next, next.includes(id) ? id : (next[0] ?? null));
    } else if (event.shiftKey && selectedId && list.some((item) => item.id === selectedId)) {
      const from = list.findIndex((item) => item.id === selectedId);
      const to = list.findIndex((item) => item.id === id);
      setSelection(list.slice(Math.min(from, to), Math.max(from, to) + 1).map((item) => item.id), selectedId);
    } else {
      select(id);
    }
  };

  // ⌘ / Ctrl + A 全选，Esc 取消多选，Delete / Backspace 取消收藏
  useEffect(() => {
    if (route !== "paths") return;
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest("input, textarea, select, [contenteditable=true]")) return;
      if (document.querySelector('[role="dialog"],[role="menu"]')) return;
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "a") {
        event.preventDefault();
        setSelection(list.map((item) => item.id), selectedId ?? list[0]?.id ?? null);
      } else if (event.key === "Escape" && chosen.length > 1) {
        select(selectedId);
      } else if ((event.key === "Delete" || event.key === "Backspace") && chosen.length > 0) {
        event.preventDefault();
        void removePaths(chosen);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [route, list, selectedId, chosen, setSelection, select]);

  const filtering = search.trim() !== "";
  const pendingSync = items.some((item) => {
    const s = states?.[item.id]?.syncStatus;
    return s === "localChanged" || s === "remoteNewer" || s === "conflict";
  });

  return (
    <div className="@container flex min-h-0 flex-1 flex-col">
      <div className="flex h-11 shrink-0 items-center gap-2 border-b border-line pr-2 pl-4">
        <span className="text-[13px] font-semibold">{t("nav.paths")}</span>
        {items.length > 0 && <span className="tabular text-[12px] text-fg-3">{items.length}</span>}
        <div className="ml-auto flex items-center gap-0.5">
          <AddPathMenu>
            <IconButton label={t("paths.add")}>
              <Plus size={15} strokeWidth={1.75} />
            </IconButton>
          </AddPathMenu>
          <IconButton
            label={t("paths.syncAll")}
            disabled={items.length === 0 || busyAny}
            onClick={() => void syncAllPaths()}
            className={pendingSync ? "text-accent" : undefined}
          >
            <ArrowDownUp size={15} strokeWidth={1.75} />
          </IconButton>
          <IconButton
            label={t("paths.backupAll")}
            disabled={items.length === 0 || busyAny}
            onClick={() => void backupPaths(list.filter((item) => states?.[item.id]?.exists).map((item) => item.id))}
          >
            <Archive size={15} strokeWidth={1.75} />
          </IconButton>
          <IconButton label={t("paths.refresh")} disabled={loading} onClick={() => void load()}>
            <RefreshCw size={15} strokeWidth={1.75} className={loading ? "animate-spin" : ""} />
          </IconButton>
          {detailToggle}
        </div>
      </div>

      {items.length === 0 ? (
        <EmptyState
          icon={FolderHeart}
          title={t("paths.empty")}
          body={t("paths.emptyBody")}
          action={
            <AddPathMenu align="start">
              <Button size="sm">
                <Plus size={14} strokeWidth={1.75} aria-hidden />
                {t("paths.add")}
              </Button>
            </AddPathMenu>
          }
        />
      ) : list.length === 0 && filtering ? (
        <EmptyState icon={SearchX} title={t("lib.noMatch")} />
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto px-2 pt-1 pb-10" onClick={(event) => event.target === event.currentTarget && select(null)}>
          {list.map((item) => (
            <PathRow
              key={item.id}
              item={item}
              state={states?.[item.id]}
              selected={chosen.includes(item.id)}
              group={chosen.length > 1 && chosen.includes(item.id) ? chosen : null}
              onSelect={(event) => clickRow(item.id, event)}
            />
          ))}
          <p className="m-0 px-3 pt-3 text-center text-[12px] text-fg-4">{t("paths.dropHint")}</p>
        </div>
      )}
    </div>
  );
}

/** 添加：选文件夹、选文件，或者手动输入（可以带环境变量）。 */
function AddPathMenu({ children, align = "end" }: { children: ReactNode; align?: "start" | "end" }) {
  const t = useT();
  const attempt = useApp((state) => state.attempt);
  const convert = usePrefs((state) => state.pathsConvert);
  const pick = async (directory: boolean) => {
    const picked = await attempt(() => pickPaths(directory));
    if (picked?.length) await addPaths(picked);
  };
  const type = async () => {
    const text = await prompt({ title: t("paths.typeTitle"), label: t("paths.typeLabel"), placeholder: t("paths.typePlaceholder") });
    if (text?.trim()) await addPaths([text.trim()]);
  };
  return (
    <Dropdown
      align={align}
      items={[
        { label: t("paths.addFolder"), icon: Folder, onSelect: () => void pick(true) },
        { label: t("paths.addFile"), icon: File, onSelect: () => void pick(false) },
        { label: t("paths.addTyped"), icon: TextCursorInput, onSelect: () => void type() },
        { label: t("paths.autoConvert"), checked: convert, separated: true, onSelect: () => usePrefs.getState().set({ pathsConvert: !convert }) },
      ]}
    >
      {children}
    </Dropdown>
  );
}

function usePathMenu(item: SavedPath, state: PathState | undefined, group: string[] | null): MenuEntry[] {
  const t = useT();
  const attempt = useApp((s) => s.attempt);
  const notify = useApp((s) => s.notify);
  if (group) {
    return [
      { label: t("paths.syncAll"), icon: ArrowDownUp, onSelect: () => void syncAllPaths(group) },
      { label: t("paths.backupMany", { n: group.length }), icon: Archive, onSelect: () => void backupPaths(group) },
      { label: t("paths.removeMany", { n: group.length }), icon: Trash2, danger: true, separated: true, onSelect: () => void removePaths(group) },
    ];
  }
  const exists = state?.exists ?? false;
  const isConflict = state?.syncStatus === "conflict";
  return [
    isConflict
      ? { label: t("paths.resolveConflict"), icon: GitMerge, onSelect: () => usePaths.getState().setConflictId(item.id) }
      : {
          label: t("paths.syncNow"),
          icon: ArrowDownUp,
          disabled: !exists && state?.syncStatus !== "remoteNewer",
          onSelect: () => void syncPath(item.id),
        },
    { label: t("paths.backupNow"), icon: Archive, disabled: !exists, onSelect: () => void backupPaths([item.id]) },
    {
      label: t("paths.autoSync"),
      checked: Boolean(item.autoSync),
      separated: true,
      onSelect: () => void toggleAutoSync(item.id, !item.autoSync),
    },
    { label: t("paths.reveal"), icon: FolderSearch, disabled: !exists, separated: true, onSelect: () => void attempt(() => api.pathReveal(item.id, false)) },
    ...(state?.isDir ? [{ label: t("paths.open"), icon: FolderOpen, disabled: !exists, onSelect: () => void attempt(() => api.pathReveal(item.id, true)) }] : []),
    {
      label: t("paths.copy"),
      icon: Copy,
      onSelect: () => void attempt(() => navigator.clipboard.writeText(state?.full || item.path)).then(() => notify(t("paths.copied"))),
    },
    { label: t("paths.editNote"), icon: PenLine, separated: true, onSelect: () => void editNote(item, t) },
    { label: t("paths.editPath"), icon: TextCursorInput, onSelect: () => void editPath(item, t) },
    { label: t("paths.remove"), icon: Trash2, danger: true, separated: true, onSelect: () => void removePaths([item.id]) },
  ];
}

type T = ReturnType<typeof useT>;

async function editNote(item: SavedPath, t: T) {
  const note = await prompt({ title: t("paths.editNote"), label: t("paths.note"), initial: item.note, placeholder: t("paths.notePlaceholder"), multiline: true });
  if (note === null) return;
  await useApp.getState().apply(() => api.pathEdit(item.id, { note }));
}

async function editPath(item: SavedPath, t: T) {
  const path = await prompt({ title: t("paths.editPath"), label: t("paths.typeLabel"), initial: item.path, placeholder: t("paths.typePlaceholder") });
  if (path === null || !path.trim() || path.trim() === item.path) return;
  const ok = await useApp.getState().apply(() => api.pathEdit(item.id, { path: path.trim(), convert: usePrefs.getState().pathsConvert }));
  if (ok) await usePaths.getState().load();
}

const OS_OPTIONS: { os: PlatformOs; label: string; placeholder: string }[] = [
  { os: "windows", label: "Windows", placeholder: "%APPDATA%\\Code\\User" },
  { os: "macos", label: "macOS", placeholder: "~/Library/Application Support/Code/User" },
  { os: "linux", label: "Linux", placeholder: "~/.config/Code/User" },
];

async function editPlatformPath(item: SavedPath, os: PlatformOs, t: T) {
  const meta = OS_OPTIONS.find((o) => o.os === os)!;
  const current = item.platformPaths?.[os] ?? "";
  const next = await prompt({
    title: t("paths.platformPromptTitle", { os: meta.label }),
    label: t("paths.typeLabel"),
    initial: current,
    placeholder: meta.placeholder,
  });
  if (next === null || next.trim() === current) return;
  const ok = await useApp.getState().apply(() => api.pathEdit(item.id, { path: next.trim(), platformOs: os, convert: usePrefs.getState().pathsConvert }));
  if (ok) await usePaths.getState().load();
}

async function bindCurrentOsFolder(item: SavedPath, os: PlatformOs) {
  const picked = await useApp.getState().attempt(() => pickPaths(true));
  if (!picked?.length) return;
  const ok = await useApp.getState().apply(() => api.pathEdit(item.id, { path: picked[0], platformOs: os, convert: usePrefs.getState().pathsConvert }));
  if (ok) await usePaths.getState().load();
}

async function clearPlatformPath(item: SavedPath, os: PlatformOs) {
  const ok = await useApp.getState().apply(() => api.pathEdit(item.id, { path: "", platformOs: os }));
  if (ok) await usePaths.getState().load();
}

/**
 * 切换路径的写法：用变量（换电脑、换用户名也对得上）还是完整路径。Windows 上能用好几个变量时都列出来。
 * 选了就照写，不再自动换。
 */
function FormSwitch({ item, activePath, forms }: { item: SavedPath; activePath: string; forms: string[] }) {
  const t = useT();
  const full = forms[forms.length - 1];
  const current = forms.find((form) => form === activePath) ?? (activePath === full ? full : null);
  const usingVar = current !== full;
  const choose = async (form: string) => {
    if (form === activePath) return;
    const ok = await useApp.getState().apply(() => api.pathEdit(item.id, { path: form, convert: false }));
    if (ok) await usePaths.getState().load();
  };
  // 只有两种写法（macOS 上的 ~ 和完整路径）：一个开关；Windows 上有好几个变量可选：一个菜单
  if (forms.length === 2) {
    return (
      <label className="ml-auto flex cursor-pointer items-center gap-1.5 text-[12px] text-fg-3">
        {t("paths.useVariable")}
        <Switch checked={usingVar} label={t("paths.useVariable")} onChange={(on) => void choose(on ? forms[0] : full)} />
      </label>
    );
  }
  return (
    <span className="ml-auto">
      <Dropdown
        items={forms.map((form, index) => ({
          label: index === forms.length - 1 ? `${t("paths.fullPath")}  ${form}` : form,
          checked: form === current,
          onSelect: () => void choose(form),
        }))}
      >
        <button type="button" className="flex items-center gap-0.5 rounded px-1 text-[12px] text-fg-3 hover:bg-hover hover:text-fg">
          {usingVar ? t("paths.formVariable") : t("paths.fullPath")}
          <ChevronDown size={13} strokeWidth={1.75} aria-hidden />
        </button>
      </Dropdown>
    </span>
  );
}

/** 路径的图标：文件夹、文件；不在了或者展开不了时是警告；其他系统专属路径用中性图标。 */
function KindIcon({ item, state, size }: { item: SavedPath; state: PathState | undefined; size: number }) {
  const unsupported = state?.syncStatus === "unsupportedOs";
  const missing = state && !state.exists && !unsupported;
  const Icon = missing ? AlertTriangle : (state?.isDir ?? item.isDir) ? Folder : File;
  return (
    <span
      className={cx(
        "flex shrink-0 items-center justify-center rounded-md",
        missing
          ? "bg-[color-mix(in_srgb,var(--warning)_13%,transparent)] text-warning"
          : unsupported
            ? "bg-hover text-fg-3"
            : "bg-accent-soft text-accent",
      )}
      style={{ width: size, height: size }}
    >
      <Icon size={Math.round(size * 0.55)} strokeWidth={1.75} aria-hidden />
    </span>
  );
}

/** 同步状态小徽章。 */
function SyncBadge({ state }: { state: PathState | undefined }) {
  const t = useT();
  if (!state) return null;
  switch (state.syncStatus) {
    case "synced":
      return <Chip className="h-[18px] bg-[color-mix(in_srgb,var(--success)_13%,transparent)] px-1.5 text-success">{t("paths.sync.synced")}</Chip>;
    case "localChanged":
      return <Chip className="h-[18px] bg-accent-soft px-1.5 text-accent">{t("paths.sync.localChanged")}</Chip>;
    case "remoteNewer":
      return <Chip className="h-[18px] bg-accent-soft px-1.5 text-accent">{t("paths.sync.remoteNewer")}</Chip>;
    case "conflict":
      return <Chip className="h-[18px] bg-[color-mix(in_srgb,var(--danger)_14%,transparent)] px-1.5 text-danger">{t("paths.sync.conflict")}</Chip>;
    case "missing":
      return <Chip className="h-[18px] px-1 text-warning">{state.error ? t("paths.badVar") : t("paths.missing")}</Chip>;
    case "unsupportedOs":
      return <Chip className="h-[18px] px-1.5 text-fg-3">{t("paths.sync.unsupportedOs")}</Chip>;
    case "neverBackedUp":
      return null;
  }
}

function PathRow({
  item,
  state,
  selected,
  group,
  onSelect,
}: {
  item: SavedPath;
  state: PathState | undefined;
  selected: boolean;
  group: string[] | null;
  onSelect: (event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean }) => void;
}) {
  const t = useT();
  const language = useLanguage();
  const menu = usePathMenu(item, state, group);
  const select = usePaths((s) => s.select);
  const busy = usePaths((s) => s.busy[item.id]);
  const title = pathTitle(item);
  const busyLabel = busy === "backup" ? "paths.backingUp" : busy === "restore" ? "paths.restoring" : "paths.syncing";
  return (
    <ContextMenu items={menu}>
      <div
        role="button"
        tabIndex={0}
        aria-pressed={selected}
        onClick={onSelect}
        onContextMenu={() => !group && !selected && select(item.id)}
        onKeyDown={(event) => event.target === event.currentTarget && event.key === "Enter" && onSelect(event)}
        className={cx("group flex min-h-[50px] items-center gap-2.5 rounded-md py-1.5 pr-3 pl-2.5 transition-colors", selected ? "bg-active" : "hover:bg-hover")}
      >
        <KindIcon item={item} state={state} size={28} />
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="truncate text-[13px] font-medium">{title}</span>
            <SyncBadge state={state} />
            {item.autoSync && <Chip className="h-[18px] px-1 text-fg-2">{t("paths.sync.autoBadge")}</Chip>}
            {busy && <LoaderCircle size={12} strokeWidth={2} className="shrink-0 animate-spin text-accent" aria-label={t(busyLabel)} />}
          </div>
          <div className="truncate text-[12px] text-fg-3" title={state?.full || state?.activePath || item.path}>
            {state?.activePath || item.path}
          </div>
        </div>
        <div className="hidden shrink-0 text-right text-[12px] text-fg-3 @[420px]:block">
          {state?.lastBackup ? (
            <>
              <div className="tabular">{formatDate(state.lastBackup, language, true)}</div>
              <div className="tabular text-fg-4">
                {t("paths.backupCount", { n: state.backups, size: formatSize(state.backupSize) })}
                {state.latestBackupDevice ? ` · ${state.latestBackupDevice}` : ""}
              </div>
            </>
          ) : (
            <span className="text-fg-4">{t("paths.neverBackedUp")}</span>
          )}
        </div>
      </div>
    </ContextMenu>
  );
}

// ── 详情栏 ───────────────────────────────────────────────────

export function PathsDetail() {
  const many = usePaths((state) => state.selectedIds.length > 1);
  return many ? <PathsBatch /> : <PathSingle />;
}

function PathsBatch() {
  const t = useT();
  const ids = usePaths((state) => state.selectedIds);
  const select = usePaths((state) => state.select);
  const busy = usePaths((state) => ids.some((id) => state.busy[id]));
  return (
    <div className="flex h-full flex-col px-4 pt-4">
      <div className="flex items-center gap-2">
        <CheckSquare size={18} strokeWidth={1.75} aria-hidden className="text-accent" />
        <span className="text-[15px] font-semibold">{t("paths.selected", { n: ids.length })}</span>
      </div>
      <div className="mt-3 flex flex-col gap-2">
        <Button variant="primary" busy={busy} onClick={() => void backupPaths(ids)}>
          {!busy && <Archive size={14} strokeWidth={1.75} aria-hidden />}
          {t("paths.backupMany", { n: ids.length })}
        </Button>
        <Button onClick={() => void removePaths(ids)}>
          <Trash2 size={14} strokeWidth={1.75} aria-hidden />
          {t("paths.removeMany", { n: ids.length })}
        </Button>
        <Button variant="ghost" onClick={() => select(null)}>
          {t("batch.clear")}
        </Button>
      </div>
    </div>
  );
}

function PathSingle() {
  const t = useT();
  const language = useLanguage();
  const selectedId = usePaths((state) => state.selectedId);
  const item = useApp((state) => state.library?.paths?.find((p) => p.id === selectedId));
  const state = usePaths((s) => (selectedId ? s.states?.[selectedId] : undefined));
  const backups = usePaths((s) => (selectedId ? s.backups[selectedId] : undefined));
  const busy = usePaths((s) => (selectedId ? s.busy[selectedId] : undefined));
  const loadBackups = usePaths((s) => s.loadBackups);
  const attempt = useApp((s) => s.attempt);
  const notify = useApp((s) => s.notify);
  const [note, setNote] = useState(item?.note ?? "");

  useEffect(() => {
    if (selectedId) void loadBackups(selectedId);
  }, [selectedId, loadBackups]);
  useEffect(() => setNote(item?.note ?? ""), [item?.id, item?.note]);

  if (!item) return <EmptyState icon={MousePointerClick} title={t("paths.select")} />;

  const saveNote = () => {
    if (note.trim() !== item.note) void useApp.getState().apply(() => api.pathEdit(item.id, { note }));
  };
  const exists = state?.exists ?? false;
  const shownPath = state?.activePath || item.path;
  const portable = state?.full && state.full !== shownPath;
  const unsupported = state?.syncStatus === "unsupportedOs";

  return (
    <div className="flex h-full flex-col">
      <div className="min-h-0 flex-1 overflow-y-auto px-4 pt-4 pb-4">
        <div className="flex items-center gap-3">
          <KindIcon item={item} state={state} size={44} />
          <div className="min-w-0">
            <div className="selectable truncate text-[15px] font-semibold" title={pathTitle(item)}>
              {pathTitle(item)}
            </div>
            <div className="truncate text-[12px] text-fg-2">{t((state?.isDir ?? item.isDir) ? "paths.kindFolder" : "paths.kindFile")}</div>
          </div>
        </div>

        {unsupported && state ? (
          <div className="mt-3 rounded-lg border border-line bg-hover px-3 py-2.5 text-[12px] leading-relaxed text-fg-2">
            <div>{t("paths.unsupportedOsHint")}</div>
            <div className="mt-2 flex flex-wrap gap-2">
              <Button size="sm" onClick={() => void bindCurrentOsFolder(item, state.currentOs)}>
                <Folder size={13} strokeWidth={1.75} aria-hidden />
                {t("paths.bindCurrentOsFolder")}
              </Button>
              <Button size="sm" onClick={() => void editPlatformPath(item, state.currentOs, t)}>
                <TextCursorInput size={13} strokeWidth={1.75} aria-hidden />
                {t("paths.bindCurrentOsType")}
              </Button>
            </div>
          </div>
        ) : (
          state &&
          !state.exists &&
          state.syncStatus !== "remoteNewer" && (
            <div className="mt-3 flex gap-2 rounded-lg bg-[color-mix(in_srgb,var(--warning)_13%,transparent)] px-3 py-2 text-[12px] leading-relaxed text-warning">
              <AlertTriangle size={15} strokeWidth={1.75} aria-hidden className="mt-0.5 shrink-0" />
              <span>{state.error ? t("paths.badVarHint", { name: state.error.split(":")[1]?.trim() ?? "" }) : t("paths.missingHint")}</span>
            </div>
          )
        )}

        {state && (state.syncStatus === "localChanged" || state.syncStatus === "remoteNewer" || state.syncStatus === "conflict") && (
          <div
            className={cx(
              "mt-3 rounded-lg px-3 py-2 text-[12px] leading-relaxed",
              state.syncStatus === "conflict"
                ? "bg-[color-mix(in_srgb,var(--danger)_12%,transparent)] text-danger"
                : "bg-accent-soft text-accent",
            )}
          >
            <div className="flex items-start gap-2">
              {state.syncStatus === "conflict" ? (
                <GitMerge size={15} strokeWidth={1.75} aria-hidden className="mt-0.5 shrink-0" />
              ) : state.syncStatus === "remoteNewer" ? (
                <ArrowDown size={15} strokeWidth={1.75} aria-hidden className="mt-0.5 shrink-0" />
              ) : (
                <ArrowUp size={15} strokeWidth={1.75} aria-hidden className="mt-0.5 shrink-0" />
              )}
              <div className="min-w-0 flex-1">
                <div>
                  {t(
                    state.syncStatus === "conflict"
                      ? state.initialMismatch
                        ? "paths.syncInfo.initialMismatch"
                        : "paths.syncInfo.conflict"
                      : state.syncStatus === "remoteNewer"
                        ? "paths.syncInfo.remoteNewer"
                        : "paths.syncInfo.localChanged",
                  )}
                </div>
                <div className="mt-0.5 flex flex-wrap gap-x-2 text-[11px] opacity-90">
                  {state.latestBackupDevice && <span>{t("paths.syncInfo.fromDevice", { device: state.latestBackupDevice })}</span>}
                  <span>
                    {t("paths.syncInfo.diffSummary", {
                      added: state.diff.added,
                      modified: state.diff.modified,
                      deleted: state.diff.deleted,
                    })}
                  </span>
                </div>
                {state.diff.samples.length > 0 && (
                  <div className="mt-1 truncate font-mono text-[11px] opacity-85" title={state.diff.samples.join(", ")}>
                    {state.diff.samples.slice(0, 3).join(", ")}
                    {state.diff.samples.length > 3 ? ` +${state.diff.samples.length - 3}` : ""}
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        <div className="mt-4 flex gap-2">
          {state?.syncStatus === "conflict" ? (
            <Button variant="danger" className="flex-1" busy={busy === "sync"} disabled={Boolean(busy)} onClick={() => usePaths.getState().setConflictId(item.id)}>
              {busy !== "sync" && <GitMerge size={14} strokeWidth={1.75} aria-hidden />}
              {t("paths.resolveConflict")}
            </Button>
          ) : state?.syncStatus === "remoteNewer" ? (
            <Button variant="primary" className="flex-1" busy={busy === "sync"} disabled={Boolean(busy)} onClick={() => void syncPath(item.id)}>
              {busy !== "sync" && <ArrowDown size={14} strokeWidth={1.75} aria-hidden />}
              {t("paths.pullNow")}
            </Button>
          ) : state?.syncStatus === "localChanged" ? (
            <Button variant="primary" className="flex-1" busy={busy === "sync"} disabled={!exists || Boolean(busy)} onClick={() => void syncPath(item.id)}>
              {busy !== "sync" && <ArrowUp size={14} strokeWidth={1.75} aria-hidden />}
              {t("paths.pushNow")}
            </Button>
          ) : (
            <Button variant="primary" className="flex-1" busy={busy === "backup"} disabled={!exists || Boolean(busy)} onClick={() => void backupPaths([item.id])}>
              {busy !== "backup" && <Archive size={14} strokeWidth={1.75} aria-hidden />}
              {t("paths.backupNow")}
            </Button>
          )}
          <IconButton label={t("paths.reveal")} disabled={!exists} onClick={() => void attempt(() => api.pathReveal(item.id, false))}>
            <FolderSearch size={15} strokeWidth={1.75} />
          </IconButton>
          <IconButton
            label={t("paths.copy")}
            onClick={() => void attempt(() => navigator.clipboard.writeText(state?.full || item.path)).then(() => notify(t("paths.copied")))}
          >
            <Copy size={15} strokeWidth={1.75} />
          </IconButton>
          <Dropdown
            items={[
              { label: t("paths.backupNow"), icon: Archive, disabled: !exists || Boolean(busy), onSelect: () => void backupPaths([item.id]) },
              { label: t("paths.editPath"), icon: TextCursorInput, onSelect: () => void editPath(item, t) },
              { label: t("paths.remove"), icon: Trash2, danger: true, separated: true, onSelect: () => void removePaths([item.id]) },
            ]}
          >
            <IconButton label={t("paths.more")}>
              <MoreHorizontal size={15} strokeWidth={1.75} />
            </IconButton>
          </Dropdown>
        </div>

        <div className="mt-4 rounded-lg border border-line px-3 py-2.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[13px] font-medium">{t("paths.autoSync")}</span>
            <Switch checked={Boolean(item.autoSync)} label={t("paths.autoSync")} onChange={(on) => void toggleAutoSync(item.id, on)} />
          </div>
          <p className="m-0 mt-1 text-[12px] leading-relaxed text-fg-3">{t("paths.autoSyncHint")}</p>
        </div>

        <label className="mt-4 block text-[12px] font-medium text-fg-2" htmlFor="path-note">
          {t("paths.note")}
        </label>
        <textarea
          id="path-note"
          value={note}
          rows={2}
          placeholder={t("paths.notePlaceholder")}
          onChange={(event) => setNote(event.target.value)}
          onBlur={saveNote}
          onKeyDown={(event) => {
            if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) (event.target as HTMLTextAreaElement).blur();
          }}
          className="mt-1 w-full resize-y rounded-md border border-line-strong bg-bg px-2.5 py-1.5 text-[13px] leading-relaxed text-fg outline-none transition-colors placeholder:text-fg-3 focus:border-accent focus:ring-1 focus:ring-accent"
        />

        <div className="mt-3 flex items-center gap-2">
          <span className="text-[12px] font-medium text-fg-2">{t("paths.path")}</span>
          {state && state.activePath && state.forms.length > 1 && <FormSwitch item={item} activePath={state.activePath} forms={state.forms} />}
        </div>
        <div className="selectable mt-1 rounded-md bg-hover px-2.5 py-1.5 font-mono text-[12px] leading-relaxed break-all">{shownPath}</div>
        {portable && (
          <div className="selectable mt-1 px-0.5 text-[12px] leading-relaxed break-all text-fg-3">
            {t("paths.expanded")} {state?.full}
          </div>
        )}

        <div className="mt-4">
          <div className="text-[12px] font-medium text-fg-2">{t("paths.platformPaths")}</div>
          <div className="mt-1.5 overflow-hidden rounded-lg border border-line">
            {OS_OPTIONS.map(({ os, label }) => {
              const configured = item.platformPaths?.[os];
              const isCurrent = state?.currentOs === os;
              return (
                <div key={os} className="flex items-center gap-2 border-b border-line px-2.5 py-2 last:border-b-0">
                  <span className={cx("w-16 shrink-0 text-[12px] font-medium", isCurrent ? "text-fg" : "text-fg-2")}>{label}</span>
                  <span className="selectable min-w-0 flex-1 truncate font-mono text-[12px] text-fg-3" title={configured || undefined}>
                    {configured || t("paths.platformUnset")}
                  </span>
                  <button
                    type="button"
                    onClick={() => void editPlatformPath(item, os, t)}
                    className="shrink-0 rounded px-1.5 py-0.5 text-[12px] text-accent hover:bg-hover"
                  >
                    {configured ? t("paths.platformEdit") : t("paths.platformSet")}
                  </button>
                  {configured && (
                    <button
                      type="button"
                      onClick={() => void clearPlatformPath(item, os)}
                      className="shrink-0 rounded px-1.5 py-0.5 text-[12px] text-fg-3 hover:bg-hover hover:text-danger"
                    >
                      {t("paths.platformClear")}
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>

        <div className="mt-5 flex items-center gap-2">
          <span className="text-[12px] font-medium text-fg-2">{t("paths.backups")}</span>
          {backups && backups.length > 0 && <span className="tabular text-[12px] text-fg-3">{backups.length}</span>}
        </div>
        {backups === undefined ? (
          <div className="mt-2 text-[12px] text-fg-4">{t("paths.loading")}</div>
        ) : backups.length === 0 ? (
          <p className="m-0 mt-1.5 text-[12px] leading-relaxed text-fg-3">{t("paths.noBackups")}</p>
        ) : (
          <div className="mt-1.5 overflow-hidden rounded-lg border border-line">
            {backups.map((backup) => (
              <div key={backup.name} className="group flex items-center gap-2 border-b border-line px-3 py-2 last:border-b-0">
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5">
                    <span className="tabular text-[13px]">{formatDate(backup.createdAt, language, true)}</span>
                    {backup.beforeRestore && <Chip className="h-[18px] px-1">{t("paths.beforeRestore")}</Chip>}
                    {backup.auto && <Chip className="h-[18px] px-1">{t("paths.autoBackup")}</Chip>}
                  </div>
                  <div className="tabular text-[12px] text-fg-3">
                    {t("paths.backupFacts", { size: formatSize(backup.size), n: backup.files })}
                    {backup.device && <span> · {backup.device}</span>}
                    {backup.skippedCount > 0 && <span className="text-warning"> · {t("paths.skipped", { n: backup.skippedCount })}</span>}
                  </div>
                </div>
                <IconButton label={t("paths.restore")} disabled={Boolean(busy)} onClick={() => void restoreBackup(item.id, backup)}>
                  <RotateCcw size={15} strokeWidth={1.75} />
                </IconButton>
                <Dropdown
                  items={[
                    { label: t("paths.revealBackup"), icon: FolderSearch, onSelect: () => void attempt(() => api.pathRevealBackup(item.id, backup.name)) },
                    { label: t("paths.deleteBackup"), icon: Trash2, danger: true, separated: true, onSelect: () => void deleteBackup(item.id, backup) },
                  ]}
                >
                  <IconButton label={t("paths.more")}>
                    <MoreHorizontal size={15} strokeWidth={1.75} />
                  </IconButton>
                </Dropdown>
              </div>
            ))}
          </div>
        )}
        <p className="m-0 mt-2 text-[12px] leading-relaxed text-fg-4">{t("paths.backupWhere")}</p>
      </div>
    </div>
  );
}

/** 同步冲突解决弹窗：提供智能合并、以仓库为准、以本机为准三种策略。 */
export function PathConflictDialog() {
  const t = useT();
  const conflictId = usePaths((s) => s.conflictId);
  const setConflictId = usePaths((s) => s.setConflictId);
  const item = useApp((s) => s.library?.paths?.find((p) => p.id === conflictId));
  const state = usePaths((s) => (conflictId ? s.states?.[conflictId] : undefined));
  const busy = usePaths((s) => (conflictId ? s.busy[conflictId] : undefined));

  if (!conflictId || !item || !state) return null;
  const conflicts = state.diff.conflicts;
  const isDir = state.isDir ?? item.isDir;

  return (
    <Modal open onClose={() => setConflictId(null)} title={t("paths.conflict.title", { name: pathTitle(item) })} width={480}>
      <p className="m-0 text-[13px] leading-relaxed text-fg-2">
        {t(state.initialMismatch ? "paths.conflict.bodyInitial" : "paths.conflict.bodyBoth")}
      </p>
      <div className="selectable mt-2 rounded-md bg-hover px-2.5 py-1.5 font-mono text-[12px] break-all text-fg-3">
        {state.full || item.path}
      </div>
      {state.latestBackupDevice && (
        <div className="mt-2 flex items-center gap-1.5 text-[12px] text-fg-3">
          <Laptop size={13} strokeWidth={1.75} aria-hidden />
          <span>{t("paths.conflict.remoteFrom", { device: state.latestBackupDevice })}</span>
        </div>
      )}
      {conflicts.length > 0 && (
        <div className="mt-3">
          <div className="text-[12px] font-medium text-fg-2">{t("paths.conflict.files", { n: conflicts.length })}</div>
          <div className="mt-1 max-h-28 overflow-y-auto rounded-md border border-line bg-bg px-2.5 py-1.5 font-mono text-[12px] leading-relaxed text-fg-2">
            {conflicts.map((name) => (
              <div key={name} className="truncate">
                {name}
              </div>
            ))}
          </div>
        </div>
      )}
      <div className="mt-4 flex flex-col gap-2">
        {isDir && (
          <button
            type="button"
            disabled={Boolean(busy)}
            onClick={() => void resolveConflict(item.id, "merge")}
            className="rounded-lg border border-accent bg-accent-soft px-3 py-2.5 text-left transition-colors hover:bg-[color-mix(in_srgb,var(--accent)_18%,transparent)] disabled:opacity-50"
          >
            <div className="flex items-center gap-2 text-[13px] font-semibold text-accent">
              <GitMerge size={14} strokeWidth={1.75} aria-hidden />
              <span>{t("paths.conflict.mergeTitle")}</span>
            </div>
            <div className="mt-1 text-[12px] leading-relaxed text-fg-2">{t("paths.conflict.mergeDesc")}</div>
          </button>
        )}
        <button
          type="button"
          disabled={Boolean(busy)}
          onClick={() => void resolveConflict(item.id, "useRemote")}
          className="rounded-lg border border-line-strong bg-hover px-3 py-2.5 text-left transition-colors hover:bg-active disabled:opacity-50"
        >
          <div className="flex items-center gap-2 text-[13px] font-medium text-fg">
            <ArrowDown size={14} strokeWidth={1.75} aria-hidden />
            <span>{t("paths.conflict.useRemoteTitle")}</span>
          </div>
          <div className="mt-1 text-[12px] leading-relaxed text-fg-3">{t("paths.conflict.useRemoteDesc")}</div>
        </button>
        <button
          type="button"
          disabled={Boolean(busy)}
          onClick={() => void resolveConflict(item.id, "useLocal")}
          className="rounded-lg border border-line-strong bg-hover px-3 py-2.5 text-left transition-colors hover:bg-active disabled:opacity-50"
        >
          <div className="flex items-center gap-2 text-[13px] font-medium text-fg">
            <ArrowUp size={14} strokeWidth={1.75} aria-hidden />
            <span>{t("paths.conflict.useLocalTitle")}</span>
          </div>
          <div className="mt-1 text-[12px] leading-relaxed text-fg-3">{t("paths.conflict.useLocalDesc")}</div>
        </button>
      </div>
    </Modal>
  );
}
