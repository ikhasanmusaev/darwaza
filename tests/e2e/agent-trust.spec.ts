import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/** «Доверие на время» (#305): включение окном, полоса на любом экране, остановка. */

function host(id: number, agentAccess: boolean) {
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
    agentAccess,
    agentSudoRead: null,
    agentNotes: null,
    keepAliveInterval: 30,
    description: null,
    lastConnectedAt: null,
    createdAt: "2026-07-27T00:00:00Z",
    updatedAt: "2026-07-27T00:00:00Z",
  };
}

interface Trust {
  hostId: number;
  expiresAt: number;
}

interface State {
  trust: Trust[];
  grants: { hostId: number; minutes: number }[];
  revokes: number[];
  failGrant: string | null;
  failList: string | null;
  dirs: string[];
  replaced: Replaced | null;
  acks: number;
  copied: string[];
}

interface Replaced {
  at: number;
  host: string;
  path: string;
  sha256Old: string | null;
  sha256New: string;
  signed: boolean | null;
}

async function start(
  page: Page,
  agentHosts: number[],
  initial: Trust[] = [],
  failList: string | null = null,
  replaced: Replaced | null = null,
): Promise<State> {
  const state: State = { trust: initial, grants: [], revokes: [], failGrant: null, failList, dirs: [], replaced, acks: 0, copied: [] };
  const hosts = [1, 2, 3].map((id) => host(id, agentHosts.includes(id)));
  const settings: Record<string, string> = {};
  await mockTauriInvoke(page, {
    hosts_list: () => hosts,
    hosts_probe: (args: any) => args.hostIds.map((hostId: number) => ({ hostId, state: "unknown" })),
    connection_logs_list: () => [],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => settings,
    settings_get: (args: any) => settings[args?.key] ?? null,
    settings_set: (args: any) => {
      settings[args.key] = args.value;
    },
    ssh_active_sessions: () => [],
    agent_plans_pending: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    sync_status: () => ({ endpoint: "", email: "", signedIn: false, pending: 0, lastError: null, cursor: 0 }),
    crash_reports_enabled: () => false,
    crash_endpoint_get: () => null,
    crash_reports_list: () => [],
    agent_trust_list: () => {
      if (state.failList) throw new Error(state.failList);
      return state.trust;
    },
    agent_trust_dirs_get: () => state.dirs,
    agent_replaced_get: () => state.replaced,
    agent_replaced_ack: () => {
      state.acks += 1;
      state.replaced = null;
    },
    clipboard_write_text: (args: any) => {
      state.copied.push(args.text);
    },
    agent_trust_dirs_set: (args: any) => {
      if (args.dirs.includes("/")) throw new Error("errors.trustDirRoot");
      state.dirs = args.dirs;
      return state.dirs;
    },
    agent_trust_grant: (args: any) => {
      if (state.failGrant) throw new Error(state.failGrant);
      state.grants.push({ hostId: args.hostId, minutes: args.minutes });
      const info = { hostId: args.hostId, expiresAt: Date.now() + args.minutes * 60_000 };
      state.trust = [...state.trust.filter((t) => t.hostId !== args.hostId), info];
      return info;
    },
    agent_trust_revoke: (args: any) => {
      state.revokes.push(args.hostId);
      state.trust = state.trust.filter((t) => t.hostId !== args.hostId);
      return true;
    },
  } as never);
  await page.goto("/hosts");
  await expect(page.getByTestId("host-row")).toHaveCount(3);
  return state;
}

async function openFromMenu(page: Page, row: number) {
  await page.getByTestId("host-row").nth(row).getByTestId("host-actions-menu").click();
  await page.getByTestId("host-menu-trust").click();
  await expect(page.getByTestId("agent-trust-dialog")).toBeVisible();
}

