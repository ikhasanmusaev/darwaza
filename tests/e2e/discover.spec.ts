import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, showWhatsNewOnStart } from "./helpers";

/**
 * Находимость: «Что нового» после обновления, страница «Возможности», точки
 * «новое» и поиск возможностей и настроек в Ctrl+K. Локаль тестов — uz.
 */
const HOST = {
  id: 1, groupId: null, name: "web-1", hostname: "10.0.0.9", port: 22, username: "root",
  identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
  forwardAgent: false, agentAccess: false, agentSudoRead: null, agentNotes: null,
  keepAliveInterval: 30, description: null, recordMode: "inherit",
  lastConnectedAt: null, osId: null, avatar: null,
  createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
};

async function start(page: Page, options: { hosts?: unknown[]; path?: string } = {}) {
  await mockTauriInvoke(page, {
    hosts_list: () => options.hosts ?? [HOST],
    hosts_probe: (a: any) => a.hostIds.map((hostId: number) => ({ hostId, state: "unknown" })),
    groups_list: () => [], snippets_list: () => [], identities_list: () => [],
    settings_all: () => ({}), settings_get: () => null, settings_set: () => {},
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    sync_status: () => ({ endpoint: "", email: "", signedIn: false, pending: 0, lastError: null, cursor: 0 }),
    recordings_list: () => [], recordings_dir: () => "/rec", recordings_total_size: () => 0,
    crash_reports_enabled: () => false, crash_endpoint_get: () => null, crash_reports_list: () => [],
    known_hosts_list: () => [],
    sftp_edit_list: () => [],
    local_home: () => "/home/tester", local_parent: () => "/home", local_list: () => [],
  } as never);
  await page.goto(options.path ?? "/hosts");
}

const whatsNew = (page: Page) => page.getByTestId("whats-new");

test.describe("«Что нового»", () => {
  test("после обновления показывается само один раз; закрыли — при следующем запуске его нет", async ({ page }) => {
    showWhatsNewOnStart(page);
    await start(page);
    await expect(whatsNew(page)).toBeVisible();
    await expect(whatsNew(page)).toContainText("0.3.0");
    // В списке только новинки этой версии, не весь каталог.
    await expect(page.getByTestId("whats-new-item")).toHaveCount(13);
    await page.getByTestId("whats-new-ok").click();
    await expect(whatsNew(page)).toHaveCount(0);

    await page.reload();
    await expect(page.getByTestId("host-row")).toHaveCount(1);
    await expect(whatsNew(page)).toHaveCount(0);
  });

  test("на чистой установке (серверов нет) само не показывается", async ({ page }) => {
    showWhatsNewOnStart(page);
    await start(page, { hosts: [] });
    await expect(page.getByTestId("nav-features")).toBeVisible();
    await expect(whatsNew(page)).toHaveCount(0);
  });

  test("«Показать» открывает экран и подсвечивает место", async ({ page }) => {
    showWhatsNewOnStart(page);
    await start(page);
    await whatsNew(page).locator('[data-feature="recordings"]').getByTestId("whats-new-show").click();
    await expect(whatsNew(page)).toHaveCount(0);
    await expect(page).toHaveURL(/\/settings/);
    // Флажок мал — подсвечивается его строка.
    await expect(page.locator('[data-spotlight="true"]')).toHaveCount(1);
    await expect(page.locator('[data-spotlight="true"]').getByTestId("record-all")).toBeVisible();
  });

  test("открывается из «Настройки → О программе»", async ({ page }) => {
    await start(page, { path: "/settings?section=about" });
    await expect(whatsNew(page)).toHaveCount(0);
    await page.getByTestId("whats-new-open").click();
    await expect(whatsNew(page)).toBeVisible();
    await page.getByTestId("whats-new-all").click();
    await expect(page.getByTestId("features-page")).toBeVisible();
  });
});

test.describe("«Возможности» и точки «новое»", () => {
  test("страница перечисляет возможности; «Перейти» ведёт на место и подсвечивает его", async ({ page }) => {
    await start(page);
    await page.getByTestId("nav-features").click();
    await expect(page.getByTestId("features-page")).toBeVisible();
    await expect(page.getByTestId("feature-card")).toHaveCount(18);
    // Настройки на страницу не попадают — они только в поиске.
    await expect(page.locator('[data-testid="feature-card"][data-feature="theme"]')).toHaveCount(0);

    await page.locator('[data-testid="feature-card"][data-feature="hostManage"]').getByTestId("feature-go").click();
    await expect(page).toHaveURL(/\/hosts$/);
    await expect(page.getByTestId("host-manage")).toHaveAttribute("data-spotlight", "true");
  });

  test("точка у «Возможностей» горит, пока есть неоткрытые новинки, и гаснет, когда открыты все", async ({ page }) => {
    await start(page);
    const dot = page.getByTestId("nav-features").getByTestId("new-dot");
    await expect(dot).toHaveCount(1);

    await page.getByTestId("nav-features").click();
    const fresh = page.locator('[data-testid="feature-card"]').filter({ has: page.getByTestId("feature-new") });
    await expect(fresh).toHaveCount(13);
    // Открыли одну новинку — её точка гаснет, общая ещё горит.
    await fresh.first().getByTestId("feature-go").click();
    await page.getByTestId("nav-features").click();
    await expect(page.getByTestId("features-page").getByTestId("new-dot")).toHaveCount(12);
    await expect(dot).toHaveCount(1);

    for (let left = 12; left > 0; left -= 1) {
      await page.getByTestId("features-page").locator('[data-testid="feature-card"]').filter({ has: page.getByTestId("new-dot") }).first().getByTestId("feature-go").click();
      await page.getByTestId("nav-features").click();
      await expect(page.getByTestId("features-page").getByTestId("new-dot")).toHaveCount(left - 1);
    }
    await expect(dot).toHaveCount(0);
    // Погасшее остаётся погасшим после перезапуска.
    await page.reload();
    await expect(page.getByTestId("nav-features")).toBeVisible();
    await expect(page.getByTestId("nav-features").getByTestId("new-dot")).toHaveCount(0);
  });
});

test.describe("поиск возможностей и настроек в Ctrl+K", () => {
  async function openPalette(page: Page) {
    await expect(page.getByTestId("host-row")).toHaveCount(1);
    await page.keyboard.press("Control+k");
    const input = page.locator('[role="dialog"] input[type="text"]');
    await expect(input).toBeFocused();
    return input;
  }

  test("настройка находится обычным словом, которого нет в её названии, и открывается с подсветкой", async ({ page }) => {
    await start(page);
    const input = await openPalette(page);
    // «tema» — слово из списка слов настройки; в названии стоит «Mavzu».
    await input.fill("tema");
    const item = page.locator('[role="dialog"]').getByText("Mavzu: yorug' yoki qorong'i");
    await expect(item).toBeVisible();
    await item.click();
    await expect(page).toHaveURL(/\/settings/);
    // Переключатель мал — подсвечивается его строка.
    await expect(page.locator('[data-spotlight="true"]')).toHaveCount(1);
    await expect(page.locator('[data-spotlight="true"]').getByTestId("settings-theme-dark")).toHaveCount(1);
  });

  test("возможность сервера находится по слову и ведёт к кнопке «Управление»", async ({ page }) => {
    await start(page);
    const input = await openPalette(page);
    await input.fill("ufw");
    const item = page.locator('[role="dialog"]').getByText("Himoya", { exact: true });
    await expect(item).toBeVisible();
    await item.click();
    await expect(page.getByTestId("host-manage")).toHaveAttribute("data-spotlight", "true");
  });
});
