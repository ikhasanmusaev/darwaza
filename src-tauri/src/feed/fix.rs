//! «Исправить»: команды, разбор ответов apt и план обновления. Чистые функции.
//!
//! Правила:
//! - вывод сервера недоверенный, разбор закрытый: строка, которой мы не знаем, —
//!   отказ, а не «пропустим»; в команду попадают только имена и версии,
//!   прошедшие образцы;
//! - удаление, понижение, удержание, пакеты ядра и чужие репозитории — отказ;
//!   ключей, разрешающих это apt, в командах нет и быть не должно;
//! - установка идёт отдельной единицей systemd без привязки к каналу сессии:
//!   обрыв связи не должен оборвать dpkg посередине.

use super::dpkg::compare;
use super::format::{valid_package, valid_version, Release};
use super::matching::{is_kernel_source, Match};
use crate::protect::probe::Sudo;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Почему запускать нельзя. Коды — `FeedFixBlockedBy` в `src/api/feed.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Blocked {
    NoResult,
    NothingToFix,
    Kernel,
    KernelInPlan,
    ForeignOrigin,
    ListsOld,
    NotOffered,
    Removes,
    Downgrades,
    Held,
    DpkgBroken,
    AptLocked,
    NoSystemd,
    NoSudo,
    AlreadyRunning,
    Changed,
    Unreadable,
}

/// Больше пакетов за один раз не обновляем: это уже не «исправить один пакет».
const MAX_PACKAGES: usize = 60;

// ───────────────────────────── чтение сервера ─────────────────────────────

/// Права, systemd, замок apt, просьба о перезагрузке, архитектура. Постоянная,
/// без одинарных кавычек (идёт внутрь `probes::wrap`).
pub const STATE_COMMAND: &str = concat!(
    "if [ \"$(id -u)\" = 0 ]; then echo sudo=root; ",
    "elif command -v sudo >/dev/null 2>&1; then ",
    "if timeout 5 sudo -k -n true >/dev/null 2>&1; then echo sudo=free; else echo sudo=ask; fi; ",
    "else echo sudo=none; fi; ",
    "if [ -d /run/systemd/system ]; then ",
    "if command -v systemd-run >/dev/null 2>&1; then echo systemd=yes; fi; fi; ",
    // Замок dpkg — POSIX, его видно в /proc/locks по номеру inode.
    "i=$(stat -c %i /var/lib/dpkg/lock-frontend 2>/dev/null); ",
    "if [ -n \"$i\" ]; then if grep -q \":$i \" /proc/locks; then echo lock=held; fi; fi; ",
    "if [ -e /var/run/reboot-required ]; then echo reboot=yes; else echo reboot=no; fi; ",
    "echo \"arch=$(dpkg --print-architecture 2>/dev/null)\"; echo end"
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub sudo: Sudo,
    pub systemd: bool,
    pub apt_locked: bool,
    pub reboot_required: bool,
    pub arch: String,
}

pub fn parse_state(text: &str) -> Option<State> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    if lines.last() != Some(&"end") {
        return None;
    }
    let get = |key: &str| {
        lines
            .iter()
            .find_map(|l| l.split_once('=').filter(|(k, _)| *k == key))
            .map(|(_, v)| v)
    };
    let arch = get("arch").filter(|a| valid_arch(a))?;
    Some(State {
        sudo: match get("sudo")? {
            "root" => Sudo::Root,
            "free" => Sudo::NoPassword,
            "ask" => Sudo::NeedsPassword,
            "none" => Sudo::None,
            _ => return None,
        },
        systemd: get("systemd") == Some("yes"),
        apt_locked: get("lock") == Some("held"),
        reboot_required: get("reboot")? == "yes",
        arch: arch.to_string(),
    })
}

/// Наша единица systemd. Имя постоянное: вторую рядом не запустить.
pub const UNIT_COMMAND: &str = concat!(
    "systemctl show darwaza-fix.service -p LoadState -p ActiveState -p SubState ",
    "-p Result -p Description"
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitState {
    Absent,
    Running,
    Succeeded,
    Failed,
}

/// Состояние единицы и номер прогона из её описания.
pub fn parse_unit(text: &str) -> Option<(UnitState, Option<String>)> {
    let map: HashMap<&str, &str> = text.lines().filter_map(|l| l.trim().split_once('=')).collect();
    let id = map
        .get("Description")
        .and_then(|d| d.strip_prefix("darwaza-fix:"))
        .filter(|id| valid_id(id))
        .map(str::to_string);
    if *map.get("LoadState")? == "not-found" {
        return Some((UnitState::Absent, None));
    }
    let state = match (*map.get("ActiveState")?, *map.get("SubState")?) {
        ("inactive", _) => UnitState::Absent,
        ("failed", _) => UnitState::Failed,
        ("active", "exited") if map.get("Result") == Some(&"success") => UnitState::Succeeded,
        ("active", "exited") => UnitState::Failed,
        _ => UnitState::Running,
    };
    Some((state, id))
}

/// Все пакеты: статус, исходник и его версия, имя с архитектурой, своя версия.
pub const PACKAGES_COMMAND: &str = r#"dpkg-query -W -f="\${db:Status-Abbrev}|\${source:Package}|\${source:Version}|\${binary:Package}|\${Version}\\n""#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// Имя, каким его печатает apt: своя архитектура не пишется.
    pub name: String,
    pub version: String,
    pub source: String,
    pub source_version: String,
    pub held: bool,
}

/// Установленные пакеты. Недоустановленный хоть один — `DpkgBroken`: поверх
/// сломанного dpkg ничего не ставим.
pub fn parse_packages(text: &str, arch: &str) -> Result<Vec<Installed>, Blocked> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let fields: Vec<&str> = line.split('|').collect();
        let [status, source, source_version, name, version] = fields[..] else {
            return Err(Blocked::Unreadable);
        };
        let status = status.as_bytes();
        if status.len() != 3 {
            return Err(Blocked::Unreadable);
        }
        match status[1] {
            b'n' | b'c' => continue,
            b'i' if status[2] == b' ' => {}
            _ => return Err(Blocked::DpkgBroken),
        }
        // Чужой пакет с именем не по правилам Debian в план не попадёт: пропускаем.
        let Some(name) = apt_name(name, arch) else {
            continue;
        };
        if !valid_package(source) || !valid_version(source_version) || !valid_version(version) {
            continue;
        }
        out.push(Installed {
            name,
            version: version.to_string(),
            source: source.to_string(),
            source_version: source_version.to_string(),
            held: status[0] == b'h',
        });
    }
    if out.is_empty() {
        return Err(Blocked::Unreadable);
    }
    Ok(out)
}

fn valid_arch(a: &str) -> bool {
    (2..=20).contains(&a.len())
        && a.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn valid_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}

/// `libssl3:amd64` на amd64 → `libssl3`; чужая архитектура остаётся в имени.
fn apt_name(text: &str, arch: &str) -> Option<String> {
    match text.split_once(':') {
        None => valid_package(text).then(|| text.to_string()),
        Some((name, a)) if valid_package(name) && valid_arch(a) => Some(if a == arch {
            name.to_string()
        } else {
            text.to_string()
        }),
        Some(_) => None,
    }
}

fn valid_name(text: &str) -> bool {
    match text.split_once(':') {
        None => valid_package(text),
        Some((name, a)) => valid_package(name) && valid_arch(a),
    }
}

/// `имя=версия`, ровно по образцам.
fn valid_spec(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, version)| {
        valid_name(name)
            && valid_version(version)
            && version.starts_with(|c: char| c.is_ascii_alphanumeric())
    })
}

// ───────────────────────────── симуляция ─────────────────────────────

/// Что сделал бы apt. `-qq` оставляет только строки действий; ошибки нужны в том
/// же выводе, чтобы назвать причину. Примечание «это лишь симуляция» apt печатает
/// всем, кроме root, — оно выключено. `targets` — имена или `имя=версия`.
pub fn simulate_command(targets: &[String]) -> Option<String> {
    let ok = !targets.is_empty()
        && targets.len() <= MAX_PACKAGES
        && targets.iter().all(|t| valid_name(t) || valid_spec(t));
    ok.then(|| {
        format!(
            "apt-get -qq -s -o Debug::NoLocking=true -o APT::Get::Show-User-Simulation-Note=false \
             install --only-upgrade --no-remove {} 2>&1; \
             echo \"RC=$?\"",
            targets.join(" ")
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub package: String,
    /// `None` — пакета не было.
    pub from: Option<String>,
    pub to: String,
    pub added: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Simulated {
    pub change: Change,
    /// Откуда берётся: `Ubuntu:24.04/noble-security`. Пусто — ниоткуда (файл).
    pub origins: Vec<String>,
}

/// Строка действия без первого слова:
/// `имя [старая] (новая Источник, Источник [арх]) [ещё не настроенные]`.
fn parse_action(rest: &str) -> Option<Simulated> {
    let (name, rest) = rest.split_once(' ')?;
    let (from, rest) = match rest.strip_prefix('[') {
        Some(r) => {
            let (v, r) = r.split_once("] ")?;
            (Some(v), r)
        }
        None => (None, rest),
    };
    let (inner, tail) = rest.strip_prefix('(')?.split_once("])")?;
    let tail = tail.trim();
    if !(tail.is_empty() || (tail.starts_with('[') && tail.ends_with(']'))) {
        return None;
    }
    let (body, arch) = inner.rsplit_once(" [")?;
    let (to, origins) = body.split_once(' ').unwrap_or((body, ""));
    let versions_ok = valid_version(to) && from.map_or(true, valid_version);
    if !valid_name(name) || !valid_arch(arch) || !versions_ok {
        return None;
    }
    Some(Simulated {
        change: Change {
            package: name.to_string(),
            from: from.map(str::to_string),
            to: to.to_string(),
            added: from.is_none(),
        },
        origins: origins
            .split(", ")
            .filter(|o| !o.is_empty())
            .map(str::to_string)
            .collect(),
    })
}

/// Причина по тексту ошибки apt (`LC_ALL=C`).
fn apt_error(line: &str) -> Blocked {
    const KNOWN: [(&str, Blocked); 5] = [
        ("Packages need to be removed", Blocked::Removes),
        ("Packages were downgraded", Blocked::Downgrades),
        ("Held packages were changed", Blocked::Held),
        ("dpkg was interrupted", Blocked::DpkgBroken),
        ("Could not get lock", Blocked::AptLocked),
    ];
    KNOWN
        .iter()
        .find(|(text, _)| line.contains(text))
        .map_or(Blocked::Unreadable, |(_, why)| *why)
}

/// Разобрать симуляцию. Пустой список — apt менять нечего.
pub fn parse_simulation(text: &str) -> Result<Vec<Simulated>, Blocked> {
    let mut out: Vec<Simulated> = Vec::new();
    let mut error: Option<Blocked> = None;
    let mut code: Option<&str> = None;
    for line in text.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
        if code.is_some() {
            return Err(Blocked::Unreadable);
        }
        if let Some(rc) = line.strip_prefix("RC=") {
            code = Some(rc);
        } else if line.starts_with("W: ") || line.starts_with("N: ") {
            // Замечания apt об источниках на список действий не влияют. Кроме
            // одного: не прочитал настройки — root посчитал бы иначе, чем мы.
            if line.contains("Permission denied") {
                return Err(Blocked::Unreadable);
            }
        } else if let Some(e) = line.strip_prefix("E: ") {
            let why = apt_error(e);
            if error.is_none() || error == Some(Blocked::Unreadable) {
                error = Some(why);
            }
        } else if line.starts_with("Remv ") || line.starts_with("Purg ") {
            return Err(Blocked::Removes);
        } else if let Some(rest) = line.strip_prefix("Inst ") {
            let item = parse_action(rest).ok_or(Blocked::Unreadable)?;
            if out.iter().any(|s| s.change.package == item.change.package) {
                return Err(Blocked::Unreadable);
            }
            out.push(item);
        } else if let Some(rest) = line.strip_prefix("Conf ") {
            let item = parse_action(rest).ok_or(Blocked::Unreadable)?;
            // Настраивается только то, что ставится этим же планом.
            let ours = out
                .iter()
                .any(|s| s.change.package == item.change.package && s.change.to == item.change.to);
            if !ours {
                return Err(Blocked::Unreadable);
            }
        } else {
            return Err(Blocked::Unreadable);
        }
    }
    if let Some(why) = error {
        return Err(why);
    }
    if code != Some("0") || out.len() > MAX_PACKAGES {
        return Err(Blocked::Unreadable);
    }
    Ok(out)
}

/// Репозитории самой системы, по подписи выпуска, а не по адресу: зеркала у всех
/// разные. ESM — тоже Ubuntu.
fn system_vendor(vendor: &str, release: Release) -> bool {
    match release {
        Release::Ubuntu2204 | Release::Ubuntu2404 => {
            matches!(vendor, "Ubuntu" | "UbuntuESM" | "UbuntuESMApps")
        }
        Release::Debian12 | Release::Debian13 => matches!(vendor, "Debian" | "Debian-Security"),
    }
}

/// Архив backports: в Ubuntu он подписан так же, как основной, и виден только по
/// имени архива (`noble-backports`).
fn backports_archive(archive: &str) -> bool {
    archive.ends_with("-backports")
}

fn from_system(s: &Simulated, release: Release) -> bool {
    s.origins
        .iter()
        .filter_map(|o| o.split_once(':'))
        .any(|(vendor, rest)| system_vendor(vendor, release) && !backports_archive(rest))
}

// ───────────────────────────── откуда пакет ─────────────────────────────

/// Все источники и их подписи.
pub const SOURCES_COMMAND: &str = "apt-cache policy";

pub fn policy_command(names: &[String]) -> Option<String> {
    let ok = !names.is_empty() && names.len() <= MAX_PACKAGES && names.iter().all(|n| valid_name(n));
    ok.then(|| format!("apt-cache policy {}", names.join(" ")))
}

/// Строка источника: `500 http://… noble/main amd64 Packages` → всё после числа.
fn source_line(line: &str) -> Option<&str> {
    let (priority, rest) = line.trim().split_once(' ')?;
    let number = priority.strip_prefix('-').unwrap_or(priority);
    let digits = !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit());
    (digits && rest.contains('/')).then(|| rest.trim())
}

