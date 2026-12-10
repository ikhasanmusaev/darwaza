import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Перетаскивание файлов сервера наружу, в файловый менеджер (#124).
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
const REMOTE = [entry("logs", "dir"), entry("a.conf"), entry("b.conf")];

const drag = (over: Record<string, unknown>) => ({
  id: "d1",
  state: "preparing",
  names: ["a.conf", "b.conf"],
  transferred: 0,
  total: 2048,
  code: null,
  ...over,
});

interface Options {
  /** Что вернёт `drag_prepare`; функция — чтобы успеть послать событие до ответа. */
  prepare?: () => unknown;
  start?: () => unknown;
}

function handlers(calls: string[], options: Options = {}) {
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
    drag_prepare: (a: any) => {
      calls.push(`prepare:${a.sessionId}:${a.paths.join(",")}`);
      return options.prepare ? options.prepare() : drag({});
    },
    drag_start: (a: any) => {
      calls.push(`start:${a.id}`);
      return options.start ? options.start() : null;
    },
    drag_discard: (a: any) => {
      calls.push(`discard:${a.id}`);
      return true;
    },
    transfer_tree: (a: any) => {
      calls.push(`tree:${a.sourcePath}`);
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

async function pickBoth(page: Page) {
  await row(page, "a.conf").click();
  await row(page, "b.conf").click({ modifiers: ["Control"] });
}

/** Нажать на ручке и сдвинуть мышь, не отпуская кнопку. */
async function pull(page: Page) {
  const box = await page.getByTestId("files-dragout-handle-right").boundingBox();
  const x = box!.x + box!.width / 2;
  const y = box!.y + box!.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 3, y + 8, { steps: 3 });
}

async function centerOf(page: Page, testId: string) {
  const box = await page.getByTestId(testId).boundingBox();
  const dpr = await page.evaluate(() => window.devicePixelRatio || 1);
  return {
    x: Math.round((box!.x + box!.width / 2) * dpr),
    y: Math.round((box!.y + box!.height / 2) * dpr),
  };
}

test.describe("перетаскивание наружу (#124)", () => {
  test("кнопка — только для файлов сервера; подготовка показывает ход, затем ручку", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls));
    await openScreen(page);

    const button = page.getByTestId("files-dragout-button-right");
    await expect(button).toBeDisabled();
    // Папку наружу не тянут.
    await row(page, "logs").click();
    await expect(button).toBeDisabled();
    await pickBoth(page);
    await button.click();

    const bar = page.getByTestId("files-dragout-right");
    await expect(bar).toHaveAttribute("data-state", "preparing");
    expect(calls).toEqual(["prepare:files-session-1:/srv/a.conf,/srv/b.conf"]);
    // Вторую подготовку поверх первой не начать.
    await expect(button).toBeDisabled();

    await emitTauriEvent(page, "files:drag", drag({ transferred: 1024 }));
    await expect(page.getByTestId("files-dragout-progress-right")).toContainText("50%");
    // Чужая подготовка эту полосу не трогает.
    await emitTauriEvent(page, "files:drag", drag({ id: "other", state: "ready" }));
    await expect(bar).toHaveAttribute("data-state", "preparing");

    await emitTauriEvent(page, "files:drag", drag({ state: "ready", transferred: 2048 }));
    await expect(bar).toHaveAttribute("data-state", "ready");
    const handle = page.getByTestId("files-dragout-handle-right");
    await expect(handle).toContainText("a.conf");
    await expect(handle).toHaveAttribute("draggable", "false");
  });

  test("файл, готовый раньше ответа на запрос, не теряется", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(
      page,
      handlers(calls, {
        prepare: async () => {
          await emitTauriEvent(page, "files:drag", drag({ state: "ready", transferred: 2048 }));
          return drag({});
        },
      }),
    );
    await openScreen(page);
    await pickBoth(page);
    await page.getByTestId("files-dragout-button-right").click();
    await expect(page.getByTestId("files-dragout-right")).toHaveAttribute("data-state", "ready");
  });

  test("тянут, а не щёлкают; пока тянут, своя же копия не заливается обратно на сервер", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { prepare: () => drag({ state: "ready", transferred: 2048 }) }));
    await openScreen(page);
    await pickBoth(page);
    await page.getByTestId("files-dragout-button-right").click();
    const handle = page.getByTestId("files-dragout-handle-right");
    await expect(handle).toBeVisible();

    // Щелчок перетаскивание не начинает.
    await handle.click();
    expect(calls.filter((c) => c.startsWith("start"))).toEqual([]);

    await pull(page);
    await expect.poll(() => calls.filter((c) => c.startsWith("start"))).toEqual(["start:d1"]);

    // Отпустили над серверной панелью этого же окна: это наша копия, не чужой файл.
    const list = await centerOf(page, "files-list-right");
    await emitTauriEvent(page, "tauri://drag-over", { position: list });
    await expect(page.getByTestId("files-list-right")).not.toHaveAttribute("data-drop-hover", "true");
    await emitTauriEvent(page, "tauri://drag-drop", { paths: ["/tmp/darwaza-drag/a.conf"], position: list });
    await page.mouse.up();
    await page.waitForTimeout(300);
    expect(calls.filter((c) => c.startsWith("tree"))).toEqual([]);

    // Не бросили: ручка остаётся, копии не убраны — можно тянуть снова.
    await emitTauriEvent(page, "files:drag-end", { id: "d1", dropped: false });
    await expect(handle).toBeVisible();
    expect(calls.filter((c) => c.startsWith("discard"))).toEqual([]);

    // Перетаскивание кончилось — чужие файлы панель снова принимает.
    await emitTauriEvent(page, "tauri://drag-drop", { paths: ["/home/tester/new.conf"], position: list });
    await expect.poll(() => calls.filter((c) => c.startsWith("tree"))).toEqual(["tree:/home/tester/new.conf"]);

    // Бросили: полоса уходит, а копии не трогаем — получатель может ещё копировать.
    await pull(page);
    await expect.poll(() => calls.filter((c) => c.startsWith("start"))).toHaveLength(2);
    await emitTauriEvent(page, "files:drag-end", { id: "d1", dropped: true });
    await page.mouse.up();
    await expect(page.getByTestId("files-dragout-right")).toHaveCount(0);
    expect(calls.filter((c) => c.startsWith("discard"))).toEqual([]);
  });

  test("кнопку отпустили слишком рано — подсказка, а не ошибка; крестик убирает копии", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(
      page,
      handlers(calls, {
        prepare: () => drag({ state: "ready", transferred: 2048 }),
        start: () => {
          throw new Error("errors.dragReleased");
        },
      }),
    );
    await openScreen(page);
    await pickBoth(page);
    await page.getByTestId("files-dragout-button-right").click();

    await pull(page);
    await page.mouse.up();
    const bar = page.getByTestId("files-dragout-right");
    await expect(page.getByTestId("files-dragout-hint-right")).toContainText(/sichqoncha/i);
    await expect(bar).toHaveAttribute("data-state", "ready");
    await expect(page.getByTestId("files-dragout-error-right")).toHaveCount(0);

    // После неудачного начала панель снова принимает чужие файлы.
    await emitTauriEvent(page, "tauri://drag-drop", {
      paths: ["/home/tester/new.conf"],
      position: await centerOf(page, "files-list-right"),
    });
    await expect.poll(() => calls.filter((c) => c.startsWith("tree"))).toHaveLength(1);

    await page.getByTestId("files-dragout-close-right").click();
    await expect(bar).toHaveCount(0);
    await expect.poll(() => calls.filter((c) => c.startsWith("discard"))).toEqual(["discard:d1"]);
  });

  test("отказ подготовки виден на языке интерфейса", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(
      page,
      handlers(calls, {
        prepare: () => {
          throw new Error("errors.dragTooLarge");
        },
      }),
    );
    await openScreen(page);
    await pickBoth(page);
    await page.getByTestId("files-dragout-button-right").click();

    const error = page.getByTestId("files-dragout-error-right");
    await expect(error).toBeVisible();
    await expect(error).not.toContainText("errors.");
    await page.getByTestId("files-dragout-close-right").click();
    await expect(page.getByTestId("files-dragout-right")).toHaveCount(0);
    // Подготовки не было — убирать нечего.
    expect(calls.filter((c) => c.startsWith("discard"))).toEqual([]);
  });

  test("конец перетаскивания не пришёл — новое нажатие в окне возвращает приём чужих файлов", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { prepare: () => drag({ state: "ready", transferred: 2048 }) }));
    await openScreen(page);
    await pickBoth(page);
    await page.getByTestId("files-dragout-button-right").click();
    await expect(page.getByTestId("files-dragout-handle-right")).toBeVisible();

    await pull(page);
    await expect.poll(() => calls.filter((c) => c.startsWith("start"))).toEqual(["start:d1"]);
    await page.mouse.up();
    // Событие files:drag-end так и не пришло.
    const list = await centerOf(page, "files-list-right");
    await emitTauriEvent(page, "tauri://drag-drop", { paths: ["/tmp/darwaza-drag/a.conf"], position: list });
    await page.waitForTimeout(300);
    expect(calls.filter((c) => c.startsWith("tree"))).toEqual([]);

    // Нажатие на пустом поле страницы: ничего не выбирает и не открывает.
    await page.getByTestId("sftp-page").click({ position: { x: 3, y: 3 } });
    await emitTauriEvent(page, "tauri://drag-drop", { paths: ["/home/tester/new.conf"], position: list });
    await expect.poll(() => calls.filter((c) => c.startsWith("tree"))).toEqual(["tree:/home/tester/new.conf"]);
    // Ручка на месте: тянуть можно снова.
    await expect(page.getByTestId("files-dragout-handle-right")).toBeVisible();
  });

  test("после удачного броска копии не убираются и при смене сервера", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { prepare: () => drag({ state: "ready", transferred: 2048 }) }));
    await openScreen(page);
    await pickBoth(page);
    await page.getByTestId("files-dragout-button-right").click();
    await pull(page);
    await expect.poll(() => calls.filter((c) => c.startsWith("start"))).toHaveLength(1);
    await emitTauriEvent(page, "files:drag-end", { id: "d1", dropped: true });
    await page.mouse.up();
    await expect(page.getByTestId("files-dragout-right")).toHaveCount(0);

    await page.getByTestId("files-source-right").selectOption("local");
    await expect(page.getByTestId("files-dragout-button-right")).toHaveCount(0);
    await page.waitForTimeout(300);
    expect(calls.filter((c) => c.startsWith("discard"))).toEqual([]);
  });

  test("ручку не тянули и сменили сервер — подготовленные копии убираются", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { prepare: () => drag({ state: "ready", transferred: 2048 }) }));
    await openScreen(page);
    await pickBoth(page);
    await page.getByTestId("files-dragout-button-right").click();
    await expect(page.getByTestId("files-dragout-handle-right")).toBeVisible();

    await page.getByTestId("files-source-right").selectOption("local");
    await expect.poll(() => calls.filter((c) => c.startsWith("discard"))).toEqual(["discard:d1"]);
  });
});
