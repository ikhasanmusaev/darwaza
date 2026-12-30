import { test, expect } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/** #352: список лицензий открывается из «О программе» и содержит список и тексты. */
test("лицензии: список библиотек и тексты", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("locale", "en"));
  await mockTauriInvoke(page, {
    hosts_list: () => [], groups_list: () => [], snippets_list: () => [],
    settings_all: () => ({}), settings_get: () => null, settings_set: () => null,
    ssh_active_sessions: () => [], agent_plans_pending: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    sync_status: () => ({ endpoint: "", email: "", signedIn: false, pending: 0, lastError: null, cursor: 0 }),
    crash_reports_enabled: () => false, crash_endpoint_get: () => null, crash_reports_list: () => [],
  } as never);
  await page.goto("/settings?section=about");
  await page.getByTestId("licenses-open").click();

  const parts = page.getByTestId("licenses-text").locator("pre");
  await expect(parts.first()).toContainText("Third-party software in Darwaza");
  await expect(parts.first()).toContainText(/russh \d/);
  await expect(parts.first()).toContainText(/vue \d/);
  await expect(parts.first()).toContainText("JetBrains Mono");
  // Тексты идут после списка: без них это перечень, а не лицензии.
  expect(await parts.count()).toBeGreaterThan(10);
  await expect(page.getByTestId("licenses-failed")).toHaveCount(0);

  await page.getByTestId("licenses-close").click();
  await expect(page.getByTestId("licenses-dialog")).toHaveCount(0);
});
