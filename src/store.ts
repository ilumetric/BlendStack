import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api, errorText } from "./lib/api";
import { buildName } from "./lib/naming";
import { resolveLanguage, translate } from "./i18n/core";
import type {
  AppNotification,
  AppUpdate,
  BlendHandler,
  BuildList,
  DownloadTask,
  FileSection,
  InstalledBuild,
  NewsList,
  RecentFile,
  RemoteBuild,
  RemoteChannel,
  Settings,
  SystemInfo,
} from "./lib/types";

export type Tab = "library" | "builds" | "news" | "chat";
export type ToastTone = "info" | "success" | "error";

export interface Toast {
  id: number;
  text: string;
  tone: ToastTone;
  action?: { label: string; run: () => void };
}

interface Remote {
  list: BuildList | null;
  loading: boolean;
}

type SeenKey = RemoteChannel | "news";

interface Store {
  booted: boolean;
  system: SystemInfo | null;
  settings: Settings | null;
  lang: string;
  installed: InstalledBuild[];
  remote: Record<RemoteChannel, Remote>;
  news: { list: NewsList | null; loading: boolean };
  downloads: Record<string, DownloadTask>;
  notifications: AppNotification[];
  /** Library file lists; missing until loaded, `null` for a folder that can't be read. */
  files: Partial<Record<FileSection, RecentFile[] | null>>;
  fileSection: FileSection;
  setFileSection(section: FileSection): void;
  /** Adds folders to the Library and shows the first of them. */
  addFolders(paths: string[]): Promise<void>;
  removeFolder(path: string): Promise<void>;
  /** By `thumbKey`. */
  thumbs: Record<string, string | null>;
  tab: Tab;
  buildsChannel: RemoteChannel;
  settingsOpen: boolean;
  openFiles: string[];
  toasts: Toast[];
  seen: Record<SeenKey, number>;
  /** Value of `seen` before the current visit; newer items get a "New" badge. */
  prevSeen: Record<SeenKey, number>;
  focusBuild: string | null;
  chatUnread: number;
  /** Blend Stack and .blend files (Windows). */
  blendHandler: BlendHandler;
  /** Newer Blend Stack release, once a check has found one. */
  appUpdate: AppUpdate | null;
  /** When GitHub was last asked (ms); 0 before the first check. */
  appUpdateChecked: number;
  appUpdateChecking: boolean;
  /** Download progress 0…1 while the update installs. */
  appUpdateProgress: number | null;
  checkAppUpdate(manual?: boolean): Promise<void>;
  installAppUpdate(): Promise<void>;
  associateBlendFiles(build: InstalledBuild): Promise<void>;
  setBlendHandler(enabled: boolean): Promise<void>;

  boot(): Promise<void>;
  setTab(tab: Tab): void;
  setBuildsChannel(channel: RemoteChannel): void;
  setSettingsOpen(open: boolean): void;
  refreshInstalled(): Promise<void>;
  loadBuilds(channel: RemoteChannel, force?: boolean): Promise<void>;
  loadNews(force?: boolean): Promise<void>;
  loadRecent(): Promise<void>;
  loadThumb(file: RecentFile): void;
  patchSettings(patch: Partial<Settings>): Promise<void>;
  download(build: RemoteBuild, replaces?: string | null): Promise<void>;
  cancelDownload(id: string): Promise<void>;
  /** Resolves to whether Blender started. */
  launch(build: InstalledBuild, file?: string | null): Promise<boolean>;
  removeBuild(build: InstalledBuild): Promise<void>;
  importBuild(path: string): Promise<void>;
  queueFiles(paths: string[]): void;
  toast(text: string, tone?: ToastTone, action?: Toast["action"]): void;
  dismissToast(id: number): void;
  markSeen(key: SeenKey): void;
  showBuild(channel: RemoteChannel, buildId: string | null): void;
}

const SEEN_KEY = "blendstack.seen";

function loadSeen(): Record<SeenKey, number> {
  const now = Date.now() / 1000;
  const fresh = { stable: now, daily: now, experimental: now, news: now };
  try {
    const raw = localStorage.getItem(SEEN_KEY);
    if (raw) return { ...fresh, ...JSON.parse(raw) };
    localStorage.setItem(SEEN_KEY, JSON.stringify(fresh));
  } catch {
    // Storage unavailable: badges simply start empty.
  }
  return fresh;
}

