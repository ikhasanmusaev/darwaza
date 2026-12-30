import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * «Запись вернулась: её изменили на другом устройстве» (#316). Список держит
 * ядро, пока человек не нажмёт «Понятно». Локаль тестов — uz.
 */
const STATUS = {
  endpoint: "https://api.example.com/api/v1",
  email: "user@example.com",
  signedIn: true,
  pending: 0,
  lastError: null,
  lastSyncAt: null,
  cursor: 7,
  heldDeletes: 0,
};

interface Core {
  calls: string[];
  list: { kind: string; name: string; at: number }[];
  clearFails?: boolean;
}

async function open(page: Page, core: Core) {
  await mockTauriInvoke(page, {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    sync_status: () => STATUS,
    sync_restorable: () => [],
    sync_restored_list: () => {
      core.calls.push("list");
      return core.list;
    },
    sync_restored_clear: () => {
      core.calls.push("clear");
      if (core.clearFails) throw new Error("errors.unexpected");
      core.list = [];
    },
  } as never);
  await page.goto("/hosts");
  await expect(page.getByTestId("sidebar-sftp")).toBeVisible();
}

const AT = 1_797_000_000;

test.describe("вернувшиеся записи синхронизации (#316)", () => {
  test("список пуст — сообщения нет; появляется после прохода синхронизации", async ({ page }) => {
    const core: Core = { calls: [], list: [] };
    await open(page, core);
    await expect(page.getByTestId("sync-restored")).toHaveCount(0);

    core.list = [{ kind: "hosts", name: "prod-db", at: AT }];
    await emitTauriEvent(page, "sync://state", { ...STATUS, cursor: 8 });
    await expect(page.getByTestId("sync-restored")).toBeVisible();
    await expect(page.getByTestId("sync-restored-title")).toContainText("boshqa qurilmada o‘zgartirilgan (1)");
  });

  test("имя — текстом; у записи без имени показан её вид; время есть у каждой", async ({ page }) => {
    const core: Core = {
      calls: [],
      list: [
        { kind: "hosts", name: "<b>prod</b>", at: AT },
        { kind: "known_hosts", name: "", at: AT + 60 },
        { kind: "some_future_kind", name: "", at: AT + 120 },
      ],
    };
    await open(page, core);
    const names = page.getByTestId("sync-restored-name");
    await expect(names).toHaveCount(3);
    await expect(names.nth(0)).toHaveText("<b>prod</b>");
    await expect(page.getByTestId("sync-restored").locator("b")).toHaveCount(0);
    await expect(names.nth(1)).not.toHaveText("");
    await expect(names.nth(2)).not.toHaveText("");
    await expect(page.getByTestId("sync-restored-time")).toHaveCount(3);
    for (const time of await page.getByTestId("sync-restored-time").all()) await expect(time).not.toHaveText("");
  });

  test("«Понятно» очищает список в ядре и убирает сообщение", async ({ page }) => {
    const core: Core = { calls: [], list: [{ kind: "snippets", name: "deploy", at: AT }] };
    await open(page, core);
    await page.getByTestId("sync-restored-ok").click();
    await expect(page.getByTestId("sync-restored")).toHaveCount(0);
    expect(core.calls).toContain("clear");
  });

  test("очистка не удалась: сообщение остаётся, ошибка показана", async ({ page }) => {
    const core: Core = { calls: [], list: [{ kind: "snippets", name: "deploy", at: AT }], clearFails: true };
    await open(page, core);
    await page.getByTestId("sync-restored-ok").click();
    await expect(page.getByTestId("sync-restored-error")).toBeVisible();
    await expect(page.getByTestId("sync-restored-record")).toHaveCount(1);
  });
});
