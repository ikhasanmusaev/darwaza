//! Текст прогона (#321, К4): из каталога, фактов сервера и выбора человека
//! собирается ровно то, что покажет окно и выполнит прогон (К5).
//!
//! Шаг — скрипт для `/bin/sh -s`: он идёт на вход оболочки, а не в строку
//! команды, поэтому кавычки и переводы строк не ломаются, а `sudo -n` или
//! пароль перед ним добавляет исполнитель, не меняя текст. Тело файла лежит в
//! скрипте как `<<'DZEOF'` (в кавычках: подстановок нет).

use super::probe::Facts;
use super::*;
use serde::Serialize;

/// Фаза шага; совпадает с `ProtectPhase` в `src/api/protect.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Stage,
    Backup,
    /// Установка пакета (П3): свой, более долгий срок шага.
    Install,
    ArmDeadHand,
    Write,
    Validate,
    Apply,
    VerifyEffective,
    VerifyLogin,
    DisarmDeadHand,
    /// После снятия таймера: наш файл на месте и единиц таймера нет.
    VerifyDisarm,
    Rollback,
    /// Убрать след прогона (`/run/darwaza-protect`, упавшую единицу таймера):
    /// только после удачи или удавшегося отката.
    Cleanup,
    /// Снять метку прогона на сервере; идёт всегда, последней.
    Release,
}

/// Метка прогона на сервере: два устройства не запустят протоколы разом.
/// Старше `LOCK_STALE_SECS` (15 минут) считается брошенной. Занята — выход с
/// кодом 3 (`LOCKED_EXIT`).
pub const LOCK_PATH: &str = "/run/darwaza-protect.lock";
pub const LOCKED_EXIT: u32 = 3;
/// Метка берётся атомарно: `set -C` не даст создать файл, который уже есть, —
/// два устройства, пришедшие одновременно, не пройдут оба.
pub(crate) const LOCK_ACQUIRE: &str = "if [ -e /run/darwaza-protect.lock ]; then A=$(( $(date +%s) - $(stat -c %Y /run/darwaza-protect.lock) )); if [ \"$A\" -lt 900 ]; then exit 3; fi; rm -f /run/darwaza-protect.lock; fi; (set -C; echo run > /run/darwaza-protect.lock) 2>/dev/null || exit 3";
pub(crate) const LOCK_RELEASE: &str = "rm -f /run/darwaza-protect.lock";

/// Один шаг: скрипт целиком. Пустой скрипт — шаг делает само ядро
/// (проверка входа новым соединением).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub phase: Phase,
    pub measure_ids: Vec<String>,
    pub script: String,
}

/// Откуда читается действующее значение.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Sysctl,
    SshdT,
}

/// Что должно быть после изменения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    AtLeast(i64),
    AtMost(i64),
    Number(i64),
    Word(String),
    OneOf(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expect {
    pub measure_id: String,
    pub source: Source,
    /// sysctl — ключ как есть; sshd — в нижнем регистре.
    pub key: String,
    pub want: Want,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Путь и содержимое файла, который появится.
    pub file: (String, String),
    pub steps: Vec<Step>,
    /// Откат одной меры/файла: выполняется при ошибке и по кнопке.
    pub rollback: Vec<Step>,
    pub expect: Vec<Expect>,
    /// Меры, которые выбрал человек.
    pub chosen: Vec<String>,
    /// Меры прежнего прогона, которые наш файл уже держит: они остаются в файле
    /// и проверяются вместе с новыми, но прогон их не «делает».
    pub kept: Vec<String>,
    /// SHA-256 файла после прогона; `None` — файла быть не должно (снятие).
    pub file_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// Каталог не подставился (значение вне пределов и т. п.).
    Render(String),
    /// Мера не из этого протокола.
    UnknownMeasure(String),
    /// Нужной службы sshd нет.
    NoUnit,
    /// Ничего не выбрано.
    Empty,
    /// Для П2 не прочитано состояние файрвола.
    NoFirewallFacts,
    /// Порта SSH нет: файрвол включать нельзя.
    NoSshPort,
    /// На порту SSH стоит правило deny/reject: включение закрыло бы вход.
    SshPortDenied,
    /// П5: на сервере нет ни nft, ни iptables: ставить пакет мера не берётся.
    NoBanProgram,
}

const DELIMITER: &str = "DZEOF";
/// Прежнее имя `KbdInteractiveAuthentication` (OpenSSH до 8.7).
const LEGACY_CHALLENGE: &str = "ChallengeResponseAuthentication";

fn list_has(ids: &[&str], id: &str) -> bool {
    ids.contains(&id)
}

/// Все шаги идут внутри функции: оболочка читает скрипт целиком до первой
/// команды, `set -eu` останавливает при первой ошибке, а `</dev/null` не даёт
/// командам внутри съесть остаток входа (тело файла берёт свой heredoc).
pub fn dz_wrap(script: &str) -> String {
    let body = script.trim_end_matches('\n');
    format!("dz() {{ set -eu; {body}\n}}\ndz </dev/null\n")
}

/// «Убрать след» (`protect_cleanup`): остаток прошлого прогона, когда таймер
/// уже отработал или его нет. Взведённый таймер не трогаем: он ещё вернёт
/// прежнее сам (выход 4).
pub const LEFTOVER_CLEANUP: &str =
    "if systemctl is-active --quiet darwaza-rollback-ssh.timer; then exit 4; fi\n\
if systemctl is-active --quiet darwaza-rollback-fw.timer; then exit 4; fi\n\
if systemctl is-active --quiet darwaza-rollback-bf.timer; then exit 4; fi\n\
rm -rf /run/darwaza-protect\n\
systemctl reset-failed darwaza-rollback-ssh.service >/dev/null 2>&1 || true\n\
systemctl reset-failed darwaza-rollback-fw.service >/dev/null 2>&1 || true\n\
systemctl reset-failed darwaza-rollback-bf.service >/dev/null 2>&1 || true";
pub const LEFTOVER_PENDING_EXIT: u32 = 4;

/// Убрать след прогона. У протокола с таймером — и его упавшую единицу.
pub(crate) fn cleanup_script(p: &Protocol) -> String {
    match p.dead_hand {
        // Взведённый таймер ещё вернёт прежнее и ждёт копию: каталог не трогаем.
        Some(d) => format!(
            "if systemctl is-active --quiet {unit}.timer; then exit 4; fi; rm -rf /run/darwaza-protect; systemctl reset-failed {unit}.service >/dev/null 2>&1 || true",
            unit = d.unit
        ),
        None => "rm -rf /run/darwaza-protect".to_string(),
    }
}

/// После снятия таймера: хеш нашего файла и список единиц таймера.
pub(crate) fn verify_disarm_script(p: &Protocol) -> String {
    // У П2 файла нет: проверяется только, что таймера не осталось.
    if p.file.path.is_empty() {
        return "echo \"@@timer\"; systemctl list-units --all --plain --no-legend \"darwaza-rollback-*\" || true"
            .to_string();
    }
    format!(
        "echo \"@@file\"; if test -e {path}; then sha256sum {path}; fi; \
         echo \"@@timer\"; systemctl list-units --all --plain --no-legend \"darwaza-rollback-*\" || true",
        path = p.file.path
    )
}

fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn heredoc(first: &str, body: &str) -> String {
    format!("{first} <<'{DELIMITER}'\n{body}{DELIMITER}\n")
}

fn render_cmd(cmd: &Cmd, values: &[(&'static str, Value)]) -> Result<String, PlanError> {
    render(cmd, values).map_err(|e| PlanError::Render(format!("{e:?}")))
}

/// Временный файл записи (`.имя.new` рядом): откат убирает и его, иначе оборванная
/// запись оставила бы его на сервере.
fn tmp_path(file_path: &str) -> String {
    match file_path.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/.{name}.new"),
        None => format!(".{file_path}.new"),
    }
}

fn prev_path(file_path: &str) -> String {
    let name = file_path.rsplit('/').next().unwrap_or("");
    format!("/run/darwaza-protect/{name}.prev")
}

/// Какие меры прогона: только известные протоколу, в порядке каталога.
fn ordered<'a>(p: &'a Protocol, chosen: &[&str]) -> Result<Vec<&'a Measure>, PlanError> {
    for id in chosen {
        if !p.measures.iter().any(|m| m.id == *id) {
            return Err(PlanError::UnknownMeasure((*id).to_string()));
        }
    }
    let list: Vec<&Measure> = p
        .measures
        .iter()
        .filter(|m| chosen.contains(&m.id))
        .collect();
    if list.is_empty() {
        return Err(PlanError::Empty);
    }
    Ok(list)
}

fn ids(list: &[&Measure]) -> Vec<String> {
    list.iter().map(|m| m.id.to_string()).collect()
}

/// Меры, которые наш файл на сервере уже держит и которых нет в выборе: файл
/// пишется целиком, и без них новый прогон стёр бы строки прежнего. Строка
/// считается нашей, только если ключ и значение — из каталога. Второй список —
/// значения выбора из файла (`PermitRootLogin no`).
pub fn kept_measures(
    p: &'static Protocol,
    facts: &Facts,
    chosen: &[&str],
) -> (Vec<&'static str>, Vec<(&'static str, &'static str)>) {
    let existing = match p.id {
        "ssh" => &facts.our_ssh_lines,
        "kernel" => &facts.our_sysctl_lines,
        // П3: одна мера и фиксированное содержимое, прежних строк не сохраняем.
        _ => return (Vec::new(), Vec::new()),
    };
    let mut kept = Vec::new();
    let mut picked = Vec::new();
    for m in p.measures.iter().filter(|m| !chosen.contains(&m.id)) {
        // Построчно: мера считается прежней, если в файле стоит хотя бы одна её
        // строка (ключ и значение из каталога). Остальные строки меры, которые
        // прежний прогон не писал (сервер держал строже), в файл не возвращаются.
        let mut values: Vec<(&'static str, &'static str)> = Vec::new();
        let mut any = false;
        for l in m.lines {
            let Some((_, have)) = existing.iter().find(|(k, _)| k == l.key) else {
                continue;
            };
            let stands = match l.value {
                Val::Number(n) => have.parse::<i64>().is_ok_and(|h| h == n),
                Val::Word(w) => have == w,
                Val::Choice(options) => match options.iter().find(|o| *o == have) {
                    Some(o) => {
                        values.push((l.key, *o));
                        true
                    }
                    None => false,
                },
            };
            any |= stands;
        }
        if any {
            kept.push(m.id);
            picked.extend(values);
        }
    }
    (kept, picked)
}

// ───────────────────────────── П2. Файрвол ─────────────────────────────

const FW_STAGE: &str = "install -d -m 0700 /run/darwaza-protect";
const FW_BACKUP: &str = "rm -f /run/darwaza-protect/ufw-user.rules.prev /run/darwaza-protect/ufw-user6.rules.prev /run/darwaza-protect/ufw-default.prev\n\
for f in user.rules user6.rules; do if test -e /etc/ufw/$f; then cp -p /etc/ufw/$f /run/darwaza-protect/ufw-$f.prev; fi; done\n\
if test -e /etc/default/ufw; then cp -p /etc/default/ufw /run/darwaza-protect/ufw-default.prev; fi";
const FW_RESTORE_FILES: &str = "for f in user.rules user6.rules; do if test -e /run/darwaza-protect/ufw-$f.prev; then cp -p /run/darwaza-protect/ufw-$f.prev /etc/ufw/$f; fi; done\n\
if test -e /run/darwaza-protect/ufw-default.prev; then cp -p /run/darwaza-protect/ufw-default.prev /etc/default/ufw; fi";
/// Снятие П2: был ли файрвол включён до прогона. Не прочиталось — шаг падает до
/// первой записи: откатывать вслепую нельзя.
const FW_NOTE_STATUS: &str = "ufw status > /run/darwaza-protect/ufw-status.prev\n\
grep -q \"^Status: \" /run/darwaza-protect/ufw-status.prev";
/// Откат снятия П2: включается только тот файрвол, который был включён. Чужой
/// выбор (человек выключил ufw сам) откат не отменяет: это могло бы закрыть вход.
const FW_REENABLE: &str = "if grep -q \"^Status: active\" /run/darwaza-protect/ufw-status.prev; then ufw --force enable; fi";
/// Снятие П5: автозапуск и работа службы до прогона.
const BF_NOTE_SERVICE: &str = "systemctl is-enabled fail2ban > /run/darwaza-protect/f2b-enabled.prev 2>/dev/null || true\n\
systemctl is-active fail2ban > /run/darwaza-protect/f2b-active.prev || true";
/// Откат снятия П5: служба возвращается к тому, что было (`activ` — `active` и
/// `activating`).
const BF_RESTORE_SERVICE: &str = "if grep -q \"^enabled\" /run/darwaza-protect/f2b-enabled.prev; then systemctl enable fail2ban; fi\n\
if grep -q \"^activ\" /run/darwaza-protect/f2b-active.prev; then systemctl start fail2ban; fi";
/// Первый шаг записи: после него откат обязателен, что бы ни случилось дальше.
const FW_MARKER: &str = "test -d /run/darwaza-protect";

