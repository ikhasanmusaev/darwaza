import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * Вкладка «Атаки на сервер» на странице сервера: журнал входов SSH.
 * Проверку запускает человек; «проверить не удалось» не выглядит нулём;
 * вход с нового адреса стоит первым. Локаль тестов — uz.
 */
const HOST = {
  id: 1, groupId: null, name: "web-1", hostname: "10.0.0.1", port: 22, username: "root",
  identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
  forwardAgent: false, agentAccess: false, agentSudoRead: null, agentNotes: null,
  keepAliveInterval: 30, description: null, recordMode: "inherit",
  lastConnectedAt: null, osId: null, avatar: null,
  createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
};

const NOW = Math.floor(Date.now() / 1000);
const DAY = 86_400;

function summary(extra: Record<string, unknown> = {}) {
  const hourly = Array.from({ length: 168 }, (_, i) => (i % 7) * 3);
  return {
    status: "ok", failed24h: 412, failed7d: 2870, hourly,
    topAddresses: [{ ip: "198.51.100.7", count: 900 }, { ip: "203.0.113.99", count: 410 }],
    topNames: [{ name: "root", count: 1500 }, { name: "admin", count: 300 }],
    accepted: [
      { time: NOW - 3600, user: "root", ip: "192.0.2.10", method: "publickey", isNew: false },
      { time: NOW - 600, user: "deploy", ip: "198.51.100.200", method: "password", isNew: true },
    ],
    blocker: { kind: "fail2ban", active: true, banned: 12 },
    coverage: { from: NOW - 9 * DAY, to: NOW, linesRead: 15_000, linesUnparsed: 0, truncated: false },
    notChecked: [], lastb: null, firstCheck: false, checkedAt: NOW, ...extra,
  };
}

interface Core {
  calls: string[];
  scan: (password: string | null, full: boolean) => unknown;
  /** Каталог мер «Защиты»; не задан — «Блокировать перебор» в нём есть. */
  catalog?: unknown[];
}

async function open(page: Page, core: Core) {
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST],
    hosts_probe: (a: any) => a.hostIds.map((hostId: number) => ({ hostId, state: "unknown" })),
    groups_list: () => [], snippets_list: () => [], identities_list: () => [],
    settings_all: () => ({}), settings_get: () => null, settings_set: () => {},
    ssh_active_sessions: () => [],
    // Каталог мер: по умолчанию «Блокировать перебор» в нём есть.
    protect_catalog: () => core.catalog ?? [
      { id: "bruteforce", number: "П5", titleKey: "protect.protocol.bruteforce", canLockOut: false, order: 5, measures: [] },
    ],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    attacks_scan: () => { core.calls.push("scan"); return core.scan(null, false); },
    attacks_scan_full: (a: any) => {
      const password = a.sudoPassword ?? null;
      core.calls.push(`full:${password}`);
      return core.scan(password, true);
    },
    attacks_confirm_logins: (a: any) => {
      core.calls.push(`confirm:${a.hostId}:${a.logins.map((pair: string[]) => pair.join("@")).join(",")}`);
    },
  } as never);
  await page.goto("/hosts/1/attacks");
  await expect(page.getByTestId("attacks-page")).toBeVisible();
}

