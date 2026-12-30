<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { ShieldQuestion, Loader2, Play, Square, CircleHelp, CircleCheck, TriangleAlert } from "lucide-vue-next";
import AuditCheckItem from "./AuditCheckItem.vue";
import { COUNTED_SEVERITIES, layoutAudit, type AuditCheckRow, type AuditReportInfo } from "../lib/auditView";

/**
 * Итог и ход аудита сервера (#282) — только вид: данные даёт страница.
 *
 * Правила экрана (ревью безопасности):
 * - «не проверено» никогда не выглядит как «пройдено»: свой раздел, серый, с
 *   причиной у каждой строки; пока есть хоть одна такая строка, «всё чисто»
 *   экран не говорит;
 * - вывод сервера — цитатой, отдельно от текста приложения;
 * - исправление — только текст команды; кнопки «Исправить» нет;
 * - сверху всегда сказано, чего аудит не может.
 */
const props = defineProps<{
  running: boolean;
  progress: { done: number; total: number; current: string | null } | null;
  checks: AuditCheckRow[];
  report: AuditReportInfo | null;
  /** Ошибка запуска или остановки — текстом. */
  error?: string | null;
  /** Сервер: у находки, для которой в «Защите» есть мера, появляется ссылка туда. */
  hostId?: number;
  /** Находки, для которых в каталоге «Защиты» есть мера (от ядра). */
  protectFindings?: string[];
}>();
const protectPath = (id: string) =>
  props.hostId !== undefined && props.protectFindings?.includes(id) ? `/hosts/${props.hostId}/protect` : null;
const emit = defineEmits<{ start: []; stop: [] }>();
const { t, te, locale } = useI18n();

const layout = computed(() => layoutAudit(props.checks));
const counted = computed(() => COUNTED_SEVERITIES.reduce((sum, s) => sum + layout.value.counts[s], 0));
const finished = computed(() => !props.running && props.report !== null);
/** Прогон оборван: показано только то, что успели. */
const partial = computed(() => finished.value && (props.report?.stopped !== null || !!props.report?.error));

const percent = computed(() => {
  const p = props.progress;
  return p && p.total > 0 ? Math.min(100, Math.round((p.done / p.total) * 100)) : 0;
});
const currentTitle = computed(() => {
  const id = props.progress?.current;
  if (!id) return "";
  const key = `audit.checks.${id}.title`;
  return te(key) ? t(key) : id;
});

const target = computed(() => {
  const address = props.report?.address;
  if (!address) return "";
  return props.report?.user ? `${props.report.user}@${address}` : address;
});
const finishedAt = computed(() => {
  const at = props.report?.finishedAt;
  return at ? new Date(at * 1000).toLocaleString(locale.value) : "";
});
const reportError = computed(() => {
  const code = props.report?.error;
  if (!code) return "";
  return te(code) ? t(code) : t("audit.failed");
});

const COUNT_CLASS: Record<string, string> = {
  critical: "border-danger bg-danger text-on-accent",
  high: "border-danger/50 bg-danger-soft text-danger-text",
  medium: "border-warning/50 bg-warning-soft text-warning-text",
  low: "border-edge bg-surface-alt text-on-surface",
};
</script>

