import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Просмотр файла без скачивания (#263).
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

const entry = (name: string, kind = "file") => ({
  name,
  path: `/srv/${name}`,
  kind,
  size: 10,
  modified: null,
  permissions: null,
});
const REMOTE = [entry("logs", "dir"), entry("app.log"), entry("logo.png"), entry("db.bin"), entry("huge.png"), entry("gone.txt")];

// Точка 1×1 PNG.
const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

const preview = (over: Record<string, unknown>) => ({
  kind: "text",
  size: 10,
  mime: null,
  text: null,
  truncated: false,
  dataBase64: null,
  ...over,
});

const HOSTILE = '<img src=x onerror="window.__pwned = true"><b>жирный</b>\n\u001b[31mкрасный\u001b[0m';

function handlers(calls: string[]) {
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
    sftp_list: () => REMOTE,
    sftp_parent: () => "/",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => [],
    sftp_preview: (a: any) => {
      calls.push(`preview:${a.path}`);
      switch (a.path) {
        case "/srv/app.log":
          return preview({ text: HOSTILE, truncated: true, size: 5_000_000 });
        case "/srv/logo.png":
          return preview({ kind: "image", mime: "image/png", dataBase64: PNG, size: 70 });
        case "/srv/db.bin":
          return preview({ kind: "binary", size: 2048 });
        case "/srv/huge.png":
          return preview({ kind: "tooLarge", mime: "image/png", size: 9_000_000 });
        default:
          throw new Error("errors.unexpected");
      }
    },
    transfer_tree: (a: any) => {
      calls.push(`tree:${a.sourcePath}->${a.targetDir}`);
      return "t1";
    },
  };
}

async function openScreen(page: Page) {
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

const row = (page: Page, name: string) => page.getByTestId("files-entry-right").filter({ hasText: name });

test.describe("просмотр файла без скачивания (#263)", () => {
  test("текст показан как текст: разметка из файла не исполняется; видно, что это только начало", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await openScreen(page);

    // Кнопка — только для одного файла, не для папки.
    await expect(page.getByTestId("files-preview-right")).toBeDisabled();
    await row(page, "logs").click();
    await expect(page.getByTestId("files-preview-right")).toBeDisabled();
    await row(page, "app.log").click();
    await page.getByTestId("files-preview-right").click();

    const text = page.getByTestId("file-preview-text");
    await expect(text).toContainText('<img src=x onerror="window.__pwned = true"><b>жирный</b>');
    // Ни одного элемента из файла в окне не появилось, и его код не выполнился.
    await expect(text.locator("img, b")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__pwned)).toBeUndefined();
    await expect(page.getByTestId("file-preview-truncated")).toBeVisible();
    expect(calls).toEqual(["preview:/srv/app.log"]);
  });

  test("двойной щелчок по файлу открывает просмотр, по папке — папку", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await openScreen(page);

    await row(page, "logs").dblclick();
    await expect(page.getByTestId("file-preview-dialog")).toHaveCount(0);
    expect(calls).toEqual([]);

    await row(page, "logo.png").dblclick();
    const image = page.getByTestId("file-preview-image");
    await expect(image).toBeVisible();
    await expect(image).toHaveAttribute("src", /^data:image\/png;base64,/);
    await expect(page.getByTestId("file-preview-truncated")).toHaveCount(0);

    await page.getByTestId("file-preview-close").click();
    await expect(page.getByTestId("file-preview-dialog")).toHaveCount(0);
  });

  test("двоичный файл и слишком большая картинка: размер и копирование в соседнюю панель", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await openScreen(page);

    await row(page, "db.bin").dblclick();
    await expect(page.getByTestId("file-preview-none")).toContainText("2.0 KB");
    await expect(page.getByTestId("file-preview-text")).toHaveCount(0);
    await page.getByTestId("file-preview-download").click();
    await expect.poll(() => calls).toContain("tree:/srv/db.bin->/home/tester");
    // Второй раз ту же передачу не запустить.
    await expect(page.getByTestId("file-preview-download")).toBeDisabled();
    await page.getByTestId("file-preview-close").click();

    await row(page, "huge.png").dblclick();
    await expect(page.getByTestId("file-preview-none")).toBeVisible();
    await expect(page.getByTestId("file-preview-image")).toHaveCount(0);
    await expect(page.getByTestId("file-preview-download")).toBeEnabled();
  });

  test("ошибка чтения видна в окне, а не под ним", async ({ page }) => {
    await mockTauriInvoke(page, handlers([]));
    await openScreen(page);

    await row(page, "gone.txt").dblclick();
    await expect(page.getByTestId("file-preview-error")).toBeVisible();
    await expect(page.getByTestId("files-op-error-right")).toHaveCount(0);
  });
});
