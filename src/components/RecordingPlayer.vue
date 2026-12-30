<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { Terminal } from "xterm";
import { SearchAddon } from "xterm-addon-search";
import { ArrowLeft, ChevronDown, ChevronUp, Pause, Play, RefreshCw } from "lucide-vue-next";
import { recordingsApi, type RecordingFile } from "../api/recordings";
import { useSettingsStore } from "../stores/settings";
import { getTheme } from "../lib/terminal-themes";
import { errorText } from "../lib/errors";
import {
  buildSearchIndex,
  findInCast,
  formatCastTime,
  parseCastEvent,
  parseCastHeader,
  type CastEvent,
  type CastHeader,
  type CastSearchIndex,
} from "../lib/castPlayer";
import "xterm/css/xterm.css";

/**
 * Проигрыватель записи сеанса.
 *
 * Запись — вывод сервера, сохранённый как есть, то есть недоверенные данные.
 * Поэтому терминал здесь только показывает:
 * - ввода нет, и ответы терминала на запросы из записи никуда не уходят
 *   (`onData` не подключён);
 * - ссылки не открываются: распознавание адресов не подключено, а у ссылок,
 *   заданных самой записью (OSC 8), обработчик пустой;
 * - запросы к буферу обмена (OSC 52) и смена палитры поглощаются и не
 *   исполняются;
 * - размеры экрана из заголовка зажаты в разумные пределы;
 * - из событий проигрывается только вывод; времени событий не доверяем:
 *   порядок выправляется, паузы длиннее `MAX_GAP_S` сокращаются;
 * - заголовок окна и звонок из записи ни к чему не подключены;
 * - вывод пишется в терминал кусками с ожиданием, чтобы большой кадр не
 *   подвесил окно.
 */
const props = defineProps<{ file: RecordingFile }>();
const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();
const settings = useSettingsStore();

const SPEEDS = [0.5, 1, 2, 4, 8] as const;
/** Пауза в записи длиннее этого сокращается до этого: ждать минуту тишины незачем. */
const MAX_GAP_S = 5;
/** Сколько знаков вывода отдаём терминалу за один раз. */
const WRITE_CHUNK = 64 * 1024;
/**
 * Запись больше этого не открываем: она читается в память целиком, а рядом
 * лежат индекс поиска и очередь вывода. При автозаписи большой файл — обычный
 * случай, и окно с открытыми сеансами не должно из-за него зависнуть.
 */
const MAX_BYTES = 64 * 1024 * 1024;
/** Шаг проигрывания: чаще не нужно, глаз не отличит. */
const TICK_MS = 30;

const screen = ref<HTMLElement | null>(null);
let term: Terminal | null = null;
let search: SearchAddon | null = null;

const header = ref<CastHeader | null>(null);
const loading = ref(true);
const error = ref<string | null>(null);
/** Строки, которые не удалось разобрать: показываем число, а не падаем. */
const skipped = ref(0);
/** Файл ещё пишется: показано то, что уже есть. */
const live = ref(false);

const events: CastEvent[] = [];
let index: CastSearchIndex | null = null;
let nextOffset = 0;
/** Сколько событий уже выведено в терминал. */
let shown = 0;

const duration = ref(0);
const position = ref(0);
const playing = ref(false);
const speed = ref<number>(1);
let timer: ReturnType<typeof setInterval> | undefined;
let lastTick = 0;

/** Размер файла: из списка при открытии, у идущей записи перечитывается перед дочиткой. */
const size = ref(props.file.size);
const tooBig = computed(() => size.value > MAX_BYTES);
const sizeMb = computed(() => Math.ceil(size.value / (1024 * 1024)));

const timeText = computed(() => `${formatCastTime(position.value)} / ${formatCastTime(duration.value)}`);

async function load() {
  loading.value = true;
  error.value = null;
  try {
    let eof = false;
    while (!eof) {
      const chunk = await recordingsApi.read(props.file.name, nextOffset);
      for (const line of chunk.lines) {
        if (!line.trim()) continue;
        if (!header.value) {
          header.value = parseCastHeader(line);
          if (!header.value) throw new Error(t("recordings.broken"));
          continue;
        }
        const event = parseCastEvent(line);
        if (event === null) skipped.value += 1;
        else if (event !== "skip") events.push(event);
      }
      // Ядро не продвинулось — выходим, чтобы не крутиться на месте.
      if (chunk.nextOffset <= nextOffset) eof = true;
      else eof = chunk.eof;
      nextOffset = chunk.nextOffset;
    }
    if (!header.value) throw new Error(t("recordings.broken"));
    retime();
    index = buildSearchIndex(events);
    live.value = props.file.active;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    loading.value = false;
  }
}

