//! Предупреждение при выходе: «это прервётся, закрыть?».
//!
//! Решает ядро, окно только спрашивает. Нажали крестик — ядро считает, что
//! прервётся: нечего терять — программа закрывается сразу, иначе закрытие
//! задерживается и окну уходит [`EVENT`]. Состояние каждый раз собирается
//! заново: копия, сделанная заранее, отстала бы от дела.
//!
//! Закрыть программу можно всегда. Вид, показав вопрос, отвечает
//! `exit_shown`; не ответил за [`ANSWER_LIMIT`] (завис, не загрузился) —
//! следующее нажатие закрывает без вопроса.
//!
//! Не задерживаются: завершение работы и выход из системы, перезапуск после
//! обновления. Как это устроено на каждой системе и чего перехватить нельзя —
//! `docs/01-architecture/exit-guard.md`, там же контракт с окном.

use crate::master::MasterKeyring;
use crate::protect::run::IfGone;
use crate::AppState;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::{info, warn};

/// Событие окну: спроси человека. Внутри — [`ExitState`].
pub const EVENT: &str = "app://exit_requested";

/// `"true"` — не спрашивать, когда прервутся только SSH-сессии.
pub const KEY_SKIP_TERMINALS: &str = "exit.skip_terminals_only";

/// Сколько ждём от вида ответа, что вопрос показан.
const ANSWER_LIMIT: Duration = Duration::from_secs(3);

// ───────────────────────────── что прервётся ─────────────────────────────

