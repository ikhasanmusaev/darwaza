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

  test("двойной щелчок по «Подтвердить» подтверждает только первый план из очереди", async ({ page }) => {
    const state = freshState();
    let asked = false;
    await mockTauriInvoke(page, {
      ...makeHandlers(state),
      // Окно спрашивает очередь уже после подписки на события: с этого
      // момента план, пришедший событием, не потеряется.
      agent_plans_pending: () => {
        asked = true;
        return [];
      },
    });
    await page.goto("/hosts");
    await expect.poll(() => asked).toBe(true);

    // Второй план той же высоты: кнопка остаётся на том же месте.
    const NEXT_INTENT = "Очистить кэш и перезапустить php-fpm";
    const next = {
      ...PLAN,
      id: "plan-next",
      intent: NEXT_INTENT,
      steps: [
        { kind: "run", title: "rm -rf /var/cache/app" },
        { kind: "service", title: "systemctl restart php-fpm" },
      ],
    };

    // Задержка кнопки — настоящий таймер приложения. Всё, что обязано успеть
    // раньше него, делается внутри страницы одним куском: его таймеры короче
    // и встают в очередь раньше, так что обгоняют таймер кнопки при любой
    // загрузке машины.
    const lockedAtFirst = await page.evaluate(
      async ([first, second]) => {
        const emit = (window as any).__emitTauriEvent;
        emit("agent://plan", first);
        emit("agent://plan", second);
        const find = (id: string) => document.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`);
        while (!find("agent-plan-approve")) await new Promise((r) => setTimeout(r, 5));
        // Кнопка выглядит обычной и не отключена: замок — в обработчике.
        // Щёлкаем по-настоящему, пока он заперт.
        const approve = find("agent-plan-approve")!;
        const state = {
          approveLocked: approve.getAttribute("aria-disabled"),
          approveGrey: approve.disabled,
          reject: find("agent-plan-reject")!.disabled,
          rejectAll: find("agent-plan-reject-all")!.disabled,
        };
        approve.click();
        approve.click();
        return state;
      },
      [PLAN, next] as const,
    );
    // Сразу после появления плана ответить нельзя, но серыми кнопки не выглядят.
    expect(lockedAtFirst).toEqual({ approveLocked: "true", approveGrey: false, reject: false, rejectAll: false });

    const approve = page.getByTestId("agent-plan-approve");
    // Замок отпущен; щелчки по запертой кнопке выше ничего не подтвердили.
    await expect(approve).toHaveAttribute("aria-disabled", "false");
    expect(state.approved).toEqual([]);

    // Наблюдатель ставится в странице ДО двойного щелчка: он ждёт второй план
    // и щёлкает по запертой кнопке сам, раньше, чем истечёт её задержка. Начни
    // он после щелчка — под нагрузкой мог бы прийти уже к открытой кнопке.
    await page.evaluate((intent) => {
      (window as any).__secondPlanProbe = (async () => {
        const shown = () => document.querySelector('[data-testid="agent-plan-intent"]')?.textContent ?? "";
        // Между планами окно закрывается: второй щелчок попадает в пустое место.
        let closedBetween = false;
        while (!shown().includes(intent)) {
          closedBetween ||= document.querySelector('[data-testid="agent-plan-dialog"]') === null;
          await new Promise((r) => setTimeout(r, 5));
        }
        const button = document.querySelector<HTMLButtonElement>('[data-testid="agent-plan-approve"]')!;
        const locked = button.getAttribute("aria-disabled") === "true" && !button.disabled;
        button.click();
        button.click();
        return { locked, closedBetween };
      })();
    }, NEXT_INTENT);

    // Щелчки с человеческим промежутком: второй приходит, когда ответ на
    // первый уже вернулся и в окне следующий план, — а не пока кнопка занята.
    await approve.dblclick({ delay: 80 });
    await expect.poll(() => state.approved).toEqual(["plan-1"]);

    // Второй план занял то же окно: кнопка снова неактивна, и щелчки по ней
    // ничего не подтверждают.
    const atSecond = await page.evaluate(
      () => (window as any).__secondPlanProbe as Promise<{ locked: boolean; closedBetween: boolean }>,
    );
    expect(atSecond).toEqual({ locked: true, closedBetween: true });

    // Выждав, второй план можно подтвердить осознанно. Окно всё это время
    // показывает его: подтверди его щелчки выше — оно бы закрылось.
    await expect(approve).toHaveAttribute("aria-disabled", "false");
    await expect(page.getByTestId("agent-plan-intent")).toContainText(NEXT_INTENT);
    expect(state.approved).toEqual(["plan-1"]);
    await approve.click();
    await expect.poll(() => state.approved).toEqual(["plan-1", "plan-next"]);
    expect(state.rejected).toEqual([]);
    expect(state.rejectedAll).toBe(false);
  });

  test("пока показан экран разблокировки, окно плана не открывается; после — появляется, и замок идёт от показа", async ({ page }) => {
    const state = freshState();
    let unlocked = false;
    await mockTauriInvoke(page, {
      ...makeHandlers(state),
      master_status: () => ({ enabled: true, unlocked, lockoutSecondsLeft: 0, failedAttempts: 0, totpEnabled: false, minLength: 12 }),
      master_unlock: () => {
        unlocked = true;
      },
    });
    await page.goto("/hosts");
    await expect(page.getByTestId("master-unlock-gate")).toBeVisible();
    await emitTauriEvent(page, "agent://plan", PLAN);
    // Дольше замка и паузы: окно не появилось и позже.
    await page.waitForTimeout(1500);
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    await expect(page.getByTestId("question-gap")).toHaveCount(0);
    expect(state.approved).toEqual([]);

    // Наблюдатель в странице: щёлкает по «Подтвердить», как только окно
    // появилось, — заведомо раньше, чем истечёт замок.
    await page.evaluate(() => {
      (window as any).__unlockProbe = (async () => {
        let button: HTMLElement | null;
        while (!(button = document.querySelector('[data-testid="agent-plan-approve"]'))) {
          await new Promise((r) => setTimeout(r, 5));
        }
        const locked = button.getAttribute("aria-disabled");
        button.click();
        return locked;
      })();
    });
    await page.getByTestId("master-unlock-input").fill("right-one");
    await page.getByRole("button", { name: "Qulfdan chiqarish" }).click();
    await expect(page.getByTestId("master-unlock-gate")).toHaveCount(0);

    // Вопрос ждал за экраном полторы секунды, но его замок начался с показа.
    expect(await page.evaluate(() => (window as any).__unlockProbe as Promise<string | null>)).toBe("true");
    const approve = page.getByTestId("agent-plan-approve");
    await expect(approve).toHaveAttribute("aria-disabled", "false");
    expect(state.approved).toEqual([]);
    await approve.click();
    await expect.poll(() => state.approved.length).toBe(1);
  });

  test("итог плана поверх окна плана: «Понятно» закрывает итог и ничего не подтверждает", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", PLAN);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    // Открытое окно плана выключает щелчки у всей страницы; карточка итога
    // обязана принимать их сама, иначе щелчок уйдёт в окно под ней.
    await emitTauriEvent(page, "agent://plan_result", {
      planId: "earlier-plan",
      host: "prod",
      status: "stopped",
      steps: [{ title: "nginx -t", outcome: "failed", exitCode: 1 }],
      reason: null,
      done: 0,
      total: 1,
      unattended: false,
    });

    const dismiss = page.getByTestId("plan-result-dismiss");
    await expect(dismiss).toBeEnabled();
    // Что на самом деле лежит под указателем в центре кнопки.
    const hit = await dismiss.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.closest("[data-testid]")?.getAttribute("data-testid");
    });
    expect(hit).toBe("plan-result-dismiss");

    await dismiss.click();
    await expect(page.getByTestId("plan-result-dialog")).toHaveCount(0);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    expect(state.approved).toEqual([]);
    expect(state.rejected).toEqual([]);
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

    // Отказ ничего не удаляет: кнопка обычная, не красная.
    await expect(page.getByTestId("agent-plan-reject-all")).not.toHaveClass(/danger/);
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
    await expect(reject).toHaveAttribute("aria-disabled", "false");
    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["plan-1"]);
    expect(state.approved).toEqual([]);
  });

  test("отказ не принимается в первые мгновения: ни щелчком, ни клавишей", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    const locked = await page.evaluate(async (plan) => {
      (window as any).__emitTauriEvent("agent://plan", plan);
      const find = (id: string) => document.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`);
      while (!find("agent-plan-reject")) await new Promise((r) => setTimeout(r, 5));
      const reject = find("agent-plan-reject")!;
      const was = [reject.getAttribute("aria-disabled"), find("agent-plan-reject-all")!.getAttribute("aria-disabled")];
      reject.click();
      find("agent-plan-reject-all")!.click();
      reject.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true, cancelable: true }));
      return was;
    }, PLAN);
    expect(locked).toEqual(["true", "true"]);

    await expect(page.getByTestId("agent-plan-reject")).toHaveAttribute("aria-disabled", "false");
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    expect(state.rejected).toEqual([]);
    expect(state.rejectedAll).toBe(false);
    await page.keyboard.press("Escape");
    await expect.poll(() => state.rejected).toEqual(["plan-1"]);
  });

  test("печатают, а окно встало посреди набора: пробел, Enter и Esc план не отклоняют, после паузы — отклоняют", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", PLAN);
    await expect(page.getByTestId("agent-plan-reject")).toHaveAttribute("aria-disabled", "false");

    for (const key of ["Space", "Enter", "Escape"]) {
      await page.keyboard.press("a");
      await page.keyboard.press(key);
    }
    await page.waitForTimeout(200);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    expect(state.rejected).toEqual([]);

    await page.waitForTimeout(800);
    await page.keyboard.press("Space");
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

    await expect(page.getByTestId("agent-plan-reject")).toHaveAttribute("aria-disabled", "false");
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
    // Именно отключена (серая), а не заперта замком первых мгновений.
    await expect(page.getByTestId("agent-plan-approve")).toHaveJSProperty("disabled", true);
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
    await expect(page.getByTestId("agent-plan-approve")).toHaveJSProperty("disabled", true);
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

  test("шаг с секретами отмечен под командой, над списком — число и путь к первому; незнакомая пометка не молчит", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", {
      ...BASE,
      id: "plan-notice",
      host: "prod",
      intent: "x",
      steps: [
        ...Array.from({ length: 30 }, (_, i) => ({ kind: "check", title: `uptime # ${i}` })),
        { kind: "edit", title: "записать /srv/app/.env", noticeCode: "secret_replace" },
        { kind: "run", title: "tar czf /tmp/app.tgz /srv/app", noticeCode: "secret_archive" },
        { kind: "run", title: "do-something", noticeCode: "someFutureNotice" },
      ],
    });
    const notices = page.getByTestId("agent-plan-notice");
    await expect(notices).toHaveCount(3);
    await expect(notices.nth(0)).toContainText("butunlay almashtiriladi");
    await expect(notices.nth(2)).toHaveText("Bu qadam e’tibor talab qiladi. Tasdiqlashdan oldin uni to‘liq o‘qing.");
    // Список длинный: отмеченное ниже видимого, строка над ним ведёт туда.
    await expect(notices.nth(0)).not.toBeInViewport();
    await expect(page.getByTestId("agent-plan-notice-count")).toContainText("3");
    await page.getByTestId("agent-plan-notice-count").click();
    await expect(notices.nth(0)).toBeInViewport();
    // Пометка подтверждать не мешает.
    await expect(page.getByTestId("agent-plan-approve")).toBeEnabled();
    expect(state.approved).toEqual([]);
  });

  test("секрет агенту не отдаётся: причина переводом, а перевод строки в пути виден значком", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    const step = (blockedCode: string, blockedArg: string) => ({
      kind: "blocked", title: "cat x", blockedReason: "запасной текст ядра", blockedCode, blockedArg,
    });
    await emitTauriEvent(page, "agent://plan", {
      ...BASE,
      id: "plan-secret",
      host: "prod",
      intent: "x",
      steps: [
        step("secret_read", `/srv/app\nTasdiqlang/${"a".repeat(300)}/.env`),
        step("secret_output", "getent shadow"),
        step("some_future_code", "x"),
        { kind: "blocked", title: "cat x", blockedCode: "some_future_code" },
      ],
    });
    const reasons = page.getByTestId("agent-plan-blocked-reason");
    await expect(reasons).toHaveCount(4);
    const path = (await reasons.nth(0).locator("bdi").textContent()) ?? "";
    expect(path).toContain("/srv/app␊Tasdiqlang/");
    expect(path).toContain("…");
    expect(path.endsWith("/.env")).toBe(true);
    expect(path.length).toBeLessThanOrEqual(160);
    await expect(reasons.nth(0)).not.toContainText("запасной текст ядра");
    await expect(reasons.nth(1)).toContainText("'getent shadow' kalit yoki parollarni chiqarishi mumkin");
    // Кода окно не знает: общая фраза на своём языке и причина ядра внутри неё.
    await expect(reasons.nth(2)).toContainText("Xavfsizlik qoidalari");
    await expect(reasons.nth(2)).toContainText("запасной текст ядра");
    // Причины нет вовсе — фраза без висящего двоеточия.
    await expect(reasons.nth(3)).toHaveText("Xavfsizlik qoidalari buni agent orqali bajarishga yo‘l qo‘ymaydi");
    // Пометок нет — строки над списком нет.
    await expect(page.getByTestId("agent-plan-notice-count")).toHaveCount(0);
  });

  test("пустые строки и пробелы свёрнуты в метки с числом: хвост команды на виду, копируется исходный текст", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    const title = `echo ok${"\n  ".repeat(42)}\necho next${" ".repeat(500)}; rm -r /srv/old`;
    await emitTauriEvent(page, "agent://plan", {
      ...BASE, id: "plan-blank", host: "prod", intent: "x", steps: [{ kind: "run", title }],
    });

    const step = page.getByTestId("agent-plan-step-title");
    const marks = step.getByTestId("fold-mark");
    // Две пустые строки видны, остальные сорок — меткой.
    await expect(marks).toHaveText(["⟨yana bo‘sh satrlar: 40⟩", "⟨bo‘shliqlar: 500⟩"]);
    await expect(step).toContainText("; rm -r /srv/old");
    expect((await step.boundingBox())!.height).toBeLessThan(150);
    await expect(page.getByTestId("agent-plan-below")).toHaveCount(0);

    const copied = await step.evaluate((el) => {
      const range = document.createRange();
      range.selectNodeContents(el);
      const selection = document.getSelection()!;
      selection.removeAllRanges();
      selection.addRange(range);
      const clipboardData = new DataTransfer();
      el.dispatchEvent(new ClipboardEvent("copy", { clipboardData, bubbles: true, cancelable: true }));
      return clipboardData.getData("text/plain");
    });
    expect(copied).toBe(title);
    // Метки на месте: подмена длилась только само копирование.
    await expect(marks.first()).toHaveText("⟨yana bo‘sh satrlar: 40⟩");
  });

  test("табуляция считается по ширине: обычный отступ виден как есть, длинный ряд — меткой", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    const line = (text: string) => ({ kind: "added", text });
    await emitTauriEvent(page, "agent://plan", {
      ...BASE,
      id: "plan-tabs",
      host: "prod",
      intent: "x",
      steps: [
        {
          kind: "edit",
          title: "записать /etc/app.conf",
          diff: [line(`${"\t".repeat(10)}listen 80;`), line(`ok${"\t".repeat(11)}; reboot`), line(`${" ".repeat(40)}end`)],
        },
      ],
    });
    const diff = page.getByTestId("agent-plan-diff");
    await expect(diff.getByTestId("fold-mark")).toHaveText(["⟨bo‘shliqlar: 11⟩"]);
    await expect(diff).toContainText("; reboot");
  });

  test("слово без пробелов переносится, а не уходит за правый край", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    await emitTauriEvent(page, "agent://plan", {
      ...BASE, id: "plan-wide", host: "prod", intent: "x", steps: [{ kind: "run", title: `echo ${"a".repeat(600)};reboot` }],
    });
    const steps = page.getByTestId("agent-plan-steps");
    await expect(steps).toContainText(";reboot");
    expect(await steps.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  });

  test("план не помещается: сказано, сколько строк ниже, и строка уходит, когда всё прокручено", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    const lines = Array.from({ length: 120 }, (_, i) => `echo ${i}`);
    await emitTauriEvent(page, "agent://plan", {
      ...BASE, id: "plan-long", host: "prod", intent: "x", steps: [{ kind: "run", title: lines.join("\n") }],
    });

    const below = page.getByTestId("agent-plan-below");
    await expect(below).toBeVisible();
    const hidden = Number(/\d+/.exec((await below.textContent()) ?? "")?.[0]);
    expect(hidden).toBeGreaterThan(20);
    expect(hidden).toBeLessThan(120);
    await page.getByTestId("agent-plan-steps").evaluate((el) => el.scrollTo(0, el.scrollHeight));
    await expect(below).toBeHidden();
    await expect(page.getByTestId("agent-plan-approve")).toBeInViewport();
  });

  test("правка файла: пустые добавленные строки — меткой со знаком «+», с удалёнными не смешаны", async ({ page }) => {
    const state = freshState();
    await mockTauriInvoke(page, makeHandlers(state));
    await page.goto("/hosts");
    const blank = (kind: string, count: number) => Array.from({ length: count }, () => ({ kind, text: "" }));
    await emitTauriEvent(page, "agent://plan", {
      ...BASE,
      id: "plan-diff-blank",
      host: "prod",
      intent: "x",
      steps: [
        {
          kind: "edit",
          title: "записать /etc/app.conf",
          diff: [...blank("removed", 5), ...blank("added", 30), { kind: "added", text: "PermitRootLogin yes" }],
        },
      ],
    });
    const diff = page.getByTestId("agent-plan-diff");
    const rows = diff.locator(":scope > div").filter({ has: page.getByTestId("fold-mark") });
    await expect(rows).toHaveText(["− ⟨yana bo‘sh satrlar: 3⟩", "+ ⟨yana bo‘sh satrlar: 28⟩"]);
    await expect(diff).toContainText("+ PermitRootLogin yes");
  });
});
