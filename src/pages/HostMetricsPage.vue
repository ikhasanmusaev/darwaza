<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { ArrowDown, ArrowLeft, ArrowUp, Trash2 } from "lucide-vue-next";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import MetricChart from "../components/MetricChart.vue";
import { useHostsStore } from "../stores/hosts";
import { useMetricsStore } from "../stores/metrics";
import type { MetricHistPoint, MetricProcs } from "../api/metrics";
import {
  RANGES,
  fmtKb,
  fmtNum,
  fmtPct,
  share,
  uptimeParts,
  type ChartPoint,
  type MetricPick,
  type MetricRow,
  type RangeKey,
} from "../lib/metricsView";
import { formatBytes } from "../lib/files";

/**
 * Графики сервера (#320). Проба идёт, только пока открыт этот экран: открыли —
 * ядро начало опрос, ушли — остановило. Поэтому в истории бывают разрывы, и
 * они показаны разрывами. Имена процессов, дисков и интерфейсов — текст
 * сервера: выводятся только текстом.
 */
const props = defineProps<{ id: string }>();
const { t, te, locale } = useI18n();
const router = useRouter();
const hosts = useHostsStore();
const metrics = useMetricsStore();

const hostId = computed(() => Number(props.id));
const host = computed(() => hosts.hosts.find((h) => h.id === hostId.value) ?? null);
const state = computed(() => metrics.forHost(hostId.value));
const last = computed(() => state.value.last);
const point = computed(() => last.value?.point ?? state.value.points[state.value.points.length - 1] ?? null);

// --- окно времени ---
const range = ref<RangeKey>("30m");
const rangeSecs = computed(() => RANGES.find((r) => r.key === range.value)!.secs);
const history = ref<MetricHistPoint[]>([]);
const now = ref(Math.floor(Date.now() / 1000));
let ticker: ReturnType<typeof setInterval> | null = null;
let tick = 0;

async function loadHistory() {
  if (range.value === "30m") return;
  const id = hostId.value;
  const key = range.value;
  const rows = await metrics.history(id, rangeSecs.value);
  // Пока ждали, могли сменить окно или сервер.
  if (id === hostId.value && key === range.value) history.value = rows;
}
watch(range, () => {
  history.value = [];
  void loadHistory();
});

watch(
  hostId,
  (id, old) => {
    if (old !== undefined && old !== id) void metrics.close(old);
    history.value = [];
    if (Number.isFinite(id)) {
      void metrics.open(id);
      void loadHistory();
    }
  },
  { immediate: true },
);
onMounted(() => {
  if (hosts.hosts.length === 0) void hosts.fetchAll();
  ticker = setInterval(() => {
    now.value = Math.floor(Date.now() / 1000);
    // История минутная: перечитываем раз в минуту.
    if (++tick % 12 === 0) void loadHistory();
  }, 5000);
});
onBeforeUnmount(() => {
  if (ticker) clearInterval(ticker);
  void metrics.close(hostId.value);
});

const rows = computed<MetricRow[]>(() => {
  if (range.value === "30m") {
    return state.value.points.map((p) => ({
      ts: p.ts,
      cpu: p.cpuPct,
      mem: share(p.memUsedKb, p.memTotalKb),
      load1: p.load ? p.load[0] : null,
      disk: p.diskRootPct,
      rx: p.netRxBps,
      tx: p.netTxBps,
    }));
  }
  return history.value.map((p) => ({
    ts: p.ts,
    cpu: p.cpuPct,
    mem: share(p.memUsedKb, p.memTotalKb),
    load1: p.load1,
    disk: p.diskRootPct,
    rx: p.netRxBps,
    tx: p.netTxBps,
  }));
});
/** Правый край окна — «сейчас», но не раньше последней точки (часы сервера могут спешить). */
const to = computed(() => Math.max(now.value, rows.value.length ? rows.value[rows.value.length - 1].ts : 0));
const from = computed(() => to.value - rangeSecs.value);
const series = (pick: MetricPick): ChartPoint[] => rows.value.map((r) => ({ ts: r.ts, v: pick(r) }));

const fmtBps = (v: number) => t("metrics.perSec", { value: formatBytes(Math.round(v)) });
const charts = computed(() => [
  { metric: "cpu", label: t("metrics.cpu"), points: series((r) => r.cpu), max: 100, format: fmtPct },
  { metric: "mem", label: t("metrics.memory"), points: series((r) => r.mem), max: 100, format: fmtPct },
  { metric: "load", label: t("metrics.loadChart"), points: series((r) => r.load1), max: undefined, format: fmtNum },
  { metric: "disk", label: t("metrics.disk"), points: series((r) => r.disk), max: 100, format: fmtPct },
  { metric: "rx", label: t("metrics.netDown"), points: series((r) => r.rx), max: undefined, format: fmtBps },
  { metric: "tx", label: t("metrics.netUp"), points: series((r) => r.tx), max: undefined, format: fmtBps },
]);

