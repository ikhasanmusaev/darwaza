import { invoke } from "@tauri-apps/api/core";

/** Закладка папки в панели SFTP (#135). Только на этом устройстве. */
export interface FileBookmark {
  id: number;
  /** `null` — закладка этого компьютера (локальная панель). */
  hostId: number | null;
  /** Абсолютный путь, как его показывает панель. */
  path: string;
  label: string | null;
  createdAt: string;
}

export const fileBookmarksApi = {
  list: (hostId: number | null) => invoke<FileBookmark[]>("file_bookmarks_list", { hostId }),
  /** Тот же путь у того же хоста — не ошибка, вернётся прежняя запись. */
  add: (hostId: number | null, path: string, label?: string | null) =>
    invoke<FileBookmark>("file_bookmarks_add", { hostId, path, label: label ?? null }),
  remove: (id: number) => invoke<void>("file_bookmarks_remove", { id }),
  rename: (id: number, label: string | null) =>
    invoke<FileBookmark>("file_bookmarks_rename", { id, label }),
};
