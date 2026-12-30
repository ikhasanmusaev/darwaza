<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { ExternalLink, KeyRound, Loader2, ShieldAlert, Trash2 } from "lucide-vue-next";
import ConfirmDialog from "./ConfirmDialog.vue";
import { useCiStore } from "../stores/ci";
import type { CiRight, CiToken, CiTokenInspected } from "../api/ci";

/**
 * Токены доступа к CI (#180). Токен живёт в окне только в поле ввода, пока
 * человек его не сохранил: дальше он в хранилище секретов ядра, и окно его
 * больше не видит — только название, владельца, права и срок.
 *
 * Сохранение в два шага: сначала «Проверить токен» — ядро спрашивает сервис и
 * ничего не записывает, окно показывает, чей токен и что он может; затем
 * «Сохранить токен». Широкий токен сохраняется только после явного согласия.
 */
const { t, locale } = useI18n();
const ci = useCiStore();
onMounted(() => ci.loadTokens());

const label = ref("");
const token = ref("");
const inspected = ref<CiTokenInspected | null>(null);
const acceptWide = ref(false);
const busy = ref(false);
const formError = ref<string | null>(null);

/** Изменили токен — прежняя проверка к нему не относится. */
function onTokenInput() {
  inspected.value = null;
  acceptWide.value = false;
  formError.value = null;
}

async function inspect() {
  if (!token.value.trim() || busy.value) return;
  busy.value = true;
  formError.value = null;
  inspected.value = await ci.inspectToken("github", token.value.trim());
  if (!inspected.value) formError.value = ci.error;
  busy.value = false;
}

const canSave = computed(
  () => !!inspected.value && label.value.trim() !== "" && (!inspected.value.wide || acceptWide.value) && !busy.value,
);

async function save() {
  if (!canSave.value || !inspected.value) return;
  busy.value = true;
  formError.value = null;
  const saved = await ci.addToken("github", label.value.trim(), token.value.trim(), inspected.value.wide && acceptWide.value);
  busy.value = false;
  if (!saved) {
    // Ядро сочло токен широким, а проверка — нет: показываем согласие, а не молчим.
    if (ci.errorCode === "errors.ciTokenWide") inspected.value = { ...inspected.value, wide: true };
    else formError.value = ci.error;
    return;
  }
  label.value = "";
  token.value = "";
  inspected.value = null;
  acceptWide.value = false;
}

/** Права — как их называет сервис (`repo`, `read:org`): строки недоверенные, только текстом. */
function rightsText(rights: CiRight[]): string {
  return rights.join(", ");
}
const date = (at: number) => new Date(at * 1000).toLocaleDateString(locale.value);

const checking = ref<number | null>(null);
const rowError = ref<{ id: number; text: string } | null>(null);
async function check(item: CiToken) {
  checking.value = item.id;
  rowError.value = null;
  const ok = await ci.checkToken(item.id);
  if (!ok && ci.error) rowError.value = { id: item.id, text: ci.error };
  checking.value = null;
}

const removing = ref<CiToken | null>(null);
async function confirmRemove() {
  const item = removing.value;
  removing.value = null;
  if (!item) return;
  const ok = await ci.removeToken(item.id);
  if (!ok && ci.error) rowError.value = { id: item.id, text: ci.error };
}

const INPUT = "w-full bg-surface-card border border-edge rounded px-3 py-2 text-sm focus:outline-none focus:border-accent";
const BUTTON =
  "inline-flex items-center gap-1.5 rounded-r6 border border-edge bg-surface-card px-2.5 py-1 text-xs text-on-surface hover:bg-surface-alt disabled:opacity-40";
</script>

