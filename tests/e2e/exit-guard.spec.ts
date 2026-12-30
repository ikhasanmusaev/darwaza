import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * «Закрыть Darwaza?» и вопрос о вкладке, на которой что-то идёт.
 *
 * Спрашивать ли о выходе, решает ядро (его тесты — в `src-tauri`): терять
 * нечего — события нет, и окна нет. Здесь — показ, ответ и соседство с планом.
 */
const NOTHING = {
  agent: [] as unknown[],
  agentQueue: 0,
  plansWaiting: 0,
  transfers: 0,
  transfersPercent: null as number | null,
  checks: [] as unknown[],
  sessions: 0,
  forwards: 0,
  recordings: 0,
  fileEdits: 0,
};
type State = typeof NOTHING;

const FULL: State = {
  agent: [
    { hostId: 1, host: "alpha", step: 3, total: 7 },
    { hostId: 2, host: "beta", step: null, total: null },
  ],
  agentQueue: 2,
  plansWaiting: 1,
  transfers: 3,
  transfersPercent: 40,
  checks: [
    { hostId: 2, host: "beta", kind: "traces", rollback: null, rollbackSecs: null },
    { hostId: 1, host: "alpha", kind: "protect", rollback: "armed", rollbackSecs: 250 },
  ],
  sessions: 4,
  forwards: 1,
  recordings: 1,
  fileEdits: 1,
};

const PLAN = {
  id: "plan-1",
  hostId: 1,
  host: "alpha",
  hostAddress: "10.0.0.1",
  hostUser: "deploy",
  client: "claude-mcp",
  agent: "",
  session: "1a2b",
  intent: "reload nginx",
  expiresAt: Date.now() + 300_000,
  queue: null,
  steps: [{ kind: "run", title: "nginx -t" }],
};

function core(now: State = NOTHING) {
  let connected = 0;
  let transfer = 0;
  const box = { now, calls: [] as string[], settings: {} as Record<string, string>, closed: [] as string[], sent: [] as string[], failConfirm: false };
  const host = (id: number, name: string) => ({
    id, groupId: null, name, hostname: `10.0.0.${id}`, port: 22, username: "root", identityId: null,
    authMethod: "password", color: null, icon: null, jumpHostId: null, forwardAgent: false, keepAliveInterval: 30,
    description: null, lastConnectedAt: null, createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
  });
  const handlers = {
    hosts_list: () => [host(1, "alpha"), host(2, "beta")],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({ ...box.settings }),
    settings_get: () => null,
    settings_set: (a: any) => {
      box.calls.push(`set:${a.key}=${a.value}`);
      box.settings[a.key] = a.value;
    },
    ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: `s-${++connected}` }),
    ssh_disconnect: (a: any) => void box.closed.push(a.sessionId),
    ssh_latency: () => 12,
    ssh_send: (a: any) => void box.sent.push(new TextDecoder().decode(Uint8Array.from(a.data))),
    ssh_resize: () => {},
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    agent_plans_pending: () => [],
    agent_plan_approve: () => (box.calls.push("plan:approve"), true),
    agent_plan_reject: () => (box.calls.push("plan:reject"), true),
    recordings_active: () => [],
    recordings_list: () => [],
    recordings_dir: () => "/rec",
    recordings_total_size: () => 0,
    transfer_tree: () => `t-${++transfer}`,
    exit_state: () => box.now,
    exit_shown: () => void box.calls.push("shown"),
    exit_confirm: () => {
      box.calls.push("confirm");
      if (box.failConfirm) throw new Error("boom");
    },
  };
  return { box, handlers };
}

const dialog = (page: Page) => page.getByTestId("exit-dialog");
const ask = (page: Page, state: State) => emitTauriEvent(page, "app://exit_requested", state);
const kinds = (page: Page) =>
  page.getByTestId("exit-line").evaluateAll((all) => all.map((el) => el.getAttribute("data-kind")));
/** Замок отпёрся: кнопку можно нажимать. */
const unlocked = (page: Page, id: string) => expect(page.getByTestId(id)).toHaveAttribute("aria-disabled", "false");

