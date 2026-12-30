<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { Loader2, TriangleAlert } from "lucide-vue-next";
import { feedApi, type FeedFixKind, type FeedFixPrepared } from "../api/feed";
import { errorText } from "../lib/errors";
import { ensureFeedFixListening, feedFixOf, forgetFeedFix, trackFeedFix } from "../lib/feedFixRuns";
import { noteFixDone } from "../lib/feedView";
import LockedConfirmDialog from "./LockedConfirmDialog.vue";

/**
 * «Исправить» в ленте угроз: план, подтверждение, ход и итог для одного
 * исходного пакета. Безопасный экран:
 *
 * - показывается ровно то, что пришло в подготовке ядра, и выполнится тоже оно
 *   (хеш текста); своих команд окно не дописывает;
 * - до подтверждения сказано, что службы перезапустятся, отката нет и после
 *   начала установки её не остановить;
 * - фокус окна — на отказе, Enter не подтверждает, замок 700 мс;
 * - «исправлено» говорит только исход `updated`: версию перечитало ядро.
 *   Обрыв связи — «могла начаться, итог неизвестен», не удача и не сбой;
 * - имена пакетов, служб и версии — с сервера: только текстом, слева направо;
 * - пароль sudo живёт до одного запуска и стирается при любом закрытии окна.
 */
const props = defineProps<{
  hostId: number;
  hostName: string;
  source: string;
  checking: boolean;
  /** Когда сверяли список на экране (unix): ядро само сверяет сервер после установки. */
  checkedAt: number | null;
}>();
const emit = defineEmits<{ close: []; recheck: [] }>();
const { t, te, locale } = useI18n();

const run = computed(() => feedFixOf(props.hostId));

const preparing = ref(false);
const prepared = ref<FeedFixPrepared | null>(null);
const error = ref<string | null>(null);
const confirming = ref(false);
const starting = ref(false);
const password = ref("");
const passwordMissing = ref(false);
/** Ответ на «Узнать итог», когда самого итога ещё нет. */
const stateNote = ref<"running" | "none" | null>(null);
const asking = ref(false);

/** Панель закрыли или открыли у другого пакета: поздний ответ в неё не кладём. */
let gone = false;
const now = ref(Date.now());
let clock: ReturnType<typeof setInterval> | undefined;
onMounted(() => {
  clock = setInterval(() => (now.value = Date.now()), 1000);
  if (!run.value) void prepare("fix");
});
onBeforeUnmount(() => {
  gone = true;
  clearInterval(clock);
  password.value = "";
});

const expired = computed(() => !!prepared.value && now.value >= prepared.value.expiresAt);
const blocked = computed(() => prepared.value?.blockedBy ?? []);
const runnable = computed(() => !!prepared.value && blocked.value.length === 0 && !expired.value);
const target = computed(() => (prepared.value ? `${prepared.value.user}@${prepared.value.address}` : ""));
const lists = computed(() => prepared.value?.kind === "lists");
const dialogKey = computed(() => (confirming.value && runnable.value ? prepared.value?.preparedId : undefined));

/**
 * Коды ошибок у ядра общие с «Защитой», а тексты той говорят о мерах и о том,
 * что возвращено, а тексты проверки — о ней: здесь ни того, ни другого нет. Своё — только для таких.
 */
function fixError(e: unknown): string {
  const code = (e instanceof Error ? e.message : String(e)).replace(/^errors\./, "");
  return te(`protect.feed.fix.error.${code}`) ? t(`protect.feed.fix.error.${code}`) : errorText(e);
}

/** Пустой список — у пакетов нет работающих служб; `null` — узнать не удалось. Это разные ответы. */
const servicesLine = computed(() => {
  const services = prepared.value?.services;
  if (!services) return `${t("protect.feed.fix.services")} ${t("protect.feed.fix.servicesUnknown")}`;
  return t(services.length > 0 ? "protect.feed.fix.services" : "protect.feed.fix.servicesNone");
});

/** Незнакомый код не пропадает молча. */
const blockedText = (code: string) =>
  te(`protect.feed.fix.blocked.${code}`) ? t(`protect.feed.fix.blocked.${code}`) : t("protect.feed.fix.blocked.other", { code });

