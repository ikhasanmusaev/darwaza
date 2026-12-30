import { defineStore } from "pinia";
import { reactive, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  METRICS_SAMPLE_EVENT,
  METRICS_STATE_EVENT,
  metricsApi,
  type MetricHistPoint,
  type MetricPoint,
  type MetricSample,
  type MetricState,
} from "../api/metrics";
import { errorText } from "../lib/errors";

/** Сколько точек держим в окне на хост (30 минут при шаге 5 с). */
const KEEP = 360;

export interface HostMetrics {
  state: MetricState["state"];
  reason: string | null;
  /** Последняя проба целиком (диски, интерфейсы, процессы). */
  last: MetricSample | null;
  /** Точки для графика, от старых к новым. */
  points: MetricPoint[];
}

function empty(): HostMetrics {
  return { state: "stopped", reason: null, last: null, points: [] };
}

/**
 * Состояние сервера (#320). Исключений стор не бросает: ошибка — в `error`.
 * Подписку `subscribe()` включает Layout один раз.
 */
export const useMetricsStore = defineStore("metrics", () => {
  const byHost = reactive<Record<number, HostMetrics>>({});
  const error = ref<string | null>(null);

  function forHost(hostId: number): HostMetrics {
    if (!byHost[hostId]) byHost[hostId] = empty();
    return byHost[hostId];
  }

  /** Экран открыт: взять буфер ядра и включить опрос. */
  async function open(hostId: number): Promise<void> {
    error.value = null;
    const state = forHost(hostId);
    try {
      state.points = await metricsApi.buffer(hostId);
      await metricsApi.watch(hostId, true);
    } catch (e) {
      error.value = errorText(e);
    }
  }

  /** Экран закрыт: опрос и своё соединение останавливаются. */
  async function close(hostId: number): Promise<void> {
    try {
      await metricsApi.watch(hostId, false);
    } catch (e) {
      error.value = errorText(e);
    }
  }

  async function history(hostId: number, rangeSecs: number): Promise<MetricHistPoint[]> {
    try {
      return await metricsApi.history(hostId, rangeSecs);
    } catch (e) {
      error.value = errorText(e);
      return [];
    }
  }

  async function clear(hostId: number): Promise<boolean> {
    try {
      await metricsApi.clear(hostId);
      forHost(hostId).points = [];
      return true;
    } catch (e) {
      error.value = errorText(e);
      return false;
    }
  }

  function onSample(sample: MetricSample) {
    const state = forHost(sample.hostId);
    state.last = sample;
    state.state = "running";
    state.reason = null;
    state.points.push(sample.point);
    if (state.points.length > KEEP) state.points.splice(0, state.points.length - KEEP);
  }

  function onState(event: MetricState) {
    const state = forHost(event.hostId);
    state.state = event.state;
    state.reason = event.reason;
  }

  /** Один раз при старте окна (из Layout). */
  async function subscribe(): Promise<UnlistenFn> {
    const offs = await Promise.all([
      listen<MetricSample>(METRICS_SAMPLE_EVENT, (e) => onSample(e.payload)),
      listen<MetricState>(METRICS_STATE_EVENT, (e) => onState(e.payload)),
    ]);
    return () => offs.forEach((off) => off());
  }

  return { byHost, error, forHost, open, close, history, clear, subscribe };
});
