<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { ArrowLeft, TriangleAlert } from "lucide-vue-next";
import {
  protectCancel,
  protectCatalog,
  protectCleanup,
  protectHistory,
  protectPrepare,
  protectPrepareRemoval,
  protectPreview,
  protectRun,
  protectState,
  type ProtectAppliedMeasure,
  type ProtectCatalogProtocol,
  type ProtectPrepared,
  type ProtectProtocolId,
  type ProtectRunRecord,
} from "../api/protect";
import ProtectFeedSection from "../components/ProtectFeedSection.vue";
import ProtectPreparedView from "../components/ProtectPreparedView.vue";
import ProtectRunDialog from "../components/ProtectRunDialog.vue";
import ProtectRunView from "../components/ProtectRunView.vue";
import ProtectSudoDialog from "../components/ProtectSudoDialog.vue";
import {
  ensureProtectListening,
  forgetProtectRun,
  hostHasProtectRun,
  protectRunOf,
  trackProtectRun,
} from "../lib/protectRuns";
import { errorText } from "../lib/errors";
import { useFeedShown } from "../lib/feedShown";
import {
  changedSinceAudit,
  isAuditStale,
  measureState,
  openPortsOf,
  protocolSummary,
  rowsById,
  shownOutcome,
  type ProtectAuditState,
  type ProtocolSummary,
} from "../lib/protectView";
import { useAuditStore } from "../stores/audit";
import { useHostsStore } from "../stores/hosts";

/**
 * «Защита» у сервера (#321, У1): протоколы и их состояние.
 *
 * Какие протоколы и меры есть — отдаёт ядро (`protectCatalog`). Состояние
 * считается по последнему аудиту; «держится» — только когда пройдены все
 * проверки протокола. «Что будет сделано» — подготовка: ядро читает сервер и
 * отдаёт меры, файлы, команды, проверки и откат. Галочки и выбор значений
 * пересобирают текст в ядре (`protectPreview`). Подготовка живёт 5 минут и
 * одноразовая: любая попытка запуска её расходует.
 *
 * Запуск (У2) — только из окна подтверждения; ход и итог приходят событиями.
 * «Снять меры Darwaza» — та же подготовка и тот же запуск с целью «убрать».
 * Журнал прогонов и то, что поставила Darwaza (У3), — внизу страницы.
 *
 * Строки с сервера (адрес, пользователь, имя файла) идут только текстом.
 */
const props = defineProps<{ id: string }>();
const { t, te, locale } = useI18n();
const feedShown = useFeedShown();
const router = useRouter();
const hosts = useHostsStore();
const audit = useAuditStore();

const hostId = computed(() => Number(props.id));
const host = computed(() => hosts.hosts.find((h) => h.id === hostId.value) ?? null);
const report = computed(() => audit.forHost(hostId.value).report);
const checks = computed(() => report.value?.checks ?? []);
/** Аудит годится для состояния: есть, доведён до конца и не старше 7 дней. */
const stale = computed(() => !!report.value && isAuditStale(report.value.finishedAt, Date.now() / 1000));
const usable = computed(() => !!report.value && !stale.value);
const auditTime = computed(() =>
  report.value ? new Date(report.value.finishedAt * 1000).toLocaleString(locale.value) : "",
);

const catalog = ref<ProtectCatalogProtocol[]>([]);
const catalogError = ref<string | null>(null);
async function loadCatalog() {
  catalogError.value = null;
  try {
    const list = await protectCatalog();
    catalog.value = [...list].sort((a, b) => a.order - b.order);
  } catch (e) {
    catalogError.value = errorText(e);
  }
}

