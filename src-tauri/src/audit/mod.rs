//! Аудит сервера (#280): что настроено небезопасно и что с этим делать.
//!
//! Только чтение. Набор команд закрытый и задан здесь же (`probes.rs`): это
//! постоянные строки с единственным параметром-числом (порт). Они идут мимо
//! разбора `agent/safety.rs`, как сводка: человек сам нажал кнопку, окна на
//! каждую команду нет. Список читающих команд агента ради аудита не
//! расширяется.
//!
//! **Вывод сервера недоверен.** Из него в команды попадает только число,
//! `fix` собирается из постоянных шаблонов, `evidence` очищается от
//! управляющих и невидимых знаков (`text::clean`), хеши паролей и ключи в
//! находки не кладутся. «Не проверено» не равно «пройдено»: обрезанный вывод,
//! истёкший срок, неожиданный код возврата и нечитаемый файл дают серую
//! строку, а не зелёную.
//!
//! Аудит проверяет настройки; взломанный сервер покажет что угодно.

pub mod accounts;
pub mod eol;
pub mod facts;
pub mod kernel;
pub mod network;
pub mod other;
pub mod probes;
pub mod runner;
pub mod ssh_checks;
pub mod text;
pub mod updates;

use serde::Serialize;
use std::collections::BTreeMap;

/// Уровень находки. Порядок — по возрастанию тяжести.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Ssh,
    Accounts,
    Updates,
    Kernel,
    Network,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Finding,
    Passed,
    NotChecked,
    Unsupported,
}

/// Почему проверка не выполнена.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    NeedsPrivileges,
    NoTool,
    Timeout,
    Truncated,
    UnexpectedExit,
    Unreadable,
    Incomplete,
    /// Списки пакетов старые: «обновлений нет» нельзя принять на веру.
    Stale,
    /// Выпуск дистрибутива не в таблице сроков.
    UnknownRelease,
    /// Прогон закончился (остановлен или оборвался) раньше, чем дошла очередь.
    NotRun,
}

/// Число или очищенная строка для подстановки в текст окна.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Param {
    Num(i64),
    Text(String),
}

/// Одна строка экрана — результат одной проверки.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckRow {
    pub id: &'static str,
    pub group: Group,
    pub status: Status,
    pub severity: Option<Level>,
    pub not_checked_reason: Option<Reason>,
    /// Уже очищенные строки (≤300 знаков), показываются как цитата сервера.
    pub evidence: Vec<String>,
    /// Команда из постоянного шаблона: только показать и скопировать.
    pub fix: Option<String>,
    pub qualifiers: Vec<&'static str>,
    pub params: BTreeMap<String, Param>,
}

/// Сколько строк `evidence` уходит в одну проверку.
pub const EVIDENCE_LINES: usize = 10;

pub fn group_of(id: &str) -> Group {
    match id.as_bytes().first() {
        Some(b'A') => Group::Ssh,
        Some(b'B') => Group::Accounts,
        Some(b'C') => Group::Updates,
        Some(b'D') => Group::Kernel,
        Some(b'E') => Group::Network,
        _ => Group::Other,
    }
}

impl CheckRow {
    fn base(id: &'static str, status: Status) -> Self {
        CheckRow {
            id,
            group: group_of(id),
            status,
            severity: None,
            not_checked_reason: None,
            evidence: Vec::new(),
            fix: None,
            qualifiers: Vec::new(),
            params: BTreeMap::new(),
        }
    }

    pub fn passed(id: &'static str) -> Self {
        Self::base(id, Status::Passed)
    }

    pub fn unsupported(id: &'static str) -> Self {
        Self::base(id, Status::Unsupported)
    }

    pub fn not_checked(id: &'static str, reason: Reason) -> Self {
        let mut row = Self::base(id, Status::NotChecked);
        row.not_checked_reason = Some(reason);
        row
    }

    pub fn finding(id: &'static str, level: Level) -> Self {
        let mut row = Self::base(id, Status::Finding);
        row.severity = Some(level);
        row
    }

    pub fn fix(mut self, command: impl Into<String>) -> Self {
        self.fix = Some(command.into());
        self
    }

    pub fn qual(mut self, qualifier: &'static str) -> Self {
        if !self.qualifiers.contains(&qualifier) {
            self.qualifiers.push(qualifier);
        }
        self
    }

    pub fn num(mut self, key: &str, value: i64) -> Self {
        self.params.insert(key.to_string(), Param::Num(value));
        self
    }

    pub fn text(mut self, key: &str, value: &str) -> Self {
        self.params
            .insert(key.to_string(), Param::Text(text::clean(value)));
        self
    }

    /// Добавить строку цитаты: очищается здесь, число строк ограничено.
    pub fn quote(mut self, line: &str) -> Self {
        if self.evidence.len() < EVIDENCE_LINES {
            self.evidence.push(text::clean(line));
        }
        self
    }

    pub fn level(&self) -> Option<Level> {
        self.severity
    }
}

/// Все проверки первой версии: идентификатор и порядок на экране.
pub const ALL_CHECKS: &[&str] = &[
    "A1", "A2", "A3", "A6", "A7", "A9", "B1", "B3", "B7", "B8", "B9", "C1", "C2", "C3", "C4", "C5",
    "C6", "D1", "D2", "D4", "D6", "D7", "D8", "E1", "E2", "E3", "E5", "E6", "G1", "G2",
];

/// Как закончился аудит, если не до конца.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stopped {
    Cancelled,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Distro {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Counts {
    pub critical: u32,
    pub high: u32,
    pub medium: u32,
    pub low: u32,
}

/// Итог аудита; то, что окно показывает и что хранится как «последний»
/// (в виде JSON-текста: `&'static str` из строк не восстановить).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditReport {
    pub audit_id: String,
    pub host_id: i64,
    pub started_at: i64,
    pub finished_at: i64,
    /// Адрес и пользователь, под которыми шёл аудит (по записи хоста на тот момент).
    pub address: Option<String>,
    pub user: Option<String>,
    pub root: Option<bool>,
    pub distro: Option<Distro>,
    pub stopped: Option<Stopped>,
    pub error: Option<String>,
    pub counts: Counts,
    pub checks: Vec<CheckRow>,
}

pub fn count(rows: &[CheckRow]) -> Counts {
    let mut counts = Counts::default();
    for row in rows.iter().filter(|r| r.status == Status::Finding) {
        match row.severity {
            Some(Level::Critical) => counts.critical += 1,
            Some(Level::High) => counts.high += 1,
            Some(Level::Medium) => counts.medium += 1,
            Some(Level::Low) => counts.low += 1,
            _ => {}
        }
    }
    counts
}

/// Предел размера итога, который хранится (и мог бы уйти в синхронизацию).
pub const REPORT_MAX_BYTES: usize = 64 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_findings_are_not_counted() {
        let rows = vec![
            CheckRow::finding("A1", Level::High),
            CheckRow::finding("D8", Level::Info),
            CheckRow::passed("A2"),
        ];
        let counts = count(&rows);
        assert_eq!((counts.high, counts.low), (1, 0));
    }

    #[test]
    fn a_row_keeps_at_most_ten_cleaned_quotes() {
        let mut row = CheckRow::finding("B1", Level::High);
        for n in 0..30 {
            row = row.quote(&format!("name{n}\u{202e}"));
        }
        assert_eq!(row.evidence.len(), EVIDENCE_LINES);
        assert!(row.evidence.iter().all(|l| !l.contains('\u{202e}')));
    }
}
