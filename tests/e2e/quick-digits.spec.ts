import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Цифры быстрого открытия в библиотеке (#337): удержание клавиши три секунды
 * открывает сервер; «/» ставит курсор в поиск. Локаль тестов — uz.
 */
function host(id: number) {
  return {
    id, groupId: null, name: `server-${id}`, hostname: `10.0.0.${id}`, port: 22, username: "root",
    identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
    forwardAgent: false, keepAliveInterval: 30, description: null, lastConnectedAt: null,
    agentAccess: false, createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
  };
}

interface Box {
  connects: number[];
  asked: unknown[];
  sent: string[];
  popular: number[];
}

async function setup(page: Page, popular: number[], count = 3): Promise<Box> {
  const box: Box = { connects: [], asked: [], sent: [], popular };
  await mockTauriInvoke(page, {
    hosts_list: () => Array.from({ length: count }, (_, i) => host(i + 1)),
    hosts_popular: (args?: any) => {
      box.asked.push(args);
      return box.popular;
    },
    groups_list: () => [], snippets_list: () => [], identities_list: () => [], known_hosts_list: () => [],
    settings_all: () => ({}), settings_get: () => null, ssh_active_sessions: () => [],
    ssh_connect: (args?: any) => {
      box.connects.push(args.hostId);
      return { sessionId: `q-${box.connects.length}` };
    },
    ssh_disconnect: () => {}, ssh_latency: () => 12, ssh_resize: () => {},
    ssh_send: (args?: any) => {
      box.sent.push(new TextDecoder().decode(Uint8Array.from(args.data)));
    },
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
  } as never);
  await page.goto("/hosts");
  await expect(page.getByTestId("host-row")).toHaveCount(count);
  return box;
}

const row = (page: Page, id: number) => page.getByTestId("host-row").filter({ hasText: `root@10.0.0.${id}` }).first();
const digit = (page: Page, id: number) => row(page, id).getByTestId("host-digit");
const hold = (page: Page) => page.getByTestId("host-hold");

/** Нажатие с заданными местом клавиши и знаком: так видна чужая раскладка. */
function key(page: Page, type: "keydown" | "keyup", code: string, value: string, extra: Record<string, boolean> = {}) {
  return page.evaluate(
    ([t, c, k, more]) =>
      (document.activeElement ?? document.body).dispatchEvent(
        new KeyboardEvent(t as string, { code: c as string, key: k as string, bubbles: true, cancelable: true, ...(more as object) }),
      ),
    [type, code, value, extra] as const,
  );
}

test.describe("Цифры быстрого открытия", () => {
  test("цифры идут по порядку ядра: 1 … 9, 0; у остальных цифры нет", async ({ page }) => {
    const box = await setup(page, [11, 2, 3, 4, 5, 6, 7, 8, 9, 10], 12);
    await expect(digit(page, 11)).toHaveText("1");
    await expect(digit(page, 2)).toHaveText("2");
    await expect(digit(page, 9)).toHaveText("9");
    await expect(digit(page, 10)).toHaveText("0");
    await expect(page.getByTestId("host-digit")).toHaveCount(10);
    await expect(row(page, 11)).toHaveAttribute("aria-keyshortcuts", "1");
    expect(box.asked[0]).toEqual({ days: 7, limit: 10 });
  });

  test("цифра стоит слева от значка; если задержать на ней мышь, появляется объяснение", async ({ page }) => {
    await setup(page, [1]);
    const box = (await digit(page, 1).boundingBox())!;
    const name = (await row(page, 1).getByText("server-1", { exact: true }).boundingBox())!;
    expect(box.x + box.width).toBeLessThan(name.x - 36);

    const hint = page.getByTestId("host-digit-hint");
    await digit(page, 1).hover();
    // Своя подсказка строки в это время молчит.
    await expect(row(page, 1)).not.toHaveAttribute("title", /.+/);
    await page.waitForTimeout(800);
    await expect(hint).toHaveCount(0);
    await expect(hint).toBeVisible();
    await expect(hint).toContainText("3 s");
    await page.getByTestId("hosts-search").hover();
    await expect(hint).toHaveCount(0);
    await expect(row(page, 1)).toHaveAttribute("title", /.+/);
  });

  test("подключений не было — ни цифр, ни подсказки, клавиша ничего не делает", async ({ page }) => {
    await setup(page, []);
    await expect(page.getByTestId("host-digit")).toHaveCount(0);
    await page.keyboard.down("1");
    await expect(hold(page)).toHaveCount(0);
  });

  test("удержание: виден отсчёт и имя, через три секунды сервер открывается один раз, повторы не идут в терминал", async ({ page }) => {
    const box = await setup(page, [3, 1]);
    await expect(digit(page, 3)).toHaveText("1");
    await page.keyboard.down("1");
    await expect(hold(page)).toContainText("server-3");
    await expect(row(page, 3)).toHaveAttribute("data-held", "true");
    await expect(row(page, 3).getByTestId("host-hold-bar")).toBeAttached();
    await expect(page.getByTestId("host-hold-status")).toContainText("3 s");
    expect(box.connects).toEqual([]);

    await expect.poll(() => box.connects).toEqual([3]);
    await emitTauriEvent(page, "session:status", { sessionId: "q-1", status: "CONNECTED", error: null });
    await expect(page.locator('[data-session-id="q-1"] .xterm-helper-textarea')).toBeFocused();
    // Клавишу ещё держат: система шлёт повторы.
    for (let i = 0; i < 5; i++) await page.keyboard.down("1");
    await page.keyboard.up("1");
    await page.keyboard.type("ls");
    await expect.poll(() => box.sent.join("")).toBe("ls");
    expect(box.connects).toEqual([3]);
  });

  test("отпустили раньше, нажали другую клавишу или ушли из окна — ничего не открывается", async ({ page }) => {
    const box = await setup(page, [1, 2]);
    await expect(digit(page, 1)).toBeVisible();
    await page.keyboard.down("1");
    await expect(hold(page)).toBeVisible();
    await page.keyboard.up("1");
    await expect(hold(page)).toHaveCount(0);

    await page.keyboard.down("1");
    await expect(hold(page)).toBeVisible();
    await page.keyboard.press("Shift");
    await expect(hold(page)).toHaveCount(0);
    await page.keyboard.up("1");

    await page.keyboard.down("2");
    await expect(hold(page)).toContainText("server-2");
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    await expect(hold(page)).toHaveCount(0);
    await page.keyboard.up("2");
    await page.waitForTimeout(3200);
    expect(box.connects).toEqual([]);
  });

  test("по месту клавиши: верхний ряд в чужой раскладке и цифровой блок; без NumLock — нет", async ({ page }) => {
    await setup(page, [1]);
    await expect(digit(page, 1)).toBeVisible();
    await key(page, "keydown", "Digit1", "&");
    await expect(hold(page)).toBeVisible();
    await key(page, "keyup", "Digit1", "&");
    await expect(hold(page)).toHaveCount(0);

    await key(page, "keydown", "Numpad1", "1");
    await expect(hold(page)).toBeVisible();
    await key(page, "keyup", "Numpad1", "1");

    await key(page, "keydown", "Numpad1", "End");
    await expect(hold(page)).toHaveCount(0);
  });

  test("не срабатывает с Ctrl, Alt, Shift и Meta, в поле поиска, при палитре и меню", async ({ page }) => {
    await setup(page, [1]);
    await expect(digit(page, 1)).toBeVisible();
    for (const mod of ["ctrlKey", "altKey", "shiftKey", "metaKey"]) {
      await key(page, "keydown", "Digit1", "1", { [mod]: true });
      await expect(hold(page)).toHaveCount(0);
      await key(page, "keyup", "Digit1", "1");
    }

    await page.getByTestId("hosts-search").focus();
    await page.keyboard.down("1");
    await expect(page.getByTestId("hosts-search")).toHaveValue("1");
    await expect(hold(page)).toHaveCount(0);
    await page.keyboard.up("1");
    await page.getByTestId("hosts-search").fill("");
    await page.getByTestId("hosts-search").blur();

    await row(page, 1).getByTestId("host-actions-menu").click();
    await expect(page.getByTestId("host-actions-list")).toBeVisible();
    await page.keyboard.down("1");
    await expect(hold(page)).toHaveCount(0);
    await page.keyboard.up("1");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("host-actions-list")).toHaveCount(0);

    await page.keyboard.press("Control+k");
    await expect(page.getByRole("dialog")).toBeVisible();
    await page.keyboard.down("1");
    await expect(hold(page)).toHaveCount(0);
    await page.keyboard.up("1");
  });

  test("окно, открывшееся во время удержания, сбрасывает отсчёт", async ({ page }) => {
    const box = await setup(page, [1]);
    await expect(digit(page, 1)).toBeVisible();
    await page.keyboard.down("1");
    await expect(hold(page)).toBeVisible();
    await emitTauriEvent(page, "agent://plan", {
      id: "plan-1", host: "server-1", hostId: 1, hostAddress: "10.0.0.1", hostUser: "root", client: "claude-mcp", agent: "",
      session: "1a2b", intent: "Проверка", steps: [{ kind: "check", title: "uptime" }], expiresAt: Date.now() + 300_000, queue: null,
    });
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await expect(hold(page)).toHaveCount(0);
    await page.waitForTimeout(3200);
    expect(box.connects).toEqual([]);
  });

  test("цифры меняются только при новом входе в библиотеку", async ({ page }) => {
    const box = await setup(page, [1, 2]);
    await expect(digit(page, 1)).toHaveText("1");
    box.popular = [2, 1];
    // Подключение прошло, список перечитан — цифры на месте.
    await emitTauriEvent(page, "host://meta", { hostId: 2 });
    await page.getByTestId("hosts-search").fill("server");
    await expect(digit(page, 1)).toHaveText("1");
    expect(box.asked).toHaveLength(1);

    // Ушли на вкладку сервера и вернулись: новый вход.
    await row(page, 3).getByTestId("host-connect").click();
    await expect(page.getByTestId("session-tab")).toHaveCount(1);
    await page.getByTestId("library-tab").click();
    await expect(digit(page, 2)).toHaveText("1");
    await expect(digit(page, 1)).toHaveText("2");
  });
});