interface Preparing {
  /** Идёт чтение сервера. */
  loading: boolean;
  /** Идёт пересборка текста под новый выбор. */
  updating: boolean;
  prepared: ProtectPrepared | null;
  error: string | null;
  /** Ядро ответило, что подготовка устарела (раньше, чем это заметили часы окна). */
  expiredByCore: boolean;
  /** Подготовка «Снять меры Darwaza». */
  removal: boolean;
  /** Открыто окно подтверждения запуска. */
  confirming: boolean;
  /**
   * Подготовка увидела на сервере файл Darwaza этого протокола. Тогда меры
   * можно снять, даже если записи о них на этом устройстве нет (ставили с другого).
   */
  ownFileSeen: boolean;
  /** Запуск отправлен, ответа ещё нет. */
  starting: boolean;
  /** Ядру для подготовки нужен пароль sudo: открыт запрос. Сам пароль здесь не хранится. */
  askingPassword: boolean;
  /** Открыто подтверждение «Убрать след». */
  cleaningUp: boolean;
  /** Короткое сообщение об удаче («След убран»). */
  notice: string | null;
}
const prepares = reactive<Record<string, Preparing>>({});
function prepareOf(id: ProtectProtocolId): Preparing {
  if (!prepares[id]) prepares[id] = {
      loading: false,
      updating: false,
      prepared: null,
      error: null,
      expiredByCore: false,
      removal: false,
      confirming: false,
      ownFileSeen: false,
      starting: false,
      askingPassword: false,
      cleaningUp: false,
      notice: null,
    };
  return prepares[id];
}
function resetPrepares() {
  for (const key of Object.keys(prepares)) delete prepares[key];
}

// Срок подготовки сверяем с часами раз в несколько секунд.
const now = ref(Date.now());
let clock: ReturnType<typeof setInterval> | undefined;
onMounted(() => {
  clock = setInterval(() => (now.value = Date.now()), 5000);
  if (hosts.hosts.length === 0) void hosts.fetchAll();
  void loadCatalog();
});
onBeforeUnmount(() => clearInterval(clock));

function isExpired(id: ProtectProtocolId): boolean {
  const state = prepareOf(id);
  return !!state.prepared && (state.expiredByCore || now.value >= state.prepared.expiresAt);
}

// --- что поставила Darwaza и журнал прогонов (У3) ---
const applied = ref<ProtectAppliedMeasure[]>([]);
const history = ref<ProtectRunRecord[]>([]);
const journalError = ref<string | null>(null);
async function loadJournal() {
  const forHost = hostId.value;
  journalError.value = null;
  try {
    const [state, runs] = await Promise.all([protectState(forHost), protectHistory(forHost)]);
    if (forHost !== hostId.value) return;
    applied.value = state;
    history.value = runs;
  } catch (e) {
    if (forHost === hostId.value) journalError.value = errorText(e);
  }
}
const appliedAt = (measureId: string) => applied.value.find((a) => a.measureId === measureId)?.appliedAt ?? null;
const dateOf = (seconds: number) => new Date(seconds * 1000).toLocaleDateString(locale.value);
const dateTimeOf = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale.value);

watch(
  hostId,
  (id) => {
    resetPrepares();
    applied.value = [];
    history.value = [];
    void audit.load(id);
    void loadJournal();
  },
  { immediate: true },
);

const protocols = computed(() => {
  const rows = rowsById(checks.value);
  return catalog.value.map((protocol) => {
    // Меры меняли после аудита: он о них уже не говорит ни «предлагается», ни «держится».
    const changed =
      usable.value && !!report.value && changedSinceAudit(protocol.id, report.value.startedAt, history.value);
    const summary: ProtocolSummary = changed ? { state: "changed", severity: null } : protocolSummary(protocol, rows);
    return {
      ...protocol,
      changed,
      summary: usable.value ? summary : null,
      rows: protocol.measures.map((measure) => ({
        ...measure,
        state: usable.value ? (changed ? "changed" : measureState(measure, rows)) : null,
        appliedAt: appliedAt(measure.id),
      })),
      /** Darwaza ставила меры этого протокола: их можно снять. */
      hasApplied: protocol.measures.some((measure) => appliedAt(measure.id) !== null),
      run: protectRunOf(hostId.value, protocol.id),
    };
  });
});
/** Один прогон на сервер: пока он идёт, ни готовить, ни запускать другое нельзя. */
const hostBusy = computed(() => hostHasProtectRun(hostId.value));

