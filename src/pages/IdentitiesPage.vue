<script setup lang="ts">
import { computed, ref, onMounted } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { Plus, Key, Pencil, Trash2, Loader2, FileKey, Fingerprint } from "lucide-vue-next";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import PageHeader, { type PageFilter } from "../components/PageHeader.vue";
import { useIdentitiesStore } from "../stores/identities";
import { identitiesApi, type Identity, type IdentityListItem, type RemoveUnusedResult } from "../api/identities";
import { errorText } from "../lib/errors";
import { parseTimestamp } from "../lib/relativeTime";

const { t, locale } = useI18n();
const router = useRouter();
const store = useIdentitiesStore();

const identityToDelete = ref<Identity | null>(null);
const usedByHosts = ref<string[]>([]);
const localError = ref<string | null>(null);
const searchQuery = ref("");
const selectedKind = ref<"all" | "private_key" | "password">("all");

onMounted(() => store.ensureLoaded());

const filters = computed<PageFilter[]>(() => [
  { id: "all", label: t("identities.filterAll") },
  { id: "private_key", label: t("identities.filterPrivateKey") },
  { id: "password", label: t("identities.filterPassword") },
]);

const filteredIdentities = computed(() => {
  const query = searchQuery.value.trim().toLowerCase();
  return store.identities.filter((identity) => {
    if (selectedKind.value !== "all" && identity.kind !== selectedKind.value) return false;
    if (!query) return true;
    return (
      identity.label.toLowerCase().includes(query) ||
      (identity.keyPath?.toLowerCase().includes(query) ?? false)
    );
  });
});

function kindIcon(kind: Identity["kind"]) {
  if (kind === "private_key") return FileKey;
  if (kind === "password") return Fingerprint;
  return Key;
}

function kindLabel(kind: Identity["kind"]) {
  if (kind === "private_key") return t("identities.kindPrivateKey");
  if (kind === "password") return t("identities.kindPassword");
  return t("identities.kindAgent");
}

function usageCount(identity: Identity): number {
  return (identity as Identity & { usedBy?: number }).usedBy ?? 0;
}

function editIdentity(id: number) {
  router.push(`/identities/${id}/edit`);
}

async function deleteIdentity(id: number) {
  const identity = store.getById(id);
  if (!identity) return;
  localError.value = null;
  try {
    usedByHosts.value = await identitiesApi.usedBy(id);
    identityToDelete.value = identity;
  } catch (e) {
    localError.value = errorText(e);
  }
}

async function onConfirmDelete() {
  if (!identityToDelete.value) return;
  try {
    await store.remove(identityToDelete.value.id);
  } catch (e) {
    localError.value = errorText(e);
  } finally {
    identityToDelete.value = null;
  }
}

function onCancelDelete() {
  identityToDelete.value = null;
}

/**
 * Очистка неиспользуемых паролей, которые завела форма хоста. Сами ничего не
 * удаляем: человек видит перечень и подтверждает. В ядро уходят ровно те
 * записи, что были в окне; каждую оно перепроверяет само.
 */
const cleanupList = ref<IdentityListItem[] | null>(null);
const cleanupBusy = ref(false);
const cleanupError = ref<string | null>(null);
const cleanupResult = ref<{
  removed: number;
  skipped: { label: string; reason: string }[];
  secretsLeft: string[];
  /** Сколько записей ядро не успело рассмотреть из-за сбоя. */
  untouched: number;
} | null>(null);

function openCleanup() {
  cleanupError.value = null;
  cleanupResult.value = null;
  // Снимок на момент открытия: список за окном может измениться.
  cleanupList.value = [...store.cleanable];
}

/** Названия у лишних записей почти одинаковые — различает их дата создания. */
function createdText(item: IdentityListItem): string | null {
  const at = parseTimestamp(item.createdAt);
  return at === null ? null : new Date(at).toLocaleString(locale.value);
}

