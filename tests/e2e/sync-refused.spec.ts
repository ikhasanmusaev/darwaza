import { test, expect } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Что синхронизация не приняла — в настройках: правки со старой версии
 * Darwaza и записи, которые проход не смог обработать. Локаль тестов — uz.
 */
const EDITS = [
  { code: "errors.syncOldVersionEdit", kind: "hosts", syncId: "h-1", name: "srv-02" },
  { code: "errors.syncOldVersionEdit", kind: "snippets", syncId: "s-1", name: "" },
];

function status(over: Record<string, unknown> = {}) {
  return {
    endpoint: "https://api.example.com/api/v1",
    email: "user@example.com",
    signedIn: true,
    pending: 0,
    lastError: null,
    lastSyncAt: null,
    cursor: 7,
    heldDeletes: 0,
    ...over,
  };
}

const rec = (
  code: string,
  direction: "in" | "out",
  kind: string,
  name: string,
  syncId = `${kind}-${code}-${direction}`,
) => ({
  code,
  kind,
  syncId,
  name,
  direction,
  // Что уберёт «Закрыть», решает ядро: ожидающие и «сервер не знает запись» остаются.
  dismissible: code !== "errors.syncRecordWaiting" && code !== "errors.syncRecordUnknownToServer",
});

const REFUSED = [
  rec("errors.syncRecordTampered", "in", "hosts", "srv-02"),
  rec("errors.syncRecordRollback", "in", "snippets", ""),
  rec("errors.syncRecordTooLarge", "out", "snippets", "deploy"),
  rec("errors.syncRecordFailed", "out", "identities", ""),
  rec("errors.syncRecordFailed", "in", "known_hosts", "db.example.com"),
];

function handlers(
  calls: string[],
  initial: Record<string, unknown>,
  failed: string[] = [],
  logFails = false,
  overwriteFails = false,
) {
  return {
    hosts_list: () => [],
    groups_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    master_status: () => ({
      enabled: false,
      unlocked: false,
      lockoutSecondsLeft: 0,
      failedAttempts: 0,
      totpEnabled: false,
      minLength: 12,
    }),
    crash_reports_enabled: () => false,
    crash_endpoint_get: () => null,
    crash_reports_list: () => [],
    agent_plans_pending: () => [],
    sync_status: () => status(initial),
    sync_dismiss_old_version_edits: () => {
      calls.push("dismiss");
    },
    sync_dismiss_refused_records: () => {
      calls.push("dismiss-refused");
    },
    logs_dir: () => "/home/user/.local/share/darwaza/logs",
    agent_log_list: () => [],
    logs_open_dir: () => {
      calls.push("open-log");
      if (logFails) throw new Error("errors.unexpected");
    },
    sync_overwrite_old_version_edit: (args: any) => {
      calls.push(`overwrite:${args.kind}:${args.syncId}`);
      if (overwriteFails) throw new Error("errors.unexpected");
      // Ядро отправит свою версию поверх: строка об этой записи уходит.
      const edits = (initial.oldVersionEdits as typeof EDITS | undefined) ?? [];
      initial.oldVersionEdits = edits.filter((e) => e.kind !== args.kind || e.syncId !== args.syncId);
    },
    sync_overwrite_refused_record: (args: any) => {
      calls.push(`overwrite-refused:${args.kind}:${args.syncId}`);
      if (overwriteFails) throw new Error("errors.unexpected");
      // Своя версия уходит поверх: строка об этой записи снимается.
      const records = (initial.refusedRecords as Array<{ kind: string; syncId: string }> | undefined) ?? [];
      initial.refusedRecords = records.filter((r) => r.kind !== args.kind || r.syncId !== args.syncId);
    },
    sync_now: () => {
      calls.push("sync");
      return { received: 3, sent: 2, conflicts: 0, failed, cursor: 8, heldDeletes: 0 };
    },
  };
}

