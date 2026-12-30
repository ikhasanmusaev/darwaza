<script setup lang="ts">
import { computed } from "vue";
import { foldText } from "../lib/foldText";
import FoldMark from "./FoldMark.vue";

/** Текст агента целиком; длинные ряды пустых строк и пробелов — метками с числом. */
const props = defineProps<{ text: string }>();
const pieces = computed(() => foldText(props.text));
</script>

<template>
  <!-- В одну строку: пробелы между тегами стали бы частью команды. -->
  <template v-for="(piece, i) in pieces" :key="i"><template v-if="typeof piece === 'string'">{{ piece }}</template><FoldMark v-else :fold="piece" /></template>
</template>
