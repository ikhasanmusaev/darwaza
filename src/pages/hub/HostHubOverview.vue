<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import { ChevronRight } from "lucide-vue-next";
import { useHostsStore } from "../../stores/hosts";
import { useIdentitiesStore } from "../../stores/identities";
import { useAgentTrustStore } from "../../stores/agent_trust";
import { useAgentQueueStore } from "../../stores/agent_queue";
import { useAuditStore } from "../../stores/audit";
import { protectCatalog, protectHistory, type ProtectCatalogProtocol, type ProtectRunRecord } from "../../api/protect";
import { tracesApi, type TracesLast } from "../../api/traces";
import { HOST_TABS, hostTabPath, type HostTabId } from "../../lib/hostHub";
import { changedSinceAudit, isAuditStale, measureState, rowsById } from "../../lib/protectView";
import { attacksResults, shownTraces, tracesIncomplete } from "../../lib/tracesView";
import { parseTimestamp, relativeTime } from "../../lib/relativeTime";
import { trustTimeLeft } from "../../lib/agentTrustUi";

/**
 * «Обзор»: главное о сервере и его состояние.
 *
 * Блок состояния показывает только то, что программа уже знает: последний
 * итог аудита из базы, итоги проверок из памяти, очередь и доверие. Сервер
 * при открытии страницы не читается. Где данных нет — «не проверяли», без
 * нулей: ноль выглядел бы как «всё в порядке».
 */
const { t, locale } = useI18n();
const route = useRoute();
const router = useRouter();
const hosts = useHostsStore();
const identities = useIdentitiesStore();
const trust = useAgentTrustStore();
const queue = useAgentQueueStore();
const audit = useAuditStore();

const host = computed(() => hosts.getHost(Number(route.params.id)));
/** Каталог мер «Защиты»; `null` — ещё не прочитан или прочитать не удалось. */
const catalog = ref<ProtectCatalogProtocol[] | null>(null);
/** Прогоны «Защиты» на этом сервере: меры, менявшиеся после аудита, он уже не описывает. */
const protectRuns = ref<ProtectRunRecord[]>([]);
/** Последние итоги сверки из памяти ядра, полной и обычной; `null` — ещё не прочитаны. */
const traces = ref<TracesLast | null>(null);
onMounted(async () => {
  void identities.ensureLoaded();
  void trust.refresh();
  const id = Number(route.params.id);
  // Всё это — чтение своего: базы и памяти программы, не сервера.
  void audit.load(id);
  // До каталога: иначе строка «Защита» на миг показала бы устаревший счёт.
  try {
    protectRuns.value = await protectHistory(id);
  } catch (e) {
    console.error("protect_history:", e);
  }
  try {
    catalog.value = await protectCatalog();
  } catch (e) {
    console.error("protect_catalog:", e);
  }
  try {
    traces.value = await tracesApi.findings(id);
  } catch (e) {
    console.error("traces_findings:", e);
  }
});

/** «5 мин назад» стареет: пересчитываем раз в полминуты, пока вкладка открыта. */
const now = ref(Date.now());
let clock: number | undefined;
onMounted(() => {
  clock = window.setInterval(() => (now.value = Date.now()), 30_000);
});
onBeforeUnmount(() => window.clearInterval(clock));

const lastConnected = computed(() => {
  const at = parseTimestamp(host.value?.lastConnectedAt);
  return at === null ? t("hosts.table.never") : relativeTime(t, at, now.value, locale.value);
});
const keyName = computed(() => {
  const id = host.value?.identityId ?? null;
  return id === null ? t("hostHub.noKey") : (identities.getById(id)?.label ?? "—");
});
const groupName = computed(() => (host.value ? hosts.groupName(host.value.groupId) : null) ?? t("hostHub.noGroup"));
const trustInfo = computed(() => trust.list.find((item) => item.hostId === host.value?.id) ?? null);
const agentText = computed(() => {
  if (!host.value?.agentAccess) return t("hostHub.agentOff");
  return trustInfo.value
    ? t("hostHub.agentTrusted", { left: trustTimeLeft(trustInfo.value.expiresAt, trust.now) })
    : t("hostHub.agentOn");
});

const facts = computed(() => [
  { id: "last", label: t("hosts.table.last"), value: lastConnected.value, warn: false },
  { id: "group", label: t("hostHub.group"), value: groupName.value, warn: false },
  { id: "key", label: t("hostHub.key"), value: keyName.value, warn: false },
  // Действующее доверие — не рядовой факт: цветом предупреждения.
  { id: "agent", label: t("hostHub.tab.agent"), value: agentText.value, warn: trustInfo.value !== null && !!host.value?.agentAccess },
]);

// ── Состояние: по одной строке на вкладку ──────────────────────────────────
type Tone = "plain" | "muted" | "warn" | "danger";
interface StateRow {
  id: HostTabId;
  text: string;
  tone: Tone;
}

