import { invoke } from "@tauri-apps/api/core";

/**
 * Аудит сервера (#280). Типы совпадают с Rust (`src-tauri/src/audit`).
 *
 * Тексты (заголовок, «почему важно», пояснение) лежат в локалях по `id`
 * проверки; от ядра приходят только идентификатор, уровень и коды.
 */

export type AuditGroup = "ssh" | "accounts" | "updates" | "kernel" | "network" | "other";
export type AuditStatus = "finding" | "passed" | "notChecked" | "unsupported";
export type AuditLevel = "critical" | "high" | "medium" | "low" | "info";
export type NotCheckedReason =
  | "needsPrivileges"
  | "noTool"
  | "timeout"
  | "truncated"
  | "unexpectedExit"
  | "unreadable"
  | "incomplete"
  | "stale"
  | "unknownRelease";

/**
 * Оговорки: `fromFilesOnly`, `inMatchBlock`, `listenOnly`, `guessedByPort`,
 * `dockerHidden`, `defaultCert`, `viaPassword`, `viaKbdInteractive`,
 * `providerFirewall`, `ufwAllowsIncoming` (E3: ufw включён, но входящие по умолчанию разрешены — вместо `providerFirewall`), `extendedSupport`, `nothingToCheck`, `emptyPassword` (B8:
 * пустое поле пароля), `ranAsRoot` (A2: аудит шёл под root — предупредить тех,
 * кто входит так по паролю). Незнакомую окно пропускает.
 */
export type AuditQualifier = string;

export interface CheckRow {
  id: string;
  group: AuditGroup;
  status: AuditStatus;
  severity: AuditLevel | null;
  notCheckedReason: NotCheckedReason | null;
  /** Уже очищенные строки (≤300 знаков): цитата вывода сервера, не разметка. */
  evidence: string[];
  /** Команда из постоянного шаблона приложения: только показать и скопировать. */
  fix: string | null;
  qualifiers: AuditQualifier[];
  /** `port`, `ports`, `days`, `count`, `release`, `running`, `installed`. */
  params: Record<string, number | string>;
}

export interface AuditDistro {
  id: string;
  version: string;
}

export interface AuditReport {
  auditId: string;
  hostId: number;
  /** Адрес (`host:port`) и пользователь хоста на момент аудита; `null` — хоста уже нет. */
  address: string | null;
  user: string | null;
  /** Секунды Unix. */
  startedAt: number;
  finishedAt: number;
  /** Под root шли проверки; `null` — не удалось узнать. */
  root: boolean | null;
  distro: AuditDistro | null;
  stopped: "cancelled" | "timeout" | null;
  /** Код ошибки (`errors.…`), если аудит не удалось довести до конца. */
  error: string | null;
  counts: { critical: number; high: number; medium: number; low: number };
  checks: CheckRow[];
}

export interface AuditProgress {
  auditId: string;
  hostId: number;
  done: number;
  total: number;
  current: string | null;
  /** Проверки, готовые с прошлого события. */
  checks: CheckRow[];
}

export interface AuditFinished {
  auditId: string;
  hostId: number;
  report: AuditReport;
}

export const AUDIT_PROGRESS_EVENT = "audit://progress";
export const AUDIT_FINISHED_EVENT = "audit://finished";

export const auditApi = {
  start: (hostId: number) => invoke<string>("audit_start", { hostId }),
  cancel: (auditId: string) => invoke<void>("audit_cancel", { auditId }),
  last: (hostId: number) => invoke<AuditReport | null>("audit_last", { hostId }),
};
