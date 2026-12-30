<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";
import { ArrowLeft, GitBranch, Link2, Pencil, Unlink } from "lucide-vue-next";
import CiHostRuns from "../components/CiHostRuns.vue";
import CiTokens from "../components/CiTokens.vue";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import { useCiStore } from "../stores/ci";
import { useHostsStore } from "../stores/hosts";
import type { CiLink } from "../api/ci";

/**
 * CI у сервера (#180, этап 1): привязанные репозитории, их запуски и токены.
 * Только чтение: запуск и перезапуск — следующий этап, логи — тоже.
 * Без привязки и без токена приложение ничего не запрашивает.
 */
const { t } = useI18n();
const route = useRoute();
const router = useRouter();
const hosts = useHostsStore();
const ci = useCiStore();

const hostId = computed(() => Number(route.params.id));
const host = computed(() => hosts.hosts.find((h) => h.id === hostId.value) ?? null);
const loaded = ref(false);
const links = computed(() => ci.linksOf(hostId.value));

/** Какой репозиторий показан в списке запусков (общий блок `CiHostRuns`). */
const selectedId = ref<number | null>(null);
const selected = computed<CiLink | null>(() => links.value.find((l) => l.id === selectedId.value) ?? links.value[0] ?? null);

onMounted(async () => {
  await Promise.all([hosts.ensureLoaded(), ci.loadTokens(), ci.loadLinks(hostId.value)]);
  loaded.value = true;
});

// --- привязка репозитория ---
const repo = ref("");
const tokenId = ref<number | null>(null);
const branch = ref("");
const workflow = ref("");
const linkError = ref<string | null>(null);
const repoInput = ref<HTMLInputElement | null>(null);
const tokensBlock = ref<HTMLElement | null>(null);

async function addLink() {
  if (!repo.value.trim()) return;
  linkError.value = null;
  const saved = await ci.addLink({
    hostId: hostId.value,
    provider: "github",
    repo: repo.value.trim(),
    tokenId: tokenId.value,
    branch: branch.value.trim() || null,
    workflow: workflow.value.trim() || null,
  });
  if (!saved) {
    linkError.value = ci.error;
    return;
  }
  repo.value = "";
  branch.value = "";
  workflow.value = "";
  selectedId.value = saved.id;
}

/** Смена токена у связи; ветка и workflow уходят как были — ядро принимает три поля целиком. */
async function changeToken(link: CiLink, value: string) {
  linkError.value = null;
  const saved = await ci.updateLink(link.id, {
    tokenId: value === "" ? null : Number(value),
    branch: link.branch,
    workflow: link.workflow,
  });
  if (!saved) linkError.value = ci.error;
  else if (selected.value?.id === link.id) void ci.refresh(link.id);
}

/** Правка ветки и workflow у привязки; токен уходит как был — ядро принимает три поля целиком. */
const editing = ref<{ id: number; branch: string; workflow: string } | null>(null);
function startEdit(link: CiLink) {
  linkError.value = null;
  editing.value = { id: link.id, branch: link.branch ?? "", workflow: link.workflow ?? "" };
}
async function saveEdit(link: CiLink) {
  const draft = editing.value;
  if (!draft) return;
  linkError.value = null;
  const saved = await ci.updateLink(link.id, {
    tokenId: link.tokenId,
    branch: draft.branch.trim() || null,
    workflow: draft.workflow.trim() || null,
  });
  if (!saved) {
    linkError.value = ci.error;
    return;
  }
  editing.value = null;
  // Список запусков зависит от ветки и workflow.
  if (selected.value?.id === link.id) void ci.refresh(link.id);
}

const removing = ref<CiLink | null>(null);
async function confirmRemove() {
  const link = removing.value;
  removing.value = null;
  if (!link) return;
  if (!(await ci.removeLink(link.id))) linkError.value = ci.error;
}

function setup(what: "link" | "token") {
  if (what === "link") repoInput.value?.focus();
  else tokensBlock.value?.scrollIntoView({ block: "start" });
}

const INPUT = "w-full bg-surface-card border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent";
</script>

