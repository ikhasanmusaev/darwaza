import { onBeforeUnmount, onMounted, ref, type Ref } from "vue";
import { isTyping } from "./gates";

/**
 * Цифры быстрого открытия в библиотеке: у серверов, к которым подключались чаще
 * всего, стоит цифра, и удержание этой клавиши открывает сервер.
 */

/** Сколько держать клавишу. */
export const HOLD_MS = 3000;
/** Как часто обновлять отсчёт и проверять, что над библиотекой ничего не открылось. */
const TICK_MS = 100;
/** Порядок как на клавиатуре: первое место — 1, десятое — 0. */
const DIGITS = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
/** Сколько серверов получают цифру. */
export const QUICK_LIMIT = DIGITS.length;

/** Цифры серверов: `ids` — от самого частого. */
export function assignDigits(ids: number[]): Map<number, string> {
  return new Map(ids.slice(0, QUICK_LIMIT).map((id, i) => [id, DIGITS[i]]));
}

/**
 * Цифра нажатой клавиши — по её месту, а не по букве: в части раскладок верхний
 * ряд без Shift даёт не цифры. Цифровой блок с выключенным NumLock — это End и
 * стрелки, там цифры нет.
 */
export function digitOf(e: KeyboardEvent): string | null {
  const row = /^Digit(\d)$/.exec(e.code);
  if (row) return row[1];
  const pad = /^Numpad(\d)$/.exec(e.code);
  return pad && e.key.length === 1 ? pad[1] : null;
}

/** «/» — и по месту клавиши (в русской раскладке там точка), и по самому знаку. */
export function isSearchKey(e: KeyboardEvent): boolean {
  if (e.ctrlKey || e.altKey || e.metaKey) return false;
  return e.key === "/" || (e.code === "Slash" && !e.shiftKey);
}

export interface Held {
  digit: string;
  hostId: number;
  /** Доля отсчёта, 0…1. */
  progress: number;
  secondsLeft: number;
}

export interface QuickDigitsOptions {
  hostOf: (digit: string) => number | undefined;
  /** Библиотека на экране, и над ней ничего не открыто. */
  free: () => boolean;
  open: (hostId: number) => void;
}

/** Удержание цифры. Вызывать в `setup` страницы. */
export function useQuickDigits({ hostOf, free, open }: QuickDigitsOptions): Ref<Held | null> {
  const held = ref<Held | null>(null);
  /** Какая клавиша нажата: автоповтор не считаем, даже если система его не помечает. */
  let pressed: string | null = null;
  /** Сервер уже открыт, а клавишу ещё держат: повторы не должны набраться в терминале. */
  let opened = false;
  let ticker: ReturnType<typeof setInterval> | undefined;

  function stop() {
    clearInterval(ticker);
    held.value = null;
  }

  function start(digit: string, hostId: number) {
    const startedAt = performance.now();
    held.value = { digit, hostId, progress: 0, secondsLeft: HOLD_MS / 1000 };
    ticker = setInterval(() => {
      if (!free() || isTyping(document.activeElement)) return stop();
      const passed = performance.now() - startedAt;
      if (passed < HOLD_MS) {
        held.value = { digit, hostId, progress: passed / HOLD_MS, secondsLeft: Math.ceil((HOLD_MS - passed) / 1000) };
        return;
      }
      stop();
      opened = true;
      open(hostId);
    }, TICK_MS);
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.code === pressed) {
      if (!held.value && !opened) return;
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    // Нажали что-то ещё, в том числе Ctrl или Shift, — передумали.
    stop();
    if (e.repeat || e.ctrlKey || e.altKey || e.shiftKey || e.metaKey) return;
    const digit = digitOf(e);
    if (digit === null || !free() || isTyping(e.target)) return;
    const hostId = hostOf(digit);
    if (hostId === undefined) return;
    e.preventDefault();
    pressed = e.code;
    opened = false;
    start(digit, hostId);
  }

  function onKeyup(e: KeyboardEvent) {
    if (e.code === pressed) reset();
  }

  function reset() {
    stop();
    pressed = null;
    opened = false;
  }

  onMounted(() => {
    // Раньше терминала: он забирает клавиши себе.
    window.addEventListener("keydown", onKeydown, true);
    window.addEventListener("keyup", onKeyup, true);
    window.addEventListener("blur", reset);
  });
  onBeforeUnmount(() => {
    window.removeEventListener("keydown", onKeydown, true);
    window.removeEventListener("keyup", onKeyup, true);
    window.removeEventListener("blur", reset);
    reset();
  });

  return held;
}
