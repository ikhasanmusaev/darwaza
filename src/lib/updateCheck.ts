import { onBeforeUnmount, onMounted, ref } from "vue";
import { useSettingsStore } from "../stores/settings";
import { centerLocked, pushNote } from "./notifyCenter";

/**
 * Проверка обновлений раз в сутки.
 *
 * Только сообщает: запись в центре уведомлений ведёт в «О программе», а
 * скачивает и ставит обновление человек своей кнопкой. Запрос тот же, что у
 * кнопки (`plugins.updater.endpoints`): система, архитектура и версия.
 *
 * Сети может не быть, и это не ошибка: человеку о неудаче не говорим.
 */

/** Настройка: `"0"` — не проверять. По умолчанию включено. */
export const UPDATE_AUTO_KEY = "update.auto";
/** Когда проверка прошла в последний раз, мс. До первой — когда о ней предупредили. */
const CHECKED_KEY = "update.checked_at";
/** О какой версии и когда уже сказала всплывашка: `0.3.1 1767000000000`. */
const NOTIFIED_KEY = "update.notified";

const DAY_MS = 24 * 60 * 60_000;
/** Непоставленное обновление напоминает о себе раз в неделю. */
const REMIND_MS = 7 * DAY_MS;
/** Не при самом запуске: сначала окно, вкладки и вопросы. */
const FIRST_MS = 2 * 60_000;
const TICK_MS = 60 * 60_000;
const TIMEOUT_MS = 15_000;

/**
 * Умеет ли эта установка заменить себя сама. Пакеты deb и rpm (и сборка без
 * пакета, как на Arch) обновляет менеджер пакетов: сервер обновлений отдаёт для
 * Linux только AppImage, и установка кончилась бы ошибкой. Для Windows там
 * только установщик exe: поверх msi он поставил бы вторую копию программы.
 */
export async function installsItself(): Promise<boolean> {
  const { getBundleType } = await import("@tauri-apps/api/app");
  const type = (await getBundleType()) as string | null;
  return type !== null && ["appimage", "nsis", "app"].includes(type);
}

export const downloadPage = (locale: string) => `https://darwaza.uz/${locale}/#downloads`;

/** Версия, о которой известно, что она новее нашей. */
export const availableVersion = ref<string | null>(null);

/**
 * Версия пришла из сети и до скачивания подписью не проверена: в окно попадают
 * только цифры и точки, а не текст, похожий на адрес или совет.
 */
export const isPlainVersion = (version: string) => /^\d{1,4}\.\d{1,4}\.\d{1,4}$/.test(version);

/** Прошло ли `period` с `since`. Часы перевели назад — считаем, что прошло. */
function passed(since: number, period: number): boolean {
  const age = Date.now() - since;
  return !Number.isFinite(age) || age < 0 || age >= period;
}

export async function autoCheckForUpdate(): Promise<void> {
  const settings = useSettingsStore();
  await settings.ensureLoaded();
  // Настройки не прочитались — не знаем, разрешена ли проверка.
  if (!settings.initialized || settings.get(UPDATE_AUTO_KEY) === "0") return;
  // Заперто: запись пропала бы. Проверим после отпирания.
  if (centerLocked.value) return;

  const checkedAt = settings.get(CHECKED_KEY);
  // Первый запрос не уходит молча: сначала говорим о нём и ждём сутки, чтобы
  // человек успел выключить.
  if (!checkedAt) {
    // Сначала запись, потом сообщение: не сохранилось — не говорим, иначе оно
    // возвращалось бы каждый час и после каждого запуска.
    await settings.set(CHECKED_KEY, String(Date.now()));
    const told = pushNote({
      kind: "updateNotice",
      group: "app",
      level: "info",
      sticky: true,
      title: { key: "notify.updateNotice" },
      body: { key: "notify.updateNoticeHint" },
      go: { path: "/settings?section=about", spot: "update-auto" },
    });
    // Заперли как раз в этот миг: предупредим после отпирания.
    if (!told) await settings.remove(CHECKED_KEY);
    return;
  }
  if (!passed(Number(checkedAt), DAY_MS)) return;

  const { check } = await import("@tauri-apps/plugin-updater");
  const update = await check({ timeout: TIMEOUT_MS });
  await settings.set(CHECKED_KEY, String(Date.now()));
  if (!update) return;
  const version = update.version;
  await update.close();
  if (!isPlainVersion(version)) return;
  availableVersion.value = version;

  const [toldVersion, toldAt] = (settings.get(NOTIFIED_KEY) ?? "").split(" ");
  const toast = toldVersion !== version || passed(Number(toldAt), REMIND_MS);
  const note = pushNote({
    kind: "updateAvailable",
    group: "app",
    level: "info",
    toast,
    sticky: true,
    title: { key: "notify.updateAvailable", params: { version } },
    body: { key: "notify.updateHint" },
    go: { path: "/settings?section=about", spot: "check-updates" },
  });
  if (note?.shown) await settings.set(NOTIFIED_KEY, `${version} ${Date.now()}`);
}

/** Подключается один раз, из Layout. */
export function useUpdateCheck() {
  let first: ReturnType<typeof setTimeout> | undefined;
  let next: ReturnType<typeof setInterval> | undefined;
  const run = () => {
    autoCheckForUpdate().catch((e) => console.warn("[updater] проверка не удалась:", e));
  };
  onMounted(() => {
    first = setTimeout(run, FIRST_MS);
    next = setInterval(run, TICK_MS);
  });
  onBeforeUnmount(() => {
    clearTimeout(first);
    clearInterval(next);
  });
}
