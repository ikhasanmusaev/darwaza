/**
 * Находимость: один каталог кормит «Что нового», страницу «Возможности»,
 * точки «новое» и поиск по словам в Ctrl+K. Тексты — в локалях
 * (`discover.items.<id>`), здесь только то, что не переводится.
 */
import { ref } from "vue";
import type { RouteLocationRaw } from "vue-router";
import type { HostTabId } from "./hostHub";
import { WHATS_NEW_SHOWN_KEY, WHATS_NEW_VERSION } from "./whatsNewVersion";

export { WHATS_NEW_VERSION };

export interface Feature {
  id: string;
  /**
   * `feature` — возможность: есть на странице «Возможности» и в «Что нового».
   * `setting` — настройка: только в поиске Ctrl+K.
   */
  kind: "feature" | "setting";
  /** Версия, в которой появилось: для «Что нового» и точек «новое». */
  since: string;
  /** Куда ведёт «Перейти» / «Показать». */
  to: RouteLocationRaw;
  /** `data-testid` элемента, который подсветить после перехода. */
  spot?: string;
  /** Вкладка страницы сервера: возможность относится к одному серверу. */
  hostTab?: HostTabId;
  /** Раздел настроек, где это лежит: из него собирается «где найти». */
  section?: string;
}

const settings = (section: string): RouteLocationRaw => ({ path: "/settings", query: { section } });

