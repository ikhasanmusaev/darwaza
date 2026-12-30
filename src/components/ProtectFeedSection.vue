<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { TriangleAlert } from "lucide-vue-next";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { feedApi, onFeedFound, type FeedHostCheck, type FeedMatch, type FeedStatus } from "../api/feed";
import { settingsApi } from "../api/settings";
import { errorText } from "../lib/errors";
import { feedFixOf, forgetFeedFix } from "../lib/feedFixRuns";
import { groupMatches, noteManualCheck } from "../lib/feedView";
import { hostHasProtectRun } from "../lib/protectRuns";
import FeedFixPanel from "./FeedFixPanel.vue";

/**
 * Лента важных уязвимостей в «Защите» сервера.
 *
 * Без ключей ленты в сборке раздела нет вовсе: его не ставит страница
 * (`lib/feedShown.ts`).
 *
 * Правила экрана:
 * - это «лента важного», а не полный список: слов «уязвимостей нет», «чисто»,
 *   «сервер в безопасности» здесь нет и быть не должно;
 * - «не сверяли», «сверить не удалось» и «совпадений не найдено» — три разных
 *   текста; то, что сравнить не вышло, стоит рядом с итогом и не прячется;
 * - имя пакета и версия пришли с сервера: только текстом, моноширинно,
 *   слева направо, без ссылок и подсказок с этим текстом;
 * - открытие экрана сервер не читает: берётся только то, что программа уже
 *   знает. Читают его кнопка и сверка ядра при подключении, и о ней прямо
 *   сказано у флажка;
 * - агента на этом экране нет; «Исправить» — у пакета, у которого есть обычное
 *   исправление, кроме ядра Linux (план и запуск — `FeedFixPanel`).
 */
const props = defineProps<{ hostId: number; hostName: string }>();
const { t, locale } = useI18n();

const SETTING = "feed.enabled";

const status = ref<FeedStatus | null>(null);
const statusError = ref<string | null>(null);
/** Чем кончилось скачивание при открытии: нужны только отказ и сбой. */
const refreshCode = ref<string | null>(null);
const result = ref<FeedHostCheck | null>(null);
const checking = ref(false);
const checkError = ref<string | null>(null);
const toggling = ref(false);

/** Открытие экрана: состояние ленты, скачивание (ядро само решает, пора ли) и последний итог. */
async function load() {
  const forHost = props.hostId;
  statusError.value = null;
  refreshCode.value = null;
  checkError.value = null;
  result.value = null;
  // Вернулись на страницу, а установка идёт или кончилась: панель стоит там же.
  opened.value = feedFixOf(forHost)?.origin ?? null;
  try {
    let next = await feedApi.status();
    if (next.enabled) {
      const code = await feedApi.refresh();
      if (forHost !== props.hostId) return;
      refreshCode.value = code;
      if (code === "updated") next = await feedApi.status();
    }
    const last = await feedApi.hostResult(forHost);
    if (forHost !== props.hostId) return;
    status.value = next;
    result.value = last;
  } catch (e) {
    if (forHost !== props.hostId) return;
    statusError.value = errorText(e);
  }
}
watch(() => props.hostId, load);

// Сверка при подключении прошла, пока экран открыт: показываем её итог, иначе
// число здесь разошлось бы с числом в уведомлении.
let stopFound: UnlistenFn | null = null;
let gone = false;
onMounted(async () => {
  void load();
  const stop = await onFeedFound(async (found) => {
    const forHost = props.hostId;
    if (found.hostId !== forHost) return;
    try {
      const last = await feedApi.hostResult(forHost);
      if (forHost === props.hostId && !checking.value) result.value = last;
    } catch (err) {
      if (forHost === props.hostId) checkError.value = errorText(err);
    }
  });
  if (gone) stop();
  else stopFound = stop;
});
onBeforeUnmount(() => {
  gone = true;
  stopFound?.();
});

async function toggle() {
  if (!status.value || toggling.value) return;
  toggling.value = true;
  statusError.value = null;
  try {
    await settingsApi.set(SETTING, status.value.enabled ? "false" : "true");
    await load();
  } catch (e) {
    statusError.value = errorText(e);
  } finally {
    toggling.value = false;
  }
}

