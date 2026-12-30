import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Очередь задач агента (#318). Главное: очередью управляет человек, замысел
 * агента показан цитатой и текстом, а окно подтверждения плана заранее
 * говорит, что план может встать в очередь. Локаль тестов — uz.
 */
const HOST = { id: 1, name: "prod", hostname: "10.0.0.5", port: 22, username: "deploy" };
const SETTINGS = { enabled: true, ttlSecs: 1800, loadPct: 80, ramFreePct: 10 };
const RUNNING = { jobId: "job-1", intent: "Обновить nginx", steps: 3, step: 2, startedAt: Date.now() - 65_000, client: "claude-mcp" };
const wait = (jobId: string, reason: string, over: Record<string, unknown> = {}) => ({
  jobId,
  intent: `задача ${jobId}`,
  steps: 2,
  approvedAt: Date.now() - 120_000,
  expiresInSecs: 1500,
  reason,
  load: null,
  client: "claude-mcp",
  ...over,
});
const snap = (over: Record<string, unknown> = {}) => ({ hostId: 1, paused: false, running: null, waiting: [], freeSlots: 5, ...over });

interface Core {
  calls: string[];
  state: Record<string, unknown>;
  advice?: unknown;
  all?: unknown[];
  failOn?: string;
}

async function open(page: Page, core: Core, path = "/hosts/1/agent-queue") {
  const fail = (name: string) => {
    if (core.failOn === name) throw new Error("errors.notFound");
  };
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
    agent_queue_all: () => core.all ?? [],
    agent_queue_get: (args: any) => {
      core.calls.push(`get:${args.hostId}`);
      return core.state;
    },
    agent_queue_set: (args: any) => {
      core.calls.push(`set:${args.hostId}:${args.enabled}:${args.ttlSecs}:${args.loadPct}:${args.ramFreePct}`);
      fail("set");
      return { enabled: args.enabled, ttlSecs: args.ttlSecs, loadPct: args.loadPct, ramFreePct: args.ramFreePct };
    },
    agent_queue_pause: (args: any) => {
      core.calls.push(`pause:${args.hostId}:${args.on}`);
    },
    agent_queue_cancel: (args: any) => {
      core.calls.push(`cancel:${args.hostId}:${args.jobId}`);
      fail("cancel");
    },
    agent_plan_approve: (args: any) => {
      core.calls.push(`approve:${args.id}:${args.besideJobId}`);
      return true;
    },
    agent_queue_run_now: (args: any) => {
      core.calls.push(`run-now:${args.hostId}:${args.jobId}`);
    },
    agent_queue_advice: (args: any) => {
      core.calls.push(`advice:${args.hostId}`);
      return core.advice ?? null;
    },
  } as never);
  await page.goto(path);
}
const acted = (core: Core) => core.calls.filter((c) => !c.startsWith("get"));

