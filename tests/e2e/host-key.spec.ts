import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

const HOST = {
  id: 1,
  groupId: null,
  name: "key-host",
  hostname: "10.0.0.9",
  port: 22,
  username: "root",
  identityId: null,
  authMethod: "password",
  color: null,
  icon: null,
  jumpHostId: null,
  forwardAgent: false,
  keepAliveInterval: 30,
  description: null,
  lastConnectedAt: null,
  createdAt: "2026-08-18T00:00:00Z",
  updatedAt: "2026-08-18T00:00:00Z",
};

const NEW_FP = "SHA256:9Yk3xQvT2mR8pL4nW7sD1cF6hJ0bV5gA3eZ8uK2yX4M";
const OLD_FP = "SHA256:4Bn7mK1qW9zR3tY6uP0sX2vC8dG5hL7jN4aE1fT9wQ6";

interface State {
  accepted: string[];
  rejected: string[];
  /** Номера вопросов, на которые ответили, — в порядке ответов. */
  answered: string[];
}

async function start(page: Page, extra: Record<string, (args: any) => unknown> = {}): Promise<State> {
  const state: State = { accepted: [], rejected: [], answered: [] };
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST],
    hosts_probe: () => [{ hostId: 1, state: "unknown" }],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: "key-session-1" }),
    ssh_disconnect: () => {},
    ssh_send: () => {},
    ssh_resize: () => {},
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    ssh_accept_host_key: (args: any) => {
      state.accepted.push(args.sessionId);
      state.answered.push(args.promptId);
    },
    ssh_reject_host_key: (args: any) => {
      state.rejected.push(args.sessionId);
      state.answered.push(args.promptId);
    },
    ...extra,
  } as never);
  await page.goto("/hosts");
  await page.getByTestId("host-row").getByTestId("host-connect").click();
  return state;
}

function prompt(kind: "new" | "changed", sessionId = "key-session-1", promptId = `q-${sessionId}`) {
  return {
    sessionId,
    promptId,
    hostname: "10.0.0.9:22",
    keyType: "ssh-ed25519",
    fingerprint: NEW_FP,
    kind,
    previousFingerprint: kind === "changed" ? OLD_FP : null,
  };
}

