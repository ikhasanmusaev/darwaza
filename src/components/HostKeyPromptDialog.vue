<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import {
  AlertDialogRoot,
  AlertDialogPortal,
  AlertDialogOverlay,
  AlertDialogContent,
  AlertDialogTitle,
  AlertDialogDescription,
} from "radix-vue";
import { ShieldCheck, ShieldAlert, Fingerprint, History } from "lucide-vue-next";
import { useKnownHostsStore } from "../stores/known_hosts";
import { errorText } from "../lib/errors";
import { useFreshLock, useQueueGap } from "../lib/freshLock";
import { gateShown } from "../lib/gates";
import { clip, pushNote } from "../lib/notifyCenter";

const { t } = useI18n();
const store = useKnownHostsStore();

const busy = ref(false);
const error = ref<string | null>(null);
const rejectButton = ref<HTMLButtonElement | null>(null);

/**
 * Кнопка доверия не принимает нажатие первые мгновения после появления
 * КАЖДОГО запроса; выглядит при этом обычной.
 *
 * Запросы из очереди приходят в то же окно, кнопка «Доверять» стоит на том же
 * месте: второй щелчок двойного нажатия иначе доверил бы ключ другого сервера.
 * Фокус на «Отключиться» защищает только клавиатуру; у неё свой замок.
 *
 * Запрос различается по своему номеру, а не по сессии: у звеньев цепочки через
 * промежуточный сервер сессия общая, а ключи разные.
 */
const gap = useQueueGap(() => store.activePrompt?.promptId);
/** Вопрос на экране: не пауза и не под экраном разблокировки. */
const open = computed(() => store.activePrompt !== null && !gap.value && !gateShown.value);
const acceptLock = useFreshLock(() => (open.value ? store.activePrompt?.promptId : undefined), {
  secondPress: true,
});
const acceptLocked = acceptLock.locked;
/** Отказ: тот же срок, а с клавиатуры — и не посреди набора текста. */
const rejectLock = useFreshLock(() => (open.value ? store.activePrompt?.promptId : undefined), {
  secondPress: true,
  typing: true,
});
const rejectLocked = rejectLock.locked;

watch(
  () => store.activePrompt?.promptId,
  async (promptId) => {
    error.value = null;
    busy.value = false;
    if (promptId === undefined) return;
    // Следующий запрос из очереди приходит в уже открытое окно: фокус мог
    // остаться на «Доверять» от предыдущего, а Enter подтвердил бы чужой ключ.
    await nextTick();
    rejectButton.value?.focus();
  },
  { immediate: true },
);

/**
 * При открытии фокус всегда на «Отключиться» — и для нового ключа, и для
 * сменившегося: случайный Enter не должен означать «доверяю».
 */
function focusReject(event: Event) {
  event.preventDefault();
  rejectButton.value?.focus();
}

/**
 * Ответ на запрос может вернуться, когда в окне уже следующий: его состояние
 * (занятость, ошибку) чужим ответом не трогаем.
 */
async function answer(action: typeof store.accept, accepted: boolean) {
  const asked = store.activePrompt;
  const promptId = asked?.promptId;
  if (!asked || promptId === undefined) return;
  busy.value = true;
  error.value = null;
  try {
    await action(promptId);
    // В истории остаётся отметка, что спрашивали и что решили. Без отпечатка.
    pushNote({
      kind: "hostKeyDecision",
      group: "server",
      level: asked.kind === "changed" ? "warning" : "info",
      critical: asked.kind === "changed",
      toast: false,
      mergeKey: String(promptId),
      title: {
        key: `notify.hostKey.${asked.kind === "changed" ? "changed" : "new"}${accepted ? "Accepted" : "Rejected"}`,
        params: { host: clip(asked.hostname, 60) },
      },
    });
  } catch (e) {
    // Стор мог уже снять этот запрос (ядро ответило, что его больше нет) —
    // тогда в окне следующий, и чужую ошибку ему не показываем.
    if (store.activePrompt?.promptId === promptId) error.value = errorText(e);
  } finally {
    if (store.activePrompt?.promptId === promptId) busy.value = false;
  }
}

function accept(event: MouseEvent) {
  if (busy.value || !acceptLock.allows(event)) return;
  void answer((id) => store.accept(id), true);
}

