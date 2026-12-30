<script setup lang="ts">
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { Settings2, X } from "lucide-vue-next";
import CiHostRuns from "./CiHostRuns.vue";
import { useSessionsStore } from "../stores/sessions";
import { ciPanelWide } from "../lib/ciPanel";
import { onBeforeUnmount } from "vue";

/**
 * Панель «CI» у терминала (#180): тот же список запусков, что на странице CI
 * сервера, рядом с вкладкой этого сервера. Только чтение. Привязки и токены
 * настраиваются на странице — сюда они не вынесены.
 */
const props = defineProps<{ hostId: number }>();
const emit = defineEmits<{ close: [] }>();
const { t } = useI18n();
const router = useRouter();
const sessions = useSessionsStore();

/** Страница CI — обычный экран: чтобы её увидеть, вкладка терминала уходит на задний план. */
onBeforeUnmount(() => {
  ciPanelWide.value = false;
});

function openPage() {
  sessions.setActive(null);
  router.push(`/hosts/${props.hostId}/ci`);
}
</script>

<template>
  <aside class="flex h-full flex-col border-l border-edge bg-surface" data-testid="ci-panel">
    <header class="flex items-center gap-1 border-b border-edge px-2 py-1">
      <span class="px-1 text-xs font-semibold text-on-surface">{{ t("ci.title") }}</span>
      <button
        type="button"
        class="ml-auto inline-flex items-center gap-1 rounded px-1.5 py-1 text-[11px] text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
        data-testid="ci-panel-settings"
        @click="openPage"
      >
        <Settings2 :size="12" /> {{ t("ci.panelSettings") }}
      </button>
      <button
        type="button"
        class="rounded p-1 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
        :title="t('ci.panelClose')"
        :aria-label="t('ci.panelClose')"
        data-testid="ci-panel-close"
        @click="emit('close')"
      >
        <X :size="14" />
      </button>
    </header>
    <CiHostRuns :key="hostId" :host-id="hostId" class="min-h-0 flex-1" @setup="openPage" @log="(open: boolean) => (ciPanelWide = open)" />
  </aside>
</template>
