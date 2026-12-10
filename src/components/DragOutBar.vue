<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { GripVertical, Loader2, X } from "lucide-vue-next";
import { dragOutApi, type DragInfo } from "../api/drag_out";
import { errorText } from "../lib/errors";
import { formatBytes } from "../lib/files";
import { ownDragOut } from "../lib/dragOut";

/**
 * Перетаскивание файлов сервера наружу (#124): подготовка с ходом, затем
 * ручка, которую тянут в файловый менеджер или на рабочий стол.
 */
defineProps<{ side: string }>();
const { t } = useI18n();

const info = ref<DragInfo | null>(null);
/** Подготовка запрошена, id ещё не пришёл. */
const starting = ref(false);
const error = ref<string | null>(null);
/** Подсказка, а не ошибка: кнопку отпустили раньше, чем началось перетаскивание. */
const hint = ref<string | null>(null);
/** Перетаскивание этой полосы отдано системе. */
const dragging = ref(false);

/** Где нажали кнопку мыши на ручке. */
let origin: { x: number; y: number } | null = null;

const busy = computed(() => starting.value || info.value !== null);
defineExpose({ prepare, busy });

/**
 * События подготовки, пришедшие раньше, чем вернулся её id: маленький файл
 * готов мгновенно, и без этого «готово» потерялось бы.
 */
const early = new Map<string, DragInfo>();
const unlisten: (() => void)[] = [];

onMounted(async () => {
  unlisten.push(
    await dragOutApi.onChange((next) => {
      if (info.value?.id === next.id) info.value = next;
      else if (starting.value) early.set(next.id, next);
    }),
    await dragOutApi.onEnd(({ id, dropped }) => {
      if (info.value?.id !== id) return;
      release();
      // Бросили: получатель может ещё копировать, копии не трогаем — ядро
      // уберёт их само. Не бросили: ручка остаётся, можно тянуть снова.
      if (dropped) info.value = null;
    }),
  );
});

/**
 * Конец перетаскивания система сообщает не всегда (композитор Wayland может
 * молча не принять его начало). Пока оно идёт, страница нажатий не получает,
 * поэтому новое нажатие в окне значит, что оно кончилось.
 */
function onWindowPointerDown() {
  if (dragging.value) release();
}
window.addEventListener("pointerdown", onWindowPointerDown, true);

/** Полоса убрана с экрана: подготовку, чей id ещё не пришёл, убрать по приходе. */
let gone = false;

onBeforeUnmount(() => {
  gone = true;
  window.removeEventListener("pointerdown", onWindowPointerDown, true);
  unlisten.forEach((off) => off());
  // После удачного броска `info` уже пуст, и копии остаются получателю.
  void close();
});

function release() {
  if (dragging.value) ownDragOut.value = false;
  dragging.value = false;
  origin = null;
}

async function prepare(sessionId: string, paths: string[]) {
  if (busy.value) return;
  error.value = null;
  hint.value = null;
  early.clear();
  starting.value = true;
  try {
    const first = await dragOutApi.prepare(sessionId, paths);
    if (gone) {
      void dragOutApi.discard(first.id).catch(() => undefined);
      return;
    }
    info.value = early.get(first.id) ?? first;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    starting.value = false;
    early.clear();
  }
}

/** Крестик: убрать подготовленное (или остановить подготовку). */
async function close() {
  const current = info.value;
  release();
  info.value = null;
  error.value = null;
  hint.value = null;
  if (current) await dragOutApi.discard(current.id).catch(() => undefined);
}

/* Системе перетаскивание отдаётся, пока левая кнопка зажата: по нажатию и
   сдвигу на несколько пикселей, а не по щелчку. */
const THRESHOLD = 4;

function onPointerUp() {
  origin = null;
}

function onPointerDown(event: PointerEvent) {
  if (event.button !== 0 || dragging.value) return;
  origin = { x: event.clientX, y: event.clientY };
  hint.value = null;
  error.value = null;
}

