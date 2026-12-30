import { invoke } from "@tauri-apps/api/core";

/**
 * Состояние сервера (#320). Типы совпадают с Rust (`src-tauri/src/metrics`,
 * `commands/metrics.rs`). Проба идёт только пока открыт экран; имена
 * процессов, дисков и интерфейсов — недоверенный текст сервера (только как текст).
 */

export interface MetricPoint {
  /** Секунды Unix. */
  ts: number;
  /** Загрузка процессора, %; `null` — первая проба или сброс счётчика. */
  cpuPct: number | null;
  memUsedKb: number;
  memTotalKb: number;
  swapUsedKb: number;
  swapTotalKb: number;
  /** Средняя нагрузка за 1, 5 и 15 минут. */
  load: [number, number, number] | null;
  uptimeSecs: number | null;
  cores: number | null;
  /** Сеть суммой по интерфейсам (без `lo` и контейнерных), байт/с. */
  netRxBps: number | null;
  netTxBps: number | null;
  /** Занятость корня `/`, %. */
  diskRootPct: number | null;
}

export interface MetricDisk {
  mount: string;
  device: string;
  totalKb: number;
  usedKb: number;
  pct: number;
}

export interface MetricIface {
  name: string;
  rxBps: number | null;
  txBps: number | null;
}

export interface MetricProc {
  pid: number;
  name: string;
  cpuPct: number;
  memPct: number;
  rssKb: number;
}

/** `noTool` — на сервере нет `ps` из procps (busybox и т. п.). */
export type MetricProcs = { state: "ok"; list: MetricProc[] } | { state: "noTool" };

export interface MetricSample {
  hostId: number;
  point: MetricPoint;
  disks: MetricDisk[];
  ifaces: MetricIface[];
  /** Ядро одной строкой (`Linux 6.1.0`). */
  os: string | null;
  procsCpu: MetricProcs;
  procsMem: MetricProcs;
}

export type MetricStateName = "connecting" | "running" | "stopped" | "error";

export interface MetricState {
  hostId: number;
  state: MetricStateName;
  /** Код `errors.…` при `error`: `metricsUnsupported`, `metricsFailed`, отказ входа. */
  reason: string | null;
}

/** Минутная точка истории (без процессов, дисков и интерфейсов). */
export interface MetricHistPoint {
  ts: number;
  cpuPct: number | null;
  memUsedKb: number;
  memTotalKb: number;
  swapUsedKb: number;
  swapTotalKb: number;
  load1: number | null;
  diskRootPct: number | null;
  netRxBps: number | null;
  netTxBps: number | null;
}

export const METRICS_SAMPLE_EVENT = "metrics://sample";
export const METRICS_STATE_EVENT = "metrics://state";

/** Ключи настроек (`settings_get`/`settings_set`). */
export const METRICS_SETTINGS = {
  /** `0` — историю не писать; нет записи — писать. */
  history: "metrics.history",
  /** Сколько суток хранить, 1–90, по умолчанию 7. */
  retentionDays: "metrics.retention_days",
  /** Период пробы, секунды, 2–60, по умолчанию 5. */
  interval: "metrics.interval",
} as const;

export const metricsApi = {
  watch: (hostId: number, on: boolean) => invoke<void>("metrics_watch", { hostId, on }),
  /** Последние точки из памяти ядра (до 30 минут), чтобы экран открывался с графиком. */
  buffer: (hostId: number) => invoke<MetricPoint[]>("metrics_buffer", { hostId }),
  history: (hostId: number, rangeSecs: number) =>
    invoke<MetricHistPoint[]>("metrics_history", { hostId, rangeSecs }),
  clear: (hostId: number) => invoke<void>("metrics_clear", { hostId }),
};
