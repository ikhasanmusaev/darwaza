import { test, expect, type Locator, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Раздел «Защита» у сервера (#321, У1). Главное: «держится» — только когда
 * пройдены все проверки протокола; без свежего аудита состояния нет вовсе;
 * подготовка показывает только то, что пришло от ядра. Локаль тестов — uz.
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

const row = (id: string, status: string, over: Record<string, unknown> = {}) => ({
  id,
  group: id.startsWith("A") ? "ssh" : "kernel",
  status,
  severity: null,
  notCheckedReason: null,
  evidence: [],
  fix: null,
  qualifiers: [],
  params: {},
  ...over,
});

const SSH_IDS = ["A1", "A2", "A3", "A6", "A7", "A9"];
const KERNEL_IDS = ["D1", "D2", "D4", "D6", "D7"];
const passed = (ids: string[]) => ids.map((id) => row(id, "passed"));

const nowSeconds = () => Math.floor(Date.now() / 1000);
const report = (checks: unknown[], finishedAt = nowSeconds() - 60) => ({
  auditId: "audit-1",
  hostId: 1,
  address: "203.0.113.10:22",
  user: "deploy",
  startedAt: finishedAt - 60,
  finishedAt,
  root: false,
  distro: { id: "ubuntu", version: "24.04" },
  stopped: null,
  error: null,
  counts: { critical: 0, high: 0, medium: 0, low: 0 },
  checks,
});

const measure = (id: string, state: string, over: Record<string, unknown> = {}) => ({
  id,
  findings: [],
  titleKey: `protect.measure.${id}`,
  consequenceKey: null,
  state,
  blockedBy: null,
  selected: state === "proposed",
  optional: false,
  lines: [],
  choices: [],
  overriddenBy: null,
  ...over,
});

const prepared = (protocolId: string, measures: unknown[], over: Record<string, unknown> = {}) => ({
  preparedId: "prep-1",
  protocolId,
  hostId: 1,
  address: "203.0.113.10:22",
  user: "deploy",
  hostKeyFingerprint: "SHA256:abc",
  preparedAt: Date.now(),
  expiresAt: Date.now() + 300_000,
  loginMethod: "key",
  needsSudoPassword: false,
  deadHandSeconds: protocolId === "ssh" ? 300 : null,
  serverReturnSeconds: protocolId === "ssh" ? 300 : null,
  runLimitSeconds: 240,
  measures,
  files: [],
  commands: [],
  checks: [],
  rollback: [],
  warnings: [],
  textHash: "hash",
  blockedBy: [],
  leftover: null,
  ports: null,
  existingRules: null,
  dockerPresent: null,
  closesOutside: null,
  unparsedRules: null,
  noClientAddress: false,
  ownFileExists: false,
  ...over,
});

const cm = (id: string, findings: string[], over: Record<string, unknown> = {}) => ({
  id,
  findings,
  titleKey: `protect.measure.${id}`,
  consequenceKey: null,
  optional: false,
  choices: [],
  ...over,
});
/** Каталог, как его отдаёт ядро; порядок нарочно обратный — окно сортирует по `order`. */
const CATALOG = [
  {
    id: "kernel",
    number: "П4",
    titleKey: "protect.protocol.kernel",
    canLockOut: false,
    order: 2,
    measures: KERNEL_IDS.map((id) => cm(`kernel.${id.toLowerCase()}`, [id])),
  },
  {
    id: "ssh",
    number: "П1",
    titleKey: "protect.protocol.ssh",
    canLockOut: true,
    order: 1,
    measures: [
      cm("ssh.a1-password", ["A1"], { consequenceKey: "protect.consequence.ssh.passwordOff" }),
      cm("ssh.a1-kbdinteractive", ["A1"]),
      cm("ssh.a2", ["A2"], { choices: [{ key: "PermitRootLogin", options: ["prohibit-password", "no"] }] }),
      cm("ssh.a3", ["A3"]),
      cm("ssh.a9", ["A9"]),
      cm("ssh.a6", ["A6"], { optional: true }),
      cm("ssh.a7", ["A7"], { optional: true }),
    ],
  },
];

interface Core {
  calls: string[];
  last: unknown;
  prepare?: (protocolId: string, sudoPassword: string | null) => unknown;
  cleanup?: (sudoPassword: string | null) => void;
  preview?: (measureIds: string[], choices: Record<string, string>, openPorts: string[]) => unknown;
  catalogFails?: boolean;
  /** Каталог вместо обычного (например, с протоколом файрвола). */
  catalog?: unknown[];
  runs?: any;
  runFails?: string;
  removal?: (protocolId: string) => unknown;
  state?: unknown[];
  history?: unknown[];
}

async function mock(page: Page, core: Core) {
  core.runs = [];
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
    audit_last: () => core.last,
    protect_catalog: () => {
      if (core.catalogFails) throw new Error("errors.unexpected");
      return core.catalog ?? CATALOG;
    },
    protect_preview: (args: any) => {
      core.calls.push(`preview:${args.preparedId}:${[...args.measureIds].sort().join(",")}:${JSON.stringify(args.choices)}`);
      if (!core.preview) throw new Error("errors.unexpected");
      return core.preview(args.measureIds, args.choices, args.openPorts ?? []);
    },
    protect_prepare: (args: any) => {
      core.calls.push(`prepare:${args.hostId}:${args.protocolId}`);
      if (!core.prepare) throw new Error("errors.unexpected");
      return core.prepare(args.protocolId, args.sudoPassword ?? null);
    },
    protect_cleanup: (args: any) => {
      core.calls.push(`cleanup:${args.hostId}:${args.sudoPassword === null ? "-" : "pw"}`);
      core.cleanup?.(args.sudoPassword ?? null);
    },
    protect_run: (args: any) => {
      core.runs.push(args.request);
      core.calls.push("run");
      if (core.runFails) throw new Error(core.runFails);
      return "run-1";
    },
    protect_cancel: (args: any) => {
      core.calls.push(`cancel:${args.runId}`);
    },
    protect_prepare_removal: (args: any) => {
      core.calls.push(`removal:${args.hostId}:${args.protocolId}`);
      if (!core.removal) throw new Error("errors.unexpected");
      return core.removal(args.protocolId);
    },
    protect_state: () => core.state ?? [],
    protect_history: () => core.history ?? [],
  } as never);
}

async function open(page: Page, core: Core) {
  await mock(page, core);
  await page.goto("/hosts/1/protect");
  await expect(page.getByTestId("protect-page")).toBeVisible();
}

const protocol = (page: Page, id: string) => page.locator(`[data-testid="protect-protocol"][data-id="${id}"]`);
/** Команды, файлы и хеш свёрнуты: их проверяем, раскрыв, как это сделал бы человек. */
const showDetails = (box: Locator) => box.getByTestId("protect-details-toggle").click();
const summaryLine = (box: Locator, id: string) => box.locator(`[data-testid="protect-plan-line"][data-id="${id}"]`);
const planNotice = (box: Locator, id: string) => box.locator(`[data-testid="protect-plan-notice"][data-id="${id}"]`);
const runLine = (dialog: Locator, id: string) => dialog.locator(`[data-testid="protect-run-line"][data-id="${id}"]`);

