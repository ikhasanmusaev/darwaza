<script setup lang="ts">
import { computed, nextTick, onMounted, ref, shallowRef, watch } from "vue";
import { useI18n } from "vue-i18n";
import { ArrowLeft, ChevronDown, ChevronUp, Loader2, RefreshCw, Search } from "lucide-vue-next";
import CiStatusIcon from "./CiStatusIcon.vue";
import { useCiStore } from "../stores/ci";
import type { CiJobLog } from "../api/ci";
import { LOG_BG, LOG_FG, chunkStyle, findLines } from "../lib/ciLog";

/**
 * Лог сборки (#182) — только чтение и только текст. Это не терминал: xterm и
 * `TerminalPane` здесь не используются, управляющие последовательности ядро
 * уже съело, ссылки не кликабельные, в буфер обмена ничего само не пишется.
 * Лог нигде не сохраняется: он живёт, пока открыт этот блок.
 */
const props = defineProps<{ linkId: number; jobId: string; jobName: string }>();
const emit = defineEmits<{ back: [] }>();
const { t } = useI18n();
const ci = useCiStore();

// Лог — до сотен тысяч кусков: глубокая реактивность на нём только тратит память.
const log = shallowRef<CiJobLog | null>(null);
const loading = ref(false);
const error = ref<string | null>(null);

async function load() {
  loading.value = true;
  error.value = null;
  const fresh = await ci.jobLog(props.linkId, props.jobId);
  if (fresh) log.value = fresh;
  else error.value = ci.error ?? t("ci.logFailed");
  loading.value = false;
}
const root = ref<HTMLElement | null>(null);
onMounted(() => {
  // Фокус внутри блока: Ctrl+F работает сразу, без щелчка по логу.
  root.value?.focus();
  void load();
});
watch(() => [props.linkId, props.jobId], load);

// --- поиск ---
const query = ref("");
const searchInput = ref<HTMLInputElement | null>(null);
const body = ref<HTMLElement | null>(null);
const found = computed(() => findLines(log.value?.lines ?? [], query.value));
const foundSet = computed(() => new Set(found.value));
const position = ref(0);
watch(found, () => {
  position.value = 0;
  void reveal();
});
const current = computed(() => (found.value.length ? found.value[position.value] : -1));

async function reveal() {
  if (current.value < 0) return;
  await nextTick();
  body.value?.querySelector(`[data-line="${current.value}"]`)?.scrollIntoView({ block: "center" });
}
function step(by: number) {
  if (!found.value.length) return;
  position.value = (position.value + by + found.value.length) % found.value.length;
  void reveal();
}
function onKeydown(event: KeyboardEvent) {
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
    event.preventDefault();
    event.stopPropagation();
    searchInput.value?.focus();
    searchInput.value?.select();
  }
}
</script>

