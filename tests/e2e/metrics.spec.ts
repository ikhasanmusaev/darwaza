import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Графики сервера (#320). Главное: опрос включается с экраном и выключается с
 * ним, разрыв в данных остаётся разрывом, а имена с сервера — только текст.
 * Локаль тестов — uz.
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


const NOW = Math.floor(Date.now() / 1000);
const pt = (ago: number, over: Record<string, unknown> = {}) => ({
  ts: NOW - ago,
  cpuPct: 25,
  memUsedKb: 2 * 1024 * 1024,
  memTotalKb: 8 * 1024 * 1024,
  swapUsedKb: 0,
  swapTotalKb: 0,
  load: [0.5, 0.4, 0.3],
  uptimeSecs: 3 * 86400 + 4 * 3600,
  cores: 4,
  netRxBps: 2048,
  netTxBps: 1024,
  diskRootPct: 61,
  ...over,
});
const hist = (ago: number) => ({
  ts: NOW - ago,
  cpuPct: 10,
  memUsedKb: 1024,
  memTotalKb: 4096,
  swapUsedKb: 0,
  swapTotalKb: 0,
  load1: 0.2,
  diskRootPct: 61,
  netRxBps: 100,
  netTxBps: 50,
});
const sample = (over: Record<string, unknown> = {}) => ({
  hostId: 1,
  point: pt(0),
  disks: [{ mount: "/", device: "/dev/sda1", totalKb: 100 * 1024 * 1024, usedKb: 61 * 1024 * 1024, pct: 61 }],
  ifaces: [{ name: "eth0", rxBps: 2048, txBps: 1024 }],
  os: "Linux 6.1.0",
  procsCpu: { state: "ok", list: [{ pid: 812, name: "postgres", cpuPct: 12.5, memPct: 3.1, rssKb: 204800 }] },
  procsMem: { state: "ok", list: [{ pid: 901, name: "java", cpuPct: 1, memPct: 40, rssKb: 3 * 1024 * 1024 }] },
  ...over,
});

interface Core {
  calls: string[];
  buffer: unknown[];
  history?: unknown[];
}

async function open(page: Page, core: Core, path = "/hosts/1/metrics") {
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST],
    hosts_probe: () => [{ hostId: 1, state: "unknown" }],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    agent_plans_pending: () => [],
    audit_last: () => null,
    metrics_buffer: () => core.buffer,
    metrics_watch: (args: any) => {
      core.calls.push(`watch:${args.hostId}:${args.on}`);
    },
    metrics_history: (args: any) => {
      core.calls.push(`history:${args.hostId}:${args.rangeSecs}`);
      return core.history ?? [];
    },
    metrics_clear: (args: any) => {
      core.calls.push(`clear:${args.hostId}`);
    },
  } as never);
  await page.goto(path);
}
const tile = (page: Page, key: string) => page.locator(`[data-testid="metrics-tile"][data-tile="${key}"]`);
const chart = (page: Page, key: string) => page.locator(`[data-testid="metric-chart"][data-metric="${key}"]`);

