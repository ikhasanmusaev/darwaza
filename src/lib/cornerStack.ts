/**
 * Угол окна: всплывашки центра уведомлений и итоги планов стоят одной
 * стопкой, но рисуют их два компонента. Здесь — то, что у них общее:
 * сколько окон в углу и как закрыть все разом («Закрыть всё», Alt+X).
 *
 * Закрытие убирает окна с экрана и ничего не стирает: записи остаются в
 * центре уведомлений и в журнале, а счётчик «без вопроса» — непросмотренным.
 */
import { computed, ref, watch } from "vue";
import { leaveInWave } from "./cornerLeave";
import { QUEUE_GAP_MS } from "./freshLock";
import { closableToastCount, closeAllToasts, cornerBase } from "./notifyCenter";

/** Сколько окон в углу держит карточка итогов планов. */
export const resultCount = ref(0);
/** Пауза между остановками: следующая вот-вот встанет в угол. */
export const resultComing = ref(false);

let closeResults: ((event?: Event) => void) | null = null;

/** Карточка итогов сообщает, чем закрыть её окна; `null` — её нет. */
export function registerResultCloser(closer: ((event?: Event) => void) | null) {
  closeResults = closer;
}

/**
 * Есть ли в углу то, что закрывает «Закрыть всё»: пока есть, кнопка на экране.
 * Критичные всплывашки не в счёт. Пауза между остановками — в счёт, чтобы
 * кнопка не мигала; саму остановку, которой ещё не видно, она не закроет.
 */
export const cornerClosable = computed(
  () => closableToastCount.value + resultCount.value > 0 || resultComing.value,
);

/** Закрыть всё, что в углу. Возвращает, было ли что закрывать. */
export function closeCorner(event?: Event): boolean {
  if (!cornerClosable.value) return false;
  leaveInWave(resultCount.value, () => {
    closeAllToasts();
    closeResults?.(event);
  });
  return true;
}

/**
 * Угол только что сдвинули полосы передач или правок. Они появляются и сами, от
 * действий агента, и на место «Понятно» под указателем может встать «Закрыть
 * всё». Пока отметка стоит, щелчки мышью угол не принимает.
 */
export const cornerMoved = ref(false);
/** Когда угол снова принимает щелчки, по часам `performance.now()`. */
let steadyAt = 0;
let movedTimer: ReturnType<typeof setTimeout> | undefined;
watch(
  cornerBase,
  () => {
    cornerMoved.value = true;
    steadyAt = performance.now() + QUEUE_GAP_MS;
    clearTimeout(movedTimer);
    movedTimer = setTimeout(() => (cornerMoved.value = false), QUEUE_GAP_MS);
  },
  { flush: "sync" },
);

/** Времени щелчка верим, только если оно не старше этого и не из будущего (как в `useFreshLock`). */
const TRUSTED_EVENT_AGE_MS = 10_000;

/** Щелчок мышью по углу, который только что сдвинулся: целились в прежнее место. */
export function strayClick(event: MouseEvent): boolean {
  // Нажатие кнопки с клавиатуры приходит с нулём: там выбирают кнопку, а не место.
  if (event.detail === 0) return false;
  if (cornerMoved.value) return true;
  // Окно зависло, и щелчок обработан уже после паузы: решает время самого щелчка.
  const age = performance.now() - event.timeStamp;
  return age >= 0 && age <= TRUSTED_EVENT_AGE_MS && event.timeStamp < steadyAt;
}

/** Обработчик на перехвате (`@click.capture`): такой щелчок до кнопок не доходит. */
export function dropStrayClick(event: MouseEvent) {
  if (!strayClick(event)) return;
  event.preventDefault();
  event.stopPropagation();
}

/** Alt+X без других модификаторов; по клавише, а не по букве раскладки. */
export function isCloseAllKey(event: KeyboardEvent): boolean {
  return event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && event.code === "KeyX";
}
