<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { ArrowLeft, Lightbulb, Pause, Play } from "lucide-vue-next";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import { useHostsStore } from "../stores/hosts";
import {
  QUEUE_EVENT,
  agentQueueApi,
  type QueueAdvice,
  type QueueRunning,
  type QueueSettings,
  type QueueSnapshot,
  type QueueWaiting,
} from "../api/agentQueue";
import { errorText } from "../lib/errors";
import { formatBytes } from "../lib/files";

/**
 * Очередь задач агента у сервера (#318). Управляет ею только человек и только
 * отсюда: включить, срок, пороги, «Запустить сейчас», «Отменить», «Пауза».
 * Замысел задачи — слова агента: показан цитатой и только текстом. Окно
 * передаёт ядру номер сервера и номер задачи, больше ничего.
 */
const props = defineProps<{ id: string }>();
const { t, locale } = useI18n();
const router = useRouter();
const hosts = useHostsStore();

const hostId = computed(() => Number(props.id));
const host = computed(() => hosts.hosts.find((h) => h.id === hostId.value) ?? null);

const snapshot = ref<QueueSnapshot | null>(null);
/** Когда снимок получен: от него считается, сколько осталось до снятия. */
const receivedAt = ref(Date.now());
const now = ref(Date.now());
const error = ref<string | null>(null);
const busy = ref(false);

// --- настройки ---
const DEFAULTS: QueueSettings = { enabled: false, ttlSecs: 1800, loadPct: 80, ramFreePct: 10 };
const saved = ref<QueueSettings>({ ...DEFAULTS });
const enabled = ref(false);
const ttlMinutes = ref(30);
const loadPct = ref(80);
const ramFreePct = ref(10);
const justSaved = ref(false);

function fill(settings: QueueSettings) {
  saved.value = settings;
  enabled.value = settings.enabled;
  ttlMinutes.value = Math.round(settings.ttlSecs / 60);
  loadPct.value = settings.loadPct;
  ramFreePct.value = settings.ramFreePct;
}
const clamp = (value: unknown, min: number, max: number, fallback: number) => {
  const n = Number(value);
  return Number.isFinite(n) ? Math.max(min, Math.min(max, Math.round(n))) : fallback;
};
const dirty = computed(
  () =>
    enabled.value !== saved.value.enabled ||
    ttlMinutes.value * 60 !== saved.value.ttlSecs ||
    loadPct.value !== saved.value.loadPct ||
    ramFreePct.value !== saved.value.ramFreePct,
);

function take(fresh: QueueSnapshot) {
  snapshot.value = fresh;
  receivedAt.value = Date.now();
}

async function load() {
  error.value = null;
  snapshot.value = null;
  advice.value = undefined;
  const id = hostId.value;
  try {
    const state = await agentQueueApi.get(id);
    if (id !== hostId.value) return;
    take(state);
    fill(state.settings);
  } catch (e) {
    error.value = errorText(e);
  }
}

/** Одно действие за раз; ошибку показываем, состояние придёт событием. */
async function act(run: () => Promise<unknown>) {
  if (busy.value) return;
  busy.value = true;
  error.value = null;
  try {
    await run();
  } catch (e) {
    error.value = errorText(e);
  }
  busy.value = false;
}

async function save() {
  justSaved.value = false;
  ttlMinutes.value = clamp(ttlMinutes.value, 5, 120, 30);
  loadPct.value = clamp(loadPct.value, 10, 1000, 80);
  ramFreePct.value = clamp(ramFreePct.value, 1, 90, 10);
  await act(async () => {
    // Ядро отвечает тем, что действительно сохранило.
    fill(
      await agentQueueApi.set(hostId.value, {
        enabled: enabled.value,
        ttlSecs: ttlMinutes.value * 60,
        loadPct: loadPct.value,
        ramFreePct: ramFreePct.value,
      }),
    );
    justSaved.value = true;
  });
}

const togglePause = () => act(() => agentQueueApi.pause(hostId.value, !snapshot.value?.paused));
const runNow = (job: QueueWaiting) => act(() => agentQueueApi.runNow(hostId.value, job.jobId));