async function onPointerMove(event: PointerEvent) {
  const current = info.value;
  if (!origin || dragging.value || current?.state !== "ready") return;
  if ((event.buttons & 1) === 0) {
    origin = null;
    return;
  }
  if (Math.hypot(event.clientX - origin.x, event.clientY - origin.y) < THRESHOLD) return;
  origin = null;
  dragging.value = true;
  ownDragOut.value = true;
  try {
    // Исход сообщит событие конца; когда разрешится сам вызов, зависит от системы.
    await dragOutApi.start(current.id);
  } catch (e) {
    release();
    const raw = e instanceof Error ? e.message : String(e);
    if (raw.startsWith("errors.dragReleased")) hint.value = errorText(e);
    else error.value = errorText(e);
  }
}

const percent = computed(() => {
  const i = info.value;
  if (!i || i.total <= 0) return 0;
  return Math.min(100, Math.round((i.transferred / i.total) * 100));
});
const failed = computed(() => (info.value?.state === "failed" ? errorText(info.value.code ?? "errors.dragFailed") : null));
const shownError = computed(() => error.value ?? failed.value);
</script>

<template>
  <div
    v-if="busy || shownError"
    class="mx-2 mt-2 flex items-center gap-2 border text-xs rounded px-2 py-1.5"
    :class="shownError ? 'bg-danger-soft border-danger/40 text-danger-text' : 'bg-surface-alt border-edge text-on-surface'"
    :data-testid="`files-dragout-${side}`"
    :data-state="shownError ? 'failed' : (info?.state ?? 'preparing')"
  >
    <span v-if="shownError" class="flex-1" :data-testid="`files-dragout-error-${side}`">{{ shownError }}</span>

    <template v-else-if="info?.state === 'ready'">
      <!-- Ручка: тянуть её, а не щёлкать. Своё перетаскивание браузера
           выключено — файлы отдаёт система. -->
      <div
        class="flex min-w-0 items-center gap-1.5 px-2 py-1 rounded-r6 border border-accent bg-surface-card cursor-grab select-none touch-none"
        :class="dragging ? 'opacity-60' : ''"
        draggable="false"
        :title="t('dragOut.ready')"
        :data-testid="`files-dragout-handle-${side}`"
        @pointerdown="onPointerDown"
        @pointermove="onPointerMove"
        @pointerup="onPointerUp"
        @dragstart.prevent
      >
        <GripVertical :size="12" class="shrink-0 text-on-surface-muted" />
        <bdi class="truncate">{{ info.names[0] }}</bdi>
        <span v-if="info.names.length > 1" class="shrink-0 text-on-surface-muted">
          {{ t("dragOut.more", { n: info.names.length - 1 }) }}
        </span>
      </div>
      <span class="flex-1 min-w-0 text-on-surface-muted" :data-testid="`files-dragout-hint-${side}`">
        {{ hint ?? t("dragOut.ready") }}
      </span>
    </template>

    <template v-else>
      <Loader2 :size="12" class="animate-spin shrink-0" />
      <span class="flex-1 truncate" :data-testid="`files-dragout-progress-${side}`">
        <template v-if="info && info.total > 0">
          {{ t("dragOut.preparingProgress", { done: formatBytes(info.transferred), total: formatBytes(info.total), percent }) }}
        </template>
        <template v-else>{{ t("dragOut.preparing") }}</template>
      </span>
    </template>

    <button
      v-if="!starting"
      type="button"
      class="shrink-0 p-0.5 rounded hover:bg-edge-subtle"
      :title="info?.state === 'preparing' ? t('form.cancel') : t('dragOut.discard')"
      :aria-label="info?.state === 'preparing' ? t('form.cancel') : t('dragOut.discard')"
      :data-testid="`files-dragout-close-${side}`"
      @click="close"
    >
      <X :size="12" />
    </button>
  </div>
</template>
