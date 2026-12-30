import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Поиск по имени в подпапках на экране файлов. Ищет ядро: окно запускает
 * поиск, складывает пачки из `files://search`, показывает ход и пределы и
 * переходит к найденному. Локаль тестов — uz.
 */
const HOST = {
  id: 1, groupId: null, name: "files-host", hostname: "203.0.113.10", port: 22, username: "deploy",
  identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
  keepAliveInterval: 30, description: null, lastConnectedAt: null,
  createdAt: "2026-07-27T00:00:00Z", updatedAt: "2026-07-27T00:00:00Z",
};

const entry = (dir: string, name: string, kind = "file") => ({
  name, path: `${dir}/${name}`, kind, size: 10, modified: 1_780_000_000,
  permissions: kind === "dir" ? 0o40755 : 0o100644, owner: "deploy", group: "deploy",
});
const REMOTE = [entry("/srv", "logs", "dir"), entry("/srv", "app.conf"), entry("/srv", "bare.bin")];
const LOGS = [entry("/srv/logs", "access.log"), entry("/srv/logs", "nginx.log"), entry("/srv/logs", "old", "dir")];

interface State {
  /** Запущенные поиски: по ним тест узнаёт `opId`, который придумало окно. */
  started: any[];
  cancelled: string[];
  lists: string[];
  logs: any[];
}
const fresh = (): State => ({ started: [], cancelled: [], lists: [], logs: LOGS });

async function openScreen(page: Page, state: State, settings: Record<string, string> = {}) {
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST], groups_list: () => [], snippets_list: () => [],
    settings_all: () => settings, settings_get: () => null, settings_set: () => {}, ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    sftp_edit_list: () => [],
    sftp_connect: () => ({ sessionId: "files-session-1" }),
    ssh_disconnect: () => {},
    sftp_home: () => "/srv",
    sftp_list: (args: any) => {
      state.lists.push(args.path);
      return args.path === "/srv/logs" ? state.logs : REMOTE;
    },
    sftp_parent: () => "/",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => [entry("/home/tester", "notes.txt")],
    files_search: (args: any) => { state.started.push(args); },
    files_search_cancel: (args: any) => { state.cancelled.push(args.opId); return true; },
  } as never);
  await page.goto("/hosts");
  await page.getByTestId("sidebar-sftp").click();
  await page.getByTestId("files-source-right").selectOption("host:1");
  await emitTauriEvent(page, "session:status", { event: "status", sessionId: "files-session-1", status: "CONNECTED" });
  await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
}

/** Открыть поиск в правой панели и запустить его; вернуть `opId` окна. */
async function startSearch(page: Page, state: State, query: string): Promise<string> {
  const before = state.started.length;
  if (!(await page.getByTestId("files-search-right").isVisible())) await page.getByTestId("files-search-open-right").click();
  await page.getByTestId("files-search-input-right").fill(query);
  await page.getByTestId("files-search-start-right").click();
  await expect.poll(() => state.started.length).toBe(before + 1);
  return state.started[before].opId;
}

const found = (path: string, kind = "file", size = 2048) => ({ path, name: path.split("/").pop()!, kind, size });
function searchEvent(opId: string, extra: Record<string, unknown> = {}) {
  return { opId, found: [], scanned: 0, skipped: 0, done: false, truncated: null, error: null, cancelled: false, ...extra };
}
const send = (page: Page, opId: string, extra: Record<string, unknown> = {}) =>
  emitTauriEvent(page, "files://search", searchEvent(opId, extra));

const results = (page: Page) => page.getByTestId("files-search-result-right");

