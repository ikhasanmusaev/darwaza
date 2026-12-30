<script setup lang="ts">
import { ownDragOut } from "../lib/dragOut";
import { ref, computed, watch, onMounted, onBeforeUnmount } from "vue";
import { useI18n } from "vue-i18n";
import {
  X,
  ArrowUp,
  RefreshCw,
  FolderPlus,
  Pencil,
  Trash2,
  ArrowRight,
  ArrowLeft,
  Eye,
  EyeOff,
  Copy,
  SquareTerminal,
  Loader2,
  FilePenLine,
} from "lucide-vue-next";
import { localFsApi, type LocalEntry } from "../api/localfs";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useTransfersStore } from "../stores/transfers";
import { useSftpStore } from "../stores/sftp";
import { useFileEditStore } from "../stores/file_edit";
import type { SftpEntry } from "../api/sftp";
import type { FileEntry } from "../stores/files";
import ConfirmDialog from "./ConfirmDialog.vue";
import FileListPane from "./FileListPane.vue";
import FollowTerminalHint from "./FollowTerminalHint.vue";
import { useSessionsStore } from "../stores/sessions";
import { errorText } from "../lib/errors";
import { writeClipboardText } from "../api/clipboard";
import type { TreeEndpoint } from "../api/transfers";
import { useConflictsStore } from "../stores/conflicts";
import { useTreeDelete } from "../lib/treeDelete";
import { planTransfers, type OnConflict } from "../lib/transferPlan";
import { isPicked, type SelectionState } from "../lib/selection";

const props = defineProps<{ sessionId: string }>();

/** Закладки папок (#135) — по хосту вкладки; у локальной колонки — этого компьютера. */
const sessions = useSessionsStore();
const bookmarksHost = computed(
  () => sessions.sessions.find((tab) => tab.sessionId === props.sessionId)?.hostId,
);
const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();
const store = useSftpStore();

/* ---- Локальная сторона (view-state, в Pinia не выносим: живёт только с панелью) ---- */
const localPath = ref("");
const localEntries = ref<LocalEntry[]>([]);
const localLoading = ref(false);
const localError = ref<string | null>(null);
/** Выбранные записи: щелчок — одна, Ctrl/⌘ — добавить, Shift — диапазон. */
const localSel = ref<SelectionState<LocalEntry>>({ picked: [], anchor: null });

async function openLocal(path?: string) {
  localLoading.value = true;
  localError.value = null;
  try {
    const target = path ?? (await localFsApi.home());
    localEntries.value = await localFsApi.list(target);
    localPath.value = target;
    localSel.value = { picked: [], anchor: null };
  } catch (e) {
    localError.value = errorText(e);
  } finally {
    localLoading.value = false;
  }
}

async function localUp() {
  if (!localPath.value) return;
  const parent = await localFsApi.parent(localPath.value);
  if (parent !== localPath.value) await openLocal(parent);
}

/* ---- Удалённая сторона ---- */
const remote = computed(() => store.pane(props.sessionId));

/** Короткая подсказка «путь скопирован» и т. п. — гаснет сама. */
const note = ref<string | null>(null);
let noteTimer: ReturnType<typeof setTimeout> | null = null;
function showNote(text: string) {
  note.value = text;
  if (noteTimer) clearTimeout(noteTimer);
  noteTimer = setTimeout(() => (note.value = null), 2500);
}
onBeforeUnmount(() => {
  if (noteTimer) clearTimeout(noteTimer);
});

async function copyRemotePath() {
  const path = remoteSelected.value?.path ?? remote.value.path;
  if (!path) return;
  try {
    await writeClipboardText(path);
    showNote(t("sftp.pathCopied", { path }));
  } catch (e) {
    opError.value = errorText(e);
  }
}

async function onRemoteDblClick(entry: FileEntry) {
  await store.enter(props.sessionId, { ...entry, permissions: entry.permissions ?? null });
}

/* ---- Перетаскивание из системного файлового менеджера (#124a) ---- */

/**
 * Ссылки на области списков — по ним определяем, в какую панель бросили.
 *
 * ОС сообщает только координаты курсора, поэтому попадание считаем сами:
 * событие приходит мимо DOM, обычный `drop` на элементе тут не срабатывает.
 */
const localZone = ref<InstanceType<typeof FileListPane> | null>(null);
const remoteZone = ref<InstanceType<typeof FileListPane> | null>(null);
let unlistenOsDrag: (() => void) | null = null;

