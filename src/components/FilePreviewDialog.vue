<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import {
  DialogRoot,
  DialogPortal,
  DialogOverlay,
  DialogContent,
  DialogTitle,
  DialogDescription,
} from "radix-vue";
import { Loader2, X, FileQuestion, Download } from "lucide-vue-next";
import { useFilesStore, type FileEntry, type Side } from "../stores/files";
import type { Preview } from "../api/sftp";
import { formatBytes } from "../lib/files";

/**
 * Просмотр файла без скачивания (#263): начало текста или картинка целиком.
 *
 * Текст выводится только интерполяцией, никогда как разметка: в логах бывают
 * управляющие последовательности и чужой HTML, а окно показывает файл с
 * сервера, которому верить нельзя.
 */
const props = defineProps<{ side: Side; entry: FileEntry | null }>();
const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();
const files = useFilesStore();

const preview = ref<Preview | null>(null);
const loading = ref(false);
const error = ref<string | null>(null);
/** Передача в соседнюю панель запущена — второй раз не запускаем. */
const sent = ref(false);

/** Ошибку стор кладёт в панель под окном — забираем её сюда, где её видно. */
function takeError(): string | null {
  const pane = files.pane(props.side);
  const text = pane.opError;
  pane.opError = null;
  return text;
}

watch(
  () => props.entry,
  async (entry) => {
    // Картинку в памяти не держим дольше, чем открыто окно.
    preview.value = null;
    error.value = null;
    sent.value = false;
    if (!entry) return;
    loading.value = true;
    try {
      const next = await files.preview(props.side, entry);
      // Пока шёл запрос, окно могли закрыть или открыть для другого файла.
      if (props.entry !== entry) return;
      if (next) preview.value = next;
      else error.value = takeError();
    } finally {
      if (props.entry === entry) loading.value = false;
    }
  },
  { immediate: true },
);

const imageSrc = computed(() => {
  const p = preview.value;
  return p?.kind === "image" && p.mime && p.dataBase64 ? `data:${p.mime};base64,${p.dataBase64}` : null;
});

/** Целиком файл получают передачей в соседнюю панель — как и кнопкой между панелями. */
const canSend = computed(() => props.entry !== null && files.canTransfer(props.side, [props.entry]));

async function send() {
  if (!props.entry || !canSend.value || sent.value) return;
  sent.value = true;
  await files.transfer(props.side, [props.entry]);
}
</script>

<template>
  <DialogRoot :open="entry !== null" @update:open="(value: boolean) => { if (!value) emit('close'); }">
    <DialogPortal>
      <DialogOverlay class="fixed inset-0 bg-scrim z-40" />
      <DialogContent
        data-testid="file-preview-dialog"
        class="fixed z-50 top-1/2 left-1/2 dialog-center bg-surface-card border border-edge rounded-r12 shadow-e2 w-[min(64rem,calc(100vw-3rem))] h-[min(48rem,calc(100vh-3rem))] flex flex-col focus:outline-none"
      >
        <div class="flex items-start gap-3 px-5 pt-4 pb-3 border-b border-edge shrink-0">
          <div class="min-w-0 flex-1">
            <DialogTitle class="text-dialog-title text-on-surface truncate" :title="entry?.path">
              {{ entry?.name }}
            </DialogTitle>
            <DialogDescription class="text-xs text-on-surface-muted tabular-nums" data-testid="file-preview-meta">
              {{ t("filePreview.title") }}<template v-if="preview"> · {{ formatBytes(preview.size) }}</template>
            </DialogDescription>
          </div>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted shrink-0"
            :title="t('fileProps.close')"
            :aria-label="t('fileProps.close')"
            data-testid="file-preview-close"
            @click="emit('close')"
          >
            <X :size="16" />
          </button>
        </div>

        <p
          v-if="preview?.kind === 'text' && preview.truncated"
          class="px-5 py-1.5 border-b border-edge bg-surface-alt text-xs text-on-surface-muted shrink-0"
          data-testid="file-preview-truncated"
        >
          {{ t("filePreview.truncated", { size: formatBytes(preview.size) }) }}
        </p>

        <div class="flex-1 min-h-0 overflow-auto">
          <p v-if="loading" class="p-5 text-xs text-on-surface-muted flex items-center gap-2">
            <Loader2 :size="14" class="animate-spin" /> {{ t("common.loading") }}
          </p>
          <p
            v-else-if="error"
            class="m-5 bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-2 py-1.5"
            data-testid="file-preview-error"
          >
            {{ error }}
          </p>
          <template v-else-if="preview">
            <!-- Только текстом: интерполяция экранирует всё, что есть в файле. -->
            <pre
              v-if="preview.kind === 'text'"
              class="p-4 font-mono text-xs leading-5 text-on-surface whitespace-pre select-text"
              data-testid="file-preview-text"
            >{{ preview.text }}</pre>
            <div v-else-if="imageSrc" class="h-full flex items-center justify-center p-4 bg-surface">
              <img
                :src="imageSrc"
                :alt="entry?.name"
                class="max-w-full max-h-full object-contain"
                data-testid="file-preview-image"
              />
            </div>
            <div v-else class="h-full flex flex-col items-center justify-center gap-3 p-6 text-center" data-testid="file-preview-none">
              <FileQuestion :size="28" class="text-on-surface-faint" />
              <p class="text-sm text-on-surface">
                {{ preview.kind === "tooLarge" ? t("filePreview.tooLarge") : t("filePreview.binary") }}
              </p>
              <p class="text-xs text-on-surface-muted tabular-nums">{{ formatBytes(preview.size) }}</p>
              <button
                type="button"
                class="inline-flex items-center gap-1.5 px-3 py-1.5 text-sm rounded-r8 border border-accent text-accent-text hover:bg-accent-soft disabled:opacity-40 disabled:pointer-events-none"
                :disabled="!canSend || sent"
                data-testid="file-preview-download"
                @click="send"
              >
                <Download :size="14" />
                {{ sent ? t("filePreview.sent") : t("filePreview.download") }}
              </button>
              <p v-if="!canSend && !sent" class="text-[11px] text-on-surface-faint">
                {{ t("filePreview.noTarget") }}
              </p>
            </div>
          </template>
        </div>
      </DialogContent>
    </DialogPortal>
  </DialogRoot>
</template>
