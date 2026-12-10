/**
 * Скорость и оставшееся время передачи (#136).
 *
 * События прогресса приходят неровно: то пачкой, то с паузой. Мгновенная
 * скорость по двум соседним событиям прыгала бы от нуля до небес, а оставшееся
 * время — вместе с ней. Поэтому скорость сглаживается (экспоненциальное
 * среднее), а время считается только когда скорость уже можно считать
 * установившейся.
 */
export interface TransferStats {
  /** Время последнего события, мс. */
  at: number;
  transferred: number;
  /** Сглаженная скорость, байт/с. 0 — ещё не знаем. */
  speed: number;
  /** Секунд до конца; `null` — размер неизвестен или скорость ещё не установилась. */
  eta: number | null;
}

/** Вес нового замера в среднем: больше — быстрее реагирует, меньше — ровнее. */
const ALPHA = 0.3;
/** Замеры чаще этого интервала склеиваем: на таких отрезках скорость — шум. */
const MIN_INTERVAL_MS = 150;

export function firstStats(now: number, transferred: number): TransferStats {
  return { at: now, transferred, speed: 0, eta: null };
}

/**
 * Обновить статистику новым событием. `prev` — прошлое состояние этой же
 * передачи; `total` — полный размер, если известен.
 */
export function nextStats(
  prev: TransferStats | undefined,
  now: number,
  transferred: number,
  total: number | null,
): TransferStats {
  if (!prev) return firstStats(now, transferred);

  const dt = now - prev.at;
  // Слишком частое событие: ничего не меняем, чтобы не потерять интервал —
  // следующий замер возьмёт его целиком.
  if (dt < MIN_INTERVAL_MS) return prev;

  const delta = Math.max(0, transferred - prev.transferred);
  const instant = (delta / dt) * 1000;
  const speed = prev.speed === 0 ? instant : ALPHA * instant + (1 - ALPHA) * prev.speed;

  let eta: number | null = null;
  if (total !== null && total > 0 && speed > 0) {
    eta = Math.max(0, Math.round((total - transferred) / speed));
  }
  return { at: now, transferred, speed, eta };
}
