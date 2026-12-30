import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Экран SFTP в боковой панели: две панели, в каждой — компьютер или сервер.
 * Работает без открытой вкладки терминала; если у хоста вкладка есть, берёт её.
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
const HOST2 = { ...HOST, id: 2, name: "second-host", hostname: "203.0.113.11" };

const REMOTE = [
  { name: "logs", path: "/srv/logs", kind: "dir", size: 0, modified: null, permissions: null },
  { name: "app.conf", path: "/srv/app.conf", kind: "file", size: 2048, modified: null, permissions: null },
];
const LOCAL = [
  { name: "Downloads", path: "/home/tester/Downloads", kind: "dir", size: 0, modified: null },
  { name: "notes.txt", path: "/home/tester/notes.txt", kind: "file", size: 512, modified: null },
];

function handlers(calls: string[]) {
  return {
    hosts_list: () => [HOST, HOST2],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: "tab-session" }),
    sftp_connect: (a: any) => {
      calls.push(`connect:${a.hostId}`);
      return { sessionId: `files-session-${a.hostId}` };
    },
    ssh_disconnect: (a: any) => {
      calls.push(`disconnect:${a.sessionId}`);
    },
    ssh_send: () => {},
    ssh_resize: () => {},
    "plugin:app|version": () => "9.8.7",
    sftp_home: () => "/srv",
    sftp_list: (a: any) => {
      calls.push(`list:${a.sessionId}:${a.path}`);
      return REMOTE;
    },
    sftp_parent: () => "/",
    sftp_mkdir: (a: any) => calls.push(`rmkdir:${a.path}`),
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: (a: any) => {
      calls.push(`llist:${a.path}`);
      return LOCAL;
    },
    local_mkdir: (a: any) => {
      calls.push(`lmkdir:${a.dir}|${a.name}`);
      return `${a.dir}/${a.name}`;
    },
    local_rename: (a: any) => {
      calls.push(`lrename:${a.path}->${a.newName}`);
      return "x";
    },
    local_remove: (a: any) => {
      calls.push(`lremove:${a.path}:${a.isDir}`);
    },
    // По умолчанию папки пустые — удаление как раньше, без подсчёта в диалоге.
    local_tree_stat: (a: any) => {
      calls.push(`lstat:${a.path}`);
      return { files: 0, dirs: 0, bytes: 0 };
    },
    local_remove_tree: (a: any) => {
      calls.push(`lremovetree:${a.path}`);
      return { status: "DONE", removed: 1 };
    },
    transfer_tree: (a: any) => {
      const side = (e: any) => (e.kind === "local" ? "local" : e.sessionId);
      calls.push(
        `tree:${side(a.source)}:${a.sourcePath}${a.isDir ? "/" : ""}->${side(a.target)}:${a.targetDir}`,
      );
      return "t1";
    },
    transfer_cancel: (a: any) => {
      calls.push(`cancel:${a.id}`);
      return true;
    },
  };
}

async function openScreen(page: import("@playwright/test").Page) {
  await page.getByTestId("sidebar-sftp").click();
  await expect(page.getByTestId("sftp-page")).toBeVisible();
}

