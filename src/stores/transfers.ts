import { defineStore } from "pinia";
import { ref, computed, shallowReactive } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { transfersApi, type TransferProgress, type TreeEndpoint } from "../api/transfers";
import { nextStats, type TransferStats } from "../lib/transferStats";
import { errorText } from "../lib/errors";
import { currentSession, liveSession } from "../lib/sessionAlias";

/** Сколько передач идёт одновременно, остальные ждут в очереди (#136). */
export const DEFAULT_MAX_CONCURRENT = 3;

/** Передача, ещё не начатая: ждёт свободного места. */
export interface QueuedTransfer {
  /** Свой id очереди (`q1`…): настоящий появится, когда backend начнёт передачу. */
  id: string;
  name: string;
  kind: "upload" | "download" | "copy";
  start: () => Promise<string>;
  /** Соединение, на котором идёт передача: по нему её докачивают после обрыва (#134). */
  sessionId?: string;
  /** Все соединения, без которых она оборвётся: у копии между серверами их два. */
  ends: string[];
  /** Повтор: сколько успела прежняя попытка. Не запустится — строка покажет это же. */
  reached?: Pick<TransferProgress, "transferred" | "total">;
}

/** Код ошибки для строки передачи: полоса сама переводит `errors.…`. */
function failureCode(e: unknown): string {
  const raw = e instanceof Error ? e.message : String(e);
  return raw.startsWith("errors.") ? raw : errorText(e);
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
    new Map<
      string,
      {
        name: string;
        kind: QueuedTransfer["kind"];
        start: () => Promise<string>;
        sessionId?: string;
        ends: string[];
      }
    >(),
  );
  /** Передачи, шедшие на оборвавшемся соединении: sessionId → их id (#134). */
  const cut = new Map<string, Set<string>>();
  let queueCounter = 0;
  /**
   * Запущенные и ещё не закончившиеся (id → их соединения): по ним считаются
   * места, а не по событиям — те приходят позже.
   */
  const live = shallowReactive(new Map<string, string[]>());
  /** Закончились раньше, чем `start()` вернул id: в `live` их уже не добавляем. */
  const finishedEarly = new Set<string>();
  /** Запрошены у backend, id ещё не вернулся (их соединения): место под них занято. */
  const starting = shallowReactive(new Set<string[]>());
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
        // Упала после обрыва соединения (событие пришло позже статуса) —
        // тоже из прерванных, её докачаем.
        const lostOn = restarts.get(incoming.id)?.sessionId;
        if (incoming.status === "FAILED" && lostOn) cut.get(lostOn)?.add(incoming.id);
        const { [incoming.id]: _gone, ...rest } = stats.value;
        stats.value = rest;
        if (!live.delete(incoming.id)) finishedEarly.add(incoming.id);
        pump();
      }
    });
  }

  /** Можно начинать сразу: место свободно и никто не ждёт раньше. */
  const hasRoom = () => live.size + starting.size < maxConcurrent.value && queued.value.length === 0;

  /**
   * Запустить передачу или поставить в очередь, если места заняты. Возвращает
   * id сразу: свой (`q…`) для ожидающей, настоящий — для начатой.
   */
  async function enqueue(
    name: string,
    kind: QueuedTransfer["kind"],
    start: () => Promise<string>,
    sessionId?: string,
    ends: string[] = sessionId ? [sessionId] : [],
  ): Promise<string> {
    if (hasRoom()) {
      return launch(name, kind, start, sessionId, ends);
    }
    const id = `q${++queueCounter}`;
    queued.value = [...queued.value, { id, name, kind, start, sessionId, ends }];
    return id;
  }

  async function launch(
    name: string,
    kind: QueuedTransfer["kind"],
    start: () => Promise<string>,
    sessionId: string | undefined,
    ends: string[],
  ): Promise<string> {
    // Своя копия: в наборе передачи различаются по ней, а не по содержимому.
    const mine = [...ends];
    starting.add(mine);
    try {
      const id = await start();
      // Запись есть сразу (событие FAILED не должно её опередить), с тем номером,
      // с которым ставили; живой номер дописывается следом, не задерживая слот.
      restarts.set(id, { name, kind, start, sessionId, ends });
      if (sessionId) {
        // Помним ЖИВОЙ номер сессии: после переподключения передача идёт на
        // новом соединении, и следующий обрыв приходит с его номером (#134).
        void liveSession(sessionId).then(
          (current) => {
            const entry = restarts.get(id);
            if (entry && entry.sessionId === sessionId && current !== sessionId) {
              restarts.set(id, { ...entry, sessionId: current });
            }
          },
          () => undefined,
        );
      }
      if (!finishedEarly.delete(id)) live.set(id, mine);
      return id;
    } finally {
      starting.delete(mine);
    }
  }

  /** Освободилось место — запускаем следующих ожидающих, пока места есть. */
  function pump() {
    while (queued.value.length > 0 && live.size + starting.size < maxConcurrent.value) {
      const [next, ...rest] = queued.value;
      queued.value = rest;
      void launch(next.name, next.kind, next.start, next.sessionId, next.ends)
        .catch((e) => startFailed(next, e))
        .finally(() => pump());
    }
  }

  /**
   * Ожидавшая или повторяемая передача не запустилась: ядро о ней не знает и
   * события не пришлёт. Строка встаёт в полосу упавшей — с причиной и
   * «Повторить», иначе передача пропала бы молча.
   */
  function startFailed(t: QueuedTransfer, e: unknown): void {
    // Номер живого соединения: следующий обрыв придёт уже с ним.
    const sessionId = t.sessionId === undefined ? undefined : currentSession(t.sessionId);
    restarts.set(t.id, { name: t.name, kind: t.kind, start: t.start, sessionId, ends: t.ends });
    items.value = [
      ...items.value,
      {
        id: t.id,
        kind: t.kind,
        name: t.name,
        transferred: t.reached?.transferred ?? 0,
        total: t.reached?.total ?? null,
        status: "FAILED",
        error: failureCode(e),
      },
    ];
    // Связи нет до сих пор — продолжится вместе с прерванными, когда вернётся.
    if (sessionId) cut.get(sessionId)?.add(t.id);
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
    // Соединение берётся в момент запуска: ожидающая в очереди передача не
    // уйдёт на оборвавшееся (#134).
    const liveEnd = async (e: TreeEndpoint): Promise<TreeEndpoint> =>
      e.kind === "remote" ? { kind: "remote", sessionId: await liveSession(e.sessionId) } : e;
    // Один файл между компьютером и сервером докачивается (ядро ведёт его по
    // пути с недокачанным куском): после возврата связи запускается снова с
    // номером сессии (#134). Папки и копии между серверами сами не повторяются.
    const resumable = !isDir && kind !== "copy" && onConflict === "rename";
    const remote = source.kind === "remote" ? source : target.kind === "remote" ? target : null;
    return enqueue(
      sourcePath.split(/[\\/]/).filter(Boolean).pop() || sourcePath,
      kind,
      async () =>
        transfersApi.tree(await liveEnd(source), sourcePath, isDir, await liveEnd(target), targetDir, onConflict),
      resumable && remote ? remote.sessionId : undefined,
      [source, target].flatMap((e) => (e.kind === "remote" ? [e.sessionId] : [])),
    );
  }

  /**
   * Сколько передач оборвётся, если закрыть эти соединения: идущие и ждущие
   * очереди. Копия между двумя из них считается один раз. Реактивно: открытый
   * вопрос о вкладке пересчитывает число сам.
   */
  function busyOn(sessionIds: string[]): number {
    const closing = new Set(sessionIds.map(currentSession));
    return [...live.values(), ...starting, ...queued.value.map((q) => q.ends)].filter((ends) =>
      ends.some((id) => closing.has(currentSession(id))),
    ).length;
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
   * новая встаёт в очередь с теми же параметрами. Ошибку не бросает: не
   * запустилась — строка снова в полосе, с причиной. `false` — повторять нечего
   * или запустить не вышло.
   */
  async function retry(id: string): Promise<boolean> {
    const again = restarts.get(id);
    const item = items.value.find((t) => t.id === id);
    if (!canRetry(id) || !again || !item) return false;
    dismiss(id);
    const next: QueuedTransfer = {
      ...again,
      id: `q${++queueCounter}`,
      // Папка (ядро назвало её с «/» на конце) сама не повторяется и после
      // ручного повтора: её строка могла бы вернуться уже без «/».
      sessionId: item.name.endsWith("/") ? undefined : again.sessionId,
      reached: { transferred: item.transferred, total: item.total },
    };
    if (!hasRoom()) {
      queued.value = [...queued.value, next];
      return true;
    }
    try {
      await launch(next.name, next.kind, next.start, next.sessionId, next.ends);
      return true;
    } catch (e) {
      startFailed(next, e);
      // Место было занято на время запуска: ожидающие могли встать за ней.
      pump();
      return false;
    }
  }

  /**
   * Соединение вернулось (#134): передачи, оборвавшиеся вместе с ним,
   * запускаются снова. Только те, что запущены с номером сессии (`enqueue`
   * с четвёртым параметром) и докачиваются с места обрыва. Окно сейчас все
   * передачи ведёт через `startTree`, а деревья папок и копии между серверами
   * сами не повторяются — одноимённое место назначения дало бы дубли; у них
   * остаётся ручной «повторить». Одиночные `transfer_download`/`transfer_upload`
   * из набора команд убраны (имя с сервера строило путь без проверок).
   */
  async function resumeAfterReconnect(lostSessionId: string): Promise<void> {
    // Только те, что шли в момент обрыва: передача, не удавшаяся раньше по
    // своей причине (нет прав, нет места), сама не повторяется.
    const interrupted = cut.get(lostSessionId) ?? new Set<string>();
    cut.delete(lostSessionId);
    const failed = items.value.filter(
      (t) =>
        t.status === "FAILED" &&
        interrupted.has(t.id) &&
        restarts.get(t.id)?.sessionId === lostSessionId &&
        restarts.get(t.id)?.kind !== "copy" &&
        // Ядро называет папку с «/» на конце (`name/`): окно могло принять её
        // за файл (перетаскивание из файлового менеджера), а повтор создал бы
        // «папка (2)». Такое само не повторяется — только вручную.
        !t.name.endsWith("/"),
    );
    for (const t of failed) await retry(t.id);
  }

  /**
   * Соединение оборвалось: запомнить, какие передачи на нём шли (#134).
   * Зовётся и перед ручным «Подключиться снова»: к этому времени они уже
   * упали, поэтому к запомненным добавляем, а не заменяем их.
   */
  function noteSessionLost(sessionId: string): void {
    const interrupted = cut.get(sessionId) ?? new Set<string>();
    for (const t of items.value) {
      if (t.status === "RUNNING" && restarts.get(t.id)?.sessionId === sessionId) interrupted.add(t.id);
    }
    cut.set(sessionId, interrupted);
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
    resumeAfterReconnect,
    noteSessionLost,
    init,
    startTree,
    busyOn,
    cancel,
    dismiss,
    dismissFinished,
  };
});
