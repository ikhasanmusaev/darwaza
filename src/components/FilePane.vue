<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import {
  ArrowUp,
  RefreshCw,
  FolderPlus,
  Pencil,
  Trash2,
  Loader2,
  Eye,
  EyeOff,
  X,
  FilePenLine,
  ShieldAlert,
  Info,
  FileSearch,
  FolderSearch,
  SquareArrowOutUpRight,
  ArrowRight,
  ArrowLeft,
} from "lucide-vue-next";
import { useFilesStore, type FileEntry, type Side } from "../stores/files";
import { useHostsStore } from "../stores/hosts";
import ConfirmDialog from "./ConfirmDialog.vue";
import FileListPane from "./FileListPane.vue";
import FileSearchPanel from "./FileSearchPanel.vue";
import type { SearchFound } from "../api/file_search";
import type { TreeEndpoint } from "../api/transfers";
import FilePropsDialog from "./FilePropsDialog.vue";
import FilePreviewDialog from "./FilePreviewDialog.vue";
import DragOutBar from "./DragOutBar.vue";
import { useSftpStore } from "../stores/sftp";
import { useFileEditStore } from "../stores/file_edit";
import { isPicked, type SelectionState } from "../lib/selection";
import { useTreeDelete } from "../lib/treeDelete";

const props = defineProps<{
  side: Side;
  /** Над панелью держат файлы из файлового менеджера системы (#124). */
  osDropHover?: boolean;
}>();
const { t } = useI18n();
/** Настройка скрытых файлов общая с боковой панелью файлов. */
const sftp = useSftpStore();
const files = useFilesStore();
const hosts = useHostsStore();
const pane = computed(() => files.pane(props.side));
/**
 * Соединения под панелью нет (#134): идёт переподключение или попытки
 * кончились. Список остаётся на экране, но действовать с ним нечем.
 */
const offline = computed(() => pane.value.reconnecting || pane.value.connectionLost);

/** Значение выпадающего списка: «local», «host:<id>» или пусто. */
const sourceValue = computed(() => {
  const source = pane.value.source;
  if (!source) return "";
  return source.kind === "local" ? "local" : `host:${source.hostId}`;
});

function onSource(event: Event) {
  const select = event.target as HTMLSelectElement;
  const value = select.value;
  const change = () => {
    if (value === "") void files.setSource(props.side, null);
    else if (value === "local") void files.setSource(props.side, { kind: "local" });
    else void files.setSource(props.side, { kind: "host", hostId: Number(value.slice(5)) });
  };
  if (rootEdits.value.length === 0) return change();
  // Смена источника закрывает канал root, а с ним и правки. Пока человек не
  // согласился, список показывает прежний источник.
  select.value = sourceValue.value;
  rootExit.value = change;
}

const promptMode = ref<"mkdir" | "rename" | null>(null);
const promptValue = ref("");
const canRename = computed(() => pane.value.picked.length === 1);

function startPrompt(mode: "mkdir" | "rename") {
  if (mode === "rename" && !canRename.value) return;
  promptMode.value = mode;
  promptValue.value = mode === "rename" ? pane.value.picked[0].name : "";
}

async function submitPrompt() {
  const name = promptValue.value.trim();
  const mode = promptMode.value;
  const target = canRename.value ? pane.value.picked[0] : null;
  if (!name || !mode) return;
  promptMode.value = null;
  if (mode === "mkdir") await files.mkdir(props.side, name);
  else if (target) await files.rename(props.side, target, name);
}

/** Править в своём редакторе (#271): один обычный файл на сервере. */
const fileEdit = useFileEditStore();
const editTarget = computed(() => {
  const p = pane.value;
  if (p.source?.kind !== "host" || !p.sessionId || p.picked.length !== 1) return null;
  return p.picked[0].kind === "file" ? p.picked[0] : null;
});
const editOpening = ref(false);

/**
 * Скопировать выбранное в соседнюю панель — без мыши и перетаскивания.
 * Стрелка смотрит туда, куда уйдут файлы.
 */
