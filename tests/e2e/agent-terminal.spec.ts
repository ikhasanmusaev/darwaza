import { test, expect } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * Команда, которую агент «набирает» человеку, не должна содержать управляющих
 * знаков: Ctrl-O в bash исполняет набранное, Tab запускает дополнение.
 */
test("управляющие знаки в набираемой команде распознаются, обычный текст — нет", async ({ page }) => {
  await mockTauriInvoke(page, {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
  });
  await page.goto("/hosts");
  const result = await page.evaluate(async () => {
    const { hasControlChars } = await import("/src/lib/agentTerminal.ts");
    return {
      ctrlO: hasControlChars("ls\u000f"),
      newline: hasControlChars("ls\n"),
      tab: hasControlChars("ls\t"),
      esc: hasControlChars("\u001b[A"),
      del: hasControlChars("a\u007f"),
      plain: hasControlChars("mkfs.ext4 -L данные /dev/sdb1"),
    };
  });
  expect(result).toEqual({ ctrlO: true, newline: true, tab: true, esc: true, del: true, plain: false });
});
