//! «Следы взлома» и «Атаки на сервер» (команды окна).
//!
//! Только чтение, постоянные скрипты из `crate::traces::script`. Агенту (MCP)
//! ничего из этого не отдаётся. Полная проверка идёт под sudo, пароль — только
//! на stdin (`sudo -k -S -p ""`) и не попадает ни в журнал, ни в ошибки.

use crate::audit::probes;
use crate::audit::runner::{ExecFailure, Executor};
use crate::commands::audit::{wait_connected, SshExecutor, WaitFailed};
use crate::commands::protect::{exec_script, verify_sudo_password, SudoMode};
use crate::errors::codes;
use crate::protect::run::{ExecError, StepOut};
use crate::ssh::session::{SessionStatus, SudoPassword};
use crate::traces::attacks::{self, Summary};
use crate::traces::diff::{self, Finding, Gone};
use crate::traces::parse;
use crate::traces::{self, script, store, Fail, Section};
use crate::AppState;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::watch;
use uuid::Uuid;

pub const TRACES_EVENT: &str = "traces://result";

/// Сверка при подключении — не чаще раза в 10 минут на сервер.
const AUTO_GAP: Duration = Duration::from_secs(10 * 60);
const TRACES_LIMIT: Duration = Duration::from_secs(10);
const FULL_LIMIT: Duration = Duration::from_secs(40);
const LOG_LIMIT: Duration = Duration::from_secs(40);

/// Итог сверки для окна.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TracesResult {
    pub host_id: i64,
    pub login_user: String,
    /// `first_snapshot`, `compared`, `key_changed`, `failed`.
    pub status: &'static str,
    /// Если `failed`: `session_lost`, `timeout`, `incomplete`, `truncated`, `unexpected`.
    pub reason: Option<&'static str>,
    pub findings: Vec<Finding>,
    pub gone: Vec<Gone>,
    pub not_checked: Vec<String>,
    pub partial: Vec<String>,
    pub unparsed: usize,
    pub not_covered: &'static [&'static str],
    /// Первый снимок ещё не смотрел человек.
    pub reviewed: bool,
    pub taken_at: Option<i64>,
    pub full: bool,
    /// Сверка идёт на ночных пределах: «Атаки» и «Следы» одним исполнителем.
    pub checked_at: i64,
}

fn failed(host_id: i64, user: &str, reason: &'static str, full: bool) -> TracesResult {
    TracesResult {
        host_id,
        login_user: user.to_string(),
        status: "failed",
        reason: Some(reason),
        findings: Vec::new(),
        gone: Vec::new(),
        not_checked: Vec::new(),
        partial: Vec::new(),
        unparsed: 0,
        not_covered: script::NOT_COVERED,
        reviewed: false,
        taken_at: None,
        full,
        checked_at: chrono::Utc::now().timestamp(),
    }
}

/// Последние удавшиеся итоги сервера, у каждого вида свой: обычная сверка не видит
/// того, что видно под sudo, и заменить собой итог полной не может.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TracesLast {
    pub full: Option<TracesResult>,
    pub plain: Option<TracesResult>,
}

impl TracesLast {
    fn slot(&mut self, full: bool) -> &mut Option<TracesResult> {
        if full {
            &mut self.full
        } else {
            &mut self.plain
        }
    }
}

fn last_results() -> &'static Mutex<HashMap<i64, TracesLast>> {
    static LAST: OnceLock<Mutex<HashMap<i64, TracesLast>>> = OnceLock::new();
    LAST.get_or_init(Default::default)
}

fn last_auto() -> &'static Mutex<HashMap<i64, Instant>> {
    static LAST: OnceLock<Mutex<HashMap<i64, Instant>>> = OnceLock::new();
    LAST.get_or_init(Default::default)
}

/// Серверы, где «Следы» или «Атаки» идут по кнопке. Тихая сверка при
/// подключении сюда не входит: она повторится сама.
static BY_BUTTON: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// Сколько раз «Следы» запускали по кнопке на каждом сервере.
static TRACES_PRESSED: Mutex<BTreeMap<i64, u64>> = Mutex::new(BTreeMap::new());

