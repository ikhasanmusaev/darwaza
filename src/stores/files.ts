import { defineStore } from "pinia";
import { ref } from "vue";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { sftpApi } from "../api/sftp";
import { localFsApi } from "../api/localfs";
import { listenSessionEvents } from "../lib/eventBus";
import { errorText } from "../lib/errors";
import { useSessionsStore } from "./sessions";
import { useTransfersStore } from "./transfers";
import { noteEarlyStatus, takeEarlyStatus } from "./early_status";
import type { RemoveReport, TreeEndpoint, TreeStat } from "../api/transfers";
import type { FileProps, Preview } from "../api/sftp";
import { useConflictsStore } from "./conflicts";
import { planTransfers } from "../lib/transferPlan";
import { nextSelection } from "../lib/selection";
import { addedPaths, carrySelection } from "../lib/listDiff";
import { beginReconnect } from "../lib/sessionAlias";

/**
 * Экран SFTP: две панели, в каждой — компьютер или любой сервер (#sftp-screen).
 *
 * Сервер открывается через уже живую вкладку терминала этого хоста, если она
 * есть, иначе отдельным соединением «только для файлов» (без оболочки).
 */
export type Side = "left" | "right";

export interface FileEntry {
  name: string;
  path: string;
  kind: "dir" | "file" | "symlink" | "other";
  size: number;
  modified: number | null;
  /** Unix-режим вместе с типом; на Windows у локальных записей null. */
  permissions?: number | null;
  /** Имя владельца, если известно, иначе номер; null или нет поля — прочерк. */
  owner?: string | null;
  group?: string | null;
}

export type Source = { kind: "local" } | { kind: "host"; hostId: number };

interface Pane {
  source: Source | null;
  /** Сессия, через которую идёт SFTP; у локальной стороны её нет. */
  sessionId: string | null;
  path: string;
  entries: FileEntry[];
  /**
   * Сколько записей папки сервер прислал с недопустимым именем (`/`, пустое,
   * нулевой байт): ядро в `entries` их не кладёт. Пересчитывается при каждой
   * загрузке списка, у локальной стороны всегда 0, при ошибке открытия — 0.
   */
  hidden: number;
  loading: boolean;
  connecting: boolean;
  /**
   * Соединение оборвалось, идёт переподключение (#134): список остаётся на
   * экране, действия с сервером ждут.
   */
  reconnecting: boolean;
  /**
   * Соединение потеряно, и автоматические попытки кончились (#134): `error` —
   * про это, показывать «Переподключить». Обычная ошибка списка (нет прав,
   * нет пути) при живом соединении его не ставит.
   */
  connectionLost: boolean;
  /** Соединение закрыл человек (вкладкой или отключением): само не поднимаем. */
  closedByPerson: boolean;
  error: string | null;
  /**
   * Ошибка правки (папка, имя, удаление). Отдельно от `error`: та заменяет
   * список, а после неудачной правки список обновляется и стёр бы её.
   */
  opError: string | null;
  /** Последняя щёлкнутая запись: от неё диапазон Shift, её переименовываем. */
  selected: FileEntry | null;
  /** Все выбранные (Ctrl/⌘ и Shift): их передаём и удаляем. */
  picked: FileEntry[];
  /**
   * Пути записей, появившихся при последнем обновлении той же папки
   * (скопировали, загрузили, создали). Панель подсвечивает их и прокручивает
   * к ним. При переходе в другую папку пусто.
   */
  added: string[];
  /** Растёт с каждым обновлением, где что-то добавилось: по нему панель замечает новое. */
  addedSeq: number;
  /** Файлы открыты от имени root (#262): `sessionId` — канал `sftp-server` под sudo. */
  root: boolean;
  /** Обычное соединение, поверх которого открыт root-канал. */
  rootParent: string | null;
  /**
   * `sudo` на этом сервере просит пароль: прошлый `openAsRoot` отказал именно
   * поэтому. Вид по этому признаку спрашивает пароль, а не сравнивает тексты
   * ошибок.
   */
  needsRootPassword: boolean;
}

function emptyPane(): Pane {
  return {
    source: null,
    sessionId: null,
    path: "",
    entries: [],
    hidden: 0,
    loading: false,
    connecting: false,
    reconnecting: false,
    connectionLost: false,
    closedByPerson: false,
    error: null,
    opError: null,
    selected: null,
    picked: [],
    added: [],
    addedSeq: 0,
    root: false,
    rootParent: null,
    needsRootPassword: false,
  };
}