test.describe("доверие агенту на время", () => {
  test("без серверов, открытых агенту, режима не видно нигде", async ({ page }) => {
    await start(page, []);
    await expect(page.getByTestId("sidebar-trust")).toHaveCount(0);
    await expect(page.getByTestId("agent-trust-bar")).toHaveCount(0);
    await page.getByTestId("host-row").first().getByTestId("host-actions-menu").click();
    await expect(page.getByTestId("host-actions-list")).toBeVisible();
    await expect(page.getByTestId("host-menu-trust")).toHaveCount(0);
  });

  test("пункт меню есть только у сервера с доступом агента; окно называет сервер и срок", async ({ page }) => {
    const state = await start(page, [2]);
    await page.getByTestId("host-row").first().getByTestId("host-actions-menu").click();
    await expect(page.getByTestId("host-actions-list")).toBeVisible();
    await expect(page.getByTestId("host-menu-trust")).toHaveCount(0);
    await page.keyboard.press("Escape");

    await openFromMenu(page, 1);
    await expect(page.getByTestId("agent-trust-host")).toHaveValue("2");
    // Срок по умолчанию — самый короткий, и то, что включится, названо словами.
    await expect(page.getByTestId("agent-trust-15")).toHaveAttribute("aria-checked", "true");
    // Срок назван и временем окончания, и длительностью.
    await expect(page.getByTestId("agent-trust-summary")).toHaveText(/^srv-02 \(root@10\.0\.0\.2\) · (ertaga )?\d\d:\d\d gacha \(15 daqiqa\)$/);
    await expect(page.getByTestId("agent-trust-long-warning")).toHaveCount(0);

    // Фокус на «Отмена»: Enter сразу после открытия ничего не включает.
    await expect(page.getByTestId("agent-trust-cancel")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("agent-trust-dialog")).toHaveCount(0);
    expect(state.grants).toEqual([]);
    await expect(page.getByTestId("agent-trust-bar")).toHaveCount(0);
  });

  test("правый щелчок по строке сервера открывает то же меню с пунктом доверия", async ({ page }) => {
    await start(page, [2]);
    await page.getByTestId("host-row").nth(1).click({ button: "right" });
    await expect(page.getByTestId("host-actions-list")).toBeVisible();
    await page.getByTestId("host-menu-trust").click();
    await expect(page.getByTestId("agent-trust-dialog")).toBeVisible();
    await expect(page.getByTestId("agent-trust-host")).toHaveValue("2");
    await page.getByTestId("agent-trust-cancel").click();

    // У сервера без доступа агента меню то же, но без пункта доверия.
    await page.getByTestId("host-row").first().click({ button: "right" });
    await expect(page.getByTestId("host-actions-list")).toBeVisible();
    await expect(page.getByTestId("host-menu-trust")).toHaveCount(0);
  });

  test("включение на час: полоса с отсчётом, строка в боковой панели, и они видны на другом экране", async ({ page }) => {
    const state = await start(page, [2]);
    await expect(page.getByTestId("sidebar-trust")).toHaveAttribute("data-active", "false");
    await expect(page.getByTestId("sidebar-trust")).toContainText("o'chiq");
    // Строка читается как кнопка: действие названо словом.
    await expect(page.getByTestId("sidebar-trust-action")).toHaveText("Yoqish");

    await openFromMenu(page, 1);
    await page.getByTestId("agent-trust-60").click();
    await expect(page.getByTestId("agent-trust-summary")).toContainText("gacha (1 soat)");
    await page.getByTestId("agent-trust-confirm").click();

    await expect(page.getByTestId("agent-trust-dialog")).toHaveCount(0);
    expect(state.grants).toEqual([{ hostId: 2, minutes: 60 }]);

    const active = page.getByTestId("agent-trust-active");
    await expect(active).toHaveCount(1);
    await expect(active).toContainText("srv-02");
    await expect(page.getByTestId("agent-trust-left")).toContainText(/(59:\d\d|1:00:00)/);
    await expect(page.getByTestId("agent-trust-stop")).toBeInViewport({ ratio: 1 });

    const side = page.getByTestId("sidebar-trust");
    await expect(side).toHaveAttribute("data-active", "true");
    await expect(side).toContainText("Agentga ishonch");
    await expect(side).not.toContainText("o'chiq");
    await expect(side).toContainText("srv-02");
    await expect(page.getByTestId("sidebar-trust-action")).toHaveText("O'zgartirish");

    // Режим без подтверждений виден не только рядом со списком серверов.
    await page.getByRole("button", { name: "Sozlamalar", exact: true }).click();
    await expect(page).toHaveURL(/\/settings/);
    await expect(page.getByTestId("agent-trust-active")).toBeVisible();
    await expect(page.getByTestId("agent-trust-stop")).toBeVisible();
    await expect(page.getByTestId("sidebar-trust")).toHaveAttribute("data-active", "true");
  });

  test("«Остановить» снимает доверие одним щелчком", async ({ page }) => {
    const state = await start(page, [2, 3], [
      { hostId: 2, expiresAt: Date.now() + 10 * 60_000 },
      { hostId: 3, expiresAt: Date.now() + 3 * 60 * 60_000 },
    ]);
    await expect(page.getByTestId("agent-trust-active")).toHaveCount(2);
    // Несколько серверов: в боковой панели их число и ближайший срок.
    await expect(page.getByTestId("sidebar-trust")).toContainText("serverlar: 2");
    await expect(page.getByTestId("sidebar-trust")).toContainText(/(9:\d\d|10:00)/);

    await page
      .getByTestId("agent-trust-active")
      .filter({ hasText: "srv-02" })
      .getByTestId("agent-trust-stop")
      .click();
    expect(state.revokes).toEqual([2]);
    await expect(page.getByTestId("agent-trust-active")).toHaveCount(1);
    await expect(page.getByTestId("agent-trust-active")).toContainText("srv-03");

    await page.getByTestId("agent-trust-stop").click();
    expect(state.revokes).toEqual([2, 3]);
    await expect(page.getByTestId("agent-trust-bar")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-trust")).toHaveAttribute("data-active", "false");
  });

  test("из боковой панели окно открывается с выбором сервера; идущее доверие названо", async ({ page }) => {
    const state = await start(page, [2, 3], [{ hostId: 3, expiresAt: Date.now() + 10 * 60_000 }]);
    await page.getByTestId("sidebar-trust").click();
    await expect(page.getByTestId("agent-trust-dialog")).toBeVisible();
    await expect(page.getByTestId("agent-trust-cancel")).toBeFocused();
    await expect(page.getByTestId("agent-trust-host").locator("option")).toHaveCount(2);
    await expect(page.getByTestId("agent-trust-host")).toHaveValue("2");
    await expect(page.getByTestId("agent-trust-replaces")).toHaveCount(0);

    await page.getByTestId("agent-trust-host").selectOption("3");
    await expect(page.getByTestId("agent-trust-replaces")).toBeVisible();
    await expect(page.getByTestId("agent-trust-confirm")).toHaveText("Almashtirish: 15 daqiqa");
    await expect(page.getByTestId("agent-trust-host").locator("option").nth(1)).toHaveText("srv-03 — root@10.0.0.3");
    await page.getByTestId("agent-trust-240").click();
    await expect(page.getByTestId("agent-trust-summary")).toHaveText(/^srv-03 \(root@10\.0\.0\.3\) · (ertaga )?\d\d:\d\d gacha \(4 soat\)$/);
    // Ровно четыре часа — ещё не «долгий» срок.
    await expect(page.getByTestId("agent-trust-long-warning")).toHaveCount(0);
    await page.getByTestId("agent-trust-confirm").click();
    expect(state.grants).toEqual([{ hostId: 3, minutes: 240 }]);
    await expect(page.getByTestId("agent-trust-active")).toHaveCount(1);
    await expect(page.getByTestId("agent-trust-left")).toContainText(/(3:59:\d\d|4:00:00)/);
  });

  test("свой срок: часы и минуты, сводка называет время окончания, долгий срок отмечен предупреждением", async ({ page }) => {
    const state = await start(page, [2]);
    await openFromMenu(page, 1);
    await expect(page.getByTestId("agent-trust-custom-fields")).toHaveCount(0);
    await expect(page.getByTestId("agent-trust-custom")).toHaveText("O'z muddati");
    await page.getByTestId("agent-trust-custom").click();
    const hours = page.getByTestId("agent-trust-custom-hours");
    const minutes = page.getByTestId("agent-trust-custom-minutes");
    await expect(hours).toBeVisible();

    // Два с половиной часа — короче четырёх, предупреждения нет.
    await hours.fill("2");
    await minutes.fill("30");
    await minutes.press("Tab");
    await expect(page.getByTestId("agent-trust-summary")).toHaveText(/^srv-02 \(root@10\.0\.0\.2\) · (ertaga )?\d\d:\d\d gacha \(2 soat 30 daq\)$/);
    await expect(page.getByTestId("agent-trust-long-warning")).toHaveCount(0);

    await hours.fill("6");
    await hours.press("Tab");
    await expect(page.getByTestId("agent-trust-summary")).toContainText("gacha (6 soat 30 daq)");
    await expect(page.getByTestId("agent-trust-long-warning")).toContainText("4 soatdan uzun");
    // Срок стоит и на самой кнопке.
    await expect(page.getByTestId("agent-trust-confirm")).toHaveText("Yoqish: 6 soat 30 daq");

    await page.getByTestId("agent-trust-confirm").click();
    await expect(page.getByTestId("agent-trust-dialog")).toHaveCount(0);
    expect(state.grants).toEqual([{ hostId: 2, minutes: 390 }]);
    await expect(page.getByTestId("agent-trust-left")).toContainText(/(6:29:\d\d|6:30:00)/);
  });

  test("свой срок: больше суток набрать нельзя, ноль не включается, отказ ядра по сроку виден", async ({ page }) => {
    const state = await start(page, [2]);
    await openFromMenu(page, 1);
    await page.getByTestId("agent-trust-custom").click();
    const hours = page.getByTestId("agent-trust-custom-hours");
    const minutes = page.getByTestId("agent-trust-custom-minutes");

    // Ноль: включать нечего, вместо сводки — допустимые границы.
    await hours.fill("0");
    await hours.press("Tab");
    await expect(page.getByTestId("agent-trust-confirm")).toBeDisabled();
    await expect(page.getByTestId("agent-trust-confirm")).toHaveText("Ishonchni yoqish");
    await expect(page.getByTestId("agent-trust-summary")).toContainText("1 daqiqadan 24 soatgacha");

    // Одна минута — нижняя граница.
    await minutes.fill("1");
    await minutes.press("Tab");
    await expect(page.getByTestId("agent-trust-confirm")).toBeEnabled();
    await expect(page.getByTestId("agent-trust-summary")).toContainText("gacha (1 daq)");

    // Больше суток поле не держит: 30 часов становятся 24, минуты обнуляются.
    await minutes.fill("45");
    await minutes.press("Tab");
    await hours.fill("30");
    await hours.press("Tab");
    await expect(hours).toHaveValue("24");
    await expect(minutes).toHaveValue("0");
    await minutes.fill("59");
    await minutes.press("Tab");
    await expect(minutes).toHaveValue("0");
    // Сутки всегда кончаются завтра.
    await expect(page.getByTestId("agent-trust-summary")).toHaveText(/^srv-02 \(root@10\.0\.0\.2\) · ertaga \d\d:\d\d gacha \(24 soat\)$/);
    await expect(page.getByTestId("agent-trust-long-warning")).toBeVisible();

    // Ядро проверяет срок само; его отказ остаётся в окне.
    state.failGrant = "errors.trustBadDuration";
    await page.getByTestId("agent-trust-confirm").click();
    expect(state.grants).toEqual([]);
    await expect(page.getByTestId("agent-trust-error")).toContainText("1 daqiqadan 24 soatgacha");
    await expect(page.getByTestId("agent-trust-dialog")).toBeVisible();

    state.failGrant = null;
    await page.getByTestId("agent-trust-confirm").click();
    expect(state.grants).toEqual([{ hostId: 2, minutes: 1440 }]);
    await expect(page.getByTestId("agent-trust-dialog")).toHaveCount(0);
  });

  test("отказ ядра остаётся в окне, доверие не показывается включённым", async ({ page }) => {
    const state = await start(page, [2]);
    // Ядро отдаёт код, а не текст: слова берутся из локали (#177).
    state.failGrant = "errors.trustHostNotAgent";
    await openFromMenu(page, 1);
    await page.getByTestId("agent-trust-confirm").click();
    await expect(page.getByTestId("agent-trust-error")).toContainText("Bu server agentga ochilmagan");
    await expect(page.getByTestId("agent-trust-dialog")).toBeVisible();
    await expect(page.getByTestId("agent-trust-bar")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-trust")).toHaveAttribute("data-active", "false");
  });

  test("ядро сняло доверие само — полоса и строка гаснут без щелчка", async ({ page }) => {
    await start(page, [2], [{ hostId: 2, expiresAt: Date.now() + 10 * 60_000 }]);
    await expect(page.getByTestId("agent-trust-active")).toHaveCount(1);
    await emitTauriEvent(page, "agent://trust", []);
    await expect(page.getByTestId("agent-trust-bar")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-trust")).toHaveAttribute("data-active", "false");
  });

  test("состояние узнать не удалось — об этом сказано на полосе и в боковой панели, «Проверить снова» перечитывает", async ({ page }) => {
    const state = await start(page, [], [{ hostId: 2, expiresAt: Date.now() + 10 * 60_000 }], "нет связи с ядром");
    // Сырой текст сбоя человеку не показывают: на полосе общая фраза, подробности в журнале.
    await expect(page.getByTestId("agent-trust-bar-error")).toContainText("Agentga ishonchni tekshirib yoki to'xtatib bo'lmadi");
    await expect(page.getByTestId("agent-trust-bar-error")).not.toContainText("нет связи с ядром");
    await expect(page.getByTestId("agent-trust-active")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-trust")).toHaveAttribute("data-unknown", "true");
    await expect(page.getByTestId("sidebar-trust")).toContainText("noma'lum");

    state.failList = null;
    await expect(page.getByTestId("agent-trust-retry")).not.toHaveClass(/danger/);
    await page.getByTestId("agent-trust-retry").click();
    await expect(page.getByTestId("agent-trust-bar-error")).toHaveCount(0);
    await expect(page.getByTestId("agent-trust-active")).toHaveCount(1);
    await expect(page.getByTestId("sidebar-trust")).toHaveAttribute("data-unknown", "false");
  });

  test("папки не названы — окно говорит об этом и ведёт в «Безопасность»; путь добавляется, отказ ядра виден, путь убирается", async ({ page }) => {
    const state = await start(page, [2]);
    await openFromMenu(page, 1);
    await expect(page.getByTestId("agent-trust-dirs-empty-note")).toBeVisible();
    await page.getByTestId("agent-trust-dirs-link").click();
    await expect(page.getByTestId("agent-trust-dialog")).toHaveCount(0);
    await expect(page).toHaveURL(/\/settings/);
    expect(state.grants).toEqual([]);

    const section = page.getByTestId("agent-trust-dirs");
    await expect(section).toBeVisible();
    await expect(page.getByTestId("agent-trust-dirs-empty")).toBeVisible();
    await expect(page.getByTestId("agent-trust-dirs-add")).toBeDisabled();

    await page.getByTestId("agent-trust-dirs-input").fill("  /home/me/agent-files  ");
    await page.getByTestId("agent-trust-dirs-input").press("Enter");
    await expect(page.getByTestId("agent-trust-dirs-item")).toHaveText(["/home/me/agent-files"]);
    await expect(page.getByTestId("agent-trust-dirs-input")).toHaveValue("");
    expect(state.dirs).toEqual(["/home/me/agent-files"]);

    // Отказ ядра: причина под полем, список прежний, набранное не пропало.
    await page.getByTestId("agent-trust-dirs-input").fill("/");
    await page.getByTestId("agent-trust-dirs-add").click();
    await expect(page.getByTestId("agent-trust-dirs-error")).toContainText("Disk ildizini butunlay ochib bo'lmaydi");
    await expect(page.getByTestId("agent-trust-dirs-item")).toHaveCount(1);
    await expect(page.getByTestId("agent-trust-dirs-input")).toHaveValue("/");
    // Ошибка папок — не ошибка состояния доверия: полоса о ней молчит.
    await expect(page.getByTestId("agent-trust-bar-error")).toHaveCount(0);

    await page.getByTestId("agent-trust-dirs-remove").click();
    await expect(page.getByTestId("agent-trust-dirs-item")).toHaveCount(0);
    await expect(page.getByTestId("agent-trust-dirs-empty")).toBeVisible();
    expect(state.dirs).toEqual([]);
  });

  test("папки названы — окно о них не напоминает", async ({ page }) => {
    const state = await start(page, [2]);
    state.dirs = ["/home/me/agent-files"];
    await openFromMenu(page, 1);
    await expect(page.getByTestId("agent-trust-summary")).toBeVisible();
    await expect(page.getByTestId("agent-trust-dirs-empty-note")).toHaveCount(0);
  });

  const SHA_NEW = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
  const mark: Replaced = {
    at: Date.UTC(2026, 11, 10, 9, 30),
    host: "srv-02",
    path: "/home/me/.local/bin/darwaza",
    sha256Old: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    sha256New: SHA_NEW,
    signed: null,
  };

  test("агент заменил сборку: полоса появляется сразу, «Понятно» её прячет, но отметку не снимает", async ({ page }) => {
    const state = await start(page, [2]);
    await expect(page.getByTestId("agent-replaced-bar")).toHaveCount(0);

    await emitTauriEvent(page, "agent://binary-replaced", mark);
    const bar = page.getByTestId("agent-replaced-bar");
    await expect(bar).toBeVisible();
    await expect(bar).toHaveAttribute("data-fresh", "true");
    await expect(page.getByTestId("agent-replaced-title")).toContainText("Agent Darwaza yig'masini almashtirdi");
    await expect(page.getByTestId("agent-replaced-title")).toContainText("srv-02");
    await expect(page.getByTestId("agent-replaced-title")).toContainText("qayta ishga tushirilgandan keyin");
    await expect(page.getByTestId("agent-replaced-path")).toHaveText("/home/me/.local/bin/darwaza");
    // Хэш виден первыми шестнадцатью знаками, целиком уходит в буфер.
    await expect(page.getByTestId("agent-replaced-sha")).toHaveText("SHA-256: 9f86d081884c7d65…");
    await expect(page.getByTestId("agent-replaced-advice")).toContainText("darwaza.uz");
    // О подписи ни слова: ядро её не проверяет.
    await expect(bar).not.toContainText(/imzo|signed|подпис/i);
    await page.getByTestId("agent-replaced-copy").click();
    await expect(page.getByTestId("agent-replaced-copy")).toHaveText("Nusxalandi");
    expect(state.copied).toEqual([SHA_NEW]);

    // Полоса видна и на другом экране и сама не уходит.
    await page.getByRole("button", { name: "Sozlamalar", exact: true }).click();
    await expect(page).toHaveURL(/\/settings/);
    await expect(bar).toBeVisible();

    await page.getByTestId("agent-replaced-ok").click();
    await expect(bar).toHaveCount(0);
    // Отметка остаётся ядру: напоминание при следующем запуске ещё нужно.
    expect(state.acks).toBe(0);
  });

  test("при запуске после замены сборки плашка показана один раз и снимается «Понятно»", async ({ page }) => {
    const state = await start(page, [2], [], null, mark);
    const bar = page.getByTestId("agent-replaced-bar");
    await expect(bar).toBeVisible();
    await expect(bar).toHaveAttribute("data-fresh", "false");
    await expect(page.getByTestId("agent-replaced-title")).toContainText("ishonch davomida agent tomonidan almashtirilgan");
    await expect(page.getByTestId("agent-replaced-title")).not.toContainText("qayta ishga tushirilgandan keyin");
    await expect(page.getByTestId("agent-replaced-sha")).toHaveText("SHA-256: 9f86d081884c7d65…");

    await page.getByTestId("agent-replaced-ok").click();
    await expect(bar).toHaveCount(0);
    expect(state.acks).toBe(1);

    // Ядро отметку сняло: после перезагрузки окна плашки нет.
    await page.reload();
    await expect(page.getByTestId("host-row")).toHaveCount(3);
    await expect(page.getByTestId("agent-replaced-bar")).toHaveCount(0);
  });
});
