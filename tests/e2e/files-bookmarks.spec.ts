import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Закладки папок (#135) на экране SFTP: звёздочка у пути и список рядом.
 * У сервера закладки свои, у компьютера — свои. Локаль тестов — uz.
 */
const HOST = {
  id: 1,
  groupId: null,
  name: "files-host",
  hostname: "203.0.113.10",
  port: 22,
  username: "deploy",
  identityId: null,
  authMethod: "password",
  color: null,
  icon: null,
  jumpHostId: null,
  keepAliveInterval: 30,
  description: null,
  lastConnectedAt: null,
  createdAt: "2026-07-27T00:00:00Z",
  updatedAt: "2026-07-27T00:00:00Z",
};

const entry = (dir: string, name: string, kind = "file") => ({
  name,
  path: `${dir}/${name}`,
  kind,
  size: 10,
  modified: 1_780_000_000,
  permissions: kind === "dir" ? 0o40755 : 0o100644,
  owner: "deploy",
  group: "deploy",
});

const REMOTE = [entry("/srv", "logs", "dir"), entry("/srv", "app.conf")];
const LOGS = [entry("/srv/logs", "app.log")];
const LOCAL = [entry("/home/tester", "notes.txt")];

type Bookmark = { id: number; hostId: number | null; path: string; label: string | null; createdAt: string };
const mark = (id: number, hostId: number | null, path: string, label: string | null = null): Bookmark => ({
  id,
  hostId,
  path,
  label,
  createdAt: "2026-12-22T00:00:00Z",
});

interface Core {
  marks: Bookmark[];
  calls: string[];
  addError?: string;
}

function handlers(core: Core) {
  return {
    hosts_list: () => [HOST],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    sftp_edit_list: () => [],
    sftp_connect: () => ({ sessionId: "files-session-1" }),
    ssh_disconnect: () => {},
    sftp_home: () => "/srv",
    sftp_list: (args: any) => {
      core.calls.push(`list:${args.path}`);
      return args.path === "/srv/logs" ? LOGS : REMOTE;
    },
    sftp_parent: () => "/",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => LOCAL,
    file_bookmarks_list: (args: any) => core.marks.filter((b) => b.hostId === args.hostId),
    file_bookmarks_add: (args: any) => {
      core.calls.push(`add:${args.hostId}:${args.path}`);
      if (core.addError) throw new Error(core.addError);
      const existing = core.marks.find((b) => b.hostId === args.hostId && b.path === args.path);
      if (existing) return existing;
      const added = mark(100 + core.marks.length, args.hostId, args.path, args.label);
      core.marks.push(added);
      return added;
    },
    file_bookmarks_remove: (args: any) => {
      core.calls.push(`remove:${args.id}`);
      core.marks = core.marks.filter((b) => b.id !== args.id);
    },
  };
}

async function openScreen(page: Page, core: Core) {
  await mockTauriInvoke(page, handlers(core));
  await page.goto("/hosts");
  await page.getByTestId("sidebar-sftp").click();
  await page.getByTestId("files-source-right").selectOption("host:1");
  await emitTauriEvent(page, "session:status", {
    event: "status",
    sessionId: "files-session-1",
    status: "CONNECTED",
  });
  await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
}

const star = (page: Page, side = "right") => page.getByTestId(`files-list-${side}-bookmark-toggle`);
const listButton = (page: Page, side = "right") => page.getByTestId(`files-list-${side}-bookmarks`);
const menu = (page: Page, side = "right") => page.getByTestId(`files-list-${side}-bookmarks-menu`);
const items = (page: Page, side = "right") => page.getByTestId(`files-list-${side}-bookmark-item`);
const bookmarkCalls = (core: Core) => core.calls.filter((c) => !c.startsWith("list:"));

test.describe("закладки папок в панелях SFTP (#135)", () => {
  test("звёздочка добавляет открытую папку сервера и отмечается; повторный щелчок убирает", async ({ page }) => {
    const core: Core = { marks: [], calls: [] };
    await openScreen(page, core);

    await expect(star(page)).toHaveAttribute("aria-pressed", "false");
    await expect(star(page)).toHaveAttribute("title", "Papkani xatcho‘plarga qo‘shish");
    await star(page).click();
    await expect(star(page)).toHaveAttribute("aria-pressed", "true");
    await expect(star(page)).toHaveAttribute("title", "Papkani xatcho‘plardan olib tashlash");
    expect(bookmarkCalls(core)).toEqual(["add:1:/srv"]);

    await star(page).click();
    await expect(star(page)).toHaveAttribute("aria-pressed", "false");
    await expect.poll(() => bookmarkCalls(core)).toEqual(["add:1:/srv", "remove:100"]);
    // Щелчок по звёздочке не начинает правку пути.
    await expect(page.getByTestId("files-path-right-input")).toHaveCount(0);
  });

  test("список закладок: подпись или имя папки, полный путь, переход по щелчку", async ({ page }) => {
    const core: Core = { marks: [mark(1, 1, "/srv/logs"), mark(2, 1, "/var/www/html", "Sayt"), mark(3, 2, "/other")], calls: [] };
    await openScreen(page, core);

    await expect(menu(page)).toHaveCount(0);
    await listButton(page).click();
    // Только закладки этого сервера.
    await expect(items(page)).toHaveCount(2);
    await expect(items(page).nth(0)).toContainText("logs");
    await expect(items(page).nth(0)).toContainText("/srv/logs");
    await expect(items(page).nth(1)).toContainText("Sayt");
    await expect(items(page).nth(1)).toContainText("/var/www/html");
    await expect(menu(page)).toContainText("Shu serverning xatcho‘plari. Shu qurilmada saqlanadi.");

    await items(page).nth(0).click();
    await expect.poll(() => core.calls).toContain("list:/srv/logs");
    await expect(menu(page)).toHaveCount(0);
    await expect(page.getByTestId("files-path-right")).toHaveAttribute("data-path", "/srv/logs");
    // Открытая папка — в закладках: звёздочка отмечена.
    await expect(star(page)).toHaveAttribute("aria-pressed", "true");
  });

  test("закладку убирают из списка; пустой список говорит, как добавить", async ({ page }) => {
    const core: Core = { marks: [mark(1, 1, "/srv/logs")], calls: [] };
    await openScreen(page, core);
    await listButton(page).click();
    await page.getByTestId("files-list-right-bookmark-remove").click();

    await expect.poll(() => bookmarkCalls(core)).toEqual(["remove:1"]);
    await expect(items(page)).toHaveCount(0);
    await expect(page.getByTestId("files-list-right-bookmarks-empty")).toContainText("Hozircha xatcho‘p yo‘q");
    // Убрать закладку — не перейти в папку.
    expect(core.calls).not.toContain("list:/srv/logs");

    // Esc и щелчок мимо закрывают список.
    await page.keyboard.press("Escape");
    await expect(menu(page)).toHaveCount(0);
    await listButton(page).click();
    await expect(menu(page)).toBeVisible();
    await page.getByTestId("files-list-right").click();
    await expect(menu(page)).toHaveCount(0);
  });

  test("у компьютера закладки свои: локальная панель не видит закладок сервера", async ({ page }) => {
    const core: Core = { marks: [mark(1, 1, "/srv/logs"), mark(2, null, "/home/tester/work")], calls: [] };
    await openScreen(page, core);
    await page.getByTestId("files-source-left").selectOption("local");
    await expect(page.getByTestId("files-entry-left")).toHaveCount(LOCAL.length);

    await listButton(page, "left").click();
    await expect(items(page, "left")).toHaveCount(1);
    await expect(items(page, "left")).toContainText("/home/tester/work");
    await expect(menu(page, "left")).toContainText("Shu kompyuterning xatcho‘plari");
    await page.keyboard.press("Escape");

    await star(page, "left").click();
    await expect.poll(() => bookmarkCalls(core)).toEqual(["add:null:/home/tester"]);
    await expect(star(page, "left")).toHaveAttribute("aria-pressed", "true");
    // Правая панель — сервер: её звёздочка не отметилась.
    await expect(star(page)).toHaveAttribute("aria-pressed", "false");
  });

  for (const [code, text] of [
    ["errors.bookmarkLimit", "Xatcho‘plar juda ko‘p"],
    ["errors.bookmarkInvalid", "Xatcho‘pni saqlab bo‘lmadi"],
  ] as const) {
    test(`отказ ядра (${code}) виден человеку, звёздочка не отмечается`, async ({ page }) => {
      const core: Core = { marks: [], calls: [], addError: code };
      await openScreen(page, core);
      await star(page).click();

      const error = page.getByTestId("files-list-right-bookmark-error");
      await expect(error).toContainText(text);
      await expect(error).not.toContainText("errors.");
      await expect(star(page)).toHaveAttribute("aria-pressed", "false");

      // В другой папке прежний отказ уже не показывается.
      await page.keyboard.press("Escape");
      await page.getByTestId("files-entry-right").filter({ hasText: "logs" }).dblclick();
      await expect(page.getByTestId("files-path-right")).toHaveAttribute("data-path", "/srv/logs");
      await listButton(page).click();
      await expect(error).toHaveCount(0);
    });
  }
});