/// Что запустил человек.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pressed {
    /// Сверка, принятие находок или новый снимок.
    Traces,
    Attacks,
}

/// Отметка о такой проверке: снимается, когда она закончилась, как бы ни вышло.
struct ByButton(i64);

impl ByButton {
    /// Ставится до открытия соединения: на своём соединении проверки через две
    /// секунды просыпается и тихая сверка, и она должна увидеть, что лишняя.
    fn start(host_id: i64, what: Pressed) -> Self {
        if what == Pressed::Traces {
            if let Ok(mut pressed) = TRACES_PRESSED.lock() {
                *pressed.entry(host_id).or_default() += 1;
            }
        }
        if let Ok(mut hosts) = BY_BUTTON.lock() {
            hosts.push(host_id);
        }
        Self(host_id)
    }
}

/// Сколько раз человек уже запускал «Следы» на этом сервере. Число сменилось,
/// пока шла тихая сверка, — её итог старше итога по кнопке и в окно не идёт.
fn traces_pressed(host_id: i64) -> u64 {
    TRACES_PRESSED
        .lock()
        .ok()
        .and_then(|p| p.get(&host_id).copied())
        .unwrap_or_default()
}

impl Drop for ByButton {
    fn drop(&mut self) {
        if let Ok(mut hosts) = BY_BUTTON.lock() {
            if let Some(i) = hosts.iter().position(|id| *id == self.0) {
                hosts.swap_remove(i);
            }
        }
    }
}

/// Серверы, где сейчас идёт проверка по кнопке; каждый один раз.
pub(crate) fn running_hosts() -> Vec<i64> {
    let mut hosts = BY_BUTTON.lock().map(|h| h.clone()).unwrap_or_default();
    hosts.sort_unstable();
    hosts.dedup();
    hosts
}

// ───────────────────────────── запуск скриптов ─────────────────────────────

/// Как выполнять: обычным каналом или под sudo.
enum Runner {
    Plain(SshExecutor),
    Sudo {
        app: AppHandle,
        session: Uuid,
        mode: SudoMode,
    },
}

impl Runner {
    fn full(&self) -> bool {
        matches!(self, Runner::Sudo { .. })
    }

    /// Выполнить постоянный скрипт. Ошибка — код причины для окна.
    async fn run(&self, script: &str, limit: Duration) -> Result<String, &'static str> {
        match self {
            Runner::Plain(exec) => match exec.exec(probes::wrap(script), limit).await {
                Ok(raw) if raw.truncated => Err("truncated"),
                Ok(raw) if raw.exit_code != Some(0) => Err("unexpected"),
                Ok(raw) => Ok(raw.stdout),
                Err(ExecFailure::Timeout) => Err("timeout"),
                Err(ExecFailure::Refused) | Err(ExecFailure::Gone(_)) => Err("session_lost"),
            },
            Runner::Sudo { app, session, mode } => {
                match exec_script(app, *session, mode, script, limit).await {
                    Ok(out) if out.exit_code == Some(0) => Ok(out.stdout),
                    Ok(_) => Err("unexpected"),
                    Err(ExecError::Timeout) => Err("timeout"),
                    Err(ExecError::Lost) => Err("session_lost"),
                }
            }
        }
    }

    /// Один скрипт с новым токеном: разобрать секции или назвать причину.
    async fn sections(
        &self,
        build: impl Fn(&str) -> Option<String>,
        limit: Duration,
    ) -> Result<Vec<Section>, &'static str> {
        let token = traces::new_token().map_err(|_| "unexpected")?;
        let script = build(&token).ok_or("unexpected")?;
        let stdout = self.run(&script, limit).await?;
        traces::split(&stdout, &token).map_err(|f| match f {
            Fail::Truncated => "truncated",
            Fail::Incomplete => "incomplete",
        })
    }
}