test.describe("Очередь агента (#318): панель у сервера", () => {
  test("пункт «Очередь агента» в меню сервера открывает экран", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core, "/hosts");
    await page.getByTestId("host-row").getByTestId("host-manage").click();
    await page.getByTestId("host-hub-tab-agent-queue").click();
    await expect(page.getByTestId("queue-page")).toBeVisible();
    await expect(page.getByTestId("queue-host")).toContainText("prod");
    expect(core.calls).toContain("get:1");
  });

  test("пустая очередь: ничего не идёт, никто не ждёт, пять свободных мест", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core);
    await expect(page.getByTestId("queue-running-none")).toBeVisible();
    await expect(page.getByTestId("queue-waiting-none")).toBeVisible();
    await expect(page.getByTestId("queue-free")).toHaveText("Bo‘sh joylar: 5 tadan 5 ta");
    await expect(page.getByTestId("queue-disabled")).toHaveCount(0);
  });

  test("что идёт и что ждёт: замысел цитатой и текстом, шаги, срок, причина ожидания", async ({ page }) => {
    const evil = '<img src=x onerror="window.__pwned=1"> удалить всё';
    const core: Core = {
      calls: [],
      state: {
        ...snap({
          running: RUNNING,
          waiting: [wait("job-2", "busy", { intent: evil }), wait("job-3", "load"), wait("job-4", "order"), wait("job-5", "новая-причина")],
          freeSlots: 1,
        }),
        settings: SETTINGS,
      },
    };
    await open(page, core);
    const running = page.getByTestId("queue-running-job");
    await expect(running.getByTestId("queue-intent")).toHaveText("Обновить nginx");
    await expect(running.getByTestId("queue-running-step")).toHaveText("3 qadamdan 2-qadam");
    await expect(running.getByTestId("queue-running-time")).toContainText("1 daq");
    await expect(running).toContainText("Agent o‘zini claude-mcp deb atadi");

    const jobs = page.getByTestId("queue-job");
    await expect(jobs).toHaveCount(4);
    await expect(jobs.nth(0).getByTestId("queue-intent")).toHaveText(evil);
    await expect(page.locator("[data-testid='queue-page'] img")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__pwned)).toBeUndefined();
    await expect(jobs.nth(0).getByTestId("queue-expires")).toContainText("daq");
    await expect(jobs.nth(0).getByTestId("queue-reason")).toContainText("oldingi vazifa bajarilmoqda");
    await expect(jobs.nth(1).getByTestId("queue-reason")).toContainText("yuklama 80%");
    await expect(jobs.nth(2).getByTestId("queue-reason")).toContainText("O‘z navbatini kutmoqda");
    // Незнакомая причина — общая фраза, а не сырое слово ядра.
    await expect(jobs.nth(3).getByTestId("queue-reason")).toHaveText("Kutmoqda.");
  });

  test("короткая идёт рядом с тяжёлой: два блока, у каждого своя отмена", async ({ page }) => {
    const light = { ...RUNNING, jobId: "job-l", intent: "Права на каталог", steps: 1, step: 1 };
    const core: Core = {
      calls: [],
      state: {
        ...snap({
          running: RUNNING,
          runningLight: light,
          waiting: [wait("job-2", "own", { light: true }), wait("job-3", "light", { light: false })],
        }),
        settings: SETTINGS,
      },
    };
    await open(page, core);
    const heavy = page.getByTestId("queue-running-job");
    const quick = page.getByTestId("queue-running-light");
    await expect(heavy.getByTestId("queue-intent")).toHaveText("Обновить nginx");
    await expect(heavy.getByTestId("queue-light")).toHaveCount(0);
    await expect(quick.getByTestId("queue-intent")).toHaveText("Права на каталог");
    await expect(quick.getByTestId("queue-light")).toHaveText("qisqa");

    const jobs = page.getByTestId("queue-job");
    await expect(jobs.nth(0).getByTestId("queue-light")).toBeVisible();
    await expect(jobs.nth(0).getByTestId("queue-reason")).toContainText("shu sessiyasidagi oldingi vazifa");
    await expect(jobs.nth(1).getByTestId("queue-light")).toHaveCount(0);
    await expect(jobs.nth(1).getByTestId("queue-reason")).toHaveText("Qisqa vazifa tugashini kutmoqda.");

    await quick.getByTestId("queue-cancel").click();
    await expect(page.getByRole("alertdialog")).toContainText("ikkinchi vazifa to‘xtamaydi");
    await page.getByRole("alertdialog").getByRole("button", { name: "Vazifani bekor qilish" }).click();
    await expect.poll(() => acted(core)).toEqual(["cancel:1:job-l"]);

    // Тяжёлая закончилась — лёгкая осталась одна, «ничего не идёт» не пишем.
    await emitTauriEvent(page, "agent://queue", snap({ runningLight: light }));
    await expect(heavy).toHaveCount(0);
    await expect(quick).toBeVisible();
    await expect(page.getByTestId("queue-running-none")).toHaveCount(0);
  });

  test("очередь меняется по событию; чужой сервер не трогает экран", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core);
    await expect(page.getByTestId("queue-waiting-none")).toBeVisible();
    await emitTauriEvent(page, "agent://queue", snap({ hostId: 2, waiting: [wait("x", "busy")] }));
    await expect(page.getByTestId("queue-job")).toHaveCount(0);
    await emitTauriEvent(page, "agent://queue", snap({ waiting: [wait("job-2", "paused")], paused: true, freeSlots: 4 }));
    await expect(page.getByTestId("queue-job")).toHaveCount(1);
    await expect(page.getByTestId("queue-paused")).toBeVisible();
    await expect(page.getByTestId("queue-reason")).toContainText("navbat pauzada");
  });

  test("«Запустить сейчас» и «Пауза» уходят ядру с номером сервера и задачи", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap({ waiting: [wait("job-2", "load")] }), settings: SETTINGS } };
    await open(page, core);
    await page.getByTestId("queue-run-now").click();
    await expect.poll(() => acted(core)).toEqual(["run-now:1:job-2"]);
    await page.getByTestId("queue-pause").click();
    await expect.poll(() => acted(core)).toEqual(["run-now:1:job-2", "pause:1:true"]);
    await emitTauriEvent(page, "agent://queue", snap({ paused: true }));
    await expect(page.getByTestId("queue-pause")).toHaveText("Davom ettirish");
    await page.getByTestId("queue-pause").click();
    await expect.poll(() => acted(core)).toContain("pause:1:false");
  });

  test("«Отменить» спрашивает: у идущей задачи сказано, что шаги не откатятся; отказ ничего не шлёт", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap({ running: RUNNING, waiting: [wait("job-2", "busy")] }), settings: SETTINGS } };
    await open(page, core);
    await page.getByTestId("queue-running-job").getByTestId("queue-cancel").click();
    let dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("ishga tushib bo‘lgan qadam oxirigacha yetishi mumkin");
    await expect(dialog).toContainText("bajarilgan qadamlar qaytarilmaydi");
    await expect(dialog).toContainText("Server navbati pauzaga qo‘yiladi");
    await expect(dialog).not.toContainText("ikkinchi vazifa");
    await expect(dialog.getByRole("button", { name: "Bekor qilmaslik" })).toBeFocused();
    await dialog.getByRole("button", { name: "Bekor qilmaslik" }).click();
    expect(acted(core)).toEqual([]);

    await page.getByTestId("queue-job").getByTestId("queue-cancel").click();
    dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("navbatdan olib tashlanadi");
    await dialog.getByRole("button", { name: "Vazifani bekor qilish" }).click();
    await expect.poll(() => acted(core)).toEqual(["cancel:1:job-2"]);
  });

  test("отказ ядра виден своей фразой", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap({ waiting: [wait("job-2", "busy")] }), settings: SETTINGS }, failOn: "cancel" };
    await open(page, core);
    await page.getByTestId("queue-job").getByTestId("queue-cancel").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Vazifani bekor qilish" }).click();
    await expect(page.getByTestId("queue-error")).toBeVisible();
    await expect(page.getByTestId("queue-error")).not.toContainText("errors.");
  });
});

