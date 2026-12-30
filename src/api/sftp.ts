import { invoke } from "@tauri-apps/api/core";
import type { RemoveReport, TreeStat } from "./transfers";

export type SftpEntryKind = "dir" | "file" | "symlink" | "other";

/** Свойства записи для окна «Свойства» (#131): и сервер, и компьютер. */
export interface FileProps {
  path: string;
  name: string;
  kind: SftpEntryKind;
  size: number;
  modified: number | null;
  accessed: number | null;
  /** Права 0..0o7777 без битов типа файла; null — прав нет (Windows). */
  mode: number | null;
  /** Права как `rwxr-xr-x` (`rwsr-xr-x` с особыми битами). */
  symbolic: string | null;
  /** Имя владельца, если сервер его прислал, иначе число. */
  owner: string | null;
  group: string | null;
  /** Куда указывает ссылка. */
  linkTarget: string | null;
}

export type PreviewKind = "text" | "image" | "binary" | "tooLarge";

/** Предпросмотр файла без скачивания (#263). */
export interface Preview {
  kind: PreviewKind;
  /** Полный размер файла. */
  size: number;
  /** Тип картинки для `image` и `tooLarge`. */
  mime: string | null;
  /** Начало файла для `text`. Показывать только как текст, не как HTML. */
  text: string | null;
  /** Показано не всё. */
  truncated: boolean;
  /** Картинка целиком в base64 для `image`: `data:${mime};base64,${dataBase64}`. */
  dataBase64: string | null;
}

export interface SftpEntry {
  name: string;
  /** Полный абсолютный путь на сервере. */
  path: string;
  kind: SftpEntryKind;
  size: number;
  /** Unix-секунды; null если сервер не прислал атрибут. */
  modified: number | null;
  /** Unix-режим (например 0o644); null если атрибута нет. */
  permissions: number | null;
  /** Имя владельца, если известно, иначе номер; null — система не отдала. */
  owner?: string | null;
  group?: string | null;
}

/** Список папки и число записей, скрытых из-за недопустимых имён. */
export interface SftpListing {
  entries: SftpEntry[];
  hidden: number;
}

export const sftpApi = {
  /**
   * Соединение только для файлов (экран SFTP): вход и проверка ключа хоста те
   * же, что у терминала, но без оболочки и без вкладки. Возвращает id сразу;
   * готовность приходит событием `session:status`. `byUser` — подключается
   * человек, а не автоматическое переподключение.
   */
  connect: (hostId: number, byUser: boolean) =>
    invoke<{ sessionId: string }>("sftp_connect", { hostId, byUser }),

  /** Закрыть такое соединение целиком (не только SFTP-подсистему). */
  disconnect: (sessionId: string) => invoke<void>("ssh_disconnect", { sessionId }),

  /** Домашняя директория пользователя на сервере — точка входа браузера файлов. */
  home: (sessionId: string) => invoke<string>("sftp_home", { sessionId }),

  /** Список файлов: директории первыми, дальше по имени (сортирует backend). */
  list: (sessionId: string, path: string) =>
    invoke<SftpEntry[]>("sftp_list", { sessionId, path }),

  /** То же, но с числом скрытых записей (сервер прислал недопустимое имя). */
  listCounted: (sessionId: string, path: string) =>
    invoke<SftpListing>("sftp_list_counted", { sessionId, path }),

  /** Путь на уровень выше. Разбор путей живёт в backend, чтобы не дублировать. */
  parent: (path: string) => invoke<string>("sftp_parent", { path }),

  mkdir: (sessionId: string, path: string) =>
    invoke<void>("sftp_mkdir", { sessionId, path }),

  /** Файл или пустая директория. Папку с содержимым — `removeTree`. */
  remove: (sessionId: string, path: string, isDir: boolean) =>
    invoke<void>("sftp_remove", { sessionId, path, isDir }),

  /** Сколько файлов, папок и байт внутри — для подтверждения. */
  treeStat: (sessionId: string, path: string) =>
    invoke<TreeStat>("sftp_tree_stat", { sessionId, path }),

  /** Удалить папку со всем содержимым. Остановить — `transfersApi.cancel(opId)`. */
  removeTree: (sessionId: string, path: string, opId: string) =>
    invoke<RemoveReport>("sftp_remove_tree", { sessionId, path, opId }),

  rename: (sessionId: string, from: string, to: string) =>
    invoke<void>("sftp_rename", { sessionId, from, to }),

  /** Предпросмотр: начало текста, картинка или «двоичный» (#263). */
  preview: (sessionId: string, path: string) => invoke<Preview>("sftp_preview", { sessionId, path }),

  /** Свойства файла на сервере (#131). */
  stat: (sessionId: string, path: string) =>
    invoke<FileProps>("sftp_stat", { sessionId, path }),

  /** Сменить права (`mode` 0..0o7777). Только права: владелец и даты не меняются. */
  chmod: (sessionId: string, path: string, mode: number) =>
    invoke<void>("sftp_chmod", { sessionId, path, mode }),

  /** Положить картинку (PNG в base64) на сервер; возвращает путь к файлу. */
  putClipboardImage: (sessionId: string, data: string) =>
    invoke<string>("sftp_put_clipboard_image", { sessionId, data }),

  /** Закрыть SFTP-подсистему, не трогая терминал этой же сессии. */
  close: (sessionId: string) => invoke<void>("sftp_close", { sessionId }),

  /**
   * Файлы сервера от имени root через `sudo` (#262). Возвращает идентификатор,
   * который дальше подставляется вместо идентификатора сессии во все остальные
   * команды SFTP. `password` — пароль sudo, если на сервере нет NOPASSWD.
   */
  rootOpen: (sessionId: string, password?: string) =>
    invoke<string>("sftp_root_open", { sessionId, password: password ?? null }),
};
