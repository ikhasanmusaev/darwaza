<script setup lang="ts">
import { useI18n } from "vue-i18n";
import type { Fold } from "../lib/foldText";

/**
 * Метка на месте пустых строк или пробелов в команде агента. Свой фон и
 * рамка: текст команды такого вида не примет. Внутри — ровно один текстовый
 * узел, его подменяет `copyUnfolded`.
 */
defineProps<{ fold: Fold }>();
const { t } = useI18n();
</script>

<template>
  <span
    data-testid="fold-mark"
    :data-fold-raw="fold.raw"
    class="inline-block rounded-r6 border border-warning/40 bg-warning-soft px-1.5 font-sans text-[11px] text-warning-text [unicode-bidi:isolate]"
  >{{ t(`agentPlan.fold.${fold.what}`, { count: fold.count }) }}</span>
</template>
