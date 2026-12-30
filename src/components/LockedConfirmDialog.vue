<script setup lang="ts">
import { ref } from "vue";
import {
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogOverlay,
  AlertDialogPortal,
  AlertDialogRoot,
  AlertDialogTitle,
} from "radix-vue";
import { useFreshLock } from "../lib/freshLock";

/**
 * Окно подтверждения с замком от случайного щелчка: для действий, где
 * человек подтверждает перечень (принять находки, подтвердить адреса, снять
 * снимок заново).
 *
 * - фокус при открытии — на отказе, Enter не подтверждает;
 * - подтверждение принимается, только если вопрос пробыл на экране срок
 *   замка; проверка — в обработчике, кнопка серой не делается;
 * - затемнение рисует библиотека.
 *
 * `lockKey` отличает один вопрос от другого; `undefined` — окно закрыто.
 * Перечень — в слоте.
 */
const props = defineProps<{
  lockKey: string | undefined;
  title: string;
  description: string;
  confirmLabel: string;
  cancelLabel: string;
  /** Начало `data-testid`: `<testid>-dialog`, `-cancel`, `-confirm`. */
  testid: string;
  /**
   * Правило «второе нажатие» (`useFreshLock`): окно висит долго, и поверх него
   * может всплыть другое. Второй щелчок по закрытому окну поверх это не подтвердит.
   */
  secondPress?: boolean;
  /** Поверх всего окна, включая экран разблокировки: вопрос о выходе из программы. */
  top?: boolean;
  /** Enter вне кнопок — отказ. На самой кнопке подтверждения он работает как обычно. */
  enterCancels?: boolean;
  /** Выделить отказ: главное действие здесь — ничего не прерывать. */
  cancelPrimary?: boolean;
  /** Ответ уже ушёл: второй раз его не отправить. */
  busy?: boolean;
}>();
const emit = defineEmits<{ confirm: []; cancel: [] }>();

const MAIN = "border-accent bg-transparent text-accent-text hover:bg-accent-soft";
const PLAIN = "border-edge bg-surface-alt text-on-surface hover:bg-edge-subtle";

const cancelButton = ref<HTMLButtonElement | null>(null);
const lock = useFreshLock(() => props.lockKey, {
  get secondPress() {
    return props.secondPress;
  },
});
const locked = lock.locked;

function focusCancel(event: Event) {
  event.preventDefault();
  cancelButton.value?.focus();
}
function onEnter(event: KeyboardEvent) {
  if (!props.enterCancels || event.target instanceof HTMLButtonElement) return;
  event.preventDefault();
  emit("cancel");
}
/** Единственный рубеж замка. */
function onConfirm(event: MouseEvent) {
  if (props.busy || !lock.allows(event)) return;
  emit("confirm");
}
</script>

<template>
  <AlertDialogRoot v-if="lockKey !== undefined" :open="true">
    <AlertDialogPortal>
      <AlertDialogOverlay class="fixed inset-0 bg-scrim" :class="top ? 'z-[210]' : 'z-40'" />
      <AlertDialogContent
        :data-testid="`${testid}-dialog`"
        class="fixed left-1/2 top-1/2 w-full max-w-lg dialog-center rounded-r12 border border-edge bg-surface-card p-6 shadow-e2 focus:outline-none"
        :class="top ? 'z-[210]' : 'z-50'"
        @open-auto-focus="focusCancel"
        @keydown.enter="onEnter"
        @escape-key-down="emit('cancel')"
      >
        <AlertDialogTitle class="mb-2 text-dialog-title text-on-surface">{{ title }}</AlertDialogTitle>
        <AlertDialogDescription class="text-body text-on-surface-muted">{{ description }}</AlertDialogDescription>
        <slot />
        <div class="mt-5 flex flex-wrap justify-end gap-2">
          <button
            ref="cancelButton"
            type="button"
            :data-testid="`${testid}-cancel`"
            class="rounded-r8 border px-3 py-1.5 text-sm"
            :class="cancelPrimary ? MAIN : PLAIN"
            @click="emit('cancel')"
          >
            {{ cancelLabel }}
          </button>
          <button
            type="button"
            :data-testid="`${testid}-confirm`"
            class="rounded-r8 border px-3 py-1.5 text-sm disabled:opacity-45"
            :class="cancelPrimary ? PLAIN : MAIN"
            :disabled="busy"
            :aria-disabled="locked"
            @click="onConfirm"
          >
            {{ confirmLabel }}
          </button>
        </div>
      </AlertDialogContent>
    </AlertDialogPortal>
  </AlertDialogRoot>
</template>
