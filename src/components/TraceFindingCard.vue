<script setup lang="ts">
import { useI18n } from "vue-i18n";
import { ShieldAlert } from "lucide-vue-next";
import type { TraceFinding } from "../api/traces";
import { kindGroup, meanKey, whatKey } from "../lib/tracesView";

/**
 * Одна находка «Следов». Всё с сервера пишет возможный взломщик: только
 * текстом, слева направо, моноширинно, без ссылок и подсказок с этим текстом.
 */
withDefaults(
  defineProps<{
    finding: TraceFinding;
    /** Галочка «отметить»; `null` — её нет, принимают только по одной. */
    selected?: boolean | null;
    disabled: boolean;
  }>(),
  { selected: null },
);
const emit = defineEmits<{ select: [on: boolean]; accept: [] }>();
const { t, locale } = useI18n();
const time = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale.value);
</script>

<template>
  <li
    class="rounded-r8 border bg-surface-card p-3"
    :class="finding.red ? 'border-danger/50' : 'border-edge'"
    data-testid="traces-finding"
    :data-what="finding.what"
    :data-red="finding.red"
  >
    <div class="flex items-start gap-2">
      <input
        v-if="selected !== null"
        type="checkbox"
        class="accent-accent mt-1 shrink-0"
        data-testid="traces-finding-select"
        :checked="selected"
        :aria-label="t('traces.select')"
        @change="emit('select', ($event.target as HTMLInputElement).checked)"
      />
      <div class="min-w-0 flex-1">
        <p class="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm font-semibold" :class="finding.red ? 'text-danger-text' : 'text-on-surface'">
          <ShieldAlert v-if="finding.red" :size="15" class="shrink-0" />
          <span data-testid="traces-finding-what">{{ t(`traces.what.${whatKey(finding)}`) }}</span>
          <span class="rounded-r6 bg-surface-alt px-1.5 py-0.5 text-[11px] font-normal text-on-surface-muted" data-testid="traces-finding-change">
            {{ t(`traces.change.${finding.change}`) }}
          </span>
          <span class="text-[11px] font-normal text-on-surface-muted">{{ t(`traces.group.${kindGroup(finding.kind)}`) }}</span>
        </p>
        <code dir="ltr" class="mt-1 block break-all font-mono text-xs text-on-surface [unicode-bidi:bidi-override]" data-testid="traces-finding-subject">{{ finding.subject }}</code>
        <pre
          v-if="finding.text !== null"
          dir="ltr"
          class="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-all rounded-r6 bg-surface-alt p-2 font-mono text-[11px] text-on-surface [unicode-bidi:bidi-override]"
          data-testid="traces-finding-text"
        >{{ finding.text }}</pre>
        <p class="mt-1 text-xs text-on-surface-muted" data-testid="traces-finding-mean">{{ t(`traces.mean.${meanKey(finding)}`) }}</p>
        <p class="mt-1 text-[11px] text-on-surface-faint">
          {{ t("traces.firstSeen", { time: time(finding.firstSeenAt) }) }}
          <span v-if="finding.partial" class="text-warning-text" data-testid="traces-finding-partial"> · {{ t("traces.partial") }}</span>
        </p>
      </div>
      <button
        type="button"
        data-testid="traces-finding-accept"
        class="shrink-0 rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
        :disabled="disabled"
        @click="emit('accept')"
      >
        {{ t("traces.accept") }}
      </button>
    </div>
  </li>
</template>
