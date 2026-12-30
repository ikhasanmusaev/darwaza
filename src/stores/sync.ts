import { defineStore } from "pinia";
import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { errorText } from "../lib/errors";

/** Что вышло за проход синхронизации. */
export interface SyncReport {
  received: number;
  sent: number;
  conflicts: number;
  failed: string[];
  cursor: number;
  /** Удаления с сервера, задержанные предохранителем (#275); 0 — нет. */
  heldDeletes: number;
  /** Сработал предел кругов или страниц: работа не закончена (последняя ошибка — errors.syncLimitReached). */
  limitHit: boolean;
  /** Записей неизвестного этой версии вида в проходе. */
  unknownKind: number;
  /** Записей, вернувшихся после своего неотправленного удаления (#316). */
  restored: number;
}

/** Запись вернулась: её изменили на другом устройстве, пока своё удаление не уехало. */
export interface RestoredNotice {
  /** `groups`, `hosts`, `identities`, `snippets`, `port_forwards`, `known_hosts`. */
  kind: string;
  /** Имя записи; пусто, если у вида имени нет. */
  name: string;
  /** Unix-секунды. */
  at: number;
}

export interface AccountStatus {
  endpoint: string;
  email: string | null;
  signedIn: boolean;
  pending: number;
  lastError: string | null;
  /** Когда последний проход удался, Unix-секунды; `null` — ещё не было (#232). */
  lastSyncAt: number | null;
  cursor: number;
  /**
   * Сколько удалений с сервера ждут согласия человека (#275). Сервер прислал
   * разом удаление большинства записей — проход остановлен, ничего не стёрто.
   */
  heldDeletes: number;
  /**
   * Правки со старой версии Darwaza, которые это устройство не приняло.
   * Держатся, пока запись не придёт в новом формате или сообщение не закроют.
   */
  oldVersionEdits: OldVersionEdit[];
  /**
   * Прочие записи, не принятые с сервера или не отправленные, в том числе
   * фоновыми проходами. Держатся, пока запись не пройдёт или не закроют.
   */
  refusedRecords: RefusedRecord[];
  /**
   * Сколько записей из `refusedRecords` лишь ждут своего сервера
   * (`errors.syncRecordWaiting`): это не отказ, считаются отдельно.
   */
  refusedWaiting: number;
  /** В списке не все отказы: самые старые отброшены (предел 200). */
  refusedTruncated: boolean;
  /** Сколько отказов могла вызвать подмена; их закрывает только человек. */
  refusedAlerts: number;
  /** Записей вида, которого эта версия не знает: «обновите приложение». */
  unknownKindRecords: number;
}

/** Непринятая или неотправленная запись; `name` бывает пустым. */
export interface RefusedRecord {
  code:
    | "errors.syncRecordTampered"
    | "errors.syncRecordRollback"
    | "errors.syncRecordTooLarge"
    | "errors.syncRecordFailed"
    | "errors.syncHostKeyMismatch"
    | "errors.syncHostKeyForgotten"
    | "errors.syncRecordUnknownToServer"
    | "errors.syncRecordWaiting";
  kind: OldVersionEdit["kind"];
  syncId: string;
  name: string;
  direction: "in" | "out";
  /**
   * `recreate` — сервер хранит версию ниже нашей, отсюда не исправить: совет —
   * удалить запись и завести заново. Иначе `null`.
   */
  remedy: "recreate" | null;
  /**
   * У нас неотправленная правка, а сервер хранит то, за что не может
   * поручиться (подмену или откат): можно «Перезаписать своей версией» через
   * `overwriteRefusedRecord`. Что сервер хранит вместо нашей правки, пропадёт у
   * всех устройств без копии.
   */
  canOverwrite: boolean;
  /**
   * «Закрыть» эту строку уберёт. `false` у ожидающих (`errors.syncRecordWaiting`)
   * и отложенных «сервер не знает запись»: они уходят сами или действием над
   * записью («Завести заново», удаление).
   */
  dismissible: boolean;
}

/** Непринятая правка: `code` — ключ локали, `name` — название записи. */
/** Запись, которую сервер считает удалённой, а здесь она ещё есть (#302). */
export interface RestorableRecord {
  kind: string;
  id: string;
  /** Название из локальной копии; у видов без названия `null`. */
  name: string | null;
  /** Версия надгробия на сервере. */
  revision: number;
}

export interface OldVersionEdit {
  code: "errors.syncOldVersionEdit";
  kind: "groups" | "hosts" | "identities" | "snippets" | "port_forwards" | "known_hosts";
  syncId: string;
  name: string;
  /** Можно перезаписать серверную версию своей: `overwriteOldVersionEdit`. */
  canOverwrite: boolean;
}

const STATE_EVENT = "sync://state";