/// Может ли установленная версия быть из чужого репозитория. Она сама есть в
/// репозитории системы — нет. О ней известно лишь «стоит в системе» (прежние
/// версии из источников пропадают) — тогда чужим считаем пакет, который чужой
/// репозиторий вообще предлагает.
///
/// Backports — не чужой, но и не свой: нумерация у него другая. Он подключён у
/// многих по умолчанию, поэтому само его наличие ничего не значит, а версию из
/// него видно по `~bpo`.
pub fn installed_from_others(sources: &str, packages: &str, release: Release) -> bool {
    // Строка источника → кто подписал и архив.
    let mut signed: HashMap<&str, (&str, &str)> = HashMap::new();
    let mut last: Option<&str> = None;
    for line in sources.lines() {
        if let Some(key) = source_line(line) {
            last = Some(key);
        } else if let (Some(key), Some(fields)) = (last, line.trim().strip_prefix("release ")) {
            let field = |name: &str| fields.split(',').find_map(|f| f.strip_prefix(name));
            if let Some(o) = field("o=") {
                signed.insert(key, (o, field("a=").unwrap_or("")));
            }
        }
    }
    // Один пакет: есть ли установленная версия в системе, предлагают ли его чужие.
    let (mut current, mut own, mut foreign) = (false, false, false);
    for line in packages.lines() {
        if !line.starts_with(' ') {
            if foreign && !own {
                return true;
            }
            (current, own, foreign) = (false, false, false);
        } else if let Some(key) = source_line(line) {
            if key == "/var/lib/dpkg/status" {
                continue;
            }
            let (vendor, archive) = signed.get(key).copied().unwrap_or(("", ""));
            let system = system_vendor(vendor, release);
            let backports =
                vendor == "Debian Backports" || (system && backports_archive(archive));
            if system && !backports {
                own |= current;
            } else if !backports || current {
                foreign = true;
            }
        } else {
            // Строка версии: у установленной впереди `***`.
            let installed = line.trim_start().strip_prefix("*** ");
            current = installed.is_some();
            if installed.is_some_and(|v| v.contains("~bpo")) {
                return true;
            }
        }
    }
    foreign && !own
}

