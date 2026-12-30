import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * CI у сервера, этап 1 (#180): токены, привязка репозитория, запуски — только
 * чтение. Главное: токен после сохранения в окне не остаётся, широкий токен
 * сохраняется только с согласием, причины «списка нет» названы каждая своей
 * фразой, строки из сервиса показаны текстом. Локаль тестов — uz.
 */
const HOST = {
  id: 1,
  groupId: null,
  name: "ci-host",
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

const TOKEN = {
  id: 7,
  provider: "github",
  label: "ish",
  host: "api.github.com",
  login: "octo",
  rights: [] as string[],
  wide: false,
  expiresAt: 1_830_000_000,
  createdAt: 1_797_000_000,
};
const LINK = { id: 3, hostId: 1, provider: "github", repo: "acme/shop", tokenId: 7, branch: "main", workflow: null };

const run = (id: string, status: string, over: Record<string, unknown> = {}) => ({
  id,
  number: Number(id) + 1000,
  name: "deploy.yml",
  status,
  branch: "main",
  fork: null,
  sha: "0123456789abcdef0123456789abcdef01234567",
  title: `commit ${id}`,
  actor: "octo",
  startedAt: 1_797_000_000,
  finishedAt: 1_797_000_125,
  url: `https://github.com/acme/shop/actions/runs/${id}`,
  ...over,
});
const answer = (runs: unknown[], over: Record<string, unknown> = {}) => ({
  runs,
  fetchedAt: 1_797_000_200,
  problem: null,
  problemHost: null,
  retryAt: null,
  ...over,
});

interface Core {
  calls: string[];
  tokens: any[];
  links: any[];
  runs: unknown;
  latest?: unknown[];
  inspect?: unknown;
  log?: unknown;
  actions?: unknown;
  prepareError?: string;
  fork?: string;
  confirmError?: string;
  logError?: string;
  inspectError?: string;
  addError?: string;
  linkError?: string;
}

function handlers(core: Core) {
  return {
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
    ssh_connect: () => ({ sessionId: "ci-session-1" }),
    ssh_disconnect: () => {},
    ssh_latency: () => 12,
    ssh_send: () => {},
    ssh_resize: () => {},
    ci_tokens_list: () => core.tokens,
    ci_links_list: (args: any) => core.links.filter((l) => args?.hostId == null || l.hostId === args.hostId),
    ci_latest: () => core.latest ?? [],
    ci_runs: (args: any) => {
      core.calls.push(`runs:${args.linkId}`);
      return core.runs;
    },
    ci_jobs: (args: any) => {
      core.calls.push(`jobs:${args.linkId}:${args.runId}`);
      return [
        { id: "j1", name: "build", status: "success" },
        { id: "j2", name: "deploy", status: "failed" },
      ];
    },
    ci_actions_state: (args: any) => {
      core.calls.push(`actions-state:${args.linkId}`);
      return core.actions ?? { write: "no", canStart: false, reason: "readOnly" };
    },
    ci_action_prepare: (args: any) => {
      core.calls.push(`prepare:${args.linkId}:${args.kind}:${args.runId}`);
      if (core.prepareError) throw new Error(core.prepareError);
      return {
        actionId: "act-1",
        kind: args.kind,
        host: "ci-host",
        repo: "acme/shop",
        branch: "main",
        pipeline: "deploy.yml",
        run: args.runId
          ? { number: 1101, id: args.runId, sha: "0123456789abcdef0123456789abcdef01234567", startedAt: 1_797_000_000, fork: core.fork ?? null }
          : null,
      };
    },
    ci_action_confirm: (args: any) => {
      core.calls.push(`confirm:${args.actionId}`);
      if (core.confirmError) throw new Error(core.confirmError);
    },
    ci_action_dismiss: (args: any) => {
      core.calls.push(`dismiss:${args.actionId}`);
    },
    ci_job_log: (args: any) => {
      core.calls.push(`log:${args.linkId}:${args.jobId}`);
      if (core.logError) throw new Error(core.logError);
      return core.log;
    },
    ci_run_open: (args: any) => {
      // Адреса окно не передаёт: только номера связи и запуска.
      core.calls.push(`open:${JSON.stringify(args)}`);
    },
    ci_watch: (args: any) => {
      core.calls.push(`watch:${args.linkId}:${args.on}`);
    },
    ci_token_inspect: (args: any) => {
      // Сам токен в журнал теста не пишем — только что его спросили.
      core.calls.push(`inspect:${args.provider}`);
      if (core.inspectError) throw new Error(core.inspectError);
      return core.inspect;
    },
    ci_token_add: (args: any) => {
      core.calls.push(`add:${args.label}:${args.acceptWide}`);
      if (core.addError) throw new Error(core.addError);
      const saved = { ...TOKEN, id: 8, label: args.label, ...(core.inspect as object) };
      core.tokens = [...core.tokens, saved];
      return saved;
    },
    ci_token_check: (args: any) => {
      core.calls.push(`check:${args.id}`);
      return core.tokens.find((t) => t.id === args.id);
    },
    ci_token_remove: (args: any) => {
      core.calls.push(`remove:${args.id}`);
      core.tokens = core.tokens.filter((t) => t.id !== args.id);
      core.links = core.links.map((l) => (l.tokenId === args.id ? { ...l, tokenId: null } : l));
    },
    ci_token_create_url: (args: any) => {
      core.calls.push(`create-url:${args.provider}:${args.write}`);
    },
    ci_link_add: (args: any) => {
      core.calls.push(`link-add:${args.repo}:${args.tokenId}:${args.branch}:${args.workflow}`);
      if (core.linkError) throw new Error(core.linkError);
      const saved = { ...LINK, id: 4, repo: args.repo, tokenId: args.tokenId, branch: args.branch, workflow: args.workflow };
      core.links = [...core.links, saved];
      return saved;
    },
    ci_link_update: (args: any) => {
      core.calls.push(`link-update:${args.id}:${args.tokenId}:${args.branch}:${args.workflow}`);
      const saved = { ...core.links.find((l) => l.id === args.id), tokenId: args.tokenId, branch: args.branch, workflow: args.workflow };
      core.links = core.links.map((l) => (l.id === args.id ? saved : l));
      return saved;
    },
    ci_link_remove: (args: any) => {
      core.calls.push(`link-remove:${args.id}`);
      core.links = core.links.filter((l) => l.id !== args.id);
    },
  } as never;
}

async function open(page: Page, core: Core) {
  await mockTauriInvoke(page, handlers(core));
  await page.goto("/hosts/1/ci");
  await expect(page.getByTestId("ci-page")).toBeVisible();
}

const linked = (over: Partial<Core> = {}): Core => ({
  calls: [],
  tokens: [TOKEN],
  links: [LINK],
  runs: answer([run("101", "failed"), run("100", "success")]),
  ...over,
});

test.describe("CI у сервера: запуски (#180)", () => {
  test("в меню сервера есть «CI», он ведёт на страницу; без привязки ничего не запрашивается", async ({ page }) => {
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]) };
    await open(page, core);
    await page.getByTestId("ci-back").click();
    await page.getByTestId("host-row").getByTestId("host-manage").click();
    await expect(page.getByTestId("host-hub-tab-ci")).toHaveText("CI");
    await page.getByTestId("host-hub-tab-ci").click();

    await expect(page.getByTestId("ci-host")).toHaveText("ci-host");
    await expect(page.getByTestId("ci-problem")).toHaveAttribute("data-problem", "noLink");
    await expect(page.getByTestId("ci-problem")).toContainText("Bu serverga repozitoriy bog‘lanmagan.");
    await expect(page.getByTestId("ci-tokens-empty")).toBeVisible();
    // Ни запусков, ни опроса: спрашивать нечего.
    expect(core.calls.filter((c) => c.startsWith("runs") || c.startsWith("watch"))).toEqual([]);
  });

  test("привязанный репозиторий: запуски со статусами, веткой, коротким коммитом и длительностью", async ({ page }) => {
    const core = linked();
    await open(page, core);

    await expect(page.getByTestId("ci-repo")).toHaveText("acme/shop");
    const rows = page.getByTestId("ci-run");
    await expect(rows).toHaveCount(2);
    const first = rows.first();
    await expect(first.getByTestId("ci-status").first()).toHaveAttribute("data-status", "failed");
    await expect(first.getByTestId("ci-run-title")).toHaveText("commit 101");
    await expect(first.getByTestId("ci-run-branch")).toHaveText("main");
    await expect(first.getByTestId("ci-run-sha")).toHaveText("0123456");
    await expect(first.getByTestId("ci-run-duration")).toHaveText("2:05");
    // Ядро опрашивает, пока страница открыта; ушли — опрос снят.
    expect(core.calls).toContain("watch:3:true");
    await page.getByTestId("ci-back").click();
    await expect.poll(() => core.calls).toContain("watch:3:false");
  });

  test("раскрытый запуск показывает задания", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await page.getByTestId("ci-run").first().getByTestId("ci-run-toggle").click();
    const jobs = page.getByTestId("ci-run").first().getByTestId("ci-job");
    await expect(jobs).toHaveCount(2);
    await expect(jobs.nth(1)).toContainText("deploy");
    await expect(jobs.nth(1).getByTestId("ci-status")).toHaveAttribute("data-status", "failed");
    expect(core.calls).toContain("jobs:3:101");
  });

  test("«Открыть в браузере» передаёт ядру только номера связи и запуска", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await page.getByTestId("ci-run").first().getByTestId("ci-run-open").click();
    await expect.poll(() => core.calls).toContain('open:{"linkId":3,"runId":"101"}');
    // Запуск без адреса от ядра открыть нечем — кнопки нет.
    await emitTauriEvent(page, "ci://runs", { linkId: 3, ...answer([run("102", "success", { url: null })]) });
    await expect(page.getByTestId("ci-run")).toHaveCount(1);
    await expect(page.getByTestId("ci-run-open")).toHaveCount(0);
  });

  test("права токена от сервиса показаны текстом", async ({ page }) => {
    const hostile = { ...TOKEN, rights: ["<b>repo</b>", "read:org"], wide: true };
    const core = linked({ tokens: [hostile] });
    await open(page, core);
    await expect(page.getByTestId("ci-token-rights")).toHaveText("Huquqlar: <b>repo</b>, read:org");
    await expect(page.getByTestId("ci-tokens").locator("b")).toHaveCount(0);
  });

  test("событие от ядра обновляет список без действий человека", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await expect(page.getByTestId("ci-run")).toHaveCount(2);
    await emitTauriEvent(page, "ci://runs", { linkId: 3, ...answer([run("102", "running", { finishedAt: null })]) });
    await expect(page.getByTestId("ci-run")).toHaveCount(1);
    await expect(page.getByTestId("ci-run").getByTestId("ci-status").first()).toHaveAttribute("data-status", "running");
  });

  test("строки из сервиса показаны текстом, незнакомый статус — «неизвестно», картинок нет", async ({ page }) => {
    const hostile = run("103", "brand_new_status", {
      title: '<img src=x onerror="window.__pwned=1"><b>ok</b>',
      actor: "<script>window.__pwned=2</script>",
    });
    const core = linked({ runs: answer([hostile]) });
    await open(page, core);
    const row = page.getByTestId("ci-run");
    await expect(row.getByTestId("ci-run-title")).toContainText("<img src=x");
    await expect(row.getByTestId("ci-status").first()).toHaveAttribute("data-status", "unknown");
    await expect(page.getByTestId("ci-page").locator("img, b, script")).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__pwned)).toBeUndefined();
  });

  for (const [problem, text, action] of [
    ["noToken", "Yig‘ishlarni ko‘rish uchun kirish tokeni kerak", "Token qo‘shish"],
    ["tokenRejected", "Token qabul qilinmadi", "Token qo‘shish"],
    ["forbidden", "o‘qish huquqi yetarli emas", "Token qo‘shish"],
    ["notFound", "Repozitoriy topilmadi", "Repozitoriyni bog‘lash"],
    ["renamed", "qayta nomlangan yoki ko‘chirilgan", "Repozitoriyni bog‘lash"],
    ["offline", "CI serveri bilan aloqa yo‘q", null],
    ["certificate", "sertifikati qabul qilinmadi", null],
    ["locked", "master-parol bilan qulflangan", null],
    ["somethingNew", "Yig‘ishlar ro‘yxatini olib bo‘lmadi", null],
  ] as const) {
    test(`причина «${problem}»: своя фраза${action ? " и действие" : ", без кнопки «продолжить»"}`, async ({ page }) => {
      const core = linked({ runs: answer([], { problem }) });
      await open(page, core);
      const box = page.getByTestId("ci-problem");
      await expect(box).toContainText(text);
      await expect(page.getByTestId("ci-run")).toHaveCount(0);
      if (action) await expect(page.getByTestId("ci-setup")).toHaveText(action);
      else await expect(box.getByRole("button")).toHaveCount(0);
    });
  }

  test("перенаправление: назван хост, токен туда не отправляется; предел запросов: названо время", async ({ page }) => {
    const core = linked({ runs: answer([], { problem: "redirected", problemHost: "evil.example" }) });
    await open(page, core);
    await expect(page.getByTestId("ci-problem")).toContainText("evil.example");
    await expect(page.getByTestId("ci-problem")).toContainText("Darwaza u yerga token yubormaydi");
    await expect(page.getByTestId("ci-problem").getByRole("button")).toHaveCount(0);

    await emitTauriEvent(page, "ci://runs", { linkId: 3, ...answer([], { problem: "rateLimited", retryAt: 1_797_003_600 }) });
    await expect(page.getByTestId("ci-problem")).toHaveAttribute("data-problem", "rateLimited");
    await expect(page.getByTestId("ci-problem")).toContainText("Keyingi tekshiruv");
  });

  test("значок в списке серверов — последний известный статус, щелчок ведёт на страницу CI", async ({ page }) => {
    const core = linked({ latest: [{ linkId: 3, hostId: 1, status: "failed", problem: null, fetchedAt: 1_797_000_200 }] });
    await mockTauriInvoke(page, handlers(core));
    await page.goto("/hosts");
    const icon = page.getByTestId("host-row").getByTestId("host-ci-status");
    await expect(icon.getByTestId("ci-status")).toHaveAttribute("data-status", "failed");
    await icon.click();
    await expect(page.getByTestId("ci-page")).toBeVisible();
  });

  test("у сервера без привязки значка нет", async ({ page }) => {
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]) };
    await mockTauriInvoke(page, handlers(core));
    await page.goto("/hosts");
    await expect(page.getByTestId("host-row")).toHaveCount(1);
    await expect(page.getByTestId("host-ci-status")).toHaveCount(0);
  });
});

