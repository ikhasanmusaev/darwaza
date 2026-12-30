import { ref } from "vue";

/**
 * Открыта ли панель «CI» у терминала (#180). Только состояние вида, одно на
 * окно: данных здесь нет, они в сторе CI.
 */
export const ciPanelOpen = ref(false);

/** В панели открыт лог сборки: ему нужна ширина, как у панели файлов. */
export const ciPanelWide = ref(false);

export function toggleCiPanel() {
  ciPanelOpen.value = !ciPanelOpen.value;
}
