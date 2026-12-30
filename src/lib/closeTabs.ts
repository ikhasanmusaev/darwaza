import { shallowRef } from "vue";
import { useFilesStore } from "../stores/files";
import { useRecordingsStore } from "../stores/recordings";
import { useTransfersStore } from "../stores/transfers";

/** Вопрос о закрытии вкладок, на которых что-то идёт. */
export interface CloseAsk {
  id: number;
  sessionIds: string[];
  close: () => Promise<unknown>;
}

/** Рисует его `CloseTabsDialog` — один на всё окно. */
export const closeAsk = shallowRef<CloseAsk | null>(null);
let counter = 0;

/** Соединения вкладок: сам терминал и root-доступ панелей файлов, открытый поверх него. */
function connectionsOf(sessionIds: string[]): string[] {
  const files = useFilesStore();
  const root = [files.left, files.right].flatMap((pane) =>
    pane.root && pane.sessionId && pane.rootParent && sessionIds.includes(pane.rootParent) ? [pane.sessionId] : [],
  );
  return [...sessionIds, ...root];
}

/**
 * Что прервётся вместе с вкладками. Выполняется ли в терминале команда,
 * надёжно узнать нельзя, поэтому её здесь нет и окно о ней не говорит.
 */
export function tabLosses(sessionIds: string[]): { transfers: number; recordings: number } {
  const recordings = useRecordingsStore();
  return {
    transfers: useTransfersStore().busyOn(connectionsOf(sessionIds)),
    recordings: sessionIds.filter((id) => recordings.isRecording(id)).length,
  };
}

/** Закрыть вкладки по действию человека: сразу или после вопроса, если на них что-то идёт. */
export async function closeTabs(sessionIds: string[], close: () => Promise<unknown>): Promise<void> {
  const { transfers, recordings } = tabLosses(sessionIds);
  if (transfers === 0 && recordings === 0) {
    await close();
    return;
  }
  closeAsk.value = { id: ++counter, sessionIds, close };
}