/// Сессия хоста: открытая или своя, без вкладки (как у аудита).
pub(crate) async fn session_for(app: &AppHandle, host_id: i64) -> Result<(Uuid, bool), String> {
    let state = app.state::<AppState>();
    let existing = state
        .ssh
        .snapshot()
        .await
        .into_iter()
        .find(|s| s.host_id == host_id && matches!(s.status, SessionStatus::Connected));
    if let Some(s) = existing {
        return Ok((s.session_id, false));
    }
    let response = crate::commands::ssh::sftp_connect(app.state::<AppState>(), app.clone(), host_id, None).await?;
    let (_keep, mut rx) = watch::channel(false);
    match wait_connected(app, response.session_id, &mut rx).await {
        Ok(()) => Ok((response.session_id, true)),
        Err(WaitFailed::Failed(code)) => Err(code),
        Err(WaitFailed::Cancelled) => Err(codes::AUDIT_SESSION_LOST.to_string()),
    }
}

pub(crate) async fn close_if_ours(app: &AppHandle, session: Uuid, ours: bool) {
    if ours {
        let ssh = &app.state::<AppState>().ssh;
        ssh.cancel_prompts(session).await;
        let _ = ssh.send_cmd(session, crate::ssh::session::SessionCmd::Disconnect).await;
    }
}

/// Пустил ли sudo без пароля. Нет — отдельный код: окно спросит пароль и
/// повторит ту же команду. Обрыв и молчание — не отказ, пароль тут не поможет.
fn passwordless_verdict(answer: Result<StepOut, ExecError>) -> Result<(), &'static str> {
    match answer {
        Ok(out) if out.exit_code == Some(0) => Ok(()),
        Ok(_) => Err(codes::PROTECT_NEED_SUDO_PASSWORD),
        Err(ExecError::Timeout) => Err(codes::SSH_COMMAND_TIMEOUT),
        Err(ExecError::Lost) => Err(codes::AUDIT_SESSION_LOST),
    }
}

/// Обычный запуск или под sudo: пароль проверяется одной попыткой.
async fn make_runner(
    app: &AppHandle,
    session: Uuid,
    user: &str,
    sudo_password: Option<String>,
    full: bool,
) -> Result<Runner, String> {
    if !full {
        return Ok(Runner::Plain(SshExecutor {
            app: app.clone(),
            session,
        }));
    }
    let mode = if user == "root" {
        SudoMode::Root
    } else if let Some(password) = sudo_password.filter(|p| !p.is_empty()) {
        let password = SudoPassword::new(password);
        verify_sudo_password(app, session, &password).await?;
        SudoMode::Password(password)
    } else {
        // Без пароля — только если sudo пускает без него; иначе окно спросит.
        // Узнаём сразу: отказ посреди проверки не отличить от её неудачи.
        let answer = exec_script(app, session, &SudoMode::NoPassword, "true", TRACES_LIMIT).await;
        passwordless_verdict(answer).map_err(str::to_string)?;
        SudoMode::NoPassword
    };
    Ok(Runner::Sudo {
        app: app.clone(),
        session,
        mode,
    })
}

/// Проверка по кнопке: соединение и способ выполнения, одни на всю работу.
/// Пароль sudo живёт только здесь, вместе с ней.
struct Opened {
    session: Uuid,
    ours: bool,
    user: String,
    runner: Runner,
    _running: ByButton,
}

async fn open(
    app: &AppHandle,
    host_id: i64,
    what: Pressed,
    sudo_password: Option<String>,
    full: bool,
) -> Result<Opened, String> {
    store::traces_allowed(host_id).map_err(str::to_string)?;
    let running = ByButton::start(host_id, what);
    let (session, ours) = session_for(app, host_id).await?;
    let user = app
        .state::<AppState>()
        .ssh
        .lookup(session)
        .await
        .map(|i| i.user)
        .unwrap_or_default();
    match make_runner(app, session, &user, sudo_password, full).await {
        Ok(runner) => Ok(Opened {
            session,
            ours,
            user,
            runner,
            _running: running,
        }),
        Err(code) => {
            close_if_ours(app, session, ours).await;
            Err(code)
        }
    }
}

impl Opened {
    async fn close(self, app: &AppHandle) {
        close_if_ours(app, self.session, self.ours).await;
    }

    /// Прочитать сервер для снимка.
    async fn read(&self) -> Result<parse::Live, String> {
        let full = self.runner.full();
        let sections = self
            .runner
            .sections(|t| script::traces_script(t, full), traces_limit(full))
            .await
            .map_err(|reason| read_error(reason).to_string())?;
        Ok(parse::parse(sections, &self.user))
    }

