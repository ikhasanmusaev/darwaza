import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Подтверждение планов агента (#205, #206).
 *
 * Проверяем не «диалог открылся», а то, ради чего он существует: человек
 * видит замысел, все шаги и построчную разницу — и ответ доходит до агента,
 * который в это время ждёт.
 */

const BASE = {
  hostId: 1,
  hostAddress: "10.0.0.5",
  hostUser: "deploy",
  client: "claude-mcp",
  session: "1a2b-3c4d",
  expiresAt: Date.now() + 300_000,
};

const PLAN = {
  ...BASE,
  id: "plan-1",
  host: "prod",
  intent: "Переключить nginx на 443 и перезапустить",
  steps: [
    { kind: "run", title: "nginx -t" },
    { kind: "service", title: "systemctl reload nginx" },
  ],
};

const FILE_PLAN = {
  ...BASE,
  id: "plan-2",
  host: "prod",
  intent: "правка файла (/etc/nginx/nginx.conf)",
  steps: [
    {
      kind: "edit",
      title: "записать /etc/nginx/nginx.conf",
      diff: [
        { kind: "context", text: "server {" },
        { kind: "removed", text: "    listen 80;" },
        { kind: "added", text: "    listen 443 ssl;" },
        { kind: "context", text: "}" },
      ],
    },
  ],
};

function makeHandlers(state: any, pending: unknown[] = []) {
  return {
    hosts_list: () => [{ id: 1, name: "prod", hostname: "192.0.2.99", username: "stale" }],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    master_status: () => ({
      enabled: false,
      unlocked: false,
      lockoutSecondsLeft: 0,
      failedAttempts: 0,
    }),
    agent_plans_pending: () => pending,
    agent_plan_approve: (args: any) => {
      state.approved.push(args.id);
      return true;
    },
    agent_plan_reject: (args: any) => {
      state.rejected.push(args.id);
      return true;
    },
    agent_plans_reject_all: () => {
      state.rejectedAll = true;
      return 1;
    },
  };
}

function freshState() {
  return { approved: [] as string[], rejected: [] as string[], rejectedAll: false };
}

test.describe("S25 — подтверждение планов агента", () => {
  test("план показывает замысел и все шаги сразу, а не по одному", async ({ page }) => {
    // Подтверждать тридцать команд деплоя по одной невыносимо — через три
    // раза начнут жать «да» не глядя.
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");

    await emitTauriEvent(page, "agent://plan", PLAN);

    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await expect(page.getByTestId("agent-plan-intent")).toContainText(
      "Переключить nginx на 443",
    );
    await expect(page.getByTestId("agent-plan-dialog")).toContainText("deploy@10.0.0.5");
    await expect(page.getByTestId("agent-plan-dialog")).not.toContainText("192.0.2.99");
    const steps = page.getByTestId("agent-plan-steps");
    await expect(steps).toContainText("nginx -t");
    await expect(steps).toContainText("systemctl reload nginx");
  });

  test("в окне видно имя сессии агента, а без имени — «noma'lum» из локали, не русская заглушка", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");

    await emitTauriEvent(page, "agent://plan", { ...PLAN, agent: "darwaza-cyber" });
    await expect(page.getByTestId("agent-plan-dialog")).toContainText("darwaza-cyber (claude-mcp)");
    await page.getByTestId("agent-plan-reject").click();

    // Ни имени, ни клиента, ни сессии: пустые строки от Rust.
    await emitTauriEvent(page, "agent://plan", {
      ...PLAN,
      id: "plan-9",
      agent: "",
      client: "",
      session: "",
    });
    const dialog = page.getByTestId("agent-plan-dialog");
    await expect(dialog).toContainText("noma'lum");
    await expect(dialog).not.toContainText("неизвестный клиент");
  });

  test("план, пришедший пока окно ещё спрашивает очередь, не теряется", async ({ page }) => {
    // Раньше окно сначала спрашивало ожидающие планы и только потом
    // подписывалось на события: план, пришедший в этот промежуток, не попадал
    // никуда и висел невидимым до конца ожидания.
    const state = freshState();
    const handlers = makeHandlers(state);
    handlers.agent_plans_pending = (async () => {
      await new Promise((resolve) => setTimeout(resolve, 800));
      return [];
    }) as any;
    await mockTauriInvoke(page, handlers);
    await page.goto("/hosts");

    await emitTauriEvent(page, "agent://plan", PLAN);

    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    // И после того, как запрос очереди вернул пустой список, план остаётся.
    await page.waitForTimeout(1200);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
  });

  test("подтверждение доходит до ожидающего агента", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", PLAN);

    await page.getByTestId("agent-plan-approve").click();

    await expect.poll(() => state.approved).toEqual(["plan-1"]);
    await expect(page.getByTestId("agent-plan-dialog")).toBeHidden();
  });

  test("отклонение тоже отвечает, а не оставляет агента ждать", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", PLAN);

    await page.getByTestId("agent-plan-reject").click();

    await expect.poll(() => state.rejected).toEqual(["plan-1"]);
    await expect(page.getByTestId("agent-plan-dialog")).toBeHidden();
  });

  test("правка файла показывается построчно, а не командой", async ({ page }) => {
    // sed -i 's/80/443/g' выглядит безобидно, пока не окажется, что в файле
    // было ещё три восьмидесятых.
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", FILE_PLAN);

    const diff = page.getByTestId("agent-plan-diff");
    await expect(diff).toContainText("− 	listen 80;".replace("\t", "    "));
    await expect(diff).toContainText("+ 	listen 443 ssl;".replace("\t", "    "));
    // Окружение обязательно: без него не понять, ГДЕ меняется.
    await expect(diff).toContainText("server {");
  });

  test("план, пришедший при закрытом окне, виден после запуска", async ({ page }) => {
    // Иначе он висел бы невидимым до самого предела ожидания, и человек не
    // понял бы, почему агент «завис».
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state, [PLAN]));
    await page.goto("/hosts");

    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await expect(page.getByTestId("agent-plan-intent")).toContainText("nginx");
  });

  test("«отклонить всё» закрывает очередь разом", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state, [PLAN, FILE_PLAN]));
    await page.goto("/hosts");
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();

    await page.getByTestId("agent-plan-reject-all").click();

    await expect.poll(() => state.rejectedAll).toBe(true);
    await expect(page.getByTestId("agent-plan-dialog")).toBeHidden();
  });

  test("безопасный Reject в фокусе, Enter действует только на нём", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", PLAN);

    const reject = page.getByTestId("agent-plan-reject");
    await expect(reject).toBeFocused();
    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["plan-1"]);
    expect(state.approved).toEqual([]);
  });

  test("blocked и skipped видны, не запускаются, Esc только отклоняет", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", {
      ...BASE,
      id: "plan-blocked",
      host: "prod",
      intent: "Проверить конфигурацию",
      steps: [
        { kind: "check", title: "nginx -t" },
        { kind: "blocked", title: "mkfs.ext4 /dev/sdb", blockedReason: "запрещено правилами" },
        { kind: "skipped", title: "systemctl reload nginx" },
      ],
    });

    await expect(page.getByTestId("agent-plan-approve")).toBeEnabled();
    await expect(page.getByTestId("agent-plan-dialog")).toContainText("Taqiqlangan: 1");
    await expect(page.getByTestId("agent-plan-dialog")).toContainText("O'tkazib yuborilgan: 1");
    await expect(page.getByTestId("agent-plan-dialog")).toContainText("Agent o'zini claude-mcp");
    await expect(page.getByTestId("agent-plan-dialog")).toContainText("Jurnalga yozilmoqda");

    await page.keyboard.press("Escape");
    await expect.poll(() => state.rejected).toEqual(["plan-blocked"]);
    expect(state.approved).toEqual([]);
  });

  test("причина запрета и бейджи переводятся по коду, а не показывают русский текст ядра", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", {
      ...BASE,
      id: "plan-reason",
      host: "prod",
      intent: "x",
      steps: [
        { kind: "check", title: "nginx -t" },
        {
          kind: "blocked",
          title: "sed -i s/a/b/ /etc/ssh/authorized_keys",
          blockedReason: "изменение 'authorized_keys' через агента не выполняется",
          blockedCode: "protected_path",
          blockedArg: "authorized_keys",
        },
      ],
    });
    const steps = page.getByTestId("agent-plan-steps");
    await expect(steps).toContainText("'authorized_keys'");
    await expect(steps).toContainText("agent orqali");
    await expect(steps).not.toContainText("через агента");
    // Бейджи — на языке интерфейса, а не сырые «check»/«blocked».
    await expect(steps).toContainText("tekshiruv");
    await expect(steps).toContainText("taqiqlangan");
  });

  test("истёкший план не подтверждается и закрывается через dismissGone", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", {
      ...PLAN,
      id: "plan-expired",
      expiresAt: Date.now() - 1000,
    });

    await expect(page.getByTestId("agent-plan-gone")).toContainText("Muddati tugadi");
    await expect(page.getByTestId("agent-plan-approve")).toBeDisabled();
    // С клавиатуры: фокус на единственной действующей кнопке.
    await expect(page.getByTestId("agent-plan-dismiss")).toBeFocused();
    await page.getByTestId("agent-plan-dismiss").click();
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    expect(state.approved).toEqual([]);
  });

  test("агент отключился при открытом окне: причина видна, подтвердить нельзя, Enter закрывает карточку", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", { ...PLAN, id: "plan-left", expiresAt: Date.now() + 60_000 });
    await expect(page.getByTestId("agent-plan-reject")).toBeFocused();

    await emitTauriEvent(page, "agent://plan_gone", { id: "plan-left", reason: "cancelled" });
    await expect(page.getByTestId("agent-plan-gone")).toBeVisible();
    await expect(page.getByTestId("agent-plan-approve")).toBeDisabled();
    await expect(page.getByTestId("agent-plan-dismiss")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    expect(state.approved).toEqual([]);
  });

  test("команды и разница читаются в порядке выполнения: письмо справа налево не переставляет знаки", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", {
      ...PLAN,
      id: "plan-bidi",
      intent: "שלום: проверка",
      steps: [
        { kind: "run", title: "rm -rf /srv/\u05d0\u05d1\u05d2 && echo ok" },
        { kind: "edit", title: "/etc/app.conf", diff: [{ kind: "added", text: "name = \u0627\u0644\u0639 # x" }] },
      ],
    });

    const bidi = (testId: string) =>
      page.getByTestId(testId).first().evaluate((el) => {
        const style = getComputedStyle(el);
        return { direction: style.direction, bidi: style.unicodeBidi, dir: el.getAttribute("dir") };
      });
    expect(await bidi("agent-plan-step-title")).toEqual({ direction: "ltr", bidi: "bidi-override", dir: "ltr" });
    const line = await page
      .getByTestId("agent-plan-diff")
      .locator("div")
      .first()
      .evaluate((el) => ({ direction: getComputedStyle(el).direction, bidi: getComputedStyle(el).unicodeBidi }));
    expect(line).toEqual({ direction: "ltr", bidi: "bidi-override" });
    // Пояснение — обычный текст: направление по содержимому, но изолированно.
    const intent = await bidi("agent-plan-intent");
    expect(intent.dir).toBe("auto");
    expect(intent.bidi).toBe("isolate");
  });

  test("имя агента и путь в причине запрета изолированы: чужой текст не переставляет соседние слова", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", {
      ...PLAN,
      id: "plan-names",
      agent: "\u05d0\u05d1\u05d2",
      client: "claude-mcp",
      session: "s-1",
      steps: [
        {
          kind: "blocked",
          title: "tee /etc/sudoers",
          blockedReason: "запасной текст ядра",
          blockedCode: "protected_path",
          blockedArg: "/etc/\u05d0\u05d1/sudoers",
        },
      ],
    });

    // Имя, клиент и сессия — каждое в своём <bdi>; слова локали вокруг — нет.
    const caller = page.getByTestId("agent-plan-caller");
    await expect(caller.locator("bdi")).toHaveText(["\u05d0\u05d1\u05d2", "claude-mcp", "s-1"]);
    await expect(caller).toContainText("(claude-mcp)");

    const reason = page.getByTestId("agent-plan-blocked-reason");
    await expect(reason).toHaveAttribute("dir", "auto");
    expect(await reason.evaluate((el) => getComputedStyle(el).unicodeBidi)).toBe("isolate");
    const path = reason.locator("bdi");
    await expect(path).toHaveText("/etc/\u05d0\u05d1/sudoers");
    await expect(path).toHaveAttribute("dir", "ltr");
    // Перевод по коду, а не запасной текст ядра.
    await expect(reason).not.toContainText("запасной текст ядра");
  });
});
