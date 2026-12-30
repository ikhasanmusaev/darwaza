import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * «Ключи»: метка «Не используется» и удаление неиспользуемых паролей, которые
 * завела форма хоста. Локаль тестов — uz.
 */
function identity(id: number, label: string, extra: Record<string, unknown> = {}) {
  return {
    id, label, kind: "password", keyPath: null, keyringRef: `ref-${id}`, hasPassphrase: false,
    hasTotp: false, publicKey: null, createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
    usedBy: 0, madeByHostForm: true, unused: true, cleanable: true,
    ...extra,
  };
}

interface State {
  list: any[];
  calls: number[][];
  answer?: (ids: number[]) => unknown;
}

function fresh(): State {
  return {
    calls: [],
    list: [
      identity(1, "prod (пароль)", { usedBy: 1, unused: false, cleanable: false }),
      identity(2, "prod (пароль) 2"),
      identity(3, "prod (пароль) 3", { createdAt: "2025-03-02T09:30:00Z" }),
      // Пароль, добавленный вручную: не используется, но к удалению не предлагается.
      identity(4, "ручной пароль", { madeByHostForm: false, cleanable: false }),
      identity(5, "deploy-key", { kind: "private_key", keyPath: "/home/u/.ssh/id_ed25519", madeByHostForm: false, cleanable: false }),
    ],
  };
}

async function setup(page: Page, state: State) {
  await mockTauriInvoke(page, {
    hosts_list: () => [], groups_list: () => [], snippets_list: () => [],
    settings_all: () => ({}), settings_get: () => null, ssh_active_sessions: () => [],
    identities_list: () => state.list,
    identities_remove_unused_passwords: (a: any) => {
      state.calls.push(a.ids);
      if (state.answer) return state.answer(a.ids);
      state.list = state.list.filter((item) => !a.ids.includes(item.id));
      return { removed: a.ids, skipped: [], secretsLeft: [], error: null };
    },
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
  } as never);
  await page.goto("/identities");
  await expect(page.getByTestId("identity-row")).toHaveCount(state.list.length);
}

function row(page: Page, label: string) {
  return page.getByTestId("identity-row").filter({ has: page.getByText(label, { exact: true }) });
}

