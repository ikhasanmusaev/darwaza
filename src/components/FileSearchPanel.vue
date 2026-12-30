<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { File as FileIcon, Folder, Loader2, Search, X } from "lucide-vue-next";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  SEARCH_LIMITS,
  fileSearchApi,
  type SearchEvent,
  type SearchFound,
  type SearchTruncated,
} from "../api/file_search";
import type { TreeEndpoint } from "../api/transfers";
import { errorText } from "../lib/errors";
import { formatBytes } from "../lib/files";
import { newSearchId, relativeDir } from "../lib/fileSearch";

/**
 * Поиск по имени в подпапках открытой папки. Ищет ядро: найденное приходит
 * событиями по мере обхода. Имена и пути — данные сервера, на экране они
 * только текстом.
 */
const props = defineProps<{
  side: string;
  /** Где искать: компьютер или сеанс SFTP панели. */
  source: TreeEndpoint;
  /** Папка, открытая в панели: поиск идёт в ней и глубже. */
  root: string;
  includeHidden: boolean;
  /** Соединения нет: начать поиск нечем. */
  offline?: boolean;
  /** Что сказать под результатами после перехода, которого не получилось. */
  notice?: string | null;
}>();
const emit = defineEmits<{
  reveal: [found: SearchFound];
  close: [];
}>();
const { t } = useI18n();

const query = ref("");
const caseSensitive = ref(false);
const inputEl = ref<HTMLInputElement | null>(null);

const opId = ref<string | null>(null);
const running = ref(false);
const results = ref<SearchFound[]>([]);
const scanned = ref(0);
const skipped = ref(0);
const truncated = ref<SearchTruncated | null>(null);
const cancelled = ref(false);
const error = ref<string | null>(null);
/** Откуда и что искали в последний раз: путь панели за это время мог смениться. */
const searched = ref<{ root: string; query: string; includeHidden: boolean } | null>(null);
/**
 * Смотрели ли имена с точки: после поиска — как искали, а не как настроено
 * сейчас. Иначе включённый позже показ скрытых выдал бы прежний итог за полный.
 */
const hiddenSkipped = computed(() => !(searched.value ? searched.value.includeHidden : props.includeHidden));

function onEvent(event: SearchEvent) {
  if (event.opId !== opId.value) return;
  // Найденное приходит пачками, счётчики — нарастающим итогом.
  if (event.found.length > 0) results.value.push(...event.found);
  scanned.value = event.scanned;
  skipped.value = event.skipped;
  if (!event.done) return;
  running.value = false;
  truncated.value = event.truncated;
  cancelled.value = event.cancelled;
  error.value = event.error ? errorText(event.error) : null;
}

let unlisten: UnlistenFn | null = null;
let disposed = false;
onMounted(async () => {
  const stop = await fileSearchApi.onEvent(onEvent);
  if (disposed) stop();
  else unlisten = stop;
});
onBeforeUnmount(() => {
  disposed = true;
  unlisten?.();
  // Панель убрали — поиску не для кого работать.
  if (running.value && opId.value) void fileSearchApi.cancel(opId.value).catch(() => undefined);
});

const canStart = computed(() => query.value.trim() !== "" && !props.offline && props.root !== "");

async function start() {
  if (!canStart.value) return;
  if (running.value) await stop();
  const id = newSearchId(props.side);
  opId.value = id;
  results.value = [];
  scanned.value = 0;
  skipped.value = 0;
  truncated.value = null;
  cancelled.value = false;
  error.value = null;
  searched.value = { root: props.root, query: query.value.trim(), includeHidden: props.includeHidden };
  running.value = true;
  try {
    await fileSearchApi.start(id, props.source, searched.value.root, searched.value.query, {
      caseSensitive: caseSensitive.value,
      includeHidden: searched.value.includeHidden,
    });
  } catch (e) {
    if (opId.value !== id) return;
    running.value = false;
    error.value = errorText(e);
  }
}

/** Итог придёт событием `done` с пометкой «остановлен человеком». */
async function stop() {
  if (!running.value || !opId.value) return;
  try {
    await fileSearchApi.cancel(opId.value);
  } catch (e) {
    error.value = errorText(e);
  }
}

function onEsc() {
  if (running.value) void stop();
  else emit("close");
}

/** Предел, в который упёрся поиск, — числом из ядра. */
const LIMIT_OF: Record<SearchTruncated, number> = {
  results: SEARCH_LIMITS.maxResults,
  scanned: SEARCH_LIMITS.maxScanned,
  depth: SEARCH_LIMITS.maxDepth,
  timeout: SEARCH_LIMITS.timeoutSecs,
};
const limitText = computed(() =>
  truncated.value ? t(`files.searchTruncated.${truncated.value}`, { limit: LIMIT_OF[truncated.value] }) : null,
);
const counts = computed(() => ({ found: results.value.length, scanned: scanned.value }));

async function focus() {
  await nextTick();
  inputEl.value?.focus();
  inputEl.value?.select();
}
defineExpose({ focus });
</script>

