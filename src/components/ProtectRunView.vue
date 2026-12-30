<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { Loader2, TriangleAlert } from "lucide-vue-next";
import type { ProtectCatalogProtocol } from "../api/protect";
import type { ProtectActiveRun } from "../lib/protectRuns";
import { phaseKey, shownOutcome } from "../lib/protectView";

/**
 * Ход и итог прогона «Защиты» (#321, У2) — только из событий ядра.
 *
 * В итоге «не удалось вернуть», «связь пропала» и «неизвестно, выполнено ли»
 * стоят выше остального и с советом, что делать: после них сервер может быть
 * не в том состоянии, в каком человек его оставил.
 */
const props = defineProps<{
  run: ProtectActiveRun;
  protocol: ProtectCatalogProtocol;
}>();
const emit = defineEmits<{ stop: []; close: [] }>();
const { t, te } = useI18n();

const measureTitle = (id: string) => {
  const measure = props.protocol.measures.find((m) => m.id === id);
  return measure && te(measure.titleKey) ? t(measure.titleKey) : id;
};
const phaseText = (phase: string) => {
  const key = `protect.phase.${phaseKey(phase, props.run.protocolId, props.run.removal)}`;
  return te(key) ? t(key) : phase;
};

const KNOWN = [
  "done",
  "unchanged",
  "removed",
  "rolledBack",
  "rollbackFailed",
  "inDoubt",
  "skipped",
  "serverRolledBack",
  "appliedUnconfirmed",
];
/** Меры итога в порядке каталога; о какой ядро промолчало — «не дошли». Незнакомый исход не выглядит успехом. */
const outcomes = computed(() => {
  const done = props.run.done;
  if (!done) return [];
  const ids = [...new Set([...props.protocol.measures.map((m) => m.id), ...Object.keys(done.outcomes)])].filter(
    (id) => id in done.outcomes || props.run.measureIds.includes(id),
  );
  return ids.map((id) => {
    const raw = shownOutcome(done.outcomes[id] ?? "skipped", done.errorCode);
    return { id, outcome: KNOWN.includes(raw) ? raw : "other" };
  });
});
const has = (outcome: string) => outcomes.value.some((o) => o.outcome === outcome);
const rollbackFailed = computed(() => has("rollbackFailed"));
/** Обрыв посреди записи без таймера: выполнилась ли она, неизвестно, откат не запускался. */
const inDoubt = computed(() => has("inDoubt"));
const serverRolledBack = computed(() => has("serverRolledBack"));
/** Таймер снят, связь пропала до проверки: сервер сам ничего не вернёт — это не «сделано и проверено». */
const appliedUnconfirmed = computed(() => has("appliedUnconfirmed"));
/** Причина первой неудачи. О том, что возвращено, говорит итог по мерам, а не она. */
const errorLine = computed(() => {
  const code = props.run.done?.errorCode;
  // Общий текст об обрыве говорит о таймере отката, а здесь его не было: всё сказано советом.
  if (!code || inDoubt.value) return null;
  return te(code) ? t(code) : t("errors.unexpected");
});

const OUTCOME_CLASS: Record<string, string> = {
  done: "border-edge bg-surface-alt text-on-surface",
  unchanged: "border-edge bg-transparent text-on-surface-muted",
  rolledBack: "border-warning/50 bg-warning-soft text-warning-text",
  rollbackFailed: "border-danger bg-danger text-on-accent",
  inDoubt: "border-danger/50 bg-danger-soft text-danger-text",
  skipped: "border-edge bg-transparent text-on-surface-muted",
  serverRolledBack: "border-danger/50 bg-danger-soft text-danger-text",
  removed: "border-edge bg-surface-alt text-on-surface",
  appliedUnconfirmed: "border-warning/50 bg-warning-soft text-warning-text",
  other: "border-warning/50 bg-warning-soft text-warning-text",
};
</script>

