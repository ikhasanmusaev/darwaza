import { onBeforeUnmount, ref, watch, type Ref } from "vue";

/** Сколько запрос обязан пробыть на экране, прежде чем его можно подтвердить. */
export const FRESH_LOCK_MS = 700;

/** Времени события верим, только если оно не старше этого и не из будущего. */
const TRUSTED_EVENT_AGE_MS = 10_000;

/** Недавние нажатия где угодно в окне: сами события (в них время и цель). */
const presses: Event[] = [];
let tracking = false;
/** Когда последний раз пришёл автоповтор удержанной клавиши. */
let lastRepeatAt = Number.NEGATIVE_INFINITY;

/** Начать запоминать нажатия (один раз на всё окно). */
function trackPresses() {
  if (tracking || typeof window === "undefined") return;
  tracking = true;
  const note = (event: Event) => {
    // Автоповтор удержанной клавиши — не новое нажатие; он лишь вытеснил бы
    // из списка настоящее.
    if (event instanceof KeyboardEvent && event.repeat) {
      lastRepeatAt = event.timeStamp;
      return;
    }
    // Чистим по времени, а не по числу: помнить надо всё за срок правила.
    while (presses.length > 0 && event.timeStamp - presses[0].timeStamp >= FRESH_LOCK_MS) presses.shift();
    presses.push(event);
    // Предохранитель от неограниченного роста; за 700 мс столько не нажать.
    if (presses.length > 256) presses.shift();
  };
  window.addEventListener("pointerdown", note, true);
  window.addEventListener("keydown", note, true);
}

/** Клавиша, которой набирают текст. Пробел, Enter и Esc сами отвечают на вопрос. */
function isTextKey(event: Event): boolean {
  if (!(event instanceof KeyboardEvent) || event.ctrlKey || event.altKey || event.metaKey) return false;
  return event.key === "Backspace" || (event.key.length === 1 && event.key !== " ");
}

export interface FreshLockOptions {
  /**
   * Правило «второе нажатие»: подтверждение не принимается, если меньше чем
   * за `FRESH_LOCK_MS` до него было нажатие вне окна этого вопроса. Так второй
   * щелчок двойного нажатия, которым закрыли окно поверх, не подтверждает
   * вопрос под ним — сколько бы тот ни пролежал открытым. Сравниваются времена
   * двух событий между собой, часы движка тут не важны.
   *
   * Окно вопроса берётся от самого события: ближайший `role="alertdialog"`
   * над элементом, чей обработчик сработал. Нет события или окно не нашлось —
   * отказ: правило не должно молча выключаться.
   */
  secondPress?: boolean;
  /**
   * Правило «печатает»: ответ с клавиатуры не принимается, если меньше чем за
   * `FRESH_LOCK_MS` до него набирали текст или клавишу держат. Окно, вставшее
   * посреди набора, забирает фокус, и пробел или Enter, предназначенные
   * терминалу, иначе ответили бы на вопрос. Мыши правило не касается.
   */
  typing?: boolean;
}

export interface FreshLock {
  /**
   * Запрос только что появился: нажатие не принимается. Кнопку серой не
   * делаем — только `aria-disabled`; серый вид оставлен состояниям «занято»,
   * «недействительно», «нечего выполнять».
   */
  locked: Ref<boolean>;
  /**
   * Можно ли принять это нажатие. Спрашивать в обработчике: кнопка не
   * отключена, и другого рубежа нет.
   */
  allows(event?: Event): boolean;
}

/**
 * Замок на кнопку ответа в окне, в которое запросы приходят очередью.
 *
 * Следующий запрос встаёт в то же окно, кнопка остаётся на том же месте:
 * второй щелчок двойного нажатия иначе подтвердил бы запрос, которого человек
 * ещё не видел. Правило: запрос пробыл на экране `FRESH_LOCK_MS` до самого
 * щелчка.
 *
 * - Отсчёт идёт от кадра, следующего за отрисовкой запроса, а не от смены
 *   данных: ни зависшее окно, ни долгая отрисовка время не тратят. Пока окно
 *   скрыто и кадры не идут, кнопка не отпирается.
 * - Сверяется время самого щелчка: щелчок, сделанный раньше срока, но
 *   обработанный позже (окно зависло уже после отрисовки), не принимается.
 *   Времени события верим, только если оно идёт по тем же часам, что и
 *   `performance.now()`; иначе решает один таймер.
 *
 * `key` — то, что отличает один запрос от другого; `undefined` — запроса нет.
 * Вызывать в `setup` компонента.
 */