/// `443/tcp` → порт и протокол. Только простой вид: число 1–65535 и `tcp`/`udp`.
pub fn parse_open(spec: &str) -> Option<(u16, &'static str)> {
    let (num, proto) = spec.split_once('/')?;
    let proto = match proto {
        "tcp" => "tcp",
        "udp" => "udp",
        _ => return None,
    };
    if num.is_empty() || num.len() > 5 || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = num.parse().ok()?;
    (1..=65535).contains(&n).then_some((n as u16, proto))
}

/// Порты SSH: все `port` из `sshd -T` и порт, на который вошли сами.
pub fn ssh_ports(facts: &Facts) -> Vec<u16> {
    let mut v: Vec<u16> = facts.s2.sshd_ports.clone();
    if let Some(p) = facts.s2.login_port {
        v.push(p);
    }
    v.sort_unstable();
    v.dedup();
    v
}

/// Интерфейс туннеля, через который вошла Darwaza (wg*, tun*, tap*, ppp*,
/// tailscale*, zt*): адрес сервера из `SSH_CONNECTION` лежит на нём.
pub fn tunnel_iface(facts: &Facts) -> Option<String> {
    let addr = facts.s2.server_addr.as_deref()?;
    let fw = facts.s2.fw.as_ref()?;
    fw.addrs
        .iter()
        .find(|(_, a)| a == addr)
        .map(|(n, _)| n.clone())
        .filter(|n| ["wg", "tun", "tap", "ppp", "tailscale", "zt"].iter().any(|p| n.starts_with(p)))
}

/// Простое входящее правило ufw, которое уже действует на порт. Запрет сильнее
/// разрешения: если есть и то и другое, называем запрет.
pub fn standing_rule(
    fw: &super::probe::FirewallFacts,
    port: u16,
    proto: &str,
) -> Option<super::probe::UfwAction> {
    use super::probe::UfwAction;
    let mut found = None;
    for r in fw.rules.iter().filter(|r| r.incoming) {
        let Some((p, pr)) = r.port else { continue };
        if p != port || pr.is_some_and(|x| x != proto) {
            continue;
        }
        match r.action {
            UfwAction::Deny | UfwAction::Reject => return Some(r.action),
            UfwAction::Allow | UfwAction::Limit => found = found.or(Some(r.action)),
            UfwAction::Other => {}
        }
    }
    found
}