<template>
  <div class="flex flex-col gap-4" data-testid="audit-view">
    <!-- Чего аудит не может — всегда на виду, до и после прогона. -->
    <p
      class="flex items-start gap-2 rounded-r8 border border-edge bg-surface-alt px-3 py-2 text-xs text-on-surface"
      data-testid="audit-disclaimer"
    >
      <ShieldQuestion :size="14" class="mt-0.5 shrink-0 text-on-surface-muted" />
      <span>{{ t("audit.disclaimer") }}</span>
    </p>

    <div class="flex flex-wrap items-center gap-3">
      <button
        v-if="!running"
        type="button"
        class="inline-flex items-center gap-1.5 rounded-r8 bg-accent px-3 py-1.5 text-sm text-on-accent hover:bg-accent-hover"
        data-testid="audit-start"
        @click="emit('start')"
      >
        <Play :size="14" />
        {{ report ? t("audit.startAgain") : t("audit.start") }}
      </button>
      <button
        v-else
        type="button"
        class="inline-flex items-center gap-1.5 rounded-r8 border border-edge bg-surface-card px-3 py-1.5 text-sm text-on-surface hover:bg-surface-alt"
        data-testid="audit-stop"
        @click="emit('stop')"
      >
        <Square :size="14" />
        {{ t("audit.stop") }}
      </button>
      <span v-if="finishedAt && !running" class="text-xs text-on-surface-muted" data-testid="audit-finished-at">
        {{ t("audit.lastRun", { time: finishedAt }) }}
      </span>
      <!-- Итог относится к тому адресу и пользователю, что были при проверке:
           хост с тех пор могли поправить. -->
      <span v-if="target && !running" class="text-xs text-on-surface-muted" data-testid="audit-target">
        {{ t("audit.target", { target }) }}
      </span>
      <span class="text-xs text-on-surface-muted">{{ t("audit.readOnly") }}</span>
    </div>

    <p
      v-if="error"
      class="rounded border border-danger/40 bg-danger-soft px-3 py-2 text-xs text-danger-text"
      role="alert"
      data-testid="audit-error"
    >
      {{ error }}
    </p>

    <div v-if="running" role="status" data-testid="audit-progress">
      <div class="flex items-center gap-2 text-xs text-on-surface">
        <Loader2 :size="13" class="shrink-0 animate-spin" />
        <span>{{ t("audit.progress", { done: progress?.done ?? 0, total: progress?.total ?? 0 }) }}</span>
        <span v-if="currentTitle" class="truncate text-on-surface-muted">{{ currentTitle }}</span>
      </div>
      <div
        class="mt-1.5 h-1.5 overflow-hidden rounded-full bg-surface-alt"
        role="progressbar"
        :aria-valuenow="percent"
        aria-valuemin="0"
        aria-valuemax="100"
      >
        <div class="h-full bg-accent transition-all" :style="{ width: `${percent}%` }" />
      </div>
    </div>

    <p v-if="!running && !report && checks.length === 0" class="text-sm text-on-surface-muted" data-testid="audit-empty">
      {{ t("audit.empty") }}
    </p>

    <template v-if="checks.length > 0 || finished">
      <!-- Оборванный прогон: сказано прямо, что список неполон. -->
      <p
        v-if="partial"
        class="flex items-start gap-2 rounded-r8 border border-warning/40 bg-warning-soft px-3 py-2 text-xs text-on-surface"
        role="status"
        data-testid="audit-partial"
      >
        <TriangleAlert :size="14" class="mt-0.5 shrink-0 text-warning-text" />
        <span>
          {{
            report?.error
              ? reportError
              : report?.stopped === "timeout"
                ? t("audit.stoppedTimeout")
                : t("audit.stoppedCancelled")
          }}
          <!-- «Ниже то, что успели» — только когда ниже что-то есть. -->
          {{ checks.length > 0 ? t("audit.partialNote") : t("audit.nothingChecked")
          }}
        </span>
      </p>

      <div v-if="checks.length > 0 || !partial" class="flex flex-wrap items-center gap-2" data-testid="audit-summary">
        <span
          v-for="severity in COUNTED_SEVERITIES"
          :key="severity"
          class="rounded-r6 border px-2 py-0.5 text-xs tabular-nums"
          :class="layout.counts[severity] > 0 ? COUNT_CLASS[severity] : 'border-edge text-on-surface-faint'"
          :data-testid="`audit-count-${severity}`"
        >
          {{ t(`audit.severity.${severity}`) }}: {{ layout.counts[severity] }}
        </span>
        <!-- «Не проверено» — в той же строке итога, а не только в свёрнутом разделе. -->
        <span
          class="rounded-r6 border border-dashed px-2 py-0.5 text-xs tabular-nums"
          :class="layout.notChecked.length > 0 ? 'border-on-surface-muted text-on-surface' : 'border-edge text-on-surface-faint'"
          data-testid="audit-count-not-checked"
        >
          {{ t("audit.notCheckedCount", { count: layout.notChecked.length }) }}
        </span>
      </div>

      <p v-if="report?.root === false" class="text-xs text-on-surface-muted" data-testid="audit-not-root">
        {{ t("audit.notRoot") }}
      </p>

      <!-- «Находок нет» — только про то, что удалось проверить, и только после конца. -->
      <p
        v-if="finished && !partial && counted === 0"
        class="text-sm text-on-surface"
        data-testid="audit-clean"
      >
        {{ layout.notChecked.length > 0 ? t("audit.cleanPartly", { count: layout.notChecked.length }) : t("audit.clean") }}
      </p>

      <section v-for="block in layout.findings" :key="block.group" :data-testid="`audit-group-${block.group}`">
        <h3 class="mb-2 text-xs font-medium uppercase tracking-wide text-on-surface-muted">
          {{ te(`audit.groups.${block.group}`) ? t(`audit.groups.${block.group}`) : block.group }}
        </h3>
        <ul class="space-y-2">
          <AuditCheckItem v-for="row in block.rows" :key="row.id" :row="row" :protect-path="protectPath(row.id)" />
        </ul>
      </section>

      <details
        v-if="layout.notChecked.length > 0"
        class="rounded-r8 border border-dashed border-on-surface-muted/60 px-3 py-2"
        data-testid="audit-not-checked"
      >
        <summary class="flex cursor-pointer items-center gap-2 text-sm text-on-surface">
          <CircleHelp :size="15" class="shrink-0 text-on-surface-muted" />
          {{ t("audit.notCheckedTitle", { count: layout.notChecked.length }) }}
        </summary>
        <p class="mt-1.5 text-xs text-on-surface-muted">{{ t("audit.notCheckedNote") }}</p>
        <ul class="mt-2 space-y-2">
          <AuditCheckItem v-for="row in layout.notChecked" :key="row.id" :row="row" />
        </ul>
      </details>

      <details
        v-if="layout.passed.length > 0"
        class="rounded-r8 border border-edge px-3 py-2"
        data-testid="audit-passed"
      >
        <summary class="flex cursor-pointer items-center gap-2 text-sm text-on-surface">
          <CircleCheck :size="15" class="shrink-0 text-success-text" />
          {{ t("audit.passedTitle", { count: layout.passed.length }) }}
        </summary>
        <ul class="mt-2 space-y-2">
          <AuditCheckItem v-for="row in layout.passed" :key="row.id" :row="row" />
        </ul>
      </details>
    </template>
  </div>
</template>
