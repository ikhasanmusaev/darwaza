<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute } from "vue-router";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { Loader2 } from "lucide-vue-next";
import LockedConfirmDialog from "../../components/LockedConfirmDialog.vue";
import ProtectSudoDialog from "../../components/ProtectSudoDialog.vue";
import TraceFindingCard from "../../components/TraceFindingCard.vue";
import { tracesApi, type TraceFinding, type TracesResult } from "../../api/traces";
import { useHostsStore } from "../../stores/hosts";
import { errorText } from "../../lib/errors";
import { useFeedShown } from "../../lib/feedShown";
import { NEED_SUDO, errorCode, kindGroup, noteTraces, shownTraces, splitCode, tracesIncomplete, whatKey } from "../../lib/tracesView";

/**
 * «Следы взлома»: что на сервере изменилось со времени снимка.
 *
 * Правила экрана (ревью безопасности):
 * - всё с сервера пишет возможный взломщик: только текстом, слева направо,
 *   моноширинно, без ссылок и подсказок с этим текстом;
 * - «не проверено», «проверено частично», «не разобрано» — отдельными
 *   строками; слов «чисто» и «безопасно» в текстах нет;
 * - принять можно одну находку или отмеченные, кнопки «принять всё» нет; окно
 *   перечисляет каждую, фокус на «Отмена», замок от случайного щелчка — в
 *   обработчике;
 * - обычная и полная проверки не убирают с экрана непринятое друг у друга:
 *   находки другого вида стоят рядом отдельным блоком;
 * - сверка не удалась или сменился ключ сервера — сказано прямо, прежние
 *   находки остаются на экране;
 * - агенту эти данные не показываются.
 */
const { t, locale } = useI18n();
const feedShown = useFeedShown();
const route = useRoute();
const hosts = useHostsStore();

const hostId = computed(() => Number(route.params.id));
const host = computed(() => hosts.getHost(hostId.value));

/** Последние сверки, давшие итог: полная (под root) и обычная. */
const lastFull = ref<TracesResult | null>(null);
const lastPlain = ref<TracesResult | null>(null);
const shown = computed(() => shownTraces({ full: lastFull.value, plain: lastPlain.value }));
/** Показанный итог: его находки отмечают и принимают. */
const result = computed(() => shown.value.main);
/** Обычная сверка рядом прошла позже показанной полной. */
const otherIsLater = computed(() => (shown.value.other?.checkedAt ?? 0) > (result.value?.checkedAt ?? 0));
/** Последняя сверка не удалась или упёрлась в смену ключа: об этом сказано поверх прежних находок. */
const problem = ref<TracesResult | null>(null);
const running = ref<"plain" | "full" | null>(null);
const error = ref<string | null>(null);
/** Находки, отмеченные галочками для принятия. */
const selected = ref<string[]>([]);

function show(next: TracesResult) {
  if (next.hostId !== hostId.value) return;
  if (next.status === "failed" || next.status === "key_changed") {
    problem.value = next;
    return;
  }
  // О смене ключа, найденной проверкой другого вида, эта ничего не говорит.
  if (problem.value?.status !== "key_changed" || problem.value.full === next.full) problem.value = null;
  if (next.full) lastFull.value = next;
  else lastPlain.value = next;
}
// Отмеченное, чего в показанном итоге нет, отмеченным не остаётся.
watch(result, (now) => {
  selected.value = selected.value.filter((id) => now?.findings.some((finding) => finding.id === id));
});

// ── Свой выключатель сервера ───────────────────────────────────────────────
/** `null` — «как в настройках». */
const pref = ref<boolean | null>(null);
const prefKnown = ref(false);
const effective = ref<boolean | null>(null);
const prefError = ref<string | null>(null);
const prefValue = computed(() => (pref.value === null ? "general" : pref.value ? "on" : "off"));

async function loadPref(id: number) {
  prefKnown.value = false;
  try {
    const [own, now] = await Promise.all([tracesApi.hostPref(id), tracesApi.enabled(id)]);
    if (id !== hostId.value) return;
    pref.value = own;
    effective.value = now;
    prefKnown.value = true;
  } catch (e) {
    prefError.value = errorText(e);
  }
}

async function onPref(event: Event) {
  const value = (event.target as HTMLSelectElement).value;
  const id = hostId.value;
  prefError.value = null;
  try {
    await tracesApi.setHost(id, value === "general" ? null : value === "on");
  } catch (e) {
    prefError.value = errorText(e);
  }
  await loadPref(id);
}