/**
 * Щёлкнуть по кнопке в тот миг, когда она появится. Ставится ДО действия,
 * которое её покажет, и щёлкает в самой странице: щелчок отдельной командой
 * теста на загруженной машине приходит уже к отпертому замку.
 */
const clickOnAppear = (page: Page, id: string) =>
  page.evaluate((testid) => {
    (window as any).__appeared = new Promise<boolean>((resolve) => {
      const observer = new MutationObserver(() => {
        const button = document.querySelector<HTMLElement>(`[data-testid="${testid}"]`);
        if (!button) return;
        observer.disconnect();
        const locked = button.getAttribute("aria-disabled") === "true";
        button.click();
        resolve(locked);
      });
      observer.observe(document.body, { childList: true, subtree: true });
    });
  }, id);
/** Кнопка появилась, щелчок сделан; был ли замок в этот миг заперт. */
const appearedLocked = (page: Page) => page.evaluate(() => (window as any).__appeared as Promise<boolean>);

async function start(page: Page, now?: State) {
  const c = core(now);
  await mockTauriInvoke(page, c.handlers);
  await page.goto("/hosts");
  await expect(page.getByTestId("host-row")).toHaveCount(2);
  return c.box;
}

async function openTab(page: Page, name: string, expected: number) {
  await page.getByTestId("library-tab").click();
  await page.getByTestId("host-row").filter({ hasText: name }).getByRole("button", { name: "Ulanish", exact: true }).click();
  await expect(page.getByTestId("session-tab")).toHaveCount(expected);
}

const upload = (page: Page, sessionId: string) =>
  page.evaluate(async (id) => {
    const { useTransfersStore } = await import("/src/stores/transfers.ts" as string);
    const store = useTransfersStore();
    await store.init();
    return store.startTree({ kind: "local" }, "/home/tester/a.bin", false, { kind: "remote", sessionId: id }, "/srv");
  }, sessionId);

const progress = (id: string, status: string) => ({ id, kind: "upload", name: "a.bin", transferred: 1, total: 10, status });

