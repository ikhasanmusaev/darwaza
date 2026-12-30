import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Лента важных уязвимостей (ядро: `commands/feed.rs`). Названия — «лента
 * важного», не «все уязвимости»: полноту и «сервер в безопасности» не
 * обещаем. Итог сверки — «по данным самого сервера»; в тексте про ядро:
 * после обновления нужна перезагрузка. Агенту (MCP) ничего из этого не отдаётся.
 *
 * Выключатель — настройка `feed.enabled` (по умолчанию включено; `"false"` —
 * выключено), пишется через `settings_set`. Выключен — нет ни запросов, ни сверки.
 * Пока в программе нет открытых ключей ленты (`keysPresent: false`), запросов
 * к сайту тоже нет, а окно о ленте не говорит нигде (`lib/feedShown.ts`).
 */
export type FeedState = "none" | "fresh" | "stale" | "expired";

export interface FeedSource {
  /** `debian-tracker` | `ubuntu-osv` | `cisa-kev`. */
  id: string;
  fetchedAt: number;
  ok: boolean;
  /** Не отвечал или данные старше трёх суток: «данные … не обновлялись с …». */
  stale: boolean;
}

export interface FeedStatus {
  enabled: boolean;
  keysPresent: boolean;
  /** `none` — ленты нет; `stale` — старше трёх суток («лента встала»); `expired` — срок вышел. */
  state: FeedState;
  issuedAt: number | null;
  expiresAt: number | null;
  items: number;
  sources: FeedSource[];
}

export interface FeedMatch {
  cve: string;
  /** Используется в атаках (CISA KEV). */
  kev: boolean;
  /** `null` — в ленте только из-за KEV. */
  severity: "critical" | "high" | null;
  severityFrom: "ubuntu" | "debian" | null;
  /** Имя ИСХОДНОГО пакета: уязвим весь исходник, даже если стоит одна его библиотека. */
  source: string;
  installed: string;
  /** `null` — исправления ещё нет. */
  fixed: string | null;
  /** Исправление только в Ubuntu Pro: кнопки «исправить» нет. */
  pro: boolean;
  /** Ядро: после обновления нужна перезагрузка. */
  kernel: boolean;
}

export interface FeedReport {
  matches: FeedMatch[];
  /**
   * Числа ИСХОДНЫХ пакетов, не CVE; те же, что в событии `feed://found`.
   * `fixable` — есть обычное исправление (`fixed` и не `pro`; ядро входит).
   */
  fixable: number;
  /** Сколько из `fixable` имеют запись «используется в атаках». */
  fixableKev: number;
  /** Используется в атаках, а обычного исправления нет (нет вовсе или только Ubuntu Pro). */
  attackedNoFix: number;
  /** Пары, которые не удалось сравнить (версия не разбирается, ядро не определено). */
  cannotCompare: number;
  /** Строки вывода пакетов сервера, которые не удалось разобрать. */
  unparsed: number;
  /** Список пакетов оказался неполным. */
  truncated: boolean;
  kernelKnown: boolean;
  /** Записи ленты о ядре есть, но работающее ядро ни к одной не отнесено (другой вариант ядра): «нет данных», не «чисто»; входит в `cannotCompare`. */
  kernelVariantUnmatched: boolean;
}

export interface FeedHostCheck {
  hostId: number;
  /** `off` | `no_feed` | `expired` | `unsupported` | `failed` | `ok`. */
  status: "ok" | "off" | "no_feed" | "expired" | "unsupported" | "failed";
  reason: "session_lost" | "timeout" | "too_big" | "unexpected" | null;
  /** `ubuntu-22.04` | `ubuntu-24.04` | `debian-12` | `debian-13`. */
  release: string | null;
  report: FeedReport | null;
  /** Когда на сервере обновлялись списки apt; `null` — неизвестно. */
  aptUpdatedAt: number | null;
  checkedAt: number;
  feedState: FeedState;
  /** Когда выпущена лента, по которой шла сверка (unix); `null` — сверки не было. */
  feedIssuedAt: number | null;
  sources: FeedSource[];
  /** Сверку запустила сама программа (при подключении или с новой лентой), не человек. */
  auto: boolean;
}

