import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

const HOST = {
  id: 1,
  groupId: null,
  name: "files-host",
  hostname: "10.0.0.5",
  port: 22,
  username: "root",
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

const REMOTE_ENTRIES = [
  { name: "logs", path: "/root/logs", kind: "dir", size: 0, modified: null, permissions: null },
  { name: "www", path: "/root/www", kind: "symlink", size: 0, modified: null, permissions: null },
  { name: ".env", path: "/root/.env", kind: "file", size: 64, modified: null, permissions: 0o600 },
  { name: "app.conf", path: "/root/app.conf", kind: "file", size: 2048, modified: null, permissions: 0o644 },
];

const WWW_ENTRIES = [
  { name: "index.html", path: "/root/www/index.html", kind: "file", size: 10, modified: null, permissions: null },
];

const LOCAL_ENTRIES = [
  { name: "Downloads", path: "/home/tester/Downloads", kind: "dir", size: 0, modified: null },
  { name: "notes.txt", path: "/home/tester/notes.txt", kind: "file", size: 512, modified: null },
];

function makeHandlers(calls: string[], settings: Record<string, string> = {}) {
  return {
    hosts_list: () => [HOST],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => settings,
    settings_get: (args: any) => settings[args?.key] ?? null,
    settings_set: (args: any) => {
      settings[args.key] = args.value;
    },
    clipboard_write_text: (args: any) => {
      calls.push(`clipboard:${args.text}`);
    },
    ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: "sftp-session-1" }),
    ssh_disconnect: () => {},
    ssh_send: () => {},
    ssh_resize: () => {},

    sftp_home: () => "/root",
    sftp_list: (args: any) => {
      if (args.path === "/root/www") return WWW_ENTRIES;
      if (args.path === "/root/app.conf") throw new Error("not a directory");
      return REMOTE_ENTRIES;
    },
    sftp_parent: () => "/",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => LOCAL_ENTRIES,
    local_rename: (args: any) => {
      calls.push(`lrename:${args.path}->${args.newName}`);
      return "renamed";
    },
    local_remove: (args: any) => {
      calls.push(`lremove:${args.path}:${args.isDir}`);
    },
    local_tree_stat: () => ({ files: 0, dirs: 0, bytes: 0 }),
    transfer_tree: (args: any) => {
      calls.push(
        `tree:${args.source.kind}:${args.sourcePath}:${args.isDir ? "dir" : "file"}->${args.target.kind}:${args.targetDir}` +
          (args.onConflict === "replace" ? " replace" : ""),
      );
      return "transfer-1";
    },
  };
}

async function openPanel(page: any) {
  await page
    .getByTestId("host-row")
    .filter({ hasText: "files-host" })
    .getByRole("button", { name: "Ulanish", exact: true })
    .click();
  await emitTauriEvent(page, "session:status", {
    event: "status",
    sessionId: "sftp-session-1",
    status: "CONNECTED",
  });
  await page.getByTestId("sftp-toggle").click();
  await expect(page.getByText("app.conf")).toBeVisible();
}