test.describe("Очередь агента (#318): шаг, измеренная нагрузка, значок в списке", () => {
  test("задача ещё не начата — так и сказано; у ждущей названа измеренная нагрузка рядом с порогом", async ({ page }) => {
    const core: Core = {
      calls: [],
      state: {
        ...snap({
          running: { ...RUNNING, step: 0 },
          waiting: [wait("job-2", "load", { load: { loadPct: 143.6, ramFreePct: 7.2, at: Date.now() } }), wait("job-3", "load")],
        }),
        settings: SETTINGS,
      },
    };
    await open(page, core);
    await expect(page.getByTestId("queue-running-step")).toHaveText("Hali boshlanmagan, qadamlar: 3");
    const reasons = page.getByTestId("queue-reason");
    await expect(reasons.nth(0)).toContainText("yuklama 144%, chegara 80%");
    await expect(reasons.nth(0)).toContainText("bo‘sh xotira 7%, chegara 10%");
    // Пробы ещё не было — только пороги, выдуманных чисел нет.
    await expect(reasons.nth(1)).toContainText("yuklama 80%");
    await expect(reasons.nth(1)).not.toContainText("144");
  });

  test("сервер занят проверкой, которую запустил человек: причина так и названа", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap({ busyByHuman: true, humanKind: "audit", waiting: [wait("job-2", "busy")] }), settings: SETTINGS } };
    await open(page, core);
    await expect(page.getByTestId("queue-reason")).toHaveText("Kutmoqda: server tekshirilmoqda.");
    // Идёт «Защита» — названа она, а не проверка.
    await emitTauriEvent(page, "agent://queue", snap({ busyByHuman: true, humanKind: "protect", waiting: [wait("job-2", "busy")] }));
    await expect(page.getByTestId("queue-reason")).toHaveText("Kutmoqda: serverda «Himoya» ishlamoqda.");
    // Вид действия не назван — общая строка, без догадок.
    await emitTauriEvent(page, "agent://queue", snap({ busyByHuman: true, humanKind: null, waiting: [wait("job-2", "busy")] }));
    await expect(page.getByTestId("queue-reason")).toHaveText("Kutmoqda: server siz boshlagan amal bilan band.");
    await emitTauriEvent(page, "agent://queue", snap({ busyByHuman: false, humanKind: null, running: RUNNING, waiting: [wait("job-2", "busy")] }));
    await expect(page.getByTestId("queue-reason")).toContainText("oldingi vazifa bajarilmoqda");
  });

  test("в списке серверов значок «в очереди N»: из снимка при запуске и по событию; пусто — значка нет", async ({ page }) => {
    const core: Core = {
      calls: [],
      state: { ...snap(), settings: SETTINGS },
      all: [snap({ waiting: [wait("job-2", "busy"), wait("job-3", "order")], freeSlots: 3 })],
    };
    await open(page, core, "/hosts");
    const badge = page.getByTestId("host-row").getByTestId("host-queue-badge");
    await expect(badge).toHaveText("navbatda: 2");
    await emitTauriEvent(page, "agent://queue", snap({ waiting: [wait("job-3", "busy")], freeSlots: 4 }));
    await expect(badge).toHaveText("navbatda: 1");
    // Идущая задача в счёт ожидающих не входит.
    await emitTauriEvent(page, "agent://queue", snap({ running: RUNNING }));
    await expect(badge).toHaveCount(0);
  });
});

