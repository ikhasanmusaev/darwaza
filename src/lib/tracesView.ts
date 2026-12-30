import { reactive } from "vue";
import type { AttacksSummary, TraceFinding, TracesLast, TracesResult } from "../api/traces";
import { i18n } from "../i18n";
import { hostTabPath } from "./hostHub";
import { clip, pushNote } from "./notifyCenter";

/**
 * «Атаки на сервер» и «Следы взлома»: то, что нужно обеим вкладкам и центру
 * уведомлений. Всё, что пришло с сервера, пишет возможный противник: здесь оно
 * нигде не превращается в текст приложения, только считается и сортируется.
 */

/** Ядро просит пароль sudo: без него `sudo` не пускает. */
export const NEED_SUDO = "errors.protectNeedSudoPassword";

/** Итоги проверки журнала входов — в памяти окна, до перезапуска. */
export const attacksResults = reactive<Record<number, AttacksSummary>>({});

/**
 * Забыть итоги: в них адреса и имена. Без номера — все (хранилище заперто),
 * с перечнем — всё, кроме этих серверов (сервер удалён).
 */
export function forgetAttacks(keep: number[] = []) {
  for (const key of Object.keys(attacksResults)) {
    if (!keep.includes(Number(key))) delete attacksResults[Number(key)];
  }
}

