export type FileSortKey = "name" | "size" | "modified";

export interface FileSortState {
  key: FileSortKey;
  descending: boolean;
}

interface SortableEntry {
  name: string;
  kind: string;
  size: number;
  modified: number | null;
}

export function toggleFileSort(state: FileSortState, key: FileSortKey): FileSortState {
  return { key, descending: state.key === key ? !state.descending : false };
}

export function sortFiles<T extends SortableEntry>(entries: T[], state: FileSortState): T[] {
  const direction = state.descending ? -1 : 1;
  return [...entries].sort((a, b) => {
    if ((a.kind === "dir") !== (b.kind === "dir")) return a.kind === "dir" ? -1 : 1;
    let compared: number;
    if (state.key === "name") {
      compared = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
    } else if (state.key === "size") {
      compared = a.size - b.size;
    } else {
      compared = (a.modified ?? -1) - (b.modified ?? -1);
    }
    return compared * direction || a.name.localeCompare(b.name, undefined, { numeric: true });
  });
}