/** Builds of a channel that appeared since it was last looked at. */
export function countNew(s: Pick<Store, "remote" | "seen">, channel: RemoteChannel): number {
  let count = 0;
  for (const b of s.remote[channel].list?.builds ?? []) if (b.date > s.seen[channel]) count++;
  return count;
}

/** A saved file gets a new thumbnail. */
export const thumbKey = (file: RecentFile) => `${file.modified}|${file.path}`;

export const folderSection = (path: string): FileSection => `folder:${path}`;

/** Keeps the old value when a reload brought the same data, so nothing redraws. */
function unchanged<T>(before: T, after: T): T {
  return JSON.stringify(before) === JSON.stringify(after) ? before : after;
}

let toastId = 0;
let booting = false;
const thumbRequests = new Set<string>();

export const useStore = create<Store>((set, get) => {
  const tr = (key: Parameters<typeof translate>[1], vars?: Record<string, string | number>) =>
    translate(get().lang, key, vars);
  const nameOf = (b: InstalledBuild | RemoteBuild) => buildName(b, tr, get().settings?.labels);
  const fail = (e: unknown) => get().toast(errorText(e), "error");

  function upsertTask(task: DownloadTask) {
    const previous = get().downloads[task.id];
    set((s) => ({ downloads: { ...s.downloads, [task.id]: task } }));
    if (previous?.state === task.state) return;
    if (task.state === "done") get().toast(tr("toast.installed", { name: nameOf(task.build) }), "success");
    if (task.state === "failed")
      get().toast(`${tr("toast.failed", { name: nameOf(task.build) })}: ${task.error ?? ""}`, "error");
  }

  return {
    booted: false,
    system: null,
    settings: null,
    lang: resolveLanguage(undefined),
    installed: [],
    remote: {
      stable: { list: null, loading: false },
      daily: { list: null, loading: false },
      experimental: { list: null, loading: false },
    },
    news: { list: null, loading: false },
    downloads: {},
    notifications: [],
    files: {},
    fileSection: "recent",
    thumbs: {},
    tab: "library",
    buildsChannel: "stable",
    settingsOpen: false,
    openFiles: [],
    toasts: [],
    seen: loadSeen(),
    prevSeen: loadSeen(),
    focusBuild: null,
    chatUnread: 0,
    blendHandler: { registered: false, active: false },
    appUpdate: null,
    appUpdateChecked: 0,
    appUpdateChecking: false,
    appUpdateProgress: null,

    async boot() {
      // React StrictMode mounts twice in development; listeners must register once.
      if (booting) return;
      booting = true;
      // Before anything is read, so no change in between is missed.
      void listen<DownloadTask>("download:progress", (e) => upsertTask(e.payload));
      void listen("library:changed", () => void get().refreshInstalled());
      void listen<Settings>("settings:changed", (e) =>
        set({ settings: e.payload, lang: resolveLanguage(e.payload.language) }),
      );
      void listen("notifications:changed", async () => set({ notifications: await api.notifications() }));
      void listen<RemoteChannel>("builds:updated", async (e) => {
        const list = await api.cachedBuilds(e.payload);
        set((s) => ({ remote: { ...s.remote, [e.payload]: { ...s.remote[e.payload], list } } }));
      });
      void listen("files:opened", async () => get().queueFiles(await api.takePendingFiles()));
      void listen<number>("chat:unread", (e) => set({ chatUnread: e.payload }));
      void listen("chat:open", () => get().setTab("chat"));
      void listen<AppUpdate>("app-update:available", (e) =>
        set({ appUpdate: e.payload, appUpdateChecked: Date.now() }),
      );
      void listen<number>("app-update:progress", (e) => set({ appUpdateProgress: e.payload }));

      const boot = await api.bootstrap();
      set({
        booted: true,
        system: boot.system,
        settings: boot.settings,
        lang: resolveLanguage(boot.settings.language),
        installed: boot.installed,
        downloads: Object.fromEntries(boot.downloads.map((d) => [d.id, d])),
        notifications: boot.notifications,
      });
      if (boot.justUpdated) get().toast(tr("toast.appUpdated", { version: boot.system.appVersion }), "success");

      // Instant first paint from disk caches, then refresh in the background.
      const channels: RemoteChannel[] = ["stable", "daily", "experimental"];
      await Promise.all([
        ...channels.map(async (c) => {
          const cached = await api.cachedBuilds(c);
          if (cached.fetchedAt) set((s) => ({ remote: { ...s.remote, [c]: { ...s.remote[c], list: cached } } }));
        }),
        api.cachedNews().then((news) => {
          if (news.fetchedAt) set((s) => ({ news: { ...s.news, list: news } }));
        }),
      ]);

      get().queueFiles(await api.takePendingFiles());
      const refreshHandler = async () => set({ blendHandler: await api.blendHandler() });
      void refreshHandler();
      void listen("association:changed", refreshHandler);
      // The user may confirm Blend Stack for .blend files in Windows meanwhile.
      window.addEventListener("focus", () => void refreshHandler());
      void get().loadBuilds("stable");
      void get().loadBuilds("daily");
      void get().loadRecent();
    },

    setTab(tab) {
      set({ tab });
      if (tab === "news") {
        void get().loadNews();
        get().markSeen("news");
      }
      if (tab === "builds") get().markSeen(get().buildsChannel);
      if (tab === "library") void get().loadRecent();
    },

    setBuildsChannel(channel) {
      set({ buildsChannel: channel });
      get().markSeen(channel);
      if (!get().remote[channel].list || get().remote[channel].list?.error) void get().loadBuilds(channel);
    },

    setSettingsOpen(open) {
      set({ settingsOpen: open });
    },

    async refreshInstalled() {
      try {
        const installed = await api.installed();
        set((s) => ({ installed: unchanged(s.installed, installed) }));
      } catch (e) {
        fail(e);
      }
    },

    async loadBuilds(channel, force = false) {
      set((s) => ({ remote: { ...s.remote, [channel]: { ...s.remote[channel], loading: true } } }));
      try {
        const list = await api.builds(channel, force);
        set((s) => ({ remote: { ...s.remote, [channel]: { list, loading: false } } }));
      } catch (e) {
        set((s) => ({ remote: { ...s.remote, [channel]: { ...s.remote[channel], loading: false } } }));
        fail(e);
      }
    },

    async loadNews(force = false) {
      set((s) => ({ news: { ...s.news, loading: true } }));
      try {
        const list = await api.news(force);
        set({ news: { list, loading: false } });
      } catch (e) {
        set((s) => ({ news: { ...s.news, loading: false } }));
        fail(e);
      }
    },

    async loadRecent() {
      const section = get().fileSection;
      let list: RecentFile[] | null;
      try {
        list = await (section.startsWith("folder:")
          ? api.folderFiles(section.slice("folder:".length))
          : api.recentFiles(section));
      } catch {
        list = [];
      }
      set((s) => ({ files: { ...s.files, [section]: unchanged(s.files[section], list) } }));
    },

    setFileSection(section) {
      set({ fileSection: section });
      void get().loadRecent();
    },

    async addFolders(paths) {
      if (!paths.length) return;
      const known = get().settings?.fileFolders ?? [];
      const added = paths.filter((p) => !known.some((f) => f.path === p));
      if (added.length)
        await get().patchSettings({ fileFolders: [...known, ...added.map((path) => ({ path, name: "" }))] });
      get().setFileSection(folderSection(paths[0]));
    },

    async removeFolder(path) {
      const section = folderSection(path);
      if (get().fileSection === section) get().setFileSection("recent");
      const fileFolders = (get().settings?.fileFolders ?? []).filter((f) => f.path !== path);
      await get().patchSettings({ fileFolders });
      set((s) => {
        const files = { ...s.files };
        delete files[section];
        return { files };
      });
    },

    loadThumb(file) {
      const key = thumbKey(file);
      if (thumbRequests.has(key)) return;
      thumbRequests.add(key);
      const done = (data: string | null) => set((s) => ({ thumbs: { ...s.thumbs, [key]: data } }));
      api.thumbnail(file.path).then(done, () => done(null));
    },

    async patchSettings(patch) {
      const before = get().settings;
      if (before) set({ settings: { ...before, ...patch } });
      if (patch.language !== undefined) set({ lang: resolveLanguage(patch.language) });
      try {
        const saved = await api.updateSettings(patch);
        set({ settings: saved });
        if (patch.theme !== undefined || patch.translucency !== undefined || patch.libraryPath !== undefined) {
          set({ system: await api.systemInfo() });
        }
      } catch (e) {
        if (before) set({ settings: before });
        fail(e);
      }
    },

    async download(build, replaces = null) {
      try {
        upsertTask(await api.startDownload(build, replaces));
      } catch (e) {
        fail(e);
      }
    },

    async cancelDownload(id) {
      await api.cancelDownload(id).catch(fail);
    },

    async launch(build, file = null) {
      try {
        await api.launch(build.id, file);
        get().toast(tr("toast.launching", { name: nameOf(build) }), "info");
        return true;
      } catch (e) {
        fail(e);
        return false;
      }
    },

    async removeBuild(build) {
      try {
        await api.deleteBuild(build.id);
        get().toast(tr("toast.deleted", { name: nameOf(build) }), "info");
      } catch (e) {
        fail(e);
      }
    },

    async importBuild(path) {
      try {
        const b = await api.importBuild(path);
        get().toast(tr("toast.imported", { name: nameOf(b) }), "success");
      } catch (e) {
        fail(e);
      }
    },

    async associateBlendFiles(build) {
      try {
        await api.registerBlendFiles(build.id);
        get().toast(tr("toast.associated", { name: nameOf(build) }), "success");
      } catch (e) {
        fail(e);
      }
    },

    async setBlendHandler(enabled) {
      try {
        const handler = await api.setBlendHandler(enabled);
        set({ blendHandler: handler });
        if (handler.active) get().toast(tr("toast.blendHandler"), "success");
        else if (handler.registered)
          get().toast(tr("toast.blendHandler.confirm"), "info", {
            label: tr("settings.defaultApps"),
            run: () => void api.openDefaultApps(),
          });
      } catch (e) {
        fail(e);
        const handler = await api.blendHandler().catch(() => null);
        if (handler) set({ blendHandler: handler });
      }
    },

    queueFiles(paths) {
      if (paths.length) set((s) => ({ openFiles: [...s.openFiles, ...paths] }));
    },

    toast(text, tone = "info", action) {
      const id = ++toastId;
      set((s) => ({ toasts: [...s.toasts.slice(-3), { id, text, tone, action }] }));
      window.setTimeout(() => get().dismissToast(id), tone === "error" ? 6500 : 3500);
    },

    dismissToast(id) {
      set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
    },

    markSeen(key) {
      const prevSeen = { ...get().prevSeen, [key]: get().seen[key] };
      const seen = { ...get().seen, [key]: Date.now() / 1000 };
      set({ seen, prevSeen });
      try {
        localStorage.setItem(SEEN_KEY, JSON.stringify(seen));
      } catch {
        // ignore
      }
    },

    async checkAppUpdate(manual = false) {
      if (get().appUpdateChecking) return;
      set({ appUpdateChecking: true });
      try {
        set({ appUpdate: await api.checkAppUpdate(), appUpdateChecked: Date.now() });
      } catch (e) {
        // A background check stays quiet: offline or rate-limited is not news.
        if (manual) fail(e);
      } finally {
        set({ appUpdateChecking: false });
      }
    },

    async installAppUpdate() {
      if (get().appUpdateProgress !== null) return;
      set({ appUpdateProgress: 0 });
      try {
        // On success the app restarts into the new version and never returns here.
        await api.installAppUpdate();
      } catch (e) {
        set({ appUpdateProgress: null });
        fail(e);
      }
    },

    showBuild(channel, buildId) {
      set({ tab: "builds", buildsChannel: channel, focusBuild: buildId });
      get().markSeen(channel);
      void get().loadBuilds(channel);
    },
  };
});

// The store owns the IPC listeners; hot-swapping it would leave the UI un-booted.
if (import.meta.hot) import.meta.hot.accept(() => window.location.reload());
