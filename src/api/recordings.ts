import { invoke } from "@tauri-apps/api/core";

export interface RecordingFile {
  name: string;
  path: string;
  size: number;
  /** Unix-секунды. */
  modified: number | null;
  /** «имя хоста (адрес)» из заголовка записи (#230). */
  title: string | null;
  /** Когда запись началась, Unix-секунды. */
  startedAt: number | null;
  /** Секунды; у идущей записи — с начала до сейчас. */
  durationSeconds: number | null;
  /** Пишется сейчас: показывать «стоп», не «проиграть»; удалить нельзя. */
  active: boolean;
}

/** Идущая запись сессии. */
export interface ActiveRecording {
  sessionId: string;
  path: string;
  name: string;
}

/** Событие `recording://changed`: запись началась или кончилась. */
export interface RecordingChangedPayload {
  sessionId: string;
  /** Идёт ли запись после события. */
  active: boolean;
  path: string | null;
  name: string | null;
  /**
   * `auto` — начало ядро; `manual` — кнопка; `session_closed` — сессия кончилась;
   * `limit` — файл достиг предела 256 МиБ; `failed` — запись не началась или
   * оборвалась (ошибка диска): показать человеку.
   */
  reason: "auto" | "manual" | "session_closed" | "limit" | "failed";
}

/** Кусок записи для проигрывателя (#230). */
export interface RecordingChunk {
  /**
   * Целые строки файла как есть: первая — заголовок asciinema, остальные —
   * события `[время, "o", текст]` в JSON. Разбирает проигрыватель.
   */
  lines: string[];
  nextOffset: number;
  /** Дочитали до конца того, что есть; у идущей записи позже будет больше. */
  eof: boolean;
}

/**
 * Запись сессии (#144).
 *
 * Формат — asciinema v2 (`.cast`), поэтому записи проигрываются стандартным
 * `asciinema play`, а не только внутри приложения. Пишется только вывод
 * сервера: ввод не записывается, чтобы в файл не попали пароли.
 */
export const recordingsApi = {
  /** Начать запись активной сессии. Возвращает путь к файлу. */
  start: (sessionId: string) =>
    invoke<string>("session_recording_start", { sessionId }),
  /** Остановить запись. Возвращает путь к закрытому файлу. */
  stop: (sessionId: string) =>
    invoke<string>("session_recording_stop", { sessionId }),

  list: () => invoke<RecordingFile[]>("recordings_list"),
  /** По имени файла из списка (`RecordingFile.name`), не по пути. */
  remove: (name: string) => invoke<void>("recordings_remove", { name }),
  /**
   * Читать по ИМЕНИ файла из списка (`RecordingFile.name`), а не по пути.
   * С `offset = 0`, дальше — `nextOffset`, пока не `eof`. Кусок до 512 КиБ.
   */
  read: (name: string, offset: number, maxBytes?: number) =>
    invoke<RecordingChunk>("recording_read", { name, offset, maxBytes }),
  /** Байт во всей папке записей, включая недописанные `.part`. */
  totalSize: () => invoke<number>("recordings_total_size"),
  /** Какие сессии пишутся сейчас (в том числе автозаписью). */
  active: () => invoke<ActiveRecording[]>("recordings_active"),
  dir: () => invoke<string>("recordings_dir"),
};