// ── Загрузка и события ─────────────────────────────────────────────────────
let unlisten: UnlistenFn | null = null;
let disposed = false;
onMounted(async () => {
  const stop = await tracesApi.onResult(show);
  if (disposed) stop();
  else unlisten = stop;
});
onBeforeUnmount(() => {
  disposed = true;
  unlisten?.();
});

watch(
  hostId,
  async (id) => {
    lastFull.value = null;
    lastPlain.value = null;
    problem.value = null;
    error.value = null;
    selected.value = [];
    void loadPref(id);
    try {
      // Последние итоги из памяти ядра: сервер при открытии вкладки не читается.
      const last = await tracesApi.findings(id);
      const both = [last.full, last.plain].flatMap((item) => (item ? [item] : []));
      both.sort((a, b) => a.checkedAt - b.checkedAt).forEach(show);
    } catch (e) {
      error.value = errorText(e);
    }
  },
  { immediate: true },
);

// ── Сверка ─────────────────────────────────────────────────────────────────
const sudoOpen = ref(false);
/** Что ждёт пароля: полная сверка, новый снимок или принятие отмеченного. */
let sudoFor: "check" | "rebase" | string[] = "check";

async function run(full: boolean, sudoPassword?: string) {
  if (running.value) return;
  const id = hostId.value;
  running.value = full ? "full" : "plain";
  error.value = null;
  try {
    const next = full ? await tracesApi.checkFull(id, sudoPassword) : await tracesApi.check(id);
    show(next);
    noteTraces(next, host.value?.name ?? `#${id}`, true);
  } catch (e) {
    if (full && sudoPassword === undefined && errorCode(e) === NEED_SUDO) {
      sudoFor = "check";
      sudoOpen.value = true;
    } else error.value = errorText(e);
  } finally {
    running.value = null;
  }
}

function onSudo(password: string | null) {
  sudoOpen.value = false;
  if (!password) return;
  if (sudoFor === "check") void run(true, password);
  else if (sudoFor === "rebase") void rebase(password);
  // Пароль спрашивают только у находок полной проверки: пока окно открыто,
  // итог на экране могла сменить тихая сверка без root.
  else void accept(sudoFor, true, password);
}

// ── Ключ сервера сменился: снять снимок заново ─────────────────────────────
const rebaseOpen = ref(false);
async function rebase(sudoPassword?: string) {
  rebaseOpen.value = false;
  if (running.value) return;
  const id = hostId.value;
  if (problem.value?.status !== "key_changed") return;
  // Охват — тот, что у проверки, упёршейся в смену ключа: у обычного снимка и
  // у снимка под sudo ключ сервера записан отдельно. Пароль спрашивают только
  // у полной: пока окно открыто, итог могла сменить тихая сверка без root.
  const full = sudoPassword !== undefined || problem.value.full;
  running.value = full ? "full" : "plain";
  error.value = null;
  try {
    // Не удалось — `show` оставит прежние находки и скажет об этом.
    show(await tracesApi.rebase(id, full, sudoPassword));
  } catch (e) {
    if (full && sudoPassword === undefined && errorCode(e) === NEED_SUDO) {
      sudoFor = "rebase";
      sudoOpen.value = true;
    } else error.value = errorText(e);
  } finally {
    running.value = null;
  }
}

// ── Первый снимок ──────────────────────────────────────────────────────────
const reviewing = ref(false);
async function markReviewed() {
  if (reviewing.value) return;
  reviewing.value = true;
  error.value = null;
  try {
    await tracesApi.review(hostId.value);
    // Ядро отмечает оба снимка сервера, обычный и под root.
    if (lastFull.value) lastFull.value = { ...lastFull.value, reviewed: true };
    if (lastPlain.value) lastPlain.value = { ...lastPlain.value, reviewed: true };
  } catch (e) {
    error.value = errorText(e);
  } finally {
    reviewing.value = false;
  }
}

// ── Принять как своё ───────────────────────────────────────────────────────
function toggle(id: string, on: boolean) {
  selected.value = on ? [...selected.value, id] : selected.value.filter((item) => item !== id);
}
/** Находки, о которых спрашивает окно; `null` — окно закрыто. */
const asking = ref<TraceFinding[] | null>(null);
/** Они из полной проверки (под root). */
let askingFull = false;
const accepting = ref(false);
const askingKey = computed(() => (asking.value ? asking.value.map((finding) => finding.id).join(" ") : undefined));
/**
 * Ключ сервера сменился: сервер, возможно, не тот, а принятие перечитало бы
 * именно его. Находки остаются на экране, принимать их нельзя.
 */