test.describe("CI у сервера: привязка репозитория", () => {
  test("привязка: репозиторий, токен, ветка — уходит в ядро как введено, запуски запрашиваются", async ({ page }) => {
    const core: Core = { calls: [], tokens: [TOKEN], links: [], runs: answer([run("1", "success")]) };
    await open(page, core);
    await expect(page.getByTestId("ci-link-add")).toBeDisabled();
    await page.getByTestId("ci-link-repo").fill("acme/api");
    await page.getByTestId("ci-link-new-token").selectOption({ label: "ish" });
    await page.getByTestId("ci-link-branch").fill("release");
    await page.getByTestId("ci-link-add").click();

    await expect(page.getByTestId("ci-link")).toHaveCount(1);
    expect(core.calls).toContain("link-add:acme/api:7:release:null");
    await expect(page.getByTestId("ci-repo")).toHaveText("acme/api");
    await expect.poll(() => core.calls).toContain("runs:4");
  });

  test("отказ ядра при привязке виден, форма остаётся заполненной", async ({ page }) => {
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]), linkError: "errors.ciBadInput" };
    await open(page, core);
    await page.getByTestId("ci-link-repo").fill("не репозиторий");
    await page.getByTestId("ci-link-add").click();
    await expect(page.getByTestId("ci-link-error")).toContainText("egasi/nomi");
    await expect(page.getByTestId("ci-link-error")).not.toContainText("errors.");
    await expect(page.getByTestId("ci-link-repo")).toHaveValue("не репозиторий");
  });

  test("смена токена у связи сохраняет ветку и workflow", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await page.getByTestId("ci-link-token").selectOption("");
    await expect.poll(() => core.calls).toContain("link-update:3:null:main:null");
  });

  test("«Изменить»: ветка и workflow привязки правятся, токен остаётся, «Запустить» включается", async ({ page }) => {
    const core = linked({ actions: { write: "yes", canStart: false, reason: null } });
    await open(page, core);
    await expect(page.getByTestId("ci-action-start")).toBeDisabled();

    await page.getByTestId("ci-link-edit").click();
    await expect(page.getByTestId("ci-link-edit-branch")).toHaveValue("main");
    await expect(page.getByTestId("ci-link-edit-workflow")).toHaveValue("");
    await page.getByTestId("ci-link-edit-branch").fill("release");
    await page.getByTestId("ci-link-edit-workflow").fill("deploy.yml");
    // Ядро после правки скажет, что запускать можно.
    core.actions = { write: "yes", canStart: true, reason: null };
    await page.getByTestId("ci-link-edit-save").click();

    await expect.poll(() => core.calls).toContain("link-update:3:7:release:deploy.yml");
    await expect(page.getByTestId("ci-link-edit-form")).toHaveCount(0);
    await expect(page.getByTestId("ci-link")).toContainText("release");
    await expect(page.getByTestId("ci-action-start")).toBeEnabled();
  });

  test("«Изменить»: пустые поля уходят как «не задано», «Отмена» ничего не сохраняет", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await page.getByTestId("ci-link-edit").click();
    await page.getByTestId("ci-link-edit-branch").fill("x");
    await page.getByTestId("ci-link-edit-cancel").click();
    expect(core.calls.filter((c) => c.startsWith("link-update"))).toEqual([]);

    await page.getByTestId("ci-link-edit").click();
    await expect(page.getByTestId("ci-link-edit-branch")).toHaveValue("main");
    await page.getByTestId("ci-link-edit-branch").fill("  ");
    await page.getByTestId("ci-link-edit-save").click();
    await expect.poll(() => core.calls).toContain("link-update:3:7:null:null");
  });

  test("«Отвязать» спрашивает подтверждение; отмена ничего не меняет", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await page.getByTestId("ci-link-remove").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("acme/shop");
    await dialog.getByRole("button", { name: "Bekor qilish" }).click();
    await expect(page.getByTestId("ci-link")).toHaveCount(1);
    expect(core.calls.filter((c) => c.startsWith("link-remove"))).toEqual([]);

    await page.getByTestId("ci-link-remove").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Uzish" }).click();
    await expect(page.getByTestId("ci-link")).toHaveCount(0);
    expect(core.calls).toContain("link-remove:3");
    await expect(page.getByTestId("ci-problem")).toHaveAttribute("data-problem", "noLink");
  });
});

