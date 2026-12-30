<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import {
  AlertDialogRoot,
  AlertDialogPortal,
  AlertDialogOverlay,
  AlertDialogContent,
  AlertDialogTitle,
  AlertDialogDescription,
} from "radix-vue";
import { Ban, Bot, TriangleAlert } from "lucide-vue-next";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { useAgentPlansStore, type PendingPlan } from "../stores/agent_plans";
import { useFreshLock, useQueueGap } from "../lib/freshLock";
import { gateShown } from "../lib/gates";
import { clip, pushNote } from "../lib/notifyCenter";
import { copyUnfolded } from "../lib/foldText";
import BlockedReason from "./BlockedReason.vue";
import FoldedText from "./FoldedText.vue";
import PlanDiff from "./PlanDiff.vue";

const { t } = useI18n();
const store = useAgentPlansStore();
const plan = computed(() => store.current());
const goneReason = computed(() => {
  if (!plan.value) return undefined;
  return store.gone[plan.value.id] ?? (plan.value.expiresAt <= now.value ? "expired" : undefined);
});
const isGone = computed(() => goneReason.value !== undefined);
const rejectButton = ref<HTMLButtonElement | null>(null);
const dismissButton = ref<HTMLButtonElement | null>(null);
const now = ref(Date.now());
let unlisten: UnlistenFn | null = null;
let clock: ReturnType<typeof setInterval> | null = null;

onMounted(async () => {
  unlisten = await store.subscribe();
  clock = setInterval(() => (now.value = Date.now()), 1000);
});

onBeforeUnmount(() => {
  unlisten?.();
  if (clock) clearInterval(clock);
});

/**
 * «Подтвердить» не принимает нажатие первые мгновения после появления КАЖДОГО
 * плана. Кнопка при этом выглядит обычной (серой она бывает по другим
 * причинам: идёт ответ, план недействителен, выполнять нечего), поэтому
 * единственный рубеж — проверка в `approveCurrent`.
 *
 * Планы из очереди приходят в то же окно, кнопка стоит на том же месте: второй
 * щелчок двойного нажатия иначе подтвердил бы следующий план непрочитанным.
 * Фокус на «Отклонить» защищает только клавиатуру. У отказа свой замок
 * (`rejectLock`). Так же устроено окно ключа сервера.
 */
const gap = useQueueGap(() => plan.value?.id);
/** План на экране: не пауза и не под экраном разблокировки. */
const open = computed(() => plan.value !== null && !gap.value && !gateShown.value);
/**
 * Замок включается заново и тогда, когда у открытого плана сменилась строка об
 * очереди: человек соглашается на соседство с задачей, которую видел. Ядро может
 * прислать то же самое повторно — тогда замок не трогаем.
 */
const approveLock = useFreshLock(
  () => {
    if (!open.value || !plan.value) return undefined;
    const queue = plan.value.queue;
    return queue ? JSON.stringify([plan.value.id, queue.beside?.jobId ?? null, queueText(queue)]) : plan.value.id;
  },
  { secondPress: true },
);
const approveLocked = approveLock.locked;
/**
 * Отказ тоже не принимается первые мгновения, а с клавиатуры — и пока человек
 * печатает: окно встаёт посреди набора в терминале, и пробел, Enter или Esc
 * отклоняли план, которого никто не видел. От строки об очереди не зависит.
 */
const rejectLock = useFreshLock(() => (open.value ? plan.value?.id : undefined), { secondPress: true, typing: true });
const rejectLocked = rejectLock.locked;

watch(
  () => plan.value?.id,
  async (id) => {
    if (!id) return;
    await nextTick();
    rejectButton.value?.focus();
  },
  { immediate: true },
);

/**
 * Следующий план открывает окно заново (после паузы): фокус — на безопасной
 * кнопке, а не на первой по порядку.
 */
function focusSafe(event: Event) {
  event.preventDefault();
  (isGone.value ? dismissButton.value : rejectButton.value)?.focus();
}

// План перестал действовать, пока окно открыто: «Отклонить» под фокусом стала
// неактивной, и с клавиатуры фокус остался бы ни на чём. Переносим его на
// единственную кнопку, которая ещё что-то делает.
watch(isGone, async (gone) => {
  if (!gone) return;
  await nextTick();
  dismissButton.value?.focus();
});

