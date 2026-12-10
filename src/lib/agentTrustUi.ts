import { ref } from "vue";

/**
 * Окно включения «доверия на время» (#305) одно на приложение, а открывают его
 * из разных мест: из меню сервера и из боковой панели. Состояние окна — здесь,
 * а не в сторе: стор знает только то, что знает ядро.
 */
export const trustDialogOpen = ref(false);
/** Сервер, с которым окно открыли; `null` — выбрать в самом окне. */
export const trustDialogHost = ref<number | null>(null);

export function openTrustDialog(hostId: number | null = null) {
  trustDialogHost.value = hostId;
  trustDialogOpen.value = true;
}

/**
 * Выполнить действие стора и забрать ошибку, которую оно оставило.
 *
 * У стора одно поле `error` на всё: список, включение, остановку и папки.
 * Ошибку своего действия вид показывает рядом с ним, а в сторе возвращает то,
 * что там было: ошибка проверки списка не должна пропасть из-за чужой кнопки.
 */
export async function ownTrustError<T>(
  trust: { error: string | null },
  run: () => Promise<T>,
): Promise<{ result: T; error: string | null }> {
  const before = trust.error;
  const result = await run();
  const after = trust.error;
  trust.error = before;
  return { result, error: after !== null && after !== before ? after : null };
}

/** Остаток срока: `м:сс`, а с часа и больше — `ч:мм:сс`. */
export function trustTimeLeft(expiresAt: number, now: number): string {
  const total = Math.max(0, Math.ceil((expiresAt - now) / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

/** Самый долгий срок, который принимает ядро: сутки. */
export const TRUST_MAX_MINUTES = 24 * 60;
/** Срок длиннее этого окно отмечает отдельным предупреждением. */
export const TRUST_LONG_MINUTES = 4 * 60;

/** Когда кончится срок, начатый сейчас: время на часах и не завтра ли это. */
export function trustEndClock(now: number, minutes: number): { time: string; tomorrow: boolean } {
  const start = new Date(now);
  const end = new Date(now + minutes * 60_000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return {
    time: `${pad(end.getHours())}:${pad(end.getMinutes())}`,
    tomorrow: end.getDate() !== start.getDate(),
  };
}