test.describe("#243 — ключ сервера", () => {
  test("ключ, который здесь уже удаляли: строка об этом в вопросе о новом сервере, доверие по-прежнему явное", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", { ...prompt("new"), previouslyForgotten: true });

    const dialog = page.getByTestId("host-key-dialog");
    await expect(dialog).toHaveAttribute("data-kind", "new");
    await expect(page.getByTestId("host-key-forgotten")).toHaveText("Bu kalitni shu qurilmada avval o'chirgansiz.");
    // Это не тревога о смене ключа: окно остаётся вопросом о новом сервере.
    await expect(dialog).not.toContainText("Server kaliti o'zgargan!");
    await expect(page.getByTestId("host-key-reject")).toBeFocused();

    // Первые мгновения отказ не принимается.
    await expect(page.getByTestId("host-key-reject")).toHaveAttribute("aria-disabled", "false");
    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["key-session-1"]);
    expect(state.accepted).toEqual([]);
  });

  test("без признака строки об удалении нет — ни у нового, ни у сменившегося ключа", async ({ page }) => {
    await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));
    await expect(page.getByTestId("host-key-dialog")).toBeVisible();
    await expect(page.getByTestId("host-key-forgotten")).toHaveCount(0);
    await page.getByTestId("host-key-reject").click();
    await expect(page.getByTestId("host-key-dialog")).toHaveCount(0);

    await emitTauriEvent(page, "session:host_key_prompt", prompt("changed", "key-session-2"));
    await expect(page.getByTestId("host-key-dialog")).toHaveAttribute("data-kind", "changed");
    await expect(page.getByTestId("host-key-forgotten")).toHaveCount(0);
  });

  test("сменившийся ключ, который здесь уже удаляли: строка есть, тревога о смене остаётся", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", { ...prompt("changed"), previouslyForgotten: true });

    const dialog = page.getByTestId("host-key-dialog");
    await expect(dialog).toHaveAttribute("data-kind", "changed");
    await expect(page.getByTestId("host-key-forgotten")).toHaveText("Bu kalitni shu qurilmada avval o'chirgansiz.");
    // Предупреждение о смене ключа и оба отпечатка никуда не делись.
    await expect(dialog).toContainText("Server kaliti o'zgargan!");
    await expect(page.getByTestId("host-key-previous")).toHaveText(OLD_FP);
    await expect(page.getByTestId("host-key-reject")).toBeFocused();

    // Первые мгновения отказ не принимается.
    await expect(page.getByTestId("host-key-reject")).toHaveAttribute("aria-disabled", "false");
    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["key-session-1"]);
    expect(state.accepted).toEqual([]);
  });

  test("сменившийся ключ: оба отпечатка целиком, фокус на «Отключиться», Enter не доверяет", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("changed"));

    const dialog = page.getByTestId("host-key-dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAttribute("data-kind", "changed");
    await expect(dialog).toContainText("Server kaliti o'zgargan!");

    const fp = page.getByTestId("host-key-fingerprint");
    await expect(fp).toHaveText(NEW_FP);
    await expect(fp).toHaveCSS("text-overflow", "clip");
    const prev = page.getByTestId("host-key-previous");
    await expect(prev).toHaveText(OLD_FP);
    await expect(prev).toHaveCSS("text-overflow", "clip");

    await expect(page.getByTestId("host-key-reject")).toBeFocused();
    await expect(page.getByTestId("host-key-reject")).toHaveAttribute("aria-disabled", "false");
    // Esc окно не закрывает: решение должно быть явным.
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();

    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["key-session-1"]);
    expect(state.accepted).toEqual([]);
    await expect(dialog).toHaveCount(0);
  });

  test("новый ключ: фокус тоже на «Отключиться», доверие — только явной кнопкой", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));

    const dialog = page.getByTestId("host-key-dialog");
    await expect(dialog).toHaveAttribute("data-kind", "new");
    await expect(page.getByTestId("host-key-fingerprint")).toHaveText(NEW_FP);
    await expect(page.getByTestId("host-key-previous")).toHaveCount(0);
    await expect(page.getByTestId("host-key-reject")).toBeFocused();

    await page.getByTestId("host-key-accept").click();
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);
    expect(state.rejected).toEqual([]);
  });

  test("следующий запрос из очереди снова ставит фокус на «Отключиться»", async ({ page }) => {
    const state = await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));
    await emitTauriEvent(page, "session:host_key_prompt", prompt("changed", "key-session-2"));

    await expect(page.getByTestId("host-key-dialog")).toHaveAttribute("data-kind", "new");
    await page.getByTestId("host-key-accept").click();
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);

    // Окно осталось открытым для второго запроса; фокус не остался на «Доверять».
    await expect(page.getByTestId("host-key-dialog")).toHaveAttribute("data-kind", "changed");
    await expect(page.getByTestId("host-key-reject")).toBeFocused();
    // Первые мгновения отказ не принимается.
    await expect(page.getByTestId("host-key-reject")).toHaveAttribute("aria-disabled", "false");
    await page.keyboard.press("Enter");
    await expect.poll(() => state.rejected).toEqual(["key-session-2"]);
    expect(state.accepted).toEqual(["key-session-1"]);
  });

  test("цепочка через промежуточный сервер: два вопроса одной сессии — два отдельных ответа, каждый со своим номером", async ({ page }) => {
    const state = await start(page);
    const JUMP = "10.0.0.1:22";
    const TARGET = "10.0.0.9:22";
    // У звеньев цепочки номер сессии общий, различает их только номер вопроса.
    await emitTauriEvent(page, "session:host_key_prompt", { ...prompt("new", "key-session-1", "q-jump"), hostname: JUMP });
    await emitTauriEvent(page, "session:host_key_prompt", { ...prompt("new", "key-session-1", "q-target"), hostname: TARGET });

    const dialog = page.getByTestId("host-key-dialog");
    const accept = page.getByTestId("host-key-accept");
    await expect(dialog).toContainText(JUMP);
    await accept.click();
    await expect.poll(() => state.answered).toEqual(["q-jump"]);

    // Ответ на первый вопрос второй не снял: окно спрашивает про следующее
    // звено, фокус снова на «Отключиться».
    await expect(dialog).toContainText(TARGET);
    await expect(page.getByTestId("host-key-reject")).toBeFocused();
    await accept.click();
    await expect.poll(() => state.answered).toEqual(["q-jump", "q-target"]);
    expect(state.accepted).toEqual(["key-session-1", "key-session-1"]);
    expect(state.rejected).toEqual([]);
    await expect(dialog).toHaveCount(0);
  });

  test("ядро уже не ждёт ответа на этот вопрос: окно закрывается само, ключ не принят", async ({ page }) => {
    const state = await start(page, {
      ssh_accept_host_key: () => {
        throw new Error("errors.hostKeyPromptNotWaiting");
      },
    });
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));

    const dialog = page.getByTestId("host-key-dialog");
    await expect(dialog).toBeVisible();
    await page.getByTestId("host-key-accept").click();
    // Раньше такое окно было нечем закрыть: запрос снимался только при успехе.
    await expect(dialog).toHaveCount(0);
    expect(state.accepted).toEqual([]);
  });

  test("ключ не удалось записать: вопрос остаётся в окне с ошибкой, можно повторить или отключиться", async ({ page }) => {
    let fail = true;
    const state = await start(page, {
      ssh_accept_host_key: (args: any) => {
        if (fail) throw new Error("errors.database");
        state.accepted.push(args.sessionId);
      },
    });
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));

    const dialog = page.getByTestId("host-key-dialog");
    const accept = page.getByTestId("host-key-accept");
    await accept.click();
    await expect(page.getByTestId("host-key-error")).toBeVisible();
    await expect(dialog).toBeVisible();
    await expect(page.getByTestId("host-key-reject")).toBeEnabled();

    fail = false;
    await accept.click();
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);
    await expect(dialog).toHaveCount(0);
  });

  const PLAN = {
    id: "plan-1",
    hostId: 1,
    host: "key-host",
    hostAddress: "10.0.0.9",
    hostUser: "root",
    client: "claude-mcp",
    session: "1a2b-3c4d",
    expiresAt: Date.now() + 300_000,
    intent: "Перезапустить nginx",
    steps: [
      { kind: "run", title: "nginx -t" },
      { kind: "service", title: "systemctl reload nginx" },
    ],
  };

  /** Заглушки плана агента поверх обычных: окно плана открыто под вопросом о ключе. */
  function withPlan(approved: string[], ready: { asked: boolean }) {
    return {
      agent_plans_pending: () => {
        ready.asked = true;
        return [];
      },
      agent_plan_approve: (args: any) => {
        approved.push(args.id);
        return true;
      },
      agent_plan_reject: () => true,
    };
  }

  test("вопрос о ключе пришёл при открытом окне плана: сверху нарисовано то же окно, что принимает щелчки", async ({ page }) => {
    const approved: string[] = [];
    const ready = { asked: false };
    const state = await start(page, withPlan(approved, ready));
    await expect.poll(() => ready.asked).toBe(true);
    await emitTauriEvent(page, "agent://plan", PLAN);
    const approve = page.getByTestId("agent-plan-approve");
    await expect(approve).toHaveAttribute("aria-disabled", "false");
    const spot = await approve.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
    });

    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));
    const accept = page.getByTestId("host-key-accept");
    await expect(accept).toHaveAttribute("aria-disabled", "false");

    // Окно ключа открыто позже — оно и нарисовано сверху: при равном z-index
    // выше то, что стоит в документе позже. (`elementFromPoint` тут не годится:
    // он показывает, кто примет щелчок, а не кто нарисован сверху.)
    const order = await page.evaluate(() => {
      const plan = document.querySelector('[data-testid="agent-plan-dialog"]')!;
      const key = document.querySelector('[data-testid="host-key-dialog"]')!;
      return {
        keyAfterPlan: (plan.compareDocumentPosition(key) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0,
        planZ: getComputedStyle(plan).zIndex,
        keyZ: getComputedStyle(key).zIndex,
        // Затемнение окна ключа закрывает и окно плана: стоит после него и не ниже.
        overlayAfterPlan:
          (plan.compareDocumentPosition(document.querySelector('[data-testid="host-key-overlay"]')!) &
            Node.DOCUMENT_POSITION_FOLLOWING) !== 0,
        overlayZ: getComputedStyle(document.querySelector('[data-testid="host-key-overlay"]')!).zIndex,
      };
    });
    expect(order.keyAfterPlan).toBe(true);
    expect(order.keyZ).toBe(order.planZ);
    expect(order.overlayAfterPlan).toBe(true);
    expect(Number(order.overlayZ)).toBeGreaterThanOrEqual(Number(order.planZ));
    // И оно же принимает щелчки.
    const top = await accept.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.closest('[data-testid="host-key-dialog"]') !== null;
    });
    expect(top).toBe(true);

    // Щелчок туда, где у окна плана «Подтвердить», план не подтверждает.
    // Если в этой точке оказалась кнопка окна ключа, шаг пропускаем: щелчок
    // ответил бы на вопрос, а проверяем мы здесь не разметку.
    const onKeyButton = await page.evaluate(
      ({ x, y }) => document.elementFromPoint(x, y)?.closest('[data-testid="host-key-dialog"] button') != null,
      spot,
    );
    if (!onKeyButton) {
      await page.mouse.click(spot.x, spot.y);
      await page.waitForTimeout(200);
      expect(approved).toEqual([]);
    }

    // Ответили на вопрос о ключе и тут же щёлкнули по «Подтвердить» — оба
    // нажатия одним куском в странице, чтобы между ними заведомо прошло меньше
    // срока правила «второе нажатие». Замок окна плана давно истёк, но
    // подтверждение сразу вслед за нажатием в другом окне не принимается.
    // Щелчок мимо окна ключа (выше) и сам под это правило попадает — ждём срок.
    await page.waitForTimeout(800);
    await page.evaluate(async () => {
      const press = (el: Element) => {
        el.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
        (el as HTMLElement).click();
      };
      // Закрываем окно ключа любым исходом: отказом, если вопрос ещё открыт.
      const reject = document.querySelector('[data-testid="host-key-reject"]');
      if (reject) press(reject);
      while (document.querySelector('[data-testid="host-key-dialog"]')) await new Promise((r) => setTimeout(r, 5));
      press(document.querySelector('[data-testid="agent-plan-approve"]')!);
    });
    await page.waitForTimeout(200);
    expect(approved).toEqual([]);
    expect(state.accepted).toEqual([]);

    // Спустя срок то же окно плана отвечает.
    await page.waitForTimeout(800);
    await approve.click();
    await expect.poll(() => approved).toEqual(["plan-1"]);
  });

  test("план убран событием, пока поверх него вопрос о ключе: после ответа окно приложения отвечает на мышь", async ({ page }) => {
    const approved: string[] = [];
    const ready = { asked: false };
    await start(page, withPlan(approved, ready));
    await expect.poll(() => ready.asked).toBe(true);
    await emitTauriEvent(page, "agent://plan", PLAN);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));
    await expect(page.getByTestId("host-key-dialog")).toBeVisible();

    // Первым закрывается окно, открытое первым — не в обратном порядке
    // открытия. Запрет щелчков у `body` в этом случае снимает не само окно, а
    // блокировка прокрутки библиотеки: её включает затемнение окна
    // (AlertDialogOverlay), и с последней снятой блокировкой `body` снова
    // отвечает. Отсюда правило: модальное окно всегда рисует затемнение
    // библиотеки. Тест стережёт это поведение при обновлении библиотеки.
    await emitTauriEvent(page, "agent://plan_gone", { id: "plan-1", reason: "approved" });
    await expect(page.getByTestId("agent-plan-dialog")).toHaveCount(0);
    await page.getByTestId("host-key-reject").click();
    await expect(page.getByTestId("host-key-dialog")).toHaveCount(0);

    await expect.poll(() => page.evaluate(() => document.body.style.pointerEvents)).not.toBe("none");
  });

  test("пауза между вопросами о ключе при открытом окне плана: щелчок вдогонку берёт слой, а не окно под ним", async ({ page }) => {
    const approved: string[] = [];
    const ready = { asked: false };
    const state = await start(page, withPlan(approved, ready));
    await expect.poll(() => ready.asked).toBe(true);
    await emitTauriEvent(page, "agent://plan", PLAN);
    await expect(page.getByTestId("agent-plan-dialog")).toBeVisible();
    await emitTauriEvent(page, "session:host_key_prompt", prompt("new"));
    await emitTauriEvent(page, "session:host_key_prompt", { ...prompt("new", "key-session-2"), hostname: "10.0.0.10:22" });

    const accept = page.getByTestId("host-key-accept");
    await expect(accept).toHaveAttribute("aria-disabled", "false");
    const spot = await accept.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
    });
    // Наблюдатель в странице: что лежит под указателем, пока идёт пауза.
    await page.evaluate(({ x, y }) => {
      (window as any).__gapProbe = (async () => {
        while (!document.querySelector('[data-testid="question-gap"]')) await new Promise((r) => setTimeout(r, 5));
        return document.elementFromPoint(x, y)?.getAttribute("data-testid") ?? null;
      })();
    }, spot);

    await accept.dblclick({ delay: 80 });
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);
    expect(await page.evaluate(() => (window as any).__gapProbe as Promise<string | null>)).toBe("question-gap");

    // Второй вопрос о ключе пришёл после паузы; ни он, ни план не приняты.
    await expect(page.getByTestId("host-key-dialog")).toContainText("10.0.0.10:22");
    expect(state.accepted).toEqual(["key-session-1"]);
    expect(approved).toEqual([]);
  });

  test("двойной щелчок по «Доверять» принимает только первый ключ из очереди", async ({ page }) => {
    const state = await start(page);
    // Второй сервер отличается адресом: по нему видно, чей запрос в окне.
    const SECOND = "10.0.0.10:22";
    const second = { ...prompt("new", "key-session-2"), hostname: SECOND };

    // Задержка кнопки — настоящий таймер приложения. Всё, что обязано успеть
    // раньше него, делается внутри страницы одним куском: его таймеры короче
    // и встают в очередь раньше, так что обгоняют таймер кнопки при любой
    // загрузке машины. Походы «тест → браузер» такой гарантии не дают.
    const lockedAtFirst = await page.evaluate(
      async ([first, next]) => {
        const emit = (window as any).__emitTauriEvent;
        emit("session:host_key_prompt", first);
        emit("session:host_key_prompt", next);
        const button = () => document.querySelector<HTMLButtonElement>('[data-testid="host-key-accept"]');
        while (!button()) await new Promise((r) => setTimeout(r, 5));
        const reject = document.querySelector<HTMLButtonElement>('[data-testid="host-key-reject"]');
        // Кнопка доверия выглядит обычной и не отключена: замок — в
        // обработчике. Щёлкаем по-настоящему, пока он заперт.
        const state = {
          acceptLocked: button()!.getAttribute("aria-disabled"),
          acceptGrey: button()!.disabled,
          reject: reject!.disabled,
        };
        button()!.click();
        button()!.click();
        return state;
      },
      [prompt("new"), second] as const,
    );
    // Сразу после появления запроса ответить нельзя, но серыми кнопки не выглядят.
    expect(lockedAtFirst).toEqual({ acceptLocked: "true", acceptGrey: false, reject: false });

    const accept = page.getByTestId("host-key-accept");
    // Замок отпущен; щелчки по запертой кнопке выше ничего не приняли.
    await expect(accept).toHaveAttribute("aria-disabled", "false");
    expect(state.accepted).toEqual([]);

    // Наблюдатель ставится в странице ДО двойного щелчка: он ждёт второй
    // запрос и щёлкает по запертой кнопке сам, раньше, чем истечёт её
    // задержка. Начни он после щелчка — под нагрузкой мог бы прийти уже к
    // открытой кнопке.
    await page.evaluate((host) => {
      (window as any).__secondKeyProbe = (async () => {
        const dialog = () => document.querySelector('[data-testid="host-key-dialog"]');
        // Между запросами окно закрывается: второй щелчок попадает в пустое место.
        let closedBetween = false;
        while (!dialog()?.textContent?.includes(host)) {
          closedBetween ||= dialog() === null;
          await new Promise((r) => setTimeout(r, 5));
        }
        const button = document.querySelector<HTMLButtonElement>('[data-testid="host-key-accept"]')!;
        const locked = button.getAttribute("aria-disabled") === "true" && !button.disabled;
        button.click();
        button.click();
        return { locked, closedBetween };
      })();
    }, SECOND);

    // Щелчки с человеческим промежутком: второй приходит, когда ответ на
    // первый уже вернулся и в окне следующий запрос, — а не пока кнопка занята.
    await accept.dblclick({ delay: 80 });
    await expect.poll(() => state.accepted).toEqual(["key-session-1"]);

    // Второй запрос занял то же окно: кнопка доверия снова неактивна, и
    // щелчки по ней ничего не принимают.
    const atSecond = await page.evaluate(
      () => (window as any).__secondKeyProbe as Promise<{ locked: boolean; closedBetween: boolean }>,
    );
    expect(atSecond).toEqual({ locked: true, closedBetween: true });

    // Выждав, второй ключ можно принять осознанно. Окно всё это время
    // показывает второй запрос: прими его щелчки выше — оно бы закрылось.
    await expect(accept).toBeEnabled();
    await expect(page.getByTestId("host-key-dialog")).toContainText(SECOND);
    expect(state.accepted).toEqual(["key-session-1"]);
    await accept.click();
    await expect.poll(() => state.accepted).toEqual(["key-session-1", "key-session-2"]);
    expect(state.rejected).toEqual([]);
  });
});

test.describe("Отметка о решении в центре уведомлений", () => {
  test("ответ на вопрос о ключе остаётся в истории: что спрашивали и что решили, без отпечатка и без всплывашки", async ({ page }) => {
    await start(page);
    await emitTauriEvent(page, "session:host_key_prompt", prompt("changed"));
    await page.getByTestId("host-key-reject").click();
    await expect(page.getByTestId("host-key-dialog")).toHaveCount(0);

    // Окно уже всё сказало: в углу ничего не всплывает.
    await expect(page.getByTestId("notify-toast")).toHaveCount(0);
    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");
    await page.getByTestId("notify-bell").click();
    const entry = page.getByTestId("notify-entry");
    await expect(entry).toHaveAttribute("data-kind", "hostKeyDecision");
    await expect(entry).toHaveAttribute("data-level", "warning");
    await expect(entry).toContainText("10.0.0.9:22");
    await expect(entry).not.toContainText("SHA256");
    // Запись — отметка: кнопок у неё нет.
    await expect(entry.getByRole("button")).toHaveCount(0);
  });
});

