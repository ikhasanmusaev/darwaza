//! «Исправить» в ленте угроз: обновить один исходный пакет по решению человека.
//!
//! - Запуск — только командой окна после подтверждения; агенту (MCP) ни команд,
//!   ни данных отсюда нет.
//! - Подготовка только читает. Перед установкой она повторяется целиком, и если
//!   вышел другой текст — отказ: выполняется ровно то, что человек видел.
//! - Установка идёт на сервере отдельной единицей systemd и доживает без нас.
//!   После её начала не останавливаем: прерванный dpkg хуже уязвимости.
//! - Вывод apt не читаем и не храним: он в журнале самого сервера.
//! - Сервер и чужие службы сами не перезапускаем.

use super::feed::{check_session, found_source, host_lock, read_for, read_release, usable};
use super::protect::{
    check_new_login, exec_script, register_run, run_active, session_for, sha256_hex, sudo_mode,
    unregister_run, verify_sudo_password, SudoMode,
};
use crate::commands::audit::SshExecutor;
use crate::commands::traces::close_if_ours;
use crate::errors::codes;
use crate::feed::fix::{self, Blocked, Change, Installed, Simulated, UnitState};
use crate::feed::matching;
use crate::protect::plan::dz_wrap;
use crate::protect::probe::Sudo;
use crate::protect::run::{ExecError, LoginCheck};
use crate::ssh::login_method::LoginMethod;
use crate::AppState;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::watch;
use tracing::{info, warn};
use uuid::Uuid;

pub const PROGRESS_EVENT: &str = "feed://fix-progress";
pub const DONE_EVENT: &str = "feed://fix-done";

/// Сколько живёт подготовка.
const TTL_MS: i64 = 5 * 60 * 1000;
/// Симуляция на слабом сервере идёт долго.
const READ_LIMIT: Duration = Duration::from_secs(60);
const START_LIMIT: Duration = Duration::from_secs(40);
const LOGIN_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_secs(3);
/// Столько подряд неудачных чтений — считаем связь потерянной.
const POLL_MISSES: u32 = 10;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Fix,
    Lists,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Fix => "fix",
            Kind::Lists => "lists",
        }
    }
}

/// То, что видит человек. Поля — `FeedFixPrepared` в `src/api/feed.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixPrepared {
    pub prepared_id: String,
    pub kind: Kind,
    pub host_id: i64,
    pub source: Option<String>,
    pub address: String,
    pub user: String,
    pub host_key_fingerprint: String,
    pub prepared_at: i64,
    pub expires_at: i64,
    pub needs_sudo_password: bool,
    pub changes: Vec<Change>,
    pub closes: Vec<String>,
    pub remains: Vec<String>,
    pub services: Option<Vec<String>>,
    pub commands: Vec<String>,
    pub text_hash: String,
    pub blocked_by: Vec<Blocked>,
}

/// Подготовка и то, что знает только ядро.
#[derive(Debug, Clone)]
struct Prepared {
    view: FixPrepared,
    sudo: Sudo,
    by_key: bool,
}

fn store() -> &'static Mutex<HashMap<String, Prepared>> {
    static STORE: OnceLock<Mutex<HashMap<String, Prepared>>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

fn remember(p: Prepared) {
    if let Ok(mut map) = store().lock() {
        let t = now_ms();
        // Одна подготовка на сервер: новая заменяет прежнюю.
        map.retain(|_, o| t < o.view.expires_at && o.view.host_id != p.view.host_id);
        map.insert(p.view.prepared_id.clone(), p);
    }
}

/// Взять подготовку и убрать её: второй раз ту же не запустить.
fn take(id: &str) -> Result<Prepared, String> {
    let taken = store().lock().ok().and_then(|mut map| map.remove(id));
    taken
        .filter(|p| now_ms() < p.view.expires_at)
        .ok_or_else(|| codes::PROTECT_EXPIRED.to_string())
}

/// Причина чтения → код ошибки для окна.
fn read_error(reason: &'static str) -> String {
    match reason {
        "session_lost" => codes::AUDIT_SESSION_LOST,
        _ => codes::PROTECT_UNREADABLE,
    }
    .to_string()
}

/// Почему план не собран: сервер не прочитался или запускать нельзя.
enum Stop {
    Failed(String),
    Blocked(Blocked),
}

impl From<Blocked> for Stop {
    fn from(b: Blocked) -> Self {
        Stop::Blocked(b)
    }
}

