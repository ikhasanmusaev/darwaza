/**
 * Пустоты в командах агента. Десятки пустых строк или сотни пробелов уводят
 * хвост команды с глаз, и человек подтвердил бы непрочитанное. На экране такой
 * ряд — метка с числом; сам текст не меняется: на сервер уходит план ядра, а
 * копирование отдаёт исходное (`copyUnfolded`).
 */

export interface Fold {
  what: "blankLines" | "spaces";
  count: number;
  /** Что стояло на этом месте. */
  raw: string;
}
export type Piece = string | Fold;

/** Столько пустых строк подряд видно как есть. */
const BLANKS_SHOWN = 2;
/** Ряды пробелов и табуляций, которые стоит измерить: короче одиннадцати знаков не сворачиваем. */
const SPACES = /([ \t]{11,})/;
/** Метка — если знаков больше сорока или ряд шире 80 колонок: табуляция занимает до восьми. */
const isWide = (run: string) => run.length > 40 || run.length + 7 * (run.split("\t").length - 1) > 80;

/** Необычные пробелы ядро присылает метками вида ⟨U+00A0⟩: такая строка не пустая. */
export const isBlank = (line: string) => /^[ \t]*$/.test(line);

/**
 * Разбить строки на показанные (по одной) и свёрнутые: пустые подряд, начиная
 * с третьей. `group` — что нельзя сворачивать вместе (добавленное с удалённым).
 */
export function foldBlank<T>(items: T[], blank: (item: T) => boolean, group: (item: T) => string = () => "") {
  const rows: { items: T[]; folded: boolean }[] = [];
  let run = 0;
  let current: string | null = null;
  for (const item of items) {
    const key = blank(item) ? group(item) : null;
    if (key === null) run = 0;
    else run = key === current ? run + 1 : 1;
    current = key;
    if (run > BLANKS_SHOWN + 1) rows[rows.length - 1].items.push(item);
    else rows.push({ items: [item], folded: run > BLANKS_SHOWN });
  }
  return rows;
}

function foldSpaces(line: string): Piece[] {
  // Скобки в выражении оставляют сами ряды в ответе: они на нечётных местах.
  return line
    .split(SPACES)
    .map((part, i): Piece => (i % 2 === 1 && isWide(part) ? { what: "spaces", count: part.length, raw: part } : part))
    .filter((piece) => piece !== "");
}

export function foldText(text: string): Piece[] {
  return foldBlank(text.split("\n"), isBlank).flatMap((row, i): Piece[] => [
    ...(i > 0 ? ["\n"] : []),
    ...(row.folded
      ? [{ what: "blankLines" as const, count: row.items.length, raw: row.items.join("\n") }]
      : foldSpaces(row.items[0])),
  ]);
}

/**
 * Копирование: вместо меток — то, что они заменяют. На время чтения выделения
 * возвращаем исходный текст в метки; всё в одном обработчике, на экране этого
 * не видно. Меток в выделении нет — копирует сам движок.
 */
export function copyUnfolded(event: ClipboardEvent) {
  const selection = document.getSelection();
  const root = event.currentTarget;
  if (!selection || selection.isCollapsed || !event.clipboardData || !(root instanceof Element)) return;
  const labels = [...root.querySelectorAll<HTMLElement>("[data-fold-raw]")].flatMap((mark) => {
    const node = mark.firstChild;
    return node instanceof Text && selection.containsNode(mark, true) ? [{ node, shown: node.data, raw: mark.dataset.foldRaw ?? "" }] : [];
  });
  if (labels.length === 0) return;
  // Граница выделения внутри метки: берём метку целиком, иначе подмена текста
  // сдвинула бы границу и ряд выпал бы из скопированного.
  const range = selection.getRangeAt(0);
  for (const { node } of labels) {
    const mark = node.parentElement;
    if (!mark) continue;
    if (mark.contains(range.startContainer)) range.setStartBefore(mark);
    if (mark.contains(range.endContainer)) range.setEndAfter(mark);
  }
  for (const { node, raw } of labels) node.data = raw;
  const text = selection.toString();
  for (const { node, shown } of labels) node.data = shown;
  event.clipboardData.setData("text/plain", text);
  event.preventDefault();
}