/// Что прервётся, если закрыть сейчас. Только числа и имена серверов: ни
/// команд, ни путей, ни замыслов агента.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitState {
    /// Задачи агента, которые выполняются.
    pub agent: Vec<AgentWork>,
    /// Подтверждённые задачи агента, ждущие очереди, по всем серверам.
    pub agent_queue: usize,
    /// Планы агента, ждущие ответа человека.
    pub plans_waiting: usize,
    /// Идущие передачи файлов. О ждущих в очереди окна ядро не знает.
    pub transfers: usize,
    /// Общий процент; `None` — размер хотя бы одной передачи неизвестен.
    pub transfers_percent: Option<u8>,
    pub checks: Vec<RunningCheck>,
    /// SSH-сессии во вкладках. Не в счёт: соединения только для файлов (терять
    /// на них можно лишь передачу) и открытые агентом для своих команд — его
    /// работа названа отдельно, а без неё соединение просто простаивает.
    pub sessions: usize,
    pub forwards: usize,
    /// Идущие записи сессий.
    pub recordings: usize,
    /// Правки файлов в своём редакторе, не дошедшие до сервера.
    pub file_edits: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWork {
    pub host_id: i64,
    /// Пусто — записи сервера уже нет или хранилище заперто.
    pub host: String,
    /// Какой шаг идёт (с 1). `None` вместе с `total` — шагов нет или ещё не начаты.
    pub step: Option<usize>,
    pub total: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckKind {
    /// Прогон «Защиты».
    Protect,
    /// Обновление пакетов по находке ленты.
    FeedFix,
    /// Проверка сервера.
    Audit,
    /// «Следы» и «Атаки на сервер» по кнопке.
    Traces,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningCheck {
    pub host_id: i64,
    pub host: String,
    pub kind: CheckKind,
    /// Только у прогона «Защиты»; `None` — сказать нельзя.
    pub rollback: Option<Rollback>,
    /// Через сколько секунд сервер вернёт прежнее: только при `Armed`.
    pub rollback_secs: Option<u32>,
}

/// Что станет с начатым прогоном «Защиты», если закрыть программу.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Rollback {
    /// Настройки ещё не трогали.
    Before,
    /// Таймер возврата взведён: сервер вернёт прежнее сам.
    Armed,
    /// Таймер снят, наш файл на месте: сделанное останется.
    Released,
    /// Таймера у прогона нет: само ничего не вернётся.
    None,
}

fn rollback_of(state: IfGone) -> (Option<Rollback>, Option<u32>) {
    match state {
        IfGone::Untouched => (Some(Rollback::Before), None),
        IfGone::WillReturn { seconds } => (Some(Rollback::Armed), Some(seconds)),
        IfGone::Stays => (Some(Rollback::Released), None),
        IfGone::NoTimer => (Some(Rollback::None), None),
        IfGone::InDoubt => (None, None),
    }
}

impl ExitState {
    /// Спрашивать ли человека. `skip_terminals` — он просил не спрашивать, когда
    /// открыты только сессии.
    fn needs_question(&self, skip_terminals: bool) -> bool {
        let only_sessions = ExitState {
            sessions: self.sessions,
            ..Default::default()
        };
        if *self == only_sessions {
            self.sessions > 0 && !skip_terminals
        } else {
            true
        }
    }
}

/// Имена серверов по номерам. Хранилище заперто — имён нет: вопрос о выходе
/// видит и тот, кто мастер-пароля не знает.
async fn host_names(db: &sqlx::SqlitePool, master: &MasterKeyring) -> HashMap<i64, String> {
    // Не узнали, включён ли пароль, — считаем, что включён.
    let guarded = MasterKeyring::is_enabled(db).await.unwrap_or(true);
    if guarded && !master.is_unlocked().await {
        return HashMap::new();
    }
    match sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM hosts")
        .fetch_all(db)
        .await
    {
        Ok(rows) => rows.into_iter().collect(),
        Err(e) => {
            // Вопрос важнее имён: спросим без них.
            warn!(target: "exit", "имена серверов не прочитаны: {e}");
            HashMap::new()
        }
    }
}

/// Сколько открытых сессий, у которых есть вкладка.
fn open_tabs(sessions: &[crate::ssh::manager::SessionSnapshot]) -> usize {
    sessions
        .iter()
        .filter(|s| s.status.is_open() && !s.background)
        .count()
}

async fn collect(state: &AppState) -> ExitState {
    let names = host_names(&state.db, &state.master).await;
    let name = |id: i64| names.get(&id).cloned().unwrap_or_default();

    let (running, agent_queue) = state.queue.work();
    let agent = running
        .into_iter()
        .map(|w| AgentWork {
            host_id: w.host_id,
            host: name(w.host_id),
            step: w.at.map(|(step, _)| step),
            total: w.at.map(|(_, total)| total),
        })
        .collect();

    let checks = crate::commands::protect::running()
        .into_iter()
        .chain(
            crate::commands::audit::running_hosts()
                .into_iter()
                .map(|id| (id, CheckKind::Audit, None)),
        )
        .chain(
            crate::commands::traces::running_hosts()
                .into_iter()
                .map(|id| (id, CheckKind::Traces, None)),
        )
        .map(|(host_id, kind, if_gone)| {
            let (rollback, rollback_secs) = if_gone.map_or((None, None), rollback_of);
            RunningCheck {
                host_id,
                host: name(host_id),
                kind,
                rollback,
                rollback_secs,
            }
        })
        .collect();

    let (transfers, transfers_percent) = state.transfers.running().await;
    ExitState {
        agent,
        agent_queue,
        plans_waiting: state.plans.count().await,
        transfers,
        transfers_percent,
        checks,
        sessions: open_tabs(&state.ssh.snapshot().await),
        forwards: state.forwards.snapshot().await.len(),
        recordings: crate::recording::running_sessions().len(),
        file_edits: state
            .edits
            .list()
            .await
            .iter()
            .filter(|e| e.state.is_unsent())
            .count(),
    }
}

// ───────────────────────────── нажатия ─────────────────────────────

/// Что делать с нажатием крестика.
#[derive(Debug, PartialEq, Eq)]
enum Press {
    /// Посчитать, что прервётся, и спросить.
    Ask,
    /// Вопрос только что задан, вид ещё может ответить.
    Wait,
    /// Вид не отвечает: закрыть.
    Close,
}

/// Заданный вопрос, о показе которого вид ещё не сказал.
struct Gate {
    unanswered: Option<Instant>,
}

impl Gate {
    const fn new() -> Self {
        Self { unanswered: None }
    }

    fn press(&mut self, now: Instant) -> Press {
        match self.unanswered {
            None => {
                self.unanswered = Some(now);
                Press::Ask
            }
            Some(asked) if now.saturating_duration_since(asked) >= ANSWER_LIMIT => Press::Close,
            Some(_) => Press::Wait,
        }
    }

    fn shown(&mut self) {
        self.unanswered = None;
    }
}

static GATE: Mutex<Gate> = Mutex::new(Gate::new());

fn gate() -> std::sync::MutexGuard<'static, Gate> {
    // Отравленный замок не повод не дать закрыть программу.
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Человек закрывает окно. `true` — закрытие надо задержать: программа выйдет
/// сама, если терять нечего, или спросит.
///
/// Зовётся на главном потоке, поэтому сама ничего не ждёт.
pub fn hold(app: &AppHandle) -> bool {
    // База не открылась: ни сессий, ни задач нет, а окно показывает отказ.
    if app.try_state::<AppState>().is_none() {
        return false;
    }
    match gate().press(Instant::now()) {
        Press::Wait => return true,
        Press::Close => {
            warn!(target: "exit", "окно не ответило на вопрос о выходе: закрываемся без него");
            return false;
        }
        Press::Ask => {}
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move { ask(&app).await });
    true
}

/// ⌘Q и «Quit» в меню macOS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn quit(app: &AppHandle) {
    if !hold(app) {
        app.exit(0);
    }
}

