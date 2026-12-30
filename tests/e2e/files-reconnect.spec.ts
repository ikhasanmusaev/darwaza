import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Обрыв соединения под панелью файлов (#134): строка «Переподключение…»,
 * список остаётся, но не отвечает; после неудачи — причина и кнопка.
 * Локаль тестов — uz.
 */
const HOST = {
  id: 1,
  groupId: null,
  name: "files-host",
  hostname: "203.0.113.10",
  port: 22,
  username: "deploy",
  identityId: null,
  authMethod: "password",
  color: null,
  icon: null,
  jumpHostId: null,
  keepAliveInterval: 30,
  description: null,
  lastConnectedAt: null,
  createdAt: "2026-07-27T00:00:00Z",
  updatedAt: "2026-07-27T00:00:00Z",
};

const entry = (dir: string, name: string, kind = "file") => ({
  name,
  path: `${dir}/${name}`,
  kind,
  size: 10,
  modified: 1_780_000_000,
  permissions: kind === "dir" ? 0o40755 : 0o100644,
  owner: "deploy",
  group: "deploy",
});

const REMOTE = [entry("/srv", "logs", "dir"), entry("/srv", "app.conf")];

interface Core {
  connects: number;
  /** Сервер недоступен: новое соединение не открывается. */
  down: boolean;
  /** Сервер на месте, но вход отклоняет (повтором не лечится). */
  refuse?: boolean;
  /** Сколько раз просили новое соединение — удачно или нет. */
  attempts?: number;
  /** Запущенные передачи: «путь@соединение». */
  sent?: string[];
}

function handlers(core: Core) {
  return {
    hosts_list: () => [HOST],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    "plugin:app|version": () => "9.8.7",
    sftp_edit_list: () => [],
    sftp_connect: () => {
      core.attempts = (core.attempts ?? 0) + 1;
      if (core.refuse) throw new Error("errors.sshAuthFailed");
      // Именно «не достучались»: только такие отказы панель повторяет сама.
      if (core.down) throw new Error("errors.sshUnreachable");
      core.connects += 1;
      return { sessionId: `files-session-${core.connects}` };
    },
    ssh_disconnect: () => {},
    sftp_home: () => "/srv",
    sftp_list: () => REMOTE,
    sftp_parent: () => "/",
    local_home: () => "/home/tester",
    local_parent: () => "/home",
    local_list: () => [],
    file_bookmarks_list: () => [],
    transfer_tree: (a: any) => {
      core.sent = [...(core.sent ?? []), `${a.sourcePath}@${a.source.sessionId}`];
      return `t${core.sent.length}`;
    },
  };
}

const status = (page: Page, sessionId: string, value: string, reason?: "person" | "shell" | "lost") =>
  emitTauriEvent(page, "session:status", {
    event: "status",
    sessionId,
    status: value,
    ...(reason ? { reason } : {}),
  });

async function openScreen(page: Page, core: Core) {
  await mockTauriInvoke(page, handlers(core));
  await page.goto("/hosts");
  await page.getByTestId("sidebar-sftp").click();
  await page.getByTestId("files-source-right").selectOption("host:1");
  await status(page, "files-session-1", "CONNECTED");
  await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
}

/** Новое соединение поднялось: событие шлём, пока панель его не дождётся. */
async function comeBack(page: Page, core: Core) {
  await expect(async () => {
    await status(page, `files-session-${core.connects}`, "CONNECTED");
    await expect(page.getByTestId("files-reconnecting-right")).toHaveCount(0, { timeout: 500 });
  }).toPass();
}

test.describe("переподключение панели файлов (#134)", () => {
  test("обрыв: строка о переподключении, список на месте и не отвечает; после возврата всё как было", async ({ page }) => {
    const core: Core = { connects: 0, down: false };
    await openScreen(page, core);
    await status(page, "files-session-1", "FAILED");

    const banner = page.getByTestId("files-reconnecting-right");
    await expect(banner).toContainText("Aloqa uzildi. Qayta ulanmoqda…");
    // Список остаётся на экране, но действовать с ним нельзя.
    await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
    await expect(page.getByTestId("files-body-right")).toHaveAttribute("inert", "");
    await expect(page.getByTestId("files-actions-right")).toHaveAttribute("inert", "");
    // Источник сменить можно: человек не заперт в ожидании.
    await expect(page.getByTestId("files-source-right")).toBeEnabled();
    await expect(page.getByTestId("files-lost-right")).toHaveCount(0);
    // Левая панель — свой компьютер: её обрыв не касается.
    await expect(page.getByTestId("files-reconnecting-left")).toHaveCount(0);

    await expect.poll(() => core.connects).toBe(2);
    await comeBack(page, core);
    await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
    await expect(page.getByTestId("files-body-right")).not.toHaveAttribute("inert", "");
    await expect(page.getByTestId("files-actions-right")).not.toHaveAttribute("inert", "");
  });

  // Причину закрытия называет ядро (`reason` у CLOSED): закрыл человек или
  // оболочка завершилась сама (`exit`, Ctrl+D) — это не сбой, сама панель
  // заново не подключается.
  for (const reason of ["person", "shell"] as const) {
    test(`CLOSED с причиной «${reason}»: «закрыто», а не «потеряно»; новых подключений нет, кнопка возвращает`, async ({ page }) => {
      const core: Core = { connects: 0, down: false };
      await openScreen(page, core);
      await status(page, "files-session-1", "CLOSED", reason);

      const closed = page.getByTestId("files-closed-right");
      await expect(closed).toHaveText(/Ulanish yopilgan\./);
      await expect(page.getByTestId("files-lost-right")).toHaveCount(0);
      await expect(page.getByTestId("files-reconnecting-right")).toHaveCount(0);
      // Дольше первой паузы между попытками не ждём: первая попытка идёт сразу.
      await page.waitForTimeout(500);
      expect(core.attempts).toBe(1);
      await expect(closed).toBeVisible();

      await page.getByTestId("files-reconnect-right").click();
      await expect.poll(() => core.connects).toBe(2);
      await comeBack(page, core);
      await expect(closed).toHaveCount(0);
      await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
    });
  }

  // Обрыв — и названный ядром, и CLOSED без причины (прежнее ядро): панель
  // подключается сама.
  for (const reason of ["lost", undefined] as const) {
    test(`CLOSED ${reason ? "с причиной «lost»" : "без причины"}: панель переподключается сама`, async ({ page }) => {
      const core: Core = { connects: 0, down: false };
      await openScreen(page, core);
      await status(page, "files-session-1", "CLOSED", reason);

      await expect(page.getByTestId("files-closed-right")).toHaveCount(0);
      await expect.poll(() => core.connects).toBe(2);
      await comeBack(page, core);
      await expect(page.getByTestId("files-lost-right")).toHaveCount(0);
      await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
      await expect(page.getByTestId("files-body-right")).not.toHaveAttribute("inert", "");
    });
  }

  test("отказ входа при переподключении: ровно одна попытка, причина и кнопка", async ({ page }) => {
    const core: Core = { connects: 0, down: false };
    await openScreen(page, core);
    core.refuse = true;
    await status(page, "files-session-1", "CLOSED", "lost");

    const lost = page.getByTestId("files-lost-right");
    // Сразу, без пауз в 2 и 5 секунд: повторный вход отказ не вылечит.
    await expect(lost).toBeVisible({ timeout: 1_500 });
    await expect(lost).toContainText("Server hisob ma’lumotlarini qabul qilmadi");
    await expect(lost).not.toContainText("errors.");
    await expect(page.getByTestId("files-reconnecting-right")).toHaveCount(0);
    await expect(page.getByTestId("files-reconnect-right")).toHaveText("Qayta ulash");
    // Дольше всех пауз между попытками: вторая так и не случилась.
    await page.waitForTimeout(8_000);
    expect(core.attempts).toBe(2);
    expect(core.connects).toBe(1);

    core.refuse = false;
    await page.getByTestId("files-reconnect-right").click();
    await expect.poll(() => core.connects).toBe(2);
    await comeBack(page, core);
    await expect(lost).toHaveCount(0);
  });

  test("оборванная передача продолжается и после ручного «Переподключить», когда сами мы уже сдались", async ({ page }) => {
    const core: Core = { connects: 0, down: false };
    await openScreen(page, core);
    const progress = (status: string) => ({
      id: "t1", kind: "download", name: "app.conf", transferred: 100, total: 1000, status,
    });
    await page.evaluate(async () => {
      const { useTransfersStore } = await import("/src/stores/transfers.ts");
      const store = useTransfersStore();
      await store.startTree({ kind: "remote", sessionId: "files-session-1" }, "/srv/app.conf", false, { kind: "local" }, "/home/tester");
    });
    await emitTauriEvent(page, "transfer:progress", progress("RUNNING"));
    await expect(page.getByTestId("transfer-row")).toHaveCount(1);

    // Отказ входа кончает попытки сразу, без пауз в 2 и 5 секунд.
    core.refuse = true;
    await status(page, "files-session-1", "CLOSED", "lost");
    await emitTauriEvent(page, "transfer:progress", progress("FAILED"));
    await expect(page.getByTestId("files-lost-right")).toBeVisible();
    expect(core.sent).toEqual(["/srv/app.conf@files-session-1"]);

    core.refuse = false;
    await page.getByTestId("files-reconnect-right").click();
    await expect.poll(() => core.connects).toBe(2);
    await comeBack(page, core);
    await expect.poll(() => core.sent).toEqual(["/srv/app.conf@files-session-1", "/srv/app.conf@files-session-2"]);
  });

  test("попытки кончились: причина и кнопка «Переподключить»; нажатие возвращает панель", async ({ page }) => {
    // Три попытки с паузами 2 и 5 секунд.
    test.setTimeout(60_000);
    const core: Core = { connects: 0, down: false };
    await openScreen(page, core);
    core.down = true;
    await status(page, "files-session-1", "FAILED");
    await expect(page.getByTestId("files-reconnecting-right")).toBeVisible();

    const lost = page.getByTestId("files-lost-right");
    await expect(lost).toBeVisible({ timeout: 20_000 });
    await expect(lost).not.toContainText("errors.");
    await expect(page.getByTestId("files-reconnecting-right")).toHaveCount(0);
    // Причина сказана один раз — в строке с кнопкой, а не ещё и вместо списка.
    await expect(page.getByTestId("files-error-right")).toHaveCount(0);
    await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
    await expect(page.getByTestId("files-body-right")).toHaveAttribute("inert", "");

    const button = page.getByTestId("files-reconnect-right");
    await expect(button).toHaveText("Qayta ulash");
    core.down = false;
    await button.click();
    await expect(lost).toHaveCount(0);
    await expect.poll(() => core.connects).toBe(2);
    await comeBack(page, core);
    await expect(page.getByTestId("files-entry-right")).toHaveCount(REMOTE.length);
    await expect(page.getByTestId("files-body-right")).not.toHaveAttribute("inert", "");
  });
});
