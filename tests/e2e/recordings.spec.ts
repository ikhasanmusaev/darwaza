import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

const HOST = {
  id: 1,
  groupId: null,
  name: "rec-host",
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

function makeHandlers(state: { calls: string[]; files: any[] }) {
  return {
    hosts_list: () => [HOST],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    ssh_connect: () => ({ sessionId: "rec-session-1" }),
    ssh_disconnect: () => {},
    ssh_send: () => {},
    ssh_resize: () => {},
    master_status: () => ({
      enabled: false,
      unlocked: false,
      lockoutSecondsLeft: 0,
      failedAttempts: 0,
    }),

    recordings_dir: () => "/home/tester/.local/share/darwaza/recordings",
    recordings_list: () => state.files,
    // Размер папки считает ядро; здесь — сумма файлов списка.
    recordings_total_size: () => state.files.reduce((sum: number, f: any) => sum + (f.size ?? 0), 0),
    recordings_remove: (args: any) => {
      // Ядро удаляет по имени файла из списка, а не по пути.
      state.calls.push(`remove:${args.name}`);
      state.files = state.files.filter((f) => f.name !== args.name);
    },
    session_recording_start: (args: any) => {
      state.calls.push(`start:${args.sessionId}`);
      return "/rec/rec-host-20260818.cast";
    },
    session_recording_stop: (args: any) => {
      state.calls.push(`stop:${args.sessionId}`);
      state.files.push({
        name: "rec-host-20260818.cast",
        path: "/rec/rec-host-20260818.cast",
        size: 4096,
        modified: 1755000000,
      });
      return "/rec/rec-host-20260818.cast";
    },
  };
}

test.describe("S16 — Session recording", () => {
  test("starts and stops recording from the tab bar", async ({ page }) => {
    const state = { calls: [] as string[], files: [] as any[] };
    await mockTauriInvoke(page, makeHandlers(state));

    await page.goto("/hosts");
    await page
      .getByTestId("host-row")
      .filter({ hasText: "rec-host" })
      .getByRole("button", { name: "Ulanish", exact: true })
      .click();

    // Кнопка записи появляется только на живой сессии
    await expect(page.getByTestId("record-toggle")).toHaveCount(0);
    await emitTauriEvent(page, "session:status", {
      event: "status",
      sessionId: "rec-session-1",
      status: "CONNECTED",
    });

    const toggle = page.getByTestId("record-toggle");
    await expect(toggle).toBeVisible();

    await toggle.click();
    await expect.poll(() => state.calls).toContain("start:rec-session-1");

    await toggle.click();
    await expect.poll(() => state.calls).toContain("stop:rec-session-1");
  });

  test("lists recordings and deletes one", async ({ page }) => {
    const state = {
      calls: [] as string[],
      files: [
        {
          name: "web-1-20260818-101500.cast",
          path: "/rec/web-1-20260818-101500.cast",
          size: 20480,
          modified: 1755000000,
          title: "web-1 (10.0.0.9)",
          durationSeconds: 80,
          active: false,
        },
      ] as any[],
    };
    await mockTauriInvoke(page, makeHandlers(state));

    await page.goto("/recordings");
    await expect(page.getByText("web-1 (10.0.0.9)")).toBeVisible();
    await expect(page.getByText("01:20")).toBeVisible();
    await expect(page.getByText(/shifrlanmagan va sinxronlanmaydi/)).toBeVisible();

    const row = page.getByTestId("recordings-table").locator("tbody tr").first();
    await row.hover();
    await row.getByTitle("O'chirish").click();
    await page.click('button:has-text("O\'chirish")');

    await expect(page.getByText("Hozircha yozuv yo'q")).toBeVisible();
    expect(state.files).toHaveLength(0);
    expect(state.calls).toContain("remove:web-1-20260818-101500.cast");
  });

  test("общий размер папки записей: число от ядра; не посчиталось — «неизвестен», а не ноль", async ({ page }) => {
    const state = { calls: [] as string[], files: [] as any[] };
    const total = { bytes: 5 * 1024 * 1024, fail: false };
    await mockTauriInvoke(page, {
      ...makeHandlers(state),
      recordings_total_size: () => {
        if (total.fail) throw new Error("errors.io");
        return total.bytes;
      },
    });
    await page.goto("/recordings");
    // Папка считается целиком, поэтому число есть и при пустом списке.
    await expect(page.getByTestId("recordings-folder-size")).toContainText("5.0 MB");
    await expect(page.getByText(/o‘zi o‘chirilmaydi/)).toBeVisible();

    total.fail = true;
    await page.getByRole("button", { name: "Yangilash" }).click();
    await expect(page.getByTestId("recordings-folder-size-unknown")).toBeVisible();
    await expect(page.getByTestId("recordings-folder-size")).toHaveCount(0);
  });

  // ── Проигрыватель ────────────────────────────────────────────────────────

  const CAST_FILE = {
    name: "web-1-20260818-101500.cast",
    path: "/rec/web-1-20260818-101500.cast",
    size: 20480,
    modified: 1755000000,
    title: "web-1 (10.0.0.9)",
    startedAt: 1755000000,
    durationSeconds: 60,
    active: false,
  };

  /**
   * Запись на минуту: три строки вывода, между ними — вредные последовательности.
   * Паузы длиннее 5 с проигрыватель сокращает: показ идёт в 0,1 — 0,2 — 5,2 — 10,2 с.
   */
  const CAST_LINES = [
    JSON.stringify({ version: 2, width: 80, height: 24, timestamp: 1755000000, title: "web-1 (10.0.0.9)" }),
    JSON.stringify([0.1, "o", "first-marker\r\n"]),
    // OSC 52 (записать в буфер обмена) и ссылка OSC 8.
    JSON.stringify([0.2, "o", "\u001b]52;c;c3RvbGVu\u0007\u001b]8;;https://example.test/\u0007link-text\u001b]8;;\u0007\r\n"]),
    "это не строка записи",
    JSON.stringify([20, "o", "middle-marker\r\n"]),
    JSON.stringify([60, "o", "last-marker\r\n"]),
  ];

  function playerHandlers(state: { calls: string[]; files: any[] }, lines = CAST_LINES) {
    return {
      ...makeHandlers(state),
      recordings_active: () => [],
      recording_read: (args: any) => {
        state.calls.push(`read:${args.name}:${args.offset}`);
        // Двумя кусками: проигрыватель обязан дочитать до конца сам.
        if (args.offset === 0) return { lines: lines.slice(0, 3), nextOffset: 100, eof: false };
        return { lines: lines.slice(3), nextOffset: 200, eof: true };
      },
    };
  }

  test("щелчок по записи открывает проигрыватель: читает по имени, показывает вывод, пауза и перемотка работают", async ({ page }) => {
    const state = { calls: [] as string[], files: [CAST_FILE] as any[] };
    await page.addInitScript(() => {
      // Запись просит буфер обмена (OSC 52) — исполняться это не должно.
      (window as any).__clipboardWrites = [];
      const clip = navigator.clipboard;
      if (clip) clip.writeText = async (text: string) => void (window as any).__clipboardWrites.push(text);
      (window as any).__opened = [];
      window.open = ((url: string) => void (window as any).__opened.push(url)) as any;
    });
    await mockTauriInvoke(page, playerHandlers(state));
    await page.goto("/recordings");
    await page.getByTestId("recording-row").first().click();

    const player = page.getByTestId("recording-player");
    await expect(player).toContainText("web-1 (10.0.0.9)");
    const screen = page.getByTestId("player-screen");
    await expect(screen).toContainText("first-marker");
    // Читали по имени файла, с начала и дальше.
    expect(state.calls).toContain("read:web-1-20260818-101500.cast:0");
    expect(state.calls).toContain("read:web-1-20260818-101500.cast:100");
    // Нечитаемая строка пропущена и посчитана, а не уронила проигрыватель.
    await expect(page.getByTestId("player-skipped")).toContainText("1");

    // Играет сам; пауза останавливает время.
    const toggle = page.getByTestId("player-toggle");
    await expect(toggle).toHaveAttribute("data-state", "playing");
    await toggle.click();
    await expect(toggle).toHaveAttribute("data-state", "paused");
    const time = page.getByTestId("player-time");
    const frozen = await time.textContent();
    await page.waitForTimeout(1200);
    expect(await time.textContent()).toBe(frozen);
    // До следующего вывода ещё далеко.
    await expect(screen).not.toContainText("middle-marker");

    // Перемотка вперёд показывает то, что к этому времени выведено…
    // Длина записи — с сокращёнными паузами, а не минута из файла.
    await page.getByTestId("player-seek").fill("6");
    await expect(screen).toContainText("middle-marker");
    await expect(screen).not.toContainText("last-marker");
    await expect(time).toContainText("00:06 / 00:10");
    // …а назад — убирает то, чего тогда ещё не было.
    await page.getByTestId("player-seek").fill("1");
    await expect(screen).not.toContainText("middle-marker");
    await expect(screen).toContainText("first-marker");

    // Ссылка из записи видна текстом, но не открывается; буфер обмена не тронут.
    await screen.getByText("link-text").click({ force: true }).catch(() => undefined);
    expect(await page.evaluate(() => (window as any).__opened)).toEqual([]);
    expect(await page.evaluate(() => (window as any).__clipboardWrites)).toEqual([]);
    await expect(player.locator("a[href]")).toHaveCount(0);

    await page.getByTestId("player-close").click();
    await expect(page.getByTestId("recordings-table")).toBeVisible();
  });

  test("скорость: на 8× запись проходит за пару секунд и проигрывание останавливается в конце", async ({ page }) => {
    const state = { calls: [] as string[], files: [CAST_FILE] as any[] };
    await mockTauriInvoke(page, playerHandlers(state));
    await page.goto("/recordings");
    await page.getByTestId("recording-play").first().click();
    await expect(page.getByTestId("player-screen")).toContainText("first-marker");
    await page.getByTestId("player-speed").selectOption("8");
    await expect(page.getByTestId("player-screen")).toContainText("last-marker", { timeout: 15_000 });
    await expect(page.getByTestId("player-toggle")).toHaveAttribute("data-state", "paused");
    await expect(page.getByTestId("player-time")).toContainText("00:10 / 00:10");
  });

  test("поиск по тексту находит место в записи, до которого ещё не доиграли, и говорит, когда ничего нет", async ({ page }) => {
    const state = { calls: [] as string[], files: [CAST_FILE] as any[] };
    await mockTauriInvoke(page, playerHandlers(state));
    await page.goto("/recordings");
    await page.getByTestId("recording-row").first().click();
    const screen = page.getByTestId("player-screen");
    await expect(screen).toContainText("first-marker");
    await page.getByTestId("player-toggle").click();

    await page.getByTestId("player-search").fill("LAST-MARK");
    await page.getByTestId("player-search").press("Enter");
    // Запись перемотана туда, где совпадение уже на экране, и стоит на паузе.
    await expect(screen).toContainText("last-marker");
    await expect(page.getByTestId("player-time")).toContainText("00:10 / 00:10");
    await expect(page.getByTestId("player-toggle")).toHaveAttribute("data-state", "paused");

    await page.getByTestId("player-search").fill("нет такого текста");
    await page.getByTestId("player-search-next").click();
    await expect(page.getByTestId("player-search-none")).toBeVisible();
  });

  test("файл не запись: проигрыватель говорит об этом и возвращает к списку", async ({ page }) => {
    const state = { calls: [] as string[], files: [CAST_FILE] as any[] };
    await mockTauriInvoke(page, playerHandlers(state, ["<html>не запись</html>", "ещё строка", "и ещё"]));
    await page.goto("/recordings");
    await page.getByTestId("recording-row").first().click();
    await expect(page.getByTestId("player-error")).toBeVisible();
    await expect(page.getByTestId("player-toggle")).toHaveCount(0);
    await page.getByTestId("player-close").click();
    await expect(page.getByTestId("recordings-table")).toBeVisible();
  });

  test("идущая запись: показано записанное, «дочитать» добавляет остальное", async ({ page }) => {
    const state = { calls: [] as string[], files: [{ ...CAST_FILE, active: true }] as any[] };
    let grown = false;
    await mockTauriInvoke(page, {
      ...playerHandlers(state),
      recording_read: (args: any) => {
        if (args.offset === 0) return { lines: CAST_LINES.slice(0, 2), nextOffset: 100, eof: true };
        if (!grown) return { lines: [], nextOffset: 100, eof: true };
        return { lines: [JSON.stringify([5, "o", "fresh-marker\r\n"])], nextOffset: 150, eof: true };
      },
    });
    await page.goto("/recordings");
    await page.getByTestId("recording-row").first().click();
    await expect(page.getByTestId("player-live")).toBeVisible();
    await expect(page.getByTestId("player-screen")).toContainText("first-marker");

    grown = true;
    await page.getByTestId("player-more").click();
    await expect(page.getByTestId("player-time")).toContainText("/ 00:05");
    await page.getByTestId("player-seek").fill("5");
    await expect(page.getByTestId("player-screen")).toContainText("fresh-marker");
  });

  // ── Автозапись ───────────────────────────────────────────────────────────

  test("пустой список записей объясняет, как включить запись, и ведёт в настройки; настройка пишется в recordings.auto", async ({ page }) => {
    const state = { calls: [] as string[], files: [] as any[] };
    const settings: Record<string, string> = {};
    await mockTauriInvoke(page, {
      ...playerHandlers(state),
      settings_all: () => settings,
      settings_get: (args: any) => settings[args?.key] ?? null,
      settings_set: (args: any) => {
        settings[args.key] = args.value;
      },
    });
    await page.goto("/recordings");
    await expect(page.getByText("Barcha seanslarni yozish")).toBeVisible();
    await page.getByTestId("recordings-open-settings").click();
    await expect(page).toHaveURL(/\/settings/);

    const toggle = page.getByTestId("record-all");
    // По умолчанию выключено.
    await expect(toggle).not.toBeChecked();

    // Включение — через окно с последствиями; отмена ничего не включает.
    await toggle.click();
    await expect(page.getByText("Barcha seanslar yozilsinmi?")).toBeVisible();
    await expect(page.getByText(/Fayllar shifrlanmagan va o‘zi o‘chirilmaydi/)).toBeVisible();
    await page.getByRole("button", { name: "Bekor qilish" }).click();
    await expect(toggle).not.toBeChecked();
    expect(settings["recordings.auto"]).toBeUndefined();

    await toggle.click();
    await page.getByRole("button", { name: "Yozish", exact: true }).click();
    await expect.poll(() => settings["recordings.auto"]).toBe("true");
    await expect(toggle).toBeChecked();

    // Выключение — без вопроса.
    await toggle.click();
    await expect.poll(() => settings["recordings.auto"]).toBe("false");
    await expect(toggle).not.toBeChecked();
  });

  test("ядро отказало в сохранении настройки: флажок возвращается, ошибка видна", async ({ page }) => {
    const state = { calls: [] as string[], files: [] as any[] };
    await mockTauriInvoke(page, {
      ...playerHandlers(state),
      settings_set: (args: any) => {
        if (args.key === "recordings.auto") throw new Error("errors.settingsKeyNotAllowed");
      },
    });
    await page.goto("/settings?section=ssh");
    const toggle = page.getByTestId("record-all");
    await toggle.click();
    await page.getByRole("button", { name: "Yozish", exact: true }).click();
    await expect(page.getByTestId("record-all-error")).toBeVisible();
    await expect(toggle).not.toBeChecked();
  });

  test("ядро отказало при выключении автозаписи: флажок остаётся включённым, ошибка видна", async ({ page }) => {
    const state = { calls: [] as string[], files: [] as any[] };
    const settings: Record<string, string> = { "recordings.auto": "true" };
    await mockTauriInvoke(page, {
      ...playerHandlers(state),
      settings_all: () => settings,
      settings_get: (args: any) => settings[args?.key] ?? null,
      settings_set: (args: any) => {
        // Например, диск заполнен записями — как раз когда идут выключать.
        if (args.key === "recordings.auto" && args.value === "false") throw new Error("errors.settingsWriteFailed");
        settings[args.key] = args.value;
      },
    });
    await page.goto("/settings?section=ssh");
    const toggle = page.getByTestId("record-all");
    await expect(toggle).toBeChecked();
    await toggle.click();
    await expect(page.getByTestId("record-all-error")).toBeVisible();
    // Запись осталась включённой — и флажок говорит то же.
    await expect(toggle).toBeChecked();
    expect(settings["recordings.auto"]).toBe("true");
  });

  test("запись больше предела не открывается: сказан размер и чем её проиграть", async ({ page }) => {
    const state = { calls: [] as string[], files: [{ ...CAST_FILE, size: 80 * 1024 * 1024 }] as any[] };
    await mockTauriInvoke(page, playerHandlers(state));
    await page.goto("/recordings");
    await page.getByTestId("recording-row").first().click();
    await expect(page.getByTestId("player-too-big")).toContainText("80");
    await expect(page.getByTestId("player-too-big")).toContainText("asciinema play");
    // Файл не читали вовсе.
    await page.waitForTimeout(500);
    expect(state.calls.filter((c) => c.startsWith("read:"))).toEqual([]);
    await expect(page.getByTestId("player-toggle")).toHaveCount(0);
  });

  test("запись, начатая ядром, видна на вкладке и на кнопке REC; конец записи убирает отметку", async ({ page }) => {
    const state = { calls: [] as string[], files: [] as any[] };
    await mockTauriInvoke(page, playerHandlers(state));
    await page.goto("/hosts");
    await page
      .getByTestId("host-row")
      .filter({ hasText: "rec-host" })
      .getByRole("button", { name: "Ulanish", exact: true })
      .click();
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "rec-session-1", status: "CONNECTED" });
    await expect(page.getByTestId("record-toggle")).toBeVisible();
    await expect(page.getByTestId("tab-recording")).toHaveCount(0);

    await emitTauriEvent(page, "recording://changed", {
      sessionId: "rec-session-1", active: true, path: "/rec/auto.cast", name: "auto.cast", reason: "auto",
    });
    await expect(page.getByTestId("session-tab").getByTestId("tab-recording")).toBeVisible();
    // Кнопка REC знает, что запись идёт: щелчок останавливает, а не начинает вторую.
    await page.getByTestId("record-toggle").click();
    await expect.poll(() => state.calls).toContain("stop:rec-session-1");
    expect(state.calls).not.toContain("start:rec-session-1");
    await expect(page.getByTestId("tab-recording")).toHaveCount(0);
  });

  test("запись остановилась сама — предел размера или ошибка диска: отметка гаснет, причина названа в центре уведомлений и держится, пока её не закроют", async ({ page }) => {
    const state = { calls: [] as string[], files: [] as any[] };
    await mockTauriInvoke(page, playerHandlers(state));
    await page.goto("/hosts");
    await page
      .getByTestId("host-row")
      .filter({ hasText: "rec-host" })
      .getByRole("button", { name: "Ulanish", exact: true })
      .click();
    await emitTauriEvent(page, "session:status", { event: "status", sessionId: "rec-session-1", status: "CONNECTED" });
    await emitTauriEvent(page, "recording://changed", {
      sessionId: "rec-session-1", active: true, path: "/rec/auto.cast", name: "auto.cast", reason: "auto",
    });
    await expect(page.getByTestId("tab-recording")).toBeVisible();
    // Обычный конец записи сообщения не даёт.
    const notice = page.getByTestId("notify-toast").filter({ has: page.locator('[data-testid="notify-title"]') });
    await expect(notice).toHaveCount(0);

    await emitTauriEvent(page, "recording://changed", {
      sessionId: "rec-session-1", active: false, path: null, name: null, reason: "limit",
    });
    await expect(page.getByTestId("tab-recording")).toHaveCount(0);
    await expect(notice).toContainText("256");
    await expect(notice).toContainText("rec-host");
    await expect(notice).toHaveAttribute("data-kind", "recordingStopped");

    await emitTauriEvent(page, "recording://changed", {
      sessionId: "rec-session-1", active: false, path: null, name: null, reason: "failed",
    });
    await expect(notice).toHaveCount(2);
    // Та же причина у той же вкладки второй всплывашки не даёт — растёт счётчик.
    await emitTauriEvent(page, "recording://changed", {
      sessionId: "rec-session-1", active: false, path: null, name: null, reason: "failed",
    });
    await expect(notice).toHaveCount(2);
    await expect(notice.first().getByTestId("notify-count")).toHaveText("×2");
    // Всплывашек на экране не больше трёх; остановки без вкладки одинаковы и сложились в одну.
    for (const id of ["gone-1", "gone-2", "gone-3"]) {
      await emitTauriEvent(page, "recording://changed", { sessionId: id, active: false, path: null, name: null, reason: "limit" });
    }
    await expect(notice).toHaveCount(3);
    await expect(page.getByTestId("notify-toast-more")).toHaveCount(0);
    // Сама не уходит: закрывает человек, и запись остаётся в истории.
    await notice.first().getByTestId("notify-toast-close").click();
    await expect(notice).toHaveCount(2);
    await expect(page.getByTestId("notify-bell-count")).toHaveText("3");
  });
});
