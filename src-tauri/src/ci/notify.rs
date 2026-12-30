//! Уведомления о законченных запусках (#183): чистая логика без сети и окна.
//!
//! Уведомляем только о запусках, которые сами видели идущими: запуск, уже
//! законченный к первому опросу, — вчерашние новости, а не событие.

use super::model::{CiRun, RunStatus};
use std::collections::{HashMap, HashSet};

/// Настройка `notify.ci`.
pub const SETTING_KEY: &str = "notify.ci";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Failures,
    All,
}

/// Нет записи или незнакомое значение — «только провалы».
pub fn mode_of(value: Option<&str>) -> Mode {
    match value {
        Some("off") => Mode::Off,
        Some("all") => Mode::All,
        _ => Mode::Failures,
    }
}

/// Нужно ли уведомить о запуске, закончившемся таким состоянием.
pub fn wanted(mode: Mode, status: RunStatus) -> bool {
    match mode {
        Mode::Off => false,
        Mode::Failures => status == RunStatus::Failed,
        Mode::All => matches!(
            status,
            RunStatus::Success | RunStatus::Failed | RunStatus::Cancelled
        ),
    }
}

fn is_active(status: RunStatus) -> bool {
    matches!(status, RunStatus::Queued | RunStatus::Running)
}

/// Какие запуски какой связи мы видели идущими.
#[derive(Default)]
pub struct Tracker {
    active: HashMap<i64, HashSet<String>>,
}

impl Tracker {
    /// Свежий список запусков связи → состояния тех, что видели идущими, а
    /// теперь закончились. Запуск, пропавший из списка, молча забывается.
    pub fn observe(&mut self, link_id: i64, runs: &[CiRun]) -> Vec<RunStatus> {
        let before = self.active.remove(&link_id).unwrap_or_default();
        let finished = runs
            .iter()
            .filter(|r| r.fork.is_none())
            .filter(|r| {
                before.contains(&r.id) && !is_active(r.status) && r.status != RunStatus::Manual
            })
            .map(|r| r.status)
            .collect();
        // Ждущий решения запуск остаётся «виденным идущим»: закончится позже.
        let now: HashSet<String> = runs
            .iter()
            .filter(|r| r.fork.is_none())
            .filter(|r| is_active(r.status) || r.status == RunStatus::Manual)
            .map(|r| r.id.clone())
            .collect();
        if !now.is_empty() {
            self.active.insert(link_id, now);
        }
        finished
    }

    pub fn forget(&mut self, link_id: i64) {
        self.active.remove(&link_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, status: RunStatus) -> CiRun {
        CiRun {
            id: id.into(),
            number: None,
            name: "n".into(),
            status,
            branch: "main".into(),
            sha: "abc".into(),
            title: "t".into(),
            actor: "a".into(),
            started_at: None,
            finished_at: None,
            url: None,
            fork: None,
        }
    }

    #[test]
    fn only_runs_seen_running_are_reported_once() {
        let mut t = Tracker::default();
        // Законченный к первому опросу запуск — не событие.
        assert!(t.observe(1, &[run("1", RunStatus::Failed)]).is_empty());
        assert!(t.observe(1, &[run("2", RunStatus::Running)]).is_empty());
        assert_eq!(
            t.observe(
                1,
                &[run("2", RunStatus::Failed), run("1", RunStatus::Failed)]
            ),
            [RunStatus::Failed]
        );
        // Второй раз о том же — нет.
        assert!(t.observe(1, &[run("2", RunStatus::Failed)]).is_empty());
    }

    #[test]
    fn a_run_waiting_for_approval_is_not_finished() {
        let mut t = Tracker::default();
        t.observe(1, &[run("1", RunStatus::Queued)]);
        assert!(t.observe(1, &[run("1", RunStatus::Manual)]).is_empty());
        assert_eq!(
            t.observe(1, &[run("1", RunStatus::Success)]),
            [RunStatus::Success]
        );
    }

    #[test]
    fn links_are_tracked_apart_and_vanished_runs_are_forgotten() {
        let mut t = Tracker::default();
        t.observe(1, &[run("1", RunStatus::Running)]);
        assert!(t.observe(2, &[run("1", RunStatus::Failed)]).is_empty());
        assert!(t.observe(1, &[]).is_empty());
        assert!(t.observe(1, &[run("1", RunStatus::Failed)]).is_empty());
    }

    #[test]
    fn the_mode_decides_what_is_worth_a_notification() {
        assert_eq!(mode_of(None), Mode::Failures);
        assert_eq!(mode_of(Some("off")), Mode::Off);
        assert_eq!(mode_of(Some("all")), Mode::All);
        assert_eq!(mode_of(Some("мусор")), Mode::Failures);
        assert!(wanted(Mode::Failures, RunStatus::Failed));
        assert!(!wanted(Mode::Failures, RunStatus::Success));
        assert!(wanted(Mode::All, RunStatus::Success));
        assert!(wanted(Mode::All, RunStatus::Cancelled));
        assert!(!wanted(Mode::All, RunStatus::Skipped));
        assert!(!wanted(Mode::Off, RunStatus::Failed));
    }
}
