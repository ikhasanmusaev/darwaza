import { defineStore } from "pinia";
import { ref, computed, shallowReactive } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { transfersApi, type TransferProgress, type TreeEndpoint } from "../api/transfers";
import { nextStats, type TransferStats } from "../lib/transferStats";

/** Сколько передач идёт одновременно, остальные ждут в очереди (#136). */
export const DEFAULT_MAX_CONCURRENT = 3;

/** Передача, ещё не начатая: ждёт свободного места. */
export interface QueuedTransfer {
  /** Свой id очереди (`q1`…): настоящий появится, когда backend начнёт передачу. */
  id: string;
  name: string;
  kind: "upload" | "download" | "copy";
  start: () => Promise<string>;
}

/**
 * Очередь передач для панели снизу (#124).
 *
 * Состояние ведёт backend, здесь только отражение: события приходят на каждый
 * шаг и заменяют запись целиком.
 */
export const useTransfersStore = defineStore("transfers", () => {
  const items = ref<TransferProgress[]>([]);
  /** Ждут своей очереди: идут по порядку, как освобождаются места. */
  const queued = ref<QueuedTransfer[]>([]);
  /** Скорость и оставшееся время по id передачи. */
  const stats = ref<Record<string, TransferStats>>({});
  const maxConcurrent = ref(DEFAULT_MAX_CONCURRENT);
  /**
   * Как запустить передачу снова: id → запуск. Реактивная: по ней `canRetry`
   * решает, показывать ли кнопку, а запись может появиться позже события о
   * сбое.
   */
  const restarts = shallowReactive(
    new Map<string, { name: string; kind: QueuedTransfer["kind"]; start: () => Promise<string> }>(),
  );
  let queueCounter = 0;
  /** Запущенные и ещё не закончившиеся: по ним считаются места, а не по событиям — те приходят позже. */
  const live = new Set<string>();
  /** Закончились раньше, чем `start()` вернул id: в `live` их уже не добавляем. */
  const finishedEarly = new Set<string>();
  /** Запрошены у backend, id ещё не вернулся: место под них занято. */
  let starting = 0;
  let unsubscribe: UnlistenFn | null = null;

  const active = computed(() => items.value.filter((t) => t.status === "RUNNING"));
  /** Панель показывается, пока есть что показывать. */
  const visible = computed(() => items.value.length > 0 || queued.value.length > 0);

  async function init() {
    if (unsubscribe) return;
    unsubscribe = await listen<TransferProgress>("transfer:progress", (e) => {
      const incoming = e.payload;
      const i = items.value.findIndex((t) => t.id === incoming.id);
      if (i >= 0) {
        items.value[i] = incoming;
      } else {
        items.value = [...items.value, incoming];
      }
      if (incoming.status === "RUNNING") {
        stats.value = {
          ...stats.value,
          [incoming.id]: nextStats(
            stats.value[incoming.id],
            Date.now(),
            incoming.transferred,
            incoming.total,
          ),
        };
      } else {
        // Закончилась (как угодно): скорость больше не нужна, а место
        // освободилось — берём следующую из очереди.
        const { [incoming.id]: _gone, ...rest } = stats.value;
        stats.value = rest;
        if (!live.delete(incoming.id)) finishedEarly.add(incoming.id);
        pump();
      }
    });
  }

  /**
   * Запустить передачу или поставить в очередь, если места заняты. Возвращает
   * id сразу: свой (`q…`) для ожидающей, настоящий — для начатой.
   */
  async function enqueue(
    name: string,
    kind: QueuedTransfer["kind"],
    start: () => Promise<string>,
  ): Promise<string> {
    if (live.size + starting < maxConcurrent.value && queued.value.length === 0) {
      return launch(name, kind, start);
    }
    const id = `q${++queueCounter}`;
    queued.value = [...queued.value, { id, name, kind, start }];
    return id;
  }

  async function launch(
    name: string,
    kind: QueuedTransfer["kind"],
    start: () => Promise<string>,
  ): Promise<string> {
    starting += 1;
    try {
      const id = await start();
      restarts.set(id, { name, kind, start });
      if (!finishedEarly.delete(id)) live.add(id);
      return id;
    } finally {
      starting -= 1;
    }
  }

  /** Освободилось место — запускаем следующих ожидающих, пока места есть. */
  function pump() {
    while (queued.value.length > 0 && live.size + starting < maxConcurrent.value) {
      const [next, ...rest] = queued.value;
      queued.value = rest;
      void launch(next.name, next.kind, next.start)
        .catch(() => undefined)
        .finally(() => pump());
    }
  }

  async function startDownload(
    sessionId: string,
    remotePath: string,
    targetDir?: string,
  ): Promise<string> {
    return enqueue(remotePath.split("/").pop() || remotePath, "download", () =>
      transfersApi.download(sessionId, remotePath, targetDir),
    );
  }

  async function startUpload(
    sessionId: string,
    localPath: string,
    remoteDir: string,
  ): Promise<string> {
    return enqueue(localPath.split(/[\\/]/).pop() || localPath, "upload", () =>
      transfersApi.upload(sessionId, localPath, remoteDir),
    );
  }

  async function startTree(
    source: TreeEndpoint,
    sourcePath: string,
    isDir: boolean,
    target: TreeEndpoint,
    targetDir: string,
    onConflict: "rename" | "replace" = "rename",
  ): Promise<string> {
    const kind = source.kind === "remote" && target.kind === "remote" ? "copy" : source.kind === "local" ? "upload" : "download";
    return enqueue(sourcePath.split(/[\\/]/).filter(Boolean).pop() || sourcePath, kind, () =>
      transfersApi.tree(source, sourcePath, isDir, target, targetDir, onConflict),
    );
  }

  async function cancel(id: string): Promise<void> {
    // Ожидающую просто убираем из очереди: backend о ней ещё не знает.
    if (queued.value.some((q) => q.id === id)) {
      queued.value = queued.value.filter((q) => q.id !== id);
      return;
    }
    await transfersApi.cancel(id);
  }

  /**
   * Можно ли повторить: передача не удалась или отменена и запускалась этим
   * окном (параметры запуска помнит только оно). Реактивно.
   */
  function canRetry(id: string): boolean {
    const item = items.value.find((t) => t.id === id);
    if (!item || (item.status !== "FAILED" && item.status !== "CANCELLED")) return false;
    return restarts.has(id);
  }

  /**
   * Повторить не удавшуюся или отменённую передачу: старая запись убирается,
   * новая встаёт в очередь с теми же параметрами. `false` — повторять нечего.
   */
  async function retry(id: string): Promise<boolean> {
    const again = restarts.get(id);
    if (!canRetry(id) || !again) return false;
    dismiss(id);
    await enqueue(again.name, again.kind, again.start);
    return true;
  }

  /** Убрать запись из списка. Завершённые копятся, пока их не уберут. */
  function dismiss(id: string): void {
    items.value = items.value.filter((t) => t.id !== id);
    restarts.delete(id);
  }

  function dismissFinished(): void {
    items.value = items.value.filter((t) => t.status === "RUNNING");
    for (const id of [...restarts.keys()]) {
      if (!items.value.some((t) => t.id === id)) restarts.delete(id);
    }
  }

  return {
    items,
    queued,
    stats,
    maxConcurrent,
    active,
    visible,
    retry,
    canRetry,
    init,
    startDownload,
    startUpload,
    startTree,
    cancel,
    dismiss,
    dismissFinished,
  };
});
