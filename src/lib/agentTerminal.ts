import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useSessionsStore } from "../stores/sessions";
import { useHostsStore } from "../stores/hosts";
import { quietKeys, reserveTerminal } from "./terminalFocus";

/**
 * Агент открывает человеку вкладку с подготовленной командой (#216).
 *
 * Команда **набирается** в приглашении и не выполняется: Enter нажимает
 * человек. Так агент подаёт то, что ему самому запрещено навсегда — разметку
 * диска, смену ключа сервера, — вместо «сделайте сами».
 *
 * Вкладка появляется рядом, с пометкой, и вперёд не выходит: человек мог
 * печатать в другой, и его Enter выполнил бы эту команду.
 */
const TERMINAL_EVENT = "agent://terminal";

interface TerminalRequest {
  hostId: number;
  host: string;
  command: string | null;
}

/** Сколько ждать подключения, прежде чем сдаться. */
const CONNECT_TIMEOUT_MS = 30_000;

/**
 * Дождаться, пока сессия подключится.
 *
 * Без ожидания набранная команда уходит в ещё не открытый канал и теряется —
 * человек видит пустое приглашение и не понимает, чего от него хотели.
 */
async function waitConnected(sessionId: string): Promise<boolean> {
  const sessions = useSessionsStore();
  const deadline = Date.now() + CONNECT_TIMEOUT_MS;

  while (Date.now() < deadline) {
    const session = sessions.sessions.find((s) => s.sessionId === sessionId);
    if (!session) return false;
    if (session.status === "CONNECTED") return true;
    if (session.status === "FAILED" || session.status === "CLOSED") return false;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return false;
}

/** Столько тишины в выводе значит, что приглашение с командой уже на экране. */
const SETTLED_MS = 500;
/** Дольше клавиши не держим: вывод мог и не начаться, и не кончиться. */
const SETTLE_LIMIT_MS = 5_000;

/**
 * Следить за выводом сессии. Возвращает ожидание: после вызова должен прийти
 * вывод и стихнуть. Сразу после входа оболочка ещё печатает приветствие, и
 * Enter «чтобы увидеть приглашение» выполнил бы команду, которой на экране нет.
 */
async function watchOutput(sessionId: string) {
  /** Когда печатали в последний раз; 0 — ещё ничего. */
  let lastAt = 0;
  const stop = await listen<{ sessionId: string }>("session:data", (event) => {
    if (event.payload.sessionId === sessionId) lastAt = performance.now();
  });
  async function settled(): Promise<void> {
    const deadline = performance.now() + SETTLE_LIMIT_MS;
    while (performance.now() < deadline) {
      if (lastAt > 0 && performance.now() - lastAt >= SETTLED_MS) return;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }
  return { settled, stop };
}

/** Управляющие знаки C0, DEL и C1: любой из них, попав в терминал, уже не буква, а команда оболочке. */
export function hasControlChars(text: string): boolean {
  // eslint-disable-next-line no-control-regex
  return /[\u0000-\u001f\u007f-\u009f]/.test(text);
}

export function subscribeAgentTerminal(): Promise<UnlistenFn> {
  return listen<TerminalRequest>(TERMINAL_EVENT, async (event) => {
    const { hostId, host, command } = event.payload;
    const sessions = useSessionsStore();

    // Имя берём из списка хостов, а не из события: хост могли переименовать,
    // и подпись вкладки должна совпадать с тем, что человек видит у себя.
    const hosts = useHostsStore();
    await hosts.ensureLoaded();
    const label = hosts.hosts.find((h) => h.id === hostId)?.name ?? host;

    let sessionId: string;
    try {
      sessionId = await sessions.open(hostId, label, true);
    } catch {
      // Не подключились — человек увидит это во вкладке обычным путём.
      return;
    }

    if (!command) return;
    // Человек мог войти во вкладку раньше: его текст не должен смешаться с
    // командой, а Enter — выполнить её до того, как она появилась на экране.
    const release = reserveTerminal(sessionId);
    try {
      if (await waitConnected(sessionId)) await typeCommand(sessionId, command);
    } finally {
      // Человек уже здесь: Enter, который он нажимает в этот миг, — не ответ на команду.
      if (sessions.activeSessionId === sessionId) {
        quietKeys();
        sessions.agentTabSeen(sessionId);
      }
      release();
    }
  });
}

/** Набрать команду в приглашении, не выполняя её, и дождаться, пока её станет видно. */
async function typeCommand(sessionId: string, command: string): Promise<void> {
  const sessions = useSessionsStore();
  // Без перевода строки и вообще без управляющих символов — в этом весь
  // смысл: команда набрана, решение за человеком. Ctrl-O в bash исполняет
  // набранное, Tab запускает дополнение. Backend отвергает такие команды,
  // так что сюда они дойти не могут, но полагаться на это нельзя: между
  // ними событие, а не вызов функции. Строку с такими знаками не набираем
  // вовсе: «почистить» её значило бы набрать не то, что показали агенту.
  if (hasControlChars(command)) return;
  const output = await watchOutput(sessionId);
  try {
    await sessions.send(sessionId, new TextEncoder().encode(command));
    await output.settled();
  } catch (e) {
    // Команда не набралась: во вкладке обычное приглашение, человек видит его сам.
    console.warn("agent command not typed:", e);
  } finally {
    output.stop();
  }
}
