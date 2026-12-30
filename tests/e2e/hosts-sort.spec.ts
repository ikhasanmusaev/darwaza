import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Сортировка списка серверов и столбец «Последнее подключение».
 * Локаль тестов — uz.
 */
const MINUTE = 60_000;

function host(id: number, name: string, agoMs: number | null) {
  return {
    id, groupId: null, name, hostname: `10.0.0.${id}`, port: 22, username: "root",
    identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
    forwardAgent: false, agentAccess: false, agentSudoRead: null, agentNotes: null,
    keepAliveInterval: 30, description: null, recordMode: "inherit",
    // С запасом в пять секунд: «5 мин» не станет «4 мин» из-за хода теста.
    lastConnectedAt: agoMs === null ? null : new Date(Date.now() - agoMs - 5000).toISOString(),
    createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
  };
}

const NAMES = ["alpha", "mid", "fresh", "zeta"];

async function setup(page: Page, extra: Record<string, (args?: any) => unknown> = {}) {
  // Порядок ядра нарочно не совпадает ни с одной сортировкой.
  const hosts = [
    host(1, "zeta", null),
    host(2, "mid", 120 * MINUTE),
    host(3, "alpha", null),
    host(4, "fresh", 5 * MINUTE),
  ];
  await mockTauriInvoke(page, {
    hosts_list: () => hosts, groups_list: () => [], snippets_list: () => [], identities_list: () => [],
    settings_all: () => ({}), settings_get: () => null, ssh_active_sessions: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    ...extra,
  } as never);
  await page.goto("/hosts");
  await expect(page.getByTestId("host-row")).toHaveCount(4);
}

/** Имена серверов в том порядке, в каком идут строки. */
async function order(page: Page): Promise<string[]> {
  const rows = await page.getByTestId("host-row").allInnerTexts();
  return rows.map((text) => NAMES.find((name) => text.includes(name)) ?? "?");
}

function header(page: Page, key: string) {
  return page.locator("th", { has: page.getByTestId(`hosts-sort-${key}`) });
}

test.describe("сортировка списка серверов", () => {
  test("по умолчанию свежие подключения сверху, не подключавшиеся — внизу по имени; время коротко, точное — в подсказке", async ({ page }) => {
    await setup(page);
    await expect.poll(() => order(page)).toEqual(["fresh", "mid", "alpha", "zeta"]);
    await expect(header(page, "last")).toHaveAttribute("aria-sort", "descending");
    await expect(header(page, "name")).toHaveAttribute("aria-sort", "none");

    const cells = page.getByTestId("host-last-connected");
    await expect(cells.nth(0)).toHaveText("5 daq oldin");
    await expect(cells.nth(1)).toHaveText("2 soat oldin");
    await expect(cells.nth(2)).toHaveText("hech qachon");
    await expect(cells.nth(3)).toHaveText("hech qachon");
    // Точное время — в подсказке, и оно не пустое.
    await expect(cells.nth(0).locator("time")).toHaveAttribute("title", /\d/);
    await expect(cells.nth(2).locator("time")).toHaveCount(0);
  });

  test("щелчок по заголовку сортирует, повторный меняет направление; «никогда» остаётся внизу в обе стороны", async ({ page }) => {
    await setup(page);
    await page.getByTestId("hosts-sort-name").click();
    await expect.poll(() => order(page)).toEqual(["alpha", "fresh", "mid", "zeta"]);
    await expect(header(page, "name")).toHaveAttribute("aria-sort", "ascending");
    await expect(header(page, "last")).toHaveAttribute("aria-sort", "none");

    await page.getByTestId("hosts-sort-name").click();
    await expect.poll(() => order(page)).toEqual(["zeta", "mid", "fresh", "alpha"]);
    await expect(header(page, "name")).toHaveAttribute("aria-sort", "descending");

    // Новый столбец начинает со своего естественного направления: свежие сверху.
    await page.getByTestId("hosts-sort-last").click();
    await expect.poll(() => order(page)).toEqual(["fresh", "mid", "alpha", "zeta"]);
    await page.getByTestId("hosts-sort-last").click();
    await expect(header(page, "last")).toHaveAttribute("aria-sort", "ascending");
    await expect.poll(() => order(page)).toEqual(["mid", "fresh", "alpha", "zeta"]);
  });

  test("заголовок работает с клавиатуры, выбор переживает перезагрузку окна", async ({ page }) => {
    await setup(page);
    await page.getByTestId("hosts-sort-name").focus();
    await page.keyboard.press("Enter");
    await expect.poll(() => order(page)).toEqual(["alpha", "fresh", "mid", "zeta"]);
    await page.keyboard.press("Space");
    await expect.poll(() => order(page)).toEqual(["zeta", "mid", "fresh", "alpha"]);

    await page.reload();
    await expect(page.getByTestId("host-row")).toHaveCount(4);
    await expect(header(page, "name")).toHaveAttribute("aria-sort", "descending");
    await expect.poll(() => order(page)).toEqual(["zeta", "mid", "fresh", "alpha"]);
  });

  test("испорченная запись о сортировке не ломает список: порядок по умолчанию", async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem("hosts.sort", '{"key":"drop table","descending":"yes"}'));
    await setup(page);
    await expect(header(page, "last")).toHaveAttribute("aria-sort", "descending");
    await expect.poll(() => order(page)).toEqual(["fresh", "mid", "alpha", "zeta"]);
  });
});

