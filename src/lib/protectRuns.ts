import { reactive } from "vue";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onProtectDone, onProtectProgress, type ProtectDone, type ProtectProgress, type ProtectProtocolId } from "../api/protect";

/**
 * Идущие прогоны «Защиты» (#321, У2). Живёт вне страницы: прогон длится до
 * нескольких минут, и человек, ушедший со страницы и вернувшийся, должен
 * увидеть ход или итог, а не пустой раздел.
 *
 * Здесь только то, что пришло событиями ядра; пароль sudo сюда не попадает.
 * Перезапуск окна это состояние не переживает — тогда о прогоне скажет журнал.
 */
export interface ProtectActiveRun {
  runId: string;
  hostId: number;
  protocolId: ProtectProtocolId;
  /** Меры, отправленные в запуск: по ним строится итог, если ядро о мере промолчит. */
  measureIds: string[];
  /** Прогон снимает меры, а не ставит. */
  removal: boolean;
  progress: ProtectProgress | null;
  done: ProtectDone | null;
  /** Человек нажал «Остановить»; ждём итога. */
  stopping: boolean;
}

const runs = reactive<Record<string, ProtectActiveRun>>({});
/** События, пришедшие раньше ответа `protect_run`: номер прогона ещё не знаем. */
const early: { progress: Record<string, ProtectProgress>; done: Record<string, ProtectDone> } = { progress: {}, done: {} };

const keyOf = (hostId: number, protocolId: string) => `${hostId}:${protocolId}`;
const byRunId = (runId: string) => Object.values(runs).find((run) => run.runId === runId);

let listening: Promise<UnlistenFn[]> | null = null;
/** Подписка одна на окно и до запуска: первое событие хода приходит сразу. */
export function ensureProtectListening(): Promise<unknown> {
  if (!listening) {
    listening = Promise.all([
      onProtectProgress((p) => {
        const run = byRunId(p.runId);
        if (run) run.progress = p;
        else early.progress[p.runId] = p;
      }),
      onProtectDone((d) => {
        const run = byRunId(d.runId);
        if (run) run.done = d;
        else early.done[d.runId] = d;
      }),
    ]);
    // Не подписались — следующий запуск попробует снова, а не останется без хода.
    listening.catch(() => (listening = null));
  }
  return listening;
}

export function trackProtectRun(
  runId: string,
  hostId: number,
  protocolId: ProtectProtocolId,
  measureIds: string[],
  removal: boolean,
) {
  runs[keyOf(hostId, protocolId)] = {
    runId,
    hostId,
    protocolId,
    measureIds,
    removal,
    progress: early.progress[runId] ?? null,
    done: early.done[runId] ?? null,
    stopping: false,
  };
  delete early.progress[runId];
  delete early.done[runId];
}

export function protectRunOf(hostId: number, protocolId: string): ProtectActiveRun | null {
  return runs[keyOf(hostId, protocolId)] ?? null;
}

/** Идёт ли на сервере прогон любого протокола: один прогон на сервер. */
export function hostHasProtectRun(hostId: number): boolean {
  return Object.values(runs).some((run) => run.hostId === hostId && !run.done);
}

export function forgetProtectRun(hostId: number, protocolId: string) {
  delete runs[keyOf(hostId, protocolId)];
}
