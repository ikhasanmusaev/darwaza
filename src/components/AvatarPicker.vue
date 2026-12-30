<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import HostAvatar from "./HostAvatar.vue";
import { avatarSeed, avatarValue, newSeed, seedPage } from "../lib/avatar";

/**
 * Выбор аватара хоста: «Авто» (знак ОС или буква) либо одна из сгенерированных
 * аватарок. Хранится `null` или `gen:<seed>`; картинки не хранятся — они
 * получаются из seed заново.
 */
const PAGE = 20;

const props = defineProps<{
  modelValue: string | null;
  name: string;
  osId?: string | null;
}>();
const emit = defineEmits<{ "update:modelValue": [value: string | null] }>();
const { t } = useI18n();

/** Основа страниц сетки: новая при каждом открытии формы. */
const base = newSeed();
const page = ref(0);
const current = computed(() => avatarSeed(props.modelValue));
/** Уже выбранная аватарка стоит первой, даже если её нет на этой странице. */
const seeds = computed(() => {
  const list = seedPage(base, page.value, PAGE);
  const mine = current.value;
  return mine && !list.includes(mine) ? [mine, ...list.slice(0, PAGE - 1)] : list;
});
</script>

<template>
  <div data-testid="avatar-picker">
    <div role="radiogroup" :aria-label="t('hosts.form.avatar')" class="flex flex-wrap items-center gap-2">
      <button
        type="button"
        role="radio"
        :aria-checked="current === null"
        data-testid="avatar-auto"
        class="inline-flex h-10 items-center gap-2 rounded-r8 border px-2 text-xs focus:outline-none focus-visible:ring-1 focus-visible:ring-accent"
        :class="current === null ? 'border-accent bg-surface-alt text-on-surface' : 'border-edge text-on-surface-muted hover:bg-surface-alt'"
        @click="emit('update:modelValue', null)"
      >
        <HostAvatar :name="name" :os-id="osId" :size="24" />
        {{ t("hosts.form.avatarAuto") }}
      </button>
      <button
        v-for="(seed, index) in seeds"
        :key="seed"
        type="button"
        role="radio"
        :aria-checked="current === seed"
        :aria-label="t('hosts.form.avatarOption', { n: index + 1 })"
        :data-seed="seed"
        data-testid="avatar-option"
        class="rounded-r8 border-2 p-0.5 focus:outline-none focus-visible:ring-1 focus-visible:ring-accent"
        :class="current === seed ? 'border-accent' : 'border-transparent hover:border-edge'"
        @click="emit('update:modelValue', avatarValue(seed))"
      >
        <HostAvatar :name="name" :avatar="avatarValue(seed)" :size="32" />
      </button>
      <button
        type="button"
        data-testid="avatar-more"
        class="h-10 rounded-r8 border border-edge px-3 text-xs text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
        @click="page += 1"
      >
        {{ t("hosts.form.avatarMore") }}
      </button>
    </div>
    <p class="mt-1 text-xs text-on-surface-muted">{{ t("hosts.form.avatarHint") }}</p>
  </div>
</template>
