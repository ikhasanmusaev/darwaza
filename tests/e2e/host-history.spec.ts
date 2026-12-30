import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * История подключений хоста: запись сеанса — часть строки истории.
 * Локаль тестов — uz.
 */
const HOST = {
  id: 1, groupId: null, name: "web-1", hostname: "10.0.0.9", port: 22, username: "root",
  identityId: null, authMethod: "password", color: null, icon: null, jumpHostId: null,
  forwardAgent: false, agentAccess: false, agentSudoRead: null, agentNotes: null,
  keepAliveInterval: 30, description: null, recordMode: "inherit",
  lastConnectedAt: null, osId: null, avatar: null,
  createdAt: "2026-08-18T00:00:00Z", updatedAt: "2026-08-18T00:00:00Z",
};

const CAST = [
  JSON.stringify({ version: 2, width: 80, height: 24, timestamp: 1766480000, title: "web-1 (10.0.0.9)" }),
  JSON.stringify([0.1, "o", "history-marker\r\n"]),
  JSON.stringify([1, "o", "$ "]),
];

function entry(id: number, extra: Record<string, unknown> = {}) {
  return {
    id, hostId: 1, sessionId: `s-${id}`, startedAt: "2026-12-22T10:00:00Z", endedAt: "2026-12-22T10:30:00Z",
    status: "success", error: null, recordings: [], ...extra,
  };
}

function recording(name: string, extra: Record<string, unknown> = {}) {
  return { name, missing: false, size: 2048, durationSeconds: 80, startedAt: 1766480000, active: false, ...extra };
}

interface State {
  history: any[];
  unlinked: any[];
  calls: string[];
}

async function open(page: Page, state: State) {
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST], groups_list: () => [], snippets_list: () => [], identities_list: () => [],
    settings_all: () => ({}), settings_get: () => null, ssh_active_sessions: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
    connection_history: (a: any) => { state.calls.push(`history:${a.hostId}`); return state.history; },
    host_unlinked_recordings: () => state.unlinked,
    recordings_list: () => [],
    recording_read: (a: any) => { state.calls.push(`read:${a.name}`); return { lines: CAST, nextOffset: 100, eof: true }; },
    recordings_remove: (a: any) => {
      state.calls.push(`remove:${a.name}`);
      for (const row of state.history) {
        for (const item of row.recordings) if (item.name === a.name) Object.assign(item, { missing: true, size: null, durationSeconds: null });
      }
      state.unlinked = state.unlinked.filter((file) => file.name !== a.name);
    },
  } as never);
  await page.goto("/hosts");
  await page.getByTestId("host-manage").click();
  await page.getByTestId("host-hub-tab-history").click();
  await expect(page.getByTestId("host-history")).toBeVisible();
}

