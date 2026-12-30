import { defineStore } from "pinia";
import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { errorText } from "../lib/errors";

/** Строка в показе разницы (#206). */
export interface DiffLine {
  kind: "context" | "removed" | "added";
  text: string;
}

/** Вид шага. Определяет Rust; контракт — `docs/08-design/desktop/backend-gaps.md`. */
export type StepKind = "edit" | "check" | "service" | "run" | "blocked" | "skipped";

/** Почему приложение не выполнит команду ни с каким подтверждением. */
export type BlockedCode =
  | "protected_path"
  | "never"
  | "device_write"
  | "delete_root"
  | "secret_read"
  | "secret_output";

export interface PlanStep {
  kind: StepKind;
  /** Команда или путь — показывать целиком, без усечения. */
  title: string;
  /** Только у `blocked`. */
  blockedReason?: string;
  /** Машинный вид причины запрета: по нему окно подбирает перевод. */
  blockedCode?: BlockedCode;
  /** Путь (`protected_path`, `secret_read`), имя программы (`never`) или команда (`secret_output`). */
  blockedArg?: string;
  /**
   * Шаг выполнится, но касается файла с секретами: сам файл; маска, под которую
   * он может попасть; каталог целиком; `secret_replace` — файл уже есть, и его
   * содержимое заменится целиком.
   */
  noticeCode?: "secret_file" | "secret_mask" | "secret_archive" | "secret_replace";
  /** Только у `edit`. */
  diff?: DiffLine[];
}

/** План изменений, ожидающий решения человека (#205, #227). */
export interface PendingPlan {
  id: string;
  host: string;
  hostId: number;
  hostAddress: string;
  hostUser: string;
  /** Как назвался агент — со слов самого агента, проверить нечем. */
  client: string;
  /** Имя сессии агента (`darwaza-cyber`); пусто, если не назвалась. */
  agent: string;
  session: string;
  /** Зачем это делается — словами агента. */
  intent: string;
  steps: PlanStep[];
  /** Когда план будет отклонён сам, Unix-миллисекунды. */
  expiresAt: number;
  /** У сервера включена очередь (#318): план может встать в неё после подтверждения. */
  queue: PlanQueueNote | null;
}

/** Что сказать об очереди сервера в окне плана. Считает ядро. */
export interface PlanQueueNote {
  /** Сколько задач план правда будет ждать; 0 — начнётся сразу. */
  ahead: number;
  ttlSecs: number;
  /** План короткий: чужих тяжёлых и порога нагрузки не ждёт (#333). */
  light: boolean;
  /**
   * Идущая задача другой сессии агента, рядом с которой пойдёт короткий план.
   * Меняется, пока окно открыто (`agent://plan_queue`).
   */
  beside: { jobId: string; intent: string } | null;
}

/** Исход шага в итоге плана. Вывода команд здесь нет намеренно: он может нести секреты. */
export type StepOutcome = "done" | "failed" | "blocked" | "notRun";

export interface StepReport {
  title: string;
  /** `done` — код 0; `failed` — ненулевой код или сбой связи; `blocked` — запрещён, до сервера не дошёл; `notRun` — не выполнялся. */
  outcome: StepOutcome;
  exitCode: number | null;
}

/** Итог подтверждённого плана (#255); приходит событием после выполнения. */
export interface PlanReport {
  planId: string;
  host: string;
  /** `stopped` — остановлен на ошибке или запрещённом шаге: это не успех. */
  status: "completed" | "stopped";
  steps: StepReport[];
  /** Почему остановились; не длиннее 300 знаков. */
  reason: string | null;
  done: number;
  total: number;
  /** План прошёл без вопроса, под «доверием на время». */
  unattended: boolean;
}

