<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { Folder, File as FileIcon, Link2, Loader2, Search, X } from "lucide-vue-next";
import type { FileEntry } from "../stores/files";
import type { SelectionState } from "../lib/selection";
import { isPicked, nextSelection } from "../lib/selection";
import { isAppMod, isMacOS } from "../lib/platform";
import { moveKeyboardSelection } from "../lib/fileKeyboard";
import { matchName, normalizeFilter, type NameParts } from "../lib/fileFilter";
import { sortFiles, toggleFileSort, type FileSortKey, type FileSortState } from "../lib/fileSort";
import {
  NO_VALUE,
  fileTableColumns,
  formatBytes,
  formatModified,
  isHidden,
  modeString,
  ownerLabel,
  permString,
} from "../lib/files";
import FilePathBar from "./FilePathBar.vue";
import FileBookmarksMenu from "./FileBookmarksMenu.vue";
import FileSortHeader from "./FileSortHeader.vue";

const props = withDefaults(
  defineProps<{
    entries: FileEntry[];
    path: string;
    picked: FileEntry[];
    selected: FileEntry | null;
    showHidden: boolean;
    entryTestId: string;
    listTestId: string;
    pathTestId: string;
    parentTestId: string;
    sortPrefix: string;
    emptyText: string;
    loading?: boolean;
    loadingText?: string;
    loadingTestId?: string;
    error?: string | null;
    errorTestId?: string;
    compact?: boolean;
    showPermissions?: boolean;
    dropHover?: boolean;
    added?: string[];
    addedSeq?: number;
    /**
     * Чьи закладки папок показывать у пути (#135): id хоста, `null` — этого
     * компьютера. Не задано — закладок у панели нет.
     */
    bookmarksHost?: number | null;
  }>(),
  { loading: false, loadingText: "", error: null, added: () => [], addedSeq: 0, bookmarksHost: undefined },
);
const emit = defineEmits<{
  selectionChange: [state: SelectionState<FileEntry>];
  enter: [entry: FileEntry];
  up: [];
  refresh: [];
  rename: [];
  delete: [];
  navigate: [path: string];
  dragstart: [entry: FileEntry];
  dragend: [];
  dragover: [event: DragEvent];
  dragleave: [];
  drop: [];
}>();
const { t, locale } = useI18n();
const listEl = ref<HTMLElement | null>(null);
const keyboardCursor = ref<string | null>(null);
const sortState = ref<FileSortState>({ key: "name", descending: false });
const highlighted = ref<Set<string>>(new Set());
let flashTimer: ReturnType<typeof setTimeout> | null = null;

/** Всё, что есть в папке с учётом настройки скрытых файлов: «из M» в счётчике. */
const folderEntries = computed(() => {
  const filtered = props.showHidden
    ? props.entries
    : props.entries.filter((entry) => !isHidden(entry.name));
  return sortFiles(filtered, sortState.value);
});

/**
 * Фильтр по имени в открытой папке (#266). Живёт здесь, а не в панели: список
 * общий для экрана SFTP и панели файлов у терминала.
 */
const filter = ref("");
const filterEl = ref<HTMLInputElement | null>(null);
const filtering = computed(() => normalizeFilter(filter.value) !== "");
const visibleEntries = computed(() =>
  filtering.value ? folderEntries.value.filter((entry) => matchName(entry.name, filter.value)) : folderEntries.value,
);

/** Имя по кускам для подсветки совпадения; без фильтра — имя целиком. */
function nameParts(entry: FileEntry): NameParts {
  return matchName(entry.name, filter.value) ?? { before: entry.name, hit: "", after: "" };
}

function focusFilter() {
  filterEl.value?.focus();
  filterEl.value?.select();
}

/** Esc: очистить и вернуть фокус в список, чтобы стрелки снова ходили по файлам. */
function clearFilter() {
  filter.value = "";
  listEl.value?.focus();
}

/** Из поля в список: Enter и стрелка вниз встают на первую найденную запись. */
function filterToList(event: KeyboardEvent) {
  const first = visibleEntries.value[0];
  if (!first) return;
  event.preventDefault();
  keyboardCursor.value = first.path;
  emit("selectionChange", { picked: [first], anchor: first });
  void focusRow(0);
}

// Скрытая фильтром запись не должна оставаться выбранной: «Удалить» и
// «Скопировать» действуют на выбранное, а человек его уже не видит.
watch(visibleEntries, (entries) => {
  if (!filtering.value || props.picked.length === 0) return;
  const shown = new Set(entries.map((entry) => entry.path));
  const picked = props.picked.filter((entry) => shown.has(entry.path));
  if (picked.length === props.picked.length) return;
  const anchor = props.selected && shown.has(props.selected.path) ? props.selected : (picked[0] ?? null);
  emit("selectionChange", { picked, anchor });
});
const hasParent = computed(() => props.path.replace(/\/+$/, "") !== "");

