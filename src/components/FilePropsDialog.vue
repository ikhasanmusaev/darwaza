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
import { Loader2, X } from "lucide-vue-next";
import { useFilesStore, type FileEntry, type Side } from "../stores/files";
import type { FileProps } from "../api/sftp";
import { formatBytes } from "../lib/files";
import {
  PERM_CLASSES,
  PERM_KINDS,
  SETGID,
  SETUID,
  STICKY,
  formatOctal,
  parseOctal,
  permBit,
  symbolicMode,
} from "../lib/fileMode";

/**
 * Окно «Свойства» (#278): что это за запись и какие у неё права.
 *
 * Права меняются только у самой записи, без содержимого папки — так устроено
 * ядро (#131), и окно говорит об этом прямо.
 */
const props = defineProps<{ side: Side; entry: FileEntry | null }>();
const emit = defineEmits<{ close: [] }>();

const { t, locale } = useI18n();
const files = useFilesStore();

const info = ref<FileProps | null>(null);
const loading = ref(false);
const error = ref<string | null>(null);
const saving = ref(false);
const applied = ref(false);

/** Права, как они сейчас отмечены в окне; на сервер уходят по «Применить». */
const mode = ref(0);
const octalText = ref("");

/** Ошибку стор кладёт в панель под окном — забираем её сюда, где её видно. */
function takeError(): string | null {
  const pane = files.pane(props.side);
  const text = pane.opError;
  pane.opError = null;
  return text;
}

function show(next: FileProps) {
  info.value = next;
  mode.value = next.mode ?? 0;
  octalText.value = formatOctal(mode.value);
}

watch(
  () => props.entry,
  async (entry) => {
    info.value = null;
    error.value = null;
    applied.value = false;
    if (!entry) return;
    loading.value = true;
    try {
      const next = await files.props(props.side, entry);
      // Пока шёл запрос, окно могли закрыть или открыть для другой записи.
      if (props.entry !== entry) return;
      if (next) show(next);
      else error.value = takeError();
    } finally {
      if (props.entry === entry) loading.value = false;
    }
  },
  { immediate: true },
);

/** На Windows прав нет вовсе (`mode: null`) — раздел не показываем. */
const hasMode = computed(() => info.value !== null && info.value.mode !== null);
/**
 * Права ссылки не правим: `chmod` идёт по ссылке и сменил бы права файла, на
 * который она указывает, — человек этого не просил.
 */
const editable = computed(() => hasMode.value && info.value?.kind !== "symlink");
const octalValid = computed(() => parseOctal(octalText.value) !== null);
const changed = computed(() => hasMode.value && mode.value !== info.value?.mode);

function toggle(bit: number) {
  mode.value ^= bit;
  octalText.value = formatOctal(mode.value);
  applied.value = false;
}

function onOctalInput() {
  const parsed = parseOctal(octalText.value);
  if (parsed !== null) mode.value = parsed;
  applied.value = false;
}

async function apply() {
  const entry = props.entry;
  if (!entry || !editable.value || !changed.value || !octalValid.value || saving.value) return;
  saving.value = true;
  error.value = null;
  applied.value = false;
  try {
    if (!(await files.chmod(props.side, entry, mode.value))) {
      error.value = takeError();
      return;
    }
    // Показываем то, что получилось на самом деле, а не то, что просили.
    const next = await files.props(props.side, entry);
    if (next) show(next);
    else error.value = takeError();
    applied.value = next !== null;
  } finally {
    saving.value = false;
  }
}

function when(seconds: number | null): string {
  if (seconds === null) return "—";
  const date = new Date(seconds * 1000);
  try {
    return new Intl.DateTimeFormat(locale.value, { dateStyle: "medium", timeStyle: "medium" }).format(date);
  } catch {
    return date.toISOString();
  }
}

const sizeText = computed(() => {
  const size = info.value?.size ?? 0;
  return size < 1024 ? formatBytes(size) : `${formatBytes(size)} (${size.toLocaleString(locale.value)} B)`;
});