export function useFreshLock(
  key: () => string | number | undefined,
  options: FreshLockOptions = {},
): FreshLock {
  trackPresses();
  const locked = ref(true);
  /** Момент отпирания по часам `performance.now()`. */
  let unlockAt = Number.POSITIVE_INFINITY;
  let frame: number | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function disarm() {
    if (frame !== undefined) cancelAnimationFrame(frame);
    clearTimeout(timer);
    frame = undefined;
    timer = undefined;
  }

  watch(
    key,
    (current) => {
      disarm();
      locked.value = true;
      unlockAt = Number.POSITIVE_INFINITY;
      if (current === undefined) return;
      // Первый кадр срабатывает ДО отрисовки запроса, а она у длинного плана
      // сама занимает заметное время. Отсчёт — со второго кадра: к нему
      // запрос уже нарисован.
      frame = requestAnimationFrame(() => {
        frame = requestAnimationFrame(() => {
          frame = undefined;
          unlockAt = performance.now() + FRESH_LOCK_MS;
          timer = setTimeout(() => {
            locked.value = false;
          }, FRESH_LOCK_MS);
        });
      });
    },
    { immediate: true },
  );
  onBeforeUnmount(disarm);

  /** Пропускает ли правило «второе нажатие» это подтверждение. */
  function secondPressAllows(event: Event | undefined): boolean {
    if (!options.secondPress) return true;
    const origin = event?.currentTarget ?? event?.target;
    const root = origin instanceof Element ? origin.closest('[role="alertdialog"]') : null;
    if (!event || !root) return false;
    return !presses.some((press) => {
      // Само подтверждающее нажатие (Enter в поле) тоже записано — оно не «предыдущее».
      if (press === event) return false;
      const age = event.timeStamp - press.timeStamp;
      if (age < 0 || age >= FRESH_LOCK_MS) return false;
      // Элемент, которого уже нет на странице (кнопка закрытого окна), тоже «мимо».
      return !(press.target instanceof Node && root.contains(press.target));
    });
  }

  /** Пропускает ли правило «печатает» этот ответ. */
  function typingAllows(event: Event | undefined): boolean {
    if (!options.typing || !event) return true;
    // Enter и пробел на кнопке приходят щелчком без нажатий мыши.
    const byKey = event instanceof KeyboardEvent || (event instanceof MouseEvent && event.detail === 0);
    if (!byKey) return true;
    if (event.timeStamp - lastRepeatAt < FRESH_LOCK_MS) return false;
    return !presses.some((press) => isTextKey(press) && event.timeStamp - press.timeStamp < FRESH_LOCK_MS);
  }

  function allows(event?: Event): boolean {
    if (locked.value) return false;
    if (!secondPressAllows(event) || !typingAllows(event)) return false;
    const at = event?.timeStamp;
    const now = performance.now();
    if (typeof at === "number" && at <= now && now - at <= TRUSTED_EVENT_AGE_MS) {
      return at >= unlockAt;
    }
    return true;
  }

  return { locked, allows };
}

/** Сколько окно стоит закрытым между двумя запросами очереди. */
export const QUEUE_GAP_MS = 500;

/**
 * Пауза между запросами одной очереди: `true`, пока окно должно быть закрыто.
 *
 * Ответили на запрос (или его сняло событие), а за ним есть следующий — окно
 * закрывается, и следующий показывается через `QUEUE_GAP_MS`. Это видимый
 * знак смены вопроса: окно то же, вопрос похож, и без паузы человек жмёт ещё
 * раз, думая, что первый щелчок не сработал. Первый запрос после тишины
 * показывается сразу; когда очередь кончилась, паузы нет.
 *
 * На время паузы окно обязано положить слой, который берёт щелчки на себя:
 * иначе второй щелчок двойного нажатия попадёт в то, что под окном. Слой —
 * в `body`, выше остальных окон и с `pointer-events-auto`: пока открыто любое
 * другое модальное окно, `body` щелчки пропускает насквозь.
 *
 * Защитой по времени пауза не служит: её не от чего отсчитывать у первого
 * запроса, и она короче медленного двойного щелчка. Рубеж — замок
 * (`useFreshLock`); ключ ему давать с учётом паузы (`gap ? undefined : ключ`),
 * чтобы отсчёт шёл от показа.
 *
 * `key` — то же, что у замка. Вызывать в `setup` компонента.
 */
export function useQueueGap(key: () => string | number | undefined): Ref<boolean> {
  const gap = ref(false);
  /** Когда ушёл предыдущий запрос, по часам `performance.now()`. */
  let leftAt = Number.NEGATIVE_INFINITY;
  let timer: ReturnType<typeof setTimeout> | undefined;

  watch(key, (current, previous) => {
    const now = performance.now();
    if (previous !== undefined) leftAt = now;
    if (current === undefined) {
      // Очередь кончилась во время паузы: ждать больше некого.
      clearTimeout(timer);
      gap.value = false;
      return;
    }
    // Следующий запрос приходит либо сразу на место прежнего, либо мгновением
    // позже (очередь на миг пустеет) — в обоих случаях ждём остаток паузы.
    const rest = leftAt + QUEUE_GAP_MS - now;
    if (rest <= 0) return;
    clearTimeout(timer);
    gap.value = true;
    timer = setTimeout(() => {
      gap.value = false;
    }, rest);
  });
  onBeforeUnmount(() => clearTimeout(timer));

  return gap;
}
