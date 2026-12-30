<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import { ArrowLeft, LogIn, Pencil } from "lucide-vue-next";
import HostAvatar from "../components/HostAvatar.vue";
import NewDot from "../components/NewDot.vue";
import { useHostsStore } from "../stores/hosts";
import { useSessionsStore } from "../stores/sessions";
import { errorText } from "../lib/errors";
import { HOST_TABS, hostTabPath, type HostTabId } from "../lib/hostHub";
import { isUnseen, markSeen } from "../lib/discover";

/**
 * Страница одного сервера: всё о нём — вкладками слева, как в настройках.
 * Сама страница — каркас: вкладка рисуется вложенным адресом, поэтому экраны,
 * которые раньше открывались из меню «⋯», живут по прежним адресам.
 */
const { t } = useI18n();
const route = useRoute();
const router = useRouter();
const hosts = useHostsStore();
const sessions = useSessionsStore();

const hostId = computed(() => Number(route.params.id));
const host = computed(() => hosts.getHost(hostId.value));
const loaded = ref(false);
const loadError = ref<string | null>(null);
onMounted(async () => {
  // Список не загрузился — вкладка под каркасом сама покажет свою ошибку;
  // «такого сервера нет» говорим, только когда список точно есть.
  try {
    await hosts.ensureLoaded();
    loaded.value = true;
  } catch (e) {
    loadError.value = errorText(e);
  }
});

const activeTab = computed<HostTabId | null>(() => {
  const last = route.path.split("/").filter(Boolean).pop();
  return HOST_TABS.find((tab) => tab.id === last)?.id ?? null;
});

/** Точка «новое» у вкладки гаснет, когда вкладку открыли. */
const TAB_FEATURE: Partial<Record<HostTabId, string>> = { history: "recordings" };
function tabIsNew(tab: HostTabId): boolean {
  const feature = TAB_FEATURE[tab];
  return feature !== undefined && isUnseen(feature);
}
function openTab(tab: HostTabId) {
  const feature = TAB_FEATURE[tab];
  if (feature) markSeen(feature);
  void router.push(hostTabPath(hostId.value, tab));
}

const connectError = ref<string | null>(null);
async function connect() {
  if (!host.value) return;
  connectError.value = null;
  try {
    await sessions.open(host.value.id, host.value.name);
  } catch (e) {
    connectError.value = errorText(e);
  }
}
</script>

<template>
  <div class="flex h-full min-h-0 flex-col" data-testid="host-hub">
    <header class="flex flex-wrap items-center gap-3 border-b border-edge px-6 py-3">
      <button
        type="button"
        class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded text-on-surface-muted hover:bg-surface-alt"
        :title="t('hostHub.back')"
        :aria-label="t('hostHub.back')"
        data-testid="host-hub-back"
        @click="router.push('/hosts')"
      >
        <ArrowLeft :size="18" />
      </button>
      <template v-if="host">
        <HostAvatar :name="host.name" :avatar="host.avatar" :os-id="host.osId" :size="32" />
        <div class="min-w-0 flex-1">
          <h1 class="truncate text-base font-semibold text-on-surface" data-testid="host-hub-name">{{ host.name }}</h1>
          <p class="truncate font-mono text-xs text-on-surface-muted">{{ host.username }}@{{ host.hostname }}:{{ host.port }}</p>
        </div>
        <button
          type="button"
          class="inline-flex shrink-0 items-center gap-1.5 rounded-r8 border border-edge px-3 py-1.5 text-sm text-on-surface hover:bg-surface-alt"
          data-testid="host-hub-edit"
          @click="router.push(`/hosts/${host.id}/edit`)"
        >
          <Pencil :size="14" />
          {{ t("hosts.edit") }}
        </button>
        <button
          type="button"
          class="inline-flex shrink-0 items-center gap-1.5 rounded-r8 bg-accent px-3 py-1.5 text-sm text-on-accent hover:bg-accent-hover"
          data-testid="host-hub-connect"
          @click="connect"
        >
          <LogIn :size="14" />
          {{ t("hosts.connect") }}
        </button>
      </template>
    </header>

    <p v-if="loadError" role="alert" class="border-b border-danger/40 bg-danger-soft px-6 py-2 text-sm text-danger-text" data-testid="host-hub-load-error">
      {{ loadError }}
    </p>
    <p
      v-if="connectError"
      role="alert"
      class="border-b border-danger/40 bg-danger-soft px-6 py-2 text-sm text-danger-text"
      data-testid="host-hub-connect-error"
    >
      {{ connectError }}
    </p>

    <!-- Сервера с таким номером нет: удалён или адрес набран руками. -->
    <div v-if="loaded && !host" class="p-6 text-sm text-on-surface-muted" data-testid="host-hub-missing">
      {{ t("hostHub.missing") }}
    </div>

    <div v-else class="flex min-h-0 flex-1">
      <nav class="w-52 shrink-0 overflow-y-auto border-r border-edge p-2" :aria-label="t('hostHub.tabs')">
        <button
          v-for="tab in HOST_TABS"
          :key="tab.id"
          type="button"
          class="flex w-full items-center gap-2 rounded-r8 px-3 py-2 text-left text-sm"
          :class="activeTab === tab.id ? 'bg-surface-alt font-medium text-on-surface' : 'text-on-surface-muted hover:bg-surface-alt hover:text-on-surface'"
          :aria-current="activeTab === tab.id ? 'page' : undefined"
          :data-testid="`host-hub-tab-${tab.id}`"
          :title="tab.id === 'manage' ? undefined : t(`hostHub.what.${tab.id}`)"
          @click="openTab(tab.id)"
        >
          <component :is="tab.icon" :size="15" class="shrink-0" />
          <span class="min-w-0 flex-1 break-words">{{ t(`hostHub.tab.${tab.id}`) }}</span>
          <NewDot v-if="tabIsNew(tab.id)" />
        </button>
      </nav>
      <!-- Ключ по серверу: при переходе к другому серверу вкладка собирается заново. -->
      <main class="min-h-0 min-w-0 flex-1 overflow-auto" :data-testid="`host-hub-panel-${activeTab ?? 'none'}`">
        <router-view :key="`${hostId}:${activeTab}`" />
      </main>
    </div>
  </div>
</template>
