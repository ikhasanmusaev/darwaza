<script setup lang="ts">
import { ref, computed, onMounted, onBeforeUnmount } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  Settings,
  Key,
  FolderOpen,
  Terminal,
  Play,
  Network,
  Compass,
  Laptop,
  Server,
  ArrowLeftRight,
  Moon,
  Sun,
  ChevronRight,
  ShieldCheck,
  TriangleAlert,
  Fingerprint,
  ScrollText,
} from "lucide-vue-next";
import { getVersion } from "@tauri-apps/api/app";
import { useSessionsStore } from "../stores/sessions";
import { useSftpStore } from "../stores/sftp";
import { useSnippetsStore } from "../stores/snippets";
import { useSyncStore } from "../stores/sync";
import { useSettingsStore } from "../stores/settings";
import { useHostsStore } from "../stores/hosts";
import { useAgentTrustStore } from "../stores/agent_trust";
import { openTrustDialog, trustTimeLeft } from "../lib/agentTrustUi";
import { applyAppTheme } from "../lib/theme";
import type { Snippet } from "../api/snippets";
import { errorText } from "../lib/errors";
import GateMark from "./GateMark.vue";
import NewDot from "./NewDot.vue";
import { anyUnseen } from "../lib/discover";

const { t } = useI18n();
const router = useRouter();
const sessionsStore = useSessionsStore();
const sftp = useSftpStore();
const snippetsStore = useSnippetsStore();
const syncStore = useSyncStore();
const syncLabel = computed(() =>
  syncStore.status?.signedIn && syncStore.auto ? t("nav.syncOn") : t("nav.syncOff"),
);
const showTerminalTree = computed(() => sessionsStore.activeSessionId !== null);
const appVersion = ref("");
/**
 * Отказы синхронизации, которые снимает только человек: подмена, откат, чужой
 * отпечаток ключа. Проход при них не встаёт, так что без пометки здесь о них
 * узнал бы только тот, кто сам зашёл в настройки.
 */
const syncAlerts = computed(() => syncStore.status?.refusedAlerts ?? 0);

let unlistenSync: UnlistenFn | null = null;

function navigate(path: string) {
  sessionsStore.setActive(null);
  router.push(path);
}

/** Состояние синхронизации ведёт туда, где её включают: «Настройки» → «Аккаунт». */
function openAccount() {
  sessionsStore.setActive(null);
  router.push({ path: "/settings", query: { section: "account" } });
}

onMounted(async () => {
  // Настоящая версия приложения, а не вписанная в код.
  getVersion().then((v) => (appVersion.value = v)).catch(() => undefined);
  await snippetsStore.ensureLoaded();
  unlistenSync = await syncStore.subscribe();
});
onBeforeUnmount(() => {
  unlistenSync?.();
});

/** SFTP идёт поверх живой сессии: без неё кнопка «Fayllar» неактивна. */
const canBrowseFiles = computed(() => sessionsStore.activeSession?.status === "CONNECTED");

/* ---- Быстрая отправка сниппетов (#104) ---- */

/** Секция сниппетов имеет смысл только при живой сессии — иначе слать некуда. */
const canRunSnippets = computed(() => sessionsStore.activeSession?.status === "CONNECTED");

const snippetError = ref<string | null>(null);

async function runSnippet(s: Snippet) {
  snippetError.value = null;
  try {
    const sent = await snippetsStore.runOnActiveSession(s);
    if (!sent) snippetError.value = t("snippets.noActiveSession");
  } catch (e) {
    snippetError.value = errorText(e);
  }
}

/* ---- «Доверие на время» (#305): состояние видно с любого экрана ---- */

const hostsStore = useHostsStore();
const trust = useAgentTrustStore();
/** Строка есть, только если агенту открыт хоть один сервер или доверие уже идёт. */
const showTrust = computed(
  () => trust.list.length > 0 || !!trust.error || hostsStore.hosts.some((h) => h.agentAccess),
);
/** Состояние узнать не удалось: «выключено» здесь было бы неправдой. */
const trustUnknown = computed(() => trust.list.length === 0 && !!trust.error);
/** Один сервер — имя и остаток срока; несколько — их число и ближайший срок. */
const trustLabel = computed(() => {
  if (trustUnknown.value) return t("trust.sidebarUnknown");
  if (trust.list.length === 0) return t("trust.sidebarOff");
  const soonest = trust.list.reduce((a, b) => (a.expiresAt <= b.expiresAt ? a : b));
  const who =
    trust.list.length === 1
      ? (hostsStore.hosts.find((h) => h.id === soonest.hostId)?.name ?? `#${soonest.hostId}`)
      : t("trust.sidebarMany", { n: trust.list.length });
  return `${t("trust.sidebarOn")} · ${who} · ${trustTimeLeft(soonest.expiresAt, trust.now)}`;
});

/* ---- Тема: тот же ключ настройки, что и в «Настройках» ---- */

