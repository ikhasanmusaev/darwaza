import { defineStore } from "pinia";
import { reactive } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  AUDIT_FINISHED_EVENT,
  AUDIT_PROGRESS_EVENT,
  auditApi,
  type AuditFinished,
  type AuditProgress,
  type AuditReport,
  type CheckRow,
} from "../api/audit";
import { errorText } from "../lib/errors";

/** Состояние аудита одного хоста — то, что читает окно. */
export interface HostAudit {
  running: boolean;
  auditId: string | null;
  progress: { done: number; total: number; current: string | null } | null;
  /**
   * Одно поле для окна: пока идёт прогон — копится из событий хода, после
   * завершения — итоговый список (в том числе у «Остановить» и общего срока).
   */
  checks: CheckRow[];
  report: AuditReport | null;
  /** Переведённый текст отказа запуска или остановки; исключений стор не бросает. */
  error: string | null;
}

function empty(): HostAudit {
  return { running: false, auditId: null, progress: null, checks: [], report: null, error: null };
}

/**
 * Аудит сервера (#280). Один раз при старте окна зовётся `subscribe()`:
 * прогон переживает уход со страницы и возвращение.
 */
export const useAuditStore = defineStore("audit", () => {
  const byHost = reactive<Record<number, HostAudit>>({});

  function forHost(hostId: number): HostAudit {
    if (!byHost[hostId]) byHost[hostId] = empty();
    return byHost[hostId];
  }

  function onProgress(p: AuditProgress) {
    const state = forHost(p.hostId);
    // Незапущенный нами аудит (событие пришло раньше ответа команды) тоже берём.
    if (state.auditId && state.auditId !== p.auditId) return;
    state.running = true;
    state.auditId = p.auditId;
    state.progress = { done: p.done, total: p.total, current: p.current };
    for (const row of p.checks) {
      const at = state.checks.findIndex((c) => c.id === row.id);
      if (at >= 0) state.checks[at] = row;
      else state.checks.push(row);
    }
  }

  function onFinished(f: AuditFinished) {
    const state = forHost(f.hostId);
    if (state.auditId && state.auditId !== f.auditId) return;
    state.running = false;
    state.auditId = null;
    state.progress = null;
    state.report = f.report;
    state.checks = f.report.checks;
  }

  /** Запустить аудит. Ошибка запуска — в `error`, не исключением. */
  async function start(hostId: number): Promise<void> {
    const state = forHost(hostId);
    if (state.running) return;
    state.error = null;
    state.running = true;
    state.progress = { done: 0, total: 0, current: null };
    state.checks = [];
    try {
      const id = await auditApi.start(hostId);
      // Событие хода могло прийти раньше ответа: id уже выставлен им.
      if (!state.auditId) state.auditId = id;
    } catch (e) {
      state.running = false;
      state.progress = null;
      state.error = errorText(e);
    }
  }

  /** Остановить: окно покажет то, что успели. */
  async function cancel(hostId: number): Promise<void> {
    const state = forHost(hostId);
    if (!state.running || !state.auditId) return;
    state.error = null;
    try {
      await auditApi.cancel(state.auditId);
    } catch (e) {
      state.error = errorText(e);
    }
  }

  /** Загрузить последний итог хоста (если был и ничего не идёт). */
  async function load(hostId: number): Promise<void> {
    const state = forHost(hostId);
    if (state.running) return;
    try {
      const report = await auditApi.last(hostId);
      if (report && !state.running) {
        state.report = report;
        state.checks = report.checks;
      }
    } catch {
      // Молча: последнего итога нет — окно просто покажет кнопку запуска.
    }
  }

  async function subscribe(): Promise<UnlistenFn> {
    const unlistenProgress = await listen<AuditProgress>(AUDIT_PROGRESS_EVENT, (e) =>
      onProgress(e.payload),
    );
    const unlistenFinished = await listen<AuditFinished>(AUDIT_FINISHED_EVENT, (e) =>
      onFinished(e.payload),
    );
    return () => {
      unlistenProgress();
      unlistenFinished();
    };
  }

  return { forHost, start, cancel, load, subscribe };
});
