<script setup lang="ts">
import { computed, onMounted } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import {
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogOverlay,
  DialogPortal,
  DialogRoot,
  DialogTitle,
} from "radix-vue";
import { Sparkles, X } from "lucide-vue-next";
import {
  WHATS_NEW_VERSION,
  freshFeatures,
  rememberWhatsNewShown,
  shouldShowWhatsNew,
  whatsNewOpen,
  type Feature,
} from "../lib/discover";
import { useHostsStore } from "../stores/hosts";
import { goToFeature } from "../lib/discoverGo";
import { useSessionsStore } from "../stores/sessions";

/**
 * «Что нового»: короткий список новинок версии. «Показать» открывает экран и
 * подсвечивает место. Само показывается один раз после обновления, потом
 * открывается из «Настройки → О программе».
 */
const { t } = useI18n();
const router = useRouter();
const fresh = computed(() => freshFeatures());

// Самопоказ после обновления. Список серверов не прочитался (например,
// хранилище ещё заперто) — в этот запуск окно не показываем: само оно не
// срочное, а из «О программе» открывается всегда.
onMounted(async () => {
  const hosts = useHostsStore();
  try {
    await hosts.ensureLoaded();
  } catch {
    return;
  }
  if (shouldShowWhatsNew(hosts.hosts.length > 0)) whatsNewOpen.value = true;
});

function setOpen(open: boolean) {
  whatsNewOpen.value = open;
  // Закрыли любым способом — для этой версии само больше не покажется.
  if (!open) rememberWhatsNewShown();
}

function show(feature: Feature) {
  setOpen(false);
  goToFeature(router, feature);
}

function openAll() {
  setOpen(false);
  useSessionsStore().setActive(null);
  void router.push("/features");
}
</script>

<template>
  <DialogRoot :open="whatsNewOpen" @update:open="setOpen">
    <DialogPortal>
      <DialogOverlay class="fixed inset-0 z-40 bg-scrim" />
      <DialogContent
        data-testid="whats-new"
        class="dialog-center fixed left-1/2 top-1/2 z-50 flex max-h-[80vh] w-full max-w-lg flex-col rounded-r12 border border-edge bg-surface-card shadow-e2 focus:outline-none"
      >
        <div class="flex items-start gap-3 border-b border-edge-subtle p-5">
          <span class="flex h-9 w-9 shrink-0 items-center justify-center rounded-r8 bg-surface-alt text-accent-text">
            <Sparkles :size="18" />
          </span>
          <div class="min-w-0 flex-1">
            <DialogTitle class="text-dialog-title text-on-surface">{{ t("discover.whatsNewTitle", { version: WHATS_NEW_VERSION }) }}</DialogTitle>
            <DialogDescription class="mt-0.5 text-xs text-on-surface-muted">{{ t("discover.whatsNewHint") }}</DialogDescription>
          </div>
          <DialogClose
            class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-r8 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
            :aria-label="t('discover.close')"
            data-testid="whats-new-close"
          >
            <X :size="16" />
          </DialogClose>
        </div>

        <ul class="min-h-0 flex-1 divide-y divide-edge-subtle overflow-auto">
          <li v-for="feature in fresh" :key="feature.id" class="flex items-start gap-3 px-5 py-3" data-testid="whats-new-item" :data-feature="feature.id">
            <div class="min-w-0 flex-1">
              <p class="text-body font-semibold text-on-surface">{{ t(`discover.items.${feature.id}.title`) }}</p>
              <p class="mt-0.5 text-xs text-on-surface-muted">{{ t(`discover.items.${feature.id}.what`) }}</p>
            </div>
            <button
              type="button"
              data-testid="whats-new-show"
              class="shrink-0 rounded-r8 border border-edge px-3 py-1.5 text-xs text-on-surface hover:bg-surface-alt"
              @click="show(feature)"
            >
              {{ t("discover.show") }}
            </button>
          </li>
        </ul>

        <div class="flex items-center justify-between gap-3 border-t border-edge-subtle px-5 py-3">
          <button type="button" class="text-xs text-accent-text hover:underline" data-testid="whats-new-all" @click="openAll">
            {{ t("discover.allFeatures") }}
          </button>
          <DialogClose class="rounded-r8 bg-surface-alt px-3 py-1.5 text-sm text-on-surface hover:bg-surface-card" data-testid="whats-new-ok">
            {{ t("discover.gotIt") }}
          </DialogClose>
        </div>
      </DialogContent>
    </DialogPortal>
  </DialogRoot>
</template>
