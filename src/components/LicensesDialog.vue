<script setup lang="ts">
import { ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { DialogClose, DialogContent, DialogDescription, DialogOverlay, DialogPortal, DialogRoot, DialogTitle } from "radix-vue";
import { X } from "lucide-vue-next";

/**
 * Лицензии библиотек и шрифтов, которые входят в программу. Текст собирает
 * `scripts/third-party-licenses.py`; он большой, поэтому грузится при открытии.
 */
const open = defineModel<boolean>("open", { required: true });
const { t } = useI18n();

const parts = ref<string[]>([]);
const failed = ref(false);

watch(open, async (shown) => {
  if (!shown || parts.value.length > 0) return;
  failed.value = false;
  try {
    const { default: text } = await import("../../THIRD-PARTY-LICENSES.txt?raw");
    parts.value = text.split(`\n${"=".repeat(80)}\n`).map((part) => part.trim());
  } catch {
    failed.value = true;
  }
});
</script>

<template>
  <DialogRoot v-model:open="open">
    <DialogPortal>
      <DialogOverlay class="fixed inset-0 z-40 bg-scrim" />
      <DialogContent
        data-testid="licenses-dialog"
        class="dialog-center fixed left-1/2 top-1/2 z-50 flex max-h-[80vh] w-full max-w-3xl flex-col rounded-r12 border border-edge bg-surface-card shadow-e2 focus:outline-none"
      >
        <div class="flex items-start gap-3 border-b border-edge-subtle p-5">
          <div class="min-w-0 flex-1">
            <DialogTitle class="text-dialog-title text-on-surface">{{ t("settings.licenses") }}</DialogTitle>
            <DialogDescription class="mt-0.5 text-xs text-on-surface-muted">{{ t("settings.licensesHint") }}</DialogDescription>
          </div>
          <DialogClose
            class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-r8 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
            :aria-label="t('discover.close')"
            data-testid="licenses-close"
          >
            <X :size="16" />
          </DialogClose>
        </div>
        <p v-if="failed" class="p-5 text-sm text-danger-text" data-testid="licenses-failed">{{ t("settings.licensesFailed") }}</p>
        <!-- tabindex: длинный текст прокручивается и с клавиатуры. -->
        <div v-else tabindex="0" class="min-h-0 flex-1 select-text overflow-auto px-5 py-3 focus:outline-none" data-testid="licenses-text">
          <pre
            v-for="(part, index) in parts"
            :key="index"
            class="whitespace-pre-wrap break-words border-b border-edge-subtle py-3 font-mono text-xs text-on-surface last:border-b-0"
            style="content-visibility: auto; contain-intrinsic-size: auto 300px"
            >{{ part }}</pre
          >
        </div>
      </DialogContent>
    </DialogPortal>
  </DialogRoot>
</template>