// --- отмена: с подтверждением, идущую задачу отмена прерывает на середине ---
const cancelling = ref<{ jobId: string; running: boolean } | null>(null);
async function cancelConfirmed() {
  const job = cancelling.value;
  if (!job) return;
  await act(() => agentQueueApi.cancel(hostId.value, job.jobId));
}

// --- совет: проба нагрузки открывает подключение, поэтому только по кнопке ---
/** `undefined` — не спрашивали, `null` — узнать не удалось. */
const advice = ref<QueueAdvice | null | undefined>(undefined);
const advising = ref(false);
async function askAdvice() {
  if (advising.value) return;
  advising.value = true;
  error.value = null;
  try {
    advice.value = await agentQueueApi.advice(hostId.value);
  } catch (e) {
    error.value = errorText(e);
  }
  advising.value = false;
}

let unlisten: UnlistenFn | null = null;
let ticker: ReturnType<typeof setInterval> | null = null;
onMounted(async () => {
  if (hosts.hosts.length === 0) void hosts.fetchAll();
  ticker = setInterval(() => (now.value = Date.now()), 1000);
  unlisten = await listen<QueueSnapshot>(QUEUE_EVENT, (event) => {
    if (event.payload.hostId === hostId.value) take(event.payload);
  });
});
onBeforeUnmount(() => {
  if (ticker) clearInterval(ticker);
  unlisten?.();
});
watch(hostId, load, { immediate: true });

function duration(totalSecs: number): string {
  const secs = Math.max(0, Math.floor(totalSecs));
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return m > 0 ? t("agentQueue.durMin", { m, s }) : t("agentQueue.durSec", { s });
}
/** Что идёт сейчас: тяжёлая, короткая или обе. */
const runningJobs = computed(() => {
  const jobs: { job: QueueRunning; light: boolean }[] = [];
  if (snapshot.value?.running) jobs.push({ job: snapshot.value.running, light: false });
  if (snapshot.value?.runningLight) jobs.push({ job: snapshot.value.runningLight, light: true });
  return jobs;
});
/** Отмена останавливает одну задачу; идущая рядом доработает — говорим, пока она есть. */
const cancelText = computed(() => {
  if (!cancelling.value?.running) return t("agentQueue.cancelWaitingText");
  const text = t("agentQueue.cancelRunningText");
  return runningJobs.value.length > 1 ? `${text} ${t("agentQueue.cancelRunningOther")}` : text;
});
const runningFor = (job: QueueRunning) => duration((now.value - job.startedAt) / 1000);
const expiresIn = (job: QueueWaiting) => duration(job.expiresInSecs - (now.value - receivedAt.value) / 1000);
const clock = (ms: number) => new Date(ms).toLocaleTimeString(locale.value, { hour: "2-digit", minute: "2-digit" });
const REASONS = ["busy", "paused", "load", "order", "own", "light"];
function reasonText(job: QueueWaiting): string {
  if (!REASONS.includes(job.reason)) return t("agentQueue.reason.other");
  // Сервер занят не задачей агента, а действием человека (проверка сервера).
  // Что именно идёт, говорит ядро; незнакомое или не названное — общей строкой, без догадок.
  if (job.reason === "busy" && snapshot.value?.busyByHuman) {
    const kind = snapshot.value.humanKind;
    if (kind === "protect") return t("agentQueue.reason.busyHuman");
    if (kind === "audit") return t("agentQueue.reason.busyHumanAudit");
    return t("agentQueue.reason.busyHumanOther");
  }
  // Есть проба — называем измеренное рядом с порогом, а не один порог.
  if (job.reason === "load" && job.load) {
    return t("agentQueue.reason.loadNow", {
      load: Math.round(job.load.loadPct),
      pct: saved.value.loadPct,
      ram: Math.round(job.load.ramFreePct),
      free: saved.value.ramFreePct,
    });
  }
  return t(`agentQueue.reason.${job.reason}`, { pct: saved.value.loadPct, free: saved.value.ramFreePct });
}
const adviceLoad = computed(() => {
  const load = advice.value?.load;
  if (!load) return "";
  return t("agentQueue.adviceLoad", {
    load: load.load1.toFixed(2),
    cores: load.cores,
    free: formatBytes(load.memAvailableKb * 1024),
    total: formatBytes(load.memTotalKb * 1024),
  });
});