async fn get(exec: &SshExecutor, script: &str) -> Result<String, Stop> {
    read_for(exec, script, READ_LIMIT)
        .await
        .map_err(|r| Stop::Failed(read_error(r)))
}

/// Собранный текст обновления одного исходника.
struct Text {
    plan: fix::Plan,
    services: Option<Vec<String>>,
    command: String,
}

/// Прочитать пакеты, спросить apt и собрать план. Только чтение.
async fn plan_fix(
    app: &AppHandle,
    exec: &SshExecutor,
    id: &str,
    source: &str,
    arch: &str,
) -> Result<Text, Stop> {
    let unreadable = || Stop::Blocked(Blocked::Unreadable);
    let state = app.state::<AppState>();
    let feed = usable(&state).await.ok_or(Blocked::NoResult)?;
    let release = read_release(exec)
        .await
        .map_err(|r| Stop::Failed(read_error(r)))?
        .ok_or(Blocked::NoResult)?;
    let list = get(exec, crate::feed::dpkg::LIST_COMMAND).await?;
    let report = matching::check(&feed, release, &crate::feed::dpkg::parse_installed(&list), None);
    let installed = fix::parse_packages(&get(exec, fix::PACKAGES_COMMAND).await?, arch)?;
    let targets = fix::targets(source, &installed)?;

    let policy = fix::policy_command(&targets).ok_or_else(unreadable)?;
    let sources = get(exec, fix::SOURCES_COMMAND).await?;
    if fix::installed_from_others(&sources, &get(exec, &policy).await?, release) {
        return Err(Blocked::ForeignOrigin.into());
    }

    let simulated = simulate(exec, &targets).await?;
    let shown = match fix::show_command(&simulated) {
        Some(command) => fix::parse_show(&get(exec, &command).await?, arch),
        None => HashMap::new(),
    };
    let plan = fix::plan(source, release, &report.matches, &installed, &simulated, &shown)?;

    // Команда называет версии. Что apt сделает ровно с ней — проверяем отдельно.
    let specs = fix::specs(&simulated);
    if simulate(exec, &specs).await? != simulated {
        return Err(Blocked::Unreadable.into());
    }
    let command = fix::install_command(id, &specs);
    if !fix::allowed(&command) {
        return Err(Blocked::Unreadable.into());
    }
    let services = read_services(exec, &plan.changes).await;
    Ok(Text {
        plan,
        services,
        command,
    })
}

async fn simulate(exec: &SshExecutor, targets: &[String]) -> Result<Vec<Simulated>, Stop> {
    let command = fix::simulate_command(targets).ok_or(Blocked::Unreadable)?;
    Ok(fix::parse_simulation(&get(exec, &command).await?)?)
}

/// Не прочиталось — «неизвестно»: план из-за этого не отменяется.
async fn read_services(exec: &SshExecutor, changes: &[Change]) -> Option<Vec<String>> {
    let files = get(exec, &fix::service_files_command(changes)?).await.ok()?;
    let running = get(exec, fix::RUNNING_SERVICES_COMMAND).await.ok()?;
    Some(fix::services(&files, &running))
}

