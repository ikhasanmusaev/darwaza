import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Файлы root через sudo (#272): переключатель в панели сервера.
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

const USER_FILES = [
  { name: "app.conf", path: "/srv/app.conf", kind: "file", size: 2048, modified: null, permissions: null },
];
const ROOT_FILES = [
  { name: "shadow", path: "/srv/shadow", kind: "file", size: 100, modified: null, permissions: null },
];

/** `needsPassword` — sudo без пароля отказывает, как на сервере без NOPASSWD. */
function handlers(calls: string[], needsPassword: boolean, rightPassword = "s3cret", noSudo = false) {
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
    sftp_list: (a: any) => {
      calls.push(`list:${a.sessionId}:${a.path}`);
      return a.sessionId === "root-1" ? ROOT_FILES : USER_FILES;
    },
    sftp_parent: () => "/",
    sftp_close: (a: any) => {
      calls.push(`close:${a.sessionId}`);
    },
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => [],
    sftp_root_open: (a: any) => {
      calls.push(`root:${a.sessionId}:${a.password === null ? "-" : "с паролем"}`);
      // Нет sudo или sftp-server: пароль тут ни при чём.
      if (noSudo) throw new Error("errors.rootSftpFailed");
      // `sudo -n` без NOPASSWD отвечает своим кодом; неверный пароль — общим отказом.
      if (needsPassword && a.password === null) throw new Error("errors.rootSftpPasswordRequired");
      if (needsPassword && a.password !== rightPassword) throw new Error("errors.rootSftpFailed");
      return "root-1";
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
  await expect(page.getByTestId("files-entry-right")).toHaveCount(1);
}

test.describe("файлы root через sudo (#272)", () => {
  test("sudo без пароля: включается сразу, метка видна, возврат закрывает канал root", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, false));
    await openServerPane(page);

    // У этого компьютера переключателя нет.
    await expect(page.getByTestId("files-root-left")).toHaveCount(0);
    const toggle = page.getByTestId("files-root-right");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await toggle.click();

    await expect(page.getByTestId("files-root-banner-right")).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("files-root-form-right")).toHaveCount(0);
    await expect(page.getByTestId("files-entry-right")).toContainText("shadow");
    expect(calls).toContain("root:files-session-1:-");
    // Остаёмся в той же папке, но уже через канал root.
    expect(calls).toContain("list:root-1:/srv");

    await page.getByTestId("files-root-leave-right").click();
    await expect(page.getByTestId("files-root-banner-right")).toHaveCount(0);
    await expect(page.getByTestId("files-entry-right")).toContainText("app.conf");
    expect(calls).toContain("close:root-1");
  });

  test("sudo просит пароль: отказ без пароля — не ошибка, а запрос; неверный пароль — ошибка, поле пустое", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, true));
    await openServerPane(page);

    await page.getByTestId("files-root-right").click();
    const field = page.getByTestId("files-root-password-right");
    await expect(field).toBeVisible();
    await expect(field).toHaveAttribute("type", "password");
    await expect(field).toHaveAttribute("autocomplete", "off");
    await expect(page.getByTestId("files-root-hint-right")).toBeVisible();
    await expect(page.getByTestId("files-op-error-right")).toHaveCount(0);

    await field.fill("не тот");
    await page.getByTestId("files-root-submit-right").click();
    await expect(page.getByTestId("files-op-error-right")).toBeVisible();
    // Введённое в поле не остаётся.
    await expect(field).toHaveValue("");
    await expect(page.getByTestId("files-root-banner-right")).toHaveCount(0);

    await field.fill("s3cret");
    await field.press("Enter");
    await expect(page.getByTestId("files-root-banner-right")).toBeVisible();
    await expect(page.getByTestId("files-root-form-right")).toHaveCount(0);
    expect(calls.filter((c) => c.startsWith("root:"))).toEqual([
      "root:files-session-1:-",
      "root:files-session-1:с паролем",
      "root:files-session-1:с паролем",
    ]);
  });

  test("выход из root при идущей правке root-файла — только после подтверждения", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers(calls, false),
      sftp_edit_list: () => [
        { id: "e1", sessionId: "root-1", remotePath: "/srv/shadow", localPath: "/tmp/e1/shadow", state: "watching", code: null },
      ],
    });
    await openServerPane(page);
    await page.getByTestId("files-root-right").click();
    await expect(page.getByTestId("files-root-banner-right")).toBeVisible();

    // Отказ: канал root остаётся.
    await page.getByTestId("files-root-leave-right").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("/srv/shadow");
    await dialog.getByRole("button").first().click();
    await expect(page.getByTestId("files-root-banner-right")).toBeVisible();
    expect(calls).not.toContain("close:root-1");

    // Смена источника закрыла бы канал так же — и тоже спрашивает.
    await page.getByTestId("files-source-right").selectOption("local");
    await expect(dialog).toBeVisible();
    await expect(page.getByTestId("files-source-right")).toHaveValue("host:1");
    await dialog.getByRole("button").last().click();
    await expect(page.getByTestId("files-root-banner-right")).toHaveCount(0);
    await expect.poll(() => calls).toContain("close:root-1");
  });

  test("отказ не из-за пароля — ошибка, а не поле пароля", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, false, "s3cret", true));
    await openServerPane(page);

    await page.getByTestId("files-root-right").click();
    await expect(page.getByTestId("files-op-error-right")).toBeVisible();
    await expect(page.getByTestId("files-root-form-right")).toHaveCount(0);
    await expect(page.getByTestId("files-root-right")).toHaveAttribute("aria-pressed", "false");
    expect(calls.filter((c) => c.startsWith("root:"))).toEqual(["root:files-session-1:-"]);
  });

  test("запрос пароля можно отменить, и канал root не открывается", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, true));
    await openServerPane(page);

    await page.getByTestId("files-root-right").click();
    await page.getByTestId("files-root-password-right").fill("начал вводить");
    await page.getByTestId("files-root-password-right").press("Escape");
    await expect(page.getByTestId("files-root-form-right")).toHaveCount(0);
    await expect(page.getByTestId("files-root-right")).toHaveAttribute("aria-pressed", "false");
    expect(calls.filter((c) => c.startsWith("root:"))).toEqual(["root:files-session-1:-"]);
  });
});
