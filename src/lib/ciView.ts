/**
 * CI у хоста (#180): то, что нужно виду. Данные приходят от ядра уже
 * приведёнными к одному виду для GitHub Actions и GitLab CI; типы ядра
 * (`api/ci`) обязаны этим подходить.
 */
export const CI_STATUSES = ["queued", "running", "success", "failed", "cancelled", "skipped", "manual", "unknown"] as const;
export type CiStatus = (typeof CI_STATUSES)[number];

export interface CiJobRow {
  id: string;
  name: string;
  status: string;
}

export interface CiRunRow {
  id: string;
  /** Номер запуска, как его видно в сервисе (`#123`). */
  number?: number | null;
  name: string;
  status: string;
  branch: string | null;
  /** Запуск из чужого форка: `owner/name` источника (недоверенная строка, только текстом). */
  fork?: string | null;
  /** Полный хеш коммита; вид показывает первые семь знаков. */
  sha: string | null;
  /** Заголовок коммита или запуска. */
  title: string | null;
  actor: string | null;
  /** Секунды Unix. */
  startedAt: number | null;
  finishedAt: number | null;
  url: string | null;
  jobs?: CiJobRow[];
}

/**
 * Почему список запусков показать нельзя. Каждой причине — свой текст и своё
 * действие: общее «ошибка» человеку ничего не говорит.
 */
export const CI_PROBLEMS = [
  "noLink",
  "noToken",
  "forbidden",
  "tokenRejected",
  "notFound",
  "renamed",
  "offline",
  "rateLimited",
  "redirected",
  "certificate",
  "locked",
  "conflict",
  "unprocessable",
  "tooLarge",
  "unknown",
] as const;
export type CiProblem = (typeof CI_PROBLEMS)[number];

/** Незнакомый статус — «неизвестно», а не «успех» и не сырой ключ. */
export function ciStatus(status: string): CiStatus {
  return (CI_STATUSES as readonly string[]).includes(status) ? (status as CiStatus) : "unknown";
}

/** Длительность «м:сс» или «ч:мм:сс» — одинаково на всех языках. */
export function ciDuration(startedAt: number | null, finishedAt: number | null, now: number): string {
  if (startedAt === null) return "";
  const total = Math.max(0, Math.floor((finishedAt ?? now) - startedAt));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

export const shortSha = (sha: string | null) => (sha ? sha.slice(0, 7) : "");

/** Причина, которой эта версия окна не знает, — «не удалось», а не сырой ключ. */
export function ciProblem(problem: string | null | undefined): CiProblem | null {
  if (!problem) return null;
  return (CI_PROBLEMS as readonly string[]).includes(problem) ? (problem as CiProblem) : "unknown";
}
