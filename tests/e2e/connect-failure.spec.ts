import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Причина сбоя подключения обязана остаться на экране.
 *
 * Backend при сбое шлёт два события подряд: `FAILED` с текстом причины и
 * следом `closed`. Второе затирало первое, и человек видел «Отключено» без
 * единого слова о том, что произошло, — при том что в журнале причина была.
 */
const HOST = {
  id: 1,
  groupId: null,
  name: "fail-host",
  hostname: "10.0.0.9",
  port: 22,
  username: "root",
  identityId: null,
  authMethod: "password",
  color: null,
  icon: null,
  jumpHostId: null,
  forwardAgent: false,
  agentAccess: false,
  keepAliveInterval: 30,
  description: null,
  lastConnectedAt: null,
  createdAt: "2026-08-28T00:00:00Z",
  updatedAt: "2026-08-28T00:00:00Z",
};

const handlers = {
  hosts_list: () => [HOST],
  groups_list: () => [],
  snippets_list: () => [],
  settings_all: () => ({}),
  settings_get: () => null,
  ssh_active_sessions: () => [],
  ssh_connect: () => ({ sessionId: "fail-session-1" }),
  ssh_disconnect: () => {},
  master_status: () => ({
    enabled: false,
    unlocked: false,
    lockoutSecondsLeft: 0,
    failedAttempts: 0,
  }),
};

test.describe("Сбой подключения", () => {
  test("причина остаётся видна после закрытия сессии", async ({ page }) => {
    await mockTauriInvoke(page, handlers);
    await page.goto("/hosts");

    await page
      .getByTestId("host-row")
      .filter({ hasText: "fail-host" })
      .getByRole("button", { name: "Ulanish", exact: true })
      .click();

    await emitTauriEvent(page, "session:status", {
      event: "status",
      sessionId: "fail-session-1",
      status: "FAILED",
      error: "errors.sshAuthFailed",
    });
    // Так делает backend: сбой закрывает сессию, и `closed` идёт следом.
    await emitTauriEvent(page, "session:closed", {
      event: "closed",
      sessionId: "fail-session-1",
    });

    // Причина на экране, а не «Отключено» без объяснений.
    await expect(page.getByText("Ulanish xatosi")).toBeVisible();
    await expect(
      // Backend отдаёт код, человек видит объяснение на своём языке (#178).
      page.getByText("Server hisob ma’lumotlarini qabul qilmadi", { exact: false }),
    ).toBeVisible();
  });

  test("отказ пришёл раньше ответа connect — вкладка сразу с причиной, а не в «Подключение…»", async ({ page }) => {
    await mockTauriInvoke(page, {
      ...handlers,
      // Отказ соединения на localhost или мгновенная ошибка DNS обгоняют ответ.
      ssh_connect: async () => {
        await emitTauriEvent(page, "session:status", {
          event: "status",
          sessionId: "fail-session-2",
          status: "FAILED",
          error: "errors.sshAuthFailed",
        });
        await emitTauriEvent(page, "session:closed", { event: "closed", sessionId: "fail-session-2" });
        return { sessionId: "fail-session-2" };
      },
    } as never);
    await page.goto("/hosts");

    await page
      .getByTestId("host-row")
      .filter({ hasText: "fail-host" })
      .getByRole("button", { name: "Ulanish", exact: true })
      .click();

    await expect(page.getByText("Ulanish xatosi")).toBeVisible();
    await expect(page.getByText("Server hisob ma’lumotlarini qabul qilmadi", { exact: false })).toBeVisible();
    await expect(page.getByText("Ulanmoqda", { exact: false })).toHaveCount(0);
  });

  test("готовность пришла раньше ответа connect — вкладка сразу подключена, без вечного «Подключение…»", async ({ page }) => {
    await mockTauriInvoke(page, {
      ...handlers,
      ssh_connect: async () => {
        await emitTauriEvent(page, "session:status", { event: "status", sessionId: "early-ok-1", status: "CONNECTED" });
        return { sessionId: "early-ok-1" };
      },
      ssh_send: () => {},
      ssh_resize: () => {},
      ssh_latency: () => 12,
    } as never);
    await page.goto("/hosts");

    await page
      .getByTestId("host-row")
      .filter({ hasText: "fail-host" })
      .getByRole("button", { name: "Ulanish", exact: true })
      .click();

    const tab = page.getByTestId("session-tab");
    await expect(tab).toHaveCount(1);
    // Ни вертушки на вкладке, ни надписи о подключении поверх терминала.
    await expect(tab.locator(".animate-spin")).toHaveCount(0);
    await expect(page.getByText("Ulanmoqda...")).toHaveCount(0);
  });
});
