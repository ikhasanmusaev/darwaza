/**
 * Поиск файлов по имени в подпапках: то, что считается без окна.
 */

/** Папка, в которой лежит запись: путь без последнего имени. */
export function parentDir(path: string): string {
  const trimmed = path.replace(/[/\\]+$/, "");
  const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  if (cut < 0) return path;
  if (cut === 0) return trimmed.slice(0, 1);
  // «C:\file» → «C:\».
  if (/^[A-Za-z]:$/.test(trimmed.slice(0, cut))) return trimmed.slice(0, cut + 1);
  return trimmed.slice(0, cut);
}

/** Папка записи относительно места, откуда искали; запись прямо в нём — пустая строка. */
export function relativeDir(path: string, root: string): string {
  const dir = parentDir(path);
  const base = root.replace(/[/\\]+$/, "");
  if (dir === root || dir === base) return "";
  if (dir.startsWith(base) && /[/\\]/.test(dir.charAt(base.length))) return dir.slice(base.length + 1);
  return dir;
}

let counter = 0;
/** Номер поиска: по нему окно отличает свои события от чужих и прежних. */
export function newSearchId(side: string): string {
  counter += 1;
  return `search-${side}-${Date.now().toString(36)}-${counter}`;
}
