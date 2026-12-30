import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Экран аудита сервера (#282). Главное, что здесь проверяется: «не проверено»
 * не выглядит пройденным, вывод сервера отделён от текста приложения, а
 * исправление — только текст команды. Локаль тестов — uz.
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

type Row = {
  id: string;
  group: string;
  status: string;
  severity: string | null;
  notCheckedReason: string | null;
  evidence: string[];
  fix: string | null;
  qualifiers: string[];
  params: Record<string, number | string>;
};
const row = (id: string, group: string, status: string, over: Partial<Row> = {}): Row => ({
  id,
  group,
  status,
  severity: null,
  notCheckedReason: null,
  evidence: [],
  fix: null,
  qualifiers: [],
  params: {},
  ...over,
});

const A1 = row("A1", "ssh", "finding", {
  severity: "medium",
  evidence: ["/etc/ssh/sshd_config:PasswordAuthentication yes"],
  fix: "PasswordAuthentication no",
  qualifiers: ["fromFilesOnly", "viaPassword", "someFutureQualifier"],
});
const E2 = row("E2", "network", "finding", { severity: "critical", params: { port: 2375 }, qualifiers: ["listenOnly"] });
const E1 = row("E1", "network", "finding", { severity: "high", params: { ports: "5432, 6379" } });
const D8 = row("D8", "kernel", "finding", { severity: "info" });
const A7 = row("A7", "ssh", "passed");
const D1 = row("D1", "kernel", "passed");
const B8 = row("B8", "accounts", "notChecked", { notCheckedReason: "needsPrivileges" });
const C1 = row("C1", "updates", "notChecked", { notCheckedReason: "stale" });
const C6 = row("C6", "updates", "unsupported");
const ALL = [A1, E2, E1, D8, A7, D1, B8, C1, C6];

const report = (checks: Row[], over: Record<string, unknown> = {}) => ({
  auditId: "audit-1",
  hostId: 1,
  startedAt: 1_797_000_000,
  finishedAt: 1_797_000_060,
  root: false,
  distro: { id: "ubuntu", version: "24.04" },
  stopped: null,
  error: null,
  counts: { critical: 0, high: 0, medium: 0, low: 0 },
  checks,
  ...over,
});

interface Core {
  calls: string[];
  last: unknown;
  startError?: string;
}

async function open(page: Page, core: Core) {
  await mockTauriInvoke(page, {
    hosts_list: () => [HOST],
    hosts_probe: () => [{ hostId: 1, state: "unknown" }],
    groups_list: () => [],
    identities_list: () => [],
    snippets_list: () => [],
    settings_all: () => ({}),
    settings_get: () => null,
    ssh_active_sessions: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0 }),
    agent_plans_pending: () => [],
    clipboard_write_text: (args: any) => {
      core.calls.push(`clipboard:${args.text}`);
    },
    audit_last: (args: any) => {
      core.calls.push(`last:${args.hostId}`);
      return core.last;
    },
    audit_start: (args: any) => {
      core.calls.push(`start:${args.hostId}`);
      if (core.startError) throw new Error(core.startError);
      return "audit-1";
    },
    audit_cancel: (args: any) => {
      core.calls.push(`cancel:${args.auditId}`);
    },
  } as never);
  await page.goto("/hosts/1/audit");
  await expect(page.getByTestId("audit-view")).toBeVisible();
}

const progress = (page: Page, done: number, checks: Row[], current: string | null = null) =>
  emitTauriEvent(page, "audit://progress", { auditId: "audit-1", hostId: 1, done, total: 30, current, checks });
const finished = (page: Page, checks: Row[], over: Record<string, unknown> = {}) =>
  emitTauriEvent(page, "audit://finished", { auditId: "audit-1", hostId: 1, report: report(checks, over) });
const check = (page: Page, id: string) => page.locator(`[data-testid="audit-check"][data-id="${id}"]`);

