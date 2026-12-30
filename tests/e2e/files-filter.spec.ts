import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Фильтр по имени в открытой папке (#266): экран SFTP, обе панели.
 * Панель файлов у терминала проверяется в sftp.spec.ts — список у них общий.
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

const REMOTE = [
  entry("/srv", "logs", "dir"),
  entry("/srv", "app.conf"),
  entry("/srv", "App.LOG"),
  entry("/srv", "bare.bin"),
  entry("/srv", "current", "symlink"),
];
const LOGS = [entry("/srv/logs", "app.log"), entry("/srv/logs", "nginx.log")];
const LOCAL = [entry("/home/tester", "notes.txt"), entry("/home/tester", "Downloads", "dir")];

function handlers(calls: string[] = []) {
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
      calls.push(`list:${args.path}`);
      return args.path === "/srv/logs" ? LOGS : REMOTE;
    },
    sftp_parent: () => "/",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => LOCAL,
  };
}

async function openScreen(page: Page, calls: string[] = []) {
  await mockTauriInvoke(page, handlers(calls));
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

const rows = (page: Page) => page.getByTestId("files-entry-right");
const row = (page: Page, name: string) => rows(page).filter({ hasText: name });
const filter = (page: Page) => page.getByTestId("files-list-right-filter");
const count = (page: Page) => page.getByTestId("files-list-right-filter-count");

test.describe("фильтр по имени в панели файлов (#266)", () => {
  test("без учёта регистра; совпадение подсвечено, имя не меняется; счётчик «найдено N из M»", async ({ page }) => {
    await openScreen(page);
    await expect(count(page)).toHaveCount(0);

    await filter(page).fill("APP");
    await expect(rows(page)).toHaveCount(2);
    await expect(row(page, "app.conf")).toBeVisible();
    await expect(row(page, "App.LOG")).toBeVisible();
    await expect(count(page)).toHaveText("Topildi: 2 / 5");

    // Подсвечен кусок самого имени — в его написании, а не в написании запроса.
    await expect(row(page, "app.conf").locator("[data-file-match]")).toHaveText("app");
    await expect(row(page, "App.LOG").locator("[data-file-match]")).toHaveText("App");
    await expect(row(page, "App.LOG").locator("[data-file-name]")).toHaveText("App.LOG");

    // «..» остаётся на месте: фильтр — про записи папки, а не про путь наверх.
    await expect(page.getByTestId("files-parent-right")).toBeVisible();
  });

  test("совпадение в середине имени; пробелы по краям запроса не считаются", async ({ page }) => {
    await openScreen(page);
    await filter(page).fill("  .co ");
    await expect(rows(page)).toHaveCount(1);
    await expect(row(page, "app.conf").locator("[data-file-match]")).toHaveText(".co");
    await expect(count(page)).toHaveText("Topildi: 1 / 5");
  });

  test("Ctrl+F и «/» из списка ведут в поле; Esc очищает и возвращает фокус в список", async ({ page }) => {
    await openScreen(page);
    await row(page, "bare.bin").click();
    await page.keyboard.press("Control+f");
    await expect(filter(page)).toBeFocused();

    await page.keyboard.type("log");
    await expect(rows(page)).toHaveCount(2);

    await page.keyboard.press("Escape");
    await expect(filter(page)).toHaveValue("");
    await expect(rows(page)).toHaveCount(REMOTE.length);
    await expect(count(page)).toHaveCount(0);
    await expect(page.getByTestId("files-list-right")).toBeFocused();

    // «/» — второй способ, и сам знак в поле не попадает.
    await page.keyboard.press("/");
    await expect(filter(page)).toBeFocused();
    await expect(filter(page)).toHaveValue("");
  });

  test("ничего не найдено — так и сказано, с запросом; крестик возвращает список", async ({ page }) => {
    await openScreen(page);
    await filter(page).fill("zzz");
    await expect(rows(page)).toHaveCount(0);
    await expect(page.getByTestId("files-list-right-filter-empty")).toContainText("zzz");
    await expect(count(page)).toHaveText("Topildi: 0 / 5");
    await expect(page.getByTestId("files-parent-right")).toBeVisible();

    await page.getByTestId("files-list-right-filter-clear").click();
    await expect(rows(page)).toHaveCount(REMOTE.length);
    await expect(page.getByTestId("files-list-right-filter-empty")).toHaveCount(0);
  });

  test("скрытая фильтром запись перестаёт быть выбранной: «Удалить» на неё не действует", async ({ page }) => {
    await openScreen(page);
    await row(page, "bare.bin").click();
    await expect(page.getByTestId("files-delete-right")).toBeEnabled();

    await filter(page).fill("app");
    await expect(rows(page)).toHaveCount(2);
    await expect(page.getByTestId("files-delete-right")).toBeDisabled();

    // Выбранная запись, которая осталась в списке, выбранной и остаётся.
    await row(page, "app.conf").click();
    await filter(page).fill("app.c");
    await expect(row(page, "app.conf")).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("files-delete-right")).toBeEnabled();
  });

  test("Enter в поле встаёт на первую найденную запись; дальше работают клавиши списка", async ({ page }) => {
    await openScreen(page);
    await filter(page).fill("bare");
    await filter(page).press("Enter");
    await expect(row(page, "bare.bin")).toBeFocused();
    await expect(row(page, "bare.bin")).toHaveAttribute("aria-selected", "true");
  });

  test("папка открывается как обычно, и в новой папке фильтр пуст", async ({ page }) => {
    const calls: string[] = [];
    await openScreen(page, calls);
    await filter(page).fill("logs");
    await expect(rows(page)).toHaveCount(1);
    await row(page, "logs").dblclick();

    await expect.poll(() => calls).toContain("list:/srv/logs");
    await expect(rows(page)).toHaveCount(LOGS.length);
    await expect(filter(page)).toHaveValue("");
    await expect(count(page)).toHaveCount(0);
  });

  test("у каждой панели свой фильтр", async ({ page }) => {
    await openScreen(page);
    await page.getByTestId("files-source-left").selectOption("local");
    await expect(page.getByTestId("files-entry-left")).toHaveCount(LOCAL.length);

    await page.getByTestId("files-list-left-filter").fill("NOTES");
    await expect(page.getByTestId("files-entry-left")).toHaveCount(1);
    await expect(page.getByTestId("files-list-left-filter-count")).toHaveText("Topildi: 1 / 2");
    await expect(rows(page)).toHaveCount(REMOTE.length);
    await expect(filter(page)).toHaveValue("");
  });
});

