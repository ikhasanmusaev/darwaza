<script setup lang="ts">
import { ref, computed, watch, onMounted, onBeforeUnmount } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import {
  Plus,
  Server,
  Pencil,
  Trash2,
  LogIn,
  Search,
  Folder,
  Loader2,
  Download,
  MoreHorizontal,
  ShieldCheck,
  SlidersHorizontal,
} from "lucide-vue-next";
import {
  DropdownMenuRoot,
  DropdownMenuTrigger,
  DropdownMenuPortal,
  DropdownMenuContent,
  DropdownMenuItem,
  TooltipContent,
  TooltipPortal,
  TooltipProvider,
  TooltipRoot,
  TooltipTrigger,
} from "radix-vue";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import { openTrustDialog } from "../lib/agentTrustUi";
import SshImportModal from "../components/SshImportModal.vue";
import GroupManageModal from "../components/GroupManageModal.vue";
import HostFormPanel from "../components/HostFormPanel.vue";
import CiStatusIcon from "../components/CiStatusIcon.vue";
import { useCiStore } from "../stores/ci";
import { useHostsStore } from "../stores/hosts";
import { useIdentitiesStore } from "../stores/identities";
import { useSessionsStore } from "../stores/sessions";
import { useAgentQueueStore } from "../stores/agent_queue";
import { hostsApi, type Host, type HostInput, type Reachability } from "../api/hosts";
import { errorText } from "../lib/errors";
import SortableTh from "../components/SortableTh.vue";
import HostAvatar from "../components/HostAvatar.vue";
import { loadHostSort, saveHostSort, sortHosts, toggleHostSort, type HostSortKey } from "../lib/hostSort";
import { parseTimestamp, relativeTime } from "../lib/relativeTime";
import { applySpot, markSeen, requestSpot } from "../lib/discover";
import { useSettingsStore } from "../stores/settings";
import type { HostRowStatus } from "../lib/hostSort";
import { connectionLogsApi } from "../api/connection-logs";
import { gateShown, isTyping, overlayOpen } from "../lib/gates";
import { HOLD_MS, QUICK_LIMIT, assignDigits, isSearchKey, useQuickDigits } from "../lib/quickDigits";
import { shortcutsHelpOpen } from "../lib/shortcutsHelp";

const { t, locale } = useI18n();
const router = useRouter();
const store = useHostsStore();
const identitiesStore = useIdentitiesStore();
const agentQueue = useAgentQueueStore();
const sessionsStore = useSessionsStore();
const settingsStore = useSettingsStore();
const ciStore = useCiStore();
/**
 * Что показать значком у сервера: последний известный статус его репозиториев.
 * Если их несколько, важнее провал, затем идущая сборка. Данные — из памяти
 * ядра, отдельных запросов список серверов не делает.
 */
const CI_ORDER = ["failed", "running", "queued", "manual", "cancelled", "success", "skipped", "unknown"];
function ciStatusOf(hostId: number): string | null {
  const known = ciStore.latest.filter((item) => item.hostId === hostId && item.status).map((item) => item.status as string);
  if (known.length === 0) return null;
  return [...known].sort((a, b) => CI_ORDER.indexOf(a) - CI_ORDER.indexOf(b))[0];
}
const connectError = ref<string | null>(null);
const agentError = ref<string | null>(null);

const hostToDelete = ref<Host | null>(null);
const agentHost = ref<Host | null>(null);
/** Команды с sudo, которые вернутся агенту вместе с доступом: по одной в строке. */
const agentSudoCommands = computed(() =>
  (agentHost.value?.agentSudoRead ?? "")
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== ""),
);
const importModalOpen = ref(false);
const groupManageOpen = ref(false);
const searchQuery = ref("");
const selectedGroupId = ref<number | "all">("all");
const panelOpen = ref(false);
const panelHostId = ref<number | null>(null);
const probeStates = ref<Record<number, Reachability>>({});

/** Чьё меню «⋯» открыто. Одно на список: открытие второго закрывает первое. */
/** Открывается и кнопкой «⋯», и правым щелчком по строке — меню одно и то же. */
const menuHostId = ref<number | null>(null);
function onMenuOpenChange(id: number, open: boolean) {
  if (open) menuHostId.value = id;
  else if (menuHostId.value === id) menuHostId.value = null;
}
/**
 * Меню привязано к кнопке строки. Строка уехала при прокрутке — меню закрываем,
 * иначе оно повиснет над чужой строкой.
 */
