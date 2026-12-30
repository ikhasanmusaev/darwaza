import { test, expect, type Page } from "@playwright/test";
import { mockTauriInvoke } from "./helpers";

/**
 * Разделы настроек: поля не слипаются, подсказки переносятся и не уходят за
 * край карточки — во всех шести локалях (в uz и kk строки длиннее).
 */
const LOCALES = ["ru", "en", "uz", "kk", "ky", "tr"];

async function open(page: Page, locale: string, section: string) {
  await page.addInitScript((l: string) => window.localStorage.setItem("locale", l), locale);
  // Узкое окно: то, что не переносится, упирается в край раньше.
  await page.setViewportSize({ width: 900, height: 900 });
  await mockTauriInvoke(page, {
    hosts_list: () => [], groups_list: () => [], snippets_list: () => [], identities_list: () => [],
    settings_all: () => ({}), settings_get: () => null, ssh_active_sessions: () => [],
    master_status: () => ({ enabled: false, unlocked: false, lockoutSecondsLeft: 0, failedAttempts: 0, minLength: 12 }),
  } as never);
  await page.goto(`/settings?section=${section}`);
}

/** Что в видимых карточках раздела вылезает за правый край или обрезано. */
async function overflowing(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    const cards = Array.from(document.querySelectorAll<HTMLElement>("main section")).filter(
      (card) => card.offsetParent !== null,
    );
    for (const card of cards) {
      const edge = card.getBoundingClientRect().right;
      for (const el of Array.from(card.querySelectorAll<HTMLElement>("p, label, span, h3, h4, select, input, button"))) {
        if (el.offsetParent === null) continue;
        // Имена файлов и подобное обрезаются многоточием нарочно.
        if (el.closest(".truncate")) continue;
        const text = (el.textContent ?? "").trim().slice(0, 40);
        if (el.getBoundingClientRect().right > edge + 1) out.push(`за краем: ${el.tagName} «${text}»`);
        else if (el.tagName === "P" && el.scrollWidth > el.clientWidth + 1) out.push(`обрезано: «${text}»`);
      }
    }
    return out;
  });
}

for (const locale of LOCALES) {
  test(`«Внешний вид» (${locale}): флажок вкладок не приклеен к «Языку», подсказка переносится`, async ({ page }) => {
    await open(page, locale, "appearance");
    const select = page.getByTestId("language-select");
    const checkbox = page.getByTestId("restore-tabs");
    await expect(checkbox).toBeVisible();
    const gap = (await checkbox.boundingBox())!.y - ((await select.boundingBox())!.y + (await select.boundingBox())!.height);
    expect(gap).toBeGreaterThanOrEqual(12);

    // Подсказка длиннее строки — значит, занимает больше одной строки, а не обрезана.
    const hint = page.getByTestId("restore-tabs-hint");
    const lines = await hint.evaluate((el) => el.getBoundingClientRect().height / parseFloat(getComputedStyle(el).lineHeight));
    expect(lines).toBeGreaterThan(1.5);
    expect(await overflowing(page)).toEqual([]);
  });

  // Только разделы самой страницы настроек: в «Безопасности» и «Отчётах» есть
  // списки и таблицы со своей прокруткой, к ним эта мерка не подходит.
  for (const section of ["ssh", "terminal", "about"]) {
    test(`настройки, раздел ${section} (${locale}): ничего не уходит за край карточки`, async ({ page }) => {
      await open(page, locale, section);
      await expect(page.locator("main section:visible").first()).toBeVisible();
      expect(await overflowing(page)).toEqual([]);
    });
  }
}