/** Пометки, для которых есть свой текст. Незнакомая не пропадает молча: у неё общий. */
const NOTICES = ["secret_file", "secret_mask", "secret_archive", "secret_replace"];
function noticeText(code: string): string {
  return t(`agentPlan.noticeWhy.${NOTICES.includes(code) ? code : "other"}`);
}
const noticed = computed(() => plan.value?.steps.filter((step) => step.noticeCode).length ?? 0);

const stepsList = ref<HTMLElement | null>(null);
/** В длинном плане отмеченный шаг стоит ниже видимого: строка над списком ведёт к первому. */
function showNoticed() {
  stepsList.value?.querySelector("[data-notice]")?.scrollIntoView({ block: "start" });
}

/** Список шагов прокручивается, и сколько строк — команд, правок, причин и пометок — ниже видимого. */
const overflowing = ref(false);
const below = ref(0);
function measureBelow() {
  const list = stepsList.value;
  if (!list) return;
  const bottom = list.getBoundingClientRect().top + list.clientTop + list.clientHeight;
  let lines = 0;
  for (const block of list.querySelectorAll<HTMLElement>("[data-lines]")) {
    const rect = block.getBoundingClientRect();
    const hidden = Math.min(rect.bottom - bottom, rect.height);
    // Доли точки — округление раскладки, а не строка.
    if (hidden > 1) lines += Math.ceil((hidden - 1) / Number.parseFloat(getComputedStyle(block).lineHeight));
  }
  below.value = lines;
  overflowing.value = list.scrollHeight > list.clientHeight + 1;
}
let listObserver: ResizeObserver | null = null;
watch(
  [stepsList, () => plan.value?.id],
  ([list]) => {
    listObserver?.disconnect();
    listObserver = null;
    if (!list) return;
    // Следующий план читают с начала, а не с места, где остановились в прежнем.
    list.scrollTop = 0;
    // Первый замер наблюдатель делает сам, сразу после раскладки.
    listObserver = new ResizeObserver(measureBelow);
    listObserver.observe(list);
  },
  { flush: "post" },
);
onBeforeUnmount(() => listObserver?.disconnect());

function nothingWillRun(plan: PendingPlan) {
  return plan.steps.every((step) => step.kind === "blocked" || step.kind === "skipped");
}

/** Когда план начнёт выполняться. Короткий не ждёт тяжёлую задачу другой сессии агента. */
function queueText(queue: NonNullable<PendingPlan["queue"]>): string {
  const minutes = Math.round(queue.ttlSecs / 60);
  if (queue.ahead > 0) {
    return t(queue.light ? "agentPlan.queueBusyLight" : "agentPlan.queueBusy", { ahead: queue.ahead, minutes });
  }
  return t(queue.light ? "agentPlan.queueLight" : "agentPlan.queueMaybe", { minutes });
}

/** Задача рядом сменилась при открытом окне: строку ненадолго выделяем, чтобы её перечитали. */
const BESIDE_FLASH_MS = 2000;
const besideChanged = ref(false);
let besideTimer: ReturnType<typeof setTimeout> | undefined;
watch(
  [() => plan.value?.id, () => plan.value?.queue?.beside?.jobId],
  ([id, job], [previousId, previousJob]) => {
    clearTimeout(besideTimer);
    besideChanged.value = id !== undefined && id === previousId && job !== undefined && job !== previousJob;
    if (besideChanged.value) besideTimer = setTimeout(() => (besideChanged.value = false), BESIDE_FLASH_MS);
  },
);
onBeforeUnmount(() => clearTimeout(besideTimer));

function remaining(expiresAt: number): string {
  const seconds = Math.max(0, Math.ceil((expiresAt - now.value) / 1000));
  return `${String(Math.floor(seconds / 60)).padStart(2, "0")}:${String(seconds % 60).padStart(2, "0")}`;
}

/**
 * Ответить на план и оставить в истории отметку, что спрашивали и что решили.
 * Ни команд, ни замысла в отметке нет: слова агента не должны оставаться под
 * колокольчиком после закрытия окна. Замысел есть в отчётах, туда и ведёт переход.
 */
function decide(asked: PendingPlan, approve: boolean) {
  // Номер задачи, которая сейчас в строке: рядом с другой ядро план не пустит.
  void store.answer(asked.id, approve, asked.queue?.beside?.jobId ?? null).then(() => {
    // Ответ не ушёл — стор держит ошибку, и отметка была бы неправдой.
    if (store.error) return;
    pushNote({
      kind: "planDecision",
      group: "agent",
      source: "agent",
      level: "info",
      toast: false,
      mergeKey: asked.id,
      title: { key: approve ? "notify.planApproved" : "notify.planRejected", params: { host: clip(asked.host, 60) } },
      go: { path: "/logs" },
    });
  });
}