/// Собрать всё, что увидит человек. `id` — номер будущего прогона: он стоит в
/// команде, поэтому перед запуском план собирается с тем же номером.
async fn gather(
    app: &AppHandle,
    session: Uuid,
    host_id: i64,
    kind: Kind,
    source: Option<&str>,
    id: &str,
) -> Result<Prepared, String> {
    let state = app.state::<AppState>();
    let lost = || codes::AUDIT_SESSION_LOST.to_string();
    let info = state.ssh.lookup(session).await.ok_or_else(lost)?;
    let login = state.ssh.login_of(session).await.unwrap_or(LoginMethod::Questions);
    // Запись сервера с путём до него: сменилась между подготовкой и запуском — отказ.
    let record = crate::agent::trust::host_fingerprint(&state.db, host_id)
        .await
        .ok_or_else(|| codes::NOT_FOUND.to_string())?;
    let host_key = crate::traces::server_key(session).unwrap_or_default();
    let exec = SshExecutor {
        app: app.clone(),
        session,
    };
    let failed = |stop: Stop| match stop {
        Stop::Failed(code) => code,
        Stop::Blocked(_) => codes::PROTECT_UNREADABLE.to_string(),
    };
    let server = fix::parse_state(&get(&exec, fix::STATE_COMMAND).await.map_err(failed)?)
        .ok_or_else(|| codes::PROTECT_UNREADABLE.to_string())?;

    let mut blocked = Vec::new();
    if server.sudo == Sudo::None {
        blocked.push(Blocked::NoSudo);
    }
    if server.systemd {
        let unit = get(&exec, fix::UNIT_COMMAND).await.map_err(failed)?;
        match fix::parse_unit(&unit) {
            Some((UnitState::Running, _)) => blocked.push(Blocked::AlreadyRunning),
            Some(_) => {}
            None => blocked.push(Blocked::Unreadable),
        }
    } else {
        blocked.push(Blocked::NoSystemd);
    }
    // Идёт наша же установка — замок, конечно, занят: второй причины не нужно.
    if server.apt_locked && !blocked.contains(&Blocked::AlreadyRunning) {
        blocked.push(Blocked::AptLocked);
    }

    let t = now_ms();
    let mut view = FixPrepared {
        prepared_id: id.to_string(),
        kind,
        host_id,
        source: source.map(str::to_string),
        address: info.address,
        user: info.user,
        host_key_fingerprint: host_key,
        prepared_at: t,
        expires_at: t + TTL_MS,
        needs_sudo_password: server.sudo == Sudo::NeedsPassword,
        changes: Vec::new(),
        closes: Vec::new(),
        remains: Vec::new(),
        services: None,
        commands: Vec::new(),
        text_hash: String::new(),
        blocked_by: Vec::new(),
    };
    if blocked.is_empty() {
        match source {
            None => view.commands = vec![fix::lists_command(id)],
            Some(source) => match plan_fix(app, &exec, id, source, &server.arch).await {
                Ok(text) => {
                    view.changes = text.plan.changes;
                    view.closes = text.plan.closes;
                    view.remains = text.plan.remains;
                    view.services = text.services;
                    view.commands = vec![text.command];
                }
                // Списки мы только что обновили, а исправления всё нет: советовать
                // то же самое снова — водить по кругу.
                Err(Stop::Blocked(Blocked::ListsOld)) if lists_fresh(&state.db, host_id).await => {
                    blocked.push(Blocked::NotOffered);
                }
                Err(Stop::Blocked(why)) => blocked.push(why),
                Err(Stop::Failed(code)) => return Err(code),
            },
        }
    }
    if blocked.is_empty() {
        view.text_hash = text_hash(&view, &record);
    }
    view.blocked_by = blocked;
    Ok(Prepared {
        view,
        sudo: server.sudo,
        by_key: login.by_key(),
    })
}

/// Хеш всего, на что человек соглашается: куда, что изменится, чем и что закроет.
/// Службы не входят: они запускаются и останавливаются сами по себе.
fn text_hash(v: &FixPrepared, record: &str) -> String {
    let text = serde_json::json!([
        record,
        v.address,
        v.user,
        v.host_key_fingerprint,
        v.changes,
        v.closes,
        v.remains,
        v.commands,
    ]);
    sha256_hex(text.to_string().as_bytes())
}

/// Отказы, для которых сервер не нужен: проверяются до соединения. Имя исходника
/// окно только выбирает — оно должно быть в нашем же итоге сверки.
async fn refused_early(
    state: &AppState,
    host_id: i64,
    source: Option<&str>,
) -> Option<Blocked> {
    if usable(state).await.is_none() {
        return Some(Blocked::NoResult);
    }
    let source = source?;
    if matching::is_kernel_source(source) {
        return Some(Blocked::Kernel);
    }
    (!found_source(host_id, source)).then_some(Blocked::NoResult)
}

/// Отказ без обращения к серверу: адрес и пользователь — из записи хоста.
async fn refusal(
    db: &sqlx::SqlitePool,
    host_id: i64,
    kind: Kind,
    source: Option<String>,
    why: Blocked,
) -> Result<FixPrepared, String> {
    let row: Option<(String, i64, String)> =
        sqlx::query_as("SELECT hostname, port, username FROM hosts WHERE id = ?1")
            .bind(host_id)
            .fetch_optional(db)
            .await
            .map_err(|e| crate::errors::opaque("feed", e))?;
    let (hostname, port, user) = row.ok_or_else(|| codes::NOT_FOUND.to_string())?;
    let t = now_ms();
    Ok(FixPrepared {
        prepared_id: Uuid::new_v4().to_string(),
        kind,
        host_id,
        source,
        address: format!("{hostname}:{port}"),
        user,
        host_key_fingerprint: String::new(),
        prepared_at: t,
        expires_at: t + TTL_MS,
        needs_sudo_password: false,
        changes: Vec::new(),
        closes: Vec::new(),
        remains: Vec::new(),
        services: None,
        commands: Vec::new(),
        text_hash: String::new(),
        blocked_by: vec![why],
    })
}

