import { test, expect } from "@playwright/test";

/**
 * Переключение языка живёт в Settings → Ko'rinish (раньше дропдаун был в сайдбаре,
 * его убрали при чистке сайдбара — тест ходил по несуществующему элементу).
 */
test.describe("S9 — i18n language switch", () => {
  test("switch between uz, ru, en", async ({ page }) => {
    await page.goto("/settings");
    await page.getByRole("button", { name: "Ko'rinish", exact: true }).click();

    const sidebar = page.getByRole("complementary");
    const select = page.getByTestId("language-select");

    // Default is uz
    await expect(sidebar.getByRole("button", { name: "Hostlar", exact: true })).toBeVisible();

    // Switch to Russian
    await select.selectOption("ru");
    await expect(sidebar.getByRole("button", { name: "Хосты", exact: true })).toBeVisible();

    // Switch to English
    await select.selectOption("en");
    await expect(sidebar.getByRole("button", { name: "Hosts", exact: true })).toBeVisible();

    // Switch back to Uzbek
    await select.selectOption("uz");
    await expect(sidebar.getByRole("button", { name: "Hostlar", exact: true })).toBeVisible();

    // Языки, добавленные в #170
    await select.selectOption("kk");
    await expect(sidebar.getByRole("button", { name: "Хосттар", exact: true })).toBeVisible();

    await select.selectOption("ky");
    await expect(sidebar.getByRole("button", { name: "Хосттор", exact: true })).toBeVisible();

    await select.selectOption("tr");
    await expect(sidebar.getByRole("button", { name: "Sunucular", exact: true })).toBeVisible();

    // Язык переживает перезагрузку (хранится в localStorage)
    await select.selectOption("ru");
    await page.reload();
    await expect(sidebar.getByRole("button", { name: "Хосты", exact: true })).toBeVisible();
  });
});

test("подпись режима внизу сайдбара не обрезается ни на одном языке", async ({ page }) => {
  // Длинное «Локальный режим · синхронизация выключена» раньше не
  // переносилось и уходило за край сайдбара.
  // Язык меняется в настройках, без перезагрузок: страница грузится один раз.
  // Прежние двенадцать загрузок подряд не укладывались в время теста на
  // медленной машине, хотя сама проверка проходила.
  await page.goto("/settings");
  await page.getByRole("button", { name: "Ko'rinish", exact: true }).click();
  const sidebar = page.getByRole("complementary");
  const select = page.getByTestId("language-select");
  const status = page.getByTestId("local-mode-status");
  // Раздел «Хосты» на каждом языке: по нему видно, что язык уже сменился.
  const hosts: Record<string, string> = {
    uz: "Hostlar",
    ru: "Хосты",
    en: "Hosts",
    kk: "Хосттар",
    ky: "Хосттор",
    tr: "Sunucular",
  };
  for (const [locale, name] of Object.entries(hosts)) {
    await select.selectOption(locale);
    await expect(sidebar.getByRole("button", { name, exact: true })).toBeVisible();
    await expect(status).toBeVisible();
    const clipped = await status.evaluate((el) => {
      const side = el.closest("aside")!.getBoundingClientRect();
      const r = el.getBoundingClientRect();
      return r.right > side.right + 0.5 || el.scrollWidth > el.clientWidth + 0.5;
    });
    expect(clipped, locale).toBe(false);
  }
});
