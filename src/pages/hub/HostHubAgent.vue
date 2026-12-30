<script setup lang="ts">
import { computed, onMounted } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import { ShieldCheck, X } from "lucide-vue-next";
import { useHostsStore } from "../../stores/hosts";
import { useAgentTrustStore } from "../../stores/agent_trust";
import { openTrustDialog, revokeOwnTrust, trustTimeLeft } from "../../lib/agentTrustUi";

/**
 * «Доступ агента»: что ИИ-помощнику открыто на этом сервере. Вкладка только
 * показывает: доступ включают и выключают в списке серверов и в карточке
 * сервера — там, где стоят подтверждение и полный текст последствий.
 * «Доверие на время» открывает то же окно, что и раньше.
 */
const { t } = useI18n();
const route = useRoute();
const router = useRouter();
const hosts = useHostsStore();
const trust = useAgentTrustStore();
const host = computed(() => hosts.getHost(Number(route.params.id)));
onMounted(() => void trust.refresh());

const sudoCommands = computed(() =>
  (host.value?.agentSudoRead ?? "")
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== ""),
);
const trustInfo = computed(() => trust.list.find((item) => item.hostId === host.value?.id) ?? null);
</script>

<template>
  <div v-if="host" class="max-w-3xl p-6" data-testid="host-hub-agent">
    <h2 class="mb-1 text-lg font-semibold">{{ t("hostHub.tab.agent") }}</h2>
    <p class="mb-4 text-sm text-on-surface-muted">{{ t("hostHub.what.agent") }}</p>

    <section class="rounded-lg border border-edge bg-surface-card p-4">
      <p class="text-sm font-medium text-on-surface" data-testid="host-hub-agent-state" :data-on="host.agentAccess">
        {{ host.agentAccess ? t("hostHub.agentOn") : t("hostHub.agentOff") }}
      </p>
      <template v-if="host.agentAccess">
        <ul class="mt-2 list-disc space-y-1 pl-5 text-sm text-on-surface-muted">
          <li>{{ t("hosts.agentCanRead") }}</li>
          <li v-if="sudoCommands.length > 0" data-testid="host-hub-agent-sudo">
            {{ t("hosts.agentCanSudo") }}
            <code
              v-for="(command, index) in sudoCommands"
              :key="index"
              dir="ltr"
              class="mt-0.5 block whitespace-pre-wrap break-all font-mono text-xs text-on-surface"
              >{{ command }}</code
            >
          </li>
          <li>{{ t("hosts.agentCanPlan") }}</li>
        </ul>
        <p class="mt-3 text-xs text-warning-text">{{ t("hosts.agentConfirmShare") }}</p>
      </template>
      <p class="mt-3 text-xs text-on-surface-muted">{{ t("hostHub.agentWhere") }}</p>
      <button
        type="button"
        class="mt-3 rounded-r8 border border-edge px-3 py-1.5 text-sm text-on-surface hover:bg-surface-alt"
        data-testid="host-hub-agent-edit"
        @click="router.push(`/hosts/${host.id}/edit`)"
      >
        {{ t("hosts.edit") }}
      </button>
    </section>

    <!-- «Доверие на время» имеет смысл только там, где агенту открыт доступ. -->
    <section v-if="host.agentAccess" class="mt-4 rounded-lg border border-edge bg-surface-card p-4" data-testid="host-hub-agent-trust">
      <h3 class="text-sm font-medium text-on-surface">{{ t("trust.start") }}</h3>
      <p class="mt-1 text-sm" :class="trustInfo ? 'text-warning-text' : 'text-on-surface-muted'" data-testid="host-hub-agent-trust-state">
        {{ trustInfo ? t("hostHub.trustOn", { left: trustTimeLeft(trustInfo.expiresAt, trust.now) }) : t("hostHub.trustOff") }}
      </p>
      <!-- Одна кнопка: включить или остановить. Остановка — без вопроса: снятие
           прав подтверждать не нужно. Ошибку остановки показывает полоса доверия. -->
      <button
        v-if="trustInfo"
        type="button"
        class="mt-3 inline-flex items-center gap-1.5 rounded-r8 border border-warning bg-surface-card px-3 py-1.5 text-sm font-semibold text-on-surface hover:bg-surface-alt"
        data-testid="host-hub-agent-trust-stop"
        @click="revokeOwnTrust(trust, host.id)"
      >
        <X :size="14" />
        {{ t("trust.stop") }}
      </button>
      <button
        v-else
        type="button"
        class="mt-3 inline-flex items-center gap-1.5 rounded-r8 border border-edge px-3 py-1.5 text-sm text-on-surface hover:bg-surface-alt"
        data-testid="host-hub-agent-trust-start"
        @click="openTrustDialog(host.id)"
      >
        <ShieldCheck :size="14" />
        {{ t("trust.start") }}
      </button>
    </section>
  </div>
</template>