test.describe("CI у сервера: токены", () => {
  const SECRET = "github_pat_TEST_only_not_real";

  test("над полем сказано, куда уйдёт токен; «Создать токен на GitHub» просит ядро открыть страницу", async ({ page }) => {
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]) };
    await open(page, core);
    await expect(page.getByTestId("ci-token-sent-to")).toHaveText("Token api.github.com manziliga yuboriladi");
    await page.getByTestId("ci-token-create").click();
    // Адрес страницы окно не собирает: только «какой сервис» и «для чтения».
    await expect.poll(() => core.calls).toEqual(["create-url:github:false"]);
  });

  test("тонкий токен: проверка показывает владельца и срок, сохранение очищает поле", async ({ page }) => {
    const core: Core = {
      calls: [],
      tokens: [],
      links: [],
      runs: answer([]),
      inspect: { host: "api.github.com", login: "octo", rights: [], wide: false, expiresAt: 1_830_000_000 },
    };
    await open(page, core);
    await page.getByTestId("ci-token-label-input").fill("ish");
    await page.getByTestId("ci-token-input").fill(SECRET);
    await expect(page.getByTestId("ci-token-save")).toHaveCount(0);
    await page.getByTestId("ci-token-inspect").click();

    const seen = page.getByTestId("ci-token-inspected");
    await expect(seen).toContainText("Egasi: octo");
    await expect(seen).toContainText("Xizmat huquqlarni xabar qilmaydi");
    await expect(page.getByTestId("ci-token-wide-consent")).toHaveCount(0);
    // До «Сохранить» ничего не записано.
    expect(core.calls.filter((c) => c.startsWith("add"))).toEqual([]);

    await page.getByTestId("ci-token-save").click();
    await expect(page.getByTestId("ci-token")).toHaveCount(1);
    expect(core.calls).toContain("add:ish:false");
    // Токена в окне больше нет: поле пустое, в странице его текста нет.
    await expect(page.getByTestId("ci-token-input")).toHaveValue("");
    await expect(page.getByTestId("ci-page")).not.toContainText(SECRET);
    await expect(page.getByTestId("ci-token-host")).toHaveText("api.github.com");
    await expect(page.getByTestId("ci-token-expires")).toBeVisible();
  });

  test("широкий токен: без согласия не сохранить; в списке — постоянная пометка", async ({ page }) => {
    const core: Core = {
      calls: [],
      tokens: [],
      links: [],
      runs: answer([]),
      inspect: { host: "api.github.com", login: "octo", rights: ["repo", "read:org"], wide: true, expiresAt: null },
    };
    await open(page, core);
    await page.getByTestId("ci-token-label-input").fill("eski");
    await page.getByTestId("ci-token-input").fill(SECRET);
    await page.getByTestId("ci-token-inspect").click();

    const consent = page.getByTestId("ci-token-wide-consent");
    await expect(consent).toContainText("yig‘ishlarni o‘qishdan ko‘proq narsaga qodir; huquqlari yuqorida sanab o‘tilgan");
    await expect(page.getByTestId("ci-token-inspected")).toContainText("Huquqlar: repo, read:org");
    await expect(page.getByTestId("ci-token-wide-accept")).not.toBeChecked();
    await expect(page.getByTestId("ci-token-save")).toBeDisabled();
    // Enter в поле согласия не заменяет.
    await page.getByTestId("ci-token-input").press("Enter");
    expect(core.calls.filter((c) => c.startsWith("add"))).toEqual([]);

    await page.getByTestId("ci-token-wide-accept").check();
    await page.getByTestId("ci-token-save").click();
    await expect.poll(() => core.calls).toContain("add:eski:true");
    await expect(page.getByTestId("ci-token").getByTestId("ci-token-wide")).toHaveText("Keng kirish");
  });

  test("изменили токен после проверки — проверка и согласие сбрасываются", async ({ page }) => {
    const core: Core = {
      calls: [],
      tokens: [],
      links: [],
      runs: answer([]),
      inspect: { host: "api.github.com", login: "octo", rights: [], wide: true, expiresAt: null },
    };
    await open(page, core);
    await page.getByTestId("ci-token-label-input").fill("x");
    await page.getByTestId("ci-token-input").fill(SECRET);
    await page.getByTestId("ci-token-inspect").click();
    await page.getByTestId("ci-token-wide-accept").check();
    await page.getByTestId("ci-token-input").fill(`${SECRET}2`);
    await expect(page.getByTestId("ci-token-inspected")).toHaveCount(0);
    await expect(page.getByTestId("ci-token-save")).toHaveCount(0);
    await expect(page.getByTestId("ci-token-inspect")).toBeVisible();
  });

  test("ядро сочло токен широким при сохранении — окно показывает согласие, а не молчит", async ({ page }) => {
    const core: Core = {
      calls: [],
      tokens: [],
      links: [],
      runs: answer([]),
      inspect: { host: "api.github.com", login: "octo", rights: [], wide: false, expiresAt: null },
      addError: "errors.ciTokenWide",
    };
    await open(page, core);
    await page.getByTestId("ci-token-label-input").fill("x");
    await page.getByTestId("ci-token-input").fill(SECRET);
    await page.getByTestId("ci-token-inspect").click();
    await page.getByTestId("ci-token-save").click();
    await expect(page.getByTestId("ci-token-wide-consent")).toBeVisible();
    await expect(page.getByTestId("ci-token-save")).toBeDisabled();
    await expect(page.getByTestId("ci-token")).toHaveCount(0);
  });

  test("отказ проверки виден своей фразой, без кода и без текста токена", async ({ page }) => {
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]), inspectError: "errors.ciTokenRejected" };
    await open(page, core);
    await page.getByTestId("ci-token-input").fill(SECRET);
    await page.getByTestId("ci-token-inspect").click();
    const error = page.getByTestId("ci-token-form-error");
    await expect(error).toContainText("Token qabul qilinmadi");
    await expect(error).not.toContainText("errors.");
    await expect(error).not.toContainText(SECRET);
  });

  test("удаление токена — с подтверждением; связь остаётся без токена", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await page.getByTestId("ci-token-remove").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("“ish”");
    await dialog.getByRole("button", { name: "O‘chirish" }).click();
    await expect(page.getByTestId("ci-token")).toHaveCount(0);
    expect(core.calls).toContain("remove:7");
    await expect(page.getByTestId("ci-link")).toHaveCount(1);
    await expect(page.getByTestId("ci-link-token")).toHaveValue("");
  });
});