function rejectCurrent(event: Event) {
  if (!plan.value || store.busy) return;
  if (isGone.value) {
    store.dismissGone(plan.value.id);
    return;
  }
  if (!rejectLock.allows(event)) return;
  decide(plan.value, false);
}

function rejectEvery(event: Event) {
  if (store.busy || !rejectLock.allows(event)) return;
  void store.rejectAll();
}

/** Замок проверяется только здесь: кнопка на время замка не отключается. */
function approveCurrent(event: MouseEvent) {
  if (!plan.value || store.busy || isGone.value || !approveLock.allows(event)) return;
  if (nothingWillRun(plan.value)) return;
  decide(plan.value, true);
}
</script>

<template>
  <!-- Пауза между вопросами: слой берёт на себя щелчок, пришедший вдогонку.
       В body и выше других окон; pointer-events-auto — потому что открытое
       рядом модальное окно выключает щелчки у всего body. -->
  <Teleport to="body">
    <div v-if="gap" data-testid="question-gap" class="fixed inset-0 z-[85] bg-scrim pointer-events-auto" />
  </Teleport>
  <!-- Монтируется при открытии: окно, открытое позже, встаёт в body последним и рисуется поверх остальных. -->
  <AlertDialogRoot v-if="open" :open="true">
    <AlertDialogPortal>
      <AlertDialogOverlay class="fixed inset-0 bg-scrim z-50" />
      <AlertDialogContent
        v-if="plan"
        data-testid="agent-plan-dialog"
        class="fixed z-50 top-1/2 left-1/2 dialog-center bg-surface-card border border-edge rounded-r12 shadow-e2 w-full max-w-3xl max-h-[90vh] p-6 flex flex-col focus:outline-none"
        @open-auto-focus="focusSafe"
        @keydown.esc.prevent.stop="rejectCurrent"
      >
        <div class="flex items-start justify-between gap-4 mb-3">
          <div class="flex items-center gap-2 text-agent-text">
            <Bot :size="18" />
            <span class="text-[10px] font-mono font-bold tracking-wider">AGENT</span>
            <!-- Имя и сессию агент выбирает сам: каждое значение изолировано,
                 чтобы буквы письма справа налево не переставили соседние слова. -->
            <i18n-t
              keypath="agentPlan.clientSelfReported"
              tag="span"
              scope="global"
              class="text-xs text-on-surface-muted"
              data-testid="agent-plan-caller"
            >
              <template #client>
                <template v-if="plan.agent && plan.client"><bdi>{{ plan.agent }}</bdi> (<bdi>{{ plan.client }}</bdi>)</template>
                <bdi v-else>{{ plan.agent || plan.client || t("agentPlan.clientUnknown") }}</bdi>
              </template>
              <template #session><bdi>{{ plan.session || "—" }}</bdi></template>
            </i18n-t>
          </div>
          <span class="text-xs text-on-surface-muted shrink-0">{{ t("agentPlan.journal") }}</span>
        </div>

        <AlertDialogTitle class="text-dialog-title text-on-surface">
          {{ t("agentPlan.title", { host: plan.host }) }}
        </AlertDialogTitle>
        <p class="mt-1 font-mono text-mono text-on-surface-muted">
          {{ plan.hostUser }}@{{ plan.hostAddress }}
          · {{ t("agentPlan.steps", { count: plan.steps.length }) }}
          · {{ t("agentPlan.blockedCount", { count: plan.steps.filter((step) => step.kind === "blocked").length }) }}
          · {{ t("agentPlan.skippedCount", { count: plan.steps.filter((step) => step.kind === "skipped").length }) }}
        </p>

        <!-- Пояснение агента — обычный текст на любом языке: направление по
             содержимому, но изолированно, чтобы не переставить соседние надписи. -->
        <AlertDialogDescription
          class="mt-3 text-body text-on-surface [unicode-bidi:isolate]"
          dir="auto"
          data-testid="agent-plan-intent"
        >
          {{ plan.intent }}
        </AlertDialogDescription>
        <p class="mt-1 text-xs text-on-surface-muted">
          {{ t("agentPlan.executionHint") }}
        </p>

        <!-- Очередь сервера (#318): подтверждённый план может выполниться не сразу — сказано до ответа. -->
        <p
          v-if="plan.queue"
          data-testid="agent-plan-queue"
          class="mt-3 rounded-r8 border border-warning/40 bg-warning-soft px-3 py-2 text-sm text-warning-text"
        >
          {{ queueText(plan.queue) }}
        </p>
        <!-- Что идёт на сервере прямо сейчас, словами агента той задачи. Высота постоянная
             и без задачи: иначе кнопки сдвигались бы под указателем. -->
        <div
          v-if="plan.queue"
          class="mt-2 h-16 shrink-0 overflow-y-auto rounded-r8 border px-3 py-1.5 transition-colors"
          :class="besideChanged ? 'border-warning bg-warning-soft' : plan.queue.beside ? 'border-edge' : 'border-transparent'"
          aria-live="polite"
          data-testid="agent-plan-beside-slot"
        >
          <div v-if="plan.queue.beside" data-testid="agent-plan-beside" :data-changed="besideChanged">
            <p class="text-xs text-on-surface-muted">{{ t("agentPlan.queueBeside") }}</p>
            <blockquote
              dir="auto"
              class="mt-0.5 border-l-2 border-edge pl-2 text-sm text-on-surface [overflow-wrap:anywhere] [unicode-bidi:isolate]"
              data-testid="agent-plan-beside-intent"
              @copy="copyUnfolded"
            ><FoldedText :text="plan.queue.beside.intent" /></blockquote>
          </div>
        </div>

        <p
          v-if="isGone"
          data-testid="agent-plan-gone"
          class="mt-3 rounded-r8 border border-warning/40 bg-warning-soft px-3 py-2 text-sm text-warning-text"
        >
          {{ t(`agentPlan.gone.${goneReason}`) }}
        </p>

        <div
          v-if="store.error"
          class="mt-3 bg-danger-soft border border-danger/40 text-danger-text text-sm rounded-r8 px-3 py-2"
        >
          {{ store.error }}
        </div>

        <button
          v-if="noticed > 0"
          type="button"
          data-testid="agent-plan-notice-count"
          class="mt-3 flex w-full items-start gap-2 rounded-r8 border border-warning/40 bg-warning-soft px-3 py-2 text-left text-sm text-warning-text outline-none focus-visible:ring-2 focus-visible:ring-accent"
          @click="showNoticed"
        >
          <TriangleAlert :size="16" class="mt-0.5 shrink-0" />
          <span class="min-w-0 flex-1">{{ t("agentPlan.noticeCount", { count: noticed }) }}</span>
        </button>

        <ol
          ref="stepsList"
          data-testid="agent-plan-steps"
          class="mt-4 min-h-0 overflow-y-auto border border-edge rounded-r8 divide-y divide-edge-subtle"
          @scroll.passive="measureBelow"
          @copy="copyUnfolded"
        >
          <li v-for="(step, i) in plan.steps" :key="i" :data-notice="step.noticeCode" class="px-3 py-3">
            <div class="flex items-start gap-3">
              <span class="w-5 text-right font-mono text-mono text-on-surface-muted select-none">
                {{ i + 1 }}
              </span>
              <div class="min-w-0 flex-1">
                <div class="flex items-start justify-between gap-3">
                  <!-- Команда читается в том порядке, в каком выполнится: буквы
                       письма справа налево не должны переставлять соседние знаки. -->
                  <code
                    dir="ltr"
                    data-testid="agent-plan-step-title"
                    data-lines
                    class="min-w-0 font-mono text-mono whitespace-pre-wrap break-words [unicode-bidi:bidi-override]"
                    :class="
                      step.kind === 'blocked'
                        ? 'text-danger-text line-through'
                        : step.kind === 'skipped'
                          ? 'text-on-surface-muted line-through'
                          : 'text-on-surface'
                    "
                    ><FoldedText :text="step.title" /></code
                  >
                  <span
                    class="shrink-0 px-2 py-0.5 rounded-full border text-[9px] font-mono font-bold uppercase"
                    :class="
                      step.kind === 'blocked'
                        ? 'border-danger/40 text-danger-text'
                        : step.kind === 'skipped'
                          ? 'border-edge text-on-surface-muted'
                          : 'border-edge text-on-surface-muted'
                    "
                  >
                    {{ t(`agentPlan.kind.${step.kind}`) }}
                  </span>
                </div>
                <!-- Причина и пометка — наши слова: свой фон и значок, вне текста шага,
                     чтобы команда агента не могла нарисовать такую же строку. -->
                <div
                  v-if="step.blockedReason || step.blockedCode"
                  class="mt-1.5 flex items-start gap-1.5 rounded-r6 border border-danger/40 bg-danger-soft px-2 py-1.5 text-xs text-danger-text"
                >
                  <Ban :size="13" class="mt-0.5 shrink-0" />
                  <p
                    dir="auto"
                    class="min-w-0 flex-1 [overflow-wrap:anywhere] [unicode-bidi:isolate]"
                    data-testid="agent-plan-blocked-reason"
                    data-lines
                  >
                    <BlockedReason :code="step.blockedCode" :arg="step.blockedArg" :reason="step.blockedReason" />
                  </p>
                </div>
                <p
                  v-if="step.noticeCode"
                  data-testid="agent-plan-notice"
                  :data-code="step.noticeCode"
                  class="mt-1.5 flex items-start gap-1.5 rounded-r6 border border-warning/40 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
                >
                  <TriangleAlert :size="13" class="mt-0.5 shrink-0" />
                  <span data-lines class="min-w-0 flex-1">{{ noticeText(step.noticeCode) }}</span>
                </p>
                <p v-if="step.kind === 'skipped'" class="mt-1 text-xs text-on-surface-muted">
                  {{ t("agentPlan.skippedReason") }}
                </p>
                <PlanDiff v-if="step.diff?.length" :lines="step.diff" data-lines />
              </div>
            </div>
          </li>
        </ol>
        <!-- Место за строкой остаётся и в конце списка: иначе он прыгал бы под указателем. -->
        <p
          v-if="overflowing"
          data-testid="agent-plan-below"
          class="mt-1.5 text-xs text-warning-text"
          :class="below === 0 ? 'invisible' : ''"
        >
          {{ t("agentPlan.linesBelow", { count: below }) }}
        </p>

        <div class="mt-4 flex flex-wrap items-center justify-between gap-3">
          <button
            type="button"
            data-testid="agent-plan-reject-all"
            class="px-3 py-1.5 text-sm rounded-r8 border border-edge bg-surface-alt text-on-surface hover:bg-edge-subtle disabled:opacity-45"
            :disabled="store.busy"
            :aria-disabled="rejectLocked"
            @click="rejectEvery"
          >
            {{ t("agentPlan.rejectAll") }}
          </button>
          <div class="flex flex-wrap gap-2">
            <button
              ref="rejectButton"
              type="button"
              data-testid="agent-plan-reject"
              class="px-4 py-2 text-sm rounded-r8 border border-edge bg-surface-alt text-on-surface hover:bg-edge-subtle disabled:opacity-45"
              :disabled="store.busy || isGone"
              :aria-disabled="rejectLocked"
              @click="rejectCurrent"
            >
              {{ t("agentPlan.reject") }}
            </button>
            <button
              type="button"
              data-testid="agent-plan-approve"
              class="px-4 py-2 text-sm rounded-r8 border border-accent bg-accent text-on-accent hover:bg-accent-hover active:bg-accent-active disabled:opacity-45"
              :disabled="store.busy || nothingWillRun(plan) || isGone"
              :aria-disabled="approveLocked"
              @click="approveCurrent"
            >
              {{ t("agentPlan.approve") }}
            </button>
            <button
              v-if="isGone"
              ref="dismissButton"
              type="button"
              data-testid="agent-plan-dismiss"
              class="px-4 py-2 text-sm rounded-r8 border border-edge bg-surface-alt text-on-surface hover:bg-edge-subtle"
              @click="store.dismissGone(plan.id)"
            >
              {{ t("agentPlan.dismiss") }}
            </button>
          </div>
        </div>

        <div class="mt-3 flex flex-wrap items-center justify-between gap-2 text-xs text-on-surface-muted">
          <span>{{ t("agentPlan.autoReject", { time: remaining(plan.expiresAt) }) }}</span>
          <kbd class="font-mono text-[11px] bg-surface-alt rounded-r6 px-2 py-1">
            {{ t("agentPlan.keyboardHint") }}
          </kbd>
        </div>
      </AlertDialogContent>
    </AlertDialogPortal>
  </AlertDialogRoot>
</template>
