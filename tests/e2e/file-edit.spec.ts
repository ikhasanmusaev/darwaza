import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Правка файла сервера в своём редакторе (#271): кнопка в панели и строка
 * состояния внизу окна.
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
  { name: "logs", path: "/srv/logs", kind: "dir", size: 0, modified: null, permissions: null },
  { name: "app.conf", path: "/srv/app.conf", kind: "file", size: 2048, modified: null, permissions: null },
];

const EDIT = {
  id: "e1",
  sessionId: "files-session-1",
  remotePath: "/srv/app.conf",
  localPath: "/tmp/darwaza-edit/e1/app.conf",
  state: "watching",
  code: null,
};

function handlers(calls: string[], listed: unknown[] = []) {
  return {
    hosts_list: () => [HOST],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    sftp_connect: () => ({ sessionId: "files-session-1" }),
    ssh_disconnect: () => {},
    sftp_home: () => "/srv",
    sftp_list: () => REMOTE,
    sftp_parent: () => "/",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => [],
    sftp_edit_list: () => listed,
    sftp_edit_open: (a: any) => {
      calls.push(`open:${a.sessionId}:${a.remotePath}`);
      return EDIT;
    },
    sftp_edit_resolve: (a: any) => {
      calls.push(`resolve:${a.id}:${a.overwrite}`);
      return true;
    },
    sftp_edit_stop: (a: any) => {
      calls.push(`stop:${a.id}`);
      return true;
    },
  };
}

async function openServerPane(page: Page) {
  await page.goto("/hosts");
  await page.getByTestId("sidebar-sftp").click();
  await page.getByTestId("files-source-right").selectOption("host:1");
  await emitTauriEvent(page, "session:status", {
    event: "status",
    sessionId: "files-session-1",
    status: "CONNECTED",
  });
  await expect(page.getByTestId("files-entry-right")).toHaveCount(2);
}

test.describe("правка файла сервера в редакторе (#271)", () => {
  test("кнопка доступна только для одного файла на сервере и открывает правку", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await openServerPane(page);

    // У панели этого компьютера кнопки нет: править свой файл можно и так.
    await expect(page.getByTestId("files-edit-left")).toHaveCount(0);
    const button = page.getByTestId("files-edit-right");
    await expect(button).toBeDisabled();

    await page.getByTestId("files-entry-right").filter({ hasText: "logs" }).click();
    await expect(button).toBeDisabled();

    await page.getByTestId("files-entry-right").filter({ hasText: "app.conf" }).click();
    await expect(button).toBeEnabled();
    await button.click();

    expect(calls).toEqual(["open:files-session-1:/srv/app.conf"]);
    const row = page.getByTestId("file-edit-row");
    await expect(row).toHaveCount(1);
    await expect(row).toHaveAttribute("data-state", "watching");
    await expect(row).toContainText("app.conf");
  });

  test("состояния сменяются по событию: отправляется, сохранено", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], [EDIT]));
    await page.goto("/hosts");
    const row = page.getByTestId("file-edit-row");
    // Правка, начатая до открытия окна, берётся из списка ядра.
    await expect(row).toHaveAttribute("data-state", "watching");

    await emitTauriEvent(page, "files:edit", { ...EDIT, state: "uploading" });
    await expect(row).toHaveAttribute("data-state", "uploading");
    await emitTauriEvent(page, "files:edit", { ...EDIT, state: "saved" });
    await expect(row).toHaveAttribute("data-state", "saved");
    await expect(page.getByTestId("file-edit-overwrite")).toHaveCount(0);
  });

  test("конфликт: «Записать поверх» отвечает ядру согласием", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, [EDIT]));
    await page.goto("/hosts");
    await emitTauriEvent(page, "files:edit", { ...EDIT, state: "conflict", code: "errors.editRemoteChanged" });
    await page.getByTestId("file-edit-overwrite").click();
    expect(calls).toEqual(["resolve:e1:true"]);
  });

  test("конфликт: «Не отправлять» — это не ошибка, и путь к копии виден", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, [EDIT]));
    await page.goto("/hosts");
    await emitTauriEvent(page, "files:edit", { ...EDIT, state: "conflict" });
    await page.getByTestId("file-edit-keep").click();
    expect(calls).toEqual(["resolve:e1:false"]);

    await emitTauriEvent(page, "files:edit", { ...EDIT, state: "declined" });
    const status = page.getByTestId("file-edit-status");
    await expect(status).toContainText(EDIT.localPath);
    await expect(status).not.toHaveClass(/text-danger-text/);
  });

  test("сбой отправки и закрытое соединение показаны как ошибка, причина — переводом кода", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], [EDIT]));
    await page.goto("/hosts");
    const status = page.getByTestId("file-edit-status");

    await emitTauriEvent(page, "files:edit", { ...EDIT, state: "error", code: "errors.editUploadFailed" });
    await expect(status).toHaveClass(/text-danger-text/);
    // Код переведён, а не показан как есть.
    await expect(status).not.toContainText("errors.");
    await expect(status).not.toBeEmpty();

    // Соединение закрыто: отправлять некуда, человеку нужен путь к копии.
    await emitTauriEvent(page, "files:edit", { ...EDIT, state: "stopped", code: "errors.editSessionClosed" });
    await expect(status).toHaveClass(/text-danger-text/);
    await expect(status).not.toContainText("errors.");
    await expect(status).toContainText(EDIT.localPath);
  });

  test("закончить правку: сохранённую — сразу, с неотправленным — после подтверждения", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, [EDIT, { ...EDIT, id: "e2", remotePath: "/srv/b.conf", state: "declined" }]));
    await page.goto("/hosts");
    await expect(page.getByTestId("file-edit-row")).toHaveCount(2);

    // Неотправленное: один щелчок копию не стирает.
    await page.locator('[data-testid="file-edit-row"][data-state="declined"]').getByTestId("file-edit-stop").click();
    expect(calls).toEqual([]);
    await expect(page.getByRole("alertdialog")).toBeVisible();
    await page.getByRole("alertdialog").getByRole("button").first().click();
    expect(calls).toEqual([]);
    await expect(page.getByTestId("file-edit-row")).toHaveCount(2);

    await page.locator('[data-testid="file-edit-row"][data-state="watching"]').getByTestId("file-edit-stop").click();
    await expect(page.getByTestId("file-edit-row")).toHaveCount(1);
    expect(calls).toEqual(["stop:e1"]);
  });
});
