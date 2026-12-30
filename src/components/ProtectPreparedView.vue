<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { ChevronDown, TriangleAlert } from "lucide-vue-next";
import type { ProtectCommand, ProtectMeasure, ProtectPort, ProtectPrepared, ProtectWarning } from "../api/protect";
import { consequenceOnTop, isServicePort, planView, ruleCloses, type PlanLine } from "../lib/protectPlan";
import { openPortsOf, phaseKey, portKey, portNumber } from "../lib/protectView";

/**
 * Итог подготовки протокола «Защиты» (#321): показывает **только** то, что
 * пришло от ядра. Сверху — коротко и простыми словами: что изменится, что
 * проверить самому, что будет при сбое; под этим выбор и «Запустить…». Команды,
 * файлы, проверки, откат и хеш — под «Показать подробности». Что можно
 * свернуть, решает `lib/protectPlan.ts`; сворачивание только прячет: текст и
 * хеш от него не меняются.
 *
 * Галочки и выбор значений окно не применяет само: оно просит ядро пересобрать
 * текст (`select`), и показывает то, что ядро вернуло, — вместе с новым хешем.
 * Строки с сервера (адрес, пути) идут только текстом.
 */
const props = defineProps<{
  prepared: ProtectPrepared;
  /** Имя сервера в Darwaza: по одному адресу его узнают хуже. */
  hostName: string;
  /** Идёт пересборка текста: галочки ждут. */
  busy: boolean;
  /** Подготовке больше 5 минут: менять выбор уже нельзя. */
  expired: boolean;
  /** Подготовка «Снять меры Darwaza»: меры не предлагаются, а снимаются. */
  removal?: boolean;
  /** Запускать сейчас нельзя по причине вне подготовки (на сервере уже идёт прогон). */
  runLocked?: boolean;
}>();
const emit = defineEmits<{
  select: [measureIds: string[], choices: Record<string, string>, openPorts: string[]];
  run: [];
  /** «Убрать след» прошлого прогона: страница откроет подтверждение. */
  cleanup: [];
}>();
const { t, te, locale } = useI18n();

const locked = computed(() => props.busy || props.expired);
const selectedIds = computed(() =>
  props.prepared.measures.filter((m) => m.state === "proposed" && m.selected).map((m) => m.id),
);
const currentChoices = computed(() =>
  Object.fromEntries(props.prepared.measures.flatMap((m) => m.choices.map((c) => [c.key, c.selected]))),
);

/**
 * Галочка и переключатель показывают ответ ядра, а не щелчок: после каждого
 * щелчка строка меры рисуется заново из данных. Иначе при отказе ядра на
 * экране осталось бы то, чего в тексте прогона нет.
 */
const redraw = ref(0);

function toggle(measure: ProtectMeasure) {
  redraw.value += 1;
  if (locked.value || !measure.optional) return;
  const ids = measure.selected
    ? selectedIds.value.filter((id) => id !== measure.id)
    : [...selectedIds.value, measure.id];
  emit("select", ids, currentChoices.value, openPorts.value);
}
function choose(key: string, value: string) {
  redraw.value += 1;
  if (locked.value || currentChoices.value[key] === value) return;
  emit("select", selectedIds.value, { ...currentChoices.value, [key]: value }, openPorts.value);
}

// ───────── П2: порты, слушающие наружу ─────────

/** Отмеченные порты — из ответа ядра: окно их не помнит само. */
const openPorts = computed(() => openPortsOf(props.prepared));
/** «Закроется» — только то, что так назвало ядро (`closesOutside`), а не снятая галочка. */
const closing = computed(() => new Set((props.prepared.closesOutside ?? []).map(portKey)));
const portCloses = (port: ProtectPort) => closing.value.has(portKey(port));