/** Код ошибки ядра из отказа `invoke`. */
export function errorCode(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

const KIND_GROUP: Record<string, string> = {
  key: "keys",
  key_link: "keys",
  key_special: "keys",
  key_raw: "keys",
  account: "accounts",
  sudoers: "sudoers",
  port: "ports",
  cron: "cron",
  timer: "timers",
  unit: "units",
  sshd_file: "sshd",
  sshd_value: "sshd",
  preload: "preload",
  miner: "miner",
};
/** Порядок групп в счётчиках: от входа на сервер к остальному. */
const GROUP_ORDER = ["keys", "accounts", "sudoers", "sshd", "ports", "cron", "timers", "units", "preload", "miner", "other"];

/** Группа вида находки; незнакомый вид — «прочее», а не пусто. */
export function kindGroup(kind: string): string {
  return KIND_GROUP[kind] ?? "other";
}

/**
 * Тревожные коды, для которых у окна есть своя подпись и своё объяснение.
 * Тревожна ли находка, решает ядро (поле `red`), а не этот список: новый код
 * ядра старое окно покажет красным, только с общей подписью.
 */
const OWN_TEXT = ["uid0_extra", "key_command", "key_link", "key_special", "preload_set", "miner_name", "cron_download_exec", "authkeys_file_custom", "sshd_key_source"];

const KNOWN_WHAT = [...OWN_TEXT, ...Object.keys(KIND_GROUP)];
/** Ключ подписи находки; незнакомый код — «изменение», а тревожный — «тревожный признак». */
export function whatKey(finding: Pick<TraceFinding, "what" | "red">): string {
  if (KNOWN_WHAT.includes(finding.what)) return finding.what;
  return finding.red ? "otherRed" : "other";
}
/** Ключ фразы «что это значит»: своя у знакомых тревожных кодов, иначе — по группе. */
export function meanKey(finding: TraceFinding): string {
  if (OWN_TEXT.includes(finding.what)) return finding.what;
  return finding.red ? "otherRed" : kindGroup(finding.kind);
}

/** Сколько находок в каждой группе — в постоянном порядке. */
export function countsByGroup(findings: TraceFinding[]): { group: string; count: number }[] {
  const counts = new Map<string, number>();
  for (const finding of findings) {
    const group = kindGroup(finding.kind);
    counts.set(group, (counts.get(group) ?? 0) + 1);
  }
  return GROUP_ORDER.filter((group) => counts.has(group)).map((group) => ({ group, count: counts.get(group) ?? 0 }));
}

export interface ShownTraces {
  /** Итог, который показан целиком. */
  main: TracesResult | null;
  /** Итог другого вида, который надо показать рядом. */
  other: TracesResult | null;
  /** Находки `other`, которых в показанном итоге нет. */
  extra: TraceFinding[];
  /** Все первые снимки сервера просмотрены человеком. */
  reviewed: boolean;
}

/**
 * Что показать из двух итогов. У полной проверки и у обычной сверки снимки
 * разные: обычная не видит того, что доступно root, а первый снимок полной уже
 * включает то, о чём обычная ещё спрашивает. Поэтому ни одна не убирает с
 * экрана непринятое другой: находка уходит после принятия или новой проверки
 * своего вида.
 */
export function shownTraces({ full, plain }: TracesLast): ShownTraces {
  const reviewed = (full?.reviewed ?? true) && (plain?.reviewed ?? true);
  if (!full || !plain) return { main: full ?? plain, other: null, extra: [], reviewed };
  const plainIsNewer = plain.checkedAt > full.checkedAt;
  if (plainIsNewer && full.findings.length === 0) return { main: plain, other: null, extra: [], reviewed };
  const known = new Set(full.findings.map((finding) => finding.id));
  const extra = plain.findings.filter((finding) => !known.has(finding.id));
  // Прежняя обычная сверка без своих находок ничего не добавляет.
  return { main: full, other: plainIsNewer || extra.length > 0 ? plain : null, extra, reviewed };
}

/** Проверка неполная: пустой список находок порядком не выглядит. */
export function tracesIncomplete(result: TracesResult): boolean {
  return result.notChecked.length > 0 || result.partial.length > 0 || result.unparsed > 0;
}

/** `journal:no_rights` → источник и причина; без двоеточия — только причина. */
export function splitCode(code: string): { source: string | null; rest: string } {
  const at = code.indexOf(":");
  return at < 0 ? { source: null, rest: code } : { source: code.slice(0, at), rest: code.slice(at + 1) };
}

const DAY = 86_400;
/** Журнал короче семи дней: цифра «за 7 дней» посчитана за меньший срок. Сутки — запас. */
export function journalShort(summary: AttacksSummary): boolean {
  const from = summary.coverage.from;
  return from !== null && from > summary.checkedAt - 6 * DAY;
}
/** Сколько полных суток покрыл журнал; `null` — период неизвестен. */
export function journalDays(summary: AttacksSummary): number | null {
  const { from, to } = summary.coverage;
  if (from === null || to === null) return null;
  return Math.max(1, Math.round((to - from) / DAY));
}

/**
 * Запись в центр уведомлений об итоге сверки. Только счётчики и виды: текста с
 * сервера в ней нет, подробности — на вкладке. «Не беспокоить» её не глушит.
 * Системное уведомление о тихой сверке шлёт само ядро.
 *
 * `quiet` — сверку запустил человек и смотрит на вкладку: запись идёт только в
 * историю.
 */
export function noteTraces(result: TracesResult, hostName: string, quiet: boolean) {
  const t = i18n.global.t;
  const name = clip(hostName, 60);
  const go = { path: hostTabPath(result.hostId, "traces") };
  const base = { group: "server" as const, level: "warning" as const, critical: true, sticky: true, toast: !quiet, go };
  if (result.status === "first_snapshot") {
    pushNote({ ...base, kind: "tracesFirst", title: { key: "notify.tracesFirst", params: { name } } });
    return;
  }
  if (result.status === "key_changed") {
    pushNote({ ...base, kind: "tracesKeyChanged", title: { key: "notify.tracesKeyChanged", params: { name } } });
    return;
  }
  if (result.status !== "compared" || result.findings.length === 0) return;
  // Перечень собирается из наших подписей видов и чисел; язык — тот, что был при событии.
  const list = countsByGroup(result.findings)
    .map(({ group, count }) => `${t(`traces.group.${group}`)} — ${count}`)
    .join(", ");
  pushNote({ ...base, kind: "tracesFound", title: { key: "notify.tracesFound", params: { name, list } } });
}