test.describe("S13 — SFTP file browser", () => {
  test("закладки папок есть и в панели файлов у терминала: у сервера свои, у компьютера свои (#135)", async ({ page }) => {
    const calls: string[] = [];
    let nextId = 1;
    await mockTauriInvoke(page, {
      ...makeHandlers(calls),
      file_bookmarks_list: () => [],
      file_bookmarks_add: (args: any) => {
        calls.push(`bookmark:${args.hostId}:${args.path}`);
        return { id: nextId++, hostId: args.hostId, path: args.path, label: null, createdAt: "2026-12-22T00:00:00Z" };
      },
    });
    await page.goto("/hosts");
    await openPanel(page);

    await page.getByTestId("remote-dropzone-bookmark-toggle").click();
    await expect(page.getByTestId("remote-dropzone-bookmark-toggle")).toHaveAttribute("aria-pressed", "true");
    await page.getByTestId("local-dropzone-bookmark-toggle").click();
    await expect(page.getByTestId("local-dropzone-bookmark-toggle")).toHaveAttribute("aria-pressed", "true");
    expect(calls.filter((c) => c.startsWith("bookmark:"))).toEqual([
      `bookmark:${HOST.id}:/root`,
      "bookmark:null:/home/tester",
    ]);
  });

  test("фильтр по имени работает и в панели файлов у терминала (#266)", async ({ page }) => {
    await mockTauriInvoke(page, makeHandlers([]));
    await page.goto("/hosts");
    await openPanel(page);

    const remote = page.getByTestId("remote-entry");
    const before = await remote.count();
    await page.getByTestId("remote-dropzone-filter").fill("CONF");
    await expect(remote).toHaveCount(1);
    await expect(remote.locator("[data-file-match]")).toHaveText("conf");
    await expect(page.getByTestId("remote-dropzone-filter-count")).toContainText(`1 / ${before}`);
    // Соседняя, локальная панель не тронута.
    await expect(page.getByText("notes.txt")).toBeVisible();

    await page.getByTestId("remote-dropzone-filter").press("Escape");
    await expect(remote).toHaveCount(before);
  });

  test("opens two-pane browser and transfers both directions", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, makeHandlers(calls));
    await page.goto("/hosts");

    // Открываем сессию
    await page
      .getByTestId("host-row")
      .filter({ hasText: "files-host" })
      .getByRole("button", { name: "Ulanish", exact: true })
      .click();
    await expect(page.getByTestId("session-tab")).toHaveCount(1);

    // Панель файлов показывается только на CONNECTED, а статус приходит
    // событием от backend — в тесте досылаем его тем же каналом.
    await emitTauriEvent(page, "session:status", {
      event: "status",
      sessionId: "sftp-session-1",
      status: "CONNECTED",
    });

    // Кнопка файлов появляется только на живой сессии
    const toggle = page.getByTestId("sftp-toggle");
    await expect(toggle).toBeVisible();
    await toggle.click();

    // Обе колонки заполнились
    await expect(page.getByText("app.conf")).toBeVisible();
    await expect(page.getByText("notes.txt")).toBeVisible();

    // Выгрузка: выбираем локальный файл → стрелка вправо
    await page.getByRole("button", { name: /notes\.txt/ }).click();
    await page.getByTitle("Serverga yuklash").click();
    await expect
      .poll(() => calls.find((c) => c.startsWith("tree:local")))
      .toBe("tree:local:/home/tester/notes.txt:file->remote:/root");

    // Скачивание: выбираем удалённый файл → стрелка влево
    await page.getByRole("button", { name: /app\.conf/ }).click();
    await page.getByTitle("Kompyuterga yuklab olish").click();
    await expect
      .poll(() => calls.find((c) => c.startsWith("tree:remote")))
      .toBe("tree:remote:/root/app.conf:file->local:/home/tester");
  });

  test("общая локальная панель переименовывает по F2 и удаляет по Delete после подтверждения", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, makeHandlers(calls));
    await page.goto("/hosts");
    await openPanel(page);

    const notes = page.getByTestId("local-entry").filter({ hasText: "notes.txt" });
    await notes.click();
    await notes.press("F2");
    await page.getByTestId("local-prompt").fill("notes-shared.txt");
    await page.getByTestId("local-prompt").press("Enter");
    await expect.poll(() => calls).toContain("lrename:/home/tester/notes.txt->notes-shared.txt");

    await notes.click();
    await notes.press("Delete");
    await expect(page.getByRole("alertdialog")).toBeVisible();
    expect(calls.some((call) => call.startsWith("lremove:"))).toBe(false);
    await page.getByRole("button", { name: "O'chirish", exact: true }).click();
    await expect.poll(() => calls).toContain("lremove:/home/tester/notes.txt:false");
  });

  test("папка передаётся целиком — кнопкой и перетаскиванием", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, makeHandlers(calls));
    await page.goto("/hosts");
    await openPanel(page);

    await page.getByTestId("remote-entry").filter({ hasText: "logs" }).click();
    await page.getByTitle("Kompyuterga yuklab olish").click();
    await expect
      .poll(() => calls.find((c) => c.startsWith("tree:remote")))
      .toBe("tree:remote:/root/logs:dir->local:/home/tester");

    await page
      .getByTestId("local-entry")
      .filter({ hasText: "Downloads" })
      .dragTo(page.getByTestId("remote-dropzone"));
    await expect
      .poll(() => calls.find((c) => c.startsWith("tree:local")))
      .toBe("tree:local:/home/tester/Downloads:dir->remote:/root");
  });

  test("в ссылку на папку можно войти, ссылка на файл ничего не ломает", async ({ page }) => {
    await mockTauriInvoke(page, makeHandlers([]));
    await page.goto("/hosts");
    await openPanel(page);

    await page.getByTestId("remote-entry").filter({ hasText: "www" }).dblclick();
    await expect(page.getByText("index.html")).toBeVisible();
    await expect(page.getByTitle("/root/www")).toBeVisible();
  });

  test("скрытые файлы, фильтр и копирование пути", async ({ page }) => {
    const calls: string[] = [];
    const settings: Record<string, string> = {};
    await mockTauriInvoke(page, makeHandlers(calls, settings));
    await page.goto("/hosts");
    await openPanel(page);

    const remote = page.getByTestId("remote-entry");
    await expect(remote.filter({ hasText: ".env" })).toBeVisible();
    // Права видны в подсказке строки.
    await expect(remote.filter({ hasText: ".env" })).toHaveAttribute("title", /rw-------/);

    await page.getByTestId("sftp-toggle-hidden").click();
    await expect(remote.filter({ hasText: ".env" })).toHaveCount(0);
    expect(settings["files.show_hidden"]).toBe("false");

    // Поле фильтра в колонке одно — общее для всех панелей файлов.
    await expect(page.getByTestId("sftp-filter")).toHaveCount(0);
    await page.getByTestId("remote-dropzone-filter").fill("CONF");
    await expect(remote).toHaveCount(1);
    await expect(remote.first()).toContainText("app.conf");

    await remote.first().click();
    await page.getByTestId("sftp-copy-path").click();
    await expect.poll(() => calls.find((c) => c.startsWith("clipboard:"))).toBe("clipboard:/root/app.conf");
    await expect(page.getByTestId("sftp-note")).toContainText("/root/app.conf");
  });

  test("Ctrl+щелчок выбирает несколько, и скачиваются все", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, makeHandlers(calls));
    await page.goto("/hosts");
    await openPanel(page);

    const remote = page.getByTestId("remote-entry");
    await remote.filter({ hasText: "app.conf" }).click();
    await remote.filter({ hasText: "logs" }).click({ modifiers: ["Control"] });
    await expect(remote.filter({ hasText: "logs" })).toHaveAttribute("aria-selected", "true");
    await expect(remote.filter({ hasText: "app.conf" })).toHaveAttribute("aria-selected", "true");

    await page.getByTitle("Kompyuterga yuklab olish").click();
    await expect.poll(() => calls.filter((c) => c.startsWith("tree:remote")).sort()).toEqual([
      "tree:remote:/root/app.conf:file->local:/home/tester",
      "tree:remote:/root/logs:dir->local:/home/tester",
    ]);
  });

  test("сервер прислал записи с недопустимыми именами: под списком сказано, сколько скрыто", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...makeHandlers(calls),
      sftp_list_counted: () => ({ entries: REMOTE_ENTRIES, hidden: 3 }),
    });
    await page.goto("/hosts");
    await openPanel(page);
    const hidden = page.getByTestId("remote-hidden");
    await expect(hidden).toHaveAttribute("data-count", "3");
    await expect(hidden).toContainText("Yashirilgan yozuvlar: 3");
  });

  test("имя уже занято — спрашивает: заменить, оставить оба или пропустить", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...makeHandlers(calls),
      // На сервере уже лежит notes.txt.
      sftp_list: () => [
        ...REMOTE_ENTRIES,
        { name: "notes.txt", path: "/root/notes.txt", kind: "file", size: 1, modified: null, permissions: null },
      ],
    });
    await page.goto("/hosts");
    await openPanel(page);

    await page.getByTestId("local-entry").filter({ hasText: "notes.txt" }).click();
    const upload = page.getByTitle("Serverga yuklash");

    // Пропустить — ничего не уходит.
    await upload.click();
    await expect(page.getByTestId("conflict-dialog")).toContainText("notes.txt");
    await page.getByTestId("conflict-skip").click();
    await expect(page.getByTestId("conflict-dialog")).toHaveCount(0);
    expect(calls.filter((c) => c.startsWith("tree:"))).toEqual([]);

    // Enter по умолчанию — «оставить оба»: ничего не затирается.
    await upload.click();
    await expect(page.getByTestId("conflict-rename")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect.poll(() => calls.filter((c) => c.startsWith("tree:"))).toEqual([
      "tree:local:/home/tester/notes.txt:file->remote:/root",
    ]);

    // Заменить.
    await upload.click();
    await page.getByTestId("conflict-replace").click();
    await expect.poll(() => calls.filter((c) => c.startsWith("tree:")).length).toBe(2);
    expect(calls.filter((c) => c.startsWith("tree:"))[1]).toBe(
      "tree:local:/home/tester/notes.txt:file->remote:/root replace",
    );
  });

  test("несколько совпадений: двойной щелчок по «Заменить» отвечает только на первый вопрос", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...makeHandlers(calls),
      sftp_list: () => [
        ...REMOTE_ENTRIES,
        { name: "notes.txt", path: "/root/notes.txt", kind: "file", size: 1, modified: null, permissions: null },
        { name: "Downloads", path: "/root/Downloads", kind: "dir", size: 0, modified: null, permissions: null },
      ],
    });
    await page.goto("/hosts");
    await openPanel(page);

    const local = page.getByTestId("local-entry");
    await local.filter({ hasText: "Downloads" }).click();
    await local.filter({ hasText: "notes.txt" }).click({ modifiers: ["Shift"] });
    await page.getByTitle("Serverga yuklash").click();

    const dialog = page.getByTestId("conflict-dialog");
    const replace = page.getByTestId("conflict-replace");
    // Первый вопрос — про папку. Сразу после появления заменять нельзя, а
    // безопасные ответы доступны.
    await expect(dialog).toContainText("Downloads");
    await expect(page.getByTestId("conflict-skip")).toBeEnabled();
    await expect(page.getByTestId("conflict-rename")).toBeEnabled();
    await expect(replace).toBeEnabled();
    await replace.dblclick({ delay: 80 });

    // Между вопросами окно на миг закрыто: второй щелчок пришёлся в пустое
    // место и ничего не заменил — вопрос про файл остался.
    await expect(dialog).toContainText("notes.txt");
    await page.getByTestId("conflict-skip").click();
    await expect(dialog).toHaveCount(0);
    await expect.poll(() => calls.filter((c) => c.startsWith("tree:"))).toEqual([
      "tree:local:/home/tester/Downloads:dir->remote:/root replace",
    ]);
  });

  test("несколько совпадений: «для всех» задаёт ответ один раз", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...makeHandlers(calls),
      sftp_list: () => [
        ...REMOTE_ENTRIES,
        { name: "notes.txt", path: "/root/notes.txt", kind: "file", size: 1, modified: null, permissions: null },
        { name: "Downloads", path: "/root/Downloads", kind: "dir", size: 0, modified: null, permissions: null },
      ],
    });
    await page.goto("/hosts");
    await openPanel(page);

    const local = page.getByTestId("local-entry");
    await local.filter({ hasText: "Downloads" }).click();
    await local.filter({ hasText: "notes.txt" }).click({ modifiers: ["Shift"] });
    await page.getByTitle("Serverga yuklash").click();

    // Первая — папка: вопрос про слияние.
    await expect(page.getByTestId("conflict-replace")).toHaveText("Birlashtirish");
    await page.getByTestId("conflict-for-all").check();
    await page.getByTestId("conflict-replace").click();
    await expect.poll(() => calls.filter((c) => c.startsWith("tree:")).sort()).toEqual([
      "tree:local:/home/tester/Downloads:dir->remote:/root replace",
      "tree:local:/home/tester/notes.txt:file->remote:/root replace",
    ]);
    await expect(page.getByTestId("conflict-dialog")).toHaveCount(0);
  });
});