    /// Сверить и запомнить итог.
    async fn check(&self, app: &AppHandle, host_id: i64) -> TracesResult {
        let result = run_traces(app, host_id, self.session, &self.runner).await;
        remember(&result);
        result
    }
}

/// Почему сервер не прочитан: «соединение пропало» — только когда оно пропало.
fn read_error(reason: &str) -> &'static str {
    match reason {
        "session_lost" => codes::AUDIT_SESSION_LOST,
        "timeout" => codes::SSH_COMMAND_TIMEOUT,
        // Ответ оборван, слишком длинный или непонятный: читать его нельзя.
        _ => codes::TRACES_UNREADABLE,
    }
}

fn traces_limit(full: bool) -> Duration {
    if full {
        FULL_LIMIT
    } else {
        TRACES_LIMIT
    }
}

/// Запомнить итог своего вида. Неудача прежнего не заменяет.
fn remember(result: &TracesResult) {
    if result.status == "failed" {
        return;
    }
    if let Ok(mut map) = last_results().lock() {
        *map.entry(result.host_id).or_default().slot(result.full) = Some(result.clone());
    }
}

/// Итог одного вида больше не верен: его снимок снимают заново.
fn forget_result(host_id: i64, full: bool) {
    if let Ok(mut map) = last_results().lock() {
        if let Some(last) = map.get_mut(&host_id) {
            *last.slot(full) = None;
        }
    }
}

/// Ключ, которым сервер подтвердился в этой сессии. Пусто — неизвестен
/// (сессия без записи): тогда смену ключа не судим.
fn session_key(session: Uuid) -> String {
    traces::server_key(session).unwrap_or_default()
}

// ───────────────────────────── «Следы» ─────────────────────────────

async fn run_traces(app: &AppHandle, host_id: i64, session: Uuid, runner: &Runner) -> TracesResult {
    let state = app.state::<AppState>();
    let full = runner.full();
    let user = match state.ssh.lookup(session).await {
        Some(info) => info.user,
        None => return failed(host_id, "", "session_lost", full),
    };
    let sections = match runner
        .sections(|t| script::traces_script(t, full), traces_limit(full))
        .await
    {
        Ok(s) => s,
        Err(reason) => return failed(host_id, &user, reason, full),
    };
    let live = parse::parse(sections, &user);
    let now = chrono::Utc::now().timestamp();
    let fp = session_key(session);
    let snap = traces::snapshot_user(&user, full);
    let log_db = |e: sqlx::Error| {
        tracing::warn!(target: "traces", "снимок не сохранён: {e}");
        "unexpected"
    };
    let meta = match store::meta(&state.db, host_id, &snap).await {
        Ok(m) => m,
        Err(e) => return failed(host_id, &user, log_db(e), full),
    };
    let mut result = TracesResult {
        host_id,
        login_user: user.clone(),
        status: "compared",
        reason: None,
        findings: Vec::new(),
        gone: Vec::new(),
        not_checked: live.not_checked.clone(),
        partial: live.partial.clone(),
        unparsed: live.unparsed,
        not_covered: script::NOT_COVERED,
        reviewed: true,
        taken_at: None,
        full,
        checked_at: now,
    };
    match meta {
        None => {
            if let Err(e) = store::save_initial(&state.db, host_id, &snap, &fp, &live, now).await {
                return failed(host_id, &user, log_db(e), full);
            }
            result.status = "first_snapshot";
            result.reviewed = false;
            result.taken_at = Some(now);
            result.findings = diff::initial_findings(&live, now);
        }
        Some(m) if !fp.is_empty() && !m.server_key_fp.is_empty() && m.server_key_fp != fp => {
            // Ключ сервера сменился: старый снимок не сверяем, говорим об этом.
            result.status = "key_changed";
            result.reviewed = m.reviewed;
            result.taken_at = Some(m.taken_at);
        }
        Some(m) => {
            let stored = match store::items(&state.db, host_id, &snap).await {
                Ok(s) => s,
                Err(e) => return failed(host_id, &user, log_db(e), full),
            };
            let cmp = diff::compare(&stored, &live, now);
            result.findings = cmp.findings;
            result.gone = cmp.gone;
            result.reviewed = m.reviewed;
            result.taken_at = Some(m.taken_at);
        }
    }
    result
}

