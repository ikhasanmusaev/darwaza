<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { DialogContent, DialogOverlay, DialogPortal, DialogRoot, DialogTitle } from "radix-vue";
import { AlertCircle, CheckCircle2, Clock, Loader2, Play, Trash2 } from "lucide-vue-next";
import ConfirmDialog from "./ConfirmDialog.vue";
import RecordingPlayer from "./RecordingPlayer.vue";
import { connectionLogsApi, type HistoryEntry, type HistoryRecording } from "../api/connection-logs";
import { recordingsApi, type RecordingFile } from "../api/recordings";
import { formatCastTime } from "../lib/castPlayer";
import { errorText } from "../lib/errors";
import { formatBytes } from "../lib/files";

/**
 * История подключений одного хоста. Запись сеанса — часть строки истории:
 * отдельного экрана записей нет. Старые файлы без строки стоят в конце с
 * пометкой «без истории».
 *
 * Имя файла записи приходит от ядра и уходит ему же обратно как есть; на
 * экране оно только текстом.
 */
const props = defineProps<{ hostId: number; hostName: string }>();

const { t, locale } = useI18n();
const entries = ref<HistoryEntry[]>([]);
const unlinked = ref<RecordingFile[]>([]);
const loading = ref(false);
const error = ref<string | null>(null);

async function load() {
  if (!props.hostId) return;
  loading.value = true;
  error.value = null;
  try {
    const [history, loose] = await Promise.all([
      connectionLogsApi.history(props.hostId, 100),
      // Старые записи — дополнение: не нашлись, история всё равно показана.
      connectionLogsApi.unlinkedRecordings(props.hostId).catch(() => []),
    ]);
    entries.value = history ?? [];
    unlinked.value = loose ?? [];
  } catch (e) {
    error.value = errorText(e);
  } finally {
    loading.value = false;
  }
}
onMounted(load);
watch(() => props.hostId, load);
defineExpose({ reload: load });

const empty = computed(() => entries.value.length === 0 && unlinked.value.length === 0);

function formatDate(iso: string): string {
  return new Date(iso).toLocaleString(locale.value);
}
function formatUnix(seconds: number | null): string {
  return seconds ? new Date(seconds * 1000).toLocaleString(locale.value) : "—";
}
function span(started: string, ended: string | null): string | null {
  if (!ended) return null;
  return formatCastTime((new Date(ended).getTime() - new Date(started).getTime()) / 1000);
}

function statusIcon(status: string) {
  if (status === "connected" || status === "success") return CheckCircle2;
  if (status === "failed") return AlertCircle;
  if (status === "connecting") return Loader2;
  return Clock;
}
function statusClass(status: string): string {
  if (status === "connected" || status === "success") return "text-success-text";
  if (status === "failed") return "text-danger-text";
  if (status === "connecting") return "text-warning-text";
  return "text-on-surface-muted";
}

/** Проигрыватель ждёт запись в том виде, в каком её отдаёт список файлов. */
const playing = ref<RecordingFile | null>(null);
function play(recording: HistoryRecording) {
  playing.value = {
    name: recording.name,
    path: "",
    size: recording.size ?? 0,
    modified: null,
    title: props.hostName,
    startedAt: recording.startedAt,
    durationSeconds: recording.durationSeconds,
    active: recording.active,
  };
}

/** Удаляется только файл записи: строка истории остаётся и говорит «файл удалён». */
const toDelete = ref<{ name: string; startedAt: number | null } | null>(null);
async function onConfirmDelete() {
  const target = toDelete.value;
  toDelete.value = null;
  if (!target) return;
  try {
    await recordingsApi.remove(target.name);
  } catch (e) {
    error.value = errorText(e);
  }
  await load();
}
</script>

