<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import NotifyCard from "./NotifyCard.vue";
import {
  closeToast,
  CORNER_EDGE,
  CORNER_ROW,
  cornerBase,
  cornerReserved,
  hiddenToasts,
  openNote,
  pauseToasts,
  setPanelOpen,
  visibleToasts,
} from "../lib/notifyCenter";
import { leaveCorner } from "../lib/cornerLeave";
import { cornerMoved, dropStrayClick } from "../lib/cornerStack";

/**
 * Всплывашки в правом нижнем углу: не больше трёх, остальные — числом.
 *
 * Фокус не забирают и стоят ниже любых окон: слой окна решения закрывает их,
 * и щелчок, предназначенный окну, в них попасть не может. Стоят в углу рабочей
 * области: над полосами передач и правок и над карточкой итогов плана, а не
 * поверх них.
 *
 * Блок стоит всегда, пустой места не занимает: последней всплывашке надо где-то
 * уходить с эффектом.
 */
const { t } = useI18n();
const router = useRouter();

/** Карточка под всплывашками стала ниже — опускаемся плавно; выросла — место уступаем сразу. */
const settling = ref(false);
watch(cornerReserved, (now, before) => {
  settling.value = now < before;
});

// Итоги планов и «Закрыть всё» привязаны к окну, а не к рабочей области:
// сообщаем им, на сколько её поднимают полосы внизу.
const stack = ref<HTMLElement | null>(null);
let areaObserver: ResizeObserver | null = null;
onMounted(() => {
  const area = stack.value?.parentElement;
  if (!area) return;
  areaObserver = new ResizeObserver(() => {
    cornerBase.value = Math.max(0, window.innerHeight - area.getBoundingClientRect().bottom);
  });
  areaObserver.observe(area);
});
onBeforeUnmount(() => {
  areaObserver?.disconnect();
  cornerBase.value = 0;
});
</script>

<template>
  <div
    ref="stack"
    data-testid="notify-toasts"
    :data-moved="cornerMoved"
    role="status"
    aria-live="polite"
    class="absolute right-6 z-40 flex w-[min(24rem,calc(100vw-3rem))] flex-col gap-2"
    :class="settling ? 'transition-[bottom] duration-200 ease-out motion-reduce:transition-none' : ''"
    :style="{ bottom: `${CORNER_EDGE + CORNER_ROW + cornerReserved}px` }"
    @click.capture="dropStrayClick"
    @mouseenter="pauseToasts(true)"
    @mouseleave="pauseToasts(false)"
  >
    <button
      v-if="hiddenToasts > 0"
      type="button"
      data-testid="notify-toast-more"
      class="self-end rounded-r8 border border-edge bg-surface-card px-2.5 py-1 text-[11px] text-on-surface-muted shadow-e2 hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
      @click="setPanelOpen(true)"
    >
      {{ t("notify.more", { count: hiddenToasts }) }}
    </button>
    <TransitionGroup
      tag="div"
      class="flex flex-col gap-2"
      :css="false"
      move-class="transition-transform duration-200 ease-out motion-reduce:transition-none"
      @leave="(el, done) => leaveCorner(el, done, true)"
    >
      <NotifyCard
        v-for="note in visibleToasts"
        :key="note.id"
        :note="note"
        toast
        @go="openNote(router, note)"
        @close="closeToast(note.id)"
      />
    </TransitionGroup>
  </div>
</template>
