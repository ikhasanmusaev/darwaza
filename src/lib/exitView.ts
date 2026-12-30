import { ref } from "vue";
import type { ExitCheckKind, ExitState } from "../api/exit";

/** Настройка «не спрашивать, если открыты только терминалы»; решает по ней ядро. */
export const EXIT_SKIP_TERMINALS_KEY = "exit.skip_terminals_only";

/** Стоит ли на экране вопрос о выходе: общие клавиши в это время молчат. */
export const exitOpen = ref(false);

/** Порядок проверок в перечне: сначала то, что меняет сервер. */
const CHECKS: ExitCheckKind[] = ["protect", "feedFix", "audit", "traces"];

/** Пояснение: `key` — ключ `exit.note.*`. */
export interface ExitNote {
  key: string;
  /** Через сколько минут сервер сам вернёт настройки. */
  minutes?: number;
}

/** Что станет с прерванным прогоном «Защиты»: решает таймер возврата на сервере. */
function protectNote(check: ExitState["checks"][number]): ExitNote {
  switch (check.rollback) {
    case "before":
      return { key: "protectBefore" };
    case "armed":
      if (check.rollbackSecs === null) return { key: "protectUnknown" };
      // Отсчёт доходит до нуля раньше, чем сервер закончит возврат.
      if (check.rollbackSecs <= 0) return { key: "protectArmedNow" };
      return { key: "protectArmed", minutes: Math.ceil(check.rollbackSecs / 60) };
    case "released":
      return { key: "protectReleased" };
    case "none":
      return { key: "protectNone" };
    default:
      return { key: "protectUnknown" };
  }
}

/** Без повторов; у одинаковых остаётся больший срок. */
function distinct(notes: ExitNote[]): ExitNote[] {
  const byKey = new Map<string, ExitNote>();
  for (const note of notes) {
    const known = byKey.get(note.key);
    if (!known || (note.minutes ?? 0) > (known.minutes ?? 0)) byKey.set(note.key, note);
  }
  return [...byKey.values()];
}

/** Строка перечня: `kind` — ключ `exit.line.*` и `data-kind`. */
export interface ExitLine {
  id: string;
  kind: string;
  /** Имя сервера; у строк-счётчиков его нет. */
  host?: string;
  step?: number;
  total?: number;
  count?: number;
  /** Общий ход передач, если размер известен у всех. */
  percent?: number;
  /** Что с этим станет. У строк одного вида — один раз, под последней; у «Защиты» — у каждого сервера своё. */
  notes?: ExitNote[];
}

/**
 * Что прервётся, если закрыть программу сейчас. Нулевых строк нет.
 *
 * `queued` — передачи, ожидающие места: о них знает только окно.
 * `hideHosts` — хранилище заперто: имён серверов не показываем, только числа.
 */
export function exitLines(state: ExitState, queued: number, hideHosts: boolean): ExitLine[] {
  const lines: ExitLine[] = [];
  const count = (kind: string, n: number, note?: string) => {
    if (n > 0) lines.push({ id: kind, kind, count: n, notes: note ? [{ key: note }] : undefined });
  };
  const noteLast = (key: string) => {
    const last = lines[lines.length - 1];
    if (last) last.notes = [...(last.notes ?? []), { key }];
  };

  if (hideHosts) count("agentCount", state.agent.length, "agent");
  else if (state.agent.length > 0) {
    state.agent.forEach((run, i) =>
      lines.push(
        run.step !== null && run.total !== null
          ? { id: `agent:${i}`, kind: "agentStep", host: run.host, step: run.step, total: run.total }
          : { id: `agent:${i}`, kind: "agentRun", host: run.host },
      ),
    );
    noteLast("agent");
  }
  count("agentQueue", state.agentQueue, "agentQueue");
  count("plansWaiting", state.plansWaiting, "plansWaiting");
  for (const kind of CHECKS) {
    const same = state.checks.filter((check) => check.kind === kind);
    if (same.length === 0) continue;
    if (kind === "protect") {
      if (hideHosts) {
        lines.push({ id: "protect", kind: "protectCount", count: same.length, notes: distinct(same.map(protectNote)) });
      } else {
        same.forEach((check, i) =>
          lines.push({ id: `protect:${i}`, kind, host: check.host, notes: [protectNote(check)] }),
        );
      }
      noteLast("protectAfter");
    } else if (hideHosts) count(`${kind}Count`, same.length, kind);
    else {
      same.forEach((check, i) => lines.push({ id: `${kind}:${i}`, kind, host: check.host }));
      noteLast(kind);
    }
  }
  count("fileEdits", state.fileEdits, "fileEdits");
  const moving = state.transfers + queued;
  // С ожидающими общий процент неизвестен: ядро о них не знает.
  if (moving > 0 && queued === 0 && state.transfersPercent !== null) {
    lines.push({ id: "transfers", kind: "transfersPercent", count: moving, percent: Math.floor(state.transfersPercent), notes: [{ key: "transfers" }] });
  } else count("transfers", moving, "transfers");
  count("recordings", state.recordings, "recordings");
  count("sessions", state.sessions);
  count("forwards", state.forwards);
  return lines;
}

/** Открыты только терминалы: лишь тогда можно попросить больше не спрашивать. */
export function onlyTerminals(lines: ExitLine[]): boolean {
  return lines.length > 0 && lines.every((line) => line.kind === "sessions");
}
