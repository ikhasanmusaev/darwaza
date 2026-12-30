//! Подготовка прогона (#321, К4): из фактов сервера и выбора человека
//! получается всё, что покажет окно. Здесь нет ни соединения, ни записи на
//! сервер: чистая функция от `Facts`, поэтому она проверяется тестами.

use super::plan::{self, Phase, PlanError};
use super::probe::{Facts, Sudo};
use super::*;
use crate::ssh::login_method::LoginMethod;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// Подготовка действует пять минут.
pub const PREPARED_TTL_MS: i64 = 5 * 60 * 1000;
/// Метка на сервере старше этого срока считается брошенной.
pub const LOCK_STALE_SECS: i64 = 15 * 60;
/// Общий срок прогона с «мёртвой рукой», секунды.
pub const RUN_LIMIT_SECS: u32 = 240;

// ───────────────────────────── что видит окно ─────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceView {
    pub key: String,
    pub options: Vec<String>,
    pub selected: String,
    pub disabled: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasureView {
    pub id: String,
    pub findings: Vec<String>,
    pub title_key: String,
    pub consequence_key: Option<String>,
    /// `holds | proposed | blocked | needsReboot`
    pub state: &'static str,
    pub blocked_by: Option<String>,
    pub selected: bool,
    pub optional: bool,
    pub lines: Vec<String>,
    pub choices: Vec<ChoiceView>,
    pub overridden_by: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub path: String,
    pub content: String,
    pub hash_before: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandView {
    pub phase: Phase,
    pub text: String,
    pub measure_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteView {
    pub code: String,
    pub params: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedView {
    pub prepared_id: String,
    pub protocol_id: String,
    pub host_id: i64,
    pub address: String,
    pub user: String,
    pub host_key_fingerprint: String,
    pub prepared_at: i64,
    pub expires_at: i64,
    pub login_method: LoginMethod,
    pub needs_sudo_password: bool,
    pub dead_hand_seconds: Option<u32>,
    pub run_limit_seconds: u32,
    pub measures: Vec<MeasureView>,
    pub files: Vec<FileView>,
    pub commands: Vec<CommandView>,
    pub checks: Vec<NoteView>,
    pub rollback: Vec<NoteView>,
    pub warnings: Vec<NoteView>,
    pub text_hash: String,
    pub blocked_by: Vec<String>,
    /// Что осталось от прошлого прогона (к причине `rollbackLeftover`).
    pub leftover: Option<LeftoverView>,
    /// Есть ли на сервере то, что поставила Darwaza (свой файл; у П2 — правила
    /// с её меткой): для кнопки «Снять меры». Приходит всегда, и когда запуск
    /// недоступен.
    pub own_file_exists: bool,
    /// Только П2: порты наружу, правила ufw, Docker, список «закроется снаружи».
    pub ports: Option<Vec<PortView>>,
    pub existing_rules: Option<Vec<RuleView>>,
    pub docker_present: Option<bool>,
    pub closes_outside: Option<Vec<ClosedPortView>>,
    /// Только П2: часть правил ufw не разобрана, и список портов может быть неточен.
    pub unparsed_rules: Option<bool>,
    /// Через сколько секунд, самое позднее, сервер вернёт прежнее сам: наибольший
    /// срок среди шагов взвода в этом тексте. `None` — таймера в тексте нет.
    pub server_return_seconds: Option<u32>,
    /// Только П5: адрес человека неизвестен, исключить его из блокировки нельзя.
    /// Без отдельного согласия (`RunRequest::accept_no_address`) запуска нет.
    pub no_client_address: bool,
}

/// Порт, слушающий наружу (П2).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PortView {
    pub port: u16,
    pub proto: &'static str,
    pub ssh: bool,
    pub via_docker: bool,
    pub process: Option<String>,
    pub selected: bool,
    /// Подсказка окну «обычно»: `web`, `db` или `unknown` — по номеру, не по серверу.
    pub kind: &'static str,
    /// Какое правило ufw уже действует на порту (`allow`, `limit`, `deny`, `reject`):
    /// у такого порта галочки нет, Darwaza его правило не трогает.
    pub rule: Option<&'static str>,
}

/// Общеизвестные номера: веб — только tcp 80 и 443; базы — любой протокол
/// (11211/udp тоже). Брокеры и 9000 не входят: текст про базы для них неверен.
/// `service` — служебные порты системы (`plan::is_service_port`).
pub fn port_kind(port: u16, proto: &str) -> &'static str {
    const DB: [u16; 15] = [
        1433, 1521, 2379, 3306, 5432, 5984, 6379, 8123, 9042, 9200, 9300, 11211, 27017, 27018, 27019,
    ];
    if plan::is_service_port(port, proto) {
        "service"
    } else if proto == "tcp" && matches!(port, 80 | 443) {
        "web"
    } else if DB.contains(&port) {
        "db"
    } else {
        "unknown"
    }
}

/// Правило, уже стоящее в ufw (П2).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuleView {
    pub port: Option<String>,
    pub action: &'static str,
    pub incoming: bool,
}

/// Строка списка «закроется снаружи» (П2).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClosedPortView {
    pub port: u16,
    pub proto: &'static str,
    pub process: Option<String>,
}

/// Остаток прошлого прогона на сервере. `timerActive` — таймер ещё взведён,
/// убрать след нельзя, пока он не сработает.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftoverView {
    pub dir: bool,
    pub timer: bool,
    pub timer_active: bool,
}

fn leftover_view(f: &Facts) -> Option<LeftoverView> {
    f.leftover.then(|| LeftoverView {
        dir: f.leftover_dir,
        timer: f.leftover_timer,
        timer_active: f.leftover_timer_active,
    })
}

/// Закрытый каталог для окна (без сервера): протоколы, меры, ключи локалей,
/// коды находок. Окно не держит своего дубля (#321).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogMeasure {
    pub id: &'static str,
    pub findings: &'static [&'static str],
    pub title_key: &'static str,
    pub consequence_key: Option<&'static str>,
    pub optional: bool,
    /// Ключи строк с выбором и их значения.
    pub choices: Vec<CatalogChoice>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogChoice {
    pub key: &'static str,
    pub options: &'static [&'static str],
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProtocol {
    pub id: &'static str,
    pub number: &'static str,
    pub title_key: &'static str,
    pub can_lock_out: bool,
    pub order: u8,
    pub measures: Vec<CatalogMeasure>,
}