async fn ask(app: &AppHandle) {
    let state = app.state::<AppState>();
    let now = collect(&state).await;
    if !now.needs_question(skip_terminals(&state.db).await) {
        info!(target: "exit", "прерывать нечего: выходим");
        app.exit(0);
        return;
    }
    if session_ending().await {
        info!(target: "exit", "завершается сеанс системы: выходим без вопроса");
        app.exit(0);
        return;
    }
    // ⌘Q и «Закрыть» в панели задач приходят и свёрнутому окну: вопрос в нём
    // никто не увидел бы.
    let focused = app
        .get_webview_window("main")
        .is_some_and(|w| w.is_focused().unwrap_or(false));
    if !focused {
        crate::raise::raise(app, None);
    }
    if let Err(e) = app.emit(EVENT, &now) {
        // Ответа не будет, и следующее нажатие закроет программу.
        warn!(target: "exit", "вопрос о выходе не дошёл до окна: {e}");
    }
}

async fn skip_terminals(db: &sqlx::SqlitePool) -> bool {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
        .bind(KEY_SKIP_TERMINALS)
        .fetch_optional(db)
        .await
        .unwrap_or_else(|e| {
            warn!(target: "exit", "настройка не прочитана, спросим: {e}");
            None
        })
        .as_deref()
        == Some("true")
}

/// Закрывает ли окна сама система, завершая сеанс.
///
/// Нужно одной KDE Plasma на Wayland: при выходе из системы она шлёт окнам такое
/// же закрытие, как крестик, и наш вопрос остановил бы выход. GNOME окон не
/// закрывает, Windows и macOS завершают программу другим путём.
#[cfg(target_os = "linux")]
async fn session_ending() -> bool {
    let asked = tokio::task::spawn_blocking(|| {
        let bus = crate::notify_actions::linux::session_bus()?;
        let reply = bus
            .call_method(
                Some("org.kde.ksmserver"),
                "/KSMServer",
                Some("org.kde.KSMServerInterface"),
                "isShuttingDown",
                &(),
            )
            .ok()?;
        reply.body().deserialize::<bool>().ok()
    });
    matches!(
        tokio::time::timeout(Duration::from_millis(700), asked).await,
        Ok(Ok(Some(true)))
    )
}

#[cfg(not(target_os = "linux"))]
async fn session_ending() -> bool {
    false
}

// ───────────────────────────── для окна ─────────────────────────────

/// Что прервётся, если закрыть сейчас: окно вопроса обновляет им список.
#[tauri::command]
pub async fn exit_state(state: State<'_, AppState>) -> Result<ExitState, String> {
    Ok(collect(&state).await)
}

/// Вопрос на экране. Зовётся на каждое событие, и когда он уже был открыт.
#[tauri::command]
pub fn exit_shown() {
    gate().shown();
}

