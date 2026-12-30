import type { Host, Reachability } from "../api/hosts";
import { parseTimestamp } from "./relativeTime";

export type HostSortKey = "name" | "group" | "identity" | "status" | "last";

export interface HostSortState {
  key: HostSortKey;
  descending: boolean;
}

/** Свежие подключения сверху: чаще всего нужен сервер, на котором были только что. */
export const DEFAULT_HOST_SORT: HostSortState = { key: "last", descending: true };

const KEYS: HostSortKey[] = ["name", "group", "identity", "status", "last"];
const STORAGE_KEY = "hosts.sort";

/** Повторное нажатие меняет направление; новый столбец начинает с естественного. */
export function toggleHostSort(state: HostSortState, key: HostSortKey): HostSortState {
  if (state.key === key) return { key, descending: !state.descending };
  return { key, descending: key === "last" };
}

/** Что список знает о хосте сверх самой записи. */
export interface HostSortLookup {
  group: (host: Host) => string | null;
  identity: (host: Host) => string | null;
  status: (host: Host) => HostRowStatus;
}

/**
 * Что показывает столбец «Статус». `connected` — к хосту открыто подключение в
 * этом окне: известно без единого запроса в сеть. `off` — проверка доступности
 * выключена и подключения нет: сказать нечего.
 */
export type HostRowStatus = Reachability | "connected" | "off";

const STATUS_ORDER: HostRowStatus[] = ["connected", "reachable", "unreachable", "unknown", "off"];

function byName(a: Host, b: Host): number {
  return a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }) || a.id - b.id;
}

/**
 * Пустое значение (нет группы, нет ключа, не подключались) всегда внизу и по
 * имени, в какую бы сторону ни шла сортировка: «никогда» — не самая старая дата.
 */
function withEmptyLast<T>(a: T | null, b: T | null, compare: (x: T, y: T) => number, direction: number): number | null {
  if (a === null && b === null) return null;
  if (a === null) return 1;
  if (b === null) return -1;
  return compare(a, b) * direction;
}

export function sortHosts(hosts: Host[], state: HostSortState, look: HostSortLookup): Host[] {
  const direction = state.descending ? -1 : 1;
  const text = (x: string, y: string) => x.localeCompare(y, undefined, { numeric: true, sensitivity: "base" });
  return [...hosts].sort((a, b) => {
    let compared: number | null;
    if (state.key === "name") {
      compared = byName(a, b) * direction;
    } else if (state.key === "group") {
      compared = withEmptyLast(look.group(a), look.group(b), text, direction);
    } else if (state.key === "identity") {
      compared = withEmptyLast(look.identity(a), look.identity(b), text, direction);
    } else if (state.key === "status") {
      compared = (STATUS_ORDER.indexOf(look.status(a)) - STATUS_ORDER.indexOf(look.status(b))) * direction;
    } else {
      compared = withEmptyLast(
        parseTimestamp(a.lastConnectedAt),
        parseTimestamp(b.lastConnectedAt),
        (x, y) => x - y,
        direction,
      );
    }
    return compared || byName(a, b);
  });
}

/** Выбор человека живёт в этом окне: настройка вида, а не данных. */
export function loadHostSort(): HostSortState {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_HOST_SORT;
    const saved = JSON.parse(raw) as Partial<HostSortState> | null;
    if (saved && KEYS.includes(saved.key as HostSortKey) && typeof saved.descending === "boolean") {
      return { key: saved.key as HostSortKey, descending: saved.descending };
    }
  } catch {
    // Хранилище недоступно или запись испорчена — порядок по умолчанию.
  }
  return DEFAULT_HOST_SORT;
}

export function saveHostSort(state: HostSortState): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
  } catch {
    // Не сохранилось — сортировка всё равно действует до закрытия окна.
  }
}
