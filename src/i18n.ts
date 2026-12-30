import { createI18n } from "vue-i18n";
import uz from "./locales/uz";
import ru from "./locales/ru";
import en from "./locales/en";
import kk from "./locales/kk";
import ky from "./locales/ky";
import tr from "./locales/tr";
import { settingsApi } from "./api/settings";

/**
 * Коды языков — ISO 639-1. Для киргизского это `ky`: `kg` в TASKS.md
 * это код страны (Кыргызстан), а не языка.
 */
export type Locale = "uz" | "ru" | "en" | "kk" | "ky" | "tr";

const stored = localStorage.getItem("locale") as Locale | null;
const defaultLocale: Locale = stored ?? "uz";

export const i18n = createI18n({
  legacy: false,
  locale: defaultLocale,
  fallbackLocale: "en",
  messages: { uz, ru, en, kk, ky, tr },
});

/**
 * Язык нужен и ядру: системные уведомления (#319) оно составляет само и берёт
 * язык из настройки `app.locale`. Без этой записи уведомления шли бы на
 * английском при любом языке окна.
 */
function tellCore(locale: Locale) {
  settingsApi.set("app.locale", locale).catch((e: unknown) => {
    console.error("[i18n] язык не записан в настройки, уведомления останутся на прежнем:", e);
  });
}

export function setLocale(locale: Locale) {
  i18n.global.locale.value = locale;
  localStorage.setItem("locale", locale);
  tellCore(locale);
}

// При запуске: язык мог быть выбран до появления этой настройки.
tellCore(defaultLocale);
