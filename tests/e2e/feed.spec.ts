import { test, expect, type Page } from "@playwright/test";
import { emitTauriEvent, mockTauriInvoke } from "./helpers";

/**
 * Лента важных уязвимостей в «Защите» сервера. Главное: «не сверяли»,
 * «сверить не удалось» и «совпадений не найдено» — три разных вида; то, что
 * сравнить не вышло, стоит рядом с итогом; нет в сборке ключей подписи —
 * о ленте не сказано нигде. Локаль тестов — uz.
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

const nowSeconds = () => Math.floor(Date.now() / 1000);

const status = (over: Record<string, unknown> = {}) => ({
  enabled: true,
  keysPresent: true,
  state: "fresh",
  issuedAt: nowSeconds() - 3600,
  expiresAt: nowSeconds() + 86_400,
  items: 120,
  sources: [],
  ...over,
});

const match = (over: Record<string, unknown> = {}) => ({
  cve: "CVE-2026-0001",
  kev: false,
  severity: "high",
  severityFrom: "ubuntu",
  source: "openssl",
  installed: "3.0.13-0ubuntu3.1",
  fixed: "3.0.13-0ubuntu3.5",
  pro: false,
  kernel: false,
  ...over,
});

const check = (over: Record<string, unknown> = {}, report: Record<string, unknown> | null = {}) => ({
  hostId: 1,
  status: "ok",
  reason: null,
  release: "ubuntu-24.04",
  report:
    report === null
      ? null
      : {
          matches: [],
          fixable: 0,
          fixableKev: 0,
          attackedNoFix: 0,
          cannotCompare: 0,
          unparsed: 0,
          truncated: false,
          kernelKnown: true,
          kernelVariantUnmatched: false,
          ...report,
        },
  aptUpdatedAt: nowSeconds() - 7200,
  checkedAt: nowSeconds(),
  feedState: "fresh",
  feedIssuedAt: nowSeconds() - 3600,
  sources: [],
  auto: false,
  ...over,
});

const plan = (over: Record<string, unknown> = {}) => ({
  preparedId: "fix-1",
  kind: "fix",
  hostId: 1,
  source: "openssl",
  address: "203.0.113.10:22",
  user: "deploy",
  hostKeyFingerprint: "SHA256:abc",
  preparedAt: Date.now(),
  expiresAt: Date.now() + 300_000,
  needsSudoPassword: false,
  changes: [
    { package: "libssl3t64", from: "3.0.13-0ubuntu3.1", to: "3.0.13-0ubuntu3.5", added: false },
    { package: "openssl-extra", from: null, to: "1.0", added: true },
  ],
  closes: ["CVE-2026-0001"],
  remains: ["CVE-2026-0009"],
  services: ["nginx.service"],
  commands: ["apt-get install --only-upgrade libssl3t64=3.0.13-0ubuntu3.5"],
  textHash: "hash-1",
  blockedBy: [],
  ...over,
});

const fixDone = (over: Record<string, unknown> = {}) => ({
  runId: "run-1",
  hostId: 1,
  kind: "fix",
  source: "openssl",
  outcome: "updated",
  blockedBy: null,
  loginOk: true,
  rebootRequired: false,
  errorCode: null,
  ...over,
});

interface Core {
  calls: string[];
  status?: () => unknown;
  refresh?: string;
  last?: unknown;
  check?: () => unknown;
  prepare?: (source: string) => unknown;
  lists?: () => unknown;
  runs?: any[];
  state?: () => unknown;
  settings: Record<string, string>;
}

async function mock(page: Page, core: Core) {
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST],
    hosts_probe: () => [{ hostId: 1, state: "unknown" }],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    settings_set: (args: any) => {
      core.calls.push(`set:${args.key}=${args.value}`);
      core.settings[args.key] = args.value;
    },
    ssh_active_sessions: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    agent_plans_pending: () => [],
    protect_state: () => [],
    protect_history: () => [],
    traces_host_pref: () => null,
    traces_enabled: () => true,
    feed_status: () => {
      core.calls.push("status");
      const base = (core.status ? core.status() : status()) as Record<string, unknown>;
      return { ...base, enabled: core.settings["feed.enabled"] !== "false" };
    },
    feed_refresh: () => {
      core.calls.push("refresh");
      return core.refresh ?? "unchanged";
    },
    feed_host_result: () => core.last ?? null,
    feed_check_host: (args: any) => {
      core.calls.push(`check:${args.hostId}`);
      if (!core.check) throw new Error("errors.unexpected");
      return core.check();
    },
    feed_told: (args: any) => {
      core.calls.push(`told:${args.hostId}:${args.checkedAt}`);
    },
    feed_fix_prepare: (args: any) => {
      core.calls.push(`prepare:${args.source}`);
      if (!core.prepare) throw new Error("errors.unexpected");
      return core.prepare(args.source);
    },
    feed_lists_prepare: () => {
      core.calls.push("lists");
      return core.lists?.();
    },
    feed_fix_run: (args: any) => {
      (core.runs ??= []).push(args.request);
      return `run-${core.runs.length}`;
    },
    feed_fix_stop: (args: any) => {
      core.calls.push(`stop:${args.runId}`);
    },
    feed_fix_state: () => {
      core.calls.push("state");
      return core.state?.();
    },
  } as never);
}

async function open(page: Page, core: Core) {
  await mock(page, core);
  await page.goto("/hosts/1/protect");
  await expect(page.getByTestId("feed-section")).toBeVisible();
}

test.describe("Лента угроз в «Защите»", () => {
  const words = /tahdidlar tasmasi/i;
  const withoutKeys = (): Core => ({
    calls: [],
    settings: {},
    status: () => status({ keysPresent: false, state: "none", issuedAt: null }),
  });
  // Кроме записей настроек, в `calls` только команды ленты. Чужие настройки
  // (язык сохраняется при каждой загрузке) не в счёт, а настройки ленты — в счёт.
  const touched = (core: Core) =>
    core.calls.filter((call) => call !== "status" && (!call.startsWith("set:") || call.startsWith("set:feed.")));

  test("ключей ленты в сборке нет: на странице сервера о ней не сказано, запросов нет", async ({ page }) => {
    const core = withoutKeys();
    await mock(page, core);
    await page.goto("/hosts/1/protect");
    await expect(page.getByTestId("protect-history")).toBeVisible();
    await expect.poll(() => core.calls.includes("status")).toBe(true);
    await expect(page.getByTestId("feed-section")).toHaveCount(0);
    await expect(page.locator("body")).not.toContainText(words);

    await page.goto("/hosts/1/traces");
    await expect(page.getByTestId("traces-pref")).toBeVisible();
    await expect(page.getByTestId("traces-pref-feed")).toHaveCount(0);
    await expect(page.locator("body")).not.toContainText(words);
    expect(touched(core)).toEqual([]);
  });

  test("ключей ленты в сборке нет: в «Возможностях», настройках и палитре о ней не сказано", async ({ page }) => {
    const core = withoutKeys();
    await mock(page, core);
    await page.goto("/features");
    await expect(page.getByTestId("features-page")).toBeVisible();
    await expect(page.locator("body")).not.toContainText(words);

    // Разделы переключаем кнопками: загрузка страницы на каждый не нужна.
    await page.goto("/settings");
    const sections = page.locator("main nav button");
    await expect(sections).toHaveCount(6);
    for (const section of await sections.all()) {
      await section.click();
      await expect(section).toHaveAttribute("aria-current", "page");
      await expect(page.locator("body")).not.toContainText(words);
    }

    await page.keyboard.press("Control+k");
    const input = page.locator('[role="dialog"] input[type="text"]');
    await expect(input).toBeVisible();
    await input.fill("tahdid");
    await expect(page.locator("body")).not.toContainText(words);
    expect(touched(core)).toEqual([]);
  });

  test("ключи есть: «Следы взлома» говорят, что «Не сверять» выключает и сверку с лентой", async ({ page }) => {
    await mock(page, { calls: [], settings: {} });
    await page.goto("/hosts/1/traces");
    await expect(page.getByTestId("traces-pref-feed")).toBeVisible();
  });

  test("открытие экрана скачивает ленту один раз и сервер не читает: «ещё не сверяли»", async ({ page }) => {
    const core: Core = { calls: [], settings: {} };
    await open(page, core);
    await expect(page.getByTestId("feed-state")).toHaveAttribute("data-state", "fresh");
    await expect(page.getByTestId("feed-not-checked")).toBeVisible();
    await expect(page.getByTestId("feed-result")).toHaveCount(0);
    await expect(page.getByTestId("feed-not-covered")).toBeVisible();
    await expect(page.getByTestId("feed-server-says")).toBeVisible();
    expect(core.calls.filter((c) => c === "refresh")).toHaveLength(1);
    expect(core.calls.filter((c) => c.startsWith("check"))).toHaveLength(0);
  });

  test("совпадения: номер, исходник, версии и отметки; в центре — запись без номера CVE", async ({ page }) => {
    const core: Core = {
      calls: [],
      settings: {},
      check: () =>
        check({}, {
          fixable: 1,
          attackedNoFix: 1,
          matches: [
            match({ kev: true, severity: "critical" }),
            match({ cve: "CVE-2026-0002", source: "linux", installed: "6.8.0-31.31", fixed: null, pro: true, kernel: true, severity: null }),
          ],
        }),
    };
    await open(page, core);
    await page.getByTestId("feed-check").click();
    await expect(page.getByTestId("feed-match")).toHaveCount(2);
    expect(core.calls).toContain("check:1");
    // Число — пакеты из ответа ядра, то же, что в уведомлении; записей ленты больше.
    await expect(page.getByTestId("feed-found")).toContainText("1");
    await expect(page.getByTestId("feed-matches-total")).toContainText("2");
    await expect(page.getByTestId("feed-attacked-no-fix")).toContainText("1");
    const first = page.getByTestId("feed-match").first();
    await expect(first.getByTestId("feed-match-cve")).toHaveText("CVE-2026-0001");
    await expect(first.getByTestId("feed-match-kev")).toBeVisible();
    await expect(first.getByTestId("feed-match-severity")).toBeVisible();
    const groups = page.getByTestId("feed-group");
    await expect(groups).toHaveCount(2);
    await expect(groups.first().getByTestId("feed-group-source")).toHaveText("openssl");
    await expect(groups.first().getByTestId("feed-group-installed")).toContainText("3.0.13-0ubuntu3.1");
    await expect(first.getByTestId("feed-match-fixed")).toContainText("3.0.13-0ubuntu3.5");
    await expect(first.getByTestId("feed-match-pro")).toHaveCount(0);
    const second = page.getByTestId("feed-match").nth(1);
    await expect(second.getByTestId("feed-match-kev")).toHaveCount(0);
    await expect(second.getByTestId("feed-match-severity")).toHaveCount(0);
    await expect(second.getByTestId("feed-match-no-fix")).toBeVisible();
    await expect(second.getByTestId("feed-match-pro")).toBeVisible();
    await expect(groups.nth(1).getByTestId("feed-group-kernel")).toBeVisible();
    await expect(page.getByTestId("feed-whole-source")).toBeVisible();
    await expect(page.getByTestId("feed-none")).toHaveCount(0);
    await expect(page.getByTestId("feed-gaps")).toHaveCount(0);
    expect(core.calls.filter((c) => c.startsWith("told:1:"))).toHaveLength(1);
    // Человек сам нажал кнопку: всплывашки нет, запись только в истории и уже прочитана.
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);
    await page.getByTestId("notify-bell").click();
    const panel = page.getByTestId("notify-panel");
    await expect(panel).toContainText("files-host");
    await expect(panel).not.toContainText("CVE-");
    // Повторная сверка заменяет запись о сервере, а не добавляет вторую.
    await page.keyboard.press("Escape");
    await page.getByTestId("feed-check").click();
    await expect.poll(() => core.calls.filter((c) => c === "check:1").length).toBe(2);
    await page.getByTestId("notify-bell").click();
    await expect(panel.getByText("files-host")).toHaveCount(1);
    await expect(panel).not.toContainText("×2");
  });

  test("совпадений нет, но часть не сравнили: пробелы стоят рядом с итогом", async ({ page }) => {
    const core: Core = {
      calls: [],
      settings: {},
      check: () =>
        check({ aptUpdatedAt: null, feedState: "stale" }, {
          cannotCompare: 3,
          unparsed: 2,
          truncated: true,
          kernelKnown: false,
          kernelVariantUnmatched: true,
        }),
    };
    await open(page, core);
    await page.getByTestId("feed-check").click();
    await expect(page.getByTestId("feed-none")).toBeVisible();
    await expect(page.getByTestId("feed-match")).toHaveCount(0);
    await expect(page.getByTestId("feed-cannot-compare")).toContainText("3");
    await expect(page.getByTestId("feed-unparsed")).toContainText("2");
    await expect(page.getByTestId("feed-truncated")).toBeVisible();
    await expect(page.getByTestId("feed-kernel-unknown")).toBeVisible();
    await expect(page.getByTestId("feed-kernel-variant")).toBeVisible();
    await expect(page.getByTestId("feed-stale-used")).toBeVisible();
    await expect(page.getByTestId("feed-apt")).toBeVisible();
    // Запись в центр идёт только о совпадениях.
    await page.getByTestId("notify-bell").click();
    await expect(page.getByTestId("notify-panel")).not.toContainText("files-host");
  });

  test("сверить не удалось — свой вид для каждого ответа ядра, итога нет", async ({ page }) => {
    const answers: [Record<string, unknown>, string][] = [
      [{ status: "unsupported", release: null }, "unsupported"],
      [{ status: "failed", reason: "too_big", release: null }, "failed"],
      [{ status: "expired", release: null, feedState: "expired", feedIssuedAt: null }, "expired"],
    ];
    let index = 0;
    const core: Core = { calls: [], settings: {}, check: () => check(answers[index][0], null) };
    await open(page, core);
    const texts: string[] = [];
    for (; index < answers.length; index += 1) {
      await page.getByTestId("feed-check").click();
      await expect(page.getByTestId("feed-not-done")).toHaveAttribute("data-status", answers[index][1]);
      texts.push((await page.getByTestId("feed-not-done").innerText()).trim());
      await expect(page.getByTestId("feed-result")).toHaveCount(0);
      await expect(page.getByTestId("feed-none")).toHaveCount(0);
      await expect(page.getByTestId("feed-not-checked")).toHaveCount(0);
    }
    expect(new Set(texts).size).toBe(answers.length);
  });

  test("ядро не ответило на сверку: ошибка, прежнее «не сверяли» остаётся", async ({ page }) => {
    const core: Core = { calls: [], settings: {} };
    await open(page, core);
    await page.getByTestId("feed-check").click();
    await expect(page.getByTestId("feed-check-error")).toBeVisible();
    await expect(page.getByTestId("feed-not-checked")).toBeVisible();
  });

  test("последний итог показывается при открытии без чтения сервера", async ({ page }) => {
    const core: Core = { calls: [], settings: {}, last: check({}, { fixable: 1, matches: [match()] }) };
    await open(page, core);
    await expect(page.getByTestId("feed-match")).toHaveCount(1);
    expect(core.calls.filter((c) => c.startsWith("check"))).toHaveLength(0);
  });

  test("лента старая, источник встал, скачанное не принято — три отдельные строки", async ({ page }) => {
    const core: Core = {
      calls: [],
      settings: {},
      refresh: "rejected",
      status: () =>
        status({
          state: "stale",
          issuedAt: nowSeconds() - 5 * 86_400,
          sources: [
            { id: "cisa-kev", fetchedAt: nowSeconds() - 5 * 86_400, ok: false, stale: true },
            { id: "ubuntu-osv", fetchedAt: nowSeconds() - 3600, ok: true, stale: false },
          ],
        }),
    };
    await open(page, core);
    await expect(page.getByTestId("feed-state")).toHaveAttribute("data-state", "stale");
    await expect(page.getByTestId("feed-refresh-rejected")).toBeVisible();
    await expect(page.getByTestId("feed-refresh-failed")).toHaveCount(0);
    await expect(page.getByTestId("feed-source-stale")).toHaveCount(1);
    await expect(page.getByTestId("feed-source-stale")).toContainText("CISA KEV");
  });

  test("выключатель пишет feed.enabled; выключено — ни скачивания, ни кнопки сверки", async ({ page }) => {
    const core: Core = { calls: [], settings: {} };
    await open(page, core);
    await expect(page.getByTestId("feed-toggle")).toBeChecked();
    await page.getByTestId("feed-toggle").click();
    await expect(page.getByTestId("feed-off")).toBeVisible();
    expect(core.calls).toContain("set:feed.enabled=false");
    await expect(page.getByTestId("feed-toggle")).not.toBeChecked();
    await expect(page.getByTestId("feed-check")).toHaveCount(0);
    const refreshes = core.calls.filter((c) => c === "refresh").length;
    await page.getByTestId("feed-toggle").click();
    await expect(page.getByTestId("feed-check")).toBeVisible();
    expect(core.calls).toContain("set:feed.enabled=true");
    expect(core.calls.filter((c) => c === "refresh").length).toBe(refreshes + 1);
  });
});

const found = (over: Record<string, unknown> = {}) => ({ hostId: 1, checkedAt: 777, count: 3, kev: 0, attackedNoFix: 0, ...over });

test.describe("Сверка с лентой при подключении", () => {
  const toasts = (page: Page) => page.getByTestId("notify-toast");

  test("у флажка сказано, что программа сама читает список пакетов, и чем это выключить", async ({ page }) => {
    await open(page, { calls: [], settings: {} });
    await expect(page.getByTestId("feed-auto")).toContainText("Solishtirilmasin");
  });

  test("новое на одном сервере: всплывашка, число ядра, подтверждение ядру", async ({ page }) => {
    const core: Core = { calls: [], settings: {} };
    await open(page, core);
    await emitTauriEvent(page, "feed://found", found({ attackedNoFix: 2 }));
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page).getByTestId("notify-title")).toContainText("files-host");
    await expect(toasts(page).getByTestId("notify-title")).toContainText("3");
    await expect(toasts(page).getByTestId("notify-body")).toContainText("2");
    await expect.poll(() => core.calls).toContain("told:1:777");
  });

  test("часть уже используют в атаках: число видно в записи и на экране", async ({ page }) => {
    const core: Core = { calls: [], settings: {} };
    await open(page, core);
    core.last = check({ auto: true }, { fixable: 3, fixableKev: 2, matches: [match({ kev: true })] });
    await emitTauriEvent(page, "feed://found", found({ kev: 2 }));
    await expect(toasts(page).getByTestId("notify-body")).toContainText("2");
    await expect(page.getByTestId("feed-found-kev")).toContainText("2");
    await expect(page.getByTestId("feed-auto-checked")).toBeVisible();
  });

  test("программа сверяла сама и не смогла: видно, что сама и когда", async ({ page }) => {
    await open(page, { calls: [], settings: {}, last: check({ status: "failed", reason: "timeout", release: null, auto: true }, null) });
    await expect(page.getByTestId("feed-not-done-at")).toBeVisible();
    await expect(page.getByTestId("feed-auto-checked")).toBeVisible();
  });

  test("обновлений нет, но уязвимости уже используют: своя запись без числа обновлений", async ({ page }) => {
    await open(page, { calls: [], settings: {} });
    await emitTauriEvent(page, "feed://found", found({ count: 0, attackedNoFix: 1 }));
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page).getByTestId("notify-title")).toContainText("files-host");
    await expect(toasts(page).getByTestId("notify-body")).toHaveCount(0);
  });

  test("несколько серверов подряд — одна всплывашка, в истории запись о каждом", async ({ page }) => {
    const core: Core = { calls: [], settings: {} };
    await open(page, core);
    await emitTauriEvent(page, "feed://found", found());
    await expect(toasts(page)).toHaveCount(1);
    await emitTauriEvent(page, "feed://found", found({ hostId: 2 }));
    await emitTauriEvent(page, "feed://found", found({ hostId: 3 }));
    await expect.poll(() => core.calls.filter((c) => c.startsWith("told:")).length).toBe(3);
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page).getByTestId("notify-title")).toContainText("3");
    await expect(page.getByTestId("notify-bell-count")).toHaveText("3");
  });
});

test.describe("«Исправить» в ленте угроз", () => {
  const withMatch = (over: Partial<Core> = {}): Core => ({
    calls: [],
    settings: {},
    last: check({ checkedAt: nowSeconds() - 600 }, { fixable: 1, matches: [match()] }),
    prepare: () => plan(),
    ...over,
  });

  async function confirmRun(page: Page) {
    await page.getByTestId("feed-fix-run").click();
    await expect(page.getByTestId("feed-fix-dialog")).toBeVisible();
    await expect(page.getByTestId("feed-fix-confirm")).toBeEnabled();
    await page.getByTestId("feed-fix-confirm").click();
  }

  test("кнопки нет у ядра, у Ubuntu Pro и без исправления", async ({ page }) => {
    await open(
      page,
      withMatch({
        last: check({}, {
          fixable: 1,
          matches: [
            match({ source: "linux", kernel: true }),
            match({ source: "pro-only", pro: true }),
            match({ source: "no-fix", fixed: null }),
          ],
        }),
      }),
    );
    await expect(page.getByTestId("feed-group")).toHaveCount(3);
    await expect(page.getByTestId("feed-fix")).toHaveCount(0);
  });

  test("план, окно с последствиями, запуск показанного и итог", async ({ page }) => {
    const core = withMatch();
    await open(page, core);
    await page.getByTestId("feed-fix").click();
    await expect(page.getByTestId("feed-fix-change")).toHaveCount(2);
    await expect(page.getByTestId("feed-fix-command")).toContainText("--only-upgrade");
    await expect(page.getByTestId("feed-fix-closes")).toContainText("CVE-2026-0001");
    await expect(page.getByTestId("feed-fix-remains")).toContainText("CVE-2026-0009");

    await page.getByTestId("feed-fix-run").click();
    await expect(page.getByTestId("feed-fix-cancel")).toBeFocused();
    await expect(page.getByTestId("feed-fix-services")).toContainText("nginx.service");
    await expect(page.getByTestId("feed-fix-no-rollback")).toBeVisible();
    await expect(page.getByTestId("feed-fix-old-libs")).toBeVisible();
    await expect(page.getByTestId("feed-fix-dialog-command")).toContainText("--only-upgrade");
    // Enter приходится на отказ: окно закрыто, запуска нет.
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("feed-fix-dialog")).toHaveCount(0);
    expect(core.runs ?? []).toHaveLength(0);

    await confirmRun(page);
    await expect(page.getByTestId("feed-fix-running")).toBeVisible();
    expect(core.runs).toEqual([{ preparedId: "fix-1", textHash: "hash-1", sudoPassword: null }]);
    await emitTauriEvent(page, "feed://fix-progress", { runId: "run-1", hostId: 1, phase: "check" });
    await expect(page.getByTestId("feed-fix-stop")).toBeVisible();
    await emitTauriEvent(page, "feed://fix-progress", { runId: "run-1", hostId: 1, phase: "install" });
    await expect(page.getByTestId("feed-fix-no-stop")).toBeVisible();
    await expect(page.getByTestId("feed-fix-stop")).toHaveCount(0);
    await emitTauriEvent(page, "feed://fix-done", fixDone({ loginOk: false, rebootRequired: true }));
    await expect(page.getByTestId("feed-fix-result")).toHaveAttribute("data-outcome", "updated");
    await expect(page.getByTestId("feed-fix-outcome-source")).toHaveText("openssl");
    await expect(page.getByTestId("feed-fix-result-old-libs")).toBeVisible();
    await expect(page.getByTestId("feed-fix-login-failed")).toBeVisible();
    // О неудавшемся входе — всплывашкой и тогда, когда вкладка открыта.
    await expect(page.locator('[data-testid="notify-toast"][data-level="error"]')).toHaveCount(1);
    await expect(page.getByTestId("feed-fix-reboot")).toBeVisible();
    // Повторной сверки от ядра нет: список прежний, и это сказано.
    await expect(page.getByTestId("feed-fix-recheck-note")).toBeVisible();
  });

  test("после установки берётся новая сверка ядра: пакет ушёл из списка, итог остался", async ({ page }) => {
    const core = withMatch();
    await open(page, core);
    await page.getByTestId("feed-fix").click();
    await confirmRun(page);
    await expect(page.getByTestId("feed-fix-running")).toBeVisible();
    core.last = check({ checkedAt: nowSeconds() + 5 });
    await emitTauriEvent(page, "feed://fix-done", fixDone());
    await expect(page.getByTestId("feed-none")).toBeVisible();
    await expect(page.getByTestId("feed-group")).toHaveCount(0);
    await expect(page.getByTestId("feed-fix-result")).toHaveAttribute("data-outcome", "updated");
    await expect(page.getByTestId("feed-fix-recheck-note")).toHaveCount(0);
  });

  test("запуск не прошёл: свой текст ошибки, без слов об откате и мерах", async ({ page }) => {
    await open(page, withMatch());
    await page.getByTestId("feed-fix").click();
    await confirmRun(page);
    await expect(page.getByTestId("feed-fix-running")).toBeVisible();
    await emitTauriEvent(page, "feed://fix-done", fixDone({ outcome: "notStarted", loginOk: null, errorCode: "errors.feedFixNotStarted" }));
    await expect(page.getByTestId("feed-fix-result")).toHaveAttribute("data-outcome", "notStarted");
    await expect(page.getByTestId("feed-fix-error-code")).toHaveText("Serverda o‘rnatish boshlanmadi, paketlar avvalgidek. Tafsilotlar server jurnalida.");
    await expect(page.getByTestId("feed-fix-not-started")).toHaveCount(0);
  });

  test("нужен пароль sudo: без него запуска нет, после отказа поле пустое", async ({ page }) => {
    const core = withMatch({ prepare: () => plan({ needsSudoPassword: true }) });
    await open(page, core);
    await page.getByTestId("feed-fix").click();
    await confirmRun(page);
    await expect(page.getByTestId("feed-fix-sudo-missing")).toBeVisible();
    expect(core.runs ?? []).toHaveLength(0);
    await page.getByTestId("feed-fix-sudo").fill("test-pass");
    await page.getByTestId("feed-fix-cancel").click();
    await page.getByTestId("feed-fix-run").click();
    await expect(page.getByTestId("feed-fix-sudo")).toHaveValue("");
    await page.getByTestId("feed-fix-sudo").fill("test-pass");
    await expect(page.getByTestId("feed-fix-confirm")).toBeEnabled();
    await page.getByTestId("feed-fix-confirm").click();
    await expect(page.getByTestId("feed-fix-running")).toBeVisible();
    expect(core.runs![0].sudoPassword).toBe("test-pass");
  });

  test("отказ: причина словами, запуска нет", async ({ page }) => {
    await open(page, withMatch({ prepare: () => plan({ blockedBy: ["foreignOrigin"] }) }));
    await page.getByTestId("feed-fix").click();
    await expect(page.getByTestId("feed-fix-blocked-reason")).toHaveAttribute("data-code", "foreignOrigin");
    await expect(page.getByTestId("feed-fix-blocked-reason")).not.toContainText("foreignOrigin");
    await expect(page.getByTestId("feed-fix-run")).toHaveCount(0);
  });

  test("списки свежие, а исправления в источниках нет: снова обновлять их не предлагаем", async ({ page }) => {
    // Отказ без обращения к серверу: ключа сеанса в нём нет.
    await open(page, withMatch({ prepare: () => plan({ blockedBy: ["notOffered"], commands: [], hostKeyFingerprint: "" }) }));
    await page.getByTestId("feed-fix").click();
    await expect(page.getByTestId("feed-fix-blocked-reason")).toHaveAttribute("data-code", "notOffered");
    await expect(page.getByTestId("feed-fix-blocked-reason")).not.toContainText("notOffered");
    await expect(page.getByTestId("feed-fix-lists")).toHaveCount(0);
    await expect(page.getByTestId("feed-fix-run")).toHaveCount(0);
    await expect(page.getByTestId("feed-fix-fingerprint")).toHaveCount(0);
  });

  test("старые списки: своя команда и подтверждение, потом план пакета заново", async ({ page }) => {
    let fresh = false;
    const core = withMatch({
      prepare: () => (fresh ? plan() : plan({ blockedBy: ["listsOld"], commands: [] })),
      lists: () =>
        plan({ kind: "lists", source: null, changes: [], closes: [], remains: [], services: null, commands: ["apt-get update"], textHash: "hash-l" }),
    });
    await open(page, core);
    await page.getByTestId("feed-fix").click();
    await page.getByTestId("feed-fix-lists").click();
    await expect(page.getByTestId("feed-fix-plan")).toHaveAttribute("data-kind", "lists");
    await expect(page.getByTestId("feed-fix-command")).toHaveText("apt-get update");
    await confirmRun(page);
    fresh = true;
    await expect(page.getByTestId("feed-fix-running")).toBeVisible();
    await emitTauriEvent(page, "feed://fix-done", fixDone({ kind: "lists", source: null, outcome: "listsUpdated", loginOk: null }));
    await page.getByTestId("feed-fix-again").click();
    await expect(page.getByTestId("feed-fix-plan")).toHaveAttribute("data-kind", "fix");
    await expect(page.getByTestId("feed-fix-run")).toBeVisible();
  });

  test("связь оборвалась: итог неизвестен, пока его не узнали у сервера", async ({ page }) => {
    let state: unknown = { state: "running", done: null };
    const core = withMatch({ state: () => state });
    await open(page, core);
    await page.getByTestId("feed-fix").click();
    await confirmRun(page);
    await expect(page.getByTestId("feed-fix-running")).toBeVisible();
    await emitTauriEvent(page, "feed://fix-done", fixDone({ outcome: "connectionLost", loginOk: null, rebootRequired: null }));
    await expect(page.getByTestId("feed-fix-result")).toHaveAttribute("data-outcome", "connectionLost");
    await expect(page.getByTestId("feed-fix-close")).toHaveCount(0);
    await expect(page.getByTestId("feed-fix-busy")).toBeVisible();
    await page.getByTestId("feed-fix-state").click();
    await expect(page.getByTestId("feed-fix-state-note")).toHaveAttribute("data-state", "running");
    // Узнавая итог, ядро сверило сервер заново: список на экране уже новый.
    core.last = check({ checkedAt: nowSeconds() + 5 }, { fixable: 1, matches: [match()] });
    state = { state: "finished", done: fixDone({ outcome: "unchanged" }) };
    await page.getByTestId("feed-fix-state").click();
    await expect(page.getByTestId("feed-fix-result")).toHaveAttribute("data-outcome", "unchanged");
    await expect(page.getByTestId("feed-fix-state-note")).toHaveCount(0);
    await expect(page.getByTestId("feed-fix-recheck-note")).toHaveCount(0);
    // В истории центра — узнанный итог вместо «связь оборвалась», а не рядом с ним.
    await page.getByTestId("notify-bell").click();
    await expect(page.locator('[data-testid="notify-entry"][data-kind="feedFixDone"]')).toHaveCount(1);
  });

  test("работающих служб нет — так и сказано, а не «перезапустятся»", async ({ page }) => {
    let services: string[] | null = [];
    const core = withMatch({ prepare: () => plan({ services }) });
    await open(page, core);
    await page.getByTestId("feed-fix").click();
    await page.getByTestId("feed-fix-run").click();
    await expect(page.getByTestId("feed-fix-services")).toHaveText("Bu paketlarning o‘z ishlayotgan xizmatlari yo‘q.");
    await page.getByTestId("feed-fix-cancel").click();
    await page.getByTestId("feed-fix-close").click();
    services = null;
    await page.getByTestId("feed-fix").click();
    await page.getByTestId("feed-fix-run").click();
    await expect(page.getByTestId("feed-fix-services")).not.toContainText("yo‘q");
  });

  test("прежняя установка была у другого пакета: итог встаёт под него", async ({ page }) => {
    const core = withMatch({
      last: check({ checkedAt: nowSeconds() - 600 }, { fixable: 2, matches: [match(), match({ cve: "CVE-2026-0003", source: "curl" })] }),
      prepare: () => plan({ source: "curl", blockedBy: ["alreadyRunning"], changes: [], commands: [] }),
      state: () => ({ state: "finished", done: fixDone({ runId: "run-0", loginOk: null }) }),
    });
    await open(page, core);
    const group = (source: string) =>
      page.getByTestId("feed-group").filter({ has: page.getByTestId("feed-group-source").filter({ hasText: source }) });
    await group("curl").getByTestId("feed-fix").click();
    await group("curl").getByTestId("feed-fix-state").click();
    await expect(group("openssl").getByTestId("feed-fix-result")).toHaveAttribute("data-outcome", "updated");
    await expect(group("curl").getByTestId("feed-fix-panel")).toHaveCount(0);
  });

  test("событие об итоге потерялось: во время хода можно узнать итог и выйти", async ({ page }) => {
    await open(page, withMatch({ state: () => ({ state: "none", done: null }) }));
    await page.getByTestId("feed-fix").click();
    await confirmRun(page);
    await expect(page.getByTestId("feed-fix-running")).toBeVisible();
    await emitTauriEvent(page, "feed://fix-progress", { runId: "run-1", hostId: 1, phase: "verify" });
    await page.getByTestId("feed-fix-state").click();
    await expect(page.getByTestId("feed-fix-state-note")).toHaveAttribute("data-state", "none");
    await page.getByTestId("feed-fix-close").click();
    await expect(page.getByTestId("feed-fix-panel")).toHaveCount(0);
    await expect(page.getByTestId("feed-fix")).toBeEnabled();
  });

  test("человек ушёл с вкладки: об ошибке и о неудавшемся входе скажет центр", async ({ page }) => {
    await open(page, withMatch());
    await page.getByTestId("protect-back").click();
    await expect(page.getByTestId("feed-section")).toHaveCount(0);
    await emitTauriEvent(page, "feed://fix-done", fixDone({ outcome: "failed", loginOk: false }));
    const toasts = page.getByTestId("notify-toast");
    await expect(toasts).toHaveCount(2);
    await expect(toasts.filter({ hasText: "openssl" })).toHaveCount(1);
  });

  test("установка кончилась при запертом хранилище: центр скажет о ней после отпирания", async ({ page }) => {
    await open(page, withMatch());
    await page.getByTestId("protect-back").click();
    await expect(page.getByTestId("feed-section")).toHaveCount(0);
    const toasts = page.getByTestId("notify-toast");
    await emitTauriEvent(page, "master://state", { locked: true });
    await expect(page.getByTestId("notify-bell")).toBeDisabled();
    await emitTauriEvent(page, "feed://fix-done", fixDone({ outcome: "failed", loginOk: false }));
    await expect(toasts).toHaveCount(0);
    await emitTauriEvent(page, "master://state", { locked: false });
    await expect(toasts).toHaveCount(2);
  });
});
