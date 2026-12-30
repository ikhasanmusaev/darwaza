import { computed, onBeforeUnmount, reactive, watchEffect } from "vue";

/**
 * Экраны, закрывающие всё окно: разблокировка мастер-паролем, первый запуск,
 * сбой при старте, показ ключа восстановления.
 *
 * Пока хоть один из них показан, окна с вопросами (ключ сервера, план агента
 * и другие) не открываются: канал агента работает и до ввода мастер-пароля, а
 * вопрос под таким экраном человеку не виден, но щелчки принимать может.
 */
const shown = reactive(new Set<symbol>());

/** Показан ли сейчас хоть один такой экран. */
export const gateShown = computed(() => shown.size > 0);

const EXIT_GATE = "exit";
/** То же без вопроса о выходе: нажатия вдогонку он гасит сам (`ExitDialog`). */
export const screenShown = computed(() => [...shown].some((mark) => mark.description !== EXIT_GATE));

/**
 * Экран сообщает, показан ли он. Вызывать в `setup` самого экрана.
 *
 * У каждого вызова своя отметка: два экрана одного вида (два окна ключа
 * восстановления) не снимают флаг друг за друга.
 */
export function useGateFlag(name: string, on: () => boolean): void {
  const mark = Symbol(name);
  watchEffect(() => {
    if (on()) shown.add(mark);
    else shown.delete(mark);
  });
  onBeforeUnmount(() => shown.delete(mark));
}

/**
 * Открыто ли поверх страницы окно или меню. Карточка, которая работе не мешает
 * (`aria-modal="false"`, итог плана в углу), не в счёт.
 */
export function overlayOpen(): boolean {
  return (
    document.querySelector('[role="dialog"]:not([aria-modal="false"]), [role="alertdialog"], [role="menu"], [role="listbox"]') !== null
  );
}

/** Поле ли это, в котором печатают: флажки и кнопки не в счёт. */
export function isTyping(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    target.closest('input:not([type="checkbox"]):not([type="radio"]), textarea, select, [contenteditable="true"]') !== null
  );
}
