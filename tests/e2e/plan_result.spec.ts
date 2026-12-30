import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke, emitTauriEvent } from "./helpers";

/**
 * Итоги планов агента: компактно в углу, а не карточкой на пол-экрана.
 * Успех — одна строка со счётчиком, исчезает сама. Остановка — держится до
 * «Понятно», по одной.
 */
const BASE = {
  hosts_list: () => [],
  groups_list: () => [],
  snippets_list: () => [],
  settings_all: () => ({}),
  settings_get: () => null,
  ssh_active_sessions: () => [],
  agent_plans_pending: () => [],
  logs_dir: () => "/home/tester/.local/state/darwaza/log",
  agent_log_list: () => [],
};

type Step = { title: string; outcome: "done" | "failed" | "blocked" | "notRun"; exitCode: number | null };

function done(planId: string, host: string, titles: string[], unattended = false) {
  return {
    planId,
    host,
    status: "completed",
    steps: titles.map((title): Step => ({ title, outcome: "done", exitCode: 0 })),
    reason: null,
    done: titles.length,
    total: titles.length,
    unattended,
  };
}

function stopped(planId: string, host: string, steps: Step[], reason: string | null = null) {
  return {
    planId,
    host,
    status: "stopped",
    steps,
    reason,
    done: steps.filter((s) => s.outcome === "done").length,
    total: steps.length,
    unattended: false,
  };
}

const FAILED_STEPS: Step[] = [
  { title: "nginx -t", outcome: "done", exitCode: 0 },
  { title: "systemctl reload nginx", outcome: "failed", exitCode: 3 },
  { title: "systemctl status nginx", outcome: "notRun", exitCode: null },
];

const result = (page: Page, report: unknown) => emitTauriEvent(page, "agent://plan_result", report);

test("успех — одна строка; шаги открывает «Подробнее», и раскрытая строка сама не исчезает", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(page, done("plan-complete", "web-1.prod", ["nginx -t", "systemctl reload nginx"]));

  const strip = page.getByTestId("plan-result-done");
  await expect(strip).toContainText("Reja bajarildi · web-1.prod · qadamlar: 2");
  // Шагов в строке нет, пока их не попросили.
  await expect(strip).not.toContainText("nginx -t");
  // Успех — не окно с вопросом: остановки на экране нет.
  await expect(page.getByTestId("plan-result-dialog")).toHaveCount(0);

  await page.getByTestId("plan-result-done-details").click();
  await expect(page.getByTestId("plan-result-done-steps")).toContainText("systemctl reload nginx");
  // Раскрытую строку читают: через время показа она на месте.
  await page.mouse.move(0, 0);
  await page.waitForTimeout(4500);
  await expect(strip).toBeVisible();

  await page.getByTestId("plan-result-done-close").click();
  await expect(strip).toHaveCount(0);
});

test("успехи подряд — одна строка со счётчиком, а не стопка; исчезает сама", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(page, done("p1", "web-1.prod", ["uptime"]));
  await result(page, done("p2", "web-2.prod", ["uptime"]));
  await result(page, done("p3", "db-primary", ["pg_isready"]));

  const strip = page.getByTestId("plan-result-done");
  await expect(strip).toHaveCount(1);
  // Серверов три — названо их число, а не один «последний».
  await expect(strip).toContainText("Bajarilgan rejalar: 3 · serverlar: 3");
  // Указатель в стороне: строку никто не держит.
  await page.mouse.move(0, 0);
  await expect(strip).toHaveCount(0, { timeout: 10_000 });
});

