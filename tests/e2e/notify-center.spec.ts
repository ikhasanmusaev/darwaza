import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Центр уведомлений: всплывашки в углу, колокольчик с историей, «Не
 * беспокоить». История живёт в памяти окна. Локаль тестов — uz.
 */
interface Core {
  /** Коды, с которыми окно просило системное уведомление. */
  system: string[];
}

async function open(page: Page, extra: Record<string, (args: any) => unknown> = {}): Promise<Core> {
  const core: Core = { system: [] };
  await mockTauriInvoke(page, {
    hosts_list: () => [
      { id: 1, groupId: null, name: "prod-01", hostname: "10.0.0.9", port: 22, username: "root", authType: "agent", identityId: null },
    ],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    settings_set: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    attention_event: (args: any) => {
      core.system.push(args.kind);
      return null;
    },
    ...extra,
  } as never);
  await page.goto("/hosts");
  await expect(page.getByTestId("notify-bell")).toBeVisible();
  return core;
}

function transfer(id: string, status: "DONE" | "FAILED", error?: string) {
  return { id, kind: "upload", name: `${id}.tar`, transferred: 10, total: 10, status, error };
}

/** Окно не в фокусе: о готовой передаче тогда говорит всплывашка, какой бы короткой она ни была. */
const away = (page: Page) => page.evaluate(() => { document.hasFocus = () => false; });

const toasts = (page: Page) => page.getByTestId("notify-toast");
const entries = (page: Page) => page.getByTestId("notify-entry");

/**
 * Часы окна стоят: уходящая всплывашка ждёт на экране, пока их не двинут.
 * Так видно сам уход, а не гонка с ним. Вызывать до событий теста.
 */
const FROZEN_AT = Date.parse("2026-12-27T11:00:00Z");
async function openWithFrozenClock(page: Page) {
  await page.clock.install({ time: FROZEN_AT - 3_600_000 });
  await open(page);
  await page.clock.pauseAt(FROZEN_AT);
}
/**
 * Полоса передач сдвинула угол, и полсекунды он щелчков мышью не принимает.
 * Два кадра — чтобы сдвиг успел случиться, потом ждём конца паузы.
 */
async function cornerSteady(page: Page) {
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await expect(page.getByTestId("notify-toasts")).toHaveAttribute("data-moved", "false");
}
/** Уходящие: `inert` — ни щелчка, ни фокуса они уже не принимают. */
const leavingToasts = (page: Page) => page.locator('[data-testid="notify-toast"][inert]');