// ───────────────────────────── исходники новых версий ─────────────────────────────

pub fn show_command(changes: &[Simulated]) -> Option<String> {
    let specs: Vec<String> = changes.iter().map(|s| spec(&s.change)).collect();
    let ok = !specs.is_empty() && specs.iter().all(|s| valid_spec(s));
    ok.then(|| {
        format!(
            "apt-cache show {} | grep -E \"^(Package|Architecture|Version|Source): \"",
            specs.join(" ")
        )
    })
}

fn spec(c: &Change) -> String {
    format!("{}={}", c.package, c.to)
}

/// Исходник и его версия для каждой пары «имя, версия».
pub fn parse_show(text: &str, arch: &str) -> HashMap<(String, String), (String, String)> {
    let mut out = HashMap::new();
    let mut add = |stanza: &HashMap<&str, &str>| -> Option<()> {
        let (name, version) = (*stanza.get("Package")?, *stanza.get("Version")?);
        let name = match *stanza.get("Architecture")? {
            "all" => name.to_string(),
            a => apt_name(&format!("{name}:{a}"), arch)?,
        };
        // Нет поля — исходник зовётся так же; версия в скобках — если своя.
        let source = stanza.get("Source").copied().unwrap_or(stanza["Package"]);
        let (source, source_version) = match source.split_once(" (") {
            Some((s, v)) => (s, v.strip_suffix(')')?),
            None => (source, version),
        };
        if valid_package(source) && valid_version(source_version) {
            out.insert(
                (name, version.to_string()),
                (source.to_string(), source_version.to_string()),
            );
        }
        Some(())
    };
    let mut stanza: HashMap<&str, &str> = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        if key == "Package" {
            let _ = add(&stanza);
            stanza.clear();
        }
        stanza.insert(key, value.trim());
    }
    let _ = add(&stanza);
    out
}

// ───────────────────────────── план ─────────────────────────────

/// Установленные пакеты исходника — их и просим обновить.
pub fn targets(source: &str, installed: &[Installed]) -> Result<Vec<String>, Blocked> {
    let ours: Vec<&Installed> = installed.iter().filter(|p| p.source == source).collect();
    if ours.is_empty() {
        return Err(Blocked::NothingToFix);
    }
    if ours.iter().any(|p| p.held) {
        return Err(Blocked::Held);
    }
    Ok(ours.iter().map(|p| p.name.clone()).collect())
}

/// Обновляемые пакеты с версиями — для второй симуляции и самой команды. Новых
/// здесь нет: с `--only-upgrade` apt пропустил бы их, их приносят зависимости.
pub fn specs(changes: &[Simulated]) -> Vec<String> {
    changes
        .iter()
        .filter(|s| !s.change.added)
        .map(|s| spec(&s.change))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub changes: Vec<Change>,
    pub closes: Vec<String>,
    pub remains: Vec<String>,
}

/// Собрать план или назвать причину отказа. `matches` — свежая сверка сервера.
pub fn plan(
    source: &str,
    release: Release,
    matches: &[Match],
    installed: &[Installed],
    simulated: &[Simulated],
    sources: &HashMap<(String, String), (String, String)>,
) -> Result<Plan, Blocked> {
    let ours: Vec<&Match> = matches.iter().filter(|m| m.source == source).collect();
    if !ours.iter().any(|m| m.fixable()) {
        return Err(Blocked::NothingToFix);
    }
    if simulated.is_empty() {
        return Err(Blocked::ListsOld);
    }
    let by_name: HashMap<&str, &Installed> =
        installed.iter().map(|p| (p.name.as_str(), p)).collect();
    // Версия исходника после обновления, по пакетам.
    let mut after: BTreeMap<&str, &str> = installed
        .iter()
        .filter(|p| p.source == source)
        .map(|p| (p.name.as_str(), p.source_version.as_str()))
        .collect();
    for s in simulated {
        let c = &s.change;
        let (new_source, new_version) = sources
            .get(&(c.package.clone(), c.to.clone()))
            .ok_or(Blocked::Unreadable)?;
        if is_kernel_source(new_source) {
            return Err(Blocked::KernelInPlan);
        }
        if !from_system(s, release) {
            return Err(Blocked::ForeignOrigin);
        }
        let now = by_name.get(c.package.as_str());
        // apt и dpkg должны говорить об одном и том же.
        if now.map(|p| p.version.as_str()) != c.from.as_deref() {
            return Err(Blocked::Unreadable);
        }
        if now.is_some_and(|p| p.held) {
            return Err(Blocked::Held);
        }
        if let Some(from) = &c.from {
            match compare(&c.to, from) {
                Some(Ordering::Greater) => {}
                Some(_) => return Err(Blocked::Downgrades),
                None => return Err(Blocked::Unreadable),
            }
        }
        if new_source == source {
            after.insert(&c.package, new_version);
        }
    }
    let (mut closes, mut remains) = (BTreeSet::new(), BTreeSet::new());
    for m in ours {
        let closed = m.fixable()
            && m.fixed.as_deref().is_some_and(|fixed| {
                after.values().all(|v| {
                    matches!(compare(v, fixed), Some(Ordering::Equal | Ordering::Greater))
                })
            });
        if closed {
            closes.insert(m.cve.clone());
        } else {
            remains.insert(m.cve.clone());
        }
    }
    if closes.is_empty() {
        return Err(Blocked::ListsOld);
    }
    Ok(Plan {
        changes: simulated.iter().map(|s| s.change.clone()).collect(),
        closes: closes.into_iter().collect(),
        remains: remains.into_iter().collect(),
    })
}

