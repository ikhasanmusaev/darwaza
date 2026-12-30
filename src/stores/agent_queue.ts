import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { agentQueueApi, QUEUE_EVENT, type QueueSnapshot } from "../api/agentQueue";
import { errorText } from "../lib/errors";

/**
 * Очередь задач агента по серверам (#318): что идёт и что ждёт. Состояние
 * держит ядро, здесь только отражение: снимок сервера приходит событием
 * `agent://queue` при каждом изменении. Нужен, чтобы в списке серверов был
 * значок «в очереди N», не опрашивая каждый сервер.
 */
export const useAgentQueueStore = defineStore("agentQueue", () => {
  const byHost = ref<Record<number, QueueSnapshot>>({});
  const error = ref<string | null>(null);

  function put(snapshot: QueueSnapshot) {
    const idle =
      !snapshot.running &&
      !snapshot.runningLight &&
      snapshot.waiting.length === 0 &&
      !snapshot.paused;
    if (idle) {
      const { [snapshot.hostId]: _gone, ...rest } = byHost.value;
      byHost.value = rest;
    } else {
      byHost.value = { ...byHost.value, [snapshot.hostId]: snapshot };
    }
  }

  async function refresh(): Promise<void> {
    try {
      const all = await agentQueueApi.all();
      byHost.value = Object.fromEntries(all.map((s) => [s.hostId, s]));
      error.value = null;
    } catch (e) {
      error.value = errorText(e);
    }
  }

  async function subscribe(): Promise<UnlistenFn> {
    // Сначала подписка, потом снимок: событие, пришедшее между ними, не теряется.
    const unlisten = await listen<QueueSnapshot>(QUEUE_EVENT, (e) => put(e.payload));
    await refresh();
    return unlisten;
  }

  /** Сколько задач ждёт на сервере (идущая не считается). */
  function waitingCount(hostId: number): number {
    return byHost.value[hostId]?.waiting.length ?? 0;
  }

  function snapshotOf(hostId: number): QueueSnapshot | null {
    return byHost.value[hostId] ?? null;
  }

  /** Сколько ждёт на всех серверах. */
  const totalWaiting = computed(() =>
    Object.values(byHost.value).reduce((n, s) => n + s.waiting.length, 0),
  );

  return { byHost, error, refresh, subscribe, waitingCount, snapshotOf, totalWaiting };
});