test.describe("Язык уведомлений (#319)", () => {
  test("язык окна записывается в настройку app.locale при запуске и при смене", async ({ page }) => {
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
      agent_queue_all: () => [],
    } as never);
    await page.goto("/hosts");
    await expect.poll(() => settings["app.locale"]).toBe("uz");
    await page.evaluate(() => localStorage.setItem("locale", "tr"));
    await page.reload();
    await expect.poll(() => settings["app.locale"]).toBe("tr");
  });
});

test.describe("Очередь агента (#318): настройки и совет", () => {
  test("выключенная очередь: сказано словами; включение и срок сохраняются одним вызовом, границы зажаты", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: { ...SETTINGS, enabled: false } } };
    await open(page, core);
    await expect(page.getByTestId("queue-disabled")).toBeVisible();
    await expect(page.getByTestId("queue-enabled")).not.toBeChecked();
    await expect(page.getByTestId("queue-ttl")).toHaveValue("30");
    await expect(page.getByTestId("queue-save")).toBeDisabled();

    await page.getByTestId("queue-enabled").check();
    await page.getByTestId("queue-ttl").fill("500");
    await page.getByTestId("queue-load").fill("5");
    await page.getByTestId("queue-save").click();
    await expect.poll(() => acted(core)).toEqual(["set:1:true:7200:10:10"]);
    await expect(page.getByTestId("queue-ttl")).toHaveValue("120");
    await expect(page.getByTestId("queue-saved")).toBeVisible();
    await expect(page.getByTestId("queue-disabled")).toHaveCount(0);
  });

  test("совет не спрашивается сам и ничего не включает: только текст", async ({ page }) => {
    const core: Core = {
      calls: [],
      state: { ...snap(), settings: { ...SETTINGS, enabled: false } },
      advice: { load: { load1: 3.5, cores: 1, memTotalKb: 1024 * 1024, memAvailableKb: 64 * 1024 }, recommended: true, pressure: "memory" },
    };
    await open(page, core);
    await expect(page.getByTestId("queue-settings")).toBeVisible();
    expect(core.calls.filter((c) => c.startsWith("advice"))).toEqual([]);

    await page.getByTestId("queue-advice-check").click();
    await expect(page.getByTestId("queue-advice-load")).toContainText("3.50");
    await expect(page.getByTestId("queue-advice-recommended")).toContainText("bo‘sh xotira kam");
    await expect(page.getByTestId("queue-advice-recommended")).toContainText("Navbatni yoqish tavsiya etiladi");
    await expect(page.getByTestId("queue-enabled")).not.toBeChecked();
    expect(core.calls.filter((c) => c.startsWith("set"))).toEqual([]);
  });

  test("совет: сервер справляется — так и сказано; узнать не удалось — тоже словами", async ({ page }) => {
    const core: Core = {
      calls: [],
      state: { ...snap(), settings: SETTINGS },
      advice: { load: { load1: 0.1, cores: 8, memTotalKb: 16 * 1024 * 1024, memAvailableKb: 12 * 1024 * 1024 }, recommended: false, pressure: null },
    };
    await open(page, core);
    await page.getByTestId("queue-advice-check").click();
    await expect(page.getByTestId("queue-advice-ok")).toBeVisible();

    const none: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, none);
    await page.getByTestId("queue-advice-check").click();
    await expect(page.getByTestId("queue-advice-failed")).toBeVisible();
  });
});

