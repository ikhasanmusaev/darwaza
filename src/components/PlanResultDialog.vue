<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRouter } from "vue-router";
import { CheckCircle2, XCircle, Ban, MinusCircle, TriangleAlert, X, EyeOff } from "lucide-vue-next";
import { useAgentPlansStore, type PlanReport, type StepOutcome } from "../stores/agent_plans";
import { useFreshLock, useQueueGap } from "../lib/freshLock";
import { requestUnattendedView } from "../lib/unattendedView";
import { CORNER_EDGE, CORNER_ROW, cornerBase, cornerReserved } from "../lib/notifyCenter";
import { leaveCorner } from "../lib/cornerLeave";
import {
  closeCorner,
  cornerClosable,
  dropStrayClick,
  isCloseAllKey,
  registerResultCloser,
  resultComing,
  resultCount,
  strayClick,
} from "../lib/cornerStack";

/**
 * Итоги планов агента — в правом нижнем углу, компактно.
 *
 * Агенты под «доверием на время» шлют планы десятками, и прежняя карточка на
 * 80% высоты окна закрывала экран. Теперь итогов два вида, и они не мешают
 * друг другу:
 *
 * - успех — одна строка со счётчиком: новые успехи увеличивают число, а не
 *   добавляют строки; сама исчезает через `SUCCESS_SHOW_MS` после последнего;
 * - остановка (ошибка шага или запрещённый шаг) — сама не исчезает, по одной,
 *   с числом ждущих и ссылкой на журнал.
 *
 * Шаги в обоих случаях открывает «Подробнее» — в области ограниченной высоты
 * со своей прокруткой.
 *
 * Отдельно — счётчик запросов агента, прошедших без вопроса (под «доверием на
 * время»). Считаются не только планы, но и одиночные команды, запись файлов,
 * туннели; и считается то, что прошло проверку, а не то, что выполнилось, —
 * поэтому в тексте «прошло запросов», а не «выполнено планов».
 * Человека в это время у экрана нет по замыслу, и строка на четыре секунды
 * ему ничего не скажет. Счётчик берётся из журнала в базе, переживает
 * перезапуск и сам не исчезает: его сбрасывает только просмотр списка.
 *
 * В строках и счётчике — только то, что знает приложение: числа, серверы,
 * время. Слова агента сюда не попадают.
 */
const { t, locale } = useI18n();
const router = useRouter();
const store = useAgentPlansStore();

const stops = computed(() => store.results.filter((r) => r.status !== "completed"));
const successes = computed(() => store.results.filter((r) => r.status === "completed"));
/** Остановка на экране: по одной, в порядке прихода. */
const result = computed<PlanReport | null>(() => stops.value[0] ?? null);
/** Последний успех: о нём строка и его шаги в «Подробнее». */
const lastSuccess = computed<PlanReport | null>(() => successes.value[successes.value.length - 1] ?? null);

/**
 * Заголовок остановки. Причин у неё две: запрещённый шаг и ошибка шага.
 * Называем ту, на которой план действительно встал, — первый шаг, который не
 * выполнен.
 */
const title = computed(() => {
  const report = result.value;
  if (!report) return "";
  const stoppedAt = report.steps.find((step) => step.outcome !== "done");
  return stoppedAt?.outcome === "failed" ? t("planResult.stoppedFailedTitle") : t("planResult.stoppedTitle");
});

/** Один сервер — его имя; несколько — их число: «последний» скрывал бы остальные. */
function whereText(hosts: string[]): string {
  const unique = [...new Set(hosts)];
  if (unique.length === 0) return "";
  return unique.length === 1 ? unique[0] : t("planResult.servers", { count: unique.length });
}

/** Строка об успехах. Прошедшие без вопроса названы так прямо. */
const successText = computed(() => {
  const last = lastSuccess.value;
  if (!last) return "";
  const silent = successes.value.filter((r) => r.unattended).length;
  if (successes.value.length === 1) {
    return t(silent ? "planResult.doneOneUnattended" : "planResult.doneOne", { host: last.host, total: last.total });
  }
  const text = t("planResult.doneMany", { count: successes.value.length, where: whereText(successes.value.map((r) => r.host)) });
  return silent ? `${text} · ${t("planResult.doneUnattendedPart", { count: silent })}` : text;
});

// ── Счётчик «без вопроса»: не исчезает, пока список не просмотрен ──────────

