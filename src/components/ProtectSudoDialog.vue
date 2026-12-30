<script setup lang="ts">
import { ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import ConfirmDialog from "./ConfirmDialog.vue";

/**
 * Подтверждение действия «Защиты», которому может понадобиться пароль sudo:
 * подготовка на сервере без `sudo -n` и «Убрать след» (#321).
 *
 * Безопасный экран: фокус при открытии — на «Отмена», Enter действие не
 * запускает (формы нет). Пароль живёт только в этом окне: уходит вверх одним
 * событием и сразу стирается; стирается и при любом закрытии.
 */
const props = defineProps<{
  open: boolean;
  title: string;
  description: string;
  confirmLabel: string;
  /** Показать поле пароля; без пароля подтверждение недоступно. */
  needsPassword: boolean;
}>();
const emit = defineEmits<{
  "update:open": [value: boolean];
  confirm: [sudoPassword: string | null];
}>();
const { t } = useI18n();

const password = ref("");
watch(
  () => props.open,
  () => (password.value = ""),
);

function onConfirm() {
  const value = props.needsPassword ? password.value : null;
  password.value = "";
  emit("confirm", value);
}
</script>

<template>
  <ConfirmDialog
    :open="open"
    :title="title"
    :description="description"
    :confirm-label="confirmLabel"
    :cancel-label="t('form.cancel')"
    :confirm-disabled="needsPassword && password.length === 0"
    @update:open="(value: boolean) => emit('update:open', value)"
    @confirm="onConfirm"
  >
    <div class="space-y-2 text-xs" data-testid="protect-sudo-dialog">
      <slot />
      <label v-if="needsPassword" class="block">
        <span class="text-on-surface">{{ t("protect.run.sudoLabel") }}</span>
        <input
          v-model="password"
          type="password"
          autocomplete="off"
          spellcheck="false"
          class="mt-1 block w-full rounded-r6 border border-edge bg-surface px-2 py-1 text-sm text-on-surface"
          data-testid="protect-sudo-input"
        />
        <span class="mt-1 block text-on-surface-muted" data-testid="protect-sudo-note">{{ t("protect.sudo.note") }}</span>
      </label>
    </div>
  </ConfirmDialog>
</template>
