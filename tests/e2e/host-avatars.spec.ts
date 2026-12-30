import { readFileSync } from "node:fs";
import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Аватар хоста: знак ОС, сгенерированная картинка или первая буква названия.
 */
function host(id: number, name: string, extra: Record<string, unknown> = {}) {
  return {
    id, groupId: null, name, hostname: `10.0.0.${id}`, port: 22, username: "root",
    identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
    forwardAgent: false, agentAccess: false, agentSudoRead: null, agentNotes: null,
    keepAliveInterval: 30, description: null, recordMode: "inherit",
    lastConnectedAt: null, osId: null, avatar: null,
    createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
    ...extra,
  };
}

async function setup(page: Page, hosts: any[], calls: any[] = []) {
  let n = 0;
  await mockTauriInvoke(page, {
    hosts_list: () => hosts, groups_list: () => [], snippets_list: () => [], identities_list: () => [],
    settings_all: () => ({}), settings_get: () => null, ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: `av-${++n}` }),
    ssh_disconnect: () => {}, ssh_latency: () => 12, ssh_send: () => {}, ssh_resize: () => {},
    hosts_update: (a: any) => { calls.push(a); return { ...hosts[0], ...a.data, avatar: a.data.avatar || null }; },
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
  } as never);
}

function avatarOf(page: Page, name: string) {
  return page.getByTestId("host-row").filter({ hasText: name }).getByTestId("host-avatar");
}