/** Физические пиксели ОС → CSS-пиксели страницы. */
function hits(zone: HTMLElement | null, x: number, y: number): boolean {
  if (!zone) return false;
  const dpr = window.devicePixelRatio || 1;
  const r = zone.getBoundingClientRect();
  const cx = x / dpr;
  const cy = y / dpr;
  return cx >= r.left && cx <= r.right && cy >= r.top && cy <= r.bottom;
}

async function initOsDragDrop() {
  // Панель обязана работать, даже если это API недоступно: без него теряется
  // только перетаскивание из системы, а кнопки и передачи между панелями — нет.
  let webview;
  try {
    webview = getCurrentWebview();
  } catch {
    return;
  }

  unlistenOsDrag = await webview.onDragDropEvent(async (event) => {
    const payload = event.payload;

    // Своё перетаскивание наружу: отпущенное над панелью не заливаем обратно.
    if (payload.type === "leave" || ownDragOut.value) {
      dropTarget.value = null;
      return;
    }
    if (payload.type === "enter" || payload.type === "over") {
      const { x, y } = payload.position;
      // Подсвечиваем только серверную панель: перетащить файл из системы
      // в локальную папку — работа файлового менеджера, не наша.
      dropTarget.value = hits(remoteZone.value?.getListElement() ?? null, x, y) ? "remote" : null;
      return;
    }
    if (payload.type !== "drop") return;

    const { x, y } = payload.position;
    dropTarget.value = null;
    if (!hits(remoteZone.value?.getListElement() ?? null, x, y)) return;

    dragError.value = null;
    // Файл это или папка, backend смотрит сам: система отдаёт только пути.
    const items = payload.paths.map((path) => ({
      path,
      name: path.split(/[\\/]/).filter(Boolean).pop() ?? path,
      kind: "file",
    }));
    try {
      await transferItems("local", items);
    } catch (e) {
      dragError.value = errorText(e);
    }
  });
}

onMounted(initOsDragDrop);
onBeforeUnmount(() => {
  unlistenOsDrag?.();
  unlistenOsDrag = null;
});

/* ---- Перетаскивание между панелями (#124) ---- */

const transfers = useTransfersStore();
/** Какая панель сейчас под курсором — подсвечиваем её как адресата. */
const dropTarget = ref<"local" | "remote" | null>(null);
const dragError = ref<string | null>(null);

/**
 * Что тащим. Держим в компоненте, а не в dataTransfer: там только строки,
 * а нам нужен и путь, и сторона, и тип записи.
 */
const dragging = ref<{ side: "local" | "remote"; items: Transferable[] } | null>(null);

/** Тащат выбранную запись — едут все выбранные; невыбранную — только она. */
function onDragStart(side: "local" | "remote", entry: Transferable) {
  const picked = side === "local" ? localSel.value.picked : remoteSel.value.picked;
  dragging.value = { side, items: isPicked(picked, entry) ? [...picked] : [entry] };
}

function onDragEnd() {
  dragging.value = null;
  dropTarget.value = null;
}

/** Принимать ли дроп: файл или папку, но только с другой стороны. */
function canDropOn(side: "local" | "remote"): boolean {
  const d = dragging.value;
  return !!d && d.side !== side;
}

function onDragOver(side: "local" | "remote", e: DragEvent) {
  if (!canDropOn(side)) return;
  e.preventDefault();
  dropTarget.value = side;
}

/**
 * Дроп. Адресат — **папка, открытая в этой панели**: она и есть путь,
 * никакого выбора каталога спрашивать не нужно.
 */
async function onDrop(side: "local" | "remote") {
  const d = dragging.value;
  dropTarget.value = null;
  dragging.value = null;
  if (!d || d.side === side) return;

  dragError.value = null;
  try {
    await transferItems(d.side, d.items);
  } catch (e) {
    dragError.value = errorText(e);
  }
}
const remoteSel = ref<SelectionState<SftpEntry>>({ picked: [], anchor: null });
const remoteSelected = computed(() => remoteSel.value.anchor);

watch(
  () => remote.value.path,
  () => {
    remoteSel.value = { picked: [], anchor: null };
  },
);

