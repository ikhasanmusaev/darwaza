import { nextTick, onBeforeUnmount, onMounted, watch } from "vue";
import { useSessionsStore } from "../stores/sessions";
import { gateShown, isTyping, overlayOpen, screenShown } from "./gates";
import { QUEUE_GAP_MS } from "./freshLock";

/**
 * Клавиатура во вкладке сервера: перешли на вкладку — можно сразу печатать.
 *
 * Терминалы не пересоздаются при переключении, их только прячут и показывают.
 * Фокус при этом остаётся на вкладке, по которой щёлкнули, или пропадает вовсе:
 * сам к показанному терминалу он не возвращается. Поэтому
 * фокус ставим здесь, одним правилом на все пути: смена вкладки, закрытие
 * соседней, закрытие окна с вопросом, возврат в программу из другой.
 */

/** Где человек был на вкладке в последний раз: туда и возвращаем. */
type Place = "terminal" | "search" | "panel";
const places = new Map<string, Place>();

const TERMINAL = ".xterm-helper-textarea";
const paneOf = (id: string) => document.querySelector<HTMLElement>(`[data-session-id="${id}"]`);
/** «Файлы» или CI рядом с терминалом. */
const sidePanel = () => document.querySelector<HTMLElement>("[data-side-panel]");

function rememberPlace(event: Event) {
  const target = event.target;
  if (!(target instanceof Element)) return;
  if (target.closest("[data-side-panel]")) {
    const active = useSessionsStore().activeSessionId;
    if (active) places.set(active, "panel");
    return;
  }
  const id = target.closest<HTMLElement>("[data-session-id]")?.dataset.sessionId;
  if (id) places.set(id, target.closest("[data-terminal-search]") ? "search" : "terminal");
}

/** Фокус сейчас не наш: стоит окно, меню, вопрос или правится имя вкладки. */
function busyElsewhere(): boolean {
  return (
    gateShown.value ||
    overlayOpen() ||
    document.querySelector('[data-testid="question-gap"], [data-testid="tab-rename-input"]') !== null
  );
}

/**
 * Вернуть клавиатуру активной вкладке.
 *
 * `switched` — вкладка сменилась: поле, оставшееся на прежней панели, фокус не
 * удерживает. `toTerminal` — человек показал на саму вкладку: в терминал, даже
 * если раньше он был в панели файлов.
 */
export async function focusActiveTerminal({ switched = false, toTerminal = false } = {}): Promise<void> {
  await nextTick();
  const id = useSessionsStore().activeSessionId;
  if (!id || busyElsewhere()) return;
  const pane = paneOf(id);
  const terminal = pane?.querySelector<HTMLElement>(TERMINAL);
  if (!pane || !terminal) return;
  if (toTerminal) places.set(id, "terminal");

  const now = document.activeElement;
  // У спрятанного поля нет размеров: человек в нём уже не печатает.
  const typing = now !== null && !now.matches(TERMINAL) && isTyping(now) && now.getClientRects().length > 0;
  if (typing && !(switched && now.closest("[data-session-id], [data-side-panel]"))) return;

  const place = places.get(id);
  const panel = sidePanel();
  if (place === "panel" && panel) {
    if (!now?.closest("[data-side-panel]")) panel.focus();
    return;
  }
  const search = place === "search" ? pane.querySelector<HTMLElement>("[data-terminal-search] input") : null;
  const target = search ?? terminal;
  if (target === now) return;
  target.focus();
  swallowHeldKeys();
}

// ── Нажатие, которым ушли сюда, терминалу не принадлежит ────────────────────

const MODIFIERS = new Set(["Control", "Shift", "Alt", "Meta", "AltGraph"]);
/** Клавиши, которыми отвечают на вопросы. */
const ANSWER_KEYS = new Set(["Enter", " ", "Escape"]);
/** Что нажато прямо сейчас. */
const down = new Set<string>();
/** Что из нажатого терминалу не отдаём, пока не отпустят. */
const swallowed = new Set<string>();
/** Вкладки, где команда агента ещё не видна в приглашении: клавиши человека туда не идут. */
const reserved = new Set<string>();
/** До этого мига гасим и новое нажатие ответа: второе из двойного. */
let quietUntil = 0;

/** Не пускать клавиши в терминал вкладки, пока не вызвали возвращённую функцию. */
export function reserveTerminal(sessionId: string): () => void {
  reserved.add(sessionId);
  return () => reserved.delete(sessionId);
}
export const isReserved = (sessionId: string) => reserved.has(sessionId);

/**
 * Перед человеком сменилось то, что он видел: закрылось окно или он вошёл во
 * вкладку, открытую агентом. Нажатие вдогонку предназначалось прежнему.
 */
