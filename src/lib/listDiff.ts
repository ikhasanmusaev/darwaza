/**
 * Обновление списка файлов без потерь: что появилось и что осталось выбранным.
 *
 * После копирования или загрузки список перечитывается. Если просто заменить
 * его, пропадает выделение, а новая запись теряется среди прочих: человеку
 * приходится искать её глазами. Здесь только сравнение, показ — дело панели.
 */
export interface Listed {
  path: string;
}

/** Пути записей, которых не было в старом списке. */
export function addedPaths<T extends Listed>(before: T[], after: T[]): string[] {
  const known = new Set(before.map((e) => e.path));
  return after.filter((e) => !known.has(e.path)).map((e) => e.path);
}

/**
 * Перенести выделение на новый список: запись находится по пути, исчезнувшая
 * (удалена или переименована) из выбора выпадает. Объекты берутся из нового
 * списка, чтобы размер и дата были свежими.
 */
export function carrySelection<T extends Listed>(
  after: T[],
  picked: T[],
  anchor: T | null,
): { picked: T[]; anchor: T | null } {
  const byPath = new Map(after.map((e) => [e.path, e]));
  return {
    picked: picked.map((e) => byPath.get(e.path)).filter((e): e is T => !!e),
    anchor: anchor ? (byPath.get(anchor.path) ?? null) : null,
  };
}
