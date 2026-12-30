import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Вопрос о выходе. Решает ядро (`src-tauri/src/exit_guard.rs`), окно только
 * спрашивает. Контракт — `docs/01-architecture/exit-guard.md`.
 *
 * `onCloseRequested` из `@tauri-apps/api` не подписывать: Tauri тогда сам отменяет
 * закрытие, и зависшее окно нельзя было бы закрыть.
 */
export const EXIT_REQUESTED_EVENT = "app://exit_requested";

export type ExitCheckKind = "protect" | "feedFix" | "audit" | "traces";

/**
 * Что станет с начатым прогоном «Защиты»: `before` — настройки ещё не трогали,
 * `armed` — сервер вернёт прежнее сам, `released` — сделанное останется,
 * `none` — таймера нет, само ничего не вернётся.
 */
export type ExitRollback = "before" | "armed" | "released" | "none";

/** Что прервётся, если закрыть сейчас. Имя сервера пустое, если записи уже нет или хранилище заперто. */
export interface ExitState {
  /** Идущие задачи агента. `step` и `total` вместе `null` — шагов нет или ещё не начаты. */
  agent: { hostId: number; host: string; step: number | null; total: number | null }[];
  /** Подтверждённые задачи агента в очередях всех серверов. */
  agentQueue: number;
  /** Планы агента, ждущие ответа человека. */
  plansWaiting: number;
  /** Идущие передачи; ждущие в очереди окна знает только стор. */
  transfers: number;
  /** Общий процент; `null` — размер хотя бы одной неизвестен. */
  transfersPercent: number | null;
  checks: {
    hostId: number;
    host: string;
    kind: ExitCheckKind;
    /** Только у `protect`; `null` — сказать нельзя. */
    rollback: ExitRollback | null;
    /** Секунд до возврата, только при `armed`. */
    rollbackSecs: number | null;
  }[];
  /** SSH-сессии, вместе с открытыми агентом. */
  sessions: number;
  forwards: number;
  recordings: number;
  /** Правки в своём редакторе, не дошедшие до сервера. */
  fileEdits: number;
}

export const exitApi = {
  state: () => invoke<ExitState>("exit_state"),
  /**
   * Вопрос на экране. Вызывать на каждое событие, и когда он уже открыт: без
   * ответа за 3 секунды следующее нажатие крестика закрывает программу.
   */
  shown: () => invoke<void>("exit_shown"),
  /** «Закрыть всё равно». */
  confirm: () => invoke<void>("exit_confirm"),
};

export async function onExitRequested(
  handler: (state: ExitState) => void,
): Promise<UnlistenFn> {
  return await listen<ExitState>(EXIT_REQUESTED_EVENT, (e) => handler(e.payload));
}
