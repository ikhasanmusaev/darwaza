<script setup lang="ts">
import { onBeforeUnmount, onMounted } from "vue";
import { useI18n } from "vue-i18n";
import { ShieldAlert, ShieldCheck, X } from "lucide-vue-next";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { useAgentTrustStore } from "../stores/agent_trust";
import { useHostsStore } from "../stores/hosts";
import { revokeOwnTrust, trustTimeLeft } from "../lib/agentTrustUi";
import AgentTrustDialog from "./AgentTrustDialog.vue";

/**
 * «Доверие на время» (#305): полоса поверх любого экрана.
 *
 * Есть только пока идёт хоть одно доверие: сервер, обратный отсчёт и
 * «Остановить» в один щелчок. Если состояние узнать или режим остановить не
 * удалось, полоса говорит об этом: пустое место читалось бы как «доверия нет». Включают режим не здесь, а отдельным окном — из
 * меню сервера или из боковой панели; окно живёт тут же, потому что полоса
 * смонтирована всегда. Включить может только человек: агент до окна не достаёт.
 */
const { t } = useI18n();
const trust = useAgentTrustStore();
const hosts = useHostsStore();

let unlisten: UnlistenFn | null = null;
onMounted(async () => {
  unlisten = await trust.subscribe();
});
onBeforeUnmount(() => unlisten?.());

function retry() {
  trust.error = null;
  void trust.refresh();
}

const nameOf = (id: number) => hosts.hosts.find((h) => h.id === id)?.name ?? `#${id}`;
</script>

<template>
  <div
    v-if="trust.list.length || trust.error"
    class="shrink-0 border-b border-warning/40 text-xs"
    role="status"
    data-testid="agent-trust-bar"
  >
    <div
      v-for="item in trust.list"
      :key="item.hostId"
      class="flex items-center gap-2 pl-3 pr-2 py-1.5 bg-warning-soft text-warning-text"
      data-testid="agent-trust-active"
    >
      <ShieldCheck :size="14" class="shrink-0" />
      <span class="min-w-0 truncate font-medium">{{ t("trust.active", { host: nameOf(item.hostId) }) }}</span>
      <span class="shrink-0 tabular-nums" data-testid="agent-trust-left">
        {{ t("trust.left", { time: trustTimeLeft(item.expiresAt, trust.now) }) }}
      </span>
      <button
        type="button"
        class="ml-auto shrink-0 inline-flex items-center gap-1 h-6 px-2.5 rounded-r6 border border-warning bg-surface-card text-on-surface font-semibold hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
        data-testid="agent-trust-stop"
        @click="revokeOwnTrust(trust, item.hostId)"
      >
        <X :size="13" />
        {{ t("trust.stop") }}
      </button>
    </div>
    <div
      v-if="trust.error"
      class="flex items-center gap-2 pl-3 pr-2 py-1.5 bg-danger-soft text-danger-text"
      role="alert"
      data-testid="agent-trust-bar-error"
    >
      <ShieldAlert :size="14" class="shrink-0" />
      <span class="min-w-0 break-words">{{ t("trust.failed", { error: trust.error }) }}</span>
      <button
        type="button"
        class="ml-auto shrink-0 h-6 px-2.5 rounded-r6 border border-edge bg-surface-card text-on-surface font-semibold hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
        data-testid="agent-trust-retry"
        @click="retry"
      >
        {{ t("trust.retry") }}
      </button>
    </div>
  </div>
  <AgentTrustDialog />
</template>