const silentCount = computed(() => store.unattended?.count ?? 0);

/** Время сегодня — часами и минутами; раньше — с датой. */
const silentSince = computed(() => {
  const since = store.unattended?.since;
  if (!since) return "";
  const at = new Date(since);
  if (Number.isNaN(at.getTime())) return "";
  const time = at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return at.toDateString() === new Date().toDateString() ? time : `${at.toLocaleDateString()} ${time}`;
});

/** Форма слова при числе («1 раз», «2 раза», «5 раз») — по правилам языка окна. */
function counted(key: string, count: number): string {
  return t(`${key}.${new Intl.PluralRules(locale.value).select(count)}`, { count });
}

/** «С 10.12 11:43 агент 410 раз действовал без вопроса — на 4 серверах». */
const silentText = computed(() => {
  const hosts = [...new Set(store.unattended?.hosts ?? [])];
  const times = counted("planResult.unattendedTimes", silentCount.value);
  const head = silentSince.value
    ? t("planResult.unattendedSince", { times, since: silentSince.value })
    : t("planResult.unattended", { times });
  if (hosts.length === 0) return head;
  // Один сервер назван по имени; несколько — числом.
  const where = hosts.length === 1 ? t("planResult.unattendedHost", { host: hosts[0] }) : counted("planResult.unattendedHosts", hosts.length);
  return `${head} — ${where}`;
});

/**
 * Счётчик можно убрать с экрана, но не сбросить: записи остаются
 * непросмотренными, и строка возвращается при следующем действии без вопроса
 * (число выросло) и после перезапуска. Сбрасывает его только просмотр списка.
 */
const silentHiddenAt = ref(0);
const silentShown = computed(() => silentCount.value > 0 && silentCount.value > silentHiddenAt.value);
watch(silentCount, (count) => {
  // Список просмотрен, число упало: прежняя отметка «скрыто» больше ни о чём.
  if (count < silentHiddenAt.value) silentHiddenAt.value = 0;
});
function hideUnattended() {
  silentHiddenAt.value = silentCount.value;
}

/** Журнал покажет эти записи и отметит их просмотренными — не раньше. */
function openUnattended() {
  requestUnattendedView();
  void router.push("/logs");
}

// ── Успехи: строка со счётчиком, исчезает сама ─────────────────────────────

/** Сколько строка об успехе держится после последнего успеха. */
const SUCCESS_SHOW_MS = 4000;
const successOpen = ref(false);
/** Указатель или фокус на строке: пока человек на ней, она не исчезает. */
const successHeld = ref(false);
let hideTimer: ReturnType<typeof setTimeout> | undefined;

function dismissSuccesses() {
  successOpen.value = false;
  // Строка исчезает из-под указателя, и «ушёл» уже не придёт: следующая
  // строка иначе считалась бы удерживаемой и не исчезла бы сама.
  successHeld.value = false;
  for (const report of [...successes.value]) store.dismissResult(report.planId);
}

watch(
  [() => successes.value.map((r) => r.planId).join("\n"), successOpen, successHeld],
  () => {
    clearTimeout(hideTimer);
    if (!successes.value.length || successOpen.value || successHeld.value) return;
    hideTimer = setTimeout(dismissSuccesses, SUCCESS_SHOW_MS);
  },
  { immediate: true },
);

// ── Остановка: держится до «Понятно» ───────────────────────────────────────

const stopOpen = ref(false);
watch(
  () => result.value?.planId,
  () => {
    stopOpen.value = false;
  },
);

/**
 * Остановки идут очередью в то же место: закрыть можно, когда итог пробыл на
 * экране первые мгновения. Иначе двойной щелчок или удержанный Esc закрыл бы
 * и следующую остановку непрочитанной.
 */
const gap = useQueueGap(() => result.value?.planId);
const { locked: dismissLocked, allows: dismissAllowed } = useFreshLock(() =>
  gap.value ? undefined : result.value?.planId,
);

function dismiss(event?: Event) {
  if (!result.value || !dismissAllowed(event)) return;
  store.dismissResult(result.value.planId);
}

// ── Закрыть всё, что в углу ────────────────────────────────────────────────

/**
 * Своя часть «Закрыть всё»: успехи, все остановки очереди и счётчик «без
 * вопроса» (он только прячется). Остановку, которая только что появилась,
 * замок не отдаёт и здесь: её ещё не успели увидеть.
 */
