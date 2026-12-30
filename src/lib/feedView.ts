import { feedApi, type FeedFixDone, type FeedFound, type FeedHostCheck, type FeedMatch } from "../api/feed";
import { hostTabPath } from "./hostHub";
import { clip, dndActive, notes, pushNote, type Note, type NoteLevel, type NoteText } from "./notifyCenter";

/**
 * Лента угроз: группировка списка и записи в центр уведомлений — одни и те же
 * для ручной сверки и для сверки при подключении. Числа готовыми отдаёт ядро,
 * окно их не пересчитывает: уведомление и экран обязаны совпадать.
 */

/** Исходный пакет и всё, что лента о нём говорит. */
export interface FeedGroup {
  source: string;
  installed: string[];
  matches: FeedMatch[];
  /** Есть запись с исправлением из обычных источников: такому пакету положена кнопка. */
  fixable: boolean;
  kernel: boolean;
}

/** Одно обновление закрывает сразу несколько CVE, поэтому список — по исходным пакетам, в порядке ядра. */
export function groupMatches(matches: FeedMatch[]): FeedGroup[] {
  const groups = new Map<string, FeedGroup>();
  for (const match of matches) {
    let group = groups.get(match.source);
    if (!group) {
      group = { source: match.source, installed: [], matches: [], fixable: false, kernel: false };
      groups.set(match.source, group);
    }
    group.matches.push(match);
    if (!group.installed.includes(match.installed)) group.installed.push(match.installed);
    if (match.fixed !== null && !match.pro) group.fixable = true;
    if (match.kernel) group.kernel = true;
  }
  return [...groups.values()];
}

const ONE = "feedFound";
const MANY = "feedFoundMany";
const NAME_MAX = 60;

/** Серверы, о которых говорит всплывашка, что сейчас на экране. */
let batch = new Set<number>();

/** Прежнюю запись убираем: склейка центра оставила бы старое число с «×2». */
function drop(kind: string, mergeKey: string) {
  notes.value = notes.value.filter((n) => !(n.kind === kind && n.mergeKey === mergeKey));
}

/** Вторая строка записи: что из этого уже используют в атаках. Самое срочное не должно выглядеть рядовым. */
function attackLine({ count, kev, attackedNoFix }: FeedFound): NoteText | undefined {
  if (count === 0) return undefined;
  if (kev > 0 && attackedNoFix > 0) return { key: "notify.feedKevAndMore", params: { kev, count: attackedNoFix } };
  if (kev > 0) return { key: "notify.feedKev", params: { kev } };
  return attackedNoFix > 0 ? { key: "notify.feedAttackedMore", params: { count: attackedNoFix } } : undefined;
}

/** Запись об одном сервере. `null` — говорить не о чем или центр заперт. */
function pushOne(found: FeedFound, hostName: string, how: { toast: boolean; read: boolean; system: boolean }): Note | null {
  const { hostId, count, attackedNoFix } = found;
  const mergeKey = `feed:${hostId}`;
  drop(ONE, mergeKey);
  if (count === 0 && attackedNoFix === 0) return null;
  const name = clip(hostName, NAME_MAX);
  return pushNote({
    kind: ONE,
    mergeKey,
    group: "server",
    level: "warning",
    sticky: true,
    toast: how.toast,
    read: how.read,
    title: count > 0 ? { key: "notify.feedFound", params: { name, count } } : { key: "notify.feedAttacked", params: { name } },
    body: attackLine(found),
    go: { path: hostTabPath(hostId, "protect") },
    system: how.system ? "feedFound" : undefined,
  });
}

/** Запись легла — ядро больше не напоминает. Не легла (центр заперт) — скажет в следующую сверку. */
function confirm(note: Note | null, found: FeedFound) {
  if (!note) return;
  feedApi
    .told(found.hostId, found.checkedAt)
    .catch((e) => console.error("[feed] ядро не узнало, что запись легла в центр:", e));
}

/** Человек сам нажал «Сверить сервер» и смотрит на экран: только в историю и уже прочитанной. */
export function noteManualCheck(check: FeedHostCheck, hostName: string) {
  if (check.status !== "ok" || !check.report) return;
  const found: FeedFound = {
    hostId: check.hostId,
    checkedAt: check.checkedAt,
    count: check.report.fixable,
    kev: check.report.fixableKev,
    attackedNoFix: check.report.attackedNoFix,
  };
  confirm(pushOne(found, hostName, { toast: false, read: true, system: false }), found);
}