/// Стоят ли на сервере версии из плана (не ниже).
pub fn applied(changes: &[Change], installed: &[Installed]) -> bool {
    !changes.is_empty()
        && changes.iter().all(|c| {
            installed.iter().any(|p| {
                p.name == c.package
                    && matches!(
                        compare(&p.version, &c.to),
                        Some(Ordering::Equal | Ordering::Greater)
                    )
            })
        })
}

/// Ничего из плана не тронуто: на сервере ровно то, что было до него.
pub fn untouched(changes: &[Change], installed: &[Installed]) -> bool {
    changes.iter().all(|c| {
        let now = installed.iter().find(|p| p.name == c.package);
        now.map(|p| p.version.as_str()) == c.from.as_deref()
    })
}

// ───────────────────────────── службы ─────────────────────────────

pub const RUNNING_SERVICES_COMMAND: &str =
    "systemctl list-units --type=service --state=running --no-legend --plain";

/// Файлы служб обновляемых пакетов.
pub fn service_files_command(changes: &[Change]) -> Option<String> {
    let names: Vec<&str> = changes
        .iter()
        .filter(|c| !c.added)
        .map(|c| c.package.as_str())
        .collect();
    let ok = !names.is_empty() && names.iter().all(|n| valid_name(n));
    // Нет таких файлов — grep кончается кодом 1, это не ошибка.
    ok.then(|| {
        format!(
            "dpkg-query -L {} | grep -E \"/systemd/system/[^/]+[.]service$\" || true",
            names.join(" ")
        )
    })
}

/// Работающие службы из этих пакетов.
pub fn services(files: &str, running: &str) -> Vec<String> {
    let owned: BTreeSet<&str> = files.lines().filter_map(|l| l.trim().rsplit('/').next()).collect();
    let mut out: Vec<String> = running
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|unit| {
            // `ssh@1.service` принадлежит файлу `ssh@.service`.
            let template = unit
                .split_once('@')
                .map(|(name, _)| format!("{name}@.service"));
            owned.contains(unit) || template.is_some_and(|t| owned.contains(t.as_str()))
        })
        .filter(|u| {
            u.len() <= 80
                && u.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'@' | b':'))
        })
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out.truncate(20);
    out
}

// ───────────────────────────── команда ─────────────────────────────

const RUN_HEAD: &str =
    "systemd-run --quiet --no-ask-password --unit=darwaza-fix --description=darwaza-fix:";
/// Итог остаётся на сервере, пока его не прочитают (`RemainAfterExit`); вывод
/// идёт в журнал сервера, а не в канал: ни `--pipe`, ни `--pty` здесь нет.
const RUN_PROPERTIES: &str = " --property=RemainAfterExit=yes --property=KillMode=process \
--setenv=PATH=/usr/sbin:/usr/bin:/sbin:/bin --setenv=DEBIAN_FRONTEND=noninteractive \
--setenv=NEEDRESTART_MODE=l --setenv=APT_LISTCHANGES_FRONTEND=none \
--setenv=UCF_FORCE_CONFFOLD=1";
const RUN_INSTALL: &str = " /usr/bin/apt-get install -y --only-upgrade --no-remove \
-o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold -o DPkg::Lock::Timeout=60";
const RUN_LISTS: &str = " /usr/bin/apt-get update -o APT::Update::Error-Mode=any";

pub fn install_command(id: &str, specs: &[String]) -> String {
    format!("{RUN_HEAD}{id}{RUN_PROPERTIES}{RUN_INSTALL} {}", specs.join(" "))
}

pub fn lists_command(id: &str) -> String {
    format!("{RUN_HEAD}{id}{RUN_PROPERTIES}{RUN_LISTS}")
}

/// Сторож: выполняем только эти две формы, слово в слово, с пакетами по образцу.
pub fn allowed(command: &str) -> bool {
    let Some(rest) = command.strip_prefix(RUN_HEAD) else {
        return false;
    };
    // Номер — ASCII, 36 знаков; иначе это не наша команда.
    let (Some(id), Some(rest)) = (rest.get(..36), rest.get(36..)) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(RUN_PROPERTIES).filter(|_| valid_id(id)) else {
        return false;
    };
    if rest == RUN_LISTS {
        return true;
    }
    rest.strip_prefix(RUN_INSTALL)
        .and_then(|r| r.strip_prefix(' '))
        .is_some_and(|r| {
            let specs: Vec<&str> = r.split(' ').collect();
            specs.len() <= MAX_PACKAGES && specs.iter().all(|s| valid_spec(s))
        })
}

/// Прежняя установка ещё идёт.
pub const START_BUSY_EXIT: u32 = 4;

/// Скрипт запуска от root: убрать отработавшую единицу и запустить команду.
pub fn start_script(command: &str) -> Option<String> {
    allowed(command).then(|| {
        format!(
            "if systemctl is-active --quiet darwaza-fix.service; then\n\
             if [ \"$(systemctl show darwaza-fix.service -p SubState)\" != SubState=exited ]; then exit {START_BUSY_EXIT}; fi\n\
             systemctl stop darwaza-fix.service\n\
             fi\n\
             systemctl reset-failed darwaza-fix.service 2>/dev/null || true\n\
             {command}\n"
        )
    })
}