function closeMenuOnScroll(e: Event) {
  if (menuHostId.value === null) return;
  if (e.target instanceof Element && e.target.closest("[role=menu]")) return;
  // Событие прокрутки приходит и тогда, когда строка осталась на месте:
  // список дорисовался после загрузки, прокрутилось что-то постороннее. Меню,
  // только что открытое первым щелчком, от этого закрываться не должно.
  const at = menuAnchorAt(menuHostId.value);
  if (at && menuAnchor && Math.abs(at.top - menuAnchor.top) < 1 && Math.abs(at.left - menuAnchor.left) < 1) return;
  menuHostId.value = null;
}
/** Где стояла кнопка «⋯» строки, когда меню открылось. */
let menuAnchor: { top: number; left: number } | null = null;
function menuAnchorAt(id: number): { top: number; left: number } | null {
  const rect = document.querySelector(`[data-host-menu="${id}"]`)?.getBoundingClientRect();
  return rect ? { top: rect.top, left: rect.left } : null;
}
watch(menuHostId, (id) => {
  menuAnchor = id === null ? null : menuAnchorAt(id);
});
onMounted(() => window.addEventListener("scroll", closeMenuOnScroll, true));
onBeforeUnmount(() => window.removeEventListener("scroll", closeMenuOnScroll, true));

onMounted(async () => {
  await Promise.all([store.ensureLoaded(), identitiesStore.ensureLoaded(), settingsStore.ensureLoaded()]);
  // Проверка выключена — ядро не спрашиваем вовсе: в столбце будет «—».
  if (store.hosts.length === 0 || !probeOn.value) return;
  try {
    const result = await hostsApi.probe(store.hosts.map((host) => host.id));
    probeStates.value = Object.fromEntries(
      result.map((item) => [item.hostId, item.state]),
    ) as Record<number, Reachability>;
  } catch {
    probeStates.value = {};
  }
});

const filteredHosts = computed(() => {
  let result = store.hosts;

  if (selectedGroupId.value !== "all") {
    result = result.filter((h) => h.groupId === selectedGroupId.value);
  }

  const q = searchQuery.value.trim().toLowerCase();
  if (q) {
    result = result.filter(
      (h) =>
        h.name.toLowerCase().includes(q) ||
        h.hostname.toLowerCase().includes(q) ||
        h.username.toLowerCase().includes(q),
    );
  }

  return sortHosts(result, sortState.value, {
    group: (h) => store.groupName(h.groupId) || null,
    identity: (h) => (h.identityId === null ? null : (identitiesStore.getById(h.identityId)?.label ?? null)),
    status: (h) => rowStatus(h.id),
  });
});

/** Сортировка списка; выбор человека переживает перезапуск. */
const sortState = ref(loadHostSort());
function onSort(key: HostSortKey) {
  sortState.value = toggleHostSort(sortState.value, key);
  saveHostSort(sortState.value);
}

/** «5 мин назад» стареет: пересчитываем раз в полминуты, пока список открыт. */
const now = ref(Date.now());
let clock: number | undefined;
onMounted(() => {
  clock = window.setInterval(() => (now.value = Date.now()), 30_000);
});
onBeforeUnmount(() => window.clearInterval(clock));
function lastConnected(h: Host): { text: string; exact: string } | null {
  const at = parseTimestamp(h.lastConnectedAt);
  if (at === null) return null;
  return { text: relativeTime(t, at, now.value, locale.value), exact: new Date(at).toLocaleString(locale.value) };
}

function editHost(id: number) {
  panelHostId.value = id;
  panelOpen.value = true;
}

function addHost() {
  panelHostId.value = null;
  panelOpen.value = true;
}

/** Страница сервера: история, файлы, графики, защита и остальное — вкладками. */
function manageHost(id: number) {
  markSeen("hostManage");
  void router.push(`/hosts/${id}/manage`);
}

function identityName(id: number | null): string {
  return id === null ? "—" : (identitiesStore.getById(id)?.label ?? "—");
}

/** Проверка доступности включается в настройках; по умолчанию выключена. */
const probeOn = computed(() => settingsStore.get("hosts.probe") === "1");
/** Хосты, к которым в этом окне открыто подключение: известно без запросов в сеть. */
const connectedHosts = computed(() => new Set(sessionsStore.sessions.filter((s) => s.status === "CONNECTED").map((s) => s.hostId)));

/**
 * Статус строки. Открытое подключение сильнее всего и не зависит от настройки.
 * Проверка выключена — «—», а не «неизвестно»: это не сбой, проверять не просили.
 */