/**
 * Время показа каждого события. Времени из файла не доверяем: оно обязано не
 * убывать, а пауза между соседними событиями — не длиннее `MAX_GAP_S`.
 * Считается от исходного времени заново при каждой дочитке.
 */
const rawTimes: number[] = [];
function retime() {
  for (let i = rawTimes.length; i < events.length; i++) rawTimes.push(events[i].at);
  let previousRaw = 0;
  let at = 0;
  for (let i = 0; i < events.length; i++) {
    const gap = Math.max(0, rawTimes[i] - previousRaw);
    previousRaw = Math.max(previousRaw, rawTimes[i]);
    // До миллисекунды: иначе сумма дробей даёт 5.000000000000001 вместо 5.
    at = Math.round((at + Math.min(gap, MAX_GAP_S)) * 1000) / 1000;
    events[i].at = at;
  }
  duration.value = at;
}

function buildTerminal(head: CastHeader) {
  const accent = getComputedStyle(document.documentElement).getPropertyValue("--c-accent").trim();
  term = new Terminal({
    cols: head.cols,
    rows: head.rows,
    fontFamily:
      settings.get("terminal.font.family") ??
      "JetBrains Mono, Fira Code, ui-monospace, SFMono-Regular, Menlo, Monaco, monospace",
    fontSize: parseInt(settings.get("terminal.font.size") ?? "13", 10),
    theme: getTheme(settings.get("terminal.theme") ?? "dark-default", accent || undefined),
    scrollback: 5000,
    disableStdin: true,
    cursorBlink: false,
    allowProposedApi: true,
    // Ссылки, заданные самой записью (OSC 8): видны, но не открываются.
    linkHandler: { activate: () => undefined },
  });
  // Буфер обмена (52) и палитра (4, 10–12, 104, 110–112): принять и ничего не сделать.
  for (const code of [52, 4, 10, 11, 12, 104, 110, 111, 112]) {
    term.parser.registerOscHandler(code, () => true);
  }
  search = new SearchAddon();
  term.loadAddon(search);
  if (screen.value) term.open(screen.value);
}

/** Очередь вывода: куски уходят в терминал по одному, следующий — когда принят предыдущий. */
let queue: string[] = [];
let writing = false;
let afterWrite: (() => void) | undefined;
/** Номер перемотки: вывод, поставленный до сброса экрана, после него не пишется. */
let epoch = 0;

function pump() {
  if (!term || writing) return;
  const piece = queue.shift();
  if (piece === undefined) {
    const done = afterWrite;
    afterWrite = undefined;
    done?.();
    return;
  }
  writing = true;
  const mine = epoch;
  term.write(piece, () => {
    writing = false;
    if (mine === epoch) pump();
  });
}

/** Вывести события до `count` (не включая). */
function writeUpTo(count: number, done?: () => void) {
  if (!term) return;
  const target = Math.min(count, events.length);
  let data = "";
  for (let i = shown; i < target; i++) {
    data += events[i].data;
    if (data.length >= WRITE_CHUNK) {
      queue.push(data);
      data = "";
    }
  }
  if (data) queue.push(data);
  if (target > shown) shown = target;
  if (done) afterWrite = done;
  pump();
}

/** Сколько событий приходится на время до `at` включительно. */
function countAt(at: number): number {
  let low = 0;
  let high = events.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (events[middle].at <= at) low = middle + 1;
    else high = middle;
  }
  return low;
}

function stopTimer() {
  clearInterval(timer);
  timer = undefined;
}

function pause() {
  playing.value = false;
  stopTimer();
}

function tick() {
  const now = performance.now();
  position.value = Math.min(duration.value, position.value + ((now - lastTick) / 1000) * speed.value);
  lastTick = now;
  writeUpTo(countAt(position.value));
  if (position.value >= duration.value) pause();
}