test.describe("фильтр по имени не зависит от языка системы", () => {
  // При турецкой локали I ↔ ı и İ ↔ i: сравнение «по правилам языка» не нашло
  // бы латинское имя в другом регистре. Настоящая турецкая локаль зависит от
  // сборки браузера (в урезанном ICU её правил нет), поэтому турецкое
  // поведение подставляем сами: так тест значит одно и то же в любом Chromium.
  test("при турецких правилах регистра «app.log» находит «App.LOG», «BARE.BIN» — «bare.bin»", async ({ page }) => {
    await page.addInitScript(() => {
      const turkishLower = function (this: string) {
        return String(this).replace(/I/g, "ı").replace(/İ/g, "i").toLowerCase();
      };
      const turkishUpper = function (this: string) {
        return String(this).replace(/i/g, "İ").replace(/ı/g, "I").toUpperCase();
      };
      String.prototype.toLocaleLowerCase = turkishLower;
      String.prototype.toLocaleUpperCase = turkishUpper;
    });
    await openScreen(page);
    // Подмена на месте — иначе проверка ниже ничего бы не значила.
    expect(await page.evaluate(() => "INDEX".toLocaleLowerCase())).toBe("ındex");

    // В запросе и в имени есть «i/I»: с правилами языка совпадения не было бы.
    await filter(page).fill("BARE.BIN");
    await expect(rows(page)).toHaveCount(1);
    await expect(row(page, "bare.bin").locator("[data-file-match]")).toHaveText("bare.bin");

    await filter(page).fill("app.log");
    await expect(rows(page)).toHaveCount(1);
    await expect(row(page, "App.LOG").locator("[data-file-match]")).toHaveText("App.LOG");

    await filter(page).fill("CURRENT");
    await expect(rows(page)).toHaveCount(1);
    await expect(row(page, "current")).toBeVisible();
  });
});
