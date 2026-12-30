import { ref } from "vue";
import { isMacOS, shortcutLabel } from "./platform";

/** Открыт ли список сочетаний клавиш. */
export const shortcutsHelpOpen = ref(false);

export interface ShortcutRow {
  /** Ключ `shortcuts.items.*`. */
  id: string;
  /** Варианты: любой из них. */
  keys: string[];
}

export interface ShortcutSection {
  /** Ключ `shortcuts.sections.*`. */
  id: string;
  rows: ShortcutRow[];
}

/** Что показать в списке. Сами клавиши обрабатывают `shortcuts.ts`, библиотека и терминал. */
export function shortcutSections(): ShortcutSection[] {
  const mac = isMacOS();
  return [
    {
      id: "app",
      rows: [
        { id: "palette", keys: [shortcutLabel("K")] },
        { id: "library", keys: [shortcutLabel("T")] },
        { id: "closeTab", keys: [shortcutLabel("W")] },
        { id: "tabNumber", keys: [`${shortcutLabel("1")} … 9`] },
        { id: "nextTab", keys: ["Ctrl+Tab", mac ? "⌥⌘→" : "Alt+→"] },
        { id: "prevTab", keys: ["Ctrl+Shift+Tab", mac ? "⌥⌘←" : "Alt+←"] },
        { id: "splitRight", keys: [shortcutLabel("Shift", "D")] },
        { id: "splitDown", keys: [shortcutLabel("Shift", "E")] },
        { id: "panes", keys: [mac ? "⌥⌘↑ ⌥⌘↓" : "Alt+↑ Alt+↓"] },
      ],
    },
    {
      id: "library",
      rows: [
        { id: "quickOpen", keys: ["1 … 9, 0"] },
        { id: "search", keys: ["/"] },
        { id: "connect", keys: ["Enter"] },
        { id: "edit", keys: ["Space"] },
      ],
    },
    {
      id: "terminal",
      rows: [
        { id: "copy", keys: [mac ? "⌘C" : "Ctrl+Shift+C"] },
        { id: "paste", keys: [mac ? "⌘V" : "Ctrl+Shift+V"] },
        { id: "find", keys: [shortcutLabel("F")] },
        { id: "bookmark", keys: [shortcutLabel("Shift", "B")] },
      ],
    },
  ];
}
