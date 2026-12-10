import { defineStore } from "pinia";
import { ref } from "vue";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { fileEditApi, type EditInfo } from "../api/file_edit";
import { errorText } from "../lib/errors";

/**
 * Правки файлов сервера в своём редакторе (#132). Стор держит список идущих
 * правок и их состояние; кнопку «Править» и строку состояния рисует панель.
 */
export const useFileEditStore = defineStore("file_edit", () => {
  /** id → состояние. */
  const edits = ref<Record<string, EditInfo>>({});
  const error = ref<string | null>(null);
  let unlisten: UnlistenFn | null = null;

  async function init() {
    if (unlisten) return;
    unlisten = await fileEditApi.onChange((info) => {
      edits.value = { ...edits.value, [info.id]: info };
    });
    for (const info of await fileEditApi.list()) {
      edits.value = { ...edits.value, [info.id]: info };
    }
  }

  /** Открыть файл сервера в редакторе. `false` — не вышло, причина в `error`. */
  async function open(sessionId: string, remotePath: string): Promise<boolean> {
    error.value = null;
    try {
      const info = await fileEditApi.open(sessionId, remotePath);
      edits.value = { ...edits.value, [info.id]: info };
      return true;
    } catch (e) {
      error.value = errorText(e);
      return false;
    }
  }

  const resolve = (id: string, overwrite: boolean) => fileEditApi.resolve(id, overwrite);

  /** Закончить правку и убрать запись. */
  async function stop(id: string) {
    await fileEditApi.stop(id).catch(() => false);
    const { [id]: _gone, ...rest } = edits.value;
    edits.value = rest;
  }

  return { edits, error, init, open, resolve, stop };
});
