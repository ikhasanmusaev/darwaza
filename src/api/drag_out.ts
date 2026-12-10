import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** Подготовка файлов сервера к перетаскиванию наружу (#124). */
export interface DragInfo {
  id: string;
  state: "preparing" | "ready" | "failed";
  /** Имена копий — то, что человек увидит там, куда бросит. */
  names: string[];
  transferred: number;
  total: number;
  /** Причина `failed`: ключ локали `errors.*`. */
  code: string | null;
}

export const DRAG_EVENT = "files:drag";

/** Системное перетаскивание кончилось. */
export interface DragEnd {
  id: string;
  /** `false` — отменили или получатель не принял. */
  dropped: boolean;
}

export const DRAG_END_EVENT = "files:drag-end";

export const dragOutApi = {
  prepare: (sessionId: string, paths: string[]) =>
    invoke<DragInfo>("drag_prepare", { sessionId, paths }),
  /**
   * Начать системное перетаскивание; звать, пока левая кнопка зажата.
   * Исход — только из `onEnd`: когда разрешится сам вызов, зависит от системы.
   */
  start: (id: string) => invoke<void>("drag_start", { id }),
  onEnd: (handler: (end: DragEnd) => void): Promise<UnlistenFn> =>
    listen<DragEnd>(DRAG_END_EVENT, (e) => handler(e.payload)),
  discard: (id: string) => invoke<boolean>("drag_discard", { id }),
  onChange: (handler: (info: DragInfo) => void): Promise<UnlistenFn> =>
    listen<DragInfo>(DRAG_EVENT, (e) => handler(e.payload)),
};