test("остановка на запрещённом шаге: компактно, причина одной строкой, шаги по «Подробнее»; сама не исчезает; Esc ведёт к следующей", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(
    page,
    stopped(
      "plan-stopped",
      "web-1.prod",
      [
        { title: "nginx -t", outcome: "done", exitCode: 0 },
        { title: "mkfs.ext4 /dev/sdb", outcome: "blocked", exitCode: null },
        { title: "systemctl status nginx", outcome: "notRun", exitCode: null },
      ],
      "Execution stopped at the blocked step",
    ),
  );
  // Успех, пришедший рядом, остановку не вытесняет и исчезает отдельно от неё.
  await result(page, done("plan-ok", "web-2.prod", ["uptime"]));

  const dialog = page.getByTestId("plan-result-dialog");
  await expect(dialog).toContainText("Taqiqlangan qadamda to'xtatildi");
  await expect(dialog).not.toContainText("Xatoda to'xtatildi");
  await expect(page.getByTestId("plan-result-reason")).toHaveText("Execution stopped at the blocked step");
  await expect(page.getByTestId("plan-result-progress")).toContainText("1/3");
  await expect(page.getByTestId("plan-result-steps")).toHaveCount(0);

  await page.getByTestId("plan-result-details").click();
  const steps = page.getByTestId("plan-result-steps");
  await expect(steps).toContainText("mkfs.ext4 /dev/sdb");
  await expect(steps).toContainText("Siyosat taqiqlaydi");
  await expect(steps).toContainText("Bajarilmagan");

  // Строка об успехе ушла сама, остановка осталась.
  await page.mouse.move(0, 0);
  await expect(page.getByTestId("plan-result-done")).toHaveCount(0, { timeout: 10_000 });
  await expect(dialog).toBeVisible();

  await result(page, stopped("plan-next", "db-primary", FAILED_STEPS));
  // Закрыть итог можно, когда он пробыл на экране первые мгновения.
  await expect(page.getByTestId("plan-result-dismiss")).toBeEnabled();
  // Esc вне карточки итог не закрывает: это знак об ошибке, а не окно.
  // После щелчка по «Подробнее» фокус остался на этой кнопке внутри карточки —
  // сначала уводим его, иначе Esc законно закрыл бы итог.
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await expect.poll(() => page.evaluate(() => document.activeElement === document.body)).toBe(true);
  await page.keyboard.press("Escape");
  await expect(dialog).toContainText("web-1.prod");
  await page.getByTestId("plan-result-dismiss").focus();
  await page.keyboard.press("Escape");
  await expect(dialog).toContainText("db-primary");
  // Следующая остановка открывается свёрнутой.
  await expect(page.getByTestId("plan-result-steps")).toHaveCount(0);
});

test("остановка на ошибке шага не названа запретом и показывает, сколько успели", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(page, stopped("plan-failed", "web-1.prod", FAILED_STEPS));

  const dialog = page.getByTestId("plan-result-dialog");
  await expect(dialog).toContainText("Xatoda to'xtatildi");
  await expect(dialog).not.toContainText("Taqiqlangan qadamda to'xtatildi");
  await expect(page.getByTestId("plan-result-progress")).toContainText("1/3");
  await page.getByTestId("plan-result-details").click();
  await expect(dialog).toContainText("Bajarishda xato (kod 3)");
  await expect(dialog).toContainText("Bajarilmagan");
});

test("несколько остановок — одна карточка с числом ждущих и ссылкой на журнал", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(page, stopped("s1", "web-1.prod", FAILED_STEPS));
  await result(page, stopped("s2", "web-2.prod", FAILED_STEPS));
  await result(page, stopped("s3", "db-primary", FAILED_STEPS));

  await expect(page.getByTestId("plan-result-dialog")).toHaveCount(1);
  await expect(page.getByTestId("plan-result-dialog")).toContainText("web-1.prod");
  await expect(page.getByTestId("plan-result-more")).toContainText("Ko‘rilishi kutilayotganlar yana: 2.");

  await page.getByTestId("plan-result-journal").click();
  await expect(page).toHaveURL(/\/logs$/);
  await expect(page.getByTestId("logs-section")).toBeVisible();
  // Переход в журнал остановку не закрывает: её ещё не отметили прочитанной.
  await expect(page.getByTestId("plan-result-dialog")).toContainText("web-1.prod");
});