/**
 * Событие `feed://found`: фоновая сверка нашла новое. Повторы отсекает ядро.
 * Окно кладёт запись в центр и ТОЛЬКО ПОСЛЕ ЭТОГО зовёт `feedApi.told`: без
 * подтверждения (центр заперт, окно закрыто) ядро скажет в следующую сверку.
 * После ручной сверки `told` зовётся так же.
 */
export interface FeedFound {
  hostId: number;
  /** Вернуть в `told`: подтверждается именно эта сверка. */
  checkedAt: number;
  /** `FeedReport.fixable`; может быть 0, если новое — только `attackedNoFix`. */
  count: number;
  /** `FeedReport.fixableKev`. */
  kev: number;
  attackedNoFix: number;
}

export const FEED_FOUND_EVENT = "feed://found";

export function onFeedFound(handler: (f: FeedFound) => void): Promise<UnlistenFn> {
  return listen<FeedFound>(FEED_FOUND_EVENT, (e) => handler(e.payload));
}

// ───────────────────────────── «Исправить» ─────────────────────────────
// Договор об экране; команды `feed_fix_*` появятся в ядре отдельным коммитом.

/** `fix` — обновить один исходный пакет; `lists` — «Обновить списки пакетов» (`apt-get update`). */
export type FeedFixKind = "fix" | "lists";

/** Почему запускать нельзя. Ключи `protect.feed.fix.blocked.<код>`. */
export type FeedFixBlockedBy =
  | "noResult" // нет свежего итога сверки, лента выключена или просрочена: сначала «Сверить сервер»
  | "nothingToFix" // обычного исправления нет ни у одной записи
  | "kernel" // исходник ядра Linux: кнопки в этом выпуске нет
  | "kernelInPlan" // обычный пакет тянет за собой пакеты ядра
  | "foreignOrigin" // установленная или новая версия не из репозитория Debian/Ubuntu
  | "listsOld" // доступная версия ниже исправления: предложить «Обновить списки пакетов»
  | "notOffered" // списки только что обновлены, а исправления в источниках сервера нет: не подключён репозиторий безопасности или версия закреплена
  | "removes" // apt хочет что-то удалить
  | "downgrades"
  | "held" // пакет на удержании
  | "dpkgBroken" // на сервере есть недоустановленные пакеты
  | "aptLocked" // apt занят другой программой
  | "noSystemd"
  | "noSudo"
  | "alreadyRunning" // прежняя установка на сервере ещё идёт
  | "changed" // перед запуском список изменений стал другим: подготовить заново
  | "unreadable"; // ответ apt не распознан целиком

export interface FeedFixChange {
  package: string;
  /** `null` — пакета не было, он добавится (`added`). */
  from: string | null;
  to: string;
  added: boolean;
}

/** Общие поля значат то же, что в `ProtectPrepared`. */
export interface FeedFixPrepared {
  preparedId: string;
  kind: FeedFixKind;
  hostId: number;
  /** Имя исходного пакета; `null` у `lists`. */
  source: string | null;
  address: string;
  user: string;
  hostKeyFingerprint: string;
  /** Миллисекунды Unix. */
  preparedAt: number;
  expiresAt: number;
  needsSudoPassword: boolean;
  /** Всё, что изменится, вместе с зависимостями. У `lists` пусто. */
  changes: FeedFixChange[];
  /** Номера CVE, которые закроются, и которые останутся у этого исходника. */
  closes: string[];
  remains: string[];
  /** Службы обновляемых пакетов, которые могут перезапуститься; `null` — узнать не удалось. */
  services: string[] | null;
  /** Команды целиком, как они выполнятся. */
  commands: string[];
  textHash: string;
  blockedBy: FeedFixBlockedBy[];
}