const KNOWN_REASONS = ["notFound", "notPassword", "notFromHostForm", "inUse"];

async function onConfirmCleanup() {
  const list = cleanupList.value;
  cleanupList.value = null;
  if (!list || list.length === 0 || cleanupBusy.value) return;
  const label = (id: number) => list.find((item) => item.id === id)?.label ?? `#${id}`;
  cleanupBusy.value = true;
  try {
    const result: RemoveUnusedResult = await store.removeUnusedPasswords(list.map((item) => item.id));
    cleanupResult.value = {
      removed: result.removed.length,
      skipped: result.skipped.map((item) => ({
        label: label(item.id),
        reason: KNOWN_REASONS.includes(item.reason) ? item.reason : "other",
      })),
      secretsLeft: result.secretsLeft.map(label),
      untouched: list.length - result.removed.length - result.skipped.length,
    };
    // Сбой посреди списка: сделанное выше остаётся сделанным, остальное не тронуто.
    if (result.error) cleanupError.value = errorText(result.error);
  } catch (e) {
    cleanupError.value = errorText(e);
  } finally {
    cleanupBusy.value = false;
  }
}
</script>

<template>
  <div class="p-6">
    <PageHeader
      v-model:search-query="searchQuery"
      v-model:selected-filter="selectedKind"
      :title="t('identities.title')"
      :description="t('identities.manageDescription')"
      :search-placeholder="t('hosts.search')"
      :filters="filters"
      :count-label="t('identities.count', { count: filteredIdentities.length })"
    >
      <RouterLink
        to="/identities/new"
        class="inline-flex items-center gap-1.5 px-3 py-1.5 text-sm rounded-r8 bg-accent hover:bg-accent-hover active:bg-accent-active text-on-accent"
      >
        <Plus :size="16" />
        {{ t("identities.add") }}
      </RouterLink>
    </PageHeader>

    <!-- Лишние пароли от формы хоста: предлагаем удалить, сами не удаляем. -->
    <div
      v-if="store.cleanable.length > 0"
      class="mb-4 flex flex-wrap items-center gap-3 rounded-r8 border border-edge bg-surface-alt px-3 py-2"
      data-testid="identities-cleanup-bar"
    >
      <p class="min-w-0 flex-1 text-xs text-on-surface-muted">{{ t("identities.cleanupHint") }}</p>
      <button
        type="button"
        data-testid="identities-cleanup"
        class="inline-flex items-center gap-1.5 rounded-r8 border border-danger/50 px-3 py-1.5 text-sm text-danger-text hover:bg-danger-soft disabled:opacity-40"
        :disabled="cleanupBusy"
        @click="openCleanup"
      >
        <Trash2 :size="15" />
        {{ t("identities.cleanup", { count: store.cleanable.length }) }}
      </button>
    </div>

    <div
      v-if="cleanupError"
      role="alert"
      data-testid="identities-cleanup-error"
      class="mb-4 rounded-r8 border border-danger/40 bg-danger-soft px-3 py-2 text-sm text-danger-text"
    >
      {{ cleanupError }}
    </div>

    <div
      v-if="cleanupResult"
      role="status"
      data-testid="identities-cleanup-result"
      class="mb-4 rounded-r8 border border-edge bg-surface-card px-3 py-2 text-sm text-on-surface"
    >
      <p>{{ t("identities.cleanupDone", { count: cleanupResult.removed }) }}</p>
      <p v-if="cleanupError && cleanupResult.untouched > 0" class="mt-1 text-warning-text" data-testid="identities-cleanup-untouched">
        {{ t("identities.cleanupUntouched", { count: cleanupResult.untouched }) }}
      </p>
      <div v-if="cleanupResult.skipped.length > 0" class="mt-2" data-testid="identities-cleanup-skipped">
        <p class="text-warning-text">{{ t("identities.cleanupSkipped", { count: cleanupResult.skipped.length }) }}</p>
        <ul class="mt-1 list-disc pl-5 text-xs text-on-surface-muted">
          <li v-for="(item, index) in cleanupResult.skipped" :key="index">
            <span class="text-on-surface">{{ item.label }}</span> — {{ t(`identities.cleanupReason.${item.reason}`) }}
          </li>
        </ul>
      </div>
      <div v-if="cleanupResult.secretsLeft.length > 0" class="mt-2" data-testid="identities-cleanup-secrets-left">
        <p class="text-warning-text">{{ t("identities.cleanupSecretsLeft", { count: cleanupResult.secretsLeft.length }) }}</p>
        <ul class="mt-1 list-disc pl-5 text-xs text-on-surface">
          <li v-for="(name, index) in cleanupResult.secretsLeft" :key="index">{{ name }}</li>
        </ul>
      </div>
      <button
        type="button"
        data-testid="identities-cleanup-result-ok"
        class="mt-2 rounded-r6 border border-edge px-2.5 py-1 text-xs hover:bg-surface-alt"
        @click="cleanupResult = null"
      >
        {{ t("planResult.dismiss") }}
      </button>
    </div>

    <div
      v-if="store.loading"
      class="flex items-center justify-center gap-2 py-16 text-on-surface-muted"
    >
      <Loader2 :size="18" class="animate-spin" />
      <span class="text-sm">{{ t("common.loading") }}</span>
    </div>

    <div
      v-else-if="store.error || localError"
      class="bg-danger-soft border border-danger/40 text-danger-text text-sm rounded-r8 px-3 py-2 mb-4"
    >
      {{ store.error || localError }}
    </div>

    <div
      v-else-if="filteredIdentities.length === 0"
      class="flex flex-col items-center justify-center py-16 text-on-surface-muted"
    >
      <Key :size="40" class="mb-3 opacity-40" />
      <p class="text-sm">{{ t("identities.empty") }}</p>
    </div>

    <div v-else class="overflow-x-auto">
      <table class="w-full min-w-[760px] border-collapse" data-testid="identities-table">
        <thead>
          <tr class="border-b border-edge-subtle text-left">
            <th class="px-3 py-2 text-overline uppercase text-on-surface-muted">
              {{ t("identities.form.label") }}
            </th>
            <th class="px-3 py-2 text-overline uppercase text-on-surface-muted">
              {{ t("identities.kind") }}
            </th>
            <th class="px-3 py-2 text-overline uppercase text-on-surface-muted">
              {{ t("identities.source") }}
            </th>
            <th class="px-3 py-2 text-overline uppercase text-on-surface-muted text-right">
              {{ t("palette.section.actions") }}
            </th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="identity in filteredIdentities"
            :key="identity.id"
            data-testid="identity-row"
            class="h-16 border-b border-edge-subtle hover:bg-surface-alt"
          >
            <td class="px-3 py-3">
              <div class="flex items-center gap-3 min-w-0">
                <span
                  class="w-9 h-9 rounded-r8 bg-surface-alt flex items-center justify-center text-on-surface-muted shrink-0"
                >
                  <component :is="kindIcon(identity.kind)" :size="17" />
                </span>
                <div class="min-w-0">
                  <div class="flex flex-wrap items-center gap-2 text-body font-semibold text-on-surface break-words">
                    <span data-testid="identity-label">{{ identity.label }}</span>
                    <!-- Ни один хост на запись не ссылается — по признаку ядра. -->
                    <span
                      v-if="identity.unused"
                      data-testid="identity-unused"
                      class="inline-flex rounded-full border border-edge px-2 py-0.5 text-[11px] font-normal text-on-surface-muted"
                    >
                      {{ t("identities.unused") }}
                    </span>
                  </div>
                  <div class="text-xs text-on-surface-muted break-words">
                    <span v-if="identity.keyPath" class="font-mono">{{ identity.keyPath }}</span>
                    <span v-else-if="usageCount(identity) > 0">
                      {{ t("identities.usageCount", { count: usageCount(identity) }) }}
                    </span>
                    <span v-if="identity.hasPassphrase"> · passphrase</span>
                  </div>
                </div>
              </div>
            </td>
            <td class="px-3 py-3">
              <span
                class="inline-flex px-2 py-0.5 rounded-full text-xs"
                :class="
                  identity.kind === 'private_key'
                    ? 'bg-info/10 text-info'
                    : identity.kind === 'password'
                      ? 'bg-warning-soft text-warning-text'
                      : 'bg-surface-alt text-on-surface-muted'
                "
              >
                {{ kindLabel(identity.kind) }}
              </span>
            </td>
            <td class="px-3 py-3 text-xs text-on-surface-muted">
              {{ identity.keyPath ? t("identities.sourceFile") : t("identities.sourceKeyring") }}
            </td>
            <td class="px-3 py-3">
              <div class="flex items-center justify-end gap-1">
                <button
                  type="button"
                  class="inline-flex items-center justify-center w-8 h-8 rounded-r8 hover:bg-surface-card text-on-surface-muted hover:text-on-surface"
                  :title="t('hosts.edit')"
                  @click="editIdentity(identity.id)"
                >
                  <Pencil :size="16" />
                </button>
                <button
                  type="button"
                  class="inline-flex items-center justify-center w-8 h-8 rounded-r8 hover:bg-danger-soft text-on-surface-muted hover:text-danger-text"
                  :title="t('hosts.delete')"
                  @click="deleteIdentity(identity.id)"
                >
                  <Trash2 :size="16" />
                </button>
              </div>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <p class="mt-5 text-xs text-on-surface-muted">{{ t("identities.manageDescription") }}</p>

    <ConfirmDialog
      :open="identityToDelete !== null"
      :title="t('dialog.deleteTitle')"
      :description="
        identityToDelete
          ? `${identityToDelete.label} — ${t('dialog.deleteDescription')}${usedByHosts.length ? ` ${t('identities.deleteUsage', { count: usedByHosts.length, names: usedByHosts.join(', ') })}` : ''}`
          : t('dialog.deleteDescription')
      "
      :confirm-label="t('form.delete')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="
        (v) => {
          if (!v) identityToDelete = null;
        }
      "
      @confirm="onConfirmDelete"
      @cancel="onCancelDelete"
    />

    <ConfirmDialog
      :open="cleanupList !== null"
      :title="t('identities.cleanupTitle', { count: cleanupList?.length ?? 0 })"
      :description="t('identities.cleanupIntro')"
      :confirm-label="t('identities.cleanupConfirm', { count: cleanupList?.length ?? 0 })"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="
        (v) => {
          if (!v) cleanupList = null;
        }
      "
      @confirm="onConfirmCleanup"
      @cancel="cleanupList = null"
    >
      <div data-testid="identities-cleanup-details">
        <!-- Что удалится — поимённо: число без перечня подтверждать нельзя. -->
        <ul class="max-h-48 list-disc space-y-0.5 overflow-auto pl-5 text-on-surface" data-testid="identities-cleanup-list">
          <li v-for="item in cleanupList ?? []" :key="item.id" class="break-all" data-testid="identities-cleanup-item">
            {{ item.label }}
            <span v-if="createdText(item)" class="text-xs text-on-surface-muted" data-testid="identities-cleanup-created">
              · {{ t("identities.cleanupCreated", { date: createdText(item) }) }}
            </span>
          </li>
        </ul>
        <p class="mt-3 text-xs text-warning-text">{{ t("identities.cleanupForever") }}</p>
        <p class="mt-1 text-xs text-warning-text">{{ t("identities.cleanupSync") }}</p>
        <p class="mt-2 text-xs">{{ t("identities.cleanupKept") }}</p>
      </div>
    </ConfirmDialog>
  </div>
</template>