test.describe("CI: панель у терминала и раздел в форме сервера", () => {
  async function connect(page: Page, core: Core) {
    await mockTauriInvoke(page, handlers(core));
    await page.goto("/hosts");
    await page.getByTestId("host-row").getByTestId("host-connect").click();
    await expect(page.getByTestId("session-tab")).toHaveCount(1);
  }

  test("у вкладки сервера с репозиторием есть кнопка «CI»: панель показывает те же запуски", async ({ page }) => {
    const core = linked();
    await connect(page, core);
    await expect(page.getByTestId("ci-panel")).toHaveCount(0);
    // Пока панель закрыта, запусков никто не спрашивает.
    expect(core.calls.filter((c) => c.startsWith("runs") || c.startsWith("watch"))).toEqual([]);

    await page.getByTestId("ci-toggle").click();
    const panel = page.getByTestId("ci-panel");
    await expect(panel.getByTestId("ci-repo")).toHaveText("acme/shop");
    await expect(panel.getByTestId("ci-run")).toHaveCount(2);
    expect(core.calls).toContain("watch:3:true");

    await page.getByTestId("ci-panel-close").click();
    await expect(page.getByTestId("ci-panel")).toHaveCount(0);
    await expect.poll(() => core.calls).toContain("watch:3:false");
  });

  test("у вкладки сервера без репозитория кнопки «CI» нет", async ({ page }) => {
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]) };
    await connect(page, core);
    await expect(page.getByTestId("ci-toggle")).toHaveCount(0);
  });

  test("«Настроить» в панели ведёт на страницу CI этого сервера", async ({ page }) => {
    const core = linked();
    await connect(page, core);
    await page.getByTestId("ci-toggle").click();
    await page.getByTestId("ci-panel-settings").click();
    await expect(page.getByTestId("ci-page")).toBeVisible();
    await expect(page.getByTestId("ci-host")).toHaveText("ci-host");
  });

  test("в форме сервера раздел «CI» перечисляет привязанные репозитории и ведёт на страницу", async ({ page }) => {
    const core = linked();
    await mockTauriInvoke(page, handlers(core));
    await page.goto("/hosts/1/edit");
    const section = page.getByTestId("host-form-ci");
    await expect(section.getByTestId("host-form-ci-link")).toHaveText("acme/shop");
    await section.getByTestId("host-form-ci-open").click();
    await expect(page.getByTestId("ci-page")).toBeVisible();
  });

  test("в форме сервера без привязок сказано, что репозиториев нет; у нового сервера раздела нет", async ({ page }) => {
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]) };
    await mockTauriInvoke(page, handlers(core));
    await page.goto("/hosts/1/edit");
    await expect(page.getByTestId("host-form-ci-empty")).toHaveText("Repozitoriylar bog‘lanmagan.");
    await page.goto("/hosts/new");
    await expect(page.getByTestId("host-form-submit")).toBeVisible();
    await expect(page.getByTestId("host-form-ci")).toHaveCount(0);
  });
});