const keyChanged = computed(() => problem.value?.status === "key_changed");

function ask(from: TracesResult, ids: string[]) {
  if (keyChanged.value) return;
  const list = from.findings.filter((finding) => ids.includes(finding.id));
  if (list.length === 0) return;
  askingFull = from.full;
  asking.value = list;
}
/** Замок проверило окно; здесь — только само принятие. */
function confirmAccept() {
  if (!asking.value || accepting.value) return;
  const ids = asking.value.map((finding) => finding.id);
  asking.value = null;
  void accept(ids, askingFull);
}

/** `full` — найденное под root перечитывается тоже под root: иначе принять его нечем. */
async function accept(ids: string[], full: boolean, sudoPassword?: string) {
  if (accepting.value || keyChanged.value) return;
  const id = hostId.value;
  accepting.value = true;
  error.value = null;
  try {
    show(await tracesApi.accept(id, ids, full, sudoPassword));
    selected.value = selected.value.filter((item) => !ids.includes(item));
  } catch (e) {
    if (full && sudoPassword === undefined && errorCode(e) === NEED_SUDO) {
      sudoFor = ids;
      sudoOpen.value = true;
    } else error.value = errorText(e);
  } finally {
    accepting.value = false;
  }
}

// ── Показ ──────────────────────────────────────────────────────────────────
const time = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale.value);
const findings = computed(() => result.value?.findings ?? []);
const incomplete = computed(() => result.value !== null && tracesIncomplete(result.value));

const NOT_CHECKED = ["passwd", "keys", "sudoers", "ports", "cron", "sshd", "preload"];
/** «ключи входа» или «ключи входа: <пользователь>» — хвост показывается как текст сервера. */
function notCheckedParts(code: string): { label: string; tail: string | null } {
  const { source, rest } = splitCode(code);
  const kind = source ?? rest;
  return { label: NOT_CHECKED.includes(kind) ? t(`traces.notChecked.${kind}`) : kind, tail: source === null ? null : rest };
}
const PARTIAL = ["passwd", "keys", "sudoers", "sshd", "cron"];
function partialParts(code: string): { label: string; tail: string } {
  const { source, rest } = splitCode(code);
  if (source === null) return { label: t("traces.partialKind.other"), tail: rest };
  return { label: t(`traces.partialKind.${PARTIAL.includes(source) ? source : "other"}`), tail: rest };
}
const NOT_COVERED: Record<string, string> = {
  "cron.hourly": "cronHourly",
  "cron.daily": "cronDaily",
  "cron.weekly": "cronWeekly",
  "user crontabs": "userCrontabs",
  "systemd user units": "userUnits",
  "rc.local": "rcLocal",
  "shell profiles": "shellProfiles",
  "other users keys without sudo": "otherUsersKeys",
  "unit contents": "unitContents",
};
const notCoveredText = (code: string) => (NOT_COVERED[code] ? t(`traces.notCovered.${NOT_COVERED[code]}`) : code);
const REASONS = ["session_lost", "timeout", "incomplete", "truncated", "unexpected"];
const reasonText = (code: string | null) => t(`traces.reason.${code && REASONS.includes(code) ? code : "other"}`);
</script>

