<script setup lang="ts">
/**
 * Знак Darwaza: дверная рама и створка-«d». Контуры — из файлов логотипа
 * (`symbol-dark.svg`, `symbol-light.svg`), пропорции не подправлять.
 *
 * Цвета тоже оттуда, а не из токена `accent`: на светлой теме они разные.
 * Рама — тот же цвет вполовину.
 *
 * `size` — высота. Знак построен на сетке из 14 клеток по высоте, поэтому при
 * кратной 7 высоте края ложатся в пиксели; мельче 16 его не ставят.
 */
withDefaults(defineProps<{ size?: number }>(), { size: 21 });
</script>

<template>
  <svg
    :width="(size * 6) / 7"
    :height="size"
    viewBox="6 3 36 42"
    fill="currentColor"
    aria-hidden="true"
    class="shrink-0 text-[#0D9488] dark:text-[#2DBEAA]"
    data-testid="gate-mark"
  >
    <path d="M6 45V3H33V9H12V45Z" fill-opacity="0.5" />
    <path d="M18 45V24L36 15V3H42V45ZM24 39H36V21.71L24 27.71Z" />
  </svg>
</template>