/**
 * Таблица экрана SFTP (не компактная панель у терминала). Ширину считаем по
 * самой панели, а не по окну: панелей две, и лишние столбцы должны уходить,
 * когда тесно именно ей.
 */
const listWidth = ref(0);
const table = computed(() => (props.compact ? undefined : fileTableColumns(listWidth.value)));
let resizeObserver: ResizeObserver | null = null;
onMounted(() => {
  const list = listEl.value;
  if (!list || props.compact) return;
  listWidth.value = list.clientWidth;
  resizeObserver = new ResizeObserver(() => {
    listWidth.value = list.clientWidth;
  });
  resizeObserver.observe(list);
});
onBeforeUnmount(() => resizeObserver?.disconnect());

function kindLabel(kind: FileEntry["kind"]): string {
  if (kind === "dir") return t("files.kindDir");
  if (kind === "symlink") return t("files.kindLink");
  return kind === "file" ? t("files.kindFile") : t("files.kindOther");
}

function getListElement() {
  return listEl.value;
}
/**
 * Встать на запись с этим путём: её нашли поиском в подпапках и открыли её
 * папку. Фильтр снимается, иначе строки может не оказаться на экране.
 */
async function revealRow(path: string) {
  filter.value = "";
  keyboardCursor.value = path;
  await nextTick();
  const index = visibleEntries.value.findIndex((entry) => entry.path === path);
  if (index >= 0) await focusRow(index);
}
defineExpose({ getListElement, revealRow });

function onSort(key: FileSortKey) {
  sortState.value = toggleFileSort(sortState.value, key);
}

function iconFor(kind: FileEntry["kind"]) {
  if (kind === "dir") return Folder;
  if (kind === "symlink") return Link2;
  return FileIcon;
}

function onPick(entry: FileEntry, event: MouseEvent) {
  const toggle = isMacOS() ? event.metaKey : event.ctrlKey;
  const state = nextSelection(
    visibleEntries.value,
    { picked: props.picked, anchor: props.selected },
    entry,
    { toggle, range: event.shiftKey },
  );
  keyboardCursor.value = entry.path;
  emit("selectionChange", state);
}

function currentEntry() {
  return (
    visibleEntries.value.find((entry) => entry.path === keyboardCursor.value) ??
    props.selected ??
    props.picked[0] ??
    null
  );
}

async function focusRow(index: number) {
  await nextTick();
  const row = listEl.value?.querySelectorAll<HTMLButtonElement>("[data-file-entry]")[index];
  row?.focus({ preventScroll: true });
  row?.scrollIntoView({ block: "nearest" });
}

function onListKeydown(event: KeyboardEvent) {
  if (event.defaultPrevented) return;
  // Ctrl+F (⌘F на Mac) и «/» — в поле фильтра.
  const slash = event.key === "/" && !event.ctrlKey && !event.metaKey && !event.altKey;
  if (props.path && (slash || (isAppMod(event) && !event.altKey && event.code === "KeyF"))) {
    event.preventDefault();
    focusFilter();
    return;
  }
  if (event.ctrlKey || event.metaKey || event.altKey) return;
  const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : null;
  if (step !== null) {
    event.preventDefault();
    const moved = moveKeyboardSelection(
      visibleEntries.value,
      { picked: props.picked, anchor: props.selected },
      keyboardCursor.value,
      step,
      event.shiftKey,
    );
    if (!moved) return;
    keyboardCursor.value = moved.cursor;
    emit("selectionChange", moved.state);
    void focusRow(moved.index);
    return;
  }
  if (event.key === "Enter") {
    const entry = currentEntry();
    if (!entry) return;
    event.preventDefault();
    emit("enter", entry);
  } else if (event.key === "Backspace") {
    event.preventDefault();
    emit("up");
  } else if (event.key === "F2" && props.picked.length === 1) {
    event.preventDefault();
    emit("rename");
  } else if (event.key === "Delete" && props.picked.length) {
    event.preventDefault();
    emit("delete");
  } else if (event.key === "F5") {
    event.preventDefault();
    emit("refresh");
  }
}

function clearFlash() {
  if (flashTimer) clearTimeout(flashTimer);
  flashTimer = null;
  highlighted.value = new Set();
}
onBeforeUnmount(clearFlash);

watch(
  () => props.path,
  () => {
    keyboardCursor.value = null;
    // Другая папка — другой список: прежний фильтр к нему не относится.
    filter.value = "";
  },
);