const canSend = computed(() => files.canTransfer(props.side));
const sendTitle = computed(() => {
  const bothLocal = files.left.source?.kind === "local" && files.right.source?.kind === "local";
  if (bothLocal) return t("files.sameKind");
  return props.side === "left" ? t("files.copyRight") : t("files.copyLeft");
});

/**
 * Перетащить наружу (#124): только обычные файлы сервера. Сначала ядро готовит
 * копии, потом человек тянет ручку из полосы под шапкой.
 */
const dragOut = ref<InstanceType<typeof DragOutBar> | null>(null);
const dragOutPaths = computed(() => {
  const p = pane.value;
  if (p.source?.kind !== "host" || !p.sessionId || p.picked.length === 0) return null;
  return p.picked.every((e) => e.kind === "file") ? p.picked.map((e) => e.path) : null;
});
function prepareDragOut() {
  const sessionId = pane.value.sessionId;
  const paths = dragOutPaths.value;
  if (sessionId && paths) void dragOut.value?.prepare(sessionId, paths);
}

async function openInEditor() {
  const target = editTarget.value;
  const sessionId = pane.value.sessionId;
  if (!target || !sessionId || editOpening.value) return;
  editOpening.value = true;
  pane.value.opError = null;
  try {
    // Скачивание во временную копию может идти долго: кнопка ждёт, а не плодит правки.
    if (!(await fileEdit.open(sessionId, target.path))) pane.value.opError = fileEdit.error;
  } finally {
    editOpening.value = false;
  }
}

/** Файл, открытый на просмотр без скачивания (#263). */
const previewOf = ref<FileEntry | null>(null);
/** Смотреть можно один файл; ссылку — тоже: ядро покажет то, на что она указывает. */
const previewTarget = computed(() => {
  const picked = pane.value.picked;
  if (picked.length !== 1) return null;
  return picked[0].kind === "file" || picked[0].kind === "symlink" ? picked[0] : null;
});

/** Двойной щелчок и Enter: папка открывается, файл — показывается. */
async function onEnter(entry: FileEntry) {
  if (await files.enter(props.side, entry)) return;
  if (entry.kind === "file" || entry.kind === "symlink") previewOf.value = entry;
}

/** Запись, для которой открыто окно «Свойства» (#278). */
const propsOf = ref<FileEntry | null>(null);

function openProps() {
  if (pane.value.picked.length === 1) propsOf.value = pane.value.picked[0];
}

/* ---- Файлы root через sudo (#272) ---- */
const rootAsking = ref(false);
const rootPassword = ref("");
const rootBusy = ref(false);

function closeRootPrompt() {
  rootAsking.value = false;
  rootPassword.value = "";
}
// Другой источник — другой сервер: начатый для прежнего запрос пароля не переносим.
watch(() => pane.value.source, closeRootPrompt);

/**
 * Правки в редакторе, идущие через канал root этой панели. Закрытие канала
 * (выход из root, смена источника) останавливает их и удаляет временные
 * копии — вместе с тем, что человек ещё не отправил.
 */
const rootEdits = computed(() => {
  const p = pane.value;
  if (!p.root || !p.sessionId) return [];
  return Object.values(fileEdit.edits).filter((edit) => edit.sessionId === p.sessionId);
});
/** Действие, которое закроет канал root и ждёт согласия человека. */
const rootExit = ref<(() => void) | null>(null);

async function leaveRoot() {
  rootBusy.value = true;
  try {
    await files.leaveRoot(props.side);
  } finally {
    rootBusy.value = false;
  }
}