function reject(event: MouseEvent) {
  if (busy.value || !rejectLock.allows(event)) return;
  void answer((id) => store.reject(id), false);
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
      <!-- Затемнение на том же z-index, что и окно: тогда порядок решает место в документе, и окно, открытое позже, затемняет то, что под ним. -->
      <AlertDialogOverlay data-testid="host-key-overlay" class="fixed inset-0 z-50 bg-scrim" />
      <AlertDialogContent
        data-testid="host-key-dialog"
        :data-kind="store.activePrompt?.kind"
        class="fixed left-1/2 top-1/2 z-50 max-w-2xl w-[92vw] dialog-center rounded-lg border bg-surface p-6 shadow-2xl focus:outline-none"
        @open-auto-focus="focusReject"
        :class="store.activePrompt?.kind === 'changed' ? 'border-danger/40' : 'border-edge'"
      >
        <div v-if="store.activePrompt" class="flex flex-col gap-4">
          <!-- Header -->
          <div class="flex items-start gap-3">
            <div
              class="w-10 h-10 rounded-full flex items-center justify-center shrink-0"
              :class="
                store.activePrompt.kind === 'changed'
                  ? 'bg-danger-soft text-danger'
                  : 'bg-warning-soft text-warning'
              "
            >
              <ShieldAlert v-if="store.activePrompt.kind === 'changed'" :size="22" />
              <ShieldCheck v-else :size="22" />
            </div>
            <div class="flex-1 min-w-0">
              <AlertDialogTitle
                class="text-base font-semibold"
                :class="
                  store.activePrompt.kind === 'changed' ? 'text-danger-text' : 'text-on-surface'
                "
              >
                {{
                  store.activePrompt.kind === "changed"
                    ? t("tofu.title.changed")
                    : t("tofu.title.new")
                }}
              </AlertDialogTitle>
              <AlertDialogDescription class="text-sm text-on-surface-muted mt-1">
                {{
                  store.activePrompt.kind === "changed"
                    ? t("tofu.description.changed")
                    : t("tofu.description.new")
                }}
              </AlertDialogDescription>
            </div>
          </div>

          <!-- MITM warning for changed key -->
          <div
            v-if="store.activePrompt.kind === 'changed'"
            class="bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-3 py-2 leading-relaxed"
          >
            {{ t("tofu.mitmWarning") }}
          </div>

          <!-- Ключ, который здесь уже убирали: заметно, но не тревогой — человек
               мог убрать его по ошибке, а мог и потому, что не доверял. Говорим
               это и при новом сервере, и при сменившемся ключе. -->
          <div
            v-if="store.activePrompt.previouslyForgotten"
            data-testid="host-key-forgotten"
            class="flex items-start gap-2 bg-warning-soft border border-warning/40 text-on-surface text-xs rounded px-3 py-2 leading-relaxed"
          >
            <History :size="14" class="mt-0.5 shrink-0 text-warning-text" />
            <span>{{ t("tofu.previouslyForgotten") }}</span>
          </div>

          <!-- Details -->
          <div class="space-y-2 text-sm">
            <div class="flex items-baseline gap-2">
              <span class="text-xs text-on-surface-muted w-24 shrink-0">{{
                t("tofu.field.host")
              }}</span>
              <code class="font-mono text-on-surface break-all">{{
                store.activePrompt.hostname
              }}</code>
            </div>
            <div class="flex items-baseline gap-2">
              <span class="text-xs text-on-surface-muted w-24 shrink-0">{{
                t("tofu.field.keyType")
              }}</span>
              <code class="font-mono text-on-surface">{{ store.activePrompt.keyType }}</code>
            </div>
            <div class="flex items-start gap-2">
              <span class="text-xs text-on-surface-muted w-24 shrink-0 flex items-center gap-1">
                <Fingerprint :size="12" />
                {{ t("tofu.field.fingerprint") }}
              </span>
              <code
                data-testid="host-key-fingerprint"
                class="font-mono text-xs break-all leading-relaxed"
                :class="
                  store.activePrompt.kind === 'changed' ? 'text-danger-text' : 'text-success-text'
                "
              >
                {{ store.activePrompt.fingerprint }}
              </code>
            </div>
            <div v-if="store.activePrompt.previousFingerprint" class="flex items-start gap-2">
              <span class="text-xs text-on-surface-muted w-24 shrink-0">
                {{ t("tofu.field.previousFingerprint") }}
              </span>
              <code
                data-testid="host-key-previous"
                class="font-mono text-xs break-all leading-relaxed text-on-surface-muted line-through"
              >
                {{ store.activePrompt.previousFingerprint }}
              </code>
            </div>
          </div>

          <!-- Error -->
          <div
            v-if="error"
            data-testid="host-key-error"
            role="alert"
            class="bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-3 py-2"
          >
            {{ error }}
          </div>

          <!-- Actions -->
          <div class="flex justify-end gap-2 pt-2">
            <button
              ref="rejectButton"
              type="button"
              data-testid="host-key-reject"
              class="px-4 py-2 text-sm rounded bg-surface-alt hover:bg-surface-card disabled:opacity-60"
              :disabled="busy"
              :aria-disabled="rejectLocked"
              @click="reject"
            >
              {{ t("tofu.action.reject") }}
            </button>
            <button
              type="button"
              data-testid="host-key-accept"
              class="px-4 py-2 text-sm rounded disabled:opacity-60"
              :class="
                store.activePrompt.kind === 'changed'
                  ? 'border border-danger/40 bg-transparent text-danger-text hover:bg-danger-soft'
                  : 'bg-accent text-on-accent hover:bg-accent-hover active:bg-accent-active'
              "
              :disabled="busy"
              :aria-disabled="acceptLocked"
              @click="accept"
            >
              {{
                store.activePrompt.kind === "changed"
                  ? t("tofu.action.acceptChanged")
                  : t("tofu.action.accept")
              }}
            </button>
          </div>
        </div>
      </AlertDialogContent>
    </AlertDialogPortal>
  </AlertDialogRoot>
</template>
