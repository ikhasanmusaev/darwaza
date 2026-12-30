import { defineStore } from "pinia";
import { ref, computed } from "vue";
import { knownHostsApi, type KnownHost } from "../api/known_hosts";
import type { HostKeyPromptPayload } from "../lib/eventBus";

function errMessage(e: unknown): string {
  if (e instanceof Error) return e.message;
  if (typeof e === "string") return e;
  return String(e);
}

export const useKnownHostsStore = defineStore("knownHosts", () => {
  const knownHosts = ref<KnownHost[]>([]);
  const loading = ref(false);
  const error = ref<string | null>(null);
  const initialized = ref(false);

  /**
   * Очередь pending host-key prompt'ов. Один глобальный диалог в Layout берёт
   * первый из очереди и просит пользователя accept/reject. После ответа
   * элемент извлекается, диалог берёт следующий (если есть).
   */
  const prompts = ref<HostKeyPromptPayload[]>([]);
  const activePrompt = computed(() => prompts.value[0] ?? null);

  async function fetchAll() {
    loading.value = true;
    error.value = null;
    try {
      knownHosts.value = await knownHostsApi.list();
      initialized.value = true;
    } catch (e) {
      error.value = errMessage(e);
    } finally {
      loading.value = false;
    }
  }

  /**
   * Загрузить один раз и дождаться загрузки, даже если её начал кто-то другой.
   *
   * Прежняя проверка `!loading.value` возвращала управление СРАЗУ, когда
   * запрос уже был в пути: вызывающий читал пустой список и решал, что данных
   * нет. Так пропадала выбранная идентификация в форме хоста и появлялось
   * «Host topilmadi» на существующем хосте (2026-08-28). Держим сам запрос и
   * ждём его.
   */
  let inflight: Promise<void> | null = null;
  async function ensureLoaded() {
    if (initialized.value) return;
    inflight ??= fetchAll().finally(() => {
      inflight = null;
    });
    await inflight;
  }

  async function remove(id: number): Promise<void> {
    await knownHostsApi.remove(id);
    knownHosts.value = knownHosts.value.filter((kh) => kh.id !== id);
  }

  async function clear(): Promise<void> {
    await knownHostsApi.clear();
    knownHosts.value = [];
  }

  // ── Prompt queue (TOFU) ──────────────────────────────────────────────

  /** Обработчик события `session:host_key_prompt` — кладёт в очередь. */
  function enqueuePrompt(p: HostKeyPromptPayload) {
    // Вопрос без номера нельзя ни принять, ни отклонить: карточка, на которую
    // нечем ответить, хуже отсутствующей. В очередь такое не кладём.
    if (!p.promptId) {
      console.error("session:host_key_prompt без promptId — вопрос отброшен", p.sessionId);
      return;
    }
    prompts.value = [...prompts.value, p];
  }

  /** Снять prompt из очереди по номеру вопроса (после accept/reject). */
  function dequeuePrompt(promptId: string) {
    prompts.value = prompts.value.filter((p) => p.promptId !== promptId);
  }

  /**
   * Ядро отвечает «вопрос не ждёт этого ответа» (другой номер или уже снят):
   * карточку убираем, ответить на неё нечем. Другие ошибки (например, ключ не
   * записан) карточку оставляют: человек повторит или откажется.
   */
  function isGone(e: unknown): boolean {
    const text = typeof e === "string" ? e : e instanceof Error ? e.message : "";
    return text.includes("errors.hostKeyPromptNotWaiting");
  }

  async function answerPrompt(
    promptId: string,
    call: (sessionId: string, promptId: string) => Promise<void>,
  ): Promise<void> {
    const prompt = prompts.value.find((p) => p.promptId === promptId);
    if (!prompt) return;
    try {
      await call(prompt.sessionId, promptId);
    } catch (e) {
      if (isGone(e)) dequeuePrompt(promptId);
      throw e;
    }
    dequeuePrompt(promptId);
  }

  async function accept(promptId: string) {
    await answerPrompt(promptId, knownHostsApi.acceptHostKey);
    // Обновим локальный кэш чтобы UI Settings → Known Hosts видел новую запись.
    if (initialized.value) await fetchAll();
  }

  async function reject(promptId: string) {
    await answerPrompt(promptId, knownHostsApi.rejectHostKey);
  }

  return {
    knownHosts,
    loading,
    error,
    initialized,
    prompts,
    activePrompt,
    fetchAll,
    ensureLoaded,
    remove,
    clear,
    enqueuePrompt,
    dequeuePrompt,
    accept,
    reject,
  };
});