/** Планы, прошедшие без вопроса и ещё не просмотренные человеком. */
export interface UnattendedSummary {
  count: number;
  /** Время самой старой непросмотренной записи (ISO). */
  since: string | null;
  /** Серверы как в журнале, без повторов, от последнего к первому. */
  hosts: string[];
  /** Отметка «просмотрено»: записи с id больше неё не просмотрены. */
  afterId: number;
}

/** Почему карточка плана больше не действует (#257). */
export type PlanGoneReason = "expired" | "rejected" | "cancelled" | "approved";

const PLAN_EVENT = "agent://plan";
const PLAN_GONE_EVENT = "agent://plan_gone";
const PLAN_QUEUE_EVENT = "agent://plan_queue";
const PLAN_RESULT_EVENT = "agent://plan_result";
const UNATTENDED_EVENT = "agent://unattended_changed";

/**
 * Планы агента, ожидающие подтверждения (#205, #206).
 *
 * Пока план здесь, вызов агента стоит и ждёт ответа. Поэтому карточку нельзя
 * просто закрыть — только подтвердить или отклонить: молча закрытое окно
 * оставило бы агента ждать до предела в пять минут, и человек не понял бы,
 * почему тот «завис».
 */
export const useAgentPlansStore = defineStore("agentPlans", () => {
  const queue = ref<PendingPlan[]>([]);
  const busy = ref(false);
  const error = ref<string | null>(null);
  /** Итоги выполненных планов, новые в конце. Окно результата убирает их само. */
  const results = ref<PlanReport[]>([]);
  /**
   * Планы, которые больше нельзя подтвердить: срок вышел, агент ушёл или план
   * отклонён с другой стороны. Карточка остаётся на экране, чтобы человек
   * понял, что произошло, а «Подтвердить» у неё неактивна. Убирается
   * `dismissGone(id)`.
   */
  const gone = ref<Record<string, PlanGoneReason>>({});
  /** Счётчик «без вопроса»: хранится в базе, переживает перезапуск. */
  const unattended = ref<UnattendedSummary>({ count: 0, since: null, hosts: [], afterId: 0 });

  /** Принимаем только сводку с числовым `count`: пустой ответ (старая заглушка) не обнуляет поле. */
  function setUnattended(s: UnattendedSummary | null | undefined) {
    if (s && typeof s.count === "number") unattended.value = s;
  }

  async function refreshUnattended(): Promise<void> {
    try {
      setUnattended(await invoke<UnattendedSummary | null>("agent_unattended_summary"));
    } catch (e) {
      // Счётчик перечитается по следующему событию.
      console.error("agent_unattended_summary:", e);
    }
  }

  /**
   * Только по действию человека: агент и время счётчик не сбрасывают.
   * `upToId` — номер последней записи, которую окно показало (отметка не
   * уходит дальше показанного и не двигается назад).
   */
  async function markUnattendedSeen(upToId: number): Promise<void> {
    setUnattended(
      await invoke<UnattendedSummary | null>("agent_unattended_mark_seen", { upToId }),
    );
  }

  function markGone(id: string, reason: PlanGoneReason) {
    if (queue.value.some((p) => p.id === id)) {
      gone.value = { ...gone.value, [id]: reason };
    }
  }

  function dismissGone(id: string) {
    const { [id]: _removed, ...rest } = gone.value;
    gone.value = rest;
    drop(id);
  }

  function dismissResult(planId: string) {
    results.value = results.value.filter((r) => r.planId !== planId);
  }

  function current(): PendingPlan | null {
    return queue.value[0] ?? null;
  }

  function drop(id: string) {
    queue.value = queue.value.filter((p) => p.id !== id);
  }

  /**
   * Спросить, что ждёт ответа.
   *
   * Нужно при запуске окна: план мог прийти, пока окно было закрыто, и без
   * этого он висел бы невидимым до самого предела ожидания.
   */
  async function refresh(): Promise<void> {
    try {
      const pending = await invoke<PendingPlan[]>("agent_plans_pending");
      // Слияние, а не замена: пока шёл запрос, событие нового плана уже могло
      // прийти и лечь в очередь — замена стёрла бы его, и план висел бы
      // невидимым до самого предела ожидания.
      const known = new Set(queue.value.map((p) => p.id));
      queue.value = [...queue.value, ...pending.filter((p) => !known.has(p.id))];
    } catch {
      // Молча: доступ агента — дополнение, а не условие работы. Окно, не
      // открывшееся из-за недоступной очереди планов, отрезало бы человека
      // от собственных серверов на ровном месте.
    }
  }

  async function subscribe(): Promise<UnlistenFn> {
    // Сначала слушатели, потом запрос уже ожидающих: в обратном порядке план,
    // пришедший между ответом и подпиской, не попадал никуда. Повтор исключён
    // проверкой по id.
    const unlistenPlan = await listen<PendingPlan>(PLAN_EVENT, (e) => {
      // Повтор возможен, если событие пришло сразу после refresh.
      if (!queue.value.some((p) => p.id === e.payload.id)) {
        queue.value = [...queue.value, e.payload];
      }
    });
    // Очередь сервера изменилась, пока план ждёт ответа: и у открытого, и у тех,
    // что стоят за ним.
    const unlistenQueue = await listen<{ id: string; queue: PlanQueueNote }>(
      PLAN_QUEUE_EVENT,
      (e) => {
        queue.value = queue.value.map((p) =>
          p.id === e.payload.id ? { ...p, queue: e.payload.queue } : p,
        );
      },
    );
    const unlistenGone = await listen<{ id: string; reason: PlanGoneReason }>(
      PLAN_GONE_EVENT,
      (e) => {
        // Свой отказ карточка уже убрала сама; чужой или по сроку — помечаем.
        // «approved» — подтвердили из уведомления: итог придёт как plan_result.
        if (e.payload.reason !== "rejected" && e.payload.reason !== "approved")
          markGone(e.payload.id, e.payload.reason);
        else drop(e.payload.id);
      },
    );
    const unlistenResult = await listen<PlanReport>(PLAN_RESULT_EVENT, (e) => {
      results.value = [...results.value.filter((r) => r.planId !== e.payload.planId), e.payload];
    });
    const unlistenUnattended = await listen<UnattendedSummary>(UNATTENDED_EVENT, (e) => {
      setUnattended(e.payload);
    });
    await refreshUnattended();
    await refresh();
    return () => {
      unlistenUnattended();
      unlistenPlan();
      unlistenResult();
      unlistenQueue();
      unlistenGone();
    };
  }

  /**
   * `besideJobId` — номер идущей задачи, которая стояла в окне в момент нажатия
   * (`queue.beside.jobId`). Без него перезапуск службы ждёт конца чужой задачи.
   */
  async function answer(
    id: string,
    approve: boolean,
    besideJobId: string | null = null,
  ): Promise<void> {
    if (busy.value) return;
    busy.value = true;
    error.value = null;
    try {
      const answered = approve
        ? await invoke<boolean>("agent_plan_approve", { id, besideJobId })
        : await invoke<boolean>("agent_plan_reject", { id });
      // `false` при подтверждении — плана уже нет (агент не дождался): карточку
      // не убираем молча, а помечаем, как после события plan_gone.
      if (approve && !answered) markGone(id, "expired");
      else drop(id);
    } catch (e) {
      error.value = errorText(e);
    } finally {
      busy.value = false;
    }
  }

  /** Отклонить всё разом — когда агент делает явно не то. */
  async function rejectAll(): Promise<void> {
    busy.value = true;
    try {
      await invoke<number>("agent_plans_reject_all");
      queue.value = [];
    } catch (e) {
      error.value = errorText(e);
    } finally {
      busy.value = false;
    }
  }

  return { queue, busy, error, results, gone, unattended, refreshUnattended, markUnattendedSeen, dismissGone, dismissResult, current, refresh, subscribe, answer, rejectAll };
});