<template>
  <!-- Ход -->
  <div
    v-if="!run.done"
    class="mt-3 rounded-r6 border border-edge bg-surface px-3 py-2.5"
    role="status"
    data-testid="protect-running"
    :data-phase="run.progress?.phase"
  >
    <p class="flex items-center gap-2 text-sm font-medium text-on-surface">
      <Loader2 :size="14" class="animate-spin text-accent-text" /> {{ t("protect.run.running") }}
    </p>
    <p v-if="run.progress" class="mt-1 text-xs text-on-surface-muted" data-testid="protect-running-phase">
      {{ phaseText(run.progress.phase) }}
      <template v-if="run.progress.measureId"> · {{ measureTitle(run.progress.measureId) }}</template>
    </p>
    <p
      v-if="run.progress?.deadHandLeft != null"
      class="mt-1 text-xs text-warning-text"
      data-testid="protect-running-deadhand"
    >
      {{ t("protect.run.deadHandLeft", { seconds: run.progress.deadHandLeft }) }}
    </p>
    <div class="mt-2 flex flex-wrap items-center gap-3">
      <button
        type="button"
        class="rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
        :disabled="run.stopping"
        data-testid="protect-stop"
        @click="emit('stop')"
      >
        {{ run.stopping ? t("protect.run.stopping") : t("protect.run.stop") }}
      </button>
      <span class="min-w-0 flex-1 text-xs text-on-surface-muted" data-testid="protect-stop-note">{{ t("protect.run.stopNote") }}</span>
    </div>
  </div>

  <!-- Итог -->
  <div v-else class="mt-3 rounded-r6 border border-edge bg-surface px-3 py-2.5" data-testid="protect-result">
    <p class="text-sm font-medium text-on-surface">{{ t("protect.result.title") }}</p>

    <p
      v-if="rollbackFailed"
      class="mt-2 flex items-start gap-1.5 rounded-r6 border border-danger bg-danger-soft px-2 py-1.5 text-xs text-danger-text"
      role="alert"
      data-testid="protect-result-rollback-failed"
    >
      <TriangleAlert :size="14" class="mt-0.5 shrink-0" /> {{ t("protect.result.rollbackFailedAdvice") }}
    </p>
    <p
      v-if="inDoubt"
      class="mt-2 flex items-start gap-1.5 rounded-r6 border border-danger/50 bg-danger-soft px-2 py-1.5 text-xs text-danger-text"
      role="alert"
      data-testid="protect-result-in-doubt"
    >
      <TriangleAlert :size="14" class="mt-0.5 shrink-0" /> {{ t("protect.result.inDoubtAdvice") }}
    </p>
    <p
      v-if="serverRolledBack"
      class="mt-2 flex items-start gap-1.5 rounded-r6 border border-danger/50 bg-danger-soft px-2 py-1.5 text-xs text-danger-text"
      role="alert"
      data-testid="protect-result-server-rolled-back"
    >
      <TriangleAlert :size="14" class="mt-0.5 shrink-0" /> {{ t("protect.result.serverRolledBackAdvice") }}
    </p>
    <p
      v-if="appliedUnconfirmed"
      class="mt-2 flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
      role="alert"
      data-testid="protect-result-applied-unconfirmed"
    >
      <TriangleAlert :size="14" class="mt-0.5 shrink-0" /> {{ t("protect.result.appliedUnconfirmedAdvice") }}
    </p>
    <p v-if="errorLine" class="mt-2 text-xs text-danger-text" data-testid="protect-result-error">{{ errorLine }}</p>

    <ul class="mt-2 divide-y divide-edge-subtle">
      <li
        v-for="item in outcomes"
        :key="item.id"
        class="flex flex-wrap items-center gap-2 py-1.5 text-sm"
        data-testid="protect-result-measure"
        :data-id="item.id"
        :data-outcome="item.outcome"
      >
        <span class="min-w-0 flex-1 text-on-surface">{{ measureTitle(item.id) }}</span>
        <span class="rounded-r6 border px-1.5 py-0.5 text-[11px]" :class="OUTCOME_CLASS[item.outcome]">
          {{ t(`protect.result.outcome.${item.outcome}`) }}
        </span>
      </li>
    </ul>

    <p class="mt-2 text-xs text-on-surface-muted">{{ t("protect.result.recheck") }}</p>
    <button
      type="button"
      class="mt-2 rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt"
      data-testid="protect-result-close"
      @click="emit('close')"
    >
      {{ t("protect.result.close") }}
    </button>
  </div>
</template>
