import { invoke } from "@tauri-apps/api/core";

/**
 * События окна, о которых можно сообщить системным уведомлением. Текст
 * выбирает ядро (на языке интерфейса, постоянный, без имён и путей): окно
 * подставить в него ничего не может.
 */
export type AttentionEvent =
  | "transferFailed"
  | "recordingStopped"
  | "sessionLost"
  | "syncProblem"
  | "fileEditConflict"
  | "tracesFound"
  | "feedFound";

export const attentionApi = {
  /**
   * Окно в фокусе — ядро молчит; не чаще раза в минуту на каждый код. Звать,
   * когда центр уведомлений решил, что событие важное и «Не беспокоить» его не
   * гасит.
   */
  event: (kind: AttentionEvent) => invoke<void>("attention_event", { kind }),
};