watch(
  () => [props.path, props.entries, props.addedSeq] as const,
  async ([path, , addedSeq], [oldPath, , oldAddedSeq]) => {
    const list = listEl.value;
    const scrollTop = list?.scrollTop ?? 0;
    await nextTick();
    if (!list) return;
    if (path !== oldPath) {
      clearFlash();
      list.scrollTop = 0;
      return;
    }

    list.scrollTop = scrollTop;
    if (addedSeq === oldAddedSeq || props.added.length === 0) return;
    const addedPaths = new Set(props.added);
    const added = visibleEntries.value.filter((entry) => addedPaths.has(entry.path));
    if (added.length === 0) return;

    clearFlash();
    highlighted.value = addedPaths;
    flashTimer = setTimeout(clearFlash, 2000);
    keyboardCursor.value = added[0].path;
    emit("selectionChange", { picked: added, anchor: added[0] });
    await nextTick();

    list.scrollTop = scrollTop;
    const row = [...list.querySelectorAll<HTMLElement>("[data-file-entry]")].find(
      (element) => element.dataset.path === added[0].path,
    );
    if (!row) return;
    const listRect = list.getBoundingClientRect();
    const rowRect = row.getBoundingClientRect();
    // Заголовок таблицы прилипает к верху списка и закрывает строку под собой.
    const top = listRect.top + (list.querySelector("[data-file-header]")?.getBoundingClientRect().height ?? 0);
    if (rowRect.top < top) list.scrollTop -= top - rowRect.top;
    else if (rowRect.bottom > listRect.bottom) list.scrollTop += rowRect.bottom - listRect.bottom;
  },
);
</script>

