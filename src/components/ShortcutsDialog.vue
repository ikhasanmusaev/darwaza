<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { DialogClose, DialogContent, DialogOverlay, DialogPortal, DialogRoot, DialogTitle } from "radix-vue";
import { X } from "lucide-vue-next";
import { shortcutSections, shortcutsHelpOpen } from "../lib/shortcutsHelp";

/** Список сочетаний клавиш: из палитры и по ссылке под списком серверов. */
const { t } = useI18n();
const sections = computed(() => shortcutSections());
</script>

<template>
  <DialogRoot v-model:open="shortcutsHelpOpen">
    <DialogPortal>
      <DialogOverlay class="fixed inset-0 z-40 bg-scrim" />
      <DialogContent
        data-testid="shortcuts-dialog"
        :aria-describedby="undefined"
        class="dialog-center fixed left-1/2 top-1/2 z-50 flex max-h-[80vh] w-full max-w-lg flex-col rounded-r12 border border-edge bg-surface-card shadow-e2 focus:outline-none"
      >
        <div class="flex items-center gap-3 border-b border-edge-subtle p-5">
          <DialogTitle class="min-w-0 flex-1 text-dialog-title text-on-surface">{{ t("shortcuts.title") }}</DialogTitle>
          <DialogClose
            class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-r8 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
            :aria-label="t('discover.close')"
            data-testid="shortcuts-close"
          >
            <X :size="16" />
          </DialogClose>
        </div>
        <div class="min-h-0 flex-1 overflow-auto px-5 py-3">
          <section v-for="section in sections" :key="section.id" class="mb-4 last:mb-0">
            <h3 class="text-overline uppercase text-on-surface-muted">{{ t(`shortcuts.sections.${section.id}`) }}</h3>
            <dl class="mt-1 divide-y divide-edge-subtle">
              <div v-for="row in section.rows" :key="row.id" class="flex items-baseline gap-4 py-1.5" data-testid="shortcut-row" :data-shortcut="row.id">
                <dt class="min-w-0 flex-1 text-sm text-on-surface">{{ t(`shortcuts.items.${row.id}`) }}</dt>
                <dd class="flex shrink-0 gap-1.5">
                  <kbd
                    v-for="key in row.keys"
                    :key="key"
                    class="rounded-r6 border border-edge bg-surface-alt px-1.5 py-0.5 font-mono text-[11px] text-on-surface-muted"
                    >{{ key }}</kbd
                  >
                </dd>
              </div>
            </dl>
          </section>
        </div>
      </DialogContent>
    </DialogPortal>
  </DialogRoot>
</template>
