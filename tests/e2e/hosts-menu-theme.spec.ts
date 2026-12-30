import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

function host(id: number) {
  return {
    id,
    groupId: null,
    name: `srv-${String(id).padStart(2, "0")}`,
    hostname: `10.0.0.${id}`,
    port: 22,
    username: "root",
    identityId: null,
    authMethod: "password",
    color: null,
    icon: null,
    jumpHostId: null,
    forwardAgent: false,
    agentAccess: false,
    agentSudoRead: null,
    agentNotes: null,
    keepAliveInterval: 30,
    description: null,
    lastConnectedAt: null,
    createdAt: "2026-07-27T00:00:00Z",
    updatedAt: "2026-07-27T00:00:00Z",
  };
}

interface State {
  hosts: ReturnType<typeof host>[];
  settings: Record<string, string>;
}

async function start(page: Page, count: number): Promise<State> {
  const state: State = {
    // Первому серверу открыт доступ агента: в его меню есть и «Доверие на время».
    hosts: Array.from({ length: count }, (_, i) => ({ ...host(i + 1), agentAccess: i === 0 })),
    settings: {},
  };
  await mockTauriInvoke(page, {
    hosts_list: () => state.hosts,
    hosts_probe: (args: any) => args.hostIds.map((hostId: number) => ({ hostId, state: "unknown" })),
    hosts_remove: (args: any) => {
      state.hosts = state.hosts.filter((h) => h.id !== args.id);
    },
    connection_logs_list: () => [],
    connection_history: () => [],
    host_unlinked_recordings: () => [],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => state.settings,
    settings_get: (args: any) => state.settings[args?.key] ?? null,
    settings_set: (args: any) => {
      state.settings[args.key] = args.value;
    },
    ssh_active_sessions: () => [],
    agent_plans_pending: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    sync_status: () => ({ endpoint: "", email: "", signedIn: false, pending: 0, lastError: null, cursor: 0 }),
    crash_reports_enabled: () => false,
    crash_endpoint_get: () => null,
    crash_reports_list: () => [],
  } as never);
  await page.goto("/hosts");
  await expect(page.getByTestId("host-row")).toHaveCount(count);
  return state;
}

test.describe("меню «⋯» в списке серверов", () => {
  test("у последней строки короткого списка меню целиком в окне и пункты нажимаются", async ({ page }) => {
    await start(page, 3);
    const last = page.getByTestId("host-row").last();
    await last.getByTestId("host-actions-menu").click();

    const menu = page.getByTestId("host-actions-list");
    await expect(menu).toBeVisible();
    await expect(menu).toBeInViewport({ ratio: 1 });
    await expect(page.getByTestId("host-menu-delete")).toBeInViewport({ ratio: 1 });
    // В меню остались только короткие действия: всё о сервере — на его странице.
    await expect(menu.getByRole("menuitem")).toHaveCount(1);

    await page.getByTestId("host-menu-delete").click();
    await expect(menu).toHaveCount(0);
    await page.getByRole("alertdialog").getByRole("button", { name: "O'chirish", exact: true }).click();
    await expect(page.getByTestId("host-row")).toHaveCount(2);
  });

  test("у нижнего края окна меню не выходит за окно; «Управление» открывает страницу сервера с историей", async ({ page }) => {
    await start(page, 30);
    const last = page.getByTestId("host-row").last();
    const trigger = last.getByTestId("host-actions-menu");
    await trigger.scrollIntoViewIfNeeded();
    await trigger.click();

    const menu = page.getByTestId("host-actions-list");
    await expect(menu).toBeVisible();
    await expect(menu).toBeInViewport({ ratio: 1 });

    // Не поместилось под кнопкой — значит, раскрылось над ней.
    const t = (await trigger.boundingBox())!;
    const m = (await menu.boundingBox())!;
    const viewport = page.viewportSize()!;
    if (t.y + t.height + 4 + m.height > viewport.height) {
      expect(m.y + m.height).toBeLessThanOrEqual(t.y + 1);
    }

    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
    await last.getByTestId("host-manage").click();
    await expect(page).toHaveURL(/\/hosts\/30\/manage$/);
    await page.getByTestId("host-hub-tab-history").click();
    await expect(page.getByRole("heading", { name: "Ulanish tarixi" })).toBeVisible();
  });

  test("закрывается по Esc, щелчку мимо и прокрутке", async ({ page }) => {
    await start(page, 30);
    const trigger = page.getByTestId("host-row").first().getByTestId("host-actions-menu");
    const menu = page.getByTestId("host-actions-list");

    await trigger.click();
    await expect(menu).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);

    await trigger.click();
    await expect(menu).toBeVisible();
    // Щелчки мимо библиотека слушает не с самого показа, а со следующей задачи
    // (setTimeout 0). Наша встаёт в очередь за ней.
    await page.evaluate(() => new Promise((done) => setTimeout(done, 0)));
    // В угол шапки: в середине теперь стоят кнопки сортировки и ссылка на настройку проверки.
    await page.getByTestId("hosts-table").locator("thead").click({ position: { x: 4, y: 4 } });
    await expect(menu).toHaveCount(0);

    await trigger.click();
    await expect(menu).toBeVisible();
    const box = (await page.getByTestId("hosts-table").boundingBox())!;
    await page.mouse.move(box.x + 200, box.y + 200);
    await page.mouse.wheel(0, 400);
    await expect(menu).toHaveCount(0);
  });

  test("работает с клавиатуры", async ({ page }) => {
    await start(page, 3);
    const trigger = page.getByTestId("host-row").first().getByTestId("host-actions-menu");
    await trigger.focus();
    await page.keyboard.press("Enter");

    await expect(page.getByTestId("host-actions-list")).toBeVisible();
    await expect(page.getByTestId("host-menu-trust")).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("host-menu-delete")).toBeFocused();
    await page.keyboard.press("End");
    await expect(page.getByTestId("host-menu-delete")).toBeFocused();

    await page.keyboard.press("Escape");
    await expect(page.getByTestId("host-actions-list")).toHaveCount(0);
    await expect(trigger).toBeFocused();
    // Enter в меню не должен был подключить к серверу.
    await expect(page.getByTestId("session-tab")).toHaveCount(0);

    await trigger.focus();
    await page.keyboard.press("Enter");
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("alertdialog")).toBeVisible();
  });
});

