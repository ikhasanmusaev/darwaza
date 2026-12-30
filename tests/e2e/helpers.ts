import type { Page } from "@playwright/test";
import { WHATS_NEW_SHOWN_KEY, WHATS_NEW_VERSION } from "../../src/lib/whatsNewVersion";

/**
 * Мокает Tauri `invoke()` для Playwright-тестов, запущенных через Vite dev (не tauri dev).
 * Создаёт `window.__TAURI_INTERNALS__.invoke`, который проксирует вызовы в Node через
 * `page.exposeFunction('__mockInvoke', ...)`.
 *
 * Пример:
 * ```ts
 * await mockTauriInvoke(page, {
 *   'hosts_list': () => [{ id: 1, name: 'test', hostname: '1.2.3.4', port: 22, username: 'root', authMethod: 'password' }],
 *   'identities_create': (args) => ({ id: 1, ...args.data }),
 * });
 * ```
 *
 * Дополнительно поднимается событийная часть Tauri (`transformCallback` +
 * `plugin:event|listen`). Без неё `listen()` падал с
 * `transformCallback is not a function`, приложение не получало ни одного
 * `session:*` события, и тесты не могли проверить ничего, что зависит от
 * статуса сессии. Отправка события из теста — `emitTauriEvent`.
 */
/**
 * Ответы ядра, которые нужны любому экрану и одинаковы почти во всех тестах:
 * доверия агенту нет, папок для него не названо, сборку агент не заменял, системные уведомления никуда не уходят. Тест, которому важно другое,
 * задаёт свой обработчик — он сильнее.
 */
const DEFAULT_HANDLERS: Record<string, (args?: unknown) => unknown> = {
  agent_trust_list: () => [],
  agent_trust_dirs_get: () => [],
  agent_replaced_get: () => null,
  // Список sudo в настройках сервера: предупреждать не о чем.
  agent_sudo_list_check: () => [],
  // Системное уведомление о событии центра уведомлений: в тестах уходит в никуда.
  attention_event: () => null,
  // «Обзор» сервера читает своё: последний аудит, каталог мер, последний итог сверки.
  audit_last: () => null,
  protect_catalog: () => [],
  // Цифры быстрого открытия в библиотеке: подключений за неделю не было.
  hosts_popular: () => [],
  traces_findings: () => ({ full: null, plain: null }),
  // «Защита» спрашивает ленту уязвимостей: по умолчанию ключей подписи нет, и о ленте окно не говорит нигде.
  feed_status: () => ({
    enabled: true,
    keysPresent: false,
    state: "none",
    issuedAt: null,
    expiresAt: null,
    items: 0,
    sources: [],
  }),
  feed_refresh: () => "skipped",
  feed_host_result: () => null,
  feed_told: () => null,
};

/** Ответ `traces_findings`: итог лежит на месте своего вида, полного или обычного. */
export function tracesLast(...results: unknown[]) {
  const last: { full: unknown; plain: unknown } = { full: null, plain: null };
  for (const result of results as ({ full: boolean } | null)[]) {
    if (result) last[result.full ? "full" : "plain"] = result;
  }
  return last;
}

/** Текущие ответы ядра для страницы: повторный вызов меняет их, а не регистрирует всё заново. */
const MOCKS = new WeakMap<Page, { handlers: Record<string, (args?: unknown) => unknown> }>();

/** Страницы, где окно «Что нового» должно показаться само, как после обновления. */
const FRESH_UPDATE = new WeakSet<Page>();

/**
 * Обычно тесты идут так, будто «Что нового» этой версии человек уже видел:
 * иначе окно вставало бы поверх каждого экрана. Тест самого окна зовёт это
 * ДО `mockTauriInvoke`.
 */
export function showWhatsNewOnStart(page: Page) {
  FRESH_UPDATE.add(page);
}

/** Страницы, где работает ежедневная проверка обновлений. */
const DAILY_UPDATE = new WeakSet<Page>();

