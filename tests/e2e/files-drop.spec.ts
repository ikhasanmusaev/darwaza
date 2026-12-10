import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Бросок файлов из файлового менеджера системы на экран SFTP (#124).
 */
const host = (id: number, name: string) => ({
  id,
  groupId: null,
  name,
  hostname: `203.0.113.${id}`,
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
});

const entry = (dir: string, name: string, kind = "file") => ({
  name,
  path: `${dir}/${name}`,
  kind,
  size: 10,
  modified: null,
  permissions: null,
});

interface Tree {
  sourcePath: string;
  targetDir: string;
  source: { kind: string };
  target: { kind: string; sessionId?: string };
  onConflict: string;
}

function handlers(trees: Tree[]) {
  return {
    hosts_list: () => [host(1, "alpha"), host(2, "beta")],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    sftp_edit_list: () => [],
    sftp_connect: (a: any) => ({ sessionId: `files-session-${a.hostId}` }),
    ssh_disconnect: () => {},
    sftp_home: (a: any) => (a.sessionId === "files-session-1" ? "/srv/alpha" : "/srv/beta"),
    sftp_list: (a: any) => [entry(a.path, "conf", "dir"), entry(a.path, "taken.txt")],
    sftp_parent: () => "/srv",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => [],
    transfer_tree: (a: any) => {
      trees.push(a);
      return `t${trees.length}`;
    },
  };
}

async function connect(page: Page, side: "left" | "right", hostId: number) {
  await page.getByTestId(`files-source-${side}`).selectOption(`host:${hostId}`);
  await emitTauriEvent(page, "session:status", {
    event: "status",
    sessionId: `files-session-${hostId}`,
    status: "CONNECTED",
  });
  await expect(page.getByTestId(`files-entry-${side}`)).toHaveCount(2);
}

/** Координаты броска приходят от ОС в физических пикселях и мимо DOM. */
async function centerOf(page: Page, testId: string) {
  const box = await page.getByTestId(testId).boundingBox();
  const dpr = await page.evaluate(() => window.devicePixelRatio || 1);
  return {
    x: Math.round((box!.x + box!.width / 2) * dpr),
    y: Math.round((box!.y + box!.height / 2) * dpr),
  };
}

test.describe("бросок из файлового менеджера на экран SFTP (#124)", () => {
  test("файлы и папки уходят в открытую папку той серверной панели, на которую брошены", async ({ page }) => {
    const trees: Tree[] = [];
    await mockTauriInvoke(page, handlers(trees));
    await page.goto("/hosts");
    await page.getByTestId("sidebar-sftp").click();
    // Сервер с обеих сторон: у каждой панели своя папка и своё соединение.
    await connect(page, "left", 1);
    await connect(page, "right", 2);

    const right = await centerOf(page, "files-list-right");
    // Пока файлы держат над панелью, подсвечена она одна.
    await emitTauriEvent(page, "tauri://drag-over", { position: right });
    await expect(page.getByTestId("files-list-right")).toHaveAttribute("data-drop-hover", "true");
    await expect(page.getByTestId("files-list-left")).not.toHaveAttribute("data-drop-hover", "true");

    await emitTauriEvent(page, "tauri://drag-drop", {
      paths: ["/home/tester/a.conf", "/home/tester/site"],
      position: right,
    });
    await expect.poll(() => trees).toHaveLength(2);
    expect(trees.map((t) => t.sourcePath)).toEqual(["/home/tester/a.conf", "/home/tester/site"]);
    for (const t of trees) {
      expect(t.source).toEqual({ kind: "local" });
      expect(t.target).toEqual({ kind: "remote", sessionId: "files-session-2" });
      expect(t.targetDir).toBe("/srv/beta");
    }
    await expect(page.getByTestId("files-list-right")).not.toHaveAttribute("data-drop-hover", "true");
    // Идут через общую полосу передач: она показывает передачу, как только ядро о ней сообщит.
    await emitTauriEvent(page, "transfer:progress", {
      id: "t1",
      kind: "upload",
      name: "a.conf",
      transferred: 10,
      total: 100,
      status: "RUNNING",
    });
    await expect(page.getByTestId("transfers-bar")).toContainText("a.conf");

    await emitTauriEvent(page, "tauri://drag-drop", {
      paths: ["/home/tester/b.conf"],
      position: await centerOf(page, "files-list-left"),
    });
    await expect.poll(() => trees).toHaveLength(3);
    expect(trees[2].target).toEqual({ kind: "remote", sessionId: "files-session-1" });
    expect(trees[2].targetDir).toBe("/srv/alpha");
  });

  test("панель этого компьютера и пустая панель бросок не принимают и не подсвечиваются", async ({ page }) => {
    const trees: Tree[] = [];
    await mockTauriInvoke(page, handlers(trees));
    await page.goto("/hosts");
    await page.getByTestId("sidebar-sftp").click();
    await page.getByTestId("files-source-left").selectOption("local");
    await connect(page, "right", 2);

    const left = await centerOf(page, "files-list-left");
    await emitTauriEvent(page, "tauri://drag-over", { position: left });
    await expect(page.getByTestId("files-list-left")).not.toHaveAttribute("data-drop-hover", "true");
    await emitTauriEvent(page, "tauri://drag-drop", { paths: ["/home/tester/a.conf"], position: left });

    // Курсор ушёл из окна — подсветка серверной панели снимается.
    await emitTauriEvent(page, "tauri://drag-over", { position: await centerOf(page, "files-list-right") });
    await expect(page.getByTestId("files-list-right")).toHaveAttribute("data-drop-hover", "true");
    await emitTauriEvent(page, "tauri://drag-leave", {});
    await expect(page.getByTestId("files-list-right")).not.toHaveAttribute("data-drop-hover", "true");

    await page.waitForTimeout(300);
    expect(trees).toHaveLength(0);
  });

  test("под открытым окном панель бросок не принимает", async ({ page }) => {
    const trees: Tree[] = [];
    await mockTauriInvoke(page, { ...handlers(trees), sftp_stat: (a: any) => ({
        path: a.path,
        name: "taken.txt",
        kind: "file",
        size: 10,
        modified: null,
        accessed: null,
        mode: 0o644,
        symbolic: "rw-r--r--",
        owner: "deploy",
        group: "deploy",
        linkTarget: null,
      }),
    });
    await page.goto("/hosts");
    await page.getByTestId("sidebar-sftp").click();
    await connect(page, "right", 2);
    const right = await centerOf(page, "files-list-right");

    await page.getByTestId("files-entry-right").filter({ hasText: "taken.txt" }).click();
    await page.getByTestId("files-props-right").click();
    await expect(page.getByTestId("file-props-dialog")).toBeVisible();

    await emitTauriEvent(page, "tauri://drag-drop", { paths: ["/home/tester/a.conf"], position: right });
    await page.waitForTimeout(300);
    expect(trees).toHaveLength(0);
  });
});