test.describe("«Защита» у сервера", () => {
  test("ключ сеанса неизвестен: строки «Ключ сервера» нет", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: report([...passed(KERNEL_IDS), row("A1", "failed", { severity: "high" })]),
      prepare: (id) => prepared(id, [measure("ssh.a1-password", "proposed")], { hostKeyFingerprint: "" }),
    };
    await open(page, core);
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    await showDetails(protocol(page, "ssh"));
    await expect(protocol(page, "ssh").getByTestId("protect-prepared-hash")).toBeVisible();
    await expect(protocol(page, "ssh").getByTestId("protect-prepared-fingerprint")).toHaveCount(0);
  });

  test("аудита не было: состояний нет, подготовка недоступна, есть путь к проверке", async ({ page }) => {
    const core: Core = { calls: [], last: null };
    await open(page, core);
    await expect(page.getByTestId("protect-audit-needed")).toHaveAttribute("data-reason", "none");
    await expect(page.getByTestId("protect-protocol")).toHaveCount(2);
    // Порядок — по `order` каталога, а не как пришло.
    await expect(page.getByTestId("protect-protocol").first()).toHaveAttribute("data-id", "ssh");
    await expect(page.getByTestId("protect-protocol-state")).toHaveCount(0);
    await expect(page.getByTestId("protect-measure-state")).toHaveCount(0);
    for (const button of await page.getByTestId("protect-prepare").all()) await expect(button).toBeDisabled();
    await page.getByTestId("protect-to-audit").click();
    await expect(page).toHaveURL(/\/hosts\/1\/audit$/);
  });

  test("аудиту больше 7 дней: по нему состояние не показывается", async ({ page }) => {
    const old = nowSeconds() - 8 * 24 * 60 * 60;
    const core: Core = { calls: [], last: report([...passed(SSH_IDS), ...passed(KERNEL_IDS)], old) };
    await open(page, core);
    await expect(page.getByTestId("protect-audit-needed")).toHaveAttribute("data-reason", "stale");
    await expect(page.getByTestId("protect-protocol-state")).toHaveCount(0);
    await expect(page.getByTestId("protect-prepare").first()).toBeDisabled();
  });

  test("все проверки пройдены — «держится»; есть находка — «предлагается» со старшим уровнем", async ({ page }) => {
    const ssh = [
      row("A1", "finding", { severity: "high" }),
      row("A7", "finding", { severity: "low" }),
      ...passed(["A2", "A3", "A6", "A9"]),
    ];
    const core: Core = { calls: [], last: report([...ssh, ...passed(KERNEL_IDS)]) };
    await open(page, core);
    await expect(page.getByTestId("protect-audit-time")).toBeVisible();
    await expect(protocol(page, "kernel")).toHaveAttribute("data-state", "holds");
    await expect(protocol(page, "ssh")).toHaveAttribute("data-state", "proposed");
    await expect(protocol(page, "ssh").getByTestId("protect-protocol-severity")).toContainText("Yuqori");
    // Обе меры A1 предлагаются, пройденная A2 держится.
    await expect(protocol(page, "ssh").locator('[data-testid="protect-measure"][data-state="proposed"]')).toHaveCount(3);
    await expect(protocol(page, "ssh").locator('[data-id="ssh.a2"]')).toHaveAttribute("data-state", "holds");
    // Только у протокола, которым можно запереть себя.
    await expect(protocol(page, "ssh").getByTestId("protect-lockout-note")).toBeVisible();
    await expect(protocol(page, "kernel").getByTestId("protect-lockout-note")).toHaveCount(0);
  });

  test("непроверенная или отсутствующая проверка не даёт «держится»", async ({ page }) => {
    const kernel = [...passed(["D1", "D2", "D4"]), row("D6", "notChecked", { notCheckedReason: "needsPrivileges" })];
    // D7 в итоге нет вовсе; у SSH нет ни одной строки.
    const core: Core = { calls: [], last: report(kernel) };
    await open(page, core);
    await expect(protocol(page, "kernel")).toHaveAttribute("data-state", "cannotCheck");
    await expect(protocol(page, "kernel").locator('[data-id="kernel.d7"]')).toHaveAttribute("data-state", "unknown");
    await expect(protocol(page, "ssh")).toHaveAttribute("data-state", "unknown");
    await expect(page.locator('[data-testid="protect-protocol"][data-state="holds"]')).toHaveCount(0);
  });

  test("пометка «позже в подписке» видна", async ({ page }) => {
    await open(page, { calls: [], last: null });
    await expect(page.getByTestId("protect-paid-later")).toHaveText("keyinroq obunaga kiradi");
    await expect(page.getByTestId("protect-paid-later-note")).toContainText("bepul");
  });

  test("подготовка: меры, последствия и строки — только из ответа ядра; запуска нет", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: report([row("A1", "finding", { severity: "high" }), ...passed(["A2", "A3", "A6", "A7", "A9"])]),
      prepare: (id) =>
        prepared(id, [
          measure("ssh.a1-password", "proposed", {
            consequenceKey: "protect.consequence.ssh.passwordOff",
            lines: ["PasswordAuthentication no"],
          }),
          measure("ssh.a1-kbdinteractive", "blocked", { blockedBy: "keyboardInteractiveInUse" }),
          measure("ssh.a3", "holds", { lines: ["PermitEmptyPasswords no"] }),
          measure("ssh.future", "someFutureState", { titleKey: "protect.measure.ssh.future", blockedBy: "someFutureCode" }),
        ]),
    };
    await open(page, core);
    await expect(page.getByTestId("protect-prepared")).toHaveCount(0);
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    await expect(box).toBeVisible();
    expect(core.calls).toEqual(["prepare:1:ssh"]);
    await expect(box.getByTestId("protect-prepared-target")).toContainText("files-host (deploy@203.0.113.10:22)");
    await showDetails(box);

    const password = box.locator('[data-id="ssh.a1-password"]');
    await expect(password.getByTestId("protect-prepared-consequence")).toContainText("barcha foydalanuvchilari uchun yopiladi");
    await expect(password.getByTestId("protect-prepared-lines")).toHaveText("PasswordAuthentication no");

    const kbd = box.locator('[data-id="ssh.a1-kbdinteractive"]');
    await expect(kbd.getByTestId("protect-prepared-reason")).toContainText("AuthenticationMethods");
    await expect(kbd.getByTestId("protect-prepared-lines")).toHaveCount(0);

    // То, что держится, строк и последствий не показывает: запуск его не меняет.
    await expect(box.locator('[data-id="ssh.a3"]').getByTestId("protect-prepared-lines")).toHaveCount(0);

    // Незнакомые состояние и причина: не «держится», общая строка, название — идентификатор.
    const future = box.locator('[data-id="ssh.future"]');
    await expect(future).toContainText("ssh.future");
    await expect(future.getByTestId("protect-prepared-state")).toHaveText("Mumkin emas");
    await expect(future.getByTestId("protect-prepared-reason")).toHaveText("Hozir mavjud emas.");

    // Подготовка сама ничего не запускает.
    expect(core.calls).not.toContain("run");
  });

  test("подготовка: причины, мешающие всему протоколу, и «после перезагрузки вернётся»", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: report([row("D1", "finding", { severity: "medium" }), ...passed(["D2", "D4", "D6", "D7"])]),
      prepare: (id) =>
        prepared(
          id,
          [measure("kernel.d1", "needsReboot", { overriddenBy: "/etc/sysctl.d/99-custom.conf" })],
          { blockedBy: ["lockedByAgent", "notRoot"] },
        ),
    };
    await open(page, core);
    await protocol(page, "kernel").getByTestId("protect-prepare").click();
    const box = protocol(page, "kernel").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-prepared-blocked").locator("li")).toHaveCount(2);
    await expect(box.getByTestId("protect-prepared-blocked").locator('[data-code="lockedByAgent"]')).toContainText("agent");
    await expect(box.getByTestId("protect-prepared-overridden")).toContainText("/etc/sysctl.d/99-custom.conf");
  });

  test("подготовка не удалась: ошибка текстом, прежнего итога нет", async ({ page }) => {
    const core: Core = { calls: [], last: report(passed(KERNEL_IDS)) };
    await open(page, core);
    await protocol(page, "kernel").getByTestId("protect-prepare").click();
    await expect(protocol(page, "kernel").getByTestId("protect-prepare-error")).toBeVisible();
    await expect(page.getByTestId("protect-prepared")).toHaveCount(0);
  });

  test("каталог не получен: ошибка показана, протоколов нет", async ({ page }) => {
    await open(page, { calls: [], last: null, catalogFails: true });
    await expect(page.getByTestId("protect-catalog-error")).toBeVisible();
    await expect(page.getByTestId("protect-protocol")).toHaveCount(0);
  });

  test("подготовка показывает файлы, команды, проверки, откат и оговорки — как прислало ядро", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: report([row("A1", "finding", { severity: "high" }), ...passed(["A2", "A3", "A6", "A7", "A9"])]),
      prepare: (id) =>
        prepared(id, [measure("ssh.a1-password", "proposed", { lines: ["PasswordAuthentication no"] })], {
          files: [{ path: "/etc/ssh/sshd_config.d/01-darwaza-harden.conf", content: "# Darwaza\nPasswordAuthentication no\n", hashBefore: null }],
          commands: [
            { phase: "write", text: "install -m 0644 /dev/stdin /etc/ssh/x <<'DZEOF'\n<b>x</b>\nDZEOF", measureIds: [] },
            { phase: "verifyLogin", text: "", measureIds: [] },
            { phase: "rollback", text: "systemctl reload ssh", measureIds: [] },
          ],
          checks: [{ code: "effectiveValues", params: {} }, { code: "newConnection", params: {} }],
          rollback: [{ code: "deadHand", params: {} }, { code: "deadHandSeconds", params: { seconds: 300 } }],
          warnings: [
            { code: "untrustedServer", params: {} },
            { code: "deadHandNoReboot", params: { seconds: 300 } },
            { code: "overriddenLater", params: { path: "/etc/ssh/sshd_config.d/99-x.conf" } },
            { code: "someFutureWarning", params: {} },
          ],
          textHash: "hash-one",
        }),
    };
    await open(page, core);
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    // Сразу видно только главное; незнакомая оговорка остаётся наверху, остальные посчитаны на кнопке.
    await expect(box.getByTestId("protect-details")).toHaveCount(0);
    await expect(box.getByTestId("protect-prepared-command")).toHaveCount(0);
    await expect(box.getByTestId("protect-prepared-warning")).toHaveCount(1);
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="someFutureWarning"]')).toContainText("someFutureWarning");
    await expect(box.getByTestId("protect-details-toggle")).toHaveAttribute("data-folded", "2");
    await expect(box.getByTestId("protect-details-toggle")).toContainText("(ogohlantirishlar: 2)");
    await expect(box.getByTestId("protect-details-toggle")).toHaveAttribute("aria-expanded", "false");
    // Срок возврата и просьба не перезагружать — одной строкой, один раз.
    await expect(summaryLine(box, "failure")).toContainText("5 daqiqada");
    await expect(summaryLine(box, "failure")).toContainText("qayta yuklamang");

    await showDetails(box);
    await expect(box.getByTestId("protect-details-toggle")).toHaveAttribute("aria-expanded", "true");
    await expect(box.locator('[data-code="deadHandNoReboot"]')).toHaveCount(0);
    await expect(box.getByTestId("protect-prepared-fingerprint")).toContainText("SHA256:abc");
    await expect(box.getByTestId("protect-prepared-file")).toContainText("/etc/ssh/sshd_config.d/01-darwaza-harden.conf");
    await expect(box.getByTestId("protect-prepared-file-content")).toContainText("PasswordAuthentication no");

    const commands = box.getByTestId("protect-prepared-command");
    await expect(commands).toHaveCount(3);
    // Текст команды — только текстом: разметка из него не становится разметкой.
    await expect(commands.nth(0)).toContainText("<b>x</b>");
    await expect(box.locator("b")).toHaveCount(0);
    // У шага без текста сказано, что его делает приложение.
    await expect(commands.nth(1).locator("pre")).toHaveCount(0);
    await expect(commands.nth(1)).toContainText("ilovaning o‘zi");

    await expect(box.getByTestId("protect-prepared-check-note")).toHaveCount(2);
    await expect(box.locator('[data-testid="protect-prepared-rollback-note"][data-code="deadHandSeconds"]')).toContainText("300");
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="untrustedServer"]')).toContainText("buzib kirilgan server");
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="overriddenLater"]')).toContainText("/etc/ssh/sshd_config.d/99-x.conf");
    await expect(box.getByTestId("protect-prepared-hash")).toContainText("hash-one");
  });

  test("галочки и выбор значения: текст и хеш пересобирает ядро; обязательное и недоступное — неактивны", async ({ page }) => {
    const measures = (a6: boolean, root: string) => [
      measure("ssh.a3", "proposed", { lines: ["PermitEmptyPasswords no"] }),
      measure("ssh.a6", "proposed", { optional: true, selected: a6, lines: ["MaxAuthTries 4"] }),
      measure("ssh.a2", "proposed", {
        lines: [`PermitRootLogin ${root}`],
        choices: [
          {
            key: "PermitRootLogin",
            options: ["prohibit-password", "no", "forced-commands-only"],
            selected: root,
            disabled: { "forced-commands-only": "rootOrNoSudo" },
          },
        ],
      }),
    ];
    const core: Core = {
      calls: [],
      last: report([row("A2", "finding", { severity: "high" }), ...passed(["A1", "A3", "A6", "A7", "A9"])]),
      prepare: (id) => prepared(id, measures(true, "prohibit-password"), { textHash: "hash-one" }),
      preview: (ids, choices) =>
        prepared("ssh", measures(ids.includes("ssh.a6"), choices.PermitRootLogin), {
          textHash: `hash:${[...ids].sort().join(",")}:${choices.PermitRootLogin}`,
        }),
    };
    await open(page, core);
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    await expect(box).toHaveAttribute("data-hash", "hash-one");

    // Раскрытое не сворачивается, пока человек меняет выбор: подготовка та же.
    await showDetails(box);
    // Обязательную меру снять нельзя, и это сказано.
    const a3 = box.locator('[data-id="ssh.a3"]');
    await expect(a3.getByTestId("protect-prepared-check")).toBeDisabled();
    await expect(a3.getByTestId("protect-prepared-required")).toBeVisible();

    // Необязательную — можно: ядро получает новый набор, окно показывает его ответ.
    const a6 = box.locator('[data-id="ssh.a6"]');
    // click, а не uncheck: галочка меняется только после ответа ядра.
    await a6.getByTestId("protect-prepared-check").click();
    await expect(a6.getByTestId("protect-prepared-check")).not.toBeChecked();
    await expect(box).toHaveAttribute("data-hash", "hash:ssh.a2,ssh.a3:prohibit-password");
    await expect(a6.getByTestId("protect-prepared-lines")).toHaveCount(0);
    expect(core.calls).toContain('preview:prep-1:ssh.a2,ssh.a3:{"PermitRootLogin":"prohibit-password"}');

    // Недоступное значение неактивно, причина рядом.
    const options = box.locator('[data-id="ssh.a2"]').getByTestId("protect-prepared-option");
    const forced = options.filter({ hasText: "forced-commands-only" });
    await expect(forced.locator("input")).toBeDisabled();
    // Знакомое значение названо словами, само оно рядом.
    await expect(box.locator('[data-testid="protect-prepared-option"][data-value="no"]')).toContainText("umuman mumkin emas");
    await expect(forced.getByTestId("protect-prepared-option-reason")).toContainText("sudo");

    await box.locator('[data-testid="protect-prepared-option"][data-value="no"] input').click();
    await expect(box).toHaveAttribute("data-hash", "hash:ssh.a2,ssh.a3:no");
    await expect(box.locator('[data-id="ssh.a2"]').getByTestId("protect-prepared-lines")).toHaveText("PermitRootLogin no");
    expect(core.calls).not.toContain("run");
  });

  test("подготовка устарела по ответу ядра: выбор заперт, «Подготовить заново» читает сервер снова", async ({ page }) => {
    let round = 0;
    const core: Core = {
      calls: [],
      last: report([row("A6", "finding", { severity: "low" }), ...passed(["A1", "A2", "A3", "A7", "A9"])]),
      prepare: (id) => {
        round += 1;
        return prepared(id, [measure("ssh.a6", "proposed", { optional: true, lines: ["MaxAuthTries 4"] })], {
          preparedId: `prep-${round}`,
          textHash: `hash-${round}`,
        });
      },
      preview: () => {
        throw new Error("errors.protectExpired");
      },
    };
    await open(page, core);
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    await expect(protocol(page, "ssh").getByTestId("protect-expired")).toHaveCount(0);
    await showDetails(box);
    await box.getByTestId("protect-prepared-check").click();
    await expect(protocol(page, "ssh").getByTestId("protect-expired")).toBeVisible();
    // Прежний текст остался, но менять его уже нельзя.
    await expect(box).toHaveAttribute("data-hash", "hash-1");
    await expect(box.getByTestId("protect-prepared-check")).toBeDisabled();
    // Галочка показывает то, что знает ядро, а не щелчок.
    await expect(box.getByTestId("protect-prepared-check")).toBeChecked();

    await protocol(page, "ssh").getByTestId("protect-expired-again").click();
    await expect(box).toHaveAttribute("data-hash", "hash-2");
    // Новая подготовка — подробности снова свёрнуты.
    await expect(box.getByTestId("protect-details")).toHaveCount(0);
    await expect(protocol(page, "ssh").getByTestId("protect-expired")).toHaveCount(0);
    await expect(box.getByTestId("protect-prepared-check")).toBeEnabled();
  });

  test("подготовка с истёкшим сроком сразу показана устаревшей", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: report(passed(KERNEL_IDS)),
      prepare: (id) => prepared(id, [measure("kernel.d1", "proposed", { optional: true })], { expiresAt: Date.now() - 1000 }),
    };
    await open(page, core);
    await protocol(page, "kernel").getByTestId("protect-prepare").click();
    await expect(protocol(page, "kernel").getByTestId("protect-expired")).toBeVisible();
    await expect(protocol(page, "kernel").getByTestId("protect-prepared-check")).toBeDisabled();
  });

  test("из меню сервера и из находки аудита — в «Защиту»", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: report([
        row("A1", "finding", { severity: "high", fix: "PasswordAuthentication no" }),
        row("D8", "finding", { severity: "info" }),
        row("A7", "passed"),
      ]),
    };
    await mock(page, core);
    await page.goto("/hosts");
    await page.getByTestId("host-row").getByTestId("host-manage").click();
    await page.getByTestId("host-hub-tab-protect").click();
    await expect(page).toHaveURL(/\/hosts\/1\/protect$/);

    await page.goto("/hosts/1/audit");
    const a1 = page.locator('[data-testid="audit-check"][data-id="A1"]');
    await expect(a1.getByTestId("audit-to-protect")).toBeVisible();
    // Меры нет (D8) или находки нет (A7) — ссылки нет.
    await expect(page.getByTestId("audit-to-protect")).toHaveCount(1);
    await a1.getByTestId("audit-to-protect").click();
    await expect(page).toHaveURL(/\/hosts\/1\/protect$/);
  });

  // ───────── запуск, ход, итог (У2) ─────────

  const A6_FINDING = () => report([row("A6", "finding", { severity: "low" }), ...passed(["A1", "A2", "A3", "A7", "A9"])]);
  const runnable = (over: Record<string, unknown> = {}) => (id: string) =>
    prepared(
      id,
      [
        measure("ssh.a1-password", "proposed", {
          consequenceKey: "protect.consequence.ssh.passwordOff",
          lines: ["PasswordAuthentication no"],
        }),
        measure("ssh.a6", "proposed", { optional: true, lines: ["MaxAuthTries 4"] }),
        measure("ssh.a3", "holds"),
      ],
      {
        commands: [{ phase: "write", text: "install …", measureIds: [] }],
        textHash: "hash-run",
        ...over,
      },
    );

  async function prepareSsh(page: Page) {
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    await expect(protocol(page, "ssh").getByTestId("protect-prepared")).toBeVisible();
  }

  test("запуск: окно подтверждения с фокусом на отказе, Enter не запускает; уходит ровно показанное", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await open(page, core);
    await prepareSsh(page);
    // Меры включают защиту, а не удаляют: кнопки обычные, не красные.
    await expect(protocol(page, "ssh").getByTestId("protect-run")).toHaveClass(/text-accent-text/);
    await protocol(page, "ssh").getByTestId("protect-run").click();

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("button", { name: "Ishga tushirish", exact: true })).toHaveClass(/text-accent-text/);
    // Окно страницу не повторяет: сервер, чужие входы, что будет при обрыве.
    await expect(dialog).toContainText("files-host (deploy@203.0.113.10:22)");
    await expect(dialog.getByTestId("protect-run-line")).toHaveCount(2);
    await expect(runLine(dialog, "others")).toContainText("skriptlar");
    await expect(runLine(dialog, "failure")).toContainText("avvalgi holatni o‘zi qaytaradi");
    await expect(dialog).not.toContainText("hash-run");
    await expect(dialog.getByTestId("protect-run-sudo")).toHaveCount(0);

    // Фокус — на «Отмена»: Enter закрывает окно, а не запускает.
    await expect(dialog.getByRole("button", { name: "Bekor qilish" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(dialog).toHaveCount(0);
    expect(core.calls).not.toContain("run");

    await protocol(page, "ssh").getByTestId("protect-run").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Ishga tushirish", exact: true }).click();
    await expect(protocol(page, "ssh").getByTestId("protect-running")).toBeVisible();
    expect(core.runs).toEqual([
      { preparedId: "prep-1", measureIds: ["ssh.a1-password", "ssh.a6"], choices: {}, openPorts: [], textHash: "hash-run", sudoPassword: null },
    ]);
    // Подготовка одноразовая: после запуска её на экране нет.
    await expect(protocol(page, "ssh").getByTestId("protect-prepared")).toHaveCount(0);
  });

  test("запуск недоступен, когда что-то мешает протоколу или не выбрано ни одной меры", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable({ blockedBy: ["lockedByOtherRun"] }) };
    await open(page, core);
    await prepareSsh(page);
    await expect(protocol(page, "ssh").getByTestId("protect-run")).toBeDisabled();
  });

  test("двойной щелчок по «Запустить…» не нажимает «Запустить»; через срок замка кнопка работает", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await open(page, core);
    await prepareSsh(page);
    // Второй щелчок — сразу, как окно появилось: внутри страницы, чтобы не зависеть от её скорости.
    const pressed = await page.evaluate(async () => {
      document.querySelector<HTMLElement>('[data-testid="protect-run"]')!.click();
      for (let i = 0; i < 120; i++) {
        await new Promise((done) => requestAnimationFrame(done));
        const dialog = document.querySelector('[role="alertdialog"]');
        const go = [...(dialog?.querySelectorAll("button") ?? [])].find((b) => b.textContent?.trim() === "Ishga tushirish");
        if (!go) continue;
        go.click();
        return true;
      }
      return false;
    });
    expect(pressed).toBe(true);
    const dialog = page.getByRole("alertdialog");
    const go = dialog.getByRole("button", { name: "Ishga tushirish", exact: true });
    await expect(go).toHaveAttribute("aria-disabled", "false");
    await expect(dialog).toBeVisible();
    expect(core.runs).toEqual([]);

    await go.click();
    await expect.poll(() => core.runs.length).toBe(1);
  });

  test("пароль sudo: без него запуск недоступен, Enter в поле не запускает, после запуска поля нет", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable({ needsSudoPassword: true }) };
    await open(page, core);
    await prepareSsh(page);
    await protocol(page, "ssh").getByTestId("protect-run").click();
    const dialog = page.getByRole("alertdialog");
    const go = dialog.getByRole("button", { name: "Ishga tushirish", exact: true });
    await expect(go).toBeDisabled();
    await dialog.getByTestId("protect-run-sudo").fill("s3cret");
    await expect(dialog.getByTestId("protect-run-sudo")).toHaveAttribute("type", "password");
    await page.keyboard.press("Enter");
    await expect(dialog).toBeVisible();
    expect(core.calls).not.toContain("run");
    await go.click();
    await expect(protocol(page, "ssh").getByTestId("protect-running")).toBeVisible();
    expect(core.runs[0].sudoPassword).toBe("s3cret");
    // Пароля нет ни в одном поле страницы.
    await expect(page.locator('input[type="password"]')).toHaveCount(0);
    expect(await page.content()).not.toContain("s3cret");
  });

  test("адрес человека неизвестен: запуск заперт до отдельного согласия; закрыли окно — отметка снята; согласие уходит в запрос", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      catalog: [
        ...CATALOG,
        { id: "bruteforce", number: "П5", titleKey: "protect.protocol.bruteforce", canLockOut: false, order: 5, measures: [cm("bruteforce.f2b", [])] },
      ],
      prepare: (id) =>
        prepared(id, [measure("bruteforce.f2b", "proposed", { consequenceKey: "protect.consequence.bruteforce.bansAddress" })], {
          commands: [{ phase: "write", text: "install …", measureIds: [] }],
          warnings: [{ code: "bruteforceNoAddr", params: {} }],
          noClientAddress: true,
          serverReturnSeconds: 600,
        }),
    };
    await open(page, core);
    await protocol(page, "bruteforce").getByTestId("protect-prepare").click();
    // Что заблокируют и самого человека, сказано на странице до запуска, а не в подробностях.
    await expect(summaryLine(protocol(page, "bruteforce"), "address")).toContainText("siz ham bloklanasiz");
    const run = protocol(page, "bruteforce").getByTestId("protect-run");
    await run.click();
    const dialog = page.getByRole("alertdialog");
    const go = dialog.getByRole("button", { name: "Ishga tushirish", exact: true });
    const consent = dialog.getByTestId("protect-run-no-address");
    await expect(runLine(dialog, "address")).toHaveCount(0);
    await expect(dialog.getByRole("button", { name: "Bekor qilish" })).toBeFocused();
    await expect(consent).not.toBeChecked();
    await expect(go).toBeDisabled();

    await consent.check();
    await expect(go).toBeEnabled();
    await dialog.getByRole("button", { name: "Bekor qilish" }).click();
    await run.click();
    await expect(consent).not.toBeChecked();
    await expect(go).toBeDisabled();
    expect(core.runs).toEqual([]);

    await consent.check();
    await go.click();
    await expect.poll(() => core.runs.length).toBe(1);
    expect(core.runs[0].acceptNoAddress).toBe(true);
  });

  test("отказ ядра при запуске: ошибка показана, подготовка израсходована", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable(), runFails: "errors.protectTextChanged" };
    await open(page, core);
    await prepareSsh(page);
    await protocol(page, "ssh").getByTestId("protect-run").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Ishga tushirish", exact: true }).click();
    await expect(protocol(page, "ssh").getByTestId("protect-prepare-error")).toBeVisible();
    await expect(protocol(page, "ssh").getByTestId("protect-prepared")).toHaveCount(0);
    await expect(protocol(page, "ssh").getByTestId("protect-running")).toHaveCount(0);
  });

  async function start(page: Page, core: Core) {
    await open(page, core);
    await prepareSsh(page);
    await protocol(page, "ssh").getByTestId("protect-run").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Ishga tushirish", exact: true }).click();
    await expect(protocol(page, "ssh").getByTestId("protect-running")).toBeVisible();
  }

  test("ход: фаза, мера, отсчёт отката; «Остановить» зовёт ядро и говорит, что будет", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await start(page, core);
    const running = protocol(page, "ssh").getByTestId("protect-running");
    await expect(running.getByTestId("protect-running-deadhand")).toHaveCount(0);
    await emitTauriEvent(page, "protect://progress", { runId: "run-1", measureId: "ssh.a6", phase: "verifyLogin", deadHandLeft: 212 });
    await expect(running).toHaveAttribute("data-phase", "verifyLogin");
    await expect(running.getByTestId("protect-running-deadhand")).toContainText("212");
    // Чужой прогон этот экран не трогает.
    await emitTauriEvent(page, "protect://progress", { runId: "other", measureId: null, phase: "rollback", deadHandLeft: 1 });
    await expect(running).toHaveAttribute("data-phase", "verifyLogin");
    // Пока идёт прогон, готовить другой протокол на этом сервере нельзя.
    await expect(protocol(page, "kernel").getByTestId("protect-prepare")).toBeDisabled();

    await expect(running.getByTestId("protect-stop-note")).toContainText("qaytariladi");
    await running.getByTestId("protect-stop").click();
    expect(core.calls).toContain("cancel:run-1");
    await expect(running.getByTestId("protect-stop")).toBeDisabled();
  });

  test("итог по мерам; журнал перечитывается; «Понятно» убирает итог", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await start(page, core);
    core.history = [
      {
        id: "run-1",
        hostId: 1,
        protocolId: "ssh",
        startedAt: nowSeconds() - 30,
        finishedAt: nowSeconds(),
        outcome: "done",
        errorCode: null,
        filePath: "/etc/ssh/sshd_config.d/01-darwaza-harden.conf",
        hashBefore: null,
        hashAfter: "abc",
        measures: '["ssh.a1-password","ssh.a6"]',
        outcomes: { "ssh.a6": "unchanged", "ssh.a1-password": "done" },
      },
    ];
    core.state = [{ measureId: "ssh.a6", appliedAt: nowSeconds(), runId: "run-1" }];
    await emitTauriEvent(page, "protect://done", {
      runId: "run-1",
      hostId: 1,
      protocolId: "ssh",
      outcomes: { "ssh.a1-password": "done", "ssh.a6": "unchanged" },
      errorCode: null,
    });
    const result = protocol(page, "ssh").getByTestId("protect-result");
    await expect(result.locator('[data-id="ssh.a1-password"]')).toHaveAttribute("data-outcome", "done");
    await expect(result.locator('[data-id="ssh.a6"]')).toHaveAttribute("data-outcome", "unchanged");
    await expect(result.getByTestId("protect-result-rollback-failed")).toHaveCount(0);
    await expect(result.getByTestId("protect-result-error")).toHaveCount(0);

    await expect(page.getByTestId("protect-history-record")).toHaveCount(1);
    await expect(page.getByTestId("protect-history-record")).toHaveAttribute("data-outcome", "done");
    // Итог по мерам — в порядке каталога, а не как пришло; общий список мер тогда не нужен.
    const perMeasure = page.getByTestId("protect-history-outcome");
    await expect(perMeasure).toHaveCount(2);
    await expect(perMeasure.nth(0)).toHaveAttribute("data-id", "ssh.a1-password");
    await expect(perMeasure.nth(1)).toHaveAttribute("data-outcome", "unchanged");
    await expect(page.getByTestId("protect-history-measures")).toHaveCount(0);
    await expect(protocol(page, "ssh").locator('[data-id="ssh.a6"]').getByTestId("protect-measure-applied")).toBeVisible();

    await result.getByTestId("protect-result-close").click();
    await expect(protocol(page, "ssh").getByTestId("protect-result")).toHaveCount(0);
    await expect(protocol(page, "kernel").getByTestId("protect-prepare")).toBeEnabled();
  });

  test("«не удалось вернуть» — заметно и с советом; причина неудачи показана рядом", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await start(page, core);
    await emitTauriEvent(page, "protect://done", {
      runId: "run-1",
      hostId: 1,
      protocolId: "ssh",
      outcomes: { "ssh.a1-password": "rollbackFailed", "ssh.a6": "skipped", "ssh.a3": "someFutureOutcome" },
      errorCode: "errors.protectStepFailed",
    });
    const result = protocol(page, "ssh").getByTestId("protect-result");
    await expect(result.getByTestId("protect-result-rollback-failed")).toContainText("seanslarni yopmang");
    await expect(result.getByTestId("protect-result-error")).toBeVisible();
    // Незнакомый исход не выглядит успехом.
    await expect(result.locator('[data-id="ssh.a3"]')).toHaveAttribute("data-outcome", "other");
  });

  test("связь оборвалась посреди записи без таймера: выполнилась ли она, неизвестно — не «вернуть не удалось», и о таймере ни слова", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await start(page, core);
    await emitTauriEvent(page, "protect://done", {
      runId: "run-1",
      hostId: 1,
      protocolId: "ssh",
      outcomes: { "ssh.a1-password": "rollbackFailed", "ssh.a6": "unchanged" },
      errorCode: "errors.protectLost",
    });
    const result = protocol(page, "ssh").getByTestId("protect-result");
    await expect(result.getByTestId("protect-result-in-doubt")).toContainText("Darwaza bilmaydi");
    // След прогона остаётся: без связи убрать его нечем.
    await expect(result.getByTestId("protect-result-in-doubt")).toContainText("Izni olib tashlash");
    await expect(result.locator('[data-id="ssh.a1-password"]')).toHaveAttribute("data-outcome", "inDoubt");
    await expect(result.locator('[data-id="ssh.a6"]')).toHaveAttribute("data-outcome", "unchanged");
    await expect(result.getByTestId("protect-result-rollback-failed")).toHaveCount(0);
    // Общий текст об обрыве обещает таймер отката, а его не было.
    await expect(result.getByTestId("protect-result-error")).toHaveCount(0);
  });

  test("таймер снят, связь пропала до проверки: «применено, итог не подтверждён» — заметно, и сервер сам ничего не вернёт", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await start(page, core);
    await emitTauriEvent(page, "protect://done", {
      runId: "run-1",
      hostId: 1,
      protocolId: "ssh",
      outcomes: { "ssh.a1-password": "appliedUnconfirmed", "ssh.a6": "appliedUnconfirmed" },
      errorCode: null,
    });
    const result = protocol(page, "ssh").getByTestId("protect-result");
    await expect(result.getByTestId("protect-result-applied-unconfirmed")).toContainText("o‘zi hech narsani qaytarmaydi");
    await expect(result.locator('[data-id="ssh.a1-password"]')).toHaveAttribute("data-outcome", "appliedUnconfirmed");
    await expect(result.getByTestId("protect-result-server-rolled-back")).toHaveCount(0);
  });

  test("связь пропала: сказано, что сервер вернёт сам, и что делать", async ({ page }) => {
    const core: Core = { calls: [], last: A6_FINDING(), prepare: runnable() };
    await start(page, core);
    await emitTauriEvent(page, "protect://done", {
      runId: "run-1",
      hostId: 1,
      protocolId: "ssh",
      outcomes: { "ssh.a1-password": "serverRolledBack", "ssh.a6": "skipped" },
      errorCode: "errors.protectLost",
    });
    const result = protocol(page, "ssh").getByTestId("protect-result");
    await expect(result.getByTestId("protect-result-server-rolled-back")).toContainText("Ochiq seanslarni yopmang");
    await expect(result.getByTestId("protect-result-error")).toBeVisible();
  });

  // ───────── журнал и снятие мер (У3) ─────────

  test("журнал: пусто — так и сказано; незнакомый исход не выглядит успехом", async ({ page }) => {
    const core: Core = { calls: [], last: null };
    await open(page, core);
    await expect(page.getByTestId("protect-history-empty")).toBeVisible();
    await expect(page.getByTestId("protect-remove")).toHaveCount(0);

    const record = (id: string, outcome: string, errorCode: string | null, over: Record<string, unknown> = {}) => ({
      id,
      hostId: 1,
      protocolId: "kernel",
      startedAt: nowSeconds() - 600,
      finishedAt: nowSeconds() - 590,
      outcome,
      errorCode,
      filePath: "/etc/sysctl.d/90-darwaza-harden.conf",
      hashBefore: null,
      hashAfter: null,
      measures: "not json",
      outcomes: {},
      kind: "apply",
      ...over,
    });
    const second: Core = {
      calls: [],
      last: null,
      history: [
        record("r1", "rollbackFailed", "errors.protectStepFailed", {
          outcomes: { "kernel.d1": "rollbackFailed", "kernel.d2": "someFutureOutcome" },
        }),
        // Старая запись: итога по мерам нет, остаётся общий исход и список мер.
        record("r2", "someFutureOutcome", null, { measures: '["kernel.d7"]' }),
        // Обрыв посреди записи без таймера.
        record("r3", "rollbackFailed", "errors.protectLost", { kind: "remove", outcomes: { "kernel.d1": "rollbackFailed" } }),
      ],
    };
    await open(page, second);
    const records = page.getByTestId("protect-history-record");
    await expect(records).toHaveCount(3);
    await expect(records.nth(2)).toHaveAttribute("data-outcome", "inDoubt");
    await expect(records.nth(2).locator('[data-id="kernel.d1"]')).toHaveAttribute("data-outcome", "inDoubt");
    await expect(records.nth(2).getByTestId("protect-history-error-line")).toHaveCount(0);
    await expect(records.nth(0)).toHaveAttribute("data-outcome", "rollbackFailed");
    await expect(records.nth(0).getByTestId("protect-history-error-line")).toBeVisible();
    await expect(records.nth(0).locator('[data-id="kernel.d1"]')).toHaveAttribute("data-outcome", "rollbackFailed");
    await expect(records.nth(0).locator('[data-id="kernel.d2"]')).toHaveAttribute("data-outcome", "other");
    await expect(records.nth(1)).toHaveAttribute("data-outcome", "other");
    await expect(records.nth(1).getByTestId("protect-history-outcome")).toHaveCount(0);
    await expect(records.nth(1).getByTestId("protect-history-measures")).toBeVisible();
  });

  test("журнал: снятие — «Меры сняты» и «Снята»; «Убрать след» — своя запись; «применено, итог не подтверждён» не выглядит успехом", async ({ page }) => {
    const rec = (id: string, kind: string, outcome: string, over: Record<string, unknown> = {}) => ({
      id,
      hostId: 1,
      protocolId: "kernel",
      startedAt: nowSeconds() - 600,
      finishedAt: nowSeconds() - 590,
      outcome,
      errorCode: null,
      filePath: "/etc/sysctl.d/90-darwaza-harden.conf",
      hashBefore: null,
      hashAfter: null,
      measures: "[]",
      outcomes: {},
      kind,
      ...over,
    });
    const core: Core = {
      calls: [],
      last: null,
      history: [
        rec("r1", "remove", "done", { outcomes: { "kernel.d1": "removed" } }),
        rec("r2", "cleanup", "done", { protocolId: "cleanup", filePath: "" }),
        rec("r3", "apply", "appliedUnconfirmed", { outcomes: { "kernel.d1": "appliedUnconfirmed" } }),
        rec("r4", "apply", "done", { outcomes: { "kernel.d1": "done", "kernel.d2": "unchanged" } }),
      ],
    };
    await open(page, core);
    const records = page.getByTestId("protect-history-record");
    await expect(records).toHaveCount(4);
    await expect(records.nth(0)).toContainText("Choralar olib tashlandi");
    await expect(records.nth(0).locator('[data-id="kernel.d1"]')).toHaveAttribute("data-outcome", "removed");
    await expect(records.nth(0).locator('[data-id="kernel.d1"]')).toContainText("Olib tashlandi");
    await expect(records.nth(1).getByTestId("protect-history-title")).toHaveText("Izni olib tashlash");
    await expect(records.nth(1).getByTestId("protect-history-outcome")).toHaveCount(0);
    await expect(records.nth(2)).toHaveAttribute("data-outcome", "appliedUnconfirmed");
    await expect(records.nth(2)).toContainText("natija tasdiqlanmadi");
    // Обычная установка — прежние подписи.
    await expect(records.nth(3)).not.toContainText("Choralar olib tashlandi");
    await expect(records.nth(3).locator('[data-id="kernel.d2"]')).toHaveAttribute("data-outcome", "unchanged");
  });

  test("«Снять меры Darwaza»: кнопка только там, где Darwaza ставила; тот же показ и тот же запуск", async ({ page }) => {
    const core: Core = {
      calls: [],
      // Аудита нет: снять можно и без него.
      last: null,
      state: [{ measureId: "kernel.d1", appliedAt: nowSeconds() - 86400, runId: "r0" }],
      removal: (id) =>
        prepared(
          id,
          KERNEL_IDS.map((f) => measure(`kernel.${f.toLowerCase()}`, "proposed")),
          {
            files: [{ path: "/etc/sysctl.d/90-darwaza-harden.conf", content: "", hashBefore: "abc" }],
            commands: [{ phase: "write", text: "rm -f /etc/sysctl.d/90-darwaza-harden.conf", measureIds: [] }],
            warnings: [{ code: "untrustedServer", params: {} }, { code: "removalKeepsRuntime", params: {} }],
            rollback: [{ code: "priorFile", params: {} }],
            textHash: "hash-removal",
          },
        ),
    };
    await open(page, core);
    await expect(protocol(page, "ssh").getByTestId("protect-remove")).toHaveCount(0);
    await protocol(page, "kernel").getByTestId("protect-remove").click();
    expect(core.calls).toContain("removal:1:kernel");

    const box = protocol(page, "kernel").getByTestId("protect-prepared");
    await expect(summaryLine(box, "what")).toContainText("Darwaza qo‘ygan himoya sozlamalari olib tashlanadi");
    // Таймера у этого снятия нет, и сводка его не обещает.
    await expect(summaryLine(box, "failure")).toContainText("o‘zingiz tekshiring");
    await showDetails(box);
    // Меры не «предлагаются», галочек нет; файл удаляется, содержимого нет.
    await expect(box.getByTestId("protect-prepared-state")).toHaveCount(0);
    await expect(box.getByTestId("protect-prepared-check")).toHaveCount(0);
    await expect(box.getByTestId("protect-prepared-file-content")).toHaveCount(0);
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="removalKeepsRuntime"]')).toContainText("qayta yuklangunga qadar");
    await expect(box.locator('[data-testid="protect-prepared-rollback-note"][data-code="priorFile"]')).toBeVisible();

    // Снятие мер остаётся красным.
    await expect(box.getByTestId("protect-run")).toHaveClass(/text-danger-text/);
    await box.getByTestId("protect-run").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog.getByRole("button", { name: "Bekor qilish" })).toBeFocused();
    const remove = dialog.getByRole("button", { name: "Choralarni olib tashlash", exact: true });
    await expect(remove).toHaveClass(/text-danger-text/);
    await remove.click();
    await expect(protocol(page, "kernel").getByTestId("protect-running")).toBeVisible();
    expect(core.runs).toEqual([
      {
        preparedId: "prep-1",
        measureIds: KERNEL_IDS.map((f) => `kernel.${f.toLowerCase()}`),
        choices: {},
        openPorts: [],
        textHash: "hash-removal",
        sudoPassword: null,
      },
    ]);
  });

  test("снятие: шаг подписан «убрать файл», а не «записать»; таймера нет — окно говорит об этом", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: null,
      state: [{ measureId: "kernel.d1", appliedAt: nowSeconds() - 86400, runId: "r0" }],
      removal: (id) =>
        prepared(id, [measure("kernel.d1", "proposed")], {
          commands: [{ phase: "write", text: "rm -f /etc/sysctl.d/90-darwaza-harden.conf", measureIds: [] }],
          rollback: [{ code: "priorFile", params: {} }, { code: "removalNoTimer", params: {} }],
        }),
    };
    await open(page, core);
    await protocol(page, "kernel").getByTestId("protect-remove").click();
    const box = protocol(page, "kernel").getByTestId("protect-prepared");
    await showDetails(box);
    await expect(box.getByTestId("protect-prepared-command")).toContainText("Faylni olib tashlash");
    await expect(box.getByTestId("protect-prepared-command")).not.toContainText("Faylni yozish");
    await expect(box.locator('[data-code="removalNoTimer"]')).toContainText("server o‘zi hech narsani qaytarmaydi");
  });

  test("меры меняли после проверки сервера: её итог о них не показывается", async ({ page }) => {
    const run = (over: Record<string, unknown>) => ({
      id: "r1",
      hostId: 1,
      protocolId: "ssh",
      startedAt: nowSeconds() - 30,
      finishedAt: nowSeconds() - 10,
      outcome: "done",
      errorCode: null,
      filePath: "",
      hashBefore: null,
      hashAfter: null,
      measures: '["ssh.a6"]',
      outcomes: {},
      kind: "apply",
      ...over,
    });
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      // У «Ядра» прогон откатился: на сервере всё как было, итог проверки верен.
      history: [run({}), run({ id: "r2", protocolId: "kernel", outcome: "rolledBack" })],
    };
    await open(page, core);
    await expect(protocol(page, "ssh")).toHaveAttribute("data-state", "changed");
    await expect(protocol(page, "ssh").locator('[data-id="ssh.a6"]')).toHaveAttribute("data-state", "changed");
    await expect(protocol(page, "ssh").getByTestId("protect-changed-note")).toBeVisible();
    await expect(protocol(page, "ssh").getByTestId("protect-prepare")).toBeEnabled();
    await expect(protocol(page, "kernel")).not.toHaveAttribute("data-state", "changed");
    await expect(protocol(page, "kernel").getByTestId("protect-changed-note")).toHaveCount(0);
  });

  test("записи на этом устройстве нет, но подготовка увидела файл Darwaza на сервере — «Снять меры» появляется", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      state: [],
      // Признак даёт ядро; файла в списке нет — кнопка всё равно появляется.
      prepare: runnable({ ownFileExists: true }),
    };
    await open(page, core);
    await expect(protocol(page, "ssh").getByTestId("protect-remove")).toHaveCount(0);
    await prepareSsh(page);
    await expect(protocol(page, "ssh").getByTestId("protect-remove")).toBeVisible();
    await expect(protocol(page, "kernel").getByTestId("protect-remove")).toHaveCount(0);
  });

  test("«Вход по SSH»: список мер на виду и тогда, когда выбирать в нём нечего", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: (id) =>
        prepared(id, [measure("ssh.a6", "proposed", { consequenceKey: "protect.consequence.ssh.maxAuthTries" }), measure("ssh.a3", "holds")], {
          commands: [{ phase: "write", text: "install …", measureIds: [] }],
        }),
    };
    await open(page, core);
    await prepareSsh(page);
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    // Сводка говорит «отмечено ниже» — значит, ниже это есть.
    await expect(summaryLine(box, "what")).toContainText("quyida belgilangan");
    await expect(box.getByTestId("protect-prepared-measure")).toHaveCount(2);
    await expect(box.getByTestId("protect-prepared-consequence")).toHaveCount(0);
    await expect(box.getByTestId("protect-details-toggle")).toHaveAttribute("data-folded", "1");
  });

  test("незнакомое последствие остаётся наверху, а не в подробностях; известные оговорки свёрнуты и посчитаны", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: (id) =>
        prepared(id, [measure("ssh.a6", "proposed", { consequenceKey: "protect.consequence.ssh.someFuture" })], {
          commands: [{ phase: "write", text: "install …", measureIds: [] }],
          warnings: [{ code: "matchBlocks", params: {} }, { code: "untrustedServer", params: {} }],
        }),
    };
    await open(page, core);
    await prepareSsh(page);
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-prepared-consequence")).toContainText("protect.consequence.ssh.someFuture");
    await expect(box.getByTestId("protect-prepared-warning")).toHaveCount(0);
    await expect(box.getByTestId("protect-details-toggle")).toHaveAttribute("data-folded", "2");
    await showDetails(box);
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="matchBlocks"]')).toContainText("Match");
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="untrustedServer"]')).toBeVisible();
  });

  // ───────── пароль sudo до подготовки и след прошлого прогона ─────────

  test("подготовке нужен пароль sudo: окно спрашивает и зовёт подготовку снова; Enter в поле не подтверждает", async ({ page }) => {
    const seen: (string | null)[] = [];
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: (id, password) => {
        seen.push(password);
        if (password === null) throw new Error("errors.protectNeedSudoPassword");
        return runnable({ needsSudoPassword: true })(id);
      },
    };
    await open(page, core);
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toBeVisible();
    // Это не ошибка подготовки, а вопрос.
    await expect(protocol(page, "ssh").getByTestId("protect-prepare-error")).toHaveCount(0);
    await expect(dialog.getByRole("button", { name: "Bekor qilish" })).toBeFocused();
    await expect(dialog.getByTestId("protect-sudo-note")).toContainText("Urinish bitta");
    const go = dialog.getByRole("button", { name: "Davom etish", exact: true });
    await expect(go).toBeDisabled();
    await dialog.getByTestId("protect-sudo-input").fill("s3cret");
    await page.keyboard.press("Enter");
    await expect(dialog).toBeVisible();
    expect(seen).toEqual([null]);
    await go.click();
    await expect(protocol(page, "ssh").getByTestId("protect-prepared")).toBeVisible();
    expect(seen).toEqual([null, "s3cret"]);
    // Пароль не остался на странице; при запуске его спросят снова.
    expect(await page.content()).not.toContain("s3cret");
    await protocol(page, "ssh").getByTestId("protect-run").click();
    await expect(page.getByRole("alertdialog").getByTestId("protect-run-sudo")).toHaveValue("");
  });

  test("неверный пароль sudo: сказано прямо, второй попытки окно само не делает", async ({ page }) => {
    let calls = 0;
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: (_id, password) => {
        calls += 1;
        throw new Error(password === null ? "errors.protectNeedSudoPassword" : "errors.protectSudoPasswordWrong");
      },
    };
    await open(page, core);
    await protocol(page, "ssh").getByTestId("protect-prepare").click();
    const dialog = page.getByRole("alertdialog");
    await dialog.getByTestId("protect-sudo-input").fill("wrong");
    await dialog.getByRole("button", { name: "Davom etish", exact: true }).click();
    await expect(protocol(page, "ssh").getByTestId("protect-prepare-error")).toBeVisible();
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    expect(calls).toBe(2);
  });

  test("след прошлого прогона: сказано, что осталось; «Убрать след» — через подтверждение, потом подготовка заново", async ({ page }) => {
    let cleaned = false;
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: (id) =>
        cleaned
          ? runnable()(id)
          : runnable({ blockedBy: ["rollbackLeftover"], leftover: { dir: true, timer: false, timerActive: false } })(id),
      cleanup: () => {
        cleaned = true;
      },
    };
    await open(page, core);
    await prepareSsh(page);
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-leftover-dir")).toBeVisible();
    await expect(box.getByTestId("protect-leftover-timer")).toHaveCount(0);
    await expect(box.getByTestId("protect-run")).toBeDisabled();

    await box.getByTestId("protect-leftover-clean").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog.getByRole("button", { name: "Bekor qilish" })).toBeFocused();
    await expect(dialog.getByTestId("protect-sudo-input")).toHaveCount(0);
    expect(core.calls.filter((c) => c.startsWith("cleanup"))).toEqual([]);
    await dialog.getByRole("button", { name: "Izni olib tashlash", exact: true }).click();

    await expect(protocol(page, "ssh").getByTestId("protect-notice")).toBeVisible();
    expect(core.calls).toContain("cleanup:1:-");
    await expect(box.getByTestId("protect-leftover")).toHaveCount(0);
    await expect(box.getByTestId("protect-run")).toBeEnabled();
  });

  test("таймер отката ещё взведён: убирать рано — кнопки нет, сказано подождать", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: runnable({ blockedBy: ["rollbackLeftover"], leftover: { dir: true, timer: true, timerActive: true } }),
    };
    await open(page, core);
    await prepareSsh(page);
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-leftover")).toHaveAttribute("data-timer-active", "true");
    await expect(box.getByTestId("protect-leftover-wait")).toBeVisible();
    await expect(box.getByTestId("protect-leftover-clean")).toHaveCount(0);
  });

  test("на сервере идёт другой прогон: кнопки «Убрать след» нет — это может быть его след", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: runnable({
        blockedBy: ["lockedByOtherRun", "rollbackLeftover"],
        leftover: { dir: true, timer: false, timerActive: false },
      }),
    };
    await open(page, core);
    await prepareSsh(page);
    const box = protocol(page, "ssh").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-leftover-dir")).toBeVisible();
    await expect(box.getByTestId("protect-leftover-clean")).toHaveCount(0);
    await expect(box.locator('[data-code="lockedByOtherRun"]')).toContainText("15 daqiqadan so‘ng");
  });

  test("ядро отказало убирать след: ошибка показана, подготовка остаётся", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: A6_FINDING(),
      prepare: runnable({
        needsSudoPassword: true,
        blockedBy: ["rollbackLeftover"],
        leftover: { dir: false, timer: true, timerActive: false },
      }),
      cleanup: () => {
        throw new Error("errors.protectRollbackPending");
      },
    };
    await open(page, core);
    await prepareSsh(page);
    await protocol(page, "ssh").getByTestId("protect-leftover-clean").click();
    const dialog = page.getByRole("alertdialog");
    // Нужен пароль sudo — поле есть и здесь.
    await dialog.getByTestId("protect-sudo-input").fill("pw");
    await dialog.getByRole("button", { name: "Izni olib tashlash", exact: true }).click();
    await expect(protocol(page, "ssh").getByTestId("protect-prepare-error")).toBeVisible();
    expect(core.calls).toContain("cleanup:1:pw");
    await expect(protocol(page, "ssh").getByTestId("protect-leftover")).toBeVisible();
  });

  // ───────── П2 «Файрвол»: порты, слушающие наружу (У4) ─────────

  const port = (n: number, over: Record<string, unknown> = {}) => ({
    port: n,
    proto: "tcp",
    ssh: false,
    viaDocker: false,
    process: null,
    kind: "unknown",
    rule: null,
    selected: false,
    ...over,
  });
  /** Подготовка файрвола, как её пересобирает ядро под отмеченные порты. */
  const firewall = (open: string[], over: Record<string, unknown> = {}) => {
    const ports = [
      port(22, { ssh: true, selected: true, process: "sshd" }),
      port(443, { process: "nginx", kind: "web", selected: open.includes("443/tcp") }),
      port(5432, { process: "postgres", kind: "db", selected: open.includes("5432/tcp") }),
      port(3000, { process: "node", selected: open.includes("3000/tcp") }),
      port(8080, { viaDocker: true, process: "docker-proxy" }),
    ];
    return prepared("firewall", [measure("firewall.enable", "proposed")], {
      deadHandSeconds: 300,
      serverReturnSeconds: 300,
      unparsedRules: true,
      commands: [{ phase: "apply", text: "ufw --force enable" }],
      textHash: `hash-${open.join("+") || "none"}`,
      ports,
      existingRules: [
        { port: "8443/tcp", action: "allow", incoming: true },
        { port: null, action: "weird", incoming: false },
      ],
      dockerPresent: true,
      closesOutside: ports
        .filter((p) => !p.ssh && !p.viaDocker && !p.selected)
        .map((p) => ({ port: p.port, proto: p.proto, process: p.process })),
      ...over,
    });
  };
  const FIREWALL_CATALOG = {
    id: "firewall",
    number: "П2",
    titleKey: "protect.protocol.firewall",
    canLockOut: true,
    order: 3,
    measures: [cm("firewall.enable", ["E3"])],
  };
  async function openFirewall(page: Page, core: Core) {
    core.catalog = [...CATALOG, FIREWALL_CATALOG];
    await open(page, core);
    await protocol(page, "firewall").getByTestId("protect-prepare").click();
    await expect(protocol(page, "firewall").getByTestId("protect-prepared")).toBeVisible();
  }
  const fwCore = (over: Partial<Core> = {}): Core => ({
    calls: [],
    last: report([...passed(SSH_IDS), ...passed(KERNEL_IDS), row("E3", "finding", { severity: "medium", group: "network" })]),
    prepare: () => firewall([]),
    preview: (_ids, _choices, openPorts) => firewall(openPorts),
    ...over,
  });
  const portRow = (page: Page, key: string) =>
    protocol(page, "firewall").locator(`[data-testid="protect-port"][data-port="${key}"]`);

  test("снятие файрвола рядом с другим файрволом: о нём сказано сразу, а не в подробностях", async ({ page }) => {
    const core = fwCore({
      state: [{ measureId: "firewall.enable", appliedAt: nowSeconds() - 86400, runId: "r0" }],
      removal: (id) =>
        prepared(id, [measure("firewall.enable", "proposed")], {
          commands: [{ phase: "write", text: "ufw disable", measureIds: [] }],
          warnings: [{ code: "removalDisables", params: {} }, { code: "removalOtherFirewall", params: {} }],
        }),
    });
    core.catalog = [...CATALOG, FIREWALL_CATALOG];
    await open(page, core);
    await protocol(page, "firewall").getByTestId("protect-remove").click();
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-details")).toHaveCount(0);
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="removalOtherFirewall"]')).toContainText("yana barcha ulanishlarni qabul qiladi");
  });

  test("файрвол: SSH отмечен и не снимается; у порта Docker галочки нет; «закроется» — по списку ядра", async ({ page }) => {
    const core = fwCore();
    await openFirewall(page, core);
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-port")).toHaveCount(5);
    await expect(portRow(page, "22/tcp").getByTestId("protect-port-check")).toBeChecked();
    await expect(portRow(page, "22/tcp").getByTestId("protect-port-check")).toBeDisabled();
    await expect(portRow(page, "22/tcp").getByTestId("protect-port-state")).toContainText("doim ochiq");
    // Коротко, не больше четырёх строк: что открыто, что закроется, что проверить, что при сбое.
    await expect(box.getByTestId("protect-plan-line")).toHaveCount(4);
    await expect(summaryLine(box, "opens")).toContainText("SSH orqali kirish (22)");
    await expect(summaryLine(box, "closes")).toContainText("443 (nginx), 5432 (postgres), 3000 (node)");
    await expect(summaryLine(box, "failure")).toContainText("fayrvolni o‘zi o‘chiradi");
    // Предупреждения только об этом сервере: Docker, прежние правила, неразобранные.
    await expect(planNotice(box, "docker")).toContainText("8080 (docker-proxy)");
    await expect(planNotice(box, "rules")).toContainText("2");
    await expect(planNotice(box, "unparsed")).toBeVisible();
    // Docker: галочки нет, «закрытым» порт не назван.
    await expect(portRow(page, "8080/tcp").getByTestId("protect-port-check")).toHaveCount(0);
    await expect(portRow(page, "8080/tcp").getByTestId("protect-port-state")).toHaveAttribute("data-state", "viaDocker");
    await expect(portRow(page, "8080/tcp")).toHaveAttribute("data-closes", "false");
    // Имя процесса — текстом; подсказки по номеру порта.
    await expect(portRow(page, "3000/tcp").getByTestId("protect-port-process")).toHaveText("node");
    await expect(portRow(page, "3000/tcp")).toHaveAttribute("data-closes", "true");
    await expect(portRow(page, "3000/tcp").getByTestId("protect-port-hint")).toHaveAttribute("data-hint", "unknown");
    await expect(portRow(page, "443/tcp").getByTestId("protect-port-hint")).toHaveAttribute("data-hint", "web");
    await expect(portRow(page, "5432/tcp").getByTestId("protect-port-hint")).toHaveAttribute("data-hint", "db");
    // Сам список прежних правил — в подробностях; незнакомое действие не выдаётся за «разрешить».
    await expect(box.getByTestId("protect-rule")).toHaveCount(0);
    await showDetails(box);
    // Порты при этом остаются на виду.
    await expect(box.getByTestId("protect-port")).toHaveCount(5);
    await expect(box.getByTestId("protect-rule")).toHaveCount(2);
    await expect(box.getByTestId("protect-rule").nth(1)).toContainText("boshqa amal");
  });

  test("файрвол: галочка просит ядро пересобрать текст; в окне подтверждения — его список закрываемого; в запуск уходят отмеченные", async ({ page }) => {
    const core = fwCore();
    await openFirewall(page, core);
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await portRow(page, "443/tcp").getByTestId("protect-port-check").click();
    await expect(box).toHaveAttribute("data-hash", "hash-443/tcp");
    await expect(portRow(page, "443/tcp")).toHaveAttribute("data-closes", "false");
    await expect(portRow(page, "443/tcp").getByTestId("protect-port-hint")).toHaveCount(0);

    await box.getByTestId("protect-run").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog.getByRole("button", { name: "Bekor qilish" })).toBeFocused();
    const closes = runLine(dialog, "closes");
    await expect(closes).toContainText("5432 (postgres), 3000 (node)");
    await expect(closes).not.toContainText("443");
    await expect(closes).not.toContainText("8080");
    await expect(runLine(dialog, "failure")).toContainText("yana ochadi");
    await dialog.getByRole("button", { name: "Ishga tushirish", exact: true }).click();
    await expect.poll(() => core.runs.length).toBe(1);
    // SSH ядро добавляет само, порт Docker не выбирается.
    expect(core.runs[0].openPorts).toEqual(["443/tcp"]);
    expect(core.runs[0].textHash).toBe("hash-443/tcp");
  });

  test("файрвол: ядро отказало пересобрать — галочка остаётся как в его ответе", async ({ page }) => {
    const core = fwCore({
      preview: () => {
        throw new Error("errors.unexpected");
      },
    });
    await openFirewall(page, core);
    await portRow(page, "3000/tcp").getByTestId("protect-port-check").click();
    await expect(protocol(page, "firewall").getByTestId("protect-prepare-error")).toBeVisible();
    await expect(portRow(page, "3000/tcp").getByTestId("protect-port-check")).not.toBeChecked();
    await expect(portRow(page, "3000/tcp")).toHaveAttribute("data-closes", "true");
  });

  test("файрвол: у порта с уже стоящим правилом ufw галочки нет, сказано какое; строка о туннеле есть и в окне подтверждения", async ({ page }) => {
    const ports = [
      port(22, { ssh: true, selected: true }),
      port(8443, { rule: "allow" }),
      port(25, { rule: "deny" }),
      port(3000, { selected: true }),
    ];
    const core = fwCore({
      prepare: () =>
        firewall([], {
          ports,
          closesOutside: [],
          dockerPresent: false,
          unparsedRules: false,
          warnings: [{ code: "tunnelLogin", params: { iface: "wg0" } }],
        }),
    });
    await openFirewall(page, core);
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await expect(portRow(page, "8443/tcp").getByTestId("protect-port-check")).toHaveCount(0);
    await expect(portRow(page, "8443/tcp").getByTestId("protect-port-state")).toHaveAttribute("data-state", "opensByRule");
    // Правило deny: сейчас порт доступен, после включения закроется — так и сказано.
    await expect(portRow(page, "25/tcp").getByTestId("protect-port-state")).toHaveAttribute("data-state", "closesByRule");
    await expect(portRow(page, "25/tcp")).toHaveAttribute("data-closes", "true");
    // Открытым по правилу порт назван и в сводке, закрываемый правилом — среди закрываемых.
    await expect(summaryLine(box, "opens")).toContainText("8443, 3000");
    await expect(summaryLine(box, "closes")).toContainText("25");
    await expect(planNotice(box, "tunnel")).toContainText("wg0");
    await expect(planNotice(box, "tunnel")).toContainText("VPN qayta ulangach");
    await expect(planNotice(box, "unparsed")).toHaveCount(0);
    // Короткая строка заменяет полную: дважды об одном не сказано.
    await expect(box.locator('[data-testid="protect-prepared-warning"][data-code="tunnelLogin"]')).toHaveCount(0);

    await box.getByTestId("protect-run").click();
    const dialog = page.getByRole("alertdialog");
    // Таймер и проверка входа туннель не ловят: строка повторена в окне.
    await expect(runLine(dialog, "tunnel")).toContainText("wg0");
    // Список ядра пуст, но порт 25 закроет правило deny: «не закроется» окно не говорит.
    await expect(runLine(dialog, "closes")).toContainText("25");
    await expect(runLine(dialog, "closes")).not.toContainText("8443");
    await dialog.getByRole("button", { name: "Ishga tushirish", exact: true }).click();
    await expect.poll(() => core.runs.length).toBe(1);
    // Порты с правилом в запуск не уходят.
    expect(core.runs[0].openPorts).toEqual(["3000/tcp"]);
  });

  test("файрвол: закрывать нечего — так и сказано; без Docker текста про него нет", async ({ page }) => {
    const core = fwCore({
      prepare: () =>
        firewall([], {
          ports: [port(22, { ssh: true, selected: true }), port(2222, { ssh: true, selected: true })],
          existingRules: [],
          dockerPresent: false,
          unparsedRules: false,
          closesOutside: [],
        }),
    });
    await openFirewall(page, core);
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-plan-notice")).toHaveCount(0);
    // Портов SSH два — названы оба.
    await expect(summaryLine(box, "opens")).toContainText("(22, 2222)");
    await expect(summaryLine(box, "closes")).toContainText("Hozir ochiq portlar yopilmaydi");
    await box.getByTestId("protect-run").click();
    const dialog = page.getByRole("alertdialog");
    await expect(runLine(dialog, "closes")).toContainText("Hozir ochiq portlar yopilmaydi");
    // Закрывать нечего — нечего и открывать обратно.
    await expect(runLine(dialog, "failure")).toHaveCount(0);
  });

  test("файрвол: служебный порт не назван открытым; отмеченный — назван", async ({ page }) => {
    const ports = (ticked: boolean) => [
      port(22, { ssh: true, selected: true }),
      port(68, { proto: "udp", kind: "service", process: "systemd-network" }),
      port(5353, { proto: "udp", kind: "service", selected: ticked }),
    ];
    const plan = (ticked: boolean) =>
      firewall([], { ports: ports(ticked), existingRules: [], dockerPresent: false, unparsedRules: false, closesOutside: [] });
    const core = fwCore({ prepare: () => plan(false), preview: (_ids, _choices, openPorts) => plan(openPorts.includes("5353/udp")) });
    await openFirewall(page, core);
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await expect(portRow(page, "68/udp").getByTestId("protect-port-state")).toHaveAttribute("data-state", "service");
    await expect(portRow(page, "68/udp").getByTestId("protect-port-hint")).toHaveAttribute("data-hint", "service");
    await expect(summaryLine(box, "closes")).toContainText("xizmat portlaridan tashqari");

    await portRow(page, "5353/udp").getByTestId("protect-port-check").click();
    await expect(portRow(page, "5353/udp").getByTestId("protect-port-state")).toHaveAttribute("data-state", "stays");
    await expect(summaryLine(box, "opens")).toContainText("5353/udp");
  });

  test("файрвол: правила разобраны не все, закрывать по списку нечего — «ничего не закроется» не обещаем", async ({ page }) => {
    const core = fwCore({
      prepare: () => firewall([], { ports: [port(22, { ssh: true, selected: true })], dockerPresent: false, closesOutside: [] }),
    });
    await openFirewall(page, core);
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await expect(planNotice(box, "unparsed")).toBeVisible();
    await expect(summaryLine(box, "closes")).toHaveCount(0);
    await box.getByTestId("protect-run").click();
    const dialog = page.getByRole("alertdialog");
    await expect(runLine(dialog, "unparsed")).toBeVisible();
    await expect(runLine(dialog, "closes")).toHaveCount(0);
  });

  test("перебор: четыре строки — правило, свой адрес, пакет, срок; общие оговорки свёрнуты", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: null,
      catalog: [
        ...CATALOG,
        { id: "bruteforce", number: "П5", titleKey: "protect.protocol.bruteforce", canLockOut: true, order: 5, measures: [cm("bruteforce.f2b", ["E5"])] },
      ],
      prepare: () =>
        prepared("bruteforce", [measure("bruteforce.f2b", "proposed", { consequenceKey: "protect.consequence.bruteforce.bansAddress" })], {
          serverReturnSeconds: 600,
          deadHandSeconds: 300,
          commands: [{ phase: "write", text: "install …", measureIds: [] }],
          rollback: [{ code: "deadHandSeconds", params: { seconds: 300 } }],
          warnings: [
            { code: "deadHandNoReboot", params: { seconds: 300 } },
            { code: "bruteforceBans", params: {} },
            { code: "bruteforceIgnore", params: { addr: "198.51.100.7" } },
            { code: "bruteforceNat", params: {} },
            { code: "bruteforcePackages", params: {} },
            { code: "untrustedServer", params: {} },
          ],
        }),
    };
    core.last = report([row("E5", "finding", { severity: "medium", group: "network" })]);
    await open(page, core);
    await expect(protocol(page, "bruteforce").getByTestId("protect-measure-why")).toContainText("cheksiz");
    await protocol(page, "bruteforce").getByTestId("protect-prepare").click();
    const box = protocol(page, "bruteforce").getByTestId("protect-prepared");
    await expect(box.getByTestId("protect-plan-line")).toHaveCount(4);
    await expect(summaryLine(box, "address")).toContainText("198.51.100.7");
    await expect(summaryLine(box, "package")).toContainText("fail2ban");
    await expect(summaryLine(box, "failure")).toContainText("10 daqiqada");
    await expect(box.getByTestId("protect-prepared-warning")).toHaveCount(0);
    await expect(box.getByTestId("protect-prepared-consequence")).toHaveCount(0);
    await expect(box.getByTestId("protect-details-toggle")).toHaveAttribute("data-folded", "2");
    await showDetails(box);
    // Срок в подробностях тот же, что в сводке: наибольший из взводов.
    await expect(box.locator('[data-testid="protect-prepared-rollback-note"][data-code="deadHandSeconds"]')).toContainText("600");

    await box.getByTestId("protect-run").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Parol tanlashni bloklash yoqilsinmi?");
    await expect(dialog.getByTestId("protect-run-line")).toHaveCount(1);
    await expect(runLine(dialog, "address")).toContainText("198.51.100.7");
  });

  test("файрвол недоступен: причина ядра показана, у других протоколов списка портов нет", async ({ page }) => {
    const core = fwCore({ prepare: () => firewall([], { blockedBy: ["otherFirewall"], commands: [] }) });
    await openFirewall(page, core);
    const box = protocol(page, "firewall").getByTestId("protect-prepared");
    await expect(box.locator('[data-code="otherFirewall"]')).toContainText("nftables");
    await expect(box.getByTestId("protect-run")).toBeDisabled();
    await expect(protocol(page, "ssh").getByTestId("protect-ports")).toHaveCount(0);
  });

  test("снять нечего: причина показана, запуск недоступен", async ({ page }) => {
    const core: Core = {
      calls: [],
      last: null,
      state: [{ measureId: "kernel.d1", appliedAt: nowSeconds(), runId: "r0" }],
      removal: (id) => prepared(id, [measure("kernel.d1", "proposed", { selected: false })], { blockedBy: ["nothingToRemove"] }),
    };
    await open(page, core);
    await protocol(page, "kernel").getByTestId("protect-remove").click();
    const box = protocol(page, "kernel").getByTestId("protect-prepared");
    await expect(box.locator('[data-code="nothingToRemove"]')).toBeVisible();
    await expect(box.getByTestId("protect-run")).toBeDisabled();
  });
});
