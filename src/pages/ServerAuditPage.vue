<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { ArrowLeft } from "lucide-vue-next";
import AuditView from "../components/AuditView.vue";
import { protectCatalog } from "../api/protect";
import { protectFindings } from "../lib/protectView";
import { useAuditStore } from "../stores/audit";
import { useHostsStore } from "../stores/hosts";

/**
 * Аудит сервера у хоста (#282). Прогон живёт в сторе и переживает уход со
 * страницы: вернувшись, человек видит ход или итог.
 */
const props = defineProps<{ id: string }>();
const { t } = useI18n();
const router = useRouter();
const hosts = useHostsStore();
const audit = useAuditStore();

const hostId = computed(() => Number(props.id));
const host = computed(() => hosts.hosts.find((h) => h.id === hostId.value) ?? null);
const state = computed(() => audit.forHost(hostId.value));

/** Находки, для которых в «Защите» есть мера: у них появляется ссылка в раздел. */
const withMeasure = ref<string[]>([]);

onMounted(() => {
  if (hosts.hosts.length === 0) void hosts.fetchAll();
  protectCatalog()
    .then((catalog) => (withMeasure.value = protectFindings(catalog)))
    // Без каталога аудит работает как раньше, только без ссылок. Причина — в консоль.
    .catch((e) => console.error("[protect] каталог не получен", e));
});
// Последний итог — при открытии и при переходе к другому серверу.
watch(hostId, (id) => void audit.load(id), { immediate: true });
</script>

<template>
  <div class="p-6 max-w-3xl" data-testid="audit-page">
    <div class="mb-5 flex items-center gap-3">
      <button
        type="button"
        class="inline-flex h-8 w-8 items-center justify-center rounded hover:bg-surface-alt text-on-surface-muted"
        :title="t('audit.back')"
        :aria-label="t('audit.back')"
        data-testid="audit-back"
        @click="router.push('/hosts')"
      >
        <ArrowLeft :size="18" />
      </button>
      <div class="min-w-0">
        <h2 class="text-lg font-semibold">{{ t("audit.title") }}</h2>
        <p v-if="host" class="truncate text-sm text-on-surface-muted" data-testid="audit-host">
          {{ host.name }} · <span class="font-mono text-xs">{{ host.username }}@{{ host.hostname }}</span>
        </p>
      </div>
    </div>

    <p v-if="!host && !hosts.loading" class="text-sm text-on-surface-muted" data-testid="audit-host-missing">
      {{ t("audit.hostMissing") }}
    </p>
    <AuditView
      v-else-if="host"
      :running="state.running"
      :progress="state.progress"
      :checks="state.checks"
      :report="state.report"
      :error="state.error"
      :host-id="hostId"
      :protect-findings="withMeasure"
      @start="audit.start(hostId)"
      @stop="audit.cancel(hostId)"
    />
  </div>
</template>
