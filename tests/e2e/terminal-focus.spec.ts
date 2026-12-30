import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Перешли на вкладку сервера — можно сразу печатать. На каждый путь: набранное
 * после перехода приходит в терминал этой вкладки, а нажатие, которым закрыли
 * окно, не приходит. Локаль тестов — uz.
 */
function host(id: number, name: string) {
  return {
    id, groupId: null, name, hostname: `10.0.0.${id}`, port: 22, username: "root",
    identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
    forwardAgent: false, keepAliveInterval: 30, description: null, lastConnectedAt: null,
    agentAccess: false, createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
  };
}

/** Что пришло в терминал каждой вкладки. */
type Sent = Record<string, string>;

async function start(page: Page, over: Record<string, unknown> = {}): Promise<Sent> {
  const sent: Sent = {};
  let n = 0;
  await mockTauriInvoke(page, {
    hosts_list: () => [host(1, "alpha"), host(2, "beta")],
    groups_list: () => [], snippets_list: () => [], identities_list: () => [], known_hosts_list: () => [],
    settings_all: () => ({}), settings_get: () => null, settings_set: () => {}, ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: `s-${++n}` }),
    ssh_disconnect: () => {}, ssh_latency: () => 12, ssh_resize: () => {},
    ssh_send: (args?: any) => {
      sent[args.sessionId] = (sent[args.sessionId] ?? "") + new TextDecoder().decode(Uint8Array.from(args.data));
    },
    sftp_list: () => [], sftp_home: () => "/root", sftp_canonicalize: () => "/root",
    agent_plan_reject: () => true,
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    ...over,
  } as never);
  await page.goto("/hosts");
  return sent;
}

async function openTab(page: Page, name: string, id: string) {
  await page.getByTestId("library-tab").click();
  await page.getByTestId("host-row").filter({ hasText: name }).getByTestId("host-connect").click();
  await expect(page.locator(`[data-session-id="${id}"]`)).toBeVisible();
  await emitTauriEvent(page, "session:status", { sessionId: id, status: "CONNECTED", error: null });
}

async function twoTabs(page: Page): Promise<Sent> {
  const sent = await start(page);
  await openTab(page, "alpha", "s-1");
  await openTab(page, "beta", "s-2");
  return sent;
}

const terminal = (page: Page, id: string) => page.locator(`[data-session-id="${id}"] .xterm-helper-textarea`);
const tab = (page: Page, i: number) => page.getByTestId("session-tab").nth(i);

/** Печатаем, не трогая терминал: набранное должно прийти именно в эту вкладку. */
async function typesInto(page: Page, sent: Sent, id: string, text: string) {
  await expect(terminal(page, id)).toBeFocused();
  const before = sent[id] ?? "";
  const others = Object.fromEntries(Object.entries(sent).filter(([key]) => key !== id));
  await page.keyboard.type(text);
  await expect.poll(() => sent[id]).toBe(before + text);
  expect(Object.fromEntries(Object.entries(sent).filter(([key]) => key !== id))).toEqual(others);
}

const PLAN = {
  id: "plan-1", host: "alpha", hostId: 1, hostAddress: "10.0.0.1", hostUser: "root", client: "claude-mcp", agent: "", session: "1a2b",
  intent: "Проверка", steps: [{ kind: "check", title: "uptime" }], expiresAt: Date.now() + 300_000, queue: null,
};