const EXPIRED = "errors.protectExpired";
const NEED_SUDO = "errors.protectNeedSudoPassword";
const codeOf = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * Подготовка. Пароль sudo ядро просит само (`errors.protectNeedSudoPassword`):
 * тогда открывается запрос, и подготовка зовётся снова уже с паролем. Пароль
 * живёт в аргументе одного вызова; перед запуском его спрашивают ещё раз.
 */
async function prepare(id: ProtectProtocolId, removal = false, sudoPassword?: string) {
  const state = prepareOf(id);
  if (state.loading) return;
  state.notice = null;
  const forHost = hostId.value;
  state.loading = true;
  state.error = null;
  try {
    const prepared = await (removal
      ? protectPrepareRemoval(forHost, id, sudoPassword)
      : protectPrepare(forHost, id, sudoPassword));
    // Пока ждали, человек мог уйти к другому серверу.
    if (forHost === hostId.value) {
      state.prepared = prepared;
      state.removal = removal;
      // У подготовки снятия без файла стоит причина `nothingToRemove`, а не файл.
      state.ownFileSeen = prepared.ownFileExists;
      state.expiredByCore = false;
      now.value = Date.now();
    }
  } catch (e) {
    if (forHost === hostId.value) {
      state.prepared = null;
      state.removal = removal;
      // Пароля не давали, а он нужен — спрашиваем. Неверный пароль — обычная ошибка: попытка одна.
      if (codeOf(e) === NEED_SUDO && sudoPassword === undefined) state.askingPassword = true;
      else state.error = errorText(e);
    }
  } finally {
    state.loading = false;
  }
}

/** «Убрать след» прошлого прогона — только после подтверждения; затем подготовка заново. */
async function cleanup(id: ProtectProtocolId, sudoPassword: string | null) {
  const state = prepareOf(id);
  if (state.loading || hostBusy.value) return;
  const forHost = hostId.value;
  const removal = state.removal;
  state.loading = true;
  state.error = null;
  state.notice = null;
  let cleaned = false;
  try {
    await protectCleanup(forHost, sudoPassword ?? undefined);
    cleaned = true;
  } catch (e) {
    if (forHost === hostId.value) state.error = errorText(e);
  } finally {
    state.loading = false;
  }
  if (!cleaned || forHost !== hostId.value) return;
  // Показанная подготовка говорит о следе, которого уже нет: читаем сервер заново.
  state.prepared = null;
  await prepare(id, removal);
  state.notice = t("protect.leftover.cleaned");
}

/** Другой выбор мер, значений или открытых портов: текст и хеш пересобирает ядро, окно показывает его ответ. */
async function reselect(
  id: ProtectProtocolId,
  measureIds: string[],
  choices: Record<string, string>,
  openPorts: string[],
) {
  const state = prepareOf(id);
  if (!state.prepared || state.updating || isExpired(id)) return;
  const preparedId = state.prepared.preparedId;
  state.updating = true;
  state.error = null;
  try {
    const next = await protectPreview(preparedId, measureIds, choices, openPorts);
    if (state.prepared?.preparedId === preparedId) state.prepared = next;
  } catch (e) {
    if (state.prepared?.preparedId !== preparedId) return;
    // Прежний текст остаётся на экране: он всё ещё то, что знает ядро.
    if (codeOf(e) === EXPIRED) state.expiredByCore = true;
    else state.error = errorText(e);
  } finally {
    state.updating = false;
  }
}

/**
 * Запуск — только отсюда, после окна подтверждения. Уходит ровно то, что
 * показано: меры и значения из ответа ядра и его же хеш текста. Пароль sudo
 * живёт в аргументе этой функции и больше нигде: не в состоянии страницы, не в
 * консоли.
 */
