<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { RefreshCw, ExternalLink, ChevronRight, GitBranch, GitFork, Loader2 } from "lucide-vue-next";
import CiStatusIcon from "./CiStatusIcon.vue";
import { ciDuration, ciProblem, ciStatus, shortSha, type CiJobRow, type CiRunRow } from "../lib/ciView";
import type { CiActionKind, CiActionsState } from "../api/ci";

/**
 * Запуски CI привязанного репозитория (#180) — только вид: данные и причины
 * отказа даёт страница. Здесь ничего не запускается и не перезапускается
 * (#181 — отдельно и только с подтверждением).
 */
const props = defineProps<{
  /** «owner/name» — чей это список. */
  repo: string | null;
  runs: CiRunRow[];
  loading: boolean;
  /** Почему списка нет; `null` — всё в порядке. */
  problem: string | null;
  /** Куда перенаправляет сервер (очищенный ядром хост) — при `redirected`. */
  problemHost?: string | null;
  /** Когда можно спрашивать снова (секунды Unix) — при пределе запросов. */
  retryAt?: number | null;
  /** Когда данные получены в последний раз (секунды Unix). */
  updatedAt?: number | null;
  /** Есть ли чем открыть запуск в браузере. */
  openable?: boolean;
  /** Что можно делать со сборками (#181); `null` — только просмотр. */
  actions?: CiActionsState | null;
}>();
const emit = defineEmits<{
  refresh: [];
  /** Открыть запуск в браузере: адрес знает ядро, окно передаёт только номер. */
  open: [run: CiRunRow];
  /** Привязать репозиторий или добавить токен — куда вести, решает страница. */
  setup: [what: "link" | "token"];
  expand: [run: CiRunRow];
  /** Запустить, перезапустить или отменить: дальше — подтверждение, а не действие. */
  action: [kind: CiActionKind, run: CiRunRow | null];
  /** Открыть лог задания. */
  job: [job: CiJobRow];
}>();
const { t, locale } = useI18n();

/** Длительность идущих запусков растёт на глазах. */
const now = ref(Math.floor(Date.now() / 1000));
let ticker: ReturnType<typeof setInterval> | undefined;
onMounted(() => {
  ticker = setInterval(() => {
    now.value = Math.floor(Date.now() / 1000);
  }, 1000);
});
onBeforeUnmount(() => clearInterval(ticker));

const time = (at: number | null | undefined) =>
  at ? new Date(at * 1000).toLocaleTimeString(locale.value, { hour: "2-digit", minute: "2-digit" }) : "";
const dateTime = (at: number | null) => (at ? new Date(at * 1000).toLocaleString(locale.value) : "");

const known = computed(() => ciProblem(props.problem));
const problemText = computed(() => {
  if (!known.value) return "";
  if (known.value === "rateLimited" && props.retryAt) return t("ci.problem.rateLimitedUntil", { time: time(props.retryAt) });
  if (known.value === "redirected" && props.problemHost) return t("ci.problem.redirectedTo", { host: props.problemHost });
  return t(`ci.problem.${known.value}`);
});
/** Что человек может сделать с причиной прямо отсюда. */
const problemAction = computed<"link" | "token" | null>(() => {
  if (known.value === "noLink" || known.value === "notFound" || known.value === "renamed") return "link";
  if (known.value === "noToken" || known.value === "forbidden" || known.value === "tokenRejected") return "token";
  return null;
});

/** Кнопки действий есть, только если у токена нет явного отказа в записи. */
const canAct = computed(() => !!props.actions && props.actions.write !== "no");
const isActive = (run: CiRunRow) => ["queued", "running", "manual"].includes(ciStatus(run.status));
const ACTION =
  "rounded-r6 border border-edge bg-surface-card px-2 py-0.5 text-[11px] text-on-surface hover:bg-surface-alt disabled:opacity-40";

