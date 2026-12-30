import { defineStore } from "pinia";
import { ref } from "vue";
import { fileBookmarksApi, type FileBookmark } from "../api/file_bookmarks";
import { errorText } from "../lib/errors";

/** Ключ списка: id хоста или «local» для закладок этого компьютера. */
const keyOf = (hostId: number | null): string => (hostId === null ? "local" : String(hostId));

/**
 * Закладки папок по хосту и для компьютера (#135). Живут в базе этого
 * устройства и не синхронизируются.
 *
 * Ошибки не бросаются: действие возвращает `false`/`null`, а ошибка лежит
 * в `error` (уже переведённый текст через `errorText`, не код).
 */
export const useFileBookmarksStore = defineStore("fileBookmarks", () => {
  const lists = ref<Record<string, FileBookmark[]>>({});
  const error = ref<string | null>(null);

  /** Список источника; до первого `load` — пустой. */
  function forHost(hostId: number | null): FileBookmark[] {
    return lists.value[keyOf(hostId)] ?? [];
  }

  async function load(hostId: number | null): Promise<void> {
    try {
      lists.value[keyOf(hostId)] = await fileBookmarksApi.list(hostId);
      error.value = null;
    } catch (e) {
      error.value = errorText(e);
    }
  }

  /** Папка уже в закладках (точное сравнение пути). */
  function has(hostId: number | null, path: string): boolean {
    return forHost(hostId).some((b) => b.path === path);
  }

  async function add(
    hostId: number | null,
    path: string,
    label?: string | null,
  ): Promise<FileBookmark | null> {
    try {
      const added = await fileBookmarksApi.add(hostId, path, label);
      const list = forHost(hostId);
      if (!list.some((b) => b.id === added.id)) {
        lists.value[keyOf(hostId)] = [...list, added];
      }
      error.value = null;
      return added;
    } catch (e) {
      error.value = errorText(e);
      return null;
    }
  }

  async function remove(bookmark: FileBookmark): Promise<boolean> {
    try {
      await fileBookmarksApi.remove(bookmark.id);
      const key = keyOf(bookmark.hostId);
      lists.value[key] = forHost(bookmark.hostId).filter((b) => b.id !== bookmark.id);
      error.value = null;
      return true;
    } catch (e) {
      error.value = errorText(e);
      return false;
    }
  }

  async function rename(bookmark: FileBookmark, label: string | null): Promise<boolean> {
    try {
      const updated = await fileBookmarksApi.rename(bookmark.id, label);
      lists.value[keyOf(bookmark.hostId)] = forHost(bookmark.hostId).map((b) =>
        b.id === updated.id ? updated : b,
      );
      error.value = null;
      return true;
    } catch (e) {
      error.value = errorText(e);
      return false;
    }
  }

  return { error, forHost, load, has, add, remove, rename };
});