function togglePort(port: ProtectPort) {
  redraw.value += 1;
  if (locked.value || port.ssh || port.viaDocker || port.rule) return;
  const key = portKey(port);
  const next = port.selected ? openPorts.value.filter((k) => k !== key) : [...openPorts.value, key];
  emit("select", selectedIds.value, currentChoices.value, next);
}
/**
 * Подсказка у порта: вид (`web`, `db`, `service`, `unknown`) называет ядро, окно
 * только выбирает текст. Незнакомый вид — как неизвестная служба.
 */
const HINT_KEYS: Record<string, string> = { web: "hintWeb", db: "hintDb", service: "hintService", unknown: "hintUnknown" };
const hintKind = (port: ProtectPort) => (port.kind in HINT_KEYS ? port.kind : "unknown");
const hintText = (port: ProtectPort) => t(`protect.ports.${HINT_KEYS[hintKind(port)]}`);
/** Подсказка нужна там, где человек решает: порт закроется, это база или служебный порт. */
const hasHint = (port: ProtectPort) =>
  !port.ssh &&
  !port.viaDocker &&
  !port.rule &&
  (portCloses(port) || isServicePort(port) || hintKind(port) === "db");
/** Что станет с портом. Открытым называем только то, что точно останется открытым. */
function portState(port: ProtectPort): { key: string; closes: boolean } {
  if (port.ssh) return { key: "ssh", closes: false };
  if (port.viaDocker) return { key: "viaDocker", closes: false };
  if (port.rule) return ruleCloses(port) ? { key: "closesByRule", closes: true } : { key: "opensByRule", closes: false };
  if (portCloses(port)) return { key: "closes", closes: true };
  return { key: isServicePort(port) ? "service" : "stays", closes: false };
}
const RULE_ACTIONS = ["allow", "deny", "limit", "reject"];
const ruleAction = (action: string) => t(`protect.ports.action.${RULE_ACTIONS.includes(action) ? action : "other"}`);

/** Запуск возможен: ничего не мешает, срок не вышел, есть что выполнять. */
const canRun = computed(
  () =>
    !locked.value &&
    !props.runLocked &&
    props.prepared.blockedBy.length === 0 &&
    selectedIds.value.length > 0 &&
    props.prepared.commands.length > 0,
);

// ───────── что наверху, а что в подробностях ─────────

const plan = computed(() => planView(props.prepared, !!props.removal));
const lineText = (item: PlanLine) => t(item.key, item.params);
const target = computed(() => `${props.prepared.user}@${props.prepared.address}`);
/** «Включаем файрвол на сервере …»; запускать нельзя — только, о каком сервере речь. */
const doingText = computed(() => {
  const params = { host: props.hostName, target: target.value };
  if (plan.value.summary.length === 0) return t("protect.plain.server", params);
  const key = `protect.plain.${props.removal ? "removing" : "doing"}.${props.prepared.protocolId}`;
  return te(key) ? t(key, params) : t("protect.plain.server", params);
});
const foldedCount = computed(() => plan.value.folded.length + plan.value.foldedConsequences.length);
/** Меры в подробностях: их строки, а если списка наверху нет — и сам список. */
const detailMeasures = computed(() =>
  plan.value.measuresOnTop
    ? props.prepared.measures.filter((m) => m.state === "proposed" && m.selected && m.lines.length > 0)
    : props.prepared.measures,
);
/** Свёрнуто у каждой новой подготовки; пересборка под галочку раскрытое не трогает. */
const detailsOpen = ref(false);
watch(
  () => props.prepared.preparedId,
  () => {
    detailsOpen.value = false;
  },
);
const detailsId = computed(() => `protect-details-${props.prepared.preparedId}`);

const STATE_CLASS: Record<string, string> = {
  holds: "border-edge bg-surface-alt text-on-surface",
  proposed: "border-warning/50 bg-warning-soft text-warning-text",
  blocked: "border-danger/50 bg-danger-soft text-danger-text",
  needsReboot: "border-warning/50 bg-warning-soft text-warning-text",
};

