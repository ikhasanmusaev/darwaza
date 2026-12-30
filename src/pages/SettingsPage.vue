<script setup lang="ts">
import { whatsNewOpen } from "../lib/discover";
import { useRecordingsStore } from "../stores/recordings";
import { formatBytes } from "../lib/files";
import { ref, onMounted, watch } from "vue";
import { useI18n } from "vue-i18n";
import { METRICS_SETTINGS } from "../api/metrics";
import { useRoute, useRouter } from "vue-router";
import { Terminal, Globe, Monitor, Info } from "lucide-vue-next";
import { useSettingsStore } from "../stores/settings";
import { TERMINAL_THEMES } from "../lib/terminal-themes";
import { applyAppTheme } from "../lib/theme";
import { UPDATE_AUTO_KEY, availableVersion, downloadPage, installsItself, isPlainVersion } from "../lib/updateCheck";
import { EXIT_SKIP_TERMINALS_KEY } from "../lib/exitView";
import MasterPasswordSection from "../components/MasterPasswordSection.vue";
import SecretsPlaceSection from "../components/SecretsPlaceSection.vue";
import CrashReportsSection from "../components/CrashReportsSection.vue";
import AgentTrustDirsSection from "../components/AgentTrustDirsSection.vue";
import PageHeader from "../components/PageHeader.vue";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import LicensesDialog from "../components/LicensesDialog.vue";
import { errorText } from "../lib/errors";
import SyncAccountSection from "../components/SyncAccountSection.vue";
import { setLocale, type Locale } from "../i18n";
import { getVersion } from "@tauri-apps/api/app";
import { fontsApi } from "../api/settings";

const { t, locale } = useI18n();
const router = useRouter();
const route = useRoute();
const settings = useSettingsStore();

/**
 * Версия берётся у приложения, а не пишется в разметке: вписанная руками, она
 * расходится с настоящей на первом же выпуске, и человек в отчёте о сбое
 * назовёт не ту.
 */
const appVersion = ref("");
/** «Что нового» открывается и отсюда — после того, как само показалось один раз. */
function openWhatsNew() {
  whatsNewOpen.value = true;
}
const licensesOpen = ref(false);
const recordingsStore = useRecordingsStore();
// Путь и размер папки записей: не посчитались — блок так и скажет.
onMounted(() => void recordingsStore.refresh().catch(() => undefined));
const availableFonts = ref<string[]>([]);

onMounted(async () => {
  settings.ensureLoaded();
  availableFonts.value = await fontsApi.list().catch(() => []);
  // Отказ не показываем: раздел «О программе» — не то место, где стоит
  // тревожить человека сообщением об ошибке.
  appVersion.value = await getVersion().catch(() => "");
});

const fontFamily = ref("");
const fontSize = ref(14);
const terminalTheme = ref("dark-default");
const defaultKeepAlive = ref(30);
const appTheme = ref("dark");
const activeSection = ref("account");

/**
 * Раздел можно назвать в адресе (`?section=account`) — так сюда ведёт строка
 * состояния в боковой панели. Выбор раздела вручную убирает его из адреса,
 * иначе повторный переход по той же ссылке ничего бы не менял.
 */
const SECTIONS = ["account", "terminal", "ssh", "appearance", "security", "about"];
watch(
  () => route.query.section,
  (v) => {
    if (typeof v === "string" && SECTIONS.includes(v)) activeSection.value = v;
  },
  { immediate: true },
);
function selectSection(id: string) {
  activeSection.value = id;
  if (route.query.section !== undefined) void router.replace({ path: route.path });
}
const hostsProbe = ref(false);
const recordAll = ref(false);
const decisionNotify = ref(true);
/** Сверять серверы со снимком при подключении («Следы взлома»). Нет записи — включено. */
const tracesCheck = ref(true);
// Уведомления с кнопками (#319): всё выключено, пока человек не включит сам.
const notifyDetails = ref(false);
const notifyConfirm = ref(false);
const notifyConfirmLong = ref(false);
// Графики сервера (#320): частота пробы, запись истории и срок её хранения.
const metricsInterval = ref(5);
const metricsHistory = ref(true);
const metricsRetention = ref(7);
const ciNotify = ref<"all" | "failures" | "off">("failures");

