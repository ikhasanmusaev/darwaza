import { computed, ref, type Ref } from "vue";
import { useI18n } from "vue-i18n";
import { transfersApi, type RemoveReport, type TreeStat } from "../api/transfers";
import { errorText } from "./errors";
import { formatBytes } from "./files";

/**
 * Удаление с подтверждением, общее для экрана SFTP и боковой панели файлов (#127).
 *
 * Файл и пустая папка удаляются как раньше. Папка с содержимым — только после
 * диалога, где сказано, сколько внутри файлов и папок, сколько они весят и что
 * это безвозвратно. Пока считаем, кнопка удаления недоступна: подтвердить
 * то, чего человек ещё не увидел, нельзя.
 */
export interface DeletableEntry {
  name: string;
  path: string;
  kind: string;
}

export interface TreeDeleteOps<E extends DeletableEntry> {
  stat: (entry: E) => Promise<TreeStat>;
  /** Файл или пустая папка. Возвращает текст ошибки или `null`. */
  removeOne: (entry: E) => Promise<string | null>;
  removeTree: (entry: E, opId: string) => Promise<RemoveReport>;
  /** Показать человеку, чем кончилось: ошибка или остановка. */
  report: (message: string) => void;
}

const isEmpty = (s: TreeStat) => s.files === 0 && s.dirs === 0;

export function useTreeDelete<E extends DeletableEntry>(ops: TreeDeleteOps<E>) {
  const { t } = useI18n();
  /** Что спрашиваем удалить; `null` — диалог закрыт. */
  const targets = ref(null) as Ref<E[] | null>;
  const counting = ref(false);
  /** Сумма по непустым папкам среди выбранного. */
  const inside = ref<TreeStat | null>(null);
  /** Идёт удаление дерева: кнопку «Остановить» показывают по нему. */
  const running = ref<{ opId: string; name: string } | null>(null);
  let stats = new Map<string, TreeStat>();
  /** Номер запроса: ответ подсчёта для уже закрытого диалога не нужен. */
  let askSeq = 0;

  async function ask(entries: E[]) {
    const seq = ++askSeq;
    targets.value = entries;
    inside.value = null;
    stats = new Map();
    const dirs = entries.filter((e) => e.kind === "dir");
    if (dirs.length === 0) return;
    counting.value = true;
    try {
      const sum: TreeStat = { files: 0, dirs: 0, bytes: 0 };
      for (const dir of dirs) {
        const s = await ops.stat(dir);
        if (seq !== askSeq) return;
        stats.set(dir.path, s);
        sum.files += s.files;
        sum.dirs += s.dirs;
        sum.bytes += s.bytes;
      }
      inside.value = isEmpty(sum) ? null : sum;
    } catch (e) {
      if (seq !== askSeq) return;
      // Не узнали, что внутри, — не удаляем вслепую.
      targets.value = null;
      ops.report(errorText(e));
    } finally {
      if (seq === askSeq) counting.value = false;
    }
  }

  function close() {
    askSeq++;
    targets.value = null;
    counting.value = false;
  }

  const description = computed(() => {
    const list = targets.value;
    if (!list || list.length === 0) return t("dialog.deleteDescription");
    if (counting.value) return t("sftp.deleteCounting");
    const lead = list.length === 1 ? list[0].name : t("sftp.deleteSelected", { count: list.length });
    const s = inside.value;
    if (s) {
      return t("sftp.deleteTreeDescription", {
        name: lead,
        files: s.files,
        dirs: s.dirs,
        size: formatBytes(s.bytes),
      });
    }
    if (list.length === 1) return `${list[0].name} — ${t("dialog.deleteDescription")}`;
    return t("sftp.deleteMany", { count: list.length });
  });

  async function confirm() {
    const list = targets.value ?? [];
    const known = stats;
    close();
    for (const entry of list) {
      const s = known.get(entry.path);
      if (entry.kind === "dir" && s && !isEmpty(s)) {
        const opId = crypto.randomUUID();
        running.value = { opId, name: entry.name };
        let result: RemoveReport;
        try {
          result = await ops.removeTree(entry, opId);
        } catch (e) {
          ops.report(errorText(e));
          return;
        } finally {
          running.value = null;
        }
        if (result.status === "FAILED") {
          ops.report(
            t("sftp.deleteTreeFailed", { path: result.failedPath ?? entry.path, removed: result.removed }),
          );
          return;
        }
        if (result.status === "CANCELLED") {
          ops.report(t("sftp.deleteTreeStopped", { removed: result.removed }));
          return;
        }
        continue;
      }
      const error = await ops.removeOne(entry);
      if (error) {
        ops.report(error);
        return;
      }
    }
  }

  async function stop() {
    const r = running.value;
    if (r) await transfersApi.cancel(r.opId);
  }

  return { targets, counting, inside, running, description, ask, close, confirm, stop };
}