test.describe("«Ключи»: неиспользуемые записи", () => {
  test("метка «Не используется» стоит по признаку ядра; кнопка считает только пароли формы хоста", async ({ page }) => {
    await setup(page, fresh());
    await expect(row(page, "prod (пароль)").getByTestId("identity-unused")).toHaveCount(0);
    await expect(row(page, "prod (пароль) 2").getByTestId("identity-unused")).toHaveText("Ishlatilmaydi");
    await expect(row(page, "ручной пароль").getByTestId("identity-unused")).toBeVisible();
    await expect(row(page, "deploy-key").getByTestId("identity-unused")).toBeVisible();
    await expect(page.getByTestId("identities-cleanup")).toContainText("(2)");
  });

  test("нечего удалять — кнопки нет", async ({ page }) => {
    const state = fresh();
    state.list = state.list.filter((item) => !item.cleanable);
    await setup(page, state);
    await expect(page.getByTestId("identities-cleanup-bar")).toHaveCount(0);
  });

  test("окно перечисляет, что удалится, и предупреждает; отмена и Esc ничего не удаляют; фокус на отказе", async ({ page }) => {
    const state = fresh();
    await setup(page, state);
    await page.getByTestId("identities-cleanup").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Ishlatilmayotgan parollar o‘chirilsinmi: 2?");
    const items = page.getByTestId("identities-cleanup-item");
    await expect(items).toHaveCount(2);
    await expect(items.nth(0)).toContainText("prod (пароль) 2");
    await expect(items.nth(1)).toContainText("prod (пароль) 3");
    // Названия почти одинаковые — у каждой записи стоит дата создания.
    await expect(items.nth(0).getByTestId("identities-cleanup-created")).toContainText("2026");
    await expect(items.nth(1).getByTestId("identities-cleanup-created")).toContainText("2025");
    // Отбор старых записей идёт по названию: об этом сказано до подтверждения.
    await expect(dialog).toContainText("foydalanuvchi@manzil");
    await expect(dialog).toContainText("Buni qaytarib bo‘lmaydi");
    await expect(dialog).toContainText("boshqa qurilmalaringizda ham yo‘qoladi");
    await expect(dialog.getByRole("button", { name: "Bekor qilish" })).toBeFocused();

    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await page.getByTestId("identities-cleanup").click();
    await dialog.getByRole("button", { name: "Bekor qilish" }).click();
    await expect(dialog).toHaveCount(0);
    expect(state.calls).toHaveLength(0);
    await expect(page.getByTestId("identity-row")).toHaveCount(5);
  });

  test("подтверждение удаляет ровно показанные записи; список и итог обновляются", async ({ page }) => {
    const state = fresh();
    await setup(page, state);
    await page.getByTestId("identities-cleanup").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "O‘chirish (2)" }).click();

    await expect.poll(() => state.calls).toEqual([[2, 3]]);
    await expect(page.getByTestId("identities-cleanup-result")).toContainText("O‘chirilgan yozuvlar: 2.");
    await expect(page.getByTestId("identity-row")).toHaveCount(3);
    await expect(page.getByTestId("identities-cleanup-bar")).toHaveCount(0);
    await expect(page.getByTestId("identities-cleanup-skipped")).toHaveCount(0);
    await page.getByTestId("identities-cleanup-result-ok").click();
    await expect(page.getByTestId("identities-cleanup-result")).toHaveCount(0);
  });

  test("ядро пропустило запись и не стёрло пароль в системном хранилище — обе вещи названы поимённо", async ({ page }) => {
    const state = fresh();
    state.answer = () => {
      state.list = state.list.filter((item) => item.id !== 2);
      return { removed: [2], skipped: [{ id: 3, reason: "inUse" }], secretsLeft: [2], error: null };
    };
    await setup(page, state);
    await page.getByTestId("identities-cleanup").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "O‘chirish (2)" }).click();

    const result = page.getByTestId("identities-cleanup-result");
    await expect(result).toContainText("O‘chirilgan yozuvlar: 1.");
    await expect(page.getByTestId("identities-cleanup-skipped")).toContainText("prod (пароль) 3");
    await expect(page.getByTestId("identities-cleanup-skipped")).toContainText("uni yana xost ishlatmoqda");
    await expect(page.getByTestId("identities-cleanup-secrets-left")).toContainText("prod (пароль) 2");
  });

  test("сбой посреди списка: сказано, что удалено, что не тронуто, и показана ошибка", async ({ page }) => {
    const state = fresh();
    state.answer = () => {
      state.list = state.list.filter((item) => item.id !== 2);
      return { removed: [2], skipped: [], secretsLeft: [], error: "errors.vaultLocked" };
    };
    await setup(page, state);
    await page.getByTestId("identities-cleanup").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "O‘chirish (2)" }).click();
    await expect(page.getByTestId("identities-cleanup-result")).toContainText("O‘chirilgan yozuvlar: 1.");
    await expect(page.getByTestId("identities-cleanup-untouched")).toContainText("1");
    await expect(page.getByTestId("identities-cleanup-error")).toBeVisible();
    // Нетронутая запись осталась в списке, и её снова можно предложить удалить.
    await expect(page.getByTestId("identities-cleanup")).toContainText("(1)");
  });

  test("хранилище заперто: ошибка видна, записи на месте", async ({ page }) => {
    const state = fresh();
    state.answer = () => {
      throw new Error("errors.vaultLocked");
    };
    await setup(page, state);
    await page.getByTestId("identities-cleanup").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "O‘chirish (2)" }).click();
    await expect(page.getByTestId("identities-cleanup-error")).toBeVisible();
    await expect(page.getByTestId("identities-cleanup-result")).toHaveCount(0);
    await expect(page.getByTestId("identity-row")).toHaveCount(5);
  });
});
