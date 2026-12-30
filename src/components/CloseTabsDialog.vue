<script setup lang="ts">
import { computed, onBeforeUnmount, watch } from "vue";
import { useI18n } from "vue-i18n";
import LockedConfirmDialog from "./LockedConfirmDialog.vue";
import { useSessionsStore } from "../stores/sessions";
import { closeAsk, tabLosses } from "../lib/closeTabs";

/**
 * Короткий вопрос перед закрытием вкладок, на которых идёт передача файлов
 * или запись. Числа живые: закончилось, пока человек думал, — так и сказано.
 */
const { t } = useI18n();
const sessions = useSessionsStore();

/** Вкладки вопроса, которые ещё открыты: сессия могла закончиться сама. */
const left = computed(() =>
  (closeAsk.value?.sessionIds ?? []).filter((id) => sessions.sessions.some((s) => s.sessionId === id)),
);
const losses = computed(() => tabLosses(left.value));
const nothing = computed(() => losses.value.transfers === 0 && losses.value.recordings === 0);
const many = computed(() => (closeAsk.value?.sessionIds.length ?? 0) > 1);

// Закрывать больше нечего — и спрашивать не о чем.
watch(left, (ids) => {
  if (closeAsk.value && ids.length === 0) closeAsk.value = null;
});
onBeforeUnmount(() => (closeAsk.value = null));

function confirm() {
  const ask = closeAsk.value;
  if (!ask) return;
  closeAsk.value = null;
  ask.close().catch((e: unknown) => console.error("[tabs] вкладка не закрылась:", e));
}
</script>

<template>
  <LockedConfirmDialog
    :lock-key="closeAsk ? String(closeAsk.id) : undefined"
    testid="close-tabs"
    :title="many ? t('closeTabs.titleMany') : t('closeTabs.title')"
    :description="nothing ? t('exit.nothingLeft') : many ? t('closeTabs.bodyMany') : t('closeTabs.body')"
    :cancel-label="t('exit.stay')"
    :confirm-label="nothing ? t('exit.leaveNow') : t('exit.leave')"
    second-press
    enter-cancels
    cancel-primary
    @confirm="confirm"
    @cancel="closeAsk = null"
  >
    <ul v-if="!nothing" class="mt-3 space-y-1 text-body text-on-surface">
      <li v-if="losses.transfers > 0" data-testid="close-tabs-line" data-kind="transfers">
        {{ t("exit.line.transfers", { count: losses.transfers }) }}
      </li>
      <li v-if="losses.recordings > 0" data-testid="close-tabs-line" data-kind="recordings">
        {{ t("exit.line.recordings", { count: losses.recordings }) }}
      </li>
    </ul>
  </LockedConfirmDialog>
</template>