<template>
  <FilePathBar v-if="path" :path="path" :path-test-id="pathTestId" @navigate="emit('navigate', $event)">
    <FileBookmarksMenu
      v-if="bookmarksHost !== undefined"
      :host-id="bookmarksHost"
      :path="path"
      :test-id="listTestId"
      @navigate="emit('navigate', $event)"
    />
  </FilePathBar>
  <div
    v-if="path"
    class="flex items-center gap-1.5 px-3 border-b border-edge-subtle text-on-surface-muted"
    :class="compact ? 'py-0.5' : 'py-1'"
  >
    <Search :size="12" class="shrink-0" aria-hidden="true" />
    <input
      ref="filterEl"
      v-model="filter"
      type="text"
      spellcheck="false"
      autocomplete="off"
      class="flex-1 min-w-0 bg-transparent text-xs text-on-surface placeholder:text-on-surface-muted focus:outline-none"
      :placeholder="t('files.filterPlaceholder')"
      :aria-label="t('files.filterPlaceholder')"
      :data-testid="`${listTestId}-filter`"
      @keydown.esc.prevent.stop="clearFilter"
      @keydown.enter="filterToList"
      @keydown.down="filterToList"
    />
    <span
      v-if="filtering"
      class="shrink-0 text-[11px] tabular-nums"
      aria-live="polite"
      :data-testid="`${listTestId}-filter-count`"
    >
      {{ t("files.filterCount", { found: visibleEntries.length, total: folderEntries.length }) }}
    </span>
    <button
      v-if="filter"
      type="button"
      class="shrink-0 rounded p-0.5 hover:bg-surface-alt hover:text-on-surface"
      :title="t('files.filterClear')"
      :aria-label="t('files.filterClear')"
      :data-testid="`${listTestId}-filter-clear`"
      @click="clearFilter"
    >
      <X :size="12" />
    </button>
  </div>
  <FileSortHeader v-if="path && !table" :state="sortState" :prefix="sortPrefix" :compact="compact" @sort="onSort" />
  <div
    ref="listEl"
    class="flex-1 overflow-auto min-h-0 transition-colors focus:outline-none focus:ring-1 focus:ring-inset focus:ring-accent"
    :class="dropHover ? 'bg-accent/10 ring-1 ring-inset ring-accent' : ''"
    :data-testid="listTestId"
    :data-drop-hover="dropHover ? 'true' : undefined"
    tabindex="0"
    @keydown="onListKeydown"
    @dragover="emit('dragover', $event)"
    @dragleave="emit('dragleave')"
    @drop.prevent="emit('drop')"
  >
    <!-- Заголовок таблицы — внутри прокручиваемой области: так он стоит ровно
         над данными, какой бы ширины ни была полоса прокрутки. -->
    <FileSortHeader v-if="path && table" :state="sortState" :prefix="sortPrefix" :table="table" @sort="onSort" />
    <p v-if="loading" class="px-3 py-2 text-xs text-on-surface-muted flex items-center gap-2" :data-testid="loadingTestId">
      <Loader2 :size="14" class="animate-spin" /> {{ loadingText || t("common.loading") }}
    </p>
    <p v-else-if="error" class="px-3 py-2 text-xs text-danger-text" :data-testid="errorTestId">{{ error }}</p>
    <template v-else>
      <button
        v-if="hasParent"
        type="button"
        class="w-full flex items-center gap-2 px-3 text-left text-on-surface-muted hover:bg-surface-alt"
        :class="compact ? 'py-1 text-xs' : 'py-2 text-sm leading-5'"
        :data-testid="parentTestId"
        :title="t('sftp.up')"
        @dblclick="emit('up')"
        @keydown.enter.prevent="emit('up')"
      >
        <Folder :size="compact ? 14 : 16" class="shrink-0 text-warning" />
        <span>..</span>
      </button>
      <p
        v-if="filtering && visibleEntries.length === 0"
        class="px-3 py-2 text-xs text-on-surface-muted"
        :data-testid="`${listTestId}-filter-empty`"
      >
        {{ t("files.filterEmpty", { query: filter.trim() }) }}
      </p>
      <p v-else-if="visibleEntries.length === 0 && !hasParent" class="px-3 py-2 text-xs text-on-surface-muted">{{ emptyText }}</p>
      <button
        v-for="entry in visibleEntries"
        :key="entry.path"
        type="button"
        draggable="true"
        :data-testid="entryTestId"
        :data-path="entry.path"
        :data-added="highlighted.has(entry.path) ? 'true' : undefined"
        data-file-entry
        class="w-full px-3 text-left hover:bg-surface-alt"
        :class="[
          table ? 'grid items-center gap-x-3 py-1 text-sm leading-5 scroll-mt-8' : 'flex items-center gap-2 py-1 text-xs',
          isPicked(picked, entry) ? 'bg-surface-alt text-on-surface' : 'text-on-surface-muted',
          highlighted.has(entry.path) ? 'bg-accent/10 text-on-surface' : '',
        ]"
        :style="table ? { gridTemplateColumns: table.template } : undefined"
        :aria-selected="isPicked(picked, entry)"
        :title="table ? entry.name : [permString(entry.permissions), formatModified(entry.modified, locale)].filter(Boolean).join('  ')"
        @click="onPick(entry, $event)"
        @dblclick="emit('enter', entry)"
        @dragstart="emit('dragstart', entry)"
        @dragend="emit('dragend')"
      >
        <template v-if="table">
          <span class="flex min-w-0 items-center gap-2">
            <component :is="iconFor(entry.kind)" :size="16" class="shrink-0" :class="entry.kind === 'dir' ? 'text-warning' : ''" />
            <span class="min-w-0">
              <span class="block truncate" data-file-name>{{ nameParts(entry).before }}<mark v-if="nameParts(entry).hit" class="rounded-sm bg-warning-soft text-on-surface" data-file-match>{{ nameParts(entry).hit }}</mark>{{ nameParts(entry).after }}</span>
              <span class="block font-mono text-[10px] leading-3 text-on-surface-muted" :data-testid="`${entryTestId}-perms`">
                {{ modeString(entry.kind, entry.permissions) }}
              </span>
            </span>
          </span>
          <span class="truncate text-[13px] tabular-nums text-on-surface-muted" :data-testid="`${entryTestId}-modified`">
            {{ formatModified(entry.modified, locale) || NO_VALUE }}
          </span>
          <span class="text-right text-[13px] tabular-nums text-on-surface-muted" :data-testid="`${entryTestId}-size`">
            {{ entry.kind === "file" ? formatBytes(entry.size) : NO_VALUE }}
          </span>
          <span v-if="table.owner" class="truncate text-[13px] text-on-surface-muted" :title="ownerLabel(entry)" :data-testid="`${entryTestId}-owner`">
            {{ ownerLabel(entry) }}
          </span>
          <span v-if="table.type" class="truncate text-[13px] text-on-surface-muted" :data-testid="`${entryTestId}-type`">
            {{ kindLabel(entry.kind) }}
          </span>
        </template>
        <template v-else>
          <component :is="iconFor(entry.kind)" :size="14" class="shrink-0" :class="entry.kind === 'dir' ? 'text-warning' : ''" />
          <span class="truncate" data-file-name>{{ nameParts(entry).before }}<mark v-if="nameParts(entry).hit" class="rounded-sm bg-warning-soft text-on-surface" data-file-match>{{ nameParts(entry).hit }}</mark>{{ nameParts(entry).after }}</span>
          <span class="ml-auto shrink-0 w-16 text-right text-on-surface-muted tabular-nums">
            {{ entry.kind === "file" ? formatBytes(entry.size) : "" }}
          </span>
          <span class="hidden xl:inline w-24 shrink-0 text-right text-on-surface-muted tabular-nums" :data-testid="`${entryTestId}-modified`">
            {{ formatModified(entry.modified, locale) }}
          </span>
          <span v-if="showPermissions" class="hidden xl:inline shrink-0 font-mono text-[10px] text-on-surface-muted">
            {{ permString(entry.permissions) }}
          </span>
        </template>
      </button>
    </template>
  </div>
</template>