async function run(id: ProtectProtocolId, sudoPassword: string | null, acceptNoAddress: boolean) {
  const state = prepareOf(id);
  const prepared = state.prepared;
  if (!prepared || state.starting || isExpired(id) || hostBusy.value) return;
  const forHost = hostId.value;
  const measureIds = prepared.measures.filter((m) => m.state === "proposed" && m.selected).map((m) => m.id);
  const removal = state.removal;
  const choices = removal
    ? {}
    : Object.fromEntries(prepared.measures.flatMap((m) => m.choices.map((c) => [c.key, c.selected])));
  state.starting = true;
  state.error = null;
  try {
    // Подписка — до запуска: первое событие хода приходит сразу.
    await ensureProtectListening();
    const runId = await protectRun({
      preparedId: prepared.preparedId,
      measureIds,
      choices,
      // Порты — те, что отмечены в показанном ответе ядра; у снятия и у других протоколов их нет.
      openPorts: removal ? [] : openPortsOf(prepared),
      textHash: prepared.textHash,
      ...(acceptNoAddress ? { acceptNoAddress: true } : {}),
      sudoPassword,
    });
    trackProtectRun(runId, forHost, id, measureIds, removal);
  } catch (e) {
    if (codeOf(e) === EXPIRED) state.expiredByCore = true;
    state.error = errorText(e);
  } finally {
    state.starting = false;
    // Подготовка одноразовая: ядро расходует её при любой попытке запуска.
    if (!state.expiredByCore && state.prepared?.preparedId === prepared.preparedId) state.prepared = null;
  }
}

async function stop(id: ProtectProtocolId) {
  const active = protectRunOf(hostId.value, id);
  if (!active || active.done || active.stopping) return;
  active.stopping = true;
  try {
    await protectCancel(active.runId);
  } catch (e) {
    active.stopping = false;
    prepareOf(id).error = errorText(e);
  }
}

function closeResult(id: ProtectProtocolId) {
  forgetProtectRun(hostId.value, id);
}

// Прогон закончился — журнал и «поставлено Darwaza» перечитываются.
watch(
  () => protocols.value.map((p) => p.run?.done?.runId ?? "").join("|"),
  (now, before) => {
    if (now !== before) void loadJournal();
  },
);