test.describe("аватар хоста", () => {
  test("в списке: знак известной ОС, буква для неизвестной, выбранная аватарка важнее ОС", async ({ page }) => {
    await setup(page, [
      host(1, "web", { osId: "ubuntu" }),
      host(2, "zeta"),
      host(3, "odd", { osId: "plan9" }),
      host(4, "mine", { osId: "debian", avatar: "gen:abc12345" }),
      // Значение не нашего формата — как «Авто»; в разметку оно не попадает.
      host(5, "bad", { avatar: 'gen:"><img src=x>' }),
    ]);
    await page.goto("/hosts");
    await expect(avatarOf(page, "web")).toHaveAttribute("data-kind", "os");
    await expect(avatarOf(page, "zeta")).toHaveAttribute("data-kind", "letter");
    await expect(avatarOf(page, "zeta")).toHaveAttribute("data-letter", "Z");
    await expect(avatarOf(page, "odd")).toHaveAttribute("data-kind", "letter");
    await expect(avatarOf(page, "mine")).toHaveAttribute("data-kind", "generated");
    await expect(avatarOf(page, "bad")).toHaveAttribute("data-kind", "letter");
    await expect(page.locator("img")).toHaveCount(0);
    // Буква не прибавляется к названию: строка начинается с имени хоста.
    await expect(page.getByTestId("host-row").filter({ hasText: "zeta" }).locator("td").first()).toHaveText(/^\s*zeta/);
  });

  test("знак есть у каждой ОС, которую умеет назвать ядро", async ({ page }) => {
    // Список читается из ядра: новая ОС там без знака здесь молча осталась бы буквой.
    const source = readFileSync("src-tauri/src/host_meta.rs", "utf8");
    const ids = [.../OS_IDS: &\[&str\] = &\[([^\]]*)\]/.exec(source)![1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    expect(ids.length).toBeGreaterThan(10);
    await setup(page, ids.map((osId, i) => host(i + 1, `srv-${osId}-x`, { osId })));
    await page.goto("/hosts");
    for (const id of ids) {
      await expect(avatarOf(page, `srv-${id}-x`)).toHaveAttribute("data-kind", "os");
    }
  });

  test("ОС, узнанная при подключении, меняет букву на знак без перечитывания списка", async ({ page }) => {
    await setup(page, [host(1, "web")]);
    await page.goto("/hosts");
    await expect(avatarOf(page, "web")).toHaveAttribute("data-kind", "letter");
    await emitTauriEvent(page, "host://meta", { hostId: 1, lastConnectedAt: new Date().toISOString(), osId: "debian" });
    await expect(avatarOf(page, "web")).toHaveAttribute("data-kind", "os");
  });

  test("аватарка однозначно получается из seed: одинаковый seed — одинаковая картинка", async ({ page }) => {
    await setup(page, [
      host(1, "one", { avatar: "gen:abc12345" }),
      host(2, "two", { avatar: "gen:abc12345" }),
      host(3, "three", { avatar: "gen:zzz99999" }),
    ]);
    await page.goto("/hosts");
    const picture = async (name: string) => ({
      d: await avatarOf(page, name).locator("path").getAttribute("d"),
      background: await avatarOf(page, name).evaluate((el) => (el as HTMLElement).style.background),
    });
    const one = await picture("one");
    expect(one.d).toBeTruthy();
    expect(await picture("two")).toEqual(one);
    expect(await picture("three")).not.toEqual(one);
  });

  test("форма хоста: «Авто» по умолчанию, выбор из сетки уходит как gen:<seed>, «Ещё» выбранное не теряет, «Авто» сбрасывает", async ({ page }) => {
    const calls: any[] = [];
    const hosts = [host(1, "web", { osId: "ubuntu" })];
    await setup(page, hosts, calls);
    await page.goto("/hosts/1/edit");

    const auto = page.getByTestId("avatar-auto");
    const options = page.getByTestId("avatar-option");
    await expect(auto).toHaveAttribute("aria-checked", "true");
    await expect(options).toHaveCount(20);
    // «Авто» показывает то, что будет в списке: знак ОС этого сервера.
    await expect(auto.getByTestId("host-avatar")).toHaveAttribute("data-kind", "os");

    const seed = await options.nth(2).getAttribute("data-seed");
    expect(seed).toMatch(/^[a-z0-9]{6,12}$/);
    await options.nth(2).click();
    await expect(options.nth(2)).toHaveAttribute("aria-checked", "true");
    await expect(auto).toHaveAttribute("aria-checked", "false");

    // Другая страница сетки: выбранная аватарка встаёт первой и остаётся выбранной.
    await page.getByTestId("avatar-more").click();
    await expect(options).toHaveCount(20);
    await expect(options.first()).toHaveAttribute("data-seed", seed!);
    await expect(options.first()).toHaveAttribute("aria-checked", "true");
    await expect(options.nth(2)).not.toHaveAttribute("data-seed", seed!);

    await page.getByTestId("host-form-submit").click();
    await expect.poll(() => calls.length).toBe(1);
    expect(calls[0].data.avatar).toBe(`gen:${seed}`);

    // Возврат к «Авто» уходит пустой строкой: ядро отличает её от «поле не пришло».
    hosts[0] = host(1, "web", { osId: "ubuntu", avatar: `gen:${seed}` });
    await page.goto("/hosts/1/edit");
    await expect(page.getByTestId("avatar-auto")).toHaveAttribute("aria-checked", "false");
    await expect(options.first()).toHaveAttribute("data-seed", seed!);
    await page.getByTestId("avatar-auto").click();
    await page.getByTestId("host-form-submit").click();
    await expect.poll(() => calls.length).toBe(2);
    expect(calls[1].data.avatar).toBe("");
  });

  test("аватар виден на вкладке сеанса и в палитре команд", async ({ page }) => {
    await setup(page, [host(1, "web", { avatar: "gen:abc12345" })]);
    await page.goto("/hosts");
    await expect(page.getByTestId("host-row")).toHaveCount(1);
    // Палитру открываем до подключения: в терминале сочетание забрал бы он.
    await page.keyboard.press("Control+k");
    const item = page.getByRole("dialog").getByRole("button").filter({ hasText: "web" });
    await expect(item.getByTestId("host-avatar")).toHaveAttribute("data-kind", "generated");
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);

    await page.getByTestId("host-connect").click();
    const tab = page.getByTestId("session-tab");
    await expect(tab.getByTestId("host-avatar")).toHaveAttribute("data-kind", "generated");
    // Название вкладки — по-прежнему только имя хоста.
    await expect(tab).toContainText("web");
  });
});