async fn prepare(
    app: AppHandle,
    host_id: i64,
    kind: Kind,
    source: Option<String>,
) -> Result<FixPrepared, String> {
    let state = app.state::<AppState>();
    if let Some(why) = refused_early(&state, host_id, source.as_deref()).await {
        return refusal(&state.db, host_id, kind, source, why).await;
    }
    let lock = host_lock(host_id);
    let _one = lock.lock().await;
    let (session, ours) = session_for(&app, host_id).await?;
    let id = Uuid::new_v4().to_string();
    let result = gather(&app, session, host_id, kind, source.as_deref(), &id).await;
    close_if_ours(&app, session, ours).await;
    let prepared = result?;
    let view = prepared.view.clone();
    if view.blocked_by.is_empty() {
        remember(prepared);
    }
    Ok(view)
}

/// Подготовить обновление исходного пакета. Только чтение.
#[tauri::command]
pub async fn feed_fix_prepare(
    app: AppHandle,
    host_id: i64,
    source: String,
) -> Result<FixPrepared, String> {
    if !crate::feed::format::valid_package(&source) {
        return Err(codes::UNEXPECTED.to_string());
    }
    prepare(app, host_id, Kind::Fix, Some(source)).await
}

/// Подготовить «Обновить списки пакетов» (`apt-get update`).
#[tauri::command]
pub async fn feed_lists_prepare(app: AppHandle, host_id: i64) -> Result<FixPrepared, String> {
    prepare(app, host_id, Kind::Lists, None).await
}

// ───────────────────────────── запуск ─────────────────────────────

/// Без `Debug`: внутри пароль sudo.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixRunRequest {
    pub prepared_id: String,
    pub text_hash: String,
    pub sudo_password: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress<'a> {
    run_id: &'a str,
    host_id: i64,
    phase: &'static str,
}

