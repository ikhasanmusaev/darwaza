<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import type { ProtectPrepared } from "../api/protect";
import ConfirmDialog from "./ConfirmDialog.vue";
import { confirmLines } from "../lib/protectPlan";

/**
 * Подтверждение запуска протокола «Защиты» (#321, У2). Безопасный экран:
 * фокус при открытии — на «Отмена» (это делает `ConfirmDialog`), Enter запуск
 * не даёт — ни с кнопки отказа, ни из поля пароля (формы здесь нет).
 *
 * Страницу окно не повторяет: сервер, одна-две строки о главном и кнопки.
 * Факты — из подготовки ядра; выполнится текст, чей хеш стоит в ней: его
 * сверяет ядро, а прочитать можно на странице, под «Показать подробности».
 *
 * Пароль sudo живёт только в этом окне: уходит вверх одним событием и сразу
 * стирается; стирается и при любом закрытии. В журнал и консоль не пишется.
 */
const props = defineProps<{
  open: boolean;
  prepared: ProtectPrepared;
  hostName: string;
  protocolTitle: string;
  /** «Снять меры Darwaza»: другой заголовок и кнопка, остальное то же. */
  removal?: boolean;
}>();
const emit = defineEmits<{
  "update:open": [value: boolean];
  /** `acceptNoAddress` — отметка человека; `false`, если согласие не требовалось. */
  confirm: [sudoPassword: string | null, acceptNoAddress: boolean];
}>();
const { t, te } = useI18n();

const password = ref("");
/**
 * Адрес человека неизвестен, исключить его из блокировки нельзя: предупреждения
 * мало, нужна отдельная отметка. Снята при каждом открытии и у новой подготовки.
 */
const needsAddressConsent = computed(() => !props.removal && props.prepared.noClientAddress);
const addressConsent = ref(false);
watch(
  [() => props.open, () => props.prepared.preparedId],
  () => {
    password.value = "";
    addressConsent.value = false;
  },
);

const selected = computed(() => props.prepared.measures.filter((m) => m.state === "proposed" && m.selected));
const lines = computed(() => confirmLines(props.prepared, !!props.removal));
/** «Включить файрвол?» — у незнакомого протокола остаётся его название. */
const title = computed(() => {
  if (props.removal) return t("protect.remove.confirmTitle", { protocol: props.protocolTitle });
  const key = `protect.plain.ask.${props.prepared.protocolId}`;
  return te(key) ? t(key) : t("protect.run.confirmTitle", { protocol: props.protocolTitle });
});
const needsPassword = computed(() => props.prepared.needsSudoPassword);

function onConfirm() {
  const accepted = needsAddressConsent.value && addressConsent.value;
  if (needsAddressConsent.value && !accepted) return;
  addressConsent.value = false;
  const value = needsPassword.value ? password.value : null;
  password.value = "";
  emit("confirm", value, accepted);
}
</script>

<template>
  <ConfirmDialog
    :open="open"
    :title="title"
    :description="t('protect.plain.server', { host: hostName, target: `${prepared.user}@${prepared.address}` })"
    :confirm-label="removal ? t('protect.remove.confirmDo') : t('protect.run.confirmDo')"
    :cancel-label="t('form.cancel')"
    :confirm-disabled="selected.length === 0 || (needsPassword && password.length === 0) || (needsAddressConsent && !addressConsent)"
    :variant="removal ? 'danger' : 'default'"
    fresh-lock
    @update:open="(value: boolean) => emit('update:open', value)"
    @confirm="onConfirm"
  >
    <div class="space-y-2 text-sm" data-testid="protect-run-dialog">
      <p
        v-for="item in lines"
        :key="item.id"
        class="[overflow-wrap:anywhere]"
        :class="item.danger ? 'font-medium text-on-surface' : ''"
        data-testid="protect-run-line"
        :data-id="item.id"
      >
        {{ t(item.key, item.params) }}
      </p>

      <label v-if="needsPassword" class="block">
        <span class="text-on-surface">{{ t("protect.run.sudoLabel") }}</span>
        <input
          v-model="password"
          type="password"
          autocomplete="off"
          spellcheck="false"
          class="mt-1 block w-full rounded-r6 border border-edge bg-surface px-2 py-1 text-sm text-on-surface"
          data-testid="protect-run-sudo"
        />
        <span class="mt-1 block text-on-surface-muted">{{ t("protect.plain.confirm.sudo") }}</span>
      </label>

      <!-- Последним, рядом с кнопкой запуска: пока не отмечено, она неактивна. -->
      <label
        v-if="needsAddressConsent"
        class="flex cursor-pointer items-start gap-2 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-warning-text"
      >
        <input v-model="addressConsent" type="checkbox" class="accent-accent mt-0.5 shrink-0" data-testid="protect-run-no-address" />
        <span>{{ t("protect.run.noAddressConsent") }}</span>
      </label>
    </div>
  </ConfirmDialog>
</template>
