<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Check, Copy, ShieldAlert } from "lucide-vue-next";
import { writeClipboardText } from "../api/clipboard";
import { errorText } from "../lib/errors";

/**
 * Агент заменил сборку самой Darwaza во время «доверия на время» (#307).
 *
 * Об этом сообщают дважды. Сразу — по событию ядра, ещё прежней сборкой, той,
 * которой человек доверял: новая начнёт работать только после перезапуска.
 * И один раз при следующем запуске — по отметке, которую ядро оставило.
 * Сообщение при запуске показывает уже новая сборка, поэтому главное из двух —
 * первое.
 *
 * Полоса сама не уходит: только кнопкой. Отметку у ядра снимает лишь «Понятно»
 * после перезапуска; закрыв сообщение о свежей замене, человек увидит
 * напоминание при следующем запуске.
 */
interface ReplacedMark {
  /** Когда, мс от начала эпохи. */
  at: number;
  host: string;
  path: string;
  sha256Old: string | null;
  sha256New: string;
  /** Подпись ядро пока не проверяет: всегда `null`, и о ней здесь не говорится. */
  signed: boolean | null;
}

const REPLACED_EVENT = "agent://binary-replaced";
/** Столько знаков хэша видно в полосе; целиком он уходит в буфер кнопкой. */
const SHA_SHOWN = 16;

const { t, locale } = useI18n();
const mark = ref<ReplacedMark | null>(null);
/** Замена случилась в этом запуске: работает ещё прежняя сборка. */
const fresh = ref(false);
const error = ref<string | null>(null);
const copied = ref(false);
const busy = ref(false);
let unlisten: UnlistenFn | null = null;

onMounted(async () => {
  unlisten = await listen<ReplacedMark>(REPLACED_EVENT, (e) => {
    mark.value = e.payload;
    fresh.value = true;
    copied.value = false;
    error.value = null;
  });
  try {
    const left = await invoke<ReplacedMark | null>("agent_replaced_get");
    // Событие могло прийти раньше ответа: оно новее отметки.
    if (left && !mark.value) mark.value = left;
  } catch (e) {
    error.value = errorText(e);
  }
});
onBeforeUnmount(() => unlisten?.());

const when = computed(() =>
  mark.value
    ? new Date(mark.value.at).toLocaleString(locale.value, { dateStyle: "medium", timeStyle: "short" })
    : "",
);

async function copy() {
  if (!mark.value) return;
  await writeClipboardText(mark.value.sha256New);
  copied.value = true;
}

async function dismiss() {
  if (busy.value) return;
  // Свежую замену только прячем: отметка нужна для напоминания при запуске.
  if (fresh.value || !mark.value) {
    mark.value = null;
    error.value = null;
    return;
  }
  busy.value = true;
  try {
    await invoke("agent_replaced_ack");
    mark.value = null;
    error.value = null;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div
    v-if="mark || error"
    class="shrink-0 border-b border-warning/40 bg-warning-soft text-warning-text text-xs px-3 py-2"
    role="alert"
    data-testid="agent-replaced-bar"
    :data-fresh="fresh"
  >
    <div v-if="mark" class="flex items-start gap-2">
      <ShieldAlert :size="15" class="shrink-0 mt-0.5" />
      <div class="min-w-0 flex-1 space-y-1">
        <p class="font-semibold break-words" data-testid="agent-replaced-title">
          {{ t(fresh ? "replaced.now" : "replaced.startup", { time: when, host: mark.host }) }}
        </p>
        <p class="font-mono break-all" data-testid="agent-replaced-path">{{ mark.path }}</p>
        <p class="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span class="font-mono" data-testid="agent-replaced-sha" :title="mark.sha256New">
            SHA-256: {{ mark.sha256New.slice(0, SHA_SHOWN) }}…
          </span>
          <button
            type="button"
            class="inline-flex items-center gap-1 h-6 px-2 rounded-r6 border border-warning/60 bg-surface-card text-on-surface hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
            data-testid="agent-replaced-copy"
            @click="copy"
          >
            <component :is="copied ? Check : Copy" :size="12" />
            {{ copied ? t("replaced.copied") : t("replaced.copy") }}
          </button>
        </p>
        <p class="break-words" data-testid="agent-replaced-advice">{{ t("replaced.advice") }}</p>
        <p v-if="error" class="text-danger-text" data-testid="agent-replaced-error">{{ error }}</p>
      </div>
      <button
        type="button"
        class="shrink-0 h-7 px-3 rounded-r6 border border-warning/60 bg-surface-card text-on-surface font-semibold hover:bg-surface-alt disabled:opacity-40 outline-none focus-visible:ring-2 focus-visible:ring-accent"
        :disabled="busy"
        data-testid="agent-replaced-ok"
        @click="dismiss"
      >
        {{ t("replaced.ok") }}
      </button>
    </div>
    <!-- Отметку прочитать не удалось: молчать об этом нельзя, замена могла быть. -->
    <div v-else class="flex items-start gap-2 text-danger-text" data-testid="agent-replaced-unknown">
      <ShieldAlert :size="15" class="shrink-0 mt-0.5" />
      <p class="min-w-0 flex-1 break-words">{{ t("replaced.unknown", { error }) }}</p>
      <button
        type="button"
        class="shrink-0 h-7 px-3 rounded-r6 border border-danger/50 bg-surface-card text-on-surface font-semibold hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
        data-testid="agent-replaced-ok"
        @click="dismiss"
      >
        {{ t("replaced.ok") }}
      </button>
    </div>
  </div>
</template>