test("длинный план экран не закрывает: свёрнутая остановка невысока, раскрытая — ограничена и прокручивается", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  const many: Step[] = Array.from({ length: 40 }, (_, i) => ({
    title: `step-${i + 1} --with a rather long argument list /srv/app/releases/2026-12-23/current`,
    outcome: i < 20 ? "done" : i === 20 ? "failed" : "notRun",
    exitCode: i < 20 ? 0 : i === 20 ? 1 : null,
  }));
  await result(page, stopped("plan-long", "web-1.prod", many, "x".repeat(300)));

  const dialog = page.getByTestId("plan-result-dialog");
  const viewport = page.viewportSize()!;
  const collapsed = (await dialog.boundingBox())!;
  expect(collapsed.height).toBeLessThan(160);

  await page.getByTestId("plan-result-details").click();
  await expect(page.getByTestId("plan-result-steps")).toBeVisible();
  const open = (await dialog.boundingBox())!;
  expect(open.height).toBeLessThan(viewport.height * 0.6);
  expect(open.y).toBeGreaterThanOrEqual(0);
  // Все сорок шагов на месте — в своей прокрутке.
  await expect(page.getByTestId("plan-result-step-title")).toHaveCount(40);
  const scrolls = await page.getByTestId("plan-result-steps").evaluate((el) => el.scrollHeight > el.clientHeight);
  expect(scrolls).toBe(true);
});

test("двойной щелчок по «Понятно» закрывает только первую остановку; следующая остаётся непрочитанной на экране", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  // Остановки одной высоты: кнопка остаётся на том же месте.
  await result(page, stopped("plan-a", "web-1.prod", FAILED_STEPS));
  await result(page, stopped("plan-b", "db-primary", FAILED_STEPS));

  const dialog = page.getByTestId("plan-result-dialog");
  const dismiss = page.getByTestId("plan-result-dismiss");
  await expect(dialog).toContainText("web-1.prod");
  await expect(dismiss).toBeEnabled();
  await dismiss.dblclick({ delay: 80 });

  // Между остановками карточка на миг убрана: второй щелчок пришёлся в пустое
  // место, и следующая осталась на экране.
  await expect(dialog).toContainText("db-primary");
  await expect(dismiss).toBeEnabled();
  await dismiss.click();
  await expect(dialog).toHaveCount(0);
});

// ── Планы, прошедшие без вопроса (под «доверием на время») ─────────────────

const SUMMARY = { count: 3, since: "2026-12-23T09:15:00Z", hosts: ["db-primary", "web-1.prod"], afterId: 40 };
const EMPTY = { count: 0, since: null, hosts: [], afterId: 43 };

test("успех без вопроса назван так прямо — и в одиночной строке, и в счётчике", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(page, done("u1", "web-1.prod", ["uptime"], true));
  const strip = page.getByTestId("plan-result-done");
  await expect(strip).toContainText("Reja so‘ramasdan bajarildi · web-1.prod · qadamlar: 1");

  await result(page, done("u2", "web-1.prod", ["uptime"]));
  // Сервер один — назван по имени; из двух планов без вопроса прошёл один.
  await expect(strip).toContainText("Bajarilgan rejalar: 2 · web-1.prod · so‘ramasdan: 1");
});