const ago = (seconds: number) => relativeTime(t, seconds * 1000, now.value, locale.value);
const never = (): Pick<StateRow, "text" | "tone"> => ({ text: t("hostHub.state.never"), tone: "muted" });

const report = computed(() => (host.value ? audit.forHost(host.value.id).report : null));

/** «Защита»: сколько мер держится по последнему аудиту — если он не старше недели. */
const protectRow = computed((): Pick<StateRow, "text" | "tone"> => {
  const last = report.value;
  if (!last || !catalog.value) return never();
  if (isAuditStale(last.finishedAt, now.value / 1000)) return { text: t("hostHub.state.protectStale", { when: ago(last.finishedAt) }), tone: "muted" };
  const rows = rowsById(last.checks);
  const states = catalog.value.flatMap((protocol) => {
    const changed = changedSinceAudit(protocol.id, last.startedAt, protectRuns.value);
    return protocol.measures.map((measure) => {
      const state = measureState(measure, rows);
      return changed && state !== "unsupported" ? "changed" : state;
    });
  });
  const known = states.filter((state) => state !== "unsupported");
  const holds = known.filter((state) => state === "holds").length;
  const unsure = known.filter((state) => ["cannotCheck", "unknown", "changed"].includes(state)).length;
  if (known.length === 0 || unsure === known.length) return { text: t("hostHub.state.protectUnknown"), tone: "muted" };
  const text = t("hostHub.state.protect", { holds, total: known.length, when: ago(last.finishedAt) });
  return {
    text: unsure > 0 ? `${text} · ${t("hostHub.state.notChecked", { count: unsure })}` : text,
    tone: holds < known.length ? "warn" : "plain",
  };
});

const auditRow = computed((): Pick<StateRow, "text" | "tone"> => {
  const last = report.value;
  if (!last) return never();
  // Старше недели — как у «Защиты»: числа уже ни о чём не говорят.
  if (isAuditStale(last.finishedAt, now.value / 1000)) return { text: t("hostHub.state.protectStale", { when: ago(last.finishedAt) }), tone: "muted" };
  const count = last.counts.critical + last.counts.high + last.counts.medium + last.counts.low;
  const skipped = last.checks.filter((row) => row.status === "notChecked").length;
  const broken = last.error !== null || last.stopped !== null;
  const parts = [
    t(broken ? "hostHub.state.auditBroken" : "hostHub.state.audit", { when: ago(last.finishedAt) }),
    t("hostHub.state.findings", { count }),
  ];
  if (skipped > 0) parts.push(t("hostHub.state.notChecked", { count: skipped }));
  const serious = last.counts.critical + last.counts.high > 0;
  return { text: parts.join(" · "), tone: serious ? "danger" : count > 0 || broken || skipped > 0 ? "warn" : "plain" };
});

/** «Атаки»: итог проверки журнала живёт в памяти окна до перезапуска. */
const attacksRow = computed((): Pick<StateRow, "text" | "tone"> => {
  const last = host.value ? attacksResults[host.value.id] : undefined;
  if (!last) return { text: t("hostHub.state.neverThisRun"), tone: "muted" };
  if (last.status !== "ok") return { text: t("hostHub.state.attacksFailed", { when: ago(last.checkedAt) }), tone: "warn" };
  const fresh = last.accepted.some((login) => login.isNew);
  const part = last.coverage.truncated;
  const parts = [t("hostHub.state.attacks", { count: last.failed24h })];
  if (part) parts.push(t("hostHub.state.attacksPart"));
  if (fresh) parts.push(t("hostHub.state.attacksNew"));
  // Первая проверка: сравнивать было не с чем — «новых нет» сказать нельзя.
  else if (last.firstCheck) parts.push(t("hostHub.state.attacksFirst"));
  // Прочитана часть журнала: в остальной новый адрес мог и быть.
  else if (!part) parts.push(t("hostHub.state.attacksNoNew"));
  parts.push(ago(last.checkedAt));
  return { text: parts.join(" · "), tone: fresh ? "danger" : part ? "warn" : "plain" };
});

