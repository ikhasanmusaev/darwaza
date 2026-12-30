<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";
import { useI18n } from "vue-i18n";

const props = defineProps<{ path: string; pathTestId: string }>();
const emit = defineEmits<{ navigate: [path: string] }>();
const { t } = useI18n();
const editing = ref(false);
const editValue = ref("");
const inputEl = ref<HTMLInputElement | null>(null);

const crumbs = computed(() => {
  const normalized = props.path.replace(/\/+$/, "") || "/";
  const absolute = normalized.startsWith("/");
  const parts = normalized.split("/").filter(Boolean);
  let current = absolute ? "/" : "";
  const result = parts.map((label) => {
    current = current === "/" ? `/${label}` : current ? `${current}/${label}` : label;
    return { label, path: current };
  });
  return absolute ? [{ label: "/", path: "/" }, ...result] : result;
});

watch(
  () => props.path,
  () => {
    editing.value = false;
  },
);

async function startEdit() {
  editValue.value = props.path;
  editing.value = true;
  await nextTick();
  inputEl.value?.focus();
  inputEl.value?.select();
}

function submit() {
  const path = editValue.value.trim();
  if (!path) return;
  editing.value = false;
  emit("navigate", path);
}
</script>

<template>
  <div class="flex items-center gap-2 px-3 py-1.5 border-b border-edge-subtle" @click="startEdit">
    <form v-if="editing" class="min-w-0 flex-1" @submit.prevent="submit" @click.stop>
      <input
        ref="inputEl"
        v-model="editValue"
        class="w-full bg-surface border border-edge rounded-r6 px-2 py-1 font-mono text-[13px] text-on-surface focus:outline-none focus:border-accent"
        :data-testid="`${pathTestId}-input`"
        :aria-label="t('sftp.editPath')"
        @keydown.esc.prevent="editing = false"
      />
    </form>
    <nav v-else class="flex min-w-0 flex-1 items-center overflow-x-auto font-mono text-[13px]" :aria-label="t('sftp.pathBreadcrumbs')" :title="path">
      <template v-for="(crumb, index) in crumbs" :key="crumb.path">
        <span v-if="index > 0" class="px-1 text-on-surface-muted" aria-hidden="true">/</span>
        <button
          type="button"
          class="shrink-0 rounded hover:text-on-surface focus:outline-none focus:text-on-surface"
          :class="index === crumbs.length - 1 ? 'text-on-surface' : 'text-on-surface-muted'"
          :data-testid="index === crumbs.length - 1 ? pathTestId : `${pathTestId}-crumb-${index}`"
          :data-path="crumb.path"
          @click.stop="index === crumbs.length - 1 ? startEdit() : emit('navigate', crumb.path)"
        >
          {{ crumb.label }}
        </button>
      </template>
    </nav>
    <!-- Действия у пути (закладки): щелчок по ним не начинает правку пути. -->
    <div v-if="$slots.default" class="shrink-0" @click.stop>
      <slot />
    </div>
  </div>
</template>