test("счётчик «без вопроса» сам не исчезает, Esc его не трогает; просмотр в журнале сбрасывает его", async ({ page }) => {
  const calls: string[] = [];
  let seen = false;
  await mockTauriInvoke(page, {
    ...BASE,
    agent_unattended_summary: () => (seen ? EMPTY : SUMMARY),
    agent_unattended_mark_seen: (args: any) => {
      calls.push(`seen:${args.upToId}`);
      seen = true;
      return EMPTY;
    },
    // Непросмотренные от отметки вперёд, старые первыми.
    agent_unattended_list: () => {
      calls.push("list");
      return [
        { id: 41, at: "2026-12-23T09:15:00Z", host: "web-1.prod", action: "trusted", detail: "доверие на время · df -h", outcome: "ok", exitCode: null, note: null },
        // Старый вид: замысел внутри detail, в note — служебная фраза ядра.
        { id: 42, at: "2026-12-23T09:20:00Z", host: "web-1.prod", action: "trusted", detail: "доверие на время · uptime · Посмотреть нагрузку", outcome: "ok", exitCode: null, note: "доверие на время: окна подтверждения не было" },
        // Новый вид записи: шаги в detail, замысел агента — отдельно в note.
        { id: 43, at: "2026-12-23T09:40:00Z", host: "db-primary", action: "trusted", detail: "доверие на время · pg_isready", outcome: "ok", exitCode: null, note: "Проверить, жива ли база" },
      ];
    },
    agent_log_list: () => [],
  });
  await page.goto("/hosts");

  // Счётчик пришёл из базы при запуске, а не из событий этого окна.
  const counter = page.getByTestId("unattended-counter");
  await expect(counter).toContainText("agent 3 marta so‘ramasdan harakat qildi");
  await expect(counter).toContainText("2 ta serverda");

  // Строка об успехе рядом исчезает сама; счётчик — нет, и Esc его не трогает.
  await result(page, done("u1", "db-primary", ["pg_isready"], true));
  await page.mouse.move(0, 0);
  await expect(page.getByTestId("plan-result-done")).toHaveCount(0, { timeout: 10_000 });
  await page.getByTestId("unattended-open").focus();
  await page.keyboard.press("Escape");
  await expect(counter).toBeVisible();
  expect(calls).toEqual([]);

  // Новое событие от ядра меняет число без перечитывания.
  await emitTauriEvent(page, "agent://unattended_changed", { ...SUMMARY, count: 4 });
  await expect(counter).toContainText("agent 4 marta so‘ramasdan harakat qildi");

  // Просмотр: журнал открыт на этих записях, и только после этого отметка сдвинута.
  await page.getByTestId("unattended-open").click();
  await expect(page).toHaveURL(/\/logs$/);
  const list = page.getByTestId("logs-unattended");
  await expect(list).toContainText("So‘ramasdan o‘tgan: 3");
  // Замысел в записи — слова агента: об этом сказано.
  await expect(page.getByTestId("logs-unattended-agent-words")).toBeVisible();
  // У записи нового вида замысел стоит отдельной строкой с подписью, а
  // служебная фраза ядра из старой записи замыслом не названа.
  const intents = page.getByTestId("logs-unattended-intent");
  await expect(intents).toHaveCount(1);
  await expect(intents).toContainText("Maqsad, agentning so‘zlari bilan:");
  await expect(intents).toContainText("Проверить, жива ли база");
  await expect(page.getByTestId("logs-unattended-row")).toHaveCount(3);
  await expect(list).toContainText("df -h");
  // Отметка — ровно до последней показанной записи и только после списка.
  await expect.poll(() => calls).toEqual(["list", "seen:43"]);
  await expect(counter).toHaveCount(0);
});

test("раздел журнала открыт без просьбы: непросмотренное показывается только по кнопке", async ({ page }) => {
  const calls: string[] = [];
  await mockTauriInvoke(page, {
    ...BASE,
    agent_unattended_summary: () => SUMMARY,
    agent_unattended_mark_seen: (args: any) => {
      calls.push(`seen:${args.upToId}`);
      // Показали не всё: остальное осталось в счётчике.
      return { ...SUMMARY, count: 2, afterId: 41 };
    },
    agent_unattended_list: () => [
      { id: 41, at: "2026-12-23T09:15:00Z", host: "web-1.prod", action: "trusted", detail: "доверие на время · df -h", outcome: "ok", exitCode: null, note: null },
    ],
    agent_log_list: () => [],
  });
  // Прежний адрес раздела настроек ведёт на экран «Журналы».
  await page.goto("/settings?section=reports");
  await expect(page).toHaveURL(/\/logs$/);
  await expect(page.getByTestId("logs-unattended-pending")).toContainText("3");
  // Открытый раздел сам отметку не сдвигает: человека у экрана может не быть.
  await page.waitForTimeout(1000);
  expect(calls).toEqual([]);
  await expect(page.getByTestId("unattended-counter")).toBeVisible();

  await page.getByTestId("logs-unattended-show").click();
  await expect.poll(() => calls).toEqual(["seen:41"]);
  await expect(page.getByTestId("logs-unattended-row")).toHaveCount(1);
  // Непоказанное не отмечено: счётчик и строка с кнопкой остались с новым числом.
  await expect(page.getByTestId("unattended-counter")).toContainText("gent 2 marta so‘ramasdan harakat qildi");
  await expect(page.getByTestId("logs-unattended-pending")).toContainText("2");
});