// --- плитки «сейчас» ---
const DASH = "—";
const uptime = computed(() => {
  const secs = point.value?.uptimeSecs;
  if (secs === null || secs === undefined) return DASH;
  const parts = uptimeParts(secs);
  if (parts.d > 0) return t("metrics.upDays", parts);
  if (parts.h > 0) return t("metrics.upHours", parts);
  return t("metrics.upMinutes", parts);
});
const tiles = computed(() => {
  const p = point.value;
  if (!p) return [];
  const mem = share(p.memUsedKb, p.memTotalKb);
  const swap = share(p.swapUsedKb, p.swapTotalKb);
  return [
    { key: "cpu", label: t("metrics.cpu"), value: p.cpuPct === null ? DASH : fmtPct(p.cpuPct), note: p.cores ? t("metrics.cores", { n: p.cores }) : "" },
    {
      key: "mem",
      label: t("metrics.memory"),
      value: mem === null ? DASH : fmtPct(mem),
      note: t("metrics.of", { used: fmtKb(p.memUsedKb), total: fmtKb(p.memTotalKb) }),
    },
    {
      key: "swap",
      label: t("metrics.swap"),
      value: swap === null ? t("metrics.swapNone") : fmtPct(swap),
      note: swap === null ? "" : t("metrics.of", { used: fmtKb(p.swapUsedKb), total: fmtKb(p.swapTotalKb) }),
    },
    { key: "disk", label: t("metrics.disk"), value: p.diskRootPct === null ? DASH : fmtPct(p.diskRootPct), note: "" },
    { key: "load", label: t("metrics.load"), value: p.load ? p.load.map(fmtNum).join(" · ") : DASH, note: t("metrics.loadNote") },
    { key: "uptime", label: t("metrics.uptime"), value: uptime.value, note: last.value?.os ?? "" },
  ];
});
const updated = computed(() => (point.value ? new Date(point.value.ts * 1000).toLocaleTimeString(locale.value) : ""));

/** Причина остановки: код ядра показываем только своей фразой. */
const reason = computed(() => {
  const code = state.value.reason;
  return code && code.startsWith("errors.") && te(code) ? t(code) : t("metrics.failed");
});

const procTables = computed<{ key: string; title: string; procs: MetricProcs }[]>(() =>
  last.value
    ? [
        { key: "cpu", title: t("metrics.procsCpu"), procs: last.value.procsCpu },
        { key: "mem", title: t("metrics.procsMem"), procs: last.value.procsMem },
      ]
    : [],
);

// --- стереть историю ---
const clearing = ref(false);
async function clearHistory() {
  if (await metrics.clear(hostId.value)) history.value = [];
}

const CARD = "rounded-r8 border border-edge bg-surface-card p-3";
const TH = "px-2 py-1 text-left font-normal text-on-surface-muted";
</script>

