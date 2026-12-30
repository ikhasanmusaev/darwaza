import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Список файлов экрана SFTP — таблица: имя с правами, дата, размер,
 * владелец, тип. Пустых ячеек нет: чего нет, там прочерк.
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

const REMOTE = [
  // Полный st_mode с битами типа, как отдаёт ядро.
  { name: "logs", path: "/srv/logs", kind: "dir", size: 4096, modified: 1_780_000_000, permissions: 0o40755, owner: "deploy", group: "www-data" },
  { name: "app.conf", path: "/srv/app.conf", kind: "file", size: 2048, modified: 1_780_000_000, permissions: 0o100640, owner: "1000", group: null },
  // Сервер не прислал ничего, кроме имени.
  { name: "bare.bin", path: "/srv/bare.bin", kind: "file", size: 10, modified: null, permissions: null },
  { name: "current", path: "/srv/current", kind: "symlink", size: 7, modified: 1_780_000_000, permissions: 0o120777, owner: "root", group: "root" },
];

function handlers() {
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
  };
}

async function openScreen(page: Page) {
  await mockTauriInvoke(page, handlers());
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
const cell = (page: Page, name: string, column: string) => row(page, name).getByTestId(`files-entry-right-${column}`);

test.describe("список файлов экрана SFTP — таблица", () => {
  test("обычная папка: строки о скрытых записях нет", async ({ page }) => {
    await openScreen(page);
    // Обычная папка: строки нет вовсе.
    await expect(page.getByTestId("files-skipped-right")).toHaveCount(0);
    await expect(page.getByTestId("files-skipped-left")).toHaveCount(0);
  });

  test("скрытые записи: число от ядра показано текстом", async ({ page }) => {
    await mockTauriInvoke(page, {
      ...handlers(),
      sftp_list_counted: () => ({ entries: REMOTE, hidden: 2 }),
    });
    await page.goto("/hosts");
    await page.getByTestId("sidebar-sftp").click();
    await page.getByTestId("files-source-right").selectOption("host:1");
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "files-session-1", status: "CONNECTED" });
    await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);

    const hidden = page.getByTestId("files-skipped-right");
    await expect(hidden).toHaveAttribute("data-count", "2");
    await expect(hidden).toContainText("Yashirilgan yozuvlar: 2");
    // Свой компьютер ничего не скрывает.
    await expect(page.getByTestId("files-skipped-left")).toHaveCount(0);
  });

  test("в каждой ячейке данные или прочерк; права — под именем", async ({ page }) => {
    await page.setViewportSize({ width: 2000, height: 800 });
    await openScreen(page);

    // Папка: права с буквой типа, размера у папки нет.
    await expect(cell(page, "logs", "perms")).toHaveText("drwxr-xr-x");
    await expect(cell(page, "logs", "size")).toHaveText("—");
    await expect(cell(page, "logs", "owner")).toHaveText("deploy:www-data");
    await expect(cell(page, "logs", "type")).toHaveText("Papka");
    await expect(cell(page, "logs", "modified")).not.toHaveText("—");

    await expect(cell(page, "app.conf", "perms")).toHaveText("-rw-r-----");
    await expect(cell(page, "app.conf", "size")).toHaveText("2.0 KB");
    // Группы нет — прочерк на её месте.
    await expect(cell(page, "app.conf", "owner")).toHaveText("1000:—");
    await expect(cell(page, "app.conf", "type")).toHaveText("Fayl");

    await expect(cell(page, "current", "perms")).toHaveText("lrwxrwxrwx");
    await expect(cell(page, "current", "type")).toHaveText("Havola");

    // Ничего не известно — нигде не пусто.
    for (const column of ["perms", "modified", "owner"]) {
      await expect(cell(page, "bare.bin", column)).toHaveText("—");
    }
    await expect(cell(page, "bare.bin", "size")).toHaveText("10 B");
  });

  test("заголовки стоят ровно над своими столбцами", async ({ page }) => {
    await page.setViewportSize({ width: 2000, height: 800 });
    await openScreen(page);

    const x = async (testId: string, first = false) => {
      const locator = first ? page.getByTestId(testId).first() : page.getByTestId(testId);
      const box = await locator.boundingBox();
      return { left: Math.round(box!.x), right: Math.round(box!.x + box!.width) };
    };
    expect((await x("files-right-sort-modified")).left).toBe((await x("files-entry-right-modified", true)).left);
    // Размер выровнен по правому краю — и заголовок, и числа.
    expect((await x("files-right-sort-size")).right).toBe((await x("files-entry-right-size", true)).right);
    expect((await x("files-right-col-owner")).left).toBe((await x("files-entry-right-owner", true)).left);
    expect((await x("files-right-col-type")).left).toBe((await x("files-entry-right-type", true)).left);

    // Заголовок остаётся на месте при прокрутке списка.
    await expect(page.getByTestId("files-right-header")).toHaveCSS("position", "sticky");
  });

  test("на узкой панели первым уходит «Тип», затем «Владелец»; имя, дата и размер остаются", async ({ page }) => {
    await page.setViewportSize({ width: 2000, height: 800 });
    await openScreen(page);
    const list = page.getByTestId("files-list-right");
    const paneWidth = async () => (await list.boundingBox())!.width;
    // Всё, что в окне не панели: боковое меню, поля, зазор.
    const chrome = 2000 - 2 * (await paneWidth());
    const resizeTo = async (pane: number) => {
      await page.setViewportSize({ width: Math.round(chrome + 2 * pane), height: 800 });
      await expect.poll(async () => Math.abs((await paneWidth()) - pane)).toBeLessThan(8);
    };

    await expect(page.getByTestId("files-right-col-owner")).toBeVisible();
    await expect(page.getByTestId("files-right-col-type")).toBeVisible();

    await resizeTo(660);
    await expect(page.getByTestId("files-right-col-type")).toHaveCount(0);
    await expect(page.getByTestId("files-entry-right-type")).toHaveCount(0);
    await expect(page.getByTestId("files-right-col-owner")).toBeVisible();
    await expect(cell(page, "logs", "owner")).toBeVisible();

    await resizeTo(520);
    await expect(page.getByTestId("files-right-col-owner")).toHaveCount(0);
    await expect(page.getByTestId("files-entry-right-owner")).toHaveCount(0);
    await expect(page.getByTestId("files-right-sort-name")).toBeVisible();
    await expect(cell(page, "logs", "modified")).toBeVisible();
    await expect(cell(page, "logs", "size")).toBeVisible();
  });

  test("средней полосы со стрелками нет: копирование — кнопкой в ряду кнопок панели", async ({ page }) => {
    await openScreen(page);
    await expect(page.getByTestId("files-copy-right")).toHaveCount(0);
    await expect(page.getByTestId("files-copy-left")).toHaveCount(0);

    // Панели стоят рядом, через обычный зазор.
    const left = (await page.getByTestId("files-pane-left").boundingBox())!;
    const right = (await page.getByTestId("files-pane-right").boundingBox())!;
    expect(right.x - (left.x + left.width)).toBeLessThan(20);

    // Кнопка неактивна, пока нечего или некуда копировать; подсказка та же, что была у стрелки.
    const send = page.getByTestId("files-send-right");
    await expect(send).toBeDisabled();
    await expect(send).toHaveAttribute("title", /chap/i);
  });
});