test.describe("страница сервера: «Атаки на сервер»", () => {
  test("вкладка сама сервер не читает; после кнопки — счётчики, период журнала и блокировка", async ({ page }) => {
    const core: Core = { calls: [], scan: () => summary() };
    await open(page, core);

    await expect(page.getByTestId("host-hub-tab-attacks")).toHaveAttribute("aria-current", "page");
    await expect(page.getByTestId("server-says")).toBeVisible();
    await expect(page.getByTestId("attacks-idle")).toBeVisible();
    expect(core.calls).toEqual([]);

    await page.getByTestId("attacks-scan").click();
    await expect(page.getByTestId("attacks-failed-24h")).toContainText("412");
    await expect(page.getByTestId("attacks-failed-7d")).toContainText("2870");
    await expect(page.getByTestId("attacks-coverage")).toBeVisible();
    await expect(page.getByTestId("attacks-coverage-short")).toHaveCount(0);
    await expect(page.getByTestId("attacks-hourly").locator("span")).toHaveCount(168);
    await expect(page.getByTestId("attacks-addresses")).toContainText("198.51.100.7");
    await expect(page.getByTestId("attacks-names")).toContainText("admin");
    await expect(page.getByTestId("attacks-blocker")).toHaveAttribute("data-kind", "fail2ban");
    await expect(page.getByTestId("attacks-banned")).toContainText("12");
    await expect(page.getByTestId("attacks-status")).toHaveCount(0);
    await expect(page.getByTestId("attacks-not-checked")).toHaveCount(0);
    expect(core.calls).toEqual(["scan"]);
    // Агента на экране нет, как и установки отсюда.
    await expect(page.getByTestId("attacks-page").getByRole("link")).toHaveCount(0);
  });

  test("вход с нового адреса стоит отдельным блоком; подтверждение — через окно с перечнем и замком, уходят только показанные пары", async ({ page }) => {
    const core: Core = { calls: [], scan: () => summary() };
    await open(page, core);
    await page.getByTestId("attacks-scan").click();

    const fresh = page.getByTestId("attacks-new-logins");
    await expect(fresh.getByTestId("attacks-new-login")).toHaveCount(1);
    await expect(fresh).toContainText("198.51.100.200");
    await expect(page.getByTestId("attacks-accepted")).not.toContainText("198.51.100.200");

    // Кнопка в блоке только открывает окно: фокус на «Отмена», Enter не подтверждает.
    await page.getByTestId("attacks-confirm-open").click();
    const dialog = page.getByTestId("attacks-confirm-dialog");
    await expect(dialog.getByTestId("attacks-confirm-item")).toHaveCount(1);
    await expect(dialog.getByTestId("attacks-confirm-item")).toContainText("198.51.100.200");
    await expect(dialog.getByTestId("attacks-confirm-cancel")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(dialog).toHaveCount(0);
    expect(core.calls).toEqual(["scan"]);
    await expect(fresh).toBeVisible();

    await page.getByTestId("attacks-confirm-open").click();
    const confirm = page.getByTestId("attacks-confirm-confirm");
    await expect(confirm).toHaveAttribute("aria-disabled", "false");
    await confirm.click();

    await expect(fresh).toHaveCount(0);
    await expect(page.getByTestId("attacks-accepted")).toContainText("198.51.100.200");
    expect(core.calls).toEqual(["scan", "confirm:1:deploy@198.51.100.200"]);
  });

  test("первая проверка: сказано, что нынешние адреса записаны как известные", async ({ page }) => {
    const accepted = [{ time: NOW - 600, user: "root", ip: "192.0.2.10", method: "publickey", isNew: false }];
    const core: Core = { calls: [], scan: () => summary({ firstCheck: true, accepted }) };
    await open(page, core);
    await page.getByTestId("attacks-scan").click();
    await expect(page.getByTestId("attacks-first-check")).toBeVisible();
    await expect(page.getByTestId("attacks-new-logins")).toHaveCount(0);
  });

  test("записей нет — это «проверить не удалось», а не ноль: счётчиков нет, причины перечислены", async ({ page }) => {
    const core: Core = {
      calls: [],
      scan: () => summary({
        status: "noRecords", failed24h: 0, failed7d: 0, accepted: [], topAddresses: [], topNames: [],
        blocker: { kind: "unknown", active: false, banned: null },
        coverage: { from: null, to: null, linesRead: 0, linesUnparsed: 0, truncated: false },
        notChecked: ["journal:no_rights", "auth.log:no_source", "blocker:odd-reason"],
      }),
    };
    await open(page, core);
    await page.getByTestId("attacks-scan").click();

    await expect(page.getByTestId("attacks-status")).toHaveAttribute("data-status", "noRecords");
    await expect(page.getByTestId("attacks-failed-24h")).toHaveCount(0);
    await expect(page.getByTestId("attacks-failed-7d")).toHaveCount(0);
    await expect(page.getByTestId("attacks-blocker")).toHaveAttribute("data-kind", "unknown");
    await expect(page.getByTestId("attacks-banned")).toHaveCount(0);
    const items = page.getByTestId("attacks-not-checked-item");
    await expect(items).toHaveCount(3);
    // Незнакомая причина остаётся строкой, а не пропадает.
    await expect(items.nth(2)).toContainText("odd-reason");
  });

  test("прочитана только последняя часть журнала: сказано рядом с числами, а журнал не назван коротким", async ({ page }) => {
    const core: Core = {
      calls: [],
      scan: () => summary({
        accepted: [],
        coverage: { from: NOW - 2 * DAY, to: NOW, linesRead: 4_100, linesUnparsed: 0, truncated: true },
      }),
    };
    await open(page, core);
    await page.getByTestId("attacks-scan").click();

    await expect(page.getByTestId("attacks-truncated")).toBeVisible();
    await expect(page.getByTestId("attacks-coverage").getByTestId("attacks-truncated")).toHaveCount(0);
    await expect(page.getByTestId("attacks-coverage-short")).toHaveCount(0);
    // Подпись числа — «за период журнала (дней: 2)», а не «за 7 дней».
    await expect(page.getByTestId("attacks-failed-7d").locator("dt")).toContainText("2");

    // В «Обзоре» то же: число неполное, «новых адресов нет» не сказано.
    await page.getByTestId("host-hub-tab-manage").click();
    const row = page.getByTestId("host-hub-state-attacks");
    await expect(row).toHaveAttribute("data-tone", "warn");
    await expect(row).toContainText("to‘liq o‘qilmadi");
    await expect(row).not.toContainText("yangi manzil");
  });

  test("журнал короче семи дней и с неразобранными строками — всё подписано", async ({ page }) => {
    const core: Core = {
      calls: [],
      scan: () => summary({
        coverage: { from: NOW - 2 * DAY, to: NOW, linesRead: 20_000, linesUnparsed: 37, truncated: false },
        blocker: { kind: "none", active: false, banned: null },
      }),
    };
    await open(page, core);
    await page.getByTestId("attacks-scan").click();

    await expect(page.getByTestId("attacks-coverage-short")).toBeVisible();
    await expect(page.getByTestId("attacks-truncated")).toHaveCount(0);
    await expect(page.getByTestId("attacks-unparsed")).toContainText("37");
    // Подпись числа — «за период журнала (дней: 2)», а не «за 7 дней».
    await expect(page.getByTestId("attacks-failed-7d").locator("dt")).toContainText("2");
    await expect(page.getByTestId("attacks-blocker")).toHaveAttribute("data-kind", "none");
    // Установки здесь нет: строка о мере «Защиты» и один переход на её вкладку.
    await expect(page.getByTestId("attacks-blocker-measure")).toContainText("Parol tanlashni bloklash");
    await expect(page.getByTestId("attacks-blocker").getByRole("button")).toHaveCount(1);
    await page.getByTestId("attacks-blocker-open").click();
    await expect(page).toHaveURL(/\/protect$/);
  });

  test("меры «Блокировать перебор» в этой версии нет — про неё не говорится и перехода нет", async ({ page }) => {
    const core: Core = {
      calls: [],
      scan: () => summary({ blocker: { kind: "none", active: false, banned: null } }),
      catalog: [],
    };
    await open(page, core);
    await page.getByTestId("attacks-scan").click();
    await expect(page.getByTestId("attacks-blocker")).toHaveAttribute("data-kind", "none");
    await expect(page.getByTestId("attacks-blocker-measure")).toHaveCount(0);
    await expect(page.getByTestId("attacks-blocker-open")).toHaveCount(0);
  });

  test("полная проверка: sudo просит пароль — он спрашивается окном и уходит только в повторный вызов", async ({ page }) => {
    const core: Core = {
      calls: [],
      scan: (password, full) => {
        if (full && password === null) throw new Error("errors.protectNeedSudoPassword");
        return summary({ lastb: 5120 });
      },
    };
    await open(page, core);
    await page.getByTestId("attacks-scan-full").click();

    const dialog = page.getByRole("alertdialog");
    await dialog.getByTestId("protect-sudo-input").fill("s3cret");
    await dialog.getByRole("button", { name: "Davom etish", exact: true }).click();

    await expect(page.getByTestId("attacks-lastb")).toContainText("5120");
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    expect(core.calls).toEqual(["full:null", "full:s3cret"]);
  });

  test("неверный пароль sudo: сказано прямо, второй попытки нет", async ({ page }) => {
    const core: Core = {
      calls: [],
      scan: (password) => {
        throw new Error(password === null ? "errors.protectNeedSudoPassword" : "errors.protectSudoPasswordWrong");
      },
    };
    await open(page, core);
    await page.getByTestId("attacks-scan-full").click();
    const dialog = page.getByRole("alertdialog");
    await dialog.getByTestId("protect-sudo-input").fill("wrong");
    await dialog.getByRole("button", { name: "Davom etish", exact: true }).click();

    await expect(page.getByTestId("attacks-error")).toBeVisible();
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    expect(core.calls).toEqual(["full:null", "full:wrong"]);
  });
});