/** Меры записи журнала: JSON-список от ядра; не разобрался — пусто, а не ошибка страницы. */
function recordMeasures(record: ProtectRunRecord): string[] {
  try {
    const list: unknown = JSON.parse(record.measures);
    return Array.isArray(list) ? list.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}
function measureTitle(id: string): string {
  for (const protocol of catalog.value) {
    const measure = protocol.measures.find((m) => m.id === id);
    if (measure) return titleOf(measure.titleKey, id);
  }
  return id;
}
const protocolTitle = (id: string) => {
  const protocol = catalog.value.find((p) => p.id === id);
  return protocol ? titleOf(protocol.titleKey, id) : id;
};
const MEASURE_OUTCOMES = [
  "done",
  "unchanged",
  "removed",
  "rolledBack",
  "rollbackFailed",
  "inDoubt",
  "skipped",
  "serverRolledBack",
  "appliedUnconfirmed",
];
/**
 * Итог записи по мерам, в порядке каталога. У записей старше этого поля он
 * пуст — тогда остаётся общий исход записи и список мер.
 */
function recordOutcomes(record: ProtectRunRecord): { id: string; outcome: string }[] {
  const outcomes = record.outcomes ?? {};
  const order = catalog.value.flatMap((p) => p.measures.map((m) => m.id));
  const ids = [...new Set([...order, ...Object.keys(outcomes)])].filter((id) => id in outcomes);
  // Незнакомый исход не выглядит успехом.
  return ids.map((id) => {
    const outcome = shownOutcome(outcomes[id], record.errorCode);
    return { id, outcome: MEASURE_OUTCOMES.includes(outcome) ? outcome : "other" };
  });
}
const MEASURE_OUTCOME_CLASS: Record<string, string> = {
  done: "text-on-surface",
  unchanged: "text-on-surface-muted",
  rolledBack: "text-warning-text",
  rollbackFailed: "font-medium text-danger-text",
  inDoubt: "text-danger-text",
  skipped: "text-on-surface-muted",
  serverRolledBack: "text-danger-text",
  removed: "text-on-surface",
  appliedUnconfirmed: "text-warning-text",
  other: "text-warning-text",
};
const HISTORY_OUTCOMES = [
  "done",
  "nothingChanged",
  "rolledBack",
  "rollbackFailed",
  "inDoubt",
  "serverWillRollBack",
  "appliedUnconfirmed",
  "failed",
];
/** Незнакомый исход не выглядит успехом. */
const historyOutcome = (record: ProtectRunRecord) => {
  const outcome = shownOutcome(record.outcome, record.errorCode);
  return HISTORY_OUTCOMES.includes(outcome) ? outcome : "other";
};
/** Подпись исхода: удавшееся снятие — «Меры сняты», а не «Сделано». Вид записи называет ядро. */
const historyLabel = (record: ProtectRunRecord) => {
  const outcome = historyOutcome(record);
  return t(`protect.history.outcome.${record.kind === "remove" && outcome === "done" ? "removed" : outcome}`);
};
/** Запись «Убрать след» — не протокол: у неё своё название и нет мер. */
const recordTitle = (record: ProtectRunRecord) =>
  record.kind === "cleanup" || record.protocolId === "cleanup" ? t("protect.leftover.clean") : protocolTitle(record.protocolId);
const HISTORY_CLASS: Record<string, string> = {
  done: "border-edge bg-surface-alt text-on-surface",
  nothingChanged: "border-edge bg-transparent text-on-surface-muted",
  rolledBack: "border-warning/50 bg-warning-soft text-warning-text",
  rollbackFailed: "border-danger bg-danger text-on-accent",
  inDoubt: "border-danger/50 bg-danger-soft text-danger-text",
  serverWillRollBack: "border-danger/50 bg-danger-soft text-danger-text",
  failed: "border-warning/50 bg-warning-soft text-warning-text",
  appliedUnconfirmed: "border-warning/50 bg-warning-soft text-warning-text",
  other: "border-warning/50 bg-warning-soft text-warning-text",
};

const AUDIT_STATE_CLASS: Record<ProtectAuditState, string> = {
  holds: "border-edge bg-surface-alt text-on-surface",
  proposed: "border-warning/50 bg-warning-soft text-warning-text",
  cannotCheck: "border-edge bg-transparent text-on-surface-muted",
  unsupported: "border-edge bg-transparent text-on-surface-muted",
  unknown: "border-edge bg-transparent text-on-surface-muted",
  changed: "border-edge bg-transparent text-on-surface-muted",
};
const titleOf = (key: string, fallback: string) => (te(key) ? t(key) : fallback);
/** «Зачем это» — одной фразой; у незнакомой меры её нет. */
const whyOf = (titleKey: string) => {
  const key = titleKey.replace("protect.measure.", "protect.why.");
  return key !== titleKey && te(key) ? t(key) : null;
};
</script>

<template>
  <div class="p-6 max-w-3xl" data-testid="protect-page">
    <div class="mb-5 flex items-center gap-3">
      <button
        type="button"
        class="inline-flex h-8 w-8 items-center justify-center rounded hover:bg-surface-alt text-on-surface-muted"
        :title="t('protect.back')"
        :aria-label="t('protect.back')"
        data-testid="protect-back"
        @click="router.push('/hosts')"
      >
        <ArrowLeft :size="18" />
      </button>
      <div class="min-w-0">
        <h2 class="flex flex-wrap items-center gap-2 text-lg font-semibold">
          {{ t("protect.title") }}
          <span
            class="rounded-r6 border border-edge px-1.5 py-0.5 text-[11px] font-normal text-on-surface-muted"
            data-testid="protect-paid-later"
          >
            {{ t("protect.paidLaterBadge") }}
          </span>
        </h2>
        <p v-if="host" class="truncate text-sm text-on-surface-muted" data-testid="protect-host">
          {{ host.name }} · <span class="font-mono text-xs">{{ host.username }}@{{ host.hostname }}</span>
        </p>
      </div>
    </div>

    <p v-if="!host && !hosts.loading" class="text-sm text-on-surface-muted" data-testid="protect-host-missing">
      {{ t("audit.hostMissing") }}
    </p>

    <template v-else-if="host">
      <p v-if="catalogError" class="mb-3 text-sm text-danger-text" data-testid="protect-catalog-error">{{ catalogError }}</p>
      <p class="text-sm text-on-surface-muted">{{ t("protect.intro") }}</p>
      <p class="mt-1 text-xs text-on-surface-faint" data-testid="protect-paid-later-note">{{ t("protect.paidLater") }}</p>

      <!-- Источник состояния — последний аудит. Нет его или он старый — состояния не показываем. -->
      <div
        v-if="!usable"
        class="mt-4 flex flex-wrap items-center gap-3 rounded-r8 border border-warning/50 bg-warning-soft px-3 py-2.5 text-sm text-warning-text"
        data-testid="protect-audit-needed"
        :data-reason="stale ? 'stale' : 'none'"
      >
        <TriangleAlert :size="15" class="shrink-0" />
        <span class="min-w-0 flex-1">{{ stale ? t("protect.auditStale", { time: auditTime }) : t("protect.auditNone") }}</span>
        <button
          type="button"
          class="rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt"
          data-testid="protect-to-audit"
          @click="router.push(`/hosts/${hostId}/audit`)"
        >
          {{ t("audit.menu") }}
        </button>
      </div>
      <p v-else class="mt-4 text-xs text-on-surface-muted" data-testid="protect-audit-time">
        {{ t("protect.auditAt", { time: auditTime }) }}
      </p>

      <section
        v-for="protocol in protocols"
        :key="protocol.id"
        class="mt-4 rounded-r8 border border-edge bg-surface-card px-4 py-3"
        data-testid="protect-protocol"
        :data-id="protocol.id"
        :data-state="protocol.summary?.state"
      >
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="text-sm font-semibold text-on-surface">{{ titleOf(protocol.titleKey, protocol.id) }}</h3>
          <span
            v-if="protocol.summary"
            class="rounded-r6 border px-1.5 py-0.5 text-[11px] font-medium"
            :class="AUDIT_STATE_CLASS[protocol.summary.state]"
            data-testid="protect-protocol-state"
          >
            {{ t(`protect.state.${protocol.summary.state}`) }}
          </span>
          <span v-if="protocol.summary?.severity" class="text-xs text-on-surface-muted" data-testid="protect-protocol-severity">
            {{ t("protect.topFinding", { level: t(`audit.severity.${protocol.summary.severity}`) }) }}
          </span>
        </div>
        <p v-if="protocol.canLockOut" class="mt-1 text-xs text-on-surface-muted" data-testid="protect-lockout-note">
          {{ t("protect.canLockOut") }}
        </p>
        <p v-if="protocol.changed" class="mt-1 text-xs text-on-surface-muted" data-testid="protect-changed-note">
          {{ t("protect.changedSinceAudit") }}
        </p>

        <ul class="mt-2 divide-y divide-edge-subtle">
          <li
            v-for="row in protocol.rows"
            :key="row.id"
            class="flex flex-wrap items-center gap-2 py-1.5 text-sm"
            data-testid="protect-measure"
            :data-id="row.id"
            :data-state="row.state ?? undefined"
          >
            <span class="min-w-0 flex-1 text-on-surface">
              {{ titleOf(row.titleKey, row.id) }}
              <span v-if="whyOf(row.titleKey)" class="block text-xs text-on-surface-muted" data-testid="protect-measure-why">
                {{ whyOf(row.titleKey) }}
              </span>
            </span>
            <span v-if="row.appliedAt !== null" class="text-[11px] text-on-surface-muted" data-testid="protect-measure-applied">
              {{ t("protect.appliedBy", { date: dateOf(row.appliedAt) }) }}
            </span>
            <span class="font-mono text-[11px] text-on-surface-faint">{{ row.findings.join(", ") }}</span>
            <span
              v-if="row.state"
              class="rounded-r6 border px-1.5 py-0.5 text-[11px]"
              :class="AUDIT_STATE_CLASS[row.state]"
              data-testid="protect-measure-state"
            >
              {{ t(`protect.state.${row.state}`) }}
            </span>
          </li>
        </ul>

        <div class="mt-3 flex flex-wrap items-center gap-3">
          <button
            type="button"
            class="rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
            :disabled="!usable || hostBusy || prepareOf(protocol.id).loading"
            data-testid="protect-prepare"
            @click="prepare(protocol.id)"
          >
            {{ prepareOf(protocol.id).prepared && !prepareOf(protocol.id).removal ? t("protect.prepareAgain") : t("protect.prepare") }}
          </button>
          <!-- Снять можно, когда Darwaza что-то ставила — по записи этого устройства или по
               её файлу на сервере, который увидела подготовка. Свежий аудит для этого не нужен. -->
          <button
            v-if="protocol.hasApplied || prepareOf(protocol.id).ownFileSeen"
            type="button"
            class="rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
            :disabled="hostBusy || prepareOf(protocol.id).loading"
            data-testid="protect-remove"
            @click="prepare(protocol.id, true)"
          >
            {{ t("protect.remove.prepare") }}
          </button>
          <span class="text-xs text-on-surface-faint">{{ t("protect.prepareReadOnly") }}</span>
        </div>
        <p v-if="prepareOf(protocol.id).loading" class="mt-2 text-xs text-on-surface-muted" data-testid="protect-preparing">
          {{ t("protect.preparing") }}
        </p>
        <p v-if="prepareOf(protocol.id).notice" class="mt-2 text-xs text-on-surface-muted" role="status" data-testid="protect-notice">
          {{ prepareOf(protocol.id).notice }}
        </p>
        <p v-if="prepareOf(protocol.id).error" class="mt-2 text-xs text-danger-text" data-testid="protect-prepare-error">
          {{ prepareOf(protocol.id).error }}
        </p>

        <!-- Подготовке больше 5 минут: показанное уже нельзя ни менять, ни запускать. -->
        <div
          v-if="isExpired(protocol.id)"
          class="mt-2 flex flex-wrap items-center gap-3 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
          data-testid="protect-expired"
        >
          <TriangleAlert :size="13" class="shrink-0" />
          <span class="min-w-0 flex-1">{{ t("errors.protectExpired") }}</span>
          <button
            type="button"
            class="rounded-r6 border border-edge bg-surface-card px-2 py-0.5 text-on-surface hover:bg-surface-alt disabled:opacity-50"
            :disabled="prepareOf(protocol.id).loading"
            data-testid="protect-expired-again"
            @click="prepare(protocol.id, prepareOf(protocol.id).removal)"
          >
            {{ t("protect.prepareAgain") }}
          </button>
        </div>

        <!-- Итог подготовки: только то, что пришло от ядра. -->
        <ProtectPreparedView
          v-if="prepareOf(protocol.id).prepared"
          :prepared="prepareOf(protocol.id).prepared!"
          :host-name="host.name"
          :busy="prepareOf(protocol.id).updating"
          :expired="isExpired(protocol.id)"
          :removal="prepareOf(protocol.id).removal"
          :run-locked="hostBusy || prepareOf(protocol.id).starting"
          @select="
            (ids: string[], choices: Record<string, string>, openPorts: string[]) =>
              reselect(protocol.id, ids, choices, openPorts)
          "
          @run="prepareOf(protocol.id).confirming = true"
          @cleanup="prepareOf(protocol.id).cleaningUp = true"
        />
        <!-- Пароль sudo до подготовки: ядро сказало, что без него сервер не прочитать. -->
        <ProtectSudoDialog
          :open="prepareOf(protocol.id).askingPassword"
          :title="t('protect.sudo.title')"
          :description="t('protect.sudo.body', { target: `${host?.username}@${host?.hostname}` })"
          :confirm-label="t('protect.sudo.continue')"
          needs-password
          @update:open="(value: boolean) => (prepareOf(protocol.id).askingPassword = value)"
          @confirm="(password: string | null) => prepare(protocol.id, prepareOf(protocol.id).removal, password ?? undefined)"
        />
        <ProtectSudoDialog
          v-if="prepareOf(protocol.id).prepared"
          :open="prepareOf(protocol.id).cleaningUp"
          :title="t('protect.leftover.confirmTitle')"
          :description="
            t('protect.leftover.confirmBody', {
              target: `${prepareOf(protocol.id).prepared!.user}@${prepareOf(protocol.id).prepared!.address}`,
            })
          "
          :confirm-label="t('protect.leftover.clean')"
          :needs-password="prepareOf(protocol.id).prepared!.needsSudoPassword"
          @update:open="(value: boolean) => (prepareOf(protocol.id).cleaningUp = value)"
          @confirm="(password: string | null) => cleanup(protocol.id, password)"
        />
        <ProtectRunDialog
          v-if="prepareOf(protocol.id).prepared"
          :open="prepareOf(protocol.id).confirming"
          :prepared="prepareOf(protocol.id).prepared!"
          :host-name="host.name"
          :protocol-title="titleOf(protocol.titleKey, protocol.id)"
          :removal="prepareOf(protocol.id).removal"
          @update:open="(value: boolean) => (prepareOf(protocol.id).confirming = value)"
          @confirm="(password: string | null, acceptNoAddress: boolean) => run(protocol.id, password, acceptNoAddress)"
        />

        <ProtectRunView
          v-if="protocol.run"
          :run="protocol.run"
          :protocol="protocol"
          @stop="stop(protocol.id)"
          @close="closeResult(protocol.id)"
        />
      </section>

      <!-- Лента важных уязвимостей: своя часть экрана, от аудита и протоколов не зависит.
           Нет в сборке ключей ленты — нет и раздела. -->
      <ProtectFeedSection v-if="feedShown" :host-id="hostId" :host-name="host.name" />

      <!-- Журнал прогонов (У3): хранится на устройстве, вывода сервера в нём нет. -->
      <section class="mt-6" data-testid="protect-history">
        <h3 class="text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.history.title") }}</h3>
        <p v-if="journalError" class="mt-1 text-xs text-danger-text" data-testid="protect-history-error">{{ journalError }}</p>
        <p v-else-if="history.length === 0" class="mt-1 text-xs text-on-surface-muted" data-testid="protect-history-empty">
          {{ t("protect.history.empty") }}
        </p>
        <ul class="mt-2 space-y-2">
          <li
            v-for="record in history"
            :key="record.id"
            class="rounded-r8 border border-edge bg-surface-card px-3 py-2"
            data-testid="protect-history-record"
            :data-outcome="historyOutcome(record)"
            :data-kind="record.kind"
          >
            <div class="flex flex-wrap items-center gap-2 text-sm">
              <span class="min-w-0 flex-1 text-on-surface" data-testid="protect-history-title">{{ recordTitle(record) }}</span>
              <span class="text-[11px] text-on-surface-faint">{{ dateTimeOf(record.startedAt) }}</span>
              <span class="rounded-r6 border px-1.5 py-0.5 text-[11px]" :class="HISTORY_CLASS[historyOutcome(record)]">
                {{ historyLabel(record) }}
              </span>
            </div>
            <p
              v-if="record.errorCode && historyOutcome(record) !== 'inDoubt'"
              class="mt-1 text-xs text-danger-text"
              data-testid="protect-history-error-line"
            >
              {{ te(record.errorCode) ? t(record.errorCode) : t("errors.unexpected") }}
            </p>
            <ul v-if="recordOutcomes(record).length" class="mt-1 space-y-0.5 text-xs" data-testid="protect-history-outcomes">
              <li
                v-for="item in recordOutcomes(record)"
                :key="item.id"
                class="flex flex-wrap gap-2"
                data-testid="protect-history-outcome"
                :data-id="item.id"
                :data-outcome="item.outcome"
              >
                <span class="min-w-0 flex-1 text-on-surface-muted">{{ measureTitle(item.id) }}</span>
                <span :class="MEASURE_OUTCOME_CLASS[item.outcome]">{{ t(`protect.result.outcome.${item.outcome}`) }}</span>
              </li>
            </ul>
            <p v-else-if="recordMeasures(record).length" class="mt-1 text-xs text-on-surface-muted" data-testid="protect-history-measures">
              {{ recordMeasures(record).map(measureTitle).join("; ") }}
            </p>
            <p v-if="record.filePath" class="mt-0.5 break-all font-mono text-[11px] text-on-surface-faint">{{ record.filePath }}</p>
          </li>
        </ul>
      </section>
    </template>
  </div>
</template>