function play() {
  if (!term || playing.value) return;
  // С конца — сначала.
  if (position.value >= duration.value) seek(0);
  playing.value = true;
  lastTick = performance.now();
  timer = setInterval(tick, TICK_MS);
}

function toggle() {
  if (playing.value) pause();
  else play();
}

/** Перейти ко времени `at`: назад — только перерисовкой с начала. */
function seek(at: number, done?: () => void) {
  if (!term) return;
  const target = Math.min(duration.value, Math.max(0, at));
  const count = countAt(target);
  if (count < shown) {
    // Сброс экрана отменяет и то, что ещё стоит в очереди на вывод.
    epoch += 1;
    queue = [];
    writing = false;
    afterWrite = undefined;
    term.reset();
    shown = 0;
  }
  position.value = target;
  lastTick = performance.now();
  writeUpTo(count, done);
}

function onSeekInput(event: Event) {
  seek(Number((event.target as HTMLInputElement).value));
}

// ── Поиск по тексту всей записи ────────────────────────────────────────────

const query = ref("");
/** `null` — ещё не искали; `false` — не найдено. */
const found = ref<boolean | null>(null);
/** Место последнего совпадения в тексте записи. */
let matchOffset = -1;

function find(backwards = false) {
  const text = query.value.trim();
  if (!text || !index) {
    found.value = null;
    return;
  }
  const from = matchOffset < 0 ? (backwards ? index.text.length : 0) : matchOffset + (backwards ? -1 : 1);
  let match = findInCast(index, text, from, backwards);
  // Дошли до края — продолжаем с другого.
  if (!match) match = findInCast(index, text, backwards ? index.text.length : 0, backwards);
  if (!match) {
    found.value = false;
    return;
  }
  found.value = true;
  matchOffset = match.offset;
  pause();
  // Показываем запись на том месте, где совпадение уже выведено целиком,
  // и подсвечиваем его на экране.
  seek(events[match.event].at, () => {
    search?.findPrevious(text, { caseSensitive: false });
  });
}

function onQueryInput() {
  matchOffset = -1;
  found.value = null;
}

/** Идущая запись: дочитать то, что прибавилось. */
async function readMore() {
  // Запись могла вырасти за предел или кончиться, пока её смотрели:
  // спрашиваем заново до чтения, а не верим снимку.
  try {
    const current = (await recordingsApi.list()).find((f) => f.name === props.file.name);
    if (current) size.value = current.size;
    live.value = current?.active ?? false;
  } catch (e) {
    error.value = errorText(e);
    return;
  }
  if (tooBig.value) {
    pause();
    return;
  }
  const wasAt = position.value;
  await load();
  if (!error.value) seek(wasAt);
}

onMounted(async () => {
  if (tooBig.value) {
    loading.value = false;
    return;
  }
  await load();
  if (error.value || !header.value) return;
  buildTerminal(header.value);
  play();
});

onBeforeUnmount(() => {
  stopTimer();
  term?.dispose();
  term = null;
});
</script>

