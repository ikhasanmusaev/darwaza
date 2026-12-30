import { defineStore } from "pinia";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { computed, ref } from "vue";
import { sftpApi, type SftpEntry } from "../api/sftp";
import type { RemoveReport, TreeStat } from "../api/transfers";
import { useSettingsStore } from "./settings";

function errMessage(e: unknown): string {
  if (e instanceof Error) return e.message;
  if (typeof e === "string") return e;
  return String(e);
}

/**
 * Состояние файлового браузера одной сессии.
 *
 * Состояние держим по sessionId: у пользователя может быть открыто несколько
 * вкладок, и переключение между ними не должно сбрасывать текущую директорию.
 */
interface PaneState {
  path: string;
  entries: SftpEntry[];
  /** Записей, скрытых из-за недопустимых имён от сервера (см. `Pane.hidden` в files.ts). */
  hidden: number;
  loading: boolean;
  error: string | null;
}

function emptyPane(): PaneState {
  return { path: "", entries: [], hidden: 0, loading: false, error: null };
}

export const useSftpStore = defineStore("sftp", () => {
  const panes = ref<Record<string, PaneState>>({});
  /** Открыта ли панель файлов. Одна на приложение: показывается для активной сессии. */
  const panelOpen = ref(false);

  /**
   * Панель идёт за папкой терминала (#133): по сессии, включает человек.
   * Работает, только если оболочка шлёт OSC 7 (`lib/shellHints.ts`).
   */
  const following = ref<Record<string, boolean>>({});
  /** Когда терминал сессии в последний раз сообщил папку (мс, `Date.now()`) и какую. */
  const cwdSeen = ref<Record<string, { at: number; path: string }>>({});
  /** Когда следование включили: от этого момента считается ожидание первого OSC 7. */
  const followingSince = ref<Record<string, number>>({});
  let unlistenCwd: UnlistenFn | null = null;

  /** Подписаться на `session:cwd`; повторный вызов ничего не делает. */
  async function initCwd(): Promise<void> {
    if (unlistenCwd) return;
    unlistenCwd = await listen<{ sessionId: string; path: string }>("session:cwd", (e) => {
      const { sessionId, path } = e.payload;
      cwdSeen.value[sessionId] = { at: Date.now(), path };
      if (following.value[sessionId] && pane(sessionId).path !== path) {
        void open(sessionId, path);
      }
    });
  }

  /** Включить или выключить следование за папкой терминала этой сессии. */
  function setFollow(sessionId: string, on: boolean): void {
    following.value[sessionId] = on;
    if (on) {
      followingSince.value[sessionId] = Date.now();
      // Уже знаем папку терминала — идём сразу.
      const seen = cwdSeen.value[sessionId];
      if (seen && pane(sessionId).path !== seen.path) void open(sessionId, seen.path);
    } else {
      delete followingSince.value[sessionId];
    }
  }

  function togglePanel(): void {
    panelOpen.value = !panelOpen.value;
  }

  function pane(sessionId: string): PaneState {
    if (!panes.value[sessionId]) {
      panes.value[sessionId] = emptyPane();
    }
    return panes.value[sessionId];
  }

  /** Открыть директорию. Пустой путь = домашняя директория пользователя. */
  async function open(sessionId: string, path?: string): Promise<void> {
    const p = pane(sessionId);
    p.loading = true;
    p.error = null;
    try {
      const target = path ?? (await sftpApi.home(sessionId));
      const listing = await sftpApi.listCounted(sessionId, target);
      p.entries = listing.entries;
      p.hidden = listing.hidden;
      p.path = target;
    } catch (e) {
      p.error = errMessage(e);
      p.hidden = 0;
    } finally {
      p.loading = false;
    }
  }

  /**
   * Войти в запись по двойному щелчку. Папка — открыть. Ссылка — попробовать
   * открыть как папку: `/var/www` часто ссылка, и без этого в неё не попасть.
   * Ссылка на файл список не отдаст — тогда тихо ничего не делаем, ошибка
   * в панели была бы непонятна. `true` — вошли.
   */
  async function enter(sessionId: string, entry: SftpEntry): Promise<boolean> {
    if (entry.kind === "dir") {
      await open(sessionId, entry.path);
      return true;
    }
    if (entry.kind !== "symlink") return false;
    const p = pane(sessionId);
    try {
      const listing = await sftpApi.listCounted(sessionId, entry.path);
      p.entries = listing.entries;
      p.hidden = listing.hidden;
      p.path = entry.path;
      p.error = null;
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Показывать ли скрытые файлы (имя с точки). Одна настройка на обе
   * файловые панели и на все серверы. По умолчанию показываем: на сервере
   * `.env` и `.ssh` нужны чаще, чем в домашней папке.
   */
  const settings = useSettingsStore();
  const showHidden = computed(() => settings.get("files.show_hidden") !== "false");
  async function setShowHidden(value: boolean): Promise<void> {
    await settings.set("files.show_hidden", value ? "true" : "false");
  }

  async function refresh(sessionId: string): Promise<void> {
    const p = pane(sessionId);
    if (!p.path) return open(sessionId);
    return open(sessionId, p.path);
  }

  async function goUp(sessionId: string): Promise<void> {
    const p = pane(sessionId);
    if (!p.path) return;
    const parent = await sftpApi.parent(p.path);
    if (parent !== p.path) await open(sessionId, parent);
  }

  async function mkdir(sessionId: string, path: string): Promise<void> {
    await sftpApi.mkdir(sessionId, path);
    await refresh(sessionId);
  }

  async function remove(
    sessionId: string,
    path: string,
    isDir: boolean,
  ): Promise<void> {
    await sftpApi.remove(sessionId, path, isDir);
    await refresh(sessionId);
  }

  /** Что внутри папки — для подтверждения удаления (#127). */
  function treeStat(sessionId: string, path: string): Promise<TreeStat> {
    return sftpApi.treeStat(sessionId, path);
  }

  /** Удалить папку со всем содержимым; список обновляется и после остановки или ошибки. */
  async function removeTree(sessionId: string, path: string, opId: string): Promise<RemoveReport> {
    try {
      return await sftpApi.removeTree(sessionId, path, opId);
    } finally {
      await refresh(sessionId);
    }
  }

  async function rename(
    sessionId: string,
    from: string,
    to: string,
  ): Promise<void> {
    await sftpApi.rename(sessionId, from, to);
    await refresh(sessionId);
  }

  /** Забыть состояние вкладки — вызывается при закрытии сессии. */
  function forget(sessionId: string): void {
    delete panes.value[sessionId];
    delete following.value[sessionId];
    delete cwdSeen.value[sessionId];
    delete followingSince.value[sessionId];
  }

  return {
    panes,
    panelOpen,
    togglePanel,
    following,
    cwdSeen,
    followingSince,
    initCwd,
    setFollow,
    pane,
    open,
    enter,
    showHidden,
    setShowHidden,
    refresh,
    goUp,
    mkdir,
    remove,
    treeStat,
    removeTree,
    rename,
    forget,
  };
});