/// Итог прочитан: отработавшую единицу убрать. Идущую не трогает.
pub const CLEAN_SCRIPT: &str = "\
if [ \"$(systemctl show darwaza-fix.service -p SubState)\" = SubState=exited ]; then systemctl stop darwaza-fix.service; fi\n\
systemctl reset-failed darwaza-fix.service 2>/dev/null || true\n";

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0f3c1a52-7a0e-4a53-9d0b-1f6f2f6f0a11";

    fn row(name: &str, version: &str, source: &str) -> Installed {
        Installed {
            name: name.into(),
            version: version.into(),
            source: source.into(),
            source_version: version.into(),
            held: false,
        }
    }

    fn found(cve: &str, fixed: Option<&str>, pro: bool) -> Match {
        Match {
            cve: cve.into(),
            kev: false,
            severity: None,
            severity_from: None,
            source: "openssl".into(),
            installed: "3.0.2-0ubuntu1.15".into(),
            fixed: fixed.map(str::to_string),
            pro,
            kernel: false,
        }
    }

    const SIM: &str = "\
Inst openssl [3.0.2-0ubuntu1.15] (3.0.2-0ubuntu1.18 Ubuntu:22.04/jammy-updates, Ubuntu:22.04/jammy-security [amd64]) []\n\
Inst libssl3 [3.0.2-0ubuntu1.15] (3.0.2-0ubuntu1.18 Ubuntu:22.04/jammy-security [amd64])\n\
Conf libssl3 (3.0.2-0ubuntu1.18 Ubuntu:22.04/jammy-security [amd64])\n\
Conf openssl (3.0.2-0ubuntu1.18 Ubuntu:22.04/jammy-updates, Ubuntu:22.04/jammy-security [amd64])\n\
RC=0\n";

    fn installed() -> Vec<Installed> {
        vec![
            row("openssl", "3.0.2-0ubuntu1.15", "openssl"),
            row("libssl3", "3.0.2-0ubuntu1.15", "openssl"),
            row("bash", "5.1-6ubuntu1", "bash"),
        ]
    }

    /// Исходники новых версий: по умолчанию — `openssl` той же версии.
    fn shown(sim: &[Simulated], source: &str) -> HashMap<(String, String), (String, String)> {
        sim.iter()
            .map(|s| {
                let c = &s.change;
                ((c.package.clone(), c.to.clone()), (source.to_string(), c.to.clone()))
            })
            .collect()
    }

    fn planned(sim: &str, matches: &[Match], installed: &[Installed]) -> Result<Plan, Blocked> {
        let sim = parse_simulation(sim)?;
        let sources = shown(&sim, "openssl");
        plan("openssl", Release::Ubuntu2204, matches, installed, &sim, &sources)
    }

    #[test]
    fn a_plain_upgrade_becomes_a_plan() {
        let matches = [
            found("CVE-2", Some("3.0.2-0ubuntu1.18"), false),
            found("CVE-1", Some("3.0.2-0ubuntu1.17"), false),
            found("CVE-3", None, false),
            found("CVE-4", Some("3.0.2-0ubuntu1.16"), true),
        ];
        let p = planned(SIM, &matches, &installed()).unwrap();
        assert_eq!(p.closes, ["CVE-1", "CVE-2"]);
        assert_eq!(p.remains, ["CVE-3", "CVE-4"]);
        assert_eq!(p.changes.len(), 2);
        assert_eq!(p.changes[1].from.as_deref(), Some("3.0.2-0ubuntu1.15"));
        assert!(!p.changes[1].added);
    }

    #[test]
    fn a_candidate_below_the_fix_means_old_lists() {
        let later = [found("CVE-1", Some("3.0.2-0ubuntu1.19"), false)];
        assert_eq!(planned(SIM, &later, &installed()), Err(Blocked::ListsOld));
        assert_eq!(planned("RC=0\n", &later, &installed()), Err(Blocked::ListsOld));
        // Обновляется не всё: старая библиотека осталась — уязвимость не закрыта.
        let one = "Inst openssl [3.0.2-0ubuntu1.15] (3.0.2-0ubuntu1.18 Ubuntu:22.04/jammy-updates [amd64])\nRC=0\n";
        let fixed = [found("CVE-1", Some("3.0.2-0ubuntu1.18"), false)];
        assert_eq!(planned(one, &fixed, &installed()), Err(Blocked::ListsOld));
    }

    #[test]
    fn nothing_to_fix_without_a_plain_fix() {
        let none = [found("CVE-1", None, false), found("CVE-2", Some("9"), true)];
        assert_eq!(planned(SIM, &none, &installed()), Err(Blocked::NothingToFix));
        assert_eq!(targets("zlib", &installed()), Err(Blocked::NothingToFix));
    }

    #[test]
    fn anything_unknown_in_the_simulation_is_a_refusal() {
        for (text, why) in [
            ("Remv vim [1]\nRC=0\n", Blocked::Removes),
            ("E: Packages need to be removed but remove is disabled.\nRC=100\n", Blocked::Removes),
            ("E: Held packages were changed and -y was used without --allow-change-held-packages.\nRC=100\n", Blocked::Held),
            ("E: Packages were downgraded and -y was used without --allow-downgrades.\nRC=100\n", Blocked::Downgrades),
            ("E: dpkg was interrupted, you must manually run 'dpkg --configure -a'\nRC=100\n", Blocked::DpkgBroken),
            ("E: Something new\nRC=100\n", Blocked::Unreadable),
            ("The following packages will be upgraded:\nRC=0\n", Blocked::Unreadable),
            ("Inst openssl\nRC=0\n", Blocked::Unreadable),
            ("Inst openssl [1] (2;reboot Ubuntu:22.04/x [amd64])\nRC=0\n", Blocked::Unreadable),
            ("Conf vim (1 Ubuntu:22.04/x [amd64])\nRC=0\n", Blocked::Unreadable),
            ("RC=100\n", Blocked::Unreadable),
            (
                "W: Unable to read /etc/apt/preferences.d/x - open (13: Permission denied)\nRC=0\n",
                Blocked::Unreadable,
            ),
            ("", Blocked::Unreadable),
            ("RC=0\nInst x [1] (2 Ubuntu:22.04/x [amd64])\n", Blocked::Unreadable),
        ] {
            assert_eq!(parse_simulation(text), Err(why), "{text}");
        }
        assert_eq!(parse_simulation("W: Target Packages is configured twice\nRC=0\n"), Ok(vec![]));
    }

    #[test]
    fn foreign_kernel_held_and_downgraded_changes_are_refused() {
        let fixed = [found("CVE-1", Some("3.0.2-0ubuntu1.18"), false)];
        let foreign = SIM.replace("Ubuntu:22.04/jammy-security", "LP-PPA-x:22.04/jammy")
            .replace("Ubuntu:22.04/jammy-updates, ", "");
        assert_eq!(planned(&foreign, &fixed, &installed()), Err(Blocked::ForeignOrigin));

        let sim = parse_simulation(SIM).unwrap();
        let mut sources = shown(&sim, "openssl");
        let key = ("libssl3".to_string(), "3.0.2-0ubuntu1.18".to_string());
        sources.insert(key, ("linux-signed".into(), "1".into()));
        let r = plan("openssl", Release::Ubuntu2204, &fixed, &installed(), &sim, &sources);
        assert_eq!(r, Err(Blocked::KernelInPlan));

        let mut held = installed();
        held[1].held = true;
        assert_eq!(planned(SIM, &fixed, &held), Err(Blocked::Held));
        assert_eq!(targets("openssl", &held), Err(Blocked::Held));

        let mut newer = installed();
        newer[0].version = "3.0.2-0ubuntu1.20".into();
        let down = SIM.replace("Inst openssl [3.0.2-0ubuntu1.15]", "Inst openssl [3.0.2-0ubuntu1.20]");
        assert_eq!(planned(&down, &fixed, &newer), Err(Blocked::Downgrades));
        // apt и dpkg называют разные установленные версии.
        assert_eq!(planned(SIM, &fixed, &newer), Err(Blocked::Unreadable));
    }

    #[test]
    fn a_new_dependency_is_shown_as_added_and_not_named_in_the_command() {
        let text = format!(
            "Inst libnew1 (1.0-1 Ubuntu:22.04/jammy [amd64])\n{SIM}"
        );
        let sim = parse_simulation(&text).unwrap();
        assert!(sim[0].change.added && sim[0].change.from.is_none());
        assert_eq!(
            specs(&sim),
            ["openssl=3.0.2-0ubuntu1.18", "libssl3=3.0.2-0ubuntu1.18"]
        );
    }

    #[test]
    fn packages_keep_the_foreign_architecture_and_stop_at_a_broken_dpkg() {
        let text = "ii |openssl|3.0.2|libssl3:amd64|3.0.2\nii |openssl|3.0.2|libssl3:i386|3.0.2\n\
                    hi |bash|5|bash|5\nrc |old|1|old|1\n";
        let rows = parse_packages(text, "amd64").unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["libssl3", "libssl3:i386", "bash"]);
        assert!(rows[2].held);
        assert_eq!(parse_packages("iU |a1|1|a1|1\n", "amd64"), Err(Blocked::DpkgBroken));
        assert_eq!(parse_packages("iiR|a1|1|a1|1\n", "amd64"), Err(Blocked::DpkgBroken));
        assert_eq!(parse_packages("", "amd64"), Err(Blocked::Unreadable));
    }

    const SOURCES: &str = "\
Package files:\n 100 /var/lib/dpkg/status\n     release a=now\n\
 500 https://nginx.org/packages/ubuntu noble/nginx amd64 Packages\n\
     release v=24.04,o=nginx,a=stable,n=noble,l=nginx,c=nginx,b=amd64\n     origin nginx.org\n\
 500 http://mirror.example/ubuntu noble-updates/main amd64 Packages\n\
     release v=24.04,o=Ubuntu,a=noble-updates,n=noble,l=Ubuntu,c=main,b=amd64\n     origin mirror.example\n\
Pinned packages:\n";

    #[test]
    fn the_installed_version_must_come_from_the_system() {
        let table = |installed: &str, other: &str| {
            format!(
                "openssl:\n  Installed: 3.0.13-0ubuntu3.18\n  Candidate: 3.0.13-0ubuntu3.18\n  Version table:\n \
                 *** 3.0.13-0ubuntu3.18 500\n{installed}        100 /var/lib/dpkg/status\n     3.0.13-0ubuntu3 500\n{other}"
            )
        };
        let own = "        500 http://mirror.example/ubuntu noble-updates/main amd64 Packages\n";
        let foreign = "        500 https://nginx.org/packages/ubuntu noble/nginx amd64 Packages\n";
        let others = |text: &str| installed_from_others(SOURCES, text, Release::Ubuntu2404);
        // Зеркало с чужим адресом, но подписью Ubuntu — своё.
        assert!(!others(&table(own, own)));
        assert!(!others(&table(own, foreign)), "установленная — точно из Ubuntu");
        assert!(others(&table(foreign, own)));
        // О самой установленной версии репозитории уже не знают.
        assert!(!others(&table("", own)));
        assert!(others(&table("", foreign)));
        // Чужой — первый из двух пакетов, и наоборот.
        assert!(others(&format!("{}{}", table(foreign, ""), table(own, ""))));
        assert!(others(&format!("{}{}", table(own, ""), table(foreign, ""))));
        // Источник без подписи — чужой; репозиторий Ubuntu на Debian — тоже.
        assert!(installed_from_others("", &table(own, ""), Release::Ubuntu2404));
        assert!(installed_from_others(SOURCES, &table(own, ""), Release::Debian12));
    }

    /// Источники сняты с живого сервера Ubuntu 24.04 (имя PPA выдумано).
    #[test]
    fn real_ubuntu_sources_are_read() {
        let sources = "\
Package files:\n 100 /var/lib/dpkg/status\n     release a=now\n\
 500 http://security.ubuntu.com/ubuntu noble-security/main amd64 Packages\n\
     release v=24.04,o=Ubuntu,a=noble-security,n=noble,l=Ubuntu,c=main,b=amd64\n     origin security.ubuntu.com\n\
 100 http://archive.ubuntu.com/ubuntu noble-backports/main amd64 Packages\n\
     release v=24.04,o=Ubuntu,a=noble-backports,n=noble,l=Ubuntu,c=main,b=amd64\n     origin archive.ubuntu.com\n\
 500 https://apt.postgresql.org/pub/repos/apt noble-pgdg/main amd64 Packages\n\
     release o=apt.postgresql.org,a=noble-pgdg,n=noble-pgdg,l=PostgreSQL for Debian/Ubuntu repository,c=main,b=amd64\n\
     origin apt.postgresql.org\n\
 500 https://deb.nodesource.com/node_22.x nodistro/main amd64 Packages\n\
     release o=. nodistro,a=nodistro,n=nodistro,l=. nodistro,c=main,b=amd64\n     origin deb.nodesource.com\n\
 500 https://dl.cloudsmith.io/public/caddy/stable/deb/debian any-version/main amd64 Packages\n\
     release o=cloudsmith/caddy/stable,a=any-version,n=any-version,l=source=none,c=main,b=amd64\n\
     origin dl.cloudsmith.io\n\
 500 https://ppa.launchpadcontent.net/example/ppa/ubuntu noble/main amd64 Packages\n\
     release v=24.04,o=LP-PPA-example,a=noble,n=noble,l=Example,c=main,b=amd64\n     origin ppa.launchpadcontent.net\n\
Pinned packages:\n     nodejs -> 22.24.0-1nodesource1 with priority 600\n";
        const SECURITY: &str = "500 http://security.ubuntu.com/ubuntu noble-security/main amd64 Packages";
        const BACKPORTS: &str = "100 http://archive.ubuntu.com/ubuntu noble-backports/main amd64 Packages";
        let others = |installed: &str, other: &str| {
            let text = format!(
                "x1:\n  Version table:\n     2 500\n        {other}\n *** 1 100\n        {installed}\n        \
                 100 /var/lib/dpkg/status\n"
            );
            installed_from_others(sources, &text, Release::Ubuntu2404)
        };
        const NOWHERE: &str = "100 /var/lib/dpkg/status";
        assert!(!others(SECURITY, BACKPORTS));
        assert!(!others(NOWHERE, BACKPORTS), "подключённый backports ничего не значит");
        assert!(others(BACKPORTS, SECURITY), "установлено из backports");
        for foreign in [
            "500 https://apt.postgresql.org/pub/repos/apt noble-pgdg/main amd64 Packages",
            "500 https://deb.nodesource.com/node_22.x nodistro/main amd64 Packages",
            "500 https://dl.cloudsmith.io/public/caddy/stable/deb/debian any-version/main amd64 Packages",
            "500 https://ppa.launchpadcontent.net/example/ppa/ubuntu noble/main amd64 Packages",
        ] {
            assert!(others(NOWHERE, foreign), "{foreign}");
            assert!(others(foreign, SECURITY), "{foreign}");
        }
        let candidate = |origins: &str| {
            let text = format!("Inst tmux [3.4-1] (3.5-1 {origins} [amd64])\nRC=0\n");
            from_system(&parse_simulation(&text).unwrap()[0], Release::Ubuntu2404)
        };
        assert!(candidate("Ubuntu:24.04/noble-updates"));
        assert!(!candidate("Ubuntu:24.04/noble-backports"));
        assert!(candidate("Ubuntu:24.04/noble-backports, Ubuntu:24.04/noble-updates"));
    }

    /// Одна библиотека тянет за собой весь systemd: в плане видны все пакеты.
    #[test]
    fn a_library_brings_every_package_of_its_family_into_the_plan() {
        const OLD: &str = "255.4-1ubuntu8.18";
        const NEW: &str = "255.4-1ubuntu8.19";
        let names = [
            "libnss-systemd", "systemd-dev", "libsystemd0", "systemd-timesyncd", "systemd-resolved",
            "libsystemd-shared", "systemd", "udev", "libudev1", "libpam-systemd", "systemd-sysv",
            "systemd-hwe-hwdb",
        ];
        let line = |word: &str, name: &str, old: &str| {
            format!("{word} {name} {old}({NEW} Ubuntu:24.04/noble-updates [amd64])\n")
        };
        let mut text = String::new();
        for name in names {
            text += &line("Inst", name, &format!("[{OLD}] "));
            // Две библиотеки настраиваются сразу, остальное — в конце.
            if name == "libsystemd0" || name == "libudev1" {
                text += &line("Conf", name, "");
            }
        }
        for name in names.iter().filter(|n| **n != "libsystemd0" && **n != "libudev1") {
            text += &line("Conf", name, "");
        }
        text += "RC=0\n";
        let sim = parse_simulation(&text).unwrap();
        let installed: Vec<Installed> = names.iter().map(|n| row(n, OLD, "systemd")).collect();
        let mut m = found("CVE-1", Some(NEW), false);
        m.source = "systemd".into();
        let p = plan("systemd", Release::Ubuntu2404, &[m], &installed, &sim, &shown(&sim, "systemd")).unwrap();
        let planned: Vec<&str> = p.changes.iter().map(|c| c.package.as_str()).collect();
        assert_eq!(planned, names);
        assert_eq!(p.closes, ["CVE-1"]);
        // И команда называет каждый с версией.
        assert_eq!(specs(&sim).len(), names.len());
    }

    /// Источники и строки действий сняты с живого сервера Debian 12.
    #[test]
    fn real_debian_sources_and_lines_are_read() {
        let sources = "\
Package files:\n 100 /var/lib/dpkg/status\n     release a=now\n\
 500 http://mirror.hetzner.com/debian/security bookworm-security/main amd64 Packages\n\
     release v=12,o=Debian,a=oldstable-security,n=bookworm-security,l=Debian-Security,c=main,b=amd64\n\
     origin mirror.hetzner.com\n\
 100 http://mirror.hetzner.com/debian/packages bookworm-backports/main amd64 Packages\n\
     release o=Debian Backports,a=oldstable-backports,n=bookworm-backports,l=Debian Backports,c=main,b=amd64\n\
     origin mirror.hetzner.com\n\
 500 http://deb.debian.org/debian bookworm/main amd64 Packages\n\
     release v=12.15,o=Debian,a=oldstable,n=bookworm,l=Debian,c=main,b=amd64\n\
     origin deb.debian.org\nPinned packages:\n";
        let backports = "        100 http://mirror.hetzner.com/debian/packages bookworm-backports/main amd64 Packages\n";
        let main = "        500 http://deb.debian.org/debian bookworm/main amd64 Packages\n";
        let others = |version: &str, installed: &str, other: &str| {
            let text = format!(
                "curl:\n  Installed: {version}\n  Version table:\n *** {version} 100\n{installed}        \
                 100 /var/lib/dpkg/status\n     1 500\n{other}"
            );
            installed_from_others(sources, &text, Release::Debian12)
        };
        assert!(!others("7.88.1-10+deb12u5", main, backports));
        // Своя прежняя версия, которой в источниках уже нет, при подключённом backports.
        assert!(!others("7.88.1-10+deb12u5", "", backports));
        assert!(others("8.5.0-2~bpo12+1", backports, main));
        assert!(others("8.5.0-2~bpo12+1", "", main));

        let text = "\
Inst openssl [3.0.22-1~deb12u2] (3.0.22-1~deb12u2 Debian-Security:12/oldstable-security [amd64])\n\
Conf openssl (3.0.22-1~deb12u2 Debian-Security:12/oldstable-security [amd64])\n\
Inst tree (2.1.0-1 Debian:12.15/oldstable [amd64])\n\
Conf tree (2.1.0-1 Debian:12.15/oldstable [amd64])\nRC=0\n";
        let sim = parse_simulation(text).unwrap();
        assert_eq!(sim.len(), 2);
        assert!(sim.iter().all(|s| from_system(s, Release::Debian12)));
        // Обновления нет: с `-qq` apt не печатает ничего.
        assert_eq!(parse_simulation("RC=0\n"), Ok(vec![]));
        let bpo = "Inst curl [1] (8.5.0-2~bpo12+1 Debian Backports:bookworm-backports [amd64])\nRC=0\n";
        assert!(!from_system(&parse_simulation(bpo).unwrap()[0], Release::Debian12));
    }

    /// Строки сняты с живого сервера Ubuntu 24.04.
    #[test]
    fn real_apt_lines_are_read() {
        let text = "\
Inst libnss-systemd [255.4-1ubuntu8.18] (255.4-1ubuntu8.19 Ubuntu:24.04/noble-updates [amd64]) []\n\
Inst systemd-dev [255.4-1ubuntu8.18] (255.4-1ubuntu8.19 Ubuntu:24.04/noble-updates [all]) []\n\
Inst libsystemd0 [255.4-1ubuntu8.18] (255.4-1ubuntu8.19 Ubuntu:24.04/noble-updates [amd64]) [systemd:amd64 ]\n\
Conf libsystemd0 (255.4-1ubuntu8.19 Ubuntu:24.04/noble-updates [amd64]) [systemd:amd64 ]\n\
Inst docker-ce [5:29.9.3-1~ubuntu.24.04~noble] (5:29.10.2-1~ubuntu.24.04~noble Docker CE:noble [amd64])\n\
Inst caddy [2.11.7] (2.11.9 source=none:any-version [amd64])\n\
Inst nodejs [22.23.4-1nodesource1] (22.24.0-1nodesource1 . nodistro:nodistro [amd64])\n\
Inst gitlab-runner [19.5.3-1] (19.7.0-1 gitlab-runner:1/noble [amd64]) []\n\
Inst postgresql-16 [16.16-0ubuntu0.24.04.1] (16.16-1.pgdg24.04+1 PostgreSQL for Debian/Ubuntu repository:noble-pgdg [amd64])\n\
Inst linux-image-6.8.0-163-generic (6.8.0-163.163 Ubuntu:24.04/noble-updates [amd64])\n\
Conf systemd-dev (255.4-1ubuntu8.19 Ubuntu:24.04/noble-updates [all])\n\
RC=0\n";
        let sim = parse_simulation(text).unwrap();
        assert_eq!(sim.len(), 9);
        let system: Vec<&str> = sim
            .iter()
            .filter(|s| from_system(s, Release::Ubuntu2404))
            .map(|s| s.change.package.as_str())
            .collect();
        // Docker, caddy, nodesource, gitlab и PGDG — чужие, хотя postgresql-16
        // сейчас стоит из Ubuntu.
        assert_eq!(
            system,
            ["libnss-systemd", "systemd-dev", "libsystemd0", "linux-image-6.8.0-163-generic"]
        );
        assert!(sim.last().unwrap().change.added);
    }

    #[test]
    fn the_source_version_comes_from_its_own_field() {
        let text = "Package: libgcc-s1\nArchitecture: amd64\nSource: gcc-12 (12.3.0-1)\nVersion: 12.3.0-1+b1\n\
                    Package: openssl\nArchitecture: amd64\nVersion: 3.0.2\n";
        let map = parse_show(text, "amd64");
        assert_eq!(
            map[&("libgcc-s1".to_string(), "12.3.0-1+b1".to_string())],
            ("gcc-12".to_string(), "12.3.0-1".to_string())
        );
        assert_eq!(
            map[&("openssl".to_string(), "3.0.2".to_string())],
            ("openssl".to_string(), "3.0.2".to_string())
        );
    }

    #[test]
    fn the_guard_passes_only_our_two_commands() {
        let install = install_command(ID, &["libssl3=3.0.2-0ubuntu1.18".into(), "libssl3:i386=1:2~x".into()]);
        assert!(allowed(&install), "{install}");
        assert!(allowed(&lists_command(ID)));
        for bad in [
            format!("{install} --allow-downgrades"),
            format!("{install} vim"),
            format!("{install}; reboot"),
            install.replace("--no-remove ", ""),
            install.replace(ID, "x"),
            format!("{} vim=1", lists_command(ID)),
            install_command(ID, &[]),
            install_command(ID, &["vim=$(reboot)".into()]),
            "apt-get install vim".to_string(),
        ] {
            assert!(!allowed(&bad), "{bad}");
            assert_eq!(start_script(&bad), None);
        }
        // Ничего, что разрешило бы apt удалить, понизить или поставить без подписи,
        // и никакой привязки к каналу сессии.
        for word in ["allow-", "force-yes", "--pipe", "--pty", "--wait", " -t"] {
            assert!(!install.contains(word) && !lists_command(ID).contains(word), "{word}");
        }
    }

    #[test]
    fn server_text_never_reaches_a_command() {
        assert_eq!(simulate_command(&["vim; reboot".into()]), None);
        assert_eq!(simulate_command(&["-o=x".into()]), None);
        assert_eq!(simulate_command(&[]), None);
        assert_eq!(policy_command(&["$(id)".into()]), None);
        assert!(simulate_command(&["libssl3:i386".into(), "vim=2:9.0-1".into()]).is_some());
        // Скрипты чтения идут внутрь одинарных кавычек обёртки.
        for c in [STATE_COMMAND, UNIT_COMMAND, PACKAGES_COMMAND, SOURCES_COMMAND, RUNNING_SERVICES_COMMAND] {
            assert!(!c.contains('\''), "{c}");
        }
    }

    #[test]
    fn the_unit_tells_how_it_ended_and_whose_it_is() {
        let text = |load: &str, active: &str, sub: &str, result: &str| {
            format!("LoadState={load}\nActiveState={active}\nSubState={sub}\nResult={result}\nDescription=darwaza-fix:{ID}\n")
        };
        let state = |t: String| parse_unit(&t).unwrap();
        assert_eq!(state(text("not-found", "inactive", "dead", "success")), (UnitState::Absent, None));
        let mine = Some(ID.to_string());
        assert_eq!(state(text("loaded", "active", "running", "success")), (UnitState::Running, mine.clone()));
        assert_eq!(state(text("loaded", "active", "exited", "success")), (UnitState::Succeeded, mine.clone()));
        assert_eq!(state(text("loaded", "failed", "failed", "exit-code")), (UnitState::Failed, mine));
        assert_eq!(parse_unit(""), None);
    }

    #[test]
    fn the_state_is_read_whole_or_not_at_all() {
        let s = parse_state("sudo=ask\nsystemd=yes\nlock=held\nreboot=no\narch=amd64\nend\n").unwrap();
        assert_eq!(s.sudo, Sudo::NeedsPassword);
        assert!(s.systemd && s.apt_locked && !s.reboot_required);
        assert_eq!(parse_state("sudo=ask\nreboot=no\narch=amd64\n"), None);
        assert_eq!(parse_state("sudo=ask\nreboot=no\narch=\nend\n"), None);
    }

    #[test]
    fn only_running_services_of_the_packages_are_named() {
        let files = "/lib/systemd/system/ssh.service\n/usr/lib/systemd/system/ssh@.service\n/lib/systemd/system/off.service\n";
        let running = "ssh.service loaded active running OpenBSD\nssh@1.service loaded active running x\ncron.service loaded active running y\n";
        assert_eq!(services(files, running), ["ssh.service", "ssh@1.service"]);
    }

    #[test]
    fn applied_means_every_planned_version_is_there() {
        let changes = parse_simulation(SIM).unwrap().into_iter().map(|s| s.change).collect::<Vec<_>>();
        assert!(!applied(&changes, &installed()));
        let mut now = installed();
        now[0].version = "3.0.2-0ubuntu1.18".into();
        assert!(!applied(&changes, &now));
        now[1].version = "3.0.2-0ubuntu1.19".into();
        assert!(applied(&changes, &now));
        assert!(!applied(&[], &now));

        assert!(untouched(&changes, &installed()));
        assert!(!untouched(&changes, &now));
        let added = [Change { package: "libnew1".into(), from: None, to: "1".into(), added: true }];
        assert!(untouched(&added, &installed()));
    }
}
