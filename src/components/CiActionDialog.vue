<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { TriangleAlert } from "lucide-vue-next";
import ConfirmDialog from "./ConfirmDialog.vue";
import type { CiConfirmation } from "../api/ci";
import { shortSha } from "../lib/ciView";

/**
 * Подтверждение действия над сборкой (#181). Действие уходит наружу — на
 * GitHub, от имени владельца токена, — поэтому спрашиваем всегда.
 *
 * Всё, что названо в окне (сервер, репозиторий, ветка, workflow, исходный
 * запуск), собрало ядро по сохранённой связи: окно ничего не подставляет от
 * себя и показывает строки только текстом. У отмены сборки кнопка отказа
 * названа «Не отменять»: «Отмена» рядом с «Отменить сборку» читалась бы двояко. Фокус стоит на «Отмена», Enter
 * действие не подтверждает (это свойство `ConfirmDialog`).
 */
const props = defineProps<{ confirmation: CiConfirmation | null; busy?: boolean }>();
const emit = defineEmits<{ confirm: []; dismiss: [] }>();
const { t, locale } = useI18n();

const kind = computed(() => props.confirmation?.kind ?? "start");
const isRerun = computed(() => kind.value === "rerun" || kind.value === "rerunFailed");
const started = computed(() => {
  const at = props.confirmation?.run?.startedAt;
  return at ? new Date(at * 1000).toLocaleString(locale.value) : "";
});
</script>

<template>
  <ConfirmDialog
    :open="confirmation !== null"
    :title="t(`ci.confirm.${kind}Title`)"
    :description="t('ci.confirm.text')"
    :confirm-label="t(`ci.confirm.${kind}Do`)"
    :cancel-label="kind === 'cancel' ? t('ci.confirm.cancelKeep') : t('form.cancel')"
    :confirm-disabled="busy"
    :variant="kind === 'cancel' ? 'danger' : 'default'"
    @update:open="(open: boolean) => !open && emit('dismiss')"
    @confirm="emit('confirm')"
  >
    <dl v-if="confirmation" class="space-y-0.5 text-xs" data-testid="ci-confirm-details">
      <div data-testid="ci-confirm-host">{{ t("ci.confirm.host", { value: confirmation.host }) }}</div>
      <div class="font-mono" data-testid="ci-confirm-repo">{{ t("ci.confirm.repo", { value: confirmation.repo }) }}</div>
      <!-- Запуск из чужого форка: одна «Ветка» выглядела бы веткой своего репозитория. -->
      <template v-if="confirmation.run?.fork">
        <div class="text-warning-text" data-testid="ci-confirm-source">{{ t("ci.confirm.sourceFork", { fork: confirmation.run.fork }) }}</div>
        <div v-if="confirmation.branch" class="font-mono" data-testid="ci-confirm-branch">{{ t("ci.confirm.branchInFork", { value: confirmation.branch }) }}</div>
      </template>
      <div v-else-if="confirmation.branch" class="font-mono" data-testid="ci-confirm-branch">{{ t("ci.confirm.branch", { value: confirmation.branch }) }}</div>
      <div v-if="confirmation.pipeline" class="font-mono" data-testid="ci-confirm-pipeline">{{ t("ci.confirm.pipeline", { value: confirmation.pipeline }) }}</div>
      <template v-if="confirmation.run">
        <div data-testid="ci-confirm-run">
          {{ confirmation.run.number !== null ? t("ci.confirm.run", { number: confirmation.run.number }) : t("ci.confirm.runNoNumber") }}
        </div>
        <div v-if="confirmation.run.sha" class="font-mono" data-testid="ci-confirm-commit">{{ t("ci.confirm.commit", { value: shortSha(confirmation.run.sha) }) }}</div>
        <div v-if="started" data-testid="ci-confirm-started">{{ t("ci.confirm.started", { value: started }) }}</div>
      </template>
    </dl>
    <!-- Перезапуск старой выкатки возвращает старую версию: сказано до нажатия. -->
    <p
      v-if="isRerun"
      class="mt-3 flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
      data-testid="ci-confirm-rerun-warning"
    >
      <TriangleAlert :size="13" class="mt-0.5 shrink-0" /> {{ t("ci.confirm.rerunWarning") }}
    </p>
  </ConfirmDialog>
</template>
