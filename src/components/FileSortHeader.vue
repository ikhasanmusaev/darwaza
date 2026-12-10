<script setup lang="ts">
import { ArrowUp } from "lucide-vue-next";
import { useI18n } from "vue-i18n";
import type { FileSortKey, FileSortState } from "../lib/fileSort";

defineProps<{
  state: FileSortState;
  prefix: string;
  compact?: boolean;
  /** Заголовок таблицы: те же столбцы и та же сетка, что у строк под ним. */
  table?: { owner: boolean; type: boolean; template: string };
}>();
const emit = defineEmits<{ sort: [key: FileSortKey] }>();
const { t } = useI18n();
const columns: { key: FileSortKey; label: string }[] = [
  { key: "name", label: "sortName" },
  { key: "size", label: "sortSize" },
  { key: "modified", label: "sortModified" },
];
/** Столбцы таблицы, по которым можно сортировать, в порядке показа. */
const tableColumns: { key: FileSortKey; label: string }[] = [
  { key: "name", label: "colName" },
  { key: "modified", label: "colModified" },
  { key: "size", label: "colSize" },
];
</script>

<template>
  <div
    v-if="table"
    class="sticky top-0 z-10 grid items-center gap-x-3 px-3 py-1.5 border-b border-edge bg-surface-card text-xs font-medium text-on-surface-muted"
    :style="{ gridTemplateColumns: table.template }"
    data-file-header
    :data-testid="`${prefix}-header`"
  >
    <button
      v-for="column in tableColumns"
      :key="column.key"
      type="button"
      class="flex min-w-0 items-center gap-1 hover:text-on-surface"
      :class="column.key === 'size' ? 'justify-end text-right' : 'text-left'"
      :data-testid="`${prefix}-sort-${column.key}`"
      :aria-pressed="state.key === column.key"
      @click="emit('sort', column.key)"
    >
      <span class="truncate">{{ t(`files.${column.label}`) }}</span>
      <ArrowUp
        v-if="state.key === column.key"
        :size="12"
        class="shrink-0 transition-transform"
        :class="state.descending ? 'rotate-180' : ''"
      />
    </button>
    <span v-if="table.owner" class="truncate" :data-testid="`${prefix}-col-owner`">{{ t("files.colOwner") }}</span>
    <span v-if="table.type" class="truncate" :data-testid="`${prefix}-col-type`">{{ t("files.colType") }}</span>
  </div>
  <div v-else class="flex items-center gap-2 px-3 py-1 border-b border-edge-subtle text-[11px] text-on-surface-muted">
    <button
      v-for="column in columns"
      :key="column.key"
      type="button"
      class="flex min-w-0 items-center gap-1 hover:text-on-surface"
      :class="[
        column.key === 'name' ? 'flex-1 text-left' : 'justify-end text-right',
        column.key === 'size' ? (compact ? 'w-16' : 'w-20') : '',
        column.key === 'modified' ? (compact ? 'hidden xl:flex w-24' : 'hidden lg:flex w-32') : '',
      ]"
      :data-testid="`${prefix}-sort-${column.key}`"
      :aria-pressed="state.key === column.key"
      :title="t(`sftp.${column.label}`)"
      @click="emit('sort', column.key)"
    >
      <span class="truncate">{{ t(`sftp.${column.label}`) }}</span>
      <ArrowUp
        v-if="state.key === column.key"
        :size="12"
        class="shrink-0 transition-transform"
        :class="state.descending ? 'rotate-180' : ''"
      />
    </button>
  </div>
</template>
