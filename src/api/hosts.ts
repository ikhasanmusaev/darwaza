import { invoke } from "@tauri-apps/api/core";
import type { BlockedCode } from "../stores/agent_plans";

export interface Host {
  id: number;
  groupId: number | null;
  name: string;
  hostname: string;
  port: number;
  username: string;
  identityId: number | null;
  authMethod: "password" | "publickey" | "agent";
  color: string | null;
  icon: string | null;
  jumpHostId: number | null;
  /** Пробрасывать ли ssh-agent на удалённый хост (#150a). */
  forwardAgent: boolean;
  /** Разрешён ли доступ агента к этому хосту (#201). */
  agentAccess: boolean;
  /** Читающие команды с sudo, разрешённые агенту (#214). По одной в строке. */
  agentSudoRead: string | null;
  /** Заметки помощника о сервере (#217). Пишет агент, читает человек. */
  agentNotes: string | null;
  keepAliveInterval: number;
  description: string | null;
  /** Запись сеансов: как в общей настройке, всегда или никогда. */
  recordMode: "inherit" | "always" | "never";
  /** Последний успешный вход (терминал или файлы), ISO UTC. Только на этом устройстве. */
  lastConnectedAt: string | null;
  /**
   * ОС сервера, узнанная при подключении: ubuntu, debian, centos, rhel, rocky,
   * almalinux, fedora, alpine, arch, opensuse, amzn, freebsd, openbsd, netbsd,
   * macos, windows. Всё прочее и «не узнали» — `null`.
   */
  osId: string | null;
  /** `null` — «Авто» (знак ОС или первая буква); иначе `gen:<seed>`. Только на этом устройстве. */
  avatar: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface HostInput {
  groupId?: number | null;
  name: string;
  hostname: string;
  port: number;
  username: string;
  identityId?: number | null;
  authMethod: "password" | "publickey" | "agent";
  color?: string | null;
  icon?: string | null;
  jumpHostId?: number | null;
  forwardAgent?: boolean | null;
  /** Разрешён ли доступ агента к этому хосту (#201). */
  agentAccess?: boolean | null;
  agentSudoRead?: string | null;
  agentNotes?: string | null;
  keepAliveInterval?: number;
  description?: string | null;
  /** Не пришло — прежнее остаётся. */
  recordMode?: "inherit" | "always" | "never";
  /** `gen:<seed>` (seed — `[a-z0-9]{6,12}`); пустая строка — вернуть «Авто»; не пришло — прежнее. */
  avatar?: string | null;
  password?: string | null;
}

/** Событие `host://meta`: у хоста изменились сведения, которые не вводит человек. */
export interface HostMetaPayload {
  hostId: number;
  lastConnectedAt: string | null;
  osId: string | null;
}

/**
 * Доступность хоста (#228). `unknown` — НЕ «не в сети»: не проверяли (проба
 * выключена, хост за промежуточным, адрес не разобрать). Рисовать отдельно.
 */
export type Reachability = "reachable" | "unreachable" | "unknown";

export interface HostReachability {
  hostId: number;
  state: Reachability;
}

/** Строка списка `sudo`, которую приложение не выполнит, даже если её сохранить. */
export interface SudoLineProblem {
  /** Номер строки в присланном массиве, с нуля. */
  index: number;
  blockedCode: BlockedCode;
  blockedArg?: string;
  /** По-русски — запасной текст для кода, которого экран не знает. */
  blockedReason: string;
}

export const hostsApi = {
  /**
   * Какие строки списка `sudo` агенту не выполнить: проверяет та же функция,
   * что отказывает при запуске. К серверу не обращается, ничего не сохраняет.
   * Пустой ответ — предупреждать не о чем.
   */
  checkSudoList: (lines: string[]) =>
    invoke<SudoLineProblem[]>("agent_sudo_list_check", { lines }),

  /**
   * Проверить доступность хостов, которые сейчас на виду. Проба включается
   * настройкой `hosts.probe = "1"` и по умолчанию выключена: пока она
   * выключена, Rust не делает ни одного сетевого вызова и отвечает `unknown`.
   */
  probe: (hostIds: number[]) =>
    invoke<HostReachability[]>("hosts_probe", { hostIds }),

  list: () => invoke<Host[]>("hosts_list"),
  get: (id: number) => invoke<Host>("hosts_get", { id }),
  create: (data: HostInput) => invoke<Host>("hosts_create", { data }),
  update: (id: number, data: HostInput) =>
    invoke<Host>("hosts_update", { id, data }),
  remove: (id: number) => invoke<void>("hosts_remove", { id }),
};