pub fn catalog_view() -> Vec<CatalogProtocol> {
    protocols()
        .iter()
        .filter(|p| offered(p.id))
        .map(|p| CatalogProtocol {
            id: p.id,
            number: p.number,
            title_key: p.title_key,
            can_lock_out: p.can_lock_out,
            order: p.order,
            measures: p
                .measures
                .iter()
                .map(|m| CatalogMeasure {
                    id: m.id,
                    findings: m.findings,
                    title_key: m.title_key,
                    consequence_key: m.consequence_key,
                    optional: m.optional,
                    choices: m
                        .lines
                        .iter()
                        .filter_map(|l| match l.value {
                            Val::Choice(options) => Some(CatalogChoice {
                                key: l.key,
                                options,
                            }),
                            _ => None,
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

// ───────────────────────────── что подготовка знает ─────────────────────────────

/// Данные, на которых стоит подготовка. Хранятся до срока (`expires_at`).
#[derive(Debug, Clone)]
pub struct Context {
    pub prepared_id: String,
    pub protocol_id: &'static str,
    pub host_id: i64,
    pub address: String,
    pub user: String,
    /// Запись сервера с путём до него (не ключ): по ней видно, что хост тот же.
    pub fingerprint: String,
    /// Ключ, которым сервер подтвердился в этой сессии: `тип SHA256:…`. Только
    /// для показа; пусто — неизвестен.
    pub host_key: String,
    pub prepared_at: i64,
    pub login: LoginMethod,
    pub facts: Facts,
    /// Подготовка «Снять меры Darwaza», а не установки.
    pub remove: bool,
}

fn no_keyboard_interactive(facts: &Facts) -> bool {
    match facts
        .sshd
        .as_ref()
        .and_then(|s| s.get("authenticationmethods"))
    {
        Some(methods) => !methods.contains("keyboard-interactive"),
        // Нет сведений о методах — не доказано.
        None => facts.sshd.is_some(),
    }
}

fn condition(c: Condition, ctx: &Context) -> Result<(), &'static str> {
    let f = &ctx.facts;
    let ok = match c {
        Condition::Systemd => f.systemd,
        Condition::SshdIncludeDir => f.include_dir,
        Condition::NoRollbackLeftover => !f.leftover,
        Condition::LoggedInByKey => ctx.login.by_key(),
        Condition::NoKeyboardInteractiveMethod => no_keyboard_interactive(f),
        // С паролем sudo тоже годится: человек введёт его перед прогоном.
        Condition::NonRootWithSudo => {
            !f.root && matches!(f.sudo, Sudo::NoPassword | Sudo::NeedsPassword)
        }
        Condition::DebianFamily => f.s2.apt,
        // Чужим считается всё, что стоит без нашей метки; sshguard — всегда чужой.
        Condition::NoForeignBruteforce => !f.s2.sshguard && (!(f.s2.f2b_cmd || f.s2.f2b_unit) || f.s2.f2b_mark),
        Condition::BruteforceIsOurs => !(f.s2.f2b_cmd || f.s2.f2b_unit) || f.s2.f2b_mark,
        Condition::BanProgramPresent => f.s2.nft || f.s2.iptables,
        Condition::UfwInstalled => f.s2.ufw_installed,
        // Не прочитано — не доказано; об этом отдельная причина `cannotCheck`.
        Condition::NoOtherFirewall => f.s2.fw.as_ref().map_or(true, |x| !x.other_firewall),
        Condition::NoForwarding => f.s2.fw.as_ref().map_or(true, |x| !x.forwards_foreign),
        // Вход по IPv6 при `IPV6=no`: ufw его не фильтрует, правила не защитят вход.
        Condition::Ipv6Covered => f.s2.fw.as_ref().map_or(true, |x| {
            !(x.ipv6_off && f.s2.server_addr.as_deref().is_some_and(|a| a.contains(':')))
        }),
        Condition::UfwInactive => f.s2.fw.as_ref().map_or(true, |x| !x.ufw_active),
        Condition::SshPortKnown => !plan::ssh_ports(f).is_empty(),
        // Оба таймера есть и каждый либо включён, либо выключен: замаскированный
        // (так решил хозяин) и «статичный» включить нельзя.
        Condition::TimersNotMasked => {
            f.s2.apt_timers.len() == 2
                && f.s2
                    .apt_timers
                    .iter()
                    .all(|(_, s)| s == "enabled" || s == "disabled")
        }
    };
    if ok {
        return Ok(());
    }
    Err(match c {
        Condition::Systemd => "systemd",
        Condition::SshdIncludeDir => "sshdIncludeDir",
        Condition::NoRollbackLeftover => "rollbackLeftover",
        Condition::LoggedInByKey => "notByKey",
        Condition::NoKeyboardInteractiveMethod => "keyboardInteractiveInUse",
        Condition::NonRootWithSudo => "rootOrNoSudo",
        Condition::DebianFamily => "notDebian",
        Condition::TimersNotMasked => "timersMasked",
        Condition::UfwInstalled => "ufwMissing",
        Condition::NoOtherFirewall => "otherFirewall",
        Condition::NoForwarding => "forwarding",
        Condition::Ipv6Covered => "ipv6Login",
        Condition::UfwInactive => "firewallActive",
        Condition::SshPortKnown => "noSshPort",
        Condition::NoForeignBruteforce | Condition::BruteforceIsOurs => "otherBruteforce",
        Condition::BanProgramPresent => "noBanProgram",
    })
}

fn satisfies(cmp: Cmp, have: i64, want: i64) -> bool {
    match cmp {
        Cmp::Eq => have == want,
        Cmp::AtLeast => have >= want,
        Cmp::AtMost => have <= want,
    }
}

/// Выполнена ли уже мера. `None` — по этим данным не сказать.
fn holds(m: &Measure, f: &Facts) -> Option<bool> {
    match m.check {
        Check::Ufw => {
            let fw = f.s2.fw.as_ref()?;
            // Держится: ufw включён и на каждом порту SSH allow или limit, чьё бы
            // ни было правило: защита есть, кто бы её ни поставил.
            let open = |port: u16| {
                matches!(
                    plan::standing_rule(fw, port, "tcp"),
                    Some(probe::UfwAction::Allow | probe::UfwAction::Limit)
                )
            };
            // И входящие по умолчанию закрыты: при `default allow incoming` файрвол
            // включён, но ничего не защищает.
            Some(fw.ufw_active && fw.input_drop != Some(false) && plan::ssh_ports(f).iter().all(|p| open(*p)))
        }
        // Держится: наш файл есть, метка наша и служба работает.
        Check::Fail2ban => Some(f.s2.our_f2b_hash.is_some() && f.s2.f2b_mark && f.s2.f2b_active),
        Check::Apt => {
            let on = |v: &Option<String>| v.as_deref() == Some("1");
            Some(
                on(&f.s2.periodic_update)
                    && on(&f.s2.periodic_upgrade)
                    && f.s2.pkg
                    && f.s2.apt_timers.len() == 2
                    && f.s2.apt_timers.iter().all(|(_, s)| s == "enabled"),
            )
        }
        Check::Sysctl => {
            let mut any = false;
            for line in m.lines {
                let Val::Number(want) = line.value else {
                    return None;
                };
                let have = f.sysctl.get(line.key)?;
                any = true;
                if !satisfies(line.cmp, *have, want) {
                    return Some(false);
                }
            }
            if let Some(keys) = m.per_interface {
                for (_, key, value) in &f.iface {
                    if keys.contains(&key.as_str()) && *value != 0 {
                        return Some(false);
                    }
                }
            }
            Some(any)
        }
        Check::SshdEffective => {
            let sshd = f.sshd.as_ref()?;
            for line in m.lines {
                let have = sshd.get(&line.key.to_lowercase())?;
                let good = match line.value {
                    Val::Word(w) => have == w,
                    Val::Number(n) => have
                        .parse::<i64>()
                        .map(|h| satisfies(line.cmp, h, n))
                        .unwrap_or(false),
                    // Любое из допустимых: `no` строже `prohibit-password`.
                    Val::Choice(options) => {
                        options.contains(&have.as_str())
                            || have == "without-password"
                            || have == "forced-commands-only"
                    }
                };
                if !good {
                    return Some(false);
                }
            }
            Some(true)
        }
    }
}

/// Файл, читаемый позже нашего, задаёт тот же ключ иначе — после перезагрузки
/// вернётся прежнее. Путь показывается только из знаков путей.
fn overridden_by(p: &Protocol, m: &Measure, f: &Facts) -> Option<String> {
    if p.file.read_later.is_empty() {
        return None;
    }
    let ours = p.file.path.rsplit('/').next().unwrap_or("");
    for line in m.lines {
        let Val::Number(want) = line.value else {
            continue;
        };
        for (path, key, value) in &f.sysctl_files {
            if key != line.key || path == p.file.path {
                continue;
            }
            let base = path.rsplit('/').next().unwrap_or("");
            // `/etc/sysctl.conf` читается как `99-sysctl.conf`.
            let name = if path == "/etc/sysctl.conf" {
                "99-sysctl.conf"
            } else {
                base
            };
            if name > ours && !satisfies(line.cmp, *value, want) {
                return Some(path.clone());
            }
        }
    }
    None
}

fn note(code: &str) -> NoteView {
    NoteView {
        code: code.to_string(),
        params: HashMap::new(),
    }
}

/// Порты для выбора (П2): слушающие наружу плюс порты SSH, даже если сокета не видно.
fn port_views(f: &Facts, fw: &probe::FirewallFacts, open: &[(u16, &'static str)]) -> Vec<PortView> {
    let ssh = plan::ssh_ports(f);
    let mut v: Vec<PortView> = fw
        .listening
        .iter()
        .map(|l| {
            let is_ssh = l.proto == "tcp" && ssh.contains(&l.port);
            let rule = rule_word(fw, l.port, l.proto);
            PortView {
                port: l.port,
                proto: l.proto,
                ssh: is_ssh,
                via_docker: l.via_docker,
                process: l.process.clone(),
                selected: rule.is_none() && (is_ssh || open.contains(&(l.port, l.proto))),
                kind: port_kind(l.port, l.proto),
                rule,
            }
        })
        .collect();
    for port in ssh {
        if !v.iter().any(|x| x.port == port && x.proto == "tcp") {
            v.push(PortView {
                port,
                proto: "tcp",
                ssh: true,
                via_docker: false,
                process: None,
                selected: rule_word(fw, port, "tcp").is_none(),
                kind: port_kind(port, "tcp"),
                rule: rule_word(fw, port, "tcp"),
            });
        }
    }
    v.sort_by(|a, b| (a.port, a.proto).cmp(&(b.port, b.proto)));
    v
}

fn rule_word(fw: &probe::FirewallFacts, port: u16, proto: &str) -> Option<&'static str> {
    plan::standing_rule(fw, port, proto).map(|a| match a {
        probe::UfwAction::Allow => "allow",
        probe::UfwAction::Limit => "limit",
        probe::UfwAction::Deny => "deny",
        probe::UfwAction::Reject => "reject",
        probe::UfwAction::Other => "other",
    })
}

fn rule_views(fw: &probe::FirewallFacts) -> Vec<RuleView> {
    fw.rules
        .iter()
        .map(|r| RuleView {
            port: r.port.map(|(p, proto)| match proto {
                Some(pr) => format!("{p}/{pr}"),
                None => p.to_string(),
            }),
            action: match r.action {
                probe::UfwAction::Allow => "allow",
                probe::UfwAction::Deny => "deny",
                probe::UfwAction::Limit => "limit",
                probe::UfwAction::Reject => "reject",
                probe::UfwAction::Other => "other",
            },
            incoming: r.incoming,
        })
        .collect()
}

/// Наибольший срок таймера отката среди шагов взвода — по самому тексту шага.
fn server_return(plan: &plan::Plan) -> Option<u32> {
    plan.steps
        .iter()
        .filter(|s| s.phase == Phase::ArmDeadHand)
        .filter_map(|s| super::run::armed_seconds(&s.script))
        .max()
}

/// SHA-256 нашего файла протокола на сервере; `None` — файла нет.
fn our_hash(p: &Protocol, f: &Facts) -> Option<String> {
    // У П2 «наше» — правила с комментарием `darwaza`: хеша нет, есть признак.
    // Ещё — запись на устройстве «ufw включили мы» (без неё после правил Darwaza
    // снимать было бы нечего, если человек удалил их руками).
    if p.id == "firewall" {
        return (f.s2.ufw_ours
            || f.s2
                .fw
                .as_ref()
                .is_some_and(|fw| fw.rules.iter().any(|r| r.ours)))
        .then(String::new);
    }
    match p.id {
        "ssh" => f.our_ssh_hash.clone(),
        "updates" => f.s2.our_apt_hash.clone(),
        "bruteforce" => f.s2.our_f2b_hash.clone(),
        _ => f.our_sysctl_hash.clone(),
    }
}

/// Общий срок прогона, секунды: у установки пакета он больше.
fn run_limit(p: &Protocol) -> u32 {
    match p.id {
        "updates" => 420,
        // Два шага установки по 240 секунд и остальное.
        "bruteforce" => 840,
        _ if p.can_lock_out => RUN_LIMIT_SECS,
        _ => 120,
    }
}

fn note_with(code: &str, key: &str, value: serde_json::Value) -> NoteView {
    let mut n = note(code);
    n.params.insert(key.to_string(), value);
    n
}

/// Хеш показанного текста: фазы, скрипты, файлы — в порядке показа.
pub fn text_hash(steps: &[plan::Step], rollback: &[plan::Step], file: &(String, String)) -> String {
    let mut h = Sha256::new();
    for part in [steps, rollback] {
        for s in part {
            h.update(format!("{:?}\n", s.phase).as_bytes());
            h.update(s.script.as_bytes());
            h.update([0u8]);
        }
        h.update([1u8]);
    }
    h.update(file.0.as_bytes());
    h.update([0u8]);
    h.update(file.1.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareError {
    UnknownProtocol,
    Plan(PlanError),
}

/// Свод: состояние мер, причины «нельзя» и, если есть что запускать, текст.
/// `selection` — меры и выбор от человека; `None` — по умолчанию (всё
/// предлагаемое). Выбранная мера, которая не `proposed`, из прогона убирается.
pub fn evaluate(
    ctx: &Context,
    selection: Option<(&[String], &[(String, String)])>,
) -> Result<PreparedView, PrepareError> {
    evaluate_with_plan(ctx, selection).map(|(view, _)| view)
}

/// То же, и сам план прогона: запуск выполняет ровно его (требование 4).
pub fn evaluate_with_plan(
    ctx: &Context,
    selection: Option<(&[String], &[(String, String)])>,
) -> Result<(PreparedView, Option<plan::Plan>), PrepareError> {
    let p = protocol(ctx.protocol_id).ok_or(PrepareError::UnknownProtocol)?;
    let f = &ctx.facts;
    if ctx.remove {
        return evaluate_removal(ctx, p);
    }

    // Условия протокола и общие причины.
    let mut blocked_by: Vec<String> = Vec::new();
    for c in p.conditions {
        if let Err(code) = condition(*c, ctx) {
            blocked_by.push(code.to_string());
        }
    }
    if f.sudo == Sudo::None {
        blocked_by.push("notRoot".into());
    }
    if f.lock_age.is_some_and(|age| age < LOCK_STALE_SECS) {
        blocked_by.push("lockedByOtherRun".into());
    }
    if p.measures
        .first()
        .is_some_and(|m| m.check == Check::SshdEffective)
        && f.unit.is_none()
    {
        blocked_by.push("unsupported".into());
    }
    // Без прочитанного `sshd -T` нечем проверить, что мера не запрёт: запуска нет.
    if p.id == "ssh" && f.sshd.is_none() {
        blocked_by.push("cannotCheck".into());
    }
    // П2: состояние файрвола не прочитано — проверить нечем.
    if p.id == "firewall" && f.s2.fw.is_none() {
        blocked_by.push("cannotCheck".into());
    }
    // П2: на порту SSH стоит запрет — включение закрыло бы вход.
    if let (true, Some(fw)) = (p.id == "firewall", f.s2.fw.as_ref()) {
        if plan::ssh_ports(f).iter().any(|port| {
            matches!(
                plan::standing_rule(fw, *port, "tcp"),
                Some(probe::UfwAction::Deny | probe::UfwAction::Reject)
            )
        }) {
            blocked_by.push("sshPortDenied".into());
        }
    }
    // Свой файл на сервере не прочитать — прежние меры в нём не сохранить.
    // Каждый протокол смотрит только на свой файл.
    let unreadable = match p.id {
        "updates" => f.s2.our_apt_unreadable,
        "bruteforce" => f.s2.our_f2b_unreadable,
        "ssh" => f.our_ssh_unreadable,
        "kernel" => f.our_sysctl_unreadable,
        _ => false,
    };
    if unreadable {
        blocked_by.push("ownFileUnreadable".into());
    }

    // Состояния мер.
    struct Eval<'a> {
        m: &'a Measure,
        state: &'static str,
        blocked_by: Option<String>,
        overridden: Option<String>,
        choices: Vec<ChoiceView>,
    }
    let mut evals: Vec<Eval> = Vec::new();
    for m in p.measures {
        let held = holds(m, f);
        let over = overridden_by(p, m, f);
        let mut choices = Vec::new();
        for line in m.lines {
            if let Val::Choice(options) = line.value {
                let mut disabled = HashMap::new();
                for (opt, need) in m.choices_needing() {
                    if let Err(code) = condition(need, ctx) {
                        disabled.insert(opt.to_string(), code.to_string());
                    }
                }
                choices.push(ChoiceView {
                    key: line.key.to_string(),
                    options: options.iter().map(|o| o.to_string()).collect(),
                    selected: options[0].to_string(),
                    disabled,
                });
            }
        }
        let (state, why) = if held == Some(true) {
            (
                if over.is_some() {
                    "needsReboot"
                } else {
                    "holds"
                },
                None,
            )
        } else {
            let mut why = None;
            for c in m.conditions {
                if let Err(code) = condition(*c, ctx) {
                    why = Some(code.to_string());
                    break;
                }
            }
            // ufw уже включён, но входящие по умолчанию разрешены: Darwaza работающий
            // файрвол не перенастраивает — человек исправляет сам.
            if why.as_deref() == Some("firewallActive")
                && f.s2.fw.as_ref().is_some_and(|fw| fw.ufw_active && fw.input_drop == Some(false))
            {
                why = Some("incomingAllowed".to_string());
            }
            // Ключа sysctl нет в этом ядре — менять нечего.
            if why.is_none() && m.check == Check::Sysctl && held.is_none() {
                why = Some("unsupported".to_string());
            }
            // Действующие настройки sshd не прочитаны — проверить нечем.
            if why.is_none() && m.check == Check::SshdEffective && held.is_none() {
                why = Some("cannotCheck".to_string());
            }
            match why {
                Some(code) => ("blocked", Some(code)),
                None => ("proposed", None),
            }
        };
        evals.push(Eval {
            m,
            state,
            blocked_by: why,
            overridden: over,
            choices,
        });
    }

    // Выбор человека поверх умолчаний.
    let wanted: Vec<&str> = match selection {
        Some((ids, _)) => ids.iter().map(String::as_str).collect(),
        None => evals
            .iter()
            .filter(|e| e.state == "proposed")
            .map(|e| e.m.id)
            .collect(),
    };
    let picked: Vec<&str> = evals
        .iter()
        .filter(|e| e.state == "proposed" && wanted.contains(&e.m.id))
        .map(|e| e.m.id)
        .collect();
    let mut choice_pairs: Vec<(&str, &str)> = Vec::new();
    if let Some((_, pairs)) = selection {
        for (k, v) in pairs {
            choice_pairs.push((k.as_str(), v.as_str()));
        }
    }
    // Значение выбора, которое сейчас недоступно, не принимается.
    for e in &evals {
        for ch in &e.choices {
            let bad = choice_pairs
                .iter()
                .find(|(k, _)| *k == ch.key.as_str())
                .is_some_and(|(_, v)| {
                    !ch.options.iter().any(|o| o == *v) || ch.disabled.contains_key(*v)
                });
            if bad {
                choice_pairs.retain(|(k, _)| *k != ch.key.as_str());
            }
        }
    }

    // П2: порты, которые человек оставляет открытыми. Порт вне списка
    // слушающих, порт Docker и непростая запись — отказ; порт SSH открыт и так.
    let mut open: Vec<(u16, &'static str)> = Vec::new();
    if p.id == "firewall" {
        let ssh = plan::ssh_ports(f);
        for (_, spec) in choice_pairs.iter().filter(|(k, _)| *k == "open") {
            let bad = || PrepareError::Plan(PlanError::Render("openPort".into()));
            let (port, proto) = plan::parse_open(spec).ok_or_else(bad)?;
            let listed = f
                .s2
                .fw
                .as_ref()
                .and_then(|fw| fw.listening.iter().find(|l| l.port == port && l.proto == proto))
                .ok_or_else(bad)?;
            if listed.via_docker {
                return Err(bad());
            }
            // Порт со стоящим правилом не трогаем: галочки у него нет.
            let has_rule = f
                .s2
                .fw
                .as_ref()
                .is_some_and(|fw| plan::standing_rule(fw, port, proto).is_some());
            if !has_rule
                && !(ssh.contains(&port) && proto == "tcp")
                && !open.contains(&(port, proto))
            {
                open.push((port, proto));
            }
        }
        open.sort_unstable();
    }

    let runnable = blocked_by.is_empty() && !picked.is_empty();
    let (files, commands, hash_value, rollback_notes) = if runnable {
        let built = plan::build(p, f, &picked, &choice_pairs).map_err(PrepareError::Plan)?;
        let hash_before = our_hash(p, f);
        // У П2 файла нет: правила живут в ufw.
        let files = if built.file.0.is_empty() {
            Vec::new()
        } else {
            vec![FileView {
                path: built.file.0.clone(),
                content: built.file.1.clone(),
                hash_before,
            }]
        };
        let mut commands: Vec<CommandView> = built
            .steps
            .iter()
            .map(|s| CommandView {
                phase: s.phase,
                text: s.script.clone(),
                measure_ids: s.measure_ids.clone(),
            })
            .collect();
        commands.extend(built.rollback.iter().map(|s| CommandView {
            phase: s.phase,
            text: s.script.clone(),
            measure_ids: s.measure_ids.clone(),
        }));
        let hash = text_hash(&built.steps, &built.rollback, &built.file);
        (files, commands, hash, Some(built))
    } else {
        (Vec::new(), Vec::new(), String::new(), None)
    };
    let text_hash_value = hash_value;
    let mut check_notes = Vec::new();
    let mut rollback_view = Vec::new();
    if runnable {
        check_notes.push(note("effectiveValues"));
        if p.id == "firewall" {
            check_notes.clear();
            check_notes.push(note("ufwActive"));
            check_notes.push(note("rulesPresent"));
            check_notes.push(note("newConnection"));
            rollback_view.push(note("deadHandFirewall"));
            rollback_view.push(note_with(
                "deadHandSeconds",
                "seconds",
                p.dead_hand.map_or(0, |d| d.seconds).into(),
            ));
            rollback_view.push(note("firewallOff"));
        } else if p.id == "updates" {
            rollback_view.push(note("packageStays"));
        } else if p.can_lock_out {
            check_notes.push(note("newConnection"));
            rollback_view.push(note("deadHand"));
            rollback_view.push(note_with(
                "deadHandSeconds",
                "seconds",
                p.dead_hand.map_or(0, |d| d.seconds).into(),
            ));
        } else {
            rollback_view.push(note("priorValues"));
        }
        if p.id != "firewall" {
            rollback_view.push(note("ownFile"));
        }
        if p.id == "bruteforce" {
            rollback_view.push(note("packageStaysBruteforce"));
        }
    }
    let built_plan = rollback_notes;

    // Предупреждения.
    let mut warnings = Vec::new();
    if p.can_lock_out {
        // Блоки `Match` — свойство sshd, у файрвола их нет.
        if p.id == "ssh" {
            warnings.push(note("matchBlocks"));
        }
        warnings.push(note_with(
            "deadHandNoReboot",
            "seconds",
            p.dead_hand.map_or(0, |d| d.seconds).into(),
        ));
    }
    if p.id == "firewall" {
        // На порту SSH стоит limit: частые входы (скрипты, много сессий) ufw начнёт отбрасывать.
        if f.s2.fw.as_ref().is_some_and(|fw| {
            plan::ssh_ports(f).iter().any(|port| {
                plan::standing_rule(fw, *port, "tcp") == Some(probe::UfwAction::Limit)
            })
        }) {
            warnings.push(note("sshPortLimited"));
        }
        if let Some(iface) = plan::tunnel_iface(f) {
            warnings.push(note_with("tunnelLogin", "iface", iface.into()));
        }
    }
    if p.id == "firewall" && f.s2.fw.as_ref().is_some_and(|fw| !fw.rules.is_empty()) {
        // Правила, добавленные в ufw раньше, начнут действовать вместе с остальными.
        warnings.push(note("existingRulesApply"));
    }
    if p.id == "kernel" {
        warnings.push(note("kernelNotDocker"));
    }
    if p.id == "updates" {
        // Сервер сам перезагружается после обновлений — настроено не Darwaza.
        if f.s2.auto_reboot {
            warnings.push(note("autoReboot"));
        }
        if !f.s2.pkg {
            warnings.push(note("packageInstall"));
        }
    }
    if p.id == "bruteforce" {
        // Пять неудачных входов за 10 минут с одного адреса — бан этого адреса на час.
        warnings.push(note("bruteforceBans"));
        match &f.s2.client_addr {
            Some(addr) => {
                warnings.push(note_with("bruteforceIgnore", "addr", addr.clone().into()));
                // За NAT или промежуточным сервером исключение получают все, кто приходит с этого адреса.
                warnings.push(note("bruteforceNat"));
            }
            None => warnings.push(note("bruteforceNoAddr")),
        }
        if !f.s2.f2b_cmd {
            warnings.push(note("bruteforcePackages"));
        }
    }
    warnings.push(note("untrustedServer"));
    for e in &evals {
        if let Some(path) = &e.overridden {
            warnings.push(note_with("overriddenLater", "path", path.clone().into()));
        }
    }
    if f.sudo == Sudo::NeedsPassword {
        warnings.push(note("sudoPassword"));
    }

    let measures: Vec<MeasureView> = evals
        .into_iter()
        .map(|e| {
            let selected = picked.contains(&e.m.id);
            let mut choices = e.choices;
            for ch in &mut choices {
                if let Some((_, v)) = choice_pairs.iter().find(|(k, _)| *k == ch.key.as_str()) {
                    ch.selected = (*v).to_string();
                }
            }
            MeasureView {
                id: e.m.id.to_string(),
                findings: e.m.findings.iter().map(|s| s.to_string()).collect(),
                title_key: e.m.title_key.to_string(),
                consequence_key: e.m.consequence_key.map(str::to_string),
                state: e.state,
                blocked_by: e.blocked_by,
                selected,
                optional: e.m.optional,
                lines: e
                    .m
                    .lines
                    .iter()
                    .map(|l| match l.value {
                        Val::Number(n) => format!("{}{}{n}", l.key, p.file.separator),
                        Val::Word(w) => format!("{}{}{w}", l.key, p.file.separator),
                        // Выбранное значение, а не первое из списка.
                        Val::Choice(o) => {
                            let shown = choice_pairs
                                .iter()
                                .find(|(k, _)| *k == l.key)
                                .map(|(_, v)| *v)
                                .filter(|v| o.contains(v))
                                .unwrap_or(o[0]);
                            format!("{}{}{}", l.key, p.file.separator, shown)
                        }
                    })
                    .collect(),
                choices,
                overridden_by: e.overridden,
            }
        })
        .collect();

    let view = PreparedView {
        prepared_id: ctx.prepared_id.clone(),
        protocol_id: p.id.to_string(),
        host_id: ctx.host_id,
        address: ctx.address.clone(),
        user: ctx.user.clone(),
        host_key_fingerprint: ctx.host_key.clone(),
        prepared_at: ctx.prepared_at,
        expires_at: ctx.prepared_at + PREPARED_TTL_MS,
        login_method: ctx.login,
        needs_sudo_password: f.sudo == Sudo::NeedsPassword,
        dead_hand_seconds: p.dead_hand.map(|d| d.seconds),
        run_limit_seconds: run_limit(p),
        measures,
        files,
        commands,
        checks: check_notes,
        rollback: rollback_view,
        warnings,
        text_hash: text_hash_value,
        blocked_by,
        leftover: leftover_view(f),
        own_file_exists: our_hash(p, f).is_some(),
        ports: None,
        existing_rules: None,
        docker_present: None,
        closes_outside: None,
        unparsed_rules: None,
        server_return_seconds: built_plan.as_ref().and_then(server_return),
        no_client_address: p.id == "bruteforce" && f.s2.client_addr.is_none(),
    };
    let mut view = view;
    if p.id == "firewall" {
        if let Some(fw) = &f.s2.fw {
            view.ports = Some(port_views(f, fw, &open));
            view.existing_rules = Some(rule_views(fw));
            view.unparsed_rules = Some(fw.unparsed_rules);
            view.docker_present = Some(fw.docker);
            view.closes_outside = Some(
                plan::firewall_closes(f, &open)
                    .into_iter()
                    .map(|(port, proto, process)| ClosedPortView {
                        port,
                        proto,
                        process,
                    })
                    .collect(),
            );
        }
    }
    Ok((view, built_plan))
}

/// Подготовка «Снять меры Darwaza»: убирается только наш файл, и только если он есть.
fn evaluate_removal(
    ctx: &Context,
    p: &'static Protocol,
) -> Result<(PreparedView, Option<plan::Plan>), PrepareError> {
    let f = &ctx.facts;
    let ours = our_hash(p, f);
    let mut blocked_by: Vec<String> = Vec::new();
    for c in p.removal_conditions {
        if let Err(code) = condition(*c, ctx) {
            blocked_by.push(code.to_string());
        }
    }
    if f.sudo == Sudo::None {
        blocked_by.push("notRoot".into());
    }
    if f.lock_age.is_some_and(|age| age < LOCK_STALE_SECS) {
        blocked_by.push("lockedByOtherRun".into());
    }
    if p.id == "ssh" && f.unit.is_none() {
        blocked_by.push("unsupported".into());
    }
    if p.id == "firewall" && f.s2.fw.is_none() {
        blocked_by.push("cannotCheck".into());
    }
    if ours.is_none() {
        blocked_by.push("nothingToRemove".into());
    }
    let runnable = blocked_by.is_empty();
    let built = if runnable {
        Some(plan::build_removal(p, f).map_err(PrepareError::Plan)?)
    } else {
        None
    };
    let (commands, hash) = match &built {
        Some(b) => {
            let mut commands: Vec<CommandView> = b
                .steps
                .iter()
                .chain(b.rollback.iter())
                .map(|s| CommandView {
                    phase: s.phase,
                    text: s.script.clone(),
                    measure_ids: s.measure_ids.clone(),
                })
                .collect();
            commands.shrink_to_fit();
            (commands, text_hash(&b.steps, &b.rollback, &b.file))
        }
        None => (Vec::new(), String::new()),
    };
    let measures = p
        .measures
        .iter()
        .map(|m| MeasureView {
            id: m.id.to_string(),
            findings: m.findings.iter().map(|s| s.to_string()).collect(),
            title_key: m.title_key.to_string(),
            consequence_key: None,
            state: "proposed",
            blocked_by: None,
            selected: runnable,
            optional: false,
            lines: Vec::new(),
            choices: Vec::new(),
            overridden_by: None,
        })
        .collect();
    let mut warnings = vec![note("untrustedServer")];
    if p.id == "kernel" {
        warnings.push(note("removalKeepsRuntime"));
    }
    // Пакет и включённые таймеры остаются: удалять пакеты — не наше дело.
    if p.id == "updates" {
        warnings.push(note(if f.s2.timers_ours.is_empty() {
            "removalKeepsTimers"
        } else {
            "removalDisablesTimers"
        }));
    }
    // После снятия действуют значения основного файла sshd: вход по паролю и
    // root могут снова открыться.
    if p.id == "ssh" {
        warnings.push(note("removalMainSshd"));
    }
    if p.id == "firewall" {
        warnings.push(note("removalDisables"));
        // Иначе «сервер снова принимает соединения на все порты» было бы неправдой.
        if f.s2.fw.as_ref().is_some_and(|fw| fw.other_firewall) {
            warnings.push(note("removalOtherFirewall"));
        }
    }
    if p.id == "bruteforce" {
        warnings.push(note("removalKeepsPackage"));
    }
    if p.id == "ssh" {
        warnings.push(note_with(
            "deadHandNoReboot",
            "seconds",
            p.dead_hand.map_or(0, |d| d.seconds).into(),
        ));
    }
    if f.sudo == Sudo::NeedsPassword {
        warnings.push(note("sudoPassword"));
    }
    // Таймер и проверку входа обещаем, только если они есть в самом тексте: у
    // снятия они не у каждого протокола, который может запереть.
    let has_step = |phase: plan::Phase| {
        built
            .as_ref()
            .is_some_and(|b| b.steps.iter().any(|s| s.phase == phase))
    };
    let dead_hand_seconds = p
        .dead_hand
        .filter(|_| has_step(plan::Phase::ArmDeadHand))
        .map(|d| d.seconds);
    let mut checks = Vec::new();
    let mut rollback = Vec::new();
    if runnable {
        match p.id {
            "firewall" => checks.push(note("ufwInactive")),
            "bruteforce" => checks.push(note("fail2banInactive")),
            _ => {}
        }
        if has_step(plan::Phase::VerifyLogin) {
            checks.push(note("newConnection"));
        }
        if let Some(seconds) = dead_hand_seconds {
            rollback.push(note("deadHand"));
            rollback.push(note_with("deadHandSeconds", "seconds", seconds.into()));
        } else {
            rollback.push(note(match p.id {
                // Файрвол (служба fail2ban) включится, только если был включён.
                "firewall" => "firewallBackOn",
                "bruteforce" => "bruteforceBackOn",
                _ => "priorFile",
            }));
            // Откат делает программа: без связи вернуть прежнее некому.
            rollback.push(note("removalNoTimer"));
        }
    }
    let view = PreparedView {
        prepared_id: ctx.prepared_id.clone(),
        protocol_id: p.id.to_string(),
        host_id: ctx.host_id,
        address: ctx.address.clone(),
        user: ctx.user.clone(),
        host_key_fingerprint: ctx.host_key.clone(),
        prepared_at: ctx.prepared_at,
        expires_at: ctx.prepared_at + PREPARED_TTL_MS,
        login_method: ctx.login,
        needs_sudo_password: f.sudo == Sudo::NeedsPassword,
        dead_hand_seconds,
        run_limit_seconds: run_limit(p),
        measures,
        files: if p.file.path.is_empty() {
            Vec::new()
        } else {
            vec![FileView {
                path: p.file.path.to_string(),
                content: String::new(),
                hash_before: ours,
            }]
        },
        commands,
        checks,
        rollback,
        warnings,
        text_hash: hash,
        blocked_by,
        leftover: leftover_view(f),
        own_file_exists: our_hash(p, f).is_some(),
        ports: None,
        existing_rules: None,
        docker_present: None,
        closes_outside: None,
        unparsed_rules: None,
        server_return_seconds: built.as_ref().and_then(server_return),
        no_client_address: false,
    };
    Ok((view, built))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protect::probe::Sudo;

    fn ctx(protocol: &'static str) -> Context {
        let mut facts = crate::protect::plan::tests_facts();
        facts.sudo = Sudo::Root;
        Context {
            prepared_id: "p1".into(),
            protocol_id: protocol,
            host_id: 1,
            address: "h.example:22".into(),
            user: "root".into(),
            fingerprint: "u@h.example:22/0/0".into(),
            host_key: "ssh-ed25519 SHA256:abc".into(),
            prepared_at: 1_000_000,
            login: LoginMethod::Key,
            facts,
            remove: false,
        }
    }

    fn state<'a>(v: &'a PreparedView, id: &str) -> &'a MeasureView {
        v.measures.iter().find(|m| m.id == id).unwrap()
    }

    fn sshd(pairs: &[(&str, &str)]) -> Option<HashMap<String, String>> {
        let mut m: HashMap<String, String> = [
            ("port", "22"),
            ("permitrootlogin", "yes"),
            ("passwordauthentication", "yes"),
            ("kbdinteractiveauthentication", "no"),
            ("permitemptypasswords", "no"),
            ("pubkeyauthentication", "yes"),
            ("maxauthtries", "6"),
            ("x11forwarding", "no"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        for (k, v) in pairs {
            m.insert(k.to_string(), v.to_string());
        }
        Some(m)
    }

    #[test]
    fn a_measure_that_already_holds_is_not_offered() {
        let mut c = ctx("ssh");
        c.facts.sshd = sshd(&[]);
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "ssh.a3").state, "holds");
        assert_eq!(state(&v, "ssh.a9").state, "holds");
        assert_eq!(state(&v, "ssh.a7").state, "holds");
        assert_eq!(state(&v, "ssh.a1-password").state, "proposed");
        assert_eq!(state(&v, "ssh.a6").state, "proposed");
        assert!(state(&v, "ssh.a6").selected);
        assert!(!state(&v, "ssh.a3").selected);
        // В файл идёт только предлагаемое.
        assert!(!v.files[0].content.contains("PermitEmptyPasswords"));
        assert!(v.files[0].content.contains("MaxAuthTries 4\n"));
    }

    #[test]
    fn without_a_readable_sshd_t_the_ssh_protocol_does_not_run() {
        let c = ctx("ssh");
        assert!(c.facts.sshd.is_none());
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.contains(&"cannotCheck".to_string()));
        assert!(v.commands.is_empty());
        assert!(v.measures.iter().all(|m| !m.selected));
        let a6 = state(&v, "ssh.a6");
        assert_eq!(
            (a6.state, a6.blocked_by.as_deref()),
            ("blocked", Some("cannotCheck"))
        );
        // Ядро sshd не читает: ему это не мешает.
        assert!(!evaluate(&ctx("kernel"), None)
            .unwrap()
            .blocked_by
            .contains(&"cannotCheck".to_string()));
    }

    #[test]
    fn forced_commands_only_already_holds_for_root_login() {
        let mut c = ctx("ssh");
        c.facts.sshd = sshd(&[("permitrootlogin", "forced-commands-only")]);
        assert_eq!(state(&evaluate(&c, None).unwrap(), "ssh.a2").state, "holds");
    }

    #[test]
    fn the_lines_of_a_measure_show_the_chosen_value() {
        let mut c = ctx("ssh");
        c.user = "alice".into();
        c.facts.root = false;
        c.facts.sudo = Sudo::NeedsPassword;
        c.facts.sshd = sshd(&[]);
        let ids = vec!["ssh.a2".to_string()];
        let pairs = vec![("PermitRootLogin".to_string(), "no".to_string())];
        let v = evaluate(&c, Some((ids.as_slice(), pairs.as_slice()))).unwrap();
        assert_eq!(state(&v, "ssh.a2").lines, ["PermitRootLogin no"]);
        assert!(v.files[0].content.contains("PermitRootLogin no\n"));
    }

    #[test]
    fn password_off_needs_a_key_login() {
        let mut c = ctx("ssh");
        // Клавиатурный ввод включён: иначе мера «держится» и причины блока нет.
        c.facts.sshd = sshd(&[("kbdinteractiveauthentication", "yes")]);
        c.login = LoginMethod::Questions;
        let v = evaluate(&c, None).unwrap();
        let a1 = state(&v, "ssh.a1-password");
        assert_eq!(
            (a1.state, a1.blocked_by.as_deref()),
            ("blocked", Some("notByKey"))
        );
        assert!(!v.files[0].content.contains("PasswordAuthentication"));
        // Входящий ответами на вопросы не лишается их мерой про клавиатурный ввод.
        let k = state(&v, "ssh.a1-kbdinteractive");
        assert_eq!(k.blocked_by.as_deref(), Some("notByKey"));
    }

    #[test]
    fn keyboard_interactive_in_the_methods_keeps_it_on() {
        let mut c = ctx("ssh");
        c.facts.sshd = sshd(&[
            ("kbdinteractiveauthentication", "yes"),
            ("authenticationmethods", "publickey,keyboard-interactive"),
        ]);
        let v = evaluate(&c, None).unwrap();
        assert_eq!(
            state(&v, "ssh.a1-kbdinteractive").blocked_by.as_deref(),
            Some("keyboardInteractiveInUse")
        );
    }

    #[test]
    fn root_login_no_needs_a_non_root_with_working_sudo() {
        let mut c = ctx("ssh");
        c.facts.sshd = sshd(&[]);
        let v = evaluate(&c, None).unwrap();
        let ch = &state(&v, "ssh.a2").choices[0];
        assert_eq!(ch.selected, "prohibit-password");
        assert_eq!(
            ch.disabled.get("no").map(String::as_str),
            Some("rootOrNoSudo")
        );
        // Недоступное значение не принимается из выбора.
        let ids = vec!["ssh.a2".to_string()];
        let pairs = vec![("PermitRootLogin".to_string(), "no".to_string())];
        let v = evaluate(&c, Some((ids.as_slice(), pairs.as_slice()))).unwrap();
        assert!(v.files[0]
            .content
            .contains("PermitRootLogin prohibit-password\n"));

        c.facts.root = false;
        c.facts.sudo = Sudo::NoPassword;
        let v = evaluate(&c, Some((ids.as_slice(), pairs.as_slice()))).unwrap();
        assert!(v.files[0].content.contains("PermitRootLogin no\n"));
    }

    #[test]
    fn leftovers_other_runs_and_missing_systemd_block_the_protocol() {
        let mut c = ctx("ssh");
        c.facts.sshd = sshd(&[]);
        c.facts.leftover = true;
        c.facts.systemd = false;
        c.facts.include_dir = false;
        c.facts.lock_age = Some(60);
        let v = evaluate(&c, None).unwrap();
        for code in [
            "rollbackLeftover",
            "systemd",
            "sshdIncludeDir",
            "lockedByOtherRun",
        ] {
            assert!(
                v.blocked_by.iter().any(|b| b == code),
                "{code}: {:?}",
                v.blocked_by
            );
        }
        assert!(v.commands.is_empty() && v.files.is_empty() && v.text_hash.is_empty());
        // Метка старше 15 минут — брошенная.
        let mut c = ctx("ssh");
        c.facts.sshd = sshd(&[]);
        c.facts.lock_age = Some(LOCK_STALE_SECS + 1);
        assert!(evaluate(&c, None).unwrap().blocked_by.is_empty());
    }

    #[test]
    fn no_root_and_no_sudo_is_blocked_and_a_password_is_asked_when_needed() {
        let mut c = ctx("kernel");
        c.facts.root = false;
        c.facts.sudo = Sudo::None;
        assert!(evaluate(&c, None)
            .unwrap()
            .blocked_by
            .contains(&"notRoot".to_string()));
        c.facts.sudo = Sudo::NeedsPassword;
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.is_empty() && v.needs_sudo_password);
    }

    #[test]
    fn kernel_state_follows_the_numbers_and_a_later_file_can_override() {
        let mut c = ctx("kernel");
        c.facts.sysctl = HashMap::from([
            ("kernel.randomize_va_space".to_string(), 2),
            ("fs.protected_symlinks".to_string(), 0),
            ("fs.protected_hardlinks".to_string(), 1),
            ("kernel.kptr_restrict".to_string(), 1),
            ("kernel.dmesg_restrict".to_string(), 1),
            ("net.ipv4.tcp_syncookies".to_string(), 1),
        ]);
        c.facts.sysctl_files = vec![("/etc/sysctl.conf".into(), "kernel.kptr_restrict".into(), 0)];
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "kernel.d1").state, "holds");
        assert_eq!(state(&v, "kernel.d2").state, "proposed");
        assert_eq!(state(&v, "kernel.d4").state, "needsReboot");
        assert_eq!(
            state(&v, "kernel.d4").overridden_by.as_deref(),
            Some("/etc/sysctl.conf")
        );
        // Ключей у d6 нет — «нельзя проверить»: ядро без них не поддерживается.
        assert_eq!(
            state(&v, "kernel.d6").blocked_by.as_deref(),
            Some("unsupported")
        );
        // Файл раньше нашего по имени (10-…) не мешает.
        c.facts.sysctl_files = vec![(
            "/etc/sysctl.d/10-x.conf".into(),
            "kernel.kptr_restrict".into(),
            0,
        )];
        assert_eq!(
            state(&evaluate(&c, None).unwrap(), "kernel.d4").state,
            "holds"
        );
    }

    #[test]
    fn d6_is_not_held_while_any_interface_still_accepts_redirects() {
        let mut c = ctx("kernel");
        for k in [
            "net.ipv4.conf.all.accept_redirects",
            "net.ipv4.conf.default.accept_redirects",
            "net.ipv4.conf.all.send_redirects",
            "net.ipv4.conf.default.send_redirects",
            "net.ipv4.conf.all.accept_source_route",
        ] {
            c.facts.sysctl.insert(k.to_string(), 0);
        }
        c.facts.iface = vec![
            ("all".into(), "accept_redirects".into(), 0),
            ("eth0".into(), "send_redirects".into(), 1),
        ];
        assert_eq!(
            state(&evaluate(&c, None).unwrap(), "kernel.d6").state,
            "proposed"
        );
        c.facts.iface[1].2 = 0;
        assert_eq!(
            state(&evaluate(&c, None).unwrap(), "kernel.d6").state,
            "holds"
        );
    }

    #[test]
    fn removal_needs_our_file_and_asks_no_key_login() {
        let mut c = ctx("ssh");
        c.remove = true;
        c.login = LoginMethod::Password;
        c.facts.sshd = sshd(&[]);
        // Файла нет — снимать нечего.
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.contains(&"nothingToRemove".to_string()));
        assert!(v.commands.is_empty());
        // Файл есть: вход паролем не мешает, текст собран и без файла в записи.
        c.facts.our_ssh_hash = Some("b".repeat(64));
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.is_empty(), "{:?}", v.blocked_by);
        assert_eq!(v.files[0].content, "");
        assert_eq!(v.files[0].hash_before, Some("b".repeat(64)));
        assert_eq!(v.text_hash.len(), 64);
        assert!(v
            .commands
            .iter()
            .any(|x| x.text == "rm -f /etc/ssh/sshd_config.d/01-darwaza-harden.conf"));
    }

    #[test]
    fn the_window_gets_the_server_key_and_not_the_host_record() {
        let v = evaluate(&ctx("kernel"), None).unwrap();
        assert_eq!(v.host_key_fingerprint, "ssh-ed25519 SHA256:abc");
    }

    #[test]
    fn the_text_hash_follows_the_text_and_nothing_else() {
        let mut c = ctx("ssh");
        c.facts.sshd = sshd(&[]);
        let a = evaluate(&c, None).unwrap();
        let b = evaluate(&c, None).unwrap();
        assert_eq!(a.text_hash, b.text_hash);
        assert_eq!(a.text_hash.len(), 64);
        // Другой выбор — другой текст — другой хеш.
        let ids = vec!["ssh.a6".to_string()];
        let few = evaluate(&c, Some((ids.as_slice(), &[]))).unwrap();
        assert_ne!(a.text_hash, few.text_hash);
        // Другое время, адрес и идентификатор хеш не меняют: они в привязке, не в тексте.
        c.prepared_at += 5;
        c.prepared_id = "other".into();
        assert_eq!(evaluate(&c, None).unwrap().text_hash, a.text_hash);
    }

    #[test]
    fn the_catalog_view_lists_every_measure_with_its_findings() {
        let v = catalog_view();
        // П5 в окно не отдаётся, пока не пройдены живые проверки.
        assert_eq!(v.len(), if BRUTEFORCE_LIVE_CHECKED { 5 } else { 4 });
        let ssh = v.iter().find(|p| p.id == "ssh").unwrap();
        assert!(ssh.can_lock_out);
        let a2 = ssh.measures.iter().find(|m| m.id == "ssh.a2").unwrap();
        assert_eq!(a2.findings, &["A2"]);
        assert_eq!(a2.choices[0].options, &["prohibit-password", "no"]);
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("\"titleKey\":\"protect.measure.kernel.d6\""));
        assert!(!json.contains("template"), "команд в каталоге для окна нет");
    }

    fn apt_ctx() -> Context {
        let mut c = ctx("updates");
        c.facts.s2.apt = true;
        c.facts.s2.pkg = true;
        c.facts.s2.apt_timers = vec![
            ("apt-daily.timer".into(), "enabled".into()),
            ("apt-daily-upgrade.timer".into(), "enabled".into()),
        ];
        c
    }

    #[test]
    fn updates_are_proposed_until_values_package_and_timers_all_hold() {
        let mut c = apt_ctx();
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "updates.c5").state, "proposed");
        assert!(v.blocked_by.is_empty() && v.dead_hand_seconds.is_none());
        assert_eq!(v.run_limit_seconds, 420);
        assert!(v.files[0].content.starts_with("// Created by Darwaza"));
        c.facts.s2.periodic_update = Some("1".into());
        c.facts.s2.periodic_upgrade = Some("1".into());
        assert_eq!(state(&evaluate(&c, None).unwrap(), "updates.c5").state, "holds");
        // Пакета нет — «держится» не выходит, и окно говорит об установке.
        c.facts.s2.pkg = false;
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "updates.c5").state, "proposed");
        assert!(v.warnings.iter().any(|w| w.code == "packageInstall"));
    }

    #[test]
    fn updates_are_blocked_off_debian_and_by_masked_timers() {
        let mut c = apt_ctx();
        c.facts.s2.apt = false;
        assert!(evaluate(&c, None).unwrap().blocked_by.contains(&"notDebian".to_string()));
        let mut c = apt_ctx();
        c.facts.s2.apt_timers[1].1 = "masked".into();
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "updates.c5").state, "blocked");
        assert_eq!(state(&v, "updates.c5").blocked_by.as_deref(), Some("timersMasked"));
    }

    #[test]
    fn automatic_reboot_is_a_warning_and_removal_says_the_package_stays() {
        let mut c = apt_ctx();
        c.facts.s2.auto_reboot = true;
        assert!(evaluate(&c, None).unwrap().warnings.iter().any(|w| w.code == "autoReboot"));
        c.remove = true;
        c.facts.s2.our_apt_hash = Some("a".repeat(64));
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.is_empty(), "{:?}", v.blocked_by);
        assert!(v.warnings.iter().any(|w| w.code == "removalKeepsTimers"));
    }

    fn fw_ctx() -> Context {
        use crate::protect::probe::{Listen, UfwAction, UfwRule};
        let mut c = ctx("firewall");
        c.facts.s2.apt = true;
        c.facts.s2.ufw_installed = true;
        let fw = c.facts.s2.fw.as_mut().unwrap();
        fw.listening = vec![
            Listen { port: 22, proto: "tcp", process: Some("sshd".into()), via_docker: false },
            Listen { port: 80, proto: "tcp", process: Some("nginx".into()), via_docker: false },
            Listen { port: 8080, proto: "tcp", process: None, via_docker: true },
        ];
        fw.docker = true;
        fw.rules = vec![UfwRule {
            port: Some((9000, None)),
            action: UfwAction::Allow,
            incoming: true,
            ours: false,
        }];
        c
    }

    #[test]
    fn the_firewall_view_lists_ports_rules_docker_and_what_closes() {
        let c = fw_ctx();
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.is_empty(), "{:?}", v.blocked_by);
        assert_eq!(state(&v, "firewall.e3-ufw").state, "proposed");
        assert!(v.files.is_empty());
        assert_eq!(v.dead_hand_seconds, Some(300));
        let ports = v.ports.as_ref().unwrap();
        let by = |p: u16| ports.iter().find(|x| x.port == p).unwrap();
        assert!(by(22).ssh && by(22).selected && !by(80).selected && by(8080).via_docker);
        assert_eq!(v.docker_present, Some(true));
        assert_eq!(v.existing_rules.as_ref().unwrap()[0].port.as_deref(), Some("9000"));
        let closes = v.closes_outside.as_ref().unwrap();
        assert_eq!(closes.len(), 1);
        assert_eq!((closes[0].port, closes[0].process.as_deref()), (80, Some("nginx")));
        assert!(v.warnings.iter().any(|w| w.code == "existingRulesApply"));
        assert_eq!((v.unparsed_rules, v.server_return_seconds), (Some(false), Some(300)));
        assert!(!v.warnings.iter().any(|w| w.code == "matchBlocks"));
        assert!(v.rollback.iter().any(|n| n.code == "deadHandFirewall"));
        assert!(v.rollback.iter().any(|n| n.code == "firewallOff"));
        // Отметили 80 — список «закроется» пуст, а хеш другой.
        let ids = vec!["firewall.e3-ufw".to_string()];
        let pairs = vec![("open".to_string(), "80/tcp".to_string())];
        let w = evaluate(&c, Some((ids.as_slice(), pairs.as_slice()))).unwrap();
        assert!(w.closes_outside.as_ref().unwrap().is_empty());
        assert_ne!(v.text_hash, w.text_hash);
        assert!(w.ports.as_ref().unwrap().iter().any(|p| p.port == 80 && p.selected));
    }

    #[test]
    fn a_port_that_is_not_listening_or_is_docker_is_refused() {
        let c = fw_ctx();
        let ids = vec!["firewall.e3-ufw".to_string()];
        for spec in ["81/tcp", "8080/tcp", "80/udp", "80", "abc/tcp"] {
            let pairs = vec![("open".to_string(), spec.to_string())];
            assert!(
                evaluate(&c, Some((ids.as_slice(), pairs.as_slice()))).is_err(),
                "{spec}"
            );
        }
        // Порт SSH в списке открытых не нужен, но и не мешает.
        let pairs = vec![("open".to_string(), "22/tcp".to_string())];
        assert!(evaluate(&c, Some((ids.as_slice(), pairs.as_slice()))).is_ok());
    }

    #[test]
    fn the_firewall_is_blocked_by_other_firewalls_active_ufw_and_missing_pieces() {
        let code = |c: &Context| evaluate(c, None).unwrap().blocked_by;
        let mut c = fw_ctx();
        c.facts.s2.fw.as_mut().unwrap().other_firewall = true;
        assert!(code(&c).contains(&"otherFirewall".to_string()));
        let mut c = fw_ctx();
        c.facts.s2.ufw_installed = false;
        assert!(code(&c).contains(&"ufwMissing".to_string()));
        let mut c = fw_ctx();
        c.facts.s2.sshd_ports.clear();
        assert!(code(&c).contains(&"noSshPort".to_string()));
        let mut c = fw_ctx();
        c.facts.s2.fw = None;
        assert!(code(&c).contains(&"cannotCheck".to_string()));
        // ufw уже включён чужим: мера «нельзя», запуска нет.
        let mut c = fw_ctx();
        c.facts.s2.fw.as_mut().unwrap().ufw_active = true;
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "firewall.e3-ufw").state, "blocked");
        assert_eq!(state(&v, "firewall.e3-ufw").blocked_by.as_deref(), Some("firewallActive"));
        assert!(v.commands.is_empty());
    }

    #[test]
    fn the_firewall_holds_with_our_rules_and_its_removal_needs_them() {
        use crate::protect::probe::{UfwAction, UfwRule};
        let mut c = fw_ctx();
        {
            let fw = c.facts.s2.fw.as_mut().unwrap();
            fw.ufw_active = true;
            fw.rules.push(UfwRule {
                port: Some((22, Some("tcp"))),
                action: UfwAction::Allow,
                incoming: true,
                ours: true,
            });
        }
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "firewall.e3-ufw").state, "holds");
        c.remove = true;
        let r = evaluate(&c, None).unwrap();
        assert!(r.blocked_by.is_empty(), "{:?}", r.blocked_by);
        assert!(r.ports.is_none() && r.closes_outside.is_none() && r.files.is_empty());
        assert_eq!(r.dead_hand_seconds, None);
        assert!(r.warnings.iter().any(|w| w.code == "removalDisables"));
        // Наших правил нет — снимать нечего.
        let mut n = fw_ctx();
        n.remove = true;
        assert!(evaluate(&n, None).unwrap().blocked_by.contains(&"nothingToRemove".to_string()));
    }

    /// Появившееся на сервере после установки мешает поставить меру снова, но
    /// не снять стоящую.
    #[test]
    fn what_appeared_after_the_install_does_not_block_the_removal() {
        let check = |protocol: &str, install: &str, set: &dyn Fn(&mut Context)| {
            let mut c = installed(protocol);
            set(&mut c);
            c.remove = false;
            let v = evaluate(&c, None).unwrap();
            assert!(v.blocked_by.contains(&install.to_string()), "{protocol} {install}: {:?}", v.blocked_by);
            c.remove = true;
            let v = evaluate(&c, None).unwrap();
            assert!(v.blocked_by.is_empty(), "{protocol} {install}: {:?}", v.blocked_by);
            assert!(!v.commands.is_empty(), "{protocol} {install}");
        };
        use crate::protect::probe::FirewallFacts;
        check("ssh", "sshdIncludeDir", &|c| c.facts.include_dir = false);
        for id in ["updates", "firewall", "bruteforce"] {
            check(id, "notDebian", &|c| c.facts.s2.apt = false);
        }
        let fw = |c: &mut Context| c.facts.s2.fw.clone().unwrap();
        check("firewall", "forwarding", &|c| {
            c.facts.s2.fw = Some(FirewallFacts { forwards_foreign: true, ..fw(c) });
        });
        check("firewall", "otherFirewall", &|c| {
            c.facts.s2.fw = Some(FirewallFacts { other_firewall: true, ..fw(c) });
        });
        check("firewall", "ipv6Login", &|c| {
            c.facts.s2.fw = Some(FirewallFacts { ipv6_off: true, ..fw(c) });
            c.facts.s2.server_addr = Some("2001:db8::1".into());
        });
        check("firewall", "noSshPort", &|c| {
            c.facts.s2.sshd_ports.clear();
            c.facts.s2.login_port = None;
        });
        check("bruteforce", "otherBruteforce", &|c| c.facts.s2.sshguard = true);
        check("bruteforce", "noBanProgram", &|c| {
            c.facts.s2.nft = false;
            c.facts.s2.iptables = false;
        });
    }

    /// А без этого снятие не выполнить или оно навредит. Остаток прошлого прогона —
    /// у всех: взведённый таймер вернул бы старый файл поверх снятия.
    #[test]
    fn a_removal_still_needs_its_tools_and_a_clean_start() {
        let blocked = |protocol: &str, code: &str, set: &dyn Fn(&mut Context)| {
            let mut c = installed(protocol);
            c.remove = true;
            assert!(evaluate(&c, None).unwrap().blocked_by.is_empty(), "{protocol}");
            set(&mut c);
            let v = evaluate(&c, None).unwrap();
            assert!(v.blocked_by.contains(&code.to_string()), "{protocol} {code}: {:?}", v.blocked_by);
            assert!(v.commands.is_empty(), "{protocol} {code}");
        };
        for p in crate::protect::protocols() {
            blocked(p.id, "rollbackLeftover", &|c| c.facts.leftover = true);
            blocked(p.id, "notRoot", &|c| c.facts.sudo = Sudo::None);
            blocked(p.id, "lockedByOtherRun", &|c| c.facts.lock_age = Some(1));
            blocked(p.id, "nothingToRemove", &|c| {
                c.facts.our_ssh_hash = None;
                c.facts.our_sysctl_hash = None;
                c.facts.s2.our_apt_hash = None;
                c.facts.s2.our_f2b_hash = None;
                c.facts.s2.ufw_ours = false;
            });
        }
        for id in ["ssh", "updates", "bruteforce"] {
            blocked(id, "systemd", &|c| c.facts.systemd = false);
        }
        blocked("ssh", "unsupported", &|c| c.facts.unit = None);
        blocked("firewall", "ufwMissing", &|c| c.facts.s2.ufw_installed = false);
        blocked("firewall", "cannotCheck", &|c| c.facts.s2.fw = None);
        // Метки нет: службу ставил человек, выключать её целиком нельзя.
        blocked("bruteforce", "otherBruteforce", &|c| c.facts.s2.f2b_mark = false);
    }

    /// Другой файрвол снятие не трогает, и страница об этом говорит — на всех языках.
    #[test]
    fn a_removal_next_to_another_firewall_says_it_stays() {
        use crate::protect::tests::{has_key, LOCALES};
        let said = |c: &Context| {
            let v = evaluate(c, None).unwrap();
            v.warnings.iter().any(|n| n.code == "removalOtherFirewall")
        };
        let mut c = installed("firewall");
        c.remove = true;
        assert!(!said(&c));
        c.facts.s2.fw.as_mut().unwrap().other_firewall = true;
        assert!(said(&c));
        for (locale, text) in LOCALES {
            assert!(has_key(text, "protect.warning.removalOtherFirewall"), "{locale}");
        }
    }

    /// Сервер, где мера этого протокола уже стоит.
    fn installed(protocol: &str) -> Context {
        let hash = || Some("a".repeat(64));
        match protocol {
            "ssh" => {
                let mut c = ctx("ssh");
                c.facts.sshd = sshd(&[]);
                c.facts.our_ssh_hash = hash();
                c
            }
            "kernel" => {
                let mut c = ctx("kernel");
                c.facts.our_sysctl_hash = hash();
                c
            }
            "updates" => {
                let mut c = apt_ctx();
                c.facts.s2.our_apt_hash = hash();
                c
            }
            "firewall" => {
                let mut c = fw_ctx();
                c.facts.s2.ufw_ours = true;
                c
            }
            "bruteforce" => {
                let mut c = bf_ctx();
                c.facts.s2.f2b_cmd = true;
                c.facts.s2.f2b_mark = true;
                c.facts.s2.f2b_active = true;
                c.facts.s2.our_f2b_hash = hash();
                c
            }
            other => panic!("нет протокола {other}"),
        }
    }

    /// Окно обещает таймер и проверку входа ровно тогда, когда они есть в
    /// показанных командах; каждый код снятия есть во всех локалях.
    #[test]
    fn the_removal_promises_only_what_its_commands_do() {
        use crate::protect::plan::Phase;
        use crate::protect::tests::{has_key, LOCALES};
        let all = crate::protect::protocols()
            .iter()
            .map(|p| (installed(p.id), p.id == "ssh"));
        for (mut c, timer) in all {
            c.remove = true;
            let id = c.protocol_id;
            let v = evaluate(&c, None).unwrap();
            assert!(v.blocked_by.is_empty(), "{id}: {:?}", v.blocked_by);
            let step = |ph: Phase| v.commands.iter().any(|x| x.phase == ph);
            let said = |list: &[NoteView], code: &str| list.iter().any(|n| n.code == code);
            assert_eq!(step(Phase::ArmDeadHand), timer, "{id}");
            assert_eq!(v.dead_hand_seconds.is_some(), timer, "{id}");
            assert_eq!(v.server_return_seconds, timer.then_some(300), "{id}");
            assert_eq!(said(&v.rollback, "deadHand"), timer, "{id}");
            assert_eq!(said(&v.rollback, "removalNoTimer"), !timer, "{id}");
            assert_eq!(
                said(&v.checks, "newConnection"),
                step(Phase::VerifyLogin),
                "{id}"
            );
            for (locale, text) in LOCALES {
                for (kind, list) in [
                    ("check", &v.checks),
                    ("rollback", &v.rollback),
                    ("warning", &v.warnings),
                ] {
                    for n in list {
                        let key = format!("protect.{kind}.{}", n.code);
                        assert!(has_key(text, &key), "{locale}: {key}");
                    }
                }
            }
        }
    }

    #[test]
    fn port_kinds_come_from_one_list() {
        assert_eq!(port_kind(443, "tcp"), "web");
        assert_eq!(port_kind(443, "udp"), "unknown");
        assert_eq!(port_kind(5432, "tcp"), "db");
        assert_eq!(port_kind(11211, "udp"), "db");
        assert_eq!(port_kind(27018, "tcp"), "db");
        assert_eq!(port_kind(9000, "tcp"), "unknown");
        for port in [68, 546, 5353] {
            assert_eq!(port_kind(port, "udp"), "service");
            assert_eq!(port_kind(port, "tcp"), "unknown");
        }
    }

    #[test]
    fn a_foreign_limit_on_ssh_holds_warns_and_a_record_allows_the_removal() {
        use crate::protect::probe::{UfwAction, UfwRule};
        let mut c = fw_ctx();
        {
            let fw = c.facts.s2.fw.as_mut().unwrap();
            fw.ufw_active = true;
            fw.rules.push(UfwRule {
                port: Some((22, Some("tcp"))),
                action: UfwAction::Limit,
                incoming: true,
                ours: false,
            });
        }
        let v = evaluate(&c, None).unwrap();
        assert_eq!(state(&v, "firewall.e3-ufw").state, "holds");
        // Правил Darwaza нет, записи нет — снимать нечего; с записью — можно.
        c.remove = true;
        assert!(evaluate(&c, None).unwrap().blocked_by.contains(&"nothingToRemove".to_string()));
        c.facts.s2.ufw_ours = true;
        assert!(evaluate(&c, None).unwrap().blocked_by.is_empty());
        // Оговорка про limit на SSH приходит при установке.
        let mut i = fw_ctx();
        i.facts.s2.fw.as_mut().unwrap().rules.push(UfwRule {
            port: Some((22, Some("tcp"))),
            action: UfwAction::Limit,
            incoming: true,
            ours: false,
        });
        assert!(evaluate(&i, None).unwrap().warnings.iter().any(|w| w.code == "sshPortLimited"));
    }

    #[test]
    fn an_active_ufw_that_allows_incoming_is_blocked_with_its_own_code() {
        let mut c = fw_ctx();
        {
            let fw = c.facts.s2.fw.as_mut().unwrap();
            fw.ufw_active = true;
            fw.input_drop = Some(false);
            fw.rules.push(crate::protect::probe::UfwRule {
                port: Some((22, Some("tcp"))),
                action: crate::protect::probe::UfwAction::Allow,
                incoming: true,
                ours: false,
            });
        }
        let v = evaluate(&c, None).unwrap();
        let m = state(&v, "firewall.e3-ufw");
        assert_eq!(m.state, "blocked");
        assert_eq!(m.blocked_by.as_deref(), Some("incomingAllowed"));
        // С закрытыми по умолчанию входящими — «держится».
        c.facts.s2.fw.as_mut().unwrap().input_drop = Some(true);
        assert_eq!(state(&evaluate(&c, None).unwrap(), "firewall.e3-ufw").state, "holds");
    }

    fn bf_ctx() -> Context {
        let mut c = ctx("bruteforce");
        c.facts.s2.apt = true;
        c.facts.s2.nft = true;
        c.facts.s2.client_addr = Some("203.0.113.7".into());
        c
    }

    #[test]
    fn a_foreign_fail2ban_or_sshguard_blocks_and_our_marked_one_does_not() {
        let v = evaluate(&bf_ctx(), None).unwrap();
        assert!(v.blocked_by.is_empty(), "{:?}", v.blocked_by);
        assert_eq!(state(&v, "bruteforce.f2b").state, "proposed");
        // Стоит без метки — чужой, даже если выключен (есть только юнит).
        let sets: [fn(&mut Context); 3] = [
            |c| c.facts.s2.f2b_cmd = true,
            |c| c.facts.s2.f2b_unit = true,
            |c| c.facts.s2.sshguard = true,
        ];
        for set in sets {
            let mut c = bf_ctx();
            set(&mut c);
            assert!(evaluate(&c, None).unwrap().blocked_by.contains(&"otherBruteforce".to_string()));
        }
        // С меткой: после отката пакет остаётся, и мера доступна снова.
        let mut c = bf_ctx();
        c.facts.s2.f2b_cmd = true;
        c.facts.s2.f2b_unit = true;
        c.facts.s2.f2b_mark = true;
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.is_empty(), "{:?}", v.blocked_by);
        assert_eq!(state(&v, "bruteforce.f2b").state, "proposed");
        // sshguard чужой всегда, с меткой тоже.
        c.facts.s2.sshguard = true;
        assert!(evaluate(&c, None).unwrap().blocked_by.contains(&"otherBruteforce".to_string()));
        // Наш файл, метка и работающая служба — «применено».
        let mut c = bf_ctx();
        c.facts.s2.f2b_cmd = true;
        c.facts.s2.f2b_mark = true;
        c.facts.s2.f2b_active = true;
        c.facts.s2.our_f2b_hash = Some("a".repeat(64));
        assert_eq!(state(&evaluate(&c, None).unwrap(), "bruteforce.f2b").state, "holds");
    }

    #[test]
    fn the_bruteforce_warnings_name_the_ban_the_address_and_the_nat() {
        let v = evaluate(&bf_ctx(), None).unwrap();
        let codes: Vec<&str> = v.warnings.iter().map(|w| w.code.as_str()).collect();
        for want in ["bruteforceBans", "bruteforceIgnore", "bruteforceNat", "bruteforcePackages"] {
            assert!(codes.contains(&want), "{want}: {codes:?}");
        }
        assert!(!codes.contains(&"nftablesInstall"));
        let mut c = bf_ctx();
        c.facts.s2.client_addr = None;
        let v = evaluate(&c, None).unwrap();
        let codes: Vec<&str> = v.warnings.iter().map(|w| w.code.as_str()).collect();
        assert!(codes.contains(&"bruteforceNoAddr"), "{codes:?}");
        assert!(v.no_client_address, "нужно отдельное согласие");
        assert!(!evaluate(&bf_ctx(), None).unwrap().no_client_address);
        // Первый взвод длиннее обычного: человеку без связи назван верхний срок.
        assert_eq!(v.server_return_seconds, Some(600));
        assert_eq!((v.dead_hand_seconds, v.unparsed_rules), (Some(300), None));
        assert!(!codes.contains(&"nftablesInstall"));
    }

    #[test]
    fn without_nft_and_iptables_the_measure_is_blocked_with_its_own_reason() {
        let mut c = bf_ctx();
        c.facts.s2.nft = false;
        c.facts.s2.iptables = false;
        let v = evaluate(&c, None).unwrap();
        assert!(v.blocked_by.contains(&"noBanProgram".to_string()), "{:?}", v.blocked_by);
        // С одной из программ — доступна.
        c.facts.s2.iptables = true;
        assert!(evaluate(&c, None).unwrap().blocked_by.is_empty());
    }
}
