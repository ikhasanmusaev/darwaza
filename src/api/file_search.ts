import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { TreeEndpoint } from "./transfers";

/**
 * Верхние границы поиска в ядре (`transfers/search.rs`). Просить больше
 * бесполезно: ядро обрежет до них, ноль значит «по умолчанию» — то есть до
 * максимума. Нужны окну для текста «упёрся в предел».
 */
export const SEARCH_LIMITS = {
  maxDepth: 12,
  maxResults: 500,
  maxScanned: 50_000,
  timeoutSecs: 30,
} as const;

export interface SearchOptions {
  caseSensitive?: boolean;
  /** Имена с точки; по умолчанию не ищутся. */
  includeHidden?: boolean;
  maxDepth?: number;
  maxResults?: number;
  maxScanned?: number;
  timeoutSecs?: number;
}

export interface SearchFound {
  /** Полный путь: на сервере с `/`, на компьютере — как у ОС. */
  path: string;
  name: string;
  kind: "file" | "dir" | "other";
  size: number;
}

/** В какой предел упёрлись: найденное при этом отдано, но поиск неполный. */
export type SearchTruncated = "results" | "scanned" | "depth" | "timeout";

/**
 * Событие `files://search`. `found` — только НОВАЯ пачка (складывайте);
 * `scanned` и `skipped` — нарастающий итог с начала поиска, не прирост.
 * Последнее событие — `done: true`, в нём может быть последняя пачка.
 */
export interface SearchEvent {
  opId: string;
  found: SearchFound[];
  scanned: number;
  /** Папок, которые не удалось прочитать (нет прав и т. п.). */
  skipped: number;
  done: boolean;
  truncated: SearchTruncated | null;
  /** Код ошибки, если не открылась сама стартовая папка. */
  error: string | null;
  /** Остановлен человеком. */
  cancelled: boolean;
}

/**
 * Поиск файлов по имени в подпапках. На сервере идёт чтением папок по SFTP, а
 * не командой `find`: на чужой машине ничего не запускается. Ссылки на папки не
 * обходятся.
 */
export const fileSearchApi = {
  /**
   * Возвращается сразу, результаты — событиями. Тот же `opId` второй раз
   * останавливает прежний поиск. `opId` — до 64 знаков, запрос — не пустой и до
   * 256 байт.
   */
  start: (
    opId: string,
    source: TreeEndpoint,
    root: string,
    query: string,
    options?: SearchOptions,
  ) => invoke<void>("files_search", { opId, source, root, query, options }),
  /** `false` — поиск уже закончился. */
  cancel: (opId: string) => invoke<boolean>("files_search_cancel", { opId }),
  onEvent: (handler: (event: SearchEvent) => void): Promise<UnlistenFn> =>
    listen<SearchEvent>("files://search", (e) => handler(e.payload)),
};
