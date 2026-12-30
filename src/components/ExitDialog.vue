<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import type { UnlistenFn } from "@tauri-apps/api/event";
import LockedConfirmDialog from "./LockedConfirmDialog.vue";
import { exitApi, onExitRequested, type ExitState } from "../api/exit";
import { useMasterStore } from "../stores/master";
import { useSettingsStore } from "../stores/settings";
import { useTransfersStore } from "../stores/transfers";
import { errorText } from "../lib/errors";
import { QUEUE_GAP_MS } from "../lib/freshLock";
import { useGateFlag } from "../lib/gates";
import { EXIT_SKIP_TERMINALS_KEY, exitLines, exitOpen, onlyTerminals } from "../lib/exitView";

/**
 * «Закрыть Darwaza?» — перечень того, что прервётся.
 *
 * Спрашивать ли, решает ядро: терять нечего — оно закрывает программу само, и
 * события сюда не приходит. Здесь только показ и ответ.
 *
 * Окна с вопросами агента и серверов на это время убираются (`useGateFlag`) и
 * возвращаются через паузу, со своим замком заново: на экране один вопрос, и
 * ответ на него не попадёт в план под ним.
 */
const POLL_MS = 1000;

const { t } = useI18n();
const master = useMasterStore();
const settings = useSettingsStore();
const transfers = useTransfersStore();

const state = ref<ExitState | null>(null);
/** Номер вопроса: ключ замка и отметка для опоздавших ответов ядра. */
const asked = ref(0);
const busy = ref(false);
const failure = ref<string | null>(null);
const skipNext = ref(false);
/** Человек остался: другие вопросы ждут, щелчок и клавиша вдогонку никуда не попадают. */
const closing = ref(false);
let closingTimer: ReturnType<typeof setTimeout> | undefined;

useGateFlag("exit", () => state.value !== null || closing.value);
watch(state, (value) => (exitOpen.value = value !== null));

const lines = computed(() =>
  state.value ? exitLines(state.value, transfers.queued.length, master.needsUnlock()) : [],
);
const terminalsOnly = computed(() => onlyTerminals(lines.value));

function open(next: ExitState) {
  // На каждое событие: так ядро знает, что вид жив и спросить есть кому.
  exitApi.shown().catch((e: unknown) => console.error("[exit] ядро не узнало, что окно показано:", e));
  // Крестик нажали ещё раз: вопрос тот же, согласием это не считается.
  if (state.value) {
    state.value = next;
    return;
  }
  clearTimeout(closingTimer);
  closing.value = false;
  busy.value = false;
  failure.value = null;
  skipNext.value = false;
  asked.value += 1;
  state.value = next;
}

async function refresh() {
  const question = asked.value;
  try {
    const next = await exitApi.state();
    if (state.value && asked.value === question) state.value = next;
  } catch (e) {
    // Останется прежний перечень: он мог устареть, но не занизит потери.
    console.error("[exit] перечень не обновился:", e);
  }
}

let poll: ReturnType<typeof setInterval> | undefined;
watch(
  () => state.value !== null,
  (shown) => {
    clearInterval(poll);
    if (shown) poll = setInterval(() => void refresh(), POLL_MS);
  },
);

/** Клавиши, которыми отвечают на вопросы. */
const ANSWER_KEYS = new Set(["Enter", " ", "Escape"]);

/**
 * Нажатие вдогонку к «Остаться» дальше не идёт: фокус уже вернулся туда, где
 * был, — в терминал с набранной командой или на кнопку другого окна. Пока
 * длится пауза, гасим любое такое нажатие, после неё — только повторы клавиши,
 * которую так и не отпустили.
 */
function swallowAnswerKeys(event: KeyboardEvent) {
  if (!ANSWER_KEYS.has(event.key)) return;
  if (!closing.value && !event.repeat) {
    stopSwallowing();
    return;
  }
  event.preventDefault();
  event.stopImmediatePropagation();
}
function stopSwallowing() {
  window.removeEventListener("keydown", swallowAnswerKeys, true);
}

