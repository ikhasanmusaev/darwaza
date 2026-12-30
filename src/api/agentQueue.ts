import { invoke } from "@tauri-apps/api/core";

/**
 * Очередь задач агента по серверам (#318). Типы совпадают с Rust
 * (`src-tauri/src/agent/queue.rs`, `commands/agent_queue.rs`). Управляет ею
 * только человек: у агента нет ни одной команды, которая это умеет.
 */

export interface QueueSettings {
  enabled: boolean;
  /** Сколько подтверждённый план ждёт в очереди, секунды: 300–7200, по умолчанию 1800. */
  ttlSecs: number;
  /** Порог загрузки: `load1` на ядро, проценты (10–1000, по умолчанию 80). */
  loadPct: number;
  /** Меньше стольких процентов свободной памяти — сервер занят (1–90, по умолчанию 10). */
  ramFreePct: number;
}

/**
 * `own` — ждёт более раннюю задачу этого же агента; `light` — ждёт конца
 * короткой задачи.
 */
export type QueueReason = "busy" | "paused" | "load" | "order" | "own" | "light";

export interface QueueRunning {
  jobId: string;
  /** Замысел словами агента: только цитатой. */
  intent: string;
  steps: number;
  /** Какой шаг идёт сейчас (с 1); 0 — ещё не начат. */
  step: number;
  /** Unix-миллисекунды. */
  startedAt: number;
  client: string;
}

export interface QueueWaiting {
  jobId: string;
  intent: string;
  steps: number;
  /** Когда подтверждено, Unix-миллисекунды. */
  approvedAt: number;
  /** Сколько осталось до снятия по сроку. */
  expiresInSecs: number;
  reason: QueueReason;
  /** Короткая: идёт рядом с тяжёлой и не ждёт порога нагрузки (#333). */
  light: boolean;
  client: string;
  /** Последняя проба нагрузки сервера; `null` — ещё не мерили. */
  load: QueueLoadReading | null;
}

/** Сравнивается с порогами `loadPct` (занят, если выше) и `ramFreePct` (занят, если ниже). */
export interface QueueLoadReading {
  loadPct: number;
  ramFreePct: number;
  /** Когда измерено, Unix-миллисекунды. */
  at: number;
}

export interface QueueSnapshot {
  hostId: number;
  paused: boolean;
  /** Сервер занят действием человека (прогон «Защиты»): задачи агента ждут. */
  busyByHuman: boolean;
  /** Какое действие человека держит сервер: прогон «Защиты» или проверка. */
  humanKind: "protect" | "audit" | null;
  running: QueueRunning | null;
  /** Короткая задача, идущая рядом с тяжёлой; останавливается отдельно. */
  runningLight: QueueRunning | null;
  waiting: QueueWaiting[];
  /** Сколько мест ещё свободно (из 5). */
  freeSlots: number;
}

export interface QueueState extends QueueSnapshot {
  settings: QueueSettings;
}

export interface QueueLoad {
  load1: number;
  cores: number;
  memTotalKb: number;
  memAvailableKb: number;
}

export interface QueueAdvice {
  load: QueueLoad;
  /** Сервер слаб или нагружен: ожидание стоит включить. */
  recommended: boolean;
  pressure: "cpu" | "memory" | null;
}

/** Событие: изменилась очередь сервера (в нём `QueueSnapshot`). */
export const QUEUE_EVENT = "agent://queue";

export const agentQueueApi = {
  /** Снимки всех серверов, где что-то есть. */
  all: () => invoke<QueueSnapshot[]>("agent_queue_all"),
  get: (hostId: number) => invoke<QueueState>("agent_queue_get", { hostId }),
  set: (hostId: number, s: QueueSettings) =>
    invoke<QueueSettings>("agent_queue_set", {
      hostId,
      enabled: s.enabled,
      ttlSecs: s.ttlSecs,
      loadPct: s.loadPct,
      ramFreePct: s.ramFreePct,
    }),
  pause: (hostId: number, on: boolean) => invoke<void>("agent_queue_pause", { hostId, on }),
  /** Ждущую снимает; идущую бросает на середине, без отката. */
  cancel: (hostId: number, jobId: string) => invoke<void>("agent_queue_cancel", { hostId, jobId }),
  /**
   * Без ожидания нагрузки и вне порядка. Идущую того же веса и идущую того же
   * агента всё равно ждёт.
   */
  runNow: (hostId: number, jobId: string) => invoke<void>("agent_queue_run_now", { hostId, jobId }),
  /** Одна проба нагрузки; `null` — узнать не удалось. Открывает подключение к серверу. */
  advice: (hostId: number) => invoke<QueueAdvice | null>("agent_queue_advice", { hostId }),
};