test.describe("CI: лог сборки (#182)", () => {
  const chunk = (text: string, over: Record<string, unknown> = {}) => ({ text, fg: null, bg: null, flags: 0, ...over });
  const line = (text: string, over: Record<string, unknown> = {}) => ({ chunks: [chunk(text)], cut: false, ...over });
  const LOG = {
    status: "failed",
    steps: [],
    available: true,
    truncated: false,
    lines: [
      line("Run npm test"),
      { chunks: [chunk("FAIL ", { fg: 1, flags: 1 }), chunk("src/cart.test.ts")], cut: false },
      line("see https://example.com/report and <b>bold</b>"),
      line("Error: expected 2, got 3", { cut: true }),
      line("npm ERR! Test failed"),
    ],
  };

  async function openLog(page: Page, core: Core) {
    await open(page, core);
    await page.getByTestId("ci-run").first().getByTestId("ci-run-toggle").click();
    await page.getByTestId("ci-job-open").nth(1).click();
    await expect(page.getByTestId("ci-log")).toBeVisible();
  }

  test("щелчок по заданию открывает лог: строки текстом, цвет по номеру, обрезка строки помечена", async ({ page }) => {
    const core = linked({ log: LOG });
    await openLog(page, core);
    expect(core.calls).toContain("log:3:j2");
    await expect(page.getByTestId("ci-log-title")).toHaveText("Yig‘ish jurnali: deploy");
    const lines = page.getByTestId("ci-log-line");
    await expect(lines).toHaveCount(5);
    await expect(lines.nth(1)).toContainText("FAIL src/cart.test.ts");
    // Жирный красный кусок: оформление из таблицы окна.
    const fail = lines.nth(1).locator("span", { hasText: /^FAIL $/ });
    await expect(fail).toHaveCSS("font-weight", "600");
    await expect(fail).toHaveCSS("color", "rgb(224, 108, 117)");
    await expect(lines.nth(3).getByTestId("ci-log-cut")).toHaveText("satr kesilgan");
    await expect(page.getByTestId("ci-log-truncated")).toHaveCount(0);
    // Это не терминал.
    await expect(page.getByTestId("ci-log").locator(".xterm")).toHaveCount(0);
  });

  test("ссылки и разметка в логе — просто текст", async ({ page }) => {
    const core = linked({ log: LOG });
    await openLog(page, core);
    const body = page.getByTestId("ci-log-body");
    await expect(body).toContainText("https://example.com/report and <b>bold</b>");
    await expect(body.locator("a, b")).toHaveCount(0);
  });

  test("номер цвета вне 0–15 и текст цветом фона не ломают и не прячут строку", async ({ page }) => {
    const odd = {
      ...LOG,
      lines: [
        { chunks: [chunk("out of range", { fg: 99, bg: -1 })], cut: false },
        { chunks: [chunk("hidden?", { fg: 2, bg: 2 })], cut: false },
      ],
    };
    const core = linked({ log: odd });
    await openLog(page, core);
    const lines = page.getByTestId("ci-log-line");
    await expect(lines.nth(0)).toContainText("out of range");
    // Тот же текст и у обёртки строки: нужен сам кусок — он внутри, последний.
    const hidden = lines.nth(1).locator("span", { hasText: /^hidden\?$/ }).last();
    const colors = await hidden.evaluate((el) => {
      const style = getComputedStyle(el);
      return [style.color, style.backgroundColor];
    });
    expect(colors[0]).not.toBe(colors[1]);
  });

  test("Ctrl+F ведёт в поиск; Enter и Shift+Enter ходят по совпадениям, Esc очищает", async ({ page }) => {
    const core = linked({ log: LOG });
    await openLog(page, core);
    await page.keyboard.press("Control+KeyF");
    await expect(page.getByTestId("ci-log-search")).toBeFocused();
    await page.keyboard.type("FAIL");
    // Регистр не важен: «FAIL» и «failed».
    await expect(page.getByTestId("ci-log-search-count")).toHaveText("2 tadan 1");
    await expect(page.locator('[data-testid="ci-log-line"][data-found="current"]')).toContainText("FAIL src/cart.test.ts");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("ci-log-search-count")).toHaveText("2 tadan 2");
    await expect(page.locator('[data-testid="ci-log-line"][data-found="current"]')).toContainText("Test failed");
    await page.keyboard.press("Shift+Enter");
    await expect(page.getByTestId("ci-log-search-count")).toHaveText("2 tadan 1");
    // Строки не скрываются: поиск подсвечивает, а не фильтрует.
    await expect(page.getByTestId("ci-log-line")).toHaveCount(5);

    await page.getByTestId("ci-log-search").fill("нет такого");
    await expect(page.getByTestId("ci-log-search-count")).toHaveText("Topilmadi");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("ci-log-search")).toHaveValue("");
  });

  test("показан только хвост лога — об этом сказано", async ({ page }) => {
    const core = linked({ log: { ...LOG, truncated: true } });
    await openLog(page, core);
    await expect(page.getByTestId("ci-log-truncated")).toContainText("faqat oxiri ko‘rsatilgan");
  });

  test("светлый фон без цвета текста: текст тёмный из таблицы окна", async ({ page }) => {
    const core = linked({ log: { ...LOG, lines: [{ chunks: [chunk("PASS", { bg: 7 }), chunk(" ok", { bg: 15, fg: 1 })], cut: false }] } });
    await openLog(page, core);
    const row = page.getByTestId("ci-log-line").first();
    const pass = row.locator("span", { hasText: /^PASS$/ });
    await expect(pass).toHaveCSS("background-color", "rgb(171, 178, 191)");
    await expect(pass).toHaveCSS("color", "rgb(59, 64, 72)");
    // Свой цвет текста не трогаем.
    await expect(row.locator("span", { hasText: /^ ok$/ })).toHaveCSS("color", "rgb(224, 108, 117)");
  });

  test("пропущенное задание: «лога нет», а не «ещё не закончилось»", async ({ page }) => {
    const core = linked({ log: { status: "skipped", available: false, noLog: true, unstyled: false, truncated: false, lines: [], steps: [] } });
    await openLog(page, core);
    await expect(page.getByTestId("ci-log-none")).toHaveText("Bu vazifaning jurnali yo‘q: u bajarilmagan.");
    await expect(page.getByTestId("ci-log-not-yet")).toHaveCount(0);
  });

  test("оформление кончилось на пределе — сказано над логом; слишком большой лог — своя фраза", async ({ page }) => {
    const core = linked({ log: { ...LOG, unstyled: true } });
    await openLog(page, core);
    await expect(page.getByTestId("ci-log-unstyled")).toContainText("bezaksiz ko‘rsatilgan");
    await expect(page.getByTestId("ci-log-line")).toHaveCount(5);

    const big = linked({ logError: "errors.ciLogTooLarge" });
    await openLog(page, big);
    await expect(page.getByTestId("ci-log-error")).toContainText("juda katta");
    await expect(page.getByTestId("ci-log-error")).not.toContainText("errors.");
  });

  test("задание ещё идёт: вместо лога шаги со статусами, поиска нет", async ({ page }) => {
    const running = {
      status: "running",
      available: false,
      truncated: false,
      lines: [],
      steps: [
        { name: "Checkout", status: "success" },
        { name: "<i>Build</i>", status: "running" },
        { name: "Deploy", status: "queued" },
      ],
    };
    const core = linked({ log: running });
    await openLog(page, core);
    const steps = page.getByTestId("ci-log-step");
    await expect(steps).toHaveCount(3);
    await expect(steps.nth(1)).toContainText("<i>Build</i>");
    await expect(steps.nth(1).getByTestId("ci-status")).toHaveAttribute("data-status", "running");
    await expect(page.getByTestId("ci-log-steps")).toContainText("GitHub jurnalni faqat tugagandan keyin beradi");
    await expect(page.getByTestId("ci-log-search")).toHaveCount(0);
    await expect(page.getByTestId("ci-log-body")).toHaveCount(0);

    // «Обновить» спрашивает снова — задание закончилось, лог появился.
    core.log = LOG;
    await page.getByTestId("ci-log-refresh").click();
    await expect(page.getByTestId("ci-log-line")).toHaveCount(5);
  });

  test("отказ виден своей фразой; «К запускам» возвращает список с раскрытым запуском", async ({ page }) => {
    const core = linked({ logError: "errors.ciOffline" });
    await openLog(page, core);
    await expect(page.getByTestId("ci-log-error")).toContainText("CI serveri bilan aloqa yo‘q");
    await expect(page.getByTestId("ci-log-error")).not.toContainText("errors.");
    await page.getByTestId("ci-log-back").click();
    await expect(page.getByTestId("ci-log")).toHaveCount(0);
    await expect(page.getByTestId("ci-run").first().getByTestId("ci-job")).toHaveCount(2);
  });

  test("в панели у терминала лог открывается там же", async ({ page }) => {
    const core = linked({ log: LOG });
    await mockTauriInvoke(page, handlers(core));
    await page.goto("/hosts");
    await page.getByTestId("host-row").getByTestId("host-connect").click();
    await page.getByTestId("ci-toggle").click();
    const panel = page.getByTestId("ci-panel");
    await panel.getByTestId("ci-run").first().getByTestId("ci-run-toggle").click();
    await panel.getByTestId("ci-job-open").first().click();
    await expect(panel.getByTestId("ci-log-line")).toHaveCount(5);
    expect(core.calls).toContain("log:3:j1");
  });
});

