//! Аудит сервера (#280): запуск, отмена, последний итог.
//!
//! Команды идут закрытым списком (`audit::probes`) мимо разбора
//! `agent/safety.rs`: аудит запускает человек кнопкой. Агенту (MCP) запуск
//! не отдаётся.

use crate::audit::runner::{self, ExecFailure, ExecFuture, ExecRaw, Executor};
use crate::audit::{self, AuditReport, CheckRow};
use crate::errors::codes;
use crate::ssh::session::{ExecLimit, SessionCmd, SessionStatus};
use crate::AppState;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

pub const AUDIT_PROGRESS_EVENT: &str = "audit://progress";
pub const AUDIT_FINISHED_EVENT: &str = "audit://finished";

struct Running {
    host_id: i64,
    cancel: watch::Sender<bool>,
}

fn registry() -> &'static Mutex<HashMap<String, Running>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Running>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Серверы, которые проверяются сейчас.
pub(crate) fn running_hosts() -> Vec<i64> {
    registry()
        .lock()
        .map(|map| map.values().map(|r| r.host_id).collect())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressPayload {
    audit_id: String,
    host_id: i64,
    done: usize,
    total: usize,
    current: Option<&'static str>,
    checks: Vec<CheckRow>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FinishedPayload {
    audit_id: String,
    host_id: i64,
    report: AuditReport,
}

/// Исполнитель команд по SSH-сессии.
pub(crate) struct SshExecutor {
    pub(crate) app: AppHandle,
    pub(crate) session: Uuid,
}

impl Executor for SshExecutor {
    fn exec(&self, command: String, limit: Duration) -> ExecFuture<'_> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            let (tx, rx) = oneshot::channel();
            let sent = state
                .ssh
                .send_cmd(
                    self.session,
                    SessionCmd::Exec {
                        command,
                        limit: ExecLimit::Fail(limit),
                        responder: tx,
                    },
                )
                .await;
            if let Err(e) = sent {
                tracing::warn!(target: "audit", "сессия недоступна: {e}");
                return Err(ExecFailure::Gone(codes::AUDIT_SESSION_LOST.to_string()));
            }
            match rx.await {
                Ok(Ok(result)) => Ok(ExecRaw {
                    stdout: result.stdout,
                    truncated: result.truncated,
                    exit_code: result.exit_code,
                }),
                Ok(Err(code)) if code == codes::SSH_COMMAND_TIMEOUT => Err(ExecFailure::Timeout),
                // Не открылся канал и прочее: повтор по одному решает раннер.
                Ok(Err(_)) => Err(ExecFailure::Refused),
                Err(_) => Err(ExecFailure::Gone(codes::AUDIT_SESSION_LOST.to_string())),
            }
        })
    }
}

fn last_key(host_id: i64) -> String {
    format!("audit.last.{host_id}")
}

async fn save_last(app: &AppHandle, report: &AuditReport) {
    // Остановленный прогон не затирает прошлый полный итог: человек остановил
    // его, а прежний результат ему ещё нужен.
    if report.stopped.is_some() && previous_is_complete(app, report.host_id).await {
        return;
    }
    // Неудачный прогон (не подключились, пропала сессия до первых данных) не
    // затирает прошлый итог.
    if report.error.is_some() && report.checks.iter().all(|c| c.not_checked_reason.is_some()) {
        return;
    }
    // Итог, где ни одна проверка не выполнена, ничего не говорит о сервере:
    // пустой отчёт вытеснил бы прежний полный — в том числе у остановленного
    // человеком прогона, у которого предыдущего итога ещё не было.
    if report.checks.iter().all(|c| c.not_checked_reason.is_some()) {
        return;
    }
    let mut text = match serde_json::to_string(report) {
        Ok(text) => text,
        Err(e) => {
            tracing::warn!(target: "audit", "итог не сериализуется: {e}");
            return;
        }
    };
    if text.len() > audit::REPORT_MAX_BYTES {
        // Слишком большой итог: цитаты отбрасываются, сами строки остаются.
        let mut slim = report.clone();
        for row in &mut slim.checks {
            row.evidence.clear();
        }
        text = serde_json::to_string(&slim).unwrap_or_default();
        if text.len() > audit::REPORT_MAX_BYTES {
            return;
        }
    }
    let state = app.state::<AppState>();
    if let Err(e) = sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(last_key(report.host_id))
    .bind(&text)
    .execute(&state.db)
    .await
    {
        tracing::warn!(target: "audit", "итог не сохранён: {e}");
    }
}