function rowStatus(hostId: number): HostRowStatus {
  if (connectedHosts.value.has(hostId)) return "connected";
  if (!probeOn.value) return "off";
  return probeStates.value[hostId] ?? "unknown";
}

/** «Подключён» — цвет акцента: это про окно, а не про сеть; «в сети» — зелёный. */
function statusDotClass(state: HostRowStatus): string {
  if (state === "connected") return "bg-accent";
  if (state === "reachable") return "bg-success";
  if (state === "unreachable") return "bg-on-surface-faint";
  return "bg-transparent border border-edge";
}

/** К настройке «Проверять доступность хостов», с подсветкой. */
function openProbeSetting() {
  requestSpot("hosts-probe");
  void router.push({ path: "/settings", query: { section: "ssh" } }).then(applySpot);
}

async function connectHost(id: number) {
  connectError.value = null;
  const h = store.hosts.find((x) => x.id === id);
  if (!h) return;
  try {
    await sessionsStore.open(id, h.name);
    // setActive уже произошёл внутри open() — Layout переключится автоматически.
  } catch (e) {
    connectError.value = errorText(e);
  }
}

// --- Цифры быстрого открытия и «/» ---
/** За сколько дней считаем подключения. */
const QUICK_DAYS = 7;
const digits = ref(new Map<number, string>());
/** Место под цифры слева. Не снимается, пока перечитываем: иначе строки прыгали бы. */
const digitColumn = ref(false);
/** Сколько держать мышь на цифре, чтобы появилось объяснение. */
const DIGIT_HINT_MS = 2000;
/** Мышь на цифре этого сервера: общая подсказка строки в это время молчит. */
const digitHover = ref<number | null>(null);
/**
 * Цифры раздаём при входе в библиотеку и до ухода из неё не меняем: иначе под
 * пальцем оказался бы другой сервер. Пока новые не пришли, цифр нет.
 */
async function loadDigits() {
  digits.value = new Map();
  digitHover.value = null;
  try {
    digits.value = assignDigits(await connectionLogsApi.popular(QUICK_DAYS, QUICK_LIMIT));
  } catch (e) {
    // Без цифр библиотека работает как обычно.
    console.error("hosts_popular:", e);
  }
  digitColumn.value = digits.value.size > 0;
}
onMounted(loadDigits);
// Страница остаётся смонтированной под вкладкой сервера: возврат — тоже вход.
watch(
  () => sessionsStore.activeSessionId,
  (id) => {
    if (id === null) void loadDigits();
  },
);

/** Библиотека на экране, и над ней нет ни окна, ни меню, ни вопроса. */
function libraryFree(): boolean {
  return sessionsStore.activeSessionId === null && !panelOpen.value && !gateShown.value && !overlayOpen();
}
const held = useQuickDigits({
  hostOf: (digit) => [...digits.value].find(([id, d]) => d === digit && store.getHost(id))?.[0],
  free: libraryFree,
  open: connectHost,
});
const heldName = computed(() => (held.value ? (store.getHost(held.value.hostId)?.name ?? "") : ""));

const searchInput = ref<HTMLInputElement | null>(null);
/** Где был фокус до «/»: туда его вернёт Esc. */
let beforeSearch: Element | null = null;
function onSearchKey(e: KeyboardEvent) {
  if (!isSearchKey(e) || isTyping(e.target) || !libraryFree()) return;
  e.preventDefault();
  beforeSearch = document.activeElement;
  searchInput.value?.focus();
  searchInput.value?.select();
}
function onSearchEsc() {
  if (searchQuery.value !== "") return;
  searchInput.value?.blur();
  // Поиск мог убрать строку и показать заново: это уже другой элемент.
  const row = beforeSearch?.closest<HTMLElement>("[data-host-id]")?.dataset.hostId;
  const back = beforeSearch?.isConnected || !row ? beforeSearch : document.querySelector(`[data-host-id="${row}"]`);
  if (back instanceof HTMLElement && back.isConnected) back.focus();
  beforeSearch = null;
}
onMounted(() => window.addEventListener("keydown", onSearchKey));
onBeforeUnmount(() => window.removeEventListener("keydown", onSearchKey));

function deleteHost(id: number) {
  const h = store.hosts.find((x) => x.id === id) ?? null;
  hostToDelete.value = h;
}

async function onConfirmDelete() {
  if (!hostToDelete.value) return;
  try {
    await store.removeHost(hostToDelete.value.id);
  } finally {
    hostToDelete.value = null;
  }
}

function onCancelDelete() {
  hostToDelete.value = null;
}