const settings = useSettingsStore();
const THEMES = [
  { id: "dark", icon: Moon, label: "settings.themeDark" },
  { id: "light", icon: Sun, label: "settings.themeLight" },
] as const;
type ThemeId = (typeof THEMES)[number]["id"];
const theme = computed<ThemeId>(() => (settings.get("app.theme") === "light" ? "light" : "dark"));
const themeError = ref<string | null>(null);
const themeButtons = ref<HTMLButtonElement[]>([]);

async function setTheme(id: ThemeId) {
  if (id === theme.value) return;
  themeError.value = null;
  try {
    await settings.set("app.theme", id);
    applyAppTheme(id);
  } catch (e) {
    themeError.value = errorText(e);
  }
}

/** Стрелки переключают вариант и переносят фокус, как в группе радиокнопок. */
function onThemeArrow(step: number) {
  const i = THEMES.findIndex((x) => x.id === theme.value);
  const next = (i + step + THEMES.length) % THEMES.length;
  themeButtons.value[next]?.focus();
  void setTheme(THEMES[next].id);
}
</script>

<template>
  <aside class="w-[232px] shrink-0 bg-surface-sidebar border-r border-edge flex flex-col">
    <div class="h-14 px-4 border-b border-edge-subtle flex items-center gap-2.5">
      <GateMark :size="21" />
      <h1 class="text-logo text-on-surface">{{ t("app.title") }}</h1>
      <span v-if="appVersion" class="ml-auto text-[11px] text-on-surface-muted" data-testid="app-version">v{{ appVersion }}</span>
    </div>

    <nav class="flex-1 overflow-y-auto px-3 py-3">
      <!-- Режим терминала: только то, что относится к открытой сессии. Хосты
           открывают на странице «Hostlar» (двойной клик по строке). -->
      <section v-if="showTerminalTree" aria-labelledby="sidebar-session">
        <div id="sidebar-session" class="h-7 px-2 flex items-center text-overline uppercase text-on-surface-muted">
          {{ t("nav.session") }}
        </div>
        <button
          type="button"
          data-testid="sidebar-files"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body disabled:opacity-50 disabled:cursor-not-allowed"
          :class="
            sftp.panelOpen && canBrowseFiles
              ? 'bg-surface-alt font-semibold text-on-surface'
              : 'text-on-surface-muted hover:bg-surface-alt hover:text-on-surface'
          "
          :disabled="!canBrowseFiles"
          :aria-pressed="sftp.panelOpen && canBrowseFiles"
          :title="canBrowseFiles ? t('sftp.title') : t('nav.filesNeedSession')"
          @click="sftp.togglePanel()"
        >
          <FolderOpen :size="16" />
          <span>{{ t("sftp.title") }}</span>
        </button>
      </section>

      <div
        class="space-y-1"
        :class="showTerminalTree ? 'pt-3 mt-3 border-t border-edge-subtle' : ''"
      >
        <button
          type="button"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/hosts') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/hosts')"
        >
          <Server :size="16" />
          <span>{{ t("nav.hosts") }}</span>
        </button>

        <button
          type="button"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/identities') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/identities')"
        >
          <Key :size="16" />
          <span>{{ t("nav.keychain") }}</span>
        </button>

        <button
          type="button"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/snippets') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/snippets')"
        >
          <Terminal :size="16" />
          <span>{{ t("nav.snippets") }}</span>
        </button>

        <button
          type="button"
          data-testid="sidebar-sftp"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/sftp') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/sftp')"
        >
          <ArrowLeftRight :size="16" />
          <span>{{ t("nav.sftp") }}</span>
        </button>

        <button
          type="button"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/forwards') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/forwards')"
        >
          <Network :size="16" />
          <span>{{ t("nav.forwards") }}</span>
        </button>

        <button
          type="button"
          data-testid="nav-known-hosts"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/known-hosts') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/known-hosts')"
        >
          <Fingerprint :size="16" />
          <span>{{ t("knownHosts.title") }}</span>
        </button>

        <button
          type="button"
          data-testid="nav-logs"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/logs') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/logs')"
        >
          <ScrollText :size="16" />
          <span>{{ t("logs.title") }}</span>
        </button>

        <!-- Что умеет приложение и где это лежит; точка горит, пока есть неоткрытые новинки. -->
        <button
          type="button"
          data-testid="nav-features"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/features') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/features')"
        >
          <Compass :size="16" />
          <span class="flex-1">{{ t("discover.featuresTitle") }}</span>
          <NewDot v-if="anyUnseen()" />
        </button>

        <button
          type="button"
          class="w-full flex items-center gap-2.5 px-3 h-8 rounded-r8 text-left text-body text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          :class="
            $route.path.startsWith('/settings') && sessionsStore.activeSessionId === null
              ? 'bg-surface-alt font-semibold text-on-surface'
              : ''
          "
          @click="navigate('/settings')"
        >
          <Settings :size="16" />
          <span>{{ t("nav.settings") }}</span>
        </button>
      </div>

      <template v-if="canRunSnippets && snippetsStore.snippets.length > 0">
        <div class="pt-3 mt-3 border-t border-edge-subtle">
          <div class="px-2 py-1 text-overline uppercase text-on-surface-muted">
            {{ t("nav.snippets") }}
          </div>
          <p v-if="snippetError" class="px-2 py-1 text-[11px] text-danger-text">
            {{ snippetError }}
          </p>
          <div class="space-y-0.5 mt-1">
            <button
              v-for="s in snippetsStore.snippets"
              :key="s.id"
              type="button"
              class="w-full flex items-center gap-2 px-2 py-1 rounded-r8 text-left text-on-surface-muted hover:bg-surface-alt hover:text-on-surface group/snippet"
              :title="s.command"
              @click="runSnippet(s)"
            >
              <span class="truncate text-xs">{{ s.name }}</span>
              <Play :size="12" class="shrink-0 ml-auto opacity-0 group-hover/snippet:opacity-100" />
            </button>
          </div>
        </div>
      </template>
    </nav>

    <!-- Низ панели — один блок: доверие агенту, тема и состояние синхронизации. -->
    <div class="border-t border-edge-subtle p-3 space-y-1.5">
      <!-- Доверие агенту — кнопка, а не строка состояния: с подписью действия,
           рамкой и значком, чтобы её было видно и было понятно, что она нажимается. -->
      <button
        v-if="showTrust"
        type="button"
        data-testid="sidebar-trust"
        :data-active="trust.list.length > 0"
        :data-unknown="trustUnknown"
        class="group/trust w-full flex items-start gap-2.5 px-2.5 py-2 rounded-r8 border text-left outline-none focus-visible:ring-2 focus-visible:ring-accent"
        :class="
          trust.list.length > 0 || trustUnknown
            ? 'border-warning/50 bg-warning-soft text-warning-text'
            : 'border-edge bg-surface-card text-on-surface hover:bg-surface-alt'
        "
        @click="openTrustDialog()"
      >
        <ShieldCheck :size="16" class="shrink-0 mt-0.5" />
        <span class="min-w-0 flex-1 flex flex-col items-start gap-1.5">
          <span class="text-xs leading-4 font-medium tabular-nums break-words">{{ trustLabel }}</span>
          <span
            v-if="!trustUnknown"
            class="inline-flex items-center gap-1 h-6 px-2.5 rounded-r6 border text-xs font-semibold"
            :class="
              trust.list.length > 0
                ? 'border-warning/60 bg-surface-card text-on-surface'
                : 'border-accent/60 text-accent-text group-hover/trust:bg-accent-soft'
            "
            data-testid="sidebar-trust-action"
          >
            {{ trust.list.length > 0 ? t("trust.sidebarChange") : t("trust.sidebarEnable") }}
            <ChevronRight :size="12" class="shrink-0" />
          </span>
        </span>
      </button>
      <div
        role="radiogroup"
        :aria-label="t('nav.theme')"
        data-testid="sidebar-theme"
        class="grid grid-cols-2 gap-0.5 p-0.5 rounded-r8 bg-surface-alt"
        @keydown.left.prevent="onThemeArrow(-1)"
        @keydown.up.prevent="onThemeArrow(-1)"
        @keydown.right.prevent="onThemeArrow(1)"
        @keydown.down.prevent="onThemeArrow(1)"
      >
        <button
          v-for="x in THEMES"
          :key="x.id"
          ref="themeButtons"
          type="button"
          role="radio"
          :aria-checked="theme === x.id"
          :tabindex="theme === x.id ? 0 : -1"
          :data-testid="`sidebar-theme-${x.id}`"
          class="h-7 inline-flex items-center justify-center gap-1.5 rounded-r6 text-xs outline-none focus-visible:ring-2 focus-visible:ring-accent"
          :class="
            theme === x.id
              ? 'bg-surface-card text-on-surface font-semibold shadow-e1'
              : 'text-on-surface-muted hover:text-on-surface'
          "
          @click="setTheme(x.id)"
        >
          <component :is="x.icon" :size="14" />
          <span>{{ t(x.label) }}</span>
        </button>
      </div>
      <p v-if="themeError" class="mt-1 px-1 text-[11px] text-danger-text" data-testid="sidebar-theme-error">
        {{ themeError }}
      </p>
      <button
        type="button"
        data-testid="local-mode-status"
        class="group/status w-full flex items-center gap-2.5 px-2 py-1.5 rounded-r8 text-left text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
        @click="openAccount"
      >
        <Laptop :size="15" class="shrink-0" />
        <span class="min-w-0 flex-1 text-[11px] leading-4">
          {{ t("nav.localMode") }}<span v-if="syncLabel"> · {{ syncLabel }}</span>
        </span>
        <span
          v-if="syncAlerts > 0"
          role="img"
          data-testid="sidebar-sync-alerts"
          :aria-label="t('nav.syncAlerts', { count: syncAlerts })"
          :title="t('nav.syncAlerts', { count: syncAlerts })"
          class="shrink-0 inline-flex items-center gap-1 rounded-full border border-warning/40 bg-warning-soft px-1.5 py-px text-[10px] font-semibold leading-4 text-warning-text"
        >
          <TriangleAlert :size="11" aria-hidden="true" />{{ syncAlerts }}
        </span>
        <ChevronRight :size="13" class="shrink-0 opacity-50 group-hover/status:opacity-100" />
      </button>
    </div>
  </aside>
</template>
