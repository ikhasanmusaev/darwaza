<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { ShieldAlert, Undo2 } from "lucide-vue-next";
import { useSyncStore, type RestorableRecord } from "../stores/sync";
import ConfirmDialog from "./ConfirmDialog.vue";

/**
 * За неделю сервер прислал удаление не меньше половины записей (#275, #292).
 * Счёт накопительный, поэтому ждать согласия может и одна запись: тексты не
 * обещают «много разом».
 *
 * Синхронизация стоит, пока человек не решит. Сообщение не модальное —
 * работать с хостами оно не мешает, — но и убрать его совсем нельзя: «Не
 * сейчас» сворачивает его в строку. Иначе остановленная синхронизация
 * выглядела бы как работающая.
 *
 * «Вернуть удалённое» (#302): до решения по удалениям можно вернуть записи,
 * копия которых есть на этом устройстве. Список даёт ядро; окно передаёт
 * обратно только вид и номер записи. Название — текст записи, только текстом.
 */
const { t, te } = useI18n();
const store = useSyncStore();

const held = computed(() => store.status?.heldDeletes ?? 0);
const collapsed = ref(false);
const confirming = ref(false);

// --- что можно вернуть (#302) ---
const restorable = ref<RestorableRecord[]>([]);
/** Запись, которую возвращаем прямо сейчас: `вид:номер`. */
const restoring = ref<string | null>(null);
/** В этом сеансе уже что-то вернули: кнопка удаления говорит «остальное». */
const restoredAny = ref(false);
const keyOf = (record: RestorableRecord) => `${record.kind}:${record.id}`;

async function loadRestorable() {
  restorable.value = held.value > 0 ? await store.restorable() : [];
}

// Число изменилось — это уже другое решение: показываем сообщение целиком.
watch(
  held,
  (count) => {
    collapsed.value = false;
    if (count === 0) restoredAny.value = false;
    void loadRestorable();
  },
  { immediate: true },
);

function kindLabel(kind: string): string {
  const key = `sync.kinds.${kind}`;
  return te(key) ? t(key) : t("syncHeld.kindOther");
}
/** У видов без названия — вид и начало номера, чтобы строки различались. */
function nameOf(record: RestorableRecord): string {
  return record.name ?? t("syncHeld.restoreUnnamed", { kind: kindLabel(record.kind), id: record.id.slice(0, 8) });
}

async function onRestore(record: RestorableRecord) {
  if (restoring.value) return;
  restoring.value = keyOf(record);
  const ok = await store.restore(record.kind, record.id);
  restoring.value = null;
  if (ok) restoredAny.value = true;
  // И после отказа тоже: список мог устареть (записи уже нет или она уже возвращена).
  await loadRestorable();
}

/** Есть что возвращать или уже возвращали — удаление касается только остального. */
const deleteLabel = computed(() =>
  restorable.value.length > 0 || restoredAny.value
    ? t("syncHeld.deleteRest", { count: held.value })
    : t("syncHeld.delete", { count: held.value }),
);

async function onDelete() {
  // Ошибку стор кладёт в `error`; она показана здесь же.
  await store.allowMassDelete();
}
</script>

<template>
  <div
    v-if="held > 0"
    role="status"
    data-testid="sync-held-deletes"
    class="shrink-0 border-b border-warning/40 bg-warning-soft text-on-surface px-4 py-2 text-xs"
  >
    <div v-if="collapsed" class="flex items-center gap-2">
      <ShieldAlert :size="14" class="shrink-0 text-warning-text" />
      <span class="flex-1 min-w-0 truncate">{{ t("syncHeld.short", { count: held }) }}</span>
      <button
        type="button"
        data-testid="sync-held-expand"
        class="shrink-0 px-2 py-0.5 rounded-r6 border border-edge bg-surface-card hover:bg-surface-alt"
        @click="collapsed = false"
      >
        {{ t("syncHeld.decide") }}
      </button>
    </div>
    <div v-else class="flex items-start gap-3">
      <ShieldAlert :size="16" class="mt-0.5 shrink-0 text-warning-text" />
      <div class="flex-1 min-w-0">
        <p class="text-sm font-semibold">{{ t("syncHeld.title", { count: held }) }}</p>
        <p class="mt-0.5 text-on-surface-muted">{{ t("syncHeld.body") }}</p>
        <p v-if="store.error" class="mt-1 text-danger-text" data-testid="sync-held-error">{{ store.error }}</p>

        <!-- Сначала — что вернуть; удаление остального ниже. -->
        <section v-if="restorable.length" class="mt-2 rounded-r8 border border-edge bg-surface-card p-2" data-testid="sync-restore">
          <p class="font-semibold text-on-surface">{{ t("syncHeld.restoreTitle") }}</p>
          <p class="mt-0.5 text-on-surface-muted" data-testid="sync-restore-note">{{ t("syncHeld.restoreNote") }}</p>
          <ul class="mt-1.5 max-h-48 space-y-1 overflow-auto">
            <li v-for="record in restorable" :key="keyOf(record)" class="flex items-center gap-2" data-testid="sync-restore-record">
              <span class="min-w-0 flex-1 truncate text-on-surface" data-testid="sync-restore-name">{{ nameOf(record) }}</span>
              <span v-if="record.name !== null" class="shrink-0 text-[11px] text-on-surface-faint">{{ kindLabel(record.kind) }}</span>
              <button
                type="button"
                class="inline-flex shrink-0 items-center gap-1 rounded-r6 border border-edge bg-surface-card px-2 py-0.5 text-on-surface hover:bg-surface-alt disabled:opacity-40"
                :disabled="store.busy || restoring !== null"
                data-testid="sync-restore-do"
                @click="onRestore(record)"
              >
                <Undo2 :size="12" /> {{ t("syncHeld.restore") }}
              </button>
            </li>
          </ul>
        </section>
        <div class="mt-2 flex flex-wrap gap-2">
          <button
            type="button"
            data-testid="sync-held-later"
            class="px-2.5 py-1 rounded-r6 border border-edge bg-surface-card hover:bg-surface-alt text-on-surface"
            @click="collapsed = true"
          >
            {{ t("syncHeld.later") }}
          </button>
          <button
            type="button"
            data-testid="sync-held-delete"
            class="px-2.5 py-1 rounded-r6 border border-danger/40 text-danger-text hover:bg-danger-soft disabled:opacity-40"
            :disabled="store.busy"
            @click="confirming = true"
          >
            {{ deleteLabel }}
          </button>
        </div>
      </div>
    </div>

    <ConfirmDialog
      :open="confirming"
      :title="t('syncHeld.confirmTitle', { count: held })"
      :description="t('syncHeld.confirmBody')"
      :confirm-label="deleteLabel"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="(value: boolean) => (confirming = value)"
      @confirm="onDelete"
    />
  </div>
</template>
