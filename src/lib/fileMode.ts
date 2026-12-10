/**
 * Права доступа unix для окна «Свойства» (#278): биты, восьмеричная запись и
 * вид `rwxr-xr-x`.
 */

/** Наибольшее значение прав: девять обычных битов и три особых. */
export const MODE_MAX = 0o7777;

export const SETUID = 0o4000;
export const SETGID = 0o2000;
export const STICKY = 0o1000;

export type PermClass = "owner" | "group" | "other";
export type PermKind = "read" | "write" | "execute";

export const PERM_CLASSES: PermClass[] = ["owner", "group", "other"];
export const PERM_KINDS: PermKind[] = ["read", "write", "execute"];

const CLASS_SHIFT: Record<PermClass, number> = { owner: 6, group: 3, other: 0 };
const KIND_BIT: Record<PermKind, number> = { read: 4, write: 2, execute: 1 };

/** Бит права: например, «группа, запись» — `0o020`. */
export function permBit(who: PermClass, what: PermKind): number {
  return KIND_BIT[what] << CLASS_SHIFT[who];
}

/** Восьмеричная запись в четыре знака: `0644`, `4755`. */
export function formatOctal(mode: number): string {
  return (mode & MODE_MAX).toString(8).padStart(4, "0");
}

/** Разобрать восьмеричную запись (1–4 цифры 0–7). Иначе — `null`. */
export function parseOctal(text: string): number | null {
  const trimmed = text.trim();
  if (!/^[0-7]{1,4}$/.test(trimmed)) return null;
  return parseInt(trimmed, 8);
}

/**
 * Права как их пишет `ls -l`: `rwxr-xr-x`. Особый бит занимает место `x`:
 * строчная буква (`s`, `t`) — выполнение тоже разрешено, прописная (`S`,
 * `T`) — нет.
 */
export function symbolicMode(mode: number): string {
  const special: Record<PermClass, [number, string]> = {
    owner: [SETUID, "s"],
    group: [SETGID, "s"],
    other: [STICKY, "t"],
  };
  let out = "";
  for (const who of PERM_CLASSES) {
    out += mode & permBit(who, "read") ? "r" : "-";
    out += mode & permBit(who, "write") ? "w" : "-";
    const canExecute = (mode & permBit(who, "execute")) !== 0;
    const [bit, letter] = special[who];
    if (mode & bit) out += canExecute ? letter : letter.toUpperCase();
    else out += canExecute ? "x" : "-";
  }
  return out;
}
