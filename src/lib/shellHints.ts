/**
 * Настройка оболочки, чтобы панель файлов шла за папкой терминала (#133).
 *
 * Одна строка в rc-файл сервера: после каждой команды оболочка печатает
 * `ESC ] 7 ; file://хост/путь BEL` (OSC 7). Приложение само ничего в оболочку
 * не пишет — человек копирует строку и вставляет сам.
 */
export type ShellName = "bash" | "zsh" | "fish";

export const SHELL_HINTS: Record<ShellName, { file: string; line: string }> = {
  bash: {
    file: "~/.bashrc",
    line: `PROMPT_COMMAND='printf "\\e]7;file://%s%s\\a" "$HOSTNAME" "$PWD"'\${PROMPT_COMMAND:+;$PROMPT_COMMAND}`,
  },
  zsh: {
    file: "~/.zshrc",
    line: `precmd() { printf '\\e]7;file://%s%s\\a' "$HOST" "$PWD" }`,
  },
  fish: {
    file: "~/.config/fish/config.fish",
    line: `function __osc7 --on-variable PWD; printf '\\e]7;file://%s%s\\a' (hostname) $PWD; end`,
  },
};

/** Сколько секунд после включения ждать первого OSC 7, прежде чем показать подсказку. */
export const CWD_HINT_AFTER_SECONDS = 10;