/**
 * Обычно она в тестах выключена: тест, который двигает часы на минуты вперёд,
 * иначе получал бы её записи поверх своих. Её собственный тест зовёт это ДО
 * `mockTauriInvoke`.
 */
export function withDailyUpdateCheck(page: Page) {
  DAILY_UPDATE.add(page);
}

export async function mockTauriInvoke(
  page: Page,
  handlers: Record<string, (args?: unknown) => unknown>,
) {
  // Тест открывает экран второй раз с другим ядром: `exposeFunction` с тем же
  // именем упал бы, поэтому подменяем только ответы.
  const known = MOCKS.get(page);
  if (known) {
    known.handlers = handlers;
    return;
  }
  const box = { handlers };
  MOCKS.set(page, box);
  // Экспонируем Node-функцию, которую браузер сможет вызывать
  await page.exposeFunction(
    "__mockInvoke",
    async (cmd: string, args?: unknown) => {
      const handlers = box.handlers;
      // Панели файлов читают папку через `sftp_list_counted` ({ entries, hidden }).
      // Тест, которому скрытые записи не важны, задаёт только `sftp_list`.
      if (cmd === "sftp_list_counted" && !handlers[cmd] && handlers.sftp_list) {
        return { entries: await handlers.sftp_list(args), hidden: 0 };
      }
      const handler = handlers[cmd] ?? DEFAULT_HANDLERS[cmd];
      if (!handler) {
        throw new Error(`[mockTauriInvoke] No handler registered for: ${cmd}`);
      }
      if (cmd === "settings_all" && !DAILY_UPDATE.has(page)) {
        return { "update.auto": "0", ...((await handler(args)) as Record<string, string>) };
      }
      return handler(args);
    },
  );

  if (!FRESH_UPDATE.has(page)) {
    await page.addInitScript(
      ([key, version]) => localStorage.setItem(key, version),
      [WHATS_NEW_SHOWN_KEY, WHATS_NEW_VERSION] as const,
    );
  }

  // В inject-скрипте подменяем Tauri runtime
  await page.addInitScript(() => {
    const w = window as any;
    w.__TAURI_CALLBACKS__ = {};
    w.__TAURI_EVENT_LISTENERS__ = {};
    let callbackId = 0;

    w.__TAURI_INTERNALS__ = {
      // Настоящий Tauri отдаёт метки текущего окна и webview; без них
      // getCurrentWebview() падает, и подписка на события ОС не встаёт.
      metadata: {
        currentWindow: { label: "main" },
        currentWebview: { label: "main" },
      },
      transformCallback: (callback: (payload: unknown) => void) => {
        const id = ++callbackId;
        w.__TAURI_CALLBACKS__[id] = callback;
        return id;
      },
      invoke: (cmd: string, args?: any) => {
        // Событийный плагин обслуживаем локально: до backend он не доходит.
        if (cmd === "plugin:event|listen") {
          const list = (w.__TAURI_EVENT_LISTENERS__[args.event] ??= []);
          list.push(args.handler);
          return Promise.resolve(args.handler);
        }
        if (cmd === "plugin:event|unlisten") {
          const list = w.__TAURI_EVENT_LISTENERS__[args.event] ?? [];
          const idx = list.indexOf(args.eventId);
          if (idx >= 0) list.splice(idx, 1);
          return Promise.resolve();
        }
        return w.__mockInvoke(cmd, args);
      },
    };

    /** Доставить событие всем подписчикам — форма payload как у настоящего Tauri. */
    w.__emitTauriEvent = (event: string, payload: unknown) => {
      for (const id of w.__TAURI_EVENT_LISTENERS__[event] ?? []) {
        w.__TAURI_CALLBACKS__[id]?.({ event, id, payload });
      }
    };
  });
}

/** Отправить Tauri-событие в приложение из теста. */
export async function emitTauriEvent(
  page: Page,
  event: string,
  payload: unknown,
) {
  await page.evaluate(
    ([e, p]) => (window as any).__emitTauriEvent(e, p),
    [event, payload] as const,
  );
}
