import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * Удаление ключа сервера при входе в синхронизацию: до удаления сказано, что
 * на других устройствах ключ останется, а сюда не вернётся. Локаль тестов — uz.
 */
const KNOWN = [
  { id: 1, hostname: "db.example.com:22", keyType: "ssh-ed25519", fingerprint: "SHA256:aaaa", acceptedAt: "2026-07-27T00:00:00Z" },
  { id: 2, hostname: "web.example.com:22", keyType: "ssh-rsa", fingerprint: "SHA256:bbbb", acceptedAt: "2026-07-27T00:00:00Z" },
];

const ONE = "Boshqa qurilmalaringizda kalit qoladi. Agar u xato qabul qilingan bo'lsa, u yerda ham o'chiring. Sinxronlash orqali bu yerga qaytmaydi.";
const ALL = "Boshqa qurilmalaringizda kalitlar qoladi. Agar ular xato qabul qilingan bo'lsa, u yerda ham o'chiring. Sinxronlash orqali bu yerga qaytmaydi.";

async function open(page: Page, signedIn: boolean | null, calls: string[] = []) {
  const known = [...KNOWN];
  await mockTauriInvoke(page, {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    agent_plans_pending: () => [],
    known_hosts_list: () => known,
    known_hosts_remove: (args: any) => {
      calls.push(`remove:${args.id}`);
      known.splice(known.findIndex((k) => k.id === args.id), 1);
    },
    known_hosts_clear: () => {
      calls.push("clear");
      known.length = 0;
    },
    sync_status: () => {
      // Прежнее ядро или сбой: состояния синхронизации нет вовсе.
      if (signedIn === null) throw new Error("errors.unexpected");
      return {
        endpoint: "https://api.example.com/api/v1",
        email: signedIn ? "user@example.com" : null,
        signedIn,
        pending: 0,
        lastError: null,
        lastSyncAt: null,
        cursor: 7,
        heldDeletes: 0,
      };
    },
  } as never);
  await page.goto("/settings/known-hosts");
  await expect(page.getByTestId("known-host-delete")).toHaveCount(KNOWN.length);
}

test.describe("удаление ключа сервера и синхронизация", () => {
  test("вход выполнен: у одного ключа — предупреждение в единственном числе, удаление по согласию", async ({ page }) => {
    const calls: string[] = [];
    await open(page, true, calls);
    await page.getByTestId("known-host-delete").first().click();

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("db.example.com:22");
    await expect(dialog).toContainText(ONE);
    expect(calls).toEqual([]);

    await dialog.getByRole("button", { name: "O'chirish", exact: true }).click();
    await expect.poll(() => calls).toEqual(["remove:1"]);
  });

  test("вход выполнен: у «Очистить всё» — во множественном", async ({ page }) => {
    const calls: string[] = [];
    await open(page, true, calls);
    await page.getByTestId("known-hosts-clear").click();

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText(ALL);
    await expect(dialog).not.toContainText(ONE);
    await dialog.getByRole("button", { name: "Hammasini tozalash", exact: true }).click();
    await expect.poll(() => calls).toEqual(["clear"]);
  });

  for (const [title, signedIn] of [
    ["без входа в синхронизацию", false],
    ["состояние синхронизации недоступно", null],
  ] as const) {
    test(`${title}: о других устройствах не говорится`, async ({ page }) => {
      await open(page, signedIn);
      await page.getByTestId("known-host-delete").first().click();
      const dialog = page.getByRole("alertdialog");
      await expect(dialog).toContainText("db.example.com:22");
      await expect(dialog).not.toContainText("Boshqa qurilmalaringizda");
      await dialog.getByRole("button", { name: "Bekor qilish", exact: true }).click();

      await page.getByTestId("known-hosts-clear").click();
      await expect(page.getByRole("alertdialog")).not.toContainText("Boshqa qurilmalaringizda");
    });
  }
});
