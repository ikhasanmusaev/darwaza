import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Сообщение о задержанных удалениях синхронизации (#292, ядро — #275).
 */
function status(heldDeletes: number) {
  return {
    endpoint: "https://api.example.com/api/v1",
    email: "user@example.com",
    signedIn: true,
    pending: 0,
    lastError: null,
    lastSyncAt: null,
    cursor: 7,
    heldDeletes,
  };
}

function handlers(calls: string[], initial: number, allowFails = false) {
  let held = initial;
  return {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    sync_status: () => status(held),
    sync_restorable: () => [],
    sync_allow_mass_delete: () => {
      calls.push("allow");
      if (allowFails) throw new Error("errors.unexpected");
    },
    sync_now: () => {
      calls.push("sync");
      held = 0;
      return { received: 12, sent: 0, conflicts: 0, failed: [], cursor: 8, heldDeletes: 0 };
    },
  };
}

test.describe("задержанные удаления синхронизации (#292)", () => {
  test("без задержанных удалений сообщения нет; появляется по событию", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], 0));
    await page.goto("/hosts");
    await expect(page.getByTestId("sidebar-sftp")).toBeVisible();
    await expect(page.getByTestId("sync-held-deletes")).toHaveCount(0);

    await emitTauriEvent(page, "sync://state", status(12));
    await expect(page.getByTestId("sync-held-deletes")).toContainText("12");
  });

  test("счёт за неделю: ждать согласия может и одна запись — текст верен и для неё", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], 1));
    await page.goto("/hosts");
    const notice = page.getByTestId("sync-held-deletes");
    // Локаль тестов — uz. «Разом» и «половина того, что хранится» больше не обещаются.
    await expect(notice).toContainText("bir hafta ichida");
    await expect(notice).toContainText("Qaroringizni kutayotgan yozuvlar: 1 ta.");
    await expect(notice).not.toContainText("birdaniga");

    await page.getByTestId("sync-held-later").click();
    await expect(notice).toContainText("Qaroringizni kutmoqda: 1 ta;");
  });

  test("сообщение не модальное: под ним приложение работает", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], 12));
    await page.goto("/hosts");
    await expect(page.getByTestId("sync-held-deletes")).toBeVisible();
    await page.getByTestId("sidebar-sftp").click();
    await expect(page.getByTestId("sync-held-deletes")).toBeVisible();
  });

  test("«Не сейчас» ничего не шлёт и сворачивает сообщение в строку, а не прячет", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, 12));
    await page.goto("/hosts");
    await page.getByTestId("sync-held-later").click();

    await expect(page.getByTestId("sync-held-deletes")).toBeVisible();
    await expect(page.getByTestId("sync-held-delete")).toHaveCount(0);
    expect(calls).toEqual([]);

    await page.getByTestId("sync-held-expand").click();
    await expect(page.getByTestId("sync-held-delete")).toBeVisible();
  });

  test("«Удалить» — только после подтверждения: согласие, проход, сообщение уходит", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, 12));
    await page.goto("/hosts");
    await page.getByTestId("sync-held-delete").click();

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toBeVisible();
    expect(calls).toEqual([]);
    // Отмена — ничего не ушло.
    await dialog.getByRole("button").first().click();
    expect(calls).toEqual([]);
    await expect(page.getByTestId("sync-held-deletes")).toBeVisible();

    await page.getByTestId("sync-held-delete").click();
    await dialog.getByRole("button").last().click();
    await expect(page.getByTestId("sync-held-deletes")).toHaveCount(0);
    expect(calls).toEqual(["allow", "sync"]);
  });

  test("согласие не записалось — причина видна, сообщение остаётся", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, 12, true));
    await page.goto("/hosts");
    await page.getByTestId("sync-held-delete").click();
    await page.getByRole("alertdialog").getByRole("button").last().click();

    await expect(page.getByTestId("sync-held-error")).toBeVisible();
    await expect(page.getByTestId("sync-held-deletes")).toBeVisible();
    expect(calls).toEqual(["allow"]);
  });
});

