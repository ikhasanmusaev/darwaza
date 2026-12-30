import { ref } from "vue";

/**
 * Просьба человека показать запросы агента, прошедшие без вопроса.
 *
 * Счётчик в углу окна оставляет просьбу и открывает журнал; журнал, увидев
 * её, показывает эти записи и только тогда сдвигает отметку «просмотрено».
 * Через адрес страницы это не передать: повторный переход на тот же адрес
 * ничего не меняет, и вторая просьба потерялась бы.
 */
export const unattendedViewRequest = ref(0);

/** Просьба живёт недолго: журнал, открытый позже по другому поводу, её не исполняет. */
const REQUEST_TTL_MS = 5000;

/** Номер последней выполненной просьбы: журнал не выполняет одну дважды. */
let handled = 0;
let askedAt = Number.NEGATIVE_INFINITY;

/** Человек нажал «Посмотреть». */
export function requestUnattendedView(): void {
  askedAt = performance.now();
  unattendedViewRequest.value += 1;
}

/** Есть ли свежая невыполненная просьба; любая найденная считается взятой. */
export function takeUnattendedViewRequest(): boolean {
  if (unattendedViewRequest.value === handled) return false;
  handled = unattendedViewRequest.value;
  return performance.now() - askedAt < REQUEST_TTL_MS;
}