test.describe("выход из программы", () => {
  test("перечислено всё, что прервётся, без нулевых строк; список живой", async ({ page }) => {
    const box = await start(page, FULL);
    await ask(page, FULL);

    await expect(dialog(page)).toBeVisible();
    expect(await kinds(page)).toEqual([
      "agentStep", "agentRun", "agentQueue", "plansWaiting", "protect", "traces",
      "fileEdits", "transfersPercent", "recordings", "sessions", "forwards",
    ]);
    const lines = page.getByTestId("exit-line");
    await expect(lines.nth(0)).toContainText("alpha");
    await expect(lines.nth(0)).toContainText("7 qadamdan 3-qadam");
    await expect(lines.nth(7)).toContainText("3, 40% tayyor");
    // Пояснение у агента одно, под последней его строкой.
    await expect(lines.nth(0).getByTestId("exit-note")).toHaveCount(0);
    await expect(lines.nth(1).getByTestId("exit-note")).toHaveCount(1);

    // Часть закончилась, пока окно открыто.
    box.now = { ...NOTHING, agent: [{ hostId: 1, host: "alpha", step: 4, total: 7 }], sessions: 1 };
    await expect(lines).toHaveCount(2, { timeout: 5000 });
    await expect(lines.nth(0)).toContainText("7 qadamdan 4-qadam");

    // Закончилось всё: окно говорит об этом, а не пропадает.
    box.now = NOTHING;
    await expect(lines).toHaveCount(0, { timeout: 5000 });
    await expect(dialog(page)).toContainText("Hammasi tugadi");
    await expect(page.getByTestId("exit-confirm")).toHaveText("Yopish");
  });

  test("«Защита»: у каждого этапа свои слова, срок возврата — от ядра", async ({ page }) => {
    const at = (rollback: string | null, rollbackSecs: number | null = null): State => ({
      ...NOTHING,
      checks: [{ hostId: 1, host: "alpha", kind: "protect", rollback, rollbackSecs }],
    });
    const box = await start(page, at("before"));
    await ask(page, box.now);
    const notes = page.getByTestId("exit-note");
    const keys = () => notes.evaluateAll((all) => all.map((el) => el.getAttribute("data-note")));
    const stages: [State, string][] = [
      [at("before"), "protectBefore"],
      [at("armed", 250), "protectArmed"],
      [at("armed", 0), "protectArmedNow"],
      [at("released"), "protectReleased"],
      [at("none"), "protectNone"],
      [at(null), "protectUnknown"],
    ];
    for (const [now, key] of stages) {
      box.now = now;
      await expect.poll(keys, { timeout: 5000 }).toEqual([key, "protectAfter"]);
      // 250 секунд — это «не позже чем через 5 минут».
      if (key === "protectArmed") await expect(notes.first()).toContainText("5 daqiqada");
    }
  });

  test("фокус на «Остаться»; Enter и Esc оставляют программу открытой", async ({ page }) => {
    const box = await start(page, FULL);
    for (const key of ["Enter", "Escape"]) {
      await ask(page, FULL);
      await expect(page.getByTestId("exit-cancel")).toBeFocused();
      await page.keyboard.press(key);
      await expect(dialog(page)).toHaveCount(0);
    }
    expect(box.calls.filter((c) => c === "confirm")).toEqual([]);
  });

  test("закрывает только щелчок после замка; повторный крестик согласием не считается", async ({ page }) => {
    const box = await start(page, FULL);
    // Щелчок в первые мгновения: кнопка не серая, но нажатие не принято.
    await clickOnAppear(page, "exit-confirm");
    await ask(page, FULL);
    expect(await appearedLocked(page)).toBe(true);
    await expect(dialog(page)).toBeVisible();
    expect(box.calls).not.toContain("confirm");

    await ask(page, FULL);
    await expect(dialog(page)).toHaveCount(1);
    // Ядро получает ответ «вид жив» на каждое событие.
    await expect.poll(() => box.calls.filter((c) => c === "shown").length).toBe(2);
    expect(box.calls).not.toContain("confirm");

    await unlocked(page, "exit-confirm");
    await page.getByTestId("exit-confirm").click();
    await expect.poll(() => box.calls.filter((c) => c === "confirm").length).toBe(1);
  });

  test("выйти не получилось — сказано в окне, и можно остаться", async ({ page }) => {
    const box = await start(page, FULL);
    box.failConfirm = true;
    await ask(page, FULL);
    // Выделено «Остаться», а не выход.
    await expect(page.getByTestId("exit-cancel")).toHaveClass(/border-accent/);
    await expect(page.getByTestId("exit-confirm")).not.toHaveClass(/accent/);
    await unlocked(page, "exit-confirm");
    await page.getByTestId("exit-confirm").click();
    await expect(page.getByTestId("exit-failure")).toBeVisible();
    await page.getByTestId("exit-cancel").click();
    await expect(dialog(page)).toHaveCount(0);
  });

  test("второй Enter после «Остаться» не уходит в терминал с набранной командой", async ({ page }) => {
    const box = await start(page, FULL);
    await openTab(page, "alpha", 1);
    await emitTauriEvent(page, "session:status", { sessionId: "s-1", status: "CONNECTED", error: null });
    const terminal = page.locator('[data-session-id="s-1"] .xterm-helper-textarea');
    await terminal.focus();
    await page.keyboard.type("reboot");
    await expect.poll(() => box.sent.join("")).toBe("reboot");

    await ask(page, FULL);
    await expect(page.getByTestId("exit-cancel")).toBeFocused();
    await page.keyboard.press("Enter");
    await page.keyboard.press("Enter");
    await expect(dialog(page)).toHaveCount(0);
    await expect(terminal).toBeFocused();
    await expect(page.getByTestId("exit-gap")).toHaveCount(0);
    expect(box.sent.join("")).toBe("reboot");

    // Пауза прошла — терминал снова получает всё.
    await page.keyboard.press("Enter");
    await expect.poll(() => box.sent.join("")).toBe("reboot\r");
  });

  test("второй Enter после «Остаться» не нажимает кнопку окна под вопросом", async ({ page }) => {
    const box = await start(page, FULL);
    await page.goto("/settings?section=ssh");
    await page.getByTestId("record-all").click();
    const yes = page.getByRole("button", { name: "Yozish", exact: true });
    await yes.focus();

    await ask(page, FULL);
    await expect(page.getByTestId("exit-cancel")).toBeFocused();
    await page.keyboard.press("Enter");
    await page.keyboard.press("Enter");
    await expect(dialog(page)).toHaveCount(0);
    await expect(yes).toBeFocused();
    await expect(page.getByTestId("exit-gap")).toHaveCount(0);
    expect(box.settings["recordings.auto"]).toBeUndefined();

    await page.keyboard.press("Enter");
    await expect.poll(() => box.settings["recordings.auto"]).toBe("true");
  });

  test("терять нечего: окна нет, и закрытие окна вид не перехватывает", async ({ page }) => {
    await start(page);
    await expect(dialog(page)).toHaveCount(0);
    // Подписка на это событие отменила бы закрытие: аварийный выход ядра перестал бы работать.
    const hooked = await page.evaluate(
      () => ((window as any).__TAURI_EVENT_LISTENERS__["tauri://close-requested"] ?? []).length,
    );
    expect(hooked).toBe(0);
  });

  test("«больше не спрашивать» есть только при одних терминалах и сохраняется при выходе", async ({ page }) => {
    const box = await start(page, { ...NOTHING, sessions: 2, forwards: 1 });
    await ask(page, box.now);
    await expect(dialog(page)).toBeVisible();
    await expect(page.getByTestId("exit-skip-next")).toHaveCount(0);

    // Проброс остановлен — остались одни терминалы.
    box.now = { ...NOTHING, sessions: 2 };
    await page.getByTestId("exit-skip-next").check({ timeout: 5000 });
    // Остались — настройка не тронута.
    await page.getByTestId("exit-cancel").click();
    await expect(dialog(page)).toHaveCount(0);
    expect(box.settings["exit.skip_terminals_only"]).toBeUndefined();

    await ask(page, box.now);
    await expect(page.getByTestId("exit-skip-next")).not.toBeChecked();
    await page.getByTestId("exit-skip-next").check();
    await unlocked(page, "exit-confirm");
    await page.getByTestId("exit-confirm").click();
    await expect.poll(() => box.calls.filter((c) => c === "confirm" || c.startsWith("set:exit."))).toEqual([
      "set:exit.skip_terminals_only=true",
      "confirm",
    ]);
  });

  test("тот же переключатель есть в настройках", async ({ page }) => {
    const box = await start(page);
    await page.goto("/settings?section=appearance");
    const toggle = page.getByTestId("exit-skip-terminals");
    await expect(toggle).not.toBeChecked();
    await toggle.check();
    await expect.poll(() => box.settings["exit.skip_terminals_only"]).toBe("true");
    await toggle.uncheck();
    await expect.poll(() => box.settings["exit.skip_terminals_only"]).toBe("false");
  });

  test("хранилище заперто: вопрос поверх экрана разблокировки, имён серверов в нём нет", async ({ page }) => {
    const c = core(FULL);
    await mockTauriInvoke(page, {
      ...c.handlers,
      master_status: () => ({ enabled: true, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    });
    await page.goto("/hosts");
    await expect(page.getByTestId("master-unlock-gate")).toBeVisible();
    await ask(page, FULL);
    await expect(dialog(page)).toBeVisible();
    await expect(dialog(page)).not.toContainText("alpha");
    await expect(dialog(page)).not.toContainText("beta");
    expect(await kinds(page)).toContain("agentCount");
    // Строка «Защиты» одна на все серверы, но что с ними станет, сказано и здесь.
    await expect(page.locator('[data-kind="protectCount"] [data-note="protectArmed"]')).toHaveCount(1);
    // Настоящий щелчок: окно сверху не только видно, но и нажимается.
    await page.getByTestId("exit-cancel").click();
    await expect(dialog(page)).toHaveCount(0);
  });
});

test.describe("выход и план агента", () => {
  test("на экране один вопрос; двойной щелчок по «Остаться» план не трогает", async ({ page }) => {
    const box = await start(page, FULL);
    await emitTauriEvent(page, "agent://plan", PLAN);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await unlocked(page, "agent-plan-approve");

    await ask(page, FULL);
    await expect(dialog(page)).toBeVisible();
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    await expect(page.getByTestId("exit-cancel")).toBeFocused();

    const at = (await page.getByTestId("exit-cancel").boundingBox())!;
    await clickOnAppear(page, "agent-plan-approve");
    await page.mouse.dblclick(at.x + at.width / 2, at.y + at.height / 2);
    await expect(dialog(page)).toHaveCount(0);

    // План вернулся, и его замок отсчитывает срок заново.
    expect(await appearedLocked(page)).toBe(true);
    await unlocked(page, "agent-plan-approve");
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    expect(box.calls.filter((c) => c.startsWith("plan:"))).toEqual([]);
  });

  test("удержанный Enter, которым остались, план не отклоняет", async ({ page }) => {
    const box = await start(page, FULL);
    await emitTauriEvent(page, "agent://plan", PLAN);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await ask(page, FULL);
    await expect(page.getByTestId("exit-cancel")).toBeFocused();

    await page.keyboard.down("Enter");
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await expect(page.getByTestId("agent-plan-reject")).toBeFocused();
    // Клавишу всё ещё держат: повторы до плана не доходят.
    await page.keyboard.down("Enter");
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    expect(box.calls.filter((c) => c.startsWith("plan:"))).toEqual([]);

    // Новое нажатие после паузы — уже ответ на план.
    await page.waitForTimeout(800);
    await page.keyboard.press("Enter");
    await expect.poll(() => box.calls.filter((c) => c.startsWith("plan:"))).toEqual(["plan:reject"]);
  });

  test("убранный план не принимает ни щелчков, ни клавиш", async ({ page }) => {
    const box = await start(page, FULL);
    await emitTauriEvent(page, "agent://plan", PLAN);
    await unlocked(page, "agent-plan-approve");
    const approve = (await page.getByTestId("agent-plan-approve").boundingBox())!;
    const [x, y] = [approve.x + approve.width / 2, approve.y + approve.height / 2];
    const planCalls = () => box.calls.filter((c) => c.startsWith("plan:"));

    // Щелчок в место, где стояла «Подтвердить».
    await ask(page, FULL);
    await unlocked(page, "exit-confirm");
    await page.mouse.click(x, y);
    expect(planCalls()).toEqual([]);

    // Пробел и Enter — ответ на вопрос о выходе («Остаться»), плану они не достаются.
    for (const key of ["Space", "Enter"]) {
      if ((await dialog(page).count()) === 0) await ask(page, FULL);
      await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
      await page.getByTestId("exit-cancel").focus();
      await page.keyboard.press(key);
      await expect(dialog(page)).toHaveCount(0);
    }
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    expect(planCalls()).toEqual([]);
    expect(box.calls).not.toContain("confirm");
  });

  test("срок ответа на план идёт и под вопросом о выходе: вышел — подтвердить нельзя", async ({ page }) => {
    const box = await start(page, FULL);
    await emitTauriEvent(page, "agent://plan", { ...PLAN, expiresAt: Date.now() + 3000 });
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await ask(page, FULL);
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    await page.waitForTimeout(3500);
    await page.getByTestId("exit-cancel").click();

    await expect(page.getByTestId("agent-plan-gone")).toBeVisible();
    await expect(page.getByTestId("agent-plan-approve")).toBeDisabled();
    expect(box.calls.filter((c) => c.startsWith("plan:"))).toEqual([]);
  });

  test("план, пришедший при открытом вопросе о выходе, ждёт ответа на него", async ({ page }) => {
    const box = await start(page, FULL);
    await ask(page, FULL);
    await expect(dialog(page)).toBeVisible();
    await emitTauriEvent(page, "agent://plan", PLAN);
    await unlocked(page, "exit-confirm");
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    await page.getByTestId("exit-confirm").click();
    await expect.poll(() => box.calls.includes("confirm")).toBe(true);
    expect(box.calls.filter((c) => c.startsWith("plan:"))).toEqual([]);
  });
});

test.describe("закрытие вкладки", () => {
  const tabs = (page: Page) => page.getByTestId("session-tab");
  const question = (page: Page) => page.getByTestId("close-tabs-dialog");

  test("на вкладке ничего не идёт — закрывается сразу", async ({ page }) => {
    await start(page);
    await openTab(page, "alpha", 1);
    await page.keyboard.press("Control+w");
    await expect(tabs(page)).toHaveCount(0);
    await expect(question(page)).toHaveCount(0);
  });

  test("идёт передача: крестик, средняя кнопка, Ctrl+W и меню спрашивают", async ({ page }) => {
    const box = await start(page);
    await openTab(page, "alpha", 1);
    await upload(page, "s-1");

    const ways = [
      () => tabs(page).getByRole("button").click(),
      () => tabs(page).click({ button: "middle" }),
      () => page.keyboard.press("Control+w"),
      async () => {
        await tabs(page).click({ button: "right" });
        await page.getByTestId("tab-menu-close").click();
      },
    ];
    for (const way of ways) {
      await way();
      await expect(question(page)).toBeVisible();
      await expect(page.getByTestId("close-tabs-line")).toHaveCount(1);
      await expect(page.getByTestId("close-tabs-line")).toHaveAttribute("data-kind", "transfers");
      await expect(page.getByTestId("close-tabs-cancel")).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(question(page)).toHaveCount(0);
      await expect(tabs(page)).toHaveCount(1);
    }
    expect(box.closed).toEqual([]);

    await page.keyboard.press("Control+w");
    await expect(page.getByTestId("close-tabs-cancel")).toHaveClass(/border-accent/);
    await expect(page.getByTestId("close-tabs-confirm")).not.toHaveClass(/accent/);
    await unlocked(page, "close-tabs-confirm");
    await page.getByTestId("close-tabs-confirm").click();
    await expect(tabs(page)).toHaveCount(0);
    expect(box.closed).toEqual(["s-1"]);
  });

  test("«Reconnect active session» закрывает старую вкладку, а не новую; при передаче спрашивает", async ({ page }) => {
    const box = await start(page);
    await openTab(page, "alpha", 1);
    const reconnect = async () => {
      await page.keyboard.press("Control+k");
      await page.getByRole("dialog").getByText("Reconnect active session").click();
    };
    await reconnect();
    await expect.poll(() => box.closed).toEqual(["s-1"]);
    await expect(tabs(page)).toHaveCount(1);
    await expect(page.locator('[data-session-id="s-2"]')).toBeVisible();

    await upload(page, "s-2");
    await reconnect();
    await expect(question(page)).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(question(page)).toHaveCount(0);
    expect(box.closed).toEqual(["s-1"]);
    await expect(tabs(page)).toHaveCount(1);
  });

  test("передача закончилась, пока окно открыто, — так и сказано", async ({ page }) => {
    await start(page);
    await openTab(page, "alpha", 1);
    const id = await upload(page, "s-1");
    await emitTauriEvent(page, "transfer:progress", progress(id, "RUNNING"));
    await page.keyboard.press("Control+w");
    await expect(page.getByTestId("close-tabs-line")).toHaveCount(1);
    await emitTauriEvent(page, "transfer:progress", progress(id, "DONE"));
    await expect(page.getByTestId("close-tabs-line")).toHaveCount(0);
    await expect(question(page)).toContainText("Hammasi tugadi");
  });

  test("«Закрыть другие» спрашивает о записи на одной из них и закрывает все разом", async ({ page }) => {
    await start(page);
    await openTab(page, "alpha", 1);
    await openTab(page, "beta", 2);
    await emitTauriEvent(page, "recording://changed", {
      sessionId: "s-1", active: true, path: "/rec/a.cast", name: "a.cast", reason: "manual",
    });
    // Вкладка без записи закрывается без вопроса — её здесь не трогаем: меню у второй.
    await tabs(page).nth(1).click({ button: "right" });
    await page.getByTestId("tab-menu-close-others").click();
    await expect(page.getByTestId("close-tabs-line")).toHaveAttribute("data-kind", "recordings");
    await unlocked(page, "close-tabs-confirm");
    await page.getByTestId("close-tabs-confirm").click();
    await expect(tabs(page)).toHaveCount(1);
    await expect(tabs(page)).toContainText("beta");
  });
});