async function updateAgentAccess(host: Host, enabled: boolean) {
  agentError.value = null;
  const input: HostInput = {
    name: host.name,
    hostname: host.hostname,
    port: host.port,
    username: host.username,
    authMethod: host.authMethod,
    groupId: host.groupId,
    identityId: host.identityId,
    jumpHostId: host.jumpHostId,
    forwardAgent: host.forwardAgent,
    agentAccess: enabled,
    agentSudoRead: host.agentSudoRead,
    agentNotes: host.agentNotes,
    keepAliveInterval: host.keepAliveInterval,
    color: host.color,
    icon: host.icon,
    description: host.description,
  };
  try {
    await store.updateHost(host.id, input);
  } catch (e) {
    agentError.value = errorText(e);
  }
}

function onAgentAccessChange(host: Host, event: Event) {
  const checkbox = event.target as HTMLInputElement;
  if (checkbox.checked) {
    checkbox.checked = false;
    agentHost.value = host;
    return;
  }
  void updateAgentAccess(host, false).finally(() => {
    checkbox.checked = store.getHost(host.id)?.agentAccess ?? host.agentAccess;
  });
}

async function confirmAgentAccess() {
  const host = agentHost.value;
  agentHost.value = null;
  if (host) await updateAgentAccess(host, true);
}

/**
 * Двойной клик и Enter на строке подключают к хосту (как кнопка «войти»).
 * Одиночный клик ничего не подключает: случайное подключение хуже лишнего клика.
 * Флажок AGENT, кнопки и меню «…» работают сами — их нажатия сюда не засчитываются.
 */
function isInteractive(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest("input, button, a, select, [role=menu], [role=menuitem]") !== null;
}
function onRowDblClick(id: number, e: MouseEvent) {
  if (isInteractive(e.target)) return;
  connectHost(id);
}
function onRowEnter(id: number, e: KeyboardEvent) {
  // Enter на вложенной кнопке — это её собственное нажатие, не строки.
  if (e.target !== e.currentTarget) return;
  connectHost(id);
}
/** Пробел на сфокусированной строке открывает правку (карандаш). */
function onRowSpace(id: number, e: KeyboardEvent) {
  // Пробел на вложенной кнопке или флажке — их собственное нажатие.
  if (e.target !== e.currentTarget) return;
  // Без этого пробел ещё и прокручивает страницу.
  e.preventDefault();
  editHost(id);
}
</script>

