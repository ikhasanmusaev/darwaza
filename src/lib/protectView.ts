import type { ProtectCatalogMeasure, ProtectCatalogProtocol, ProtectPrepared, ProtectRunRecord } from "../api/protect";
import type { AuditCheckRow, AuditSeverity } from "./auditView";
import { AUDIT_SEVERITIES } from "./auditView";

/**
 * «Защита» (#321): состояние протоколов и мер по последнему аудиту — то, что
 * раздел показывает до подготовки. Каталог (какие протоколы и меры есть, какие
 * находки они закрывают) отдаёт ядро: `protectCatalog()`.
 */

/**
 * Состояние по аудиту. `unknown` — проверки в итоге аудита нет: это не
 * «держится», и окно так его не показывает. `changed` — меры меняла Darwaza
 * уже после аудита: его итог о них устарел.
 */
export type ProtectAuditState = "holds" | "proposed" | "cannotCheck" | "unsupported" | "unknown" | "changed";

/** Аудит старше этого срока состояние не определяет: сначала повторить. */
export const PROTECT_AUDIT_MAX_AGE_SECONDS = 7 * 24 * 60 * 60;

export function isAuditStale(finishedAt: number, nowSeconds: number): boolean {
  return nowSeconds - finishedAt > PROTECT_AUDIT_MAX_AGE_SECONDS;
}

/** Исходы, после которых меры Darwaza не поставлены и не сняты (пакет мог остаться): итог аудита годится. */
const UNTOUCHED = ["nothingChanged", "failed", "rolledBack"];

/**
 * Прогон этого протокола (установка или снятие) менял сервер после аудита.
 * Считаем от начала аудита: прогон, кончившийся, пока он шёл, мог застать
 * проверку уже пройденной.
 */
export function changedSinceAudit(protocolId: string, auditStartedAt: number, history: ProtectRunRecord[]): boolean {
  return history.some(
    (run) => run.protocolId === protocolId && run.finishedAt > auditStartedAt && !UNTOUCHED.includes(run.outcome),
  );
}

/**
 * Исход, каким его видит человек. Связь оборвалась посреди записи, а таймера
 * отката не было: ядро не знает, выполнилась ли команда, и откат не запускало.
 * Это не «вернуть не удалось», а «неизвестно, выполнено ли».
 */
export function shownOutcome(outcome: string, errorCode: string | null | undefined): string {
  return outcome === "rollbackFailed" && errorCode === "errors.protectLost" ? "inDoubt" : outcome;
}

function rowState(row: AuditCheckRow | undefined): ProtectAuditState {
  if (!row) return "unknown";
  if (row.status === "finding") return "proposed";
  if (row.status === "passed") return "holds";
  if (row.status === "unsupported") return "unsupported";
  return "cannotCheck";
}

/**
 * Свести состояния нескольких проверок в одно. Порядок важен: находка сильнее
 * всего; «держится» — только когда пройдены все проверки, а не «те, что удалось».
 */
function combine(states: ProtectAuditState[]): ProtectAuditState {
  if (states.length === 0) return "unknown";
  if (states.includes("proposed")) return "proposed";
  if (states.includes("cannotCheck")) return "cannotCheck";
  if (states.includes("unknown")) return "unknown";
  if (states.every((s) => s === "unsupported")) return "unsupported";
  if (states.includes("unsupported")) return "cannotCheck";
  return "holds";
}

type RowsById = Map<string, AuditCheckRow>;
export const rowsById = (checks: AuditCheckRow[]): RowsById => new Map(checks.map((row) => [row.id, row]));

export function measureState(measure: ProtectCatalogMeasure, rows: RowsById): ProtectAuditState {
  return combine(measure.findings.map((id) => rowState(rows.get(id))));
}

export interface ProtocolSummary {
  state: ProtectAuditState;
  /** Старшая находка, если протокол предлагается. */
  severity: AuditSeverity | null;
}

export function protocolSummary(protocol: ProtectCatalogProtocol, rows: RowsById): ProtocolSummary {
  const ids = [...new Set(protocol.measures.flatMap((m) => m.findings))];
  const state = combine(ids.map((id) => rowState(rows.get(id))));
  if (state !== "proposed") return { state, severity: null };

  let top: AuditSeverity | null = null;
  for (const id of ids) {
    const row = rows.get(id);
    if (row?.status !== "finding" || !row.severity) continue;
    const level = row.severity as AuditSeverity;
    if (!AUDIT_SEVERITIES.includes(level)) continue;
    if (top === null || AUDIT_SEVERITIES.indexOf(level) < AUDIT_SEVERITIES.indexOf(top)) top = level;
  }
  return { state, severity: top };
}

/** Находки аудита, для которых в каталоге есть мера. */
export function protectFindings(catalog: ProtectCatalogProtocol[]): string[] {
  return [...new Set(catalog.flatMap((p) => p.measures.flatMap((m) => m.findings)))];
}

/**
 * Подпись шага: `protect.phase.<ключ>`. Фаза `write` у ядра значит «сервер
 * начинает меняться»: при снятии файл убирается, у файрвола пишутся правила, а
 * его первый шаг (`test -d …`) только проверяет каталог.
 */
export function phaseKey(phase: string, protocolId: string, removal: boolean, text = ""): string {
  if (phase !== "write") return phase;
  if (/^test -d \S+$/.test(text)) return "checkDir";
  if (protocolId === "firewall") return removal ? "removeRules" : "writeRules";
  return removal ? "removeFile" : "write";
}

// ───────── П2 «Файрвол»: порты, слушающие наружу ─────────

/** Порт в том виде, в каком его ждёт ядро: `443/tcp`. */
export const portKey = (port: { port: number; proto: string }): string => `${port.port}/${port.proto}`;

/** Номер порта для человека: `443`, а не `443/tcp`; у остальных протоколов — с пометкой, `53/udp`. */
export const portNumber = (port: { port: number; proto: string }): string =>
  port.proto === "tcp" ? String(port.port) : portKey(port);

/** Подпись порта: номер и имя процесса, если ядро его прочитало. Только текст. */
export const portLabel = (port: { port: number; proto: string; process: string | null }): string =>
  port.process ? `${portNumber(port)} (${port.process})` : portNumber(port);

/**
 * Порты, которые человек оставляет открытыми, — из ответа ядра, а не из
 * щелчков. Порты SSH ядро добавляет само; опубликованные Docker ufw не
 * закрывает; порт, для которого в ufw уже стоит правило, ядро не трогает —
 * выбирать их нечем.
 */
export function openPortsOf(prepared: ProtectPrepared): string[] {
  return (prepared.ports ?? []).filter((p) => p.selected && !p.ssh && !p.viaDocker && !p.rule).map(portKey);
}
