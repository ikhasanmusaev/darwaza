<script setup lang="ts">
import { onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { Undo2 } from "lucide-vue-next";
import { useSyncStore, type RestoredNotice } from "../stores/sync";
import { errorText } from "../lib/errors";

/**
 * «Запись вернулась» (#316): человек удалил запись, но до того, как удаление
 * уехало, её изменили на другом устройстве — правка победила, запись снова
 * здесь. Молча это выглядело бы как «удаление не сработало».
 *
 * Список хранит ядро и держит его, пока человек не нажмёт «Понятно».
 * Название — текст записи: показывается только текстом.
 */
const { t, te, locale } = useI18n();
const store = useSyncStore();

const list = ref<RestoredNotice[]>([]);
const error = ref<string | null>(null);
const clearing = ref(false);

async function load() {
  try {
    list.value = await store.restoredList();
  } catch (e) {
    // Список — справка, а не решение: окно без него работает. Причина — в консоль.
    console.error("[sync] список вернувшихся записей не получен", e);
  }
}

onMounted(load);
// Состояние синхронизации приходит после каждого прохода — тогда список и мог вырасти.
watch(() => [store.status, store.lastReport], load);

function kindLabel(kind: string): string {
  const key = `sync.kinds.${kind}`;
  return te(key) ? t(key) : t("syncHeld.kindOther");
}
const timeOf = (item: RestoredNotice) => new Date(item.at * 1000).toLocaleString(locale.value);

async function onClear() {
  if (clearing.value) return;
  clearing.value = true;
  error.value = null;
  try {
    await store.clearRestored();
    list.value = [];
  } catch (e) {
    error.value = errorText(e);
  } finally {
    clearing.value = false;
  }
}
</script>

<template>
  <div
    v-if="list.length > 0"
    role="status"
    data-testid="sync-restored"
    class="shrink-0 border-b border-edge bg-surface-alt text-on-surface px-4 py-2 text-xs"
  >
    <div class="flex items-start gap-3">
      <Undo2 :size="16" class="mt-0.5 shrink-0 text-on-surface-muted" />
      <div class="flex-1 min-w-0">
        <p class="text-sm font-semibold" data-testid="sync-restored-title">{{ t("sync.restored.title", { count: list.length }) }}</p>
        <p class="mt-0.5 text-on-surface-muted">{{ t("sync.restored.note") }}</p>
        <ul class="mt-1.5 max-h-40 space-y-0.5 overflow-auto">
          <li
            v-for="(item, index) in list"
            :key="`${item.kind}:${item.name}:${item.at}:${index}`"
            class="flex items-center gap-2"
            data-testid="sync-restored-record"
          >
            <span class="min-w-0 flex-1 truncate" data-testid="sync-restored-name">{{ item.name || kindLabel(item.kind) }}</span>
            <span v-if="item.name" class="shrink-0 text-[11px] text-on-surface-faint">{{ kindLabel(item.kind) }}</span>
            <span class="shrink-0 text-[11px] text-on-surface-faint" data-testid="sync-restored-time">{{ timeOf(item) }}</span>
          </li>
        </ul>
        <p v-if="error" class="mt-1 text-danger-text" data-testid="sync-restored-error">{{ error }}</p>
        <button
          type="button"
          data-testid="sync-restored-ok"
          class="mt-2 px-2.5 py-1 rounded-r6 border border-edge bg-surface-card hover:bg-surface-alt text-on-surface disabled:opacity-40"
          :disabled="clearing"
          @click="onClear"
        >
          {{ t("sync.restored.ok") }}
        </button>
      </div>
    </div>
  </div>
</template>
