import { formatBytes } from "./files";

/**
 * Вид графиков сервера (#320): подготовка рядов и подписи. Здесь нет ни одного
 * вызова ядра — только счёт по уже пришедшим точкам.
 */

export interface ChartPoint {
  /** Секунды Unix. */
  ts: number;
  v: number | null;
}

/** Общий вид точки для живого окна и для истории. */
export interface MetricRow {
  ts: number;
  cpu: number | null;
  mem: number | null;
  load1: number | null;
  disk: number | null;
  rx: number | null;
  tx: number | null;
}

export type MetricFormat = (value: number) => string;
export type MetricPick = (row: MetricRow) => number | null;

/** Доля в процентах; при нулевом знаменателе значения нет. */
export function share(used: number, total: number): number | null {
  return total > 0 ? (used / total) * 100 : null;
}

/**
 * Разрыв — промежуток заметно длиннее обычного шага: экран был закрыт или
 * сервер не отвечал. Шаг берём из самих данных (медиана), потому что у живого
 * окна он секунды, а у истории минуты.
 */
export function gapOf(points: ChartPoint[]): number {
  const steps: number[] = [];
  for (let i = 1; i < points.length; i++) steps.push(points[i].ts - points[i - 1].ts);
  if (steps.length === 0) return 60;
  steps.sort((a, b) => a - b);
  const median = steps[Math.floor(steps.length / 2)];
  return Math.max(15, median * 3);
}

/** Непрерывные куски ряда: на разрыве и на пустом значении линия рвётся, нулём не заполняется. */
export function segments(points: ChartPoint[]): { ts: number; v: number }[][] {
  const gap = gapOf(points);
  const out: { ts: number; v: number }[][] = [];
  let current: { ts: number; v: number }[] = [];
  let prev: number | null = null;
  for (const p of points) {
    const broken = p.v === null || (prev !== null && p.ts - prev > gap);
    if (broken && current.length) {
      out.push(current);
      current = [];
    }
    if (p.v !== null) current.push({ ts: p.ts, v: p.v });
    prev = p.ts;
  }
  if (current.length) out.push(current);
  return out;
}

/** Верх шкалы: ближайшее «круглое» число не ниже наибольшего значения. */
export function niceMax(value: number): number {
  if (!(value > 0)) return 1;
  const power = 10 ** Math.floor(Math.log10(value));
  for (const step of [1, 2, 5, 10]) {
    if (value <= step * power) return step * power;
  }
  return 10 * power;
}

export const fmtPct = (v: number): string => `${v >= 10 ? v.toFixed(0) : v.toFixed(1)}%`;
export const fmtKb = (kb: number): string => formatBytes(Math.round(kb * 1024));
export const fmtNum = (v: number): string => v.toFixed(2);

/** Аптайм по частям; подпись собирает локаль. */
export function uptimeParts(secs: number): { d: number; h: number; m: number } {
  const minutes = Math.floor(secs / 60);
  return { d: Math.floor(minutes / 1440), h: Math.floor((minutes % 1440) / 60), m: minutes % 60 };
}

export const RANGES = [
  { key: "30m", secs: 30 * 60 },
  { key: "24h", secs: 24 * 3600 },
  { key: "7d", secs: 7 * 24 * 3600 },
] as const;
export type RangeKey = (typeof RANGES)[number]["key"];
