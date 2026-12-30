<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { visibleText } from "../lib/foreignText";

/**
 * Почему приложение не выполнит команду агента — на языке интерфейса. Один
 * текст для шага плана и для списка sudo в настройках сервера.
 *
 * Ядро присылает код и аргумент, а свой готовый текст (по-русски) — запасным:
 * он виден, когда кода здесь ещё нет. Путь, команда и запасной текст содержат
 * слова агента: только текстом, изолированно и через `visibleText`.
 */
const props = defineProps<{ code?: string; arg?: string; reason?: string }>();
const { t } = useI18n();

/** Программа из таблицы запретов ядра → ключ перевода «что именно». */
const NEVER_WHAT: Record<string, string> = {
  mkfs: "disk_format",
  fdisk: "partition_table",
  parted: "partition_table",
  shutdown: "power_off",
  poweroff: "power_off",
  reboot: "reboot",
  halt: "halt",
  init: "runlevel",
  visudo: "sudo_rules",
};
/** Код → место в тексте, куда встаёт чужая строка. */
const SLOTS: Record<string, string> = { protected_path: "path", secret_read: "path", secret_output: "command" };
/** Запасной текст ядра — целая фраза с путём внутри, ей места нужно больше. */
const REASON_MAX = 400;

const slot = computed(() => (props.code && props.arg ? SLOTS[props.code] : undefined));
/** Текст без чужих слов внутри. */
const own = computed(() => {
  if (props.code === "device_write" || props.code === "delete_root") return t(`agentPlan.blockedWhy.${props.code}`);
  const what = props.code === "never" ? NEVER_WHAT[props.arg ?? ""] : undefined;
  if (what) return t("agentPlan.blockedWhy.never", { what: t(`agentPlan.blockedWhat.${what}`) });
  return props.reason || slot.value ? null : t("agentPlan.blockedWhy.otherPlain");
});
const quoted = computed(() =>
  slot.value
    ? { key: `agentPlan.blockedWhy.${props.code}`, slot: slot.value, text: visibleText(props.arg ?? ""), dir: "ltr" }
    : { key: "agentPlan.blockedWhy.other", slot: "reason", text: visibleText(props.reason ?? "", REASON_MAX), dir: "auto" },
);
</script>

<template>
  <span v-if="own">{{ own }}</span>
  <i18n-t v-else :keypath="quoted.key" tag="span" scope="global">
    <template #[quoted.slot]><bdi :dir="quoted.dir">{{ quoted.text }}</bdi></template>
  </i18n-t>
</template>