async function onRootToggle() {
  if (rootBusy.value) return;
  if (rootAsking.value) return closeRootPrompt();
  if (pane.value.root) {
    if (rootEdits.value.length) rootExit.value = () => void leaveRoot();
    else await leaveRoot();
    return;
  }
  rootBusy.value = true;
  try {
    // Сначала без пароля (`sudo -n`): где sudo его не требует, спрашивать нечего.
    if (await files.openAsRoot(props.side)) return;
    // Пароль спрашиваем только когда sudo сам его попросил. Любой другой отказ
    // (нет sudo, нет sftp-server) — ошибка: пароль там не поможет, и просить
    // его незачем.
    if (!pane.value.needsRootPassword) return;
    pane.value.opError = null;
    rootAsking.value = true;
  } finally {
    rootBusy.value = false;
  }
}

async function submitRootPassword() {
  if (rootBusy.value || !rootPassword.value) return;
  // Пароль не сохраняется нигде: из поля он убирается ещё до ответа сервера.
  const password = rootPassword.value;
  rootPassword.value = "";
  rootBusy.value = true;
  try {
    if (await files.openAsRoot(props.side, password)) rootAsking.value = false;
  } finally {
    rootBusy.value = false;
  }
}

function onSelection(state: SelectionState<FileEntry>) {
  pane.value.picked = state.picked;
  pane.value.selected = state.anchor;
}

/**
 * Поиск по имени в подпапках. Панель поиска встаёт на место списка и, раз
 * открытая, хранит результаты: к ним можно вернуться после перехода.
 */
const searchOpen = ref(false);
const searchMounted = ref(false);
const searchNotice = ref<string | null>(null);
const searchPanel = ref<InstanceType<typeof FileSearchPanel> | null>(null);
const searchSource = computed<TreeEndpoint | null>(() => {
  const p = pane.value;
  if (p.source?.kind === "local") return { kind: "local" };
  return p.source && p.sessionId ? { kind: "remote", sessionId: p.sessionId } : null;
});
function toggleSearch() {
  searchOpen.value = !searchOpen.value;
  if (!searchOpen.value) return;
  searchMounted.value = true;
  searchNotice.value = null;
  void nextTick(() => searchPanel.value?.focus());
}
// Другой сервер или другой сеанс — прежние результаты к нему не относятся.
watch(
  () => [pane.value.source, pane.value.sessionId],
  () => {
    searchOpen.value = false;
    searchMounted.value = false;
  },
);

/** Открыть папку найденной записи и встать на неё в списке. */
async function onReveal(found: SearchFound) {
  searchNotice.value = null;
  if (!(await files.reveal(props.side, found.path))) {
    // Пока шёл поиск, запись могли удалить или переименовать.
    searchNotice.value = t("files.searchGone", { name: found.name });
    return;
  }
  searchOpen.value = false;
  await nextTick();
  await listPane.value?.revealRow(found.path);
}

const {
  targets: toDelete,
  counting: deleteCounting,
  running: deleteRunning,
  description: deleteDescription,
  ask: askDelete,
  close: closeDelete,
  confirm: confirmDelete,
  stop: stopDelete,
} = useTreeDelete<FileEntry>({
  stat: (entry) => files.treeStat(props.side, entry),
  removeOne: async (entry) => ((await files.remove(props.side, entry)) ? null : pane.value.opError),
  removeTree: (entry, opId) => files.removeTree(props.side, entry, opId),
  report: (message) => {
    pane.value.opError = message;
  },
});

function onDelete() {
  if (pane.value.picked.length && deleteRunning.value === null) askDelete([...pane.value.picked]);
}

const dropHover = ref(false);

/**
 * Область списка: бросок из системы приходит мимо DOM, только координатами,
 * и страница сама считает, в какую панель он попал.
 */
const listPane = ref<InstanceType<typeof FileListPane> | null>(null);
defineExpose({ getListElement: () => listPane.value?.getListElement() ?? null });