/**
 * Сверка при подключении нашла новое. О каждом сервере — своя запись в
 * истории, а всплывашка одна на всех: пока прежняя на экране, второй сервер
 * превращает её в общую. Системное уведомление — только с первой.
 *
 * «Не беспокоить» глушит: дело не срочное, запись остаётся.
 */
export function noteFeedFound(found: FeedFound, hostName: string) {
  const open = notes.value.some((n) => n.shown && (n.kind === ONE || n.kind === MANY));
  if (!open) batch = new Set();
  batch.add(found.hostId);
  if (batch.size === 1 || dndActive()) {
    confirm(pushOne(found, hostName, { toast: true, read: false, system: !open }), found);
    return;
  }
  for (const note of notes.value) if (note.kind === ONE) note.shown = false;
  confirm(pushOne(found, hostName, { toast: false, read: false, system: false }), found);
  drop(MANY, MANY);
  pushNote({
    kind: MANY,
    mergeKey: MANY,
    group: "server",
    level: "warning",
    sticky: true,
    // Непрочитанными считаются записи о серверах; эта их только сводит.
    read: true,
    title: { key: "notify.feedFoundMany", params: { count: batch.size } },
    go: { path: "/hosts" },
  });
}

/** Исход установки → текст записи. Незнакомый исход удачей не выглядит. */
const FIX_NOTES: Record<string, { key: string; level: NoteLevel }> = {
  updated: { key: "notify.feedFixUpdated", level: "success" },
  unchanged: { key: "notify.feedFixUnchanged", level: "warning" },
  failed: { key: "notify.feedFixFailed", level: "error" },
  notStarted: { key: "notify.feedFixNotStarted", level: "warning" },
  connectionLost: { key: "notify.feedFixLost", level: "warning" },
};

/**
 * Установка кончилась. Человек мог уйти с вкладки: итог — всплывашкой, а если
 * он на экране, то только в историю. «Новый вход не удался» — всегда и поверх
 * «Не беспокоить»: решать надо, пока открыто нынешнее подключение.
 */
export function noteFixDone(done: FeedFixDone, hostName: string, onScreen: boolean) {
  const name = clip(hostName, NAME_MAX);
  const go = { path: hostTabPath(done.hostId, "protect") };
  // Остановил сам человек: он это и так знает.
  const byHuman = done.outcome === "notStarted" && !done.blockedBy && !done.errorCode;
  if (done.kind === "fix" && !byHuman) {
    // «Связь оборвалась» сменяется узнанным итогом, а не складывается с ним.
    drop("feedFixDone", done.runId);
    const text = FIX_NOTES[done.outcome] ?? { key: "notify.feedFixUnknown", level: "warning" as const };
    pushNote({
      kind: "feedFixDone",
      mergeKey: done.runId,
      group: "server",
      level: text.level,
      sticky: true,
      toast: !onScreen,
      read: onScreen,
      title: { key: text.key, params: { name, source: clip(done.source ?? "", NAME_MAX) } },
      body: done.outcome === "updated" ? { key: "protect.feed.fix.oldLibs" } : undefined,
      go,
    });
  }
  if (done.kind === "lists" && !byHuman) {
    drop("feedListsDone", done.runId);
    const ok = done.outcome === "listsUpdated";
    pushNote({
      kind: "feedListsDone",
      mergeKey: done.runId,
      group: "server",
      level: ok ? "success" : "warning",
      toast: !onScreen,
      read: onScreen,
      title: { key: ok ? "notify.feedListsUpdated" : "notify.feedListsNotDone", params: { name } },
      go,
    });
  }
  if (done.loginOk === false) {
    pushNote({
      kind: "feedFixLogin",
      mergeKey: done.runId,
      group: "server",
      level: "error",
      sticky: true,
      critical: true,
      title: { key: "notify.feedFixLogin", params: { name } },
      body: { key: "notify.feedFixLoginAdvice" },
      go,
    });
  }
  if (done.kind !== "fix" || done.outcome === "notStarted" || done.outcome === "connectionLost") return;
  // Ядро сверило сервер заново: прежнее число в записи о находках уже неверно.
  feedApi
    .hostResult(done.hostId)
    .then((check) => {
      if (check) noteManualCheck(check, hostName);
    })
    .catch((e) => console.error("[feed] итог сверки после установки не прочитан:", e));
}
