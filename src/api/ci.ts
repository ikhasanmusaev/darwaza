import { invoke } from "@tauri-apps/api/core";

/**
 * CI в терминале (#180, этап 1). Типы совпадают с Rust (`src-tauri/src/ci`,
 * `commands/ci.rs`). Все запросы к сервису делает ядро; токен в окно не
 * попадает ни в ответах, ни в событиях, ни в текстах ошибок.
 */

export type CiProvider = "github";

export type CiRunStatus =
  | "queued"
  | "running"
  | "success"
  | "failed"
  | "cancelled"
  | "skipped"
  | "manual"
  | "unknown";

/**
 * Причина, по которой списка запусков нет (состояние, не ошибка команды).
 * `redirected` — сервер перенаправляет на другой адрес (хост в `problemHost`),
 * `certificate` — сертификат не принят, `locked` — хранилище секретов под
 * мастер-паролем заблокировано. Кнопки «продолжить» у них нет.
 */
export type CiProblem =
  | "noToken"
  | "forbidden"
  | "tokenRejected"
  | "notFound"
  | "offline"
  | "rateLimited"
  | "redirected"
  | "renamed"
  | "certificate"
  | "locked"
  | "conflict"
  | "unprocessable"
  | "tooLarge"
  | "unknown";

/**
 * Права токена так, как их называет сервис (`read:org`, `repo`); пусто —
 * сервис их не сообщает (тонкий токен). Строка недоверенная: только текстом.
 */
export type CiRight = string;

export interface CiToken {
  id: number;
  provider: CiProvider;
  label: string;
  /** Куда токен отправляется; другого адреса у него нет. */
  host: string;
  login: string | null;
  rights: CiRight[];
  /** Широкий токен (GitHub `repo`): постоянная пометка в списке. */
  wide: boolean;
  /** Секунды Unix, если сервис сообщает срок. */
  expiresAt: number | null;
  createdAt: number;
}

/** Что показать до сохранения: ничего не записывается. */
export interface CiTokenInspected {
  host: string;
  login: string | null;
  rights: CiRight[];
  wide: boolean;
  expiresAt: number | null;
}

export interface CiLink {
  id: number;
  hostId: number;
  provider: CiProvider;
  /** `owner/name`. */
  repo: string;
  tokenId: number | null;
  branch: string | null;
  workflow: string | null;
}

export interface CiRun {
  id: string;
  /** Номер запуска, как его видно в сервисе (`#123`). */
  number: number | null;
  name: string;
  status: CiRunStatus;
  branch: string;
  sha: string;
  /** Заголовок коммита. Строки из ответа сервиса недоверенные: только текстом. */
  title: string;
  actor: string;
  /** Секунды Unix. */
  startedAt: number | null;
  finishedAt: number | null;
  /** Только `https://github.com/…`, иначе `null`. */
  url: string | null;
  /** Запуск из чужого форка: `owner/name` источника (недоверенная строка). */
  fork: string | null;
}

export interface CiJob {
  id: string;
  name: string;
  status: CiRunStatus;
}

export interface CiStep {
  name: string;
  status: CiRunStatus;
}

/** Кусок строки лога: текст одним стилем. Текст недоверенный — только как текст. */
export interface CiLogChunk {
  text: string;
  /** Цвет текста 0–15 (палитра ANSI) или обычный. */
  fg: number | null;
  bg: number | null;
  /** Биты: 1 жирный, 2 тусклый, 4 курсив, 8 подчёркнутый, 16 инверсия. */
  flags: number;
}

export interface CiLogLine {
  chunks: CiLogChunk[];
  /** Строка длиннее предела: хвост отрезан. */
  cut: boolean;
}

export interface CiJobLog {
  status: CiRunStatus;
  steps: CiStep[];
  /** У идущего и ожидающего задания лога нет: только шаги. */
  available: boolean;
  /** Лога не будет совсем (пропущено, нейтрально, неизвестно): не «ещё идёт». */
  noLog: boolean;
  lines: CiLogLine[];
  /** Начало лога отброшено (размер или число строк). */
  truncated: boolean;
  /** Оформление кончилось на пределе кусков: остальной текст без цвета. */
  unstyled: boolean;
}

/** Право записи у токена связи: `unknown` — тонкий токен, узнаем по первому ответу. */
export type CiWrite = "yes" | "no" | "unknown";