/// Что откроется: порты SSH (tcp) и отмеченные человеком; без повторов.
pub fn firewall_wanted(facts: &Facts, open: &[(u16, &'static str)]) -> Vec<(u16, &'static str)> {
    let mut v: Vec<(u16, &'static str)> = ssh_ports(facts).into_iter().map(|p| (p, "tcp")).collect();
    for o in open {
        if !v.contains(o) {
            v.push(*o);
        }
    }
    v.sort_unstable();
    v
}

/// Служебные порты самой системы: DHCP (68), DHCPv6 (546), mDNS (5353). Стандартные
/// правила ufw (`before.rules`, `before6.rules`) пропускают к ним только их обмен:
/// 68 — с порта 67, 546 — с порта 547 внутри канала, 5353 — на групповой адрес
/// локальной сети. Остальные входящие закрываются, как у любого порта.
pub fn is_service_port(port: u16, proto: &str) -> bool {
    proto == "udp" && matches!(port, 68 | 546 | 5353)
}

/// Порты, которые после включения закроются снаружи: слушают наружу, не
/// опубликованы Docker, не открыты ни выбором, ни правилом ufw «разрешить».
pub fn firewall_closes(
    facts: &Facts,
    open: &[(u16, &'static str)],
) -> Vec<(u16, &'static str, Option<String>)> {
    let Some(fw) = &facts.s2.fw else {
        return Vec::new();
    };
    let wanted = firewall_wanted(facts, open);
    fw.listening
        .iter()
        .filter(|l| !l.via_docker)
        // Служебные порты: нужный им обмен ufw пропускает сам, а снаружи к ним не
        // подключаются. В списке «закроется» их нет, окно узнаёт их по `kind`.
        .filter(|l| !is_service_port(l.port, l.proto))
        .filter(|l| !wanted.contains(&(l.port, l.proto)))
        // Порт с allow или limit останется открытым. Порт с deny/reject сейчас доступен
        // (ufw выключен), а после включения закроется: он в списке остаётся.
        .filter(|l| {
            !matches!(
                standing_rule(fw, l.port, l.proto),
                Some(super::probe::UfwAction::Allow | super::probe::UfwAction::Limit)
            )
        })
        .map(|l| (l.port, l.proto, l.process.clone()))
        .collect()
}

/// П2: ufw. Порты SSH и отмеченные человеком; «мёртвая рука» `ufw disable`.
/// Откат — `ufw disable` и возврат файлов правил и настроек из копий.
fn build_firewall(
    p: &'static Protocol,
    facts: &Facts,
    open: &[(u16, &'static str)],
) -> Result<Plan, PlanError> {
    let fw = facts.s2.fw.as_ref().ok_or(PlanError::NoFirewallFacts)?;
    if ssh_ports(facts).is_empty() {
        return Err(PlanError::NoSshPort);
    }
    let d = p.dead_hand.ok_or(PlanError::NoUnit)?;
    let all_ids = ids(&ordered(p, &[p.measures[0].id])?);
    use super::probe::UfwAction;
    // Запрет на порту SSH: включение закрыло бы вход.
    if ssh_ports(facts)
        .iter()
        .any(|port| matches!(standing_rule(fw, *port, "tcp"), Some(UfwAction::Deny | UfwAction::Reject)))
    {
        return Err(PlanError::SshPortDenied);
    }
    // Порт, на котором уже стоит правило, не трогаем: своё не добавляем, чужой
    // комментарий и действие остаются как были (иначе «Снять меры» удалило бы чужое).
    let wanted: Vec<(u16, &'static str)> = firewall_wanted(facts, open)
        .into_iter()
        .filter(|(port, proto)| standing_rule(fw, *port, proto).is_none())
        .collect();
    let step = |phase: Phase, script: String| Step {
        phase,
        measure_ids: all_ids.clone(),
        script,
    };
    let mut steps = vec![
        Step {
            phase: Phase::Stage,
            measure_ids: Vec::new(),
            script: format!("{FW_STAGE}\n{LOCK_ACQUIRE}"),
        },
        step(Phase::Backup, FW_BACKUP.to_string()),
        step(
            Phase::ArmDeadHand,
            render_cmd(
                &d.arm,
                &[("seconds", Value::Number(i64::from(d.seconds)))],
            )?,
        ),
        step(Phase::Write, FW_MARKER.to_string()),
    ];
    let mut rules = String::new();
    for (port, proto) in &wanted {
        rules.push_str(&format!("ufw allow {port}/{proto} comment darwaza\n"));
    }
    // Политики по умолчанию — только если было иначе (или не прочитано).
    if fw.input_drop != Some(true) {
        rules.push_str("ufw default deny incoming\n");
    }
    if fw.output_accept != Some(true) {
        rules.push_str("ufw default allow outgoing\n");
    }
    // Нечего писать (правила на портах уже стоят, политики те же): пустой шаг не нужен.
    if !rules.trim().is_empty() {
        steps.push(step(Phase::Write, rules.trim_end().to_string()));
    }
    steps.push(step(Phase::Apply, "ufw --force enable".to_string()));
    let mut verify = String::from("ufw status | grep -E \"^Status: \"");
    let mut expect = vec![Expect {
        measure_id: all_ids[0].clone(),
        source: Source::SshdT,
        key: "Status:".to_string(),
        want: Want::Word("active".to_string()),
    }];
    for (port, proto) in &wanted {
        verify.push_str(&format!(
            "\nif ufw show added | grep -q \"ufw allow {port}/{proto}\"; then echo \"rule{port}{proto} yes\"; else echo \"rule{port}{proto} no\"; fi"
        ));
        expect.push(Expect {
            measure_id: all_ids[0].clone(),
            source: Source::SshdT,
            key: format!("rule{port}{proto}"),
            want: Want::Word("yes".to_string()),
        });
    }
    steps.push(step(Phase::VerifyEffective, verify));
    steps.push(step(Phase::VerifyLogin, String::new()));
    steps.push(step(Phase::DisarmDeadHand, render_cmd(&d.disarm, &[])?));
    steps.push(step(Phase::VerifyDisarm, verify_disarm_script(p)));
    steps.push(Step {
        phase: Phase::Cleanup,
        measure_ids: Vec::new(),
        script: cleanup_script(p),
    });
    steps.push(Step {
        phase: Phase::Release,
        measure_ids: Vec::new(),
        script: LOCK_RELEASE.to_string(),
    });
    let rollback = vec![
        step(Phase::Rollback, render_cmd(&d.rollback, &[])?),
        step(Phase::Rollback, FW_RESTORE_FILES.to_string()),
    ];
    // Список «закроется снаружи» входит в текст, а значит — в хеш.
    let mut closes = String::new();
    for (port, proto, process) in firewall_closes(facts, open) {
        closes.push_str(&format!("closes {port}/{proto} {}\n", process.unwrap_or_default()));
    }
    Ok(Plan {
        file: (String::new(), closes),
        steps,
        rollback,
        expect,
        chosen: all_ids,
        kept: Vec::new(),
        file_hash: None,
    })
}

/// «Снять меры» П2: выключить файрвол и убрать правила Darwaza (с комментарием
/// `darwaza`). Откат — файлы правил назад; файрвол включается, если до прогона
/// был включён.
fn build_firewall_removal(p: &'static Protocol, facts: &Facts) -> Result<Plan, PlanError> {
    let fw = facts.s2.fw.as_ref().ok_or(PlanError::NoFirewallFacts)?;
    let all_ids: Vec<String> = p.measures.iter().map(|m| m.id.to_string()).collect();
    let step = |phase: Phase, script: String| Step {
        phase,
        measure_ids: all_ids.clone(),
        script,
    };
    // Правило удаляется тем действием, каким оно прочитано (allow, limit…), а не словом allow.
    let mut ours: Vec<(String, &'static str)> = Vec::new();
    for r in fw.rules.iter().filter(|r| r.ours && r.incoming) {
        let word = match r.action {
            super::probe::UfwAction::Allow => "allow",
            super::probe::UfwAction::Limit => "limit",
            super::probe::UfwAction::Deny => "deny",
            super::probe::UfwAction::Reject => "reject",
            super::probe::UfwAction::Other => continue,
        };
        if let Some((port, proto)) = r.port {
            let spec = match proto {
                Some(pr) => format!("{port}/{pr}"),
                None => port.to_string(),
            };
            if !ours.iter().any(|(s, w)| *s == spec && *w == word) {
                ours.push((spec, word));
            }
        }
    }
    let mut deletes = String::new();
    for (spec, word) in &ours {
        deletes.push_str(&format!("ufw --force delete {word} {spec}\n"));
    }
    if deletes.is_empty() {
        deletes.push_str("test -d /run/darwaza-protect");
    }
    let steps = vec![
        Step {
            phase: Phase::Stage,
            measure_ids: Vec::new(),
            script: format!("{FW_STAGE}\n{LOCK_ACQUIRE}"),
        },
        step(Phase::Backup, format!("{FW_BACKUP}\n{FW_NOTE_STATUS}")),
        step(Phase::Write, FW_MARKER.to_string()),
        step(Phase::Apply, "ufw disable".to_string()),
        step(Phase::Write, deletes.trim_end().to_string()),
        step(
            Phase::VerifyEffective,
            "ufw status | grep -E \"^Status: \"\n\
             if ufw show added | grep -q \"comment 'darwaza'\"; then echo \"ours left\"; else echo \"ours none\"; fi"
                .to_string(),
        ),
        Step {
            phase: Phase::Cleanup,
            measure_ids: Vec::new(),
            script: cleanup_script(p),
        },
        Step {
            phase: Phase::Release,
            measure_ids: Vec::new(),
            script: LOCK_RELEASE.to_string(),
        },
    ];
    let rollback = vec![
        step(Phase::Rollback, "ufw disable".to_string()),
        step(Phase::Rollback, FW_RESTORE_FILES.to_string()),
        step(Phase::Rollback, FW_REENABLE.to_string()),
    ];
    Ok(Plan {
        file: (String::new(), String::new()),
        steps,
        rollback,
        expect: vec![Expect {
            measure_id: all_ids[0].clone(),
            source: Source::SshdT,
            key: "Status:".to_string(),
            want: Want::Word("inactive".to_string()),
        },
        Expect {
            measure_id: all_ids[0].clone(),
            source: Source::SshdT,
            key: "ours".to_string(),
            want: Want::Word("none".to_string()),
        }],
        chosen: all_ids,
        kept: Vec::new(),
        file_hash: None,
    })
}

/// Таймеры apt, которые П3 вправе включить (постоянные имена).
const APT_TIMERS: [&str; 2] = ["apt-daily.timer", "apt-daily-upgrade.timer"];

/// Имя таймера из состояния на устройстве — только из закрытого списка.
pub fn apt_timer(name: &str) -> Option<&'static str> {
    APT_TIMERS.iter().copied().find(|t| *t == name)
}

/// Таймеры, которые сейчас выключены и которые мы включим.
pub(crate) fn timers_to_enable(facts: &Facts) -> Vec<&'static str> {
    APT_TIMERS
        .iter()
        .copied()
        .filter(|t| {
            facts
                .s2
                .apt_timers
                .iter()
                .any(|(name, state)| name == t && state == "disabled")
        })
        .collect()
}

/// П3: пакет (если нет), свой файл apt, таймеры (если выключены). Запереть
/// себя нечем, поэтому без «мёртвой руки»; откат — прежний файл и таймеры,
/// которые включили мы. Пакет остаётся (удаление пакетов — не наше дело).
fn build_updates(p: &'static Protocol, facts: &Facts, chosen: &[&str]) -> Result<Plan, PlanError> {
    let requested = ordered(p, chosen)?;
    let all_ids = ids(&requested);
    let body = p.file_body(chosen, &[], &[]);
    let mut steps = Vec::new();
    let mut expect = Vec::new();
    let step = |phase: Phase, script: String| Step {
        phase,
        measure_ids: all_ids.clone(),
        script,
    };
    steps.push(Step {
        phase: Phase::Stage,
        measure_ids: Vec::new(),
        script: format!("{}\n{LOCK_ACQUIRE}", render_cmd(&p.file.stage, &[])?),
    });
    steps.push(step(Phase::Backup, render_cmd(&p.file.backup, &[])?));
    if !facts.s2.pkg {
        // Список пакетов обновляется перед установкой: по устаревшему пакета может не быть.
        steps.push(step(
            Phase::Install,
            "apt-get update -o DPkg::Lock::Timeout=60 || true\n\
             env DEBIAN_FRONTEND=noninteractive apt-get install -y -o DPkg::Lock::Timeout=60 unattended-upgrades"
                .to_string(),
        ));
    }
    let write = render_cmd(&p.file.write, &[])?;
    steps.push(step(Phase::Write, heredoc(&write, &body)));
    steps.push(step(Phase::Write, render_cmd(&p.file.commit, &[])?));
    let enable = timers_to_enable(facts);
    if !enable.is_empty() {
        steps.push(step(
            Phase::Apply,
            format!("systemctl enable --now {}", enable.join(" ")),
        ));
    }
    // Проверка: действующие значения apt, пакет, оба таймера.
    steps.push(step(
        Phase::VerifyEffective,
        "apt-config dump | grep -E \"^APT::Periodic::(Update-Package-Lists|Unattended-Upgrade) \"\n\
         dpkg -s unattended-upgrades | grep -E \"^Status: \"\n\
         echo \"timerupdate $(systemctl is-enabled apt-daily.timer 2>/dev/null || true)\"\n\
         echo \"timerupgrade $(systemctl is-enabled apt-daily-upgrade.timer 2>/dev/null || true)\""
            .to_string(),
    ));
    for line in p.measures.iter().flat_map(|m| m.lines) {
        if let Val::Word(w) = line.value {
            expect.push(Expect {
                measure_id: all_ids[0].clone(),
                source: Source::SshdT,
                key: line.key.to_string(),
                want: Want::Word(w.to_string()),
            });
        }
    }
    for (key, want) in [
        ("Status:", "install ok installed"),
        ("timerupdate", "enabled"),
        ("timerupgrade", "enabled"),
    ] {
        expect.push(Expect {
            measure_id: all_ids[0].clone(),
            source: Source::SshdT,
            key: key.to_string(),
            want: Want::Word(want.to_string()),
        });
    }
    steps.push(Step {
        phase: Phase::Cleanup,
        measure_ids: Vec::new(),
        script: cleanup_script(p),
    });
    steps.push(Step {
        phase: Phase::Release,
        measure_ids: Vec::new(),
        script: LOCK_RELEASE.to_string(),
    });

    let mut rollback = Vec::new();
    let prev = prev_path(p.file.path);
    rollback.push(step(
        Phase::Rollback,
        format!(
            "if test -e {prev}; then cp -p {prev} {path}; else rm -f {path}; fi",
            path = p.file.path
        ),
    ));
    rollback.push(step(Phase::Rollback, format!("rm -f {}", tmp_path(p.file.path))));
    if !enable.is_empty() {
        rollback.push(step(
            Phase::Rollback,
            format!("systemctl disable --now {}", enable.join(" ")),
        ));
    }
    Ok(Plan {
        file: (p.file.path.to_string(), body.clone()),
        steps,
        rollback,
        expect,
        chosen: all_ids,
        kept: Vec::new(),
        file_hash: Some(sha256_hex(&body)),
    })
}

/// Срок «мёртвой руки» на время установки пакета: apt может ждать замок долго.
const BF_INSTALL_ARM_SECONDS: i64 = 600;
const BF_TIMER: &str = "darwaza-rollback-bf.timer";
const BF_MARK_DIR: &str = "/var/lib/darwaza-protect";

/// Чем банить: сначала `nft`, иначе `iptables`. Нет ни той, ни другой — меры нет:
/// пакет nftables Darwaza не ставит никогда (условие `BanProgramPresent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BanProgram {
    Nft,
    Iptables,
}

pub fn ban_program(facts: &Facts) -> Option<BanProgram> {
    if facts.s2.nft {
        Some(BanProgram::Nft)
    } else if facts.s2.iptables {
        Some(BanProgram::Iptables)
    } else {
        None
    }
}

/// П5: fail2ban для SSH. Между установкой пакета и записью нашего файла служба,
/// если пакет её запускает, работает с настройкой пакета, без исключения адреса
/// человека: окно короткое и идёт под таймером. Порядок: «мёртвая рука» до установки с запасом на apt,
/// установка пакета (метка «ставила мера» — до неё), повторный взвод таймера
/// обычным сроком, запись файла, проверка, что таймер жив, включение, проверка.
/// Нет ни nft, ни iptables — меры нет (пакет nftables не ставим). Откат — убрать свой файл и выключить службу; пакет остаётся. Службу
/// nftables не включаем и не запускаем никогда: её настройка по умолчанию
/// начинается со сброса всех правил.
fn build_bruteforce(
    p: &'static Protocol,
    facts: &Facts,
    chosen: &[&str],
) -> Result<Plan, PlanError> {
    let requested = ordered(p, chosen)?;
    if requested.is_empty() {
        return Err(PlanError::Empty);
    }
    let d = p.dead_hand.ok_or(PlanError::NoUnit)?;
    let all_ids = ids(&requested);
    let program = ban_program(facts).ok_or(PlanError::NoBanProgram)?;
    let banaction = match program {
        BanProgram::Iptables => "iptables-allports",
        BanProgram::Nft => "nftables-allports",
    };
    let mut body = p.file_body(chosen, &[], &[]);
    body.push_str(&format!("banaction{}{banaction}\n", p.file.separator));
    // Адрес человека — только если он разобрался как IP (из `SSH_CONNECTION`).
    let mut ignore = String::from("127.0.0.1/8 ::1");
    if let Some(addr) = facts.s2.client_addr.as_deref() {
        if addr.parse::<std::net::IpAddr>().is_ok() {
            ignore.push(' ');
            ignore.push_str(addr);
        }
    }
    body.push_str(&format!("ignoreip{}{ignore}\n", p.file.separator));
    if body.lines().any(|l| l == DELIMITER) {
        return Err(PlanError::Render("heredoc".into()));
    }
    let step = |phase: Phase, script: String| Step {
        phase,
        measure_ids: all_ids.clone(),
        script,
    };
    let arm = |seconds: i64| -> Result<String, PlanError> {
        render_cmd(&d.arm, &[("seconds", Value::Number(seconds))])
    };
    let mut steps = vec![
        Step {
            phase: Phase::Stage,
            measure_ids: Vec::new(),
            script: format!("{}\n{LOCK_ACQUIRE}", render_cmd(&p.file.stage, &[])?),
        },
        step(Phase::Backup, render_cmd(&p.file.backup, &[])?),
        step(Phase::ArmDeadHand, arm(BF_INSTALL_ARM_SECONDS)?),
    ];
    // Пакет ставится, только если его нет. Метка — до установки: оборванная
    // установка и откат её не стирают, и повторный запуск не примет пакет за чужой.
    if !facts.s2.f2b_cmd {
        let packages = "fail2ban python3-systemd";
        steps.push(step(
            Phase::Install,
            format!(
                "install -d -m 0755 {BF_MARK_DIR}\n\
                 touch {BF_MARK_DIR}/fail2ban.ours\n\
                 apt-get update -o DPkg::Lock::Timeout=60 || true"
            ),
        ));
        steps.push(step(
            Phase::Install,
            format!(
                "env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends -o DPkg::Lock::Timeout=60 {packages}"
            ),
        ));
    }
    // Таймер взводится заново обычным сроком; сорвавшийся (не найденный) —
    // ошибка шага и откат.
    steps.push(step(
        Phase::ArmDeadHand,
        format!("{}\n{}", render_cmd(&d.disarm, &[])?, arm(i64::from(d.seconds))?),
    ));
    let write = render_cmd(&p.file.write, &[])?;
    steps.push(step(Phase::Write, heredoc(&write, &body)));
    steps.push(step(Phase::Write, render_cmd(&p.file.commit, &[])?));
    // Таймер жив, прежде чем служба включится: иначе она встала бы без страховки.
    steps.push(step(
        Phase::Validate,
        format!("systemctl is-active --quiet {BF_TIMER}"),
    ));
    if let Some(validate) = p.file.validate {
        steps.push(step(Phase::Validate, render_cmd(&validate, &[])?));
    }
    // Запуск и ожидание сокета: `enable --now` возвращается раньше, чем сервер
    // fail2ban открыл сокет, и следующая команда падала бы на исправном сервере.
    steps.push(step(Phase::Apply, render_cmd(&p.file.apply, &[])?));
    steps.push(step(Phase::Apply, "systemctl restart fail2ban".to_string()));
    steps.push(step(
        Phase::Apply,
        "for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do if fail2ban-client ping >/dev/null 2>&1; then exit 0; fi; sleep 1; done; exit 1"
            .to_string(),
    ));
    // Программа должна не просто лежать на диске, а работать (в контейнере без
    // nf_tables `nft` есть, а бан не встанет).
    let probe = match program {
        BanProgram::Iptables => "iptables -S",
        _ => "nft list tables",
    };
    let mut expect = Vec::new();
    for (key, want) in [
        ("active", Want::Word("active".into())),
        ("jail", Want::Word("yes".into())),
        ("prog", Want::Word("yes".into())),
        ("maxretry", Want::Number(5)),
        ("bantime", Want::Number(3600)),
    ] {
        expect.push(Expect {
            measure_id: all_ids[0].clone(),
            source: Source::SshdT,
            key: key.to_string(),
            want,
        });
    }
    steps.push(step(
        Phase::VerifyEffective,
        format!(
            "echo \"active $(systemctl is-active fail2ban || true)\"\n\
             if fail2ban-client status sshd >/dev/null 2>&1; then echo \"jail yes\"; else echo \"jail no\"; fi\n\
             if {probe} >/dev/null 2>&1; then echo \"prog yes\"; else echo \"prog no\"; fi\n\
             echo \"maxretry $(fail2ban-client get sshd maxretry)\"\n\
             echo \"bantime $(fail2ban-client get sshd bantime)\""
        ),
    ));
    steps.push(step(Phase::VerifyLogin, String::new()));
    steps.push(step(Phase::DisarmDeadHand, render_cmd(&d.disarm, &[])?));
    steps.push(step(Phase::VerifyDisarm, verify_disarm_script(p)));
    steps.push(Step {
        phase: Phase::Cleanup,
        measure_ids: Vec::new(),
        script: cleanup_script(p),
    });
    steps.push(Step {
        phase: Phase::Release,
        measure_ids: Vec::new(),
        script: LOCK_RELEASE.to_string(),
    });
    let mut rollback = vec![step(Phase::Rollback, render_cmd(&d.rollback, &[])?)];
    // Пакет, который мы пытались поставить, не встал: метка «ставила мера» не
    // остаётся, иначе чужой fail2ban, поставленный потом, сошёл бы за наш.
    if !facts.s2.f2b_cmd {
        rollback.push(step(
            Phase::Rollback,
            format!(
                "if command -v fail2ban-client >/dev/null 2>&1; then true; else rm -f {BF_MARK_DIR}/fail2ban.ours; fi"
            ),
        ));
    }
    rollback.push(step(Phase::Rollback, format!("rm -f {}", tmp_path(p.file.path))));
    let file_hash = sha256_hex(&body);
    Ok(Plan {
        file: (p.file.path.to_string(), body),
        steps,
        rollback,
        expect,
        chosen: all_ids,
        kept: Vec::new(),
        file_hash: Some(file_hash),
    })
}

/// «Снять меры» П5: убрать свой файл и выключить службу. Пакет, nftables и
/// метка остаются. Откат — вернуть файл из копии, а службу — к тому, что было.
fn build_bruteforce_removal(p: &'static Protocol) -> Result<Plan, PlanError> {
    let all_ids: Vec<String> = p.measures.iter().map(|m| m.id.to_string()).collect();
    let step = |phase: Phase, script: String| Step {
        phase,
        measure_ids: all_ids.clone(),
        script,
    };
    let prev = prev_path(p.file.path);
    let steps = vec![
        Step {
            phase: Phase::Stage,
            measure_ids: Vec::new(),
            script: format!("{}\n{LOCK_ACQUIRE}", render_cmd(&p.file.stage, &[])?),
        },
        step(
            Phase::Backup,
            format!("{}\n{BF_NOTE_SERVICE}", render_cmd(&p.file.backup, &[])?),
        ),
        step(Phase::Write, render_cmd(&p.file.remove, &[])?),
        step(Phase::Apply, "systemctl disable --now fail2ban".to_string()),
        step(
            Phase::VerifyEffective,
            "echo \"active $(systemctl is-active fail2ban || true)\"".to_string(),
        ),
        Step {
            phase: Phase::Cleanup,
            measure_ids: Vec::new(),
            script: cleanup_script(p),
        },
        Step {
            phase: Phase::Release,
            measure_ids: Vec::new(),
            script: LOCK_RELEASE.to_string(),
        },
    ];
    let rollback = vec![
        step(
            Phase::Rollback,
            format!(
                "if test -e {prev}; then cp -p {prev} {path}; fi",
                path = p.file.path
            ),
        ),
        step(Phase::Rollback, BF_RESTORE_SERVICE.to_string()),
    ];
    Ok(Plan {
        file: (p.file.path.to_string(), String::new()),
        steps,
        rollback,
        expect: vec![Expect {
            measure_id: all_ids[0].clone(),
            source: Source::SshdT,
            key: "active".to_string(),
            want: Want::Word("inactive".to_string()),
        }],
        chosen: all_ids,
        kept: Vec::new(),
        file_hash: None,
    })
}

/// Собрать текст прогона.
pub fn build(
    p: &'static Protocol,
    facts: &Facts,
    chosen: &[&str],
    choices: &[(&str, &str)],
) -> Result<Plan, PlanError> {
    if p.id == "updates" {
        return build_updates(p, facts, chosen);
    }
    if p.id == "bruteforce" {
        return build_bruteforce(p, facts, chosen);
    }
    if p.id == "firewall" {
        // Порты, которые человек оставляет открытыми, приходят парами `("open", "443/tcp")`.
        let open: Vec<(u16, &'static str)> = choices
            .iter()
            .filter(|(k, _)| *k == "open")
            .filter_map(|(_, v)| parse_open(v))
            .collect();
        return build_firewall(p, facts, &open);
    }
    // Что просил человек, и что уже стоит от нас: файл пишется целиком.
    let requested = ordered(p, chosen)?;
    let (kept, kept_choices) = kept_measures(p, facts, chosen);
    let merged: Vec<&str> = chosen.iter().copied().chain(kept.iter().copied()).collect();
    let mut merged_choices: Vec<(&str, &str)> = choices.to_vec();
    for &(k, v) in &kept_choices {
        if !merged_choices.iter().any(|(ck, _)| *ck == k) {
            merged_choices.push((k, v));
        }
    }
    let list = ordered(p, &merged)?;
    let all_ids = ids(&list);
    let requested_ids = ids(&requested);
    let prior: Vec<(&str, i64)> = facts.sysctl.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let existing_lines: &[(String, String)] = match p.id {
        "ssh" => &facts.our_ssh_lines,
        "kernel" => &facts.our_sysctl_lines,
        _ => &[],
    };
    let mut body = p.file_body_partial(&merged, &merged_choices, &prior, &kept, existing_lines);
    // Старый sshd (до 8.7) держит клавиатурный ввод под вторым именем: если
    // `sshd -T` его называет, выключаем и его, иначе вопросы останутся.
    let legacy_challenge = list_has(&merged, "ssh.a1-kbdinteractive")
        && facts
            .sshd
            .as_ref()
            .is_some_and(|s| s.contains_key("challengeresponseauthentication"));
    if legacy_challenge {
        body.push_str(&format!("{LEGACY_CHALLENGE}{}no\n", p.file.separator));
    }
    // Конец heredoc — отдельная строка: тело, в котором она есть, оборвало бы его.
    if body.lines().any(|l| l == DELIMITER) {
        return Err(PlanError::Render("heredoc".into()));
    }
    let choices = merged_choices.as_slice();

    let mut steps = Vec::new();
    let mut rollback = Vec::new();
    let mut expect = Vec::new();
    let step = |phase: Phase, script: String, ids: &[String]| Step {
        phase,
        measure_ids: ids.to_vec(),
        script,
    };
    let unit_values =
        |unit: Option<&'static str>| -> Result<Vec<(&'static str, Value)>, PlanError> {
            let unit = unit.ok_or(PlanError::NoUnit)?;
            Ok(vec![("unit", Value::Word(unit.to_string()))])
        };

    steps.push(step(
        Phase::Stage,
        format!("{}\n{LOCK_ACQUIRE}", render_cmd(&p.file.stage, &[])?),
        &[],
    ));
    steps.push(step(Phase::Backup, render_cmd(&p.file.backup, &[])?, &[]));

    // Сохранить значения у интерфейсов до изменения (D6).
    let iface_measure = requested.iter().find(|m| m.per_interface.is_some());
    if let Some(m) = iface_measure {
        if let Rollback::SavedInterfaceValues { save, restore, .. } = m.rollback {
            steps.push(step(
                Phase::Backup,
                render_cmd(&save, &[])?,
                &[m.id.to_string()],
            ));
            rollback.push(step(
                Phase::Rollback,
                render_cmd(&restore, &[])?,
                &[m.id.to_string()],
            ));
        }
    }

    // «Мёртвая рука» взводится до записи файла.
    if let Some(d) = p.dead_hand {
        let mut values = unit_values(facts.unit)?;
        values.push(("seconds", Value::Number(i64::from(d.seconds))));
        steps.push(step(
            Phase::ArmDeadHand,
            render_cmd(&d.arm, &values)?,
            &all_ids,
        ));
    }

    let write = render_cmd(&p.file.write, &[])?;
    steps.push(step(Phase::Write, heredoc(&write, &body), &all_ids));
    steps.push(step(
        Phase::Write,
        render_cmd(&p.file.commit, &[])?,
        &all_ids,
    ));
    if let Some(validate) = p.file.validate {
        steps.push(step(Phase::Validate, render_cmd(&validate, &[])?, &all_ids));
    }
    let apply_values = if p.file.apply.slots.is_empty() {
        Vec::new()
    } else {
        unit_values(facts.unit)?
    };
    steps.push(step(
        Phase::Apply,
        render_cmd(&p.file.apply, &apply_values)?,
        &all_ids,
    ));

    // Нули у каждого нынешнего интерфейса сразу (D6): `sysctl -p` их не трогает.
    if let Some(m) = iface_measure {
        if let Some(keys) = m.per_interface {
            let globs: Vec<String> = keys
                .iter()
                .map(|k| format!("/proc/sys/net/ipv4/conf/*/{k}"))
                .collect();
            steps.push(step(
                Phase::Apply,
                format!("for f in {}; do echo 0 > \"$f\"; done", globs.join(" ")),
                &[m.id.to_string()],
            ));
        }
    }

    // Проверка действующего значения и ожидания по строкам.
    for m in &list {
        for line in m.lines {
            let source = match m.check {
                Check::Sysctl => Source::Sysctl,
                Check::SshdEffective => Source::SshdT,
                // У мер без своего файла (П3, П2) проверки собираются отдельно.
                Check::Apt | Check::Ufw | Check::Fail2ban => continue,
            };
            let key = match source {
                Source::Sysctl => line.key.to_string(),
                Source::SshdT => line.key.to_lowercase(),
            };
            let want = match (line.value, line.cmp) {
                (Val::Number(n), Cmp::AtLeast) => Want::AtLeast(n),
                (Val::Number(n), Cmp::AtMost) => Want::AtMost(n),
                (Val::Number(n), Cmp::Eq) => Want::Number(n),
                (Val::Word(w), _) => Want::Word(w.to_string()),
                (Val::Choice(options), _) => {
                    let chosen = choices
                        .iter()
                        .find(|(k, _)| *k == line.key)
                        .map(|(_, v)| *v)
                        .filter(|v| options.contains(v))
                        .unwrap_or(options[0]);
                    // `no` строже `prohibit-password`; своё значение или строже.
                    if chosen == "prohibit-password" {
                        Want::OneOf(vec![
                            "prohibit-password".into(),
                            "without-password".into(),
                            "forced-commands-only".into(),
                            "no".into(),
                        ])
                    } else {
                        Want::Word(chosen.to_string())
                    }
                }
            };
            expect.push(Expect {
                measure_id: m.id.to_string(),
                source,
                key,
                want,
            });
        }
    }
    if legacy_challenge {
        expect.push(Expect {
            measure_id: "ssh.a1-kbdinteractive".to_string(),
            source: Source::SshdT,
            key: LEGACY_CHALLENGE.to_lowercase(),
            want: Want::Word("no".to_string()),
        });
    }
    match p.measures.first().map(|m| m.check) {
        Some(Check::Sysctl) => {
            let keys: Vec<&str> = list
                .iter()
                .flat_map(|m| m.lines.iter().map(|l| l.key))
                .collect();
            steps.push(step(
                Phase::VerifyEffective,
                keys.iter()
                    .map(|k| format!("echo \"{k}=$(sysctl -n {k})\""))
                    .collect::<Vec<_>>()
                    .join("\n"),
                &all_ids,
            ));
            if let Some(m) = iface_measure {
                steps.push(step(
                    Phase::VerifyEffective,
                    "grep -H . /proc/sys/net/ipv4/conf/*/accept_redirects /proc/sys/net/ipv4/conf/*/send_redirects"
                        .to_string(),
                    &[m.id.to_string()],
                ));
            }
        }
        _ => steps.push(step(
            Phase::VerifyEffective,
            "sshd -T".to_string(),
            &all_ids,
        )),
    }
    if p.can_lock_out {
        // Новое соединение делает само ядро (К7): скрипта нет.
        steps.push(step(Phase::VerifyLogin, String::new(), &all_ids));
        if let Some(d) = p.dead_hand {
            steps.push(step(
                Phase::DisarmDeadHand,
                render_cmd(&d.disarm, &[])?,
                &all_ids,
            ));
            steps.push(step(Phase::VerifyDisarm, verify_disarm_script(p), &all_ids));
        }
    }

    steps.push(step(Phase::Cleanup, cleanup_script(p), &[]));
    steps.push(step(Phase::Release, LOCK_RELEASE.to_string(), &[]));

    // Откат: у SSH — постоянная команда мёртвой руки; у ядра — прежние числа и
    // свой файл (вернуть прежний или убрать).
    match p.dead_hand {
        Some(d) => {
            let values = unit_values(facts.unit)?;
            rollback.push(step(
                Phase::Rollback,
                render_cmd(&d.rollback, &values)?,
                &all_ids,
            ));
        }
        None => {
            for m in &requested {
                // У D6 прежние числа `all` и `default` возвращаются теми же командами.
                let numbers = match m.rollback {
                    Rollback::PriorNumbers { restore } => Some(restore),
                    Rollback::SavedInterfaceValues { numbers, .. } => Some(numbers),
                    Rollback::PriorFile { .. } => None,
                };
                if let Some(restore) = numbers {
                    for line in m.lines {
                        // Строка, которую файл не писал (уже строже), не откатывается.
                        if !body.contains(&format!("{}{}", line.key, p.file.separator)) {
                            continue;
                        }
                        let Some(old) = facts.sysctl.get(line.key) else {
                            continue;
                        };
                        let values = [
                            ("key", Value::Word(line.key.to_string())),
                            ("prior", Value::Number(*old)),
                        ];
                        rollback.push(step(
                            Phase::Rollback,
                            render_cmd(&restore, &values)?,
                            &[m.id.to_string()],
                        ));
                    }
                }
            }
            let prev = prev_path(p.file.path);
            rollback.push(step(
                Phase::Rollback,
                format!(
                    "if test -e {prev}; then cp -p {prev} {path}; else rm -f {path}; fi",
                    path = p.file.path
                ),
                &all_ids,
            ));
        }
    }
    // Оборванная запись могла оставить временный файл.
    rollback.push(step(
        Phase::Rollback,
        format!("rm -f {}", tmp_path(p.file.path)),
        &all_ids,
    ));

    let file_hash = sha256_hex(&body);
    Ok(Plan {
        file: (p.file.path.to_string(), body),
        steps,
        rollback,
        expect,
        chosen: requested_ids,
        kept: kept.iter().map(|s| (*s).to_string()).collect(),
        file_hash: Some(file_hash),
    })
}

/// «Снять меры Darwaza»: убрать свой файл протокола. Тот же цикл, что у
/// прогона: копия прежнего, «мёртвая рука» там, где можно запереть себя,
/// проверка синтаксиса, перечитывание, проверка входа, откат. У ядра
/// значения, выставленные на ходу, остаются до перезагрузки: файла нет,
/// и после неё вернётся то, что было.
pub fn build_removal(p: &'static Protocol, facts: &Facts) -> Result<Plan, PlanError> {
    if p.id == "firewall" {
        return build_firewall_removal(p, facts);
    }
    if p.id == "bruteforce" {
        return build_bruteforce_removal(p);
    }
    let mut plan = build_removal_file(p, facts)?;
    // П3: таймеры, которые включили мы, выключаются; остальные не трогаем.
    if p.id == "updates" && !facts.s2.timers_ours.is_empty() {
        let list = facts.s2.timers_ours.join(" ");
        let at = plan
            .steps
            .iter()
            .position(|s| s.phase == Phase::Cleanup)
            .unwrap_or(plan.steps.len());
        let ids = plan.chosen.clone();
        plan.steps.insert(
            at,
            Step {
                phase: Phase::Apply,
                measure_ids: ids.clone(),
                script: format!("systemctl disable --now {list}"),
            },
        );
        // Откат включает только те, что были включены: остальные выключил человек.
        let on: Vec<&str> = facts
            .s2
            .timers_ours
            .iter()
            .copied()
            .filter(|t| {
                let mut known = facts.s2.apt_timers.iter();
                known.any(|(name, state)| name == t && state == "enabled")
            })
            .collect();
        if !on.is_empty() {
            plan.rollback.push(Step {
                phase: Phase::Rollback,
                measure_ids: ids,
                script: format!("systemctl enable --now {}", on.join(" ")),
            });
        }
    }
    Ok(plan)
}

fn build_removal_file(p: &'static Protocol, facts: &Facts) -> Result<Plan, PlanError> {
    let all_ids: Vec<String> = p.measures.iter().map(|m| m.id.to_string()).collect();
    let step = |phase: Phase, script: String| Step {
        phase,
        measure_ids: all_ids.clone(),
        script,
    };
    let unit_values = || -> Result<Vec<(&'static str, Value)>, PlanError> {
        let unit = facts.unit.ok_or(PlanError::NoUnit)?;
        Ok(vec![("unit", Value::Word(unit.to_string()))])
    };
    let mut steps = vec![
        step(
            Phase::Stage,
            format!("{}\n{LOCK_ACQUIRE}", render_cmd(&p.file.stage, &[])?),
        ),
        step(Phase::Backup, render_cmd(&p.file.backup, &[])?),
    ];
    if let Some(d) = p.dead_hand {
        let mut values = unit_values()?;
        values.push(("seconds", Value::Number(i64::from(d.seconds))));
        steps.push(step(Phase::ArmDeadHand, render_cmd(&d.arm, &values)?));
    }
    steps.push(step(Phase::Write, render_cmd(&p.file.remove, &[])?));
    if let Some(validate) = p.file.validate {
        steps.push(step(Phase::Validate, render_cmd(&validate, &[])?));
    }
    // У ядра перечитывать нечего: удалённый файл ничего не меняет на ходу.
    if p.can_lock_out {
        steps.push(step(
            Phase::Apply,
            render_cmd(&p.file.apply, &unit_values()?)?,
        ));
        steps.push(step(Phase::VerifyLogin, String::new()));
        if let Some(d) = p.dead_hand {
            steps.push(step(Phase::DisarmDeadHand, render_cmd(&d.disarm, &[])?));
            steps.push(step(Phase::VerifyDisarm, verify_disarm_script(p)));
        }
    }
    steps.push(Step {
        phase: Phase::Cleanup,
        measure_ids: Vec::new(),
        script: cleanup_script(p),
    });
    steps.push(Step {
        phase: Phase::Release,
        measure_ids: Vec::new(),
        script: LOCK_RELEASE.to_string(),
    });
    let rollback = match p.dead_hand {
        Some(d) => vec![step(
            Phase::Rollback,
            render_cmd(&d.rollback, &unit_values()?)?,
        )],
        None => {
            let prev = prev_path(p.file.path);
            vec![step(
                Phase::Rollback,
                format!(
                    "if test -e {prev}; then cp -p {prev} {path}; fi",
                    path = p.file.path
                ),
            )]
        }
    };
    Ok(Plan {
        file: (p.file.path.to_string(), String::new()),
        steps,
        rollback,
        expect: Vec::new(),
        chosen: all_ids,
        kept: Vec::new(),
        file_hash: None,
    })
}

/// Факты сервера для тестов этого и соседних модулей.
#[cfg(test)]
pub(crate) fn tests_facts() -> Facts {
    use super::probe::Sudo;
    use std::collections::HashMap;

    Facts {
        root: true,
        sudo: Sudo::Root,
        groups: vec![],
        systemd: true,
        unit: Some("ssh"),
        distro_id: "debian".into(),
        now: 1000,
        sshd: None,
        include_dir: true,
        our_ssh_hash: None,
        our_sysctl_hash: None,
        our_ssh_lines: Vec::new(),
        our_sysctl_lines: Vec::new(),
        our_unreadable: false,
        our_ssh_unreadable: false,
        our_sysctl_unreadable: false,
        leftover: false,
        leftover_dir: false,
        leftover_timer: false,
        leftover_timer_active: false,
        lock_age: None,
        sysctl: HashMap::from([
            ("kernel.kptr_restrict".to_string(), 0),
            ("kernel.dmesg_restrict".to_string(), 2),
            ("net.ipv4.tcp_syncookies".to_string(), 0),
        ]),
        iface: vec![],
        sysctl_files: vec![],
        s2: super::probe::Stage2Facts {
            sshd_ports: vec![22],
            fw: Some(super::probe::FirewallFacts::default()),
            // П5 без программы блокировки не строится: в общих фактах она есть.
            nft: true,
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        tests_facts()
    }

    #[test]
    fn a_second_run_keeps_what_the_first_one_put_in_our_file() {
        let mut f = facts();
        // Первый прогон поставил D4; сейчас значения уже его, файл держит строки.
        f.sysctl.insert("kernel.kptr_restrict".into(), 1);
        f.sysctl.insert("kernel.dmesg_restrict".into(), 1);
        f.our_sysctl_hash = Some("a".repeat(64));
        f.our_sysctl_lines = vec![
            ("kernel.kptr_restrict".into(), "1".into()),
            ("kernel.dmesg_restrict".into(), "1".into()),
        ];
        let p = protocol("kernel").unwrap();
        let plan = build(p, &f, &["kernel.d7"], &[]).unwrap();
        assert!(plan.file.1.contains("net.ipv4.tcp_syncookies = 1\n"));
        assert!(
            plan.file.1.contains("kernel.kptr_restrict = 1\n"),
            "{}",
            plan.file.1
        );
        assert!(plan.file.1.contains("kernel.dmesg_restrict = 1\n"));
        assert_eq!(plan.chosen, ["kernel.d7"]);
        assert_eq!(plan.kept, ["kernel.d4"]);
        // Проверка после записи идёт по всем строкам файла.
        assert!(plan.expect.iter().any(|e| e.key == "kernel.kptr_restrict"));
        assert!(plan
            .expect
            .iter()
            .any(|e| e.key == "net.ipv4.tcp_syncookies"));
    }

    #[test]
    fn a_second_ssh_run_keeps_the_chosen_value_of_the_first() {
        let mut f = facts();
        f.our_ssh_lines = vec![
            ("PermitRootLogin".into(), "no".into()),
            ("X11Forwarding".into(), "no".into()),
            // Чужие значения и ключи не наши: в файл не идут.
            ("MaxAuthTries".into(), "99".into()),
            ("Banner".into(), "/etc/issue".into()),
        ];
        let p = protocol("ssh").unwrap();
        let plan = build(p, &f, &["ssh.a3"], &[]).unwrap();
        assert!(plan.file.1.contains("PermitEmptyPasswords no\n"));
        assert!(
            plan.file.1.contains("PermitRootLogin no\n"),
            "{}",
            plan.file.1
        );
        assert!(plan.file.1.contains("X11Forwarding no\n"));
        assert!(!plan.file.1.contains("MaxAuthTries"));
        assert!(!plan.file.1.contains("Banner"));
        assert_eq!(plan.kept, ["ssh.a2", "ssh.a7"]);
    }

    #[test]
    fn an_old_sshd_also_gets_the_legacy_challenge_response_switched_off() {
        let p = protocol("ssh").unwrap();
        let sshd = |extra: &[(&str, &str)]| {
            let mut m: std::collections::HashMap<String, String> = [
                ("port", "22"),
                ("permitrootlogin", "yes"),
                ("kbdinteractiveauthentication", "yes"),
            ]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
            for (k, v) in extra {
                m.insert(k.to_string(), v.to_string());
            }
            Some(m)
        };
        let mut f = facts();
        f.sshd = sshd(&[("challengeresponseauthentication", "yes")]);
        let old = build(p, &f, &["ssh.a1-kbdinteractive"], &[]).unwrap();
        assert!(old.file.1.contains("KbdInteractiveAuthentication no\n"));
        assert!(old.file.1.contains("ChallengeResponseAuthentication no\n"));
        assert!(old.expect.iter().any(|e| e.key == "challengeresponseauthentication"));
        // Новый sshd второго имени не знает: строки нет.
        f.sshd = sshd(&[]);
        let new = build(p, &f, &["ssh.a1-kbdinteractive"], &[]).unwrap();
        assert!(!new.file.1.contains("ChallengeResponse"));
    }

    #[test]
    fn d6_also_returns_all_and_default_numbers_on_rollback() {
        let p = protocol("kernel").unwrap();
        let mut f = facts();
        f.sysctl.insert("net.ipv4.conf.all.accept_redirects".into(), 1);
        f.sysctl.insert("net.ipv4.conf.default.accept_redirects".into(), 1);
        f.sysctl.insert("net.ipv4.conf.all.send_redirects".into(), 1);
        f.sysctl.insert("net.ipv4.conf.default.send_redirects".into(), 1);
        f.sysctl.insert("net.ipv4.conf.all.accept_source_route".into(), 1);
        let plan = build(p, &f, &["kernel.d6"], &[]).unwrap();
        let back: Vec<&str> = plan.rollback.iter().map(|s| s.script.as_str()).collect();
        assert!(back.contains(&"sysctl -w net.ipv4.conf.all.accept_source_route=1"), "{back:?}");
        assert!(back.contains(&"sysctl -w net.ipv4.conf.all.accept_redirects=1"));
        assert!(back.iter().any(|s| s.contains("iface.prev")));
    }

    #[test]
    fn the_kernel_plan_writes_one_file_and_applies_only_it() {
        let p = protocol("kernel").unwrap();
        let plan = build(p, &facts(), &["kernel.d4", "kernel.d7"], &[]).unwrap();
        // dmesg_restrict уже 2 — строже нужного, в файл не идёт.
        assert!(plan.file.1.contains("kernel.kptr_restrict = 1\n"));
        assert!(!plan.file.1.contains("dmesg_restrict"));
        assert!(plan.file.1.contains("net.ipv4.tcp_syncookies = 1\n"));
        let scripts: Vec<&str> = plan.steps.iter().map(|s| s.script.as_str()).collect();
        assert!(scripts
            .iter()
            .any(|s| s.contains("<<'DZEOF'\n# Created by Darwaza")));
        assert!(scripts.contains(&"sysctl -p /etc/sysctl.d/90-darwaza-harden.conf"));
        assert!(!scripts.iter().any(|s| s.contains("--system")));
        // Мёртвой руки у ядра нет.
        assert!(plan.steps.iter().all(|s| s.phase != Phase::ArmDeadHand));
        // Откат: прежние числа только у записанных строк и возврат файла.
        let back: Vec<&str> = plan.rollback.iter().map(|s| s.script.as_str()).collect();
        assert!(back.contains(&"sysctl -w kernel.kptr_restrict=0"));
        assert!(back.contains(&"sysctl -w net.ipv4.tcp_syncookies=0"));
        assert!(!back.iter().any(|s| s.contains("dmesg_restrict")));
        // Последним идёт уборка временного файла записи, перед ней — возврат файла.
        assert_eq!(*back.last().unwrap(), "rm -f /etc/sysctl.d/.90-darwaza-harden.conf.new");
        assert!(back[back.len() - 2]
            .starts_with("if test -e /run/darwaza-protect/90-darwaza-harden.conf.prev"));
    }

    #[test]
    fn the_ssh_plan_arms_the_dead_hand_first_and_disarms_it_last() {
        let p = protocol("ssh").unwrap();
        let plan = build(p, &facts(), &["ssh.a3", "ssh.a9"], &[]).unwrap();
        let phases: Vec<Phase> = plan.steps.iter().map(|s| s.phase).collect();
        let pos = |ph| phases.iter().position(|p| *p == ph).unwrap();
        assert!(pos(Phase::ArmDeadHand) < pos(Phase::Write));
        assert!(pos(Phase::Write) < pos(Phase::Validate));
        assert!(pos(Phase::Validate) < pos(Phase::Apply));
        assert!(pos(Phase::Apply) < pos(Phase::VerifyEffective));
        assert!(pos(Phase::VerifyEffective) < pos(Phase::VerifyLogin));
        assert!(pos(Phase::VerifyLogin) < pos(Phase::DisarmDeadHand));
        // После снятия таймера — проверка, уборка следа и снятие метки.
        assert!(pos(Phase::DisarmDeadHand) < pos(Phase::Cleanup));
        assert_eq!(phases[phases.len() - 2], Phase::Cleanup);
        assert_eq!(*phases.last().unwrap(), Phase::Release);
        let arm = &plan.steps[pos(Phase::ArmDeadHand)].script;
        assert!(arm.contains("--on-active=300"), "{arm}");
        assert!(arm.contains("systemctl reload ssh"), "{arm}");
        let apply = &plan.steps[pos(Phase::Apply)].script;
        assert_eq!(apply, "systemctl reload ssh");
        assert_eq!(plan.steps[pos(Phase::Validate)].script, "sshd -t");
        assert!(
            plan.rollback.len() == 2 && plan.rollback[0].script.contains("systemctl reload ssh")
        );
        // Своя проверка входа — без скрипта.
        assert_eq!(plan.steps[pos(Phase::VerifyLogin)].script, "");
    }

    #[test]
    fn the_unit_is_one_of_two_and_missing_means_no_plan() {
        let p = protocol("ssh").unwrap();
        let mut f = facts();
        f.unit = Some("sshd");
        let plan = build(p, &f, &["ssh.a3"], &[]).unwrap();
        assert!(plan
            .steps
            .iter()
            .any(|s| s.script == "systemctl reload sshd"));
        f.unit = None;
        assert_eq!(build(p, &f, &["ssh.a3"], &[]), Err(PlanError::NoUnit));
    }

    #[test]
    fn removal_takes_the_same_cycle_and_never_writes_a_file() {
        let ssh = build_removal(protocol("ssh").unwrap(), &facts()).unwrap();
        let phases: Vec<Phase> = ssh.steps.iter().map(|s| s.phase).collect();
        let at = |ph| phases.iter().position(|p| *p == ph).unwrap();
        assert!(at(Phase::ArmDeadHand) < at(Phase::Write));
        assert!(at(Phase::Write) < at(Phase::Validate));
        assert!(at(Phase::Apply) < at(Phase::VerifyLogin));
        assert!(at(Phase::VerifyLogin) < at(Phase::DisarmDeadHand));
        assert_eq!(*phases.last().unwrap(), Phase::Release);
        assert!(ssh.steps.iter().all(|s| !s.script.contains("<<'DZEOF'")));
        assert!(ssh
            .steps
            .iter()
            .any(|s| s.script == "rm -f /etc/ssh/sshd_config.d/01-darwaza-harden.conf"));
        assert!(ssh.file.1.is_empty() && ssh.expect.is_empty());

        let kernel = build_removal(protocol("kernel").unwrap(), &facts()).unwrap();
        assert!(kernel
            .steps
            .iter()
            .all(|s| s.phase != Phase::ArmDeadHand && s.phase != Phase::VerifyLogin));
        assert!(kernel.steps.iter().all(|s| !s.script.contains("sysctl -p")));
        // Откат ядра только возвращает прежний файл, если он был.
        assert!(kernel.rollback[0].script.starts_with(
            "if test -e /run/darwaza-protect/90-darwaza-harden.conf.prev; then cp -p"
        ));
        assert!(!kernel.rollback[0].script.contains("rm -f"));
    }

    #[test]
    fn an_unknown_or_empty_choice_is_refused() {
        let p = protocol("ssh").unwrap();
        assert_eq!(build(p, &facts(), &[], &[]), Err(PlanError::Empty));
        assert_eq!(
            build(p, &facts(), &["kernel.d1"], &[]),
            Err(PlanError::UnknownMeasure("kernel.d1".into()))
        );
    }

    #[test]
    fn d6_saves_zeroes_and_restores_every_interface() {
        let p = protocol("kernel").unwrap();
        let plan = build(p, &facts(), &["kernel.d6"], &[]).unwrap();
        let scripts: Vec<&str> = plan.steps.iter().map(|s| s.script.as_str()).collect();
        assert!(scripts.iter().any(|s| s
            .starts_with("grep -H . /proc/sys/net/ipv4/conf/*/accept_redirects")
            && s.contains("> /run/darwaza-protect/iface.prev")));
        assert!(scripts.contains(
            &"for f in /proc/sys/net/ipv4/conf/*/accept_redirects /proc/sys/net/ipv4/conf/*/send_redirects; do echo 0 > \"$f\"; done"
        ));
        assert!(plan
            .rollback
            .iter()
            .any(|s| s.script.contains("iface.prev")));
    }

    #[test]
    fn the_file_body_never_contains_the_heredoc_delimiter_and_is_quoted() {
        for p in protocols() {
            let ids: Vec<&str> = p.measures.iter().map(|m| m.id).collect();
            let plan = build(p, &facts(), &ids, &[]).unwrap();
            assert!(!plan.file.1.contains("DZEOF"));
            // У П2 файла и heredoc нет.
            let Some(write) = plan.steps.iter().find(|s| s.script.contains("<<'DZEOF'")) else {
                assert!(p.file.path.is_empty(), "{}", p.id);
                continue;
            };
            assert!(write.script.ends_with("DZEOF\n"));
        }
    }

    #[test]
    fn expectations_follow_the_catalog() {
        let p = protocol("ssh").unwrap();
        let plan = build(
            p,
            &facts(),
            &["ssh.a2", "ssh.a6"],
            &[("PermitRootLogin", "no")],
        )
        .unwrap();
        assert!(plan.expect.contains(&Expect {
            measure_id: "ssh.a2".into(),
            source: Source::SshdT,
            key: "permitrootlogin".into(),
            want: Want::Word("no".into()),
        }));
        assert!(plan
            .expect
            .iter()
            .any(|e| e.key == "maxauthtries" && e.want == Want::AtMost(4)));
    }

    fn apt_facts(pkg: bool, timers: [&str; 2]) -> Facts {
        let mut f = facts();
        f.s2.apt = true;
        f.s2.pkg = pkg;
        f.s2.apt_timers = vec![
            ("apt-daily.timer".to_string(), timers[0].to_string()),
            ("apt-daily-upgrade.timer".to_string(), timers[1].to_string()),
        ];
        f
    }

    #[test]
    fn the_updates_plan_installs_only_a_missing_package_and_enables_only_disabled_timers() {
        let p = protocol("updates").unwrap();
        let full = build(p, &apt_facts(false, ["disabled", "enabled"]), &["updates.c5"], &[]).unwrap();
        let phases: Vec<Phase> = full.steps.iter().map(|s| s.phase).collect();
        let pos = |ph| phases.iter().position(|p| *p == ph).unwrap();
        assert!(pos(Phase::Install) < pos(Phase::Write));
        assert!(pos(Phase::Write) < pos(Phase::Apply));
        assert!(pos(Phase::Apply) < pos(Phase::VerifyEffective));
        let install = &full.steps[pos(Phase::Install)].script;
        assert!(install.starts_with("apt-get update"), "{install}");
        assert!(install.contains("apt-get install -y"), "{install}");
        // Включается только то, что выключено, и откат выключает только его.
        let apply = &full.steps[pos(Phase::Apply)].script;
        assert_eq!(apply, "systemctl enable --now apt-daily.timer");
        assert!(full
            .rollback
            .iter()
            .any(|s| s.script == "systemctl disable --now apt-daily.timer"));
        assert!(full.file.1.contains("APT::Periodic::Update-Package-Lists \"1\";\n"));
        assert!(full.file.1.contains("APT::Periodic::Unattended-Upgrade \"1\";\n"));
        assert!(full.file.1.starts_with("// Created by Darwaza"));
        // Нет мёртвой руки: запереть себя нечем.
        assert!(!phases.contains(&Phase::ArmDeadHand));

        let lean = build(p, &apt_facts(true, ["enabled", "enabled"]), &["updates.c5"], &[]).unwrap();
        let lean_phases: Vec<Phase> = lean.steps.iter().map(|s| s.phase).collect();
        assert!(!lean_phases.contains(&Phase::Install));
        assert!(!lean_phases.contains(&Phase::Apply));
        assert_eq!(lean.rollback.len(), 2);
        assert_eq!(
            lean.rollback[1].script,
            "rm -f /etc/apt/apt.conf.d/.52-darwaza-auto-upgrades.new"
        );
    }

    #[test]
    fn the_updates_expectations_name_values_package_and_timers() {
        let p = protocol("updates").unwrap();
        let plan = build(p, &apt_facts(true, ["enabled", "enabled"]), &["updates.c5"], &[]).unwrap();
        for (key, want) in [
            ("APT::Periodic::Update-Package-Lists", "\"1\";"),
            ("APT::Periodic::Unattended-Upgrade", "\"1\";"),
            ("Status:", "install ok installed"),
            ("timerupdate", "enabled"),
            ("timerupgrade", "enabled"),
        ] {
            assert!(
                plan.expect
                    .iter()
                    .any(|e| e.key == key && e.want == Want::Word(want.to_string())),
                "{key}"
            );
        }
        // Вывод проверки, каким его печатает сервер, сходится с ожиданиями.
        let out = "APT::Periodic::Update-Package-Lists \"1\";\nAPT::Periodic::Unattended-Upgrade \"1\";\n\
                   Status: install ok installed\ntimerupdate enabled\ntimerupgrade enabled\n";
        assert!(crate::protect::run::check_expectations(&plan.expect, &[out.to_string()]));
        let bad = out.replace("Unattended-Upgrade \"1\"", "Unattended-Upgrade \"0\"");
        assert!(!crate::protect::run::check_expectations(&plan.expect, &[bad]));
    }

    #[test]
    fn the_updates_removal_takes_only_our_file() {
        let p = protocol("updates").unwrap();
        let plan = build_removal(p, &apt_facts(true, ["enabled", "enabled"])).unwrap();
        assert!(plan
            .steps
            .iter()
            .any(|s| s.script == "rm -f /etc/apt/apt.conf.d/52-darwaza-auto-upgrades"));
        assert!(!plan.steps.iter().any(|s| s.script.contains("apt-get") || s.script.contains("timer")));
    }

    fn fw_facts() -> Facts {
        use super::super::probe::{FirewallFacts, Listen, UfwAction, UfwRule};
        let mut f = facts();
        f.s2.apt = true;
        f.s2.ufw_installed = true;
        f.s2.sshd_ports = vec![22];
        f.s2.login_port = Some(2222);
        f.s2.fw = Some(FirewallFacts {
            input_drop: Some(false),
            output_accept: Some(true),
            rules: vec![UfwRule {
                port: Some((8443, Some("tcp"))),
                action: UfwAction::Allow,
                incoming: true,
                ours: false,
            }],
            listening: vec![
                Listen { port: 22, proto: "tcp", process: Some("sshd".into()), via_docker: false },
                Listen { port: 80, proto: "tcp", process: Some("nginx".into()), via_docker: false },
                Listen { port: 443, proto: "tcp", process: None, via_docker: false },
                Listen { port: 8080, proto: "tcp", process: Some("docker-proxy".into()), via_docker: true },
                Listen { port: 8443, proto: "tcp", process: None, via_docker: false },
            ],
            ..Default::default()
        });
        f
    }

    #[test]
    fn the_firewall_opens_every_ssh_port_first_and_arms_the_dead_hand_before_anything() {
        let p = protocol("firewall").unwrap();
        let plan = build(p, &fw_facts(), &["firewall.e3-ufw"], &[("open", "443/tcp")]).unwrap();
        let phases: Vec<Phase> = plan.steps.iter().map(|s| s.phase).collect();
        let pos = |ph| phases.iter().position(|p| *p == ph).unwrap();
        assert!(pos(Phase::ArmDeadHand) < pos(Phase::Write));
        assert!(pos(Phase::Write) < pos(Phase::Apply));
        assert!(pos(Phase::Apply) < pos(Phase::VerifyEffective));
        assert!(pos(Phase::VerifyEffective) < pos(Phase::VerifyLogin));
        assert!(pos(Phase::VerifyLogin) < pos(Phase::DisarmDeadHand));
        // Первая запись — метка, чтобы откат был обязателен при любой ошибке дальше.
        let writes: Vec<&str> = plan
            .steps
            .iter()
            .filter(|s| s.phase == Phase::Write)
            .map(|s| s.script.as_str())
            .collect();
        assert_eq!(writes[0], "test -d /run/darwaza-protect");
        let rules = writes[1];
        // Порт из sshd -T, порт входа и отмеченный; порядок по номерам; политика входящих меняется.
        let order: Vec<&str> = rules.lines().collect();
        assert_eq!(
            order,
            [
                "ufw allow 22/tcp comment darwaza",
                "ufw allow 443/tcp comment darwaza",
                "ufw allow 2222/tcp comment darwaza",
                "ufw default deny incoming"
            ]
        );
        assert_eq!(plan.steps[pos(Phase::Apply)].script, "ufw --force enable");
        let arm = &plan.steps[pos(Phase::ArmDeadHand)].script;
        assert!(arm.contains("darwaza-rollback-fw") && arm.ends_with("/bin/sh -ec 'ufw disable'"), "{arm}");
        // Откат: та же команда, что у таймера, затем файлы правил из копий.
        assert_eq!(plan.rollback[0].script, "ufw disable");
        assert!(plan.rollback[1].script.contains("/etc/ufw/$f"));
        assert!(plan.file_hash.is_none() && plan.file.0.is_empty());
    }

    #[test]
    fn what_closes_outside_is_in_the_text_and_so_in_the_hash() {
        let p = protocol("firewall").unwrap();
        let f = fw_facts();
        // 22 — SSH, 8443 — правило ufw, 8080 — Docker: закрываются 80 и 443.
        let closes = firewall_closes(&f, &[]);
        let list: Vec<(u16, &str)> = closes.iter().map(|(p, pr, _)| (*p, *pr)).collect();
        assert_eq!(list, [(80, "tcp"), (443, "tcp")]);
        assert_eq!(closes[0].2.as_deref(), Some("nginx"));
        let a = build(p, &f, &["firewall.e3-ufw"], &[]).unwrap();
        let b = build(p, &f, &["firewall.e3-ufw"], &[("open", "443/tcp")]).unwrap();
        assert_eq!(a.file.1, "closes 80/tcp nginx\ncloses 443/tcp \n");
        assert_eq!(b.file.1, "closes 80/tcp nginx\n");
        assert_ne!(
            crate::protect::prepare::text_hash(&a.steps, &a.rollback, &a.file),
            crate::protect::prepare::text_hash(&b.steps, &b.rollback, &b.file)
        );
    }

    #[test]
    fn the_firewall_needs_an_ssh_port_and_a_reading() {
        let p = protocol("firewall").unwrap();
        let mut f = fw_facts();
        f.s2.sshd_ports.clear();
        f.s2.login_port = None;
        assert_eq!(build(p, &f, &["firewall.e3-ufw"], &[]), Err(PlanError::NoSshPort));
        let mut g = fw_facts();
        g.s2.fw = None;
        assert_eq!(build(p, &g, &["firewall.e3-ufw"], &[]), Err(PlanError::NoFirewallFacts));
        assert_eq!(parse_open("443/tcp"), Some((443, "tcp")));
        for bad in ["443", "0/tcp", "65536/tcp", "443/icmp", "4 3/tcp", "-1/tcp", "443/tcp;rm", ""] {
            assert_eq!(parse_open(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_firewall_removal_disables_first_and_deletes_only_our_rules() {
        use super::super::probe::{UfwAction, UfwRule};
        let p = protocol("firewall").unwrap();
        let mut f = fw_facts();
        f.s2.fw.as_mut().unwrap().rules.push(UfwRule {
            port: Some((22, Some("tcp"))),
            action: UfwAction::Allow,
            incoming: true,
            ours: true,
        });
        let plan = build_removal(p, &f).unwrap();
        let scripts: Vec<&str> = plan.steps.iter().map(|s| s.script.as_str()).collect();
        let off = scripts.iter().position(|s| *s == "ufw disable").unwrap();
        let del = scripts
            .iter()
            .position(|s| *s == "ufw --force delete allow 22/tcp")
            .unwrap();
        assert!(off < del, "сначала выключить, потом убирать правила");
        assert!(!scripts.iter().any(|s| s.contains("8443")), "чужое правило не трогаем");
        assert!(plan.rollback.iter().all(|s| s.script != "ufw --force enable"));
        assert!(plan.steps.iter().all(|s| s.phase != Phase::ArmDeadHand));
    }

    /// Шаг копии и откат снятия в настоящем `/bin/sh`; `ufw` и `systemctl` —
    /// функции оболочки, все пути — во временном каталоге. Возвращает, что
    /// велели сделать.
    #[cfg(unix)]
    fn undo_in_a_shell(plan: &Plan, state: &[(&str, &str)]) -> String {
        const FAKES: &str = r#"
ufw() { if [ "$1" = status ]; then echo "Status: $UFW"; else echo "ufw $*" >> "$LOG"; fi; }
systemctl() {
  case "$1" in
    is-enabled) echo "$ENABLED"; [ "$ENABLED" = enabled ];;
    is-active) echo "$ACTIVE"; [ "$ACTIVE" = active ];;
    *) echo "systemctl $*" >> "$LOG";;
  esac
}
"#;
        let dir = std::env::temp_dir().join(format!("dz-undo-{}", uuid::Uuid::new_v4()));
        let root = dir.to_str().unwrap();
        std::fs::create_dir_all(dir.join("run/darwaza-protect")).unwrap();
        let log = dir.join("log");
        std::fs::write(&log, "").unwrap();
        let backup = plan.steps.iter().filter(|s| s.phase == Phase::Backup);
        for s in backup.chain(plan.rollback.iter()) {
            let script = s
                .script
                .replace("/run/darwaza-protect", &format!("{root}/run/darwaza-protect"))
                .replace("/etc/", &format!("{root}/etc/"));
            let status = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("{FAKES}{}", dz_wrap(&script)))
                .envs(state.iter().copied())
                .env("LOG", &log)
                .status()
                .unwrap();
            assert!(status.success(), "{}", s.script);
        }
        let done = std::fs::read_to_string(&log).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        done
    }

    #[cfg(unix)]
    #[test]
    fn undoing_a_removal_turns_on_only_what_was_on() {
        let fw = build_removal(protocol("firewall").unwrap(), &fw_facts()).unwrap();
        assert!(undo_in_a_shell(&fw, &[("UFW", "active")]).contains("ufw --force enable"));
        // Человек выключил ufw до снятия: откат его не включает.
        assert!(!undo_in_a_shell(&fw, &[("UFW", "inactive")]).contains("enable"));

        let bf = build_removal(protocol("bruteforce").unwrap(), &bf_facts()).unwrap();
        let on = undo_in_a_shell(&bf, &[("ENABLED", "enabled"), ("ACTIVE", "active")]);
        assert!(on.contains("systemctl enable fail2ban") && on.contains("systemctl start fail2ban"));
        let off = undo_in_a_shell(&bf, &[("ENABLED", "disabled"), ("ACTIVE", "inactive")]);
        assert_eq!(off, "");
    }

    #[test]
    fn the_updates_removal_disables_only_the_timers_we_recorded() {
        let p = protocol("updates").unwrap();
        let mut f = apt_facts(true, ["enabled", "enabled"]);
        f.s2.timers_ours = vec!["apt-daily.timer"];
        let plan = build_removal(p, &f).unwrap();
        let phases: Vec<Phase> = plan.steps.iter().map(|s| s.phase).collect();
        let off = plan
            .steps
            .iter()
            .position(|s| s.script == "systemctl disable --now apt-daily.timer")
            .unwrap();
        assert!(off < phases.iter().position(|p| *p == Phase::Cleanup).unwrap());
        assert_eq!(
            plan.rollback.last().unwrap().script,
            "systemctl enable --now apt-daily.timer"
        );
        // Таймер, который человек успел выключить сам, откат не включает.
        f.s2.apt_timers = apt_facts(true, ["disabled", "enabled"]).s2.apt_timers;
        let plan = build_removal(p, &f).unwrap();
        assert!(plan.rollback.iter().all(|s| !s.script.contains("systemctl enable")));
        assert_eq!(apt_timer("apt-daily.timer"), Some("apt-daily.timer"));
        assert_eq!(apt_timer("evil.timer"), None);
    }

    #[test]
    fn earlier_lines_are_kept_one_by_one_not_by_whole_measure() {
        // Прежний прогон записал только kptr_restrict (dmesg_restrict сервер держал строже).
        let p = protocol("kernel").unwrap();
        let mut f = facts();
        f.our_sysctl_lines = vec![("kernel.kptr_restrict".into(), "1".into())];
        f.sysctl.insert("kernel.dmesg_restrict".into(), 2);
        f.sysctl.insert("kernel.kptr_restrict".into(), 1);
        let plan = build(p, &f, &["kernel.d7"], &[]).unwrap();
        assert!(plan.kept.contains(&"kernel.d4".to_string()));
        assert!(plan.file.1.contains("kernel.kptr_restrict = 1\n"), "{}", plan.file.1);
        assert!(!plan.file.1.contains("dmesg_restrict"), "{}", plan.file.1);
        assert!(plan.file.1.contains("net.ipv4.tcp_syncookies = 1\n"));
    }

    #[test]
    fn a_port_with_a_standing_rule_is_left_alone_and_a_deny_on_ssh_stops_the_plan() {
        use super::super::probe::{UfwAction, UfwRule};
        let p = protocol("firewall").unwrap();
        let mut f = fw_facts();
        let rule = |port, action| UfwRule {
            port: Some((port, Some("tcp"))),
            action,
            incoming: true,
            ours: false,
        };
        f.s2.fw.as_mut().unwrap().rules = vec![rule(22, UfwAction::Limit), rule(443, UfwAction::Allow)];
        let plan = build(p, &f, &["firewall.e3-ufw"], &[("open", "443/tcp"), ("open", "80/tcp")]).unwrap();
        let all: String = plan.steps.iter().map(|s| s.script.clone()).collect::<Vec<_>>().join("\n");
        assert!(!all.contains("ufw allow 22/"), "{all}");
        assert!(!all.contains("ufw allow 443/"), "{all}");
        assert!(all.contains("ufw allow 80/tcp comment darwaza"), "{all}");
        f.s2.fw.as_mut().unwrap().rules = vec![rule(22, UfwAction::Deny)];
        assert_eq!(
            build(p, &f, &["firewall.e3-ufw"], &[]),
            Err(PlanError::SshPortDenied)
        );
    }

    #[test]
    fn the_tunnel_interface_is_named_only_for_known_prefixes() {
        let mut f = fw_facts();
        f.s2.server_addr = Some("10.8.0.1".into());
        f.s2.fw.as_mut().unwrap().addrs = vec![("wg0".into(), "10.8.0.1".into())];
        assert_eq!(tunnel_iface(&f).as_deref(), Some("wg0"));
        f.s2.fw.as_mut().unwrap().addrs = vec![("eth0".into(), "10.8.0.1".into())];
        assert_eq!(tunnel_iface(&f), None);
    }

    #[test]
    fn a_listening_port_with_a_deny_rule_is_in_the_closes_list_and_an_allow_is_not() {
        use super::super::probe::{UfwAction, UfwRule};
        let mut f = fw_facts();
        let rule = |port, action| UfwRule {
            port: Some((port, Some("tcp"))),
            action,
            incoming: true,
            ours: false,
        };
        f.s2.fw.as_mut().unwrap().rules = vec![rule(80, UfwAction::Deny), rule(443, UfwAction::Limit)];
        let closes = firewall_closes(&f, &[]);
        assert!(closes.iter().any(|(p, _, _)| *p == 80), "{closes:?}");
        assert!(!closes.iter().any(|(p, _, _)| *p == 443), "{closes:?}");
    }

    // ───────────── П5: блокировка перебора ─────────────

    fn bf_facts() -> Facts {
        let mut f = tests_facts();
        f.s2.apt = true;
        f.s2.nft = true;
        f.s2.client_addr = Some("203.0.113.7".into());
        f
    }

    fn scripts(plan: &Plan, phase: Phase) -> Vec<&str> {
        plan.steps
            .iter()
            .filter(|s| s.phase == phase)
            .map(|s| s.script.as_str())
            .collect()
    }

    #[test]
    fn the_bruteforce_plan_arms_early_installs_rearms_and_checks_the_timer_before_enabling() {
        let p = protocol("bruteforce").unwrap();
        let plan = build(p, &bf_facts(), &["bruteforce.f2b"], &[]).unwrap();
        let phases: Vec<Phase> = plan.steps.iter().map(|s| s.phase).collect();
        let at = |ph: Phase, n: usize| {
            phases
                .iter()
                .enumerate()
                .filter(|(_, x)| **x == ph)
                .nth(n)
                .map(|(i, _)| i)
                .unwrap()
        };
        // Первый взвод — до установки, на 600 секунд; второй — после, на 300.
        assert!(at(Phase::ArmDeadHand, 0) < at(Phase::Install, 0));
        assert!(scripts(&plan, Phase::ArmDeadHand)[0].contains("--on-active=600"));
        assert!(at(Phase::Install, 1) < at(Phase::ArmDeadHand, 1));
        let second = scripts(&plan, Phase::ArmDeadHand)[1];
        assert!(second.starts_with("systemctl stop darwaza-rollback-bf.timer\n"), "{second}");
        assert!(second.contains("--on-active=300"));
        // Таймер жив до включения службы.
        let alive = at(Phase::Validate, 0);
        assert!(plan.steps[alive].script.contains("is-active --quiet darwaza-rollback-bf.timer"));
        assert!(alive < at(Phase::Apply, 0));
        assert_eq!(plan.steps[at(Phase::Apply, 0)].script, "systemctl enable fail2ban");
        assert_eq!(plan.steps[at(Phase::Apply, 1)].script, "systemctl restart fail2ban");
        // Проверки — только после ожидания сокета.
        assert!(plan.steps[at(Phase::Apply, 2)].script.contains("fail2ban-client ping"));
        assert!(at(Phase::Apply, 2) < at(Phase::VerifyEffective, 0));
        // Метка идёт раньше самой установки; пакет без рекомендаций.
        let install = scripts(&plan, Phase::Install);
        assert!(install[0].contains("fail2ban.ours"));
        assert!(install[1].contains("--no-install-recommends"));
        assert!(install[1].ends_with("fail2ban python3-systemd"), "{}", install[1]);
        // Откат — файл и служба, пакет остаётся.
        let rb: Vec<&str> = plan.rollback.iter().map(|s| s.script.as_str()).collect();
        assert!(rb[0].contains("rm -f /etc/fail2ban/jail.d/darwaza-sshd.local"));
        assert!(rb[0].contains("systemctl disable --now fail2ban"));
        assert!(!rb.iter().any(|t| t.contains("apt-get") || t.contains("remove") || t.contains("purge")));
    }

    #[test]
    fn the_rollback_restores_a_prior_file_and_never_fails_on_a_missing_unit() {
        let p = protocol("bruteforce").unwrap();
        let d = p.dead_hand.unwrap();
        // Таймер и сессия выполняют один и тот же текст.
        assert!(d.arm.template.contains(d.rollback.template));
        let t = d.rollback.template;
        assert!(t.contains("darwaza-sshd.local.prev") && t.contains("systemctl restart fail2ban;"));
        assert!(!t.contains("is-active --quiet fail2ban"), "перезапуск без условия");
        // Выключать службу — только если юнит есть.
        let unit_check = t.find("list-unit-files fail2ban.service").unwrap();
        assert!(unit_check < t.find("disable --now fail2ban").unwrap());
        // Метка уходит, когда пакет так и не встал (и не уходит, если пакет был).
        let plan = build(p, &bf_facts(), &["bruteforce.f2b"], &[]).unwrap();
        assert!(plan
            .rollback
            .iter()
            .any(|s| s.script.contains("rm -f /var/lib/darwaza-protect/fail2ban.ours")));
        let mut f = bf_facts();
        f.s2.f2b_cmd = true;
        f.s2.f2b_mark = true;
        let plan = build(p, &f, &["bruteforce.f2b"], &[]).unwrap();
        assert!(!plan.rollback.iter().any(|s| s.script.contains("fail2ban.ours")));
    }

    #[test]
    fn the_jail_file_names_all_ports_the_found_program_and_the_address() {
        let p = protocol("bruteforce").unwrap();
        let plan = build(p, &bf_facts(), &["bruteforce.f2b"], &[]).unwrap();
        let body = &plan.file.1;
        assert!(body.contains("[sshd]\n"), "{body}");
        assert!(body.contains("banaction = nftables-allports\n"));
        assert!(!body.contains("port ="), "порт не подставляется: {body}");
        assert!(body.contains("ignoreip = 127.0.0.1/8 ::1 203.0.113.7\n"));
        assert!(body.contains("maxretry = 5\n") && body.contains("bantime = 3600\n"));
        // Только iptables: свой banaction и nftables не ставится.
        let mut f = bf_facts();
        f.s2.nft = false;
        f.s2.iptables = true;
        let plan = build(p, &f, &["bruteforce.f2b"], &[]).unwrap();
        assert!(plan.file.1.contains("banaction = iptables-allports\n"));
        let verify = scripts(&plan, Phase::VerifyEffective)[0];
        assert!(verify.contains("iptables -S >/dev/null"), "{verify}");
        assert!(!scripts(&plan, Phase::Install).iter().any(|t| t.contains("nftables")));
        // Адрес не определился — исключений только локальные.
        let mut f = bf_facts();
        f.s2.client_addr = None;
        let plan = build(p, &f, &["bruteforce.f2b"], &[]).unwrap();
        assert!(plan.file.1.contains("ignoreip = 127.0.0.1/8 ::1\n"));
    }

    #[test]
    fn without_nft_and_iptables_there_is_no_plan_and_nftables_is_never_installed() {
        let p = protocol("bruteforce").unwrap();
        let mut f = bf_facts();
        f.s2.nft = false;
        f.s2.iptables = false;
        assert_eq!(ban_program(&f), None);
        assert_eq!(build(p, &f, &["bruteforce.f2b"], &[]), Err(PlanError::NoBanProgram));
        // При любых фактах, где план есть, пакета nftables в установке нет.
        for (nft, ipt) in [(true, true), (true, false), (false, true)] {
            let mut f = bf_facts();
            f.s2.nft = nft;
            f.s2.iptables = ipt;
            let plan = build(p, &f, &["bruteforce.f2b"], &[]).unwrap();
            let all: String = plan
                .steps
                .iter()
                .chain(plan.rollback.iter())
                .map(|s| s.script.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!all.contains("python3-systemd nftables"), "{all}");
            assert!(!all.contains("python3-systemd nftables") && !all.contains("install -y nftables"), "{all}");
            assert!(!all.contains("nftables.service"));
            assert!(!all.contains("enable --now nftables") && !all.contains("start nftables"));
        }
    }

    #[test]
    fn an_installed_package_is_not_installed_again_and_a_bad_address_is_not_written() {
        let p = protocol("bruteforce").unwrap();
        let mut f = bf_facts();
        f.s2.f2b_cmd = true;
        f.s2.f2b_mark = true;
        let plan = build(p, &f, &["bruteforce.f2b"], &[]).unwrap();
        assert!(scripts(&plan, Phase::Install).is_empty());
        let mut f = bf_facts();
        f.s2.client_addr = Some("1.2.3.4; reboot".into());
        let plan = build(p, &f, &["bruteforce.f2b"], &[]).unwrap();
        assert!(!plan.file.1.contains("reboot") && !plan.file.1.contains("1.2.3.4"));
    }

    #[test]
    fn the_bruteforce_removal_drops_the_file_and_stops_the_service_but_keeps_the_package() {
        let p = protocol("bruteforce").unwrap();
        let plan = build_removal(p, &bf_facts()).unwrap();
        let text: String = plan.steps.iter().map(|s| s.script.as_str()).collect::<Vec<_>>().join("\n");
        assert!(text.contains("rm -f /etc/fail2ban/jail.d/darwaza-sshd.local"));
        assert!(text.contains("systemctl disable --now fail2ban"));
        assert!(!text.contains("apt-get"));
    }
}
