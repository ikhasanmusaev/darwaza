<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import {
  AlertDialogRoot,
  AlertDialogPortal,
  AlertDialogOverlay,
  AlertDialogContent,
  AlertDialogTitle,
  AlertDialogDescription,
} from "radix-vue";
import { ShieldAlert, ShieldCheck } from "lucide-vue-next";
import { useAgentTrustStore, TRUST_MINUTES } from "../stores/agent_trust";
import { useHostsStore } from "../stores/hosts";
import { useSessionsStore } from "../stores/sessions";
import {
  trustDialogOpen,
  trustDialogHost,
  trustTimeLeft,
  ownTrustError,
  TRUST_MAX_MINUTES,
  TRUST_LONG_MINUTES,
  trustEndClock,
} from "../lib/agentTrustUi";

/**
 * Включение «доверия на время» (#305).
 *
 * Режим снимает окно подтверждения, поэтому включается не щелчком по строке, а
 * отдельным окном: сервер и срок названы словами над кнопками, фокус стоит на
 * «Отмена», срок по умолчанию — самый короткий. Enter сразу после открытия
 * ничего не включает.
 *
 * Срок — одна из трёх быстрых кнопок или свой, часами и минутами, до 24 часов.
 * Над кнопками сказано, до какого времени это продлится; срок длиннее четырёх
 * часов отмечен отдельным предупреждением.
 */
const { t } = useI18n();
const trust = useAgentTrustStore();
const hosts = useHostsStore();
const sessions = useSessionsStore();
const router = useRouter();

const agentHosts = computed(() => hosts.hosts.filter((h) => h.agentAccess));
const hostId = ref<number | null>(null);
/** Выбранный вариант срока: быстрая кнопка или «Свой срок». */
type Choice = (typeof TRUST_MINUTES)[number] | "custom";
const CHOICES: Choice[] = [...TRUST_MINUTES, "custom"];
const choice = ref<Choice>(TRUST_MINUTES[0]);
const customHours = ref(6);
const customMinutes = ref(0);
/** Срок в минутах, как он уйдёт ядру. */
const minutes = computed(() =>
  choice.value === "custom" ? customHours.value * 60 + customMinutes.value : choice.value,
);
const valid = computed(() => minutes.value >= 1 && minutes.value <= TRUST_MAX_MINUTES);
const long = computed(() => valid.value && minutes.value > TRUST_LONG_MINUTES);
/** Часы на стене для «до 18:40»: идут, пока окно открыто. */
const clock = ref(Date.now());
let clockTimer: ReturnType<typeof setInterval> | null = null;
function stopClock() {
  if (clockTimer !== null) clearInterval(clockTimer);
  clockTimer = null;
}
onBeforeUnmount(stopClock);

/**
 * Поля своего срока не дают набрать больше суток: часы 0–24, минуты 0–59, а
 * при 24 часах минут нет. Пустое и нечисловое считается нулём.
 */
function setCustom(part: "h" | "m", e: Event) {
  const input = e.target as HTMLInputElement;
  const n = Math.max(0, Math.floor(Number(input.value)) || 0);
  if (part === "h") customHours.value = Math.min(n, TRUST_MAX_MINUTES / 60);
  else customMinutes.value = Math.min(n, 59);
  if (customHours.value === TRUST_MAX_MINUTES / 60) customMinutes.value = 0;
  // Поле показывает принятое значение, даже если оно не изменилось: набрали
  // 30 при уже стоящих 24 — в поле снова 24.
  input.value = String(part === "h" ? customHours.value : customMinutes.value);
}
const busy = ref(false);
const error = ref<string | null>(null);
/** Список папок прочитан: до этого о пустом списке говорить рано. */
const dirsKnown = ref(false);
const cancelButton = ref<HTMLButtonElement | null>(null);
const durationButtons = ref<HTMLButtonElement[]>([]);

watch(trustDialogOpen, async (open) => {
  stopClock();
  if (!open) return;
  clock.value = Date.now();
  clockTimer = setInterval(() => (clock.value = Date.now()), 5000);
  const asked = trustDialogHost.value;
  hostId.value = agentHosts.value.some((h) => h.id === asked)
    ? asked
    : (agentHosts.value[0]?.id ?? null);
  choice.value = TRUST_MINUTES[0];
  customHours.value = 6;
  customMinutes.value = 0;
  error.value = null;
  dirsKnown.value = false;
  await nextTick();
  cancelButton.value?.focus();
  // Без названных файлов замена существующего спрашивает и при доверии.
  error.value = (await ownTrustError(trust, () => trust.loadDirs())).error;
  dirsKnown.value = !error.value;
});

/** «Настройки» → «Безопасность»: там называют файлы, которые можно заменять без вопроса. */
function openDirs() {
  trustDialogOpen.value = false;
  sessions.setActive(null);
  router.push({ path: "/settings", query: { section: "security" } });
}

