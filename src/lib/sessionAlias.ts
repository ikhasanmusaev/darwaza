import { shallowReactive } from "vue";

/**
 * Подмена оборвавшегося соединения новым (#134).
 *
 * Передача, ждущая в очереди или повторяемая после обрыва, помнит id
 * соединения, которого уже нет. Здесь старый id ведёт к новому, а пока
 * переподключение идёт, ожидающие дожидаются его исхода.
 */
const alias = shallowReactive(new Map<string, string>());
const pending = new Map<string, Promise<string>>();

/** Началось переподключение `oldId`; `next` — новый id или отказ. */
export function beginReconnect(oldId: string, next: Promise<string>): void {
  pending.set(oldId, next);
  next.then(
    (newId) => {
      alias.set(oldId, newId);
      pending.delete(oldId);
    },
    () => {
      pending.delete(oldId);
    },
  );
}

/** Идёт ли переподключение этого соединения. */
export function isReconnecting(id: string): boolean {
  return pending.has(id);
}

/**
 * Живое соединение вместо `id`: дожидается переподключения, если оно идёт, и
 * идёт по цепочке подмен. Не вышло — бросает ошибку переподключения.
 */
export async function liveSession(id: string): Promise<string> {
  let current = id;
  for (let hops = 0; hops < 16; hops += 1) {
    const waiting = pending.get(current);
    if (waiting) {
      current = await waiting;
      continue;
    }
    const next = alias.get(current);
    if (!next) return current;
    current = next;
  }
  return current;
}

/** Последнее известное соединение вместо `id`, без ожидания переподключения. */
export function currentSession(id: string): string {
  let current = id;
  for (let hops = 0; hops < 16; hops += 1) {
    const next = alias.get(current);
    if (!next) return current;
    current = next;
  }
  return current;
}

/** Забыть подмену (соединение закрыто насовсем). */
export function forgetAlias(id: string): void {
  alias.delete(id);
}