test.describe("столбец «Статус»", () => {
  const status = (page: Page, name: string) => page.getByTestId("host-row").filter({ hasText: name }).getByTestId("host-status");

  test("проверка выключена: в ячейках прочерк, ядро не спрашивается, у заголовка — переход к настройке с подсветкой", async ({ page }) => {
    const calls: string[] = [];
    await setup(page, {
      hosts_probe: () => { calls.push("probe"); return []; },
      settings_set: () => {},
      // Экран настроек читает своё при открытии.
      "plugin:app|version": () => "0.3.0",
      sync_status: () => ({ endpoint: "", email: "", signedIn: false, pending: 0, lastError: null, cursor: 0 }),
      recordings_list: () => [], recordings_dir: () => "/rec", recordings_total_size: () => 0,
      crash_reports_enabled: () => false, crash_endpoint_get: () => null, crash_reports_list: () => [],
      known_hosts_list: () => [],
    });
    for (const name of NAMES) {
      await expect(status(page, name)).toHaveAttribute("data-status", "off");
      await expect(status(page, name)).toHaveText("—");
    }
    expect(calls).toEqual([]);

    await page.getByTestId("hosts-probe-off").click();
    await expect(page).toHaveURL(/\/settings/);
    await expect(page.getByTestId("hosts-probe")).toBeVisible();
    await expect(page.locator('[data-spotlight="true"]')).toHaveCount(1);
  });

  test("проверка включена: статус от ядра, ссылки у заголовка нет", async ({ page }) => {
    await setup(page, {
      settings_all: () => ({ "hosts.probe": "1" }),
      settings_get: (a: any) => (a?.key === "hosts.probe" ? "1" : null),
      hosts_probe: (a: any) => a.hostIds.map((hostId: number) => ({ hostId, state: hostId === 3 ? "reachable" : hostId === 2 ? "unreachable" : "unknown" })),
    });
    await expect(status(page, "alpha")).toHaveAttribute("data-status", "reachable");
    await expect(status(page, "mid")).toHaveAttribute("data-status", "unreachable");
    await expect(status(page, "zeta")).toHaveAttribute("data-status", "unknown");
    await expect(page.getByTestId("hosts-probe-off")).toHaveCount(0);
  });

  test("открытое подключение — «подключён» при выключенной проверке и без запроса к ядру; сортировка ставит его первым", async ({ page }) => {
    const calls: string[] = [];
    await setup(page, {
      hosts_probe: () => { calls.push("probe"); return []; },
      ssh_connect: () => ({ sessionId: "status-1" }),
      ssh_disconnect: () => {}, ssh_send: () => {}, ssh_resize: () => {},
    });
    await page.getByTestId("host-row").filter({ hasText: "mid" }).getByTestId("host-connect").click();
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "status-1", status: "CONNECTED" });
    await page.getByTestId("library-tab").click();

    await expect(status(page, "mid")).toHaveAttribute("data-status", "connected");
    await expect(status(page, "mid")).toHaveText("ulangan");
    await expect(status(page, "alpha")).toHaveAttribute("data-status", "off");
    expect(calls).toEqual([]);

    await page.getByTestId("hosts-sort-status").click();
    await expect.poll(async () => (await order(page))[0]).toBe("mid");
  });
});
