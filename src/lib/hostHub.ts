import {
  Activity,
  Bot,
  ClipboardCheck,
  Clock,
  FolderOpen,
  LayoutDashboard,
  ListOrdered,
  Network,
  Search,
  ShieldAlert,
  ShieldPlus,
  Workflow,
} from "lucide-vue-next";

/**
 * Вкладки страницы сервера. `id` — последний кусок адреса
 * `/hosts/<номер>/<id>`: у экранов, которые были отдельными (графики, защита,
 * аудит, CI, очередь агента), адрес остался прежним.
 */
export const HOST_TABS = [
  { id: "manage", icon: LayoutDashboard },
  { id: "history", icon: Clock },
  { id: "files", icon: FolderOpen },
  { id: "metrics", icon: Activity },
  { id: "protect", icon: ShieldPlus },
  { id: "audit", icon: ClipboardCheck },
  { id: "attacks", icon: ShieldAlert },
  { id: "traces", icon: Search },
  { id: "ci", icon: Workflow },
  { id: "agent-queue", icon: ListOrdered },
  { id: "forwards", icon: Network },
  { id: "agent", icon: Bot },
] as const;

export type HostTabId = (typeof HOST_TABS)[number]["id"];

export function hostTabPath(hostId: number, tab: HostTabId): string {
  return `/hosts/${hostId}/${tab}`;
}
