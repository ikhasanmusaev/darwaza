import { test, expect } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * Список файлов после правки или передачи обновляется на месте (#260),
 * а панель сохраняет прокрутку, выделяет и ненадолго подсвечивает новое (#261).
 */
const LOCAL = [
  { name: "Downloads", path: "/home/tester/Downloads", kind: "dir", size: 0, modified: null },
  { name: "notes.txt", path: "/home/tester/notes.txt", kind: "file", size: 512, modified: null },
];

function handlers(listing: { entries: typeof LOCAL }) {
  return {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => listing.entries,
    local_mkdir: (a: any) => {
      const path = `${a.dir}/${a.name}`;
      listing.entries = [
        ...listing.entries,
        { name: a.name, path, kind: "dir", size: 0, modified: null },
      ];
      return path;
    },
  };
}

test.describe("обновление списка файлов на месте (#260)", () => {
  test("новая папка выделяется и подсвечивается после обновления", async ({ page }) => {
    const listing = { entries: [...LOCAL] };
    await mockTauriInvoke(page, handlers(listing));
    await page.goto("/hosts");
    await page.getByTestId("sidebar-sftp").click();

    const rows = page.getByTestId("files-entry-left");
    await rows.filter({ hasText: "notes.txt" }).click();
    await expect(rows.filter({ hasText: "notes.txt" })).toHaveAttribute("aria-selected", "true");

    await page.getByTestId("files-mkdir-left").click();
    await page.getByTestId("files-prompt-left").fill("новая");
    await page.getByTestId("files-prompt-left").press("Enter");

    await expect(rows).toHaveCount(3);
    await expect(rows.filter({ hasText: "новая" })).toHaveAttribute("aria-selected", "true");
    await expect(rows.filter({ hasText: "новая" })).toHaveAttribute("data-added", "true");
    await expect(rows.filter({ hasText: "notes.txt" })).toHaveAttribute("aria-selected", "false");
  });

  test("обычное обновление держит прокрутку, а новая запись вне экрана получает фокус прокрутки на 2 секунды", async ({ page }) => {
    const many = Array.from({ length: 40 }, (_, index) => ({
      name: `file-${String(index).padStart(2, "0")}.txt`,
      path: `/home/tester/file-${String(index).padStart(2, "0")}.txt`,
      kind: "file",
      size: index,
      modified: null,
    }));
    const listing = { entries: [...LOCAL, ...many] };
    await mockTauriInvoke(page, handlers(listing));
    await page.setViewportSize({ width: 1100, height: 500 });
    await page.goto("/hosts");
    await page.getByTestId("sidebar-sftp").click();

    const list = page.getByTestId("files-list-left");
    await list.evaluate((element) => {
      element.scrollTop = 180;
    });
    await list.focus();
    await list.press("F5");
    await expect.poll(() => list.evaluate((element) => element.scrollTop)).toBe(180);

    await page.getByTestId("files-mkdir-left").click();
    await page.getByTestId("files-prompt-left").fill("zzz-new");
    await page.getByTestId("files-prompt-left").press("Enter");
    const added = page.getByTestId("files-entry-left").filter({ hasText: "zzz-new" });
    await expect(added).toHaveAttribute("data-added", "true");
    await expect(added).toHaveAttribute("aria-selected", "true");
    await expect.poll(() => list.evaluate((element) => element.scrollTop)).toBeLessThan(180);
    await expect(added).not.toHaveAttribute("data-added", "true", { timeout: 4000 });
  });

  test("сравнение списков: добавленные находятся по пути, выделение уходит только с исчезнувшими", async ({
    page,
  }) => {
    await mockTauriInvoke(page, handlers({ entries: [...LOCAL] }));
    await page.goto("/hosts");
    const result = await page.evaluate(async () => {
      const { addedPaths, carrySelection } = await import("/src/lib/listDiff.ts");
      const a = { path: "/d/a" };
      const b = { path: "/d/b" };
      const c = { path: "/d/c" };
      return {
        added: addedPaths([a, b], [a, c, b]),
        none: addedPaths([a, b], [b, a]),
        kept: carrySelection([a, c], [a, b], b),
      };
    });
    expect(result.added).toEqual(["/d/c"]);
    expect(result.none).toEqual([]);
    expect(result.kept.picked.map((e: any) => e.path)).toEqual(["/d/a"]);
    expect(result.kept.anchor).toBeNull();
  });
});
