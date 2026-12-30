<script setup lang="ts">
import { useI18n } from "vue-i18n";

/** Точка «новое»: гаснет после первого открытия отмеченного места. */
const { t } = useI18n();
</script>

<template>
  <span
    data-testid="new-dot"
    class="inline-block h-2 w-2 shrink-0 rounded-full bg-accent"
    :title="t('discover.new')"
    :aria-label="t('discover.new')"
    role="img"
  />
</template>
