import { HIDDEN } from "./notifyCenter";

/** Предел для пути или команды внутри нашей фразы; целиком команда стоит в самом шаге. */
export const FOREIGN_MAX = 160;

/** Знак или метка невидимого знака от ядра (`⟨U+202E⟩`): сокращение не режет её пополам. */
const UNIT = /⟨U\+[0-9A-F]+⟩|[\s\S]/gu;

/**
 * Путь или команда из чужих рук внутри нашего текста. Перевод строки и прочие
 * управляющие знаки видны значком, а не исполняются: иначе путь дорисовал бы
 * под причиной свою вторую строку. Длинное сокращается в середине — видны и
 * начало, и конец.
 */
export function visibleText(text: string, max = FOREIGN_MAX): string {
  const shown = (text.replace(HIDDEN, "\ufffd").match(UNIT) ?? []).map((ch) => {
    const code = ch.codePointAt(0) ?? 0;
    // Значки U+2400…U+241F стоят в том же порядке, что и сами знаки.
    if (code < 0x20) return String.fromCodePoint(0x2400 + code);
    if (code === 0x7f) return "\u2421";
    return (code >= 0x80 && code <= 0x9f) || code === 0x2028 || code === 0x2029 ? "\ufffd" : ch;
  });
  if (shown.length <= max) return shown.join("");
  const head = Math.ceil((max - 1) / 2);
  return `${shown.slice(0, head).join("")}…${shown.slice(shown.length - (max - 1 - head)).join("")}`;
}