/** Radix сам ставит фокус на первое поле; здесь он обязан быть на «Отмена». */
function focusCancel(e: Event) {
  e.preventDefault();
  cancelButton.value?.focus();
}

/** Имя сервера не уникально: рядом всегда пользователь и адрес. */
const addressOf = (h: { username: string; hostname: string }) => `${h.username}@${h.hostname}`;
const picked = computed(() => hosts.hosts.find((h) => h.id === hostId.value) ?? null);
const running = computed(() => trust.list.find((x) => x.hostId === hostId.value) ?? null);

const choiceLabel = (c: Choice) =>
  c === "custom"
    ? t("trust.custom")
    : c === 15
      ? t("trust.minutes15")
      : c === 60
        ? t("trust.hours1")
        : t("trust.hours4");

/** Срок словами: у быстрых кнопок — их подпись, у своего — «6 ч 30 мин». */
function durationLabel(total: number): string {
  if (total === 15) return t("trust.minutes15");
  if (total === 60) return t("trust.hours1");
  if (total === 240) return t("trust.hours4");
  const h = Math.floor(total / 60);
  const m = total % 60;
  return [h > 0 ? t("trust.durHours", { n: h }) : "", m > 0 ? t("trust.durMinutes", { n: m }) : ""]
    .filter(Boolean)
    .join(" ");
}

/** «до 18:40 (6 ч 30 мин)»; если срок кончится уже завтра, это сказано. */
const untilLabel = computed(() => {
  const end = trustEndClock(clock.value, minutes.value);
  return t(end.tomorrow ? "trust.untilTomorrow" : "trust.until", {
    time: end.time,
    duration: durationLabel(minutes.value),
  });
});

/**
 * Срок стоит и на самой кнопке: человек подтверждает то число, которое видит,
 * и опечатка в часах заметна там, куда он нажимает.
 */
const confirmLabel = computed(() => {
  if (!valid.value) return running.value ? t("trust.enableReplace") : t("trust.enable");
  const duration = durationLabel(minutes.value);
  return running.value ? t("trust.replaceFor", { duration }) : t("trust.enableFor", { duration });
});

/** Стрелки меняют срок и переносят фокус, как в группе радиокнопок. */
function onDurationArrow(step: number) {
  const i = CHOICES.indexOf(choice.value);
  const next = (i + step + CHOICES.length) % CHOICES.length;
  choice.value = CHOICES[next];
  durationButtons.value[next]?.focus();
}

async function confirm() {
  if (hostId.value == null || busy.value || !valid.value) return;
  const id = hostId.value;
  busy.value = true;
  try {
    error.value = (await ownTrustError(trust, () => trust.grant(id, minutes.value))).error;
  } finally {
    busy.value = false;
  }
  // При отказе окно остаётся открытым и показывает причину.
  if (!error.value) trustDialogOpen.value = false;
}
</script>

