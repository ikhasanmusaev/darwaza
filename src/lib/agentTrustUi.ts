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
 * Своё действие с доверием: окно помнит, что само включило или сняло доверие
 * для сервера, и первое совпадающее событие ядра считает своим — о нём человеку
 * всплывашка не нужна. Срок короткий: событие, пришедшее позже, уже чужое
 * (другое окно, синхронизация) и должно быть показано.
 */
const OWN_TRUST_MS = 10_000;
const ownTrust = new Map<string, number>();
const ownKey = (hostId: number, on: boolean) => `${hostId}:${on ? "on" : "off"}`;

/** Отметить перед вызовом ядра: событие может прийти раньше ответа. */
export function markOwnTrust(hostId: number, on: boolean) {
  ownTrust.set(ownKey(hostId, on), Date.now() + OWN_TRUST_MS);
}

/** Действие не удалось — отметка не должна заглушить чужое событие. */
export function unmarkOwnTrust(hostId: number, on: boolean) {
  ownTrust.delete(ownKey(hostId, on));
}

/** Своё ли это событие. Отметка одноразовая. */
export function takeOwnTrust(hostId: number, on: boolean): boolean {
  const until = ownTrust.get(ownKey(hostId, on));
  if (until === undefined) return false;
  ownTrust.delete(ownKey(hostId, on));
  return Date.now() <= until;
}

/** Включить доверие щелчком человека в этом окне. Возвращает текст отказа или `null`. */
export async function grantOwnTrust(
  trust: { error: string | null; grant: (hostId: number, minutes: number) => Promise<void> },
  hostId: number,
  minutes: number,
): Promise<string | null> {
  markOwnTrust(hostId, true);
  const { error } = await ownTrustError(trust, () => trust.grant(hostId, minutes));
  if (error) unmarkOwnTrust(hostId, true);
  return error;
}

/** Снять доверие щелчком человека в этом окне. Ошибку стор показывает сам. */
export async function revokeOwnTrust(
  trust: { error: string | null; revoke: (hostId: number) => Promise<void> },
  hostId: number,
) {
  markOwnTrust(hostId, false);
  await trust.revoke(hostId);
  // Стор перед вызовом очищает ошибку: она есть — значит, ядро отказало.
  if (trust.error !== null) unmarkOwnTrust(hostId, false);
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