/** «Следы взлома»: последний итог держит ядро в памяти, тоже до перезапуска. */
const tracesRow = computed((): Pick<StateRow, "text" | "tone"> => {
  const { main: last, extra, reviewed } = shownTraces(traces.value ?? { full: null, plain: null });
  if (!last) return { text: t("hostHub.state.neverThisRun"), tone: "muted" };
  // Смена ключа, найденная любой из двух проверок, важнее находок другой.
  const changed = [traces.value?.full, traces.value?.plain].find((item) => item?.status === "key_changed");
  if (changed) return { text: t("hostHub.state.tracesKeyChanged", { when: ago(changed.checkedAt) }), tone: "danger" };
  const when = ago(last.checkedAt);
  if (last.status === "failed") return { text: t("hostHub.state.tracesFailed", { when }), tone: "warn" };
  const parts: string[] = [];
  let tone: Tone = "plain";
  // Слова — те же, что на вкладке: первый снимок не говорит «отличий нет».
  const first = last.status === "first_snapshot";
  if (first) parts.push(t(last.reviewed ? "hostHub.state.tracesFirstTaken" : "hostHub.state.tracesFirstNew"));
  // Непринятое полной проверки и то, что нашла только обычная сверка.
  const findings = [...last.findings, ...extra];
  if (findings.length > 0) {
    parts.push(t("hostHub.state.tracesFound", { count: findings.length }));
    tone = findings.some((finding) => finding.red) ? "danger" : "warn";
  } else if (!first) parts.push(t("hostHub.state.tracesNone"));
  if (!reviewed) {
    if (!first) parts.push(t("hostHub.state.tracesFirst"));
    if (tone === "plain") tone = "warn";
  }
  if (tracesIncomplete(last)) {
    parts.push(t("hostHub.state.tracesIncomplete"));
    if (tone === "plain") tone = "warn";
  }
  parts.push(when);
  return { text: parts.join(" · "), tone };
});

/** «Очередь агента»: снимок приходит событиями ядра; нет снимка — задач нет. */
const queueRow = computed((): Pick<StateRow, "text" | "tone"> => {
  const snapshot = host.value ? queue.snapshotOf(host.value.id) : null;
  if (!snapshot) return { text: t("hostHub.state.queueIdle"), tone: "plain" };
  const running = [snapshot.running, snapshot.runningLight].filter(Boolean).length;
  const parts = [t("hostHub.state.queue", { running, waiting: snapshot.waiting.length })];
  if (snapshot.paused) parts.push(t("hostHub.state.queuePaused"));
  return { text: parts.join(" · "), tone: snapshot.paused ? "warn" : "plain" };
});

const state = computed((): StateRow[] => [
  { id: "protect", ...protectRow.value },
  { id: "audit", ...auditRow.value },
  { id: "attacks", ...attacksRow.value },
  { id: "traces", ...tracesRow.value },
  { id: "agent-queue", ...queueRow.value },
  { id: "agent", text: agentText.value, tone: trustInfo.value !== null && !!host.value?.agentAccess ? "warn" : "plain" },
]);
const iconOf = (id: HostTabId) => HOST_TABS.find((tab) => tab.id === id)?.icon;
const TONE: Record<Tone, string> = {
  plain: "text-on-surface",
  muted: "text-on-surface-muted",
  warn: "text-warning-text",
  danger: "text-danger-text",
};
const open = (tab: HostTabId) => host.value && router.push(hostTabPath(host.value.id, tab));
</script>

<template>
  <div v-if="host" class="p-6" data-testid="host-hub-overview">
    <dl class="grid grid-cols-2 gap-3 xl:grid-cols-4">
      <div v-for="fact in facts" :key="fact.id" class="min-w-0 rounded-lg border border-edge bg-surface-card p-3" :data-testid="`host-hub-fact-${fact.id}`">
        <dt class="text-overline uppercase text-on-surface-muted">{{ fact.label }}</dt>
        <dd class="mt-1 break-words text-sm" :class="fact.warn ? 'text-warning-text' : 'text-on-surface'" :data-warn="fact.warn">{{ fact.value }}</dd>
      </div>
    </dl>
    <p v-if="host.description" class="mt-4 whitespace-pre-wrap break-words text-sm text-on-surface-muted" data-testid="host-hub-description">{{ host.description }}</p>

    <!-- Состояние: то, что программа уже знает. Строка ведёт на свою вкладку. -->
    <h2 class="mb-1 mt-6 text-overline uppercase text-on-surface-muted">{{ t("hostHub.state.title") }}</h2>
    <p class="mb-2 text-xs text-on-surface-muted">{{ t("hostHub.state.hint") }}</p>
    <ul class="max-w-3xl divide-y divide-edge rounded-lg border border-edge bg-surface-card" data-testid="host-hub-state">
      <li v-for="row in state" :key="row.id">
        <button
          type="button"
          class="flex w-full items-start gap-3 px-3 py-2.5 text-left hover:bg-surface-alt"
          :data-testid="`host-hub-state-${row.id}`"
          :data-tone="row.tone"
          @click="open(row.id)"
        >
          <component :is="iconOf(row.id)" :size="16" class="mt-0.5 shrink-0 text-on-surface-muted" />
          <span class="w-40 shrink-0 text-sm text-on-surface">{{ t(`hostHub.tab.${row.id}`) }}</span>
          <span class="min-w-0 flex-1 break-words text-sm" :class="TONE[row.tone]">{{ row.text }}</span>
          <ChevronRight :size="15" class="mt-0.5 shrink-0 text-on-surface-muted" />
        </button>
      </li>
    </ul>
  </div>
</template>