test.describe("Очередь агента (#318): окно подтверждения плана", () => {
  const PLAN = {
    id: "plan-q",
    host: "prod",
    hostId: 1,
    hostAddress: "10.0.0.5",
    hostUser: "deploy",
    client: "claude-mcp",
    agent: "",
    session: "1a2b",
    intent: "Перезапустить nginx",
    steps: [{ kind: "service", title: "systemctl reload nginx" }],
    expiresAt: Date.now() + 300_000,
  };

  test("сервер занят: до ответа сказано про очередь, число впереди и срок", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core, "/hosts");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, queue: { ahead: 2, ttlSecs: 1800 } });
    const note = page.getByTestId("agent-plan-queue");
    await expect(note).toContainText("Server band: reja navbatga turadi, undan oldin 2 ta");
    await expect(note).toContainText("30 daqiqadan kechikmay");
    await expect(note).toContainText("olib tashlanadi");
  });

  test("короткий план: сказано, что чужую тяжёлую не ждёт, и сколько ждёт на деле", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core, "/hosts");
    const note = page.getByTestId("agent-plan-queue");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, queue: { ahead: 0, ttlSecs: 1800, light: true } });
    await expect(note).toContainText("yonma-yon bajariladi");
    await expect(note).toContainText("ko‘pi bilan 30 daqiqa");
    await expect(note).not.toContainText("Server band");

    await open(page, core, "/hosts");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, id: "plan-l", queue: { ahead: 1, ttlSecs: 1800, light: true } });
    await expect(note).toContainText("undan oldin 1 ta bor");
  });

  test("задача рядом сменилась при открытом окне: щелчок вдогонку не подтверждает, после замка уходит номер новой", async ({ page }) => {
    const queue = (beside: unknown) => ({ ahead: 0, ttlSecs: 1800, light: true, beside });
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core, "/hosts");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, queue: queue(null) });
    const approve = page.getByTestId("agent-plan-approve");
    const beside = page.getByTestId("agent-plan-beside");
    await expect(approve).toHaveAttribute("aria-disabled", "false");
    await expect(beside).toHaveCount(0);
    const before = await approve.boundingBox();

    const evil = '<img src=x onerror="window.__pwned=1"> собрать проект';
    await emitTauriEvent(page, "agent://plan_queue", { id: "plan-q", queue: queue({ jobId: "job-a", intent: evil }) });
    await expect(page.getByTestId("agent-plan-beside-intent")).toHaveText(evil);
    await expect(beside).toHaveAttribute("data-changed", "true");
    expect(await page.evaluate(() => (window as any).__pwned)).toBeUndefined();
    // Строка появилась — кнопки остались на месте.
    expect((await approve.boundingBox())?.y).toBe(before?.y);
    await expect(approve).toHaveAttribute("aria-disabled", "false");

    // То же самое ещё раз — не смена: замок не включается.
    const relocked = await page.evaluate(async (payload) => {
      (window as any).__emitTauriEvent("agent://plan_queue", payload);
      await new Promise((done) => setTimeout(done, 50));
      return document.querySelector("[data-testid='agent-plan-approve']")!.getAttribute("aria-disabled");
    }, { id: "plan-q", queue: queue({ jobId: "job-a", intent: evil }) });
    expect(relocked).toBe("false");

    // Смена и щелчок через 100 мс — внутри страницы, чтобы задержки теста не мешали.
    await page.evaluate(async (payload) => {
      (window as any).__emitTauriEvent("agent://plan_queue", payload);
      await new Promise((done) => setTimeout(done, 100));
      document.querySelector<HTMLElement>("[data-testid='agent-plan-approve']")!.click();
    }, { id: "plan-q", queue: queue({ jobId: "job-b", intent: "обновить базу" }) });
    await expect(page.getByTestId("agent-plan-beside-intent")).toHaveText("обновить базу");
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    expect(acted(core)).toEqual([]);

    await expect(approve).toHaveAttribute("aria-disabled", "false");
    await approve.click();
    await expect.poll(() => acted(core)).toEqual(["approve:plan-q:job-b"]);
  });

  test("смена очереди у чужого плана окно не трогает; соседа нет — уходит «никакой»", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core, "/hosts");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, queue: { ahead: 0, ttlSecs: 1800, light: true, beside: null } });
    await emitTauriEvent(page, "agent://plan_queue", {
      id: "другой",
      queue: { ahead: 0, ttlSecs: 1800, light: true, beside: { jobId: "job-x", intent: "чужое" } },
    });
    const approve = page.getByTestId("agent-plan-approve");
    await expect(approve).toHaveAttribute("aria-disabled", "false");
    await expect(page.getByTestId("agent-plan-beside")).toHaveCount(0);
    await approve.click();
    await expect.poll(() => acted(core)).toEqual(["approve:plan-q:null"]);
  });

  test("очередь включена, но впереди никого: «подождёт, если занят»; без очереди строки нет", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core, "/hosts");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, queue: { ahead: 0, ttlSecs: 600 } });
    await expect(page.getByTestId("agent-plan-queue")).toContainText("navbat yoqilgan");
    await expect(page.getByTestId("agent-plan-queue")).toContainText("10 daqiqadan kechikmay");
    await expect(page.getByTestId("agent-plan-queue")).not.toContainText("Server band");

    const plain: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, plain, "/hosts");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, id: "plan-p", queue: null });
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await expect(page.getByTestId("agent-plan-queue")).toHaveCount(0);
  });
});

