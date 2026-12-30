import { readonly, ref } from "vue";
import { feedApi } from "../api/feed";

/**
 * Показывать ли человеку ленту угроз. Условие одно на всю программу и
 * принадлежит ядру: есть ли в сборке открытые ключи ленты (`keysPresent`).
 * Без них ядро не делает ни запросов, ни сверок, и говорить о ленте нечего —
 * нигде: ни в «Защите», ни в подсказках других экранов.
 */
const shown = ref(false);
/** За время работы программы ключи не меняются: достаточно одного ответа. */
let known = false;

/** Экран, где есть слова о ленте, спрашивает при открытии и смотрит на ответ. */
export function useFeedShown() {
  if (!known) void ask();
  return readonly(shown);
}

async function ask() {
  try {
    shown.value = (await feedApi.status()).keysPresent;
    known = true;
  } catch (e) {
    // Не узнали — не показываем; следующий экран спросит снова.
    console.error("[feed] состояние ленты не получено:", e);
  }
}