test.describe("тема в боковой панели", () => {
  test("переключает тему, сохраняет её и совпадает с «Настройками»", async ({ page }) => {
    const state = await start(page, 1);
    const html = page.locator("html");
    const dark = page.getByTestId("sidebar-theme-dark");
    const light = page.getByTestId("sidebar-theme-light");

    await expect(page.getByTestId("sidebar-theme")).toHaveAttribute("aria-label", "Mavzu");
    await expect(html).toHaveClass(/(^|\s)dark(\s|$)/);
    await expect(dark).toHaveAttribute("aria-checked", "true");
    await expect(light).toHaveAttribute("aria-checked", "false");

    await light.click();
    await expect(html).not.toHaveClass(/(^|\s)dark(\s|$)/);
    await expect(light).toHaveAttribute("aria-checked", "true");
    expect(state.settings["app.theme"]).toBe("light");

    // В «Настройках» выбран тот же вариант.
    await page.getByRole("complementary").getByRole("button", { name: "Sozlamalar" }).click();
    await page.getByRole("button", { name: "Ko'rinish", exact: true }).click();
    await expect(page.getByTestId("settings-theme-light")).toBeChecked();

    // Сменили в «Настройках» — переключатель в панели показывает то же.
    await page.getByTestId("settings-theme-dark").check();
    await expect(dark).toHaveAttribute("aria-checked", "true");
    await expect(html).toHaveClass(/(^|\s)dark(\s|$)/);

    // И обратно: сменили в панели при открытых «Настройках».
    await light.click();
    await expect(page.getByTestId("settings-theme-light")).toBeChecked();
  });

  test("стрелки переключают вариант и переносят фокус", async ({ page }) => {
    const state = await start(page, 1);
    const dark = page.getByTestId("sidebar-theme-dark");
    const light = page.getByTestId("sidebar-theme-light");

    await dark.focus();
    await page.keyboard.press("ArrowRight");
    await expect(light).toBeFocused();
    await expect(light).toHaveAttribute("aria-checked", "true");
    expect(state.settings["app.theme"]).toBe("light");

    await page.keyboard.press("ArrowLeft");
    await expect(dark).toBeFocused();
    await expect(dark).toHaveAttribute("aria-checked", "true");
  });

  test("строка состояния синхронизации открывает раздел «Аккаунт» в настройках", async ({ page }) => {
    await start(page, 1);
    const status = page.getByTestId("local-mode-status");
    await expect(status).toContainText("Lokal rejim");

    await status.click();
    await expect(page).toHaveURL(/\/settings\?section=account$/);
    await expect(page.getByTestId("sync-section")).toBeVisible();

    // Ушли в другой раздел — та же строка возвращает в «Аккаунт».
    await page.getByRole("button", { name: "Ko'rinish", exact: true }).click();
    await expect(page.getByTestId("sync-section")).toBeHidden();
    await expect(page.getByTestId("settings-theme-dark")).toBeVisible();
    await status.click();
    await expect(page.getByTestId("sync-section")).toBeVisible();

    // С клавиатуры — тоже.
    await page.getByRole("button", { name: "Ko'rinish", exact: true }).click();
    await status.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("sync-section")).toBeVisible();
  });
});
