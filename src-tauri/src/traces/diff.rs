//! Сверка нынешнего чтения с прошлым снимком. Снимок сам не обновляется
//! никогда — ни после плана агента, ни после «Защиты»: только по команде
//! человека (`accept`), и только по перечисленным пунктам.

use super::parse::{Item, Live, DEFAULT_AUTH_KEYS_FILES, PASSWD_PARTIAL};
use super::short_hash;
use serde::Serialize;
use std::collections::HashMap;

/// Строка снимка из базы (без текстов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub kind: String,
    pub subject: String,
    pub digest: String,
    pub extra: String,
    pub first_seen: i64,
}

/// Находка. `text` — живая строка из нынешнего чтения, только в памяти.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    /// kind + subject + digest показанного: по нему человек принимает пункт.
    pub id: String,
    pub kind: String,
    /// Код: `key_command`, `uid0_extra`, `sudoers`, `port` и т. д.
    pub what: String,
    /// `added`, `changed` или `initial` (проверка без сравнения на первом снимке).
    pub change: &'static str,
    pub subject: String,
    pub first_seen_at: i64,
    pub text: Option<String>,
    /// Файл, из которого взято, прочитан не целиком.
    pub partial: bool,
    /// Тревожная сама по себе (`what` — красный код): окно не держит свой список.
    pub red: bool,
}

/// Пропало с сервера: сообщается тихо, списком на вкладке.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Gone {
    pub id: String,
    pub kind: String,
    pub subject: String,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub findings: Vec<Finding>,
    pub gone: Vec<Gone>,
}

pub fn item_id(kind: &str, subject: &str, digest: &str) -> String {
    short_hash(&format!("{kind}\u{1}{subject}\u{1}{digest}"))
}

/// Какой «красный» код у строки: то, что тревожно само по себе.
fn red_code(kind: &str, subject: &str, extra: &str) -> Option<&'static str> {
    match kind {
        "account" if extra.starts_with("uid=0;") && subject != "root" => Some("uid0_extra"),
        "key" if extra.contains("command") || extra.contains("cert") => Some("key_command"),
        "key_link" => Some("key_link"),
        "key_special" => Some("key_special"),
        "preload" => Some("preload_set"),
        "miner" => Some("miner_name"),
        "cron" if extra == "dl" => Some("cron_download_exec"),
        "sshd_value"
            if subject == "authorizedkeysfile" && !DEFAULT_AUTH_KEYS_FILES.contains(&extra) =>
        {
            Some("authkeys_file_custom")
        }
        "sshd_value"
            if matches!(subject, "authorizedkeyscommand" | "trustedusercakeys")
                && !matches!(extra, "" | "none") =>
        {
            Some("sshd_key_source")
        }
        _ => None,
    }
}

/// Какая группа чтения отвечает за вид строки: не прочиталась — не сверяем.
/// Тревожная строка: в первый снимок не кладётся, пока человек её не принял, —
/// иначе после первой сверки она бы замолчала.
pub fn is_red(item: &Item) -> bool {
    red_code(item.kind, &item.subject, &item.extra).is_some()
}

fn group_of(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "key" | "key_link" | "key_special" | "key_raw" => "keys",
        "sudoers" => "sudoers",
        "port" => "ports",
        "cron" => "cron",
        "sshd_file" | "sshd_value" => "sshd",
        "account" => "passwd",
        "preload" => "preload",
        _ => return None,
    })
}

fn is_partial(live: &Live, item: &Item) -> bool {
    let tag = match item.kind {
        "key" | "key_link" | "key_special" | "key_raw" => {
            let user = item.subject.split(':').next().unwrap_or("");
            format!("keys:{user}")
        }
        "account" => PASSWD_PARTIAL.to_string(),
        "sudoers" => format!("sudoers:{}", item.subject),
        "sshd_file" => format!("sshd:{}", item.subject),
        "cron" => format!("cron:{}", item.subject.rsplit_once(':').map_or("", |p| p.0)),
        _ => return false,
    };
    live.partial.contains(&tag)
}

fn make(item: &Item, change: &'static str, now: i64, live: &Live) -> Finding {
    Finding {
        id: item_id(item.kind, &item.subject, &item.digest),
        kind: item.kind.to_string(),
        what: red_code(item.kind, &item.subject, &item.extra)
            .unwrap_or(item.kind)
            .to_string(),
        change,
        subject: item.subject.clone(),
        first_seen_at: now,
        text: item.text.clone(),
        partial: is_partial(live, item),
        red: red_code(item.kind, &item.subject, &item.extra).is_some(),
    }
}