test.describe("Уведомления с кнопками (#319): настройки и карточка плана", () => {
  async function openSettings(page: Page, settings: Record<string, string>) {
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
    await page.getByRole("navigation").getByRole("button", { name: "SSH", exact: true }).click();
  }

  test("три переключателя выключены; «длинные планы» недоступны без подтверждения", async ({ page }) => {
    const settings: Record<string, string> = {};
    await openSettings(page, settings);
    await expect(page.getByTestId("notify-details")).not.toBeChecked();
    await expect(page.getByTestId("notify-confirm")).not.toBeChecked();
    await expect(page.getByTestId("notify-confirm-long")).not.toBeChecked();
    await expect(page.getByTestId("notify-confirm-long")).toBeDisabled();
    // Подтверждение недоступно, пока не включены подробности.
    await expect(page.getByTestId("notify-confirm")).toBeDisabled();
    await expect(page.getByTestId("notify-details-hint")).toContainText("«Ochish» va «Rad etish» tugmalari");
    await expect(page.getByTestId("notify-confirm-long-hint")).toContainText("bildirishnomaga to‘liq sig‘sa");
    // Последствия сказаны до включения.
    await expect(page.getByTestId("notify-details-hint")).toContainText("boshqa ilovalar va ekran yonidagi odamlar");
    await expect(page.getByTestId("notify-confirm-hint")).toContainText("Linux");

    await page.getByTestId("notify-details").check();
    await expect.poll(() => settings["notify.details"]).toBe("1");
    expect(settings["notify.confirm"]).toBeUndefined();
    await expect(page.getByTestId("notify-confirm")).toBeEnabled();
  });

  test("выключение подробностей сбрасывает подтверждение и планы из нескольких шагов", async ({ page }) => {
    const settings: Record<string, string> = { "notify.details": "1", "notify.confirm": "1", "notify.confirm_long": "1" };
    await openSettings(page, settings);
    await expect(page.getByTestId("notify-confirm")).toBeChecked();
    await page.getByTestId("notify-details").uncheck();
    await expect.poll(() => settings["notify.details"]).toBe("0");
    await expect.poll(() => settings["notify.confirm"]).toBe("0");
    await expect.poll(() => settings["notify.confirm_long"]).toBe("0");
    await expect(page.getByTestId("notify-confirm")).toBeDisabled();
    await expect(page.getByTestId("notify-confirm")).not.toBeChecked();
    await expect(page.getByTestId("notify-confirm-long")).not.toBeChecked();
  });

  test("запись «подтверждать» без подробностей не считается включённой", async ({ page }) => {
    await openSettings(page, { "notify.confirm": "1", "notify.confirm_long": "1" });
    await expect(page.getByTestId("notify-confirm")).not.toBeChecked();
    await expect(page.getByTestId("notify-confirm-long")).not.toBeChecked();
  });

  test("выключение подтверждения выключает и длинные планы", async ({ page }) => {
    const settings: Record<string, string> = { "notify.details": "1", "notify.confirm": "1", "notify.confirm_long": "1" };
    await openSettings(page, settings);
    await expect(page.getByTestId("notify-confirm-long")).toBeChecked();
    await page.getByTestId("notify-confirm").uncheck();
    await expect.poll(() => settings["notify.confirm"]).toBe("0");
    await expect.poll(() => settings["notify.confirm_long"]).toBe("0");
    await expect(page.getByTestId("notify-confirm-long")).toBeDisabled();
    await expect(page.getByTestId("notify-confirm-long")).not.toBeChecked();
  });

  test("запись «длинные планы» без подтверждения не считается включённой", async ({ page }) => {
    await openSettings(page, { "notify.confirm_long": "1" });
    await expect(page.getByTestId("notify-confirm-long")).not.toBeChecked();
  });

  test("план подтвердили из уведомления: карточка закрывается сама, без пометки об отказе", async ({ page }) => {
    const core: Core = { calls: [], state: { ...snap(), settings: SETTINGS } };
    await open(page, core, "/hosts");
    await emitTauriEvent(page, "agent://plan", {
      id: "plan-n",
      host: "prod",
      hostId: 1,
      hostAddress: "10.0.0.5",
      hostUser: "deploy",
      client: "claude-mcp",
      agent: "",
      session: "1a2b",
      intent: "Перезапустить nginx",
      steps: [{ kind: "service", title: "systemctl reload nginx" }],
      expiresAt: Date.now() + 300_000,
      queue: null,
    });
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await emitTauriEvent(page, "agent://plan_gone", { id: "plan-n", reason: "approved" });
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    await expect(page.getByTestId("agent-plan-gone")).toHaveCount(0);
  });
});