test.describe("Центр уведомлений", () => {
  test("пока ничего не было: счётчика нет, панель говорит об этом", async ({ page }) => {
    await open(page);
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);
    await page.getByTestId("notify-bell").click();
    await expect(page.getByTestId("notify-empty")).toBeVisible();
    await expect(page.getByTestId("notify-read-all")).toBeDisabled();
    await expect(page.getByTestId("notify-clear")).toBeDisabled();
  });

  test("обычное событие гаснет само, но остаётся в истории; указатель над всплывашкой останавливает таймер", async ({ page }) => {
    await page.clock.install();
    await open(page);
    await away(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "DONE"));
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page)).toContainText("a.tar");

    // Пока указатель над всплывашкой, она не уходит.
    await toasts(page).hover();
    await page.clock.runFor(20_000);
    await expect(toasts(page)).toHaveCount(1);

    await page.getByTestId("library-tab").hover();
    await page.clock.runFor(8_000);
    await expect(toasts(page)).toHaveCount(0);

    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");
    await page.getByTestId("notify-bell").click();
    await expect(entries(page)).toHaveCount(1);
    await expect(entries(page)).toHaveAttribute("data-unread", "true");
  });

  test("ошибка висит, пока её не закроют, и дублируется системным уведомлением", async ({ page }) => {
    await page.clock.install();
    const core = await open(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    await expect(toasts(page)).toHaveAttribute("data-level", "error");
    await expect.poll(() => core.system).toEqual(["transferFailed"]);
    await cornerSteady(page);

    await page.clock.runFor(60_000);
    await expect(toasts(page)).toHaveCount(1);
    // Повтор того же события новой всплывашки не даёт.
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    await expect(toasts(page)).toHaveCount(1);

    await page.getByTestId("notify-toast-close").click();
    await expect(toasts(page)).toHaveCount(0);
    // Закрыть всплывашку — не значит прочитать: запись в истории остаётся новой.
    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");
  });

  test("готовая передача уходит из полосы передач: о ней говорит центр, дважды её не видно", async ({ page }) => {
    await open(page);
    await away(page);
    await emitTauriEvent(page, "transfer:progress", { ...transfer("a", "DONE"), transferred: 5, status: "RUNNING" });
    await expect(page.getByTestId("transfer-row")).toHaveCount(1);
    await expect(toasts(page)).toHaveCount(0);

    await emitTauriEvent(page, "transfer:progress", transfer("a", "DONE"));
    await expect(page.getByTestId("transfers-bar")).toHaveCount(0);
    await expect(toasts(page)).toContainText("a.tar");

    // Сбой остаётся и строкой в полосе: причина и повтор — там.
    await emitTauriEvent(page, "transfer:progress", transfer("b", "FAILED", "errors.unexpected"));
    await expect(page.getByTestId("transfer-row")).toHaveCount(1);
    await expect(page.getByTestId("transfer-error")).toBeVisible();
  });

  test("одинаковые события складываются в одно со счётчиком; события с разными именами — нет", async ({ page }) => {
    await open(page);
    await away(page);
    for (const id of ["gone-1", "gone-2", "gone-3"]) {
      await emitTauriEvent(page, "recording://changed", { sessionId: id, active: false, path: null, name: null, reason: "limit" });
    }
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page).getByTestId("notify-count")).toHaveText("×3");
    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");

    // Разные файлы — разные записи: «a.tar ×2» было бы неправдой о b.tar.
    for (const id of ["a", "b"]) await emitTauriEvent(page, "transfer:progress", transfer(id, "DONE"));
    await expect(toasts(page)).toHaveCount(3);
    await expect(toasts(page).filter({ hasText: "b.tar" }).getByTestId("notify-count")).toHaveCount(0);
  });

  test("пять событий подряд: на экране три, остальные — числом и в истории", async ({ page }) => {
    await open(page);
    for (const id of ["a", "b", "c", "d", "e"]) {
      await emitTauriEvent(page, "transfer:progress", transfer(id, "FAILED", "errors.unexpected"));
    }
    await expect(toasts(page)).toHaveCount(3);
    await expect(page.getByTestId("notify-toast-more")).toContainText("2");
    await expect(page.getByTestId("notify-bell-count")).toHaveText("5");
    // Всплывашки фокус не забирают.
    await expect(page.getByTestId("notify-toasts").locator(":focus")).toHaveCount(0);

    await cornerSteady(page);
    await page.getByTestId("notify-toast-more").click();
    await expect(page.getByTestId("notify-panel")).toBeVisible();
    await expect(page.getByTestId("notify-group")).toHaveCount(1);
    await expect(page.getByTestId("notify-group")).toHaveAttribute("data-group", "transfers");
    await expect(entries(page)).toHaveCount(5);
    // Новые сверху.
    await expect(entries(page).first()).toContainText("e.tar");

    await page.getByTestId("notify-read-all").click();
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);
    await expect(entries(page).first()).toHaveAttribute("data-unread", "false");
    await page.getByTestId("notify-clear").click();
    await expect(entries(page)).toHaveCount(0);
    await expect(page.getByTestId("notify-empty")).toBeVisible();
    await expect(toasts(page)).toHaveCount(0);
  });

  test("чужой текст — цитатой с подписью, только текстом и без разворачивающих знаков", async ({ page }) => {
    await open(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "disk <b>full</b>\u202e\u061c\u00ad\nsecond line"));
    const quote = toasts(page).getByTestId("notify-quote");
    await expect(quote).toHaveAttribute("data-from", "server");
    await expect(quote.locator("blockquote")).toHaveText("disk <b>full</b> second line");
    await expect(quote.locator("b")).toHaveCount(0);
    await expect(quote.locator("figcaption")).not.toHaveText("");
    // Источник записи назван всегда.
    await expect(toasts(page).getByTestId("notify-source")).not.toHaveText("");
    // Кнопка одна — переход; повторить или удалить из уведомления нельзя.
    await expect(toasts(page).getByRole("button")).toHaveCount(2);
  });

  test("«Не беспокоить»: всплывашек и системных уведомлений нет, история пишется; доверие агенту показывается всё равно", async ({ page }) => {
    const core = await open(page);
    await page.getByTestId("notify-bell").click();
    await page.getByTestId("notify-dnd-restart").click();
    await expect(page.getByTestId("notify-dnd")).toHaveAttribute("data-on", "true");
    await page.keyboard.press("Escape");
    // Включённое видно на самом колокольчике.
    await expect(page.getByTestId("notify-bell")).toHaveAttribute("data-dnd", "true");

    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");
    await expect(toasts(page)).toHaveCount(0);
    expect(core.system).toEqual([]);

    await emitTauriEvent(page, "agent://trust", [{ hostId: 1, expiresAt: Date.now() + 600_000 }]);
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page)).toHaveAttribute("data-kind", "trustOn");
    await expect(toasts(page)).toContainText("prod-01");
    // Конец доверия — только в историю: о нём говорит полоса.
    await emitTauriEvent(page, "agent://trust", []);
    await expect(page.getByTestId("notify-bell-count")).toHaveText("3");
    await expect(toasts(page).filter({ hasText: "prod-01" })).toHaveCount(1);

    await page.getByTestId("notify-bell").click();
    await page.getByTestId("notify-dnd-off").click();
    await expect(page.getByTestId("notify-dnd")).toHaveAttribute("data-on", "false");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("notify-bell")).toHaveAttribute("data-dnd", "false");
  });

  test("«Закрыть всё» убирает обычные всплывашки; доверие, включённое не здесь, остаётся до своего крестика", async ({ page }) => {
    await open(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    // Кнопка есть и при одной всплывашке.
    await expect(toasts(page)).toHaveCount(1);
    await expect(page.getByTestId("corner-close-all")).toBeVisible();

    await emitTauriEvent(page, "transfer:progress", transfer("b", "FAILED", "errors.unexpected"));
    await emitTauriEvent(page, "agent://trust", [{ hostId: 1, expiresAt: Date.now() + 600_000 }]);
    await expect(toasts(page)).toHaveCount(3);

    await cornerSteady(page);
    await page.getByTestId("corner-close-all").click();
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page)).toHaveAttribute("data-kind", "trustOn");
    // Осталась одна критичная: закрывать кнопке нечего, и её нет.
    await expect(page.getByTestId("corner-close-all")).toHaveCount(0);
    // Закрытое осталось в истории.
    await expect(page.getByTestId("notify-bell-count")).toHaveText("3");

    // Alt+X его тоже не трогает и клавишу не забирает: закрывать нечего.
    await page.keyboard.press("Alt+KeyX");
    await expect(toasts(page)).toHaveCount(1);
  });

  test("«Закрыть всё» стоит на одном месте, и карточки с её появлением не сдвигаются", async ({ page }) => {
    await openWithFrozenClock(page);
    const button = page.getByTestId("corner-close-all");
    const lost = (sessionId: string) =>
      emitTauriEvent(page, "session:status", { sessionId, status: "CLOSED", reason: "lost" });
    await emitTauriEvent(page, "agent://trust", [{ hostId: 1, expiresAt: FROZEN_AT + 600_000 }]);
    const trust = page.locator('[data-testid="notify-toast"][data-kind="trustOn"]');
    await expect(trust).toBeVisible();
    await expect(button).toHaveCount(0);
    const trustAt = await trust.boundingBox();

    // Рядом с критичной одна обычная: кнопка появилась, критичная не сдвинулась.
    await lost("x-1");
    await expect(button).toBeVisible();
    const at = (await button.boundingBox())!;
    expect(await trust.boundingBox()).toEqual(trustAt);
    // Кнопка под карточками и на них не заходит.
    expect(at.y).toBeGreaterThanOrEqual(trustAt!.y + trustAt!.height);

    await lost("x-2");
    await expect(toasts(page)).toHaveCount(3);
    expect(await button.boundingBox()).toEqual(at);

    // Полоса передач внизу поднимает весь угол: кнопка её не закрывает.
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    const bar = page.getByTestId("transfers-bar");
    await expect(bar).toBeVisible();
    await expect
      .poll(async () => {
        const box = (await button.boundingBox())!;
        return box.y + box.height <= (await bar.boundingBox())!.y;
      })
      .toBe(true);
  });

  test("полоса внизу сдвинула угол: полсекунды он щелчков мышью не принимает", async ({ page }) => {
    await openWithFrozenClock(page);
    await emitTauriEvent(page, "session:status", { sessionId: "x-1", status: "CLOSED", reason: "lost" });
    const standing = page.locator('[data-testid="notify-toast"]:not([inert])');
    await expect(standing).toHaveCount(1);
    const corner = page.getByTestId("notify-toasts");
    await expect(corner).toHaveAttribute("data-moved", "false");
    const before = (await page.getByTestId("corner-close-all").boundingBox())!;

    await emitTauriEvent(page, "transfer:progress", { ...transfer("a", "DONE"), transferred: 1, status: "RUNNING" });
    // Часы стоят: пауза длится, пока их не двинут.
    await expect(corner).toHaveAttribute("data-moved", "true");
    const press = async (id: string) => {
      const box = (await page.getByTestId(id).boundingBox())!;
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    };
    expect((await page.getByTestId("corner-close-all").boundingBox())!.y).toBeLessThan(before.y);
    await press("corner-close-all");
    await press("notify-toast-close");
    await expect(standing).toHaveCount(1);

    await page.clock.runFor(600);
    await expect(corner).toHaveAttribute("data-moved", "false");
    await press("corner-close-all");
    await expect(standing).toHaveCount(0);
  });

  test("«Закрыть всё»: окна уходят волной снизу вверх, счётчики их не ждут, критичная остаётся", async ({ page }) => {
    await openWithFrozenClock(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    await emitTauriEvent(page, "transfer:progress", transfer("b", "FAILED", "errors.unexpected"));
    await emitTauriEvent(page, "agent://trust", [{ hostId: 1, expiresAt: FROZEN_AT + 600_000 }]);
    await expect(toasts(page)).toHaveCount(3);

    await page.keyboard.press("Alt+KeyX");
    await expect(leavingToasts(page)).toHaveCount(2);
    // Сверху вниз на экране: «b», под ней «a» — нижняя уходит первой.
    const delays = await leavingToasts(page).evaluateAll((items) =>
      items.map((el) => el.getAnimations()[0]?.effect?.getTiming().delay),
    );
    expect(delays).toEqual([40, 0]);
    // Состояние уже новое, хотя окна ещё видны.
    await expect(page.getByTestId("corner-close-all")).toHaveCount(0);
    await expect(page.getByTestId("notify-bell-count")).toHaveText("3");

    await page.clock.runFor(400);
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page)).toHaveAttribute("data-kind", "trustOn");
    await expect(leavingToasts(page)).toHaveCount(0);

    // У последнего окна свой крестик, и уходит оно так же.
    await page.getByTestId("notify-toast-close").press("Enter");
    await expect(leavingToasts(page)).toHaveCount(1);
    await page.clock.runFor(400);
    await expect(toasts(page)).toHaveCount(0);
  });

  test("хранилище заперли, пока окна уходили: они пропадают сразу, эффекта не дожидаясь", async ({ page }) => {
    await openWithFrozenClock(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    await emitTauriEvent(page, "transfer:progress", transfer("b", "FAILED", "errors.unexpected"));
    await page.keyboard.press("Alt+KeyX");
    await expect(leavingToasts(page)).toHaveCount(2);
    await emitTauriEvent(page, "transfer:progress", transfer("c", "FAILED", "errors.unexpected"));
    await expect(toasts(page)).toHaveCount(3);

    // Часы стоят: сам эффект кончиться не мог.
    await emitTauriEvent(page, "master://state", { locked: true });
    await expect(toasts(page)).toHaveCount(0);
  });

  test("система просит меньше движения: окна закрываются сразу", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await openWithFrozenClock(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    await emitTauriEvent(page, "transfer:progress", transfer("b", "FAILED", "errors.unexpected"));
    await expect(toasts(page)).toHaveCount(2);
    await page.keyboard.press("Alt+KeyX");
    await expect(toasts(page)).toHaveCount(0);
  });

  test("«Не беспокоить» на час кончается само", async ({ page }) => {
    await page.clock.install();
    await open(page);
    await page.getByTestId("notify-bell").click();
    await page.getByTestId("notify-dnd-hour").click();
    await expect(page.getByTestId("notify-dnd-state")).not.toHaveText("");
    // Срок сверяется с часами на каждом тике: час прыжком, а не прогоном
    // каждого тика всех таймеров окна — тот не укладывался в срок теста.
    await page.clock.fastForward(61 * 60_000);
    await expect(page.getByTestId("notify-dnd")).toHaveAttribute("data-on", "false");
  });

  test("«Показать» только открывает место и отмечает запись прочитанной", async ({ page }) => {
    await open(page);
    await emitTauriEvent(page, "recording://changed", { sessionId: "gone", active: false, path: null, name: null, reason: "limit" });
    await expect(toasts(page)).toContainText("256");
    await toasts(page).getByTestId("notify-go").click();
    await expect(page).toHaveURL(/\/settings/);
    await expect(toasts(page)).toHaveCount(0);
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);
  });

  test("хранилище заперли: история очищена, новые записи не принимаются", async ({ page }) => {
    await open(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "FAILED", "errors.unexpected"));
    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");

    await emitTauriEvent(page, "master://state", { locked: true });
    await expect(toasts(page)).toHaveCount(0);
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);
    await expect(page.getByTestId("notify-bell")).toBeDisabled();
    await emitTauriEvent(page, "transfer:progress", transfer("b", "FAILED", "errors.unexpected"));
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);

    await emitTauriEvent(page, "master://state", { locked: false });
    await expect(page.getByTestId("notify-bell")).toBeEnabled();
    await page.getByTestId("notify-bell").click();
    await expect(page.getByTestId("notify-empty")).toBeVisible();
  });

  test("соединение оборвалось само — запись есть; закрытое человеком или оболочкой в центр не идёт", async ({ page }) => {
    const core = await open(page);
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "s-1", status: "CLOSED", reason: "person" });
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "s-2", status: "CLOSED", reason: "shell" });
    await expect(toasts(page)).toHaveCount(0);
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "s-3", status: "CLOSED", reason: "lost" });
    await expect(toasts(page)).toHaveAttribute("data-kind", "sessionLost");
    await expect.poll(() => core.system).toEqual(["sessionLost"]);
  });

  test("быстрая передача при окне в фокусе — только запись; долгая — всплывашка; сбой — всегда", async ({ page }) => {
    await page.clock.install();
    await open(page);
    await emitTauriEvent(page, "transfer:progress", { ...transfer("a", "DONE"), transferred: 1, status: "RUNNING" });
    await emitTauriEvent(page, "transfer:progress", transfer("a", "DONE"));
    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");
    await expect(toasts(page)).toHaveCount(0);

    await emitTauriEvent(page, "transfer:progress", { ...transfer("b", "DONE"), transferred: 1, status: "RUNNING" });
    await page.clock.fastForward(11_000);
    await emitTauriEvent(page, "transfer:progress", transfer("b", "DONE"));
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page)).toContainText("b.tar");

    await emitTauriEvent(page, "transfer:progress", transfer("c", "FAILED", "errors.unexpected"));
    await expect(toasts(page).filter({ hasText: "c.tar" })).toHaveCount(1);
  });

  test("быстрая передача при окне не в фокусе — всплывашка", async ({ page }) => {
    await open(page);
    await away(page);
    await emitTauriEvent(page, "transfer:progress", transfer("a", "DONE"));
    await expect(toasts(page)).toContainText("a.tar");
  });

  test("доверие включил и снял сам человек — записи прочитаны, всплывашек нет; чужое включение — всплывашка и при «Не беспокоить»", async ({ page }) => {
    let trust: Array<{ hostId: number; expiresAt: number }> = [];
    await open(page, {
      hosts_list: () => [1, 2].map((id) => ({
        id, groupId: null, name: `prod-0${id}`, hostname: `10.0.0.${id}`, port: 22, username: "root",
        identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
        forwardAgent: false, agentAccess: true, agentSudoRead: null, agentNotes: null,
        keepAliveInterval: 30, description: null, recordMode: "inherit", lastConnectedAt: null,
        createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
      })),
      agent_plans_pending: () => [],
      agent_trust_list: () => trust,
      agent_trust_grant: (args: any) => {
        const info = { hostId: args.hostId, expiresAt: Date.now() + args.minutes * 60_000 };
        trust = [info];
        return info;
      },
      agent_trust_revoke: () => {
        trust = [];
        return true;
      },
    });

    // Своё включение: ядро отвечает и шлёт событие — всплывашки нет.
    await page.getByTestId("host-row").first().getByTestId("host-actions-menu").click();
    await page.getByTestId("host-menu-trust").click();
    await expect(page.getByTestId("agent-trust-dialog")).toBeVisible();
    await page.getByTestId("agent-trust-confirm").click();
    await expect(page.getByTestId("agent-trust-dialog")).toHaveCount(0);
    await emitTauriEvent(page, "agent://trust", trust);
    await expect(page.getByTestId("agent-trust-stop")).toBeVisible();
    await expect(toasts(page)).toHaveCount(0);
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);

    // Своё снятие — так же.
    await page.getByTestId("agent-trust-stop").click();
    await emitTauriEvent(page, "agent://trust", []);
    await expect(toasts(page)).toHaveCount(0);
    await expect(page.getByTestId("notify-bell-count")).toHaveCount(0);

    await page.getByTestId("notify-bell").click();
    await expect(entries(page)).toHaveCount(2);
    await expect(entries(page).first()).toHaveAttribute("data-kind", "trustOff");
    await expect(entries(page).first()).toHaveAttribute("data-unread", "false");
    await expect(entries(page).nth(1)).toHaveAttribute("data-kind", "trustOn");
    await expect(entries(page).nth(1)).toHaveAttribute("data-unread", "false");

    // Чужое включение (другое окно, синхронизация): всплывашка и при «Не беспокоить».
    await page.getByTestId("notify-dnd-restart").click();
    await page.keyboard.press("Escape");
    await emitTauriEvent(page, "agent://trust", [{ hostId: 2, expiresAt: Date.now() + 600_000 }]);
    await expect(toasts(page)).toHaveCount(1);
    await expect(toasts(page)).toHaveAttribute("data-kind", "trustOn");
    await expect(toasts(page)).toContainText("prod-02");

    // Срок кончился — только в историю, непрочитанной.
    await emitTauriEvent(page, "agent://trust", []);
    await expect(toasts(page)).toHaveCount(1);
    await expect(page.getByTestId("notify-bell-count")).toHaveText("2");
  });
});