test.describe("Графики сервера (#320)", () => {
  test("пункт «Графики» в меню сервера открывает экран", async ({ page }) => {
    const core: Core = { calls: [], buffer: [] };
    await open(page, core, "/hosts");
    await page.getByTestId("host-row").getByTestId("host-manage").click();
    await page.getByTestId("host-hub-tab-metrics").click();
    await expect(page).toHaveURL(/\/hosts\/1\/metrics$/);
    await expect(page.getByTestId("metrics-page")).toBeVisible();
  });

  test("экран включает опрос, уход с экрана — выключает", async ({ page }) => {
    const core: Core = { calls: [], buffer: [] };
    await open(page, core);
    await expect(page.getByTestId("metrics-host")).toContainText("files-host");
    await expect.poll(() => core.calls).toContain("watch:1:true");
    await expect(page.getByTestId("metrics-hint")).toBeVisible();
    await page.getByTestId("metrics-back").click();
    await expect.poll(() => core.calls).toContain("watch:1:false");
  });

  test("плитки «сейчас» из пробы: процессор, память, swap, диск, нагрузка, аптайм, сеть", async ({ page }) => {
    const core: Core = { calls: [], buffer: [] };
    await open(page, core);
    await expect.poll(() => core.calls).toContain("watch:1:true");
    await emitTauriEvent(page, "metrics://sample", sample());
    await expect(tile(page, "cpu").getByTestId("metrics-tile-value")).toHaveText("25%");
    await expect(tile(page, "cpu")).toContainText("Yadrolar: 4");
    await expect(tile(page, "mem").getByTestId("metrics-tile-value")).toHaveText("25%");
    await expect(tile(page, "mem")).toContainText("8.0 GB dan 2.0 GB");
    await expect(tile(page, "swap").getByTestId("metrics-tile-value")).toHaveText("yo‘q");
    await expect(tile(page, "disk").getByTestId("metrics-tile-value")).toHaveText("61%");
    await expect(tile(page, "load").getByTestId("metrics-tile-value")).toHaveText("0.50 · 0.40 · 0.30");
    await expect(tile(page, "uptime").getByTestId("metrics-tile-value")).toHaveText("3 kun 4 soat");
    await expect(tile(page, "uptime")).toContainText("Linux 6.1.0");
    await expect(page.getByTestId("metrics-net-rx")).toContainText("2.0 KB/s");
    await expect(page.getByTestId("metrics-net-tx")).toContainText("1.0 KB/s");
  });

  test("нет значения — прочерк, а не ноль", async ({ page }) => {
    const core: Core = { calls: [], buffer: [] };
    await open(page, core);
    await expect.poll(() => core.calls).toContain("watch:1:true");
    await emitTauriEvent(page, "metrics://sample", sample({ point: pt(0, { cpuPct: null, netRxBps: null, netTxBps: null, load: null, uptimeSecs: null }) }));
    await expect(tile(page, "cpu").getByTestId("metrics-tile-value")).toHaveText("—");
    await expect(tile(page, "load").getByTestId("metrics-tile-value")).toHaveText("—");
    await expect(tile(page, "uptime").getByTestId("metrics-tile-value")).toHaveText("—");
    await expect(page.getByTestId("metrics-net-rx")).toContainText("—");
  });

  test("график открывается с буфером ядра; разрыв в точках — разрыв линии", async ({ page }) => {
    // Две пачки по три точки, между ними десять минут тишины.
    const core: Core = { calls: [], buffer: [pt(900), pt(895), pt(890), pt(20), pt(15), pt(10)] };
    await open(page, core);
    await expect(chart(page, "cpu").getByTestId("metric-chart-line")).toHaveCount(2);
    await expect(chart(page, "cpu").getByTestId("metric-chart-max")).toHaveText("100%");
    await expect(chart(page, "cpu").getByTestId("metric-chart-empty")).toHaveCount(0);
  });

  test("пустое значение рвёт линию; без точек график говорит, что данных нет", async ({ page }) => {
    const core: Core = { calls: [], buffer: [pt(30), pt(25), pt(20, { cpuPct: null }), pt(15), pt(10)] };
    await open(page, core);
    await expect(chart(page, "cpu").getByTestId("metric-chart-line")).toHaveCount(2);
    await expect(chart(page, "mem").getByTestId("metric-chart-line")).toHaveCount(1);

    const empty: Core = { calls: [], buffer: [] };
    await open(page, empty);
    await expect(chart(page, "cpu").getByTestId("metric-chart-empty")).toHaveText("Bu davr uchun ma’lumot yo‘q");
  });

  test("наведение показывает значение и время ближайшей точки", async ({ page }) => {
    const core: Core = { calls: [], buffer: [pt(600, { cpuPct: 40 }), pt(595, { cpuPct: 40 }), pt(590, { cpuPct: 40 })] };
    await open(page, core);
    await chart(page, "cpu").getByTestId("metric-chart-line").waitFor({ state: "attached" });
    await chart(page, "cpu").locator(".h-28").hover();
    await expect(chart(page, "cpu").getByTestId("metric-chart-tip")).toContainText("40%");
  });

  test("24 часа и 7 дней берут историю у ядра", async ({ page }) => {
    const core: Core = { calls: [], buffer: [], history: [hist(7200), hist(7140), hist(7080), hist(600), hist(540)] };
    await open(page, core);
    await page.locator('[data-testid="metrics-range"][data-range="24h"]').click();
    await expect.poll(() => core.calls).toContain("history:1:86400");
    await expect(chart(page, "cpu").getByTestId("metric-chart-line")).toHaveCount(2);
    await page.locator('[data-testid="metrics-range"][data-range="7d"]').click();
    await expect.poll(() => core.calls).toContain("history:1:604800");
    await expect(page.locator('[data-testid="metrics-range"][data-range="7d"]')).toHaveAttribute("aria-pressed", "true");
  });

  test("диски, интерфейсы и процессы — списком; имя с разметкой остаётся текстом", async ({ page }) => {
    const core: Core = { calls: [], buffer: [] };
    await open(page, core);
    await expect.poll(() => core.calls).toContain("watch:1:true");
    const evil = '<img src=x onerror="window.__pwned=1">';
    await emitTauriEvent(
      page,
      "metrics://sample",
      sample({
        ifaces: [{ name: evil, rxBps: null, txBps: 10 }],
        procsCpu: { state: "ok", list: [{ pid: 1, name: evil, cpuPct: 50, memPct: 1, rssKb: 1024 }] },
      }),
    );
    await expect(page.getByTestId("metrics-disk")).toContainText("/dev/sda1");
    await expect(page.getByTestId("metrics-disk")).toContainText("61%");
    await expect(page.getByTestId("metrics-iface")).toContainText(evil);
    const procs = page.locator('[data-testid="metrics-procs"][data-by="cpu"]');
    await expect(procs.getByTestId("metrics-proc-name")).toHaveText(evil);
    await expect(page.locator('[data-testid="metrics-procs"][data-by="mem"]').getByTestId("metrics-proc-name")).toHaveText("java");
    await expect(page.locator("[data-testid='metrics-page'] img")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__pwned)).toBeUndefined();
  });

  test("на сервере нет ps — сказано словами, а не пустой таблицей", async ({ page }) => {
    const core: Core = { calls: [], buffer: [] };
    await open(page, core);
    await expect.poll(() => core.calls).toContain("watch:1:true");
    await emitTauriEvent(page, "metrics://sample", sample({ procsCpu: { state: "noTool" }, procsMem: { state: "noTool" } }));
    await expect(page.getByTestId("metrics-procs-notool")).toHaveCount(2);
    await expect(page.getByTestId("metrics-procs-notool").first()).toContainText("ps utilitasi yo‘q");
  });

  test("состояния: подключение, отказ своей фразой, «Повторить» включает опрос снова", async ({ page }) => {
    const core: Core = { calls: [], buffer: [] };
    await open(page, core);
    await expect.poll(() => core.calls).toContain("watch:1:true");
    await emitTauriEvent(page, "metrics://state", { hostId: 1, state: "connecting", reason: null });
    await expect(page.getByTestId("metrics-connecting")).toBeVisible();
    await emitTauriEvent(page, "metrics://state", { hostId: 1, state: "error", reason: "errors.metricsUnsupported" });
    await expect(page.getByTestId("metrics-error")).toContainText("/proc bor Linux kerak");
    await expect(page.getByTestId("metrics-error")).not.toContainText("errors.");
    core.calls.length = 0;
    await page.getByTestId("metrics-retry").click();
    await expect.poll(() => core.calls).toContain("watch:1:true");
    // Незнакомая причина сырой строкой не показывается.
    await emitTauriEvent(page, "metrics://state", { hostId: 1, state: "error", reason: "ssh: handshake 0x17" });
    await expect(page.getByTestId("metrics-error")).toContainText("Server ko‘rsatkichlarini olib bo‘lmadi");
    await expect(page.getByTestId("metrics-error")).not.toContainText("0x17");
  });

  test("«Стереть историю» спрашивает подтверждение; отмена ничего не стирает", async ({ page }) => {
    const core: Core = { calls: [], buffer: [pt(30), pt(25), pt(20)] };
    await open(page, core);
    await expect(chart(page, "cpu").getByTestId("metric-chart-line")).toHaveCount(1);
    await page.getByTestId("metrics-clear").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Grafiklar tarixi o‘chirilsinmi?");
    await expect(dialog).toContainText("Serverda hech narsa o‘zgarmaydi");
    await dialog.getByRole("button", { name: "Bekor qilish" }).click();
    expect(core.calls.filter((c) => c.startsWith("clear"))).toEqual([]);

    await page.getByTestId("metrics-clear").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Tarixni o‘chirish" }).click();
    await expect.poll(() => core.calls).toContain("clear:1");
    await expect(chart(page, "cpu").getByTestId("metric-chart-empty")).toBeVisible();
  });
});