test.describe("«/» и список сочетаний", () => {
  test("«/» ставит курсор в поиск и в русской раскладке; Esc в пустом поле возвращает фокус", async ({ page }) => {
    await setup(page, []);
    const search = page.getByTestId("hosts-search");
    await row(page, 2).focus();
    await page.keyboard.press("/");
    await expect(search).toBeFocused();
    await expect(search).toHaveValue("");
    await page.keyboard.type("a/b");
    await expect(search).toHaveValue("a/b");
    // В непустом поиске Esc фокус не отнимает.
    await page.keyboard.press("Escape");
    await expect(search).toBeFocused();
    await search.fill("");
    await page.keyboard.press("Escape");
    await expect(row(page, 2)).toBeFocused();

    // Русская раскладка: на том же месте точка.
    await key(page, "keydown", "Slash", ".");
    await expect(search).toBeFocused();
  });

  test("список сочетаний открывается по ссылке и из палитры, в нём есть новые клавиши", async ({ page }) => {
    await setup(page, []);
    await page.getByTestId("shortcuts-open").click();
    const dialog = page.getByTestId("shortcuts-dialog");
    await expect(dialog.locator('[data-shortcut="quickOpen"]')).toContainText("1 … 9, 0");
    await expect(dialog.locator('[data-shortcut="search"]')).toContainText("/");
    await page.getByTestId("shortcuts-close").click();
    await expect(dialog).toHaveCount(0);

    await page.keyboard.press("Control+k");
    await page.getByRole("dialog").getByRole("textbox").fill("keyboard shortcuts");
    await page.keyboard.press("Enter");
    await expect(dialog).toBeVisible();
  });
});
