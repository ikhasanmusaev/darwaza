<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { ArrowRight, MapPin } from "lucide-vue-next";
import NewDot from "../components/NewDot.vue";
import PageHeader from "../components/PageHeader.vue";
import { FEATURES, isNew, isUnseen, type Feature } from "../lib/discover";
import { featureWhere, goToFeature } from "../lib/discoverGo";

/**
 * «Возможности»: что умеет приложение и где это лежит. «Перейти» открывает
 * экран и подсвечивает кнопку или настройку.
 */
const { t } = useI18n();
const router = useRouter();
const cards = computed(() => FEATURES.filter((feature) => feature.kind === "feature"));
const go = (feature: Feature) => goToFeature(router, feature);
</script>

<template>
  <div class="p-6" data-testid="features-page">
    <PageHeader :title="t('discover.featuresTitle')" :description="t('discover.featuresHint')" />

    <div class="grid grid-cols-1 gap-3 lg:grid-cols-2 2xl:grid-cols-3">
      <article
        v-for="feature in cards"
        :key="feature.id"
        data-testid="feature-card"
        :data-feature="feature.id"
        class="flex flex-col rounded-lg border border-edge bg-surface-card p-4"
      >
        <h3 class="flex flex-wrap items-center gap-2 text-body font-semibold text-on-surface">
          {{ t(`discover.items.${feature.id}.title`) }}
          <span
            v-if="isNew(feature)"
            class="inline-flex items-center gap-1.5 rounded-full bg-surface-alt px-2 py-0.5 text-[11px] font-normal text-accent-text"
            data-testid="feature-new"
          >
            <NewDot v-if="isUnseen(feature.id)" />
            {{ t("discover.new") }}
          </span>
        </h3>
        <p class="mt-1.5 text-sm text-on-surface-muted">{{ t(`discover.items.${feature.id}.what`) }}</p>
        <p class="mt-3 flex items-start gap-1.5 text-xs text-on-surface">
          <MapPin :size="14" class="mt-0.5 shrink-0 text-on-surface-muted" />
          <span class="min-w-0">{{ featureWhere(t, feature) }}</span>
        </p>
        <div class="mt-auto pt-4">
          <button
            type="button"
            data-testid="feature-go"
            class="inline-flex items-center gap-1.5 rounded-r8 border border-edge px-3 py-1.5 text-sm text-on-surface hover:bg-surface-alt"
            @click="go(feature)"
          >
            {{ t("discover.go") }}
            <ArrowRight :size="15" />
          </button>
        </div>
      </article>
    </div>
  </div>
</template>
