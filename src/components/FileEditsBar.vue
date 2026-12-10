<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { X, FilePenLine, Check, AlertTriangle, Loader2 } from "lucide-vue-next";
import { useFileEditStore } from "../stores/file_edit";
import type { EditInfo } from "../api/file_edit";
import { errorText } from "../lib/errors";
import ConfirmDialog from "./ConfirmDialog.vue";

/**
 * Правки файлов сервера в своём редакторе (#271): строка на каждую правку.
 *
 * Внизу окна, рядом с передачами, а не в панели файлов: правка живёт дольше
 * панели — человек уходит в терминал, переключает сервер, — а конфликт требует
 * ответа, где бы он ни был. Не модально: редактор открыт в другом окне, и
 * перекрывать работу из-за него нельзя.
 */
const { t } = useI18n();
const store = useFileEditStore();
// Не удалось спросить ядро об идущих правках — окно работает дальше, новые
// правки придут событиями; причину оставляем разработчику.
store.init().catch((e) => console.error("[file_edit] список правок не получен:", e));

const list = computed(() => Object.values(store.edits));

/** Ответ на конфликт уже ушёл — кнопки не нажимаются второй раз. */
const answering = ref<Set<string>>(new Set());
const failure = ref<string | null>(null);

const fileName = (path: string) => path.split("/").filter(Boolean).pop() ?? path;

/** Причина от ядра — код `errors.*`; перевод в локалях. */
const reason = (edit: EditInfo) => (edit.code ? errorText(edit.code) : "");

function statusText(edit: EditInfo): string {
  const copy = t("fileEdit.copyAt", { path: edit.localPath });
  switch (edit.state) {
    case "error":
      // Слежение продолжается: следующее сохранение попробует снова.
      return reason(edit) || t("fileEdit.error", { path: edit.localPath });
    case "stopped":
      // Слежение остановлено само — отправлять некуда; копия ждёт человека.
      return [reason(edit), copy].filter(Boolean).join(" ");
    case "declined":
      return t("fileEdit.notSent", { path: edit.localPath });
    default:
      // Текст конфликта свой: он объясняет последствия обеих кнопок.
      return t(`fileEdit.${edit.state}`);
  }
}

/** Сбой — красным; отказ человека сбоем не считается. */
const failed = (edit: EditInfo) => edit.state === "error" || edit.state === "stopped";
/** В копии может быть то, чего нет на сервере. */
const unsent = (edit: EditInfo) => failed(edit) || edit.state === "conflict" || edit.state === "declined";

async function answer(edit: EditInfo, overwrite: boolean) {
  if (answering.value.has(edit.id)) return;
  answering.value = new Set(answering.value).add(edit.id);
  failure.value = null;
  try {
    await store.resolve(edit.id, overwrite);
  } catch (e) {
    failure.value = errorText(e);
  } finally {
    const rest = new Set(answering.value);
    rest.delete(edit.id);
    answering.value = rest;
  }
}

/** Правка, которую закрывают с неотправленными изменениями: сначала спросить. */
const toStop = ref<EditInfo | null>(null);

function onStop(edit: EditInfo) {
  // Копия удаляется вместе с правкой. Если в ней есть то, чего нет на сервере,
  // один щелчок по крестику не должен это стирать.
  if (unsent(edit)) toStop.value = edit;
  else void stop(edit);
}

const stop = (edit: EditInfo) => store.stop(edit.id);
</script>

<template>
  <div
    v-if="list.length"
    data-testid="file-edits-bar"
    class="shrink-0 border-t border-edge bg-surface-sidebar max-h-40 overflow-auto"
  >
    <div class="px-3 py-1 border-b border-edge text-[11px] uppercase tracking-wide text-on-surface-faint">
      {{ t("fileEdit.title") }}
    </div>
    <p
      v-if="failure"
      class="mx-3 mt-1.5 bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-2 py-1"
    >
      {{ failure }}
    </p>
    <ul>
      <li
        v-for="edit in list"
        :key="edit.id"
        class="flex items-start gap-2 px-3 py-1.5"
        data-testid="file-edit-row"
        :data-state="edit.state"
      >
        <FilePenLine :size="13" class="mt-0.5 shrink-0 text-on-surface-faint" />
        <div class="min-w-0 flex-1">
          <div class="flex items-center gap-2">
            <span class="text-xs text-on-surface truncate" :title="edit.remotePath">
              {{ fileName(edit.remotePath) }}
            </span>
            <Loader2
              v-if="edit.state === 'uploading'"
              :size="12"
              class="animate-spin shrink-0 text-on-surface-faint"
            />
            <Check v-else-if="edit.state === 'saved'" :size="12" class="shrink-0 text-success" />
            <AlertTriangle
              v-else-if="edit.state === 'conflict'"
              :size="12"
              class="shrink-0 text-warning"
            />
            <AlertTriangle
              v-else-if="failed(edit)"
              :size="12"
              class="shrink-0 text-danger"
            />
          </div>
          <p
            class="text-[11px] mt-0.5"
            :class="
              failed(edit)
                ? 'text-danger-text'
                : edit.state === 'conflict'
                  ? 'text-on-surface'
                  : 'text-on-surface-faint'
            "
            data-testid="file-edit-status"
          >
            {{ statusText(edit) }}
          </p>
          <div v-if="edit.state === 'conflict'" class="mt-1.5 flex flex-wrap gap-2">
            <button
              type="button"
              data-testid="file-edit-keep"
              class="px-2 py-0.5 text-xs rounded-r6 border border-edge bg-surface-alt hover:bg-edge-subtle text-on-surface disabled:opacity-40"
              :disabled="answering.has(edit.id)"
              @click="answer(edit, false)"
            >
              {{ t("fileEdit.keepRemote") }}
            </button>
            <button
              type="button"
              data-testid="file-edit-overwrite"
              class="px-2 py-0.5 text-xs rounded-r6 border border-danger/40 text-danger-text hover:bg-danger-soft disabled:opacity-40"
              :disabled="answering.has(edit.id)"
              @click="answer(edit, true)"
            >
              {{ t("fileEdit.overwrite") }}
            </button>
          </div>
        </div>
        <button
          type="button"
          data-testid="file-edit-stop"
          class="p-1 rounded hover:bg-surface-alt text-on-surface-faint hover:text-on-surface shrink-0"
          :title="t('fileEdit.stop')"
          :aria-label="t('fileEdit.stop')"
          @click="onStop(edit)"
        >
          <X :size="13" />
        </button>
      </li>
    </ul>

    <ConfirmDialog
      :open="toStop !== null"
      :title="t('fileEdit.stopUnsentTitle')"
      :description="t('fileEdit.stopUnsentBody', { path: toStop?.localPath ?? '' })"
      :confirm-label="t('fileEdit.stopConfirm')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="(value: boolean) => { if (!value) toStop = null; }"
      @confirm="toStop && stop(toStop)"
      @cancel="toStop = null"
    />
  </div>
</template>