test.describe("экран SFTP", () => {
  test("обе панели помещаются в окно, а имена файлов не мельче 14px", async ({ page }) => {
    const long = "/home/tester/" + "очень-длинная-папка/".repeat(12);
    await mockTauriInvoke(page, {
      ...handlers([]),
      local_home: () => long,
      local_list: () => [
        { name: "x".repeat(120), path: long + "x", kind: "file", size: 1, modified: null },
      ],
    });
    await page.setViewportSize({ width: 1100, height: 700 });
    await page.goto("/hosts");
    await openScreen(page);

    const box = await page.getByTestId("sftp-page").locator("section").last().boundingBox();
    expect(box!.x + box!.width).toBeLessThanOrEqual(1100);
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    );
    expect(overflow).toBe(0);
    const px = await page
      .getByTestId("files-entry-left")
      .first()
      .evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
    expect(px).toBeGreaterThanOrEqual(14);
  });

  test("пункт виден без сессий, левая панель — компьютер, правая просит выбрать сервер", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await expect(page.getByTestId("session-tab")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-sftp")).toBeVisible();

    await openScreen(page);
    await expect(page.getByTestId("files-path-left")).toHaveAttribute("data-path", "/home/tester");
    await expect(page.getByTestId("files-entry-left")).toHaveCount(2);
    await expect(page.getByTestId("files-entry-right")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-sftp")).toHaveClass(/font-semibold/);
  });

  test("строка .. открывает родительскую папку с клавиатуры и мыши, а в корне скрыта", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    const localParent = page.getByTestId("files-parent-left");
    await expect(localParent).toBeVisible();
    await localParent.focus();
    await localParent.press("Enter");
    await expect(page.getByTestId("files-path-left")).toHaveAttribute("data-path", "/home");

    await page.getByTestId("files-source-right").selectOption("host:1");
    await emitTauriEvent(page, "session:status", {
      event: "status", sessionId: "files-session-1", status: "CONNECTED",
    });
    const remoteParent = page.getByTestId("files-parent-right");
    await expect(remoteParent).toBeVisible();
    await remoteParent.dblclick();
    await expect(page.getByTestId("files-path-right")).toHaveAttribute("data-path", "/");
    await expect(remoteParent).toHaveCount(0);
  });

  test("хлебные крошки переходят к родителю, а поле пути подтверждается Enter и отменяется Esc", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    await page.getByTestId("files-path-left-crumb-1").click();
    await expect(page.getByTestId("files-path-left")).toHaveAttribute("data-path", "/home");

    const current = page.getByTestId("files-path-left");
    await current.click();
    const input = page.getByTestId("files-path-left-input");
    await input.fill("/tmp/cancel-me");
    await input.press("Escape");
    await expect(input).toHaveCount(0);
    expect(calls).not.toContain("llist:/tmp/cancel-me");

    await current.click();
    await input.fill("/home/tester");
    await input.press("Enter");
    await expect.poll(() => calls).toContain("llist:/home/tester");
    await expect(page.getByTestId("files-path-left")).toHaveAttribute("data-path", "/home/tester");
  });

  test("клавиатура двигает и расширяет выделение, открывает, переименовывает, удаляет и обновляет", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    const rows = page.getByTestId("files-entry-left");
    const downloads = rows.filter({ hasText: "Downloads" });
    const notes = rows.filter({ hasText: "notes.txt" });
    await downloads.click();
    await downloads.press("ArrowDown");
    await expect(notes).toHaveAttribute("aria-selected", "true");
    await notes.press("Shift+ArrowUp");
    await expect(downloads).toHaveAttribute("aria-selected", "true");
    await expect(notes).toHaveAttribute("aria-selected", "true");
    await downloads.press("ArrowDown");
    await expect(downloads).toHaveAttribute("aria-selected", "false");

    await notes.press("F2");
    await page.getByTestId("files-prompt-left").fill("notes-keyboard.txt");
    await page.getByTestId("files-prompt-left").press("Enter");
    await expect.poll(() => calls).toContain("lrename:/home/tester/notes.txt->notes-keyboard.txt");

    const list = page.getByTestId("files-list-left");
    const beforeRefresh = calls.filter((call) => call.startsWith("llist:")).length;
    await list.focus();
    await list.press("F5");
    await expect.poll(() => calls.filter((call) => call.startsWith("llist:")).length).toBe(beforeRefresh + 1);

    await list.press("Backspace");
    await expect(page.getByTestId("files-path-left")).toHaveAttribute("data-path", "/home");
    await notes.click();
    await notes.press("Delete");
    await expect(page.getByRole("alertdialog")).toBeVisible();
    expect(calls.some((call) => call.startsWith("lremove:"))).toBe(false);
    await page.getByRole("button", { name: "Bekor qilish", exact: true }).click();

    await downloads.click();
    await downloads.press("Enter");
    await expect.poll(() => calls).toContain("llist:/home/tester/Downloads");
  });

  test("заголовки сортируют по имени, размеру и дате, папки и .. остаются сверху", async ({ page }) => {
    await mockTauriInvoke(page, {
      ...handlers([]),
      local_list: () => [
        { name: "zeta", path: "/home/tester/zeta", kind: "dir", size: 0, modified: 50 },
        { name: "beta", path: "/home/tester/beta", kind: "file", size: 10, modified: 200 },
        { name: "alpha", path: "/home/tester/alpha", kind: "file", size: 100, modified: 100 },
      ],
    });
    await page.goto("/hosts");
    await openScreen(page);

    const rows = page.getByTestId("files-entry-left");
    const clean = async () =>
      rows.evaluateAll((items) => items.map((item) => item.querySelector("[data-file-name]")?.textContent ?? ""));
    expect(await clean()).toEqual(["zeta", "alpha", "beta"]);
    // «..» — первая среди строк; кнопки заголовка таблицы, стоящего в том же списке, не в счёт.
    await expect(
      page.getByTestId("files-list-left").locator('[data-testid="files-parent-left"], [data-file-entry]').first(),
    ).toHaveAttribute("data-testid", "files-parent-left");

    await page.getByTestId("files-left-sort-size").click();
    expect(await clean()).toEqual(["zeta", "beta", "alpha"]);
    await page.getByTestId("files-left-sort-size").click();
    expect(await clean()).toEqual(["zeta", "alpha", "beta"]);

    await page.getByTestId("files-left-sort-modified").click();
    expect(await clean()).toEqual(["zeta", "alpha", "beta"]);
    await page.getByTestId("files-left-sort-modified").click();
    expect(await clean()).toEqual(["zeta", "beta", "alpha"]);

    await page.getByTestId("files-left-sort-name").click();
    expect(await clean()).toEqual(["zeta", "alpha", "beta"]);
    await page.getByTestId("files-left-sort-name").click();
    expect(await clean()).toEqual(["zeta", "beta", "alpha"]);
  });

  test("сервер без вкладки подключается отдельным соединением и загружает файл", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    await page.getByTestId("files-source-right").selectOption("host:1");
    await expect(page.getByTestId("files-connecting-right")).toBeVisible();
    expect(calls).toContain("connect:1");
    // Вкладка терминала не появилась.
    await expect(page.getByTestId("session-tab")).toHaveCount(0);

    await emitTauriEvent(page, "session:status", {
      event: "status", sessionId: "files-session-1", status: "CONNECTED",
    });
    await expect(page.getByTestId("files-path-right")).toHaveAttribute("data-path", "/srv");
    await expect(page.getByTestId("files-entry-right")).toHaveCount(2);

    // Локальный файл → сервер.
    await page.getByTestId("files-entry-left").filter({ hasText: "notes.txt" }).click();
    await page.getByTestId("files-send-left").click();
    await expect.poll(() => calls.some((c) => c === "tree:local:/home/tester/notes.txt->files-session-1:/srv")).toBe(true);

    // Файл сервера → компьютер.
    await page.getByTestId("files-entry-right").filter({ hasText: "app.conf" }).click();
    await page.getByTestId("files-send-right").click();
    await expect.poll(() => calls.some((c) => c === "tree:files-session-1:/srv/app.conf->local:/home/tester")).toBe(true);
  });

  test("если у хоста уже есть живая вкладка, берётся её соединение", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await page.getByTestId("host-row").filter({ hasText: "files-host" }).getByTestId("host-connect").click();
    await expect(page.getByTestId("session-tab")).toHaveCount(1);
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "tab-session", status: "CONNECTED" });

    await openScreen(page);
    await page.getByTestId("files-source-right").selectOption("host:1");
    await expect(page.getByTestId("files-entry-right")).toHaveCount(2);
    expect(calls.filter((c) => c.startsWith("connect:"))).toEqual([]);
    expect(calls).toContain("list:tab-session:/srv");
  });

  test("два сервера рядом: копирование между ними идёт, а своё соединение закрывается при смене источника", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    await page.getByTestId("files-source-left").selectOption("host:1");
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "files-session-1", status: "CONNECTED" });
    await page.getByTestId("files-source-right").selectOption("host:2");
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "files-session-2", status: "CONNECTED" });
    await expect(page.getByTestId("files-entry-left")).toHaveCount(2);
    await expect(page.getByTestId("files-entry-right")).toHaveCount(2);

    // Между двумя серверами копирование работает — потоком, без диска.
    await page.getByTestId("files-entry-left").filter({ hasText: "app.conf" }).click();
    await expect(page.getByTestId("files-send-left")).toBeEnabled();
    await page.getByTestId("files-send-left").click();
    // На втором сервере в /srv уже есть app.conf — оставляем оба.
    await page.getByTestId("conflict-rename").click();
    await expect.poll(() => calls).toContain("tree:files-session-1:/srv/app.conf->files-session-2:/srv");

    // Правая панель снова на компьютер — её соединение с сервером больше не нужно.
    await page.getByTestId("files-source-right").selectOption("local");
    await expect.poll(() => calls).toContain("disconnect:files-session-2");
    expect(calls).not.toContain("disconnect:files-session-1");
  });

  test("отказ пришёл раньше ответа connect — панель показывает ошибку, а повторный выбор сервера подключается заново", async ({ page }) => {
    const calls: string[] = [];
    let refuse = true;
    await mockTauriInvoke(page, {
      ...handlers(calls),
      // Так бывает при отказе соединения на localhost: событие обгоняет ответ.
      sftp_connect: async (a: any) => {
        calls.push(`connect:${a.hostId}`);
        await emitTauriEvent(page, "session:status", {
          event: "status", sessionId: "files-session-1", status: refuse ? "FAILED" : "CONNECTED", error: refuse ? "errors.sshAuthFailed" : null,
        });
        return { sessionId: "files-session-1" };
      },
    } as never);
    await page.goto("/hosts");
    await openScreen(page);
    await page.getByTestId("files-source-right").selectOption("host:1");
    await expect(page.getByTestId("files-error-right")).toBeVisible();
    await expect(page.getByTestId("files-connecting-right")).toHaveCount(0);

    // Мёртвая сессия не запомнена: второй выбор открывает новое соединение.
    // Готовность тоже пришла раньше ответа — панель открывается сразу.
    refuse = false;
    await page.getByTestId("files-source-right").selectOption("local");
    await page.getByTestId("files-source-right").selectOption("host:1");
    await expect(page.getByTestId("files-entry-right")).toHaveCount(2);
    expect(calls.filter((c) => c === "connect:1")).toHaveLength(2);
  });

  test("сервер не ответил за три минуты — ожидание кончается ошибкой, соединение закрывается", async ({ page }) => {
    const calls: string[] = [];
    await page.clock.install();
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);
    await page.getByTestId("files-source-right").selectOption("host:1");
    await expect.poll(() => calls).toContain("connect:1");
    await expect(page.getByTestId("files-error-right")).toHaveCount(0);

    await page.clock.fastForward(181_000);
    await expect(page.getByTestId("files-error-right")).toContainText("o‘z vaqtida javob bermadi");
    await expect.poll(() => calls).toContain("disconnect:files-session-1");
  });

  test("сбой подключения показан в панели", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);
    await page.getByTestId("files-source-right").selectOption("host:1");
    await emitTauriEvent(page, "session:status", {
      event: "status", sessionId: "files-session-1", status: "FAILED", error: "authentication failed",
    });
    await expect(page.getByTestId("files-error-right")).toBeVisible();
  });

  test("локальная сторона: новая папка, переименование и удаление с подтверждением", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    await page.getByTestId("files-mkdir-left").click();
    await page.getByTestId("files-prompt-left").fill("новая");
    await page.getByTestId("files-prompt-left").press("Enter");
    await expect.poll(() => calls).toContain("lmkdir:/home/tester|новая");

    await page.getByTestId("files-entry-left").filter({ hasText: "notes.txt" }).click();
    await page.getByTestId("files-rename-left").click();
    await page.getByTestId("files-prompt-left").fill("notes2.txt");
    await page.getByTestId("files-prompt-left").press("Enter");
    await expect.poll(() => calls).toContain("lrename:/home/tester/notes.txt->notes2.txt");

    await page.getByTestId("files-entry-left").filter({ hasText: "notes.txt" }).click();
    await page.getByTestId("files-delete-left").click();
    // Без подтверждения ничего не удаляется.
    expect(calls.some((c) => c.startsWith("lremove:"))).toBe(false);
    await page.getByRole("button", { name: "O'chirish", exact: true }).click();
    await expect.poll(() => calls).toContain("lremove:/home/tester/notes.txt:false");
  });

  test("Shift выбирает диапазон, удаление спрашивает про все сразу", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    const left = page.getByTestId("files-entry-left");
    await left.filter({ hasText: "Downloads" }).click();
    await left.filter({ hasText: "notes.txt" }).click({ modifiers: ["Shift"] });
    // Переименовывать можно только одну запись.
    await expect(page.getByTestId("files-rename-left")).toBeDisabled();

    await page.getByTestId("files-delete-left").click();
    await expect(page.getByRole("alertdialog")).toContainText("2");
    await page.getByRole("button", { name: "O'chirish", exact: true }).click();
    await expect.poll(() => calls.filter((c) => c.startsWith("lremove:")).sort()).toEqual([
      "lremove:/home/tester/Downloads:true",
      "lremove:/home/tester/notes.txt:false",
    ]);
  });

  test("папка с содержимым: диалог называет число файлов, папок и размер, удаляется деревом", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers(calls),
      local_tree_stat: () => ({ files: 12, dirs: 3, bytes: 2048 }),
    });
    await page.goto("/hosts");
    await openScreen(page);

    await page.getByTestId("files-entry-left").filter({ hasText: "Downloads" }).click();
    await page.getByTestId("files-delete-left").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("12 ta fayl");
    await expect(dialog).toContainText("3 ta papka");
    await expect(dialog).toContainText("2.0 KB");
    await expect(dialog).toContainText("butunlay");
    // Без подтверждения ничего не удаляется.
    expect(calls.some((c) => c.startsWith("lremove"))).toBe(false);

    await page.getByRole("button", { name: "O'chirish", exact: true }).click();
    await expect.poll(() => calls).toContain("lremovetree:/home/tester/Downloads");
    expect(calls.some((c) => c.startsWith("lremove:"))).toBe(false);
  });

  test("удаление дерева остановилось на ошибке — панель называет путь и сколько уже удалено", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers(calls),
      local_tree_stat: () => ({ files: 2, dirs: 0, bytes: 10 }),
      local_remove_tree: () => ({
        status: "FAILED",
        removed: 1,
        failedPath: "/home/tester/Downloads/locked.bin",
        error: "errors.unexpected",
      }),
    });
    await page.goto("/hosts");
    await openScreen(page);

    await page.getByTestId("files-entry-left").filter({ hasText: "Downloads" }).click();
    await page.getByTestId("files-delete-left").click();
    await page.getByRole("button", { name: "O'chirish", exact: true }).click();

    const error = page.getByTestId("files-op-error-left");
    await expect(error).toContainText("/home/tester/Downloads/locked.bin");
    await expect(error).toContainText("1 ta");
  });

  test("папка передаётся целиком в обе стороны, оба компьютера — копирование недоступно", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);
    await page.getByTestId("files-source-right").selectOption("host:1");
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "files-session-1", status: "CONNECTED" });
    await expect(page.getByTestId("files-entry-right")).toHaveCount(2);

    // Папка с компьютера → сервер.
    await page.getByTestId("files-entry-left").filter({ hasText: "Downloads" }).click();
    await page.getByTestId("files-send-left").click();
    await expect.poll(() => calls).toContain("tree:local:/home/tester/Downloads/->files-session-1:/srv");

    // Папка с сервера → компьютер.
    await page.getByTestId("files-entry-right").filter({ hasText: "logs" }).click();
    await page.getByTestId("files-send-right").click();
    await expect.poll(() => calls).toContain("tree:files-session-1:/srv/logs/->local:/home/tester");

    // Обе панели — компьютер: копировать здесь нечем.
    await page.getByTestId("files-source-right").selectOption("local");
    await page.getByTestId("files-entry-left").filter({ hasText: "Downloads" }).click();
    await expect(page.getByTestId("files-send-left")).toBeDisabled();
  });

  test("прогресс папки идёт по общему размеру, ошибка называет файл, отмена доходит до backend", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await openScreen(page);

    const base = { id: "tree-1", kind: "upload", name: "proj/", total: 1000 };
    await emitTauriEvent(page, "transfer:progress", {
      ...base, transferred: 250, status: "RUNNING", currentPath: "a/b/big.bin",
    });
    const row = page.getByTestId("transfer-row");
    await expect(row).toContainText("proj/");
    await expect(row).toContainText("250 B / 1000 B");
    await expect(page.getByTestId("transfer-current")).toHaveText("a/b/big.bin");

    await page.getByTestId("transfer-cancel").click();
    await expect.poll(() => calls).toContain("cancel:tree-1");

    await emitTauriEvent(page, "transfer:progress", {
      ...base, transferred: 0, total: null, status: "FAILED", error: "errors.unexpected", currentPath: "a/b/two.txt",
    });
    const error = page.getByTestId("transfer-error");
    await expect(error).toContainText("a/b/two.txt:");
  });

  test("в шапке — настоящая версия приложения", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await page.goto("/hosts");
    await expect(page.getByTestId("app-version")).toHaveText("v9.8.7");
  });
});