async function prepare(kind: FeedFixKind) {
  if (preparing.value) return;
  closeDialog();
  forgetFeedFix(props.hostId);
  prepared.value = null;
  error.value = null;
  stateNote.value = null;
  preparing.value = true;
  try {
    const next = kind === "lists" ? await feedApi.listsPrepare(props.hostId) : await feedApi.fixPrepare(props.hostId, props.source);
    if (!gone) prepared.value = next;
  } catch (e) {
    error.value = t("protect.feed.fix.prepareError", { error: fixError(e) });
  } finally {
    preparing.value = false;
  }
}

function closeDialog() {
  confirming.value = false;
  password.value = "";
  passwordMissing.value = false;
}

// Срок вышел при открытом окне: окно закрывается, пароль с ним.
watch(dialogKey, (key) => {
  if (key === undefined) closeDialog();
});

async function start() {
  const plan = prepared.value;
  if (!plan || starting.value) return;
  // Часы окна тикают раз в секунду: срок сверяем в сам момент запуска.
  if (blocked.value.length > 0 || Date.now() >= plan.expiresAt) {
    now.value = Date.now();
    closeDialog();
    return;
  }
  if (plan.needsSudoPassword && password.value.length === 0) {
    passwordMissing.value = true;
    return;
  }
  const sudoPassword = plan.needsSudoPassword ? password.value : null;
  closeDialog();
  starting.value = true;
  error.value = null;
  const startedAt = Date.now();
  try {
    await ensureFeedFixListening();
    const runId = await feedApi.fixRun({ preparedId: plan.preparedId, textHash: plan.textHash, sudoPassword });
    trackFeedFix({ runId, hostId: plan.hostId, kind: plan.kind, origin: props.source, closes: plan.closes, startedAt });
  } catch (e) {
    error.value = t("protect.feed.fix.startError", { error: fixError(e) });
  } finally {
    starting.value = false;
    // Подготовка одноразовая: второй раз по ней не запустить.
    prepared.value = null;
  }
}

/** Только до начала установки: дальше прерывать нельзя, и кнопки нет. */
async function stop() {
  const active = run.value;
  if (!active || active.done || active.stopping || active.phase !== "check") return;
  active.stopping = true;
  error.value = null;
  try {
    await feedApi.fixStop(active.runId);
  } catch (e) {
    active.stopping = false;
    error.value = t("protect.feed.fix.stopError", { error: fixError(e) });
  }
}

/** Чем кончилась установка, связь с которой оборвалась: спрашивает сервер, по кнопке. */
async function askState() {
  if (asking.value) return;
  asking.value = true;
  error.value = null;
  stateNote.value = null;
  const forHost = props.hostId;
  const { hostName, source } = props;
  const startedAt = Date.now();
  try {
    const state = await feedApi.fixState(forHost);
    if (state.state === "finished" && state.done) {
      // Ядро отдаёт этот итог один раз и без события: кладём его и в центр, и в
      // память окна, даже если человек уже ушёл с вкладки.
      noteFixDone(state.done, hostName, !gone);
      const before = feedFixOf(forHost);
      prepared.value = null;
      trackFeedFix({
        runId: state.done.runId,
        hostId: forHost,
        kind: state.done.kind,
        // Узнать могли и о другом пакете: итог встаёт под свой, а не под этот.
        origin: state.done.source ?? source,
        // Что закрылось, знаем только о своей установке.
        closes: before?.runId === state.done.runId ? before.closes : [],
        startedAt,
      });
      const mine = feedFixOf(forHost);
      if (mine) mine.done = state.done;
    } else if (!gone) stateNote.value = state.state === "running" ? "running" : "none";
  } catch (e) {
    if (!gone) error.value = t("protect.feed.fix.stateError", { error: fixError(e) });
  } finally {
    asking.value = false;
  }
}

function close() {
  forgetFeedFix(props.hostId);
  emit("close");
}
function recheck() {
  forgetFeedFix(props.hostId);
  emit("recheck");
}

const phaseLine = computed(() => {
  const phase = run.value?.phase;
  return phase && te(`protect.feed.fix.phase.${phase}`) ? t(`protect.feed.fix.phase.${phase}`) : null;
});

