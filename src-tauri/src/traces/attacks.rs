//! «Атаки на сервер»: сводка по журналу sshd. Сырой журнал окну не отдаётся —
//! только числа, адреса и имена из строгого разбора.
//!
//! Имя, которое перебирают, выбирает атакующий, и оно может содержать « from
//! 1.2.3.4 »: поэтому строка разбирается по хвосту (последнее « from <ip> port
//! <n>»), а адрес принимается только как настоящий IP.

use super::{clean, Section};
use serde::Serialize;
use std::collections::HashMap;
use std::net::IpAddr;
use std::str::FromStr;

pub const HOURS: usize = 168;
const TOP: usize = 10;
const ACCEPTED_MAX: usize = 50;
/// Столько строк берёт `tail -n` в скрипте: упёрлись — журнал обрезан.
pub const LINES_CAP: usize = 20_000;
/// И столько байт — `tail -c`: с запасом меньше предела вывода команды.
pub const BYTES_CAP: usize = 480_000;
/// Первую, неполную, строку скрипт отбрасывает, и до предела чуть не хватает:
/// длиннее этого строк у sshd не бывает.
const LINE_SLACK: usize = 8_192;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AddrCount {
    pub ip: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NameCount {
    pub name: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedLogin {
    /// Unix-секунды.
    pub time: i64,
    pub user: String,
    pub ip: String,
    pub method: String,
    pub is_new: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub lines_read: usize,
    pub lines_unparsed: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Blocker {
    /// `fail2ban`, `sshguard`, `none` или `unknown`.
    pub kind: &'static str,
    pub active: bool,
    pub banned: Option<u64>,
}

/// Чем кончилось чтение журнала.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Ok,
    /// Читается, но записей о входах нет: журнал неполон, а не «ноль».
    NoRecords,
    /// Нет прав на чтение или источника нет.
    NotChecked,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub status: Status,
    pub failed24h: u64,
    pub failed7d: u64,
    pub hourly: Vec<u32>,
    pub top_addresses: Vec<AddrCount>,
    pub top_names: Vec<NameCount>,
    pub accepted: Vec<AcceptedLogin>,
    pub blocker: Blocker,
    pub coverage: Coverage,
    pub not_checked: Vec<String>,
    /// Только под sudo: число неудачных входов по `lastb` (до 5000).
    pub lastb: Option<u64>,
    /// Первая проверка этого сервера: все нынешние входы записаны как известные
    /// и новыми не считаются.
    pub first_check: bool,
    /// Когда сделана сводка, Unix-секунды: по ней окно судит о «журнал короче 7 дней».
    pub checked_at: i64,
}

// ───────────────────────────── время ─────────────────────────────

fn two(s: &str) -> Option<u32> {
    (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

/// ISO: `2026-12-23T10:15:30[.frac](Z|±HH[:]MM)`. Без зоны — UTC.
fn parse_iso(token: &str) -> Option<i64> {
    let b = token.as_bytes();
    if b.len() < 19 || b[10] != b'T' {
        return None;
    }
    let naive = chrono::NaiveDateTime::parse_from_str(token.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok()?;
    let mut rest = token.get(19..)?;
    if let Some(r) = rest.strip_prefix('.') {
        let digits = r.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        rest = &r[digits..];
    }
    let offset = match rest {
        "" | "Z" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let tz = rest[1..].replace(':', "");
            if tz.len() != 4 {
                return None;
            }
            let (h, m) = (two(&tz[..2])?, two(&tz[2..])?);
            if h > 14 || m > 59 {
                return None;
            }
            sign * (h as i64 * 3600 + m as i64 * 60)
        }
    };
    Some(naive.and_utc().timestamp() - offset)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Классический syslog: `Dec 23 10:15:30` (без года и зоны: год берём по `now`,
/// зона — UTC, поэтому часовые вёдра приблизительны).
fn parse_syslog(toks: &[&str], now: i64, tz: i64) -> Option<(i64, usize)> {
    let first = *toks.first()?;
    let month = MONTHS.iter().position(|m| *m == first)? as u32 + 1;
    let day: u32 = toks.get(1)?.parse().ok()?;
    let time = toks.get(2)?;
    let year = chrono::DateTime::from_timestamp(now, 0)?.format("%Y").to_string();
    let text = format!("{year}-{month:02}-{day:02}T{time}");
    let naive = chrono::NaiveDateTime::parse_from_str(&text, "%Y-%m-%dT%H:%M:%S").ok()?;
    // Время в журнале — местное: UTC получается вычитанием смещения зоны сервера.
    let mut ts = naive.and_utc().timestamp() - tz;
    // Декабрьская строка, прочитанная в январе, — прошлого года.
    if ts > now + 86_400 {
        ts -= 365 * 86_400;
    }
    Some((ts, 3))
}

// ───────────────────────────── строка журнала ─────────────────────────────

#[derive(Debug, PartialEq, Eq)]
enum Event {
    /// Отказ. `closed` — строка о закрытом соединении, а не о самой попытке.
    Failed { name: String, ip: String, port: u16, closed: bool },
    Accepted { user: String, ip: String, method: String },
    /// Разобрана и не считается (дубль или сводная строка).
    Ignored,
}

fn ip_ok(token: &str) -> Option<String> {
    IpAddr::from_str(token).ok().map(|ip| ip.to_string())
}

/// Хвост `<ip> port <n>[ …]`: адрес и порт.
fn tail_ip(tail: &str) -> Option<(String, u16)> {
    let mut it = tail.split_whitespace();
    let ip = ip_ok(it.next()?)?;
    (it.next()? == "port").then_some(())?;
    Some((ip, it.next()?.parse::<u16>().ok()?))
}

fn method_ok(m: &str) -> bool {
    !m.is_empty() && m.len() <= 32 && m.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

fn classify(msg: &str) -> Option<Event> {
    if let Some(rest) = msg.strip_prefix("Failed ") {
        let (method, rest) = rest.split_once(" for ")?;
        method_ok(method).then_some(())?;
        let (who, tail) = rest.rsplit_once(" from ")?;
        let (ip, port) = tail_ip(tail)?;
        let who = who.strip_prefix("invalid user ").unwrap_or(who);
        return Some(Event::Failed {
            name: clean(who, 32),
            ip,
            port,
            closed: false,
        });
    }
    if let Some(rest) = msg.strip_prefix("Accepted ") {
        let (method, rest) = rest.split_once(" for ")?;
        method_ok(method).then_some(())?;
        let (who, tail) = rest.rsplit_once(" from ")?;
        let (ip, _) = tail_ip(tail)?;
        return Some(Event::Accepted {
            user: clean(who, 32),
            ip,
            method: method.to_string(),
        });
    }
    for prefix in ["Connection closed by authenticating user ", "Connection closed by invalid user "] {
        if let Some(rest) = msg.strip_prefix(prefix) {
            // `<имя> <ip> port <n> [preauth]`: адрес — по хвосту, имя — всё до него.
            let (head, port_part) = rest.rsplit_once(" port ")?;
            let port = port_part.split_whitespace().next()?.parse::<u16>().ok()?;
            let (name, ip) = head.rsplit_once(' ')?;
            return Some(Event::Failed {
                name: clean(name, 32),
                ip: ip_ok(ip)?,
                port,
                closed: true,
            });
        }
    }
    // Дубли и сводки: разобраны, но не считаются.
    if msg.starts_with("Invalid user ")
        || msg.starts_with("pam_unix(sshd")
        || msg.contains("authentication failure")
        || msg.contains("maximum authentication attempts")
    {
        return Some(Event::Ignored);
    }
    None
}

/// Разобрать одну строку: время и событие. Только строки от `sshd`.
fn parse_line(line: &str, now: i64, tz: i64) -> Option<(i64, Event)> {
    let toks: Vec<&str> = line.split_whitespace().collect();
    let first = *toks.first()?;
    let (ts, used) = if first.as_bytes().get(10) == Some(&b'T') {
        (parse_iso(first)?, 1)
    } else {
        parse_syslog(&toks, now, tz)?
    };
    // `<хост> <тег>[pid]:` — тег sshd или sshd-session.
    let tag = toks.get(used + 1)?;
    let program = tag.split(['[', ':']).next()?;
    if program != "sshd" && program != "sshd-session" {
        return None;
    }
    // Сообщение — всё после тега в исходной строке.
    let tag_end = line.find(tag)? + tag.len();
    let msg = line[tag_end..].trim_start();
    Some((ts, classify(msg)?))
}

// ───────────────────────────── сводка ─────────────────────────────

fn top<K: Clone + Ord>(counts: HashMap<K, u64>) -> Vec<(K, u64)> {
    let mut all: Vec<(K, u64)> = counts.into_iter().collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    all.truncate(TOP);
    all
}

/// Сводка по строкам журнала. `now` — Unix-секунды; зона — UTC.
pub fn summarize(lines: &[String], now: i64) -> Summary {
    summarize_tz(lines, now, 0)
}

/// То же, а `tz` — смещение зоны сервера в секундах (для `auth.log` и `secure`).
pub fn summarize_tz(lines: &[String], now: i64, tz: i64) -> Summary {
    let mut hourly = vec![0u32; HOURS];
    let (mut f24, mut f7d) = (0u64, 0u64);
    let mut addrs: HashMap<String, u64> = HashMap::new();
    let mut names: HashMap<String, u64> = HashMap::new();
    let mut accepted: Vec<AcceptedLogin> = Vec::new();
    let (mut from, mut to): (Option<i64>, Option<i64>) = (None, None);
    let (mut read, mut unparsed) = (0usize, 0usize);
    let bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
    let truncated = lines.len() >= LINES_CAP || bytes + LINE_SLACK >= BYTES_CAP;
    // Соединения, чья попытка уже сосчитана: sshd пишет о ней и «Failed …», и
    // «Connection closed …», а попытка одна. Строка о закрытии без отказа
    // (ушли, не попробовав войти) считается, как и прежде.
    let mut counted: std::collections::HashSet<(String, u16)> = Default::default();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        read += 1;
        let Some((ts, event)) = parse_line(line, now, tz) else {
            unparsed += 1;
            continue;
        };
        from = Some(from.map_or(ts, |f| f.min(ts)));
        to = Some(to.map_or(ts, |t| t.max(ts)));
        match event {
            Event::Failed { name, ip, port, closed } => {
                if closed {
                    if counted.remove(&(ip.clone(), port)) {
                        continue;
                    }
                } else {
                    counted.insert((ip.clone(), port));
                }
                let age = now - ts;
                if !(0..=7 * 86_400).contains(&age) {
                    continue;
                }
                f7d += 1;
                if age <= 86_400 {
                    f24 += 1;
                }
                let slot = HOURS - 1 - ((age / 3600) as usize).min(HOURS - 1);
                hourly[slot] = hourly[slot].saturating_add(1);
                *addrs.entry(ip).or_default() += 1;
                *names.entry(name).or_default() += 1;
            }
            Event::Accepted { user, ip, method } => accepted.push(AcceptedLogin {
                time: ts,
                user,
                ip,
                method,
                is_new: false,
            }),
            Event::Ignored => {}
        }
    }
    // Последние входы: самые свежие первыми, без повторов (пользователь, адрес, способ).
    accepted.sort_by(|a, b| b.time.cmp(&a.time));
    let mut seen: Vec<(String, String, String)> = Vec::new();
    accepted.retain(|a| {
        let key = (a.user.clone(), a.ip.clone(), a.method.clone());
        if seen.contains(&key) {
            false
        } else {
            seen.push(key);
            true
        }
    });
    accepted.truncate(ACCEPTED_MAX);
    let has_accepted = !accepted.is_empty();
    Summary {
        // Нет ни одного входа — журнал неполон: свой вход в нём быть обязан. Но у
        // обрезанного он мог остаться за обрывом, а отказы видны и важны.
        status: if read == 0 || (!has_accepted && !truncated) {
            Status::NoRecords
        } else {
            Status::Ok
        },
        failed24h: f24,
        failed7d: f7d,
        hourly,
        top_addresses: top(addrs)
            .into_iter()
            .map(|(ip, count)| AddrCount { ip, count })
            .collect(),
        top_names: top(names)
            .into_iter()
            .map(|(name, count)| NameCount { name, count })
            .collect(),
        accepted,
        blocker: Blocker {
            kind: "unknown",
            active: false,
            banned: None,
        },
        coverage: Coverage {
            from,
            to,
            lines_read: read,
            lines_unparsed: unparsed,
            truncated,
        },
        not_checked: Vec::new(),
        lastb: None,
        first_check: false,
        checked_at: now,
    }
}

/// Сводка «не проверено»: нет прав на чтение или источника нет.
pub fn not_checked(reason: &str) -> Summary {
    let mut s = summarize(&[], 0);
    s.status = Status::NotChecked;
    s.not_checked.push(reason.to_string());
    s
}

// ───────────────────────────── источники ─────────────────────────────

/// Группы, при которых журнал читается, — точное сравнение, не подстрока:
/// `systemd-journal-remote` и `web-adm` читать журнал не дают.
pub fn can_read_journal(sections: &[Section]) -> bool {
    let uid_root = sections
        .iter()
        .find(|s| s.name == "uid")
        .and_then(|s| s.lines.iter().find(|l| !l.trim().is_empty()))
        .is_some_and(|l| l.trim() == "0");
    let groups_ok = sections
        .iter()
        .find(|s| s.name == "groups")
        .map(|s| {
            s.lines
                .iter()
                .flat_map(|l| l.split_whitespace())
                .any(|g| matches!(g, "adm" | "systemd-journal" | "wheel"))
        })
        .unwrap_or(false);
    uid_root || groups_ok
}

/// Строки раздела `journal` (или `logfile`).
pub fn body<'a>(sections: &'a [Section], name: &str) -> Option<&'a [String]> {
    sections
        .iter()
        .find(|s| s.name == name)
        .map(|s| s.lines.as_slice())
}

/// Файл журнала: `readable` + строки, `unreadable` или `none`.
pub fn logfile_lines(sections: &[Section]) -> Result<Vec<String>, &'static str> {
    let mut state = None;
    let mut lines: Vec<String> = Vec::new();
    for s in sections {
        match s.name.as_str() {
            "readable" | "unreadable" | "none" if state.is_none() => {
                state = Some(s.name.clone());
                lines.extend(s.lines.iter().cloned());
            }
            _ => {}
        }
    }
    match state.as_deref() {
        Some("readable") => Ok(lines),
        Some("unreadable") => Err("no_rights"),
        Some("none") => Err("no_source"),
        _ => Err("unexpected"),
    }
}

/// Смещение зоны сервера по секции `tz` (`+0500`): секунды. Нет секции или
/// непонятный вид — 0 (UTC).
pub fn tz_offset(sections: &[Section]) -> i64 {
    let Some(line) = sections
        .iter()
        .find(|s| s.name == "tz")
        .and_then(|s| s.lines.iter().find(|l| !l.trim().is_empty()))
    else {
        return 0;
    };
    let t = line.trim();
    let bytes = t.as_bytes();
    if bytes.len() != 5 || !(bytes[0] == b'+' || bytes[0] == b'-') || !t[1..].bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    let hours: i64 = t[1..3].parse().unwrap_or(0);
    let mins: i64 = t[3..5].parse().unwrap_or(0);
    if hours > 14 || mins > 59 {
        return 0;
    }
    let secs = hours * 3600 + mins * 60;
    if bytes[0] == b'-' { -secs } else { secs }
}

/// fail2ban и sshguard по пробе `blocker_script`.
pub fn parse_blocker(sections: &[Section]) -> (Blocker, Option<u64>) {
    let state = |name: &str| -> Option<String> {
        let svc = sections.iter().find(|s| s.name == "svc")?;
        svc.lines.iter().find_map(|l| {
            let (n, v) = l.split_once(' ')?;
            (n == name).then(|| v.trim().to_string())
        })
    };
    let (f2b, guard) = (state("fail2ban"), state("sshguard"));
    let active = |v: &Option<String>| v.as_deref() == Some("active");
    let banned = sections
        .iter()
        .find(|s| s.name == "f2b")
        .and_then(|s| {
            s.lines.iter().find_map(|l| {
                // `   |- Currently banned:\t5`: перед словами только рамка дерева.
                let (frame, rest) = l.split_once("Currently banned:")?;
                frame
                    .chars()
                    .all(|c| c.is_whitespace() || matches!(c, '|' | '`' | '-'))
                    .then_some(())?;
                rest.trim().parse::<u64>().ok()
            })
        });
    let lastb = sections
        .iter()
        .find(|s| s.name == "lastb")
        .and_then(|s| s.lines.iter().find_map(|l| l.trim().parse::<u64>().ok()));
    let blocker = if active(&f2b) {
        Blocker {
            kind: "fail2ban",
            active: true,
            banned,
        }
    } else if active(&guard) {
        Blocker {
            kind: "sshguard",
            active: true,
            banned: None,
        }
    } else if f2b.is_none() && guard.is_none() {
        Blocker {
            kind: "unknown",
            active: false,
            banned: None,
        }
    } else if f2b.as_deref().is_some_and(|v| v.is_empty()) && guard.as_deref().is_some_and(|v| v.is_empty()) {
        Blocker {
            kind: "unknown",
            active: false,
            banned: None,
        }
    } else {
        Blocker {
            kind: "none",
            active: false,
            banned: None,
        }
    };
    (blocker, lastb)
}