/// «Закрыть всё равно»: обычное завершение, как раньше по крестику.
///
/// Сначала закрываются планы и очередь агента: пока программа прощается с
/// серверами, ни один план не должен пройти подтверждением (ни из окна, ни из
/// уведомления), а ждущая задача — начаться.
#[tauri::command]
pub async fn exit_confirm(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    info!(target: "exit", "человек подтвердил выход");
    state.plans.close().await;
    state.queue.close();
    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_does_not_answer_can_still_be_closed() {
        let start = Instant::now();
        let mut gate = Gate::new();
        assert_eq!(gate.press(start), Press::Ask);
        // Двойной щелчок по крестику выходом не считается.
        assert_eq!(gate.press(start + Duration::from_millis(300)), Press::Wait);
        assert_eq!(gate.press(start + ANSWER_LIMIT), Press::Close);
        // И дальше не передумывает.
        assert_eq!(gate.press(start + ANSWER_LIMIT * 2), Press::Close);
    }

    #[test]
    fn a_shown_question_is_asked_again_and_never_closes_by_itself() {
        let start = Instant::now();
        let mut gate = Gate::new();
        assert_eq!(gate.press(start), Press::Ask);
        gate.shown();
        // Вопрос висит давно, крестик нажали снова: это не выход.
        let later = start + ANSWER_LIMIT * 10;
        assert_eq!(gate.press(later), Press::Ask);
        // Но если вид завис уже с открытым вопросом, выход остаётся.
        assert_eq!(gate.press(later + ANSWER_LIMIT), Press::Close);
    }

    #[tokio::test]
    async fn a_locked_vault_gives_no_server_names() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::MIGRATOR.run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES ('web', '192.0.2.1', 22, 'root', 'agent', 's1')",
        )
        .execute(&db)
        .await
        .unwrap();
        let master = MasterKeyring::new();

        // Мастер-пароля нет: имена видны.
        assert_eq!(host_names(&db, &master).await.len(), 1);

        master.enable(&db, "пароль-мастер-12").await.unwrap();
        master.lock().await;
        assert!(host_names(&db, &master).await.is_empty());

        master.unlock(&db, "пароль-мастер-12", None).await.unwrap();
        assert_eq!(host_names(&db, &master).await.len(), 1);
    }

    #[test]
    fn nothing_to_lose_means_no_question() {
        assert!(!ExitState::default().needs_question(false));
        assert!(!ExitState::default().needs_question(true));
    }

    #[test]
    fn idle_connections_of_the_agent_are_not_counted() {
        use crate::ssh::{manager::SessionSnapshot, session::SessionStatus};
        let session = |status, background| SessionSnapshot {
            session_id: uuid::Uuid::new_v4(),
            host_id: 1,
            status,
            background,
        };
        let agent = session(SessionStatus::Connected, true);
        assert_eq!(open_tabs(&[agent.clone(), agent.clone()]), 0);
        assert_eq!(
            open_tabs(&[agent, session(SessionStatus::Connected, false)]),
            1
        );
    }

    #[test]
    fn the_setting_covers_sessions_and_nothing_else() {
        let sessions = ExitState {
            sessions: 2,
            ..Default::default()
        };
        assert!(sessions.needs_question(false));
        assert!(!sessions.needs_question(true));

        let work = AgentWork {
            host_id: 1,
            host: "a".into(),
            step: None,
            total: None,
        };
        let check = RunningCheck {
            host_id: 1,
            host: "a".into(),
            kind: CheckKind::Audit,
            rollback: None,
            rollback_secs: None,
        };
        // Каждая другая причина спрашивает при любой настройке.
        for other in [
            ExitState {
                agent: vec![work],
                ..sessions.clone()
            },
            ExitState {
                agent_queue: 1,
                ..sessions.clone()
            },
            ExitState {
                plans_waiting: 1,
                ..sessions.clone()
            },
            ExitState {
                transfers: 1,
                ..sessions.clone()
            },
            ExitState {
                checks: vec![check],
                ..sessions.clone()
            },
            ExitState {
                forwards: 1,
                ..sessions.clone()
            },
            ExitState {
                recordings: 1,
                ..sessions.clone()
            },
            ExitState {
                file_edits: 1,
                ..sessions.clone()
            },
            ExitState {
                recordings: 1,
                ..Default::default()
            },
        ] {
            assert!(other.needs_question(true), "{other:?}");
        }
    }

    /// Имена полей — контракт с `src/api/exit.ts`.
    #[test]
    fn the_window_gets_the_agreed_fields() {
        let state = ExitState {
            agent: vec![AgentWork {
                host_id: 7,
                host: "web".into(),
                step: Some(2),
                total: Some(5),
            }],
            checks: vec![RunningCheck {
                host_id: 7,
                host: "web".into(),
                kind: CheckKind::Protect,
                rollback: Some(Rollback::Armed),
                rollback_secs: Some(212),
            }],
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&state).unwrap(),
            serde_json::json!({
                "agent": [{"hostId": 7, "host": "web", "step": 2, "total": 5}],
                "agentQueue": 0,
                "plansWaiting": 0,
                "transfers": 0,
                "transfersPercent": null,
                "checks": [{
                    "hostId": 7,
                    "host": "web",
                    "kind": "protect",
                    "rollback": "armed",
                    "rollbackSecs": 212,
                }],
                "sessions": 0,
                "forwards": 0,
                "recordings": 0,
                "fileEdits": 0,
            })
        );
        let kinds = [CheckKind::FeedFix, CheckKind::Audit, CheckKind::Traces];
        assert_eq!(
            serde_json::to_value(kinds).unwrap(),
            serde_json::json!(["feedFix", "audit", "traces"])
        );
    }

    #[test]
    fn a_return_is_promised_only_while_the_timer_is_armed() {
        let words = |state| {
            let (word, secs) = rollback_of(state);
            serde_json::json!([word, secs])
        };
        assert_eq!(
            words(IfGone::Untouched),
            serde_json::json!(["before", null])
        );
        assert_eq!(
            words(IfGone::WillReturn { seconds: 40 }),
            serde_json::json!(["armed", 40])
        );
        assert_eq!(words(IfGone::Stays), serde_json::json!(["released", null]));
        assert_eq!(words(IfGone::NoTimer), serde_json::json!(["none", null]));
        assert_eq!(words(IfGone::InDoubt), serde_json::json!([null, null]));
    }
}