function onLocalSelection(state: SelectionState<LocalEntry>) {
  localSel.value = state;
}
function asRemoteEntry(entry: FileEntry): SftpEntry {
  return { ...entry, permissions: entry.permissions ?? null };
}
function onRemoteSelection(state: SelectionState<FileEntry>) {
  remoteSel.value = {
    picked: state.picked.map(asRemoteEntry),
    anchor: state.anchor ? asRemoteEntry(state.anchor) : null,
  };
}
function onLocalEnter(entry: LocalEntry) {
  if (entry.kind === "dir") void openLocal(entry.path);
}
function onRemoteDelete() {
  if (remoteSel.value.picked.length && deleteRunning.value === null) {
    askDelete([...remoteSel.value.picked]);
  }
}

onMounted(() => {
  openLocal();
  if (!remote.value.path) store.open(props.sessionId);
});

/* ---- Передача файлов (#123, #124) ----
 *
 * И кнопки, и перетаскивание идут фоновой передачей: ход и отмена — в полосе
 * внизу окна, папки передаются целиком, а одноимённый файл на месте
 * назначения не затирается — новый получает имя «файл (2)».
 */
const LOCAL: TreeEndpoint = { kind: "local" };
const remoteEnd = (): TreeEndpoint => ({ kind: "remote", sessionId: props.sessionId });

interface Transferable {
  path: string;
  name: string;
  kind: string;
}

/** Передать запись с одной стороны в папку, открытую на другой. */
async function startTransfer(
  from: "local" | "remote",
  path: string,
  isDir: boolean,
  onConflict: OnConflict,
) {
  if (from === "local") {
    await transfers.startTree(LOCAL, path, isDir, remoteEnd(), remote.value.path, onConflict);
  } else {
    await transfers.startTree(remoteEnd(), path, isDir, LOCAL, localPath.value, onConflict);
  }
}

/**
 * Передать несколько записей. Если в папке назначения уже есть такие имена,
 * сначала спрашиваем: заменить, оставить оба или пропустить.
 */
const conflicts = useConflictsStore();
async function transferItems(from: "local" | "remote", items: Transferable[]) {
  const wanted = items.filter((i) => transferable(i.kind));
  const existing =
    from === "local"
      ? remote.value.entries.map((e) => e.name)
      : localEntries.value.map((e) => e.name);
  const plan = await planTransfers(wanted, existing, conflicts.ask);
  for (const { item, onConflict } of plan) {
    // Одна неудача не должна отменять остальные записи пачки.
    try {
      await startTransfer(from, item.path, item.kind === "dir", onConflict);
    } catch (e) {
      transferError.value = errorText(e);
    }
  }
}

/** Ссылки и особые файлы не передаём: передача их всё равно пропустит. */
const transferable = (kind: string) => kind === "file" || kind === "dir";
const canUpload = computed(
  () => localSel.value.picked.some((e) => transferable(e.kind)) && !!remote.value.path,
);
const canDownload = computed(
  () => remoteSel.value.picked.some((e) => transferable(e.kind)) && !!localPath.value,
);

const transferError = ref<string | null>(null);

async function upload() {
  transferError.value = null;
  await transferItems("local", localSel.value.picked);
}

async function download() {
  transferError.value = null;
  await transferItems("remote", remoteSel.value.picked);
}

/** Передача закончилась — в обеих папках могли появиться новые записи. */
const finishedCount = computed(() => transfers.items.filter((x) => x.status === "DONE").length);
watch(finishedCount, (now, before) => {
  if (now <= before) return;
  void store.refresh(props.sessionId);
  if (localPath.value) void openLocal(localPath.value);
});

/* ---- Операции над удалённой стороной ----
 *
 * Ввод имени — инлайн-полем, а не `window.prompt`: в WebView Tauri нативные
 * JS-диалоги ведут себя по-разному на разных платформах вплоть до полного
 * игнорирования, и операция молча ничего не сделает.
 */
const opError = ref<string | null>(null);

function joinRemote(dir: string, name: string): string {
  return dir === "/" ? `/${name}` : `${dir.replace(/\/+$/, "")}/${name}`;
}
const promptMode = ref<"mkdir" | "rename" | null>(null);
const promptValue = ref("");

function startMkdir() {
  promptMode.value = "mkdir";
  promptValue.value = "";
  opError.value = null;
}

const canRename = computed(() => remoteSel.value.picked.length === 1);

function startRename() {
  if (!canRename.value) return;
  promptMode.value = "rename";
  promptValue.value = remoteSel.value.picked[0].name;
  opError.value = null;
}

