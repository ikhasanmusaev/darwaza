<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { Bell, BellOff } from "lucide-vue-next";
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from "radix-vue";
import NotifyCard from "./NotifyCard.vue";
import {
  NOTE_GROUPS,
  centerLocked,
  clearDnd,
  clearNotes,
  dnd,
  markAllRead,
  notes,
  openNote,
  panelOpen,
  setDnd,
  setPanelOpen,
  unreadCount,
  type Note,
  type NoteGroup,
} from "../lib/notifyCenter";

/**
 * Колокольчик со счётчиком непрочитанного и панель истории.
 *
 * История — по группам, новые сверху. «Не беспокоить» видно на самом
 * колокольчике, и оно всегда со сроком: на час или до перезапуска.
 */
const { t, locale } = useI18n();
const router = useRouter();

const groups = computed(() =>
  NOTE_GROUPS.map((id) => ({ id, list: notes.value.filter((n) => n.group === id) })).filter((g) => g.list.length > 0),
);
const dndOn = computed(() => dnd.value !== null);
const dndText = computed(() => {
  const state = dnd.value;
  if (!state) return "";
  if (state.until === null) return t("notify.dndUntilRestart");
  const time = new Date(state.until).toLocaleTimeString(locale.value, { hour: "2-digit", minute: "2-digit" });
  return t("notify.dndUntil", { time });
});
const label = computed(() => {
  const text = unreadCount.value > 0 ? t("notify.bellUnread", { count: unreadCount.value }) : t("notify.title");
  return dndOn.value ? `${text}. ${dndText.value}` : text;
});
const groupLabel = (id: NoteGroup) => t(`notify.group.${id}`);
const go = (note: Note) => openNote(router, note);
</script>

<template>
  <PopoverRoot :open="panelOpen" @update:open="setPanelOpen">
    <PopoverTrigger as-child>
      <button
        type="button"
        data-testid="notify-bell"
        :data-dnd="dndOn"
        :disabled="centerLocked"
        class="relative ml-2 inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-r6 border border-edge text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
        :class="dndOn ? 'border-warning/50 text-warning-text' : ''"
        :aria-label="label"
        :title="label"
      >
        <component :is="dndOn ? BellOff : Bell" :size="14" />
        <span
          v-if="unreadCount > 0"
          data-testid="notify-bell-count"
          class="absolute -right-1.5 -top-1.5 min-w-[16px] rounded-full bg-accent px-1 text-center font-mono text-[10px] leading-4 text-on-accent"
        >{{ unreadCount > 99 ? "99+" : unreadCount }}</span>
      </button>
    </PopoverTrigger>
    <PopoverPortal>
      <PopoverContent
        align="end"
        :side-offset="6"
        data-testid="notify-panel"
        class="z-[45] flex max-h-[min(36rem,calc(100vh-5rem))] w-[min(26rem,calc(100vw-2rem))] flex-col rounded-r8 border border-edge bg-surface-card text-on-surface shadow-e2 outline-none"
      >
        <header class="flex items-center gap-2 border-b border-edge-subtle px-3 py-2">
          <h2 class="min-w-0 flex-1 truncate text-sm font-semibold">{{ t("notify.title") }}</h2>
          <button
            type="button"
            data-testid="notify-read-all"
            class="rounded-r6 px-2 py-1 text-xs text-on-surface-muted hover:bg-surface-alt hover:text-on-surface disabled:opacity-50 outline-none focus-visible:ring-2 focus-visible:ring-accent"
            :disabled="unreadCount === 0"
            @click="markAllRead"
          >
            {{ t("notify.readAll") }}
          </button>
          <button
            type="button"
            data-testid="notify-clear"
            class="rounded-r6 px-2 py-1 text-xs text-on-surface-muted hover:bg-surface-alt hover:text-on-surface disabled:opacity-50 outline-none focus-visible:ring-2 focus-visible:ring-accent"
            :disabled="notes.length === 0"
            @click="clearNotes"
          >
            {{ t("notify.clear") }}
          </button>
        </header>

        <!-- «Не беспокоить»: всегда со сроком, и видно, что именно оно не глушит. -->
        <section
          data-testid="notify-dnd"
          :data-on="dndOn"
          class="border-b border-edge-subtle px-3 py-2 text-xs"
          :class="dndOn ? 'bg-warning-soft text-warning-text' : 'text-on-surface-muted'"
        >
          <div class="flex flex-wrap items-center gap-2">
            <BellOff :size="14" class="shrink-0" />
            <template v-if="dndOn">
              <p class="min-w-0 flex-1 font-semibold" data-testid="notify-dnd-state">{{ dndText }}</p>
              <button
                type="button"
                data-testid="notify-dnd-off"
                class="rounded-r6 border border-warning bg-surface-card px-2 py-0.5 text-on-surface hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
                @click="clearDnd"
              >
                {{ t("notify.dndOff") }}
              </button>
            </template>
            <template v-else>
              <p class="min-w-0 flex-1">{{ t("notify.dnd") }}</p>
              <button
                type="button"
                data-testid="notify-dnd-hour"
                class="rounded-r6 border border-edge bg-surface-card px-2 py-0.5 text-on-surface hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
                @click="setDnd(60)"
              >
                {{ t("notify.dndHour") }}
              </button>
              <button
                type="button"
                data-testid="notify-dnd-restart"
                class="rounded-r6 border border-edge bg-surface-card px-2 py-0.5 text-on-surface hover:bg-surface-alt outline-none focus-visible:ring-2 focus-visible:ring-accent"
                @click="setDnd(null)"
              >
                {{ t("notify.dndRestart") }}
              </button>
            </template>
          </div>
          <p class="mt-1 text-[11px]" :class="dndOn ? '' : 'text-on-surface-faint'">{{ t("notify.dndHint") }}</p>
        </section>

        <div class="min-h-0 flex-1 overflow-y-auto">
          <p v-if="notes.length === 0" data-testid="notify-empty" class="px-3 py-8 text-center text-xs text-on-surface-muted">
            {{ t("notify.empty") }}
          </p>
          <section v-for="group in groups" :key="group.id" data-testid="notify-group" :data-group="group.id">
            <h3 class="sticky top-0 bg-surface-alt px-3 py-1 text-overline uppercase text-on-surface-muted">
              {{ groupLabel(group.id) }}
            </h3>
            <div class="divide-y divide-edge-subtle">
              <NotifyCard v-for="note in group.list" :key="note.id" :note="note" @go="go(note)" />
            </div>
          </section>
        </div>
        <p class="border-t border-edge-subtle px-3 py-1.5 text-[11px] text-on-surface-faint">{{ t("notify.untilRestart") }}</p>
      </PopoverContent>
    </PopoverPortal>
  </PopoverRoot>
</template>