test.describe("Клавиатура во вкладке сервера: переходы", () => {
  test("новое подключение и щелчок по вкладке, в том числе по уже открытой", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await typesInto(page, sent, "s-1", "a");
    await openTab(page, "beta", "s-2");
    await typesInto(page, sent, "s-2", "b");
    await tab(page, 0).click();
    await typesInto(page, sent, "s-1", "c");
    await tab(page, 0).click();
    await typesInto(page, sent, "s-1", "d");
  });

  test("Ctrl+Tab, Ctrl+цифра и Alt+стрелка", async ({ page }) => {
    const sent = await twoTabs(page);
    await page.keyboard.press("Control+Shift+Tab");
    await typesInto(page, sent, "s-1", "a");
    await page.keyboard.press("Control+Tab");
    await typesInto(page, sent, "s-2", "b");
    await page.keyboard.press("Control+2");
    await typesInto(page, sent, "s-1", "c");
    await page.keyboard.press("Alt+ArrowRight");
    await typesInto(page, sent, "s-2", "d");
  });

  test("возврат из библиотеки и из настроек; в библиотеке клавиши в терминал не идут", async ({ page }) => {
    const sent = await twoTabs(page);
    await page.getByTestId("library-tab").click();
    await page.keyboard.type("zz");
    await tab(page, 1).click();
    await typesInto(page, sent, "s-2", "a");
    expect(sent["s-2"]).toBe("a");

    await page.getByTestId("library-tab").click();
    await page.locator("aside").getByRole("button", { name: "Sozlamalar", exact: true }).click();
    await expect(page).toHaveURL(/settings/);
    await page.keyboard.press("Control+3");
    await typesInto(page, sent, "s-2", "b");
  });

  test("палитра: Esc возвращает в терминал, а выбор сервера ведёт в новый; сами нажатия не доходят", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await page.keyboard.press("Control+k");
    await expect(page.getByRole("dialog").getByRole("textbox")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await typesInto(page, sent, "s-1", "a");
    expect(sent["s-1"]).toBe("a");

    await page.keyboard.press("Control+k");
    await page.getByRole("dialog").getByRole("textbox").fill("beta");
    await page.keyboard.press("Enter");
    await expect(page.locator('[data-session-id="s-2"]')).toBeVisible();
    await emitTauriEvent(page, "session:status", { sessionId: "s-2", status: "CONNECTED", error: null });
    await typesInto(page, sent, "s-2", "b");
    expect(sent["s-2"]).toBe("b");
  });

  test("закрыли соседнюю вкладку — печатаем в той, что осталась", async ({ page }) => {
    const sent = await twoTabs(page);
    await tab(page, 0).hover();
    await tab(page, 0).locator('[role="button"]').click();
    await expect(page.getByTestId("session-tab")).toHaveCount(1);
    await typesInto(page, sent, "s-2", "a");
  });

  test("закрыли активную вкладку — печатаем в следующей", async ({ page }) => {
    const sent = await twoTabs(page);
    await page.keyboard.press("Control+w");
    await expect(page.getByTestId("session-tab")).toHaveCount(1);
    await typesInto(page, sent, "s-1", "a");
  });

  test("разделённый экран: возврат в ту панель, где были", async ({ page }) => {
    const sent = await twoTabs(page);
    await tab(page, 0).click({ modifiers: ["Control"] });
    await typesInto(page, sent, "s-1", "a");
    await terminal(page, "s-2").focus();
    await page.locator('[data-session-id="s-2"]').click();
    await typesInto(page, sent, "s-2", "b");
    await page.keyboard.press("Alt+ArrowUp");
    await typesInto(page, sent, "s-1", "c");
    await page.evaluate(() => (document.activeElement as HTMLElement).blur());
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await typesInto(page, sent, "s-1", "d");
  });

  test("возврат в программу из другого окна", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await page.evaluate(() => {
      (document.activeElement as HTMLElement).blur();
      window.dispatchEvent(new Event("blur"));
      window.dispatchEvent(new Event("focus"));
    });
    await typesInto(page, sent, "s-1", "a");
  });
});