fn checked(live: &Live, kind: &str, subject: &str) -> bool {
    let group_ok = match group_of(kind) {
        Some(g) => !live.not_checked.iter().any(|n| n == g),
        None => true,
    };
    if !group_ok {
        return false;
    }
    // Ключи сверяются по пользователям: закрытый файл одного не гасит остальных.
    if group_of(kind) == Some("keys") {
        let user = subject.split(':').next().unwrap_or("");
        let tag = format!("keys:{user}");
        return !live.not_checked.iter().any(|n| *n == tag);
    }
    true
}

/// Первый снимок: событий по пунктам нет, но «красные» проверки идут сразу.
pub fn initial_findings(live: &Live, now: i64) -> Vec<Finding> {
    let mut out: Vec<Finding> = live
        .items
        .iter()
        .filter(|i| red_code(i.kind, &i.subject, &i.extra).is_some())
        .map(|i| make(i, "initial", now, live))
        .collect();
    out.sort_by(|a, b| (&a.kind, &a.subject).cmp(&(&b.kind, &b.subject)));
    out
}

/// Сравнить с прошлым снимком. Добавленное и изменённое — находки, пропавшее —
/// тихо. Вид, который сейчас не прочитался, не сверяется вовсе: «пропало» от
/// потерянных прав было бы подменой смысла.
pub fn compare(stored: &[Stored], live: &Live, now: i64) -> Comparison {
    let old: HashMap<(&str, &str), &Stored> = stored
        .iter()
        .map(|s| ((s.kind.as_str(), s.subject.as_str()), s))
        .collect();
    let mut result = Comparison::default();
    let mut seen: std::collections::HashSet<(&str, &str)> = std::collections::HashSet::new();
    for item in &live.items {
        if !checked(live, item.kind, &item.subject) {
            continue;
        }
        seen.insert((item.kind, item.subject.as_str()));
        match old.get(&(item.kind, item.subject.as_str())) {
            None => result.findings.push(make(item, "added", now, live)),
            Some(s) if s.digest != item.digest => {
                result.findings.push(make(item, "changed", now, live))
            }
            Some(_) => {}
        }
    }
    for s in stored {
        if !checked(live, &s.kind, &s.subject) || seen.contains(&(s.kind.as_str(), s.subject.as_str())) {
            continue;
        }
        // Учётная запись могла остаться за местом обрыва: это не «пропала».
        if s.kind == "account" && live.partial.iter().any(|p| p == PASSWD_PARTIAL) {
            continue;
        }
        // Вид, которого нет в живых строках, но чтение прошло, — пропал.
        let kind_known = group_of(&s.kind).is_some() || matches!(s.kind.as_str(), "timer" | "unit" | "miner");
        if kind_known {
            result.gone.push(Gone {
                id: item_id(&s.kind, &s.subject, "gone"),
                kind: s.kind.clone(),
                subject: s.subject.clone(),
            });
        }
    }
    result
        .findings
        .sort_by(|a, b| (&a.kind, &a.subject).cmp(&(&b.kind, &b.subject)));
    result.gone.sort_by(|a, b| (&a.kind, &a.subject).cmp(&(&b.kind, &b.subject)));
    result
}

/// Что записать в снимок по принятым пунктам.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Accepted {
    /// Строки, которые кладутся (или заменяются) в снимок.
    pub upsert: Vec<Item>,
    /// Строки, которые убираются (принято «пропало»).
    pub remove: Vec<(String, String)>,
    /// Пункты, которые изменились ещё раз или уже сошлись, пока человек решал:
    /// не приняты, остаются находкой.
    pub stale: Vec<String>,
}

/// Принять перечисленные пункты по свежему чтению. Пункт, чей `id` не совпал с
/// нынешним, не принимается: человек видел одно, а на сервере уже другое.
pub fn accept(stored: &[Stored], live: &Live, ids: &[String]) -> Accepted {
    let mut out = Accepted::default();
    let mut matched: Vec<&String> = Vec::new();
    for item in &live.items {
        if !checked(live, item.kind, &item.subject) {
            continue;
        }
        let id = item_id(item.kind, &item.subject, &item.digest);
        if let Some(wanted) = ids.iter().find(|w| **w == id) {
            matched.push(wanted);
            out.upsert.push(item.clone());
        }
    }
    for s in stored {
        let id = item_id(&s.kind, &s.subject, "gone");
        if let Some(wanted) = ids.iter().find(|w| **w == id) {
            let still_there = live
                .items
                .iter()
                .any(|i| i.kind == s.kind && i.subject == s.subject);
            if still_there || !checked(live, &s.kind, &s.subject) {
                continue;
            }
            matched.push(wanted);
            out.remove.push((s.kind.clone(), s.subject.clone()));
        }
    }
    for id in ids {
        if !matched.contains(&id) {
            out.stale.push(id.clone());
        }
    }
    out
}