export function quietKeys() {
  swallowHeldKeys();
  quietUntil = performance.now() + QUEUE_GAP_MS;
}

/** Клавишей, которую ещё держат, закрыли окно или поиск: ни сама она, ни её повторы в терминал не идут. */
export function swallowHeldKeys() {
  for (const code of down) swallowed.add(code);
}

function onKey(event: KeyboardEvent) {
  if (event.type === "keydown" && !MODIFIERS.has(event.key)) down.add(event.code);
  if (!(event.target instanceof Element) || !event.target.matches(TERMINAL)) return;
  if (event.ctrlKey || event.altKey || event.metaKey) return;
  const pane = event.target.closest<HTMLElement>("[data-session-id]")?.dataset.sessionId;
  const early = ANSWER_KEYS.has(event.key) && performance.now() < quietUntil;
  if (event.type === "keydown" && !MODIFIERS.has(event.key) && (early || (pane && reserved.has(pane)))) {
    swallowed.add(event.code);
  }
  // У keypress код клавиши бывает пустым.
  if (!swallowed.has(event.code) && !(event.code === "" && swallowed.size > 0)) return;
  event.preventDefault();
  event.stopImmediatePropagation();
}

function onKeyup(event: KeyboardEvent) {
  down.delete(event.code);
  swallowed.delete(event.code);
}

function onWindowBlur() {
  // Отпускание клавиши в чужом окне сюда не придёт.
  down.clear();
  swallowed.clear();
}

const WINDOW = '[role="dialog"]:not([aria-modal="false"]), [role="alertdialog"]';
const OVERLAY = `${WINDOW}, [role="menu"], [role="listbox"], [data-testid="question-gap"]`;
const holds = (node: Node, selector: string) =>
  node instanceof Element && (node.matches(selector) || node.querySelector(selector) !== null);

/** Окна и меню кладут себя прямо в body: по их уходу и узнаём, что закрылось последнее. */
function onBodyChange(records: MutationRecord[]) {
  const gone = records.flatMap((record) => [...record.removedNodes]);
  if (!gone.some((node) => holds(node, OVERLAY))) return;
  if (!useSessionsStore().activeSessionId) return;
  // Вопрос о выходе гасит нажатия вдогонку сам, а меню вопросов не задаёт.
  if (!gateShown.value && gone.some((node) => holds(node, WINDOW))) quietKeys();
  else swallowHeldKeys();
  // Окно возвращает фокус туда, откуда его открыли, следующей задачей; наша
  // поставлена позже и потому выполнится после неё.
  setTimeout(() => void focusActiveTerminal(), 0);
}

/** Один раз на окно программы. `panelShown` — открыты ли рядом «Файлы» или CI. */
export function useTerminalFocus(panelShown: () => boolean) {
  const sessions = useSessionsStore();
  const settle = () => void focusActiveTerminal();
  const observer = new MutationObserver(onBodyChange);

  watch(
    () => sessions.activeSessionId,
    (id) => {
      if (id) {
        // В этой вкладке может ждать подготовленная команда: Enter, начатый не
        // здесь, её не выполнит.
        if (sessions.activeSession?.agentOpened) {
          quietKeys();
          // Команда ещё набирается — отметку снимет `agentTerminal`, когда её станет видно.
          if (!isReserved(id)) sessions.agentTabSeen(id);
        }
        return void focusActiveTerminal({ switched: true });
      }
      // Ушли в библиотеку: спрятанный терминал не должен получать нажатия.
      const now = document.activeElement;
      if (now instanceof HTMLElement && now.matches(TERMINAL)) now.blur();
    },
  );
  // Закрыли соседнюю вкладку: крестик, на котором был фокус, исчез.
  watch(
    () => sessions.sessions.map((s) => s.sessionId).join(),
    () => {
      for (const id of places.keys()) if (!sessions.sessions.some((s) => s.sessionId === id)) places.delete(id);
      settle();
    },
  );
  watch(screenShown, (shown) => !shown && quietKeys());
  watch(gateShown, (shown) => !shown && settle());
  watch(panelShown, (shown) => !shown && settle());

  onMounted(() => {
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("keypress", onKey, true);
    window.addEventListener("keyup", onKeyup, true);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("focus", settle);
    document.addEventListener("focusin", rememberPlace);
    document.addEventListener("pointerdown", rememberPlace, true);
    observer.observe(document.body, { childList: true });
  });
  onBeforeUnmount(() => {
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("keypress", onKey, true);
    window.removeEventListener("keyup", onKeyup, true);
    window.removeEventListener("blur", onWindowBlur);
    window.removeEventListener("focus", settle);
    document.removeEventListener("focusin", rememberPlace);
    document.removeEventListener("pointerdown", rememberPlace, true);
    observer.disconnect();
  });
}
