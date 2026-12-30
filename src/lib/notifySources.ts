import { onBeforeUnmount, onMounted, watch } from "vue";
import { useRouter } from "vue-router";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { RecordingChangedPayload } from "../api/recordings";
import { MASTER_STATE_EVENT, type MasterStateEvent } from "../api/master";
import { CI_RUNS_EVENT, type CiRunsEvent, type CiRunStatus } from "../api/ci";
import type { SessionStatusPayload } from "../api/ssh";
import { onFeedFixDone, onFeedFound, type FeedFixDone } from "../api/feed";
import { TRACES_EVENT, type TracesResult } from "../api/traces";
import type { TransferProgress } from "../api/transfers";
import { useAgentPlansStore } from "../stores/agent_plans";
import type { TrustInfo } from "../stores/agent_trust";
import { takeOwnTrust } from "./agentTrustUi";
import { useCiStore } from "../stores/ci";
import { useFileEditStore } from "../stores/file_edit";
import { useHostsStore } from "../stores/hosts";
import { useMasterStore } from "../stores/master";
import { useSessionsStore } from "../stores/sessions";
import { useSettingsStore } from "../stores/settings";
import { useSyncStore } from "../stores/sync";
import { errorText } from "./errors";
import { noteFeedFound, noteFixDone } from "./feedView";
import { hostTabPath } from "./hostHub";
import { forgetAttacks, noteTraces } from "./tracesView";
import { centerLocked, clip, lockCenter, pushNote, unlockCenter, type NoteQuote, type NoteText } from "./notifyCenter";

/**
 * Откуда центр уведомлений узнаёт о событиях. Подключается один раз, из Layout.
 *
 * Здесь только события, а не состояния: о том, что длится (доверие агенту,
 * идущие передачи, правки файлов, остановленная синхронизация), по-прежнему
 * говорят полосы. Если о событии уже сказала полоса или окно, запись идёт
 * только в историю (`toast: false`).
 *
 * Имена файлов, веток и текст ошибок — чужие строки: обрезаются `clip` и
 * показываются текстом.
 */
const NAME_MAX = 60;

const CI_ACTIVE: CiRunStatus[] = ["queued", "running"];

/** Передача короче этого кончается у человека на глазах: всплывашка о ней лишняя. */
const TRANSFER_QUICK_MS = 10_000;

/** Человек смотрит на окно: оно видно и в фокусе. */
function windowWatched(): boolean {
  return !document.hidden && document.hasFocus();
}