async function check() {
  if (checking.value) return;
  const forHost = props.hostId;
  checking.value = true;
  checkError.value = null;
  try {
    const next = await feedApi.checkHost(forHost);
    if (forHost !== props.hostId) return;
    result.value = next;
    noteManualCheck(next, props.hostName);
  } catch (e) {
    if (forHost === props.hostId) checkError.value = errorText(e);
  } finally {
    checking.value = false;
  }
}

/** Что показать вместо ленты: `ready` — лента включена. */
const mode = computed<"loading" | "off" | "ready">(() => {
  if (!status.value) return "loading";
  if (!status.value.enabled) return "off";
  return "ready";
});

const dateTime = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale.value);
const dateOnly = (seconds: number) => new Date(seconds * 1000).toLocaleDateString(locale.value);

const feedLine = computed(() => {
  const s = status.value;
  if (!s) return "";
  if (s.state === "none" || s.issuedAt === null) return t("protect.feed.feedNone");
  if (s.state === "expired") {
    return t("protect.feed.feedExpired", { time: dateTime(s.expiresAt ?? s.issuedAt) });
  }
  if (s.state === "stale") return t("protect.feed.feedStale", { time: dateTime(s.issuedAt) });
  return t("protect.feed.feedFresh", { time: dateTime(s.issuedAt), count: s.items });
});
const feedBad = computed(() => status.value?.state === "stale" || status.value?.state === "expired");

// Названия источников и систем — имена собственные, не переводятся.
const SOURCE_NAMES: Record<string, string> = {
  "debian-tracker": "Debian Security Tracker",
  "ubuntu-osv": "Ubuntu OSV",
  "cisa-kev": "CISA KEV",
};
const RELEASE_NAMES: Record<string, string> = {
  "ubuntu-22.04": "Ubuntu 22.04",
  "ubuntu-24.04": "Ubuntu 24.04",
  "debian-12": "Debian 12",
  "debian-13": "Debian 13",
};
const staleSources = computed(() =>
  (result.value?.sources.length ? result.value.sources : (status.value?.sources ?? []))
    .filter((s) => s.stale)
    .map((s) => ({ id: s.id, name: SOURCE_NAMES[s.id] ?? s.id, time: dateTime(s.fetchedAt) })),
);

const report = computed(() => (result.value?.status === "ok" ? result.value.report : null));
const matches = computed<FeedMatch[]>(() => report.value?.matches ?? []);
const groups = computed(() => groupMatches(matches.value));
/** Числа ядра, те же, что в уведомлении: пакеты, а не CVE. */
const updates = computed(() => report.value?.fixable ?? 0);
const updatesKev = computed(() => report.value?.fixableKev ?? 0);
const attacked = computed(() => report.value?.attackedNoFix ?? 0);

// ── «Исправить»: на сервер — один открытый план и одна установка ──────────
const opened = ref<string | null>(null);
const fixRun = computed(() => feedFixOf(props.hostId));
/** Под каким пакетом стоит панель: идущая установка важнее открытого плана. */
const panelAt = computed(() => fixRun.value?.origin ?? opened.value);
/** Пакета в списке уже нет (сверили снова), а установка есть: панель — отдельно. */
const panelAlone = computed(() => panelAt.value !== null && !groups.value.some((g) => g.source === panelAt.value));
/** Установка идёт или её итог неизвестен: другую не начинаем. */
const fixUnsettled = computed(() => {
  const run = fixRun.value;
  return !!run && (!run.done || run.done.outcome === "connectionLost");
});
const busy = computed(() => fixUnsettled.value || hostHasProtectRun(props.hostId));

/**
 * Установка кончилась: ядро уже сверило сервер заново. Берём этот итог, чтобы
 * закрытое не осталось в списке. Запись в центре меняет `noteFixDone`.
 */
watch(
  () => fixRun.value?.done,
  async (done) => {
    if (!done || done.kind !== "fix" || done.outcome === "connectionLost") return;
    const forHost = props.hostId;
    try {
      const last = await feedApi.hostResult(forHost);
      if (forHost !== props.hostId || !last || checking.value) return;
      if (last.checkedAt === result.value?.checkedAt) return;
      result.value = last;
    } catch (e) {
      if (forHost === props.hostId) checkError.value = errorText(e);
    }
  },
);

function openFix(source: string) {
  if (busy.value) return;
  forgetFeedFix(props.hostId);
  opened.value = source;
}
function recheck() {
  opened.value = null;
  void check();
}

