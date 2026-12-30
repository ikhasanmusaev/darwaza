/**
 * «5 мин назад» для списков: коротко и одинаково во всех локалях.
 *
 * Слова берутся из наших локалей, а не из Intl.RelativeTimeFormat: набор ICU у
 * системного WebKit разный, и узбекский или киргизский текст зависел бы от
 * машины человека.
 */
type Translate = (key: string, named?: Record<string, unknown>) => string;

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * Время из ядра в миллисекундах. Строка SQLite без пояса (`2026-08-18 10:00:00`)
 * — это UTC; `Date.parse` счёл бы её местным временем.
 */
export function parseTimestamp(value: string | null | undefined): number | null {
  if (!value) return null;
  const bare = /^\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}(\.\d+)?$/.test(value);
  const ms = Date.parse(bare ? `${value.replace(" ", "T")}Z` : value);
  return Number.isNaN(ms) ? null : ms;
}

/** Старше месяца — дата: «412 дн назад» никто не читает. */
export function relativeTime(t: Translate, at: number, now: number, locale: string): string {
  // Часы компьютера могли отстать от записи — будущее показываем как «только что».
  const passed = Math.max(0, now - at);
  if (passed < MINUTE) return t("time.justNow");
  if (passed < HOUR) return t("time.minutesAgo", { n: Math.floor(passed / MINUTE) });
  if (passed < DAY) return t("time.hoursAgo", { n: Math.floor(passed / HOUR) });
  if (passed < 30 * DAY) return t("time.daysAgo", { n: Math.floor(passed / DAY) });
  return new Date(at).toLocaleDateString(locale);
}
