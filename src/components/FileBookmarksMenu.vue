<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { Star, ChevronDown, Folder, X } from "lucide-vue-next";
import { useFileBookmarksStore } from "../stores/file_bookmarks";
import type { FileBookmark } from "../api/file_bookmarks";

/**
 * Закладки папок (#135) у пути панели: звёздочка добавляет и убирает открытую
 * папку, список рядом ведёт в сохранённые. У каждого сервера закладки свои;
 * `hostId = null` — закладки этого компьютера. Хранятся на этом устройстве.
 */
const props = defineProps<{ hostId: number | null; path: string; testId: string }>();
const emit = defineEmits<{ navigate: [path: string] }>();
const { t } = useI18n();
const store = useFileBookmarksStore();

const list = computed(() => store.forHost(props.hostId));
const current = computed(() => list.value.find((b) => b.path === props.path) ?? null);
const open = ref(false);
const busy = ref(false);
/** Ошибка последнего действия здесь; общая `store.error` может быть чужой панели. */
const error = ref<string | null>(null);
const root = ref<HTMLElement | null>(null);

watch(
  () => props.hostId,
  (hostId) => {
    open.value = false;
    error.value = null;
    void store.load(hostId);
  },
  { immediate: true },
);
watch(
  () => props.path,
  () => {
    error.value = null;
  },
);

/** Подпись закладки: своя, если задана, иначе имя папки. */
function title(bookmark: FileBookmark): string {
  if (bookmark.label) return bookmark.label;
  const trimmed = bookmark.path.replace(/[\\/]+$/, "");
  return trimmed.split(/[\\/]/).pop() || bookmark.path;
}

async function run(action: () => Promise<unknown>) {
  if (busy.value) return;
  busy.value = true;
  error.value = null;
  try {
    const ok = await action();
    if (ok === false || ok === null) {
      error.value = store.error;
      // Причина видна в списке: открываем его, иначе отказ прошёл бы молча.
      open.value = true;
    }
  } finally {
    busy.value = false;
  }
}

function toggle() {
  const bookmark = current.value;
  void run(() => (bookmark ? store.remove(bookmark) : store.add(props.hostId, props.path)));
}

function go(bookmark: FileBookmark) {
  open.value = false;
  if (bookmark.path !== props.path) emit("navigate", bookmark.path);
}

function onOutside(event: PointerEvent) {
  if (!root.value?.contains(event.target as Node)) open.value = false;
}
/** Esc закрывает список, где бы ни был фокус: после «Убрать» кнопки под ним уже нет. */
function onKey(event: KeyboardEvent) {
  if (event.key !== "Escape") return;
  event.stopPropagation();
  open.value = false;
}
function listen(on: boolean) {
  if (on) {
    document.addEventListener("pointerdown", onOutside, true);
    document.addEventListener("keydown", onKey, true);
  } else {
    document.removeEventListener("pointerdown", onOutside, true);
    document.removeEventListener("keydown", onKey, true);
  }
}
watch(open, listen);
onBeforeUnmount(() => listen(false));

const ICON_BUTTON = "rounded p-0.5 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface disabled:opacity-40";
</script>

<template>
  <div ref="root" class="relative flex shrink-0 items-center gap-0.5">
    <button
      type="button"
      :class="ICON_BUTTON"
      :title="current ? t('fileBookmarks.remove') : t('fileBookmarks.add')"
      :aria-label="current ? t('fileBookmarks.remove') : t('fileBookmarks.add')"
      :aria-pressed="current !== null"
      :disabled="busy"
      :data-testid="`${testId}-bookmark-toggle`"
      @click="toggle"
    >
      <Star :size="13" :class="current ? 'fill-warning text-warning' : ''" />
    </button>
    <button
      type="button"
      :class="ICON_BUTTON"
      :title="t('fileBookmarks.list')"
      :aria-label="t('fileBookmarks.list')"
      aria-haspopup="true"
      :aria-expanded="open"
      :data-testid="`${testId}-bookmarks`"
      @click="open = !open"
    >
      <ChevronDown :size="13" />
    </button>

    <div
      v-if="open"
      class="absolute right-0 top-full z-30 mt-1 w-72 max-w-[80vw] rounded-r8 border border-edge bg-surface-card py-1 text-xs shadow-e2"
      :data-testid="`${testId}-bookmarks-menu`"
    >
      <p
        v-if="error"
        class="mx-2 mb-1 rounded border border-danger/40 bg-danger-soft px-2 py-1 text-danger-text"
        role="alert"
        :data-testid="`${testId}-bookmark-error`"
      >
        {{ error }}
      </p>
      <p v-if="list.length === 0" class="px-3 py-1.5 text-on-surface-muted" :data-testid="`${testId}-bookmarks-empty`">
        {{ t("fileBookmarks.empty") }}
      </p>
      <ul v-else class="max-h-64 overflow-auto">
        <li v-for="bookmark in list" :key="bookmark.id" class="flex items-center gap-1 px-1 hover:bg-surface-alt">
          <button
            type="button"
            class="flex min-w-0 flex-1 items-center gap-2 px-2 py-1 text-left"
            :class="bookmark.path === path ? 'text-on-surface' : 'text-on-surface-muted hover:text-on-surface'"
            :title="bookmark.path"
            :aria-current="bookmark.path === path ? 'true' : undefined"
            :data-testid="`${testId}-bookmark-item`"
            :data-path="bookmark.path"
            @click="go(bookmark)"
          >
            <Folder :size="13" class="shrink-0 text-warning" />
            <span class="min-w-0">
              <span class="block truncate text-on-surface">{{ title(bookmark) }}</span>
              <span class="block truncate font-mono text-[10px] leading-3">{{ bookmark.path }}</span>
            </span>
          </button>
          <button
            type="button"
            class="shrink-0 rounded p-1 text-on-surface-muted hover:bg-danger-soft hover:text-danger-text disabled:opacity-40"
            :title="t('fileBookmarks.removeOne')"
            :aria-label="t('fileBookmarks.removeOne')"
            :disabled="busy"
            :data-testid="`${testId}-bookmark-remove`"
            @click="run(() => store.remove(bookmark))"
          >
            <X :size="12" />
          </button>
        </li>
      </ul>
      <p class="mt-1 border-t border-edge-subtle px-3 pt-1.5 pb-0.5 text-[11px] text-on-surface-muted">
        {{ hostId === null ? t("fileBookmarks.hintLocal") : t("fileBookmarks.hintHost") }}
      </p>
    </div>
  </div>
</template>
