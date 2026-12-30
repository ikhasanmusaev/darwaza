import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * «Защита» (#321, этап 1): протоколы защиты сервера. Типы совпадают с Rust
 * (`src-tauri/src/protect`); ядро их ещё дописывает, поэтому **это договорённость
 * о форме для окна**, а не готовые команды: `protectPrepare`, `protectRun` и
 * `protectCancel` появятся с К4–К5. Расхождение — строкой в TASKS.md.
 *
 * Команды этого файла: `protect_catalog` (без сервера), `protect_prepare`,
 * `protect_preview` (готовы); `protect_run` и `protect_cancel` — К5.
 *
 * Правила для окна (`docs/06-web/11-protection.md`):
 * - окно показывает **только** то, что пришло в `ProtectPrepared`: файлы с
 *   содержимым, команды, проверки, откат. Выполняется ровно этот текст;
 * - тексты — из локалей по ключам (`titleKey`, `consequenceKey`, `warnings`);
 *   от ядра приходят ключи и числа, не готовые фразы;
 * - вывод сервера недоверенный: в окно он попадает только числами и значениями
 *   из закрытого списка;
 * - Enter подтверждение не даёт, фокус при открытии — на отказе.
 */

/**
 * Протоколы: `ssh` — П1 «Вход по SSH», `kernel` — П4 «Ядро и сеть»,
 * `updates` — П3 «Автообновления безопасности» (Debian, Ubuntu),
 * `firewall` — П2 «Файрвол» (ufw; Debian, Ubuntu). П3 и П2 — этап 2.
 * `bruteforce` — П5 «Блокировать перебор» (fail2ban для SSH; Debian, Ubuntu).
 */
export type ProtectProtocolId = "ssh" | "kernel" | "updates" | "firewall" | "bruteforce";

/**
 * Что на сервере с мерой сейчас.
 *  - `holds` — держится; запуск ничего не меняет;
 *  - `proposed` — предлагается;
 *  - `blocked` — нельзя (см. `blockedBy`);
 *  - `needsReboot` — стоит, но «после перезагрузки вернётся».
 */
export type ProtectMeasureState = "holds" | "proposed" | "blocked" | "needsReboot";

/**
 * Почему мера недоступна. Идёт в текст окна по ключу
 * `protect.blocked.<код>`; незнакомый код окно показывает общей строкой.
 *
 *  - `systemd` — нет systemd, «мёртвую руку» завести нечем;
 *  - `sshdIncludeDir` — каталог `sshd_config.d` не подключён;
 *  - `rollbackLeftover` — на сервере остался таймер или каталог прошлого отката;
 *  - `notByKey` — вошли не по ключу (пароль или только ответы на вопросы);
 *  - `cannotCheck` — действующие настройки sshd не прочитаны (`sshd -T`): запуска П1 нет;
 *  - `ownFileUnreadable` — свой файл на сервере есть, но его не прочитать: прежние меры не сохранить;
 *  - `keyboardInteractiveInUse` — в `AuthenticationMethods` есть
 *    `keyboard-interactive`: выключение сломает второй фактор;
 *  - `rootOrNoSudo` — вошли под root или `sudo` не работает: `no` у root нельзя;
 *  - `notRoot` — нет прав root и `sudo -n` не работает: нужен пароль sudo;
 *  - `lockedByAgent` — на сервере идёт задача агента;
 *  - `lockedByOtherRun` — идёт другой прогон (метка на сервере или в приложении);
 *  - `unsupported` — дистрибутив не поддерживается;
 *  - `notDebian` — (П3, П2) не Debian и не Ubuntu: RHEL-семейство позже;
 *  - `timersMasked` — (П3) таймеры apt замаскированы: так решил хозяин сервера;
 *  - `otherFirewall` — (П2) есть свои правила nftables или iptables, либо работает
 *    другой файрвол (firewalld): протокол недоступен;
 *  - `ufwMissing` — (П2) ufw не установлен; пакет протокол не ставит;
 *  - `noSshPort` — (П2) порт SSH из `sshd -T` не прочитан: без него включать
 *    файрвол нельзя;
 *  - `firewallActive` — (П2) ufw уже включён: прогон ничего бы не изменил,
 *    «Снять меры» снимает только то, что поставила Darwaza;
 *  - `sshPortDenied` — (П2) на порту SSH стоит правило deny/reject: включение закрыло бы вход;
 *  - `forwarding` — (П2) сервер пересылает пакеты не только ради Docker (чужой мост или NAT,
 *    или Docker нет): файрвол сломал бы пересылку;
 *  - `ipv6Login` — (П2) вход по IPv6, а в ufw `IPV6=no`: правила вход не защитят;
 *  - `incomingAllowed` — (П2) ufw включён, но входящие по умолчанию разрешены; Darwaza
 *    работающий файрвол не перенастраивает, нужно исправить самим: `ufw default deny incoming`;
 *  - `noBanProgram` — (П5) на сервере нет ни nft, ни iptables: пакет nftables мера не ставит.
 *  - `otherBruteforce` — (П5) на сервере стоит чужой fail2ban или sshguard (без нашей метки):
 *    Darwaza его не трогает, мера недоступна.
 */
export type ProtectBlockedBy = string;
// Коды, кроме перечисленных выше: `unsupported` — у sysctl-меры нет ключа в этом ядре;
// у протокола — нет службы sshd.

/** Откуда взять значение у меры с выбором (`PermitRootLogin`). */
export interface ProtectChoice {
  /** Ключ строки файла. */
  key: string;
  options: string[];
  /** Выбрано по умолчанию. */
  selected: string;
  /** Опции, которые сейчас недоступны, с причиной. */
  disabled: Record<string, ProtectBlockedBy>;
}

export interface ProtectMeasure {
  /** Постоянный: `kernel.d6`, `ssh.a1-password`. */
  id: string;
  /** Находки аудита, которые мера закрывает (`A1`, `D6`). */
  findings: string[];
  /** Ключ названия в локали: `protect.measure.<id>`. */
  titleKey: string;
  /** Ключ последствия («закроется для всех пользователей сервера»), если есть. */
  consequenceKey: string | null;
  state: ProtectMeasureState;
  blockedBy: ProtectBlockedBy | null;
  /** Включена ли в запуск по умолчанию. */
  selected: boolean;
  /** Галочку можно снять (необязательная мера). Обязательные снять нельзя. */
  optional: boolean;
  /** Строки файла, как они будут записаны. */
  lines: string[];
  choices: ProtectChoice[];
  /** Оговорка при `needsReboot`: что задаёт тот же ключ позже нашего. */
  overriddenBy: string | null;
}

/**
 * Порт, слушающий наружу (не loopback), для выбора в П2. Приходит только у
 * `protocolId: "firewall"`, и только числа и значения закрытого списка: имени
 * программы с сервера нет.
 */
export interface ProtectPort {
  port: number;
  proto: "tcp" | "udp";
  /**
   * Порт SSH: `port` из `sshd -T` или порт, на который вошла сама Darwaza
   * (sshd через сокет systemd). Открыт всегда, снять галочку нельзя.
   */
  ssh: boolean;
  /**
   * Порт опубликован через Docker (`docker-proxy` или правила `DOCKER` в
   * iptables): ufw его не закрывает, и «закрытым» протокол его не называет.
   */
  viaDocker: boolean;
  /**
   * Имя процесса, слушающего порт, — закрытый текст, проверенный по узкому
   * набору знаков (буквы, цифры, `-_.`, до 32). Только текстом в окне, не
   * ключом локали; `null` — не прочитано или не прошло проверку.
   */
  process: string | null;
  /**
   * Подсказка «обычно» по номеру порта (список один, в ядре): `web` — tcp 80 и 443,
   * `db` — известные порты баз (любой протокол), `service` — udp 68, 546 (DHCP) и 5353
   * (mDNS), иначе `unknown`. Не утверждение о сервере. Порт `service` в `closesOutside` не
   * попадает, но открытым не остаётся: стандартные правила ufw пропускают к нему только его
   * обмен (ответы DHCP, групповые запросы mDNS в локальной сети), остальное закрывают.
   */
  kind: "web" | "db" | "service" | "unknown";
  /**
   * Правило ufw, которое уже действует на порту (простое, входящее). У такого порта
   * `selected = false`, галочки нет, в `openPorts` его слать не нужно: Darwaza его не
   * меняет. `allow`/`limit` — порт останется открытым и в `closesOutside` не попадает;
   * `deny`/`reject` — порт сейчас доступен (ufw выключен), а после включения закроется:
   * он в `closesOutside` остаётся. `null` — правила нет.
   */
  rule: "allow" | "limit" | "deny" | "reject" | null;
  /** Отмечен по умолчанию: SSH — да, остальные — нет, решает человек. */
  selected: boolean;
}

/** Строка готового списка «закроется снаружи» после включения файрвола. */
export interface ProtectClosedPort {
  port: number;
  proto: "tcp" | "udp";
  process: string | null;
}

/** Правило, уже стоящее в ufw (оно начнёт действовать после включения). */
export interface ProtectExistingRule {
  /** Порт и протокол, как в `ufw status`: `443/tcp`; `null` — правило иного вида. */
  port: string | null;
  action: "allow" | "deny" | "limit" | "reject" | "other";
  /** Правило относится к входящим. */
  incoming: boolean;
}

/** Файл, который появится на сервере, с точным содержимым. */
export interface ProtectFile {
  path: string;
  content: string;
  /** SHA-256 прежнего файла; `null` — файла не было. */
  hashBefore: string | null;
}

/** Фаза шага прогона. */
export type ProtectPhase =
  | "stage"
  | "backup"
  /** Установка пакета (П3): шаг идёт дольше обычного, до 4 минут. */
  | "install"
  | "armDeadHand"
  | "write"
  | "validate"
  | "apply"
  | "verifyEffective"
  | "verifyLogin"
  | "disarmDeadHand"
  /** После снятия таймера: наш файл на месте и таймера нет. */
  | "verifyDisarm"
  | "rollback"
  /** Убрать след прогона (`/run/darwaza-protect`). */
  | "cleanup"
  | "release";

/**
 * Шаг прогона. `text` — скрипт, который уйдёт на вход `/bin/sh -s` на сервере
 * (у не-root перед оболочкой `sudo -n`, пароль sudo идёт первой строкой входа и
 * в текст не попадает). Тело файла лежит в скрипте как `<<'DZEOF'`. Пустой
 * `text` у `verifyLogin`: новое соединение делает само приложение. Шаги фазы
 * `rollback` — откат; показывается так же целиком.
 */
export interface ProtectCommand {
  phase: ProtectPhase;
  text: string;
  /** Меры, ради которых команда, или пусто (общая для файла). */
  measureIds: string[];
}

/**
 * Пояснение окна: ключ `protect.warning.<код>` (у `checks` — `protect.check.<код>`,
 * у `rollback` — `protect.rollback.<код>`) и числа или пути для подстановки.
 *
 * Коды предупреждений: `matchBlocks`, `deadHandNoReboot`
 * (`seconds`), `kernelNotDocker`, `untrustedServer`, `overriddenLater` (`path`),
 * `sudoPassword`, `removalKeepsRuntime` (снятие П4), `removalMainSshd` (снятие
 * П1: после него действуют значения основного файла sshd, вход по паролю и
 * root могут снова открыться). Проверки: `effectiveValues`, `newConnection`. Откат:
 * `deadHand`, `deadHandSeconds` (`seconds`), `priorValues`, `ownFile`.
 * П3: `autoReboot` (сервер сам перезагружается после обновлений, настроено не
 * Darwaza), `packageInstall` (пакета `unattended-upgrades` нет, он будет установлен),
 * `removalKeepsTimers` (снятие П3: пакет и таймеры остаются, записи о включённых нами нет), `removalDisablesTimers` (снятие П3 выключает таймеры, которые включила Darwaza; пакет остаётся); откат — `packageStays`.
 * П2: предупреждения `existingRulesApply`, `removalDisables`, `tunnelLogin` (параметр `iface` — интерфейс туннеля, через который вошла Darwaza); проверки `ufwActive`,
 * `rulesPresent`, `newConnection` (снятие — `ufwInactive`; откат снятия — `firewallBackOn`: файлы правил вернутся, файрвол включится, если до снятия был включён); откат `deadHandFirewall` (таймер
 * выключает ufw), `deadHandSeconds`, `firewallOff` (файрвол выключен, файлы правил из копий).
 * Снятие без таймера отката (все, кроме П1): откат — `removalNoTimer` (без связи сервер сам ничего не вернёт) рядом с `priorFile`, `firewallBackOn` или `bruteforceBackOn` (П5: файл вернётся, служба включится, если до снятия была включена); проверка снятия П5 — `fail2banInactive`.
 * П5: предупреждения `bruteforceBans` (пять неудачных входов за 10 минут с одного адреса — бан адреса на час), `bruteforceIgnore` (параметр `addr` — адрес человека, исключённый из бана), `bruteforceNat` (за NAT исключение получают все с этого адреса), `bruteforceNoAddr` (адрес не определился, исключения нет), `bruteforcePackages` (fail2ban и python3-systemd будут установлены), `removalKeepsPackage` (снятие П5: пакет остаётся); откат — `packageStaysBruteforce`.
 * `untrustedServer` обязателен: «Darwaza проверяет настройки; взломанный
 * сервер покажет что угодно».
 */
export interface ProtectWarning {
  code: string;
  params: Record<string, number | string>;
}

/**
 * Что покажет окно подтверждения. Подготовка действует 5 минут
 * (`expiresAt`); после неё запуск откажет, и окно готовит заново.
 */
export interface ProtectPrepared {
  /** Подтверждение привязано к нему: тексту (хеш), серверу и времени. */
  preparedId: string;
  protocolId: ProtectProtocolId;
  hostId: number;
  /** Куда и кем: `host:port` и пользователь, на которых делалась подготовка. */
  address: string;
  user: string;
  /** Ключ сервера, под которым шла подготовка: `ssh-ed25519 SHA256:…`; пусто — неизвестен. */
  hostKeyFingerprint: string;
  /** Миллисекунды Unix. */
  preparedAt: number;
  expiresAt: number;
  /** Чем вошли: знает ядро, а не сервер. */
  loginMethod: "key" | "agent" | "password" | "keyThenQuestions" | "passwordThenQuestions" | "questions";
  /** Нужен ли пароль sudo (нет root и `sudo -n` не работает). */
  needsSudoPassword: boolean;
  /**
   * На сервере есть то, что поставила Darwaza: свой файл (П2 — правила с её
   * пометкой). Приходит всегда, и когда запуск недоступен: кнопка «Снять меры»
   * не зависит от того, можно ли сейчас запускать.
   */
  ownFileExists: boolean;
  /**
   * Только П2: порты, слушающие наружу, и правила ufw, уже стоящие на сервере
   * (`ports`/`existingRules` — `null` у остальных протоколов). Правила тоже
   * начнут действовать после включения: окно их показывает.
   */
  ports: ProtectPort[] | null;
  existingRules: ProtectExistingRule[] | null;
  /**
   * Только П2: на сервере есть Docker. Честный текст в окне: опубликованные
   * контейнерами порты идут в обход ufw и остаются открытыми.
   */
  dockerPresent: boolean | null;
  /**
   * Только П2: готовый список «закроется снаружи» — порты, слушающие наружу,
   * которые не открыты (ни SSH, ни отмеченные человеком, ни правилами ufw).
   * Окно показывает его в подтверждении; он входит в `textHash`: смена
   * отмеченных портов — новый список и новый хеш. Порты через Docker сюда не
   * попадают (они остаются открытыми, `viaDocker`).
   */
  closesOutside: ProtectClosedPort[] | null;
  /**
   * Только П2: среди правил ufw есть такие, которые ядро не разбирает (профиль,
   * диапазон, адрес, незнакомое действие, список длиннее 300 строк): что закроется, а
   * что останется открытым, может отличаться от списка. `null` — у остальных
   * протоколов, у снятия и когда файрвол не прочитан.
   */
  unparsedRules: boolean | null;
  /**
   * Только П5: адрес человека определить не удалось, исключения из блокировки не
   * будет. Окно берёт отдельное согласие и шлёт `acceptNoAddress: true`; без него
   * запуск откажет (`errors.protectNeedAddressConsent`). У остальных — `false`.
   */
  noClientAddress: boolean;
  /** Для протоколов, где можно запереть себя: срок «мёртвой руки», секунды. */
  deadHandSeconds: number | null;
  /**
   * Через сколько секунд, самое позднее, сервер сам вернёт прежнее, если связь
   * пропадёт: наибольший срок среди шагов взвода в этом тексте (у П5 — 600: первый
   * взвод с запасом на установку). `null` — таймера в тексте нет или запускать нечего.
   */
  serverReturnSeconds: number | null;
  /** Общий срок прогона, секунды (для П1 — 240). */
  runLimitSeconds: number;
  measures: ProtectMeasure[];
  files: ProtectFile[];
  commands: ProtectCommand[];
  /** Как проверим, что получилось (по меркам). Ключи `protect.check.<код>`. */
  checks: ProtectWarning[];
  /** Как откатим. Ключи `protect.rollback.<код>`. */
  rollback: ProtectWarning[];
  warnings: ProtectWarning[];
  /** Хеш показанного текста (команды + файлы): его же проверит запуск. */
  textHash: string;
  /** Всё, что мешает запуску целиком; пусто — кнопка запуска доступна. */
  blockedBy: ProtectBlockedBy[];
  /**
   * Что осталось от прошлого прогона (к причине `rollbackLeftover`) или `null`.
   * `timerActive` — таймер ещё взведён: убирать рано, он вернёт прежнее сам.
   */
  leftover: { dir: boolean; timer: boolean; timerActive: boolean } | null;
}

/** Итог одной меры. */
export type ProtectMeasureOutcome =
  | "done" // сделано и проверено
  | "unchanged" // уже держалось
  | "rolledBack" // не вышло, возвращено прежнее
  | "rollbackFailed" // не вышло, и возврат не удался: нужен человек
  | "removed" // «Снять меры»: мера снята
  | "skipped" // не дошли до неё (стоп на ошибке раньше)
  | "serverRolledBack" // связь пропала, сервер вернул сам
  /** Таймер уже снят, связь пропала до проверки: применено, итог не подтверждён. */
  | "appliedUnconfirmed";

/** Ход прогона: событие `protect://progress`. */
export interface ProtectProgress {
  runId: string;
  measureId: string | null;
  phase: ProtectPhase;
  /** Секунд до срабатывания «мёртвой руки», пока она взведена. */
  deadHandLeft: number | null;
}

/** Итог прогона: событие `protect://done`. */
export interface ProtectDone {
  runId: string;
  hostId: number;
  protocolId: ProtectProtocolId;
  outcomes: Record<string, ProtectMeasureOutcome>;
  /** Код ошибки на первой неудаче: `errors.*` из локалей. */
  errorCode: string | null;
}

export const PROTECT_PROGRESS_EVENT = "protect://progress";
export const PROTECT_DONE_EVENT = "protect://done";

export interface ProtectRunRequest {
  preparedId: string;
  /** Включённые меры (`ProtectMeasure.id`). Порядок значения не имеет: порядок задаёт каталог. */
  measureIds: string[];
  /** Выбор у мер с выбором: ключ строки → значение. */
  choices: Record<string, string>;
  /**
   * Только П2: порты, которые человек оставляет открытыми, `"443/tcp"`. Порты
   * SSH ядро добавляет само. Порт, которого нет в `ProtectPrepared.ports`, —
   * отказ. У остальных протоколов — `[]`.
   */
  openPorts: string[];
  /** Хеш текста, который видел человек (`ProtectPrepared.textHash`). */
  textHash: string;
  /** Отдельное согласие при `ProtectPrepared.noClientAddress`; иначе не нужно. */
  acceptNoAddress?: boolean;
  /** Пароль sudo; живёт до конца прогона, в журнал не пишется. */
  sudoPassword: string | null;
}

/** Закрытый каталог для окна (без сервера): протоколы, меры, ключи локалей, находки. */
export interface ProtectCatalogChoice {
  /** Ключ строки файла (`PermitRootLogin`). */
  key: string;
  options: string[];
}

export interface ProtectCatalogMeasure {
  id: string;
  /** Находки аудита, которые мера закрывает: ссылка из строки аудита. */
  findings: string[];
  titleKey: string;
  consequenceKey: string | null;
  optional: boolean;
  choices: ProtectCatalogChoice[];
}

export interface ProtectCatalogProtocol {
  id: ProtectProtocolId;
  /** `П1`, `П4` — номер из каталога документа; в окне не показывается как есть. */
  number: string;
  titleKey: string;
  canLockOut: boolean;
  /** Порядок в очереди протоколов. */
  order: number;
  measures: ProtectCatalogMeasure[];
}

export function protectCatalog(): Promise<ProtectCatalogProtocol[]> {
  return invoke("protect_catalog");
}

/**
 * Пересобрать текст под другой выбор мер и значений без обращения к серверу.
 * Подготовка (`preparedId`, пять минут) та же; `textHash` меняется вместе с
 * текстом. Меры, которые не `proposed`, и значения, которые сейчас нельзя
 * (`choices[].disabled`), из выбора убираются.
 */
export function protectPreview(
  preparedId: string,
  measureIds: string[],
  choices: Record<string, string>,
  openPorts: string[] = [],
): Promise<ProtectPrepared> {
  return invoke("protect_preview", { preparedId, measureIds, choices, openPorts });
}

/**
 * Готовит прогон: только чтение сервера, до 30 секунд. Если на сервере нужен
 * пароль sudo, без `sudoPassword` придёт ошибка `errors.protectNeedSudoPassword`:
 * окно спрашивает пароль и вызывает подготовку заново. Пароль проверяется одной
 * попыткой (`errors.protectSudoPasswordWrong` — стоп, второй попытки нет) и нужен
 * на этом шаге, чтобы прочитать `sshd -T`; при запуске его присылают снова.
 */
export function protectPrepare(
  hostId: number,
  protocolId: ProtectProtocolId,
  sudoPassword?: string,
): Promise<ProtectPrepared> {
  return invoke("protect_prepare", { hostId, protocolId, sudoPassword: sudoPassword ?? null });
}

/**
 * «Снять меры Darwaza»: подготовка прогона с целью «убрать» — удаляется только
 * свой файл протокола (`files[0].path`, `content` пуст). Запуск тот же
 * `protectRun` с `measureIds` из `measures` и пустыми `choices`. Коды:
 * `blockedBy` — `nothingToRemove` (файла нет), остальные как у `protectPrepare`;
 * предупреждения — `removalKeepsRuntime` (у ядра значения, выставленные на
 * ходу, остаются до перезагрузки); откат — `priorFile`. Вход по ключу для
 * снятия не нужен.
 */
export function protectPrepareRemoval(
  hostId: number,
  protocolId: ProtectProtocolId,
  sudoPassword?: string,
): Promise<ProtectPrepared> {
  return invoke("protect_prepare_removal", { hostId, protocolId, sudoPassword: sudoPassword ?? null });
}

/**
 * «Убрать след»: остаток прошлого прогона (`ProtectPrepared.leftover`) — каталог
 * `/run/darwaza-protect` и упавшая единица таймера. Только по подтверждению в окне.
 * Взведённый таймер не трогается: ошибка `errors.protectRollbackPending` — он ещё
 * вернёт прежнее сам, подождите. Нужен пароль sudo — как у `protectPrepare`.
 */
export function protectCleanup(hostId: number, sudoPassword?: string): Promise<void> {
  return invoke("protect_cleanup", { hostId, sudoPassword: sudoPassword ?? null });
}

/** Запускает прогон. Только по команде окна после подтверждения. */
export function protectRun(request: ProtectRunRequest): Promise<string> {
  return invoke("protect_run", { request });
}

/**
 * Останавливает прогон: до записи — просто стоп, после — откат. События:
 * `protect://progress` (фаза, секунды до «мёртвой руки») и `protect://done`
 * (итог по каждой мере и код ошибки). Один прогон на сервер.
 */
export function protectCancel(runId: string): Promise<void> {
  return invoke("protect_cancel", { runId });
}

export function onProtectProgress(handler: (p: ProtectProgress) => void): Promise<UnlistenFn> {
  return listen<ProtectProgress>(PROTECT_PROGRESS_EVENT, (e) => handler(e.payload));
}

export function onProtectDone(handler: (d: ProtectDone) => void): Promise<UnlistenFn> {
  return listen<ProtectDone>(PROTECT_DONE_EVENT, (e) => handler(e.payload));
}

/** Запись журнала прогонов (на устройстве; сырого вывода сервера в ней нет). */
export interface ProtectRunRecord {
  id: string;
  hostId: number;
  /** `cleanup` — запись «Убрать след». */
  protocolId: ProtectProtocolId | "cleanup";
  /** Секунды Unix. */
  startedAt: number;
  finishedAt: number;
  /** `done | nothingChanged | rolledBack | rollbackFailed | serverWillRollBack | appliedUnconfirmed | failed`. */
  outcome: string;
  /** Код ошибки (`errors.*`) или `null`. */
  errorCode: string | null;
  filePath: string;
  /** SHA-256 нашего файла на сервере до и после; `null` — файла не было / прогон не удался. */
  hashBefore: string | null;
  hashAfter: string | null;
  /** JSON-список идентификаторов мер. */
  measures: string;
  /**
   * Итог по мерам, как в `protect://done`: выбранным — итог прогона, `unchanged` — только
   * тем, что уже держались; невыбранных и «нельзя» нет. `{}` у записей старше этого поля.
   */
  outcomes: Record<string, ProtectMeasureOutcome>;
  /** `apply` — установка мер, `remove` — «Снять меры Darwaza» (подпись «Меры сняты»), `cleanup` — «Убрать след» (`protocolId: "cleanup"`, мер нет). */
  kind: "apply" | "remove" | "cleanup";
}

/** Мера, которую Darwaza поставила на сервер и которая считается стоящей. */
export interface ProtectAppliedMeasure {
  measureId: string;
  appliedAt: number;
  runId: string;
}

export function protectHistory(hostId: number): Promise<ProtectRunRecord[]> {
  return invoke("protect_history", { hostId });
}

export function protectState(hostId: number): Promise<ProtectAppliedMeasure[]> {
  return invoke("protect_state", { hostId });
}