test.describe("отказы синхронизации в настройках", () => {
  test("прежнее ядро поля не присылает — сообщений нет, раздел работает", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], {}));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-signed-in")).toBeVisible();
    await expect(page.getByTestId("sync-old-version-edits")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
    await expect(page.getByTestId("sync-failed")).toHaveCount(0);
  });

  test("правки со старой версии: строка на запись, с названием и без", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { oldVersionEdits: EDITS }));
    await page.goto("/settings");

    const rows = page.getByTestId("sync-old-version-edit");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toContainText("“srv-02” yozuvi");
    await expect(rows.nth(0)).toContainText("qabul qilinmadi");
    // Здесь ничего не потеряно — это сказано прямо.
    await expect(rows.nth(0)).toContainText("shu qurilmada yozuv avvalgidek qoldi");
    // Совета «повторите правку» больше нет: повторённая здесь правка не уйдёт.
    await expect(rows.nth(0)).toContainText("o‘zgarish o‘zi keladi");
    await expect(rows.nth(0)).not.toContainText("qayta kiriting");
    // Без названия запись называется по виду, а не пустыми кавычками.
    await expect(rows.nth(1)).toContainText("Snippet, nomsiz:");
    await expect(rows.nth(1)).not.toContainText("“”");
    // Ни идентификатора записи, ни кода в тексте нет.
    await expect(page.getByTestId("sync-old-version-edits")).not.toContainText("h-1");
    await expect(page.getByTestId("sync-old-version-edits")).not.toContainText("errors.");
  });

  test("сообщение переживает фоновый проход и уходит, когда запись пришла в новом формате", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { oldVersionEdits: EDITS }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(2);

    // Фоновый проход: состояние пришло событием, обе записи всё ещё не приняты.
    await emitTauriEvent(page, "sync://state", status({ oldVersionEdits: EDITS, cursor: 9 }));
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(2);

    // Одна запись пришла в новом формате.
    await emitTauriEvent(page, "sync://state", status({ oldVersionEdits: [EDITS[1]], cursor: 10 }));
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(1);

    await emitTauriEvent(page, "sync://state", status({ oldVersionEdits: [], cursor: 11 }));
    await expect(page.getByTestId("sync-old-version-edits")).toHaveCount(0);
  });

  test("«Закрыть» зовёт ядро; сообщение уходит, когда ядро прислало состояние", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { oldVersionEdits: EDITS }));
    await page.goto("/settings");

    await page.getByTestId("sync-old-version-dismiss").click();
    await expect.poll(() => calls).toEqual(["dismiss"]);

    await emitTauriEvent(page, "sync://state", status({ oldVersionEdits: [] }));
    await expect(page.getByTestId("sync-old-version-edits")).toHaveCount(0);
  });

  test("непринятые и неотправленные: строка на запись — вид, название, направление и причина по коду", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: REFUSED }));
    await page.goto("/settings");

    const block = page.getByTestId("sync-refused");
    await expect(page.getByTestId("sync-refused-title")).toContainText("yozuvlar: 5 ta.");
    // Здесь ничего не потеряно — сказано сразу.
    await expect(page.getByTestId("sync-refused-title")).toContainText("shu yozuvlar avvalgidek qoldi");

    await expect(page.getByTestId("sync-refused-record")).toHaveText([
      "Server “srv-02” — sinxronlash serveridan qabul qilinmadi: yozuv shifrdan ochilmayapti — sinxronlash serverida u almashtirilgan, boshqa joyga qo‘yilgan yoki buzilgan bo‘lishi mumkin.",
      "Snippet, nomsiz — sinxronlash serveridan qabul qilinmadi: sinxronlash serveri yozuvning avvalgi holatini qaytardi.",
      "Snippet “deploy” — yuborilmadi: yozuv sinxronlash serveri qabul qiladigan hajmdan katta.",
      "Kalit yoki parol, nomsiz — yuborilmadi: sababi ilova jurnalida.",
      // Не принято по прочей причине: своя правка, если была, лежит отдельной записью.
      "Server barmoq izi “db.example.com” — sinxronlash serveridan qabul qilinmadi: sababi ilova jurnalida. Agar bu yozuvni o‘zgartirgan bo‘lsangiz, o‘zgarishingiz alohida yozuv sifatida saqlangan.",
    ]);
    await expect(page.getByTestId("sync-refused-record").nth(2)).toHaveAttribute("data-direction", "out");

    // Что делать: про сервер — раз есть подмена и откат, про размер — раз есть большая запись.
    await expect(page.getByTestId("sync-refused-advice-server")).toContainText("sinxronlash akkauntidan chiqing");
    // Речь о сервере синхронизации, а не о серверах из списка человека.
    await expect(page.getByTestId("sync-refused-advice-server")).toContainText("ro‘yxatingizdagi serverlarga emas");
    await expect(page.getByTestId("sync-refused-advice-large")).toContainText("qisqartiring");

    // Ни идентификаторов, ни кодов, ни пустых кавычек.
    await expect(block).not.toContainText("errors.");
    await expect(block).not.toContainText("hosts-");
    await expect(block).not.toContainText("“”");
  });

  test("советы показываются только по делу", async ({ page }) => {
    await mockTauriInvoke(
      page,
      handlers([], { refusedRecords: [rec("errors.syncRecordFailed", "out", "hosts", "srv-02")] }),
    );
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(1);
    await expect(page.getByTestId("sync-refused-advice-server")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-advice-large")).toHaveCount(0);
  });

  test("код, которого окно не знает, показывается как «остальное», а не ключом", async ({ page }) => {
    await mockTauriInvoke(
      page,
      handlers([], { refusedRecords: [rec("errors.syncRecordSomethingNew", "in", "groups", "prod")] }),
    );
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveText([
      "Guruh “prod” — sinxronlash serveridan qabul qilinmadi: sababi ilova jurnalida. Agar bu yozuvni o‘zgartirgan bo‘lsangiz, o‘zgarishingiz alohida yozuv sifatida saqlangan.",
    ]);
  });

  test("список переживает фоновый проход и убывает по записи, пришедшей исправной", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: REFUSED }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(5);

    // Фоновый проход: список тот же.
    await emitTauriEvent(page, "sync://state", status({ refusedRecords: REFUSED, cursor: 9 }));
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(5);

    // Запись сервера пришла исправной — её строки больше нет, и совета про сервер тоже.
    await emitTauriEvent(page, "sync://state", status({ refusedRecords: REFUSED.slice(2), cursor: 10 }));
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(3);
    await expect(page.getByTestId("sync-refused-title")).toContainText("yozuvlar: 3 ta.");
    await expect(page.getByTestId("sync-refused-advice-server")).toHaveCount(0);

    await emitTauriEvent(page, "sync://state", status({ refusedRecords: [], cursor: 11 }));
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
  });

  test("«Закрыть» у непринятых зовёт свою команду и не трогает правки со старой версии", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { refusedRecords: REFUSED, oldVersionEdits: EDITS }));
    await page.goto("/settings");

    await page.getByTestId("sync-refused-dismiss").click();
    await expect.poll(() => calls).toEqual(["dismiss-refused"]);

    await emitTauriEvent(page, "sync://state", status({ refusedRecords: [], oldVersionEdits: EDITS }));
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(2);
  });

  test("длинный список: сразу десять строк, остальные по нажатию; у предела ядра — пометка", async ({ page }) => {
    const many = Array.from({ length: 200 }, (_, i) =>
      rec("errors.syncRecordFailed", "in", "hosts", `srv-${i}`, `h-${i}`),
    );
    await mockTauriInvoke(page, handlers([], { refusedRecords: many, refusedTruncated: true }));
    await page.goto("/settings");

    await expect(page.getByTestId("sync-refused-title")).toContainText("yozuvlar: 200 ta.");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(10);
    await expect(page.getByTestId("sync-refused-more")).toContainText("190");
    await expect(page.getByTestId("sync-refused-limit")).toContainText("Oxirgi 200 tasi");

    await page.getByTestId("sync-refused-more").click();
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(200);
    await expect(page.getByTestId("sync-refused-more")).toHaveCount(0);
  });

  test("пометка предела — по флагу ядра, а не по числу строк", async ({ page }) => {
    // 200 строк, но ядро ничего не отбрасывало (флага нет) — пометки нет.
    const some = Array.from({ length: 200 }, (_, i) =>
      rec("errors.syncRecordFailed", "out", "hosts", `srv-${i}`, `h-${i}`),
    );
    await mockTauriInvoke(page, handlers([], { refusedRecords: some }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(10);
    await expect(page.getByTestId("sync-refused-more")).toContainText("190");
    await expect(page.getByTestId("sync-refused-limit")).toHaveCount(0);

    // Флаг пришёл событием — пометка появилась.
    await emitTauriEvent(page, "sync://state", status({ refusedRecords: some, refusedTruncated: true }));
    await expect(page.getByTestId("sync-refused-limit")).toContainText("Oxirgi 200 tasi");
  });

  test("у одной записи две строки сразу: не принята и не отправлена", async ({ page }) => {
    const both = [
      rec("errors.syncRecordRollback", "in", "snippets", "deploy", "s-1"),
      rec("errors.syncRecordTooLarge", "out", "snippets", "deploy", "s-1"),
    ];
    await mockTauriInvoke(page, handlers([], { refusedRecords: both }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveText([
      "Snippet “deploy” — sinxronlash serveridan qabul qilinmadi: sinxronlash serveri yozuvning avvalgi holatini qaytardi.",
      "Snippet “deploy” — yuborilmadi: yozuv sinxronlash serveri qabul qiladigan hajmdan katta.",
    ]);
    await expect(page.getByTestId("sync-refused-advice-server")).toBeVisible();
    await expect(page.getByTestId("sync-refused-advice-large")).toBeVisible();
  });

  test("не отправлено по прочей причине — про отдельную запись не говорится", async ({ page }) => {
    await mockTauriInvoke(
      page,
      handlers([], { refusedRecords: [rec("errors.syncRecordFailed", "out", "hosts", "srv-02")] }),
    );
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveText([
      "Server “srv-02” — yuborilmadi: sababi ilova jurnalida.",
    ]);
  });

  test("«Открыть журнал» у непринятых зовёт ядро; сбой виден", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { refusedRecords: REFUSED }, [], true));
    await page.goto("/settings");

    await page.getByTestId("sync-refused-open-log").click();
    await expect.poll(() => calls).toEqual(["open-log"]);
    await expect(page.getByTestId("sync-refused-log-error")).toBeVisible();
  });

  test("отчёт прохода окно не разбирает: строки failed ничего не показывают", async ({ page }) => {
    const failed = ["0b7e-11 (hosts): битый блоб", "0b7e-13 (teams): неизвестный вид", "0b7e-14: сбой"];
    await mockTauriInvoke(page, handlers([], {}, failed));
    await page.goto("/settings");
    await page.getByTestId("sync-now").click();
    await expect(page.getByTestId("sync-report")).toBeVisible();
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
    await expect(page.getByTestId("sync-failed")).toHaveCount(0);
  });

  test("записи неизвестного вида: число от ядра, «Открыть журнал» и общая «Закрыть»", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { unknownKindRecords: 2 }));
    await page.goto("/settings");

    const line = page.getByTestId("sync-failed");
    await expect(line).toContainText("Boshqa turdagi qayta ishlanmagan yozuvlar: 2 ta.");
    await expect(line).toContainText("ilovani bu yerda ham yangilang");
    // Списка записей нет — нет и заголовка о них.
    await expect(page.getByTestId("sync-refused-title")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(0);

    await page.getByTestId("sync-refused-open-log").click();
    await page.getByTestId("sync-refused-dismiss").click();
    await expect.poll(() => calls).toEqual(["open-log", "dismiss-refused"]);

    // Число переживает фоновый проход и уходит, когда ядро его сняло.
    await emitTauriEvent(page, "sync://state", status({ unknownKindRecords: 2, cursor: 9 }));
    await expect(line).toBeVisible();
    await emitTauriEvent(page, "sync://state", status({ unknownKindRecords: 0, cursor: 10 }));
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
  });

  test("неизвестный вид рядом со списком — в том же блоке, под одной «Закрыть»", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: REFUSED, unknownKindRecords: 1 }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(5);
    await expect(page.getByTestId("sync-refused").getByTestId("sync-failed")).toContainText("yozuvlar: 1 ta.");
    await expect(page.getByTestId("sync-refused-dismiss")).toHaveCount(1);
  });

  test("журнал не открылся — причина видна рядом с кнопкой", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { unknownKindRecords: 1 }, [], true));
    await page.goto("/settings");
    await page.getByTestId("sync-refused-open-log").click();
    await expect(page.getByTestId("sync-refused-log-error")).toBeVisible();
    await expect(page.getByTestId("sync-failed")).toBeVisible();
  });

  test("другой отпечаток ключа сервера: своя фраза и свой совет, без совета про сервер синхронизации", async ({ page }) => {
    const mismatch = [
      rec("errors.syncHostKeyMismatch", "in", "known_hosts", "prod-db"),
      rec("errors.syncHostKeyMismatch", "in", "known_hosts", "", "kh-2"),
    ];
    await mockTauriInvoke(page, handlers([], { refusedRecords: mismatch, refusedAlerts: 2 }));
    await page.goto("/settings");

    await expect(page.getByTestId("sync-refused-record")).toHaveText([
      "“prod-db” serveri uchun boshqa qurilmada boshqa kalit barmoq izi saqlangan; bu yerda avvalgisi qoldirildi. Ulanishdan oldin qaysi biri to‘g‘ri ekanini tekshiring.",
      "Serverlardan biri uchun boshqa qurilmada boshqa kalit barmoq izi saqlangan; bu yerda avvalgisi qoldirildi. Ulanishdan oldin qaysi biri to‘g‘ri ekanini tekshiring.",
    ]);
    await expect(page.getByTestId("sync-refused-advice-host-key")).toContainText("begona kalit");
    await expect(page.getByTestId("sync-refused-advice-host-key")).toContainText("serverning o‘zi bilan solishtiring");
    // Вопрос к серверу из списка, а не к серверу синхронизации.
    await expect(page.getByTestId("sync-refused-advice-server")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused")).not.toContainText("sinxronlash serveridan");
    await expect(page.getByTestId("sync-refused")).not.toContainText("“”");
  });

  test("подмену, откат и чужой отпечаток фоновый проход не снимает — только «Закрыть»", async ({ page }) => {
    const calls: string[] = [];
    const alerts = [
      rec("errors.syncRecordTampered", "in", "hosts", "srv-02"),
      rec("errors.syncRecordRollback", "in", "snippets", "deploy"),
      rec("errors.syncHostKeyMismatch", "in", "known_hosts", "prod-db"),
    ];
    const all = [...alerts, rec("errors.syncRecordTooLarge", "out", "snippets", "big")];
    await mockTauriInvoke(page, handlers(calls, { refusedRecords: all, refusedAlerts: 3 }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(4);

    // Проход прошёл: большая запись ушла сама, три тревожные строки ядро оставило.
    await emitTauriEvent(page, "sync://state", status({ refusedRecords: alerts, refusedAlerts: 3, cursor: 9 }));
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(3);
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveText("3");

    await page.getByTestId("sync-refused-dismiss").click();
    await expect.poll(() => calls).toEqual(["dismiss-refused"]);
    await emitTauriEvent(page, "sync://state", status({ refusedRecords: [], refusedAlerts: 0, cursor: 9 }));
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveCount(0);
  });
});

test.describe("пометка об отказах синхронизации в боковой панели", () => {
  test("без тревожных отказов пометки нет — и у прежнего ядра, и при обычных сбоях", async ({ page }) => {
    await mockTauriInvoke(
      page,
      handlers([], { refusedRecords: [rec("errors.syncRecordFailed", "out", "hosts", "srv-02")], unknownKindRecords: 3 }),
    );
    await page.goto("/hosts");
    await expect(page.getByTestId("local-mode-status")).toBeVisible();
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveCount(0);
  });

  test("пометка с числом и подписью; появляется по событию и ведёт в настройки синхронизации", async ({ page }) => {
    const alerts = [
      rec("errors.syncRecordTampered", "in", "hosts", "srv-02"),
      rec("errors.syncHostKeyMismatch", "in", "known_hosts", "prod-db"),
    ];
    // Состояние ядра одно: что пришло событием, то же отдаёт и `sync_status`.
    // Настройки при открытии спрашивают его заново — мок, который после
    // события отдавал бы прежнее пустое состояние, изображал бы ядро, каких не бывает.
    const core: Record<string, unknown> = {};
    await mockTauriInvoke(page, handlers([], core));
    await page.goto("/hosts");
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveCount(0);

    Object.assign(core, { refusedRecords: alerts, refusedAlerts: 2 });
    await emitTauriEvent(page, "sync://state", status(core));
    const badge = page.getByTestId("sidebar-sync-alerts");
    await expect(badge).toHaveText("2");
    await expect(badge).toHaveAttribute(
      "aria-label",
      "Sinxronlash: e’tiboringizni talab qiladigan yozuvlar: 2 ta",
    );

    await page.getByTestId("local-mode-status").click();
    await expect(page).toHaveURL(/\/settings\?section=account/);
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(2);
  });
});

test.describe("застрявшая правка (С4)", () => {
  const OVERWRITABLE = [
    { ...EDITS[0], canOverwrite: true },
    { ...EDITS[1], canOverwrite: false },
  ];

  test("кнопка «Перезаписать своей версией» есть только там, где ядро это разрешило", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { oldVersionEdits: OVERWRITABLE }));
    await page.goto("/settings");
    const rows = page.getByTestId("sync-old-version-edit");
    await expect(rows.nth(0).getByTestId("sync-old-version-overwrite")).toHaveText("O‘z versiyam bilan almashtirish");
    await expect(rows.nth(1).getByTestId("sync-old-version-overwrite")).toHaveCount(0);
    // Совет перезаписать стоит только там, где есть кнопка.
    await expect(rows.nth(0)).toContainText("o‘z versiyangiz bilan almashtiring");
    await expect(rows.nth(1)).toContainText("o‘zgarish o‘zi keladi.");
    await expect(rows.nth(1)).not.toContainText("o‘z versiyangiz bilan almashtiring");
  });

  test("прежнее ядро поля не присылает — кнопки нет", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { oldVersionEdits: EDITS }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(2);
    await expect(page.getByTestId("sync-old-version-overwrite")).toHaveCount(0);
    await expect(page.getByTestId("sync-old-version-edits")).not.toContainText("o‘z versiyangiz bilan almashtiring");
  });

  test("подтверждение называет запись и последствие; фокус на отмене; отмена ничего не шлёт", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { oldVersionEdits: OVERWRITABLE }));
    await page.goto("/settings");
    await page.getByTestId("sync-old-version-overwrite").click();

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Server “srv-02”: sinxronlash serverida va barcha qurilmalarda yozuv shu yerdagidek bo‘ladi.");
    await expect(dialog).toContainText("Boshqa qurilmadagi o‘zgarish yo‘qoladi, nusxasi qolmaydi.");
    // Опасное действие не под фокусом: Enter отменяет.
    await expect(dialog.getByRole("button").first()).toBeFocused();
    expect(calls).toEqual([]);

    await dialog.getByRole("button").first().click();
    await expect(dialog).toHaveCount(0);
    expect(calls).toEqual([]);
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(2);
  });

  test("согласие зовёт команду с видом и идентификатором, затем проход; строка уходит", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { oldVersionEdits: OVERWRITABLE }));
    await page.goto("/settings");
    await page.getByTestId("sync-old-version-overwrite").click();
    await page.getByRole("alertdialog").getByRole("button").last().click();

    await expect.poll(() => calls).toEqual(["overwrite:hosts:h-1", "sync"]);
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(1);
    await expect(page.getByTestId("sync-old-version-overwrite")).toHaveCount(0);
  });

  test("команда не прошла — причина видна, строка остаётся, прохода нет", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { oldVersionEdits: OVERWRITABLE }, [], false, true));
    await page.goto("/settings");
    await page.getByTestId("sync-old-version-overwrite").click();
    await page.getByRole("alertdialog").getByRole("button").last().click();

    await expect(page.getByTestId("sync-error")).toBeVisible();
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(2);
    expect(calls).toEqual(["overwrite:hosts:h-1"]);
  });

  test("что делать с записью: завести заново или ничего", async ({ page }) => {
    const records = [
      { ...rec("errors.syncRecordRollback", "in", "hosts", "srv-02"), remedy: "recreate" },
      { ...rec("errors.syncRecordRollback", "in", "groups", "prod"), remedy: null },
    ];
    await mockTauriInvoke(page, handlers([], { refusedRecords: records, refusedAlerts: 2 }));
    await page.goto("/settings");

    const rows = page.getByTestId("sync-refused-record");
    await expect(rows.nth(0)).toHaveText(
      "Server “srv-02” — sinxronlash serveridan qabul qilinmadi: sinxronlash serveri yozuvning avvalgi holatini qaytardi. Bu o‘z-o‘zidan tuzalmaydi: yozuvni o‘chirib, qaytadan yarating.",
    );
    await expect(rows.nth(1)).toHaveText(
      "Guruh “prod” — sinxronlash serveridan qabul qilinmadi: sinxronlash serveri yozuvning avvalgi holatini qaytardi.",
    );
  });
});