/**
 * Аккаунт и синхронизация (#190-195).
 *
 * Всё здесь устроено так, чтобы **отсутствие аккаунта не мешало работать**.
 * Приложение было локальным и остаётся им: не вошёл — ничего не сломалось,
 * сервер недоступен — ничего не сломалось. Поэтому ошибки складываются в
 * поле, которое показывается ненавязчиво, и ни одна из них не перекрывает
 * работу с хостами.
 */
export const useSyncStore = defineStore("sync", () => {
  const status = ref<AccountStatus | null>(null);
  const busy = ref(false);
  const error = ref<string | null>(null);
  /**
   * Сырой код ядра (`errors.…`), с которого началась `error`; `null`, если
   * ошибки нет или это не код. Окно сравнивает по коду, а не по переведённому
   * тексту, который зависит от языка.
   */
  const errorCode = ref<string | null>(null);
  const lastReport = ref<SyncReport | null>(null);
  /** Синхронизация по расписанию. По умолчанию включена. */
  const auto = ref(true);

  /** Записать ошибку: и текст для показа, и код для сравнения. */
  function fail(e: unknown) {
    const raw = e instanceof Error ? e.message : String(e);
    errorCode.value = raw.startsWith("errors.") ? raw : null;
    error.value = errorText(e);
  }

  /**
   * Следить за состоянием: Rust сообщает после каждого прохода, удался он или
   * нет, так что подвал не опрашивает его по таймеру (#232).
   */
  async function subscribe(): Promise<UnlistenFn> {
    await refresh();
    return listen<AccountStatus>(STATE_EVENT, (e) => {
      status.value = e.payload;
    });
  }

  async function refresh(): Promise<void> {
    try {
      status.value = await invoke<AccountStatus>("sync_status");
      auto.value = (await invoke<string | null>("settings_get", { key: "sync.auto" })) !== "0";
    } catch (e) {
      // Молча: недоступное состояние синхронизации — не повод ломать
      // настройки целиком.
      fail(e);
    }
  }

  async function setAuto(value: boolean): Promise<void> {
    // Записываем "0"/"1", а не булево: настройки хранятся строками, и
    // отсутствие ключа должно означать «включено».
    await invoke("settings_set", { key: "sync.auto", value: value ? "1" : "0" });
    auto.value = value;
  }

  /** Список вернувшихся записей; остаётся, пока человек не закроет (`clearRestored`). */
  async function restoredList(): Promise<RestoredNotice[]> {
    return invoke<RestoredNotice[]>("sync_restored_list");
  }

  async function clearRestored(): Promise<void> {
    await invoke("sync_restored_clear");
  }

  async function setEndpoint(url: string): Promise<void> {
    error.value = null;
    errorCode.value = null;
    try {
      await invoke("sync_set_endpoint", { url });
      await refresh();
    } catch (e) {
      fail(e);
    }
  }

  /**
   * Завести аккаунт. Возвращает ключ восстановления (#180c).
   *
   * Ключ выпускается **вместе с аккаунтом**, а не когда-нибудь потом:
   * отложенный ключ не выпускают никогда, а без него у забытого пароля нет
   * запасного входа вовсе — сброса по почте здесь не существует.
   */
  async function register(email: string, password: string): Promise<string | null> {
    if (busy.value) return null;
    busy.value = true;
    error.value = null;
    errorCode.value = null;
    try {
      const key = await invoke<string>("sync_register", { email, password });
      await refresh();
      return key;
    } catch (e) {
      fail(e);
      return null;
    } finally {
      busy.value = false;
    }
  }

  async function login(
    email: string,
    password: string,
    totpCode?: string,
  ): Promise<boolean> {
    return run(() =>
      invoke("sync_login", { email, password, totpCode: totpCode || null }),
    );
  }

  async function logout(): Promise<boolean> {
    return run(() => invoke("sync_logout"));
  }

  /**
   * Выпустить или перевыпустить ключ восстановления (#180c).
   *
   * Возвращает сам ключ — показать его человеку нужно **один раз**, второго
   * раза не будет: на сервере лежит только обёртка, открыть которую без
   * ключа нельзя. Перевыпуск отзывает прежнюю бумажку, поэтому и требует
   * пароль, а не только открытую сессию.
   */
  async function issueRecoveryKey(password: string, totpCode?: string): Promise<string | null> {
    if (busy.value) return null;
    busy.value = true;
    error.value = null;
    errorCode.value = null;
    try {
      return await invoke<string>("sync_recovery_issue", { password, totpCode: totpCode || null });
    } catch (e) {
      fail(e);
      return null;
    } finally {
      busy.value = false;
    }
  }

  /**
   * Восстановить доступ ключом с бумаги (#180c).
   *
   * Возвращает **новый** ключ: прежний перестаёт работать в тот же момент,
   * когда начинает работать новый пароль. Все сессии отозваны, поэтому после
   * этого нужно войти заново — это не сбой, а условие восстановления.
   */
  async function recover(
    email: string,
    recoveryKey: string,
    newPassword: string,
  ): Promise<string | null> {
    if (busy.value) return null;
    busy.value = true;
    error.value = null;
    errorCode.value = null;
    try {
      const next = await invoke<string>("sync_recover", {
        email,
        recoveryKey,
        newPassword,
      });
      await refresh();
      return next;
    } catch (e) {
      fail(e);
      return null;
    } finally {
      busy.value = false;
    }
  }

  async function syncNow(): Promise<boolean> {
    if (busy.value) return false;
    busy.value = true;
    error.value = null;
    errorCode.value = null;
    try {
      lastReport.value = await invoke<SyncReport>("sync_now");
      await refresh();
      return true;
    } catch (e) {
      // Отмена выходом из аккаунта — не ошибка: показывать нечего.
      const raw = e instanceof Error ? e.message : String(e);
      if (raw !== "errors.syncCancelled") fail(e);
      await refresh();
      return false;
    } finally {
      busy.value = false;
    }
  }

  /**
   * Согласиться на задержанные удаления (#275) и сразу применить их проходом.
   * Отказ — просто не вызывать: записи остаются, проход стоит до решения.
   */
  /** Что можно вернуть из задержанных удалений (#302). */
  async function restorable(): Promise<RestorableRecord[]> {
    try {
      return await invoke<RestorableRecord[]>("sync_restorable");
    } catch (e) {
      fail(e);
      return [];
    }
  }

  /**
   * Вернуть запись, удалённую на сервере: она уйдёт живой со следующим
   * проходом. Без копии здесь ядро отвечает `errors.syncNoLocalCopy`.
   */
  async function restore(kind: string, id: string): Promise<boolean> {
    try {
      await invoke("sync_restore", { kind, syncId: id });
    } catch (e) {
      fail(e);
      return false;
    }
    return true;
  }

  async function allowMassDelete(): Promise<boolean> {
    if (busy.value) return false;
    try {
      await invoke("sync_allow_mass_delete");
    } catch (e) {
      fail(e);
      return false;
    }
    return syncNow();
  }

  /** Закрыть сообщение о непринятых правках; состояние придёт событием. */
  async function dismissOldVersionEdits(): Promise<void> {
    try {
      await invoke("sync_dismiss_old_version_edits");
    } catch (e) {
      fail(e);
    }
  }

  /**
   * Перезаписать правку со старой версии своей и сразу отправить. Только по
   * согласию человека: правка с другого устройства пропадёт у всех без копии.
   */
  async function overwriteOldVersionEdit(edit: OldVersionEdit): Promise<boolean> {
    if (busy.value) return false;
    try {
      await invoke("sync_overwrite_old_version_edit", { kind: edit.kind, syncId: edit.syncId });
    } catch (e) {
      fail(e);
      return false;
    }
    return syncNow();
  }

  /**
   * «Завести заново»: запись, которую сервер не знает, получает новый
   * идентификатор и версию 1, ссылающиеся на неё записи перепривязываются;
   * затем сразу отправка.
   */
  async function recreateRefusedRecord(record: RefusedRecord): Promise<boolean> {
    if (busy.value) return false;
    try {
      await invoke<string>("sync_recreate_record", { kind: record.kind, syncId: record.syncId });
    } catch (e) {
      fail(e);
      return false;
    }
    return syncNow();
  }

  /**
   * Перезаписать серверную версию своей и сразу отправить. Только по согласию
   * человека: что сервер хранит вместо нашей правки, пропадёт у всех устройств.
   */
  async function overwriteRefusedRecord(record: RefusedRecord): Promise<boolean> {
    if (busy.value) return false;
    try {
      await invoke("sync_overwrite_refused_record", { kind: record.kind, syncId: record.syncId });
    } catch (e) {
      fail(e);
      return false;
    }
    return syncNow();
  }

  /** Закрыть сообщение о непринятых и неотправленных записях. */
  async function dismissRefusedRecords(): Promise<void> {
    try {
      await invoke("sync_dismiss_refused_records");
    } catch (e) {
      fail(e);
    }
  }

  /** Общая обёртка: занятость, ошибка, обновление состояния. */
  async function run(action: () => Promise<unknown>): Promise<boolean> {
    if (busy.value) return false;
    busy.value = true;
    error.value = null;
    errorCode.value = null;
    try {
      await action();
      await refresh();
      return true;
    } catch (e) {
      fail(e);
      return false;
    } finally {
      busy.value = false;
    }
  }

  return {
    status,
    auto,
    setAuto,
    busy,
    error,
    errorCode,
    lastReport,
    dismissOldVersionEdits,
    overwriteOldVersionEdit,
    dismissRefusedRecords,
    overwriteRefusedRecord,
    recreateRefusedRecord,
    refresh,
    subscribe,
    restoredList,
    clearRestored,
    setEndpoint,
    register,
    login,
    logout,
    issueRecoveryKey,
    recover,
    syncNow,
    allowMassDelete,
    restorable,
    restore,
  };
});
