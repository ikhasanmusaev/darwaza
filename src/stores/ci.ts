import { defineStore } from "pinia";
import { reactive, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  CI_RUNS_EVENT,
  ciApi,
  type CiJob,
  type CiActionKind,
  type CiActionsState,
  type CiConfirmation,
  type CiJobLog,
  type CiLatest,
  type CiLink,
  type CiProvider,
  type CiRuns,
  type CiRunsEvent,
  type CiToken,
  type CiTokenInspected,
} from "../api/ci";
import { errorText } from "../lib/errors";

/** Запуски одной связи — то, что читает панель. */
export interface LinkRuns extends CiRuns {
  loading: boolean;
}

function emptyRuns(): LinkRuns {
  return {
    runs: [],
    fetchedAt: 0,
    problem: null,
    problemHost: null,
    retryAt: null,
    loading: false,
  };
}

/**
 * CI в терминале (#180). Исключений стор не бросает: действие возвращает
 * `false`/`null`, а текст отказа лежит в `error`. Код `errors.ciTokenWide`
 * стор не прячет: окно показывает согласие и повторяет вызов с `acceptWide`.
 */
export const useCiStore = defineStore("ci", () => {
  const tokens = ref<CiToken[]>([]);
  const links = ref<CiLink[]>([]);
  const latest = ref<CiLatest[]>([]);
  const error = ref<string | null>(null);
  /** Код последнего отказа (`errors.…`), чтобы окно отличило `ciTokenWide`. */
  const errorCode = ref<string | null>(null);
  const byLink = reactive<Record<number, LinkRuns>>({});

  function fail(e: unknown) {
    error.value = errorText(e);
    errorCode.value = e instanceof Error ? e.message : String(e);
  }

  function clearError() {
    error.value = null;
    errorCode.value = null;
  }

  function forLink(linkId: number): LinkRuns {
    if (!byLink[linkId]) byLink[linkId] = emptyRuns();
    return byLink[linkId];
  }

  function linksOf(hostId: number): CiLink[] {
    return links.value.filter((l) => l.hostId === hostId);
  }

  async function loadTokens(): Promise<void> {
    try {
      tokens.value = await ciApi.tokens();
    } catch (e) {
      fail(e);
    }
  }

  async function loadLinks(hostId?: number): Promise<void> {
    try {
      const fresh = await ciApi.links(hostId);
      // Список по хосту заменяет только его связи, полный — все.
      links.value =
        hostId === undefined
          ? fresh
          : [...links.value.filter((l) => l.hostId !== hostId), ...fresh];
    } catch (e) {
      fail(e);
    }
  }

  async function loadLatest(): Promise<void> {
    try {
      latest.value = await ciApi.latest();
    } catch {
      // Значки — дополнение: без них список серверов остаётся рабочим.
    }
  }

  /** Спросить сервис и запомнить; ошибки сети — это `problem`, не исключение. */
  async function refresh(linkId: number): Promise<void> {
    const state = forLink(linkId);
    state.loading = true;
    try {
      Object.assign(state, await ciApi.runs(linkId));
    } catch (e) {
      fail(e);
    } finally {
      state.loading = false;
    }
  }

  const load = refresh;

  async function watch(linkId: number, on: boolean): Promise<void> {
    try {
      await ciApi.watch(linkId, on);
    } catch (e) {
      fail(e);
    }
  }

  async function jobs(linkId: number, runId: string): Promise<CiJob[] | null> {
    clearError();
    try {
      return await ciApi.jobs(linkId, runId);
    } catch (e) {
      fail(e);
      return null;
    }
  }

  /** Лог разобран ядром; в сторе не хранится — окно держит его само. */
  async function jobLog(linkId: number, jobId: string): Promise<CiJobLog | null> {
    clearError();
    try {
      return await ciApi.jobLog(linkId, jobId);
    } catch (e) {
      fail(e);
      return null;
    }
  }

  async function actionsState(linkId: number): Promise<CiActionsState | null> {
    try {
      return await ciApi.actionsState(linkId);
    } catch (e) {
      fail(e);
      return null;
    }
  }

  /** Шаг 1: ядро собирает текст подтверждения по номерам связи и запуска. */
  async function prepareAction(
    linkId: number,
    kind: CiActionKind,
    runId?: string,
  ): Promise<CiConfirmation | null> {
    clearError();
    try {
      return await ciApi.prepareAction(linkId, kind, runId);
    } catch (e) {
      fail(e);
      return null;
    }
  }

  /** Шаг 2: выполнить подготовленное. После успеха список обновляется. */
  async function confirmAction(linkId: number, actionId: string): Promise<boolean> {
    clearError();
    try {
      await ciApi.confirmAction(actionId);
      void refresh(linkId);
      return true;
    } catch (e) {
      fail(e);
      return false;
    }
  }

  async function dismissAction(actionId: string): Promise<void> {
    try {
      await ciApi.dismissAction(actionId);
    } catch {
      // Подтверждение само устареет через две минуты.
    }
  }

  async function inspectToken(provider: CiProvider, token: string): Promise<CiTokenInspected | null> {
    clearError();
    try {
      return await ciApi.inspectToken(provider, token);
    } catch (e) {
      fail(e);
      return null;
    }
  }

  async function addToken(
    provider: CiProvider,
    label: string,
    token: string,
    acceptWide = false,
  ): Promise<CiToken | null> {
    clearError();
    try {
      const saved = await ciApi.addToken(provider, label, token, acceptWide);
      await loadTokens();
      return saved;
    } catch (e) {
      fail(e);
      return null;
    }
  }

  async function checkToken(id: number): Promise<boolean> {
    clearError();
    try {
      await ciApi.checkToken(id);
      await loadTokens();
      return true;
    } catch (e) {
      fail(e);
      return false;
    }
  }

  async function removeToken(id: number): Promise<boolean> {
    clearError();
    try {
      await ciApi.removeToken(id);
      await Promise.all([loadTokens(), loadLinks()]);
      return true;
    } catch (e) {
      fail(e);
      return false;
    }
  }

  async function openTokenPage(provider: CiProvider, write: boolean): Promise<void> {
    try {
      await ciApi.openTokenPage(provider, write);
    } catch (e) {
      fail(e);
    }
  }

  async function openRun(linkId: number, runId: string): Promise<void> {
    try {
      await ciApi.openRun(linkId, runId);
    } catch (e) {
      fail(e);
    }
  }

  async function addLink(link: Parameters<typeof ciApi.addLink>[0]): Promise<CiLink | null> {
    clearError();
    try {
      const saved = await ciApi.addLink(link);
      links.value = [...links.value, saved];
      return saved;
    } catch (e) {
      fail(e);
      return null;
    }
  }

  async function updateLink(
    id: number,
    patch: { tokenId: number | null; branch: string | null; workflow: string | null },
  ): Promise<CiLink | null> {
    clearError();
    try {
      const saved = await ciApi.updateLink(id, patch);
      links.value = links.value.map((l) => (l.id === id ? saved : l));
      return saved;
    } catch (e) {
      fail(e);
      return null;
    }
  }

  async function removeLink(id: number): Promise<boolean> {
    clearError();
    try {
      await ciApi.removeLink(id);
      links.value = links.value.filter((l) => l.id !== id);
      delete byLink[id];
      return true;
    } catch (e) {
      fail(e);
      return false;
    }
  }

  function onRuns(event: CiRunsEvent) {
    const { linkId, ...runs } = event;
    Object.assign(forLink(linkId), runs, { loading: false });
    // Значок в списке серверов берёт последний известный статус.
    void loadLatest();
  }

  /** Один раз при старте окна (из Layout). */
  async function subscribe(): Promise<UnlistenFn> {
    return listen<CiRunsEvent>(CI_RUNS_EVENT, (e) => onRuns(e.payload));
  }

  return {
    tokens,
    links,
    latest,
    error,
    errorCode,
    forLink,
    linksOf,
    loadTokens,
    loadLinks,
    loadLatest,
    refresh,
    load,
    watch,
    jobs,
    jobLog,
    actionsState,
    prepareAction,
    confirmAction,
    dismissAction,
    inspectToken,
    addToken,
    checkToken,
    removeToken,
    openTokenPage,
    openRun,
    addLink,
    updateLink,
    removeLink,
    subscribe,
  };
});