test.describe("форма сервера: уход на страницу CI с несохранёнными правками", () => {
  test("без правок — сразу; с правками — «Уйти без сохранения?», «Остаться» оставляет введённое", async ({ page }) => {
    const core = linked();
    await mockTauriInvoke(page, handlers(core));
    await page.goto("/hosts/1/edit");
    const nameInput = page.locator("form input[type=text]").first();
    await expect(nameInput).toHaveValue("ci-host");
    await nameInput.fill("ci-host-2");
    await page.getByTestId("host-form-ci-open").click();

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Saqlamasdan chiqilsinmi?");
    await dialog.getByRole("button", { name: "Qolish" }).click();
    await expect(page.getByTestId("ci-page")).toHaveCount(0);
    await expect(nameInput).toHaveValue("ci-host-2");

    await page.getByTestId("host-form-ci-open").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Chiqish" }).click();
    await expect(page.getByTestId("ci-page")).toBeVisible();
  });
});

test.describe("CI: запуск, перезапуск и отмена (#181)", () => {
  const WRITE = { write: "yes", canStart: true, reason: null };
  const acted = (core: Core) => core.calls.filter((c) => c.startsWith("confirm") || c.startsWith("dismiss") || c.startsWith("prepare"));

  test("токен только читает: кнопок действий нет, сказано почему", async ({ page }) => {
    const core = linked();
    await open(page, core);
    await expect(page.getByTestId("ci-run")).toHaveCount(2);
    await expect(page.getByTestId("ci-actions-readonly")).toContainText("Token yig‘ishlarni faqat o‘qiydi");
    await expect(page.getByTestId("ci-run-actions")).toHaveCount(0);
    await expect(page.getByTestId("ci-action-start")).toHaveCount(0);
  });

  test("кнопки по состоянию запуска: у упавшего — перезапуск и «упавшие», у идущего — только отмена", async ({ page }) => {
    const core = linked({ actions: WRITE, runs: answer([run("102", "running", { finishedAt: null }), run("101", "failed"), run("100", "success")]) });
    await open(page, core);
    const rows = page.getByTestId("ci-run");
    await expect(rows.nth(0).getByTestId("ci-run-number")).toHaveText("#1102");
    await expect(rows.nth(0).getByTestId("ci-action-cancel")).toHaveText("Bekor qilish");
    await expect(rows.nth(0).getByTestId("ci-action-rerun")).toHaveCount(0);
    await expect(rows.nth(1).getByTestId("ci-action-rerun")).toBeVisible();
    await expect(rows.nth(1).getByTestId("ci-action-rerun-failed")).toBeVisible();
    await expect(rows.nth(1).getByTestId("ci-action-cancel")).toHaveCount(0);
    await expect(rows.nth(2).getByTestId("ci-action-rerun")).toBeVisible();
    await expect(rows.nth(2).getByTestId("ci-action-rerun-failed")).toHaveCount(0);
    await expect(page.getByTestId("ci-action-start")).toBeEnabled();
  });

  test("перезапуск: окно из данных ядра, предупреждение о старой выкатке, Enter не подтверждает", async ({ page }) => {
    const core = linked({ actions: WRITE });
    await open(page, core);
    await page.getByTestId("ci-run").first().getByTestId("ci-action-rerun").click();
    expect(core.calls).toContain("prepare:3:rerun:101");

    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Yig‘ish qayta ishga tushirilsinmi?");
    await expect(dialog.getByTestId("ci-confirm-host")).toHaveText("Server: ci-host");
    await expect(dialog.getByTestId("ci-confirm-repo")).toHaveText("Repozitoriy: acme/shop");
    await expect(dialog.getByTestId("ci-confirm-branch")).toHaveText("Tarmoq: main");
    await expect(dialog.getByTestId("ci-confirm-pipeline")).toHaveText("Workflow: deploy.yml");
    await expect(dialog.getByTestId("ci-confirm-run")).toHaveText("Dastlabki ishga tushirish: #1101");
    await expect(dialog.getByTestId("ci-confirm-commit")).toHaveText("Commit: 0123456");
    await expect(dialog.getByTestId("ci-confirm-started")).toBeVisible();
    await expect(dialog.getByTestId("ci-confirm-rerun-warning")).toContainText("eski versiya qaytadi");

    // Фокус на «Отмена»: Enter закрывает окно, действие не выполняется.
    await expect(dialog.getByRole("button", { name: "Bekor qilish", exact: true })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await expect.poll(() => acted(core)).toEqual(["prepare:3:rerun:101", "dismiss:act-1"]);
  });

  test("запуск из чужого форка: метка в списке и «Источник» в подтверждении, имя — только текстом", async ({ page }) => {
    const fork = "<b>evil</b>/shop";
    const core = linked({ actions: WRITE, fork, runs: answer([run("101", "failed", { fork, branch: "patch-1" }), run("100", "success")]) });
    await open(page, core);
    const rows = page.getByTestId("ci-run");
    await expect(rows.nth(0).getByTestId("ci-run-fork")).toHaveText(`${fork} forkidan PR`);
    await expect(rows.nth(1).getByTestId("ci-run-fork")).toHaveCount(0);

    await rows.nth(0).getByTestId("ci-action-rerun").click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog.getByTestId("ci-confirm-source")).toHaveText(`Manba: ${fork} forkidan PR`);
    await expect(dialog.getByTestId("ci-confirm-branch")).toHaveText("Forkdagi tarmoq: main");
    await expect(dialog.locator("b")).toHaveCount(0);
  });

  test("подтверждение выполняет действие один раз и обновляет список; Esc — отказ", async ({ page }) => {
    const core = linked({ actions: WRITE });
    await open(page, core);
    await page.getByTestId("ci-run").first().getByTestId("ci-action-rerun-failed").click();
    await page.keyboard.press("Escape");
    await expect.poll(() => acted(core)).toEqual(["prepare:3:rerunFailed:101", "dismiss:act-1"]);

    core.calls.length = 0;
    await page.getByTestId("ci-run").first().getByTestId("ci-action-rerun-failed").click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Muvaffaqiyatsizlarini qayta ishga tushirish" }).click();
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await expect.poll(() => acted(core)).toEqual(["prepare:3:rerunFailed:101", "confirm:act-1"]);
    await expect.poll(() => core.calls.filter((c) => c === "runs:3").length).toBeGreaterThan(0);
  });

  test("«Запустить»: без исходного запуска и без предупреждения о перезапуске; отмена — красной кнопкой", async ({ page }) => {
    const core = linked({ actions: WRITE, runs: answer([run("102", "running", { finishedAt: null })]) });
    await open(page, core);
    await page.getByTestId("ci-action-start").click();
    expect(core.calls).toContain("prepare:3:start:null");
    let dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Yig‘ish ishga tushirilsinmi?");
    await expect(dialog.getByTestId("ci-confirm-run")).toHaveCount(0);
    await expect(dialog.getByTestId("ci-confirm-rerun-warning")).toHaveCount(0);
    await dialog.getByRole("button", { name: "Bekor qilish", exact: true }).click();

    await page.getByTestId("ci-run").first().getByTestId("ci-action-cancel").click();
    dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Yig‘ish bekor qilinsinmi?");
    // У отмены сборки отказ назван «Не отменять», и фокус на нём.
    await expect(dialog.getByRole("button", { name: "Bekor qilmaslik" })).toBeFocused();
    await dialog.getByRole("button", { name: "Yig‘ishni bekor qilish" }).click();
    await expect.poll(() => core.calls).toContain("confirm:act-1");
  });

  test("нет ветки и workflow у привязки: «Запустить» неактивна, остальное работает", async ({ page }) => {
    const core = linked({ actions: { write: "unknown", canStart: false, reason: null } });
    await open(page, core);
    await expect(page.getByTestId("ci-action-start")).toBeDisabled();
    await expect(page.getByTestId("ci-run").first().getByTestId("ci-action-rerun")).toBeEnabled();
  });

  for (const [code, text] of [
    ["errors.ciConflict", "allaqachon tugagan yoki qayta ishga tushirilgan"],
    ["errors.ciUnprocessable", "so‘rovni qabul qilmadi"],
    ["errors.ciNeedsWrite", "ishga tushirish huquqi yo‘q"],
    ["errors.ciActionExpired", "Tasdiqlash eskirdi"],
  ] as const) {
    test(`отказ действия ${code} виден своей фразой`, async ({ page }) => {
      const core = linked({ actions: WRITE, confirmError: code });
      await open(page, core);
      await page.getByTestId("ci-run").first().getByTestId("ci-action-rerun").click();
      await page.getByRole("alertdialog").getByRole("button", { name: "Qayta ishga tushirish", exact: true }).click();
      await expect(page.getByTestId("ci-action-error")).toContainText(text);
      await expect(page.getByTestId("ci-action-error")).not.toContainText("errors.");
    });
  }

  test("отказ на подготовке: окна нет, причина видна", async ({ page }) => {
    const core = linked({ actions: WRITE, prepareError: "errors.ciNeedsWorkflow" });
    await open(page, core);
    await page.getByTestId("ci-action-start").click();
    await expect(page.getByTestId("ci-action-error")).toContainText("tarmoq va workflow");
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
  });
});

