<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from "vue";
import { useI18n } from "vue-i18n";
import { Copy, Check, ShieldCheck, TriangleAlert } from "lucide-vue-next";
import { writeClipboardText } from "../api/clipboard";
import { errorText } from "../lib/errors";
import { AUDIT_SEVERITIES, type AuditCheckRow, type AuditSeverity } from "../lib/auditView";

/**
 * Одна проверка аудита (#282). Три слоя, которые нельзя смешивать:
 *
 * 1. текст приложения — название, «почему важно», оговорки (из локалей по id);
 * 2. вывод сервера (`evidence`) — недоверенный: отдельной цитатой, моноширинно,
 *    с подписью, чтобы сервер не мог «посоветовать» что-то от имени приложения;
 * 3. команда исправления (`fix`) — шаблон приложения: только показать и
 *    скопировать. Кнопки «Исправить» нет.
 */
const props = defineProps<{
  row: AuditCheckRow;
  /** Путь в «Защиту» сервера, если для этой проверки в каталоге есть мера. */
  protectPath?: string | null;
}>();
const { t, te } = useI18n();

const title = computed(() => {
  const key = `audit.checks.${props.row.id}.title`;
  // Проверка, которой эта версия окна не знает: показываем её номер, а не ключ.
  return te(key) ? t(key) : t("audit.unknownCheck", { id: props.row.id });
});
const isFinding = computed(() => props.row.status === "finding");
/** Уровень находки; незнакомый или пустой — «к сведению», а не сырой ключ на экране. */
const severity = computed<AuditSeverity | null>(() => {
  if (!isFinding.value) return null;
  const level = props.row.severity as AuditSeverity;
  return AUDIT_SEVERITIES.includes(level) ? level : "info";
});

/**
 * «Почему важно». У одной проверки находка бывает разной по сути, и общая
 * фраза тогда говорит неправду, поэтому сначала ищем более точную:
 * - `whyEmpty` — ядро пометило находку оговоркой `emptyPassword` (B8: поле
 *   пароля пустое, а не хеш);
 * - `whyNoEsm` — оговорка `esmMissing` (C6: у Ubuntu кончилась обычная
 *   поддержка, а Ubuntu Pro не подключён);
 * - `whyOpenPolicy` — оговорка `ufwAllowsIncoming` (E3: ufw включён, но
 *   входящие по умолчанию разрешены — «файрвола не видно» тут неправда);
 * - `whyInfo` — находка уровня «к сведению» (A2: root только по ключу; E5:
 *   пароль выключен; C6: расширенная поддержка).
 */
const why = computed(() => {
  const base = `audit.checks.${props.row.id}`;
  const marks = props.row.qualifiers ?? [];
  const variants = [
    marks.includes("emptyPassword") ? "whyEmpty" : "",
    marks.includes("esmMissing") ? "whyNoEsm" : "",
    marks.includes("ufwAllowsIncoming") ? "whyOpenPolicy" : "",
    severity.value === "info" ? "whyInfo" : "",
    "why",
  ];
  const key = variants.filter(Boolean).map((name) => `${base}.${name}`).find((k) => te(k));
  return key ? t(key) : "";
});

const reason = computed(() => {
  if (props.row.status === "unsupported") return t("audit.reasons.unsupported");
  if (props.row.status !== "notChecked") return "";
  const key = `audit.reasons.${props.row.notCheckedReason}`;
  return props.row.notCheckedReason && te(key) ? t(key) : t("audit.reasons.other");
});

/**
 * Оговорки-предупреждения о последствиях правки: не серой строкой среди
 * прочих, а цветом предупреждения рядом с командой исправления — там, где
 * человек решает, выполнять ли её.
 */
const FIX_WARNINGS = ["ranAsRoot", "allUpdates"];
const known = computed(() => (props.row.qualifiers ?? []).filter((q) => te(`audit.qualifiers.${q}`)));
const qualifiers = computed(() => known.value.filter((q) => !FIX_WARNINGS.includes(q)).map((q) => t(`audit.qualifiers.${q}`)));
const fixWarnings = computed(() => known.value.filter((q) => FIX_WARNINGS.includes(q)).map((q) => t(`audit.qualifiers.${q}`)));
/** Числа и короткие значения к находке: порт, дни, выпуск. Только знакомые имена. */
const params = computed(() =>
  Object.entries(props.row.params ?? {})
    .filter(([name]) => te(`audit.params.${name}`))
    .map(([name, value]) => t(`audit.params.${name}`, { value: String(value) })),
);

const SEVERITY_CLASS: Record<string, string> = {
  critical: "border-danger bg-danger text-on-accent",
  high: "border-danger/50 bg-danger-soft text-danger-text",
  medium: "border-warning/50 bg-warning-soft text-warning-text",
  low: "border-edge bg-surface-alt text-on-surface",
  info: "border-edge bg-transparent text-on-surface-muted",
};

/** Для находки есть мера в «Защите» (#321): ссылка на раздел, а не запуск. */
const protectTo = computed(() => (props.row.status === "finding" ? (props.protectPath ?? null) : null));

