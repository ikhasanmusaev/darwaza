import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Окно «Свойства» (#278): сведения о записи и смена прав.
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
  { name: "app.conf", path: "/srv/app.conf", kind: "file", size: 2048, modified: null, permissions: 0o644 },
  { name: "current", path: "/srv/current", kind: "symlink", size: 0, modified: null, permissions: 0o777 },
];
const LOCAL = [
  { name: "notes.txt", path: "C:\\Users\\t\\notes.txt", kind: "file", size: 512, modified: null },
];

const stat = (over: Record<string, unknown>) => ({
  path: "/srv/app.conf",
  name: "app.conf",
  kind: "file",
  size: 2048,
  modified: 1_700_000_000,
  accessed: 1_700_000_500,
  mode: 0o644,
  symbolic: "rw-r--r--",
  owner: "deploy",
  group: "www-data",
  linkTarget: null,
  ...over,
});

function handlers(calls: string[], chmodFails = false) {
  let mode = 0o644;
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
    local_home: () => "C:\\Users\\t",
    local_parent: () => "C:\\Users",
    local_list: () => LOCAL,
    sftp_stat: (a: any) =>
      a.path === "/srv/current"
        ? stat({ path: a.path, name: "current", kind: "symlink", mode: 0o777, linkTarget: "/srv/releases/42" })
        : stat({ mode }),
    sftp_chmod: (a: any) => {
      calls.push(`chmod:${a.path}:${a.mode.toString(8)}`);
      if (chmodFails) throw new Error("errors.unexpected");
      mode = a.mode;
    },
    // Как на Windows: ни прав, ни владельца.
    local_stat: (a: any) =>
      stat({ path: a.path, name: "notes.txt", size: 512, mode: null, symbolic: null, owner: null, group: null }),
  };
}

async function openProps(page: Page, side: "left" | "right", name: string) {
  await page.getByTestId(`files-entry-${side}`).filter({ hasText: name }).click();
  await page.getByTestId(`files-props-${side}`).click();
  await expect(page.getByTestId("file-props-dialog")).toBeVisible();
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
  await expect(page.getByTestId("files-entry-right")).toHaveCount(2);
}

