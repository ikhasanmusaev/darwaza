<script setup lang="ts">
import { computed } from "vue";
import { useRoute } from "vue-router";
import PortForwardsPage from "../PortForwardsPage.vue";

/** «Пробросы»: пробросы портов через этот сервер; новый сразу заводится для него. */
const route = useRoute();
const hostId = computed(() => Number(route.params.id));
</script>

<template>
  <PortForwardsPage :host-id="hostId" />
</template>