function closeOwn(event?: Event) {
  if (successes.value.length) dismissSuccesses();
  if (result.value && !gap.value && dismissAllowed(event)) {
    for (const report of [...stops.value]) store.dismissResult(report.planId);
  }
  if (silentShown.value) hideUnattended();
}

watch(
  () => (lastSuccess.value ? 1 : 0) + (result.value && !gap.value ? 1 : 0) + (silentShown.value ? 1 : 0),
  (count) => {
    resultCount.value = count;
  },
  { immediate: true },
);
watch(gap, (on) => (resultComing.value = on));

function onCloseAll(event: MouseEvent) {
  if (!strayClick(event)) closeCorner(event);
}

/**
 * Alt+X закрывает угол откуда угодно, в том числе из терминала. Клавишу
 * забираем, только когда в углу что-то есть: иначе она идёт куда шла.
 */
function onCloseAllKey(event: KeyboardEvent) {
  if (!isCloseAllKey(event) || event.repeat) return;
  if (!closeCorner(event)) return;
  event.preventDefault();
  event.stopPropagation();
}

const corner = ref<HTMLElement | null>(null);

// Всплывашки центра уведомлений встают над этой карточкой, а не поверх неё:
// сообщаем, сколько места она занимает.
let cornerObserver: ResizeObserver | null = null;
watch(
  corner,
  (el) => {
    cornerObserver?.disconnect();
    cornerObserver = null;
    if (!el) {
      cornerReserved.value = 0;
      return;
    }
    cornerObserver = new ResizeObserver(() => {
      // Пустой угол стоит нулевой высоты: уходящие карточки места не занимают.
      cornerReserved.value = el.offsetHeight > 0 ? el.offsetHeight + 8 : 0;
    });
    cornerObserver.observe(el);
  },
  { flush: "post" },
);
onBeforeUnmount(() => {
  cornerObserver?.disconnect();
  cornerReserved.value = 0;
});

/**
 * Esc закрывает остановку, а когда её нет — строку об успехе, но только когда
 * фокус в самих итогах: остановка — знак об ошибке, и Esc, нажатый в
 * терминале или другом окне, убирать её не должен.
 */
function onKeydown(event: KeyboardEvent) {
  if (event.key !== "Escape") return;
  if (!(event.target instanceof Node) || !corner.value?.contains(event.target)) return;
  if (result.value) {
    if (!dismissAllowed(event)) return;
    event.preventDefault();
    dismiss(event);
  } else if (successes.value.length) {
    event.preventDefault();
    dismissSuccesses();
  }
}

onMounted(() => {
  window.addEventListener("keydown", onKeydown);
  window.addEventListener("keydown", onCloseAllKey, true);
  registerResultCloser(closeOwn);
});
onBeforeUnmount(() => {
  window.removeEventListener("keydown", onKeydown);
  window.removeEventListener("keydown", onCloseAllKey, true);
  registerResultCloser(null);
  resultCount.value = 0;
  resultComing.value = false;
  clearTimeout(hideTimer);
});

/** Всё, что было, записано в журнал действий помощника (экран «Журналы»). */
function openJournal() {
  void router.push("/logs");
}

function outcomeIcon(outcome: StepOutcome) {
  if (outcome === "done") return CheckCircle2;
  if (outcome === "failed") return XCircle;
  if (outcome === "blocked") return Ban;
  return MinusCircle;
}

function outcomeClass(outcome: StepOutcome) {
  if (outcome === "done") return "text-success-text";
  if (outcome === "failed" || outcome === "blocked") return "text-danger-text";
  return "text-on-surface-muted";
}

function outcomeLabel(outcome: StepOutcome, exitCode: number | null): string {
  if (outcome === "failed" && exitCode !== null) return t("planResult.failedWithCode", { code: exitCode });
  return t(`planResult.${outcome}`);
}
</script>