test("крестик у остановки — то же, что «Понятно»: закрывает её и показывает следующую", async ({ page }) => {
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(page, stopped("s1", "web-1.prod", FAILED_STEPS));
  await result(page, stopped("s2", "web-2.prod", FAILED_STEPS));

  const dialog = page.getByTestId("plan-result-dialog");
  await expect(dialog).toContainText("web-1.prod");
  // Замок общий с «Понятно»: только что появившуюся остановку крестик не закрывает.
  await expect(page.getByTestId("plan-result-close")).toBeEnabled();
  await page.getByTestId("plan-result-close").click();
  await expect(dialog).toContainText("web-2.prod");
  await expect(page.getByTestId("plan-result-close")).toBeEnabled();
  await page.getByTestId("plan-result-close").click();
  await expect(dialog).toHaveCount(0);
});

test("крестик прячет счётчик «без вопроса», но не сбрасывает: новое действие возвращает его со всем числом, перезапуск — тоже", async ({ page }) => {
  const calls: string[] = [];
  await mockTauriInvoke(page, {
    ...BASE,
    agent_unattended_summary: () => SUMMARY,
    agent_unattended_mark_seen: (args: any) => {
      calls.push(`seen:${args.upToId}`);
      return EMPTY;
    },
  });
  await page.goto("/hosts");
  const counter = page.getByTestId("unattended-counter");
  await expect(counter).toContainText("agent 3 marta so‘ramasdan harakat qildi");
  // Окно в углу одно — кнопка всё равно есть.
  await expect(page.getByTestId("corner-close-all")).toBeVisible();

  await page.getByTestId("unattended-hide").click();
  await expect(counter).toHaveCount(0);
  await expect(page.getByTestId("corner-close-all")).toHaveCount(0);

  // Ещё одно действие без вопроса: строка вернулась, и в ней все непросмотренные, а не одно новое.
  await emitTauriEvent(page, "agent://unattended_changed", { ...SUMMARY, count: 4 });
  await expect(counter).toContainText("agent 4 marta so‘ramasdan harakat qildi");

  await page.getByTestId("unattended-hide").click();
  await expect(counter).toHaveCount(0);
  // Скрытие живёт только в памяти окна.
  await page.reload();
  await expect(counter).toContainText("agent 3 marta so‘ramasdan harakat qildi");
  // Просмотренным ничего не отмечено.
  expect(calls).toEqual([]);
});

test("«Закрыть всё» и Alt+X убирают из угла успехи, остановки и счётчик; счётчик при этом не сброшен", async ({ page }) => {
  const calls: string[] = [];
  await mockTauriInvoke(page, {
    ...BASE,
    agent_unattended_summary: () => SUMMARY,
    agent_unattended_mark_seen: (args: any) => {
      calls.push(`seen:${args.upToId}`);
      return EMPTY;
    },
  });
  await page.goto("/hosts");
  const counter = page.getByTestId("unattended-counter");
  const dialog = page.getByTestId("plan-result-dialog");
  await expect(counter).toBeVisible();

  await result(page, stopped("s1", "web-1.prod", FAILED_STEPS));
  await result(page, stopped("s2", "web-2.prod", FAILED_STEPS));
  await expect(dialog).toContainText("web-1.prod");
  await expect(page.getByTestId("corner-close-all")).toContainText("Hammasini yopish");
  // Остановка пробыла на экране срок замка — теперь её можно закрыть и общей кнопкой.
  await expect(page.getByTestId("plan-result-dismiss")).toBeEnabled();
  await page.getByTestId("corner-close-all").click();
  await expect(dialog).toHaveCount(0);
  await expect(counter).toHaveCount(0);
  await expect(page.getByTestId("corner-close-all")).toHaveCount(0);

  // То же с клавиатуры, откуда угодно.
  await emitTauriEvent(page, "agent://unattended_changed", { ...SUMMARY, count: 4 });
  await result(page, stopped("s3", "db-primary", FAILED_STEPS));
  await expect(dialog).toContainText("db-primary");
  await expect(page.getByTestId("plan-result-dismiss")).toBeEnabled();
  await page.keyboard.press("Alt+KeyX");
  await expect(dialog).toHaveCount(0);
  await expect(counter).toHaveCount(0);
  expect(calls).toEqual([]);
});