<template>
  <div class="flex min-h-0 flex-1 flex-col" :data-testid="`files-search-${side}`" @keydown.esc.prevent.stop="onEsc">
    <form class="flex items-center gap-1.5 border-b border-edge-subtle px-3 py-1.5" @submit.prevent="start">
      <Search :size="13" class="shrink-0 text-on-surface-muted" aria-hidden="true" />
      <input
        ref="inputEl"
        v-model="query"
        type="text"
        spellcheck="false"
        autocomplete="off"
        maxlength="256"
        class="min-w-0 flex-1 bg-transparent text-xs text-on-surface placeholder:text-on-surface-muted focus:outline-none"
        :placeholder="t('files.searchPlaceholder')"
        :aria-label="t('files.searchPlaceholder')"
        :data-testid="`files-search-input-${side}`"
      />
      <label class="flex shrink-0 cursor-pointer items-center gap-1 text-[11px] text-on-surface-muted">
        <input v-model="caseSensitive" type="checkbox" class="shrink-0" :data-testid="`files-search-case-${side}`" />
        {{ t("files.searchCase") }}
      </label>
      <button
        v-if="running"
        type="button"
        class="shrink-0 rounded-r6 border border-edge px-2 py-0.5 text-xs text-on-surface hover:bg-surface-alt"
        :data-testid="`files-search-stop-${side}`"
        @click="stop"
      >
        {{ t("files.searchStop") }}
      </button>
      <button
        v-else
        type="submit"
        class="shrink-0 rounded-r6 bg-accent px-2 py-0.5 text-xs text-on-accent disabled:opacity-50"
        :disabled="!canStart"
        :data-testid="`files-search-start-${side}`"
      >
        {{ t("files.searchStart") }}
      </button>
      <button
        type="button"
        class="shrink-0 rounded p-0.5 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
        :title="t('files.searchClose')"
        :aria-label="t('files.searchClose')"
        :data-testid="`files-search-close-${side}`"
        @click="emit('close')"
      >
        <X :size="13" />
      </button>
    </form>

    <!-- Где ищем и как идёт: человек видит, что поиск жив и сколько уже просмотрено. -->
    <div class="border-b border-edge-subtle px-3 py-1 text-[11px] text-on-surface-muted" aria-live="polite">
      <p v-if="!searched" class="break-all" :data-testid="`files-search-where-${side}`">
        {{ t("files.searchWhere", { path: root }) }}
      </p>
      <p v-else class="flex flex-wrap items-center gap-x-2" :data-testid="`files-search-status-${side}`">
        <Loader2 v-if="running" :size="11" class="shrink-0 animate-spin" />
        <span v-if="running">{{ t("files.searchRunning", counts) }}</span>
        <span v-else-if="cancelled" :data-testid="`files-search-cancelled-${side}`">{{ t("files.searchCancelled", counts) }}</span>
        <span v-else-if="!error">{{ t("files.searchDone", counts) }}</span>
        <span class="break-all">{{ t("files.searchIn", { path: searched.root }) }}</span>
      </p>
      <p v-if="hiddenSkipped" :data-testid="`files-search-hidden-${side}`">{{ t("files.searchHiddenOff") }}</p>
      <!-- Ссылки на папки ядро не обходит никогда: без этой строки «не найдено» читалось бы как «нет». -->
      <p :data-testid="`files-search-links-${side}`">{{ t("files.searchLinksOff") }}</p>
    </div>

    <p
      v-if="error"
      role="alert"
      class="border-b border-danger/40 bg-danger-soft px-3 py-1.5 text-xs text-danger-text"
      :data-testid="`files-search-error-${side}`"
    >
      {{ error }}
    </p>
    <!-- Поиск не дошёл до конца: молчать нельзя, иначе «не найдено» выглядит как «нет». -->
    <p
      v-if="limitText"
      role="status"
      class="border-b border-edge bg-warning-soft px-3 py-1.5 text-xs text-on-surface"
      :data-testid="`files-search-limit-${side}`"
      :data-limit="truncated"
    >
      {{ limitText }}
    </p>
    <p
      v-if="skipped > 0"
      role="status"
      class="border-b border-edge bg-warning-soft px-3 py-1.5 text-xs text-on-surface"
      :data-testid="`files-search-skipped-${side}`"
    >
      {{ t("files.searchSkipped", { count: skipped }) }}
    </p>
    <p
      v-if="notice"
      role="status"
      class="border-b border-edge bg-surface-alt px-3 py-1.5 text-xs text-on-surface"
      :data-testid="`files-search-notice-${side}`"
    >
      {{ notice }}
    </p>

    <div class="min-h-0 flex-1 overflow-auto" :data-testid="`files-search-results-${side}`">
      <p
        v-if="searched && !running && !error && results.length === 0"
        class="px-3 py-6 text-center text-xs text-on-surface-muted"
        :data-testid="`files-search-empty-${side}`"
      >
        {{ t("files.searchEmpty", { query: searched.query }) }}
      </p>
      <button
        v-for="found in results"
        :key="found.path"
        type="button"
        class="flex w-full items-center gap-2 px-3 py-1 text-left text-xs hover:bg-surface-alt focus:bg-surface-alt focus:outline-none"
        :title="t('files.searchReveal')"
        :data-testid="`files-search-result-${side}`"
        @click="emit('reveal', found)"
      >
        <component :is="found.kind === 'dir' ? Folder : FileIcon" :size="13" class="shrink-0 text-on-surface-muted" />
        <span class="min-w-0 flex-1">
          <span class="block truncate text-on-surface">{{ found.name }}</span>
          <span v-if="searched && relativeDir(found.path, searched.root)" class="block truncate text-[11px] text-on-surface-muted">
            {{ relativeDir(found.path, searched.root) }}
          </span>
        </span>
        <span v-if="found.kind === 'file'" class="shrink-0 tabular-nums text-[11px] text-on-surface-muted">{{ formatBytes(found.size) }}</span>
      </button>
    </div>
  </div>
</template>
