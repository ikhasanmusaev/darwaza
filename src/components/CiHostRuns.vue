<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import CiRunList from "./CiRunList.vue";
import CiJobLogView from "./CiJobLogView.vue";
import CiActionDialog from "./CiActionDialog.vue";
import { useCiStore } from "../stores/ci";
import type { CiActionKind, CiActionsState, CiConfirmation, CiJob, CiLink } from "../api/ci";
import type { CiJobRow, CiRunRow } from "../lib/ciView";

/**
 * Запуски репозиториев одного сервера (#180): один и тот же список на странице
 * CI и в панели у терминала. Ядро опрашивает сервис, только пока этот блок на
 * экране и смотрит на связь; ушли — опрос снят.
 */
const props = defineProps<{ hostId: number }>();
/** Какая связь выбрана; `null` — первая из привязанных. */
const selectedId = defineModel<number | null>("selectedId", { default: null });
const emit = defineEmits<{ setup: [what: "link" | "token"]; log: [open: boolean] }>();
const { t } = useI18n();
const ci = useCiStore();

const links = computed(() => ci.linksOf(props.hostId));
const selected = computed<CiLink | null>(() => links.value.find((l) => l.id === selectedId.value) ?? links.value[0] ?? null);
const state = computed(() => (selected.value ? ci.forLink(selected.value.id) : null));

/** Задания раскрытых запусков: ключ — «связь:запуск». */
const jobs = reactive<Record<string, CiJob[]>>({});
const runs = computed<CiRunRow[]>(() =>
  (state.value?.runs ?? []).map((run) => ({ ...run, jobs: jobs[`${selected.value?.id}:${run.id}`] })),
);
async function expand(run: CiRunRow) {
  const link = selected.value;
  if (!link) return;
  const list = await ci.jobs(link.id, run.id);
  // Не получили — показываем «заданий нет», а не вечную загрузку.
  jobs[`${link.id}:${run.id}`] = list ?? [];
}

// --- действия над сборками (#181) ---
/** Что разрешено у выбранной связи; `null` — не знаем, значит только просмотр. */
const actions = ref<CiActionsState | null>(null);
async function loadActions() {
  const link = selected.value;
  actions.value = null;
  if (!link || link.tokenId === null) return;
  const fresh = await ci.actionsState(link.id);
  // Пока спрашивали, могли выбрать другой репозиторий.
  if (selected.value?.id === link.id) actions.value = fresh;
}
// «Запустить» зависит от ветки и workflow привязки: их правка тоже повод спросить заново.
watch(
  () => [selected.value?.id ?? null, selected.value?.tokenId ?? null, selected.value?.branch ?? null, selected.value?.workflow ?? null],
  loadActions,
  { immediate: true },
);

const confirmation = ref<CiConfirmation | null>(null);
/** К какой связи относится открытое подтверждение. */
let confirmLink: number | null = null;
const acting = ref(false);
const actionError = ref<string | null>(null);

/** Шаг 1: ядро собирает, что именно будет сделано. Само действие — только после «да». */
async function prepare(kind: CiActionKind, run: CiRunRow | null) {
  const link = selected.value;
  if (!link || acting.value) return;
  actionError.value = null;
  acting.value = true;
  const prepared = await ci.prepareAction(link.id, kind, run?.id);
  acting.value = false;
  if (!prepared) {
    actionError.value = ci.error;
    return;
  }
  confirmLink = link.id;
  confirmation.value = prepared;
}
async function confirm() {
  const pending = confirmation.value;
  if (!pending || confirmLink === null) return;
  confirmation.value = null;
  acting.value = true;
  const ok = await ci.confirmAction(confirmLink, pending.actionId);
  acting.value = false;
  if (!ok) actionError.value = ci.error;
  // Право записи у тонкого токена выясняется по первому ответу сервиса.
  void loadActions();
}
function dismiss() {
  const pending = confirmation.value;
  if (!pending) return;
  confirmation.value = null;
  void ci.dismissAction(pending.actionId);
}

/** Задание, чей лог открыт вместо списка. */
const logJob = ref<CiJobRow | null>(null);
function openLog(job: CiJobRow) {
  logJob.value = job;
  emit("log", true);
}
function closeLog() {
  logJob.value = null;
  emit("log", false);
}
// Сменили репозиторий — лог прежнего к нему не относится.
watch(() => selected.value?.id ?? null, () => logJob.value && closeLog());

let watched: number | null = null;
function watchLink(id: number | null) {
  if (watched === id) return;
  if (watched !== null) void ci.watch(watched, false);
  watched = id;
  if (id !== null) {
    void ci.refresh(id);
    void ci.watch(id, true);
  }
}
watch(() => selected.value?.id ?? null, watchLink);
onMounted(() => watchLink(selected.value?.id ?? null));
onBeforeUnmount(() => watchLink(null));
</script>

<template>
  <div class="flex min-h-0 flex-col">
    <!-- Несколько репозиториев у сервера: выбор, чьи запуски смотреть. -->
    <label v-if="links.length > 1 && !logJob" class="flex items-center gap-2 border-b border-edge px-3 py-1.5 text-xs text-on-surface-muted">
      {{ t("ci.linkRepo") }}
      <select
        class="min-w-0 flex-1 rounded border border-edge bg-surface-card px-2 py-1 font-mono text-xs text-on-surface"
        :value="selected?.id"
        data-testid="ci-repo-select"
        @change="selectedId = Number(($event.target as HTMLSelectElement).value)"
      >
        <option v-for="link in links" :key="link.id" :value="link.id">{{ link.repo }}</option>
      </select>
    </label>
    <p v-if="actionError && !logJob" class="border-b border-edge px-3 py-1.5 text-xs text-danger-text" role="alert" data-testid="ci-action-error">
      {{ actionError }}
    </p>
    <CiRunList
      v-show="!logJob"
      :repo="selected?.repo ?? null"
      :runs="runs"
      :loading="state?.loading ?? false"
      :problem="selected ? (state?.problem ?? null) : 'noLink'"
      :problem-host="state?.problemHost ?? null"
      :retry-at="state?.retryAt ?? null"
      :updated-at="state?.fetchedAt || null"
      openable
      @refresh="selected && ci.refresh(selected.id)"
      @open="(run: CiRunRow) => selected && ci.openRun(selected.id, run.id)"
      @expand="expand"
      :actions="actions"
      @action="prepare"
      @job="openLog"
      @setup="(what: 'link' | 'token') => emit('setup', what)"
    />
    <!-- Лог задания занимает место списка; список не размонтируется — раскрытые запуски остаются. -->
    <CiJobLogView
      v-if="logJob && selected"
      :key="`${selected.id}:${logJob.id}`"
      :link-id="selected.id"
      :job-id="logJob.id"
      :job-name="logJob.name"
      @back="closeLog"
    />
    <CiActionDialog :confirmation="confirmation" :busy="acting" @confirm="confirm" @dismiss="dismiss" />
  </div>
</template>