/** Тащат выбранную запись — едут все выбранные; невыбранную — только она. */
function onDragStart(entry: FileEntry) {
  const picked = pane.value.picked;
  files.dragging = { side: props.side, entries: isPicked(picked, entry) ? [...picked] : [entry] };
}
function onDragEnd() {
  files.dragging = null;
  dropHover.value = false;
}
function canDrop(): boolean {
  const dragging = files.dragging;
  if (offline.value) return false;
  return !!dragging && dragging.side !== props.side && files.canTransfer(dragging.side, dragging.entries);
}
function onDragOver(event: DragEvent) {
  if (!canDrop()) return;
  event.preventDefault();
  dropHover.value = true;
}
async function onDrop() {
  const dragging = files.dragging;
  dropHover.value = false;
  files.dragging = null;
  if (dragging && dragging.side !== props.side) await files.transfer(dragging.side, dragging.entries);
}
</script>

<template>
  <section
    class="flex flex-col min-h-0 min-w-0 border border-edge rounded-r8 bg-surface-card"
    :data-testid="`files-pane-${side}`"
  >
    <div class="flex flex-wrap items-center gap-2 px-2 py-1.5 border-b border-edge">
      <select
        class="bg-surface border border-edge rounded-r6 px-2 py-1 text-xs text-on-surface focus:outline-none focus:border-accent max-w-[55%]"
        :data-testid="`files-source-${side}`"
        :value="sourceValue"
        :aria-label="t('files.pickSource')"
        @change="onSource"
      >
        <option value="" disabled>{{ t("files.chooseServer") }}</option>
        <option value="local">{{ t("sftp.local") }}</option>
        <option v-for="host in hosts.hosts" :key="host.id" :value="`host:${host.id}`">{{ host.name }}</option>
      </select>
      <!-- Пока соединение возвращается (#134), действия недоступны; источник
           сменить можно. `contents` — чтобы обёртка не ломала строку кнопок. -->
      <div
        v-if="pane.source && !pane.connecting"
        class="contents"
        :class="offline ? '[&>button]:opacity-40' : ''"
        :inert="offline"
        :data-testid="`files-actions-${side}`"
      >
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted" :title="t('sftp.up')" :data-testid="`files-up-${side}`" @click="files.up(side)">
          <ArrowUp :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted" :title="t('sftp.refresh')" @click="files.refresh(side)">
          <RefreshCw :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted" :title="t('sftp.newFolder')" :data-testid="`files-mkdir-${side}`" @click="startPrompt('mkdir')">
          <FolderPlus :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40" :title="t('sftp.rename')" :disabled="!canRename" :data-testid="`files-rename-${side}`" @click="startPrompt('rename')">
          <Pencil :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40" :title="t('filePreview.open')" :aria-label="t('filePreview.open')" :disabled="!previewTarget" :data-testid="`files-preview-${side}`" @click="previewOf = previewTarget">
          <FileSearch :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt disabled:opacity-40" :class="searchOpen ? 'bg-surface-alt text-on-surface' : 'text-on-surface-muted'" :title="t('files.searchOpen')" :aria-label="t('files.searchOpen')" :aria-pressed="searchOpen" :disabled="!pane.path || !searchSource" :data-testid="`files-search-open-${side}`" @click="toggleSearch">
          <FolderSearch :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40" :title="t('fileProps.title')" :aria-label="t('fileProps.title')" :disabled="pane.picked.length !== 1" :data-testid="`files-props-${side}`" @click="openProps">
          <Info :size="14" />
        </button>
        <button v-if="pane.source.kind === 'host'" type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40" :title="t('fileEdit.open')" :aria-label="t('fileEdit.open')" :disabled="!editTarget || editOpening" :data-testid="`files-edit-${side}`" @click="openInEditor">
          <component :is="editOpening ? Loader2 : FilePenLine" :size="14" :class="editOpening ? 'animate-spin' : ''" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40" :title="sendTitle" :aria-label="sendTitle" :disabled="!canSend" :data-testid="`files-send-${side}`" @click="files.transfer(side)">
          <component :is="side === 'left' ? ArrowRight : ArrowLeft" :size="14" />
        </button>
        <button v-if="pane.source.kind === 'host'" type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40" :title="t('dragOut.button')" :aria-label="t('dragOut.button')" :disabled="!dragOutPaths || dragOut?.busy" :data-testid="`files-dragout-button-${side}`" @click="prepareDragOut">
          <SquareArrowOutUpRight :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-danger-soft text-on-surface-muted hover:text-danger-text disabled:opacity-40" :title="t('sftp.delete')" :disabled="pane.picked.length === 0 || deleteRunning !== null" :data-testid="`files-delete-${side}`" @click="onDelete">
          <Trash2 :size="14" />
        </button>
        <button type="button" class="p-1 rounded hover:bg-surface-alt text-on-surface-muted" :title="t('sftp.hiddenFiles')" :aria-pressed="sftp.showHidden" :data-testid="`files-hidden-${side}`" @click="sftp.setShowHidden(!sftp.showHidden)">
          <component :is="sftp.showHidden ? Eye : EyeOff" :size="14" />
        </button>
        <button
          v-if="pane.source.kind === 'host' && pane.sessionId"
          type="button"
          class="ml-auto inline-flex items-center gap-1 px-1.5 py-0.5 rounded-r6 border text-[11px] font-mono disabled:opacity-40"
          :class="pane.root ? 'border-danger/60 bg-danger-soft text-danger-text' : 'border-edge text-on-surface-muted hover:bg-surface-alt'"
          :title="pane.root ? t('files.rootLeave') : t('files.rootToggle')"
          :aria-label="pane.root ? t('files.rootLeave') : t('files.rootToggle')"
          :aria-pressed="pane.root"
          :disabled="rootBusy"
          :data-testid="`files-root-${side}`"
          @click="onRootToggle"
        >
          <component :is="rootBusy ? Loader2 : ShieldAlert" :size="12" :class="rootBusy ? 'animate-spin' : ''" />
          root
        </button>
      </div>
    </div>

    <div
      v-if="pane.reconnecting"
      class="flex items-center gap-2 px-2 py-1.5 border-b border-edge bg-surface-alt text-on-surface text-xs"
      role="status"
      :data-testid="`files-reconnecting-${side}`"
    >
      <Loader2 :size="13" class="shrink-0 animate-spin" />
      <span>{{ t("files.reconnecting") }}</span>
    </div>
    <!--
      Соединение закрыл сам человек (вкладку или «отключить»): это не сбой —
      спокойная строка и та же кнопка. Сама панель заново не подключается.
    -->
    <div
      v-else-if="pane.connectionLost && pane.closedByPerson"
      class="flex items-start gap-2 px-2 py-1.5 border-b border-edge bg-surface-alt text-on-surface-muted text-xs"
      role="status"
      :data-testid="`files-closed-${side}`"
    >
      <span class="flex-1 min-w-0 break-words">{{ t("files.connectionClosed") }}</span>
      <button
        type="button"
        class="shrink-0 px-2 py-0.5 rounded-r6 border border-edge text-on-surface hover:bg-surface-card"
        :data-testid="`files-reconnect-${side}`"
        @click="files.reconnect(side)"
      >
        {{ t("files.reconnect") }}
      </button>
    </div>
    <!-- Попытки кончились: причина и кнопка. Список под ней — каким был до обрыва. -->
    <div
      v-else-if="pane.connectionLost"
      class="flex items-start gap-2 px-2 py-1.5 border-b border-danger/40 bg-danger-soft text-danger-text text-xs"
      role="alert"
      :data-testid="`files-lost-${side}`"
    >
      <span class="flex-1 min-w-0 break-words">{{ pane.error || t("files.connectionLost") }}</span>
      <button
        type="button"
        class="shrink-0 px-2 py-0.5 rounded-r6 border border-danger/40 hover:bg-surface-card"
        :data-testid="`files-reconnect-${side}`"
        @click="files.reconnect(side)"
      >
        {{ t("files.reconnect") }}
      </button>
    </div>

    <div v-if="pane.root" class="flex items-center gap-2 px-2 py-1.5 border-b border-danger/40 bg-danger-soft text-danger-text text-xs" :data-testid="`files-root-banner-${side}`">
      <ShieldAlert :size="13" class="shrink-0" />
      <span class="flex-1">{{ t("files.rootActive") }}</span>
      <button type="button" class="shrink-0 px-2 py-0.5 rounded-r6 border border-danger/40 hover:bg-surface-card disabled:opacity-40" :disabled="rootBusy" :data-testid="`files-root-leave-${side}`" @click="onRootToggle">
        {{ t("files.rootLeave") }}
      </button>
    </div>
    <form v-if="rootAsking" class="px-2 py-1.5 border-b border-edge" :data-testid="`files-root-form-${side}`" @submit.prevent="submitRootPassword">
      <p class="mb-1 text-[11px] text-on-surface-muted" :data-testid="`files-root-hint-${side}`">{{ t("files.rootPasswordHint") }}</p>
      <div class="flex items-center gap-2">
        <input
          v-model="rootPassword"
          type="password"
          autocomplete="off"
          autofocus
          class="flex-1 min-w-0 bg-surface border border-edge rounded-r6 px-2 py-1 text-xs focus:outline-none focus:border-accent"
          :placeholder="t('files.rootPassword')"
          :aria-label="t('files.rootPassword')"
          :data-testid="`files-root-password-${side}`"
          @keydown.esc.prevent="closeRootPrompt"
        />
        <button type="submit" class="px-2 py-1 text-xs rounded-r6 bg-accent text-on-accent disabled:opacity-50" :disabled="!rootPassword || rootBusy" :data-testid="`files-root-submit-${side}`">
          {{ t("files.rootOpen") }}
        </button>
        <button type="button" class="px-2 py-1 text-xs rounded-r6 bg-surface-alt hover:bg-edge-subtle text-on-surface" @click="closeRootPrompt">
          {{ t("form.cancel") }}
        </button>
      </div>
    </form>

    <!-- Ключ по соединению: сменили сервер или вошли под root — подготовленное убирается. -->
    <DragOutBar ref="dragOut" :key="pane.sessionId ?? 'none'" :side="side" />
    <div v-if="deleteRunning" class="mx-2 mt-2 flex items-center gap-2 bg-surface-alt border border-edge text-on-surface text-xs rounded px-2 py-1.5" :data-testid="`files-deleting-${side}`">
      <Loader2 :size="12" class="animate-spin shrink-0" />
      <span class="flex-1 truncate">{{ t("sftp.deleteRunning", { name: deleteRunning.name }) }}</span>
      <button type="button" class="shrink-0 px-2 py-0.5 rounded-r6 border border-edge hover:bg-edge-subtle" :data-testid="`files-delete-stop-${side}`" @click="stopDelete()">
        {{ t("sftp.deleteStop") }}
      </button>
    </div>
    <div v-if="pane.opError" class="mx-2 mt-2 flex items-start gap-2 bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-2 py-1.5" :data-testid="`files-op-error-${side}`">
      <span class="flex-1">{{ pane.opError }}</span>
      <button type="button" class="shrink-0" :title="t('form.cancel')" @click="pane.opError = null"><X :size="12" /></button>
    </div>
    <form v-if="promptMode" class="flex items-center gap-2 px-2 py-1.5 border-b border-edge" @submit.prevent="submitPrompt">
      <input v-model="promptValue" :data-testid="`files-prompt-${side}`" class="flex-1 bg-surface border border-edge rounded-r6 px-2 py-1 text-xs focus:outline-none focus:border-accent" :placeholder="promptMode === 'mkdir' ? t('sftp.newFolderPrompt') : t('sftp.renamePrompt')" @keydown.esc.prevent="promptMode = null" />
      <button type="submit" class="px-2 py-1 text-xs rounded-r6 bg-accent text-on-accent" :disabled="!promptValue.trim()">OK</button>
    </form>

    <!-- При переподключении список остаётся на экране, но приглушён и не
         отвечает: записи могли измениться, а соединения для действий нет. -->
    <div
      class="flex flex-1 min-h-0 flex-col transition-opacity"
      :class="offline ? 'opacity-50' : ''"
      :inert="offline"
      :data-testid="`files-body-${side}`"
    >
    <FileSearchPanel
      v-if="searchMounted && searchSource"
      v-show="searchOpen"
      ref="searchPanel"
      :side="side"
      :source="searchSource"
      :root="pane.path"
      :include-hidden="sftp.showHidden"
      :offline="offline"
      :notice="searchNotice"
      @reveal="onReveal"
      @close="searchOpen = false"
    />
    <!-- Список остаётся в дереве под поиском: фильтр, сортировка и место прокрутки целы. -->
    <div v-show="!searchOpen" class="contents">
    <FileListPane
      ref="listPane"
      :entries="pane.entries"
      :path="pane.path"
      :picked="pane.picked"
      :selected="pane.selected"
      :show-hidden="sftp.showHidden"
      :entry-test-id="`files-entry-${side}`"
      :list-test-id="`files-list-${side}`"
      :path-test-id="`files-path-${side}`"
      :parent-test-id="`files-parent-${side}`"
      :sort-prefix="`files-${side}`"
      :empty-text="pane.source ? t('sftp.empty') : t('files.emptyPane')"
      :loading="pane.loading || pane.connecting"
      :loading-text="pane.connecting ? t('files.connecting') : t('common.loading')"
      :loading-test-id="pane.connecting ? `files-connecting-${side}` : undefined"
      :error="pane.connectionLost ? null : pane.error"
      :error-test-id="`files-error-${side}`"
      :drop-hover="dropHover || osDropHover"
      :added="pane.added"
      :added-seq="pane.addedSeq"
      :bookmarks-host="pane.source ? (pane.source.kind === 'host' ? pane.source.hostId : null) : undefined"
      @selection-change="onSelection"
      @enter="onEnter"
      @up="files.up(side)"
      @refresh="files.refresh(side)"
      @rename="startPrompt('rename')"
      @delete="onDelete"
      @navigate="files.open(side, $event)"
      @dragstart="onDragStart"
      @dragend="onDragEnd"
      @dragover="onDragOver"
      @dragleave="dropHover = false"
      @drop="onDrop"
    />
    <!-- Ядро не показывает записи с недопустимыми именами (действие над такой
         пошло бы по чужому пути). Молчать об этом нельзя: список неполон. -->
    <p
      v-if="pane.hidden > 0"
      class="shrink-0 px-2 py-1 border-t border-edge bg-warning-soft text-on-surface text-xs"
      role="status"
      :data-testid="`files-skipped-${side}`"
      :data-count="pane.hidden"
    >
      {{ t("files.hiddenEntries", { n: pane.hidden }) }}
    </p>
    </div>
    </div>

    <FilePropsDialog :side="side" :entry="propsOf" @close="propsOf = null" />
    <FilePreviewDialog :side="side" :entry="previewOf" @close="previewOf = null" />

    <ConfirmDialog
      :open="rootExit !== null"
      :title="t('files.rootExitTitle')"
      :description="t('files.rootExitBody', { files: rootEdits.map((edit) => edit.remotePath).join(', ') })"
      :confirm-label="t('files.rootExitConfirm')"
      :cancel-label="t('form.cancel')"
      variant="danger"
      @update:open="(value: boolean) => { if (!value) rootExit = null; }"
      @confirm="rootExit?.()"
      @cancel="rootExit = null"
    />

    <ConfirmDialog
      :open="toDelete !== null"
      :title="t('dialog.deleteTitle')"
      :description="deleteDescription"
      :confirm-label="t('form.delete')"
      :cancel-label="t('form.cancel')"
      :confirm-disabled="deleteCounting"
      variant="danger"
      @update:open="(value: boolean) => { if (!value) closeDelete(); }"
      @confirm="confirmDelete()"
      @cancel="closeDelete()"
    />
  </section>
</template>
