<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { FileText, FolderOpen, RefreshCw } from "lucide-vue-next";
import { logsApi, type AgentLogEntry } from "../api/logs";
import { errorText } from "../lib/errors";
import { useAgentPlansStore } from "../stores/agent_plans";
import { takeUnattendedViewRequest, unattendedViewRequest } from "../lib/unattendedView";

const { t, te } = useI18n();

const dir = ref("");
const entries = ref<AgentLogEntry[]>([]);
const error = ref<string | null>(null);

async function refresh() {
  error.value = null;
  try {
    dir.value = await logsApi.dir();
    entries.value = await logsApi.agentLog(200);
  } catch (e) {
    error.value = errorText(e);
  }
}

async function openDir() {
  error.value = null;
  try {
    await logsApi.openDir();
  } catch (e) {
    error.value = errorText(e);
  }
}

function outcomeText(outcome: string): string {
  const key = `logs.${outcome}`;
  return te(key) ? t(key) : outcome;
}

const rows = computed(() =>
  entries.value.map((e) => ({ ...e, time: new Date(e.at).toLocaleString() })),
);

/**
 * Планы, прошедшие без вопроса (под «доверием на время»).
 *
 * Показываются только по действию человека: по кнопке здесь или по счётчику в
 * углу окна. Отметка «просмотрено» сдвигается после того, как список получен
 * и показан, — ни время, ни открытый без присмотра раздел её не сдвигают.
 */
const plans = useAgentPlansStore();
const silentCount = computed(() => plans.unattended?.count ?? 0);
const silent = ref<AgentLogEntry[] | null>(null);
/**
 * У записей старого вида замысел агента лежит внутри `detail`, а в `note` —
 * эта служебная фраза ядра. У новых `note` — только замысел, слова агента.
 */
const LEGACY_NOTE = "доверие на время: окна подтверждения не было";
const silentRows = computed(() =>
  (silent.value ?? []).map((e) => ({
    ...e,
    time: new Date(e.at).toLocaleString(),
    intent: e.note && e.note !== LEGACY_NOTE ? e.note : null,
    legacy: e.note === LEGACY_NOTE,
  })),
);
/** Есть записи старого вида: о замысле внутри строки говорим общей пометкой. */
const silentHasLegacy = computed(() => silentRows.value.some((row) => row.legacy));
/** Сколько записей показываем за раз; остальное остаётся в счётчике. */
const SILENT_PAGE = 500;

async function showUnattended() {
  error.value = null;
  try {
    // Непросмотренные от отметки вперёд, старые первыми.
    const list = await logsApi.unattendedList(SILENT_PAGE);
    silent.value = list;
    // Отметка сдвигается ровно до последней показанной записи: то, что не
    // поместилось или пришло позже, остаётся непросмотренным.
    const last = list[list.length - 1];
    if (last) await plans.markUnattendedSeen(last.id);
  } catch (e) {
    error.value = errorText(e);
  }
}

watch(unattendedViewRequest, () => {
  if (takeUnattendedViewRequest()) void showUnattended();
});

onMounted(async () => {
  await refresh();
  if (takeUnattendedViewRequest()) await showUnattended();
});
</script>

