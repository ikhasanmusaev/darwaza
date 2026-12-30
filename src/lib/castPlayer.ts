/**
 * Разбор записи сеанса (asciinema v2, `.cast`) для проигрывателя.
 *
 * Файл — данные с сервера и с диска, им не доверяем: размеры зажимаются,
 * нечитаемые строки пропускаются и считаются, а не роняют проигрыватель.
 */

export interface CastHeader {
  cols: number;
  rows: number;
  /** Когда запись началась, Unix-секунды. */
  startedAt: number | null;
  title: string | null;
}

export interface CastEvent {
  /** Секунды от начала записи. */
  at: number;
  /** Вывод сервера как есть, с управляющими последовательностями. */
  data: string;
}

const clamp = (value: unknown, min: number, max: number, fallback: number) =>
  typeof value === "number" && Number.isFinite(value) ? Math.min(max, Math.max(min, Math.floor(value))) : fallback;

/** Заголовок записи. `null` — это не запись asciinema v2. */
export function parseCastHeader(line: string): CastHeader | null {
  let raw: unknown;
  try {
    raw = JSON.parse(line);
  } catch {
    return null;
  }
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return null;
  const header = raw as Record<string, unknown>;
  if (header.version !== 2) return null;
  return {
    cols: clamp(header.width, 20, 400, 80),
    rows: clamp(header.height, 5, 200, 24),
    startedAt: typeof header.timestamp === "number" && Number.isFinite(header.timestamp) ? header.timestamp : null,
    title: typeof header.title === "string" ? header.title : null,
  };
}

/**
 * Событие вывода. `null` — строка не разобрана или это не вывод (ввод и
 * прочие виды событий проигрыватель не показывает).
 */
export function parseCastEvent(line: string): CastEvent | null | "skip" {
  let raw: unknown;
  try {
    raw = JSON.parse(line);
  } catch {
    return null;
  }
  if (!Array.isArray(raw) || raw.length < 3) return null;
  const [at, kind, data] = raw;
  if (typeof at !== "number" || !Number.isFinite(at) || at < 0 || typeof data !== "string") return null;
  if (kind !== "o") return "skip";
  return { at, data };
}

/**
 * Текст без управляющих последовательностей — для поиска. Грубо, но поиску
 * хватает: CSI, OSC (до BEL или ST), двухбайтные ESC и прочие управляющие.
 */
export function plainText(data: string): string {
  return data
    // eslint-disable-next-line no-control-regex
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?/g, "")
    // eslint-disable-next-line no-control-regex
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "")
    // eslint-disable-next-line no-control-regex
    .replace(/\x1b[@-_]/g, "")
    // eslint-disable-next-line no-control-regex
    .replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "");
}

/** Весь текст записи одной строкой и место начала каждого события в ней. */
export interface CastSearchIndex {
  text: string;
  /** `starts[i]` — с какого знака `text` начинается событие `i`. */
  starts: number[];
}

export function buildSearchIndex(events: CastEvent[]): CastSearchIndex {
  const starts: number[] = [];
  const parts: string[] = [];
  let length = 0;
  for (const event of events) {
    starts.push(length);
    const text = plainText(event.data).toLowerCase();
    parts.push(text);
    length += text.length;
  }
  return { text: parts.join(""), starts };
}

/** Номер события, в которое попадает знак `offset`. */
export function eventAtOffset(index: CastSearchIndex, offset: number): number {
  let low = 0;
  let high = index.starts.length - 1;
  while (low < high) {
    const middle = (low + high + 1) >> 1;
    if (index.starts[middle] <= offset) low = middle;
    else high = middle - 1;
  }
  return low;
}

export interface CastMatch {
  /** Место начала совпадения в тексте записи. */
  offset: number;
  /** Событие, на котором совпадение показано целиком. */
  event: number;
}

/** Следующее (или предыдущее) совпадение, считая от знака `from`. */
export function findInCast(
  index: CastSearchIndex,
  query: string,
  from: number,
  backwards = false,
): CastMatch | null {
  const needle = query.toLowerCase();
  if (!needle || index.starts.length === 0) return null;
  const offset = backwards ? (from < 0 ? -1 : index.text.lastIndexOf(needle, from)) : index.text.indexOf(needle, Math.max(0, from));
  if (offset < 0) return null;
  return { offset, event: eventAtOffset(index, offset + needle.length - 1) };
}

/** `мм:сс` или `ч:мм:сс`. */
export function formatCastTime(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = String(total % 60).padStart(2, "0");
  if (hours > 0) return `${hours}:${String(minutes).padStart(2, "0")}:${rest}`;
  return `${String(minutes).padStart(2, "0")}:${rest}`;
}