fn progress(app: &AppHandle, run_id: &str, host_id: i64, phase: &'static str) {
    let payload = Progress {
        run_id,
        host_id,
        phase,
    };
    if let Err(e) = app.emit(PROGRESS_EVENT, &payload) {
        warn!(target: "feed", "ход обновления не ушёл в окно: {e}");
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixDone {
    pub run_id: String,
    pub host_id: i64,
    pub kind: Kind,
    pub source: Option<String>,
    /// `updated` | `listsUpdated` | `unchanged` | `failed` | `notStarted` | `connectionLost`.
    pub outcome: &'static str,
    pub blocked_by: Option<Blocked>,
    pub login_ok: Option<bool>,
    pub reboot_required: Option<bool>,
    pub error_code: Option<String>,
}

impl FixDone {
    fn new(run_id: &str, host_id: i64, kind: Kind, source: Option<String>) -> Self {
        Self {
            run_id: run_id.to_string(),
            host_id,
            kind,
            source,
            outcome: "notStarted",
            blocked_by: None,
            login_ok: None,
            reboot_required: None,
            error_code: None,
        }
    }
}

/// Запустить подтверждённое. Ответ — номер прогона; дальше события.
#[tauri::command]
pub async fn feed_fix_run(app: AppHandle, request: FixRunRequest) -> Result<String, String> {
    let state = app.state::<AppState>();
    let prepared = take(&request.prepared_id)?;
    if prepared.view.text_hash.is_empty() || prepared.view.text_hash != request.text_hash {
        return Err(codes::PROTECT_TEXT_CHANGED.to_string());
    }
    let mode = sudo_mode(prepared.sudo, request.sudo_password).map_err(str::to_string)?;
    let run_id = prepared.view.prepared_id.clone();
    let host_id = prepared.view.host_id;
    // Те же замки, что у «Защиты»: один прогон на сервер, и не поверх задачи агента.
    let cancel = register_run(&run_id, host_id, crate::exit_guard::CheckKind::FeedFix)?;
    let Some(hold) = state.queue.hold_human(app.clone(), host_id) else {
        unregister_run(&run_id);
        return Err(codes::PROTECT_AGENT_BUSY.to_string());
    };
    let id = run_id.clone();
    tauri::async_runtime::spawn(async move {
        progress(&app, &id, host_id, "check");
        let done = run(&app, &prepared, &mode, cancel).await;
        drop(hold);
        unregister_run(&id);
        info!(target: "feed", "обновление {id}: {}", done.outcome);
        if let Err(e) = app.emit(DONE_EVENT, &done) {
            warn!(target: "feed", "итог обновления не ушёл в окно: {e}");
        }
    });
    Ok(run_id)
}

/// Остановить. Действует только до начала установки, дальше просьба не читается.
#[tauri::command]
pub fn feed_fix_stop(run_id: String) -> Result<(), String> {
    super::protect::protect_cancel(run_id)
}

async fn run(
    app: &AppHandle,
    prepared: &Prepared,
    mode: &SudoMode,
    cancel: watch::Receiver<bool>,
) -> FixDone {
    let v = &prepared.view;
    let mut done = FixDone::new(&v.prepared_id, v.host_id, v.kind, v.source.clone());
    // Сверка с лентой не должна идти поверх обновления, в том числе от нашего же
    // соединения.
    let lock = host_lock(v.host_id);
    let _one = lock.lock().await;
    // Ленту выключили или хранилище заперли, пока человек читал план.
    let state = app.state::<AppState>();
    if let Some(why) = refused_early(&state, v.host_id, v.source.as_deref()).await {
        done.blocked_by = Some(why);
        return done;
    }
    let (session, ours) = match session_for(app, v.host_id).await {
        Ok(s) => s,
        Err(code) => {
            done.error_code = Some(code);
            return done;
        }
    };
    run_in(app, prepared, mode, &cancel, session, &mut done).await;
    close_if_ours(app, session, ours).await;
    done
}

async fn run_in(
    app: &AppHandle,
    prepared: &Prepared,
    mode: &SudoMode,
    cancel: &watch::Receiver<bool>,
    session: Uuid,
    done: &mut FixDone,
) {
    let v = &prepared.view;
    let state = app.state::<AppState>();
    if let SudoMode::Password(password) = mode {
        if let Err(code) = verify_sudo_password(app, session, password).await {
            done.error_code = Some(code);
            return;
        }
    }
    // Всё ещё то же самое? Собираем заново и сверяем хеш.
    let id = &v.prepared_id;
    match gather(app, session, v.host_id, v.kind, v.source.as_deref(), id).await {
        Err(code) => {
            done.error_code = Some(code);
            return;
        }
        Ok(fresh) => {
            if let Some(why) = fresh.view.blocked_by.first() {
                done.blocked_by = Some(*why);
                return;
            }
            if fresh.view.text_hash != v.text_hash {
                done.blocked_by = Some(Blocked::Changed);
                return;
            }
        }
    }
    let Some(script) = v.commands.first().and_then(|c| fix::start_script(c)) else {
        done.blocked_by = Some(Blocked::Unreadable);
        return;
    };
    if *cancel.borrow() {
        return;
    }
    // Запись — до установки: без неё после обрыва связи итог не узнать.
    if let Err(e) = journal_start(&state.db, v).await {
        done.error_code = Some(crate::errors::opaque("feed", e));
        return;
    }
    progress(app, id, v.host_id, "install");
    let started = exec_script(app, session, mode, &dz_wrap(&script), START_LIMIT).await;
    let exec = SshExecutor {
        app: app.clone(),
        session,
    };
    match started {
        Ok(out) if out.exit_code == Some(0) => {}
        Ok(out) => {
            // Команда не запустилась: на сервере ничего не менялось.
            if out.exit_code == Some(fix::START_BUSY_EXIT) {
                done.blocked_by = Some(Blocked::AlreadyRunning);
            } else {
                done.error_code = Some(codes::FEED_FIX_NOT_STARTED.to_string());
            }
            journal_end(&state.db, id, done.outcome).await;
            return;
        }
        // Ответа нет — могла и начаться. Запись остаётся незакрытой.
        Err(ExecError::Lost | ExecError::Timeout) => {
            done.outcome = "connectionLost";
            return;
        }
    }
    let Some(unit) = wait_unit(&exec, id).await else {
        done.outcome = "connectionLost";
        return;
    };
    progress(app, id, v.host_id, "verify");
    if !settle(app, session, &exec, unit, &v.changes, done).await {
        done.outcome = "connectionLost";
        return;
    }
    // Итог прочитан — отработавшая единица на сервере больше не нужна.
    if exec_script(app, session, mode, &dz_wrap(fix::CLEAN_SCRIPT), START_LIMIT)
        .await
        .is_err()
    {
        warn!(target: "feed", "единица обновления на сервере не убрана");
    }
    if v.kind == Kind::Fix {
        progress(app, id, v.host_id, "verifyLogin");
        let login = check_new_login(app, v.host_id, prepared.by_key, LOGIN_LIMIT).await;
        done.login_ok = Some(login == LoginCheck::Ok);
    }
    journal_end(&state.db, id, done.outcome).await;
}

/// Ждать конца установки. `None` — связь пропала, установка идёт без нас.
async fn wait_unit(exec: &SshExecutor, id: &str) -> Option<UnitState> {
    let mut misses = 0;
    loop {
        tokio::time::sleep(POLL).await;
        match read_for(exec, fix::UNIT_COMMAND, READ_LIMIT).await {
            Ok(text) => match fix::parse_unit(&text) {
                Some((UnitState::Running, _)) => misses = 0,
                Some((state, of)) => {
                    return Some(if of.as_deref() == Some(id) {
                        state
                    } else {
                        UnitState::Absent
                    })
                }
                None => misses += 1,
            },
            Err("session_lost") => return None,
            Err(_) => misses += 1,
        }
        if misses >= POLL_MISSES {
            return None;
        }
    }
}

/// Прочитать, чем кончилось, и заполнить итог. «Обновлено» — только по версиям,
/// которые сервер назвал заново. `false` — прочитать не удалось.
async fn settle(
    app: &AppHandle,
    session: Uuid,
    exec: &SshExecutor,
    unit: UnitState,
    changes: &[Change],
    done: &mut FixDone,
) -> bool {
    let read = async {
        let server = fix::parse_state(&get(exec, fix::STATE_COMMAND).await.ok()?)?;
        let packages = get(exec, fix::PACKAGES_COMMAND).await.ok()?;
        Some((server, packages))
    };
    let Some((server, packages)) = read.await else {
        return false;
    };
    done.reboot_required = Some(server.reboot_required);
    done.outcome = match done.kind {
        Kind::Lists if unit == UnitState::Succeeded => "listsUpdated",
        Kind::Lists => "failed",
        Kind::Fix => {
            let installed = fix::parse_packages(&packages, &server.arch);
            fix_outcome(unit, changes, installed.as_deref().unwrap_or(&[]))
        }
    };
    if done.outcome == "notStarted" {
        done.error_code = Some(codes::FEED_FIX_NOT_STARTED.to_string());
    }
    // Экран и «сказанное» должны знать о новых версиях.
    if done.kind == Kind::Fix {
        let state = app.state::<AppState>();
        if let Some(feed) = usable(&state).await {
            check_session(app, done.host_id, session, &feed, false).await;
        }
    }
    true
}

/// Единица пропала (сервер перезагрузили, или она и не начиналась) — судим по
/// версиям: новые — обновлено, все прежние — не начиналось.
fn fix_outcome(unit: UnitState, changes: &[Change], installed: &[Installed]) -> &'static str {
    match (unit, fix::applied(changes, installed)) {
        (UnitState::Succeeded | UnitState::Absent, true) => "updated",
        (UnitState::Succeeded, false) => "unchanged",
        (UnitState::Absent, false) if fix::untouched(changes, installed) => "notStarted",
        _ => "failed",
    }
}

// ───────────────────────────── журнал и «Узнать итог» ─────────────────────────────
//
// `feed_fix_runs` — журнал действий человека на сервере: остаётся и при выключенной
// ленте, уходит вместе с сервером. Только это устройство: не в синхронизации, не
// агенту, не в отчётах о сбоях и не в журнале программы.

/// Списки пакетов обновлены нами меньше часа назад.
async fn lists_fresh(db: &sqlx::SqlitePool, host_id: i64) -> bool {
    let fresh = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM feed_fix_runs WHERE host_id = ?1 AND kind = 'lists' \
         AND outcome = 'listsUpdated' AND finished_at > ?2",
    )
    .bind(host_id)
    .bind(now() - 60 * 60)
    .fetch_one(db)
    .await;
    match fresh {
        Ok(n) => n > 0,
        Err(e) => {
            warn!(target: "feed", "не прочитан журнал обновлений: {e}");
            false
        }
    }
}