/// Сверка при подключении: тихо, раз в 10 минут на сервер, если включена.
pub async fn auto_check(app: AppHandle, session: Uuid, host_id: i64) {
    let state = app.state::<AppState>();
    if store::traces_allowed(host_id).is_err() || !store::enabled_for(&state.db, host_id).await {
        return;
    }
    // Человек уже проверяет сам, или соединение было чужой проверкой и закрыто:
    // тихая сверка не нужна и очередь на 10 минут не занимает.
    let pressed = traces_pressed(host_id);
    if running_hosts().contains(&host_id) || state.ssh.lookup(session).await.is_none() {
        return;
    }
    {
        let Ok(mut map) = last_auto().lock() else {
            return;
        };
        if map.get(&host_id).is_some_and(|t| t.elapsed() < AUTO_GAP) {
            return;
        }
        map.insert(host_id, Instant::now());
    }
    let runner = Runner::Plain(SshExecutor {
        app: app.clone(),
        session,
    });
    let result = run_traces(&app, host_id, session, &runner).await;
    if result.status == "failed" {
        tracing::info!(target: "traces", "сверка не удалась: {:?}", result.reason);
    }
    // Соединение закрылось под сверкой: повторим при следующем подключении.
    if result.reason == Some("session_lost") {
        if let Ok(mut map) = last_auto().lock() {
            map.remove(&host_id);
        }
        return;
    }
    if traces_pressed(host_id) != pressed {
        return;
    }
    remember(&result);
    if let Err(e) = app.emit(TRACES_EVENT, &result) {
        tracing::warn!(target: "traces", "итог сверки не ушёл в окно: {e}");
    }
    if !result.findings.is_empty() || result.status == "first_snapshot" || result.status == "key_changed" {
        crate::attention::window_event(&app, crate::attention::WindowEvent::TracesFound).await;
    }
}

async fn check_inner(
    app: AppHandle,
    host_id: i64,
    sudo_password: Option<String>,
    full: bool,
) -> Result<TracesResult, String> {
    let opened = open(&app, host_id, Pressed::Traces, sudo_password, full).await?;
    let result = opened.check(&app, host_id).await;
    opened.close(&app).await;
    Ok(result)
}

/// Сверка по кнопке: без sudo.
#[tauri::command]
pub async fn traces_check(app: AppHandle, host_id: i64) -> Result<TracesResult, String> {
    check_inner(app, host_id, None, false).await
}

/// «Проверить полностью (sudo)»: тот же постоянный скрипт плюс перечень полной
/// проверки. Пароль — только на stdin.
#[tauri::command]
pub async fn traces_check_full(
    app: AppHandle,
    host_id: i64,
    sudo_password: Option<String>,
) -> Result<TracesResult, String> {
    check_inner(app, host_id, sudo_password, true).await
}

/// Последние итоги сверки этого сервера, полной и обычной (в памяти, до
/// перезапуска).
#[tauri::command]
pub async fn traces_findings(host_id: i64) -> Result<TracesLast, String> {
    Ok(last_results()
        .lock()
        .ok()
        .and_then(|map| map.get(&host_id).cloned())
        .unwrap_or_default())
}

/// Принять перечисленные находки. Ядро перечитывает сервер и кладёт в снимок то,
/// что там сейчас, только по этим пунктам. Снимок сам не обновляется никогда.
#[tauri::command]
pub async fn snapshot_accept(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
    ids: Vec<String>,
    sudo_password: Option<String>,
    full: bool,
) -> Result<TracesResult, String> {
    if ids.is_empty() || ids.len() > 500 {
        return Err(codes::UNEXPECTED.to_string());
    }
    let opened = open(&app, host_id, Pressed::Traces, sudo_password, full).await?;
    // Сверяем той же проверкой, что и принимали: под sudo — снова под sudo. Иначе
    // вместо остатка полной проверки человек увидел бы итог обычной.
    let result = match accept_items(&state, &opened, host_id, &ids).await {
        Ok(()) => Ok(opened.check(&app, host_id).await),
        Err(code) => Err(code),
    };
    opened.close(&app).await;
    result
}