test.describe("отмена прохода — не ошибка (#317)", () => {
  test("проход после согласия прерван выходом: красной строки в сообщении нет", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers(calls, 12),
      sync_now: () => {
        calls.push("sync");
        throw new Error("errors.syncCancelled");
      },
    });
    await page.goto("/hosts");
    await page.getByTestId("sync-held-delete").click();
    await page.getByRole("alertdialog").getByRole("button").last().click();
    await expect.poll(() => calls).toEqual(["allow", "sync"]);
    await expect(page.getByTestId("sync-held-delete")).toBeEnabled();
    await expect(page.getByTestId("sync-held-error")).toHaveCount(0);
  });

  test("настоящая ошибка прохода по-прежнему видна", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers(calls, 12),
      sync_now: () => {
        throw new Error("errors.unexpected");
      },
    });
    await page.goto("/hosts");
    await page.getByTestId("sync-held-delete").click();
    await page.getByRole("alertdialog").getByRole("button").last().click();
    await expect(page.getByTestId("sync-held-error")).toBeVisible();
    await expect(page.getByTestId("sync-held-error")).not.toContainText("errors.");
  });
});

test.describe("вернуть удалённое (#302)", () => {
  type Rec = { kind: string; id: string; name: string | null; revision: number };
  function restoreHandlers(calls: string[], records: Rec[], restoreError?: string) {
    let held = 12;
    let list = [...records];
    return {
      ...handlers(calls, 12),
      sync_status: () => status(held),
      sync_restorable: () => list,
      sync_restore: (args: any) => {
        calls.push(`restore:${args.kind}:${args.syncId}`);
        if (restoreError) {
          list = [];
          throw new Error(restoreError);
        }
        list = list.filter((r) => !(r.kind === args.kind && r.id === args.syncId));
        held -= 1;
      },
    };
  }
  const RECORDS: Rec[] = [
    { kind: "hosts", id: "aaaaaaaa-1111-2222-3333-444444444444", name: "<b>prod</b>-db", revision: 9 },
    { kind: "known_hosts", id: "bbbbbbbb-1111-2222-3333-444444444444", name: null, revision: 9 },
  ];

  test("нечего возвращать — блока нет, кнопка удаления прежняя", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], 12));
    await page.goto("/hosts");
    await expect(page.getByTestId("sync-held-deletes")).toBeVisible();
    await expect(page.getByTestId("sync-restore")).toHaveCount(0);
    await expect(page.getByTestId("sync-held-delete")).toContainText("(12)");
    await expect(page.getByTestId("sync-held-delete")).not.toContainText("Qolganini");
  });

  test("список возвращаемого: имя текстом, у записи без имени — вид и начало номера; пояснение на месте", async ({ page }) => {
    await mockTauriInvoke(page, restoreHandlers([], RECORDS));
    await page.goto("/hosts");
    const rows = page.getByTestId("sync-restore-record");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0).getByTestId("sync-restore-name")).toHaveText("<b>prod</b>-db");
    await expect(rows.nth(1).getByTestId("sync-restore-name")).toHaveText("Server barmoq izi bbbbbbbb");
    await expect(page.getByTestId("sync-restore").locator("b")).toHaveCount(0);
    await expect(page.getByTestId("sync-restore-note")).toContainText("shu qurilmadagi versiyasi qaytadi");
    await expect(page.getByTestId("sync-held-delete")).toHaveText("Qolganini o'chirish (12)");
  });

  test("«Вернуть» передаёт ядру вид и номер, запись уходит из списка, удаление — «остальное»", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, restoreHandlers(calls, RECORDS));
    await page.goto("/hosts");
    await page.getByTestId("sync-restore-record").first().getByTestId("sync-restore-do").click();
    await expect(page.getByTestId("sync-restore-record")).toHaveCount(1);
    expect(calls).toEqual(["restore:hosts:aaaaaaaa-1111-2222-3333-444444444444"]);
    // Само ничего не удалилось и не ушло.
    await expect(page.getByTestId("sync-held-deletes")).toBeVisible();

    await page.getByTestId("sync-restore-do").click();
    await expect(page.getByTestId("sync-restore")).toHaveCount(0);
    await expect(page.getByTestId("sync-held-delete")).toContainText("Qolganini o'chirish");
    expect(calls.filter((c) => c === "allow" || c === "sync")).toEqual([]);
  });

  for (const [code, text] of [
    ["errors.syncNoLocalCopy", "nusxasi yo'q"],
    ["errors.syncNotRestorable", "endi qaror kutmayapti"],
  ] as const) {
    test(`отказ ${code}: причина своей фразой, список перечитан`, async ({ page }) => {
      await mockTauriInvoke(page, restoreHandlers([], RECORDS, code));
      await page.goto("/hosts");
      await page.getByTestId("sync-restore-do").first().click();
      await expect(page.getByTestId("sync-held-error")).toContainText(text);
      await expect(page.getByTestId("sync-held-error")).not.toContainText("errors.");
      await expect(page.getByTestId("sync-restore")).toHaveCount(0);
    });
  }
});
