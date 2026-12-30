/**
 * Экран аудита сервера (#282): порядок и раскладка строк.
 *
 * Типы здесь — то, что нужно виду; данные приходят от ядра (`api/audit`), и
 * его типы обязаны им подходить.
 */
export type AuditSeverity = "critical" | "high" | "medium" | "low" | "info";
export type AuditStatus = "finding" | "passed" | "notChecked" | "unsupported";

export interface AuditCheckRow {
  id: string;
  group: string;
  status: AuditStatus;
  severity?: AuditSeverity | null;
  notCheckedReason?: string | null;
  evidence: string[];
  fix: string | null;
  qualifiers: string[];
  params: Record<string, number | string>;
}

export interface AuditReportInfo {
  startedAt: number;
  finishedAt: number;
  root: boolean | null;
  distro: { id: string; version: string } | null;
  /** Куда и под кем шёл аудит (`host:port`); `null` — хоста уже нет. */
  address?: string | null;
  user?: string | null;
  stopped: null | "cancelled" | "timeout";
  error: string | null;
}

export const AUDIT_GROUPS = ["ssh", "accounts", "updates", "kernel", "network", "integrity", "other"] as const;
export const AUDIT_SEVERITIES: AuditSeverity[] = ["critical", "high", "medium", "low", "info"];
/** Уровни, которые идут в счёт: «к сведению» — нет. */
export const COUNTED_SEVERITIES: AuditSeverity[] = ["critical", "high", "medium", "low"];

const severityRank = (row: AuditCheckRow) => {
  const at = AUDIT_SEVERITIES.indexOf(row.severity ?? "info");
  return at < 0 ? AUDIT_SEVERITIES.length : at;
};
const groupRank = (group: string) => {
  const at = (AUDIT_GROUPS as readonly string[]).indexOf(group);
  return at < 0 ? AUDIT_GROUPS.length : at;
};

export interface AuditLayout {
  /** Находки по группам; внутри группы — от тяжёлых к лёгким. */
  findings: { group: string; rows: AuditCheckRow[] }[];
  /** Не проверено и не поддерживается: это не «пройдено». */
  notChecked: AuditCheckRow[];
  passed: AuditCheckRow[];
  counts: Record<AuditSeverity, number>;
}

/**
 * Разложить строки по разделам экрана. Незнакомый статус — в «не проверено»:
 * строка, о которой окно не знает, что она значит, не должна выглядеть
 * пройденной.
 */
export function layoutAudit(rows: AuditCheckRow[]): AuditLayout {
  const counts: Record<AuditSeverity, number> = { critical: 0, high: 0, medium: 0, low: 0, info: 0 };
  const byGroup = new Map<string, AuditCheckRow[]>();
  const notChecked: AuditCheckRow[] = [];
  const passed: AuditCheckRow[] = [];
  for (const row of rows) {
    if (row.status === "passed") passed.push(row);
    else if (row.status === "finding") {
      const severity = AUDIT_SEVERITIES.includes(row.severity as AuditSeverity) ? (row.severity as AuditSeverity) : "info";
      counts[severity] += 1;
      byGroup.set(row.group, [...(byGroup.get(row.group) ?? []), row]);
    } else notChecked.push(row);
  }
  const byId = (a: AuditCheckRow, b: AuditCheckRow) => a.id.localeCompare(b.id, "en", { numeric: true });
  const findings = [...byGroup.entries()]
    .sort(([a], [b]) => groupRank(a) - groupRank(b))
    .map(([group, list]) => ({ group, rows: list.sort((a, b) => severityRank(a) - severityRank(b) || byId(a, b)) }));
  return { findings, notChecked: notChecked.sort(byId), passed: passed.sort(byId), counts };
}