test.describe("Клавиатура во вкладке сервера: чужой фокус не отбираем", () => {
  test("открыто окно с вопросом: переход фокус не забирает, закрытие возвращает; Enter ответа в терминал не идёт", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await page.keyboard.type("reboot");
    await expect.poll(() => sent["s-1"]).toBe("reboot");
    await emitTauriEvent(page, "agent://plan", PLAN);
    const reject = page.getByTestId("agent-plan-reject");
    await expect(reject).toBeFocused();
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await page.waitForTimeout(100);
    await expect(reject).toBeFocused();

    await expect(reject).toHaveAttribute("aria-disabled", "false");
    // Держат Enter: само нажатие, повторы и второе нажатие вдогонку.
    await page.keyboard.down("Enter");
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    await expect(terminal(page, "s-1")).toBeFocused();
    for (let i = 0; i < 3; i++) await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(600);
    expect(sent["s-1"]).toBe("reboot");
    // Дальше терминал получает всё.
    await page.keyboard.press("Enter");
    await expect.poll(() => sent["s-1"]).toBe("reboot\r");
  });

  test("поиск в терминале: возврат на вкладку — снова в поиск; Esc закрывает его и до оболочки не доходит", async ({ page }) => {
    const sent = await twoTabs(page);
    await page.keyboard.press("Control+f");
    const search = page.locator('[data-session-id="s-2"] [data-terminal-search] input');
    await expect(search).toBeFocused();
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await page.waitForTimeout(100);
    await expect(search).toBeFocused();

    await tab(page, 0).click();
    await typesInto(page, sent, "s-1", "a");
    // Поиск второй вкладки открывается у неё, а не у первой.
    await page.keyboard.press("Control+f");
    await expect(page.locator('[data-session-id="s-1"] [data-terminal-search] input')).toBeFocused();
    await page.keyboard.press("Escape");
    await typesInto(page, sent, "s-1", "b");

    await page.keyboard.press("Control+Tab");
    await expect(search).toBeFocused();
    await page.keyboard.press("Escape");
    await typesInto(page, sent, "s-2", "c");
    expect(sent["s-2"]).toBe("c");
  });

  test("переименование вкладки: фокус в поле, после Enter — в терминал, без самого Enter", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await tab(page, 0).click({ button: "right" });
    await page.getByTestId("tab-menu-rename").click();
    const input = page.getByTestId("tab-rename-input");
    await expect(input).toBeFocused();
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await page.waitForTimeout(100);
    await expect(input).toBeFocused();
    await input.fill("prod");
    await page.keyboard.press("Enter");
    await expect(input).toHaveCount(0);
    await typesInto(page, sent, "s-1", "a");
    expect(sent["s-1"]).toBe("a");
  });

  test("были в файлах: возврат в программу и на вкладку фокус у них не отнимает, щелчок по вкладке — отнимает", async ({ page }) => {
    const sent = await twoTabs(page);
    await page.getByTestId("sftp-toggle").click();
    const panel = page.locator("[data-side-panel]");
    await expect(panel).toBeVisible();
    await panel.click({ position: { x: 5, y: 5 } });
    const inPanel = () => page.evaluate(() => document.activeElement?.closest("[data-side-panel]") !== null);
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await page.waitForTimeout(100);
    expect(await inPanel()).toBe(true);

    await tab(page, 0).click();
    await typesInto(page, sent, "s-1", "a");
    await page.keyboard.press("Control+Tab");
    await expect.poll(inPanel).toBe(true);
    await tab(page, 1).click();
    await typesInto(page, sent, "s-2", "b");
    // Закрыли панель — клавиатура у терминала.
    await panel.click({ position: { x: 5, y: 5 } });
    await page.getByTestId("sftp-toggle").click();
    await expect(panel).toHaveCount(0);
    await typesInto(page, sent, "s-2", "c");
  });
});