export function useNotifySources() {
  const sessions = useSessionsStore();
  const hosts = useHostsStore();
  const sync = useSyncStore();
  const plans = useAgentPlansStore();
  const edits = useFileEditStore();
  const ci = useCiStore();
  const master = useMasterStore();
  const settings = useSettingsStore();
  const router = useRouter();

  const unlisten: UnlistenFn[] = [];
  let disposed = false;
  /** Передачи, о конце которых уже сказано. */
  const finished = new Set<string>();
  /** Когда окно впервые услышало о передаче. */
  const transferSeen = new Map<string, number>();
  /** Сборки, которые окно видело идущими: `привязка:запуск`. */
  const running = new Set<string>();
  /** Серверы с действующим доверием; `null` — ещё не знаем. */
  let trusted: Set<number> | null = null;

  const hostName = (hostId: number) => hosts.hosts.find((h) => h.id === hostId)?.name ?? `#${hostId}`;

  /**
   * Всплывашка — только о доверии, которое включил не человек в этом окне: её
   * «Не беспокоить» не глушит. Своё включение, конец срока и снятие — в историю:
   * о них уже говорит полоса доверия. Своё действие записано прочитанным.
   */
  function trustNote(hostId: number, on: boolean, own: boolean) {
    pushNote({
      kind: on ? "trustOn" : "trustOff",
      group: "agent",
      level: on ? "warning" : "info",
      critical: true,
      toast: on && !own,
      read: own,
      mergeKey: String(hostId),
      title: { key: on ? "notify.trustOn" : "notify.trustOff", params: { name: clip(hostName(hostId), NAME_MAX) } },
      go: { path: hostTabPath(hostId, "agent") },
    });
  }

  // ── Запертое хранилище: истории быть не должно ──────────────────────────
  /**
   * Установки из ленты, кончившиеся при запертом хранилище. Запись о них
   * ложится при отпирании: «новый вход не удался» пропасть не должно.
   */
  const heldFixes: FeedFixDone[] = [];
  function openCenter() {
    unlockCenter();
    for (const done of heldFixes.splice(0)) noteFixDone(done, hostName(done.hostId), false);
  }
  watch(
    () => master.needsUnlock(),
    (needs) => {
      if (needs) {
        lockCenter();
        forgetAttacks();
      } else openCenter();
    },
    { immediate: true },
  );

  // Сервер удалён — итог проверки его журнала (адреса, имена) в памяти не держим.
  watch(
    () => hosts.hosts.map((h) => h.id),
    (ids) => forgetAttacks(ids),
  );

  // ── Синхронизация ────────────────────────────────────────────────────────
  // Подмена, откат, чужой ключ сервера: закрывает только человек, «Не
  // беспокоить» не глушит. Смотрим рост числа, а не текст ошибки.
  watch(
    () => sync.status?.refusedAlerts ?? 0,
    (count, before) => {
      if (count <= (before ?? 0)) return;
      pushNote({
        kind: "syncAlert",
        group: "sync",
        level: "error",
        sticky: true,
        critical: true,
        title: { key: "notify.syncAlert", params: { count } },
        go: { path: "/settings?section=account" },
        system: "syncProblem",
      });
    },
  );
  // Ждёт согласия на удаление: об этом говорит своя полоса, здесь — отметка.
  watch(
    () => sync.status?.heldDeletes ?? 0,
    (count, before) => {
      if (count === 0 || (before ?? 0) > 0) return;
      pushNote({
        kind: "syncHeld",
        group: "sync",
        level: "warning",
        critical: true,
        toast: false,
        title: { key: "notify.syncHeld", params: { count } },
      });
    },
  );
  watch(
    () => sync.lastReport,
    (report) => {
      if (!report || report.restored <= 0) return;
      pushNote({
        kind: "syncRestored",
        group: "sync",
        level: "warning",
        toast: false,
        title: { key: "notify.syncRestored", params: { count: report.restored } },
      });
    },
  );
  watch(
    () => sync.status?.lastError ?? null,
    (error, before) => {
      if (!error || error === before) return;
      pushNote({
        kind: "syncFailed",
        group: "sync",
        level: "warning",
        mergeKey: error,
        title: { key: "notify.syncFailed" },
        body: { key: "notify.reason", params: { text: clip(errorText(error)) } },
        go: { path: "/settings?section=account" },
      });
    },
  );

  // ── Итоги планов агента: карточка в историю; на экране о них говорит угол ─
  const seenPlans = new Set<string>();
  watch(
    () => plans.results,
    (results) => {
      for (const report of results) {
        if (seenPlans.has(report.planId)) continue;
        seenPlans.add(report.planId);
        const done = report.status === "completed";
        pushNote({
          kind: done ? "planDone" : "planStopped",
          group: "agent",
          source: "agent",
          level: done ? "success" : "warning",
          toast: false,
          mergeKey: report.planId,
          title: {
            key: done ? (report.unattended ? "notify.planDoneUnattended" : "notify.planDone") : "notify.planStopped",
            params: { host: clip(report.host, NAME_MAX), done: report.done, total: report.total },
          },
          go: { path: "/logs" },
        });
      }
    },
    { deep: true },
  );

  // ── Правки файлов: конфликт ждёт ответа в своей полосе ───────────────────
  const seenConflicts = new Set<string>();
  watch(
    () => Object.values(edits.edits).map((e) => `${e.id}:${e.state}`),
    () => {
      for (const edit of Object.values(edits.edits)) {
        if (edit.state !== "conflict") {
          seenConflicts.delete(edit.id);
          continue;
        }
        if (seenConflicts.has(edit.id)) continue;
        seenConflicts.add(edit.id);
        pushNote({
          kind: "editConflict",
          group: "transfers",
          level: "warning",
          toast: false,
          mergeKey: edit.id,
          title: { key: "notify.editConflict", params: { name: clip(fileName(edit.remotePath), NAME_MAX) } },
          system: "fileEditConflict",
        });
      }
    },
  );

  onMounted(async () => {
    const stops: UnlistenFn[] = await Promise.all([
      listen<MasterStateEvent>(MASTER_STATE_EVENT, (e) => {
        if (e.payload.locked) {
          lockCenter();
          forgetAttacks();
        } else openCenter();
      }),

      // Запись сеанса остановилась сама: предел размера или ошибка диска.
      listen<RecordingChangedPayload>("recording://changed", (e) => {
        const { reason, sessionId } = e.payload;
        if (reason !== "limit" && reason !== "failed") return;
        const tab = sessions.sessions.find((s) => s.sessionId === sessionId);
        const label = tab ? (tab.title ?? tab.hostLabel) : null;
        pushNote({
          kind: "recordingStopped",
          group: "server",
          level: "warning",
          sticky: true,
          mergeKey: `${reason}:${label ?? ""}`,
          title: { key: reason === "limit" ? "recordings.stoppedLimit" : "recordings.stoppedFailed" },
          body: label ? { key: "notify.onTab", params: { name: clip(label, NAME_MAX) } } : undefined,
          go: { path: "/settings?section=ssh", spot: "record-all" },
          system: "recordingStopped",
        });
      }),

      // Соединение оборвалось само. Закрытое человеком или оболочкой сюда не идёт.
      listen<SessionStatusPayload>("session:status", (e) => {
        const { sessionId, status, reason, error } = e.payload;
        if (status !== "CLOSED" || reason !== "lost") return;
        const tab = sessions.sessions.find((s) => s.sessionId === sessionId);
        pushNote({
          kind: "sessionLost",
          group: "server",
          source: "server",
          level: "error",
          sticky: true,
          mergeKey: sessionId,
          title: {
            key: tab ? "notify.sessionLost" : "notify.sessionLostNoName",
            params: { name: clip(tab ? (tab.title ?? tab.hostLabel) : "", NAME_MAX) },
          },
          ...cause(error),
          go: tab ? { path: hostTabPath(tab.hostId, "history") } : undefined,
          system: "sessionLost",
        });
      }),

      // Передачи: об идущих говорит полоса внизу, сюда — чем кончилось.
      listen<TransferProgress>("transfer:progress", (e) => {
        const item = e.payload;
        if (item.status !== "DONE" && item.status !== "FAILED") {
          if (!finished.has(item.id) && !transferSeen.has(item.id)) transferSeen.set(item.id, Date.now());
          return;
        }
        if (finished.has(item.id)) return;
        finished.add(item.id);
        const took = Date.now() - (transferSeen.get(item.id) ?? Date.now());
        transferSeen.delete(item.id);
        const name = clip(item.name, NAME_MAX);
        if (item.status === "DONE") {
          pushNote({
            kind: "transferDone",
            group: "transfers",
            level: "success",
            // Быструю передачу человек запустил и видел сам: только в историю.
            toast: took > TRANSFER_QUICK_MS || !windowWatched(),
            title: { key: "notify.transferDone", params: { name } },
            go: { path: "/sftp" },
          });
          return;
        }
        pushNote({
          kind: "transferFailed",
          group: "transfers",
          level: "error",
          sticky: true,
          mergeKey: item.id,
          title: { key: "notify.transferFailed", params: { name } },
          ...cause(item.error),
          go: { path: "/sftp" },
          system: "transferFailed",
        });
      }),

      // «Доверие на время»: включение и конец. «Не беспокоить» не глушит.
      listen<TrustInfo[]>("agent://trust", (e) => {
        const next = new Set(e.payload.map((item) => item.hostId));
        // Событие раньше начального списка — значит, до него доверия не было.
        const before = trusted ?? new Set<number>();
        for (const hostId of next) {
          // Отметка снимается и тогда, когда доверие лишь продлили: иначе она
          // дожила бы до чужого события.
          const own = takeOwnTrust(hostId, true);
          if (!before.has(hostId)) trustNote(hostId, true, own);
        }
        for (const hostId of before) if (!next.has(hostId)) trustNote(hostId, false, takeOwnTrust(hostId, false));
        trusted = next;
      }),

      // Тихая сверка при подключении нашла новое. Ручные проверки пишет сама вкладка.
      listen<TracesResult>(TRACES_EVENT, (e) => noteTraces(e.payload, hostName(e.payload.hostId), false)),

      // Сверка с лентой угроз при подключении. Приходит, только когда есть новое:
      // повторы отсекает ядро. Ручную сверку пишет сам экран.
      onFeedFound((found) => noteFeedFound(found, hostName(found.hostId))),

      // Установка из ленты кончилась: ход виден только на вкладке, а человек мог уйти.
      onFeedFixDone((done) => {
        if (centerLocked.value) {
          heldFixes.push(done);
          return;
        }
        const onScreen =
          sessions.activeSessionId === null &&
          router.currentRoute.value.path === hostTabPath(done.hostId, "protect") &&
          windowWatched();
        noteFixDone(done, hostName(done.hostId), onScreen);
      }),

      // Агент заменил сборку самой Darwaza: подробности — в своей полосе.
      listen("agent://binary-replaced", () => {
        pushNote({
          kind: "binaryReplaced",
          group: "agent",
          source: "agent",
          level: "error",
          critical: true,
          toast: false,
          title: { key: "notify.binaryReplaced" },
        });
      }),

      // Сборки, которые окно видело идущими.
      listen<CiRunsEvent>(CI_RUNS_EVENT, (e) => {
        const mode = settings.get("notify.ci") ?? "failures";
        for (const run of e.payload.runs) {
          const key = `${e.payload.linkId}:${run.id}`;
          if (CI_ACTIVE.includes(run.status)) {
            running.add(key);
            continue;
          }
          if (!running.delete(key)) continue;
          const passed = run.status === "success";
          if (mode === "off" || (mode !== "all" && passed)) continue;
          if (!passed && run.status !== "failed" && run.status !== "cancelled") continue;
          const hostId =
            ci.latest.find((item) => item.linkId === e.payload.linkId)?.hostId ??
            ci.links.find((link) => link.id === e.payload.linkId)?.hostId;
          // Вкладка CI этого сервера открыта перед человеком — итог он видит в списке.
          const onScreen =
            hostId !== undefined &&
            sessions.activeSessionId === null &&
            router.currentRoute.value.path === hostTabPath(hostId, "ci") &&
            windowWatched();
          pushNote({
            toast: !onScreen,
            kind: passed ? "ciPassed" : "ciFailed",
            group: "ci",
            source: "server",
            level: passed ? "success" : "error",
            sticky: !passed,
            mergeKey: key,
            title: { key: passed ? "notify.ciPassed" : run.status === "cancelled" ? "notify.ciCancelled" : "notify.ciFailed" },
            quote: { from: "server", text: `${run.name} · ${run.branch}` },
            go: hostId === undefined ? undefined : { path: hostTabPath(hostId, "ci") },
          });
        }
      }),
    ]);
    if (disposed) {
      for (const stop of stops) stop();
      return;
    }
    unlisten.push(...stops);

    // С чего считать «включили» и «кончилось»: доверие, действовавшее до запуска окна, событием не считается.
    try {
      const list = await invoke<TrustInfo[]>("agent_trust_list");
      if (trusted === null) trusted = new Set(list.map((item) => item.hostId));
    } catch (e) {
      console.error("[notify] список доверия не получен:", e);
      if (trusted === null) trusted = new Set();
    }
  });

  onBeforeUnmount(() => {
    disposed = true;
    for (const stop of unlisten) stop();
  });
}

/**
 * Причина сбоя. Код ядра (`errors.*`) — наш текст из локалей; всё остальное
 * пришло с сервера и показывается цитатой.
 */
function cause(raw: string | undefined): { body?: NoteText; quote?: NoteQuote } {
  if (!raw) return {};
  if (raw.startsWith("errors.")) return { body: { key: "notify.reason", params: { text: errorText(raw) } } };
  return { quote: { from: "server", text: raw } };
}

function fileName(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}