const copied = ref(false);
const copyError = ref<string | null>(null);
let timer: ReturnType<typeof setTimeout> | undefined;
onBeforeUnmount(() => clearTimeout(timer));

async function copyFix() {
  if (!props.row.fix) return;
  copyError.value = null;
  try {
    await writeClipboardText(props.row.fix);
    copied.value = true;
    clearTimeout(timer);
    timer = setTimeout(() => {
      copied.value = false;
    }, 2000);
  } catch (e) {
    copyError.value = errorText(e);
  }
}
</script>

<template>
  <li
    class="rounded-r8 border border-edge bg-surface-card px-3 py-2.5"
    data-testid="audit-check"
    :data-id="row.id"
    :data-status="row.status"
    :data-severity="severity ?? undefined"
  >
    <div class="flex flex-wrap items-center gap-2">
      <span
        v-if="severity"
        class="rounded-r6 border px-1.5 py-0.5 text-[11px] font-medium uppercase tracking-wide"
        :class="SEVERITY_CLASS[severity]"
        data-testid="audit-severity"
      >
        {{ t(`audit.severity.${severity}`) }}
      </span>
      <span class="text-sm font-medium text-on-surface" data-testid="audit-check-title">{{ title }}</span>
      <span class="ml-auto font-mono text-[11px] text-on-surface-faint">{{ row.id }}</span>
    </div>

    <!-- Не проверено: причина сразу под названием, серым — это не «пройдено». -->
    <p v-if="reason" class="mt-1 text-xs text-on-surface-muted" data-testid="audit-reason">{{ reason }}</p>

    <p v-if="isFinding && why" class="mt-1.5 text-xs leading-relaxed text-on-surface-muted" data-testid="audit-why">
      {{ why }}
    </p>
    <!-- Оговорки и параметры — у любого статуса: «пройдено по файлам настроек»
         и «не проверено, выпуск такой-то» без них читаются увереннее, чем есть. -->
    <ul v-if="qualifiers.length || params.length" class="mt-1.5 space-y-0.5 text-xs text-on-surface-muted">
      <li v-for="line in params" :key="line" data-testid="audit-param">{{ line }}</li>
      <li v-for="line in qualifiers" :key="line" data-testid="audit-qualifier">{{ line }}</li>
    </ul>

    <figure v-if="row.evidence?.length" class="mt-2" data-testid="audit-evidence">
      <figcaption class="text-[11px] text-on-surface-faint">{{ t("audit.evidenceLabel") }}</figcaption>
      <blockquote class="mt-0.5 border-l-2 border-edge pl-2">
        <pre
          v-for="(line, index) in row.evidence"
          :key="index"
          class="whitespace-pre-wrap break-all font-mono text-[11px] leading-relaxed text-on-surface-muted"
          data-testid="audit-evidence-line"
        >{{ line }}</pre>
      </blockquote>
    </figure>

    <!-- Предупреждение о последствиях видно и тогда, когда команды нет. -->
    <p
      v-for="line in isFinding && !row.fix ? fixWarnings : []"
      :key="line"
      class="mt-2 flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
      data-testid="audit-fix-warning"
    >
      <TriangleAlert :size="13" class="mt-0.5 shrink-0" /> {{ line }}
    </p>

    <div v-if="isFinding && row.fix" class="mt-2" data-testid="audit-fix">
      <p
        v-for="line in fixWarnings"
        :key="line"
        class="mb-1.5 flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
        data-testid="audit-fix-warning"
      >
        <TriangleAlert :size="13" class="mt-0.5 shrink-0" /> {{ line }}
      </p>
      <p class="text-[11px] text-on-surface-faint">{{ t("audit.fixLabel") }}</p>
      <div class="mt-0.5 flex items-start gap-2">
        <code
          class="min-w-0 flex-1 select-all whitespace-pre-wrap break-all rounded border border-edge-subtle bg-surface px-2 py-1 font-mono text-[11px] leading-relaxed text-on-surface"
          data-testid="audit-fix-command"
        >{{ row.fix }}</code>
        <button
          type="button"
          class="inline-flex shrink-0 items-center gap-1 rounded-r6 border border-edge bg-surface-card px-2 py-1 text-xs text-on-surface hover:bg-surface-alt"
          data-testid="audit-fix-copy"
          @click="copyFix"
        >
          <component :is="copied ? Check : Copy" :size="12" />
          {{ copied ? t("audit.copied") : t("audit.copy") }}
        </button>
      </div>
      <p v-if="copyError" class="mt-1 text-xs text-danger-text" data-testid="audit-fix-copy-error">{{ copyError }}</p>
    </div>

    <RouterLink
      v-if="protectTo"
      :to="protectTo"
      class="mt-2 inline-flex items-center gap-1 text-xs text-accent-text underline underline-offset-2 hover:no-underline"
      data-testid="audit-to-protect"
    >
      <ShieldCheck :size="13" /> {{ t("audit.toProtect") }}
    </RouterLink>
  </li>
</template>