/** «Стоп» есть только на `check`: с началом `install` прерывать нельзя. */
export type FeedFixPhase = "check" | "install" | "verify" | "verifyLogin";

/** Событие `feed://fix-progress`. */
export interface FeedFixProgress {
  runId: string;
  hostId: number;
  phase: FeedFixPhase;
}

export type FeedFixOutcome =
  | "updated" // версия перечитана: не ниже исправленной
  | "listsUpdated" // только `lists`
  | "unchanged" // команда прошла, а версия прежняя или ниже исправленной
  | "failed" // команда на сервере кончилась ошибкой
  | "notStarted" // остановлено или отказано до начала установки: сервер не тронут
  /** Связь пропала, установка на сервере продолжается: итог узнаёт `fixState`. */
  | "connectionLost";

/** Событие `feed://fix-done`; его же отдаёт `fixState`. */
export interface FeedFixDone {
  runId: string;
  hostId: number;
  kind: FeedFixKind;
  source: string | null;
  outcome: FeedFixOutcome;
  /** Для `notStarted`: причина отказа; `null` вместе с `errorCode: null` — остановил человек. */
  blockedBy: FeedFixBlockedBy | null;
  /** Новый вход после обновления: `null` — не проверялся. */
  loginOk: boolean | null;
  /** Сервер сам просит перезагрузку; `null` — не прочиталось. */
  rebootRequired: boolean | null;
  errorCode: string | null;
}

/** Что сейчас с последней установкой на этом сервере (читает сервер). */
export interface FeedFixState {
  state: "none" | "running" | "finished";
  /** Только для `finished`: версия уже перечитана. */
  done: FeedFixDone | null;
}

export interface FeedFixRunRequest {
  preparedId: string;
  textHash: string;
  sudoPassword: string | null;
}

export const FEED_FIX_PROGRESS_EVENT = "feed://fix-progress";
export const FEED_FIX_DONE_EVENT = "feed://fix-done";

export function onFeedFixProgress(handler: (p: FeedFixProgress) => void): Promise<UnlistenFn> {
  return listen<FeedFixProgress>(FEED_FIX_PROGRESS_EVENT, (e) => handler(e.payload));
}

export function onFeedFixDone(handler: (d: FeedFixDone) => void): Promise<UnlistenFn> {
  return listen<FeedFixDone>(FEED_FIX_DONE_EVENT, (e) => handler(e.payload));
}

export const feedApi = {
  status: () => invoke<FeedStatus>("feed_status"),
  /** При открытии «Защиты»: ядро скачивает не чаще раза в 10 минут. Ответ — только код. */
  refresh: () =>
    invoke<"skipped" | "unchanged" | "updated" | "rejected" | "failed">("feed_refresh"),
  checkHost: (hostId: number) => invoke<FeedHostCheck>("feed_check_host", { hostId }),
  /** Последний итог в памяти программы; после перезапуска и запирания — `null`. */
  hostResult: (hostId: number) =>
    invoke<FeedHostCheck | null>("feed_host_result", { hostId }),
  /** Запись в центре уже лежит: о находках этой сверки больше не напоминать. */
  told: (hostId: number, checkedAt: number) => invoke<void>("feed_told", { hostId, checkedAt }),

  /** Только чтение сервера. `source` — имя из последнего итога сверки. */
  fixPrepare: (hostId: number, source: string) =>
    invoke<FeedFixPrepared>("feed_fix_prepare", { hostId, source }),
  listsPrepare: (hostId: number) => invoke<FeedFixPrepared>("feed_lists_prepare", { hostId }),
  /** Один запуск на оба вида; ответ — `runId`. */
  fixRun: (request: FeedFixRunRequest) => invoke<string>("feed_fix_run", { request }),
  /** Действует только до начала установки. */
  fixStop: (runId: string) => invoke<void>("feed_fix_stop", { runId }),
  fixState: (hostId: number) => invoke<FeedFixState>("feed_fix_state", { hostId }),
};