<template>
  <div class="p-6 max-w-5xl" data-testid="metrics-page">
    <div class="mb-4 flex items-center gap-3">
      <button
        type="button"
        class="inline-flex h-8 w-8 items-center justify-center rounded hover:bg-surface-alt text-on-surface-muted"
        :title="t('metrics.back')"
        :aria-label="t('metrics.back')"
        data-testid="metrics-back"
        @click="router.push('/hosts')"
      >
        <ArrowLeft :size="18" />
      </button>
      <div class="min-w-0">
        <h2 class="text-lg font-semibold">{{ t("metrics.title") }}</h2>
        <p v-if="host" class="truncate text-sm text-on-surface-muted" data-testid="metrics-host">
          {{ host.name }} · <span class="font-mono text-xs">{{ host.username }}@{{ host.hostname }}</span>
        </p>
      </div>
    </div>

    <p v-if="!host && !hosts.loading" class="text-sm text-on-surface-muted" data-testid="metrics-host-missing">
      {{ t("metrics.hostMissing") }}
    </p>

    <template v-else-if="host">
      <p class="mb-3 text-xs text-on-surface-muted" data-testid="metrics-hint">{{ t("metrics.hint") }}</p>

      <!-- Состояние опроса -->
      <p v-if="state.state === 'connecting'" class="mb-3 text-sm text-on-surface-muted" role="status" data-testid="metrics-connecting">
        {{ t("metrics.connecting") }}
      </p>
      <div
        v-else-if="state.state === 'error'"
        class="mb-3 flex flex-wrap items-center gap-3 rounded-r8 border border-danger/40 bg-danger-soft px-3 py-2 text-sm text-danger-text"
        role="alert"
        data-testid="metrics-error"
      >
        <span>{{ reason }}</span>
        <button
          type="button"
          class="rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt"
          data-testid="metrics-retry"
          @click="metrics.open(hostId)"
        >
          {{ t("metrics.retry") }}
        </button>
      </div>
      <p v-if="metrics.error" class="mb-3 text-sm text-danger-text" role="alert" data-testid="metrics-store-error">{{ metrics.error }}</p>

      <!-- Сейчас -->
      <template v-if="point">
        <p class="mb-2 text-[11px] text-on-surface-faint" data-testid="metrics-updated">{{ t("metrics.updated", { time: updated }) }}</p>
        <div class="mb-5 grid grid-cols-2 gap-2 sm:grid-cols-4" data-testid="metrics-tiles">
          <div v-for="tile in tiles" :key="tile.key" :class="CARD" data-testid="metrics-tile" :data-tile="tile.key">
            <div class="text-[11px] text-on-surface-muted">{{ tile.label }}</div>
            <div class="mt-0.5 text-lg font-semibold tabular-nums text-on-surface" data-testid="metrics-tile-value">{{ tile.value }}</div>
            <div v-if="tile.note" class="truncate text-[11px] text-on-surface-faint">{{ tile.note }}</div>
          </div>
          <div :class="[CARD, 'col-span-2']" data-testid="metrics-tile" data-tile="net">
            <div class="text-[11px] text-on-surface-muted">{{ t("metrics.net") }}</div>
            <div class="mt-0.5 flex flex-wrap gap-x-4 text-lg font-semibold tabular-nums text-on-surface">
              <span class="inline-flex items-center gap-1" :title="t('metrics.netDown')" data-testid="metrics-net-rx">
                <ArrowDown :size="15" class="text-on-surface-muted" :aria-label="t('metrics.netDown')" />
                {{ point.netRxBps === null ? DASH : fmtBps(point.netRxBps) }}
              </span>
              <span class="inline-flex items-center gap-1" :title="t('metrics.netUp')" data-testid="metrics-net-tx">
                <ArrowUp :size="15" class="text-on-surface-muted" :aria-label="t('metrics.netUp')" />
                {{ point.netTxBps === null ? DASH : fmtBps(point.netTxBps) }}
              </span>
            </div>
          </div>
        </div>
      </template>

      <!-- Графики -->
      <div class="mb-2 flex flex-wrap items-center gap-2">
        <div class="inline-flex overflow-hidden rounded-r6 border border-edge" role="group" :aria-label="t('metrics.range')">
          <button
            v-for="r in RANGES"
            :key="r.key"
            type="button"
            class="px-3 py-1 text-xs"
            :class="range === r.key ? 'bg-accent-soft text-accent-text' : 'bg-surface-card text-on-surface-muted hover:bg-surface-alt'"
            :aria-pressed="range === r.key"
            data-testid="metrics-range"
            :data-range="r.key"
            @click="range = r.key"
          >
            {{ t(`metrics.range${r.key}`) }}
          </button>
        </div>
        <button
          type="button"
          class="ml-auto inline-flex items-center gap-1.5 rounded-r6 border border-danger/40 px-2.5 py-1 text-xs text-danger-text hover:bg-danger-soft"
          data-testid="metrics-clear"
          @click="clearing = true"
        >
          <Trash2 :size="12" /> {{ t("metrics.clear") }}
        </button>
      </div>
      <div class="mb-5 grid gap-2 md:grid-cols-2" data-testid="metrics-charts">
        <MetricChart
          v-for="chart in charts"
          :key="chart.metric"
          :metric="chart.metric"
          :label="chart.label"
          :points="chart.points"
          :from="from"
          :to="to"
          :max="chart.max"
          :format="chart.format"
        />
      </div>

      <template v-if="last">
        <div class="mb-5 grid gap-2 md:grid-cols-2">
          <!-- Диски -->
          <section :class="CARD" data-testid="metrics-disks">
            <h4 class="mb-2 text-xs font-medium text-on-surface">{{ t("metrics.disks") }}</h4>
            <p v-if="last.disks.length === 0" class="text-xs text-on-surface-faint">{{ t("metrics.listEmpty") }}</p>
            <ul v-else class="space-y-2">
              <li v-for="disk in last.disks" :key="disk.mount" class="text-xs" data-testid="metrics-disk">
                <div class="flex items-baseline gap-2">
                  <span class="min-w-0 truncate font-mono text-on-surface">{{ disk.mount }}</span>
                  <span class="min-w-0 truncate font-mono text-[11px] text-on-surface-faint">{{ disk.device }}</span>
                  <span class="ml-auto shrink-0 tabular-nums text-on-surface">{{ fmtPct(disk.pct) }}</span>
                </div>
                <div class="mt-1 h-1.5 overflow-hidden rounded-full bg-surface-alt" aria-hidden="true">
                  <div class="h-full rounded-full bg-accent" :style="{ width: `${Math.max(0, Math.min(100, disk.pct))}%` }" />
                </div>
                <div class="mt-0.5 text-[11px] text-on-surface-faint">{{ t("metrics.of", { used: fmtKb(disk.usedKb), total: fmtKb(disk.totalKb) }) }}</div>
              </li>
            </ul>
          </section>

          <!-- Интерфейсы -->
          <section :class="CARD" data-testid="metrics-ifaces">
            <h4 class="mb-2 text-xs font-medium text-on-surface">{{ t("metrics.ifaces") }}</h4>
            <p v-if="last.ifaces.length === 0" class="text-xs text-on-surface-faint">{{ t("metrics.listEmpty") }}</p>
            <table v-else class="w-full text-xs">
              <thead>
                <tr>
                  <th :class="TH">{{ t("metrics.colName") }}</th>
                  <th :class="[TH, 'text-right']">{{ t("metrics.netDown") }}</th>
                  <th :class="[TH, 'text-right']">{{ t("metrics.netUp") }}</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="iface in last.ifaces" :key="iface.name" data-testid="metrics-iface">
                  <td class="max-w-0 truncate px-2 py-1 font-mono text-on-surface">{{ iface.name }}</td>
                  <td class="px-2 py-1 text-right tabular-nums">{{ iface.rxBps === null ? DASH : fmtBps(iface.rxBps) }}</td>
                  <td class="px-2 py-1 text-right tabular-nums">{{ iface.txBps === null ? DASH : fmtBps(iface.txBps) }}</td>
                </tr>
              </tbody>
            </table>
          </section>
        </div>

        <!-- Процессы: только имя, командной строки ядро не присылает. -->
        <div class="grid gap-2 md:grid-cols-2">
          <section v-for="table in procTables" :key="table.key" :class="CARD" data-testid="metrics-procs" :data-by="table.key">
            <h4 class="mb-2 text-xs font-medium text-on-surface">{{ table.title }}</h4>
            <p v-if="table.procs.state === 'noTool'" class="text-xs text-on-surface-muted" data-testid="metrics-procs-notool">
              {{ t("metrics.procsNoTool") }}
            </p>
            <p v-else-if="table.procs.list.length === 0" class="text-xs text-on-surface-faint">{{ t("metrics.listEmpty") }}</p>
            <table v-else class="w-full text-xs">
              <thead>
                <tr>
                  <th :class="TH">{{ t("metrics.colName") }}</th>
                  <th :class="[TH, 'text-right']">PID</th>
                  <th :class="[TH, 'text-right']">CPU</th>
                  <th :class="[TH, 'text-right']">{{ t("metrics.colMem") }}</th>
                  <th :class="[TH, 'text-right']">RSS</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="proc in table.procs.list" :key="proc.pid" data-testid="metrics-proc">
                  <td class="max-w-0 truncate px-2 py-1 font-mono text-on-surface" data-testid="metrics-proc-name">{{ proc.name }}</td>
                  <td class="px-2 py-1 text-right tabular-nums text-on-surface-muted">{{ proc.pid }}</td>
                  <td class="px-2 py-1 text-right tabular-nums">{{ fmtPct(proc.cpuPct) }}</td>
                  <td class="px-2 py-1 text-right tabular-nums">{{ fmtPct(proc.memPct) }}</td>
                  <td class="px-2 py-1 text-right tabular-nums text-on-surface-muted">{{ fmtKb(proc.rssKb) }}</td>
                </tr>
              </tbody>
            </table>
          </section>
        </div>
      </template>
    </template>

    <ConfirmDialog
      v-model:open="clearing"
      :title="t('metrics.clearTitle')"
      :description="t('metrics.clearText')"
      :confirm-label="t('metrics.clearDo')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @confirm="clearHistory"
    />
  </div>
</template>
