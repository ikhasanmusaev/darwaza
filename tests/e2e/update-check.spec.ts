import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, withDailyUpdateCheck } from "./helpers";

/** Проверка обновлений раз в сутки: сообщает, но сама ничего не ставит. */
const START = new Date("2026-12-29T10:00:00Z");
const MINUTE = 60_000;
/** Часы двигаем через fastForward: runFor прогнал бы каждый секундный таймер окна. */
const HOUR = 60 * MINUTE;
/** О проверке уже предупредили, и сутки с тех пор прошли. */
const TOLD = { "update.checked_at": String(START.getTime() - 25 * HOUR) };

interface Core {
  checks: number;
  /** Команды плагина, кроме проверки: скачивания и установки быть не должно. */
  other: string[];
  settings: Record<string, string>;
  /** Ядро отказывается записывать настройки. */
  refuseSave?: boolean;
}

async function open(page: Page, answer: () => unknown, settings: Record<string, string> = TOLD, bundle: string | null = "appimage"): Promise<Core> {
  const core: Core = { checks: 0, other: [], settings: { ...settings } };
  const note = (cmd: string) => () => { core.other.push(cmd); return null; };
  withDailyUpdateCheck(page);
  await page.clock.install({ time: START });
  await page.addInitScript(() => localStorage.setItem("locale", "en"));
  await mockTauriInvoke(page, {
    hosts_list: () => [], groups_list: () => [], identities_list: () => [], snippets_list: () => [],
    settings_all: () => core.settings, settings_get: () => null,
    settings_set: (args: any) => {
      if (core.refuseSave) throw new Error("errors.settingNotAllowed");
      core.settings[args.key] = args.value; return null; },
    ssh_active_sessions: () => [], agent_plans_pending: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    sync_status: () => ({ endpoint: "", email: "", signedIn: false, pending: 0, lastError: null, cursor: 0 }),
    crash_reports_enabled: () => false, crash_endpoint_get: () => null, crash_reports_list: () => [],
    "plugin:app|version": () => "0.3.0",
    "plugin:app|bundle_type": () => bundle,
    "plugin:opener|open_url": (args: any) => { core.other.push(`open ${args.url}`); return null; },
    "plugin:updater|check": () => { core.checks += 1; return answer(); },
    "plugin:updater|download": note("download"),
    "plugin:updater|install": note("install"),
    "plugin:updater|download_and_install": note("download_and_install"),
    "plugin:resources|close": () => null,
  } as never);
  await page.goto("/hosts");
  await expect(page.getByTestId("notify-bell")).toBeVisible();
  return core;
}

const found = (version: string) => () => ({ rid: 7, currentVersion: "0.3.0", version, rawJson: {} });
const toasts = (page: Page) => page.getByTestId("notify-toast");

test("новая версия: одно сообщение в сутки, ведёт в «О программе», само ничего не ставит", async ({ page }) => {
  const core = await open(page, found("0.3.1"));
  await page.clock.runFor(MINUTE);
  expect(core.checks).toBe(0);
  await page.clock.runFor(1.5 * MINUTE);
  await expect(toasts(page)).toContainText("Darwaza 0.3.1 is out");
  expect(core.checks).toBe(1);

  await toasts(page).getByTestId("notify-go").click();
  await expect(page.getByTestId("check-updates")).toHaveText("Update to 0.3.1");
  await page.clock.fastForward(3 * HOUR);
  expect(core.checks).toBe(1);
  await expect(toasts(page)).toHaveCount(0);

  // Через сутки проверка новая, а всплывашки о той же версии уже нет.
  await page.clock.fastForward(22 * HOUR);
  await expect.poll(() => core.checks).toBe(2);
  await expect(toasts(page)).toHaveCount(0);
  expect(core.other).toEqual([]);
});

test("первый запуск: сначала предупреждаем, первый запрос через сутки", async ({ page }) => {
  const core = await open(page, found("0.3.1"), {});
  await page.clock.runFor(3 * MINUTE);
  await expect(toasts(page)).toContainText("Darwaza will tell you about new versions");
  await expect.poll(() => core.settings["update.checked_at"]).toBeTruthy();
  await toasts(page).getByTestId("notify-go").click();
  await expect(page.getByTestId("update-auto")).toBeChecked();
  await page.clock.fastForward(20 * HOUR);
  expect(core.checks).toBe(0);
  await page.clock.fastForward(5 * HOUR);
  await expect.poll(() => core.checks).toBe(1);
  await expect(toasts(page)).toContainText("Darwaza 0.3.1 is out");
});