<template>
  <section class="flex h-full flex-col p-6" data-testid="recording-player">
    <div class="mb-3 flex flex-wrap items-center gap-3">
      <button
        type="button"
        data-testid="player-close"
        class="inline-flex items-center gap-1.5 rounded-r8 bg-surface-alt px-3 py-1.5 text-sm text-on-surface hover:bg-surface-card"
        @click="emit('close')"
      >
        <ArrowLeft :size="16" />
        {{ t("recordings.back") }}
      </button>
      <div class="min-w-0 flex-1">
        <h2 class="truncate text-body font-semibold text-on-surface">{{ header?.title || file.title || file.name }}</h2>
        <p class="truncate font-mono text-mono text-on-surface-muted">{{ file.name }}</p>
      </div>
    </div>

    <p
      v-if="tooBig"
      class="rounded-r8 border border-warning/40 px-3 py-2 text-sm text-on-surface"
      data-testid="player-too-big"
    >
      {{ t("recordings.tooBig", { size: sizeMb, limit: MAX_BYTES / (1024 * 1024) }) }}
    </p>
    <p v-if="loading" class="py-4 text-sm text-on-surface-muted" data-testid="player-loading">
      {{ t("recordings.loadingRecording") }}
    </p>
    <div
      v-if="error"
      class="mb-3 rounded-r8 border border-danger/40 bg-danger-soft px-3 py-2 text-sm text-danger-text"
      data-testid="player-error"
    >
      {{ error }}
    </div>

    <template v-if="header && !error && !tooBig">
      <div class="mb-2 flex flex-wrap items-center gap-2">
        <button
          type="button"
          data-testid="player-toggle"
          class="inline-flex h-8 w-8 items-center justify-center rounded-r8 bg-surface-alt text-on-surface hover:bg-surface-card"
          :aria-label="t(playing ? 'recordings.pause' : 'recordings.play')"
          :title="t(playing ? 'recordings.pause' : 'recordings.play')"
          :data-state="playing ? 'playing' : 'paused'"
          @click="toggle"
        >
          <component :is="playing ? Pause : Play" :size="16" />
        </button>
        <input
          type="range"
          data-testid="player-seek"
          class="min-w-[8rem] flex-1 accent-accent"
          min="0"
          :max="duration"
          step="0.1"
          :value="position"
          :aria-label="t('recordings.seek')"
          @input="onSeekInput"
        />
        <span class="shrink-0 font-mono text-mono text-on-surface-muted" data-testid="player-time">{{ timeText }}</span>
        <label class="flex shrink-0 items-center gap-1.5 text-xs text-on-surface-muted">
          {{ t("recordings.speed") }}
          <select
            v-model.number="speed"
            data-testid="player-speed"
            class="rounded-r6 border border-edge bg-surface-card px-1.5 py-1 text-xs text-on-surface"
          >
            <option v-for="s in SPEEDS" :key="s" :value="s">{{ s }}×</option>
          </select>
        </label>
      </div>

      <div class="mb-2 flex flex-wrap items-center gap-2">
        <input
          v-model="query"
          type="search"
          data-testid="player-search"
          class="min-w-[10rem] flex-1 rounded-r8 border border-edge bg-surface-card px-2.5 py-1.5 text-sm text-on-surface placeholder:text-on-surface-muted"
          :placeholder="t('recordings.search')"
          :aria-label="t('recordings.search')"
          @input="onQueryInput"
          @keydown.enter.prevent="find($event.shiftKey)"
        />
        <button
          type="button"
          data-testid="player-search-prev"
          class="inline-flex h-8 w-8 items-center justify-center rounded-r8 bg-surface-alt text-on-surface hover:bg-surface-card"
          :aria-label="t('recordings.searchPrev')"
          :title="t('recordings.searchPrev')"
          @click="find(true)"
        >
          <ChevronUp :size="16" />
        </button>
        <button
          type="button"
          data-testid="player-search-next"
          class="inline-flex h-8 w-8 items-center justify-center rounded-r8 bg-surface-alt text-on-surface hover:bg-surface-card"
          :aria-label="t('recordings.searchNext')"
          :title="t('recordings.searchNext')"
          @click="find(false)"
        >
          <ChevronDown :size="16" />
        </button>
        <span
          v-if="found === false"
          class="text-xs text-warning-text"
          role="status"
          data-testid="player-search-none"
        >{{ t("recordings.searchNone") }}</span>
      </div>

      <p
        v-if="live"
        class="mb-2 flex flex-wrap items-center gap-2 text-xs text-danger-text"
        data-testid="player-live"
      >
        <span class="h-2 w-2 rounded-full bg-danger" />
        {{ t("recordings.live") }}
        <button
          type="button"
          data-testid="player-more"
          class="inline-flex items-center gap-1 rounded-r6 px-2 py-1 text-on-surface-muted hover:bg-surface-alt hover:text-on-surface"
          @click="readMore"
        >
          <RefreshCw :size="12" />
          {{ t("recordings.readMore") }}
        </button>
      </p>
      <p v-if="skipped > 0" class="mb-2 text-xs text-warning-text" data-testid="player-skipped">
        {{ t("recordings.skipped", { count: skipped }) }}
      </p>
    </template>

    <!-- Экран записи: своего размера из заголовка; не помещается — прокручивается. -->
    <div
      v-show="header && !error && !tooBig"
      class="min-h-0 flex-1 overflow-auto rounded-r8 border border-edge bg-surface-alt p-2"
    >
      <div ref="screen" class="inline-block" data-testid="player-screen" />
    </div>
    <p v-if="header && !error && !tooBig" class="mt-2 text-xs text-on-surface-muted">{{ t("recordings.playerNote") }}</p>
  </section>
</template>