const CARD = "rounded-r8 border border-edge bg-surface-card p-3";
const BTN = "inline-flex items-center gap-1.5 rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-40";
const BTN_DANGER = "inline-flex items-center gap-1.5 rounded-r6 border border-danger/40 px-2.5 py-1 text-xs text-danger-text hover:bg-danger-soft disabled:opacity-40";
const TAG = "rounded-full border border-edge px-1.5 text-[10px] text-on-surface-muted";
const INPUT = "w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent";
const QUOTE = "mt-1 border-l-2 border-edge pl-2 text-sm text-on-surface break-words [unicode-bidi:isolate]";
</script>

<template>
  <div class="p-6 max-w-3xl" data-testid="queue-page">
    <div class="mb-4 flex items-center gap-3">
      <button
        type="button"
        class="inline-flex h-8 w-8 items-center justify-center rounded hover:bg-surface-alt text-on-surface-muted"
        :title="t('agentQueue.back')"
        :aria-label="t('agentQueue.back')"
        data-testid="queue-back"
        @click="router.push('/hosts')"
      >
        <ArrowLeft :size="18" />
      </button>
      <div class="min-w-0">
        <h2 class="text-lg font-semibold">{{ t("agentQueue.title") }}</h2>
        <p v-if="host" class="truncate text-sm text-on-surface-muted" data-testid="queue-host">
          {{ host.name }} · <span class="font-mono text-xs">{{ host.username }}@{{ host.hostname }}</span>
        </p>
      </div>
    </div>

    <p v-if="!host && !hosts.loading" class="text-sm text-on-surface-muted" data-testid="queue-host-missing">
      {{ t("agentQueue.hostMissing") }}
    </p>

    <template v-else-if="host">
      <p class="mb-3 text-xs text-on-surface-muted">{{ t("agentQueue.intro") }}</p>
      <p v-if="error" class="mb-3 text-sm text-danger-text" role="alert" data-testid="queue-error">{{ error }}</p>

      <template v-if="snapshot">
        <!-- Состояние и пауза -->
        <div class="mb-3 flex flex-wrap items-center gap-2">
          <p v-if="!saved.enabled" class="text-xs text-on-surface-muted" data-testid="queue-disabled">{{ t("agentQueue.disabled") }}</p>
          <p v-if="snapshot.paused" class="rounded-r6 bg-warning-soft px-2 py-1 text-xs text-warning-text" role="status" data-testid="queue-paused">
            {{ t("agentQueue.paused") }}
          </p>
          <button type="button" class="ml-auto" :class="BTN" :disabled="busy" :aria-pressed="snapshot.paused" data-testid="queue-pause" @click="togglePause">
            <component :is="snapshot.paused ? Play : Pause" :size="12" />
            {{ snapshot.paused ? t("agentQueue.resume") : t("agentQueue.pause") }}
          </button>
        </div>

        <!-- Что идёт -->
        <section :class="[CARD, 'mb-3']" data-testid="queue-running">
          <h3 class="text-xs font-medium text-on-surface-muted">{{ t("agentQueue.running") }}</h3>
          <p v-if="runningJobs.length === 0" class="mt-1 text-sm text-on-surface-faint" data-testid="queue-running-none">{{ t("agentQueue.runningNone") }}</p>
          <!-- Их может быть две: короткая идёт рядом с тяжёлой другой сессии агента. -->
          <div
            v-for="({ job, light }, i) in runningJobs"
            :key="job.jobId"
            :data-testid="light ? 'queue-running-light' : 'queue-running-job'"
            :class="i > 0 ? 'mt-3 border-t border-edge-subtle pt-3' : ''"
          >
            <p class="mt-1 flex items-baseline gap-2 text-[11px] text-on-surface-muted">
              {{ t("agentQueue.intentLabel") }}
              <span v-if="light" :class="TAG" data-testid="queue-light">{{ t("agentQueue.light") }}</span>
            </p>
            <blockquote :class="QUOTE" dir="auto" data-testid="queue-intent">{{ job.intent }}</blockquote>
            <p class="mt-1.5 flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-on-surface-muted">
              <span data-testid="queue-running-step">
                {{
                  job.step > 0
                    ? t("agentQueue.stepOf", { n: job.step, m: job.steps })
                    : t("agentQueue.stepNotStarted", { m: job.steps })
                }}
              </span>
              <span data-testid="queue-running-time">{{ t("agentQueue.runningFor", { time: runningFor(job) }) }}</span>
              <span>{{ t("agentQueue.client", { client: job.client }) }}</span>
            </p>
            <p class="mt-2">
              <button
                type="button"
                :class="BTN_DANGER"
                :disabled="busy"
                data-testid="queue-cancel"
                @click="cancelling = { jobId: job.jobId, running: true }"
              >
                {{ t("agentQueue.cancel") }}
              </button>
            </p>
          </div>
        </section>

        <!-- Что ждёт -->
        <section :class="[CARD, 'mb-5']" data-testid="queue-waiting">
          <h3 class="flex items-baseline gap-2 text-xs font-medium text-on-surface-muted">
            {{ t("agentQueue.waiting") }}
            <span class="ml-auto font-normal text-on-surface-faint" data-testid="queue-free">{{ t("agentQueue.freeSlots", { n: snapshot.freeSlots }) }}</span>
          </h3>
          <p v-if="snapshot.waiting.length === 0" class="mt-1 text-sm text-on-surface-faint" data-testid="queue-waiting-none">{{ t("agentQueue.waitingNone") }}</p>
          <!-- Не нумерованный: короткая может начаться раньше стоящей выше тяжёлой. -->
          <ul v-else class="mt-1 divide-y divide-edge-subtle">
            <li v-for="job in snapshot.waiting" :key="job.jobId" class="py-2" data-testid="queue-job">
              <p class="flex items-baseline gap-2 text-[11px] text-on-surface-muted">
                {{ t("agentQueue.intentLabel") }}
                <span v-if="job.light" :class="TAG" data-testid="queue-light">{{ t("agentQueue.light") }}</span>
              </p>
              <blockquote :class="QUOTE" dir="auto" data-testid="queue-intent">{{ job.intent }}</blockquote>
              <p class="mt-1.5 flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-on-surface-muted">
                <span>{{ t("agentQueue.steps", { n: job.steps }) }}</span>
                <span>{{ t("agentQueue.approvedAt", { time: clock(job.approvedAt) }) }}</span>
                <span data-testid="queue-expires">{{ t("agentQueue.expiresIn", { time: expiresIn(job) }) }}</span>
                <span>{{ t("agentQueue.client", { client: job.client }) }}</span>
              </p>
              <p class="mt-1 text-xs text-on-surface" data-testid="queue-reason" :data-reason="job.reason">{{ reasonText(job) }}</p>
              <p class="mt-2 flex flex-wrap gap-2">
                <button type="button" :class="BTN" :disabled="busy" data-testid="queue-run-now" @click="runNow(job)">
                  <Play :size="12" /> {{ t("agentQueue.runNow") }}
                </button>
                <button type="button" :class="BTN_DANGER" :disabled="busy" data-testid="queue-cancel" @click="cancelling = { jobId: job.jobId, running: false }">
                  {{ t("agentQueue.cancel") }}
                </button>
              </p>
            </li>
          </ul>
        </section>

        <!-- Настройки очереди этого сервера -->
        <!-- novalidate: границы зажимает `save`; встроенная проверка браузера молча
             не давала сохранить число вне границ и ничего не объясняла. -->
        <form :class="CARD" novalidate data-testid="queue-settings" @submit.prevent="save">
          <h3 class="text-sm font-medium text-on-surface">{{ t("agentQueue.settings") }}</h3>
          <label class="mt-3 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
            <input v-model="enabled" type="checkbox" class="accent-accent mt-0.5" data-testid="queue-enabled" />
            <span>{{ t("agentQueue.enabled") }}</span>
          </label>
          <p class="mt-1 text-xs text-on-surface-muted">{{ t("agentQueue.enabledHint") }}</p>

          <div class="mt-3 grid grid-cols-1 gap-4 sm:grid-cols-3">
            <div>
              <label class="block text-xs text-on-surface-muted mb-1" for="queue-ttl">{{ t("agentQueue.ttl") }}</label>
              <input id="queue-ttl" v-model.number="ttlMinutes" type="number" min="5" max="120" :class="INPUT" data-testid="queue-ttl" />
              <p class="mt-1 text-xs text-on-surface-muted">{{ t("agentQueue.ttlHint") }}</p>
            </div>
            <div>
              <label class="block text-xs text-on-surface-muted mb-1" for="queue-load">{{ t("agentQueue.loadPct") }}</label>
              <input id="queue-load" v-model.number="loadPct" type="number" min="10" max="1000" :class="INPUT" data-testid="queue-load" />
              <p class="mt-1 text-xs text-on-surface-muted">{{ t("agentQueue.loadPctHint") }}</p>
            </div>
            <div>
              <label class="block text-xs text-on-surface-muted mb-1" for="queue-ram">{{ t("agentQueue.ramFreePct") }}</label>
              <input id="queue-ram" v-model.number="ramFreePct" type="number" min="1" max="90" :class="INPUT" data-testid="queue-ram" />
              <p class="mt-1 text-xs text-on-surface-muted">{{ t("agentQueue.ramFreePctHint") }}</p>
            </div>
          </div>

          <p class="mt-3 flex flex-wrap items-center gap-3">
            <button
              type="submit"
              class="rounded bg-accent px-3 py-1.5 text-sm text-on-accent hover:bg-accent-hover disabled:opacity-40"
              :disabled="busy || !dirty"
              data-testid="queue-save"
            >
              {{ t("form.save") }}
            </button>
            <span v-if="justSaved && !dirty" class="text-xs text-success-text" role="status" data-testid="queue-saved">{{ t("agentQueue.saved") }}</span>
          </p>

          <!-- Совет: только подсказывает, сам ничего не включает. -->
          <div class="mt-4 border-t border-edge-subtle pt-3" data-testid="queue-advice">
            <p class="text-xs text-on-surface-muted">{{ t("agentQueue.adviceHint") }}</p>
            <p class="mt-2">
              <button type="button" :class="BTN" :disabled="advising" data-testid="queue-advice-check" @click="askAdvice">
                {{ t("agentQueue.adviceCheck") }}
              </button>
            </p>
            <p v-if="advice === null" class="mt-2 text-xs text-on-surface-muted" data-testid="queue-advice-failed">{{ t("agentQueue.adviceFailed") }}</p>
            <template v-else-if="advice">
              <p class="mt-2 text-xs tabular-nums text-on-surface" data-testid="queue-advice-load">{{ adviceLoad }}</p>
              <p
                v-if="advice.recommended"
                class="mt-1 flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
                data-testid="queue-advice-recommended"
              >
                <Lightbulb :size="13" class="mt-0.5 shrink-0" />
                <span>
                  {{ advice.pressure === "memory" ? t("agentQueue.adviceMemory") : advice.pressure === "cpu" ? t("agentQueue.adviceCpu") : t("agentQueue.adviceWeak") }}
                  {{ saved.enabled ? t("agentQueue.adviceAlreadyOn") : t("agentQueue.adviceTurnOn") }}
                </span>
              </p>
              <p v-else class="mt-1 text-xs text-on-surface-muted" data-testid="queue-advice-ok">{{ t("agentQueue.adviceOk") }}</p>
            </template>
          </div>
        </form>
      </template>
    </template>

    <ConfirmDialog
      :open="cancelling !== null"
      :title="t('agentQueue.cancelTitle')"
      :description="cancelText"
      :confirm-label="t('agentQueue.cancelDo')"
      :cancel-label="t('agentQueue.cancelKeep')"
      variant="danger"
      @update:open="(open: boolean) => !open && (cancelling = null)"
      @confirm="cancelConfirmed"
    />
  </div>
</template>