<template>
  <section
    class="bg-surface-card border border-edge rounded-lg p-4 mb-4"
    data-testid="logs-section"
  >
    <div class="flex items-center gap-2 mb-1">
      <FileText :size="18" class="text-on-surface-muted" />
      <h3 class="text-sm font-medium text-on-surface">{{ t("logs.title") }}</h3>
    </div>
    <p class="text-xs text-on-surface-faint mb-3">{{ t("logs.description") }}</p>

    <div
      v-if="error"
      class="bg-danger-soft border border-danger/40 text-danger-text text-sm rounded px-3 py-2 mb-3"
    >
      {{ error }}
    </div>

    <div class="flex items-center gap-2 mb-1">
      <code
        class="flex-1 min-w-0 font-mono text-[11px] text-on-surface-faint break-all"
        data-testid="logs-dir"
      >{{ dir }}</code>
      <button
        type="button"
        class="shrink-0 inline-flex items-center gap-1.5 px-3 py-1.5 rounded border border-edge text-xs text-on-surface hover:bg-surface-alt"
        data-testid="logs-open-dir"
        @click="openDir"
      >
        <FolderOpen :size="14" />
        {{ t("logs.openDir") }}
      </button>
    </div>
    <p class="text-[11px] text-on-surface-faint mb-4">{{ t("logs.connectionsHint") }}</p>

    <!-- Без вопроса: показать — значит отметить просмотренным, поэтому только по кнопке. -->
    <div
      v-if="silentCount > 0"
      class="mb-4 flex items-center gap-3 rounded border border-warning/40 px-3 py-2"
      data-testid="logs-unattended-pending"
    >
      <p class="min-w-0 flex-1 text-xs text-on-surface">
        {{ t(silent === null ? "logs.unattendedPending" : "logs.unattendedMore", { count: silentCount }) }}
      </p>
      <button
        type="button"
        class="shrink-0 px-3 py-1.5 rounded border border-edge text-xs text-on-surface hover:bg-surface-alt"
        data-testid="logs-unattended-show"
        @click="showUnattended"
      >
        {{ t("logs.unattendedShow") }}
      </button>
    </div>
    <div v-if="silent !== null" class="mb-4 rounded border border-warning/40 px-3 py-2" data-testid="logs-unattended">
      <h4 class="text-xs font-medium text-on-surface">{{ t("logs.unattendedTitle", { count: silentRows.length }) }}</h4>
      <p class="mt-0.5 text-[11px] text-on-surface-faint">{{ t("logs.unattendedHint") }}</p>
      <!-- Замысел в записи — слова агента, не приложения; пока ядро пишет его в ту же строку, говорим об этом здесь. -->
      <p v-if="silentHasLegacy" class="mt-0.5 text-[11px] text-warning-text" data-testid="logs-unattended-agent-words">{{ t("logs.unattendedAgentWords") }}</p>
      <ul class="mt-2 max-h-80 overflow-y-auto divide-y divide-edge">
        <li v-for="row in silentRows" :key="row.id" class="py-2 text-xs" data-testid="logs-unattended-row">
          <div class="flex flex-wrap items-center gap-x-2 text-on-surface-faint">
            <span>{{ row.time }}</span>
            <span v-if="row.host" class="text-on-surface">{{ row.host }}</span>
          </div>
          <code v-if="row.detail" class="block mt-0.5 font-mono text-[11px] text-on-surface-muted break-all">{{ row.detail }}</code>
          <!-- Замысел — слова агента: отдельно от шагов и с той же подписью, что в окне плана. -->
          <p v-if="row.intent" class="mt-0.5 text-[11px] text-on-surface-muted" data-testid="logs-unattended-intent">
            <span class="text-warning-text">{{ t("agentQueue.intentLabel") }}</span>
            <span dir="auto" class="[unicode-bidi:isolate] break-words"> {{ row.intent }}</span>
          </p>
        </li>
      </ul>
    </div>

    <div class="flex items-center justify-between mb-2">
      <h4 class="text-xs font-medium text-on-surface-muted">{{ t("logs.agentTitle") }}</h4>
      <button
        type="button"
        class="inline-flex items-center gap-1 text-xs text-on-surface-muted hover:text-on-surface"
        data-testid="logs-refresh"
        @click="refresh"
      >
        <RefreshCw :size="12" />
        {{ t("logs.refresh") }}
      </button>
    </div>

    <p v-if="!rows.length" class="text-xs text-on-surface-faint" data-testid="logs-empty">
      {{ t("logs.agentEmpty") }}
    </p>
    <ul v-else class="max-h-80 overflow-y-auto divide-y divide-edge" data-testid="logs-agent-list">
      <li v-for="row in rows" :key="row.id" class="py-2 text-xs" data-testid="logs-agent-row">
        <div class="flex flex-wrap items-center gap-x-2 text-on-surface-faint">
          <span>{{ row.time }}</span>
          <span v-if="row.host" class="text-on-surface">{{ row.host }}</span>
          <span>{{ row.action }}</span>
          <span :class="row.outcome === 'ok' ? 'text-on-surface-muted' : 'text-danger-text'">
            {{ outcomeText(row.outcome) }}
          </span>
        </div>
        <code v-if="row.detail" class="block mt-0.5 font-mono text-[11px] text-on-surface-muted break-all">{{ row.detail }}</code>
      </li>
    </ul>
  </section>
</template>