test.describe("Графики сервера: настройки (#320)", () => {
  test("частота, хранение истории и срок: значения по умолчанию, границы и ключи", async ({ page }) => {
    const settings: Record<string, string> = {};
    await mockTauriInvoke(page, {
      hosts_list: () => [HOST],
      hosts_probe: () => [{ hostId: 1, state: "unknown" }],
      groups_list: () => [],
      identities_list: () => [],
      snippets_list: () => [],
      settings_all: () => settings,
      settings_get: (args: any) => settings[args?.key] ?? null,
      settings_set: (args: any) => {
        settings[args.key] = args.value;
      },
      ssh_active_sessions: () => [],
      master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
      agent_plans_pending: () => [],
    } as never);
    await page.goto("/settings");
    // Поля лежат в разделе SSH; экран настроек открывается на «Аккаунте».
    await page.getByRole("navigation").getByRole("button", { name: "SSH", exact: true }).click();
    const interval = page.getByTestId("metrics-interval");
    await expect(interval).toHaveValue("5");
    await expect(page.getByTestId("metrics-retention")).toHaveValue("7");
    await expect(page.getByTestId("metrics-history")).toBeChecked();

    await interval.fill("1");
    await interval.blur();
    await expect(interval).toHaveValue("2");
    await expect.poll(() => settings["metrics.interval"]).toBe("2");

    await page.getByTestId("metrics-retention").fill("400");
    await page.getByTestId("metrics-retention").blur();
    await expect.poll(() => settings["metrics.retention_days"]).toBe("90");

    await page.getByTestId("metrics-history").uncheck();
    await expect.poll(() => settings["metrics.history"]).toBe("0");
    await expect(page.getByTestId("metrics-retention")).toBeDisabled();
  });
});