/** Почему сервер не сверен: свой текст на каждый ответ ядра. */
const notDone = computed(() => {
  const r = result.value;
  if (!r || r.status === "ok") return "";
  if (r.status === "off") return t("protect.feed.result.off");
  if (r.status === "no_feed") return t("protect.feed.result.noFeed");
  if (r.status === "expired") return t("protect.feed.result.expired");
  if (r.status === "unsupported") return t("protect.feed.result.unsupported");
  if (r.reason === "session_lost") return t("protect.feed.result.failedSession");
  if (r.reason === "timeout") return t("protect.feed.result.failedTimeout");
  if (r.reason === "too_big") return t("protect.feed.result.failedTooBig");
  return t("protect.feed.result.failedUnexpected");
});

/** Дата той ленты, по которой сверяли: она в самом итоге, а не в нынешнем состоянии ленты. */
const emptyLine = computed(() => {
  const issued = result.value?.feedIssuedAt;
  return issued === null || issued === undefined
    ? t("protect.feed.noneNoDate")
    : t("protect.feed.none", { date: dateOnly(issued) });
});
</script>

<template>
  <section class="mt-6" data-testid="feed-section" :data-mode="mode">
    <h3 class="text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.feed.title") }}</h3>
    <p class="mt-1 text-xs text-on-surface-muted">{{ t("protect.feed.intro") }}</p>

    <p v-if="statusError" class="mt-2 text-xs text-danger-text" data-testid="feed-status-error">
      {{ t("protect.feed.statusError", { error: statusError }) }}
    </p>

    <template v-if="status">
      <label class="mt-3 flex items-center gap-2 text-sm text-on-surface cursor-pointer">
        <input
          type="checkbox"
          class="accent-accent"
          :checked="status.enabled"
          :disabled="toggling || fixUnsettled"
          data-testid="feed-toggle"
          @change="toggle"
        />
        {{ t("protect.feed.toggle") }}
      </label>
      <p class="mt-1 text-xs text-on-surface-faint" data-testid="feed-privacy">{{ t("protect.feed.privacy") }}</p>
      <p class="mt-1 text-xs text-on-surface-faint" data-testid="feed-auto">
        {{ t("protect.feed.auto", { tab: t("hostHub.tab.traces"), off: t("traces.prefOff") }) }}
      </p>

      <p v-if="mode === 'off'" class="mt-3 text-xs text-on-surface-muted" data-testid="feed-off">
        {{ t("protect.feed.off") }}
      </p>

      <template v-else>
        <p
          class="mt-3 text-xs"
          :class="feedBad ? 'text-warning-text' : 'text-on-surface-muted'"
          data-testid="feed-state"
          :data-state="status.state"
        >
          {{ feedLine }}
        </p>
        <!-- Отказ принять скачанное — отдельный текст: это не «сеть не ответила». -->
        <p v-if="refreshCode === 'rejected'" class="mt-1 text-xs text-danger-text" data-testid="feed-refresh-rejected">
          {{ t("protect.feed.refreshRejected") }}
        </p>
        <p v-else-if="refreshCode === 'failed'" class="mt-1 text-xs text-warning-text" data-testid="feed-refresh-failed">
          {{ t("protect.feed.refreshFailed") }}
        </p>
        <p
          v-for="source in staleSources"
          :key="source.id"
          class="mt-1 text-xs text-warning-text"
          data-testid="feed-source-stale"
        >
          {{ t("protect.feed.sourceStale", { source: source.name, time: source.time }) }}
        </p>

        <div class="mt-3 flex flex-wrap items-center gap-3">
          <button
            type="button"
            class="rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
            :disabled="checking"
            data-testid="feed-check"
            @click="check"
          >
            {{ t("protect.feed.check") }}
          </button>
          <span v-if="checking" class="text-xs text-on-surface-muted" role="status" data-testid="feed-checking">
            {{ t("protect.feed.checking") }}
          </span>
        </div>
        <p class="mt-1 text-xs text-on-surface-faint">{{ t("protect.feed.checkHint") }}</p>

        <p v-if="checkError" class="mt-2 text-xs text-danger-text" data-testid="feed-check-error">
          {{ t("protect.feed.checkError", { error: checkError }) }}
        </p>

        <!-- Три состояния раздельно: не сверяли / сверить не удалось / итог сверки. -->
        <p v-if="!result" class="mt-3 text-xs text-on-surface-muted" data-testid="feed-not-checked">
          {{ t("protect.feed.notChecked") }}
        </p>
        <div
          v-else-if="result.status !== 'ok'"
          class="mt-3 flex items-start gap-2 rounded-r8 border border-warning/50 bg-warning-soft px-3 py-2 text-xs text-warning-text"
          data-testid="feed-not-done"
          :data-status="result.status"
        >
          <TriangleAlert :size="14" class="mt-0.5 shrink-0" />
          <div class="min-w-0 flex-1">
            <p>{{ notDone }}</p>
            <p class="mt-0.5" data-testid="feed-not-done-at">{{ t("protect.feed.triedAt", { time: dateTime(result.checkedAt) }) }}</p>
            <p v-if="result.auto" class="mt-0.5" data-testid="feed-auto-checked">{{ t("protect.feed.autoChecked") }}</p>
          </div>
        </div>

        <div v-else-if="report" class="mt-3" data-testid="feed-result">
          <p class="text-xs text-on-surface-muted" data-testid="feed-checked-at">
            {{
              t("protect.feed.checkedAt", {
                time: dateTime(result.checkedAt),
                release: RELEASE_NAMES[result.release ?? ""] ?? result.release ?? "",
              })
            }}
          </p>
          <p v-if="result.auto" class="mt-0.5 text-xs text-on-surface-muted" data-testid="feed-auto-checked">
            {{ t("protect.feed.autoChecked") }}
          </p>
          <p class="mt-0.5 text-xs text-on-surface-muted" data-testid="feed-apt">
            {{
              result.aptUpdatedAt === null
                ? t("protect.feed.aptUnknown")
                : t("protect.feed.aptAt", { time: dateTime(result.aptUpdatedAt) })
            }}
          </p>
          <p v-if="result.feedState === 'stale'" class="mt-0.5 text-xs text-warning-text" data-testid="feed-stale-used">
            {{ t("protect.feed.staleUsed") }}
          </p>

          <p v-if="matches.length === 0" class="mt-2 text-sm text-on-surface" data-testid="feed-none">
            {{ emptyLine }}
          </p>
          <template v-else>
            <p class="mt-2 text-sm font-medium text-on-surface" data-testid="feed-found">
              {{ updates > 0 ? t("protect.feed.found", { count: updates }) : t("protect.feed.foundNoUpdates") }}
            </p>
            <p v-if="updatesKev > 0" class="mt-0.5 text-xs text-danger-text" data-testid="feed-found-kev">
              {{ t("protect.feed.foundKev", { count: updatesKev }) }}
            </p>
            <p class="mt-0.5 text-xs text-on-surface-muted" data-testid="feed-matches-total">
              {{ t("protect.feed.matchesTotal", { count: matches.length }) }}
            </p>
            <p v-if="attacked > 0" class="mt-0.5 text-xs text-danger-text" data-testid="feed-attacked-no-fix">
              {{ t("protect.feed.attackedNoFix", { count: attacked }) }}
            </p>
            <p v-if="busy" class="mt-0.5 text-xs text-on-surface-muted" data-testid="feed-fix-busy">{{ t("protect.feed.fix.busy") }}</p>
            <!-- Список — по исходным пакетам: одно обновление закрывает сразу несколько CVE. -->
            <ul class="mt-2 space-y-1.5">
              <li
                v-for="group in groups"
                :key="group.source"
                class="rounded-r8 border border-edge bg-surface-card px-3 py-2"
                data-testid="feed-group"
                :data-fixable="group.fixable"
              >
                <p class="flex flex-wrap items-center gap-x-1.5 text-xs text-on-surface-muted">
                  <span class="font-mono text-sm text-on-surface" dir="ltr" data-testid="feed-group-source">{{ group.source }}</span>
                  ·
                  <span data-testid="feed-group-installed">
                    {{ t("protect.feed.installed") }}
                    <span class="font-mono" dir="ltr">{{ group.installed.join(", ") }}</span>
                  </span>
                  <!-- Ядро Linux — только текст; нет обычного исправления — кнопки тоже нет. -->
                  <button
                    v-if="group.fixable && !group.kernel && panelAt !== group.source"
                    type="button"
                    class="ml-auto rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-50"
                    :disabled="busy || checking"
                    data-testid="feed-fix"
                    @click="openFix(group.source)"
                  >
                    {{ t("protect.feed.fix.button") }}
                  </button>
                </p>
                <p v-if="group.kernel" class="mt-0.5 text-xs text-warning-text" data-testid="feed-group-kernel">
                  {{ t("protect.feed.kernel") }}
                </p>
                <ul class="mt-1.5 space-y-1">
                  <li
                    v-for="match in group.matches"
                    :key="match.cve"
                    class="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-on-surface-muted"
                    data-testid="feed-match"
                  >
                    <span class="font-mono text-on-surface" dir="ltr" data-testid="feed-match-cve">{{ match.cve }}</span>
                    <span
                      v-if="match.kev"
                      class="rounded-r6 border border-danger/40 bg-danger-soft px-1.5 py-0.5 text-[11px] text-danger-text"
                      data-testid="feed-match-kev"
                    >
                      {{ t("protect.feed.kev") }}
                    </span>
                    <span
                      v-if="match.severity"
                      class="rounded-r6 border border-edge px-1.5 py-0.5 text-[11px]"
                      data-testid="feed-match-severity"
                    >
                      {{ t(`protect.feed.severity.${match.severity}`) }}
                    </span>
                    <span v-if="match.fixed !== null" data-testid="feed-match-fixed">
                      {{ t("protect.feed.fixed") }}
                      <span class="font-mono" dir="ltr">{{ match.fixed }}</span>
                    </span>
                    <span v-else data-testid="feed-match-no-fix">{{ t("protect.feed.noFix") }}</span>
                    <span v-if="match.pro" class="text-warning-text" data-testid="feed-match-pro">{{ t("protect.feed.pro") }}</span>
                  </li>
                </ul>
                <FeedFixPanel
                  v-if="panelAt === group.source"
                  :key="`${hostId}:${group.source}`"
                  :host-id="hostId"
                  :host-name="hostName"
                  :source="group.source"
                  :checking="checking"
                  :checked-at="result.checkedAt"
                  @close="opened = null"
                  @recheck="recheck"
                />
              </li>
            </ul>
            <p class="mt-2 text-xs text-on-surface-muted" data-testid="feed-whole-source">
              {{ t("protect.feed.wholeSource") }}
            </p>
          </template>

          <!-- Что сравнить не вышло — рядом с итогом: «не найдено» без этого выглядело бы как «проверено всё». -->
          <ul
            v-if="
              report.cannotCompare > 0 ||
              report.unparsed > 0 ||
              report.truncated ||
              !report.kernelKnown ||
              report.kernelVariantUnmatched
            "
            class="mt-2 space-y-0.5 rounded-r8 border border-warning/50 bg-warning-soft px-3 py-2 text-xs text-warning-text"
            data-testid="feed-gaps"
          >
            <li v-if="report.truncated" data-testid="feed-truncated">{{ t("protect.feed.truncated") }}</li>
            <li v-if="report.cannotCompare > 0" data-testid="feed-cannot-compare">
              {{ t("protect.feed.cannotCompare", { count: report.cannotCompare }) }}
            </li>
            <li v-if="report.unparsed > 0" data-testid="feed-unparsed">
              {{ t("protect.feed.unparsed", { count: report.unparsed }) }}
            </li>
            <li v-if="!report.kernelKnown" data-testid="feed-kernel-unknown">{{ t("protect.feed.kernelUnknown") }}</li>
            <li v-if="report.kernelVariantUnmatched" data-testid="feed-kernel-variant">
              {{ t("protect.feed.kernelVariant") }}
            </li>
          </ul>
        </div>

        <FeedFixPanel
          v-if="panelAlone && panelAt !== null"
          :key="`${hostId}:alone:${panelAt}`"
          :host-id="hostId"
          :host-name="hostName"
          :source="panelAt"
          :checking="checking"
          :checked-at="result?.checkedAt ?? null"
          @close="opened = null"
          @recheck="recheck"
        />

        <!-- Постоянные строки: видны при любом итоге. -->
        <p class="mt-3 text-xs text-on-surface-faint" data-testid="feed-not-covered">
          {{ t("protect.feed.notCovered") }}
        </p>
        <p class="mt-1 text-xs text-on-surface-faint" data-testid="feed-server-says">{{ t("traces.serverSays") }}</p>
      </template>
    </template>
  </section>
</template>
