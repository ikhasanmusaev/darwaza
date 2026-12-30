<script setup lang="ts">
import LogsSection from "../components/LogsSection.vue";
import CrashReportsSection from "../components/CrashReportsSection.vue";

/**
 * «Журналы»: журнал действий помощника и отчёты о сбоях. Раньше лежали в
 * «Настройках», где их никто не искал: это не настройки, а записи.
 * Переключатель сбора отчётов остался в настройках.
 */
</script>

<template>
  <div class="p-6 max-w-3xl" data-testid="logs-page">
    <LogsSection />
    <CrashReportsSection part="list" />
  </div>
</template>