test.describe("CI: уведомления о сборках (#183)", () => {
  test("по умолчанию «только провалы»; выбор сохраняется ключом notify.ci", async ({ page }) => {
    const settings: Record<string, string> = {};
    const core: Core = { calls: [], tokens: [], links: [], runs: answer([]) };
    await mockTauriInvoke(page, {
      ...(handlers(core) as object),
      settings_all: () => settings,
      settings_get: (args: any) => settings[args?.key] ?? null,
      settings_set: (args: any) => {
        settings[args.key] = args.value;
      },
    } as never);
    await page.goto("/settings");
    // Экран настроек открывается на «Аккаунте», список лежит в разделе SSH.
    await page.getByRole("navigation").getByRole("button", { name: "SSH", exact: true }).click();
    const select = page.getByTestId("ci-notify");
    await expect(select).toHaveValue("failures");
    await select.selectOption("off");
    await expect.poll(() => settings["notify.ci"]).toBe("off");
    await select.selectOption("all");
    await expect.poll(() => settings["notify.ci"]).toBe("all");
  });

  test("сборка кончилась при открытой вкладке CI этого сервера — только запись; с другого экрана — всплывашка", async ({ page }) => {
    await open(page, linked());
    await emitTauriEvent(page, "ci://runs", { linkId: 3, ...answer([run("201", "running", { finishedAt: null })]) });
    await emitTauriEvent(page, "ci://runs", { linkId: 3, ...answer([run("201", "failed")]) });
    await expect(page.getByTestId("notify-bell-count")).toHaveText("1");
    await expect(page.getByTestId("notify-toast")).toHaveCount(0);

    await page.getByTestId("ci-back").click();
    await expect(page.getByTestId("host-row")).toBeVisible();
    await emitTauriEvent(page, "ci://runs", { linkId: 3, ...answer([run("202", "running", { finishedAt: null })]) });
    await emitTauriEvent(page, "ci://runs", { linkId: 3, ...answer([run("202", "failed")]) });
    await expect(page.getByTestId("notify-toast")).toHaveCount(1);
    await expect(page.getByTestId("notify-toast")).toHaveAttribute("data-kind", "ciFailed");
  });
});