test("пауза между остановками: «Закрыть всё» не пропадает и не прыгает, а остановку, которой ещё не видно, не закрывает", async ({ page }) => {
  await page.clock.install({ time: new Date("2026-12-27T10:00:00Z") });
  await mockTauriInvoke(page, BASE);
  await page.goto("/hosts");
  await result(page, stopped("s1", "web-1.prod", FAILED_STEPS));
  await result(page, stopped("s2", "db-primary", FAILED_STEPS));
  // Уходящая карточка ещё на экране, но уже `inert`.
  const card = page.locator('[data-testid="plan-result-dialog"]:not([inert])');
  const button = page.getByTestId("corner-close-all");
  const dismiss = card.getByTestId("plan-result-dismiss");
  await expect(card).toContainText("web-1.prod");
  await expect(dismiss).toHaveAttribute("aria-disabled", "false");
  const at = await button.boundingBox();
  expect(at).not.toBeNull();

  // Часы стоят: пауза длится, пока их не двинут.
  await page.clock.pauseAt(new Date("2026-12-27T11:00:00Z"));
  await dismiss.press("Enter");
  await expect(page.getByTestId("result-gap")).toHaveCount(1);
  await expect(card).toHaveCount(0);
  await expect(button).toBeVisible();
  expect(await button.boundingBox()).toEqual(at);
  await page.keyboard.press("Alt+KeyX");

  // Пауза кончилась: вторая остановка на месте, а замок на ней ещё заперт.
  await page.clock.runFor(600);
  await expect(card).toContainText("db-primary");
  expect(await button.boundingBox()).toEqual(at);
  await page.keyboard.press("Alt+KeyX");
  await expect(card).toContainText("db-primary");

  await page.clock.runFor(1500);
  await expect(dismiss).toHaveAttribute("aria-disabled", "false");
  await page.keyboard.press("Alt+KeyX");
  await expect(card).toHaveCount(0);
  await expect(button).toHaveCount(0);
});

test("«Закрыть всё» над обеими стопками: первой уходит нижняя строка, последними — всплывашки", async ({ page }) => {
  await page.clock.install({ time: new Date("2026-12-27T10:00:00Z") });
  await mockTauriInvoke(page, { ...BASE, agent_unattended_summary: () => SUMMARY });
  await page.goto("/hosts");
  await expect(page.getByTestId("unattended-counter")).toBeVisible();
  // Часы стоят: уходящее ждёт на экране, пока их не двинут.
  await page.clock.pauseAt(new Date("2026-12-27T11:00:00Z"));
  await result(page, done("p1", "web-1.prod", ["uptime"]));
  await emitTauriEvent(page, "transfer:progress", {
    id: "a", kind: "upload", name: "a.tar", transferred: 1, total: 10, status: "FAILED", error: "errors.unexpected",
  });
  await expect(page.getByTestId("plan-result-done")).toBeVisible();
  await expect(page.getByTestId("notify-toast")).toBeVisible();

  await page.keyboard.press("Alt+KeyX");
  const delayOf = (id: string) =>
    page.locator(`[data-testid="${id}"][inert]`).evaluate((el) => el.getAnimations()[0]?.effect?.getTiming().delay);
  expect(await delayOf("unattended-counter")).toBe(0);
  expect(await delayOf("plan-result-done")).toBe(40);
  expect(await delayOf("notify-toast")).toBe(80);

  await page.clock.runFor(400);
  await expect(page.getByTestId("unattended-counter")).toHaveCount(0);
  await expect(page.getByTestId("plan-result-done")).toHaveCount(0);
  await expect(page.getByTestId("notify-toast")).toHaveCount(0);
});
