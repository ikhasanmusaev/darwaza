import { defineStore } from "pinia";
import { ref, onScopeDispose } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { errorText } from "../lib/errors";

/** Действующее доверие агенту на одном сервере (#307). */
export interface TrustInfo {
  hostId: number;
  /** Когда кончится, Unix-миллисекунды. */
  expiresAt: number;
}

/** Быстрые сроки в окне включения, в минутах. Ядро принимает любой от 1 до 1440. */
export const TRUST_MINUTES = [15, 60, 240] as const;

const TRUST_EVENT = "agent://trust";

/**
 * «Доверие на время»: пока идёт срок, запросы агента на этом сервере проходят
 * без окна подтверждения. Включает только человек, из окна; ядро держит срок и
 * само снимает его при выходе, блокировке хранилища и смене аккаунта.
 */
export const useAgentTrustStore = defineStore("agentTrust", () => {
  const list = ref<TrustInfo[]>([]);
  const error = ref<string | null>(null);
  /** Текущее время для обратного отсчёта; тикает, только пока есть доверие. */
  const now = ref(Date.now());
  let timer: ReturnType<typeof setInterval> | null = null;

  function syncTimer() {
    if (list.value.length > 0 && timer === null) {
      timer = setInterval(() => {
        now.value = Date.now();
        // Срок вышел — убираем сразу, не дожидаясь события от ядра.
        list.value = list.value.filter((t) => t.expiresAt > now.value);
        syncTimer();
      }, 1000);
    } else if (list.value.length === 0 && timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  }

  function set(next: TrustInfo[]) {
    now.value = Date.now();
    list.value = next.filter((t) => t.expiresAt > now.value);
    syncTimer();
  }

  async function refresh(): Promise<void> {
    try {
      set(await invoke<TrustInfo[]>("agent_trust_list"));
    } catch (e) {
      // Показываем: молча пустая полоса выглядела бы как «доверия нет», хотя
      // оно может идти, а человек не видит ни отсчёта, ни «Остановить».
      error.value = errorText(e);
    }
  }

  async function subscribe(): Promise<UnlistenFn> {
    const unlisten = await listen<TrustInfo[]>(TRUST_EVENT, (e) => set(e.payload));
    await refresh();
    return () => {
      unlisten();
      if (timer !== null) {
        clearInterval(timer);
        timer = null;
      }
    };
  }

  async function grant(hostId: number, minutes: number): Promise<void> {
    error.value = null;
    try {
      const info = await invoke<TrustInfo>("agent_trust_grant", { hostId, minutes });
      set([...list.value.filter((t) => t.hostId !== hostId), info]);
    } catch (e) {
      error.value = errorText(e);
    }
  }

  async function revoke(hostId: number): Promise<void> {
    error.value = null;
    try {
      await invoke<boolean>("agent_trust_revoke", { hostId });
      set(list.value.filter((t) => t.hostId !== hostId));
    } catch (e) {
      error.value = errorText(e);
    }
  }

  onScopeDispose(() => {
    if (timer !== null) clearInterval(timer);
  });

  /** Папки и файлы, с которыми агент при доверии работает без окна. */
  const dirs = ref<string[]>([]);

  async function loadDirs(): Promise<void> {
    try {
      dirs.value = await invoke<string[]>("agent_trust_dirs_get");
    } catch (e) {
      error.value = errorText(e);
    }
  }

  /** Сохранить список; ядро проверяет каждую запись и возвращает раскрытые пути. */
  async function saveDirs(next: string[]): Promise<boolean> {
    error.value = null;
    try {
      dirs.value = await invoke<string[]>("agent_trust_dirs_set", { dirs: next });
      return true;
    } catch (e) {
      error.value = errorText(e);
      return false;
    }
  }

  return { list, error, now, dirs, refresh, subscribe, grant, revoke, loadDirs, saveDirs };
});