<template>
  <section ref="root" class="flex min-h-0 flex-1 flex-col outline-none" tabindex="-1" data-testid="ci-log" @keydown="onKeydown">
    <header class="flex flex-wrap items-center gap-2 border-b border-edge px-2 py-1.5">
      <button
        type="button"
        class="inline-flex items-center gap-1 rounded px-1.5 py-1 text-xs text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
        data-testid="ci-log-back"
        @click="emit('back')"
      >
        <ArrowLeft :size="13" /> {{ t("ci.logBack") }}
      </button>
      <CiStatusIcon v-if="log" :status="log.status" :size="13" />
      <span class="min-w-0 truncate text-xs font-medium text-on-surface" data-testid="ci-log-title">
        {{ t("ci.logTitle", { job: jobName }) }}
      </span>
      <span class="ml-auto flex items-center gap-1">
        <template v-if="log?.available">
          <span class="relative">
            <Search :size="12" class="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-on-surface-muted" />
            <input
              ref="searchInput"
              v-model="query"
              type="search"
              class="w-40 rounded border border-edge bg-surface-card py-1 pl-6 pr-2 text-xs focus:border-accent focus:outline-none"
              :placeholder="t('ci.logSearch')"
              :aria-label="t('ci.logSearch')"
              spellcheck="false"
              data-testid="ci-log-search"
              @keydown.enter.prevent="step($event.shiftKey ? -1 : 1)"
              @keydown.esc.prevent="query = ''"
            />
          </span>
          <span v-if="query" class="text-[11px] tabular-nums text-on-surface-muted" data-testid="ci-log-search-count">
            {{ found.length ? t("ci.logSearchCount", { current: position + 1, total: found.length }) : t("ci.logSearchNone") }}
          </span>
          <button type="button" class="rounded p-1 text-on-surface-muted hover:bg-surface-alt disabled:opacity-40" :disabled="!found.length" :aria-label="t('ci.logSearchPrev')" :title="t('ci.logSearchPrev')" data-testid="ci-log-search-prev" @click="step(-1)">
            <ChevronUp :size="13" />
          </button>
          <button type="button" class="rounded p-1 text-on-surface-muted hover:bg-surface-alt disabled:opacity-40" :disabled="!found.length" :aria-label="t('ci.logSearchNext')" :title="t('ci.logSearchNext')" data-testid="ci-log-search-next" @click="step(1)">
            <ChevronDown :size="13" />
          </button>
        </template>
        <button type="button" class="rounded p-1 text-on-surface-muted hover:bg-surface-alt disabled:opacity-40" :disabled="loading" :aria-label="t('ci.refresh')" :title="t('ci.refresh')" data-testid="ci-log-refresh" @click="load">
          <component :is="loading ? Loader2 : RefreshCw" :size="13" :class="loading ? 'animate-spin' : ''" />
        </button>
      </span>
    </header>

    <p v-if="error" class="px-3 py-3 text-xs text-danger-text" role="alert" data-testid="ci-log-error">{{ error }}</p>
    <p v-else-if="!log" class="flex items-center gap-2 px-3 py-3 text-xs text-on-surface-muted" data-testid="ci-log-loading">
      <Loader2 :size="13" class="animate-spin" /> {{ t("common.loading") }}
    </p>

    <!-- Задание ещё идёт: сервис лог не отдаёт, показываем шаги. -->
    <div v-else-if="!log.available" class="min-h-0 flex-1 overflow-auto px-3 py-3" data-testid="ci-log-steps">
      <!-- Пропущенное задание лога не получит никогда: «ещё идёт» было бы неправдой. -->
      <p v-if="log.noLog" class="text-xs text-on-surface-muted" data-testid="ci-log-none">{{ t("ci.logNone") }}</p>
      <p v-else class="text-xs text-on-surface-muted" data-testid="ci-log-not-yet">{{ t("ci.logNotYet") }}</p>
      <ul class="mt-2 space-y-1">
        <li v-for="(stepRow, index) in log.steps" :key="index" class="flex items-center gap-1.5 text-xs text-on-surface" data-testid="ci-log-step">
          <CiStatusIcon :status="stepRow.status" :size="12" />
          <span class="break-words">{{ stepRow.name }}</span>
        </li>
      </ul>
    </div>

    <template v-else>
      <p v-if="log.truncated" class="border-b border-warning/40 bg-warning-soft px-3 py-1.5 text-xs text-warning-text" data-testid="ci-log-truncated">
        {{ t("ci.logTruncated") }}
      </p>
      <p v-if="log.unstyled" class="border-b border-edge px-3 py-1.5 text-xs text-on-surface-muted" data-testid="ci-log-unstyled">
        {{ t("ci.logUnstyled") }}
      </p>
      <p v-if="log.lines.length === 0" class="px-3 py-3 text-xs text-on-surface-muted" data-testid="ci-log-empty">{{ t("ci.logEmpty") }}</p>
      <div
        v-else
        ref="body"
        class="min-h-0 flex-1 overflow-auto py-1 font-mono text-[12px] leading-[1.45]"
        :style="{ backgroundColor: LOG_BG, color: LOG_FG }"
        tabindex="0"
        data-testid="ci-log-body"
      >
        <div
          v-for="(line, index) in log.lines"
          :key="index"
          class="flex gap-3 px-3"
          :class="index === current ? 'bg-accent/40' : foundSet.has(index) ? 'bg-accent/15' : ''"
          :data-line="index"
          :data-found="foundSet.has(index) ? (index === current ? 'current' : 'yes') : undefined"
          data-testid="ci-log-line"
        >
          <span class="w-10 shrink-0 select-none text-right opacity-40">{{ index + 1 }}</span>
          <span class="min-w-0 whitespace-pre-wrap break-all">
            <span v-for="(chunk, c) in line.chunks" :key="c" :style="chunkStyle(chunk)">{{ chunk.text }}</span>
            <!-- Обрезка строки сказана явно: молча пропавший хвост выглядел бы концом строки. -->
            <span v-if="line.cut" class="ml-2 rounded bg-warning-soft px-1 text-[11px] text-warning-text" data-testid="ci-log-cut">{{ t("ci.logCut") }}</span>
          </span>
        </div>
      </div>
    </template>
  </section>
</template>