<template>
  <div data-testid="host-history">
    <div v-if="loading" class="flex items-center gap-2 py-8 text-on-surface-muted">
      <Loader2 :size="18" class="animate-spin" />
      <span class="text-sm">{{ t("common.loading") }}</span>
    </div>

    <template v-else>
      <div
        v-if="error"
        role="alert"
        class="mb-4 rounded border border-danger/40 bg-danger-soft px-3 py-2 text-sm text-danger-text"
      >
        {{ error }}
      </div>

      <div v-if="empty && !error" class="flex flex-col items-center justify-center py-16 text-on-surface-faint">
        <Clock :size="40" class="mb-3 opacity-40" />
        <p class="text-sm">{{ t("connectionLogs.empty") }}</p>
      </div>

      <div v-else class="space-y-2">
        <div
          v-for="log in entries"
          :key="log.id"
          data-testid="history-row"
          class="flex items-start gap-3 rounded-lg border border-edge bg-surface-card p-3"
        >
          <component :is="statusIcon(log.status)" :size="18" :class="['mt-0.5 shrink-0', statusClass(log.status)]" />
          <div class="min-w-0 flex-1">
            <div class="flex items-center gap-2 text-sm">
              <span class="font-medium text-on-surface">{{ log.status }}</span>
              <span v-if="log.error" class="truncate text-xs text-danger-text">{{ log.error }}</span>
            </div>
            <div class="mt-1 flex flex-wrap items-center gap-x-3 text-xs text-on-surface-faint">
              <span>{{ formatDate(log.startedAt) }}</span>
              <span v-if="log.endedAt">
                → {{ formatDate(log.endedAt) }}
                <span class="text-on-surface-muted">({{ span(log.startedAt, log.endedAt) }})</span>
              </span>
              <span v-else class="text-warning-text">{{ t("connectionLogs.ongoing") }}</span>
            </div>

            <!-- Записи этого сеанса: их может быть несколько. -->
            <div
              v-for="recording in log.recordings"
              :key="recording.name"
              data-testid="history-recording"
              class="mt-2 flex flex-wrap items-center gap-2 text-xs"
            >
              <template v-if="recording.missing">
                <span class="text-on-surface-faint" data-testid="history-recording-missing">
                  {{ t("connectionLogs.recordingMissing") }}
                </span>
              </template>
              <template v-else>
                <button
                  type="button"
                  data-testid="history-play"
                  class="inline-flex items-center gap-1.5 rounded-r8 border border-edge px-2.5 py-1 text-on-surface hover:bg-surface-alt"
                  @click="play(recording)"
                >
                  <Play :size="13" />
                  {{ t("connectionLogs.recording") }}
                </button>
                <span v-if="recording.active" class="text-danger-text" data-testid="history-recording-active">
                  {{ t("recordings.active") }}
                </span>
                <span v-else class="text-on-surface-muted">
                  <template v-if="recording.durationSeconds !== null">{{ formatCastTime(recording.durationSeconds) }} · </template>
                  <template v-if="recording.size !== null">{{ formatBytes(recording.size) }}</template>
                </span>
                <!-- Идущую запись удалить нельзя: её сначала останавливают. -->
                <button
                  v-if="!recording.active"
                  type="button"
                  data-testid="history-recording-delete"
                  class="inline-flex h-7 w-7 items-center justify-center rounded-r8 text-on-surface-muted hover:bg-danger-soft hover:text-danger-text"
                  :title="t('connectionLogs.deleteRecording')"
                  :aria-label="t('connectionLogs.deleteRecording')"
                  @click="toDelete = { name: recording.name, startedAt: recording.startedAt }"
                >
                  <Trash2 :size="14" />
                </button>
              </template>
            </div>
          </div>
        </div>

        <!-- Старые записи без строки истории: найдены по имени файла. -->
        <template v-if="unlinked.length > 0">
          <p class="pt-3 text-xs text-on-surface-muted" data-testid="history-unlinked-hint">
            {{ t("connectionLogs.unlinkedHint") }}
          </p>
          <div
            v-for="file in unlinked"
            :key="file.name"
            data-testid="history-unlinked"
            class="flex flex-wrap items-center gap-2 rounded-lg border border-edge bg-surface-card p-3 text-xs"
          >
            <span class="inline-flex rounded-full border border-edge px-2 py-0.5 text-[11px] text-on-surface-muted">
              {{ t("connectionLogs.unlinked") }}
            </span>
            <span class="text-on-surface">{{ formatUnix(file.startedAt ?? file.modified) }}</span>
            <!-- Заголовок из файла («имя (адрес)»): по нему видно запись другого сервера с тем же названием. -->
            <span v-if="file.title" class="break-all text-on-surface-muted" data-testid="history-unlinked-title">{{ file.title }}</span>
            <span class="text-on-surface-muted">
              <template v-if="file.durationSeconds !== null">{{ formatCastTime(file.durationSeconds) }} · </template>
              {{ formatBytes(file.size) }}
            </span>
            <button
              type="button"
              data-testid="history-play"
              class="ml-auto inline-flex items-center gap-1.5 rounded-r8 border border-edge px-2.5 py-1 text-on-surface hover:bg-surface-alt"
              @click="playing = file"
            >
              <Play :size="13" />
              {{ t("connectionLogs.recording") }}
            </button>
            <button
              v-if="!file.active"
              type="button"
              data-testid="history-recording-delete"
              class="inline-flex h-7 w-7 items-center justify-center rounded-r8 text-on-surface-muted hover:bg-danger-soft hover:text-danger-text"
              :title="t('connectionLogs.deleteRecording')"
              :aria-label="t('connectionLogs.deleteRecording')"
              @click="toDelete = { name: file.name, startedAt: file.startedAt ?? file.modified }"
            >
              <Trash2 :size="14" />
            </button>
          </div>
        </template>
      </div>
    </template>

    <!-- Проигрыватель — на всё окно поверх истории; затемнение рисует библиотека. -->
    <DialogRoot :open="playing !== null" @update:open="(v) => { if (!v) playing = null; }">
      <DialogPortal>
        <DialogOverlay class="fixed inset-0 z-[60] bg-scrim" />
        <DialogContent
          class="fixed inset-4 z-[61] overflow-auto rounded-r12 border border-edge bg-canvas shadow-e2 focus:outline-none"
          :aria-describedby="undefined"
          data-testid="history-player"
        >
          <DialogTitle class="sr-only">{{ t("connectionLogs.recording") }}</DialogTitle>
          <RecordingPlayer v-if="playing" :key="playing.name" :file="playing" @close="playing = null" />
        </DialogContent>
      </DialogPortal>
    </DialogRoot>

    <ConfirmDialog
      :open="toDelete !== null"
      :title="t('connectionLogs.deleteRecording')"
      :description="t('connectionLogs.deleteRecordingText', { date: formatUnix(toDelete?.startedAt ?? null) })"
      :confirm-label="t('form.delete')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="(v: boolean) => { if (!v) toDelete = null; }"
      @confirm="onConfirmDelete"
      @cancel="toDelete = null"
    />
  </div>
</template>
