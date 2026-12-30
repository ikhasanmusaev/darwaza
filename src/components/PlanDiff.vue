<script setup lang="ts">
import { computed } from "vue";
import type { DiffLine } from "../stores/agent_plans";
import { foldBlank, isBlank, type Fold } from "../lib/foldText";
import FoldMark from "./FoldMark.vue";
import FoldedText from "./FoldedText.vue";

/**
 * Правка файла построчно. Пустые строки сворачиваются только внутри одного
 * вида: добавленные — своей меткой со знаком «+», а не пропуском. Своей
 * прокрутки нет: скрытое внутри скрытого человек не заметил бы.
 */
const props = defineProps<{ lines: DiffLine[] }>();

const MARKERS: Record<string, string> = { added: "+", removed: "−" };
const marker = (kind: string) => MARKERS[kind] ?? " ";
const CLASSES: Record<string, string> = {
  added: "bg-success-soft text-success-text",
  removed: "bg-danger-soft text-danger-text",
};

interface Row {
  kind: string;
  text: string;
  fold: Fold | null;
}
const rows = computed(() =>
  foldBlank(props.lines, (line) => isBlank(line.text), (line) => line.kind).map(({ items, folded }): Row => {
    const { kind, text } = items[0];
    if (!folded) return { kind, text, fold: null };
    // Знак первой строки стоит перед меткой, у остальных он — часть скопированного.
    const raw = items.map((line, i) => (i > 0 ? `${marker(kind)} ${line.text}` : line.text)).join("\n");
    return { kind, text, fold: { what: "blankLines", count: items.length, raw } };
  }),
);
</script>

<template>
  <div data-testid="agent-plan-diff" class="mt-2 text-xs font-mono bg-surface border border-edge rounded-r6">
    <!-- В одну строку: лишний пробел стал бы частью строки файла. -->
    <div
      v-for="(row, i) in rows"
      :key="i"
      :class="CLASSES[row.kind] ?? 'text-on-surface-muted'"
      dir="ltr"
      class="px-3 whitespace-pre-wrap break-words [unicode-bidi:bidi-override]"
    >{{ marker(row.kind) }} <FoldMark v-if="row.fold" :fold="row.fold" /><FoldedText v-else :text="row.text" /></div>
  </div>
</template>