<template>
  <div class="p-6">
    <!-- Header -->
    <header class="flex flex-wrap items-start justify-between gap-4 mb-5">
      <div>
        <h2 class="text-title text-on-surface">{{ t("nav.hosts") }}</h2>
        <p class="mt-1 text-body text-on-surface-muted">{{ t("hosts.listDescription") }}</p>
      </div>
      <div class="flex flex-wrap items-center justify-end gap-2">
        <button
          type="button"
          class="inline-flex items-center gap-1.5 px-3 py-1.5 text-sm rounded-r8 bg-surface-alt hover:bg-surface-card text-on-surface"
          @click="groupManageOpen = true"
        >
          <Folder :size="16" />
          {{ t("groups.manage") }}
        </button>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 px-3 py-1.5 text-sm rounded-r8 bg-surface-alt hover:bg-surface-card text-on-surface"
          @click="importModalOpen = true"
        >
          <Download :size="16" />
          {{ t("hosts.import") }}
        </button>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 px-3 py-1.5 text-sm rounded-r8 bg-accent hover:bg-accent-hover active:bg-accent-active text-on-accent"
          @click="addHost"
        >
          <Plus :size="16" />
          {{ t("hosts.add") }}
        </button>
      </div>
    </header>

    <!-- Filters -->
    <div class="flex flex-wrap items-center gap-3 mb-5">
      <div class="relative flex-1 min-w-[240px] max-w-xl">
        <Search :size="16" class="absolute left-3 top-1/2 icon-center-y text-on-surface-muted" />
        <input
          ref="searchInput"
          v-model="searchQuery"
          type="text"
          :placeholder="t('hosts.search')"
          aria-keyshortcuts="/"
          data-testid="hosts-search"
          class="peer w-full bg-surface-card border border-edge rounded-r8 pl-9 pr-9 py-2 text-sm focus:outline-none focus:border-accent"
          @keydown.esc="onSearchEsc"
        />
        <kbd
          v-if="searchQuery === ''"
          aria-hidden="true"
          class="pointer-events-none absolute right-3 top-1/2 icon-center-y rounded border border-edge px-1.5 font-mono text-[11px] text-on-surface-muted peer-focus:hidden"
          >/</kbd
        >
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          class="h-7 px-3 rounded-full border text-xs"
          :class="
            selectedGroupId === 'all'
              ? 'border-accent bg-surface-alt text-on-surface'
              : 'border-edge text-on-surface-muted hover:bg-surface-alt'
          "
          @click="selectedGroupId = 'all'"
        >
          {{ t("hosts.filterAllHosts") }}
        </button>
        <button
          v-for="group in store.groups"
          :key="group.id"
          type="button"
          class="h-7 px-3 rounded-full border text-xs"
          :class="
            selectedGroupId === group.id
              ? 'border-accent bg-surface-alt text-on-surface'
              : 'border-edge text-on-surface-muted hover:bg-surface-alt'
          "
          @click="selectedGroupId = group.id"
        >
          {{ group.name }}
        </button>
      </div>

      <span class="ml-auto text-xs text-on-surface-muted">
        {{ t("hosts.count", { count: filteredHosts.length }) }}
      </span>
    </div>

    <!-- Connect error (non-blocking, shows above list) -->
    <div
      v-if="connectError"
      class="bg-danger-soft border border-danger/40 text-danger-text text-sm rounded px-3 py-2 mb-4"
    >
      {{ connectError }}
    </div>

    <!-- Loading -->
    <div
      v-if="store.loading"
      class="flex items-center justify-center gap-2 py-16 text-on-surface-muted"
    >
      <Loader2 :size="18" class="animate-spin" />
      <span class="text-sm">{{ t("common.loading") }}</span>
    </div>

    <!-- Error -->
    <div
      v-else-if="store.error"
      class="bg-danger-soft border border-danger/40 text-danger-text text-sm rounded px-3 py-2 mb-4"
    >
      {{ store.error }}
    </div>

    <!-- Empty state -->
    <div
      v-else-if="filteredHosts.length === 0"
      data-testid="hosts-empty"
      class="flex flex-col items-center justify-center py-16 text-on-surface-muted"
    >
      <Server :size="40" class="mb-3 opacity-40" />
      <p class="text-sm">{{ t("hosts.empty") }}</p>
    </div>

    <div v-else>
      <div
        v-if="agentError"
        class="bg-danger-soft border border-danger/40 text-danger-text text-sm rounded-r8 px-3 py-2 mb-4"
      >
        {{ agentError }}
      </div>

      <div class="overflow-x-auto">
        <table class="w-full min-w-[1040px] border-collapse" data-testid="hosts-table">
          <thead>
            <tr class="border-b border-edge-subtle text-left">
              <SortableTh
                :label="t('hosts.table.host')"
                :active="sortState.key === 'name'"
                :descending="sortState.descending"
                testid="hosts-sort-name"
                :class="digitColumn ? 'pl-10' : ''"
                @sort="onSort('name')"
              />
              <SortableTh
                :label="t('hosts.table.group')"
                :active="sortState.key === 'group'"
                :descending="sortState.descending"
                testid="hosts-sort-group"
                @sort="onSort('group')"
              />
              <SortableTh
                :label="t('hosts.table.identity')"
                :active="sortState.key === 'identity'"
                :descending="sortState.descending"
                testid="hosts-sort-identity"
                @sort="onSort('identity')"
              />
              <th scope="col" class="px-3 py-2 text-overline uppercase text-on-surface-muted">AGENT</th>
              <SortableTh
                :label="t('hosts.table.status')"
                :active="sortState.key === 'status'"
                :descending="sortState.descending"
                testid="hosts-sort-status"
                @sort="onSort('status')"
              >
                <button
                  v-if="!probeOn"
                  type="button"
                  class="ml-2 text-[11px] font-normal normal-case text-on-surface-muted underline decoration-dotted underline-offset-2 hover:text-on-surface"
                  data-testid="hosts-probe-off"
                  @click="openProbeSetting"
                >
                  {{ t("hosts.status.probeOff") }}
                </button>
              </SortableTh>
              <SortableTh
                :label="t('hosts.table.last')"
                :active="sortState.key === 'last'"
                :descending="sortState.descending"
                testid="hosts-sort-last"
                :title="t('hosts.table.lastHint')"
                @sort="onSort('last')"
              />
              <th class="px-3 py-2 text-overline uppercase text-on-surface-muted text-right">
                {{ t("palette.section.actions") }}
              </th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="h in filteredHosts"
              :key="h.id"
              data-testid="host-row"
              :data-host-id="h.id"
              tabindex="0"
              :aria-description="t('hosts.rowHint')"
              :title="digitHover === h.id ? undefined : t('hosts.rowHint')"
              :aria-keyshortcuts="digits.get(h.id)"
              :data-held="held?.hostId === h.id || undefined"
              class="h-14 border-b border-edge-subtle hover:bg-surface-alt focus:bg-surface-alt focus:outline-none focus-visible:ring-1 focus-visible:ring-accent cursor-pointer"
              :class="held?.hostId === h.id ? 'bg-surface-alt' : ''"
              @dblclick="onRowDblClick(h.id, $event)"
              @contextmenu.prevent="menuHostId = h.id"
              @keydown.enter="onRowEnter(h.id, $event)"
              @keydown.space="onRowSpace(h.id, $event)"
            >
              <td class="relative px-3 py-3" :class="digitColumn ? 'pl-10' : ''">
                <!-- Отсчёт удержания цифры: полоса по нижнему краю, высоту строки не меняет. -->
                <span
                  v-if="held?.hostId === h.id"
                  aria-hidden="true"
                  data-testid="host-hold-bar"
                  class="absolute bottom-0 left-0 h-1 rounded-full bg-accent"
                  :style="{ width: `${held.progress * 100}%` }"
                />
                <!-- Цифра быстрого открытия: клавишу держат три секунды. -->
                <template v-if="digits.has(h.id)">
                  <TooltipProvider :delay-duration="DIGIT_HINT_MS" :skip-delay-duration="0">
                    <TooltipRoot>
                      <TooltipTrigger as-child>
                        <kbd
                          aria-hidden="true"
                          data-testid="host-digit"
                          class="absolute left-2 top-1/2 -translate-y-1/2 rounded border border-edge bg-surface-alt px-1.5 font-mono text-[11px] font-normal text-on-surface-muted"
                          @pointerenter="digitHover = h.id"
                          @pointerleave="digitHover = null"
                          >{{ digits.get(h.id) }}</kbd
                        >
                      </TooltipTrigger>
                      <TooltipPortal>
                        <TooltipContent
                          side="bottom"
                          align="start"
                          :side-offset="6"
                          :collision-padding="8"
                          data-testid="host-digit-hint"
                          class="z-50 max-w-xs rounded-r8 border border-edge bg-surface-card px-3 py-2 text-xs text-on-surface shadow-e2"
                        >
                          {{ t("hosts.quick.hint", { n: HOLD_MS / 1000, days: QUICK_DAYS }) }}
                        </TooltipContent>
                      </TooltipPortal>
                    </TooltipRoot>
                  </TooltipProvider>
                  <span class="sr-only">{{ t("hosts.quick.title", { digit: digits.get(h.id), n: HOLD_MS / 1000 }) }}</span>
                </template>
                <div class="flex items-center gap-3 min-w-0">
                  <HostAvatar :name="h.name" :avatar="h.avatar" :os-id="h.osId" :size="36" />
                  <div class="min-w-0">
                    <div class="flex items-center gap-1.5 text-body font-semibold text-on-surface break-words">
                      {{ h.name }}
                      <!-- Последний известный статус CI: только у серверов с привязанным репозиторием. -->
                      <button
                        v-if="ciStatusOf(h.id)"
                        type="button"
                        class="inline-flex rounded p-0.5 hover:bg-surface-alt"
                        data-testid="host-ci-status"
                        @click.stop="router.push(`/hosts/${h.id}/ci`)"
                      >
                        <CiStatusIcon :status="ciStatusOf(h.id)!" :size="13" />
                      </button>
                      <!-- Очередь агента (#318): сколько подтверждённых задач ждёт на этом сервере. -->
                      <span
                        v-if="agentQueue.waitingCount(h.id) > 0"
                        class="ml-1.5 inline-block rounded-r6 bg-warning-soft px-1.5 align-middle text-[11px] font-normal text-warning-text"
                        data-testid="host-queue-badge"
                      >
                        {{ t("agentQueue.badge", { n: agentQueue.waitingCount(h.id) }) }}
                      </span>
                    </div>
                    <div class="font-mono text-mono text-on-surface-muted break-all">
                      {{ h.username }}@{{ h.hostname }}
                    </div>
                  </div>
                </div>
              </td>
              <td class="px-3 py-3">
                <span
                  v-if="store.groupName(h.groupId)"
                  class="inline-flex px-2.5 py-0.5 rounded-full border border-warning/50 text-xs text-warning-text"
                >
                  {{ store.groupName(h.groupId) }}
                </span>
                <span v-else class="text-on-surface-muted">—</span>
              </td>
              <td class="px-3 py-3 font-mono text-mono text-on-surface-muted break-words">
                {{ identityName(h.identityId) }}
              </td>
              <td class="px-3 py-3">
                <input
                  type="checkbox"
                  :checked="h.agentAccess"
                  :aria-label="t('hosts.form.agentAccess')"
                  data-testid="host-agent-access-row"
                  class="w-4 h-4 accent-accent cursor-pointer"
                  @change="onAgentAccessChange(h, $event)"
                />
              </td>
              <td class="px-3 py-3">
                <span v-if="rowStatus(h.id) === 'off'" class="text-xs text-on-surface-faint" data-testid="host-status" data-status="off">—</span>
                <div
                  v-else
                  class="flex items-center gap-2 text-xs"
                  :class="rowStatus(h.id) === 'connected' ? 'text-on-surface' : 'text-on-surface-muted'"
                  data-testid="host-status"
                  :data-status="rowStatus(h.id)"
                >
                  <span class="w-2 h-2 rounded-full shrink-0" :class="statusDotClass(rowStatus(h.id))" />
                  <span>{{ t(`hosts.status.${rowStatus(h.id)}`) }}</span>
                </div>
              </td>
              <td class="px-3 py-3 text-xs text-on-surface-muted whitespace-nowrap" data-testid="host-last-connected">
                <!-- Коротко в ячейке, точное время — в подсказке. -->
                <time
                  v-if="lastConnected(h)"
                  :datetime="new Date(parseTimestamp(h.lastConnectedAt)!).toISOString()"
                  :title="lastConnected(h)!.exact"
                  >{{ lastConnected(h)!.text }}</time
                >
                <span v-else class="text-on-surface-faint">{{ t("hosts.table.never") }}</span>
              </td>
              <td class="px-3 py-3">
                <div class="flex items-center justify-end gap-1">
                  <button
                    type="button"
                    data-testid="host-connect"
                    class="inline-flex items-center justify-center w-8 h-8 rounded-r8 text-accent-text hover:bg-surface-card"
                    :title="t('hosts.connect')"
                    @click="connectHost(h.id)"
                  >
                    <LogIn :size="17" />
                  </button>
                  <button
                    type="button"
                    data-testid="host-manage"
                    class="inline-flex items-center gap-1.5 h-8 px-2.5 rounded-r8 border border-edge text-xs text-on-surface hover:bg-surface-card"
                    @click="manageHost(h.id)"
                  >
                    <SlidersHorizontal :size="14" />
                    {{ t("hostHub.manage") }}
                  </button>
                  <button
                    type="button"
                    class="inline-flex items-center justify-center w-8 h-8 rounded-r8 text-on-surface-muted hover:bg-surface-card hover:text-on-surface"
                    :title="t('hosts.edit')"
                    @click="editHost(h.id)"
                  >
                    <Pencil :size="16" />
                  </button>
                  <DropdownMenuRoot
                    :open="menuHostId === h.id"
                    :modal="false"
                    @update:open="(v) => onMenuOpenChange(h.id, v)"
                  >
                    <DropdownMenuTrigger as-child>
                      <button
                        type="button"
                        class="inline-flex items-center justify-center w-8 h-8 rounded-r8 text-on-surface-muted hover:bg-surface-card hover:text-on-surface data-[state=open]:bg-surface-card data-[state=open]:text-on-surface"
                        :title="t('palette.section.actions')"
                        :aria-label="t('palette.section.actions')"
                        data-testid="host-actions-menu"
                        :data-host-menu="h.id"
                      >
                        <MoreHorizontal :size="17" />
                      </button>
                    </DropdownMenuTrigger>
                    <!-- Меню рисуется поверх окна, а не внутри таблицы: у нижних
                         строк его обрезал край прокручиваемого списка. Места
                         снизу нет — раскрывается вверх. -->
                    <DropdownMenuPortal>
                      <DropdownMenuContent
                        align="end"
                        :side-offset="4"
                        :collision-padding="8"
                        data-testid="host-actions-list"
                        class="z-50 w-52 rounded-r8 border border-edge bg-surface-card shadow-e2 p-1 focus:outline-none"
                      >
                        <!-- Короткие действия. Всё остальное о сервере — на его
                             странице, кнопка «Управление» в строке. -->
                        <!-- «Доверие на время» (#305): только там, где агенту открыт доступ. -->
                        <DropdownMenuItem
                          v-if="h.agentAccess"
                          data-testid="host-menu-trust"
                          class="flex items-center gap-2 px-3 py-2 rounded-r6 text-xs text-on-surface-muted cursor-pointer outline-none data-[highlighted]:bg-surface-alt data-[highlighted]:text-on-surface"
                          @select="openTrustDialog(h.id)"
                        >
                          <ShieldCheck :size="14" />
                          {{ t("trust.start") }}
                        </DropdownMenuItem>
                        <DropdownMenuItem
                          data-testid="host-menu-delete"
                          class="flex items-center gap-2 px-3 py-2 rounded-r6 text-xs text-danger-text cursor-pointer outline-none data-[highlighted]:bg-danger-soft"
                          @select="deleteHost(h.id)"
                        >
                          <Trash2 :size="14" />
                          {{ t("hosts.delete") }}
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenuPortal>
                  </DropdownMenuRoot>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>

      <p class="mt-5 text-xs text-on-surface-muted">{{ t("hosts.agentListHint") }}</p>
      <button type="button" class="mt-1 text-xs text-accent-text hover:underline" data-testid="shortcuts-open" @click="shortcutsHelpOpen = true">
        {{ t("shortcuts.title") }}
      </button>
    </div>

    <!-- Что откроется, пока держат цифру: видно, даже если строка прокручена или скрыта поиском. -->
    <div
      v-if="held"
      aria-hidden="true"
      data-testid="host-hold"
      class="pointer-events-none fixed bottom-6 left-1/2 z-30 -translate-x-1/2 rounded-r8 border border-accent bg-surface-card px-4 py-2 text-sm text-on-surface shadow-e2"
    >
      {{ t("hosts.quick.holding", { name: heldName, n: held.secondsLeft }) }}
    </div>
    <!-- Вслух — один раз, без пересказа каждой секунды. -->
    <p role="status" class="sr-only" data-testid="host-hold-status">
      {{ held ? t("hosts.quick.holding", { name: heldName, n: HOLD_MS / 1000 }) : "" }}
    </p>

    <HostFormPanel v-model:open="panelOpen" :host-id="panelHostId" @saved="store.fetchAll()" />

    <SshImportModal v-model:open="importModalOpen" @imported="store.fetchAll()" />

    <GroupManageModal v-model:open="groupManageOpen" />

    <ConfirmDialog
      :open="agentHost !== null"
      :title="t('hosts.agentConfirmTitle', { name: agentHost?.name ?? '' })"
      :description="t('hosts.agentCanTitle')"
      :confirm-label="t('hosts.agentEnable')"
      :cancel-label="t('form.cancel')"
      @update:open="
        (v) => {
          if (!v) agentHost = null;
        }
      "
      @confirm="confirmAgentAccess"
      @cancel="agentHost = null"
    >
      <!-- #242: что именно получает агент — перечнем, а не одной фразой. -->
      <div data-testid="host-agent-confirm-details">
        <ul class="list-disc pl-5 space-y-1">
          <li>{{ t("hosts.agentCanRead") }}</li>
          <!-- Включение из таблицы возвращает и сохранённый список sudo: его
               надо показать целиком, иначе он вернётся молча. -->
          <li v-if="agentSudoCommands.length > 0" data-testid="host-agent-confirm-sudo">
            {{ t("hosts.agentCanSudo") }}
            <code
              v-for="(cmd, i) in agentSudoCommands"
              :key="i"
              dir="ltr"
              class="block mt-0.5 font-mono text-xs text-on-surface whitespace-pre-wrap break-all"
              >{{ cmd }}</code
            >
          </li>
          <li>{{ t("hosts.agentCanPlan") }}</li>
        </ul>
        <p class="mt-3 text-xs text-warning-text">{{ t("hosts.agentConfirmShare") }}</p>
        <p class="mt-1 text-xs text-warning-text">{{ t("hosts.agentConfirmCaution") }}</p>
        <p class="mt-2 text-xs">{{ t("hosts.agentConfirmOff") }}</p>
      </div>
    </ConfirmDialog>

    <ConfirmDialog
      :open="hostToDelete !== null"
      :title="t('dialog.deleteTitle')"
      :description="
        hostToDelete
          ? `${hostToDelete.name} — ${t('dialog.deleteDescription')}`
          : t('dialog.deleteDescription')
      "
      :confirm-label="t('form.delete')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="
        (v) => {
          if (!v) hostToDelete = null;
        }
      "
      @confirm="onConfirmDelete"
      @cancel="onCancelDelete"
    />
  </div>
</template>
