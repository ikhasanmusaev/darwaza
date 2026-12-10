import { defineStore } from "pinia";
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
  loading: boolean;
  error: string | null;
}

function emptyPane(): PaneState {
  return { path: "", entries: [], loading: false, error: null };
}

export const useSftpStore = defineStore("sftp", () => {
  const panes = ref<Record<string, PaneState>>({});
  /** Открыта ли панель файлов. Одна на приложение: показывается для активной сессии. */
  const panelOpen = ref(false);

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
      p.entries = await sftpApi.list(sessionId, target);
      p.path = target;
    } catch (e) {
      p.error = errMessage(e);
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
      p.entries = await sftpApi.list(sessionId, entry.path);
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

  async function download(
    sessionId: string,
    remotePath: string,
    localPath: string,
  ): Promise<number> {
    return sftpApi.download(sessionId, remotePath, localPath);
  }

  async function upload(
    sessionId: string,
    localPath: string,
    remotePath: string,
  ): Promise<number> {
    const bytes = await sftpApi.upload(sessionId, localPath, remotePath);
    await refresh(sessionId);
    return bytes;
  }

  /** Забыть состояние вкладки — вызывается при закрытии сессии. */
  function forget(sessionId: string): void {
    delete panes.value[sessionId];
  }

  return {
    panes,
    panelOpen,
    togglePanel,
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
    download,
    upload,
    forget,
  };
});