const other = (side: Side): Side => (side === "left" ? "right" : "left");

/** Код отказа `sftp_root_open`, означающий «нужен пароль sudo». */
const ROOT_PASSWORD_REQUIRED = "errors.rootSftpPasswordRequired";

/** Сырой код ошибки от backend — до перевода в текст. */
const codeOf = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/** Объединить путь на сервере с именем. */
function joinRemote(dir: string, name: string): string {
  return dir === "/" ? `/${name}` : `${dir.replace(/\/+$/, "")}/${name}`;
}

/** Сколько ждём готовности своего соединения для файлов (с учётом вопросов человеку). */
const CONNECT_WAIT_MS = 180_000;

export const useFilesStore = defineStore("files", () => {
  const left = ref<Pane>(emptyPane());
  const right = ref<Pane>(emptyPane());
  /** Что тащим между панелями. */
  const dragging = ref<{ side: Side; entries: FileEntry[] } | null>(null);

  /** Свои соединения «только для файлов»: hostId → sessionId. */
  const owned = new Map<number, string>();
  /** Ожидающие готовности: sessionId → колбэки. */
  const waiting = new Map<string, { ok: () => void; fail: (e: string) => void }>();
  let unlisten: UnlistenFn | null = null;

  const pane = (side: Side) => (side === "left" ? left.value : right.value);

  async function init() {
    if (unlisten) return;
    unlisten = await listenSessionEvents({
      onStatus: ({ sessionId, status, error, reason }) => {
        const w = waiting.get(sessionId);
        if (w) {
          if (status === "CONNECTED") {
            waiting.delete(sessionId);
            w.ok();
          } else if (status === "FAILED" || status === "CLOSED") {
            waiting.delete(sessionId);
            w.fail(error ?? "");
          }
          return;
        }
        // Ожидания ещё нет: `sessionFor` ждёт ответа `connect`, а быстрый отказ
        // мог прийти раньше. Помним — он посмотрит.
        // События живых вкладок терминала сюда не нужны: их запись ведёт sessions.
        if (!useSessionsStore().sessions.some((t) => t.sessionId === sessionId)) {
          noteEarlyStatus(sessionId, status, error);
        }
        // Соединение под панелью оборвалось само (не мы его закрыли: своё
        // закрытое уже убрано из `owned`).
        if (status === "FAILED") {
          void reconnectLost(sessionId);
        } else if (status === "CLOSED") {
          // Причину называет ядро: человек (вкладка, «отключить») и оболочка,
          // завершившаяся сама (`exit`, Ctrl+D), — панель показывает «закрыто»
          // и «Переподключить», сама не подключается. Только обрыв лечится сам.
          if (reason === "person" || reason === "shell") markClosedByPerson(sessionId);
          else void reconnectLost(sessionId);
        }
      },
    });
    // Левая панель по умолчанию — свой компьютер.
    if (!left.value.source) await setSource("left", { kind: "local" });
  }

  /**
   * Соединение для хоста: живая вкладка или отдельное «для файлов». `byUser` —
   * сервер выбрал человек, а не переподключение после обрыва.
   */
  async function sessionFor(hostId: number, byUser = true): Promise<string> {
    const tab = useSessionsStore().sessions.find(
      (s) => s.hostId === hostId && s.status === "CONNECTED",
    );
    if (tab) return tab.sessionId;
    const known = owned.get(hostId);
    if (known) return known;

    const { sessionId } = await sftpApi.connect(hostId, byUser);
    owned.set(hostId, sessionId);
    try {
      await new Promise<void>((ok, fail) => {
        // Исход мог прийти раньше ответа `connect`: ни слушатель, ни панель
        // не знали эту сессию, и без этой проверки ожидание не кончилось бы.
        const early = takeEarlyStatus(sessionId);
        if (early?.status === "CONNECTED") return ok();
        if (early?.status === "FAILED" || early?.status === "CLOSED") {
          return fail(new Error(early.error ?? ""));
        }
        // Предел ожидания: вопрос о ключе сервера и пароль ждут человека,
        // поэтому срок длинный, но не вечный.
        const timer = setTimeout(() => {
          waiting.delete(sessionId);
          void sftpApi.disconnect(sessionId).catch(() => undefined);
          fail(new Error("errors.sshTimedOut"));
        }, CONNECT_WAIT_MS);
        waiting.set(sessionId, {
          ok: () => {
            clearTimeout(timer);
            ok();
          },
          fail: (e) => {
            clearTimeout(timer);
            fail(new Error(e));
          },
        });
      });
    } catch (e) {
      // Мёртвую запись убираем: повторный выбор сервера откроет новое соединение.
      if (owned.get(hostId) === sessionId) owned.delete(hostId);
      throw e;
    }
    return sessionId;
  }

  /** Панели, стоявшие на закрытом человеком соединении: кнопка вместо переподключения. */
  function markClosedByPerson(sessionId: string) {
    for (const s of ["left", "right"] as Side[]) {
      const p = pane(s);
      if (p.source?.kind !== "host" || p.root || p.sessionId !== sessionId) continue;
      p.connectionLost = true;
      p.closedByPerson = true;
      p.error = null;
    }
    for (const [hostId, id] of owned) if (id === sessionId) owned.delete(hostId);
  }

  /**
   * Повторять сами — только когда не достучались до сервера. Отказ входа,
   * отклонённый ключ сервера, отменённый вопрос повтором не лечатся: три
   * неверных входа за несколько секунд — это fail2ban, а ещё это приучает
   * нажимать «принять».
   */
  const RETRYABLE = new Set([
    "errors.sshUnreachable",
    "errors.sshRefused",
    "errors.sshDnsFailed",
    "errors.sshTimedOut",
  ]);
  const retryable = (e: unknown) =>
    RETRYABLE.has(e instanceof Error ? e.message : String(e));

  /** Сколько раз и с какими паузами пробуем вернуть соединение (#134). */
  const RECONNECT_DELAYS_MS = [0, 2_000, 5_000];
  const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
  /** Идущие переподключения: старый id → результат. */
  const reconnects = new Map<string, Promise<string>>();

  /**
   * Соединение под панелью оборвалось: подключаемся заново тем же путём, что
   * и в первый раз (`sessionFor`: живая вкладка хоста, иначе свой канал со
   * всеми способами входа, как у терминала), и возвращаем панели список.
   * Ожидающие передачи дожидаются исхода (`liveSession`), прерванные
   * докачиваются (`transfers.resumeAfterReconnect`).
   */
  async function reconnectLost(lostId: string): Promise<void> {
    if (reconnects.has(lostId)) return;
    const sides = (["left", "right"] as Side[]).filter((s) => {
      const p = pane(s);
      return p.source?.kind === "host" && !p.root && p.sessionId === lostId;
    });
    if (sides.length === 0) return;
    const hostId = (pane(sides[0]).source as { hostId: number }).hostId;

    // Прежний свой канал мёртв: убираем, чтобы `sessionFor` открыл новый.
    if (owned.get(hostId) === lostId) {
      owned.delete(hostId);
      void sftpApi.disconnect(lostId).catch(() => undefined);
    }
    // Передачи, шедшие в момент обрыва, запоминаем до того, как они упадут.
    useTransfersStore().noteSessionLost(lostId);
    for (const s of sides) {
      const p = pane(s);
      p.reconnecting = true;
      p.connectionLost = false;
      p.closedByPerson = false;
      p.error = null;
    }

    const attempt = (async () => {
      let last: unknown = null;
      for (const delay of RECONNECT_DELAYS_MS) {
        if (delay) await sleep(delay);
        // Все панели, ради которых шли, закрыли или сменили источник — хватит.
        if (!sides.some((s) => pane(s).sessionId === lostId)) throw new Error("cancelled");
        try {
          return await sessionFor(hostId, false);
        } catch (e) {
          last = e;
          if (!retryable(e)) break;
        }
      }
      throw last instanceof Error ? last : new Error(codeOf(last));
    })();
    reconnects.set(lostId, attempt);
    beginReconnect(lostId, attempt);

    try {
      const fresh = await attempt;
      for (const s of sides) {
        const p = pane(s);
        if (p.sessionId !== lostId) continue;
        p.sessionId = fresh;
        p.reconnecting = false;
        p.connectionLost = false;
        p.closedByPerson = false;
        await reload(s);
      }
      releaseUnused();
      void useTransfersStore().resumeAfterReconnect(lostId);
    } catch (e) {
      for (const s of sides) {
        const p = pane(s);
        if (p.sessionId !== lostId) continue;
        p.reconnecting = false;
        p.connectionLost = true;
        p.error = errorText(e);
      }
      releaseUnused();
    } finally {
      reconnects.delete(lostId);
    }
  }

  /** Подключиться заново вручную, когда автоматические попытки кончились. */
  async function reconnect(side: Side): Promise<void> {
    const p = pane(side);
    // Живое соединение не трогаем: кнопка нужна только после потери.
    if (p.source?.kind !== "host" || p.reconnecting || !p.connectionLost || !p.sessionId) return;
    await reconnectLost(p.sessionId);
  }

  /** Закрыть своё соединение, если им больше никто не пользуется. */
  function releaseUnused() {
    // Соединение, под которым открыт root-канал, занято, хотя панель держит id канала.
    const used = new Set([
      left.value.sessionId,
      left.value.rootParent,
      right.value.sessionId,
      right.value.rootParent,
    ]);
    for (const [hostId, sessionId] of owned) {
      if (!used.has(sessionId)) {
        owned.delete(hostId);
        void sftpApi.disconnect(sessionId).catch(() => undefined);
      }
    }
  }

  async function setSource(side: Side, source: Source | null) {
    const p = pane(side);
    if (p.root && p.sessionId) void sftpApi.close(p.sessionId).catch(() => undefined);
    Object.assign(p, emptyPane(), { source });
    if (!source) {
      releaseUnused();
      return;
    }
    if (source.kind === "local") {
      releaseUnused();
      await open(side);
      return;
    }
    p.connecting = true;
    try {
      p.sessionId = await sessionFor(source.hostId);
    } catch (e) {
      p.error = errorText(e);
      p.connecting = false;
      releaseUnused();
      return;
    }
    p.connecting = false;
    releaseUnused();
    await open(side);
  }

  async function list(
    p: Pane,
    path?: string,
  ): Promise<{ path: string; entries: FileEntry[]; hidden: number }> {
    if (p.source?.kind === "local") {
      const target = path ?? (await localFsApi.home());
      return { path: target, entries: await localFsApi.list(target), hidden: 0 };
    }
    const id = p.sessionId!;
    const target = path ?? (await sftpApi.home(id));
    const listing = await sftpApi.listCounted(id, target);
    return { path: target, entries: listing.entries, hidden: listing.hidden };
  }

  async function open(side: Side, path?: string) {
    const p = pane(side);
    if (!p.source) return;
    p.loading = true;
    p.error = null;
    try {
      const res = await list(p, path);
      p.entries = res.entries;
      p.hidden = res.hidden;
      p.path = res.path;
      p.selected = null;
      p.picked = [];
      p.added = [];
    } catch (e) {
      p.error = errorText(e);
      p.hidden = 0;
    } finally {
      p.loading = false;
    }
  }

  /**
   * Перечитать ту же папку на месте: список не пропадает под «загрузкой»,
   * прокрутка и выделение остаются, а новые записи попадают в `added`.
   * Папка ещё не открыта — обычное открытие.
   */
  async function reload(side: Side) {
    const p = pane(side);
    if (!p.source) return;
    if (!p.path) return open(side);
    try {
      const res = await list(p, p.path);
      if (res.path !== p.path) {
        // Папку подменили (например, ссылку): это уже переход, а не обновление.
        p.entries = res.entries;
        p.hidden = res.hidden;
        p.path = res.path;
        p.selected = null;
        p.picked = [];
        p.added = [];
        p.error = null;
        return;
      }
      const added = addedPaths(p.entries, res.entries);
      const kept = carrySelection(res.entries, p.picked, p.selected);
      p.entries = res.entries;
      p.hidden = res.hidden;
      p.picked = kept.picked;
      p.selected = kept.anchor;
      p.error = null;
      if (added.length) {
        p.added = added;
        p.addedSeq += 1;
      }
    } catch (e) {
      p.error = errorText(e);
    }
  }

  /** Двойной щелчок: папка — открыть, ссылка — открыть, если она на папку. */
  async function enter(side: Side, entry: FileEntry): Promise<boolean> {
    pane(side).opError = null;
    if (entry.kind === "dir") {
      await open(side, entry.path);
      return true;
    }
    if (entry.kind !== "symlink") return false;
    const p = pane(side);
    try {
      const res = await list(p, entry.path);
      p.entries = res.entries;
      p.hidden = res.hidden;
      p.path = res.path;
      p.selected = null;
      p.picked = [];
      p.error = null;
      return true;
    } catch {
      return false;
    }
  }

  const refresh = (side: Side) => reload(side);

  /**
   * Перейти к записи по полному пути (результат поиска): открыть её папку и
   * выделить запись; панель подсветит её и прокрутит к ней, как к новой.
   * `false` — папка не открылась или записи там уже нет.
   */
  async function reveal(side: Side, path: string): Promise<boolean> {
    const p = pane(side);
    if (!p.source) return false;
    const cut = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
    if (cut < 0) return false;
    const dir = cut === 0 ? path.slice(0, 1) : path.slice(0, cut);
    await open(side, dir);
    if (p.error) return false;
    const entry = p.entries.find((e) => e.path === path);
    if (!entry) return false;
    p.picked = [entry];
    p.selected = entry;
    p.added = [entry.path];
    p.addedSeq += 1;
    return true;
  }

  /**
   * Перейти к файлам от имени root (#262). Остаёмся в той же папке; если sudo
   * просит пароль — передайте его, он нигде не сохраняется. `false` — не
   * вышло, причина в `opError`.
   */
  async function openAsRoot(side: Side, password?: string): Promise<boolean> {
    const p = pane(side);
    if (p.source?.kind !== "host" || !p.sessionId || p.root) return false;
    p.opError = null;
    p.needsRootPassword = false;
    const parent = p.sessionId;
    try {
      const id = await sftpApi.rootOpen(parent, password);
      p.rootParent = parent;
      p.sessionId = id;
      p.root = true;
    } catch (e) {
      p.needsRootPassword = codeOf(e) === ROOT_PASSWORD_REQUIRED;
      p.opError = errorText(e);
      return false;
    }
    await open(side, p.path || undefined);
    return true;
  }

  /** Вернуться к файлам обычного пользователя. */
  async function leaveRoot(side: Side) {
    const p = pane(side);
    if (!p.root || !p.rootParent) return;
    const rootId = p.sessionId;
    p.sessionId = p.rootParent;
    p.rootParent = null;
    p.root = false;
    if (rootId) void sftpApi.close(rootId).catch(() => undefined);
    await open(side, p.path || undefined);
  }

  async function up(side: Side) {
    const p = pane(side);
    if (!p.path) return;
    p.opError = null;
    const parent =
      p.source?.kind === "local"
        ? await localFsApi.parent(p.path)
        : await sftpApi.parent(p.path);
    if (parent !== p.path) await open(side, parent);
  }

  /** Обёртка правок: показывает ошибку над списком и обновляет его. `false` — не вышло. */
  async function edit(side: Side, action: () => Promise<unknown>): Promise<boolean> {
    const p = pane(side);
    p.error = null;
    p.opError = null;
    let ok = true;
    try {
      await action();
    } catch (e) {
      p.opError = errorText(e);
      ok = false;
    }
    await refresh(side);
    return ok;
  }

  const mkdir = (side: Side, name: string) =>
    edit(side, () => {
      const p = pane(side);
      return p.source?.kind === "local"
        ? localFsApi.mkdir(p.path, name)
        : sftpApi.mkdir(p.sessionId!, joinRemote(p.path, name));
    });

  const rename = (side: Side, entry: FileEntry, newName: string) =>
    edit(side, () => {
      const p = pane(side);
      if (p.source?.kind === "local") return localFsApi.rename(entry.path, newName);
      const dir = entry.path.slice(0, entry.path.lastIndexOf("/")) || "/";
      return sftpApi.rename(p.sessionId!, entry.path, joinRemote(dir, newName));
    });

  const remove = (side: Side, entry: FileEntry) =>
    edit(side, () => {
      const p = pane(side);
      const isDir = entry.kind === "dir";
      return p.source?.kind === "local"
        ? localFsApi.remove(entry.path, isDir)
        : sftpApi.remove(p.sessionId!, entry.path, isDir);
    });

  /** Предпросмотр файла без скачивания (#263). Ошибка — в `opError`, результат `null`. */
  async function preview(side: Side, entry: FileEntry): Promise<Preview | null> {
    const p = pane(side);
    p.opError = null;
    try {
      return p.source?.kind === "local"
        ? await localFsApi.preview(entry.path)
        : await sftpApi.preview(p.sessionId!, entry.path);
    } catch (e) {
      p.opError = errorText(e);
      return null;
    }
  }

  /** Свойства записи для окна «Свойства» (#131). Ошибка — в `opError`, результат `null`. */
  async function props(side: Side, entry: FileEntry): Promise<FileProps | null> {
    const p = pane(side);
    p.opError = null;
    try {
      return p.source?.kind === "local"
        ? await localFsApi.stat(entry.path)
        : await sftpApi.stat(p.sessionId!, entry.path);
    } catch (e) {
      p.opError = errorText(e);
      return null;
    }
  }

  /** Сменить права записи (`mode` 0..0o7777) и обновить список: `false` — не вышло. */
  const chmod = (side: Side, entry: FileEntry, mode: number) =>
    edit(side, () => {
      const p = pane(side);
      return p.source?.kind === "local"
        ? localFsApi.chmod(entry.path, mode)
        : sftpApi.chmod(p.sessionId!, entry.path, mode);
    });

  /** Что внутри папки — для подтверждения удаления (#127). */
  function treeStat(side: Side, entry: FileEntry): Promise<TreeStat> {
    const p = pane(side);
    return p.source?.kind === "local"
      ? localFsApi.treeStat(entry.path)
      : sftpApi.treeStat(p.sessionId!, entry.path);
  }

  /**
   * Удалить папку со всем содержимым и обновить список — и после остановки
   * или ошибки тоже: часть уже удалена, и список должен это показать.
   */
  async function removeTree(side: Side, entry: FileEntry, opId: string): Promise<RemoveReport> {
    const p = pane(side);
    p.error = null;
    p.opError = null;
    try {
      return p.source?.kind === "local"
        ? await localFsApi.removeTree(entry.path, opId)
        : await sftpApi.removeTree(p.sessionId!, entry.path, opId);
    } finally {
      await refresh(side);
    }
  }

  const endpoint = (p: Pane): TreeEndpoint =>
    p.source?.kind === "local" ? { kind: "local" } : { kind: "remote", sessionId: p.sessionId! };

  /**
   * Можно ли отправить выбранный файл или папку `from` в папку соседней панели.
   * Годится всё, кроме «компьютер → компьютер»: для него есть файловый менеджер.
   */
  const transferable = (e: FileEntry) => e.kind === "file" || e.kind === "dir";

  /** Что передавать: переданные явно или выбранные в панели. */
  function itemsOf(from: Side, entries?: FileEntry[]): FileEntry[] {
    const a = pane(from);
    const items = entries ?? (a.picked.length ? a.picked : a.selected ? [a.selected] : []);
    return items.filter(transferable);
  }

  function canTransfer(from: Side, entries?: FileEntry[]): boolean {
    const a = pane(from);
    const b = pane(other(from));
    if (itemsOf(from, entries).length === 0) return false;
    if (!a.source || !b.source) return false;
    if (a.source.kind === "local" && b.source.kind === "local") return false;
    return !!b.path && !a.loading && !b.loading;
  }

  /**
   * Передать выбранное в папку соседней панели. Если там уже есть такие
   * имена — сначала спросить: заменить, оставить оба или пропустить.
   */
  async function transfer(from: Side, entries?: FileEntry[]) {
    const a = pane(from);
    const b = pane(other(from));
    if (!canTransfer(from, entries)) return;
    const items = itemsOf(from, entries);
    const plan = await planTransfers(
      items,
      b.entries.map((e) => e.name),
      useConflictsStore().ask,
    );
    b.opError = null;
    for (const { item, onConflict } of plan) {
      try {
        await useTransfersStore().startTree(
          endpoint(a),
          item.path,
          item.kind === "dir",
          endpoint(b),
          b.path,
          onConflict,
        );
      } catch (e) {
        b.opError = errorText(e);
      }
    }
  }

  /** Щелчок по записи: одна, Ctrl/⌘ — добавить, Shift — диапазон по видимому списку. */
  function pick(
    side: Side,
    entry: FileEntry,
    mods: { toggle: boolean; range: boolean },
    visible: FileEntry[],
  ) {
    const p = pane(side);
    const next = nextSelection(visible, { picked: p.picked, anchor: p.selected }, entry, mods);
    p.picked = next.picked;
    p.selected = next.anchor;
  }

  /** Передача закончилась — списки могли измениться. */
  function refreshBoth() {
    void refresh("left");
    void refresh("right");
  }

  return {
    left,
    right,
    dragging,
    pane,
    init,
    setSource,
    reconnect,
    open,
    reveal,
    enter,
    refresh,
    refreshBoth,
    openAsRoot,
    leaveRoot,
    up,
    mkdir,
    rename,
    remove,
    treeStat,
    removeTree,
    preview,
    props,
    chmod,
    canTransfer,
    transfer,
    pick,
  };
});
