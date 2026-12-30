/**
 * Фильтр по имени в открытой папке (#266).
 *
 * Совпадение — подстрока без учёта регистра. Сравниваем в нижнем регистре, а
 * куски берём из самого имени, чтобы подсветка не меняла написание.
 *
 * Именно `toLowerCase`, не `toLocaleLowerCase`: имена файлов не зависят от
 * языка системы. При турецкой локали `"INDEX".toLocaleLowerCase()` даёт
 * «ındex» (I → ı без точки), и запрос «index» не нашёл бы «INDEX.HTML».
 */
export type NameParts = { before: string; hit: string; after: string };

export function normalizeFilter(query: string): string {
  return query.trim().toLowerCase();
}

/** Где в имени совпадение; `null` — имя не подходит. Пустой запрос подходит всем. */
export function matchName(name: string, query: string): NameParts | null {
  const needle = normalizeFilter(query);
  if (!needle) return { before: name, hit: "", after: "" };
  const lower = name.toLowerCase();
  const at = lower.indexOf(needle);
  // Редкие буквы меняют длину при смене регистра («İ» → «i̇»): тогда позиции в
  // нижнем регистре не годятся для самого имени — показываем без подсветки.
  if (at < 0) return null;
  if (lower.length !== name.length) return { before: name, hit: "", after: "" };
  return { before: name.slice(0, at), hit: name.slice(at, at + needle.length), after: name.slice(at + needle.length) };
}