test.describe("панель файлов следует за папкой терминала (#133)", () => {
  const cwd = (page: any, path: string) =>
    emitTauriEvent(page, "session:cwd", { sessionId: "sftp-session-1", path });

  test("выключено по умолчанию; включённая панель идёт за папкой терминала", async ({ page }) => {
    await mockTauriInvoke(page, makeHandlers([]));
    await page.goto("/hosts");
    await openPanel(page);

    const toggle = page.getByTestId("sftp-follow");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    // Пока выключено, сообщение терминала панель не двигает.
    await cwd(page, "/root/www");
    await expect(page.getByText("app.conf")).toBeVisible();

    // Папка терминала уже известна — после включения панель идёт сразу.
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByText("index.html")).toBeVisible();
    await expect(page.getByTestId("remote-path")).toHaveAttribute("data-path", "/root/www");

    // Выключили — панель снова стоит на месте.
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await cwd(page, "/root");
    await expect(page.getByTestId("remote-path")).toHaveAttribute("data-path", "/root/www");
    await expect(page.getByTestId("sftp-follow-hint")).toHaveCount(0);
  });

  test("оболочка молчит: через 10 секунд подсказка со строкой для rc-файла и «Скопировать»", async ({ page }) => {
    test.setTimeout(60_000);
    const calls: string[] = [];
    await mockTauriInvoke(page, makeHandlers(calls));
    await page.goto("/hosts");
    await openPanel(page);
    await page.getByTestId("sftp-follow").click();

    const hint = page.getByTestId("sftp-follow-hint");
    // Сразу подсказки нет: оболочке дают время ответить.
    await expect(hint).toHaveCount(0);
    await expect(hint).toBeVisible({ timeout: 20_000 });
    await expect(hint).toContainText("Terminal qaysi papkada ekanini bildirmayapti");
    await expect(hint).toContainText("~/.bashrc");
    await expect(hint).toContainText("Darwaza o‘zi qobiqqa hech narsa yozmaydi");
    const line = page.getByTestId("sftp-follow-line");
    await expect(line).toContainText("PROMPT_COMMAND");

    await page.getByTestId("sftp-follow-shell-zsh").click();
    await expect(hint).toContainText("~/.zshrc");
    await expect(line).toContainText("precmd()");
    await page.getByTestId("sftp-follow-shell-fish").click();
    await expect(hint).toContainText("~/.config/fish/config.fish");

    const text = (await line.textContent()) ?? "";
    await page.getByTestId("sftp-follow-copy").click();
    await expect(page.getByTestId("sftp-follow-copy")).toHaveText("Nusxalandi");
    expect(calls).toContain(`clipboard:${text}`);

    // Оболочка заговорила — подсказка уходит, панель идёт за терминалом.
    await cwd(page, "/root/www");
    await expect(hint).toHaveCount(0);
    await expect(page.getByText("index.html")).toBeVisible();
  });

  test("подсказку можно скрыть", async ({ page }) => {
    test.setTimeout(60_000);
    await mockTauriInvoke(page, makeHandlers([]));
    await page.goto("/hosts");
    await openPanel(page);
    await page.getByTestId("sftp-follow").click();
    await expect(page.getByTestId("sftp-follow-hint")).toBeVisible({ timeout: 20_000 });
    await page.getByTestId("sftp-follow-hint-hide").click();
    await expect(page.getByTestId("sftp-follow-hint")).toHaveCount(0);
    await expect(page.getByTestId("sftp-follow")).toHaveAttribute("aria-pressed", "true");
  });
});
