import type { SessionStatus } from "../api/ssh";

/**
 * Ранние события `session:status`.
 *
 * `connect` отвечает сразу, а соединение идёт в фоне: быстрый отказ (отказ
 * соединения на localhost, мгновенная ошибка DNS) может прийти раньше, чем
 * вкладка или ожидание файлов узнают свой sessionId. Событие по незнакомой
 * сессии не выбрасываем, а коротко помним: тот, кто получил sessionId, сначала
 * смотрит сюда.
 */
export interface EarlyStatus {
  status: SessionStatus;
  error: string | null;
}

/** Сколько сессий помним и сколько живёт запись: ответ `connect` приходит за миллисекунды. */
const MAX_ENTRIES = 64;
const TTL_MS = 30_000;

const seen = new Map<string, EarlyStatus & { at: number }>();

/** Запомнить событие по сессии, которой у вызывающего ещё нет. */
export function noteEarlyStatus(
  sessionId: string,
  status: SessionStatus,
  error: string | null | undefined,
  now: number = Date.now(),
): void {
  const prev = seen.get(sessionId);
  // Сбой окончателен: следом приходит CLOSED, и он не должен стереть причину.
  if (prev?.status === "FAILED") return;
  seen.delete(sessionId);
  seen.set(sessionId, { status, error: error ?? null, at: now });
  while (seen.size > MAX_ENTRIES) {
    const oldest = seen.keys().next().value;
    if (oldest === undefined) break;
    seen.delete(oldest);
  }
}

/** Что пришло по этой сессии до того, как о ней узнали (и забыть это). */
export function takeEarlyStatus(
  sessionId: string,
  now: number = Date.now(),
): EarlyStatus | null {
  const hit = seen.get(sessionId);
  seen.delete(sessionId);
  if (!hit || now - hit.at > TTL_MS) return null;
  return { status: hit.status, error: hit.error };
}