async fn accept_items(
    state: &AppState,
    opened: &Opened,
    host_id: i64,
    ids: &[String],
) -> Result<(), String> {
    let db_error = |e: sqlx::Error| crate::errors::opaque("traces", e);
    // Ключ сервера сменился — принимать находки нельзя, только снять снимок заново.
    let snap = traces::snapshot_user(&opened.user, opened.runner.full());
    let fp = session_key(opened.session);
    let meta = store::meta(&state.db, host_id, &snap).await.map_err(db_error)?;
    if meta.is_some_and(|m| !fp.is_empty() && !m.server_key_fp.is_empty() && m.server_key_fp != fp) {
        return Err(codes::TRACES_KEY_CHANGED.to_string());
    }
    let live = opened.read().await?;
    let stored = store::items(&state.db, host_id, &snap).await.map_err(db_error)?;
    let accepted = diff::accept(&stored, &live, ids);
    store::apply_accept(&state.db, host_id, &snap, &accepted, now_secs())
        .await
        .map_err(db_error)
}

/// «Снять снимок заново» — после смены ключа сервера. Только по команде
/// человека; прежний снимок этого вида проверки заменяется нынешним чтением.
#[tauri::command]
pub async fn snapshot_rebase(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
    sudo_password: Option<String>,
    full: bool,
) -> Result<TracesResult, String> {
    let opened = open(&app, host_id, Pressed::Traces, sudo_password, full).await?;
    let result = match rebase(&state, &opened, host_id).await {
        Ok(()) => {
            forget_result(host_id, full);
            Ok(opened.check(&app, host_id).await)
        }
        Err(code) => Err(code),
    };
    opened.close(&app).await;
    result
}

async fn rebase(state: &AppState, opened: &Opened, host_id: i64) -> Result<(), String> {
    let live = opened.read().await?;
    let snap = traces::snapshot_user(&opened.user, opened.runner.full());
    let fp = session_key(opened.session);
    store::save_initial(&state.db, host_id, &snap, &fp, &live, now_secs())
        .await
        .map_err(|e| crate::errors::opaque("traces", e))
}

/// Подтвердить показанные человеку входы (пары пользователь/адрес): только они
/// перестают показываться новыми.
#[tauri::command]
pub async fn attacks_confirm_logins(
    state: State<'_, AppState>,
    host_id: i64,
    logins: Vec<(String, String)>,
) -> Result<(), String> {
    if logins.is_empty() || logins.len() > 500 {
        return Err(codes::UNEXPECTED.to_string());
    }
    store::confirm_logins(&state.db, host_id, &logins)
        .await
        .map_err(|e| crate::errors::opaque("traces", e))
}

/// Забыть в памяти итог сверки сервера (там живые строки cron и ключей):
/// при запирании хранилища и удалении сервера.
pub fn forget_host(host_id: i64) {
    if let Ok(mut map) = last_results().lock() {
        map.remove(&host_id);
    }
}

pub fn forget_all() {
    if let Ok(mut map) = last_results().lock() {
        map.clear();
    }
}

/// Выключатель сверки у сервера: `None` — «как общий».
#[tauri::command]
pub async fn traces_set_host(
    state: State<'_, AppState>,
    host_id: i64,
    enabled: Option<bool>,
) -> Result<(), String> {
    store::set_host_pref(&state.db, host_id, enabled)
        .await
        .map_err(|e| crate::errors::opaque("traces", e))
}

