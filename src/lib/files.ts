/**
 * Общие мелочи файловых панелей: боковой в терминале и экрана «Файлы».
 */

/** Скрытый по обычаю unix: имя с точки. */
export function isHidden(name: string): boolean {
  return name.startsWith(".");
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

/** Права в привычном виде `rwxr-xr-x`. Нет атрибута — пусто. */
export function permString(mode: number | null | undefined): string {
  if (mode === null || mode === undefined) return "";
  const bits = "rwxrwxrwx";
  let out = "";
  for (let i = 0; i < 9; i++) {
    out += mode & (1 << (8 - i)) ? bits[i] : "-";
  }
  return out;
}

/**
 * Дата изменения: в этом году — день и время, раньше — день и год. Так
 * пишет `ls -l`, и так видно и вчерашнюю правку, и старый файл.
 */
export function formatModified(seconds: number | null | undefined, locale: string): string {
  if (seconds === null || seconds === undefined) return "";
  const date = new Date(seconds * 1000);
  const thisYear = date.getFullYear() === new Date().getFullYear();
  const options: Intl.DateTimeFormatOptions = thisYear
    ? { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }
    : { day: "numeric", month: "short", year: "numeric" };
  try {
    return new Intl.DateTimeFormat(locale, options).format(date);
  } catch {
    return date.toISOString().slice(0, 10);
  }
}

/** Чем заполняется ячейка таблицы, когда значения нет: пустых мест в списке не бывает. */
export const NO_VALUE = "—";

/** Права как в `ls -l`, с буквой типа: `drwxr-xr-x`. Нет атрибута — прочерк. */
export function modeString(kind: string, mode: number | null | undefined): string {
  if (mode === null || mode === undefined) return NO_VALUE;
  const type = kind === "dir" ? "d" : kind === "symlink" ? "l" : "-";
  return type + permString(mode);
}

/** Владелец и группа одной строкой `user:group`; чего нет — прочерк. */
export function ownerLabel(entry: { owner?: string | null; group?: string | null }): string {
  if (!entry.owner && !entry.group) return NO_VALUE;
  return `${entry.owner || NO_VALUE}:${entry.group || NO_VALUE}`;
}

/**
 * Какие столбцы таблицы файлов помещаются в панель данной ширины. На узкой
 * панели первыми уходят «Тип», затем «Владелец»; имя, дата и размер — всегда.
 */
export function fileTableColumns(width: number): { owner: boolean; type: boolean; template: string } {
  const owner = width >= 600;
  const type = width >= 720;
  const template = ["minmax(0, 1fr)", "9.5rem", "5rem", owner ? "9rem" : "", type ? "5.5rem" : ""]
    .filter(Boolean)
    .join(" ");
  return { owner, type, template };
}
