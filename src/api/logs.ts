import { invoke } from "@tauri-apps/api/core";

export interface AgentLogEntry {
  id: number;
  at: string;
  host: string | null;
  action: string;
  detail: string | null;
  outcome: string;
  exitCode: number | null;
  note: string | null;
}

export const logsApi = {
  dir: () => invoke<string>("logs_dir"),
  openDir: () => invoke<void>("logs_open_dir"),
  /** `afterId` — только записи новее; `action` — только этого вида (например, `trusted`). */
  agentLog: (limit?: number, filter?: { afterId?: number; action?: string }) =>
    invoke<AgentLogEntry[]>("agent_log_list", {
      limit,
      afterId: filter?.afterId,
      action: filter?.action,
    }),
  /** Непросмотренные записи «без вопроса» от отметки вперёд, старые первыми. */
  unattendedList: (limit?: number) =>
    invoke<AgentLogEntry[]>("agent_unattended_list", { limit }),
};
