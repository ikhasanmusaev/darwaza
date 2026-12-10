import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** Состояние правки файла сервера в своём редакторе (#132). */
/**
 * `error` — отправить не вышло, слежение продолжается; `declined` — человек
 * отказался отправлять, `stopped` — отправлять некуда: в обоих слежение
 * остановлено, копия лежит до `stop`.
 */
export type EditState =
  | "watching"
  | "uploading"
  | "saved"
  | "conflict"
  | "error"
  | "declined"
  | "stopped";

export interface EditInfo {
  id: string;
  sessionId: string;
  remotePath: string;
  /** Временная копия на этом компьютере. */
  localPath: string;
  state: EditState;
  /** Причина состояния: ключ локали `errors.*` (`conflict`, `error`, `stopped`). */
  code: string | null;
}

export const EDIT_EVENT = "files:edit";

export const fileEditApi = {
  /** Скачать файл во временную копию и открыть в программе по умолчанию. */
  open: (sessionId: string, remotePath: string) =>
    invoke<EditInfo>("sftp_edit_open", { sessionId, remotePath }),
  /** Ответ на конфликт: `true` — записать поверх файла на сервере, `false` — не отправлять. */
  resolve: (id: string, overwrite: boolean) =>
    invoke<boolean>("sftp_edit_resolve", { id, overwrite }),
  /** Закончить правку: слежение останавливается, копия удаляется. */
  stop: (id: string) => invoke<boolean>("sftp_edit_stop", { id }),
  list: () => invoke<EditInfo[]>("sftp_edit_list"),
  onChange: (handler: (info: EditInfo) => void): Promise<UnlistenFn> =>
    listen<EditInfo>(EDIT_EVENT, (e) => handler(e.payload)),
};