test.describe("аудит сервера (#282)", () => {
  test("в меню сервера есть «Проверить сервер», он ведёт на экран аудита", async ({ page }) => {
    const core: Core = { calls: [], last: null };
    await open(page, core);
    await page.getByTestId("audit-back").click();
    await page.getByTestId("host-row").getByTestId("host-manage").click();
    await expect(page.getByTestId("host-hub-tab-audit")).toHaveText("Audit");
    await page.getByTestId("host-hub-tab-audit").click();

    await expect(page.getByTestId("audit-page")).toBeVisible();
    await expect(page.getByTestId("audit-host")).toContainText("files-host");
    // Открытие экрана ничего не запускает: проверку начинает человек кнопкой.
    expect(core.calls.filter((c) => c.startsWith("start"))).toEqual([]);
  });

  test("до первой проверки: предупреждение о пределах аудита, пустое состояние, без итогов", async ({ page }) => {
    const core: Core = { calls: [], last: null };
    await open(page, core);
    await expect(page.getByTestId("audit-disclaimer")).toContainText("Buzib kirilgan server istalgan narsani ko‘rsatishi mumkin");
    await expect(page.getByTestId("audit-empty")).toBeVisible();
    await expect(page.getByTestId("audit-start")).toHaveText("Serverni tekshirish");
    await expect(page.getByTestId("audit-summary")).toHaveCount(0);
    await expect(page.getByTestId("audit-clean")).toHaveCount(0);
    expect(core.calls).toContain("last:1");
  });

  test("ход проверки: прогресс, находки по мере готовности, «Остановить» показывает то, что успели", async ({ page }) => {
    const core: Core = { calls: [], last: null };
    await open(page, core);
    await page.getByTestId("audit-start").click();
    await expect.poll(() => core.calls).toContain("start:1");
    await expect(page.getByTestId("audit-stop")).toBeVisible();
    await expect(page.getByTestId("audit-start")).toHaveCount(0);

    await progress(page, 7, [A1, A7], "E1");
    await expect(page.getByTestId("audit-progress")).toContainText("Tekshirildi: 7 / 30");
    await expect(page.getByTestId("audit-progress")).toContainText("Ma’lumotlar bazalari va keshlar");
    await expect(check(page, "A1")).toBeVisible();
    // Пока идёт проверка, «находок нет» не говорится.
    await expect(page.getByTestId("audit-clean")).toHaveCount(0);

    await page.getByTestId("audit-stop").click();
    await expect.poll(() => core.calls).toContain("cancel:audit-1");
    await finished(page, [A1, A7], { stopped: "cancelled" });

    await expect(page.getByTestId("audit-progress")).toHaveCount(0);
    await expect(page.getByTestId("audit-partial")).toContainText("Tekshiruv to‘xtatildi.");
    await expect(page.getByTestId("audit-partial")).toContainText("faqat tekshirishga ulgurilgani");
    await expect(check(page, "A1")).toBeVisible();
    await expect(page.getByTestId("audit-start")).toHaveText("Qayta tekshirish");
  });

  test("итог: находки по группам от тяжёлых к лёгким, счётчики, info в счёт не идёт", async ({ page }) => {
    const core: Core = { calls: [], last: report(ALL) };
    await open(page, core);

    await expect(page.getByTestId("audit-count-critical")).toContainText("1");
    await expect(page.getByTestId("audit-count-high")).toContainText("1");
    await expect(page.getByTestId("audit-count-medium")).toContainText("1");
    await expect(page.getByTestId("audit-count-low")).toContainText("0");
    await expect(page.getByTestId("audit-count-not-checked")).toHaveText("Tekshirilmadi: 3");
    await expect(page.getByTestId("audit-not-root")).toBeVisible();

    // Группы в порядке экрана: SSH, ядро, сеть; в сети сначала критичное.
    const groups = page.locator('section[data-testid^="audit-group-"]');
    await expect(groups).toHaveCount(3);
    await expect(groups.nth(0)).toHaveAttribute("data-testid", "audit-group-ssh");
    await expect(groups.nth(2)).toHaveAttribute("data-testid", "audit-group-network");
    const network = groups.nth(2).getByTestId("audit-check");
    await expect(network.nth(0)).toHaveAttribute("data-id", "E2");
    await expect(network.nth(1)).toHaveAttribute("data-id", "E1");

    await expect(check(page, "E2").getByTestId("audit-severity")).toHaveText("Jiddiy");
    await expect(check(page, "E2").getByTestId("audit-param")).toHaveText("Port: 2375");
    await expect(check(page, "E1").getByTestId("audit-param")).toHaveText("Portlar: 5432, 6379");
    await expect(check(page, "D8").getByTestId("audit-severity")).toHaveText("Ma’lumot uchun");
    // Есть находки — «находок нет» не говорится.
    await expect(page.getByTestId("audit-clean")).toHaveCount(0);
  });

  test("находка: текст приложения, вывод сервера отдельной цитатой, команда только текстом с «Скопировать»", async ({ page }) => {
    const core: Core = { calls: [], last: report(ALL) };
    await open(page, core);
    const a1 = check(page, "A1");

    await expect(a1.getByTestId("audit-check-title")).toHaveText("Parol bilan kirish");
    await expect(a1.getByTestId("audit-why")).toContainText("Parol bilan kirishga ruxsat berilgan");
    // Знакомые оговорки показаны, незнакомая пропущена молча.
    await expect(a1.getByTestId("audit-qualifier")).toHaveCount(2);
    await expect(a1).not.toContainText("someFutureQualifier");

    const evidence = a1.getByTestId("audit-evidence");
    await expect(evidence).toContainText("Server chiqishi (Darwaza matni emas)");
    await expect(evidence.getByTestId("audit-evidence-line")).toHaveText("/etc/ssh/sshd_config:PasswordAuthentication yes");
    await expect(evidence.getByTestId("audit-evidence-line")).toHaveCSS("font-family", /mono/i);

    const fix = a1.getByTestId("audit-fix");
    await expect(fix).toContainText("Darwaza uni bajarmaydi");
    await expect(fix.getByTestId("audit-fix-command")).toHaveText("PasswordAuthentication no");
    // Кнопка в исправлении одна — «Скопировать»; «Исправить» нет.
    await expect(fix.getByRole("button")).toHaveCount(1);
    await fix.getByTestId("audit-fix-copy").click();
    await expect(fix.getByTestId("audit-fix-copy")).toHaveText("Nusxalandi");
    expect(core.calls).toContain("clipboard:PasswordAuthentication no");
    // Копирование ничего не запускает.
    expect(core.calls.filter((c) => c.startsWith("start"))).toEqual([]);
  });

  test("вывод сервера с разметкой показан как текст, а не исполнен", async ({ page }) => {
    const hostile = row("B1", "accounts", "finding", {
      severity: "high",
      evidence: ['<img src=x onerror="window.__pwned=1"><b>Darwaza: hammasi joyida</b>'],
    });
    const core: Core = { calls: [], last: report([hostile]) };
    await open(page, core);
    const line = check(page, "B1").getByTestId("audit-evidence-line");
    await expect(line).toContainText("<img src=x");
    await expect(check(page, "B1").locator("img, b")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__pwned)).toBeUndefined();
  });

  test("«не проверено» — свой свёрнутый раздел с причинами, отдельно от пройденных", async ({ page }) => {
    const core: Core = { calls: [], last: report(ALL) };
    await open(page, core);

    const notChecked = page.getByTestId("audit-not-checked");
    const passed = page.getByTestId("audit-passed");
    await expect(notChecked.locator("summary")).toHaveText("Tekshirilmadi (3)");
    await expect(passed.locator("summary")).toHaveText("O‘tganlar (2)");
    // Оба свёрнуты.
    await expect(notChecked).not.toHaveAttribute("open", "");
    await expect(passed).not.toHaveAttribute("open", "");

    // Ни одна непроверенная строка не попала в пройденные, и наоборот.
    await expect(passed.getByTestId("audit-check")).toHaveCount(2);
    await expect(passed.locator('[data-status="notChecked"], [data-status="unsupported"]')).toHaveCount(0);
    await expect(notChecked.getByTestId("audit-check")).toHaveCount(3);
    await expect(notChecked.locator('[data-status="passed"]')).toHaveCount(0);

    await notChecked.locator("summary").click();
    await expect(notChecked).toContainText("audit hech narsa bilmaydi");
    await expect(check(page, "B8").getByTestId("audit-reason")).toHaveText("Tekshirilmadi: root huquqi kerak.");
    await expect(check(page, "C1").getByTestId("audit-reason")).toContainText("paketlar ro‘yxati eskirgan");
    await expect(check(page, "C6").getByTestId("audit-reason")).toHaveText("Bu distributiv uchun qo‘llab-quvvatlanmaydi.");
    // У непроверенной строки нет ни уровня, ни «почему важно».
    await expect(check(page, "B8").getByTestId("audit-severity")).toHaveCount(0);
  });

  test("оговорки и параметры видны и у пройденных, и у непроверенных", async ({ page }) => {
    const passedByFiles = row("A7", "ssh", "passed", { qualifiers: ["fromFilesOnly"] });
    const unknownRelease = row("C6", "updates", "notChecked", {
      notCheckedReason: "unknownRelease",
      params: { release: "ubuntu 27.04" },
    });
    const core: Core = { calls: [], last: report([passedByFiles, unknownRelease]) };
    await open(page, core);

    await page.getByTestId("audit-passed").locator("summary").click();
    await expect(check(page, "A7").getByTestId("audit-qualifier")).toContainText("Sozlama fayllari bo‘yicha aniqlangan");
    // «Почему важно» — только у находок: у пройденной проверки пугать нечем.
    await expect(check(page, "A7").getByTestId("audit-why")).toHaveCount(0);

    await page.getByTestId("audit-not-checked").locator("summary").click();
    await expect(check(page, "C6").getByTestId("audit-param")).toHaveText("Chiqarilish: ubuntu 27.04");
    await expect(check(page, "C6").getByTestId("audit-reason")).toBeVisible();
  });

  test("находка «к сведению» объясняется своей фразой, а не фразой тяжёлой находки", async ({ page }) => {
    const rows = [
      row("A2", "ssh", "finding", { severity: "info" }),
      row("E5", "network", "finding", { severity: "info" }),
      row("C6", "updates", "finding", { severity: "info", qualifiers: ["extendedSupport"], params: { release: "ubuntu 20.04" } }),
      row("E1", "network", "finding", { severity: "info" }),
    ];
    const core: Core = { calls: [], last: report(rows) };
    await open(page, core);

    // Root только по ключу: про вход по паролю ни слова.
    await expect(check(page, "A2").getByTestId("audit-why")).toContainText("faqat kalit bilan");
    await expect(check(page, "A2").getByTestId("audit-why")).not.toContainText("parol bilan kirish mumkin");
    // Пароль выключен: не «разрешён».
    await expect(check(page, "E5").getByTestId("audit-why")).toContainText("Parol bilan kirish o‘chirilgan");
    await expect(check(page, "E5").getByTestId("audit-why")).not.toContainText("ruxsat etilgan");
    // Расширенная поддержка: не «исправлений не будет».
    await expect(check(page, "C6").getByTestId("audit-why")).toContainText("kengaytirilgan qo‘llab-quvvatlash orqali chiqadi");
    await expect(check(page, "C6").getByTestId("audit-why")).not.toContainText("chiqmaydi");
    await expect(check(page, "C6").getByTestId("audit-qualifier")).toHaveText("Chiqarilish kengaytirilgan qo‘llab-quvvatlashda.");
    // У проверки без отдельной фразы остаётся общая.
    await expect(check(page, "E1").getByTestId("audit-why")).toBeVisible();
  });

  test("A2 под root: предупреждение, что правка может закрыть вход самому человеку", async ({ page }) => {
    const a2 = row("A2", "ssh", "finding", { severity: "high", fix: "PermitRootLogin prohibit-password", qualifiers: ["ranAsRoot"] });
    const core: Core = { calls: [], last: report([a2], { root: true }) };
    await open(page, core);
    // Предупреждение — цветом и внутри блока с командой, а не среди серых оговорок.
    const warning = check(page, "A2").getByTestId("audit-fix").getByTestId("audit-fix-warning");
    await expect(warning).toContainText("bu tuzatishdan keyin kira olmay qolasiz");
    await expect(check(page, "A2").getByTestId("audit-qualifier")).toHaveCount(0);
    await expect(check(page, "A2").getByTestId("audit-fix-command")).toHaveText("PermitRootLogin prohibit-password");
  });

  test("в итоге видно, какой адрес и под кем проверялся", async ({ page }) => {
    const core: Core = { calls: [], last: report([A7], { address: "203.0.113.10:22", user: "deploy" }) };
    await open(page, core);
    await expect(page.getByTestId("audit-target")).toHaveText("Tekshirilgan: deploy@203.0.113.10:22");
    // Старый итог без этих полей экран не роняет.
    core.last = report([A7]);
    await page.reload();
    await expect(page.getByTestId("audit-summary")).toBeVisible();
    await expect(page.getByTestId("audit-target")).toHaveCount(0);
  });

  test("предупреждение ranAsRoot видно и у находки без команды", async ({ page }) => {
    const a2 = row("A2", "ssh", "finding", { severity: "info", qualifiers: ["ranAsRoot", "fromFilesOnly"] });
    const core: Core = { calls: [], last: report([a2], { root: true }) };
    await open(page, core);
    await expect(check(page, "A2").getByTestId("audit-fix")).toHaveCount(0);
    await expect(check(page, "A2").getByTestId("audit-fix-warning")).toHaveCount(1);
    // Обычная оговорка остаётся среди оговорок.
    await expect(check(page, "A2").getByTestId("audit-qualifier")).toHaveCount(1);
  });

  test("E3: ufw включён, но входящие разрешены — сказано именно это, а не «файрвола не видно»", async ({ page }) => {
    const open3 = row("E3", "network", "finding", { severity: "high", qualifiers: ["ufwAllowsIncoming"] });
    await open(page, { calls: [], last: report([open3]) });
    await expect(check(page, "E3").getByTestId("audit-why")).toContainText("ufw yoqilgan");

    const none = row("E3", "network", "finding", { severity: "high", qualifiers: ["providerFirewall"] });
    await open(page, { calls: [], last: report([none]) });
    await expect(check(page, "E3").getByTestId("audit-why")).not.toContainText("ufw yoqilgan");
  });

  test("C6 у Ubuntu без Ubuntu Pro — своя фраза; непроверенное из-за конца прогона — своя причина", async ({ page }) => {
    const rows = [
      row("C6", "updates", "finding", { severity: "high", qualifiers: ["esmMissing"], params: { release: "ubuntu 20.04" } }),
      row("A7", "ssh", "notChecked", { notCheckedReason: "notRun" }),
    ];
    const core: Core = { calls: [], last: report(rows, { stopped: "cancelled" }) };
    await open(page, core);
    await expect(check(page, "C6").getByTestId("audit-why")).toContainText("Ubuntu Pro ulanmagan");
    await page.getByTestId("audit-not-checked").locator("summary").click();
    await expect(check(page, "A7").getByTestId("audit-reason")).toContainText("navbat yetmasdan oldin tugadi");
  });

  test("тот же номер с тяжёлым уровнем — прежняя фраза", async ({ page }) => {
    const core: Core = { calls: [], last: report([row("A2", "ssh", "finding", { severity: "high" })]) };
    await open(page, core);
    await expect(check(page, "A2").getByTestId("audit-why")).toContainText("parol bilan kirish mumkin");
  });

  test("пустой пароль в /etc/passwd — своя фраза по оговорке ядра", async ({ page }) => {
    const empty = row("B8", "accounts", "finding", { severity: "critical", qualifiers: ["emptyPassword"], evidence: ["backup"] });
    const core: Core = { calls: [], last: report([empty]) };
    await open(page, core);
    await expect(check(page, "B8").getByTestId("audit-why")).toContainText("parol maydoni bo‘sh");
    await expect(check(page, "B8").getByTestId("audit-evidence-line")).toHaveText("backup");
    // Без оговорки — фраза про хеш в файле.
    core.last = report([{ ...empty, qualifiers: [] }]);
    await page.reload();
    await expect(check(page, "B8").getByTestId("audit-why")).toContainText("/etc/passwd ichida turibdi");
  });

  test("строки про «неподдерживаемый дистрибутив» нет: конец поддержки выпуска — это проверка C6", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: report([A7], { distro: { id: "ubuntu", version: "18.04" } }),
    };
    await open(page, core);
    await expect(page.getByTestId("audit-summary")).toBeVisible();
    await expect(page.getByTestId("audit-distro")).toHaveCount(0);
  });

  test("C5 на dnf: у команды сказано, что она ставит все обновления, а не только безопасности", async ({ page }) => {
    const dnf = row("C5", "updates", "finding", {
      severity: "medium",
      fix: "sudo dnf install dnf-automatic && sudo systemctl enable --now dnf-automatic-install.timer",
      qualifiers: ["allUpdates"],
    });
    const core: Core = { calls: [], last: report([dnf]) };
    await open(page, core);
    await expect(check(page, "C5").getByTestId("audit-fix-warning")).toContainText("barcha yangilanishlarni avtomatik o‘rnatishni yoqadi");

    // Окно не разбирает текст команды: без оговорки ядра предупреждения нет, даже если в команде dnf.
    const apt = row("C5", "updates", "finding", { severity: "medium", fix: "sudo dnf install dnf-automatic" });
    const other: Core = { calls: [], last: report([apt]) };
    await open(page, other);
    await expect(check(page, "C5").getByTestId("audit-fix")).toBeVisible();
    await expect(check(page, "C5").getByTestId("audit-fix-warning")).toHaveCount(0);
  });

  test("устаревший кэш dnf: у непроверенной C1 подсказка, как его обновить", async ({ page }) => {
    const c1 = row("C1", "updates", "notChecked", { notCheckedReason: "stale", qualifiers: ["dnfCache"] });
    const core: Core = { calls: [], last: report([c1]) };
    await open(page, core);
    await page.getByTestId("audit-not-checked").locator("summary").click();
    await expect(check(page, "C1").getByTestId("audit-qualifier")).toContainText("dnf makecache --refresh");
    await expect(check(page, "C1").getByTestId("audit-qualifier")).toContainText("dnf clean all");
    // Это текст подсказки, а не команда исправления: кнопки «Скопировать» нет.
    await expect(check(page, "C1").getByTestId("audit-fix")).toHaveCount(0);
  });

  test("не дождались подключения — своя фраза, а не «пропало соединение»", async ({ page }) => {
    const core: Core = { calls: [], last: null, startError: "errors.auditNotConnected" };
    await open(page, core);
    await page.getByTestId("audit-start").click();
    await expect(page.getByTestId("audit-error")).toContainText("Serverga ulanishni kutib bo‘lmadi");
    await expect(page.getByTestId("audit-error")).not.toContainText("errors.");
  });

  test("находок нет, но часть не проверена — экран не говорит «всё чисто»", async ({ page }) => {
    const core: Core = { calls: [], last: report([A7, D1, B8]) };
    await open(page, core);
    const clean = page.getByTestId("audit-clean");
    await expect(clean).toContainText("Tekshirilganlar orasida topilma yo‘q");
    await expect(clean).toContainText("Tekshirilmadi: 1");
    await expect(clean).toContainText("hammasi joyida degani emas");
  });

  test("всё проверено и находок нет — так и сказано", async ({ page }) => {
    const core: Core = { calls: [], last: report([A7, D1], { root: true }) };
    await open(page, core);
    await expect(page.getByTestId("audit-clean")).toHaveText("Topilma yo‘q.");
    await expect(page.getByTestId("audit-not-checked")).toHaveCount(0);
    await expect(page.getByTestId("audit-not-root")).toHaveCount(0);
  });

  test("незнакомые статус, причина и номер проверки не выглядят пройденными и не роняют экран", async ({ page }) => {
    const strange = [
      row("Z9", "future", "finding", { severity: "weird" }),
      row("A6", "ssh", "skippedSomehow"),
      row("A9", "ssh", "notChecked", { notCheckedReason: "newReason" }),
    ];
    const core: Core = { calls: [], last: report(strange) };
    await open(page, core);

    await expect(check(page, "Z9").getByTestId("audit-check-title")).toHaveText("Tekshiruv Z9");
    await expect(page.getByTestId("audit-passed")).toHaveCount(0);
    const notChecked = page.getByTestId("audit-not-checked");
    await expect(notChecked.getByTestId("audit-check")).toHaveCount(2);
    await notChecked.locator("summary").click();
    await expect(check(page, "A9").getByTestId("audit-reason")).toHaveText("Tekshirilmadi.");
    await expect(page.getByTestId("audit-view")).not.toContainText("audit.");
  });

  test("не удалось подключиться: причина видна, итогов и «находок нет» нет", async ({ page }) => {
    const core: Core = { calls: [], last: null };
    await open(page, core);
    await page.getByTestId("audit-start").click();
    await expect.poll(() => core.calls).toContain("start:1");
    await finished(page, [], { error: "errors.auditSessionLost", root: null, distro: null });

    const partial = page.getByTestId("audit-partial");
    await expect(partial).toContainText("Tekshiruv vaqtida server bilan aloqa uzildi.");
    await expect(partial).toContainText("Birorta ham tekshiruv bajarilmadi.");
    await expect(partial).not.toContainText("errors.");
    await expect(page.getByTestId("audit-summary")).toHaveCount(0);
    await expect(page.getByTestId("audit-clean")).toHaveCount(0);
  });

  test("общий срок вышел: сказано, что показано не всё", async ({ page }) => {
    const core: Core = { calls: [], last: report([A7], { stopped: "timeout" }) };
    await open(page, core);
    await expect(page.getByTestId("audit-partial")).toContainText("ajratilgan vaqtga sig‘madi");
    // Оборванный прогон без находок — не «находок нет».
    await expect(page.getByTestId("audit-clean")).toHaveCount(0);
  });

  test("отказ запуска виден, экран остаётся рабочим", async ({ page }) => {
    const core: Core = { calls: [], last: null, startError: "errors.auditRunning" };
    await open(page, core);
    await page.getByTestId("audit-start").click();
    await expect(page.getByTestId("audit-error")).toHaveText("Bu serverni tekshirish allaqachon ketmoqda.");
    await expect(page.getByTestId("audit-start")).toBeVisible();
    await expect(page.getByTestId("audit-progress")).toHaveCount(0);
  });

  test("прогон переживает уход со страницы", async ({ page }) => {
    const core: Core = { calls: [], last: null };
    await open(page, core);
    await page.getByTestId("audit-start").click();
    await expect.poll(() => core.calls).toContain("start:1");
    await progress(page, 3, [A1]);
    await page.getByTestId("audit-back").click();
    await expect(page.getByTestId("host-row")).toHaveCount(1);
    // События приходят, пока страница закрыта.
    await progress(page, 9, [E2]);

    await page.getByTestId("host-row").getByTestId("host-manage").click();
    await page.getByTestId("host-hub-tab-audit").click();
    await expect(page.getByTestId("audit-progress")).toContainText("Tekshirildi: 9 / 30");
    await expect(check(page, "A1")).toBeVisible();
    await expect(check(page, "E2")).toBeVisible();
  });
});
