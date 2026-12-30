<script setup lang="ts">
import { computed } from "vue";
import { avatarLetter, avatarSeed, generateAvatar, osMark } from "../lib/avatar";

/**
 * Аватар хоста. Порядок: выбранная человеком сгенерированная картинка → знак
 * ОС, если она известна → первая буква названия.
 *
 * Картинка украшает, а не сообщает: имя хоста стоит рядом текстом, поэтому
 * она скрыта от экранного чтеца. Буква рисуется через `::before`, а не текстом:
 * иначе она прибавлялась бы к названию вкладки и строки («Aalpha») при
 * копировании и поиске по тексту.
 */
const props = withDefaults(
  defineProps<{
    name: string;
    /** `null` или чужой формат — «Авто»; `gen:<seed>` — сгенерированная. */
    avatar?: string | null;
    osId?: string | null;
    /** Сторона плитки в пикселях. */
    size?: number;
  }>(),
  { avatar: null, osId: null, size: 36 },
);

const generated = computed(() => {
  const seed = avatarSeed(props.avatar);
  return seed ? generateAvatar(seed) : null;
});
const mark = computed(() => (generated.value ? null : osMark(props.osId)));
const kind = computed(() => (generated.value ? "generated" : mark.value ? "os" : "letter"));
const box = computed(() => ({
  width: `${props.size}px`,
  height: `${props.size}px`,
  borderRadius: `${Math.round(props.size * 0.22)}px`,
  fontSize: `${Math.round(props.size * 0.44)}px`,
  background: generated.value?.background ?? mark.value?.color,
}));
</script>

<template>
  <span
    aria-hidden="true"
    data-testid="host-avatar"
    :data-kind="kind"
    :data-letter="kind === 'letter' ? avatarLetter(name) : undefined"
    class="before:content-[attr(data-letter)] inline-flex shrink-0 select-none items-center justify-center overflow-hidden font-semibold leading-none"
    :class="kind === 'letter' ? 'bg-surface-alt text-on-surface-muted' : 'text-white'"
    :style="box"
  >
    <svg v-if="generated" viewBox="0 0 24 24" class="h-full w-full">
      <path :d="generated.d" fill="currentColor" fill-opacity="0.92" />
    </svg>
    <svg v-else-if="mark" viewBox="0 0 24 24" class="h-[70%] w-[70%]">
      <path
        v-if="mark.stroke"
        :d="mark.d"
        fill="none"
        stroke="currentColor"
        stroke-width="2"
        stroke-linecap="round"
        stroke-linejoin="round"
      />
      <path v-else :d="mark.d" fill="currentColor" />
    </svg>
  </span>
</template>