async fn journal_start(db: &sqlx::SqlitePool, v: &FixPrepared) -> Result<(), sqlx::Error> {
    let changes = serde_json::to_string(&v.changes).unwrap_or_else(|_| "[]".to_string());
    let mut tx = db.begin().await?;
    // Прежние незакрытые: на сервере их уже нет, итог не узнать.
    sqlx::query(
        "UPDATE feed_fix_runs SET finished_at = ?2, outcome = 'unknown' \
         WHERE host_id = ?1 AND finished_at IS NULL",
    )
    .bind(v.host_id)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO feed_fix_runs (id, host_id, kind, source, changes, text_hash, started_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(&v.prepared_id)
    .bind(v.host_id)
    .bind(v.kind.as_str())
    .bind(&v.source)
    .bind(changes)
    .bind(&v.text_hash)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

async fn journal_end(db: &sqlx::SqlitePool, id: &str, outcome: &str) {
    let saved = sqlx::query("UPDATE feed_fix_runs SET finished_at = ?2, outcome = ?3 WHERE id = ?1")
        .bind(id)
        .bind(now())
        .bind(outcome)
        .execute(db)
        .await;
    if let Err(e) = saved {
        warn!(target: "feed", "итог обновления не записан: {e}");
    }
}

/// Последняя установка, итог которой мы не знаем.
async fn journal_open(
    db: &sqlx::SqlitePool,
    host_id: i64,
) -> Result<Option<(String, Kind, Option<String>, Vec<Change>)>, sqlx::Error> {
    let row: Option<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT id, kind, source, changes FROM feed_fix_runs \
         WHERE host_id = ?1 AND finished_at IS NULL ORDER BY started_at DESC LIMIT 1",
    )
    .bind(host_id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(id, kind, source, changes)| {
        let kind = if kind == "lists" { Kind::Lists } else { Kind::Fix };
        (id, kind, source, serde_json::from_str(&changes).unwrap_or_default())
    }))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixState {
    /// `none` | `running` | `finished`.
    pub state: &'static str,
    pub done: Option<FixDone>,
}

impl FixState {
    fn only(state: &'static str) -> Self {
        Self { state, done: None }
    }
}

/// «Узнать итог» после обрыва связи: читает сервер, ничего на нём не меняет.
#[tauri::command]
pub async fn feed_fix_state(
    state: State<'_, AppState>,
    app: AppHandle,
    host_id: i64,
) -> Result<FixState, String> {
    let open = journal_open(&state.db, host_id)
        .await
        .map_err(|e| crate::errors::opaque("feed", e))?;
    let Some((id, kind, source, changes)) = open else {
        return Ok(FixState::only("none"));
    };
    if run_active(&id) {
        return Ok(FixState::only("running"));
    }
    let lock = host_lock(host_id);
    let _one = lock.lock().await;
    let (session, ours) = session_for(&app, host_id).await?;
    let exec = SshExecutor {
        app: app.clone(),
        session,
    };
    let mut done = FixDone::new(&id, host_id, kind, source);
    let result = async {
        let text = read_for(&exec, fix::UNIT_COMMAND, READ_LIMIT)
            .await
            .map_err(read_error)?;
        let unit = match fix::parse_unit(&text) {
            None => return Err(codes::PROTECT_UNREADABLE.to_string()),
            Some((unit, of)) if of.as_deref() == Some(id.as_str()) => unit,
            // Наша отработала и её сменила другая, или её нет вовсе.
            Some(_) => UnitState::Absent,
        };
        if unit == UnitState::Running {
            return Ok(false);
        }
        if !settle(&app, session, &exec, unit, &changes, &mut done).await {
            return Err(codes::AUDIT_SESSION_LOST.to_string());
        }
        Ok(true)
    }
    .await;
    close_if_ours(&app, session, ours).await;
    if !result? {
        return Ok(FixState::only("running"));
    }
    journal_end(&state.db, &id, done.outcome).await;
    Ok(FixState {
        state: "finished",
        done: Some(done),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;
    use sqlx::SqlitePool;

    fn view(id: &str, host_id: i64) -> FixPrepared {
        FixPrepared {
            prepared_id: id.into(),
            kind: Kind::Fix,
            host_id,
            source: Some("openssl".into()),
            address: "h:22".into(),
            user: "u".into(),
            host_key_fingerprint: "k".into(),
            prepared_at: now_ms(),
            expires_at: now_ms() + TTL_MS,
            needs_sudo_password: false,
            changes: vec![Change {
                package: "libssl3".into(),
                from: Some("1".into()),
                to: "2".into(),
                added: false,
            }],
            closes: vec!["CVE-1".into()],
            remains: Vec::new(),
            services: None,
            commands: vec!["c".into()],
            text_hash: "h".into(),
            blocked_by: Vec::new(),
        }
    }

    fn prepared(id: &str, host_id: i64) -> Prepared {
        Prepared {
            view: view(id, host_id),
            sudo: Sudo::Root,
            by_key: true,
        }
    }

    #[test]
    fn a_preparation_runs_once_and_not_after_its_time() {
        remember(prepared("once", -1));
        assert!(take("once").is_ok());
        assert!(take("once").is_err());
        let mut old = prepared("old", -2);
        old.view.expires_at = now_ms() - 1;
        remember(old);
        assert!(take("old").is_err());
        // Новая подготовка того же сервера отменяет прежнюю.
        remember(prepared("first", -3));
        remember(prepared("second", -3));
        assert!(take("first").is_err());
        assert!(take("second").is_ok());
    }

    #[test]
    fn the_hash_covers_everything_the_person_agrees_to() {
        let base = view("a", 1);
        let hash = text_hash(&base, "r");
        assert_eq!(hash, text_hash(&base, "r"));
        assert_ne!(hash, text_hash(&base, "other"));
        let edits: [fn(&mut FixPrepared); 6] = [
            |v| v.address.push('x'),
            |v| v.host_key_fingerprint.push('x'),
            |v| v.changes[0].to.push('1'),
            |v| v.closes.clear(),
            |v| v.remains.push("CVE-2".into()),
            |v| v.commands[0].push('x'),
        ];
        for (i, edit) in edits.iter().enumerate() {
            let mut v = base.clone();
            edit(&mut v);
            assert_ne!(hash, text_hash(&v, "r"), "{i}");
        }
        // Службы меняются сами: из-за них подтверждение не сгорает.
        let mut v = base.clone();
        v.services = Some(vec!["ssh.service".into()]);
        assert_eq!(hash, text_hash(&v, "r"));
    }

    #[test]
    fn updated_is_said_only_when_the_versions_are_there() {
        let changes = view("a", 1).changes;
        let with = |version: &str| {
            vec![Installed {
                name: "libssl3".into(),
                version: version.into(),
                source: "openssl".into(),
                source_version: version.into(),
                held: false,
            }]
        };
        let (old, new) = (with("1"), with("2"));
        assert_eq!(fix_outcome(UnitState::Succeeded, &changes, &new), "updated");
        assert_eq!(fix_outcome(UnitState::Succeeded, &changes, &old), "unchanged");
        assert_eq!(fix_outcome(UnitState::Failed, &changes, &new), "failed");
        assert_eq!(fix_outcome(UnitState::Absent, &changes, &new), "updated");
        // Единицы нет: прежняя версия — не начиналось, непонятная — не вышло.
        assert_eq!(fix_outcome(UnitState::Absent, &changes, &old), "notStarted");
        assert_eq!(fix_outcome(UnitState::Absent, &changes, &with("1.5")), "failed");
        assert_eq!(fix_outcome(UnitState::Absent, &changes, &[]), "failed");
        assert_eq!(fix_outcome(UnitState::Succeeded, &changes, &[]), "unchanged");
    }

    #[tokio::test]
    async fn an_unfinished_run_is_found_until_its_end_is_known() {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::MIGRATOR.run(&db).await.unwrap();
        let host = add_host(&db).await;
        assert!(journal_open(&db, host).await.unwrap().is_none());
        journal_start(&db, &view("one", host)).await.unwrap();
        let (id, kind, source, changes) = journal_open(&db, host).await.unwrap().unwrap();
        assert_eq!((id.as_str(), kind, source.as_deref()), ("one", Kind::Fix, Some("openssl")));
        assert_eq!(changes, view("one", host).changes);
        // Новый запуск закрывает прежний, чей итог уже не узнать.
        journal_start(&db, &view("two", host)).await.unwrap();
        assert_eq!(journal_open(&db, host).await.unwrap().unwrap().0, "two");
        journal_end(&db, "two", "updated").await;
        assert!(journal_open(&db, host).await.unwrap().is_none());

        assert!(!lists_fresh(&db, host).await, "обновляли пакет, а не списки");
        let mut lists = view("three", host);
        lists.kind = Kind::Lists;
        journal_start(&db, &lists).await.unwrap();
        journal_end(&db, "three", "listsUpdated").await;
        assert!(lists_fresh(&db, host).await);

        let refused = refusal(&db, host, Kind::Fix, None, Blocked::NoResult).await.unwrap();
        assert!(refused.commands.is_empty() && refused.text_hash.is_empty());
        assert_eq!(refused.address, "h.example:22");
    }

    async fn add_host(db: &SqlitePool) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES ('a', 'h.example', 22, 'u', 'agent', ?1) RETURNING id",
        )
        .bind(crate::db::new_sync_id())
        .fetch_one(db)
        .await
        .unwrap()
    }
}