<template>
  <Teleport to="body">
    <!-- Пауза между остановками: прозрачный слой берёт на себя щелчок, пришедший вдогонку.
         pointer-events-auto и у слоя, и у итогов: открытое модальное окно
         выключает щелчки у всего body, и без этого щелчок по «Понятно» ушёл бы
         в окно под карточкой. -->
    <div v-if="gap" data-testid="result-gap" class="fixed inset-0 z-[85] pointer-events-auto" />
    <div
      ref="corner"
      class="fixed right-6 z-[80] flex w-[min(26rem,calc(100vw-3rem))] flex-col gap-2 pointer-events-auto"
      :style="{ bottom: `${cornerBase + CORNER_EDGE + CORNER_ROW}px` }"
      @click.capture="dropStrayClick"
    >
      <!-- Ключ у остановок общий: пришедшая сразу убирает ещё уходящую, двух рядом не бывает. -->
      <TransitionGroup
        tag="div"
        class="flex flex-col gap-2"
        :css="false"
        move-class="transition-transform duration-200 ease-out motion-reduce:transition-none"
        @leave="(el, done) => leaveCorner(el, done)"
      >
        <!-- Успехи: одна строка со счётчиком. -->
        <section
          v-if="lastSuccess"
          key="done"
          data-testid="plan-result-done"
          role="status"
          class="rounded-r8 border border-edge bg-surface-card shadow-e2 px-3 py-2"
          @mouseenter="successHeld = true"
          @mouseleave="successHeld = false"
          @focusin="successHeld = true"
          @focusout="successHeld = false"
        >
          <div class="flex items-center gap-2">
            <CheckCircle2 :size="16" class="shrink-0 text-success-text" />
            <p class="min-w-0 flex-1 truncate text-xs text-on-surface">
              {{ successText }}
            </p>
            <button
              type="button"
              data-testid="plan-result-done-details"
              class="shrink-0 rounded-r6 px-2 py-1 text-xs text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
              :aria-expanded="successOpen"
              @click="successOpen = !successOpen"
            >
              {{ t(successOpen ? "planResult.hideDetails" : "planResult.details") }}
            </button>
            <button
              type="button"
              data-testid="plan-result-done-close"
              class="shrink-0 rounded-r6 p-1 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
              :aria-label="t('planResult.close')"
              @click="dismissSuccesses"
            >
              <X :size="14" />
            </button>
          </div>
          <ol
            v-if="successOpen"
            data-testid="plan-result-done-steps"
            class="mt-2 max-h-48 overflow-y-auto divide-y divide-edge-subtle border-t border-edge-subtle"
          >
            <li v-for="(step, index) in lastSuccess.steps" :key="index" class="flex items-start gap-2 py-1.5">
              <component :is="outcomeIcon(step.outcome)" :size="14" class="mt-0.5 shrink-0" :class="outcomeClass(step.outcome)" />
              <code dir="ltr" data-testid="plan-result-step-title" class="min-w-0 flex-1 font-mono text-[11px] text-on-surface whitespace-pre-wrap break-words [unicode-bidi:bidi-override]">{{ step.title }}</code>
            </li>
          </ol>
        </section>

        <!-- Остановка: держится до «Понятно». -->
        <section
          v-if="result && !gap"
          key="stop"
          data-testid="plan-result-dialog"
          role="dialog"
          aria-modal="false"
          class="rounded-r8 border border-warning/40 bg-surface-card shadow-e2 px-3 py-2.5"
        >
          <div class="flex items-start gap-2">
            <TriangleAlert :size="16" class="mt-0.5 shrink-0 text-warning-text" />
            <div class="min-w-0 flex-1">
              <h2 class="text-sm font-semibold text-warning-text">{{ title }}</h2>
              <p class="mt-0.5 truncate text-xs text-on-surface-muted">
                {{ result.host }}
                <span data-testid="plan-result-progress">
                  · {{ t("planResult.completedTitle", { done: result.done, total: result.total }) }}
                </span>
              </p>
            </div>
            <!-- Крестик — то же, что «Понятно», с тем же замком. -->
            <button
              type="button"
              data-testid="plan-result-close"
              class="shrink-0 rounded-r6 p-1 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
              :aria-label="t('planResult.close')"
              :aria-disabled="dismissLocked"
              @click="dismiss"
            >
              <X :size="14" />
            </button>
          </div>

          <!-- Причину пишет ядро или сервер: только текстом, одной строкой, пока не раскрыли. -->
          <p
            v-if="result.reason"
            dir="auto"
            data-testid="plan-result-reason"
            class="mt-1.5 text-xs text-on-surface-muted [unicode-bidi:isolate]"
            :class="stopOpen ? 'max-h-20 overflow-y-auto whitespace-pre-wrap break-words' : 'truncate'"
          >{{ result.reason }}</p>

          <ol
            v-if="stopOpen"
            data-testid="plan-result-steps"
            class="mt-2 max-h-48 overflow-y-auto divide-y divide-edge-subtle border-y border-edge-subtle"
          >
            <li v-for="(step, index) in result.steps" :key="index" class="flex items-start gap-2 py-1.5">
              <component :is="outcomeIcon(step.outcome)" :size="14" class="mt-0.5 shrink-0" :class="outcomeClass(step.outcome)" />
              <div class="min-w-0 flex-1">
                <code dir="ltr" data-testid="plan-result-step-title" class="block font-mono text-[11px] text-on-surface whitespace-pre-wrap break-words [unicode-bidi:bidi-override]">{{ step.title }}</code>
                <p class="mt-0.5 text-[11px]" :class="outcomeClass(step.outcome)">
                  {{ outcomeLabel(step.outcome, step.exitCode) }}
                </p>
              </div>
            </li>
          </ol>

          <div class="mt-2 flex flex-wrap items-center gap-2">
            <p v-if="stops.length > 1" data-testid="plan-result-more" class="min-w-0 text-[11px] text-on-surface-muted">
              {{ t("planResult.more", { count: stops.length - 1 }) }}
              <button
                type="button"
                data-testid="plan-result-journal"
                class="underline underline-offset-2 hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent rounded-r6"
                @click="openJournal"
              >
                {{ t("planResult.journal") }}
              </button>
            </p>
            <div class="ml-auto flex shrink-0 gap-2">
              <button
                type="button"
                data-testid="plan-result-details"
                class="rounded-r6 px-2.5 py-1 text-xs text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
                :aria-expanded="stopOpen"
                @click="stopOpen = !stopOpen"
              >
                {{ t(stopOpen ? "planResult.hideDetails" : "planResult.details") }}
              </button>
              <button
                type="button"
                data-testid="plan-result-dismiss"
                class="rounded-r6 bg-surface-alt px-2.5 py-1 text-xs text-on-surface hover:bg-edge-subtle outline-none focus-visible:ring-2 focus-visible:ring-accent"
                :aria-disabled="dismissLocked"
                @click="dismiss"
              >
                {{ t("planResult.dismiss") }}
              </button>
            </div>
          </div>
        </section>

        <!-- Без вопроса: счётчик из журнала. Крестик прячет строку до следующего такого действия; сбрасывает счётчик только просмотр. -->
        <section
          v-if="silentShown"
          key="silent"
          data-testid="unattended-counter"
          role="status"
          class="flex items-center gap-2 rounded-r8 border border-warning/40 bg-surface-card shadow-e2 px-3 py-2"
        >
          <EyeOff :size="16" class="shrink-0 text-warning-text" />
          <p class="min-w-0 flex-1 text-xs text-on-surface break-words">{{ silentText }}</p>
          <button
            type="button"
            data-testid="unattended-open"
            class="shrink-0 rounded-r6 bg-surface-alt px-2.5 py-1 text-xs text-on-surface hover:bg-edge-subtle outline-none focus-visible:ring-2 focus-visible:ring-accent"
            @click="openUnattended"
          >
            {{ t("planResult.unattendedOpen") }}
          </button>
          <button
            type="button"
            data-testid="unattended-hide"
            class="shrink-0 rounded-r6 p-1 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
            :aria-label="t('planResult.unattendedHide')"
            :title="t('planResult.unattendedHide')"
            @click="hideUnattended"
          >
            <X :size="14" />
          </button>
        </section>
      </TransitionGroup>
    </div>
    <!-- «Закрыть всё» — одна на весь угол, под карточками: они растут вверх, и
         кнопка не двигается, сколько бы их ни было. Когда в углу одни
         всплывашки, она, как и они, стоит под любыми окнами. -->
    <button
      v-if="cornerClosable"
      type="button"
      data-testid="corner-close-all"
      class="fixed right-6 h-[26px] rounded-r8 border border-edge bg-surface-card px-2.5 text-[11px] text-on-surface-muted shadow-e2 hover:bg-surface-alt hover:text-on-surface outline-none focus-visible:ring-2 focus-visible:ring-accent"
      :class="resultCount > 0 || resultComing ? 'z-[80] pointer-events-auto' : 'z-40'"
      :style="{ bottom: `${cornerBase + CORNER_EDGE}px` }"
      @click="onCloseAll"
    >
      {{ t("planResult.closeAll") }} <kbd class="ml-1 font-mono text-on-surface-faint">Alt+X</kbd>
    </button>
  </Teleport>
</template>
