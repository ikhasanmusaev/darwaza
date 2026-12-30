<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute } from "vue-router";
import HostHistory from "../../components/HostHistory.vue";
import { useHostsStore } from "../../stores/hosts";

/** «История подключений»: когда подключались и чем кончилось; у записанных сеансов — «Запись». */
const { t } = useI18n();
const route = useRoute();
const hosts = useHostsStore();
const host = computed(() => hosts.getHost(Number(route.params.id)));
</script>

<template>
  <div v-if="host" class="max-w-3xl p-6" data-testid="host-hub-history">
    <h2 class="mb-1 text-lg font-semibold">{{ t("connectionLogs.title") }}</h2>
    <p class="mb-4 text-sm text-on-surface-muted">{{ t("hostHub.what.history") }}</p>
    <HostHistory :host-id="host.id" :host-name="host.name" />
  </div>
</template>