test.describe("запись, которую сервер синхронизации не знает", () => {
  const UNKNOWN = {
    ...rec("errors.syncRecordUnknownToServer", "out", "hosts", "srv-old", "h-9"),
    remedy: "recreate",
    canOverwrite: false,
  };

  test("одна фраза с одним советом: без повтора «заведите заново», без кнопки перезаписи и без совета про сервер", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: [UNKNOWN], refusedAlerts: 0 }));
    await page.goto("/settings");

    const row = page.getByTestId("sync-refused-record");
    // Сама фраза — отдельно от кнопки «Завести заново», которая стоит в той же строке.
    await expect(row.getByTestId("sync-refused-text")).toHaveText(
      "Server “srv-old” — yuborilmadi: sinxronlash serveri bu yozuvni bilmaydi — ehtimol, u boshqa qurilmada ancha oldin o‘chirilgan. Uni shu yerda o‘chiring yoki qaytadan yarating.",
    );
    // Совет от remedy «recreate» сюда не дописывается: он уже сказан.
    await expect(row).not.toContainText("o‘z-o‘zidan tuzalmaydi");
    await expect(page.getByTestId("sync-refused-overwrite")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-advice-server")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-advice-overwrite")).toHaveCount(0);
    // В тревожные не входит: пометки в боковой панели нет.
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveCount(0);
  });

  test("у отката с тем же remedy совет «заведите заново» остаётся", async ({ page }) => {
    const rollback = { ...rec("errors.syncRecordRollback", "in", "groups", "prod"), remedy: "recreate" };
    await mockTauriInvoke(page, handlers([], { refusedRecords: [UNKNOWN, rollback], refusedAlerts: 1 }));
    await page.goto("/settings");
    const rows = page.getByTestId("sync-refused-record");
    await expect(rows.nth(0)).not.toContainText("o‘z-o‘zidan tuzalmaydi");
    await expect(rows.nth(1)).toContainText("Bu o‘z-o‘zidan tuzalmaydi: yozuvni o‘chirib, qaytadan yarating.");
  });

  test("строка уходит сама, когда запись ушла", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: [UNKNOWN] }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(1);
    await emitTauriEvent(page, "sync://state", status({ refusedRecords: [], cursor: 9 }));
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
  });
});

