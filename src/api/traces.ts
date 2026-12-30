import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * «Следы взлома» и «Атаки на сервер». Только чтение, постоянные команды.
 * Всё, что приходит с сервера, — чужой текст: в окне показывать как текст, не
 * как разметку. Агенту (MCP) эти данные не отдаются.
 */

/** Код находки. Окно подписывает его своим текстом; незнакомый — «изменение». */
export type FindingWhat =
  | "uid0_extra"
  | "key_command"
  | "key_link"
  | "key_special"
  | "preload_set"
  | "miner_name"
  | "cron_download_exec"
  | "authkeys_file_custom"
  | "key"
  | "account"
  | "sudoers"
  | "port"
  | "cron"
  | "timer"
  | "unit"
  | "sshd_file"
  | "sshd_value"
  | string;

export interface TraceFinding {
  /** kind + subject + digest показанного: по нему принимают пункт. */
  id: string;
  kind: string;
  what: FindingWhat;
  /** `initial` — проверка без сравнения на первом снимке. */
  change: "added" | "changed" | "initial";
  /** Имя, отпечаток или путь; чужой текст. */
  subject: string;
  /** Unix-секунды. */
  firstSeenAt: number;
  /** Живая строка из нынешнего чтения, только в памяти; `null` — нет. */
  text: string | null;
  /** Файл прочитан не целиком («проверен частично»). */
  partial: boolean;
  /** Тревожная сама по себе (красный код): окно не держит свой список. */
  red: boolean;
}

export interface TraceGone {
  id: string;
  kind: string;
  subject: string;
}

export type TracesStatus = "first_snapshot" | "compared" | "key_changed" | "failed";

export interface TracesResult {
  hostId: number;
  loginUser: string;
  status: TracesStatus;
  /** При `failed`: session_lost, timeout, incomplete, truncated, unexpected. */
  reason: string | null;
  findings: TraceFinding[];
  gone: TraceGone[];
  /** Виды, которые не удалось прочитать (нет прав): «не проверено», не «чисто». */
  notChecked: string[];
  partial: string[];
  unparsed: number;
  /** Постоянный перечень того, что сверка не смотрит. */
  notCovered: string[];
  /** Первый снимок ещё не смотрел человек. */
  reviewed: boolean;
  takenAt: number | null;
  full: boolean;
  checkedAt: number;
}

/**
 * Последний удавшийся итог каждого вида. Обычная сверка не видит того, что видно
 * под sudo, поэтому итог полной она не заменяет.
 */
export interface TracesLast {
  full: TracesResult | null;
  plain: TracesResult | null;
}

export interface AttackAddress {
  ip: string;
  count: number;
}
export interface AttackName {
  name: string;
  count: number;
}
export interface AttackLogin {
  time: number;
  user: string;
  ip: string;
  method: string;
  isNew: boolean;
}

export interface AttacksSummary {
  /** `noRecords` — записей о входах нет: журнал неполон, а не «ноль». */
  status: "ok" | "noRecords" | "notChecked";
  failed24h: number;
  failed7d: number;
  /** 168 значений, старые первыми. */
  hourly: number[];
  topAddresses: AttackAddress[];
  topNames: AttackName[];
  accepted: AttackLogin[];
  blocker: { kind: "fail2ban" | "sshguard" | "none" | "unknown"; active: boolean; banned: number | null };
  coverage: {
    from: number | null;
    to: number | null;
    linesRead: number;
    linesUnparsed: number;
    truncated: boolean;
  };
  notChecked: string[];
  /** Только при полной проверке (sudo). */
  lastb: number | null;
  /** Первая проверка сервера: все нынешние входы записаны как известные. */
  firstCheck: boolean;
  /** Unix-секунды; «журнал короче 7 дней» — `coverage.from` позже `checkedAt - 7 суток`. */
  checkedAt: number;
}

export const TRACES_EVENT = "traces://result";

export const tracesApi = {
  /** Сверка со снимком по кнопке, без sudo. */
  check: (hostId: number) => invoke<TracesResult>("traces_check", { hostId }),
  /**
   * «Проверить полностью (sudo)». Пароль уходит только на stdin; нужен пароль —
   * ядро отвечает `errors.protectNeedSudoPassword`.
   */
  checkFull: (hostId: number, sudoPassword?: string) =>
    invoke<TracesResult>("traces_check_full", { hostId, sudoPassword }),
  /** Последние итоги сверки сервера, полной и обычной (в памяти ядра, до перезапуска). */
  findings: (hostId: number) => invoke<TracesLast>("traces_findings", { hostId }),
  /** Принять перечисленные находки (не «всё»): ядро перечитывает сервер. */
  accept: (hostId: number, ids: string[], full = false, sudoPassword?: string) =>
    invoke<TracesResult>("snapshot_accept", { hostId, ids, full, sudoPassword }),
  /** Выключатель сверки у сервера; `null` — «как общий» (`traces.check`). */
  setHost: (hostId: number, enabled: boolean | null) =>
    invoke<void>("traces_set_host", { hostId, enabled }),
  enabled: (hostId: number) => invoke<boolean>("traces_enabled", { hostId }),
  /** Своя настройка сервера: `null` — «как общий». */
  hostPref: (hostId: number) => invoke<boolean | null>("traces_host_pref", { hostId }),
  /** Человек посмотрел первый снимок: сервер не читается, снимок не меняется. */
  review: (hostId: number) => invoke<void>("snapshot_review", { hostId }),
  /** После смены ключа сервера (status "key_changed"): снять снимок заново. Только рукой человека. */
  rebase: (hostId: number, full: boolean, sudoPassword?: string) =>
    invoke<TracesResult>("snapshot_rebase", { hostId, full, sudoPassword: sudoPassword ?? null }),
  /** Итог тихой сверки при подключении. */
  onResult: (handler: (r: TracesResult) => void): Promise<UnlistenFn> =>
    listen<TracesResult>(TRACES_EVENT, (e) => handler(e.payload)),
};

export const attacksApi = {
  /** Подтвердить показанные входы — пары [пользователь, адрес]; только они перестают быть новыми. */
  confirmLogins: (hostId: number, logins: Array<[string, string]>) =>
    invoke<void>("attacks_confirm_logins", { hostId, logins }),
  scan: (hostId: number) => invoke<AttacksSummary>("attacks_scan", { hostId }),
  scanFull: (hostId: number, sudoPassword?: string) =>
    invoke<AttacksSummary>("attacks_scan_full", { hostId, sudoPassword }),
};
