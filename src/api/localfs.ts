import { invoke } from "@tauri-apps/api/core";
import type { FileProps, Preview } from "./sftp";
import type { RemoveReport, TreeStat } from "./transfers";

export type LocalEntryKind = "dir" | "file" | "symlink" | "other";

export interface LocalEntry {
  name: string;
  path: string;
  kind: LocalEntryKind;
  size: number;
  /** Unix-секунды; null если ФС не отдала время модификации. */
  modified: number | null;
  /** Unix-режим, как у записей сервера; на Windows null. */
  permissions?: number | null;
  /** Имя владельца, если известно, иначе номер; null — система не отдала. */
  owner?: string | null;
  group?: string | null;
}

/**
 * Локальная файловая система — левая колонка файлового браузера.
 *
 * Наружу отдаётся только листинг: содержимое файлов в UI не попадает,
 * чтением при выгрузке занимается backend (`sftp_upload`).
 */
export const localFsApi = {
  home: () => invoke<string>("local_home"),
  parent: (path: string) => invoke<string>("local_parent", { path }),
  list: (path: string) => invoke<LocalEntry[]>("local_list", { path }),
  /** Создать папку `name` внутри `dir`; возвращает путь новой папки. */
  mkdir: (dir: string, name: string) => invoke<string>("local_mkdir", { dir, name }),
  /** Переименовать запись в её же папке; существующую не затирает. */
  rename: (path: string, newName: string) =>
    invoke<string>("local_rename", { path, newName }),

  /** Предпросмотр файла на компьютере (#263). */
  preview: (path: string) => invoke<Preview>("local_preview", { path }),

  /** Свойства записи на компьютере (#131). Права и владелец — только на unix. */
  stat: (path: string) => invoke<FileProps>("local_stat", { path }),

  /** Сменить права (только unix; на Windows ошибка). */
  chmod: (path: string, mode: number) => invoke<void>("local_chmod", { path, mode }),
  /** Файл или пустая папка. Папку с содержимым — `removeTree`. */
  remove: (path: string, isDir: boolean) => invoke<void>("local_remove", { path, isDir }),
  /** Сколько файлов, папок и байт внутри; ссылка на папку не раскрывается. */
  treeStat: (path: string) => invoke<TreeStat>("local_tree_stat", { path }),
  /** Удалить папку со всем содержимым. Остановить — `transfersApi.cancel(opId)`. */
  removeTree: (path: string, opId: string) =>
    invoke<RemoveReport>("local_remove_tree", { path, opId }),
};