function loadFromStore() {
  fontFamily.value = settings.get("terminal.font.family") ?? "JetBrains Mono";
  fontSize.value = parseInt(settings.get("terminal.font.size") ?? "14", 10);
  terminalTheme.value = settings.get("terminal.theme") ?? "dark-default";
  defaultKeepAlive.value = parseInt(settings.get("ssh.default_keep_alive") ?? "30", 10);
  appTheme.value = settings.get("app.theme") ?? "dark";
  hostsProbe.value = settings.get("hosts.probe") === "1";
  recordAll.value = settings.get("recordings.auto") === "true";
  decisionNotify.value = settings.get("notify.decision") !== "0";
  tracesCheck.value = settings.get("traces.check") !== "0";
  notifyDetails.value = settings.get("notify.details") === "1";
  // Подтверждение из уведомления имеет смысл только вместе с подробностями.
  notifyConfirm.value = notifyDetails.value && settings.get("notify.confirm") === "1";
  notifyConfirmLong.value = notifyConfirm.value && settings.get("notify.confirm_long") === "1";
  metricsInterval.value = clampInt(settings.get(METRICS_SETTINGS.interval), 2, 60, 5);
  metricsHistory.value = settings.get(METRICS_SETTINGS.history) !== "0";
  metricsRetention.value = clampInt(settings.get(METRICS_SETTINGS.retentionDays), 1, 90, 7);
  // Нет записи или незнакомое значение — «только провалы», как в ядре.
  const saved = settings.get("notify.ci");
  ciNotify.value = saved === "all" || saved === "off" ? saved : "failures";
}

watch(
  () => settings.initialized,
  (v) => {
    if (v) loadFromStore();
  },
  { immediate: true },
);

async function saveFontFamily() {
  await settings.set("terminal.font.family", fontFamily.value.trim() || "JetBrains Mono");
}

async function saveFontSize() {
  const val = Math.max(6, Math.min(72, fontSize.value));
  fontSize.value = val;
  await settings.set("terminal.font.size", String(val));
}

async function saveTerminalTheme() {
  await settings.set("terminal.theme", terminalTheme.value);
}

async function saveKeepAlive() {
  const val = Math.max(1, Math.min(3600, defaultKeepAlive.value));
  defaultKeepAlive.value = val;
  await settings.set("ssh.default_keep_alive", String(val));
}

/**
 * «Записывать все сеансы». Включение — через окно с последствиями: записи
 * лежат на диске открытым текстом. Выключение — без вопроса.
 */
const recordAllConfirm = ref(false);
const recordAllError = ref<string | null>(null);

async function saveRecordAll(on: boolean) {
  recordAllError.value = null;
  try {
    await settings.set("recordings.auto", on ? "true" : "false");
    recordAll.value = on;
  } catch (e) {
    // Не сохранилось — флажок показывает то, что действует на самом деле.
    recordAll.value = settings.get("recordings.auto") === "true";
    recordAllError.value = errorText(e);
  }
}

/**
 * Флажок показывает только сохранённое значение: сам от щелчка он не
 * переключается ни в одну сторону. Сохранилось — `recordAll` меняется, и
 * флажок вслед за ним; не сохранилось — остаётся как был. Иначе после
 * неудачного выключения он показывал бы «выключено» при идущей записи.
 */
function onRecordAllClick(event: Event) {
  event.preventDefault();
  if (recordAll.value) void saveRecordAll(false);
  else recordAllConfirm.value = true;
}

async function saveHostsProbe() {
  await settings.set("hosts.probe", hostsProbe.value ? "1" : "0");
}

async function saveNotifyDetails() {
  await settings.set("notify.details", notifyDetails.value ? "1" : "0");
  // Без подробностей подтверждать нечего: выключаем и подтверждение, и планы
  // из нескольких шагов — иначе они молча вернулись бы при следующем включении.
  if (!notifyDetails.value && notifyConfirm.value) {
    notifyConfirm.value = false;
    await saveNotifyConfirm();
  }
}

async function saveNotifyConfirm() {
  await settings.set("notify.confirm", notifyConfirm.value ? "1" : "0");
  // Выключили подтверждение — выключаем и длинные планы: иначе они молча
  // вернулись бы при следующем включении.
  if (!notifyConfirm.value && notifyConfirmLong.value) {
    notifyConfirmLong.value = false;
    await settings.set("notify.confirm_long", "0");
  }
}

async function saveNotifyConfirmLong() {
  await settings.set("notify.confirm_long", notifyConfirm.value && notifyConfirmLong.value ? "1" : "0");
}

