/**
 * Аватар хоста: знак ОС, сгенерированная картинка или первая буква названия.
 *
 * Знаки ОС лежат путями в `osMarks.ts`, сгенерированные аватарки — узор,
 * который однозначно получается из seed. Сеть для этого не нужна.
 */
import { OS_MARKS, type OsMark } from "./osMarks";

/** Круг как путь: файл держит только пути. */
function dot(cx: number, cy: number, r: number): string {
  return `M${cx - r} ${cy}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0z`;
}

/** Только свои ключи таблицы: `constructor` и подобное знаком не станут. */
function own(table: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(table, key);
}

/**
 * Знак по `os_id`. Значение пришло с сервера, поэтому оно только ключ поиска
 * в нашей таблице: в разметку не попадает ни в каком виде.
 */
export function osMark(osId: string | null | undefined): OsMark | null {
  if (!osId) return null;
  // Семью (Mint → ubuntu, Manjaro → arch) определяет ядро; здесь только поиск.
  const key = osId.trim().toLowerCase();
  return own(OS_MARKS, key) ? OS_MARKS[key] : null;
}

const GEN_PREFIX = "gen:";
/** Тот же формат проверяет ядро при записи. */
const SEED = /^[a-z0-9]{6,12}$/;

/** Seed из сохранённого значения `gen:<seed>`; чужой формат — как «Авто». */
export function avatarSeed(value: string | null | undefined): string | null {
  if (!value || !value.startsWith(GEN_PREFIX)) return null;
  const seed = value.slice(GEN_PREFIX.length);
  return SEED.test(seed) ? seed : null;
}

export function avatarValue(seed: string): string {
  return `${GEN_PREFIX}${seed}`;
}

/** FNV-1a: одна и та же строка — одно и то же число на любой машине. */
function hash(text: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

/** mulberry32: маленький генератор с начальным числом. */
function random(seed: number): () => number {
  let a = seed;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let x = Math.imul(a ^ (a >>> 15), 1 | a);
    x = (x + Math.imul(x ^ (x >>> 7), 61 | x)) ^ x;
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296;
  };
}

export interface GeneratedAvatar {
  /** Фон плитки. Средней светлоты: читается и в светлой, и в тёмной теме. */
  background: string;
  /** Узор белым поверх фона, поле 24×24. */
  d: string;
}

const GRID = 5;
const CELL = 3.6;
const PAD = (24 - GRID * CELL) / 2;

function cell(shape: number, x: number, y: number): string {
  const s = CELL - 0.6;
  const cx = x + CELL / 2;
  const cy = y + CELL / 2;
  if (shape === 0) return `M${x + 0.3} ${y + 0.3}h${s}v${s}h${-s}z`;
  if (shape === 1) return dot(cx, cy, s / 2);
  return `M${cx} ${cy - s / 2}l${s / 2} ${s / 2}l${-s / 2} ${s / 2}l${-s / 2} ${-s / 2}z`;
}

/**
 * Узор из seed: сетка 5×5, зеркальная по вертикальной оси, клетки одной формы
 * (квадрат, круг или ромб) и цвет фона. Случайности нет: всё от seed.
 */
export function generateAvatar(seed: string): GeneratedAvatar {
  const next = random(hash(seed));
  const hue = Math.floor(next() * 360);
  const shape = Math.floor(next() * 3);
  const parts: string[] = [];
  for (let row = 0; row < GRID; row++) {
    for (let col = 0; col < Math.ceil(GRID / 2); col++) {
      if (next() < 0.5) continue;
      const y = PAD + row * CELL;
      parts.push(cell(shape, PAD + col * CELL, y));
      const mirror = GRID - 1 - col;
      if (mirror !== col) parts.push(cell(shape, PAD + mirror * CELL, y));
    }
  }
  // Пустой узор выглядел бы как сбой: тогда одна клетка в середине.
  if (parts.length === 0) parts.push(cell(shape, PAD + 2 * CELL, PAD + 2 * CELL));
  return { background: `hsl(${hue} 52% 42%)`, d: parts.join(" ") };
}

const ALPHABET = "abcdefghijklmnopqrstuvwxyz0123456789";

/** Новый seed для сетки выбора. Здесь случайность уместна: выбирает человек. */
export function newSeed(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  return Array.from(bytes, (b) => ALPHABET[b % ALPHABET.length]).join("");
}

/** Страница сетки выбора: `count` аватарок, однозначно из `base` и номера страницы. */
export function seedPage(base: string, page: number, count: number): string[] {
  const next = random(hash(`${base}/${page}`));
  return Array.from({ length: count }, () =>
    Array.from({ length: 8 }, () => ALPHABET[Math.floor(next() * ALPHABET.length)]).join(""),
  );
}

/** Первая буква названия для хоста без знака ОС. */
export function avatarLetter(name: string): string {
  const first = Array.from(name.trim())[0];
  return first ? first.toUpperCase() : "?";
}