test.describe("Вкладка, которую открыл агент", () => {
  const COMMAND = "mkfs.ext4 /dev/sdb1";
  const ask = (page: Page) => emitTauriEvent(page, "agent://terminal", { hostId: 2, host: "beta", command: COMMAND });
  const mark = (page: Page) => page.getByTestId("tab-by-agent");
  /** Оболочка что-то напечатала: приветствие, приглашение, эхо команды. */
  const prints = (page: Page, id: string) =>
    emitTauriEvent(page, "session:data", { sessionId: id, chunk: [...new TextEncoder().encode("beta$ ")] });
  const connected = (page: Page, id: string) =>
    emitTauriEvent(page, "session:status", { sessionId: id, status: "CONNECTED", error: null });

  test("человек печатает в другой вкладке: ни буквы, ни Enter в новую не попадают", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await expect(terminal(page, "s-1")).toBeFocused();
    await page.keyboard.type("ls");
    await ask(page);
    await page.keyboard.type(" -la");
    await expect(page.getByTestId("session-tab")).toHaveCount(2);
    await expect(mark(page)).toHaveText("Agent");
    await connected(page, "s-2");
    await page.keyboard.type(" /tmp");
    await expect.poll(() => sent["s-2"]).toBe(COMMAND);
    await page.keyboard.press("Enter");
    await expect.poll(() => sent["s-1"]).toBe("ls -la /tmp\r");
    await expect(terminal(page, "s-1")).toBeFocused();
    await expect(page.locator('[data-session-id="s-2"]')).toBeHidden();
    expect(sent["s-2"]).toBe(COMMAND);
  });

  test("перешли сами: первый Enter команду не выполняет, после паузы — выполняет; терминал занимает всю панель", async ({ page }) => {
    const sizes: Record<string, number> = {};
    const sent = await start(page, {
      ssh_resize: (args: any) => {
        sizes[args.sessionId] = args.cols;
      },
    });
    await openTab(page, "alpha", "s-1");
    await ask(page);
    await expect(mark(page)).toHaveCount(1);
    await connected(page, "s-2");
    await expect.poll(() => sent["s-2"]).toBe(COMMAND);
    // Команда на экране, вывод стих.
    await prints(page, "s-2");
    await page.waitForTimeout(800);

    await page.keyboard.press("Control+Tab");
    await page.keyboard.press("Enter");
    await expect(terminal(page, "s-2")).toBeFocused();
    await expect(mark(page)).toHaveCount(0);
    await page.waitForTimeout(600);
    expect(sent["s-2"]).toBe(COMMAND);
    await page.keyboard.press("Enter");
    await expect.poll(() => sent["s-2"]).toBe(`${COMMAND}\r`);
    // Терминал создавался скрытым: размер подгоняется, когда его впервые показали.
    await expect.poll(() => sizes["s-2"]).toBe(sizes["s-1"]);
  });

  test("вошли раньше, чем команда появилась: пока вывод идёт, Enter её не выполняет; стих — выполняет", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await ask(page);
    await expect(mark(page)).toHaveCount(1);
    await page.keyboard.press("Control+Tab");
    await expect(terminal(page, "s-2")).toBeFocused();
    await connected(page, "s-2");
    await expect.poll(() => sent["s-2"]).toBe(COMMAND);
    for (let i = 0; i < 4; i++) {
      await prints(page, "s-2");
      await page.waitForTimeout(200);
    }
    // Команду отправили больше 600 мс назад, а приветствие ещё печатается.
    await page.keyboard.press("Enter");
    await prints(page, "s-2");
    await expect(mark(page)).toHaveCount(1);

    await expect(mark(page)).toHaveCount(0);
    await page.waitForTimeout(600);
    expect(sent["s-2"]).toBe(COMMAND);
    await page.keyboard.press("Enter");
    await expect.poll(() => sent["s-2"]).toBe(`${COMMAND}\r`);
  });

  test("библиотека: набор в поиске не прерывается, вкладка ждёт рядом", async ({ page }) => {
    const sent = await start(page);
    const search = page.getByTestId("hosts-search");
    await search.focus();
    await page.keyboard.type("al");
    await ask(page);
    await expect(mark(page)).toHaveCount(1);
    await page.keyboard.type("pha");
    await expect(search).toHaveValue("alpha");
    await expect(search).toBeFocused();
    expect(sent).toEqual({});
  });

  test("сеанс в своей вкладке кончился — вкладка агента вперёд не выходит", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await ask(page);
    await expect(mark(page)).toHaveCount(1);
    await connected(page, "s-2");
    await expect.poll(() => sent["s-2"]).toBe(COMMAND);
    await emitTauriEvent(page, "session:closed", { sessionId: "s-1", exitCode: 0 });
    await expect(page.getByTestId("session-tab")).toHaveCount(1);
    await expect(page.locator('[data-session-id="s-2"]')).toBeHidden();
    await page.keyboard.press("Enter");
    await page.waitForTimeout(100);
    expect(sent["s-2"]).toBe(COMMAND);
  });
});

test.describe("Нажатие вдогонку к закрытому окну", () => {
  test("палитра: Esc и сразу Enter — в терминал не уходит", async ({ page }) => {
    const sent = await start(page);
    await openTab(page, "alpha", "s-1");
    await page.keyboard.type("reboot");
    await expect.poll(() => sent["s-1"]).toBe("reboot");
    await page.keyboard.press("Control+k");
    await expect(page.getByRole("dialog").getByRole("textbox")).toBeFocused();
    await page.keyboard.press("Escape");
    await page.keyboard.press("Enter");
    await expect(terminal(page, "s-1")).toBeFocused();
    await page.waitForTimeout(600);
    expect(sent["s-1"]).toBe("reboot");
    await page.keyboard.press("Enter");
    await expect.poll(() => sent["s-1"]).toBe("reboot\r");
  });

  test("экран разблокировки: второй Enter после пароля — в терминал не уходит", async ({ page }) => {
    const vault = { enabled: false, unlocked: false };
    const sent = await start(page, {
      master_status: () => ({ ...vault, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
      master_unlock: () => {
        vault.unlocked = true;
      },
    });
    await openTab(page, "alpha", "s-1");
    await page.keyboard.type("reboot");
    await expect.poll(() => sent["s-1"]).toBe("reboot");
    vault.enabled = true;
    await page.evaluate(async () => {
      const { useMasterStore } = await import("/src/stores/master.ts" as string);
      await useMasterStore().refresh();
    });
    await page.getByTestId("master-unlock-input").fill("right-one");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("master-unlock-gate")).toHaveCount(0);
    await page.keyboard.press("Enter");
    await expect(terminal(page, "s-1")).toBeFocused();
    await page.waitForTimeout(600);
    expect(sent["s-1"]).toBe("reboot");
    await page.keyboard.press("Enter");
    await expect.poll(() => sent["s-1"]).toBe("reboot\r");
  });
});