/** Целое в границах; пусто или не число — значение по умолчанию. */
function clampInt(raw: unknown, min: number, max: number, fallback: number): number {
  const value = typeof raw === "number" ? raw : parseInt(String(raw ?? ""), 10);
  return Number.isFinite(value) ? Math.max(min, Math.min(max, Math.round(value))) : fallback;
}

async function saveMetricsInterval() {
  metricsInterval.value = clampInt(metricsInterval.value, 2, 60, 5);
  await settings.set(METRICS_SETTINGS.interval, String(metricsInterval.value));
}

async function saveMetricsHistory() {
  await settings.set(METRICS_SETTINGS.history, metricsHistory.value ? "1" : "0");
}

async function saveMetricsRetention() {
  metricsRetention.value = clampInt(metricsRetention.value, 1, 90, 7);
  await settings.set(METRICS_SETTINGS.retentionDays, String(metricsRetention.value));
}

async function saveCiNotify() {
  await settings.set("notify.ci", ciNotify.value);
}

async function saveTracesCheck() {
  await settings.set("traces.check", tracesCheck.value ? "1" : "0");
}

async function saveDecisionNotify() {
  await settings.set("notify.decision", decisionNotify.value ? "1" : "0");
}

// Тему меняют и из боковой панели: выбор здесь должен показывать то же самое.
watch(
  () => settings.get("app.theme"),
  (v) => {
    appTheme.value = v ?? "dark";
  },
);

async function saveAppTheme() {
  await settings.set("app.theme", appTheme.value);
  applyAppTheme(appTheme.value);
}

/**
 * Язык интерфейса. После удаления дропдауна из сайдбара сменить его можно было
 * только через командную палитру (Ctrl+K) — неочевидно, поэтому селектор живёт здесь.
 * Значение хранит сам `setLocale`: localStorage для окна и настройка `app.locale`
 * для ядра (язык системных уведомлений).
 */
const language = ref<Locale>(locale.value as Locale);

/**
 * Возвращать ли вкладки при запуске (#145).
 *
 * По умолчанию включено: человек закрывает приложение с четырьмя открытыми
 * серверами и ждёт увидеть их снова. Выключается для тех, кому каждый запуск
 * важно начинать с чистого листа.
 */
const restoreTabs = ref(settings.get("session.restore_tabs") === "true");

/**
 * Проверка обновлений (#164).
 *
 * Скачивает и ставит только эта кнопка. Узнать о новой версии программа может
 * и сама, раз в сутки (`lib/updateCheck.ts`), но лишь сообщает о ней.
 *
 * Скачанное обновление проверяется подписью — ключ зашит в приложение при
 * сборке. Подменённый файл не установится, даже если подменить и сам сервер.
 */
type UpdateState = "idle" | "checking" | "downloading" | "none" | "failed" | "ready" | "manual";
const updateState = ref<UpdateState>("idle");
const updateMessage = ref("");

async function checkForUpdates() {
  updateState.value = "checking";
  updateMessage.value = t("settings.updateChecking");
  try {
    const { check } = await import("@tauri-apps/plugin-updater");
    const update = await check();

    if (!update) {
      updateState.value = "none";
      updateMessage.value = t("settings.updateNone");
      return;
    }

    if (!isPlainVersion(update.version)) {
      await update.close();
      throw new Error("сервер обновлений назвал версию не в виде x.y.z");
    }

    if (!(await installsItself())) {
      updateState.value = "manual";
      updateMessage.value = t("settings.updateManual", { version: update.version });
      await update.close();
      return;
    }

    updateState.value = "downloading";
    updateMessage.value = t("settings.updateDownloading", { version: update.version });
    await update.downloadAndInstall();

    updateState.value = "ready";
    availableVersion.value = null;
    updateMessage.value = t("settings.updateReady");
  } catch (e) {
    updateState.value = "failed";
    // Отдельного словаря здесь нет намеренно: причин у неудачной проверки
    // немного и все они внешние — нет сети, сервер обновлений недоступен.
    updateMessage.value = t("settings.updateFailed");
    console.error("[updater]", e);
  }
}
async function openDownloadPage() {
  const { openUrl } = await import("@tauri-apps/plugin-opener");
  await openUrl(downloadPage(locale.value));
}