/// Адрес и пользователь хоста на момент аудита.
async fn host_identity(app: &AppHandle, host_id: i64) -> (Option<String>, Option<String>) {
    let state = app.state::<AppState>();
    let row: Option<(String, i64, String)> =
        sqlx::query_as("SELECT hostname, port, username FROM hosts WHERE id = ?1")
            .bind(host_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    match row {
        Some((hostname, port, user)) => (Some(format!("{hostname}:{port}")), Some(user)),
        None => (None, None),
    }
}

/// Прошлый итог этого хоста есть и дошёл до конца (не остановлен, без ошибки).
async fn previous_is_complete(app: &AppHandle, host_id: i64) -> bool {
    let state = app.state::<AppState>();
    let text: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(last_key(host_id))
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    text.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v["stopped"].is_null() && v["error"].is_null())
}

/// Почему не дождались своего соединения.
pub(crate) enum WaitFailed {
    Cancelled,
    Failed(String),
}

/// Ждать, пока своё соединение аудита станет `Connected`, и только потом
/// пускать срок. Отказ входа и закрытие до этого отдаются своей причиной из
/// журнала подключений, а не как «пропало соединение». Окно может долго ждать
/// человека (пароль, ключ сервера) — срок отдельный и большой. Остановка
/// человеком прерывает ожидание. При любом отказе соединение закрывается.
pub(crate) async fn wait_connected(
    app: &AppHandle,
    session: Uuid,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), WaitFailed> {
    const WAIT: Duration = Duration::from_secs(180);
    let deadline = tokio::time::Instant::now() + WAIT;
    let result = loop {
        if *cancel.borrow() {
            break Err(WaitFailed::Cancelled);
        }
        let state = app.state::<AppState>();
        match state.ssh.lookup(session).await {
            Some(info) if matches!(info.status, SessionStatus::Connected) => break Ok(()),
            Some(info) if !matches!(info.status, SessionStatus::Failed | SessionStatus::Closed) => {
                if tokio::time::Instant::now() >= deadline {
                    break Err(WaitFailed::Failed(codes::AUDIT_NOT_CONNECTED.to_string()));
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                    // Отправитель пропал — ждать больше некого: считаем остановкой.
                    changed = cancel.changed() => {
                        if changed.is_err() {
                            break Err(WaitFailed::Cancelled);
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        // Сессия закончилась, не став рабочей: причина лежит в журнале.
        let reason: Option<String> = sqlx::query_scalar(
            "SELECT error FROM connection_log WHERE session_id = ?1 AND error IS NOT NULL",
        )
        .bind(session.to_string())
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
        break Err(WaitFailed::Failed(
            reason
                .filter(|r| r.starts_with("errors."))
                .unwrap_or_else(|| codes::AUDIT_SESSION_LOST.to_string()),
        ));
    };
    if result.is_err() {
        // Соединение, которое мы открыли, не остаётся висеть: ждущие вопросы о
        // ключе и коде получают «нет», иначе окно с ними не закрылось бы.
        let ssh = &app.state::<AppState>().ssh;
        ssh.cancel_prompts(session).await;
        let _ = ssh.send_cmd(session, SessionCmd::Disconnect).await;
    }
    result
}

fn build_report(
    audit_id: &str,
    host_id: i64,
    started_at: i64,
    outcome: &runner::Outcome,
    error: Option<String>,
    who: (Option<String>, Option<String>),
) -> AuditReport {
    let mut rows = runner::evaluate(&outcome.collected);
    // Остановленный или оборвавшийся прогон: что не успели, показывается как
    // «не проверено», а не пропадает из списка.
    if outcome.stopped.is_some() || outcome.error.is_some() || error.is_some() {
        for id in audit::ALL_CHECKS {
            if !rows.iter().any(|r| r.id == *id) {
                rows.push(CheckRow::not_checked(*id, audit::Reason::NotRun));
            }
        }
    }
    AuditReport {
        audit_id: audit_id.to_string(),
        host_id,
        address: who.0,
        user: who.1,
        started_at,
        finished_at: chrono::Utc::now().timestamp(),
        root: outcome.collected.root(),
        distro: audit::updates::support_of(&outcome.collected).map(|(d, _)| d),
        stopped: outcome.stopped,
        error: error.or_else(|| outcome.error.clone()),
        counts: audit::count(&rows),
        checks: rows,
    }
}

fn empty_report(
    audit_id: &str,
    host_id: i64,
    started_at: i64,
    error: Option<String>,
    stopped: Option<audit::Stopped>,
    who: (Option<String>, Option<String>),
) -> AuditReport {
    AuditReport {
        audit_id: audit_id.to_string(),
        host_id,
        address: who.0,
        user: who.1,
        started_at,
        finished_at: chrono::Utc::now().timestamp(),
        root: None,
        distro: None,
        stopped,
        error,
        counts: audit::Counts::default(),
        checks: Vec::new(),
    }
}

async fn run_audit(
    app: AppHandle,
    audit_id: String,
    host_id: i64,
    mut cancel: watch::Receiver<bool>,
) -> AuditReport {
    let started_at = chrono::Utc::now().timestamp();
    let mut who = host_identity(&app, host_id).await;

    // Сессия: открытая этого хоста или своя, без вкладки (как у экрана SFTP).
    let state = app.state::<AppState>();
    let existing = state
        .ssh
        .snapshot()
        .await
        .into_iter()
        .find(|s| s.host_id == host_id && matches!(s.status, SessionStatus::Connected));
    let (session, opened_here) = match existing {
        Some(s) => (s.session_id, false),
        None => {
            match crate::commands::ssh::sftp_connect(app.state::<AppState>(), app.clone(), host_id, None)
                .await
            {
                Ok(response) => {
                    match wait_connected(&app, response.session_id, &mut cancel).await {
                        Ok(()) => (response.session_id, true),
                        Err(WaitFailed::Cancelled) => {
                            return empty_report(
                                &audit_id,
                                host_id,
                                started_at,
                                None,
                                Some(audit::Stopped::Cancelled),
                                who,
                            )
                        }
                        Err(WaitFailed::Failed(code)) => {
                            return empty_report(
                                &audit_id,
                                host_id,
                                started_at,
                                Some(code),
                                None,
                                who,
                            )
                        }
                    }
                }
                Err(code) => {
                    return empty_report(&audit_id, host_id, started_at, Some(code), None, who)
                }
            }
        }
    };

    // Адрес и пользователь — те, с которыми сессия подключилась, а не те, что
    // в записи хоста сейчас: её могли поправить после подключения.
    if let Some(info) = app.state::<AppState>().ssh.lookup(session).await {
        who = (Some(info.address), Some(info.user));
    }
    let exec = Arc::new(SshExecutor {
        app: app.clone(),
        session,
    });
    let emit_app = app.clone();
    let emit_id = audit_id.clone();
    let outcome = runner::run(
        exec,
        cancel,
        runner::TOTAL_LIMIT,
        move |rows, done, current| {
            let payload = ProgressPayload {
                audit_id: emit_id.clone(),
                host_id,
                done,
                total: audit::ALL_CHECKS.len(),
                current,
                checks: rows,
            };
            if let Err(e) = emit_app.emit(AUDIT_PROGRESS_EVENT, &payload) {
                tracing::warn!(target: "audit", "событие хода не ушло: {e}");
            }
        },
    )
    .await;

    if opened_here {
        // Своё соединение закрываем: после аудита оно никому не нужно.
        let ssh = &app.state::<AppState>().ssh;
        ssh.cancel_prompts(session).await;
        let _ = ssh.send_cmd(session, SessionCmd::Disconnect).await;
    }
    build_report(&audit_id, host_id, started_at, &outcome, None, who)
}

/// Запустить аудит хоста. Возвращает идентификатор; ход и итог — событиями
/// `audit://progress` и `audit://finished`.
#[tauri::command]
pub async fn audit_start(app: AppHandle, host_id: i64) -> Result<String, String> {
    let audit_id = Uuid::new_v4().to_string();
    let (tx, rx) = watch::channel(false);
    {
        let mut running = registry()
            .lock()
            .map_err(|_| codes::UNEXPECTED.to_string())?;
        if running.values().any(|r| r.host_id == host_id) {
            return Err(codes::AUDIT_RUNNING.to_string());
        }
        running.insert(
            audit_id.clone(),
            Running {
                host_id,
                cancel: tx,
            },
        );
    }
    // Сервер занят человеком: задачи агента из очереди ждут конца прогона
    // (#318). Сам прогон в очереди не стоит и не ждёт; идущую задачу агента он
    // не останавливает и ей не мешает: аудит только читает.
    let hold = app
        .state::<AppState>()
        .queue
        .hold_audit(app.clone(), host_id);
    let id = audit_id.clone();
    tauri::async_runtime::spawn(async move {
        let report = run_audit(app.clone(), id.clone(), host_id, rx).await;
        drop(hold);
        if let Ok(mut running) = registry().lock() {
            running.remove(&id);
        }
        save_last(&app, &report).await;
        let payload = FinishedPayload {
            audit_id: id,
            host_id,
            report,
        };
        if let Err(e) = app.emit(AUDIT_FINISHED_EVENT, &payload) {
            tracing::warn!(target: "audit", "итог не ушёл в окно: {e}");
        }
    });
    Ok(audit_id)
}

/// Остановить аудит: показывается то, что успели. Неизвестный или уже
/// законченный — не ошибка.
#[tauri::command]
pub async fn audit_cancel(audit_id: String) -> Result<(), String> {
    let running = registry()
        .lock()
        .map_err(|_| codes::UNEXPECTED.to_string())?;
    if let Some(entry) = running.get(&audit_id) {
        // Нет получателей — аудит уже закончился.
        let _ = entry.cancel.send(true);
    }
    Ok(())
}

/// Последний итог аудита этого хоста, если был.
#[tauri::command]
pub async fn audit_last(
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<Option<serde_json::Value>, String> {
    let text: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(last_key(host_id))
        .fetch_optional(&state.db)
        .await
        .map_err(|e| crate::errors::opaque("audit", format!("{e}")))?;
    Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
}