<template>
  <section data-testid="ci-tokens">
    <h3 class="flex items-center gap-2 text-sm font-semibold text-on-surface">
      <KeyRound :size="15" /> {{ t("ci.tokensTitle") }}
    </h3>
    <p class="mt-1 text-xs text-on-surface-muted">{{ t("ci.tokensHint") }}</p>

    <p v-if="ci.tokens.length === 0" class="mt-3 text-xs text-on-surface-muted" data-testid="ci-tokens-empty">
      {{ t("ci.tokensEmpty") }}
    </p>
    <ul v-else class="mt-3 space-y-2">
      <li
        v-for="item in ci.tokens"
        :key="item.id"
        class="rounded-r8 border border-edge bg-surface-card px-3 py-2"
        data-testid="ci-token"
        :data-id="item.id"
      >
        <div class="flex flex-wrap items-center gap-2">
          <span class="text-sm font-medium text-on-surface" data-testid="ci-token-label">{{ item.label }}</span>
          <span
            v-if="item.wide"
            class="inline-flex items-center gap-1 rounded-r6 border border-warning/50 bg-warning-soft px-1.5 py-0.5 text-[11px] text-warning-text"
            data-testid="ci-token-wide"
          >
            <ShieldAlert :size="11" /> {{ t("ci.tokenWide") }}
          </span>
          <span class="ml-auto flex items-center gap-1.5">
            <button type="button" :class="BUTTON" :disabled="checking === item.id" data-testid="ci-token-check" @click="check(item)">
              <Loader2 v-if="checking === item.id" :size="12" class="animate-spin" />
              {{ t("ci.tokenCheck") }}
            </button>
            <button
              type="button"
              class="inline-flex items-center gap-1.5 rounded-r6 border border-danger/40 px-2.5 py-1 text-xs text-danger-text hover:bg-danger-soft"
              data-testid="ci-token-remove"
              @click="removing = item"
            >
              <Trash2 :size="12" /> {{ t("ci.tokenRemove") }}
            </button>
          </span>
        </div>
        <p class="mt-1 flex flex-wrap gap-x-3 gap-y-0.5 text-[11px] text-on-surface-muted">
          <span class="font-mono" data-testid="ci-token-host">{{ item.host }}</span>
          <span v-if="item.login">{{ t("ci.tokenOwner", { login: item.login }) }}</span>
          <span v-if="item.rights.length" data-testid="ci-token-rights">{{ t("ci.tokenRights", { rights: rightsText(item.rights) }) }}</span>
          <span v-else-if="!item.wide" data-testid="ci-token-rights">{{ t("ci.tokenRightsUnknown") }}</span>
          <span v-if="item.expiresAt" data-testid="ci-token-expires">{{ t("ci.tokenExpires", { date: date(item.expiresAt) }) }}</span>
        </p>
        <p v-if="item.wide" class="mt-1 text-[11px] text-warning-text">{{ t("ci.tokenWideWarning") }}</p>
        <p v-if="rowError?.id === item.id" class="mt-1 text-[11px] text-danger-text" data-testid="ci-token-error">{{ rowError.text }}</p>
      </li>
    </ul>

    <form class="mt-4 space-y-3 rounded-r8 border border-edge px-3 py-3" data-testid="ci-token-form" @submit.prevent="inspected ? save() : inspect()">
      <div class="flex flex-wrap items-center gap-2">
        <button type="button" :class="BUTTON" data-testid="ci-token-create" @click="ci.openTokenPage('github', false)">
          <ExternalLink :size="12" /> {{ t("ci.tokenCreate") }}
        </button>
        <span class="text-[11px] text-on-surface-muted">{{ t("ci.tokenCreateHint") }}</span>
      </div>
      <div>
        <label class="mb-1 block text-xs text-on-surface-muted" for="ci-token-label-input">{{ t("ci.tokenLabel") }}</label>
        <input id="ci-token-label-input" v-model="label" type="text" :class="INPUT" autocomplete="off" data-testid="ci-token-label-input" />
      </div>
      <div>
        <label class="mb-1 block text-xs text-on-surface-muted" for="ci-token-input">{{ t("ci.tokenValue") }}</label>
        <input
          id="ci-token-input"
          v-model="token"
          type="password"
          :class="INPUT"
          autocomplete="off"
          spellcheck="false"
          data-testid="ci-token-input"
          @input="onTokenInput"
        />
        <!-- Куда уйдёт токен, сказано до отправки: адрес постоянный, человек его не вводит. -->
        <p class="mt-1 text-[11px] text-on-surface-muted" data-testid="ci-token-sent-to">
          {{ t("ci.tokenSentTo", { host: inspected?.host ?? "api.github.com" }) }}
        </p>
      </div>

      <div v-if="inspected" class="rounded-r6 bg-surface-alt px-3 py-2 text-xs text-on-surface" data-testid="ci-token-inspected">
        <p v-if="inspected.login">{{ t("ci.tokenOwner", { login: inspected.login }) }}</p>
        <p v-if="inspected.rights.length">{{ t("ci.tokenRights", { rights: rightsText(inspected.rights) }) }}</p>
        <p v-else-if="!inspected.wide">{{ t("ci.tokenRightsUnknown") }}</p>
        <p v-if="inspected.expiresAt">{{ t("ci.tokenExpires", { date: date(inspected.expiresAt) }) }}</p>
        <div v-if="inspected.wide" class="mt-2 rounded-r6 border border-warning/50 bg-warning-soft px-2.5 py-2 text-warning-text" data-testid="ci-token-wide-consent">
          <p class="flex items-start gap-1.5"><ShieldAlert :size="14" class="mt-0.5 shrink-0" /> {{ t("ci.tokenWideWarning") }}</p>
          <label class="mt-1.5 flex items-center gap-2 text-on-surface">
            <input v-model="acceptWide" type="checkbox" class="accent-accent" data-testid="ci-token-wide-accept" />
            {{ t("ci.tokenWideAccept") }}
          </label>
        </div>
      </div>

      <p v-if="formError" class="text-xs text-danger-text" role="alert" data-testid="ci-token-form-error">{{ formError }}</p>

      <div class="flex items-center gap-2">
        <button v-if="!inspected" type="submit" :class="BUTTON" :disabled="!token.trim() || busy" data-testid="ci-token-inspect">
          <Loader2 v-if="busy" :size="12" class="animate-spin" /> {{ t("ci.tokenInspect") }}
        </button>
        <button
          v-else
          type="submit"
          class="inline-flex items-center gap-1.5 rounded bg-accent px-3 py-1.5 text-xs text-on-accent hover:bg-accent-hover disabled:cursor-not-allowed disabled:opacity-60"
          :disabled="!canSave"
          data-testid="ci-token-save"
        >
          <Loader2 v-if="busy" :size="12" class="animate-spin" /> {{ t("ci.tokenSave") }}
        </button>
      </div>
    </form>

    <ConfirmDialog
      :open="removing !== null"
      :title="t('ci.tokenRemoveTitle')"
      :description="t('ci.tokenRemoveText', { label: removing?.label ?? '' })"
      :confirm-label="t('ci.tokenRemove')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="(open: boolean) => !open && (removing = null)"
      @confirm="confirmRemove"
      @cancel="removing = null"
    />
  </section>
</template>