test("предупреждение показывают один раз: ни через час, ни после перезапуска его нет", async ({ page }) => {
  const core = await open(page, found("0.3.1"), {});
  await page.clock.runFor(3 * MINUTE);
  await expect(toasts(page)).toHaveCount(1);
  await page.getByTestId("notify-toast-close").click();
  await page.clock.fastForward(2 * HOUR);
  await expect(toasts(page)).toHaveCount(0);

  await page.reload();
  await expect(page.getByTestId("notify-bell")).toBeVisible();
  await page.clock.runFor(3 * MINUTE);
  await expect(toasts(page)).toHaveCount(0);
  expect(core.checks).toBe(0);
});

test("настройка не сохранилась — не предупреждаем по кругу и в сеть не идём", async ({ page }) => {
  const core = await open(page, found("0.3.1"), {});
  core.refuseSave = true;
  await page.clock.runFor(3 * MINUTE);
  await page.clock.fastForward(2 * HOUR);
  await expect(toasts(page)).toHaveCount(0);
  expect(core.checks).toBe(0);
});

test("выключено — запроса нет; выключатель сохраняется", async ({ page }) => {
  const core = await open(page, found("0.3.1"), { "update.auto": "0" });
  await page.clock.fastForward(2 * HOUR);
  expect(core.checks).toBe(0);
  await page.goto("/settings?section=about");
  await expect(page.getByTestId("update-auto")).not.toBeChecked();
  await page.getByTestId("update-auto").check();
  await expect.poll(() => core.settings["update.auto"]).toBe("1");
});

test("нет сети — молчим и пробуем через час", async ({ page }) => {
  const core = await open(page, () => { throw new Error("offline"); });
  await page.clock.runFor(3 * MINUTE);
  await expect.poll(() => core.checks).toBe(1);
  await expect(toasts(page)).toHaveCount(0);
  await expect(page.getByTestId("notify-bell")).toBeVisible();
  await page.clock.fastForward(HOUR);
  await expect.poll(() => core.checks).toBe(2);
});

test("версия с посторонним текстом не показывается", async ({ page }) => {
  const core = await open(page, found("0.3.1-срочно-зайдите-на-сайт"));
  await page.clock.runFor(3 * MINUTE);
  await expect.poll(() => core.settings["update.checked_at"]).not.toBe(TOLD["update.checked_at"]);
  await expect(toasts(page)).toHaveCount(0);
  await page.goto("/settings?section=about");
  await expect(page.getByTestId("check-updates")).toHaveText("Check for updates");
  expect(core.checks).toBe(1);

  // Кнопка такую версию тоже не показывает и не ставит.
  await page.getByTestId("check-updates").click();
  await expect(page.getByTestId("update-status")).toHaveText(/Could not check|could not/i);
  await expect(page.getByTestId("update-status")).not.toContainText("срочно");
  expect(core.other).toEqual([]);
});

for (const bundle of ["deb", "rpm", "msi", null]) {
  test(`пакет ${bundle ?? "без типа"}: ничего не скачиваем, ведём на страницу скачивания`, async ({ page }) => {
    const core = await open(page, found("0.3.1"), TOLD, bundle);
    await page.goto("/settings?section=about");
    await page.getByTestId("check-updates").click();
    await expect(page.getByTestId("update-status")).toContainText("Version 0.3.1 is out");
    expect(core.other).toEqual([]);
    await page.getByTestId("update-download-page").click();
    await expect.poll(() => core.other).toEqual(["open https://darwaza.uz/en/#downloads"]);
  });
}

test("AppImage: кнопка ставит обновление сама", async ({ page }) => {
  const core = await open(page, found("0.3.1"));
  await page.goto("/settings?section=about");
  await page.getByTestId("check-updates").click();
  await expect(page.getByTestId("update-status")).toContainText("The update is installed");
  expect(core.other).toEqual(["download_and_install"]);
  await expect(page.getByTestId("update-download-page")).toHaveCount(0);
});