export const FEATURES: Feature[] = [
  // Порядок новинок — порядок окна «Что нового»: сначала страница сервера и
  // безопасность на ней, затем удобство. На экран без прокрутки входит восемь.
  { id: "hostManage", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage" },
  { id: "attacks", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage", hostTab: "attacks" },
  { id: "traces", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage", hostTab: "traces" },
  { id: "protect", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage", hostTab: "protect" },
  { id: "audit", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage", hostTab: "audit" },
  { id: "metrics", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage", hostTab: "metrics" },
  { id: "ci", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage", hostTab: "ci" },
  { id: "agentQueue", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-manage", hostTab: "agent-queue" },
  { id: "recordings", kind: "feature", since: "0.3.0", to: settings("ssh"), spot: "record-all" },
  { id: "filesSearch", kind: "feature", since: "0.3.0", to: "/sftp", spot: "files-search-open-right" },
  { id: "avatars", kind: "feature", since: "0.3.0", to: "/hosts", spot: "host-avatar" },
  { id: "hostsSort", kind: "feature", since: "0.3.0", to: "/hosts", spot: "hosts-sort-last" },
  { id: "keysCleanup", kind: "feature", since: "0.3.0", to: "/identities", spot: "identities-cleanup" },
  { id: "trust", kind: "feature", since: "0.2.0", to: "/hosts", spot: "host-manage", hostTab: "agent" },
  { id: "files", kind: "feature", since: "0.1.0", to: "/sftp" },
  { id: "forwards", kind: "feature", since: "0.1.0", to: "/forwards" },
  { id: "snippets", kind: "feature", since: "0.1.0", to: "/snippets" },
  { id: "sync", kind: "feature", since: "0.1.0", to: settings("account"), section: "account" },
  { id: "theme", kind: "setting", since: "0.1.0", to: settings("appearance"), spot: "settings-theme-dark", section: "appearance" },
  { id: "language", kind: "setting", since: "0.1.0", to: settings("appearance"), spot: "language-select", section: "appearance" },
  { id: "restoreTabs", kind: "setting", since: "0.1.0", to: settings("appearance"), spot: "restore-tabs", section: "appearance" },
  { id: "terminalFont", kind: "setting", since: "0.1.0", to: settings("terminal"), section: "terminal" },
  { id: "keepAlive", kind: "setting", since: "0.1.0", to: settings("ssh"), section: "ssh" },
  { id: "masterPassword", kind: "setting", since: "0.1.0", to: settings("security"), section: "security" },
  { id: "knownHosts", kind: "setting", since: "0.1.0", to: "/known-hosts" },
  { id: "updates", kind: "setting", since: "0.1.0", to: settings("about"), spot: "check-updates", section: "about" },
  { id: "notifications", kind: "setting", since: "0.2.0", to: settings("ssh"), spot: "decision-notify", section: "ssh" },
];

export const featureById = (id: string): Feature | undefined => FEATURES.find((feature) => feature.id === id);

export function isNew(feature: Feature): boolean {
  return feature.kind === "feature" && feature.since === WHATS_NEW_VERSION;
}

/** Новинки версии: список окна «Что нового». */
export const freshFeatures = (): Feature[] => FEATURES.filter(isNew);

// ── Что человек уже видел ────────────────────────────────────────────────
// Хранится на этом устройстве, в localStorage: это память окна, а не данные.

const SEEN_KEY = "discover.seen";
const SHOWN_KEY = WHATS_NEW_SHOWN_KEY;

function readSeen(): string[] {
  try {
    const raw = JSON.parse(localStorage.getItem(SEEN_KEY) ?? "[]");
    return Array.isArray(raw) ? raw.filter((item): item is string => typeof item === "string") : [];
  } catch {
    // Испорченная запись — считаем, что не видел ничего: точки просто загорятся снова.
    return [];
  }
}

const seen = ref<string[]>(readSeen());

/** Горит ли точка «новое»: возможность из этой версии, и её ещё не открывали. */
export function isUnseen(id: string): boolean {
  const feature = featureById(id);
  return feature !== undefined && isNew(feature) && !seen.value.includes(id);
}

/** Есть ли хоть одна новинка, которую ещё не открывали. */
export const anyUnseen = (): boolean => freshFeatures().some((feature) => !seen.value.includes(feature.id));

export function markSeen(id: string) {
  if (seen.value.includes(id)) return;
  seen.value = [...seen.value, id];
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen.value));
  } catch {
    // Хранилище недоступно — точка погаснет до перезапуска, не навсегда.
  }
}

/**
 * Показать ли «Что нового» само. Да — если окно этой версии ещё не
 * показывали и приложением уже пользовались (есть серверы): на чистой
 * установке новинок нет, там всё новое.
 */
export function shouldShowWhatsNew(hasHosts: boolean): boolean {
  let shown: string | null;
  try {
    shown = localStorage.getItem(SHOWN_KEY);
  } catch {
    return false;
  }
  if (shown === WHATS_NEW_VERSION) return false;
  if (!hasHosts) {
    rememberWhatsNewShown();
    return false;
  }
  return freshFeatures().length > 0;
}

export function rememberWhatsNewShown() {
  try {
    localStorage.setItem(SHOWN_KEY, WHATS_NEW_VERSION);
  } catch {
    // Не запомнилось — окно покажется ещё раз после перезапуска.
  }
}

/** Окно «Что нового» одно на приложение; открывают его запуск и «О программе». */
export const whatsNewOpen = ref(false);

// ── Подсветка места, куда привёл переход ─────────────────────────────────

/**
 * Запрос живёт до первого перехода: в адрес его не кладём — экран настроек
 * свой адрес чистит.
 */
const pendingSpot = ref<string | null>(null);

export function requestSpot(testid: string | undefined) {
  pendingSpot.value = testid ?? null;
}

/** Найти элемент, прокрутить к нему и обвести; обводка гаснет сама. */
export function applySpot() {
  const testid = pendingSpot.value;
  if (!testid) return;
  pendingSpot.value = null;
  let tries = 0;
  const timer = window.setInterval(() => {
    const el = document.querySelector<HTMLElement>(`[data-testid="${testid}"]`);
    tries += 1;
    if (!el && tries < 20) return;
    window.clearInterval(timer);
    if (!el) return;
    // Флажок слишком мал, чтобы обводка читалась: подсвечиваем его строку.
    const target = el.closest<HTMLElement>("label") ?? el;
    target.scrollIntoView({ block: "center" });
    target.classList.add("spotlight");
    target.dataset.spotlight = "true";
    window.setTimeout(() => {
      target.classList.remove("spotlight");
      delete target.dataset.spotlight;
    }, 6000);
  }, 100);
}