const OUTCOMES = ["updated", "listsUpdated", "unchanged", "failed", "notStarted", "connectionLost"];
const outcome = computed(() => {
  const raw = run.value?.done?.outcome;
  if (!raw) return null;
  return OUTCOMES.includes(raw) ? raw : "other";
});
const OUTCOME_CLASS: Record<string, string> = {
  updated: "text-on-surface",
  listsUpdated: "text-on-surface",
  notStarted: "text-on-surface",
  failed: "text-danger-text",
};
const outcomeClass = computed(() => OUTCOME_CLASS[outcome.value ?? ""] ?? "text-warning-text");
/** Почему не началось: отказ ядра или сам человек. */
const notStartedReason = computed(() => {
  const done = run.value?.done;
  if (done?.outcome !== "notStarted") return null;
  if (done.blockedBy) return blockedText(done.blockedBy);
  return done.errorCode ? null : t("protect.feed.fix.stopped");
});
const errorLine = computed(() => {
  const code = run.value?.done?.errorCode;
  return code ? fixError(code) : null;
});
/** Итог известен: прежний ответ на «Узнать итог» больше ни о чём. */
const settled = computed(() => outcome.value !== null && outcome.value !== "connectionLost");
/** Пакеты могли измениться: о новом входе и перезагрузке говорим только тогда. */
const touched = computed(() => outcome.value === "updated" || outcome.value === "unchanged" || outcome.value === "failed");
/** Ядро сверяет сервер сразу после установки; не вышло — список на экране прежний, и это сказано. */
const listOld = computed(() => {
  if (!touched.value || run.value?.kind !== "fix") return false;
  return props.checkedAt === null || props.checkedAt < Math.floor(run.value.startedAt / 1000);
});
const refusedAsRunning = computed(
  () => blocked.value.includes("alreadyRunning") || run.value?.done?.blockedBy === "alreadyRunning",
);
const listsOld = computed(() => blocked.value.includes("listsOld") || run.value?.done?.blockedBy === "listsOld");
const preparedTime = computed(() => (prepared.value ? new Date(prepared.value.preparedAt).toLocaleTimeString(locale.value) : ""));

const BUTTON = "rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50";
const PRE =
  "mt-1 max-h-64 overflow-auto whitespace-pre-wrap break-all rounded border border-edge-subtle bg-surface-card px-2 py-1 font-mono text-[11px] leading-relaxed text-on-surface";
</script>

