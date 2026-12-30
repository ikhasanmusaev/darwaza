import { computed } from "vue";
import type { Router } from "vue-router";
import type { LucideIcon } from "lucide-vue-next";
import {
  Server,
  Key,
  Plus,
  Settings,
  FolderKanban,
  Fingerprint,
  Globe,
  X,
  RotateCw,
  Keyboard,
  Terminal,
  Compass,
  SlidersHorizontal,
} from "lucide-vue-next";
import { useHostsStore } from "../stores/hosts";
import { useIdentitiesStore } from "../stores/identities";
import { useSessionsStore } from "../stores/sessions";
import { useRecordingsStore } from "../stores/recordings";
import { useSnippetsStore } from "../stores/snippets";
import { useCommandPaletteStore } from "../stores/command-palette";
import { i18n, setLocale } from "../i18n";
import { closeTabs } from "./closeTabs";
import { shortcutsHelpOpen } from "./shortcutsHelp";
import { FEATURES } from "./discover";
import { featureWhere, goToFeature } from "./discoverGo";

export interface CommandItem {
  id: string;
  label: string;
  hint?: string;
  icon: LucideIcon;
  /** У хоста вместо значка — его аватар. */
  host?: { name: string; avatar: string | null; osId: string | null };
  /** Слова, по которым пункт находится, хотя на экране их нет. */
  words?: string;
  section: "hosts" | "identities" | "snippets" | "actions" | "features";
  run: () => void | Promise<void>;
}

export function useCommandItems(router: Router): CommandItem[] {
  const hostsStore = useHostsStore();
  const identitiesStore = useIdentitiesStore();
  const sessionsStore = useSessionsStore();
  const snippetsStore = useSnippetsStore();
  const paletteStore = useCommandPaletteStore();

  const hostCommands = computed<CommandItem[]>(() =>
    hostsStore.hosts.map((h) => ({
      id: `host:${h.id}`,
      label: h.name,
      hint: `${h.username}@${h.hostname}:${h.port}`,
      icon: Server,
      host: { name: h.name, avatar: h.avatar, osId: h.osId },
      section: "hosts" as const,
      run: () => {
        paletteStore.close();
        sessionsStore.open(h.id, h.name);
      },
    })),
  );

  const identityCommands = computed<CommandItem[]>(() =>
    identitiesStore.identities.map((i) => ({
      id: `identity:${i.id}`,
      label: i.label,
      hint: i.kind,
      icon: Key,
      section: "identities" as const,
      run: () => {
        paletteStore.close();
        // Keychain переехал на top-level /identities (#081); старый путь
        // остаётся только как redirect для сохранённых ссылок.
        router.push(`/identities/${i.id}/edit`);
      },
    })),
  );

  // Сниппеты в палитре имеют смысл только при живой сессии — иначе команда
  // выберется, но отправлять её будет некуда.
  const snippetCommands = computed<CommandItem[]>(() =>
    sessionsStore.activeSession?.status === "CONNECTED"
      ? snippetsStore.snippets.map((s) => ({
          id: `snippet:${s.id}`,
          label: s.name,
          hint: s.command,
          icon: Terminal,
          section: "snippets" as const,
          run: () => {
            paletteStore.close();
            snippetsStore.runOnActiveSession(s).catch(() => undefined);
          },
        }))
      : [],
  );

  // Возможности и настройки: находятся обычными словами («тема», «запись»,
  // «файрвол»), выбор открывает экран и подсвечивает место.
  const t = i18n.global.t;
  const featureCommands: CommandItem[] = FEATURES.map((feature) => ({
    id: `feature:${feature.id}`,
    label: t(`discover.items.${feature.id}.title`),
    hint: featureWhere(t, feature),
    words: t(`discover.items.${feature.id}.words`),
    icon: feature.kind === "setting" ? SlidersHorizontal : Compass,
    section: "features" as const,
    run: () => {
      paletteStore.close();
      goToFeature(router, feature);
    },
  }));

  const staticCommands: CommandItem[] = [
    {
      id: "action:new-host",
      label: "New host",
      hint: "Ctrl+K → new",
      icon: Plus,
      section: "actions",
      run: () => {
        paletteStore.close();
        router.push("/hosts/new");
      },
    },
    {
      id: "action:settings",
      label: "Open Settings",
      hint: "Ctrl+K → settings",
      icon: Settings,
      section: "actions",
      run: () => {
        paletteStore.close();
        router.push("/settings");
      },
    },
    {
      id: "action:groups",
      label: "Manage groups",
      icon: FolderKanban,
      section: "actions",
      run: () => {
        paletteStore.close();
        // GroupManageModal lives in HostsListPage; navigating there is the best we can do
        router.push("/hosts");
      },
    },
    {
      id: "action:known-hosts",
      label: "Manage known hosts",
      icon: Fingerprint,
      section: "actions",
      run: () => {
        paletteStore.close();
        router.push("/known-hosts");
      },
    },
    {
      id: "action:lang-uz",
      label: "Switch language: Uzbek",
      icon: Globe,
      section: "actions",
      run: () => {
        setLocale("uz");
        paletteStore.close();
      },
    },
    {
      id: "action:lang-ru",
      label: "Switch language: Russian",
      icon: Globe,
      section: "actions",
      run: () => {
        setLocale("ru");
        paletteStore.close();
      },
    },
    {
      id: "action:lang-en",
      label: "Switch language: English",
      icon: Globe,
      section: "actions",
      run: () => {
        setLocale("en");
        paletteStore.close();
      },
    },
    {
      id: "action:close-tab",
      label: "Close active tab",
      icon: X,
      section: "actions",
      run: () => {
        const id = sessionsStore.activeSessionId;
        // Сначала палитра: вопрос о вкладке не должен встать под ней.
        paletteStore.close();
        if (id) void closeTabs([id], () => sessionsStore.close(id));
      },
    },
    {
      id: "action:reconnect",
      label: "Reconnect active session",
      icon: RotateCw,
      section: "actions",
      run: () => {
        const session = sessionsStore.activeSession;
        paletteStore.close();
        if (!session) return;
        const old = session.sessionId;
        // Открытая вкладка сразу становится активной, поэтому старую закрываем
        // по её номеру. Не подключились — она остаётся как была.
        const reconnect = async () => {
          const fresh = await sessionsStore.open(session.hostId, session.hostLabel);
          if (session.title) sessionsStore.rename(fresh, session.title);
          await sessionsStore.close(old);
          void useRecordingsStore().resumeAfterReconnect(old, fresh);
        };
        closeTabs([old], reconnect).catch((e: unknown) =>
          console.error("[palette] переподключиться не удалось:", e),
        );
      },
    },
    {
      id: "action:shortcuts",
      label: "Show keyboard shortcuts",
      icon: Keyboard,
      section: "actions",
      run: () => {
        paletteStore.close();
        shortcutsHelpOpen.value = true;
      },
    },
  ];

  // Flatten all commands into a single array
  // Note: this is not reactive by itself; CommandPalette.vue will re-compute on input
  return [
    ...hostCommands.value,
    ...identityCommands.value,
    ...snippetCommands.value,
    ...staticCommands,
    ...featureCommands,
  ];
}

export function fuzzyFilter(items: CommandItem[], query: string): CommandItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return items;
  const terms = q.split(/\s+/);
  return items.filter((item) => {
    const text = `${item.label} ${item.hint ?? ""} ${item.words ?? ""}`.toLowerCase();
    return terms.every((t) => text.includes(t));
  });
}
