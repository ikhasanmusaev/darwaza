<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { Copy, Check, X } from "lucide-vue-next";
import { useSftpStore } from "../stores/sftp";
import { writeClipboardText } from "../api/clipboard";
import { errorText } from "../lib/errors";
import { CWD_HINT_AFTER_SECONDS, SHELL_HINTS, type ShellName } from "../lib/shellHints";

/**
 * «Следовать за терминалом» включено, а оболочка не сообщает папку (#133):
 * через несколько секунд показываем, какую строку добавить в её настройку.
 * Сами в оболочку ничего не пишем — человек копирует строку и вставляет сам.
 */
const props = defineProps<{ sessionId: string }>();
const { t } = useI18n();
const store = useSftpStore();

const since = computed(() => (store.following[props.sessionId] ? store.followingSince[props.sessionId] : undefined));
/**
 * Терминал этой вкладки хоть раз сообщил папку — оболочка настроена, подсказка
 * не нужна. В том числе до включения: человек мог просто не менять папку с
 * тех пор, и «оболочка не сообщает» было бы неправдой.
 */
const heard = computed(() => store.cwdSeen[props.sessionId] !== undefined);

const waited = ref(false);
const hidden = ref(false);
let timer: ReturnType<typeof setTimeout> | undefined;
watch(
  since,
  (start) => {
    clearTimeout(timer);
    waited.value = false;
    hidden.value = false;
    if (start === undefined) return;
    const left = start + CWD_HINT_AFTER_SECONDS * 1000 - Date.now();
    timer = setTimeout(() => {
      waited.value = true;
    }, Math.max(0, left));
  },
  { immediate: true },
);
onBeforeUnmount(() => clearTimeout(timer));

const visible = computed(() => since.value !== undefined && waited.value && !heard.value && !hidden.value);

const SHELLS = Object.keys(SHELL_HINTS) as ShellName[];
const shell = ref<ShellName>("bash");
const hint = computed(() => SHELL_HINTS[shell.value]);

const copied = ref(false);
const copyError = ref<string | null>(null);
let copiedTimer: ReturnType<typeof setTimeout> | undefined;
watch(shell, () => {
  copied.value = false;
  copyError.value = null;
});
onBeforeUnmount(() => clearTimeout(copiedTimer));

async function copy() {
  copyError.value = null;
  try {
    await writeClipboardText(hint.value.line);
    copied.value = true;
    clearTimeout(copiedTimer);
    copiedTimer = setTimeout(() => {
      copied.value = false;
    }, 2000);
  } catch (e) {
    copyError.value = errorText(e);
  }
}
</script>

<template>
  <div
    v-if="visible"
    role="status"
    data-testid="sftp-follow-hint"
    class="mx-2 mt-2 rounded-r6 border border-edge bg-surface-alt px-2 py-1.5 text-xs text-on-surface"
  >
    <div class="flex items-start gap-2">
      <p class="min-w-0 flex-1">{{ t("sftp.followHint", { file: hint.file }) }}</p>
      <button
        type="button"
        class="shrink-0 rounded p-0.5 text-on-surface-muted hover:bg-surface-card hover:text-on-surface"
        :title="t('sftp.followHintHide')"
        :aria-label="t('sftp.followHintHide')"
        data-testid="sftp-follow-hint-hide"
        @click="hidden = true"
      >
        <X :size="12" />
      </button>
    </div>
    <div class="mt-1.5 flex items-center gap-1" role="group" :aria-label="t('sftp.followHintShell')">
      <button
        v-for="name in SHELLS"
        :key="name"
        type="button"
        class="rounded-r6 border px-1.5 py-0.5 font-mono text-[11px]"
        :class="name === shell ? 'border-accent text-on-surface' : 'border-edge text-on-surface-muted hover:text-on-surface'"
        :aria-pressed="name === shell"
        :data-testid="`sftp-follow-shell-${name}`"
        @click="shell = name"
      >
        {{ name }}
      </button>
    </div>
    <code
      class="mt-1.5 block select-all break-all rounded border border-edge-subtle bg-surface px-2 py-1 font-mono text-[11px] leading-relaxed"
      data-testid="sftp-follow-line"
    >{{ hint.line }}</code>
    <div class="mt-1.5 flex items-center gap-2">
      <button
        type="button"
        class="inline-flex items-center gap-1 rounded-r6 border border-edge bg-surface-card px-2 py-0.5 hover:bg-surface"
        data-testid="sftp-follow-copy"
        @click="copy"
      >
        <component :is="copied ? Check : Copy" :size="12" />
        {{ copied ? t("sftp.followHintCopied") : t("sftp.followHintCopy") }}
      </button>
      <span v-if="copyError" class="text-danger-text" data-testid="sftp-follow-copy-error">{{ copyError }}</span>
    </div>
  </div>
</template>