test.describe("перезапись подмены и отката своей версией (Б2)", () => {
  const RECORDS = [
    { ...rec("errors.syncRecordTampered", "in", "hosts", "srv-02", "h-1"), remedy: null, canOverwrite: true },
    { ...rec("errors.syncRecordRollback", "in", "snippets", "deploy", "s-1"), remedy: null, canOverwrite: true },
    { ...rec("errors.syncRecordRollback", "in", "groups", "prod", "g-1"), remedy: "recreate", canOverwrite: false },
    { ...rec("errors.syncRecordTampered", "in", "identities", "root", "i-1"), remedy: null, canOverwrite: false },
  ];

  test("кнопка только под строками, где ядро разрешило", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: RECORDS, refusedAlerts: 4 }));
    await page.goto("/settings");
    const rows = page.getByTestId("sync-refused-record");
    await expect(rows).toHaveCount(4);
    await expect(rows.nth(0).getByTestId("sync-refused-overwrite")).toHaveText("O‘z versiyam bilan almashtirish");
    await expect(rows.nth(1).getByTestId("sync-refused-overwrite")).toBeVisible();
    await expect(rows.nth(2).getByTestId("sync-refused-overwrite")).toHaveCount(0);
    await expect(rows.nth(3).getByTestId("sync-refused-overwrite")).toHaveCount(0);

    // Рядом с кнопками — развилка: когда перезаписывать, а когда нет; общий совет сразу за ней.
    const fork = page.getByTestId("sync-refused-advice-overwrite");
    await expect(fork).toContainText("Yozuv faqat shu yerda o‘zgartirilgan bo‘lsa, almashtiring.");
    await expect(fork).toContainText("almashtirmang");
    await expect(page.locator('[data-testid="sync-refused-advice-overwrite"] + p')).toHaveAttribute(
      "data-testid",
      "sync-refused-advice-server",
    );
  });

  test("кнопок перезаписи нет — нет и развилки, общий совет остаётся", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: RECORDS.slice(2), refusedAlerts: 2 }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(2);
    await expect(page.getByTestId("sync-refused-advice-overwrite")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-advice-server")).toBeVisible();
  });

  test("прежнее ядро поля не присылает — кнопки нет", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: REFUSED }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(5);
    await expect(page.getByTestId("sync-refused-overwrite")).toHaveCount(0);
  });

  test("без входа кнопки нет", async ({ page }) => {
    await mockTauriInvoke(
      page,
      handlers([], { signedIn: false, email: null, refusedRecords: RECORDS, refusedAlerts: 4 }),
    );
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(4);
    await expect(page.getByTestId("sync-refused-overwrite")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-advice-overwrite")).toHaveCount(0);
  });

  test("подтверждение называет запись и последствие; фокус на отмене; отмена ничего не шлёт", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { refusedRecords: RECORDS, refusedAlerts: 4 }));
    await page.goto("/settings");
    await page.getByTestId("sync-refused-overwrite").nth(1).click();

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Snippet “deploy”: sinxronlash serverida va barcha qurilmalarda yozuv shu yerdagidek bo‘ladi.");
    // Пропасть может правка с другого устройства; посмотреть её надо до перезаписи.
    await expect(dialog).toContainText("o‘sha o‘zgarish yo‘qoladi, nusxasi qolmaydi");
    await expect(dialog).toContainText("almashtirishdan oldin o‘sha qurilmada ko‘ring");
    await expect(dialog.getByRole("button").first()).toBeFocused();

    await dialog.getByRole("button").first().click();
    await expect(dialog).toHaveCount(0);
    expect(calls).toEqual([]);
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(4);
  });

  test("согласие зовёт свою команду с видом и идентификатором, затем проход; строка уходит", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { refusedRecords: RECORDS, refusedAlerts: 4 }));
    await page.goto("/settings");
    await page.getByTestId("sync-refused-overwrite").nth(1).click();
    await page.getByRole("alertdialog").getByRole("button").last().click();

    // Не команда правок со старой версии: у подмены и отката она своя.
    await expect.poll(() => calls).toEqual(["overwrite-refused:snippets:s-1", "sync"]);
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(3);
    await expect(page.getByTestId("sync-refused-overwrite")).toHaveCount(1);
  });

  test("команда не прошла — причина видна, строка остаётся, прохода нет", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(
      page,
      handlers(calls, { refusedRecords: RECORDS, refusedAlerts: 4 }, [], false, true),
    );
    await page.goto("/settings");
    await page.getByTestId("sync-refused-overwrite").first().click();
    await page.getByRole("alertdialog").getByRole("button").last().click();

    await expect(page.getByTestId("sync-error")).toBeVisible();
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(4);
    expect(calls).toEqual(["overwrite-refused:hosts:h-1"]);
  });

  test("правка со старой версии и подмена рядом: у каждой своя команда и свой текст последствия", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(
      page,
      handlers(calls, {
        oldVersionEdits: [{ ...EDITS[0], canOverwrite: true }],
        refusedRecords: [RECORDS[1]],
        refusedAlerts: 1,
      }),
    );
    await page.goto("/settings");

    await page.getByTestId("sync-old-version-overwrite").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("o‘sha qurilmada Darwaza’ni yangilang");
    await expect(dialog).not.toContainText("almashtirishdan oldin");
    await dialog.getByRole("button").first().click();

    await page.getByTestId("sync-refused-overwrite").click();
    await expect(dialog).toContainText("almashtirishdan oldin");
    await dialog.getByRole("button").last().click();
    await expect.poll(() => calls).toEqual(["overwrite-refused:snippets:s-1", "sync"]);
  });
});

