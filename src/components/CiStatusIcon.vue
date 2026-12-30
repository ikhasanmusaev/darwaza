<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { Clock, Loader2, CircleCheck, CircleX, Ban, SkipForward, Hand, CircleHelp } from "lucide-vue-next";
import { ciStatus, type CiStatus } from "../lib/ciView";

/** Значок статуса запуска или задания CI (#180). Цвет не единственный признак: у каждого статуса своя форма и подпись. */
const props = withDefaults(defineProps<{ status: string; size?: number }>(), { size: 14 });
const { t } = useI18n();

const LOOK: Record<CiStatus, { icon: unknown; class: string }> = {
  queued: { icon: Clock, class: "text-on-surface-muted" },
  running: { icon: Loader2, class: "text-accent-text animate-spin" },
  success: { icon: CircleCheck, class: "text-success-text" },
  failed: { icon: CircleX, class: "text-danger-text" },
  cancelled: { icon: Ban, class: "text-on-surface-muted" },
  skipped: { icon: SkipForward, class: "text-on-surface-muted" },
  manual: { icon: Hand, class: "text-warning-text" },
  unknown: { icon: CircleHelp, class: "text-on-surface-muted" },
};
const known = computed(() => ciStatus(props.status));
const label = computed(() => t(`ci.status.${known.value}`));
</script>

<template>
  <span
    class="inline-flex shrink-0"
    role="img"
    :aria-label="label"
    :title="label"
    data-testid="ci-status"
    :data-status="known"
  >
    <component :is="LOOK[known].icon" :size="size" :class="LOOK[known].class" />
  </span>
</template>