<template>
  <div class="mt-2 rounded-r6 border border-edge-subtle bg-surface px-3 py-2.5 text-xs" data-testid="feed-fix-panel">
    <p v-if="preparing" class="flex items-center gap-2 text-on-surface-muted" role="status" data-testid="feed-fix-preparing">
      <Loader2 :size="13" class="animate-spin" /> {{ t("protect.feed.fix.preparing") }}
    </p>
    <p v-if="error" class="text-danger-text" role="alert" data-testid="feed-fix-error">{{ error }}</p>

    <!-- Ход -->
    <div v-if="run && !run.done" role="status" data-testid="feed-fix-running" :data-phase="run.phase">
      <p class="flex items-center gap-2 text-sm font-medium text-on-surface">
        <Loader2 :size="14" class="animate-spin text-accent-text" />
        {{ t(run.kind === "lists" ? "protect.feed.fix.runningLists" : "protect.feed.fix.running") }}
      </p>
      <p v-if="run.kind === 'fix'" class="mt-0.5 break-all font-mono text-on-surface" dir="ltr">{{ run.origin }}</p>
      <p v-if="phaseLine" class="mt-1 text-on-surface-muted" data-testid="feed-fix-phase">{{ phaseLine }}</p>
      <!-- «Стоп» есть только до начала установки: прерывать её нельзя. -->
      <button v-if="run.phase === 'check'" type="button" class="mt-2" :class="BUTTON" :disabled="run.stopping" data-testid="feed-fix-stop" @click="stop">
        {{ run.stopping ? t("protect.run.stopping") : t("protect.run.stop") }}
      </button>
      <p v-else-if="run.phase === 'install'" class="mt-1 text-warning-text" data-testid="feed-fix-no-stop">
        {{ t("protect.feed.fix.installing") }}
      </p>
      <!-- Событие об итоге может потеряться: без этой кнопки сервер остался бы «занят» до перезапуска программы. -->
      <button
        v-if="run.phase !== null && run.phase !== 'check'"
        type="button"
        class="mt-2"
        :class="BUTTON"
        :disabled="asking"
        data-testid="feed-fix-state"
        @click="askState"
      >
        {{ t("protect.feed.fix.state") }}
      </button>
    </div>

    <!-- Итог -->
    <div v-else-if="run && run.done" data-testid="feed-fix-result" :data-outcome="outcome">
      <p class="flex items-start gap-1.5 text-sm" :class="outcomeClass" role="status" data-testid="feed-fix-outcome">
        <TriangleAlert v-if="outcomeClass !== 'text-on-surface'" :size="14" class="mt-0.5 shrink-0" />
        <span>
          <span v-if="run.kind === 'fix' && run.done.source" class="break-all font-mono" dir="ltr" data-testid="feed-fix-outcome-source">{{
            run.done.source
          }}</span>
          {{ t(`protect.feed.fix.outcome.${outcome}`) }}
        </span>
      </p>
      <!-- «Обновлено» — о файлах. Старый код живёт в памяти, пока программу не перезапустят. -->
      <p v-if="outcome === 'updated'" class="mt-1 text-warning-text" data-testid="feed-fix-result-old-libs">
        {{ t("protect.feed.fix.oldLibs") }}
      </p>
      <p v-if="notStartedReason" class="mt-1 text-on-surface-muted" data-testid="feed-fix-not-started">{{ notStartedReason }}</p>
      <p v-if="errorLine" class="mt-1 text-danger-text" data-testid="feed-fix-error-code">{{ errorLine }}</p>
      <p v-if="outcome === 'updated' && run.closes.length" class="mt-1 text-on-surface-muted" data-testid="feed-fix-closed">
        {{ t("protect.feed.fix.closes") }} <span class="font-mono" dir="ltr">{{ run.closes.join(", ") }}</span>
      </p>
      <template v-if="touched && run.kind === 'fix'">
        <p
          v-if="run.done.loginOk === false"
          class="mt-2 rounded-r6 border border-danger bg-danger-soft px-2 py-1.5 text-danger-text"
          role="alert"
          data-testid="feed-fix-login-failed"
        >
          {{ t("protect.feed.fix.loginFailed") }}
        </p>
        <p v-else-if="run.done.loginOk === null" class="mt-1 text-on-surface-muted" data-testid="feed-fix-login-unknown">
          {{ t("protect.feed.fix.loginUnknown") }}
        </p>
        <p v-if="run.done.rebootRequired" class="mt-1 text-warning-text" data-testid="feed-fix-reboot">
          {{ t("protect.feed.fix.reboot") }}
        </p>
        <p v-if="listOld" class="mt-1 text-on-surface-muted" data-testid="feed-fix-recheck-note">{{ t("protect.feed.fix.recheckNote") }}</p>
      </template>
      <div class="mt-2 flex flex-wrap gap-2">
        <button v-if="listOld" type="button" :class="BUTTON" :disabled="checking" data-testid="feed-fix-recheck" @click="recheck">
          {{ t("protect.feed.check") }}
        </button>
        <button v-if="listsOld" type="button" :class="BUTTON" :disabled="preparing" data-testid="feed-fix-lists" @click="prepare('lists')">
          {{ t("protect.feed.fix.lists") }}
        </button>
        <button
          v-if="run.kind === 'lists' ? outcome !== 'connectionLost' : outcome === 'notStarted'"
          type="button"
          :class="BUTTON"
          :disabled="preparing"
          data-testid="feed-fix-again"
          @click="prepare('fix')"
        >
          {{ t("protect.feed.fix.again") }}
        </button>
        <button
          v-if="outcome === 'connectionLost' || refusedAsRunning"
          type="button"
          :class="BUTTON"
          :disabled="asking"
          data-testid="feed-fix-state"
          @click="askState"
        >
          {{ t("protect.feed.fix.state") }}
        </button>
        <!-- Итог неизвестен: закрыть его молча нельзя, сначала узнать. -->
        <button v-if="outcome !== 'connectionLost'" type="button" :class="BUTTON" data-testid="feed-fix-close" @click="close">
          {{ t("protect.feed.fix.close") }}
        </button>
      </div>
    </div>

    <!-- План -->
    <div v-else-if="prepared" data-testid="feed-fix-plan" :data-kind="prepared.kind" :data-hash="prepared.textHash">
      <p class="text-on-surface-muted" data-testid="feed-fix-target">{{ t("protect.preparedFor", { target, time: preparedTime }) }}</p>
      <p v-if="prepared.hostKeyFingerprint" class="mt-0.5 break-all text-[11px] text-on-surface-faint" data-testid="feed-fix-fingerprint">
        {{ t("protect.hostKey") }} <span class="font-mono">{{ prepared.hostKeyFingerprint }}</span>
      </p>

      <div
        v-if="blocked.length"
        class="mt-2 rounded-r6 border border-danger/50 bg-danger-soft px-2 py-1.5 text-danger-text"
        data-testid="feed-fix-blocked"
      >
        <p class="font-medium">{{ t("protect.feed.fix.blockedTitle") }}</p>
        <ul class="mt-0.5 list-disc pl-4">
          <li v-for="code in blocked" :key="code" data-testid="feed-fix-blocked-reason" :data-code="code">{{ blockedText(code) }}</li>
        </ul>
      </div>

      <p v-if="lists" class="mt-2 text-on-surface" data-testid="feed-fix-lists-note">{{ t("protect.feed.fix.listsNote") }}</p>
      <template v-if="prepared.changes.length">
        <h4 class="mt-3 font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.feed.fix.changes") }}</h4>
        <ul class="mt-1 space-y-0.5">
          <li v-for="change in prepared.changes" :key="change.package" class="break-all" data-testid="feed-fix-change">
            <span class="font-mono text-on-surface" dir="ltr">{{ change.package }}</span>:
            <span v-if="change.added || change.from === null" class="text-warning-text">{{ t("protect.feed.fix.added") }}</span>
            <span v-else class="font-mono text-on-surface-muted" dir="ltr">{{ change.from }}</span>
            → <span class="font-mono text-on-surface" dir="ltr">{{ change.to }}</span>
          </li>
        </ul>
      </template>
      <p v-if="prepared.closes.length" class="mt-2 text-on-surface-muted" data-testid="feed-fix-closes">
        {{ t("protect.feed.fix.closes") }} <span class="font-mono text-on-surface" dir="ltr">{{ prepared.closes.join(", ") }}</span>
      </p>
      <p v-if="prepared.remains.length" class="mt-1 text-warning-text" data-testid="feed-fix-remains">
        {{ t("protect.feed.fix.remains") }} <span class="font-mono" dir="ltr">{{ prepared.remains.join(", ") }}</span>
      </p>
      <template v-if="prepared.commands.length">
        <h4 class="mt-3 font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.commandsTitle") }}</h4>
        <pre v-for="(command, index) in prepared.commands" :key="index" dir="ltr" :class="PRE" data-testid="feed-fix-command">{{ command }}</pre>
      </template>

      <p v-if="expired" class="mt-2 text-warning-text" role="status" data-testid="feed-fix-expired">{{ t("protect.feed.fix.expired") }}</p>
      <div class="mt-3 flex flex-wrap gap-2">
        <button v-if="runnable" type="button" :class="BUTTON" :disabled="starting" data-testid="feed-fix-run" @click="confirming = true">
          {{ t(lists ? "protect.feed.fix.runLists" : "protect.feed.fix.run") }}
        </button>
        <button v-if="listsOld" type="button" :class="BUTTON" :disabled="preparing" data-testid="feed-fix-lists" @click="prepare('lists')">
          {{ t("protect.feed.fix.lists") }}
        </button>
        <button v-if="refusedAsRunning" type="button" :class="BUTTON" :disabled="asking" data-testid="feed-fix-state" @click="askState">
          {{ t("protect.feed.fix.state") }}
        </button>
        <button v-if="!runnable" type="button" :class="BUTTON" :disabled="preparing" data-testid="feed-fix-again" @click="prepare(prepared.kind)">
          {{ t("protect.feed.fix.again") }}
        </button>
        <button type="button" :class="BUTTON" :disabled="starting" data-testid="feed-fix-close" @click="close">
          {{ t("protect.feed.fix.close") }}
        </button>
      </div>
    </div>

    <!-- Подготовить не вышло. -->
    <div v-else-if="!preparing && !starting" class="mt-2 flex flex-wrap gap-2">
      <button type="button" :class="BUTTON" data-testid="feed-fix-again" @click="prepare('fix')">{{ t("protect.feed.fix.again") }}</button>
      <button type="button" :class="BUTTON" data-testid="feed-fix-close" @click="close">{{ t("protect.feed.fix.close") }}</button>
    </div>

    <p v-if="stateNote && !settled" class="mt-2 text-warning-text" role="status" data-testid="feed-fix-state-note" :data-state="stateNote">
      {{ t(stateNote === "running" ? "protect.feed.fix.stateRunning" : "protect.feed.fix.stateNone") }}
    </p>
    <button v-if="stateNote === 'none' && run && !settled" type="button" class="mt-2" :class="BUTTON" data-testid="feed-fix-close" @click="close">
      {{ t("protect.feed.fix.close") }}
    </button>

    <LockedConfirmDialog
      v-if="prepared"
      :lock-key="dialogKey"
      testid="feed-fix"
      second-press
      :title="lists ? t('protect.feed.fix.confirmTitleLists') : t('protect.feed.fix.confirmTitle', { source: prepared.source ?? source })"
      :description="t('protect.feed.fix.confirmBody', { target })"
      :confirm-label="t(lists ? 'protect.feed.fix.confirmDoLists' : 'protect.feed.fix.confirmDo')"
      :cancel-label="t('form.cancel')"
      @confirm="start"
      @cancel="closeDialog"
    >
      <div class="mt-3 max-h-[50vh] space-y-2 overflow-auto text-xs" data-testid="feed-fix-dialog-body">
        <p v-if="lists" class="text-on-surface">{{ t("protect.feed.fix.listsNote") }}</p>
        <ul v-else class="space-y-0.5">
          <li v-for="change in prepared.changes" :key="change.package" class="break-all" data-testid="feed-fix-dialog-change">
            <span class="font-mono text-on-surface" dir="ltr">{{ change.package }}</span>:
            <span v-if="change.added || change.from === null" class="text-warning-text">{{ t("protect.feed.fix.added") }}</span>
            <span v-else class="font-mono text-on-surface-muted" dir="ltr">{{ change.from }}</span>
            → <span class="font-mono text-on-surface" dir="ltr">{{ change.to }}</span>
          </li>
        </ul>
        <div
          v-if="!lists"
          class="space-y-1 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-warning-text"
          data-testid="feed-fix-consequences"
        >
          <p data-testid="feed-fix-services">
            {{ servicesLine }}
            <span v-if="prepared.services?.length" class="font-mono" dir="ltr">{{ prepared.services.join(", ") }}</span>
          </p>
          <p data-testid="feed-fix-old-libs">{{ t("protect.feed.fix.oldLibs") }}</p>
          <p data-testid="feed-fix-no-rollback">{{ t("protect.feed.fix.noRollback") }}</p>
          <p>{{ t("protect.feed.fix.noStop") }}</p>
        </div>
        <pre v-for="(command, index) in prepared.commands" :key="index" dir="ltr" :class="PRE" data-testid="feed-fix-dialog-command">{{ command }}</pre>
        <p class="break-all text-[11px] text-on-surface-faint">
          {{ t("protect.textHash") }} <span class="font-mono">{{ prepared.textHash }}</span>
        </p>
        <label v-if="prepared.needsSudoPassword" class="block">
          <span class="text-on-surface">{{ t("protect.run.sudoLabel") }}</span>
          <input
            v-model="password"
            type="password"
            autocomplete="off"
            spellcheck="false"
            class="mt-1 block w-full rounded-r6 border border-edge bg-surface px-2 py-1 text-sm text-on-surface"
            data-testid="feed-fix-sudo"
          />
          <span class="mt-1 block text-on-surface-muted">{{ t("protect.run.sudoNote") }}</span>
        </label>
        <p v-if="passwordMissing && password.length === 0" class="text-danger-text" role="alert" data-testid="feed-fix-sudo-missing">
          {{ t("protect.feed.fix.sudoMissing") }}
        </p>
      </div>
    </LockedConfirmDialog>
  </div>
</template>