export interface CiActionsState {
  write: CiWrite;
  /** У связи заданы ветка и workflow: без них «Запустить» недоступно. */
  canStart: boolean;
  /** Когда `write` = `no`. */
  reason: "noToken" | "readOnly" | null;
}

export type CiActionKind = "start" | "rerun" | "rerunFailed" | "cancel";

/** Текст подтверждения собирает ядро; окно показывает его как есть. */
export interface CiConfirmation {
  actionId: string;
  kind: CiActionKind;
  /** Название сервера в приложении. */
  host: string;
  repo: string;
  branch: string | null;
  /** Имя пайплайна: у запуска — его имя, у старта — файл workflow. */
  pipeline: string | null;
  run: {
    number: number | null;
    id: string;
    sha: string;
    startedAt: number | null;
    /** Запуск из чужого форка (`owner/name`): показать в подтверждении. */
    fork: string | null;
  } | null;
}

export interface CiRuns {
  runs: CiRun[];
  fetchedAt: number;
  problem: CiProblem | null;
  /** Для `redirected`: очищенный хост, куда отправляет сервер. */
  problemHost: string | null;
  /** Секунды Unix: когда можно повторить при `rateLimited`. */
  retryAt: number | null;
}

export interface CiRunsEvent extends CiRuns {
  linkId: number;
}

export interface CiLatest {
  linkId: number;
  hostId: number;
  status: CiRunStatus | null;
  problem: CiProblem | null;
  fetchedAt: number;
}

export const CI_RUNS_EVENT = "ci://runs";

export const ciApi = {
  tokens: () => invoke<CiToken[]>("ci_tokens_list"),
  inspectToken: (provider: CiProvider, token: string) =>
    invoke<CiTokenInspected>("ci_token_inspect", { provider, token }),
  addToken: (provider: CiProvider, label: string, token: string, acceptWide: boolean) =>
    invoke<CiToken>("ci_token_add", { provider, label, token, acceptWide }),
  checkToken: (id: number) => invoke<CiToken>("ci_token_check", { id }),
  removeToken: (id: number) => invoke<void>("ci_token_remove", { id }),
  openTokenPage: (provider: CiProvider, write: boolean) =>
    invoke<void>("ci_token_create_url", { provider, write }),

  links: (hostId?: number) => invoke<CiLink[]>("ci_links_list", { hostId: hostId ?? null }),
  addLink: (link: {
    hostId: number;
    provider: CiProvider;
    repo: string;
    tokenId: number | null;
    branch?: string | null;
    workflow?: string | null;
  }) =>
    invoke<CiLink>("ci_link_add", {
      hostId: link.hostId,
      provider: link.provider,
      repo: link.repo,
      tokenId: link.tokenId,
      branch: link.branch ?? null,
      workflow: link.workflow ?? null,
    }),
  /** Меняются токен, ветка и workflow целиком; репозиторий не меняется. */
  updateLink: (
    id: number,
    patch: { tokenId: number | null; branch: string | null; workflow: string | null },
  ) => invoke<CiLink>("ci_link_update", { id, ...patch }),
  removeLink: (id: number) => invoke<void>("ci_link_remove", { id }),

  runs: (linkId: number) => invoke<CiRuns>("ci_runs", { linkId }),
  jobs: (linkId: number, runId: string) => invoke<CiJob[]>("ci_jobs", { linkId, runId }),
  watch: (linkId: number, on: boolean) => invoke<void>("ci_watch", { linkId, on }),
  latest: () => invoke<CiLatest[]>("ci_latest"),
  jobLog: (linkId: number, jobId: string) => invoke<CiJobLog>("ci_job_log", { linkId, jobId }),
  actionsState: (linkId: number) => invoke<CiActionsState>("ci_actions_state", { linkId }),
  prepareAction: (linkId: number, kind: CiActionKind, runId?: string) =>
    invoke<CiConfirmation>("ci_action_prepare", { linkId, kind, runId: runId ?? null }),
  confirmAction: (actionId: string) => invoke<void>("ci_action_confirm", { actionId }),
  dismissAction: (actionId: string) => invoke<void>("ci_action_dismiss", { actionId }),
  /** Открыть запуск в браузере: адрес берёт ядро из своей памяти. */
  openRun: (linkId: number, runId: string) => invoke<void>("ci_run_open", { linkId, runId }),
};
