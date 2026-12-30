import { invoke } from "@tauri-apps/api/core";
import type { RecordingFile } from "./recordings";

export interface ConnectionLogEntry {
  id: number;
  hostId: number;
  sessionId: string;
  startedAt: string;
  endedAt: string | null;
  status: string;
  error: string | null;
}

/** Файл записи, привязанный к строке истории. Имя — как в `recordingsApi.read(name…)`. */
export interface HistoryRecording {
  name: string;
  /** Файл удалён: строка истории остаётся, размера и длительности нет. */
  missing: boolean;
  size: number | null;
  durationSeconds: number | null;
  /** Unix-секунды из заголовка записи. */
  startedAt: number | null;
  /** Пишется прямо сейчас. */
  active: boolean;
}

/** Строка истории с её записями (их может быть несколько или ни одной). */
export interface HistoryEntry extends ConnectionLogEntry {
  recordings: HistoryRecording[];
}

export const connectionLogsApi = {
  list: (hostId?: number, limit?: number) =>
    invoke<ConnectionLogEntry[]>("connection_logs_list", { hostId, limit }),
  /**
   * Номера серверов, к которым человек чаще всего удачно подключался за `days`
   * дней (вкладка или «Файлы»), по убыванию; при равенстве раньше тот, к кому
   * подключались позже. Подключения агента, проверок и восстановленных при
   * запуске вкладок не считаются.
   */
  popular: (days: number, limit: number) => invoke<number[]>("hosts_popular", { days, limit }),
  /** История хоста вместе с файлами записей, новые сверху. */
  history: (hostId: number, limit?: number) =>
    invoke<HistoryEntry[]>("connection_history", { hostId, limit }),
  /**
   * Старые записи хоста без связи с историей (найдены по имени файла):
   * показывать в конце истории с пометкой «без истории». Удаление — по имени,
   * `recordingsApi.remove(name)`.
   */
  unlinkedRecordings: (hostId: number) =>
    invoke<RecordingFile[]>("host_unlinked_recordings", { hostId }),
};