<template>
  <AlertDialogRoot :open="trustDialogOpen" @update:open="(v) => (trustDialogOpen = v)">
    <AlertDialogPortal>
      <AlertDialogOverlay class="fixed inset-0 bg-scrim z-40" />
      <AlertDialogContent
        class="fixed z-50 top-1/2 left-1/2 dialog-center bg-surface-card border border-edge rounded-r12 shadow-e2 w-full max-w-md p-6 focus:outline-none"
        data-testid="agent-trust-dialog"
        @open-auto-focus="focusCancel"
      >
        <AlertDialogTitle class="flex items-center gap-2 text-dialog-title text-on-surface mb-2">
          <ShieldCheck :size="18" class="shrink-0 text-warning-text" />
          {{ t("trust.title") }}
        </AlertDialogTitle>
        <AlertDialogDescription class="text-body text-on-surface-muted mb-4">
          {{ t("trust.note") }}
        </AlertDialogDescription>

        <div class="space-y-3 mb-4">
          <label class="flex items-center gap-3 text-body">
            <span class="w-20 shrink-0 text-on-surface-muted">{{ t("trust.pick") }}</span>
            <select
              v-model="hostId"
              class="min-w-0 flex-1 h-8 rounded-r8 border border-edge bg-surface-alt px-2 text-on-surface"
              data-testid="agent-trust-host"
            >
              <option v-for="h in agentHosts" :key="h.id" :value="h.id">{{ h.name }} — {{ addressOf(h) }}</option>
            </select>
          </label>

          <div class="flex items-center gap-3 text-body">
            <span id="agent-trust-duration" class="w-20 shrink-0 text-on-surface-muted">
              {{ t("trust.duration") }}
            </span>
            <div
              role="radiogroup"
              aria-labelledby="agent-trust-duration"
              class="flex-1 grid grid-cols-4 gap-0.5 p-0.5 rounded-r8 bg-surface-alt"
              @keydown.left.prevent="onDurationArrow(-1)"
              @keydown.up.prevent="onDurationArrow(-1)"
              @keydown.right.prevent="onDurationArrow(1)"
              @keydown.down.prevent="onDurationArrow(1)"
            >
              <button
                v-for="c in CHOICES"
                :key="c"
                ref="durationButtons"
                type="button"
                role="radio"
                :aria-checked="choice === c"
                :tabindex="choice === c ? 0 : -1"
                :data-testid="`agent-trust-${c}`"
                class="h-7 px-1 rounded-r6 text-xs outline-none focus-visible:ring-2 focus-visible:ring-accent"
                :class="
                  choice === c
                    ? 'bg-surface-card text-on-surface font-semibold shadow-e1'
                    : 'text-on-surface-muted hover:text-on-surface'
                "
                @click="choice = c"
              >
                {{ choiceLabel(c) }}
              </button>
            </div>
          </div>

          <!-- Свой срок: часы и минуты, не больше суток. -->
          <div v-if="choice === 'custom'" class="flex items-center gap-3 text-body" data-testid="agent-trust-custom-fields">
            <span class="w-20 shrink-0" aria-hidden="true"></span>
            <div class="flex-1 flex flex-wrap items-center gap-2">
              <label class="flex items-center gap-1.5">
                <input
                  type="number"
                  inputmode="numeric"
                  min="0"
                  max="24"
                  step="1"
                  :value="customHours"
                  class="w-16 h-8 rounded-r8 border border-edge bg-surface-alt px-2 text-on-surface tabular-nums"
                  data-testid="agent-trust-custom-hours"
                  @change="setCustom('h', $event)"
                />
                <span class="text-on-surface-muted">{{ t("trust.customHours") }}</span>
              </label>
              <label class="flex items-center gap-1.5">
                <input
                  type="number"
                  inputmode="numeric"
                  min="0"
                  max="59"
                  step="1"
                  :value="customMinutes"
                  class="w-16 h-8 rounded-r8 border border-edge bg-surface-alt px-2 text-on-surface tabular-nums"
                  data-testid="agent-trust-custom-minutes"
                  @change="setCustom('m', $event)"
                />
                <span class="text-on-surface-muted">{{ t("trust.customMinutes") }}</span>
              </label>
              <span class="basis-full text-xs text-on-surface-muted" data-testid="agent-trust-custom-hint">
                {{ t("trust.customHint") }}
              </span>
            </div>
          </div>
        </div>

        <!-- Срок длиннее четырёх часов: человек вряд ли следит за работой всё это время. -->
        <p
          v-if="long"
          class="mb-3 flex items-start gap-2 px-3 py-2 rounded-r8 border border-danger/50 bg-danger-soft text-danger-text text-xs font-medium"
          role="alert"
          data-testid="agent-trust-long-warning"
        >
          <ShieldAlert :size="15" class="shrink-0 mt-0.5" />
          <span>{{ t("trust.longWarning") }}</span>
        </p>

        <p v-if="running" class="mb-3 text-xs text-on-surface-muted" data-testid="agent-trust-replaces">
          {{ t("trust.replaces", { time: trustTimeLeft(running.expiresAt, trust.now) }) }}
        </p>
        <p v-if="dirsKnown && !trust.dirs.length" class="mb-3 text-xs text-on-surface-muted" data-testid="agent-trust-dirs-empty-note">
          {{ t("trust.dirsEmpty") }}
          <button
            type="button"
            class="text-accent-text underline underline-offset-2 hover:no-underline"
            data-testid="agent-trust-dirs-link"
            @click="openDirs"
          >
            {{ t("trust.dirsLink") }}
          </button>
        </p>
        <p v-if="error" class="mb-3 text-xs text-danger-text" data-testid="agent-trust-error">
          {{ error }}
        </p>

        <!-- То, что включится, названо словами прямо над кнопками. -->
        <p
          class="mb-4 px-3 py-2 rounded-r8 bg-warning-soft text-warning-text text-body font-medium break-words"
          data-testid="agent-trust-summary"
        >
          <template v-if="picked">{{ picked.name }} ({{ addressOf(picked) }}) · </template>{{ valid ? untilLabel : t("trust.customHint") }}
        </p>

        <div class="flex flex-wrap justify-end gap-2">
          <button
            ref="cancelButton"
            type="button"
            class="px-3 py-1.5 text-sm rounded-r8 border border-edge bg-surface-alt hover:bg-edge-subtle text-on-surface"
            data-testid="agent-trust-cancel"
            @click="trustDialogOpen = false"
          >
            {{ t("form.cancel") }}
          </button>
          <button
            type="button"
            class="px-3 py-1.5 text-sm rounded-r8 border border-warning/60 text-warning-text hover:bg-warning-soft disabled:opacity-40 disabled:pointer-events-none"
            :disabled="hostId == null || busy || !valid"
            data-testid="agent-trust-confirm"
            @click="confirm"
          >
            {{ confirmLabel }}
          </button>
        </div>
      </AlertDialogContent>
    </AlertDialogPortal>
  </AlertDialogRoot>
</template>