function cancelPrompt() {
  promptMode.value = null;
  promptValue.value = "";
}

async function submitPrompt() {
  const name = promptValue.value.trim();
  if (!name) return;
  const mode = promptMode.value;
  const target = canRename.value ? remoteSel.value.picked[0] : null;
  opError.value = null;
  try {
    if (mode === "mkdir") {
      await store.mkdir(props.sessionId, joinRemote(remote.value.path, name));
    } else if (mode === "rename" && target && name !== target.name) {
      await store.rename(props.sessionId, target.path, joinRemote(remote.value.path, name));
    }
    cancelPrompt();
  } catch (e) {
    opError.value = errorText(e);
  }
}

/** Править в своём редакторе (#271): один обычный файл на сервере. */
const fileEdit = useFileEditStore();
const editTarget = computed(() => {
  const picked = remoteSel.value.picked;
  return picked.length === 1 && picked[0].kind === "file" ? picked[0] : null;
});
const editOpening = ref(false);

async function openInEditor() {
  const target = editTarget.value;
  if (!target || editOpening.value) return;
  editOpening.value = true;
  opError.value = null;
  try {
    if (!(await fileEdit.open(props.sessionId, target.path))) opError.value = fileEdit.error;
  } finally {
    editOpening.value = false;
  }
}

// Папка с содержимым — после подтверждения с числом файлов (#127).
const {
  targets: toDelete,
  counting: deleteCounting,
  running: deleteRunning,
  description: deleteDescription,
  ask: askDelete,
  close: closeDelete,
  confirm: confirmDeleteTargets,
  stop: stopDelete,
} = useTreeDelete<SftpEntry>({
  stat: (e) => store.treeStat(props.sessionId, e.path),
  removeOne: async (e) => {
    try {
      await store.remove(props.sessionId, e.path, e.kind === "dir");
      return null;
    } catch (err) {
      return errorText(err);
    }
  },
  removeTree: (e, opId) => store.removeTree(props.sessionId, e.path, opId),
  report: (message) => {
    opError.value = message;
  },
});

async function onConfirmDelete() {
  opError.value = null;
  await confirmDeleteTargets();
  remoteSel.value = { picked: [], anchor: null };
}

const localPromptOpen = ref(false);
const localPromptValue = ref("");
const localOpError = ref<string | null>(null);
const localCanRename = computed(() => localSel.value.picked.length === 1);

function startLocalRename() {
  if (!localCanRename.value) return;
  localPromptValue.value = localSel.value.picked[0].name;
  localPromptOpen.value = true;
  localOpError.value = null;
}

async function submitLocalRename() {
  const name = localPromptValue.value.trim();
  const target = localCanRename.value ? localSel.value.picked[0] : null;
  if (!name || !target) return;
  localOpError.value = null;
  try {
    await localFsApi.rename(target.path, name);
    localPromptOpen.value = false;
    await openLocal(localPath.value);
  } catch (error) {
    localOpError.value = errorText(error);
  }
}

const {
  targets: localToDelete,
  counting: localDeleteCounting,
  running: localDeleteRunning,
  description: localDeleteDescription,
  ask: askLocalDelete,
  close: closeLocalDelete,
  confirm: confirmLocalDelete,
  stop: stopLocalDelete,
} = useTreeDelete<LocalEntry>({
  stat: (entry) => localFsApi.treeStat(entry.path),
  removeOne: async (entry) => {
    try {
      await localFsApi.remove(entry.path, entry.kind === "dir");
      await openLocal(localPath.value);
      return null;
    } catch (error) {
      return errorText(error);
    }
  },
  removeTree: async (entry, opId) => {
    try {
      return await localFsApi.removeTree(entry.path, opId);
    } finally {
      await openLocal(localPath.value);
    }
  },
  report: (message) => {
    localOpError.value = message;
  },
});

async function onConfirmLocalDelete() {
  localOpError.value = null;
  await confirmLocalDelete();
  localSel.value = { picked: [], anchor: null };
}
</script>

