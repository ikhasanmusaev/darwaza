<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useI18n } from "vue-i18n";
import PageHeader from "../components/PageHeader.vue";
import FilePane from "../components/FilePane.vue";
import { useFilesStore, type Side } from "../stores/files";
import { useConflictsStore } from "../stores/conflicts";
import { planTransfers } from "../lib/transferPlan";
import { errorText } from "../lib/errors";
import { ownDragOut } from "../lib/dragOut";
import { useHostsStore } from "../stores/hosts";
import { useTransfersStore } from "../stores/transfers";

const { t } = useI18n();
const files = useFilesStore();
const hosts = useHostsStore();
const transfers = useTransfersStore();

/**
 * Номер сервера — когда экран стоит вкладкой «Файлы» на странице сервера:
 * правая панель сразу открывается на нём, своего заголовка у экрана нет.
 */
const props = defineProps<{ hostId?: number }>();

onMounted(async () => {
  await hosts.ensureLoaded();
  await files.init();
  if (props.hostId === undefined) return;
  const right = files.pane("right").source;
  if (right?.kind === "host" && right.hostId === props.hostId) return;
  await files.setSource("right", { kind: "host", hostId: props.hostId });
});

// Передача закончилась — списки могли измениться.
const finished = computed(() => transfers.items.filter((x) => x.status === "DONE").length);
watch(finished, (now, before) => {
  if (now > before) files.refreshBoth();
});


/* ---- Бросок файлов из файлового менеджера системы (#124) ---- */

const leftPane = ref<InstanceType<typeof FilePane> | null>(null);
const rightPane = ref<InstanceType<typeof FilePane> | null>(null);
/** Серверная панель под курсором — подсвечиваем её как адресата. */
const osDropSide = ref<Side | null>(null);
let unlistenOsDrag: (() => void) | null = null;

/**
 * Принимает ли панель файлы из системы: только сервер с открытой папкой.
 * Положить файл в папку этого компьютера — работа файлового менеджера.
 */
function acceptsOsDrop(side: Side): boolean {
  const p = files.pane(side);
  return p.source?.kind === "host" && !!p.sessionId && !!p.path && !p.connecting && !p.loading;
}

/**
 * В какую серверную панель попал курсор. Координаты ОС — в физических
 * пикселях. Скрытая страница (открыт терминал) имеет пустой прямоугольник и
 * не принимает ничего: там бросок разбирает панель файлов терминала. Под
 * открытым окном (просмотр, свойства, подтверждение) панель тоже не адресат.
 */
function osDropTarget(x: number, y: number): Side | null {
  if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return null;
  const dpr = window.devicePixelRatio || 1;
  const cx = x / dpr;
  const cy = y / dpr;
  const zones: [Side, HTMLElement | null][] = [
    ["left", leftPane.value?.getListElement() ?? null],
    ["right", rightPane.value?.getListElement() ?? null],
  ];
  for (const [side, zone] of zones) {
    if (!zone || !acceptsOsDrop(side)) continue;
    const r = zone.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) continue;
    if (cx >= r.left && cx <= r.right && cy >= r.top && cy <= r.bottom) return side;
  }
  return null;
}

/** Загрузить брошенное в открытую папку панели — через общую полосу передач. */
async function uploadDropped(side: Side, paths: string[]) {
  const p = files.pane(side);
  const sessionId = p.sessionId;
  const targetDir = p.path;
  if (!sessionId) return;
  // Файл это или папка, смотрит ядро: система отдаёт только пути.
  const items = paths.map((path) => ({
    path,
    name: path.split(/[\\/]/).filter(Boolean).pop() ?? path,
    kind: "file",
  }));
  p.opError = null;
  const plan = await planTransfers(
    items,
    p.entries.map((e) => e.name),
    useConflictsStore().ask,
  );
  for (const { item, onConflict } of plan) {
    // Одна неудача не должна отменять остальные записи пачки.
    try {
      await transfers.startTree(
        { kind: "local" },
        item.path,
        false,
        { kind: "remote", sessionId },
        targetDir,
        onConflict,
      );
    } catch (e) {
      p.opError = errorText(e);
    }
  }
}

onMounted(async () => {
  // Без этого API теряется только бросок из системы, остальной экран работает.
  let webview;
  try {
    webview = getCurrentWebview();
  } catch {
    return;
  }
  const unlisten = await webview.onDragDropEvent((event) => {
    const payload = event.payload;
    // Своё перетаскивание наружу: отпущенное над панелью не заливаем обратно.
    if (payload.type === "leave" || ownDragOut.value) {
      osDropSide.value = null;
      return;
    }
    const side = osDropTarget(payload.position.x, payload.position.y);
    if (payload.type !== "drop") {
      osDropSide.value = side;
      return;
    }
    osDropSide.value = null;
    if (side && payload.paths.length > 0) void uploadDropped(side, payload.paths);
  });
  unlistenOsDrag = unlisten;
});
onBeforeUnmount(() => {
  unlistenOsDrag?.();
  unlistenOsDrag = null;
});
</script>

<template>
  <div class="h-full flex flex-col min-h-0" :class="hostId === undefined ? 'p-6' : 'p-4'" data-testid="sftp-page">
    <PageHeader v-if="hostId === undefined" :title="t('files.title')" :description="t('files.subtitle')" />
    <div class="flex-1 min-h-0 grid grid-cols-2 gap-3">
      <FilePane ref="leftPane" side="left" :os-drop-hover="osDropSide === 'left'" />
      <FilePane ref="rightPane" side="right" :os-drop-hover="osDropSide === 'right'" />
    </div>
  </div>
</template>
