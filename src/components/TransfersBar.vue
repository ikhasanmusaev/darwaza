<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { X, Upload, Download, Copy, Check, AlertTriangle, Clock, RotateCw } from "lucide-vue-next";
import { useTransfersStore } from "../stores/transfers";
import type { TransferProgress } from "../api/transfers";
import { errorText } from "../lib/errors";

/**
 * Панель передач снизу окна (#124).
 *
 * Здесь то, что идёт, ждёт или не удалось; готовое уходит в центр уведомлений.
 *
 * Именно снизу, а не модалкой: передача не должна перекрывать работу — пока
 * файл качается, терминалом продолжают пользоваться.
 */
const { t } = useI18n();
const store = useTransfersStore();

function percent(item: TransferProgress): number | null {
  if (!item.total) return null;
  return Math.min(100, Math.round((item.transferred / item.total) * 100));
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function sizeLabel(item: TransferProgress): string {
  return item.total
    ? `${formatBytes(item.transferred)} / ${formatBytes(item.total)}`
    : formatBytes(item.transferred);
}

/** Строка ошибки: код переводится, перед ней — файл, на котором остановились. */
function errorLine(item: TransferProgress): string {
  const raw = item.error ?? "";
  const text = raw.startsWith("errors.") ? errorText(raw) : raw;
  return item.currentPath ? `${item.currentPath}: ${text}` : text;
}

/** Скорость идущей передачи; пусто, пока она не установилась. */
function speedLabel(item: TransferProgress): string {
  const speed = store.stats[item.id]?.speed ?? 0;
  return speed > 0 ? `${formatBytes(Math.round(speed))}/s` : "";
}

/** Оставшееся время как `1:05` или `2:03:09`; пусто — размер неизвестен или скорость ещё не установилась. */
function etaLabel(item: TransferProgress): string {
  const eta = store.stats[item.id]?.eta;
  if (eta === null || eta === undefined) return "";
  const hours = Math.floor(eta / 3600);
  const minutes = Math.floor((eta % 3600) / 60);
  const seconds = String(eta % 60).padStart(2, "0");
  const clock = hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}` : `${minutes}:${seconds}`;
  return t("transfers.eta", { time: clock });
}

/**
 * Готовые передачи в полосе не держатся: о них сообщает центр уведомлений, и
 * там же они остаются в истории. Сбой и отмена остаются строкой — у них здесь
 * «Повторить» и причина.
 */
const rows = computed(() => store.items.filter((i) => i.status !== "DONE"));
const hasFinished = computed(() => rows.value.some((i) => i.status !== "RUNNING"));

async function onCancel(item: TransferProgress) {
  if (item.status === "RUNNING") {
    await store.cancel(item.id);
  } else {
    store.dismiss(item.id);
  }
}
</script>

<template>
  <div
    v-if="rows.length > 0 || store.queued.length > 0"
    data-testid="transfers-bar"
    class="shrink-0 border-t border-edge bg-surface-sidebar max-h-40 overflow-auto"
  >
    <div class="flex items-center gap-2 px-3 py-1 border-b border-edge">
      <span class="text-[11px] uppercase tracking-wide text-on-surface-faint">
        {{ t("transfers.title") }}
      </span>
      <span
        v-if="store.active.length || store.queued.length"
        class="text-[11px] text-on-surface-faint tabular-nums"
        data-testid="transfers-summary"
      >
        {{ t("transfers.summary", { running: store.active.length, queued: store.queued.length }) }}
      </span>
      <button
        v-if="hasFinished"
        type="button"
        class="ml-auto text-[11px] text-on-surface-faint hover:text-on-surface"
        @click="store.dismissFinished()"
      >
        {{ t("transfers.clearFinished") }}
      </button>
    </div>

    <ul>
      <li
        v-for="item in rows"
        :key="item.id"
        class="flex items-center gap-2 px-3 py-1.5"
        data-testid="transfer-row"
      >
        <component
          :is="item.kind === 'upload' ? Upload : item.kind === 'copy' ? Copy : Download"
          :size="13"
          class="shrink-0 text-on-surface-faint"
        />

        <div class="min-w-0 flex-1">
          <div class="flex items-center gap-2">
            <span class="text-xs text-on-surface truncate">{{ item.name }}</span>
            <span class="text-[11px] text-on-surface-faint shrink-0 tabular-nums">
              {{ sizeLabel(item) }}
            </span>
            <template v-if="item.status === 'RUNNING'">
              <span
                v-if="speedLabel(item)"
                class="text-[11px] text-on-surface-faint shrink-0 tabular-nums"
                data-testid="transfer-speed"
              >
                {{ speedLabel(item) }}
              </span>
              <span
                v-if="etaLabel(item)"
                class="text-[11px] text-on-surface-faint shrink-0 tabular-nums"
                data-testid="transfer-eta"
              >
                {{ etaLabel(item) }}
              </span>
            </template>
            <Check v-if="item.status === 'DONE'" :size="12" class="text-success shrink-0" />
            <AlertTriangle
              v-else-if="item.status === 'FAILED'"
              :size="12"
              class="text-danger shrink-0"
              :title="item.error"
            />
            <span
              v-else-if="item.status === 'CANCELLED'"
              class="text-[10px] text-on-surface-faint shrink-0"
            >
              {{ t("transfers.cancelled") }}
            </span>
          </div>

          <!-- Полоса прогресса. Без известного размера показываем бегунок. -->
          <div class="mt-1 h-1 rounded bg-surface-alt overflow-hidden">
            <div
              class="h-full transition-all"
              :class="[
                item.status === 'FAILED' ? 'bg-danger' : 'bg-success',
                percent(item) === null && item.status === 'RUNNING' ? 'animate-pulse w-1/3' : '',
              ]"
              :style="percent(item) !== null ? { width: `${percent(item)}%` } : undefined"
            />
          </div>
          <p
            v-if="item.error"
            class="text-[11px] text-danger-text truncate mt-0.5"
            data-testid="transfer-error"
            :title="errorLine(item)"
          >
            {{ errorLine(item) }}
          </p>
          <p
            v-else-if="item.status === 'RUNNING' && item.currentPath"
            class="text-[11px] text-on-surface-faint truncate mt-0.5"
            data-testid="transfer-current"
          >
            {{ item.currentPath }}
          </p>
        </div>

        <button
          v-if="store.canRetry(item.id)"
          type="button"
          data-testid="transfer-retry"
          class="inline-flex items-center gap-1 px-2 py-0.5 text-[11px] rounded-r6 border border-edge hover:bg-surface-alt text-on-surface shrink-0"
          @click="store.retry(item.id)"
        >
          <RotateCw :size="11" />
          {{ t("transfers.retry") }}
        </button>
        <button
          type="button"
          data-testid="transfer-cancel"
          class="p-1 rounded hover:bg-surface-alt text-on-surface-faint hover:text-on-surface shrink-0"
          :title="item.status === 'RUNNING' ? t('transfers.cancel') : t('transfers.dismiss')"
          @click="onCancel(item)"
        >
          <X :size="13" />
        </button>
      </li>

      <!-- Ожидающие: начнутся сами, когда освободится место. -->
      <li
        v-for="item in store.queued"
        :key="item.id"
        class="flex items-center gap-2 px-3 py-1.5"
        data-testid="transfer-queued"
      >
        <component
          :is="item.kind === 'upload' ? Upload : item.kind === 'copy' ? Copy : Download"
          :size="13"
          class="shrink-0 text-on-surface-faint"
        />
        <span class="min-w-0 flex-1 text-xs text-on-surface-muted truncate">{{ item.name }}</span>
        <span class="inline-flex items-center gap-1 text-[11px] text-on-surface-faint shrink-0">
          <Clock :size="11" />
          {{ t("transfers.queued") }}
        </span>
        <button
          type="button"
          data-testid="transfer-queued-cancel"
          class="p-1 rounded hover:bg-surface-alt text-on-surface-faint hover:text-on-surface shrink-0"
          :title="t('transfers.cancelQueued')"
          :aria-label="t('transfers.cancelQueued')"
          @click="store.cancel(item.id)"
        >
          <X :size="13" />
        </button>
      </li>
    </ul>
  </div>
</template>
