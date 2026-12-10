import { nextSelection, type Pickable, type SelectionState } from "./selection";

export function moveKeyboardSelection<T extends Pickable>(
  list: T[],
  state: SelectionState<T>,
  cursor: string | null,
  step: -1 | 1,
  range: boolean,
) {
  if (list.length === 0) return null;
  const currentPath = cursor ?? state.anchor?.path ?? state.picked[state.picked.length - 1]?.path;
  const current = list.findIndex((entry) => entry.path === currentPath);
  const index =
    current < 0
      ? step > 0
        ? 0
        : list.length - 1
      : Math.max(0, Math.min(list.length - 1, current + step));
  const entry = list[index];
  return {
    state: nextSelection(list, state, entry, { toggle: false, range }),
    cursor: entry.path,
    index,
  };
}