/// Своя настройка сервера: `null` — «как общий».
#[tauri::command]
pub async fn traces_host_pref(
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<Option<bool>, String> {
    store::host_pref(&state.db, host_id)
        .await
        .map_err(|e| crate::errors::opaque("traces", e))
}

/// Человек посмотрел первый снимок. Сервер не читается; снимок не меняется.
#[tauri::command]
pub async fn snapshot_review(state: State<'_, AppState>, host_id: i64) -> Result<(), String> {
    let user: Option<String> = sqlx::query_scalar("SELECT username FROM hosts WHERE id = ?1")
        .bind(host_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| crate::errors::opaque("traces", e))?;
    let Some(user) = user else {
        return Err(codes::UNEXPECTED.to_string());
    };
    store::mark_reviewed(&state.db, host_id, &user)
        .await
        .map_err(|e| crate::errors::opaque("traces", e))
}

/// Включена ли сверка у сервера с учётом общей настройки.
#[tauri::command]
pub async fn traces_enabled(state: State<'_, AppState>, host_id: i64) -> Result<bool, String> {
    Ok(store::enabled_for(&state.db, host_id).await)
}

// ───────────────────────────── «Атаки» ─────────────────────────────

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

async fn scan_inner(
    app: AppHandle,
    host_id: i64,
    sudo_password: Option<String>,
    full: bool,
) -> Result<Summary, String> {
    let opened = open(&app, host_id, Pressed::Attacks, sudo_password, full).await?;
    let summary = scan(&app, host_id, &opened.runner).await;
    opened.close(&app).await;
    summary
}

/// Один источник журнала: журнал, затем `auth.log`, затем `secure`. Берётся
/// первый, где есть записи о входах; журнал без них — «записей не найдено».
async fn scan(app: &AppHandle, host_id: i64, runner: &Runner) -> Result<Summary, String> {
    let now = now_secs();
    let mut best: Option<Summary> = None;
    let mut not_checked: Vec<String> = Vec::new();
    let lost = |_: &'static str| codes::AUDIT_SESSION_LOST.to_string();

    match runner.sections(script::journal_script, LOG_LIMIT).await {
        Ok(sections) => {
            if attacks::can_read_journal(&sections) {
                let lines = attacks::body(&sections, "journal").unwrap_or(&[]);
                best = Some(attacks::summarize(lines, now));
            } else {
                not_checked.push("journal:no_rights".to_string());
            }
        }
        Err(reason) if reason == "session_lost" => return Err(lost(reason)),
        Err(reason) => not_checked.push(format!("journal:{reason}")),
    }
    let ok = |s: &Option<Summary>| s.as_ref().is_some_and(|s| s.status == attacks::Status::Ok);
    for (secure, name) in [(false, "auth.log"), (true, "secure")] {
        if ok(&best) {
            break;
        }
        match runner
            .sections(|t| script::logfile_script(t, secure), LOG_LIMIT)
            .await
        {
            Ok(sections) => match attacks::logfile_lines(&sections) {
                Ok(lines) => {
                    let s = attacks::summarize_tz(&lines, now, attacks::tz_offset(&sections));
                    if s.status == attacks::Status::Ok || best.is_none() {
                        best = Some(s);
                    }
                }
                Err(why) => not_checked.push(format!("{name}:{why}")),
            },
            Err(reason) if reason == "session_lost" => return Err(lost(reason)),
            Err(reason) => not_checked.push(format!("{name}:{reason}")),
        }
    }
    let mut summary = best.unwrap_or_else(|| attacks::not_checked("no_source"));
    summary.not_checked.extend(not_checked);

    match runner
        .sections(|t| script::blocker_script(t, runner.full()), LOG_LIMIT)
        .await
    {
        Ok(sections) => {
            let (blocker, lastb) = attacks::parse_blocker(&sections);
            summary.blocker = blocker;
            summary.lastb = lastb;
        }
        Err(reason) if reason == "session_lost" => return Err(lost(reason)),
        Err(reason) => summary.not_checked.push(format!("blocker:{reason}")),
    }
    let state = app.state::<AppState>();
    summary.first_check = store::mark_and_remember(&state.db, host_id, &mut summary.accepted)
        .await
        .map_err(|e| crate::errors::opaque("traces", e))?;
    Ok(summary)
}

/// «Атаки на сервер» по кнопке: без sudo.
#[tauri::command]
pub async fn attacks_scan(app: AppHandle, host_id: i64) -> Result<Summary, String> {
    scan_inner(app, host_id, None, false).await
}

/// «Проверить полностью (sudo)»: журнал читается от root, добавляется счётчик
/// неудачных входов из `lastb`.
#[tauri::command]
pub async fn attacks_scan_full(
    app: AppHandle,
    host_id: i64,
    sudo_password: Option<String>,
) -> Result<Summary, String> {
    scan_inner(app, host_id, sudo_password, true).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(exit_code: Option<u32>) -> StepOut {
        StepOut {
            exit_code,
            stdout: String::new(),
        }
    }

    /// sudo просит пароль — окно узнаёт об этом отдельным кодом и у «Следов», и у
    /// «Атак». Обрыв связи за такой отказ не принимается.
    #[test]
    fn sudo_that_wants_a_password_is_told_apart_from_a_lost_connection() {
        assert_eq!(passwordless_verdict(Ok(out(Some(0)))), Ok(()));
        for code in [Some(1), Some(127), None] {
            assert_eq!(
                passwordless_verdict(Ok(out(code))),
                Err(codes::PROTECT_NEED_SUDO_PASSWORD)
            );
        }
        assert_eq!(passwordless_verdict(Err(ExecError::Timeout)), Err(codes::SSH_COMMAND_TIMEOUT));
        assert_eq!(passwordless_verdict(Err(ExecError::Lost)), Err(codes::AUDIT_SESSION_LOST));
    }

    /// Проверка по кнопке видна тихой сверке и пока идёт, и когда уже кончилась;
    /// «Атаки» итог сверки не меняют и старше его не делают.
    #[test]
    fn a_check_started_by_a_person_outdates_the_quiet_one() {
        const HOST: i64 = -7001;
        let before = traces_pressed(HOST);
        {
            let _attacks = ByButton::start(HOST, Pressed::Attacks);
            assert!(running_hosts().contains(&HOST));
            assert_eq!(traces_pressed(HOST), before);
        }
        {
            let _traces = ByButton::start(HOST, Pressed::Traces);
            assert!(running_hosts().contains(&HOST));
        }
        assert!(!running_hosts().contains(&HOST));
        assert_ne!(traces_pressed(HOST), before);
    }

    /// Неудачная сверка не стирает последний удавшийся итог, а обычная — полный.
    #[test]
    fn a_failed_or_plain_check_does_not_replace_the_full_result() {
        const HOST: i64 = -7002;
        let mut good = failed(HOST, "root", "unexpected", true);
        good.status = "compared";
        good.reason = None;
        remember(&good);
        remember(&failed(HOST, "root", "timeout", false));
        remember(&failed(HOST, "root", "timeout", true));
        let last = || last_results().lock().unwrap().get(&HOST).cloned().unwrap_or_default();
        assert_eq!(last().full.unwrap().status, "compared");
        assert!(last().plain.is_none());

        // Обычная сверка ложится рядом, а не поверх полной; новый снимок одного
        // вида другого не касается.
        let mut plain = good.clone();
        plain.full = false;
        plain.status = "first_snapshot";
        remember(&plain);
        assert_eq!(last().full.unwrap().status, "compared");
        assert_eq!(last().plain.unwrap().status, "first_snapshot");
        forget_result(HOST, false);
        assert!(last().plain.is_none() && last().full.is_some());
        forget_host(HOST);
        assert!(last().full.is_none());
    }

    #[test]
    fn only_a_lost_connection_is_called_lost() {
        assert_eq!(read_error("session_lost"), codes::AUDIT_SESSION_LOST);
        assert_eq!(read_error("timeout"), codes::SSH_COMMAND_TIMEOUT);
        for reason in ["truncated", "incomplete", "unexpected"] {
            assert_eq!(read_error(reason), codes::TRACES_UNREADABLE, "{reason}");
        }
    }

    /// После принятия и нового снимка сверка идёт тем же исполнителем, что и
    /// чтение: полная остаётся полной. Соединение тут не поднять, поэтому — по
    /// исходнику.
    #[test]
    fn accepting_and_a_new_snapshot_are_rechecked_the_same_way() {
        let source = include_str!("traces.rs");
        for name in ["snapshot_accept", "snapshot_rebase"] {
            let start = source.find(&format!("pub async fn {name}(")).unwrap();
            let body = &source[start..start + source[start..].find("\n}\n").unwrap()];
            assert!(body.contains("open(&app, host_id, Pressed::Traces, sudo_password, full)"), "{name}");
            assert!(body.contains("opened.check(&app, host_id)"), "{name}");
            assert!(!body.contains("check_inner"), "{name}");
        }
    }
}
