import type { CiLogChunk, CiLogLine } from "../api/ci";

/**
 * Вид лога сборки (#182). Лог разобран ядром: сюда приходят только текст,
 * номер цвета и флаги. Всё, что попадает в оформление, берётся из таблиц
 * этого файла по числу — ни одна строка сервиса в `style` или `class` не идёт.
 */

/** Шестнадцать цветов ANSI на тёмном фоне лога; фон у лога свой, от темы не зависит. */
const PALETTE = [
  "#3b4048", "#e06c75", "#98c379", "#d19a66", "#61afef", "#c678dd", "#56b6c2", "#abb2bf",
  "#6b7280", "#f28b94", "#b5e890", "#e5c07b", "#8cc8ff", "#dda2f0", "#7fd6e0", "#ffffff",
] as const;
export const LOG_BG = "#16181d";
export const LOG_FG = "#d7dae0";

export const FLAG_BOLD = 1;
export const FLAG_DIM = 2;
export const FLAG_ITALIC = 4;
export const FLAG_UNDERLINE = 8;
export const FLAG_INVERSE = 16;

/** Светлые фоны таблицы (SGR 47, 101–107): обычный светлый текст на них не читается. */
const LIGHT_BG: ReadonlySet<string> = new Set([PALETTE[7], ...PALETTE.slice(9)]);
/** Тёмный цвет текста для светлого фона — тоже из таблицы. */
const DARK_FG = PALETTE[0];

const color = (index: number | null): string | null =>
  typeof index === "number" && Number.isInteger(index) && index >= 0 && index < PALETTE.length ? PALETTE[index] : null;

/** Оформление куска: только значения из таблиц выше. */
export function chunkStyle(chunk: CiLogChunk): Record<string, string> {
  let fg = color(chunk.fg);
  let bg = color(chunk.bg);
  if (chunk.flags & FLAG_INVERSE) [fg, bg] = [bg ?? LOG_BG, fg ?? LOG_FG];
  // Светлый фон без своего цвета текста: берём тёмный, иначе строка не читается.
  if (fg === null && bg !== null && LIGHT_BG.has(bg)) fg = DARK_FG;
  // Текст цветом фона — способ спрятать строку: показываем обычным.
  if (fg !== null && fg === (bg ?? LOG_BG)) fg = null;
  const style: Record<string, string> = {};
  if (fg) style.color = fg;
  if (bg) style.backgroundColor = bg;
  if (chunk.flags & FLAG_BOLD) style.fontWeight = "600";
  if (chunk.flags & FLAG_DIM) style.opacity = "0.65";
  if (chunk.flags & FLAG_ITALIC) style.fontStyle = "italic";
  if (chunk.flags & FLAG_UNDERLINE) style.textDecoration = "underline";
  return style;
}

export const lineText = (line: CiLogLine): string => line.chunks.map((chunk) => chunk.text).join("");

/**
 * Номера строк, где встречается запрос. Регистр сравнивается без правил языка
 * системы: в логах латиница, и турецкая локаль не должна ломать поиск.
 */
export function findLines(lines: CiLogLine[], query: string): number[] {
  const needle = query.toLowerCase();
  if (!needle) return [];
  const found: number[] = [];
  lines.forEach((line, index) => {
    if (lineText(line).toLowerCase().includes(needle)) found.push(index);
  });
  return found;
}
