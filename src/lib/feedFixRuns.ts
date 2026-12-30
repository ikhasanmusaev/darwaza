import { reactive } from "vue";
import {
  onFeedFixDone,
  onFeedFixProgress,
  type FeedFixDone,
  type FeedFixKind,
  type FeedFixPhase,
  type FeedFixProgress,
} from "../api/feed";

/**
 * Установки из ленты угроз. Живут вне страницы: человек, ушедший с неё и
 * вернувшийся, должен увидеть ход или итог, а не кнопку «Исправить» поверх
 * идущей установки. На сервер — одна.
 *
 * Здесь только то, что пришло от ядра; пароль sudo сюда не попадает.
 */
export interface FeedFixRun {
  runId: string;
  hostId: number;
  kind: FeedFixKind;
  /** Пакет, под которым открыт план: и у обновления списков он тот, ради которого их обновляли. */
  origin: string;
  closes: string[];
  phase: FeedFixPhase | null;
  done: FeedFixDone | null;
  /** Человек нажал «Остановить»; ждём итога. */
  stopping: boolean;
  /** Когда начали (мс): список совпадений старше этого — ещё до установки. */
  startedAt: number;
}

const runs = reactive<Record<number, FeedFixRun>>({});
/** События, пришедшие раньше ответа `feed_fix_run`: номер установки ещё не знаем. */
const early: { progress: Record<string, FeedFixProgress>; done: Record<string, FeedFixDone> } = { progress: {}, done: {} };

const byRunId = (runId: string) => Object.values(runs).find((run) => run.runId === runId);

let listening: Promise<unknown> | null = null;
/** Подписка одна на окно и до запуска: первое событие хода приходит сразу. */
export function ensureFeedFixListening(): Promise<unknown> {
  if (!listening) {
    listening = Promise.all([
      onFeedFixProgress((p) => {
        const run = byRunId(p.runId);
        if (run) run.phase = p.phase;
        else early.progress[p.runId] = p;
      }),
      onFeedFixDone((d) => {
        const run = byRunId(d.runId);
        if (run) run.done = d;
        else early.done[d.runId] = d;
      }),
    ]);
    // Не подписались — следующий запуск попробует снова, а не останется без хода.
    listening.catch(() => (listening = null));
  }
  return listening;
}

export function trackFeedFix(run: Pick<FeedFixRun, "runId" | "hostId" | "kind" | "origin" | "closes" | "startedAt">) {
  runs[run.hostId] = {
    ...run,
    phase: early.progress[run.runId]?.phase ?? null,
    done: early.done[run.runId] ?? null,
    stopping: false,
  };
  delete early.progress[run.runId];
  delete early.done[run.runId];
}

export function feedFixOf(hostId: number): FeedFixRun | null {
  return runs[hostId] ?? null;
}

export function forgetFeedFix(hostId: number) {
  delete runs[hostId];
}