test.describe("поиск по имени в подпапках", () => {
  test("поиск уходит ядру с папкой панели; пачки складываются, ход виден, чужие события не мешают", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state);
    await page.getByTestId("files-search-open-right").click();
    await expect(page.getByTestId("files-search-input-right")).toBeFocused();
    // До запуска сказано, где будет поиск.
    await expect(page.getByTestId("files-search-where-right")).toContainText("/srv");
    // Пустой запрос искать нечем.
    await expect(page.getByTestId("files-search-start-right")).toBeDisabled();

    const opId = await startSearch(page, state, "  log ");
    expect(state.started[0]).toMatchObject({
      source: { kind: "remote", sessionId: "files-session-1" },
      root: "/srv",
      query: "log",
      options: { caseSensitive: false, includeHidden: true },
    });
    // Скрытые файлы показаны (так по умолчанию) — значит, и просматриваются.
    await expect(page.getByTestId("files-search-hidden-right")).toHaveCount(0);
    // Ссылки на папки не обходятся никогда — сказано всегда.
    await expect(page.getByTestId("files-search-links-right")).toBeVisible();

    await send(page, opId, { found: [found("/srv/logs", "dir", 0), found("/srv/logs/access.log")], scanned: 40 });
    await send(page, "search-other-1", { found: [found("/etc/passwd")], scanned: 9000 });
    await expect(results(page)).toHaveCount(2);
    await expect(page.getByTestId("files-search-status-right")).toContainText("40");
    await expect(page.getByTestId("files-search-stop-right")).toBeVisible();

    // Последнее событие несёт последнюю пачку.
    await send(page, opId, { found: [found("/srv/logs/old/nginx.log")], scanned: 120, done: true });
    await expect(results(page)).toHaveCount(3);
    await expect(results(page).nth(2)).toContainText("logs/old");
    await expect(page.getByTestId("files-search-status-right")).toContainText("120");
    await expect(page.getByTestId("files-search-start-right")).toBeVisible();
    await expect(page.getByTestId("files-search-limit-right")).toHaveCount(0);
  });

  test("строка про имена с точки идёт за тем, как искали, а не за нынешней настройкой", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state, { "files.show_hidden": "false" });
    let opId = await startSearch(page, state, "log");
    expect(state.started[0].options.includeHidden).toBe(false);
    await send(page, opId, { scanned: 20, done: true });
    await expect(page.getByTestId("files-search-hidden-right")).toBeVisible();
    // Скрытые включили уже после поиска: прежний итог от этого полнее не стал.
    await page.getByTestId("files-hidden-right").click();
    await expect(page.getByTestId("files-hidden-right")).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("files-search-hidden-right")).toBeVisible();

    opId = await startSearch(page, state, "log");
    expect(state.started[1].options.includeHidden).toBe(true);
    await send(page, opId, { scanned: 25, done: true });
    await expect(page.getByTestId("files-search-hidden-right")).toHaveCount(0);
    await expect(page.getByTestId("files-search-links-right")).toBeVisible();
  });

  test("«Остановить» отменяет поиск по его номеру; итог говорит, что просмотрено не всё", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state);
    const opId = await startSearch(page, state, "log");
    await send(page, opId, { found: [found("/srv/logs/access.log")], scanned: 300 });
    await page.getByTestId("files-search-stop-right").click();
    await expect.poll(() => state.cancelled).toEqual([opId]);
    await send(page, opId, { scanned: 310, done: true, cancelled: true });
    await expect(page.getByTestId("files-search-cancelled-right")).toContainText("hammasi ko'rilmadi");
    // Найденное до остановки остаётся.
    await expect(results(page)).toHaveCount(1);
  });

  test("предел назван числом, пропущенные папки посчитаны; ничего не найдено — сказано прямо", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state);
    let opId = await startSearch(page, state, "log");
    await send(page, opId, { found: [found("/srv/logs/access.log")], scanned: 50_000, skipped: 3, done: true, truncated: "scanned" });
    const limit = page.getByTestId("files-search-limit-right");
    await expect(limit).toHaveAttribute("data-limit", "scanned");
    await expect(limit).toContainText("50000");
    await expect(page.getByTestId("files-search-skipped-right")).toContainText("3");

    // Новый поиск стирает прежний итог.
    opId = await startSearch(page, state, "zzz");
    await expect(results(page)).toHaveCount(0);
    await expect(limit).toHaveCount(0);
    await send(page, opId, { scanned: 12, done: true });
    await expect(page.getByTestId("files-search-empty-right")).toContainText("zzz");
  });

  test("не открылась сама папка — видна ошибка, а не «ничего не найдено»", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state);
    const opId = await startSearch(page, state, "log");
    await send(page, opId, { done: true, error: "errors.saveFailed" });
    await expect(page.getByTestId("files-search-error-right")).toContainText("Saqlab bo‘lmadi");
    await expect(page.getByTestId("files-search-empty-right")).toHaveCount(0);
  });

  test("щелчок по найденному открывает его папку и встаёт на запись; поиск с результатами можно открыть снова", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state);
    const opId = await startSearch(page, state, "nginx");
    await send(page, opId, { found: [found("/srv/logs/nginx.log")], scanned: 20, done: true });
    await results(page).first().click();

    await expect(page.getByTestId("files-search-right")).toBeHidden();
    expect(state.lists).toContain("/srv/logs");
    const row = page.getByTestId("files-entry-right").filter({ hasText: "nginx.log" });
    await expect(row).toHaveAttribute("aria-selected", "true");

    await page.getByTestId("files-search-open-right").click();
    await expect(results(page)).toHaveCount(1);
  });

  test("найденного уже нет в папке — поиск остаётся на экране и говорит об этом", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state);
    const opId = await startSearch(page, state, "nginx");
    await send(page, opId, { found: [found("/srv/logs/nginx.log")], scanned: 20, done: true });
    state.logs = [entry("/srv/logs", "access.log")];
    await results(page).first().click();
    await expect(page.getByTestId("files-search-notice-right")).toContainText("nginx.log");
    await expect(page.getByTestId("files-search-right")).toBeVisible();
  });

  test("Esc при идущем поиске останавливает его, без поиска — закрывает панель", async ({ page }) => {
    const state = fresh();
    await openScreen(page, state);
    const opId = await startSearch(page, state, "log");
    await page.getByTestId("files-search-input-right").press("Escape");
    await expect.poll(() => state.cancelled).toEqual([opId]);
    await expect(page.getByTestId("files-search-right")).toBeVisible();
    await send(page, opId, { done: true, cancelled: true });
    await page.getByTestId("files-search-input-right").press("Escape");
    await expect(page.getByTestId("files-search-right")).toBeHidden();
    await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
  });
});
