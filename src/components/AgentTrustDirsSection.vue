<script setup lang="ts">
import { onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { FolderCheck, Plus, X } from "lucide-vue-next";
import { useAgentTrustStore } from "../stores/agent_trust";
import { ownTrustError } from "../lib/agentTrustUi";

/**
 * Файлы и папки на этом компьютере, которые агент при «доверии на время»
 * (#307) может заменять без вопроса. Новые файлы и загрузка на сервер идут без
 * окна и так; чувствительные места спрашивают всегда. По умолчанию пусто.
 *
 * Несохранённого состояния нет: путь добавляется и убирается сразу. Каждую
 * запись проверяет ядро; отказ показывается под полем, а список остаётся
 * прежним.
 */
const { t } = useI18n();
const trust = useAgentTrustStore();
const path = ref("");
const busy = ref(false);
const error = ref<string | null>(null);

onMounted(async () => {
  error.value = (await ownTrustError(trust, () => trust.loadDirs())).error;
});

async function save(next: string[]): Promise<boolean> {
  if (busy.value) return false;
  busy.value = true;
  try {
    const done = await ownTrustError(trust, () => trust.saveDirs(next));
    error.value = done.error;
    return done.result;
  } finally {
    busy.value = false;
  }
}

async function add() {
  const value = path.value.trim();
  if (!value) return;
  if (trust.dirs.includes(value) || (await save([...trust.dirs, value]))) path.value = "";
}

function remove(dir: string) {
  void save(trust.dirs.filter((d) => d !== dir));
}
</script>

<template>
  <section class="bg-surface-card border border-edge rounded-lg p-4 mb-4" data-testid="agent-trust-dirs">
    <div class="flex items-center gap-2 mb-1">
      <FolderCheck :size="18" class="shrink-0 text-on-surface-muted" />
      <h3 class="text-sm font-medium text-on-surface">{{ t("trustDirs.title") }}</h3>
    </div>
    <p class="text-xs text-on-surface-faint mb-3">{{ t("trustDirs.hint") }}</p>

    <ul v-if="trust.dirs.length" class="mb-3 rounded-r8 border border-edge divide-y divide-edge-subtle">
      <li
        v-for="dir in trust.dirs"
        :key="dir"
        class="flex items-center gap-2 pl-3 pr-1 py-1"
        data-testid="agent-trust-dirs-item"
      >
        <span class="min-w-0 flex-1 font-mono text-xs text-on-surface break-all">{{ dir }}</span>
        <button
          type="button"
          class="shrink-0 inline-flex items-center justify-center w-7 h-7 rounded-r6 text-on-surface-muted hover:bg-danger-soft hover:text-danger-text disabled:opacity-40 outline-none focus-visible:ring-2 focus-visible:ring-accent"
          :disabled="busy"
          :title="t('trustDirs.remove', { path: dir })"
          :aria-label="t('trustDirs.remove', { path: dir })"
          data-testid="agent-trust-dirs-remove"
          @click="remove(dir)"
        >
          <X :size="14" />
        </button>
      </li>
    </ul>
    <p v-else class="mb-3 text-xs text-on-surface-muted" data-testid="agent-trust-dirs-empty">
      {{ t("trustDirs.empty") }}
    </p>

    <form class="flex items-center gap-2" @submit.prevent="add">
      <input
        v-model="path"
        type="text"
        spellcheck="false"
        autocomplete="off"
        class="min-w-0 flex-1 h-8 rounded-r8 border border-edge bg-surface-alt px-2 font-mono text-xs text-on-surface"
        :placeholder="t('trustDirs.placeholder')"
        :aria-label="t('trustDirs.placeholder')"
        data-testid="agent-trust-dirs-input"
        @input="error = null"
      />
      <button
        type="submit"
        class="shrink-0 inline-flex items-center gap-1 h-8 px-3 rounded-r8 border border-edge text-xs text-on-surface hover:bg-surface-alt disabled:opacity-40 disabled:pointer-events-none"
        :disabled="busy || !path.trim()"
        data-testid="agent-trust-dirs-add"
      >
        <Plus :size="14" />
        {{ t("trustDirs.add") }}
      </button>
    </form>
    <p v-if="error" class="mt-2 text-xs text-danger-text" role="alert" data-testid="agent-trust-dirs-error">
      {{ error }}
    </p>
  </section>
</template>