<template>
  <div class="max-w-3xl p-6" data-testid="ci-page">
    <div class="mb-5 flex items-center gap-3">
      <button
        type="button"
        class="inline-flex h-8 w-8 items-center justify-center rounded text-on-surface-muted hover:bg-surface-alt"
        :title="t('ci.back')"
        :aria-label="t('ci.back')"
        data-testid="ci-back"
        @click="router.push('/hosts')"
      >
        <ArrowLeft :size="18" />
      </button>
      <h2 class="text-lg font-semibold">{{ t("ci.title") }}</h2>
      <span v-if="host" class="text-sm text-on-surface-muted" data-testid="ci-host">{{ host.name }}</span>
    </div>

    <p v-if="loaded && !host" class="text-sm text-on-surface-muted" data-testid="ci-host-missing">{{ t("ci.hostMissing") }}</p>

    <template v-else-if="loaded">
      <p class="mb-4 text-xs text-on-surface-muted">{{ t("ci.intro") }}</p>

      <!-- Запуски выбранного репозитория -->
      <div class="flex max-h-[70vh] flex-col overflow-hidden rounded-r8 border border-edge bg-surface-card">
        <CiHostRuns v-model:selected-id="selectedId" :host-id="hostId" @setup="setup" />
      </div>

      <!-- Репозитории этого сервера -->
      <section class="mt-6" data-testid="ci-links">
        <h3 class="flex items-center gap-2 text-sm font-semibold text-on-surface"><Link2 :size="15" /> {{ t("ci.linksTitle") }}</h3>
        <ul v-if="links.length" class="mt-3 space-y-2">
          <li
            v-for="link in links"
            :key="link.id"
            class="flex flex-wrap items-center gap-2 rounded-r8 border px-3 py-2"
            :class="selected?.id === link.id ? 'border-accent bg-surface-card' : 'border-edge'"
            data-testid="ci-link"
            :data-id="link.id"
          >
            <button
              type="button"
              class="min-w-0 truncate font-mono text-sm text-on-surface hover:underline"
              :aria-pressed="selected?.id === link.id"
              data-testid="ci-link-select"
              @click="selectedId = link.id"
            >
              {{ link.repo }}
            </button>
            <span v-if="link.branch" class="inline-flex items-center gap-0.5 font-mono text-[11px] text-on-surface-muted">
              <GitBranch :size="11" />{{ link.branch }}
            </span>
            <span v-if="link.workflow" class="font-mono text-[11px] text-on-surface-muted">{{ link.workflow }}</span>
            <select
              class="ml-auto rounded border border-edge bg-surface-card px-2 py-1 text-xs text-on-surface"
              :value="link.tokenId ?? ''"
              :aria-label="t('ci.linkToken')"
              data-testid="ci-link-token"
              @change="changeToken(link, ($event.target as HTMLSelectElement).value)"
            >
              <option value="">{{ t("ci.linkNoToken") }}</option>
              <option v-for="item in ci.tokens" :key="item.id" :value="item.id">{{ item.label }}</option>
            </select>
            <button
              type="button"
              class="inline-flex items-center gap-1.5 rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt"
              :aria-expanded="editing?.id === link.id"
              data-testid="ci-link-edit"
              @click="editing?.id === link.id ? (editing = null) : startEdit(link)"
            >
              <Pencil :size="12" /> {{ t("ci.linkEdit") }}
            </button>
            <button
              type="button"
              class="inline-flex items-center gap-1.5 rounded-r6 border border-danger/40 px-2.5 py-1 text-xs text-danger-text hover:bg-danger-soft"
              data-testid="ci-link-remove"
              @click="removing = link"
            >
              <Unlink :size="12" /> {{ t("ci.linkRemove") }}
            </button>
            <!-- Ветка и workflow привязки: репозиторий не меняется — для другого её заводят заново. -->
            <form
              v-if="editing?.id === link.id"
              class="grid w-full gap-2 border-t border-edge-subtle pt-2 sm:grid-cols-[1fr_1fr_auto]"
              data-testid="ci-link-edit-form"
              @submit.prevent="saveEdit(link)"
            >
              <label class="text-[11px] text-on-surface-muted">
                {{ t("ci.linkBranch") }}
                <input v-model="editing.branch" type="text" :class="[INPUT, 'mt-0.5 font-mono']" autocomplete="off" spellcheck="false" data-testid="ci-link-edit-branch" />
              </label>
              <label class="text-[11px] text-on-surface-muted">
                {{ t("ci.linkWorkflow") }}
                <input v-model="editing.workflow" type="text" :class="[INPUT, 'mt-0.5 font-mono']" autocomplete="off" spellcheck="false" data-testid="ci-link-edit-workflow" />
              </label>
              <span class="flex items-end gap-2">
                <button
                  type="submit"
                  class="rounded bg-accent px-3 py-2 text-xs text-on-accent hover:bg-accent-hover"
                  data-testid="ci-link-edit-save"
                >
                  {{ t("form.save") }}
                </button>
                <button type="button" class="rounded border border-edge px-3 py-2 text-xs text-on-surface hover:bg-surface-alt" data-testid="ci-link-edit-cancel" @click="editing = null">
                  {{ t("form.cancel") }}
                </button>
              </span>
              <p class="text-[11px] text-on-surface-muted sm:col-span-3">{{ t("ci.linkEditHint") }}</p>
            </form>
          </li>
        </ul>

        <form class="mt-3 grid gap-3 rounded-r8 border border-edge px-3 py-3 sm:grid-cols-2" data-testid="ci-link-form" @submit.prevent="addLink">
          <div class="sm:col-span-2">
            <label class="mb-1 block text-xs text-on-surface-muted" for="ci-link-repo">{{ t("ci.linkRepo") }}</label>
            <input
              id="ci-link-repo"
              ref="repoInput"
              v-model="repo"
              type="text"
              :class="[INPUT, 'font-mono']"
              placeholder="owner/name"
              autocomplete="off"
              spellcheck="false"
              data-testid="ci-link-repo"
            />
            <p class="mt-1 text-[11px] text-on-surface-muted">{{ t("ci.linkGithubOnly") }}</p>
          </div>
          <div class="sm:col-span-2">
            <label class="mb-1 block text-xs text-on-surface-muted" for="ci-link-new-token">{{ t("ci.linkToken") }}</label>
            <select id="ci-link-new-token" v-model="tokenId" :class="INPUT" data-testid="ci-link-new-token">
              <option :value="null">{{ t("ci.linkNoToken") }}</option>
              <option v-for="item in ci.tokens" :key="item.id" :value="item.id">{{ item.label }}</option>
            </select>
          </div>
          <div>
            <label class="mb-1 block text-xs text-on-surface-muted" for="ci-link-branch">{{ t("ci.linkBranch") }}</label>
            <input id="ci-link-branch" v-model="branch" type="text" :class="[INPUT, 'font-mono']" autocomplete="off" spellcheck="false" data-testid="ci-link-branch" />
          </div>
          <div>
            <label class="mb-1 block text-xs text-on-surface-muted" for="ci-link-workflow">{{ t("ci.linkWorkflow") }}</label>
            <input id="ci-link-workflow" v-model="workflow" type="text" :class="[INPUT, 'font-mono']" autocomplete="off" spellcheck="false" data-testid="ci-link-workflow" />
          </div>
          <p v-if="linkError" class="text-xs text-danger-text sm:col-span-2" role="alert" data-testid="ci-link-error">{{ linkError }}</p>
          <div class="sm:col-span-2">
            <button
              type="submit"
              class="inline-flex items-center gap-1.5 rounded bg-accent px-3 py-1.5 text-xs text-on-accent hover:bg-accent-hover disabled:cursor-not-allowed disabled:opacity-60"
              :disabled="!repo.trim()"
              data-testid="ci-link-add"
            >
              {{ t("ci.linkAdd") }}
            </button>
          </div>
        </form>
      </section>

      <div ref="tokensBlock" class="mt-6"><CiTokens /></div>
    </template>

    <ConfirmDialog
      :open="removing !== null"
      :title="t('ci.linkRemoveTitle')"
      :description="t('ci.linkRemoveText', { repo: removing?.repo ?? '' })"
      :confirm-label="t('ci.linkRemove')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="(open: boolean) => !open && (removing = null)"
      @confirm="confirmRemove"
      @cancel="removing = null"
    />
  </div>
</template>
