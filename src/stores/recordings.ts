import { defineStore } from "pinia";
import { ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  recordingsApi,
  type RecordingChangedPayload,
  type RecordingFile,
} from "../api/recordings";

function errMessage(e: unknown): string {
  if (e instanceof Error) return e.message;
  if (typeof e === "string") return e;
  return String(e);
}

export const useRecordingsStore = defineStore("recordings", () => {
  const files = ref<RecordingFile[]>([]);
  const dir = ref<string>("");
  const loading = ref(false);
  /** Байт во всей папке записей; `null` — посчитать не удалось. */
  const totalBytes = ref<number | null>(null);
  const error = ref<string | null>(null);

  /**
   * Какие сессии сейчас пишутся: sessionId → путь к файлу.
   *
   * Состояние живёт в backend (рекордер открыт внутри задачи сессии), здесь
   * держим отражение, чтобы кнопка знала, что показывать.
   */
  const active = ref<Record<string, string>>({});

  async function refreshTotal() {
    try {
      totalBytes.value = await recordingsApi.totalSize();
    } catch {
      totalBytes.value = null;
    }
  }

  async function refresh() {
    loading.value = true;
    error.value = null;
    try {
      files.value = await recordingsApi.list();
      dir.value = await recordingsApi.dir();
      await refreshTotal();
    } catch (e) {
      error.value = errMessage(e);
    } finally {
      loading.value = false;
    }
  }

  function isRecording(sessionId: string): boolean {
    return !!active.value[sessionId];
  }

  /**
   * Сессии, чью запись начали кнопкой. Только такие продолжаются после
   * переподключения: автозапись новой сессии ядро решает само по настройкам
   * (выключили «Записывать все сеансы» — новая сессия писаться не должна).
   */
  const byButton = new Set<string>();

  async function start(sessionId: string): Promise<string> {
    const path = await recordingsApi.start(sessionId);
    active.value = { ...active.value, [sessionId]: path };
    byButton.add(sessionId);
    return path;
  }

  async function stop(sessionId: string): Promise<string> {
    const path = await recordingsApi.stop(sessionId);
    byButton.delete(sessionId);
    const next = { ...active.value };
    delete next[sessionId];
    active.value = next;
    await refresh();
    return path;
  }

  /** По имени файла (`RecordingFile.name`). */
  async function remove(name: string): Promise<void> {
    await recordingsApi.remove(name);
    files.value = files.value.filter((f) => f.name !== name);
    await refreshTotal();
  }

  /** Сессии, чья запись шла, когда они закрылись: после переподключения её продолжают. */
  const interrupted = new Set<string>();

  /** Сессия закрылась — запись backend закрыл сам, снимаем отметку. */
  function forget(sessionId: string): void {
    if (!active.value[sessionId]) return;
    if (byButton.delete(sessionId)) interrupted.add(sessionId);
    const next = { ...active.value };
    delete next[sessionId];
    active.value = next;
  }

  /**
   * После переподключения: у прежней сессии запись шла — новая сессия
   * продолжает её НОВЫМ файлом (старый закрыт вместе с обрывом). Если новую
   * сессию уже пишет автозапись, ничего не делаем.
   */
  async function resumeAfterReconnect(oldId: string, newId: string): Promise<void> {
    if (!interrupted.delete(oldId) || active.value[newId]) return;
    try {
      await start(newId);
    } catch (e) {
      error.value = errMessage(e);
    }
  }

  /** Отражение того, что ядро пишет сейчас: при запуске и по событиям (автозапись тоже). */
  async function loadActive(): Promise<void> {
    const running = await recordingsApi.active();
    active.value = Object.fromEntries(running.map((r) => [r.sessionId, r.path]));
  }

  async function subscribe(): Promise<UnlistenFn> {
    const unlisten = await listen<RecordingChangedPayload>("recording://changed", (e) => {
      const { sessionId, active: on, path, reason } = e.payload;
      // Кончилась вместе с сессией: кнопочную запись после переподключения продолжают.
      if (reason === "session_closed" && byButton.delete(sessionId)) interrupted.add(sessionId);
      if (on && path) {
        active.value = { ...active.value, [sessionId]: path };
        if (reason === "manual") byButton.add(sessionId);
        else byButton.delete(sessionId);
      } else {
        byButton.delete(sessionId);
        const next = { ...active.value };
        delete next[sessionId];
        active.value = next;
      }
      // Файл появился или закрылся: список и длительность устарели.
      void refresh();
    });
    await loadActive();
    return unlisten;
  }

  return {
    files,
    dir,
    active,
    loading,
    totalBytes,
    error,
    refresh,
    isRecording,
    start,
    stop,
    remove,
    forget,
    resumeAfterReconnect,
    loadActive,
    subscribe,
  };
});