test.describe("отказы синхронизации после выхода из аккаунта", () => {
  const signedOut = (over: Record<string, unknown>) => ({ signedIn: false, email: null, ...over });

  test("список, число неизвестных, «Закрыть» и «Открыть журнал» видны и без входа", async ({ page }) => {
    const calls: string[] = [];
    const alerts = [
      rec("errors.syncRecordTampered", "in", "hosts", "srv-02"),
      rec("errors.syncHostKeyMismatch", "in", "known_hosts", "prod-db"),
    ];
    await mockTauriInvoke(
      page,
      handlers(calls, signedOut({ refusedRecords: alerts, refusedAlerts: 2, unknownKindRecords: 1 })),
    );
    await page.goto("/hosts");
    // Пометка в боковой панели есть — и ведёт туда, где список действительно виден.
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveText("2");
    await page.getByTestId("local-mode-status").click();

    await expect(page.getByTestId("sync-signed-out")).toBeVisible();
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(2);
    await expect(page.getByTestId("sync-failed")).toContainText("yozuvlar: 1 ta.");

    await page.getByTestId("sync-refused-open-log").click();
    await page.getByTestId("sync-refused-dismiss").click();
    await expect.poll(() => calls).toEqual(["open-log", "dismiss-refused"]);

    await emitTauriEvent(
      page,
      "sync://state",
      status(signedOut({ refusedRecords: [], refusedAlerts: 0, unknownKindRecords: 0 })),
    );
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveCount(0);
  });

  test("правки со старой версии без входа видны, но перезаписать нечем — кнопки нет", async ({ page }) => {
    await mockTauriInvoke(
      page,
      handlers([], signedOut({ oldVersionEdits: [{ ...EDITS[0], canOverwrite: true }] })),
    );
    await page.goto("/settings");
    await expect(page.getByTestId("sync-old-version-edit")).toHaveCount(1);
    await expect(page.getByTestId("sync-old-version-overwrite")).toHaveCount(0);
    await expect(page.getByTestId("sync-old-version-dismiss")).toBeVisible();
    // И совета перезаписать нет: текст кончается на «правка придёт сама».
    await expect(page.getByTestId("sync-old-version-edit")).toContainText("o‘zgarish o‘zi keladi.");
    await expect(page.getByTestId("sync-old-version-edit")).not.toContainText("o‘z versiyangiz bilan almashtiring");
  });

  test("без входа и без отказов блоков нет", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], signedOut({})));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-signed-out")).toBeVisible();
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
    await expect(page.getByTestId("sync-old-version-edits")).toHaveCount(0);
  });
});

