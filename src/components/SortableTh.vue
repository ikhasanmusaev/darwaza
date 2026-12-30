<script setup lang="ts">
import { ArrowUp, ChevronsUpDown } from "lucide-vue-next";

/**
 * Заголовок столбца, по которому можно сортировать. Кнопка внутри `th`:
 * достижима с клавиатуры, а `aria-sort` говорит, как список упорядочен сейчас.
 */
defineProps<{
  label: string;
  active: boolean;
  descending: boolean;
  testid?: string;
}>();
const emit = defineEmits<{ sort: [] }>();
</script>

<template>
  <th
    scope="col"
    class="px-3 py-2 text-overline uppercase text-on-surface-muted"
    :aria-sort="active ? (descending ? 'descending' : 'ascending') : 'none'"
  >
    <button
      type="button"
      class="group -mx-1 inline-flex items-center gap-1 rounded px-1 uppercase hover:text-on-surface focus:outline-none focus-visible:ring-1 focus-visible:ring-accent"
      :class="active ? 'text-on-surface' : ''"
      :data-testid="testid"
      @click="emit('sort')"
    >
      {{ label }}
      <ArrowUp v-if="active" :size="12" class="shrink-0 transition-transform" :class="descending ? 'rotate-180' : ''" />
      <ChevronsUpDown v-else :size="12" class="shrink-0 opacity-40 group-hover:opacity-80" />
    </button>
    <!-- Пояснение к столбцу: отдельным элементом, не внутри кнопки сортировки. -->
    <slot />
  </th>
</template>