const updateAuto = ref(settings.get(UPDATE_AUTO_KEY) !== "0");
async function saveUpdateAuto() {
  await settings.set(UPDATE_AUTO_KEY, updateAuto.value ? "1" : "0");
}
/** Не спрашивать при выходе, если открыты только терминалы; решает по этой настройке ядро. */
const skipExitAsk = ref(settings.get(EXIT_SKIP_TERMINALS_KEY) === "true");
async function saveSkipExitAsk() {
  await settings.set(EXIT_SKIP_TERMINALS_KEY, skipExitAsk.value ? "true" : "false");
}
async function saveRestoreTabs() {
  await settings.set("session.restore_tabs", restoreTabs.value ? "true" : "false");
}
function saveLanguage() {
  setLocale(language.value);
}
</script>

<template>
  <div class="p-6">
    <PageHeader :title="t('nav.settings')" :description="t('settings.subtitle')" />

    <div class="flex items-start gap-6">
      <nav class="w-52 shrink-0 space-y-1" :aria-label="t('nav.settings')">
        <button
          v-for="section in [
            ['account', 'settings.sectionAccount'],
            ['terminal', 'settings.terminal'],
            ['ssh', 'settings.ssh'],
            ['appearance', 'settings.appearance'],
            ['security', 'settings.sectionSecurity'],
            ['about', 'settings.about'],
          ]"
          :key="section[0]"
          type="button"
          class="w-full px-3 h-9 rounded-r8 text-left text-body"
          :class="
            activeSection === section[0]
              ? 'bg-surface-alt text-on-surface font-semibold'
              : 'text-on-surface-muted hover:bg-surface-alt hover:text-on-surface'
          "
          :aria-current="activeSection === section[0] ? 'page' : undefined"
          @click="selectSection(section[0])"
        >
          {{ t(section[1]) }}
        </button>
      </nav>

      <div class="flex-1 min-w-0">
        <div v-show="activeSection === 'account'">
          <SyncAccountSection />
        </div>

    <!-- Terminal settings -->
    <section v-show="activeSection === 'terminal'" class="bg-surface-card border border-edge rounded-lg p-4 mb-4">
      <div class="flex items-center gap-2 mb-4">
        <Terminal :size="18" class="text-on-surface-muted" />
        <h3 class="text-sm font-medium text-on-surface">{{ t("settings.terminal") }}</h3>
      </div>

      <div class="grid grid-cols-1 sm:grid-cols-2 gap-4">
        <div>
          <label class="block text-xs text-on-surface-muted mb-1">{{
            t("settings.terminalFont")
          }}</label>
          <input
            v-model="fontFamily"
            type="text"
            list="system-fonts"
            class="w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent"
            @blur="saveFontFamily"
            @keydown.enter="saveFontFamily"
          />
          <datalist id="system-fonts">
            <option v-for="font in availableFonts" :key="font" :value="font" />
          </datalist>
        </div>
        <div>
          <label class="block text-xs text-on-surface-muted mb-1">{{
            t("settings.terminalFontSize")
          }}</label>
          <input
            v-model.number="fontSize"
            type="number"
            min="6"
            max="72"
            class="w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent"
            @blur="saveFontSize"
            @keydown.enter="saveFontSize"
          />
        </div>
        <div>
          <label class="block text-xs text-on-surface-muted mb-1">{{
            t("settings.terminalTheme")
          }}</label>
          <select
            v-model="terminalTheme"
            class="w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent"
            @change="saveTerminalTheme"
          >
            <option v-for="t in TERMINAL_THEMES" :key="t.id" :value="t.id">
              {{ t.label }}
            </option>
          </select>
        </div>
      </div>
    </section>

    <!-- SSH settings -->
    <section v-show="activeSection === 'ssh'" class="bg-surface-card border border-edge rounded-lg p-4 mb-4">
      <div class="flex items-center gap-2 mb-4">
        <Globe :size="18" class="text-on-surface-muted" />
        <h3 class="text-sm font-medium text-on-surface">{{ t("settings.ssh") }}</h3>
      </div>

      <div class="grid grid-cols-1 sm:grid-cols-2 gap-4">
        <div>
          <label class="block text-xs text-on-surface-muted mb-1">{{
            t("settings.defaultKeepAlive")
          }}</label>
          <input
            v-model.number="defaultKeepAlive"
            type="number"
            min="1"
            max="3600"
            class="w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent"
            @blur="saveKeepAlive"
            @keydown.enter="saveKeepAlive"
          />
          <p class="text-xs text-on-surface-muted mt-1">{{ t("settings.defaultKeepAliveHint") }}</p>
        </div>
      </div>

      <label class="mt-4 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input
          v-model="hostsProbe"
          type="checkbox"
          data-testid="hosts-probe"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveHostsProbe"
        />
        <span class="min-w-0">{{ t("settings.hostsProbe") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted">{{ t("settings.hostsProbeHint") }}</p>

      <!-- Записи сеансов: отдельного экрана нет, всё общее о них — здесь. -->
      <h4 class="mt-5 mb-1 text-xs font-medium text-on-surface">{{ t("settings.recordingsTitle") }}</h4>
      <p class="text-xs text-on-surface-muted break-words" data-testid="settings-recordings-folder">
        <span v-if="recordingsStore.dir" class="font-mono break-all">{{ recordingsStore.dir }}</span>
        <template v-if="recordingsStore.dir"> · </template>
        <span v-if="recordingsStore.totalBytes !== null" data-testid="recordings-folder-size">{{ t("recordings.folderSize", { size: formatBytes(recordingsStore.totalBytes) }) }}</span>
        <span v-else data-testid="recordings-folder-size-unknown">{{ t("recordings.folderSizeUnknown") }}</span>
        {{ t("recordings.keptHint") }}
      </p>
      <p class="mt-1 text-xs text-on-surface-muted">
        {{ t("settings.recordingsWhere") }}
        <!-- Записи удалённых и переименованных серверов в истории не видны: полный список — здесь. -->
        <RouterLink to="/recordings" class="text-accent-text hover:underline" data-testid="settings-recordings-all">{{ t("settings.recordingsAll") }}</RouterLink>
      </p>
      <label class="mt-3 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input
          :checked="recordAll"
          type="checkbox"
          data-testid="record-all"
          class="accent-accent mt-0.5 shrink-0"
          @click="onRecordAllClick"
        />
        <span class="min-w-0">{{ t("settings.recordAll") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted">{{ t("settings.recordAllHint") }}</p>
      <p v-if="recordAllError" class="mt-1 text-xs text-danger-text" data-testid="record-all-error">{{ recordAllError }}</p>
      <ConfirmDialog
        :open="recordAllConfirm"
        :title="t('settings.recordAllConfirmTitle')"
        :description="t('settings.recordAllConfirmText')"
        :confirm-label="t('settings.recordAllConfirmYes')"
        :cancel-label="t('form.cancel')"
        @update:open="(v: boolean) => (recordAllConfirm = v)"
        @confirm="saveRecordAll(true)"
      />

      <label class="mt-4 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input
          v-model="decisionNotify"
          type="checkbox"
          data-testid="decision-notify"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveDecisionNotify"
        />
        <span class="min-w-0">{{ t("settings.decisionNotify") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted">{{ t("settings.decisionNotifyHint") }}</p>

      <!-- «Следы взлома»: тихая сверка сервера со снимком при подключении. -->
      <label class="mt-4 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input v-model="tracesCheck" type="checkbox" data-testid="traces-check-all" class="accent-accent mt-0.5 shrink-0" @change="saveTracesCheck" />
        <span class="min-w-0">{{ t("settings.tracesCheck") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted">{{ t("settings.tracesCheckHint") }}</p>

      <!-- Уведомления с кнопками (#319): три выключенных переключателя. -->
      <label class="mt-4 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input v-model="notifyDetails" type="checkbox" data-testid="notify-details" class="accent-accent mt-0.5 shrink-0" @change="saveNotifyDetails" />
        <span class="min-w-0">{{ t("settings.notifyDetails") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted" data-testid="notify-details-hint">{{ t("settings.notifyDetailsHint") }}</p>

      <label class="mt-3 ml-6 flex items-start gap-2 text-sm text-on-surface" :class="notifyDetails ? 'cursor-pointer' : 'opacity-50'">
        <input
          v-model="notifyConfirm"
          type="checkbox"
          :disabled="!notifyDetails"
          data-testid="notify-confirm"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveNotifyConfirm"
        />
        <span class="min-w-0">{{ t("settings.notifyConfirm") }}</span>
      </label>
      <p class="mt-1 ml-6 text-xs text-on-surface-muted" data-testid="notify-confirm-hint">{{ t("settings.notifyConfirmHint") }}</p>

      <label class="mt-3 ml-12 flex items-start gap-2 text-sm text-on-surface" :class="notifyConfirm ? 'cursor-pointer' : 'opacity-50'">
        <input
          v-model="notifyConfirmLong"
          type="checkbox"
          :disabled="!notifyConfirm"
          data-testid="notify-confirm-long"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveNotifyConfirmLong"
        />
        <span class="min-w-0">{{ t("settings.notifyConfirmLong") }}</span>
      </label>
      <p class="mt-1 ml-12 text-xs text-on-surface-muted" data-testid="notify-confirm-long-hint">{{ t("settings.notifyConfirmLongHint") }}</p>
      <!-- Графики сервера (#320) -->
      <h4 class="mt-5 mb-2 text-xs font-medium text-on-surface">{{ t("settings.metricsTitle") }}</h4>
      <div class="grid grid-cols-1 sm:grid-cols-2 gap-4">
        <div>
          <label class="block text-xs text-on-surface-muted mb-1" for="metrics-interval">{{ t("settings.metricsInterval") }}</label>
          <input
            id="metrics-interval"
            v-model.number="metricsInterval"
            type="number"
            min="2"
            max="60"
            data-testid="metrics-interval"
            class="w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent"
            @blur="saveMetricsInterval"
            @keydown.enter="saveMetricsInterval"
          />
          <p class="text-xs text-on-surface-muted mt-1">{{ t("settings.metricsIntervalHint") }}</p>
        </div>
        <div>
          <label class="block text-xs text-on-surface-muted mb-1" for="metrics-retention">{{ t("settings.metricsRetention") }}</label>
          <input
            id="metrics-retention"
            v-model.number="metricsRetention"
            type="number"
            min="1"
            max="90"
            :disabled="!metricsHistory"
            data-testid="metrics-retention"
            class="w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent disabled:opacity-50"
            @blur="saveMetricsRetention"
            @keydown.enter="saveMetricsRetention"
          />
          <p class="text-xs text-on-surface-muted mt-1">{{ t("settings.metricsRetentionHint") }}</p>
        </div>
      </div>
      <label class="mt-3 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input
          v-model="metricsHistory"
          type="checkbox"
          data-testid="metrics-history"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveMetricsHistory"
        />
        <span class="min-w-0">{{ t("settings.metricsHistory") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted">{{ t("settings.metricsHistoryHint") }}</p>
      <!-- Уведомления о сборках CI (#183) -->
      <label class="mt-4 block text-sm text-on-surface" for="ci-notify">{{ t("settings.ciNotify") }}</label>
      <select
        id="ci-notify"
        v-model="ciNotify"
        data-testid="ci-notify"
        class="mt-1 max-w-full bg-surface-card border border-edge rounded px-3 py-1.5 text-sm focus:outline-none focus:border-accent"
        @change="saveCiNotify"
      >
        <option value="all">{{ t("settings.ciNotifyAll") }}</option>
        <option value="failures">{{ t("settings.ciNotifyFailures") }}</option>
        <option value="off">{{ t("settings.ciNotifyOff") }}</option>
      </select>
      <p class="mt-1 text-xs text-on-surface-muted">{{ t("settings.ciNotifyHint") }}</p>
    </section>

    <!-- Application theme -->
    <section v-show="activeSection === 'appearance'" class="bg-surface-card border border-edge rounded-lg p-4 mb-4">
      <div class="flex items-center gap-2 mb-4">
        <Monitor :size="18" class="text-on-surface-muted" />
        <h3 class="text-sm font-medium text-on-surface">{{ t("settings.appearance") }}</h3>
      </div>

      <div class="flex flex-wrap gap-x-4 gap-y-2 mb-4">
        <label class="flex items-center gap-2 text-sm text-on-surface cursor-pointer">
          <input
            v-model="appTheme"
            type="radio"
            value="dark"
            data-testid="settings-theme-dark"
            class="accent-accent"
            @change="saveAppTheme"
          />
          {{ t("settings.themeDark") }}
        </label>
        <label class="flex items-center gap-2 text-sm text-on-surface cursor-pointer">
          <input
            v-model="appTheme"
            type="radio"
            value="light"
            data-testid="settings-theme-light"
            class="accent-accent"
            @change="saveAppTheme"
          />
          {{ t("settings.themeLight") }}
        </label>
      </div>

      <div class="max-w-xs">
        <label class="block text-xs text-on-surface-muted mb-1">{{ t("settings.language") }}</label>
        <select
          v-model="language"
          data-testid="language-select"
          class="w-full bg-surface-input border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent"
          @change="saveLanguage"
        >
          <option value="uz">O'zbekcha</option>
          <option value="ru">Русский</option>
          <option value="en">English</option>
          <option value="kk">Қазақша</option>
          <option value="ky">Кыргызча</option>
          <option value="tr">Türkçe</option>
        </select>
      </div>

      <!-- Восстановление вкладок (#145). Отступ и подсказка — как у остальных
           флажков настроек: подсказка отдельным абзацем, а не блоком внутри
           строчного элемента, иначе она не переносилась и упиралась в край. -->
      <label class="mt-4 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input
          v-model="restoreTabs"
          type="checkbox"
          data-testid="restore-tabs"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveRestoreTabs"
        />
        <span class="min-w-0">{{ t("settings.restoreTabs") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted break-words" data-testid="restore-tabs-hint">
        {{ t("settings.restoreTabsHint") }}
      </p>

      <label class="mt-4 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input
          v-model="skipExitAsk"
          type="checkbox"
          data-testid="exit-skip-terminals"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveSkipExitAsk"
        />
        <span class="min-w-0">{{ t("settings.exitSkipTerminals") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted break-words" data-testid="exit-skip-terminals-hint">
        {{ t("settings.exitSkipTerminalsHint") }}
      </p>
    </section>

    <div v-show="activeSection === 'security'">
      <SecretsPlaceSection />
      <MasterPasswordSection />
      <AgentTrustDirsSection />
    </div>

    <!-- About -->
    <section v-show="activeSection === 'about'" class="bg-surface-card border border-edge rounded-lg p-4">
      <div class="flex items-center gap-2 mb-2">
        <Info :size="18" class="text-on-surface-muted" />
        <h3 class="text-sm font-medium text-on-surface">{{ t("settings.about") }}</h3>
      </div>
      <p class="text-xs text-on-surface-muted mb-3">Darwaza v{{ appVersion }}</p>

      <button
        type="button"
        data-testid="whats-new-open"
        class="mb-3 mr-2 text-sm px-3 py-1.5 rounded border border-edge hover:bg-surface-alt"
        @click="openWhatsNew"
      >
        {{ t("discover.whatsNewOpen") }}
      </button>

      <!-- Проверка обновлений (#164) -->
      <button
        type="button"
        data-testid="check-updates"
        class="text-sm px-3 py-1.5 rounded border border-edge hover:bg-surface-alt disabled:opacity-50"
        :disabled="updateState === 'checking' || updateState === 'downloading'"
        @click="checkForUpdates"
      >
        {{ availableVersion ? t("settings.updateTo", { version: availableVersion }) : t("settings.checkUpdates") }}
      </button>

      <button
        type="button"
        data-testid="licenses-open"
        class="ml-2 text-sm px-3 py-1.5 rounded border border-edge hover:bg-surface-alt"
        @click="licensesOpen = true"
      >
        {{ t("settings.licenses") }}
      </button>
      <LicensesDialog v-model:open="licensesOpen" />

      <p
        v-if="updateMessage"
        data-testid="update-status"
        class="text-xs text-on-surface-muted mt-2"
      >
        {{ updateMessage }}
      </p>
      <button
        v-if="updateState === 'manual'"
        type="button"
        data-testid="update-download-page"
        class="mt-2 text-sm px-3 py-1.5 rounded border border-edge hover:bg-surface-alt"
        @click="openDownloadPage"
      >
        {{ t("settings.updateOpenPage") }}
      </button>

      <label class="mt-4 flex items-start gap-2 text-sm text-on-surface cursor-pointer">
        <input
          v-model="updateAuto"
          type="checkbox"
          data-testid="update-auto"
          class="accent-accent mt-0.5 shrink-0"
          @change="saveUpdateAuto"
        />
        <span class="min-w-0">{{ t("settings.updateAuto") }}</span>
      </label>
      <p class="mt-1 text-xs text-on-surface-muted break-words">{{ t("settings.updateAutoHint") }}</p>
    </section>
    <!-- Сбор отчётов о сбоях — настройка; сами отчёты лежат на экране «Журналы». -->
    <div v-show="activeSection === 'about'" class="mt-4">
      <CrashReportsSection part="setting" />
    </div>
      </div>
    </div>
  </div>
</template>