const titleOf = (measure: ProtectMeasure) => (te(measure.titleKey) ? t(measure.titleKey) : measure.id);
/** У файрвола файла нет: «снимать нечего» сказано про правила. Код один, текст — по протоколу. */
const blockedKey = (code: string) =>
  code === "nothingToRemove" && props.prepared.protocolId === "firewall" ? "nothingToRemoveFirewall" : code;
const blockedText = (code: string) =>
  te(`protect.blocked.${blockedKey(code)}`) ? t(`protect.blocked.${blockedKey(code)}`) : t("protect.blocked.other");
/** Незнакомое состояние не выглядит «держится»: показываем его как «нельзя». */
const stateOf = (measure: ProtectMeasure) => (te(`protect.state.${measure.state}`) ? measure.state : "blocked");
/** Незнакомый код не пропадает молча: общая строка с самим кодом. */
function noteText(kind: "warning" | "check" | "rollback", note: ProtectWarning): string {
  const key = `protect.${kind}.${note.code}`;
  // Взводов таймера в тексте бывает два: называем больший срок, как и в сводке.
  const own = note.code === "deadHandSeconds" ? props.prepared.serverReturnSeconds : null;
  const params = own ? { ...note.params, seconds: own } : (note.params ?? {});
  return te(key) ? t(key, params) : t("protect.unknownNote", { code: note.code });
}
/** Последствие меры. Незнакомый ключ не пропадает молча: запасная строка с самим ключом. */
const consequenceText = (key: string) => (te(key) ? t(key) : t("protect.unknownConsequence", { key }));
/** Название значения («только по ключу»); у незнакомого — ничего, рядом стоит само значение. */
const optionLabel = (key: string, option: string) =>
  te(`protect.option.${key}.${option}`) ? t(`protect.option.${key}.${option}`) : null;
const choiceTitle = (key: string) => (te(`protect.option.${key}.title`) ? t(`protect.option.${key}.title`) : key);
const phaseText = (command: ProtectCommand) => {
  const key = `protect.phase.${phaseKey(command.phase, props.prepared.protocolId, !!props.removal, command.text)}`;
  return te(key) ? t(key) : command.phase;
};
const preparedTime = computed(() => new Date(props.prepared.preparedAt).toLocaleTimeString(locale.value));
</script>