<template>
  <div v-if="host" class="max-w-3xl p-6" data-testid="traces-page">
    <h2 class="mb-1 text-lg font-semibold">{{ t("hostHub.tab.traces") }}</h2>
    <p class="mb-2 text-sm text-on-surface-muted">{{ t("traces.intro") }}</p>
    <p class="mb-4 rounded-r8 border border-edge bg-surface-alt px-3 py-2 text-xs text-on-surface-muted" data-testid="server-says">
      {{ t("traces.serverSays") }}
    </p>

    <div class="mb-4 flex flex-wrap items-center gap-2">
      <button
        type="button"
        data-testid="traces-check"
        class="inline-flex items-center gap-1.5 rounded-r8 bg-accent px-3 py-1.5 text-sm font-medium text-on-accent hover:bg-accent-hover disabled:opacity-50"
        :disabled="running !== null || accepting"
        @click="run(false)"
      >
        <Loader2 v-if="running === 'plain'" :size="14" class="animate-spin" />
        {{ t("traces.check") }}
      </button>
      <button
        type="button"
        data-testid="traces-check-full"
        class="inline-flex items-center gap-1.5 rounded-r8 border border-edge bg-surface-card px-3 py-1.5 text-sm text-on-surface hover:bg-surface-alt disabled:opacity-50"
        :disabled="running !== null || accepting"
        @click="run(true)"
      >
        <Loader2 v-if="running === 'full'" :size="14" class="animate-spin" />
        {{ t("traces.checkFull") }}
      </button>
      <span v-if="running || accepting" class="text-xs text-on-surface-muted" data-testid="traces-running">{{ t("traces.running") }}</span>
      <span v-else-if="result" class="text-xs text-on-surface-muted" data-testid="traces-checked-at">
        {{ t("traces.checkedAt", { time: time(result.checkedAt) }) }} ·
        {{ t(result.full ? "traces.withRoot" : "traces.withoutRoot") }}
        <template v-if="result.takenAt !== null"> · {{ t("traces.snapshotAt", { time: time(result.takenAt) }) }}</template>
      </span>
    </div>

    <p v-if="error" role="alert" class="mb-4 rounded-r8 bg-danger-soft px-3 py-2 text-sm text-danger-text" data-testid="traces-error">
      {{ error }}
    </p>

    <!-- Сверка не удалась или сменился ключ: сказано прямо; прежние находки ниже остаются. -->
    <section
      v-if="problem"
      role="alert"
      class="mb-4 rounded-r8 border border-danger/50 bg-danger-soft px-3 py-2 text-sm text-danger-text"
      data-testid="traces-problem"
      :data-status="problem.status"
    >
      <p>
        {{ problem.status === "key_changed" ? t("traces.keyChanged") : t("traces.failed", { reason: reasonText(problem.reason) }) }}
      </p>
      <p v-if="findings.length > 0" class="mt-1 text-xs text-on-surface" data-testid="traces-kept">
        {{ t(problem.status === "key_changed" ? "traces.keptOldKey" : "traces.keptOld") }}
      </p>
      <button
        v-if="problem.status === 'key_changed'"
        type="button"
        data-testid="traces-rebase-open"
        class="mt-2 rounded-r6 border border-danger/50 bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
        :disabled="running !== null || accepting"
        @click="rebaseOpen = true"
      >
        {{ t("traces.rebase") }}
      </button>
    </section>

    <p v-if="!result && !problem && !running" class="text-sm text-on-surface-muted" data-testid="traces-never">{{ t("traces.never") }}</p>

    <template v-if="result">
      <!-- Первый снимок: он не говорит, что сервер был в порядке. -->
      <section
        v-if="result.status === 'first_snapshot' || !shown.reviewed"
        class="mb-4 rounded-r8 border border-warning/50 bg-warning-soft p-3"
        data-testid="traces-first"
        :data-reviewed="shown.reviewed"
      >
        <h3 class="text-sm font-semibold text-warning-text">{{ t("traces.firstTitle") }}</h3>
        <p class="mt-1 text-sm text-on-surface">{{ t("traces.firstBody") }}</p>
        <p class="mt-1 text-xs text-on-surface">{{ t("traces.firstLook") }}</p>
        <div v-if="!shown.reviewed" class="mt-2 flex flex-wrap items-center gap-2">
          <p class="min-w-0 flex-1 text-xs font-semibold text-warning-text" data-testid="traces-first-unreviewed">
            {{ t("traces.firstUnreviewed") }}
          </p>
          <button
            type="button"
            data-testid="traces-first-review"
            class="rounded-r6 border border-warning bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
            :disabled="reviewing"
            @click="markReviewed"
          >
            {{ t("traces.firstReview") }}
          </button>
        </div>
      </section>

      <!-- Итог обычной сверки рядом с полной: он ничего не убирает ниже, и полная не убирает его находок. -->
      <section
        v-if="shown.other"
        class="mb-4 rounded-r8 border border-edge bg-surface-alt p-3"
        data-testid="traces-other"
        :data-when="otherIsLater ? 'later' : 'earlier'"
      >
        <h3 class="text-sm font-semibold text-on-surface">
          {{ t(otherIsLater ? "traces.laterTitle" : "traces.earlierTitle", { time: time(shown.other.checkedAt) }) }}
        </h3>
        <p class="mt-1 text-xs text-on-surface-muted" data-testid="traces-other-note">
          <template v-if="!otherIsLater">{{ t("traces.earlierFound", { count: shown.extra.length }) }}</template>
          <template v-else-if="shown.extra.length > 0">{{ t("traces.laterFound", { count: shown.extra.length }) }}</template>
          <template v-else>{{ t(tracesIncomplete(shown.other) ? "traces.laterNonePart" : "traces.laterNone") }}</template>
        </p>
        <ul v-if="shown.extra.length > 0" class="mt-2 space-y-2" data-testid="traces-other-findings">
          <TraceFindingCard
            v-for="finding in shown.extra"
            :key="finding.id"
            :finding="finding"
            :disabled="accepting || running !== null || keyChanged"
            @accept="shown.other && ask(shown.other, [finding.id])"
          />
        </ul>
      </section>

      <!-- Пусто — это «отличий не найдено», а при неполной проверке и того меньше. -->
      <p
        v-if="findings.length === 0 && shown.extra.length === 0 && result.status === 'compared'"
        class="mb-4 rounded-r8 border border-edge bg-surface-card px-3 py-2 text-sm text-on-surface"
        data-testid="traces-none"
        :data-incomplete="incomplete"
      >
        {{ t(incomplete ? "traces.noneIncomplete" : "traces.none") }}
      </p>

      <section v-if="findings.length > 0" class="mb-4" data-testid="traces-findings">
        <div class="mb-2 flex flex-wrap items-center gap-2">
          <h3 class="min-w-0 flex-1 text-sm font-semibold text-on-surface">
            {{ t(result.status === "first_snapshot" ? "traces.initialTitle" : "traces.findingsTitle", { count: findings.length }) }}
          </h3>
          <button
            type="button"
            data-testid="traces-accept-selected"
            class="rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
            :disabled="selected.length === 0 || accepting || running !== null || keyChanged"
            @click="result && ask(result, selected)"
          >
            {{ t("traces.acceptSelected", { count: selected.length }) }}
          </button>
        </div>
        <ul class="space-y-2">
          <TraceFindingCard
            v-for="finding in findings"
            :key="finding.id"
            :finding="finding"
            :selected="selected.includes(finding.id)"
            :disabled="accepting || running !== null || keyChanged"
            @select="(on: boolean) => toggle(finding.id, on)"
            @accept="result && ask(result, [finding.id])"
          />
        </ul>
      </section>

      <section v-if="result.gone.length > 0" class="mb-4 rounded-r8 border border-edge bg-surface-card p-3" data-testid="traces-gone">
        <h3 class="text-sm font-semibold text-on-surface">{{ t("traces.goneTitle") }}</h3>
        <ul class="mt-1 space-y-0.5">
          <li v-for="item in result.gone" :key="item.id" class="flex items-baseline gap-2 text-xs">
            <span class="shrink-0 text-on-surface-muted">{{ t(`traces.group.${kindGroup(item.kind)}`) }}</span>
            <code dir="ltr" class="min-w-0 break-all font-mono text-on-surface [unicode-bidi:bidi-override]">{{ item.subject }}</code>
          </li>
        </ul>
      </section>

      <!-- «Не проверено» никогда не выглядит как пройдено. -->
      <section
        v-if="incomplete"
        class="mb-4 rounded-r8 border border-warning/50 bg-warning-soft p-3"
        data-testid="traces-not-checked"
      >
        <template v-if="result.notChecked.length > 0">
          <h3 class="text-sm font-semibold text-warning-text">{{ t("traces.notCheckedTitle") }}</h3>
          <ul class="mt-1 list-disc space-y-0.5 pl-5 text-xs text-on-surface">
            <li v-for="code in result.notChecked" :key="code" data-testid="traces-not-checked-item">
              {{ notCheckedParts(code).label }}<template v-if="notCheckedParts(code).tail !== null">:
                <code dir="ltr" class="break-all font-mono [unicode-bidi:bidi-override]">{{ notCheckedParts(code).tail }}</code>
              </template>
            </li>
          </ul>
        </template>
        <template v-if="result.partial.length > 0">
          <h3 class="mt-2 text-sm font-semibold text-warning-text">{{ t("traces.partialTitle") }}</h3>
          <ul class="mt-1 list-disc space-y-0.5 pl-5 text-xs text-on-surface">
            <li v-for="code in result.partial" :key="code" data-testid="traces-partial-item">
              {{ partialParts(code).label }}:
              <code dir="ltr" class="break-all font-mono [unicode-bidi:bidi-override]">{{ partialParts(code).tail }}</code>
            </li>
          </ul>
        </template>
        <p v-if="result.unparsed > 0" class="mt-2 text-xs text-on-surface" data-testid="traces-unparsed">
          {{ t("traces.unparsed", { count: result.unparsed }) }}
        </p>
      </section>

      <section class="mb-4 rounded-r8 border border-edge bg-surface-card p-3" data-testid="traces-not-covered">
        <h3 class="text-sm font-semibold text-on-surface">{{ t("traces.notCoveredTitle") }}</h3>
        <ul class="mt-1 list-disc space-y-0.5 pl-5 text-xs text-on-surface-muted">
          <li v-for="code in result.notCovered" :key="code">{{ notCoveredText(code) }}</li>
        </ul>
      </section>
    </template>

    <!-- Сверка при подключении: своя настройка сервера. -->
    <section class="rounded-r8 border border-edge bg-surface-card p-3" data-testid="traces-pref">
      <label class="flex flex-wrap items-center gap-2 text-sm text-on-surface">
        <span class="min-w-0 flex-1">{{ t("traces.prefTitle") }}</span>
        <select
          data-testid="traces-pref-select"
          class="rounded-r6 border border-edge bg-surface px-2 py-1 text-sm text-on-surface"
          :value="prefValue"
          :disabled="!prefKnown"
          @change="onPref"
        >
          <option value="general">{{ t("traces.prefGeneral") }}</option>
          <option value="on">{{ t("traces.prefOn") }}</option>
          <option value="off">{{ t("traces.prefOff") }}</option>
        </select>
      </label>
      <p v-if="prefKnown && effective !== null" class="mt-1 text-xs text-on-surface-muted" data-testid="traces-pref-now" :data-on="effective">
        {{ t(effective ? "traces.prefNowOn" : "traces.prefNowOff") }}
      </p>
      <p class="mt-1 text-xs text-on-surface-muted">{{ t("traces.prefHint") }}</p>
      <p v-if="feedShown" class="mt-1 text-xs text-on-surface-muted" data-testid="traces-pref-feed">
        {{ t("traces.prefFeed", { off: t("traces.prefOff") }) }}
      </p>
      <p v-if="prefError" role="alert" class="mt-1 text-xs text-danger-text" data-testid="traces-pref-error">{{ prefError }}</p>
    </section>

    <!-- Принять как своё: каждая находка названа, фокус на отказе, Enter не подтверждает. -->
    <LockedConfirmDialog
      :lock-key="askingKey"
      testid="traces-accept"
      :title="t('traces.acceptTitle', { count: asking?.length ?? 0 })"
      :description="t('traces.acceptBody')"
      :confirm-label="t('traces.acceptConfirm', { count: asking?.length ?? 0 })"
      :cancel-label="t('form.cancel')"
      @confirm="confirmAccept"
      @cancel="asking = null"
    >
      <ul class="mt-3 max-h-56 space-y-1.5 overflow-auto" data-testid="traces-accept-list">
        <li v-for="finding in asking ?? []" :key="finding.id" class="text-xs" data-testid="traces-accept-item">
          <span class="font-semibold text-on-surface">{{ t(`traces.what.${whatKey(finding)}`) }}</span>
          <code dir="ltr" class="mt-0.5 block break-all font-mono text-on-surface-muted [unicode-bidi:bidi-override]">{{ finding.subject }}</code>
        </li>
      </ul>
      <p class="mt-3 text-xs text-on-surface-muted">{{ t("traces.acceptReread") }}</p>
    </LockedConfirmDialog>

    <!-- Снять снимок заново: самое сильное действие вкладки — тем же окном с замком. -->
    <LockedConfirmDialog
      :lock-key="rebaseOpen ? 'rebase' : undefined"
      testid="traces-rebase"
      :title="t('traces.rebaseTitle')"
      :description="t('traces.rebaseBody')"
      :confirm-label="t('traces.rebase')"
      :cancel-label="t('form.cancel')"
      @confirm="rebase()"
      @cancel="rebaseOpen = false"
    >
      <p class="mt-3 text-xs text-on-surface-muted" data-testid="traces-rebase-red">{{ t("traces.rebaseRed") }}</p>
    </LockedConfirmDialog>

    <ProtectSudoDialog
      :open="sudoOpen"
      :title="t('protect.sudo.title')"
      :description="t('traces.sudoBody')"
      :confirm-label="t('protect.sudo.continue')"
      needs-password
      @update:open="(value: boolean) => (sudoOpen = value)"
      @confirm="onSudo"
    />
  </div>
</template>