test.describe("предел прохода и тихая отмена", () => {
  test("проход упёрся в предел: отчёт есть, а последняя ошибка говорит, что остальное уйдёт позже", async ({ page }) => {
    const core: Record<string, unknown> = {};
    await mockTauriInvoke(page, {
      ...handlers([], core),
      sync_now: () => {
        // Ядро отдаёт отчёт о сделанном и запоминает предел последней ошибкой.
        core.lastError = "errors.syncLimitReached";
        return { received: 500, sent: 0, conflicts: 0, failed: [], cursor: 8, heldDeletes: 0, limitHit: true };
      },
    });
    await page.goto("/settings");
    await page.getByTestId("sync-now").click();

    await expect(page.getByTestId("sync-report")).toContainText("500");
    const last = page.getByTestId("sync-last-error");
    await expect(last).toContainText("Sinxronlash bir o‘tish chegarasida to‘xtadi; qolgani keyingisida ketadi.");
    await expect(last).not.toContainText("errors.");
    // Это не сбой: красного сообщения об ошибке нет.
    await expect(page.getByTestId("sync-error")).toHaveCount(0);
  });

  test("предел, запомненный фоновым проходом, виден при открытии настроек", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { lastError: "errors.syncLimitReached" }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-last-error")).toContainText("qolgani keyingisida ketadi");
  });

  test("проход прерван выходом из аккаунта — ничего не показывается", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers(calls, {}),
      sync_now: () => {
        calls.push("sync");
        throw new Error("errors.syncCancelled");
      },
    });
    await page.goto("/settings");
    await page.getByTestId("sync-now").click();
    await expect.poll(() => calls).toEqual(["sync"]);

    // Кнопка снова доступна — проход закончился; ошибки на экране нет.
    await expect(page.getByTestId("sync-now")).toBeEnabled();
    await expect(page.getByTestId("sync-error")).toHaveCount(0);
    await expect(page.getByTestId("sync-last-error")).toHaveCount(0);
  });

  test("отмена не показывается и как последняя ошибка; настоящая ошибка прохода видна", async ({ page }) => {
    const core: Record<string, unknown> = { lastError: "errors.syncCancelled" };
    await mockTauriInvoke(page, {
      ...handlers([], core),
      sync_now: () => {
        core.lastError = "errors.unexpected";
        throw new Error("errors.unexpected");
      },
    });
    await page.goto("/settings");
    await expect(page.getByTestId("sync-signed-in")).toBeVisible();
    await expect(page.getByTestId("sync-last-error")).toHaveCount(0);

    await page.getByTestId("sync-now").click();
    await expect(page.getByTestId("sync-error")).toBeVisible();
    await expect(page.getByTestId("sync-last-error")).toBeVisible();
  });
});

