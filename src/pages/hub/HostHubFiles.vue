<script setup lang="ts">
import { computed } from "vue";
import { useRoute } from "vue-router";
import SftpPage from "../SftpPage.vue";

/**
 * «Файлы»: тот же экран с двумя панелями, но правая сразу открыта на этом
 * сервере. Панели общие с экраном «SFTP» в боковой панели.
 */
const route = useRoute();
const hostId = computed(() => Number(route.params.id));
</script>

<template>
  <SftpPage :host-id="hostId" />
</template>