<template>
  <div class="h-full flex flex-col bg-surface border-l border-edge">
    <!-- Header -->
    <div class="flex items-center gap-2 px-3 py-2 border-b border-edge shrink-0">
      <h3 class="text-sm font-semibold text-on-surface">{{ t("sftp.title") }}</h3>
      <button
        type="button"
        class="ml-auto inline-flex items-center justify-center w-7 h-7 rounded hover:bg-surface-alt text-on-surface-muted"
        :title="t('form.cancel')"
        @click="emit('close')"
      >
        <X :size="16" />
      </button>
    </div>

    <!-- Сообщения о передаче -->
    <div
      v-if="transferError || dragError"
      class="mx-3 mt-2 bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-2 py-1.5"
    >
      {{ transferError || dragError }}
    </div>
    <div
      v-if="note"
      data-testid="sftp-note"
      class="mx-3 mt-2 bg-success-soft border border-success/30 text-success-text text-xs rounded px-2 py-1.5 truncate"
    >
      {{ note }}
    </div>
    <div
      v-if="deleteRunning"
      class="mx-3 mt-2 flex items-center gap-2 bg-surface-alt border border-edge text-on-surface text-xs rounded px-2 py-1.5"
      data-testid="sftp-deleting"
    >
      <Loader2 :size="12" class="animate-spin shrink-0" />
      <span class="flex-1 truncate">{{ t("sftp.deleteRunning", { name: deleteRunning.name }) }}</span>
      <button
        type="button"
        class="shrink-0 px-2 py-0.5 rounded-r6 border border-edge hover:bg-edge-subtle"
        @click="stopDelete()"
      >
        {{ t("sftp.deleteStop") }}
      </button>
    </div>
    <div
      v-if="opError"
      class="mx-3 mt-2 bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-2 py-1.5"
    >
      {{ opError }}
    </div>

    <div class="flex-1 min-h-0 grid grid-cols-1 md:grid-cols-[1fr_auto_1fr] gap-0">
      <!-- ЛОКАЛЬНАЯ панель -->
      <section class="flex flex-col min-h-0 min-w-0">
        <div class="flex items-center gap-1 px-2 py-1.5 border-b border-edge">
          <span class="text-[11px] uppercase tracking-wide text-on-surface-muted shrink-0">
            {{ t("sftp.local") }}
          </span>
          <button
            type="button"
            class="ml-1 p-1 rounded hover:bg-surface-alt text-on-surface-muted"
            :title="t('sftp.up')"
            @click="localUp"
          >
            <ArrowUp :size="14" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted"
            :title="t('sftp.refresh')"
            @click="openLocal(localPath)"
          >
            <RefreshCw :size="14" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40"
            :title="t('sftp.rename')"
            :disabled="!localCanRename"
            data-testid="local-rename"
            @click="startLocalRename"
          >
            <Pencil :size="14" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-danger-soft text-on-surface-muted hover:text-danger-text disabled:opacity-40"
            :title="t('sftp.delete')"
            :disabled="localSel.picked.length === 0 || localDeleteRunning !== null"
            data-testid="local-delete"
            @click="askLocalDelete([...localSel.picked])"
          >
            <Trash2 :size="14" />
          </button>
        </div>
        <div v-if="localOpError" class="mx-2 mt-2 bg-danger-soft border border-danger/40 text-danger-text text-xs rounded px-2 py-1.5">
          {{ localOpError }}
        </div>
        <div v-if="localDeleteRunning" class="mx-2 mt-2 flex items-center gap-2 bg-surface-alt border border-edge text-xs rounded px-2 py-1.5">
          <Loader2 :size="12" class="animate-spin shrink-0" />
          <span class="flex-1 truncate">{{ t("sftp.deleteRunning", { name: localDeleteRunning.name }) }}</span>
          <button type="button" class="shrink-0 px-2 py-0.5 rounded-r6 border border-edge" @click="stopLocalDelete()">
            {{ t("sftp.deleteStop") }}
          </button>
        </div>
        <form v-if="localPromptOpen" class="flex items-center gap-1 px-2 py-1.5 border-b border-edge" @submit.prevent="submitLocalRename">
          <input
            v-model="localPromptValue"
            class="flex-1 min-w-0 bg-surface border border-edge rounded px-2 py-1 text-xs focus:outline-none focus:border-accent"
            :placeholder="t('sftp.renamePrompt')"
            data-testid="local-prompt"
            @keydown.esc.prevent="localPromptOpen = false"
          />
          <button type="submit" class="px-2 py-1 text-xs rounded bg-accent text-on-accent" :disabled="!localPromptValue.trim()">
            {{ t("form.save") }}
          </button>
        </form>

        <FileListPane
          ref="localZone"
          :entries="localEntries"
          :path="localPath"
          :picked="localSel.picked"
          :selected="localSel.anchor"
          :show-hidden="store.showHidden"
          entry-test-id="local-entry"
          list-test-id="local-dropzone"
          path-test-id="local-path"
          :bookmarks-host="null"
          parent-test-id="local-parent"
          sort-prefix="local"
          :empty-text="t('sftp.empty')"
          :loading="localLoading"
          :loading-text="t('common.loading')"
          :error="localError"
          :drop-hover="dropTarget === 'local'"
          compact
          @selection-change="onLocalSelection"
          @enter="onLocalEnter"
          @up="localUp"
          @refresh="openLocal(localPath)"
          @rename="startLocalRename"
          @delete="askLocalDelete([...localSel.picked])"
          @navigate="openLocal"
          @dragstart="onDragStart('local', $event)"
          @dragend="onDragEnd"
          @dragover="onDragOver('local', $event)"
          @dragleave="dropTarget = null"
          @drop="onDrop('local')"
        />
      </section>

      <!-- Кнопки передачи -->
      <div class="flex md:flex-col items-center justify-center gap-2 px-2 border-x border-edge">
        <button
          type="button"
          class="p-2 rounded bg-surface-alt hover:bg-surface-card text-on-surface disabled:opacity-40"
          :title="t('sftp.upload')"
          :disabled="!canUpload"
          @click="upload"
        >
          <ArrowRight :size="16" />
        </button>
        <button
          type="button"
          class="p-2 rounded bg-surface-alt hover:bg-surface-card text-on-surface disabled:opacity-40"
          :title="t('sftp.download')"
          :disabled="!canDownload"
          @click="download"
        >
          <ArrowLeft :size="16" />
        </button>
      </div>

      <!-- УДАЛЁННАЯ панель -->
      <section class="flex flex-col min-h-0 min-w-0">
        <div class="flex items-center gap-1 px-2 py-1.5 border-b border-edge">
          <span class="text-[11px] uppercase tracking-wide text-on-surface-muted shrink-0">
            {{ t("sftp.remote") }}
          </span>
          <button
            type="button"
            class="ml-1 p-1 rounded hover:bg-surface-alt text-on-surface-muted"
            :title="t('sftp.up')"
            @click="store.goUp(props.sessionId)"
          >
            <ArrowUp :size="14" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted"
            :title="t('sftp.refresh')"
            @click="store.refresh(props.sessionId)"
          >
            <RefreshCw :size="14" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted"
            :title="t('sftp.newFolder')"
            @click="startMkdir"
          >
            <FolderPlus :size="14" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40"
            :title="t('sftp.rename')"
            :disabled="!canRename"
            @click="startRename"
          >
            <Pencil :size="14" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted disabled:opacity-40"
            :title="t('fileEdit.open')"
            :aria-label="t('fileEdit.open')"
            :disabled="!editTarget || editOpening"
            data-testid="sftp-edit"
            @click="openInEditor"
          >
            <component :is="editOpening ? Loader2 : FilePenLine" :size="14" :class="editOpening ? 'animate-spin' : ''" />
          </button>
          <button
            type="button"
            class="p-1 rounded hover:bg-danger-soft text-on-surface-muted hover:text-danger-text disabled:opacity-40"
            :title="t('sftp.delete')"
            :disabled="remoteSel.picked.length === 0 || deleteRunning !== null"
            data-testid="sftp-delete"
            @click="askDelete([...remoteSel.picked])"
          >
            <Trash2 :size="14" />
          </button>
          <button
            type="button"
            data-testid="sftp-copy-path"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted"
            :title="t('sftp.copyPath')"
            @click="copyRemotePath"
          >
            <Copy :size="14" />
          </button>
          <button
            type="button"
            data-testid="sftp-toggle-hidden"
            class="p-1 rounded hover:bg-surface-alt text-on-surface-muted"
            :title="t('sftp.hiddenFiles')"
            :aria-pressed="store.showHidden"
            @click="store.setShowHidden(!store.showHidden)"
          >
            <component :is="store.showHidden ? Eye : EyeOff" :size="14" />
          </button>
          <!-- Следовать за папкой терминала (#133): включает человек. -->
          <button
            type="button"
            data-testid="sftp-follow"
            class="p-1 rounded hover:bg-surface-alt"
            :class="store.following[props.sessionId] ? 'bg-surface-alt text-accent-text' : 'text-on-surface-muted'"
            :title="t('sftp.follow')"
            :aria-label="t('sftp.follow')"
            :aria-pressed="store.following[props.sessionId] === true"
            @click="store.setFollow(props.sessionId, !store.following[props.sessionId])"
          >
            <SquareTerminal :size="14" />
          </button>
        </div>
        <FollowTerminalHint :session-id="props.sessionId" />

        <!-- Инлайн-ввод имени для создания папки / переименования -->
        <div
          v-if="promptMode"
          class="flex items-center gap-1 px-2 py-1.5 border-b border-edge bg-surface-card"
        >
          <input
            v-model="promptValue"
            type="text"
            autofocus
            class="flex-1 min-w-0 bg-surface border border-edge rounded px-2 py-1 text-xs focus:outline-none focus:border-accent"
            :placeholder="
              promptMode === 'mkdir' ? t('sftp.newFolderPrompt') : t('sftp.renamePrompt')
            "
            @keydown.enter="submitPrompt"
            @keydown.esc="cancelPrompt"
          />
          <button
            type="button"
            class="px-2 py-1 text-xs rounded bg-accent hover:bg-accent-hover active:bg-accent-active text-on-accent disabled:opacity-50"
            :disabled="!promptValue.trim()"
            @click="submitPrompt"
          >
            {{ t("form.save") }}
          </button>
          <button
            type="button"
            class="px-2 py-1 text-xs rounded bg-surface-alt hover:bg-surface text-on-surface"
            @click="cancelPrompt"
          >
            {{ t("form.cancel") }}
          </button>
        </div>

        <FileListPane
          ref="remoteZone"
          :entries="remote.entries"
          :path="remote.path"
          :picked="remoteSel.picked"
          :selected="remoteSel.anchor"
          :show-hidden="store.showHidden"
          entry-test-id="remote-entry"
          list-test-id="remote-dropzone"
          path-test-id="remote-path"
          :bookmarks-host="bookmarksHost"
          parent-test-id="remote-parent"
          sort-prefix="remote"
          :empty-text="t('sftp.empty')"
          :loading="remote.loading"
          :loading-text="t('common.loading')"
          :error="remote.error"
          :drop-hover="dropTarget === 'remote'"
          compact
          show-permissions
          @selection-change="onRemoteSelection"
          @enter="onRemoteDblClick"
          @up="store.goUp(props.sessionId)"
          @refresh="store.refresh(props.sessionId)"
          @rename="startRename"
          @delete="onRemoteDelete"
          @navigate="store.open(props.sessionId, $event)"
          @dragstart="onDragStart('remote', $event)"
          @dragend="onDragEnd"
          @dragover="onDragOver('remote', $event)"
          @dragleave="dropTarget = null"
          @drop="onDrop('remote')"
        />
        <!-- То же, что в панелях файлов: записи с недопустимыми именами ядро
             не показывает, и молчать о неполном списке нельзя. -->
        <p
          v-if="remote.hidden > 0"
          class="shrink-0 px-2 py-1 border-t border-edge bg-warning-soft text-on-surface text-xs"
          role="status"
          data-testid="remote-hidden"
          :data-count="remote.hidden"
        >
          {{ t("files.hiddenEntries", { n: remote.hidden }) }}
        </p>
      </section>
    </div>

    <ConfirmDialog
      :open="toDelete !== null"
      :title="t('dialog.deleteTitle')"
      :description="deleteDescription"
      :confirm-label="t('form.delete')"
      :cancel-label="t('form.cancel')"
      :confirm-disabled="deleteCounting"
      variant="danger"
      @update:open="
        (v: boolean) => {
          if (!v) closeDelete();
        }
      "
      @confirm="onConfirmDelete"
      @cancel="closeDelete()"
    />
    <ConfirmDialog
      :open="localToDelete !== null"
      :title="t('dialog.deleteTitle')"
      :description="localDeleteDescription"
      :confirm-label="t('form.delete')"
      :cancel-label="t('form.cancel')"
      :confirm-disabled="localDeleteCounting"
      variant="danger"
      @update:open="(value: boolean) => { if (!value) closeLocalDelete(); }"
      @confirm="onConfirmLocalDelete"
      @cancel="closeLocalDelete()"
    />
  </div>
</template>