<template>
  <div
    class="mt-3 rounded-r6 border border-edge-subtle bg-surface px-3 py-2.5"
    data-testid="protect-prepared"
    :data-hash="prepared.textHash"
    :aria-busy="busy"
  >
    <p class="text-sm font-medium text-on-surface [overflow-wrap:anywhere]" data-testid="protect-prepared-target">
      {{ doingText }}
    </p>

    <div
      v-if="prepared.blockedBy.length"
      class="mt-2 rounded-r6 border border-danger/50 bg-danger-soft px-2 py-1.5 text-xs text-danger-text"
      data-testid="protect-prepared-blocked"
    >
      <p class="font-medium">{{ t("protect.blockedTitle") }}</p>
      <ul class="mt-0.5 list-disc pl-4">
        <li v-for="code in prepared.blockedBy" :key="code" :data-code="code">{{ blockedText(code) }}</li>
      </ul>
    </div>

    <!-- Остаток прошлого прогона: что именно осталось и что с этим делать. -->
    <div
      v-if="prepared.leftover"
      class="mt-2 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
      data-testid="protect-leftover"
      :data-timer-active="prepared.leftover.timerActive"
    >
      <p class="font-medium">{{ t("protect.leftover.title") }}</p>
      <ul class="mt-0.5 list-disc pl-4">
        <li v-if="prepared.leftover.dir" data-testid="protect-leftover-dir">{{ t("protect.leftover.dir") }}</li>
        <li v-if="prepared.leftover.timer" data-testid="protect-leftover-timer">{{ t("protect.leftover.timer") }}</li>
      </ul>
      <!-- Взведённый таймер ещё вернёт прежнее сам: убирать рано, кнопки нет. -->
      <p v-if="prepared.leftover.timerActive" class="mt-1" data-testid="protect-leftover-wait">
        {{ t("protect.leftover.timerActive") }}
      </p>
      <!-- На сервере идёт (или недавно оборвался) другой прогон: его след убирать нельзя. -->
      <button
        v-else-if="!prepared.blockedBy.includes('lockedByOtherRun')"
        type="button"
        class="mt-1.5 rounded-r6 border border-edge bg-surface-card px-2 py-0.5 text-on-surface hover:bg-surface-alt disabled:opacity-50"
        :disabled="busy || runLocked"
        data-testid="protect-leftover-clean"
        @click="emit('cleanup')"
      >
        {{ t("protect.leftover.clean") }}
      </button>
    </div>

    <!-- Коротко: что изменится, что проверить самому, что будет при сбое. -->
    <ul v-if="plan.summary.length" class="mt-1.5 space-y-1 text-sm text-on-surface" data-testid="protect-plan-summary">
      <li
        v-for="item in plan.summary"
        :key="item.id"
        class="[overflow-wrap:anywhere]"
        :class="item.danger ? 'font-medium' : ''"
        data-testid="protect-plan-line"
        :data-id="item.id"
      >
        {{ lineText(item) }}
      </li>
    </ul>

    <!-- Только про этот сервер. Незнакомый код ядра тоже здесь, а не в подробностях. -->
    <ul v-if="plan.notices.length || plan.shown.length" class="mt-2 space-y-1" data-testid="protect-plan-notices">
      <li
        v-for="item in plan.notices"
        :key="item.id"
        class="flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
        data-testid="protect-plan-notice"
        :data-id="item.id"
      >
        <TriangleAlert :size="13" class="mt-0.5 shrink-0" />
        <span class="min-w-0 [overflow-wrap:anywhere]">{{ lineText(item) }}</span>
      </li>
      <li
        v-for="(note, index) in plan.shown"
        :key="`${note.code}:${index}`"
        class="flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
        data-testid="protect-prepared-warning"
        :data-code="note.code"
      >
        <TriangleAlert :size="13" class="mt-0.5 shrink-0" />
        <span class="min-w-0 [overflow-wrap:anywhere]">{{ noteText("warning", note) }}</span>
      </li>
    </ul>

    <!-- Выбор мер и значений — на виду, как и список портов: он не сворачивается. -->
    <template v-if="plan.measuresOnTop">
      <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.measuresTitle") }}</h4>
      <ul class="mt-1 space-y-2">
        <li
          v-for="measure in prepared.measures"
          :key="`${measure.id}:${redraw}`"
          data-testid="protect-prepared-measure"
          :data-id="measure.id"
          :data-state="measure.state"
        >
          <div class="flex flex-wrap items-center gap-2">
            <label class="flex min-w-0 flex-1 items-start gap-2 text-sm text-on-surface">
              <input
                v-if="measure.state === 'proposed'"
                type="checkbox"
                class="accent-accent mt-0.5"
                :checked="measure.selected"
                :disabled="locked || !measure.optional"
                data-testid="protect-prepared-check"
                @change="toggle(measure)"
              />
              <span class="min-w-0">
                {{ titleOf(measure) }}
                <span
                  v-if="measure.state === 'proposed' && !measure.optional"
                  class="ml-1 text-[11px] text-on-surface-faint"
                  data-testid="protect-prepared-required"
                >
                  {{ t("protect.required") }}
                </span>
              </span>
            </label>
            <span
              class="rounded-r6 border px-1.5 py-0.5 text-[11px]"
              :class="STATE_CLASS[stateOf(measure)]"
              data-testid="protect-prepared-state"
            >
              {{ t(`protect.state.${stateOf(measure)}`) }}
            </span>
          </div>
          <p v-if="measure.blockedBy" class="mt-0.5 text-xs text-danger-text" data-testid="protect-prepared-reason">
            {{ blockedText(measure.blockedBy) }}
          </p>
          <p
            v-if="measure.state === 'needsReboot' && measure.overriddenBy"
            class="mt-0.5 text-xs text-warning-text"
            data-testid="protect-prepared-overridden"
          >
            {{ t("protect.overriddenBy", { file: measure.overriddenBy }) }}
          </p>

          <template v-if="measure.state === 'proposed' && measure.selected">
            <p
              v-if="consequenceOnTop(measure)"
              class="mt-1 flex items-start gap-1.5 rounded-r6 border border-warning/50 bg-warning-soft px-2 py-1.5 text-xs text-warning-text"
              data-testid="protect-prepared-consequence"
            >
              <TriangleAlert :size="13" class="mt-0.5 shrink-0" /> {{ consequenceText(consequenceOnTop(measure)!) }}
            </p>

            <!-- Значение из закрытого списка ядра; недоступное — неактивно, с причиной. -->
            <fieldset
              v-for="choice in measure.choices"
              :key="choice.key"
              class="mt-1.5 text-xs"
              data-testid="protect-prepared-choice"
              :data-key="choice.key"
            >
              <legend class="text-on-surface-muted">{{ choiceTitle(choice.key) }}</legend>
              <label
                v-for="option in choice.options"
                :key="option"
                class="mt-0.5 flex items-start gap-2"
                :class="choice.disabled[option] ? 'opacity-60' : ''"
                data-testid="protect-prepared-option"
                :data-value="option"
              >
                <input
                  type="radio"
                  class="accent-accent mt-0.5"
                  :name="`${prepared.preparedId}:${measure.id}:${choice.key}`"
                  :value="option"
                  :checked="choice.selected === option"
                  :disabled="locked || !!choice.disabled[option]"
                  @change="choose(choice.key, option)"
                />
                <span class="min-w-0">
                  <span v-if="optionLabel(choice.key, option)" class="mr-1.5 text-on-surface">{{ optionLabel(choice.key, option) }}</span>
                  <span class="font-mono" :class="optionLabel(choice.key, option) ? 'text-[11px] text-on-surface-faint' : 'text-on-surface'">{{ option }}</span>
                  <span v-if="choice.disabled[option]" class="ml-1.5 text-on-surface-muted" data-testid="protect-prepared-option-reason">
                    {{ blockedText(choice.disabled[option]) }}
                  </span>
                </span>
              </label>
            </fieldset>
          </template>
        </li>
      </ul>
    </template>

    <!-- П2: что слушает наружу. Галочка показывает ответ ядра; «закроется» — только по его списку. -->
    <template v-if="!removal && prepared.ports">
      <h4 class="mt-3 text-xs font-medium text-on-surface" data-testid="protect-ports-intro">{{ t("protect.ports.intro") }}</h4>
      <ul class="mt-1.5 space-y-1.5" data-testid="protect-ports">
        <li
          v-for="port in prepared.ports"
          :key="`${portKey(port)}:${redraw}`"
          class="text-xs"
          data-testid="protect-port"
          :data-port="portKey(port)"
          :data-closes="portState(port).closes"
        >
          <label class="flex flex-wrap items-center gap-2 text-on-surface">
            <!-- Порт Docker файрвол не закрывает, порт с уже стоящим правилом ядро не трогает: галочки, которая ничего не меняет, нет. -->
            <input
              v-if="!port.viaDocker && !port.rule"
              type="checkbox"
              class="accent-accent"
              :checked="port.selected"
              :disabled="locked || port.ssh"
              data-testid="protect-port-check"
              @change="togglePort(port)"
            />
            <span class="font-mono">{{ portNumber(port) }}</span>
            <span v-if="port.process" class="font-mono text-on-surface-muted" data-testid="protect-port-process">{{ port.process }}</span>
            <span
              class="rounded-r6 border px-1.5 py-0.5 text-[11px]"
              :class="portState(port).closes ? 'border-danger/50 bg-danger-soft text-danger-text' : 'border-edge bg-surface-alt text-on-surface'"
              data-testid="protect-port-state"
              :data-state="portState(port).key"
            >
              {{ t(`protect.ports.state.${portState(port).key}`) }}
            </span>
          </label>
          <p v-if="hasHint(port)" class="mt-0.5 pl-5 text-on-surface-muted" data-testid="protect-port-hint" :data-hint="hintKind(port)">
            {{ hintText(port) }}
          </p>
        </li>
      </ul>
    </template>

    <div class="mt-3 flex flex-wrap items-center gap-3">
      <button
        type="button"
        class="rounded-r6 border px-2.5 py-1 text-xs disabled:opacity-40"
        :class="removal ? 'border-danger/40 text-danger-text hover:bg-danger-soft' : 'border-accent text-accent-text hover:bg-accent-soft'"
        :disabled="!canRun"
        data-testid="protect-run"
        @click="emit('run')"
      >
        {{ removal ? t("protect.remove.start") : t("protect.run.start") }}
      </button>
      <span class="min-w-0 flex-1 text-xs text-on-surface-muted">{{ t("protect.run.startNote") }}</span>
    </div>

    <button
      type="button"
      class="mt-3 inline-flex items-center gap-1 text-xs text-on-surface-muted hover:text-on-surface"
      :aria-expanded="detailsOpen"
      :aria-controls="detailsId"
      data-testid="protect-details-toggle"
      :data-folded="foldedCount"
      @click="detailsOpen = !detailsOpen"
    >
      <ChevronDown :size="13" class="shrink-0 transition-transform" :class="detailsOpen ? 'rotate-180' : ''" />
      {{
        detailsOpen
          ? t("protect.details.hide")
          : foldedCount
            ? t("protect.details.showCount", { count: foldedCount })
            : t("protect.details.show")
      }}
    </button>

    <div v-if="detailsOpen" :id="detailsId" class="mt-1 border-t border-edge-subtle" data-testid="protect-details">
      <template v-if="foldedCount">
        <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.details.warnings") }}</h4>
        <ul class="mt-1 list-disc space-y-0.5 pl-4 text-xs text-on-surface">
          <li
            v-for="(note, index) in plan.folded"
            :key="`${note.code}:${index}`"
            class="[overflow-wrap:anywhere]"
            data-testid="protect-prepared-warning"
            :data-code="note.code"
          >
            {{ noteText("warning", note) }}
          </li>
          <li v-for="key in plan.foldedConsequences" :key="key" data-testid="protect-folded-consequence" :data-key="key">
            {{ consequenceText(key) }}
          </li>
        </ul>
      </template>

      <template v-if="detailMeasures.length">
        <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">
          {{ removal ? t("protect.remove.measuresTitle") : t("protect.measuresTitle") }}
        </h4>
        <ul class="mt-1 space-y-1.5 text-xs text-on-surface">
          <li v-for="measure in detailMeasures" :key="measure.id" data-testid="protect-detail-measure" :data-id="measure.id">
            {{ titleOf(measure) }}
            <span v-if="!removal && !plan.measuresOnTop" class="text-on-surface-muted">· {{ t(`protect.state.${stateOf(measure)}`) }}</span>
            <pre
              v-if="measure.state === 'proposed' && measure.selected && measure.lines.length"
              class="mt-0.5 whitespace-pre-wrap break-all rounded border border-edge-subtle bg-surface-card px-2 py-1 font-mono text-[11px] leading-relaxed text-on-surface"
              data-testid="protect-prepared-lines"
            >{{ measure.lines.join("\n") }}</pre>
          </li>
        </ul>
      </template>

      <template v-if="!removal && prepared.existingRules?.length">
        <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.ports.rulesTitle") }}</h4>
        <p class="mt-1 text-xs text-on-surface">{{ t("protect.ports.rulesNote") }}</p>
        <ul class="mt-1 list-disc space-y-0.5 pl-4 text-xs text-on-surface" data-testid="protect-rules">
          <li v-for="(rule, index) in prepared.existingRules" :key="index" data-testid="protect-rule" :data-action="rule.action">
            <span v-if="rule.port" class="font-mono">{{ rule.port }}</span>
            <span v-else>{{ t("protect.ports.ruleOther") }}</span>
            — {{ ruleAction(rule.action) }}, {{ rule.incoming ? t("protect.ports.incoming") : t("protect.ports.notIncoming") }}
          </li>
        </ul>
      </template>

      <template v-if="prepared.files.length">
        <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.filesTitle") }}</h4>
        <figure v-for="file in prepared.files" :key="file.path" class="mt-1" data-testid="protect-prepared-file">
          <figcaption class="break-all font-mono text-[11px] text-on-surface-muted">
            {{ file.path }}
            <span class="font-sans text-on-surface-faint">· {{ removal ? t("protect.remove.fileRemoved") : file.hashBefore === null ? t("protect.fileNew") : t("protect.fileReplaced") }}</span>
          </figcaption>
          <pre
            v-if="file.content"
            class="mt-0.5 max-h-64 overflow-auto whitespace-pre-wrap break-all rounded border border-edge-subtle bg-surface-card px-2 py-1 font-mono text-[11px] leading-relaxed text-on-surface"
            data-testid="protect-prepared-file-content"
          >{{ file.content }}</pre>
        </figure>
      </template>

      <template v-if="prepared.commands.length">
        <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.commandsTitle") }}</h4>
        <ol class="mt-1 space-y-1.5">
          <li v-for="(command, index) in prepared.commands" :key="index" data-testid="protect-prepared-command" :data-phase="command.phase">
            <p class="text-[11px] text-on-surface-muted">{{ index + 1 }}. {{ phaseText(command) }}</p>
            <pre
              v-if="command.text"
              class="mt-0.5 max-h-64 overflow-auto whitespace-pre-wrap break-all rounded border border-edge-subtle bg-surface-card px-2 py-1 font-mono text-[11px] leading-relaxed text-on-surface"
            >{{ command.text }}</pre>
            <p v-else class="mt-0.5 text-xs text-on-surface-muted">{{ t("protect.commandByApp") }}</p>
          </li>
        </ol>
      </template>

      <template v-if="prepared.checks.length">
        <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.checksTitle") }}</h4>
        <ul class="mt-1 list-disc space-y-0.5 pl-4 text-xs text-on-surface">
          <li v-for="(note, index) in prepared.checks" :key="`${note.code}:${index}`" data-testid="protect-prepared-check-note" :data-code="note.code">
            {{ noteText("check", note) }}
          </li>
        </ul>
      </template>

      <template v-if="prepared.rollback.length">
        <h4 class="mt-3 text-xs font-medium uppercase tracking-wide text-on-surface-muted">{{ t("protect.rollbackTitle") }}</h4>
        <ul class="mt-1 list-disc space-y-0.5 pl-4 text-xs text-on-surface">
          <li v-for="(note, index) in prepared.rollback" :key="`${note.code}:${index}`" data-testid="protect-prepared-rollback-note" :data-code="note.code">
            {{ noteText("rollback", note) }}
          </li>
        </ul>
      </template>

      <p class="mt-3 text-[11px] text-on-surface-faint" data-testid="protect-prepared-time">
        {{ t("protect.preparedFor", { target, time: preparedTime }) }}
      </p>
      <!-- Ключ сеанса неизвестен — строки нет: пустое место после «Ключ сервера» выглядело бы ошибкой. -->
      <p v-if="prepared.hostKeyFingerprint" class="mt-0.5 break-all text-[11px] text-on-surface-faint" data-testid="protect-prepared-fingerprint">
        {{ t("protect.hostKey") }} <span class="font-mono">{{ prepared.hostKeyFingerprint }}</span>
      </p>
      <p class="mt-0.5 break-all text-[11px] text-on-surface-faint" data-testid="protect-prepared-hash">
        {{ t("protect.textHash") }} <span class="font-mono">{{ prepared.textHash }}</span>
      </p>
    </div>
  </div>
</template>