const opened = ref<Set<string>>(new Set());
function toggle(run: CiRunRow) {
  const next = new Set(opened.value);
  if (next.has(run.id)) next.delete(run.id);
  else {
    next.add(run.id);
    emit("expand", run);
  }
  opened.value = next;
}
</script>

<template>
  <section class="flex min-h-0 flex-col" data-testid="ci-runs">
    <header class="flex items-center gap-2 border-b border-edge px-3 py-1.5">
      <span class="text-[11px] uppercase tracking-wide text-on-surface-muted">{{ t("ci.title") }}</span>
      <span v-if="repo" class="min-w-0 truncate font-mono text-xs text-on-surface" data-testid="ci-repo">{{ repo }}</span>
      <span v-if="updatedAt && !known" class="ml-auto shrink-0 text-[11px] text-on-surface-faint" data-testid="ci-updated">
        {{ t("ci.updatedAt", { time: time(updatedAt) }) }}
      </span>
      <button
        v-if="canAct && !known"
        type="button"
        class="shrink-0"
        :class="[ACTION, updatedAt ? '' : 'ml-auto']"
        :disabled="!actions?.canStart"
        :title="actions?.canStart ? '' : t('ci.startNeedsWorkflow')"
        data-testid="ci-action-start"
        @click="emit('action', 'start', null)"
      >
        {{ t("ci.actions.start") }}
      </button>
      <button
        type="button"
        class="shrink-0 rounded p-1 text-on-surface-muted hover:bg-surface-alt disabled:opacity-40"
        :class="(updatedAt || canAct) && !known ? '' : 'ml-auto'"
        :title="t('ci.refresh')"
        :aria-label="t('ci.refresh')"
        :disabled="loading || known === 'noLink' || known === 'noToken'"
        data-testid="ci-refresh"
        @click="emit('refresh')"
      >
        <component :is="loading ? Loader2 : RefreshCw" :size="14" :class="loading ? 'animate-spin' : ''" />
      </button>
    </header>

    <!-- Токен только читает: кнопок действий нет, и сказано почему. -->
    <p
      v-if="!known && actions?.write === 'no' && actions.reason === 'readOnly'"
      class="border-b border-edge-subtle px-3 py-1.5 text-[11px] text-on-surface-muted"
      data-testid="ci-actions-readonly"
    >
      {{ t("ci.actionsReadOnly") }}
    </p>

    <div v-if="known" class="px-3 py-3 text-xs" role="status" data-testid="ci-problem" :data-problem="known">
      <p class="text-on-surface">{{ problemText }}</p>
      <button
        v-if="problemAction"
        type="button"
        class="mt-2 rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-on-surface hover:bg-surface-alt"
        data-testid="ci-setup"
        @click="emit('setup', problemAction)"
      >
        {{ problemAction === "link" ? t("ci.setupLink") : t("ci.setupToken") }}
      </button>
    </div>

    <p v-else-if="loading && runs.length === 0" class="flex items-center gap-2 px-3 py-3 text-xs text-on-surface-muted" data-testid="ci-loading">
      <Loader2 :size="13" class="animate-spin" /> {{ t("common.loading") }}
    </p>
    <p v-else-if="runs.length === 0" class="px-3 py-3 text-xs text-on-surface-muted" data-testid="ci-empty">
      {{ t("ci.empty") }}
    </p>

    <ul v-else class="min-h-0 flex-1 overflow-auto">
      <li v-for="run in runs" :key="run.id" class="border-b border-edge-subtle" data-testid="ci-run" :data-id="run.id">
        <div class="flex items-start gap-2 px-3 py-2">
          <CiStatusIcon :status="run.status" class="mt-0.5" />
          <div class="min-w-0 flex-1">
            <button
              type="button"
              class="flex w-full min-w-0 items-center gap-1 text-left text-sm text-on-surface"
              :aria-expanded="opened.has(run.id)"
              data-testid="ci-run-toggle"
              @click="toggle(run)"
            >
              <ChevronRight :size="13" class="shrink-0 text-on-surface-muted transition-transform" :class="opened.has(run.id) ? 'rotate-90' : ''" />
              <span class="truncate" data-testid="ci-run-title">{{ run.title || run.name }}</span>
            </button>
            <p class="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 pl-4 text-[11px] text-on-surface-muted">
              <span v-if="run.number != null" class="tabular-nums" data-testid="ci-run-number">#{{ run.number }}</span>
              <span v-if="run.title" class="truncate">{{ run.name }}</span>
              <span v-if="run.branch" class="inline-flex items-center gap-0.5 font-mono" data-testid="ci-run-branch">
                <GitBranch :size="11" />{{ run.branch }}
              </span>
              <!-- Код запуска пришёл из чужого репозитория: это видно до любого действия. -->
              <span v-if="run.fork" class="inline-flex items-center gap-0.5 rounded-r6 bg-warning-soft px-1 text-warning-text" data-testid="ci-run-fork">
                <GitFork :size="11" />{{ t("ci.forkBadge", { fork: run.fork }) }}
              </span>
              <span v-if="run.sha" class="font-mono" :title="run.sha" data-testid="ci-run-sha">{{ shortSha(run.sha) }}</span>
              <span v-if="run.actor">{{ run.actor }}</span>
              <span v-if="run.startedAt" :title="dateTime(run.startedAt)">{{ time(run.startedAt) }}</span>
              <span v-if="run.startedAt" class="tabular-nums" data-testid="ci-run-duration">
                {{ ciDuration(run.startedAt, run.finishedAt, now) }}
              </span>
            </p>
            <p v-if="canAct" class="mt-1.5 flex flex-wrap gap-1.5 pl-4" data-testid="ci-run-actions">
              <button v-if="isActive(run)" type="button" :class="ACTION" data-testid="ci-action-cancel" @click="emit('action', 'cancel', run)">
                {{ t("ci.actions.cancel") }}
              </button>
              <template v-else>
                <button type="button" :class="ACTION" data-testid="ci-action-rerun" @click="emit('action', 'rerun', run)">
                  {{ t("ci.actions.rerun") }}
                </button>
                <button
                  v-if="ciStatus(run.status) === 'failed'"
                  type="button"
                  :class="ACTION"
                  data-testid="ci-action-rerun-failed"
                  @click="emit('action', 'rerunFailed', run)"
                >
                  {{ t("ci.actions.rerunFailed") }}
                </button>
              </template>
            </p>
            <ul v-if="opened.has(run.id)" class="mt-1.5 space-y-0.5 pl-4" data-testid="ci-jobs">
              <li v-if="!run.jobs" class="text-[11px] text-on-surface-muted">{{ t("common.loading") }}</li>
              <li v-else-if="run.jobs.length === 0" class="text-[11px] text-on-surface-muted">{{ t("ci.noJobs") }}</li>
              <li v-for="job in run.jobs ?? []" :key="job.id" data-testid="ci-job">
                <button
                  type="button"
                  class="flex w-full items-center gap-1.5 rounded px-1 py-0.5 text-left text-xs text-on-surface hover:bg-surface-alt"
                  :title="t('ci.logOpen')"
                  data-testid="ci-job-open"
                  @click="emit('job', job)"
                >
                  <CiStatusIcon :status="job.status" :size="12" />
                  <span class="truncate">{{ job.name }}</span>
                </button>
              </li>
            </ul>
          </div>
          <button
            v-if="run.url && openable"
            type="button"
            class="shrink-0 rounded p-1 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
            :title="t('ci.openInBrowser')"
            :aria-label="t('ci.openInBrowser')"
            data-testid="ci-run-open"
            @click="emit('open', run)"
          >
            <ExternalLink :size="13" />
          </button>
        </div>
      </li>
    </ul>
  </section>
</template>