/** Остаться — просто закрыть окно: ядро ничего не откладывало. */
function stay() {
  if (!state.value || busy.value) return;
  state.value = null;
  closing.value = true;
  clearTimeout(closingTimer);
  closingTimer = setTimeout(() => (closing.value = false), QUEUE_GAP_MS);
  window.addEventListener("keydown", swallowAnswerKeys, true);
}

async function leave() {
  busy.value = true;
  failure.value = null;
  if (skipNext.value && terminalsOnly.value) {
    try {
      await settings.set(EXIT_SKIP_TERMINALS_KEY, "true");
    } catch (e) {
      // Не сохранилось — спросим и в следующий раз; выходу это не мешает.
      console.error("[exit] настройка не сохранилась:", e);
    }
  }
  try {
    await exitApi.confirm();
  } catch (e) {
    failure.value = errorText(e);
    busy.value = false;
  }
}

let unlisten: UnlistenFn | null = null;
onMounted(async () => {
  unlisten = await onExitRequested(open);
});
onBeforeUnmount(() => {
  unlisten?.();
  clearInterval(poll);
  clearTimeout(closingTimer);
  stopSwallowing();
  exitOpen.value = false;
});
</script>

<template>
  <Teleport to="body">
    <div v-if="closing" data-testid="exit-gap" class="fixed inset-0 z-[210] pointer-events-auto" />
  </Teleport>
  <LockedConfirmDialog
    :lock-key="state ? String(asked) : undefined"
    testid="exit"
    :title="t('exit.title')"
    :description="lines.length > 0 ? t('exit.body') : t('exit.nothingLeft')"
    :cancel-label="t('exit.stay')"
    :confirm-label="lines.length > 0 ? t('exit.leave') : t('exit.leaveNow')"
    :busy="busy"
    second-press
    top
    enter-cancels
    cancel-primary
    @confirm="leave"
    @cancel="stay"
  >
    <ul
      v-if="lines.length > 0"
      data-testid="exit-lines"
      class="mt-3 max-h-[40vh] space-y-1 overflow-y-auto rounded-r8 border border-edge px-3 py-2 text-body text-on-surface"
    >
      <li
        v-for="line in lines"
        :key="line.id"
        data-testid="exit-line"
        :data-kind="line.kind"
        class="[overflow-wrap:anywhere]"
      >
        <i18n-t v-if="line.host !== undefined" :keypath="`exit.line.${line.kind}`" tag="span" scope="global">
          <!-- Имени нет, если запись удалили или хранилище только что заперли. -->
          <template #host><bdi>{{ line.host || t("exit.hostUnknown") }}</bdi></template>
          <template #step>{{ line.step }}</template>
          <template #total>{{ line.total }}</template>
        </i18n-t>
        <template v-else>{{ t(`exit.line.${line.kind}`, { count: line.count ?? 0, percent: line.percent ?? 0 }) }}</template>
        <p
          v-for="note in line.notes"
          :key="note.key"
          data-testid="exit-note"
          :data-note="note.key"
          class="text-xs text-on-surface-muted"
        >
          {{ t(`exit.note.${note.key}`, { minutes: note.minutes ?? 0 }) }}
        </p>
      </li>
    </ul>
    <label v-if="terminalsOnly" class="mt-4 flex cursor-pointer items-start gap-2 text-sm text-on-surface">
      <input v-model="skipNext" type="checkbox" data-testid="exit-skip-next" class="mt-0.5 shrink-0 accent-accent" />
      <span class="min-w-0">{{ t("exit.skipNext") }}</span>
    </label>
    <p
      v-if="failure"
      data-testid="exit-failure"
      class="mt-3 rounded-r8 border border-danger/40 bg-danger-soft px-3 py-2 text-sm text-danger-text"
    >
      {{ failure }}
    </p>
  </LockedConfirmDialog>
</template>
