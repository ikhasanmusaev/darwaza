import { computed, ref } from "vue";
import type { Router } from "vue-router";
import { attentionApi, type AttentionEvent } from "../api/attention";
import { useSessionsStore } from "../stores/sessions";
import { applySpot, requestSpot } from "./discover";

/**
 * Центр уведомлений: события программы в одном месте — всплывашка в углу и
 * история под колокольчиком.
 *
 * Правила (ревью безопасности):
 * - история живёт в памяти окна до перезапуска и на диск не пишется; при
 *   запертом хранилище она очищается и новые записи не принимаются — в них
 *   имена серверов и пути;
 * - запись — это сообщение и переход к месту. Подтвердить, отклонить,
 *   повторить или удалить что-либо из уведомления нельзя: решения остаются
 *   окнами;
 * - чужой текст (агента, сервера) — только цитатой с подписью источника,
 *   обрезанный и без управляющих знаков (`clip`);
 * - «Не беспокоить» не глушит записи с `critical` и само кончается: по сроку
 *   или с перезапуском.
 */

export type NoteGroup = "server" | "sync" | "transfers" | "agent" | "ci" | "app";
export const NOTE_GROUPS: NoteGroup[] = ["server", "sync", "transfers", "agent", "ci", "app"];
/** Откуда событие. Запись от агента не выглядит как запись приложения. */
export type NoteSource = "app" | "agent" | "server";
export type NoteLevel = "info" | "success" | "warning" | "error";

/** Наш текст: ключ локали и подстановки. Собирается при показе — язык меняется вместе с окном. */
export interface NoteText {
  key: string;
  params?: Record<string, string | number>;
}

/** Чужой текст. Показывается цитатой с подписью, чьи это слова. */
export interface NoteQuote {
  from: "agent" | "server";
  text: string;
}

/** Куда ведёт «Показать»: адрес экрана и, если есть, что на нём подсветить. */
export interface NoteGo {
  path: string;
  spot?: string;
}

export interface NoteInput {
  /** Код события; вместе с `mergeKey` решает, складывать ли с предыдущим. */
  kind: string;
  group: NoteGroup;
  source?: NoteSource;
  level: NoteLevel;
  title: NoteText;
  body?: NoteText;
  quote?: NoteQuote;
  /** Не гаснет сама: ошибка или то, что нельзя пропустить. */
  sticky?: boolean;
  /** «Не беспокоить» такую запись не глушит. */
  critical?: boolean;
  /** Ключ склейки. Не задан — им служат подстановки заголовка: разные имена не складываются. */
  mergeKey?: string;
  go?: NoteGo;
  /** `false` — только в историю: о событии уже говорит полоса или окно. */
  toast?: boolean;
  /** Записать уже прочитанной: человек сам только что это сделал. */
  read?: boolean;
  /** Продублировать системным уведомлением, когда окно не в фокусе. Текст выбирает ядро. */
  system?: AttentionEvent;
}

export interface Note extends NoteInput {
  id: number;
  source: NoteSource;
  /** Время последнего такого события, мс. */
  at: number;
  /** Сколько одинаковых событий склеено в эту запись. */
  count: number;
  read: boolean;
  /** Сейчас висит всплывашкой. */
  shown: boolean;
  /** Сколько всплывашке осталось, мс. */
  left: number;
}

export const HISTORY_LIMIT = 200;
export const TOASTS_SHOWN = 3;
export const TOAST_MS = 7000;
/** Одинаковые события в этом окне складываются в одну запись со счётчиком. */
const MERGE_MS = 60_000;
const TICK_MS = 250;
const QUOTE_MAX = 160;
/** Невидимые и разворачивающие текст знаки. */
export const HIDDEN = /[\u00ad\u061c\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff\u{e0000}-\u{e007f}]/gu;

export const notes = ref<Note[]>([]);
/** Указатель над всплывашками: таймеры стоят. */
export const toastsPaused = ref(false);
export const panelOpen = ref(false);
/** Столько места внизу справа занято карточкой итогов плана, px. */
export const cornerReserved = ref(0);
/** Столько под рабочей областью занимают полосы передач и правок, px: угол стоит над ними. */
export const cornerBase = ref(0);
/** Отступ угла от нижнего края рабочей области, px. */
export const CORNER_EDGE = 24;
/**
 * Строка «Закрыть всё» под карточками вместе с просветом над ней, px. Место под
 * неё оставлено всегда, поэтому с её появлением карточки не сдвигаются.
 */
export const CORNER_ROW = 34;

/** `null` — выключено; `until: null` — до перезапуска. */
export const dnd = ref<{ until: number | null } | null>(null);
const locked = ref(false);
const now = ref(Date.now());

let nextId = 1;
let timer: ReturnType<typeof setInterval> | null = null;

export const unreadCount = computed(() => notes.value.filter((n) => !n.read).length);
/** Всплывашки: новые сверху. На экране — первые `TOASTS_SHOWN`. */
const toasts = computed(() => notes.value.filter((n) => n.shown));
export const visibleToasts = computed(() => toasts.value.slice(0, TOASTS_SHOWN));
export const hiddenToasts = computed(() => Math.max(0, toasts.value.length - TOASTS_SHOWN));
/** Текущее время для «5 мин назад»; тикает вместе с таймером всплывашек. */
export const noteNow = computed(() => now.value);