test.describe("окно «Свойства» (#278)", () => {
  test("показывает сведения, флажки и восьмеричное поле следуют друг за другом, «Применить» шлёт права", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await openScreen(page);

    // Без выбранной записи открывать нечего.
    await expect(page.getByTestId("files-props-right")).toBeDisabled();
    await openProps(page, "right", "app.conf");

    await expect(page.getByTestId("file-props-path")).toHaveText("/srv/app.conf");
    await expect(page.getByTestId("file-props-owner")).toHaveText("deploy");
    await expect(page.getByTestId("file-props-group")).toHaveText("www-data");
    await expect(page.getByTestId("file-props-size")).toContainText("2.0 KB");
    await expect(page.getByTestId("file-props-symbolic")).toHaveText("rw-r--r--");
    const octal = page.getByTestId("file-props-octal");
    await expect(octal).toHaveValue("0644");
    // Пока ничего не изменено, применять нечего.
    const apply = page.getByTestId("file-props-apply");
    await expect(apply).toBeDisabled();

    // Флажок → число.
    await page.getByTestId("file-props-bit-owner-execute").check();
    await expect(octal).toHaveValue("0744");
    await expect(page.getByTestId("file-props-symbolic")).toHaveText("rwxr--r--");
    await page.getByTestId("file-props-bit-setuid").check();
    await expect(octal).toHaveValue("4744");
    await expect(page.getByTestId("file-props-symbolic")).toHaveText("rwsr--r--");

    // Число → флажки.
    await octal.fill("755");
    await expect(page.getByTestId("file-props-bit-group-execute")).toBeChecked();
    await expect(page.getByTestId("file-props-bit-other-execute")).toBeChecked();
    await expect(page.getByTestId("file-props-bit-setuid")).not.toBeChecked();
    await expect(page.getByTestId("file-props-bit-group-write")).not.toBeChecked();

    // До «Применить» на сервер ничего не ушло.
    expect(calls).toEqual([]);
    await apply.click();
    await expect(page.getByTestId("file-props-applied")).toBeVisible();
    expect(calls).toEqual(["chmod:/srv/app.conf:755"]);
    await expect(octal).toHaveValue("0755");
    await expect(apply).toBeDisabled();
  });

  test("неверная восьмеричная запись не применяется", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await openScreen(page);
    await openProps(page, "right", "app.conf");

    const octal = page.getByTestId("file-props-octal");
    await octal.fill("789");
    await expect(page.getByTestId("file-props-octal-error")).toBeVisible();
    await expect(page.getByTestId("file-props-apply")).toBeDisabled();
    await octal.press("Enter");
    expect(calls).toEqual([]);
  });

  test("отказ сервера виден в окне, а не под ним", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, true));
    await openScreen(page);
    await openProps(page, "right", "app.conf");

    await page.getByTestId("file-props-bit-other-write").check();
    await page.getByTestId("file-props-apply").click();
    await expect(page.getByTestId("file-props-error")).toBeVisible();
    await expect(page.getByTestId("file-props-applied")).toHaveCount(0);
    await expect(page.getByTestId("files-op-error-right")).toHaveCount(0);
    expect(calls).toEqual(["chmod:/srv/app.conf:646"]);
  });

  test("ссылка: видно, куда указывает, а права не правятся", async ({ page }) => {
    await mockTauriInvoke(page, handlers([]));
    await openScreen(page);
    await openProps(page, "right", "current");

    await expect(page.getByTestId("file-props-link")).toHaveText("/srv/releases/42");
    await expect(page.getByTestId("file-props-link-note")).toBeVisible();
    await expect(page.getByTestId("file-props-bit-owner-read")).toBeDisabled();
    await expect(page.getByTestId("file-props-octal")).toBeDisabled();
    await expect(page.getByTestId("file-props-apply")).toHaveCount(0);
  });

  test("Windows: прав и владельца нет — раздела прав нет", async ({ page }) => {
    await mockTauriInvoke(page, handlers([]));
    await openScreen(page);
    await openProps(page, "left", "notes.txt");

    await expect(page.getByTestId("file-props-size")).toBeVisible();
    await expect(page.getByTestId("file-props-perms")).toHaveCount(0);
    await expect(page.getByTestId("file-props-owner")).toHaveCount(0);
    await expect(page.getByTestId("file-props-apply")).toHaveCount(0);
  });

  test("запись прав: особые биты и разбор восьмеричного числа", async ({ page }) => {
    await mockTauriInvoke(page, handlers([]));
    await page.goto("/hosts");
    const r = await page.evaluate(async () => {
      const m = await import("/src/lib/fileMode.ts");
      return {
        plain: m.symbolicMode(0o755),
        suid: m.symbolicMode(0o4755),
        suidNoExec: m.symbolicMode(0o4644),
        sgid: m.symbolicMode(0o2750),
        sticky: m.symbolicMode(0o1777),
        stickyNoExec: m.symbolicMode(0o1776),
        octal: m.formatOctal(0o644),
        parsed: [m.parseOctal("644"), m.parseOctal(" 4755 "), m.parseOctal("8"), m.parseOctal("77777"), m.parseOctal("")],
      };
    });
    expect(r.plain).toBe("rwxr-xr-x");
    expect(r.suid).toBe("rwsr-xr-x");
    expect(r.suidNoExec).toBe("rwSr--r--");
    expect(r.sgid).toBe("rwxr-s---");
    expect(r.sticky).toBe("rwxrwxrwt");
    expect(r.stickyNoExec).toBe("rwxrwxrwT");
    expect(r.octal).toBe("0644");
    expect(r.parsed).toEqual([0o644, 0o4755, null, null, null]);
  });
});
