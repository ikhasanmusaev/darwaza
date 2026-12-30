/**
 * Уход окон из угла: затухание со сдвигом вправо, одинаковый у крестика, у
 * «Закрыть всё» и у закрытия по времени.
 *
 * Состояние к этому времени уже изменилось: счётчики, Alt+X и записи в центре
 * эффекта не ждут. Уходящее окно — только картинка: `inert`, вне потока, на
 * том же месте экрана, поэтому остальные сдвигаются сразу.
 */
import { nextTick, watch } from "vue";
import { centerLocked } from "./notifyCenter";

const LEAVE_MS = 200;
/** «Закрыть всё»: шаг волны снизу вверх и предел на всю волну. */
const STEP_MS = 40;
const WAVE_MS = 400;
const SHIFT_PX = 24;

/** Идёт «Закрыть всё»: сколько окон с итогами планов стоит под всплывашками. */
let wave: { results: number } | null = null;

/** Закрыть окна волной: `close` меняет состояние, уходят они при ближайшей отрисовке. */
export function leaveInWave(results: number, close: () => void) {
  wave = { results };
  close();
  void nextTick(() => {
    wave = null;
  });
}

interface Place {
  rect: DOMRect;
  /** Который снизу в своей стопке, с нуля. */
  order: number;
}
const places = new Map<Element, Place>();

/**
 * Где окно стояло. Меряем всю стопку разом, до первого ухода: как только одно
 * окно выходит из потока, остальные уже на новых местах.
 */
function placeOf(el: Element): Place {
  const known = places.get(el);
  if (known) return known;
  const stack = [...(el.parentElement?.children ?? [el])].filter((item) => !item.hasAttribute("inert")).reverse();
  stack.forEach((item, order) => places.set(item, { rect: item.getBoundingClientRect(), order }));
  queueMicrotask(() => places.clear());
  return places.get(el) ?? { rect: el.getBoundingClientRect(), order: 0 };
}

/** Уходящие сейчас: чем убрать каждое немедленно. */
const leaving = new Set<() => void>();

// Хранилище заперли: имена серверов не должны задержаться на экране.
watch(
  centerLocked,
  (locked) => {
    if (locked) for (const finish of [...leaving]) finish();
  },
  { flush: "sync" },
);

/** Обработчик `@leave` стопки. `overResults` — стопка стоит над итогами планов. */
export function leaveCorner(target: Element, done: () => void, overResults = false) {
  if (centerLocked.value || window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
    done();
    return;
  }
  const el = target as HTMLElement;
  const { rect, order } = placeOf(el);
  const step = wave ? order + (overResults ? wave.results : 0) : 0;
  const delay = Math.min(step * STEP_MS, WAVE_MS - LEAVE_MS);

  el.setAttribute("inert", "");
  Object.assign(el.style, {
    position: "fixed",
    left: `${rect.left}px`,
    top: `${rect.top}px`,
    width: `${rect.width}px`,
    height: `${rect.height}px`,
  });
  el.animate(
    [
      { opacity: 1, transform: "translateX(0)" },
      { opacity: 0, transform: `translateX(${SHIFT_PX}px)` },
    ],
    { duration: LEAVE_MS, delay, easing: "ease-in", fill: "both" },
  );
  // По таймеру, а не по концу анимации: в скрытом окне движок её останавливает.
  const finish = () => {
    clearTimeout(timer);
    leaving.delete(finish);
    done();
  };
  const timer = setTimeout(finish, delay + LEAVE_MS);
  leaving.add(finish);
}