test.describe("история подключений с записями сеансов", () => {
  test("у записанного сеанса — кнопка «Запись», у незаписанного её нет; удалённый файл назван, идущая запись отмечена", async ({ page }) => {
    const state: State = {
      calls: [], unlinked: [],
      history: [
        entry(4, { endedAt: null, status: "connected", recordings: [recording("web-1-now.cast", { active: true, durationSeconds: 12 })] }),
        entry(3, { recordings: [recording("web-1-a.cast"), recording("web-1-b.cast")] }),
        entry(2),
        entry(1, { recordings: [recording("web-1-gone.cast", { missing: true, size: null, durationSeconds: null })] }),
      ],
    };
    await open(page, state);
    const rows = page.getByTestId("history-row");
    await expect(rows).toHaveCount(4);
    await expect(rows.nth(0).getByTestId("history-recording-active")).toBeVisible();
    // Идущую запись можно смотреть, но не удалить.
    await expect(rows.nth(0).getByTestId("history-play")).toHaveCount(1);
    await expect(rows.nth(0).getByTestId("history-recording-delete")).toHaveCount(0);
    // У одного сеанса записей может быть несколько.
    await expect(rows.nth(1).getByTestId("history-play")).toHaveCount(2);
    await expect(rows.nth(1)).toContainText("01:20");
    await expect(rows.nth(2).getByTestId("history-recording")).toHaveCount(0);
    await expect(rows.nth(3).getByTestId("history-recording-missing")).toHaveText("Yozuv: fayl o‘chirilgan");
    await expect(rows.nth(3).getByTestId("history-play")).toHaveCount(0);
  });

  test("«Запись» открывает проигрыватель и читает файл по имени из строки истории", async ({ page }) => {
    const state: State = { calls: [], unlinked: [], history: [entry(1, { recordings: [recording("web-1-a.cast")] })] };
    await open(page, state);
    await page.getByTestId("history-play").click();
    const player = page.getByTestId("recording-player");
    await expect(player).toBeVisible();
    await expect(page.getByTestId("player-screen")).toContainText("history-marker");
    expect(state.calls).toContain("read:web-1-a.cast");
    // Закрытие проигрывателя возвращает к истории.
    await page.getByTestId("player-close").click();
    await expect(player).toHaveCount(0);
    await expect(page.getByTestId("history-row")).toHaveCount(1);
  });

  test("старые записи без строки истории стоят в конце с пометкой и тоже проигрываются", async ({ page }) => {
    const state: State = {
      calls: [],
      history: [entry(1)],
      unlinked: [{
        name: "web-1-20260818-101500.cast", path: "/rec/web-1-20260818-101500.cast", size: 4096, modified: 1766000000,
        title: "web-1 (10.0.0.9)", startedAt: 1766000000, durationSeconds: 45, active: false,
      }],
    };
    await open(page, state);
    const loose = page.getByTestId("history-unlinked");
    await expect(loose).toHaveCount(1);
    await expect(loose).toContainText("tarixsiz");
    // Заголовок из файла: по нему отличают запись другого сервера с тем же названием.
    await expect(loose.getByTestId("history-unlinked-title")).toHaveText("web-1 (10.0.0.9)");
    await expect(page.getByTestId("history-unlinked-hint")).toBeVisible();
    await loose.getByTestId("history-play").click();
    await expect(page.getByTestId("player-screen")).toContainText("history-marker");
    expect(state.calls).toContain("read:web-1-20260818-101500.cast");
  });

  test("удаление записи спрашивает подтверждение; строка истории остаётся и говорит «файл удалён»", async ({ page }) => {
    const state: State = { calls: [], unlinked: [], history: [entry(1, { recordings: [recording("web-1-a.cast")] })] };
    await open(page, state);
    await page.getByTestId("history-recording-delete").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("qaytarib bo‘lmaydi");
    // Записей у строки может быть несколько: окно называет, какая удаляется, — по времени начала.
    await expect(dialog).toContainText("2025");
    await dialog.getByRole("button", { name: "Bekor qilish" }).click();
    expect(state.calls.filter((call) => call.startsWith("remove:"))).toHaveLength(0);

    await page.getByTestId("history-recording-delete").click();
    await dialog.getByRole("button", { name: "O'chirish", exact: true }).click();
    await expect.poll(() => state.calls).toContain("remove:web-1-a.cast");
    await expect(page.getByTestId("history-row")).toHaveCount(1);
    await expect(page.getByTestId("history-recording-missing")).toBeVisible();
  });

  test("настройки → SSH: блок «Записи» показывает папку и её размер; пункта записей в боковой панели нет", async ({ page }) => {
    await mockTauriInvoke(page, {
      hosts_list: () => [HOST], groups_list: () => [], snippets_list: () => [], identities_list: () => [],
      settings_all: () => ({}), settings_get: () => null, ssh_active_sessions: () => [],
      master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
      recordings_list: () => [], recordings_dir: () => "/home/tester/.local/share/darwaza/recordings",
      recordings_total_size: () => 5 * 1024 * 1024,
    } as never);
    await page.goto("/settings?section=ssh");
    const block = page.getByTestId("settings-recordings-folder");
    await expect(block).toContainText("/home/tester/.local/share/darwaza/recordings");
    await expect(block.getByTestId("recordings-folder-size")).toContainText("5.0 MB");
    await expect(page.getByTestId("record-all")).toBeVisible();
    await expect(page.getByRole("complementary").getByRole("button", { name: "Yozuvlar", exact: true })).toHaveCount(0);
    // Полный список файлов — по ссылке: там видны и записи удалённых серверов.
    await page.getByTestId("settings-recordings-all").click();
    await expect(page).toHaveURL(/\/recordings$/);
  });
});