test.describe("«Завести заново» и ключ, удалённый на этом устройстве", () => {
  const UNKNOWN = {
    ...rec("errors.syncRecordUnknownToServer", "out", "hosts", "srv-old", "h-9"),
    remedy: "recreate",
    canOverwrite: false,
  };

  test("кнопка у записи, которую сервер синхронизации не знает: без подтверждения, потом проход", async ({ page }) => {
    const calls: string[] = [];
    const core: Record<string, unknown> = { refusedRecords: [UNKNOWN], refusedAlerts: 0 };
    await mockTauriInvoke(page, {
      ...handlers(calls, core),
      sync_recreate_record: (args: any) => {
        calls.push(`recreate:${args.kind}:${args.syncId}`);
        // Запись получает новый идентификатор и уходит как новая: строка снимается.
        core.refusedRecords = [];
        return "h-new";
      },
    });
    await page.goto("/settings");

    const button = page.getByTestId("sync-refused-recreate");
    await expect(button).toHaveText("Qaytadan yaratish");
    await button.click();

    await expect.poll(() => calls).toEqual(["recreate:hosts:h-9", "sync"]);
    // Окна подтверждения не было: ничего не теряется.
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused")).toHaveCount(0);
  });

  test("без входа кнопки нет: завести заново — это отправка", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { signedIn: false, refusedRecords: [UNKNOWN] }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(1);
    await expect(page.getByTestId("sync-refused-recreate")).toHaveCount(0);
  });

  test("у отката с тем же remedy кнопки нет — остаётся совет", async ({ page }) => {
    const rollback = { ...rec("errors.syncRecordRollback", "in", "hosts", "srv-02"), remedy: "recreate", canOverwrite: false };
    await mockTauriInvoke(page, handlers([], { refusedRecords: [rollback, { ...UNKNOWN, remedy: null }] }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(2);
    await expect(page.getByTestId("sync-refused-recreate")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-record").first()).toContainText("o‘z-o‘zidan tuzalmaydi");
  });

  test("сбой команды: строка остаётся, ошибка видна, прохода нет", async ({ page }) => {
    const calls: string[] = [];
    await mockTauriInvoke(page, {
      ...handlers(calls, { refusedRecords: [UNKNOWN] }),
      sync_recreate_record: () => {
        calls.push("recreate");
        throw new Error("errors.unexpected");
      },
    });
    await page.goto("/settings");
    await page.getByTestId("sync-refused-recreate").click();

    await expect(page.getByTestId("sync-error")).toBeVisible();
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(1);
    expect(calls).toEqual(["recreate"]);
  });

  test("ключ, удалённый здесь, но сохранённый на другом устройстве: своя фраза, пометка, без совета про сервер синхронизации", async ({ page }) => {
    const forgotten = rec("errors.syncHostKeyForgotten", "in", "known_hosts", "db.example.com:22");
    await mockTauriInvoke(page, handlers([], { refusedRecords: [forgotten], refusedAlerts: 1 }));
    await page.goto("/settings");

    const row = page.getByTestId("sync-refused-record");
    await expect(row).toHaveText(
      "“db.example.com:22” serveri uchun boshqa qurilmada siz bu yerda o‘chirgan kalit saqlangan; bu yerga u qabul qilinmadi. Agar kalit xato qabul qilingan bo‘lsa, uni o‘sha qurilmada ham o‘chiring.",
    );
    await expect(row).not.toContainText("errors.");
    await expect(page.getByTestId("sync-refused-advice-server")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-advice-host-key")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-recreate")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-overwrite")).toHaveCount(0);
    // Входит в тревожные: пометка в боковой панели есть.
    await expect(page.getByTestId("sidebar-sync-alerts")).toBeVisible();
  });

  test("тот же ключ без названия сервера — фраза без пустых кавычек", async ({ page }) => {
    const forgotten = rec("errors.syncHostKeyForgotten", "in", "known_hosts", "");
    await mockTauriInvoke(page, handlers([], { refusedRecords: [forgotten], refusedAlerts: 1 }));
    await page.goto("/settings");
    const row = page.getByTestId("sync-refused-record");
    await expect(row).toContainText("Boshqa qurilmada siz bu yerda o‘chirgan server kaliti saqlangan");
    await expect(row).not.toContainText("“”");
  });
});

test.describe("правило, пришедшее раньше своего сервера", () => {
  test("своя фраза: это ожидание, а не отказ — без советов, кнопок и пометки в боковой панели", async ({ page }) => {
    const waiting = rec("errors.syncRecordWaiting", "in", "port_forwards", "db-tunnel");
    await mockTauriInvoke(page, handlers([], { refusedRecords: [waiting], refusedAlerts: 0 }));
    await page.goto("/settings");

    const row = page.getByTestId("sync-waiting-record");
    await expect(row).toHaveText("“db-tunnel” qoidasi o‘zi tegishli serverdan oldin keldi; server kelgach qo‘llanadi.");
    await expect(row).not.toContainText("errors.");
    // Это не отказ: заголовка «не приняла или не отправила» нет, есть свой.
    await expect(page.getByTestId("sync-refused-title")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(0);
    await expect(page.getByTestId("sync-waiting-title")).toHaveText("O‘z serverini kutmoqda: 1");
    await expect(row.getByRole("button")).toHaveCount(0);
    // Закрывать нечего: «Закрыть» ожидающих не убирает, поэтому кнопки нет,
    // а журнал открыть по-прежнему можно.
    await expect(page.getByTestId("sync-refused-dismiss")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-open-log")).toBeVisible();
    await expect(page.getByTestId("sync-waiting-note")).toHaveText(
      "Hech narsa qilish shart emas: server kelgach, bu satrlar o‘zi yo‘qoladi.",
    );
    await expect(page.getByTestId("sync-refused-advice-server")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-advice-overwrite")).toHaveCount(0);
    await expect(page.getByTestId("sidebar-sync-alerts")).toHaveCount(0);
  });

  test("правило без названия — фраза без пустых кавычек", async ({ page }) => {
    const waiting = rec("errors.syncRecordWaiting", "in", "port_forwards", "");
    await mockTauriInvoke(page, handlers([], { refusedRecords: [waiting], refusedAlerts: 0 }));
    await page.goto("/settings");
    const row = page.getByTestId("sync-waiting-record");
    await expect(row).toContainText("Port yo‘naltirish qoidasi o‘zi tegishli serverdan oldin keldi");
    await expect(row).not.toContainText("“”");
  });

  test("вместе с отказами: ожидающие в счёт заголовка не идут и стоят отдельной строкой после них", async ({ page }) => {
    const records = [
      rec("errors.syncRecordWaiting", "in", "port_forwards", "db-tunnel"),
      rec("errors.syncRecordTooLarge", "out", "snippets", "deploy"),
      rec("errors.syncRecordWaiting", "in", "port_forwards", "web-tunnel"),
    ];
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { refusedRecords: records, refusedAlerts: 0 }));
    await page.goto("/settings");

    // В заголовке отказов — одна запись, а не три.
    await expect(page.getByTestId("sync-refused-title")).toContainText("1");
    await expect(page.getByTestId("sync-refused-title")).not.toContainText("3");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(1);
    await expect(page.getByTestId("sync-waiting-title")).toHaveText("O‘z serverini kutmoqda: 2");
    await expect(page.getByTestId("sync-waiting-record")).toHaveCount(2);
    // Совет про большую запись относится к отказу и остаётся.
    await expect(page.getByTestId("sync-refused-advice-large")).toBeVisible();

    // «Закрыть» одно на весь блок; рядом с ожидающими сказано, что их оно не уберёт.
    await expect(page.getByTestId("sync-waiting-note")).toContainText("“Yopish” ularni olib tashlamaydi.");
    await page.getByTestId("sync-refused-dismiss").click();
    await expect.poll(() => calls).toEqual(["dismiss-refused"]);
  });
});

test.describe("строки, которые «Закрыть» не убирает", () => {
  const UNKNOWN = {
    ...rec("errors.syncRecordUnknownToServer", "out", "hosts", "srv-old", "h-9"),
    remedy: "recreate",
    canOverwrite: false,
  };

  test("в блоке только запись, которую сервер синхронизации не знает, — кнопки «Закрыть» нет", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: [UNKNOWN], refusedAlerts: 0 }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-record")).toHaveCount(1);
    await expect(page.getByTestId("sync-refused-dismiss")).toHaveCount(0);
    // Что с ней делать, уже сказано в самой строке; журнал и действие на месте.
    await expect(page.getByTestId("sync-refused-stay-note")).toHaveCount(0);
    await expect(page.getByTestId("sync-refused-open-log")).toBeVisible();
    await expect(page.getByTestId("sync-refused-recreate")).toBeVisible();
  });

  test("вместе с обычным отказом кнопка есть, и сказано, что такую запись она не уберёт", async ({ page }) => {
    const large = rec("errors.syncRecordTooLarge", "out", "snippets", "deploy");
    const calls: string[] = [];
    await mockTauriInvoke(page, handlers(calls, { refusedRecords: [UNKNOWN, large], refusedAlerts: 0 }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-stay-note")).toContainText("“Yopish” sinxronlash serveri bilmaydigan yozuvlarni olib tashlamaydi");
    await page.getByTestId("sync-refused-dismiss").click();
    await expect.poll(() => calls).toEqual(["dismiss-refused"]);
  });

  test("решает поле ядра, а не код: тот же код с dismissible: true закрывается", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: [{ ...UNKNOWN, dismissible: true }], refusedAlerts: 0 }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-dismiss")).toBeVisible();
    await expect(page.getByTestId("sync-refused-stay-note")).toHaveCount(0);
  });

  test("незнакомые записи можно закрыть, даже если строки в списке не закрываются", async ({ page }) => {
    await mockTauriInvoke(page, handlers([], { refusedRecords: [UNKNOWN], refusedAlerts: 0, unknownKindRecords: 2 }));
    await page.goto("/settings");
    await expect(page.getByTestId("sync-refused-dismiss")).toBeVisible();
  });
});