const SPECIAL = [
  { bit: SETUID, name: "setuid" },
  { bit: SETGID, name: "setgid" },
  { bit: STICKY, name: "sticky" },
];
</script>

<template>
  <DialogRoot :open="entry !== null" @update:open="(value: boolean) => { if (!value) emit('close'); }">
    <DialogPortal>
      <DialogOverlay class="fixed inset-0 bg-scrim z-40" />
      <DialogContent
        data-testid="file-props-dialog"
        class="fixed z-50 top-1/2 left-1/2 dialog-center bg-surface-card border border-edge rounded-r12 shadow-e2 w-full max-w-md max-h-[90vh] overflow-y-auto p-5 focus:outline-none"
      >
        <div class="flex items-start gap-3 mb-3">
          <div class="min-w-0 flex-1">
            <DialogTitle class="text-dialog-title text-on-surface break-all">
              {{ entry?.name }}
            </DialogTitle>
            <DialogDescription class="text-xs text-on-surface-muted">
              {{ t("fileProps.title") }}
            </DialogDescription>
          </div>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted shrink-0"
            :title="t('fileProps.close')"
            :aria-label="t('fileProps.close')"
            data-testid="file-props-close"
            @click="emit('close')"
          >
            <X :size="16" />
          </button>
        </div>

        <p v-if="loading" class="text-xs text-on-surface-muted flex items-center gap-2">
          <Loader2 :size="14" class="animate-spin" /> {{ t("common.loading") }}
        </p>
        <p
          v-if="error"
          class="mb-3 bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-2 py-1.5"
          data-testid="file-props-error"
        >
          {{ error }}
        </p>

        <template v-if="info">
          <dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1.5 text-xs">
            <dt class="text-on-surface-muted">{{ t("fileProps.path") }}</dt>
            <dd class="text-on-surface font-mono break-all" data-testid="file-props-path">{{ info.path }}</dd>

            <dt class="text-on-surface-muted">{{ t("fileProps.type") }}</dt>
            <dd class="text-on-surface">{{ t(`fileProps.kind.${info.kind}`) }}</dd>

            <template v-if="info.linkTarget !== null">
              <dt class="text-on-surface-muted">{{ t("fileProps.linkTarget") }}</dt>
              <dd class="text-on-surface font-mono break-all" data-testid="file-props-link">{{ info.linkTarget }}</dd>
            </template>

            <template v-if="info.kind === 'file'">
              <dt class="text-on-surface-muted">{{ t("fileProps.size") }}</dt>
              <dd class="text-on-surface tabular-nums" data-testid="file-props-size">{{ sizeText }}</dd>
            </template>

            <dt class="text-on-surface-muted">{{ t("fileProps.modified") }}</dt>
            <dd class="text-on-surface tabular-nums">{{ when(info.modified) }}</dd>

            <dt class="text-on-surface-muted">{{ t("fileProps.accessed") }}</dt>
            <dd class="text-on-surface tabular-nums">{{ when(info.accessed) }}</dd>

            <template v-if="info.owner !== null || info.group !== null">
              <dt class="text-on-surface-muted">{{ t("fileProps.owner") }}</dt>
              <dd class="text-on-surface font-mono" data-testid="file-props-owner">{{ info.owner ?? "—" }}</dd>
              <dt class="text-on-surface-muted">{{ t("fileProps.group") }}</dt>
              <dd class="text-on-surface font-mono" data-testid="file-props-group">{{ info.group ?? "—" }}</dd>
            </template>
          </dl>

          <!-- Права. На Windows их нет — раздела нет. -->
          <section v-if="hasMode" class="mt-4 pt-3 border-t border-edge" data-testid="file-props-perms">
            <div class="flex items-baseline gap-3 mb-2">
              <h3 class="text-xs font-semibold text-on-surface">{{ t("fileProps.permissions") }}</h3>
              <code class="font-mono text-xs text-on-surface-muted" data-testid="file-props-symbolic">{{ symbolicMode(mode) }}</code>
            </div>

            <table class="w-full text-xs">
              <thead>
                <tr class="text-on-surface-muted">
                  <th class="text-left font-normal pb-1"></th>
                  <th v-for="what in PERM_KINDS" :key="what" class="font-normal pb-1 w-20">{{ t(`fileProps.${what}`) }}</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="who in PERM_CLASSES" :key="who">
                  <th scope="row" class="text-left font-normal text-on-surface py-1">{{ t(`fileProps.class.${who}`) }}</th>
                  <td v-for="what in PERM_KINDS" :key="what" class="text-center py-1">
                    <input
                      type="checkbox"
                      class="accent-accent"
                      :checked="(mode & permBit(who, what)) !== 0"
                      :disabled="!editable || saving"
                      :aria-label="`${t(`fileProps.class.${who}`)}: ${t(`fileProps.${what}`)}`"
                      :data-testid="`file-props-bit-${who}-${what}`"
                      @change="toggle(permBit(who, what))"
                    />
                  </td>
                </tr>
              </tbody>
            </table>

            <div class="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-on-surface">
              <label v-for="special in SPECIAL" :key="special.name" class="inline-flex items-center gap-1.5 font-mono">
                <input
                  type="checkbox"
                  class="accent-accent"
                  :checked="(mode & special.bit) !== 0"
                  :disabled="!editable || saving"
                  :data-testid="`file-props-bit-${special.name}`"
                  @change="toggle(special.bit)"
                />
                {{ special.name }}
              </label>
            </div>

            <div class="mt-3 flex items-center gap-2">
              <label class="text-xs text-on-surface-muted" for="file-props-octal">{{ t("fileProps.octal") }}</label>
              <input
                id="file-props-octal"
                v-model="octalText"
                type="text"
                inputmode="numeric"
                maxlength="4"
                spellcheck="false"
                class="w-20 bg-surface border rounded-r6 px-2 py-1 text-xs font-mono tabular-nums focus:outline-none"
                :class="octalValid ? 'border-edge focus:border-accent' : 'border-danger'"
                :disabled="!editable || saving"
                :aria-invalid="!octalValid"
                data-testid="file-props-octal"
                @input="onOctalInput"
                @keydown.enter.prevent="apply"
              />
              <span v-if="!octalValid" class="text-[11px] text-danger-text" data-testid="file-props-octal-error">
                {{ t("fileProps.octalInvalid") }}
              </span>
            </div>

            <p v-if="info.kind === 'symlink'" class="mt-2 text-[11px] text-on-surface-faint" data-testid="file-props-link-note">
              {{ t("fileProps.linkReadonly") }}
            </p>
            <p v-else-if="info.kind === 'dir'" class="mt-2 text-[11px] text-on-surface-faint">
              {{ t("fileProps.dirOnly") }}
            </p>
          </section>

          <div class="mt-4 flex items-center justify-end gap-2">
            <span v-if="applied" class="mr-auto text-xs text-success-text" data-testid="file-props-applied">
              {{ t("fileProps.applied") }}
            </span>
            <button
              type="button"
              class="px-3 py-1.5 text-sm rounded-r8 border border-edge bg-surface-alt hover:bg-edge-subtle text-on-surface"
              @click="emit('close')"
            >
              {{ t("fileProps.close") }}
            </button>
            <button
              v-if="editable"
              type="button"
              class="px-3 py-1.5 text-sm rounded-r8 border border-accent text-accent-text hover:bg-accent-soft disabled:opacity-40 disabled:pointer-events-none"
              :disabled="!changed || !octalValid || saving"
              data-testid="file-props-apply"
              @click="apply"
            >
              {{ saving ? t("common.saving") : t("fileProps.apply") }}
            </button>
          </div>
        </template>
        <div v-else-if="!loading" class="flex justify-end">
          <button
            type="button"
            class="px-3 py-1.5 text-sm rounded-r8 border border-edge bg-surface-alt hover:bg-edge-subtle text-on-surface"
            @click="emit('close')"
          >
            {{ t("fileProps.close") }}
          </button>
        </div>
      </DialogContent>
    </DialogPortal>
  </DialogRoot>
</template>