export function dndActive(): boolean {
  const state = dnd.value;
  if (!state) return false;
  return state.until === null || state.until > Date.now();
}

/** `minutes: null` — до перезапуска. В память, не в настройки: само не останется включённым. */
export function setDnd(minutes: number | null) {
  dnd.value = { until: minutes === null ? null : Date.now() + minutes * 60_000 };
  ensureTimer();
}

export function clearDnd() {
  dnd.value = null;
}

/**
 * Чужой текст для показа: одна строка, без управляющих, невидимых и
 * разворачивающих знаков, не длиннее `max`.
 */
export function clip(text: string, max = QUOTE_MAX): string {
  let plain = "";
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    plain += code < 0x20 || (code >= 0x7f && code <= 0x9f) ? " " : ch;
  }
  const clean = plain.replace(HIDDEN, "").replace(/\s+/g, " ").trim();
  return clean.length > max ? `${clean.slice(0, max - 1)}…` : clean;
}

function tick() {
  now.value = Date.now();
  if (dnd.value && !dndActive()) dnd.value = null;
  if (toastsPaused.value) return;
  for (const note of notes.value) {
    if (!note.shown || note.sticky) continue;
    note.left -= TICK_MS;
    if (note.left <= 0) note.shown = false;
  }
}

function ensureTimer() {
  if (timer === null) timer = setInterval(tick, TICK_MS);
}

/** Записать событие. Возвращает запись или `null`, если центр заперт. */
export function pushNote(input: NoteInput): Note | null {
  if (locked.value) return null;
  ensureTimer();
  const at = Date.now();
  const loud = !dndActive() || input.critical === true;
  const toast = input.toast !== false && loud;

  if (input.system && loud) {
    // Не дошло до системы — запись в центре всё равно есть; причина разработчику.
    attentionApi.event(input.system).catch((e) => console.error("[notify] системное уведомление не ушло:", e));
  }

  // Складываются только записи об одном и том же: без своего ключа им служит
  // всё, что подставлено в заголовок. Иначе «сервер A ×2» сказало бы о сервере
  // B то, чего не было.
  const mergeKey = input.mergeKey ?? JSON.stringify(input.title.params ?? {});
  const same = notes.value.find(
    (n) => n.kind === input.kind && n.mergeKey === mergeKey && (n.shown || at - n.at < MERGE_MS),
  );
  if (same) {
    same.count += 1;
    same.at = at;
    if (input.read !== true) same.read = false;
    if (toast) {
      same.shown = true;
      same.left = TOAST_MS;
    }
    // Свежее событие — наверх.
    notes.value = [same, ...notes.value.filter((n) => n.id !== same.id)];
    return same;
  }

  const note: Note = {
    ...input,
    mergeKey,
    quote: input.quote ? { from: input.quote.from, text: clip(input.quote.text) } : undefined,
    source: input.source ?? "app",
    id: nextId++,
    at,
    count: 1,
    read: input.read === true,
    shown: toast,
    left: TOAST_MS,
  };
  notes.value = [note, ...notes.value].slice(0, HISTORY_LIMIT);
  // Из массива берём реактивную запись: её и меняют таймер и склейка.
  return notes.value[0];
}

/** Открыть или закрыть панель истории. */
export function setPanelOpen(open: boolean) {
  panelOpen.value = open;
}

/** Указатель над всплывашками — таймеры ждут. */
export function pauseToasts(paused: boolean) {
  toastsPaused.value = paused;
}

export function closeToast(id: number) {
  const note = notes.value.find((n) => n.id === id);
  if (note) note.shown = false;
}

/**
 * Всплывашки, которые «Закрыть всё» вправе убрать. Записи с `critical`
 * (смена ключа, отказ синхронизации, доверие, включённое не щелчком в этом
 * окне) общим закрытием не убираются: у каждой свой крестик.
 */
export const closableToastCount = computed(() => toasts.value.filter((n) => !n.critical).length);

/** Убрать с экрана все некритичные всплывашки разом; записи остаются в центре. */
export function closeAllToasts() {
  for (const note of notes.value) if (!note.critical) note.shown = false;
}

export function markRead(id: number) {
  const note = notes.value.find((n) => n.id === id);
  if (note) note.read = true;
}

export function markAllRead() {
  for (const note of notes.value) note.read = true;
}

/** Очистить историю. Всплывашки уходят вместе с ней. */
export function clearNotes() {
  notes.value = [];
}

/**
 * Хранилище заперто: история с именами серверов и путями не должна остаться
 * на экране. Пока заперто, события не принимаются вовсе, в том числе важные, —
 * колокольчик не полный журнал. О подмене в синхронизации и замене сборки
 * говорят свои полосы, действия агента лежат в его журнале.
 */
export function lockCenter() {
  locked.value = true;
  notes.value = [];
  panelOpen.value = false;
}

export function unlockCenter() {
  locked.value = false;
}

export const centerLocked = computed(() => locked.value);

/**
 * «Показать»: открыть место события. Только переход — действий уведомление не
 * выполняет. Открытый терминал уступает место, иначе экран открылся бы под ним.
 */
export function openNote(router: Router, note: Note) {
  note.read = true;
  note.shown = false;
  panelOpen.value = false;
  if (!note.go) return;
  useSessionsStore().setActive(null);
  if (note.go.spot) requestSpot(note.go.spot);
  void router.push(note.go.path).then(applySpot);
}
