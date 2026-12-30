//! «Защита» (#321): каталог и подготовка прогона.
//!
//! Подготовка только читает сервер закрытой пробой (`protect::probe`), по тем
//! же правилам, что аудит: вывод недоверенный, мусор — «нельзя подготовить».
//! Ничего не меняет на сервере; запуск — отдельная команда окна (К5) после
//! подтверждения.

use crate::audit::runner::Executor;
use crate::commands::audit::{wait_connected, SshExecutor, WaitFailed};
use crate::errors::codes;
use crate::exit_guard::CheckKind;
use crate::protect::plan::{self, Phase};
use crate::protect::prepare::{self, CatalogProtocol, Context, PreparedView, PREPARED_TTL_MS};
use crate::protect::run::{self, Env, ExecError, Failure, IfGone, LoginCheck, Outcome, StepOut};
use crate::protect::{self, probe};
use crate::ssh::login_method::LoginMethod;
use crate::ssh::session::SessionCmd;
use crate::ssh::session::{ExecLimit, SudoPassword};
use crate::AppState;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::Emitter;
use tauri::{AppHandle, Manager, State};
use tokio::sync::oneshot;
use tokio::sync::watch;
use uuid::Uuid;

/// Срок пробы: у неё внутри `sshd -T` на 25 секунд.
const PROBE_LIMIT: Duration = Duration::from_secs(30);
/// Сколько подготовок держим одновременно.
const MAX_PREPARED: usize = 16;

fn store() -> &'static Mutex<HashMap<String, Context>> {
    static STORE: OnceLock<Mutex<HashMap<String, Context>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Подготовка по номеру; просроченную убирает.
pub(crate) fn prepared(id: &str) -> Result<Context, String> {
    let mut map = store()
        .lock()
        .map_err(|_| codes::PROTECT_EXPIRED.to_string())?;
    let now = now_ms();
    map.retain(|_, c| now < c.prepared_at + PREPARED_TTL_MS);
    map.get(id)
        .cloned()
        .ok_or_else(|| codes::PROTECT_EXPIRED.to_string())
}

/// Взять подготовку и убрать её одним замком: двое не запустят одну и ту же.
fn take_prepared(id: &str) -> Result<Context, String> {
    let mut map = store()
        .lock()
        .map_err(|_| codes::PROTECT_EXPIRED.to_string())?;
    let now = now_ms();
    map.retain(|_, c| now < c.prepared_at + PREPARED_TTL_MS);
    map.remove(id)
        .ok_or_else(|| codes::PROTECT_EXPIRED.to_string())
}

fn remember(ctx: Context) {
    if let Ok(mut map) = store().lock() {
        let now = now_ms();
        map.retain(|_, c| now < c.prepared_at + PREPARED_TTL_MS);
        // Самую старую — прочь, если набралось много.
        while map.len() >= MAX_PREPARED {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, c)| c.prepared_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
        map.insert(ctx.prepared_id.clone(), ctx);
    }
}

/// Закрытый каталог для окна: протоколы, меры, ключи локалей, находки.
/// Сервера не касается.
#[tauri::command]
pub fn protect_catalog() -> Vec<CatalogProtocol> {
    prepare::catalog_view()
}

/// Своё соединение без вкладки. Вкладка могла войти иначе (паролем, когда ключ
/// есть), а «чем вошли» решает, можно ли отключать пароль: мерить надо тем
/// входом, который проверит и новое соединение.
pub(crate) async fn session_for(app: &AppHandle, host_id: i64) -> Result<(Uuid, bool), String> {
    let response =
        crate::commands::ssh::sftp_connect(app.state::<AppState>(), app.clone(), host_id, None).await?;
    // Отмены у подготовки нет: отправитель живёт до конца ожидания.
    let (_keep, mut never) = watch::channel(false);
    match wait_connected(app, response.session_id, &mut never).await {
        Ok(()) => Ok((response.session_id, true)),
        Err(WaitFailed::Cancelled) => Err(codes::AUDIT_NOT_CONNECTED.to_string()),
        Err(WaitFailed::Failed(code)) => Err(code),
    }
}

fn protocol_of(id: &str) -> Result<&'static protect::Protocol, String> {
    // Протокол, не прошедший живые проверки (П5), не принимается и прямым вызовом.
    protect::protocol(id)
        .filter(|p| protect::offered(p.id))
        .ok_or_else(|| codes::PROTECT_UNKNOWN_PROTOCOL.to_string())
}

/// Ключи sysctl, которые читает проба: все ключи каталога, без повторов.
fn catalog_keys() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = protect::protocols()
        .iter()
        .filter(|p| {
            p.measures
                .first()
                .is_some_and(|m| m.check == protect::Check::Sysctl)
        })
        .flat_map(|p| {
            p.measures
                .iter()
                .flat_map(|m| m.lines.iter().map(|l| l.key))
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Подготовить прогон: прочитать сервер и собрать всё, что покажет окно.
#[tauri::command]
pub async fn protect_prepare(
    app: AppHandle,
    host_id: i64,
    protocol_id: String,
    sudo_password: Option<String>,
) -> Result<PreparedView, String> {
    prepare_inner(app, host_id, protocol_id, false, sudo_password).await
}

/// Подготовить «Снять меры Darwaza»: убрать свой файл протокола. Запуск —
/// тот же `protect_run` (пустой выбор мер и значений, хеш из подготовки).
#[tauri::command]
pub async fn protect_prepare_removal(
    app: AppHandle,
    host_id: i64,
    protocol_id: String,
    sudo_password: Option<String>,
) -> Result<PreparedView, String> {
    prepare_inner(app, host_id, protocol_id, true, sudo_password).await
}

async fn prepare_inner(
    app: AppHandle,
    host_id: i64,
    protocol_id: String,
    remove: bool,
    sudo_password: Option<String>,
) -> Result<PreparedView, String> {
    let protocol = protocol_of(&protocol_id)?;
    let (session, opened_here) = session_for(&app, host_id).await?;

    let result = read_server(
        &app,
        session,
        host_id,
        protocol.id,
        remove,
        sudo_password.map(SudoPassword::new),
    )
    .await;

    if opened_here {
        let ssh = &app.state::<AppState>().ssh;
        ssh.cancel_prompts(session).await;
        let _ = ssh.send_cmd(session, SessionCmd::Disconnect).await;
    }
    let ctx = result?;
    let view = prepare::evaluate(&ctx, None).map_err(|e| {
        tracing::warn!(target: "protect", "подготовка не собралась: {e:?}");
        codes::PROTECT_UNREADABLE.to_string()
    })?;
    remember(ctx);
    Ok(view)
}

async fn read_server(
    app: &AppHandle,
    session: Uuid,
    host_id: i64,
    protocol_id: &'static str,
    remove: bool,
    sudo_password: Option<SudoPassword>,
) -> Result<Context, String> {
    let state = app.state::<AppState>();
    let info = state
        .ssh
        .lookup(session)
        .await
        .ok_or_else(|| codes::AUDIT_SESSION_LOST.to_string())?;
    // Чем вошли — знает ядро. Неизвестно (сессия старше этой версии) — не по ключу.
    let login = state
        .ssh
        .login_of(session)
        .await
        .unwrap_or(LoginMethod::Questions);
    let fingerprint = crate::agent::trust::host_fingerprint(&state.db, host_id)
        .await
        .ok_or_else(|| codes::NOT_FOUND.to_string())?;

    let keys = catalog_keys();
    let script = probe::script(&keys);
    let exec = SshExecutor {
        app: app.clone(),
        session,
    };
    let raw = exec
        .exec(probe::wrap(&script), PROBE_LIMIT)
        .await
        .map_err(|e| {
            tracing::warn!(target: "protect", "проба не отработала: {e:?}");
            codes::PROTECT_UNREADABLE.to_string()
        })?;
    if raw.truncated || raw.exit_code != Some(0) {
        return Err(codes::PROTECT_UNREADABLE.to_string());
    }
    let mut facts =
        probe::parse(&raw.stdout, &keys).map_err(|_| codes::PROTECT_UNREADABLE.to_string())?;

    // Нужен пароль sudo: спрашиваем до подготовки, проверяем одной попыткой и
    // с ним читаем `sshd -T` — без него действующие настройки неизвестны, и
    // меры П1 «нельзя проверить».
    // Права для дальнейших чтений от root: root, `sudo -n` или проверенный пароль.
    let mut read_mode: Option<SudoMode> = match facts.sudo {
        probe::Sudo::Root => Some(SudoMode::Root),
        probe::Sudo::NoPassword => Some(SudoMode::NoPassword),
        _ => None,
    };
    if facts.sudo == probe::Sudo::NeedsPassword {
        let password =
            sudo_password.ok_or_else(|| codes::PROTECT_NEED_SUDO_PASSWORD.to_string())?;
        verify_sudo_password(app, session, &password).await?;
        let wants_sshd = protect::protocol(protocol_id).is_some_and(|p| p.can_lock_out);
        let mode = SudoMode::Password(password);
        if wants_sshd && facts.sshd.is_none() {
            let out = exec_script(app, session, &mode, SSHD_T_SCRIPT, PROBE_LIMIT)
                .await
                .map_err(|_| codes::PROTECT_UNREADABLE.to_string())?;
            let lines: Vec<String> = out.stdout.lines().map(str::to_string).collect();
            facts.sshd = probe::parse_sshd_t(&lines);
        }
        read_mode = Some(mode);
    }

    // П2: состояние ufw, правила, порты — читаются от root, только чтение.
    if protocol_id == "firewall" {
        if let Some(mode) = &read_mode {
            let out = exec_script(app, session, mode, probe::FIREWALL_SCRIPT, PROBE_LIMIT)
                .await
                .map_err(|_| codes::PROTECT_UNREADABLE.to_string())?;
            facts.s2.fw = probe::parse_firewall(&out.stdout);
        }
    }

    if protocol_id == "updates" {
        facts.s2.timers_ours = load_timers_ours(&state.db, host_id).await;
    }
    if protocol_id == "firewall" {
        facts.s2.ufw_ours = load_ufw_ours(&state.db, host_id).await;
    }

    Ok(Context {
        prepared_id: Uuid::new_v4().to_string(),
        protocol_id,
        host_id,
        address: info.address,
        user: info.user,
        fingerprint,
        host_key: crate::traces::server_key(session).unwrap_or_default(),
        prepared_at: now_ms(),
        login,
        facts,
        remove,
    })
}

/// Таймеры apt, которые включила Darwaza (запись на устройстве).
async fn load_timers_ours(db: &sqlx::SqlitePool, host_id: i64) -> Vec<&'static str> {
    let saved: Option<String> = sqlx::query_scalar(
        "SELECT enabled_timers FROM protect_state WHERE host_id = ?1 AND measure_id = 'updates.c5'",
    )
    .bind(host_id)
    .fetch_optional(db)
    .await
    .unwrap_or_else(|e| {
        tracing::warn!(target: "protect", "таймеры из состояния не прочитаны: {e}");
        None
    });
    saved
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(protect::plan::apt_timer)
        .collect()
}

/// Запись на устройстве: ufw на этом сервере включила Darwaza.
async fn load_ufw_ours(db: &sqlx::SqlitePool, host_id: i64) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM protect_state WHERE host_id = ?1 AND measure_id = 'firewall.e3-ufw'",
    )
    .bind(host_id)
    .fetch_optional(db)
    .await
    .unwrap_or_else(|e| {
        tracing::warn!(target: "protect", "запись о ufw не прочитана: {e}");
        None
    })
    .is_some()
}

/// Пересобрать текст под другой выбор мер и значений, без обращения к серверу.
/// Подготовка (и её пять минут) остаются прежними; хеш меняется вместе с текстом.
#[tauri::command]
pub fn protect_preview(
    prepared_id: String,
    measure_ids: Vec<String>,
    choices: HashMap<String, String>,
    open_ports: Vec<String>,
) -> Result<PreparedView, String> {
    let ctx = prepared(&prepared_id)?;
    let mut pairs: Vec<(String, String)> = choices.into_iter().collect();
    // П2: порты, которые человек оставляет открытыми, идут парами `open`.
    pairs.extend(open_ports.into_iter().map(|spec| ("open".to_string(), spec)));
    prepare::evaluate(&ctx, Some((measure_ids.as_slice(), pairs.as_slice()))).map_err(|e| {
        tracing::warn!(target: "protect", "текст не собрался: {e:?}");
        codes::PROTECT_UNREADABLE.to_string()
    })
}

// ───────────────────────────── запуск (К5–К7) ─────────────────────────────

pub const PROTECT_PROGRESS_EVENT: &str = "protect://progress";
pub const PROTECT_DONE_EVENT: &str = "protect://done";

/// Идущие прогоны: номер → (сервер, остановка). Один прогон на сервер.
struct Running {
    host_id: i64,
    kind: CheckKind,
    cancel: watch::Sender<bool>,
    /// Что будет, если программа исчезнет, и когда это стало известно. `None` —
    /// не прогон «Защиты» (уборка следа, обновление пакетов).
    if_gone: Option<(IfGone, tokio::time::Instant)>,
}

fn runs() -> &'static Mutex<HashMap<String, Running>> {
    static RUNS: OnceLock<Mutex<HashMap<String, Running>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Без `Debug`: в запросе пароль sudo, и случайный `{:?}` не должен его вынести.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    pub prepared_id: String,
    pub measure_ids: Vec<String>,
    pub choices: HashMap<String, String>,
    /// П2: порты, которые человек оставляет открытыми (`443/tcp`); у остальных пусто.
    #[serde(default)]
    pub open_ports: Vec<String>,
    /// Хеш текста, который видел человек.
    pub text_hash: String,
    /// П5: человек отдельно согласился, что его адрес не исключён из блокировки.
    /// Нужно, только когда `PreparedView::no_client_address`.
    #[serde(default)]
    pub accept_no_address: bool,
    /// Пароль sudo: до конца прогона, потом затирается; в журнал не пишется.
    pub sudo_password: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressPayload {
    run_id: String,
    measure_id: Option<String>,
    phase: Phase,
    dead_hand_left: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DonePayload {
    run_id: String,
    host_id: i64,
    protocol_id: String,
    outcomes: HashMap<String, &'static str>,
    error_code: Option<String>,
}

/// Как выполняются шаги: от root, `sudo -n` или `sudo -k -S` с паролем на входе.
pub(crate) enum SudoMode {
    Root,
    NoPassword,
    Password(SudoPassword),
}

const ENV_PREFIX: &str = "/usr/bin/env PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C /bin/sh -s";

/// Только действующие настройки sshd: читаются с паролем sudo, когда проба без
/// него не смогла.
const SSHD_T_SCRIPT: &str = "timeout 25 sshd -T 2>/dev/null; echo \"rc=$?\"";

/// Проверка пароля отдельной командой: на входе только он. `-k` забывает
/// запомненное, поэтому пароль действительно спрашивают и сверяют.
const VERIFY_SUDO_COMMAND: &str = "LC_ALL=C sudo -k -S -p \"\" true";

/// Команда для шагов. С паролем — `-k -S -p ""`: sudo обязан спросить и прочитать
/// одну строку, остальной вход идёт скрипту.
pub(crate) fn step_command(mode: &SudoMode) -> String {
    match mode {
        SudoMode::Root => format!("/usr/bin/env -i {}", &ENV_PREFIX["/usr/bin/env ".len()..]),
        SudoMode::NoPassword => format!("sudo -n {ENV_PREFIX}"),
        SudoMode::Password(_) => format!("sudo -k -S -p \"\" {ENV_PREFIX}"),
    }
}

/// Как будут выполняться шаги, по тому, что сказала проба, и паролю человека.
/// Нужен пароль, а его нет — отдельный код: окно спросит и повторит.
pub(crate) fn sudo_mode(
    sudo: probe::Sudo,
    password: Option<String>,
) -> Result<SudoMode, &'static str> {
    match sudo {
        probe::Sudo::Root => Ok(SudoMode::Root),
        probe::Sudo::NoPassword => Ok(SudoMode::NoPassword),
        probe::Sudo::NeedsPassword => match password.filter(|p| !p.is_empty()) {
            Some(p) => Ok(SudoMode::Password(SudoPassword::new(p))),
            None => Err(codes::PROTECT_NEED_SUDO_PASSWORD),
        },
        probe::Sudo::None => Err(codes::PROTECT_HOST_CHANGED),
    }
}

/// Итог проверки пароля: подошёл — выход 0; не подошёл — стоп с кодом, второй
/// попытки нет (sudo считает неудачи и блокирует); связь — «нельзя прочитать».
pub(crate) fn password_verdict(answer: Result<StepOut, ExecError>) -> Result<(), &'static str> {
    match answer {
        Ok(out) if out.exit_code == Some(0) => Ok(()),
        Ok(_) => Err(codes::PROTECT_SUDO_PASSWORD_WRONG),
        Err(_) => Err(codes::PROTECT_UNREADABLE),
    }
}

/// Выполнить готовый скрипт на сервере через выбранный способ повышения прав.
pub(crate) async fn exec_script(
    app: &AppHandle,
    session: Uuid,
    mode: &SudoMode,
    script: &str,
    limit: Duration,
) -> Result<StepOut, ExecError> {
    let state = app.state::<AppState>();
    // Пароль идёт первой строкой входа, за ним скрипт; sudo читает только строку.
    let mut input: Vec<u8> = Vec::new();
    if let SudoMode::Password(p) = mode {
        input.extend_from_slice(&p.stdin_line()[..]);
    }
    input.extend_from_slice(script.as_bytes());
    if !script.ends_with('\n') {
        input.push(b'\n');
    }
    send_script(&state, session, step_command(mode), input, limit).await
}

async fn send_script(
    state: &AppState,
    session: Uuid,
    command: String,
    input: Vec<u8>,
    limit: Duration,
) -> Result<StepOut, ExecError> {
    let (tx, rx) = oneshot::channel();
    let sent = state
        .ssh
        .send_cmd(
            session,
            SessionCmd::ExecScript {
                command,
                stdin: zeroize::Zeroizing::new(input),
                limit: ExecLimit::Fail(limit),
                responder: tx,
            },
        )
        .await;
    if sent.is_err() {
        return Err(ExecError::Lost);
    }
    match rx.await {
        Ok(Ok(result)) => Ok(StepOut {
            stdout: result.stdout,
            exit_code: result.exit_code,
        }),
        Ok(Err(code)) if code == codes::SSH_COMMAND_TIMEOUT => Err(ExecError::Timeout),
        Ok(Err(_)) | Err(_) => Err(ExecError::Lost),
    }
}

/// Проверить пароль sudo одной попыткой, на входе только он.
pub(crate) async fn verify_sudo_password(
    app: &AppHandle,
    session: Uuid,
    password: &SudoPassword,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let answer = send_script(
        &state,
        session,
        VERIFY_SUDO_COMMAND.to_string(),
        password.stdin_line().to_vec(),
        Duration::from_secs(20),
    )
    .await;
    password_verdict(answer).map_err(str::to_string)
}

struct SessionEnv {
    app: AppHandle,
    session: Uuid,
    host_id: i64,
    run_id: String,
    mode: SudoMode,
    require_key: bool,
    cancel: watch::Receiver<bool>,
    started: tokio::time::Instant,
    /// Последняя фаза и сколько секунд оставалось у «мёртвой руки» тогда:
    /// по этому ответу тикер шлёт отсчёт раз в секунду, окно не считает само.
    ticker: std::sync::Arc<Mutex<(Phase, Option<(u32, tokio::time::Instant)>)>>,
}

/// Войти заново: отдельный TCP, проверка ключа сервера и вход тем же способом,
/// что у человека. Успех нынешней сессии не в счёт. Соединение тут же закрывается.
pub(crate) async fn check_new_login(
    app: &AppHandle,
    host_id: i64,
    require_key: bool,
    limit: Duration,
) -> LoginCheck {
    let attempt = async {
        let response =
            crate::commands::ssh::sftp_connect(app.state::<AppState>(), app.clone(), host_id, None)
                .await
                .map_err(|_| LoginCheck::Failed)?;
        let (_keep, mut never) = watch::channel(false);
        let waited = wait_connected(app, response.session_id, &mut never).await;
        let state = app.state::<AppState>();
        let method = state.ssh.login_of(response.session_id).await;
        state.ssh.cancel_prompts(response.session_id).await;
        let _ = state
            .ssh
            .send_cmd(response.session_id, SessionCmd::Disconnect)
            .await;
        waited.map_err(|_| LoginCheck::Failed)?;
        // Вошли по ключу, если и человек входил так: иначе отказ от пароля
        // оставил бы ему только то, чем он не входит.
        match method {
            Some(m) if !require_key || m.by_key() => Ok(()),
            _ => Err(LoginCheck::Failed),
        }
    };
    match tokio::time::timeout(limit, attempt).await {
        Ok(Ok(())) => LoginCheck::Ok,
        Ok(Err(check)) => check,
        Err(_) => LoginCheck::Timeout,
    }
}

impl Env for SessionEnv {
    fn exec<'a>(&'a self, script: &'a str, limit: Duration) -> run::StepFuture<'a> {
        Box::pin(async move {
            // Шаг идёт внутри функции `dz`: оболочка читает скрипт целиком, `set -eu`
            // останавливает на первой ошибке, `</dev/null` не даёт съесть остаток входа.
            let wrapped = plan::dz_wrap(script);
            exec_script(&self.app, self.session, &self.mode, &wrapped, limit).await
        })
    }

    fn verify_login(&self, limit: Duration) -> run::LoginFuture<'_> {
        Box::pin(check_new_login(&self.app, self.host_id, self.require_key, limit))
    }

    fn progress(&self, phase: Phase, dead_hand_left: Option<u32>) {
        if let Ok(mut last) = self.ticker.lock() {
            *last = (
                phase,
                dead_hand_left.map(|n| (n, tokio::time::Instant::now())),
            );
        }
        let payload = ProgressPayload {
            run_id: self.run_id.clone(),
            measure_id: None,
            phase,
            dead_hand_left,
        };
        if let Err(e) = self.app.emit(PROTECT_PROGRESS_EVENT, &payload) {
            tracing::warn!(target: "protect", "событие хода не ушло: {e}");
        }
    }

    fn if_gone(&self, state: IfGone) {
        note_if_gone(&self.run_id, state);
    }

    fn cancelled(&self) -> bool {
        *self.cancel.borrow()
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

/// Фаза и оставшиеся секунды «мёртвой руки» сейчас; `None`, пока она не взведена.
fn ticker_state(
    ticker: &std::sync::Arc<Mutex<(Phase, Option<(u32, tokio::time::Instant)>)>>,
) -> Option<(Phase, u32)> {
    let last = ticker.lock().ok()?;
    let (phase, armed) = *last;
    let (left, at) = armed?;
    Some((phase, seconds_left(left, at.elapsed())))
}

fn failure_code(why: &Failure) -> &'static str {
    match why {
        Failure::Locked => "errors.protectLocked",
        Failure::StepFailed(_) => "errors.protectStepFailed",
        Failure::ValueMismatch => "errors.protectValueMismatch",
        Failure::LoginFailed => "errors.protectLoginFailed",
        Failure::Timeout(_) => "errors.protectTimeout",
        Failure::Cancelled => "errors.protectCancelled",
        Failure::Lost => "errors.protectLost",
        Failure::TimerInterfered => "errors.protectServerRolledBack",
    }
}

/// Итог по каждой мере и код ошибки. Меры, что уже держались, — `unchanged`.
fn outcomes_of(
    outcome: &Outcome,
    picked: &[String],
    held: &[String],
    removal: bool,
) -> (HashMap<String, &'static str>, Option<String>) {
    let (word, why): (&'static str, Option<&Failure>) = match outcome {
        Outcome::Done => (if removal { "removed" } else { "done" }, None),
        Outcome::NothingChanged { why } => ("skipped", Some(why)),
        Outcome::RolledBack { why } => ("rolledBack", Some(why)),
        Outcome::RollbackFailed { why } => ("rollbackFailed", Some(why)),
        Outcome::ServerWillRollBack { why } => ("serverRolledBack", Some(why)),
        Outcome::AppliedUnconfirmed { why } => ("appliedUnconfirmed", Some(why)),
    };
    // Выбранным — итог прогона; «уже держится» — только тем, что и правда держатся.
    // Невыбранные и «нельзя» в итог не попадают: окно не должно говорить о них.
    let mut map = HashMap::new();
    for id in picked {
        map.insert(id.clone(), word);
    }
    for id in held {
        map.entry(id.clone()).or_insert("unchanged");
    }
    (map, why.map(|w| failure_code(w).to_string()))
}

/// Занять сервер под прогон: один на сервер.
pub(crate) fn register_run(
    run_id: &str,
    host_id: i64,
    kind: CheckKind,
) -> Result<watch::Receiver<bool>, String> {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let mut map = runs()
        .lock()
        .map_err(|_| codes::PROTECT_RUNNING.to_string())?;
    if map.values().any(|r| r.host_id == host_id) {
        return Err(codes::PROTECT_RUNNING.to_string());
    }
    map.insert(
        run_id.to_string(),
        Running {
            host_id,
            kind,
            cancel: cancel_tx,
            if_gone: None,
        },
    );
    Ok(cancel_rx)
}

/// Отметить, чем кончится внезапный выход посреди этого прогона.
fn note_if_gone(run_id: &str, state: IfGone) {
    if let Ok(mut map) = runs().lock() {
        if let Some(running) = map.get_mut(run_id) {
            running.if_gone = Some((state, tokio::time::Instant::now()));
        }
    }
}

/// Идущие прогоны: сервер, что идёт и что будет, если программа исчезнет
/// сейчас (у взведённого таймера — сколько секунд осталось).
pub(crate) fn running() -> Vec<(i64, CheckKind, Option<IfGone>)> {
    let Ok(map) = runs().lock() else {
        return Vec::new();
    };
    map.values()
        .map(|r| {
            let if_gone = r.if_gone.map(|(state, since)| match state {
                IfGone::WillReturn { seconds } => IfGone::WillReturn {
                    seconds: seconds_left(seconds, since.elapsed()),
                },
                other => other,
            });
            (r.host_id, r.kind, if_gone)
        })
        .collect()
}

fn seconds_left(armed_for: u32, spent: Duration) -> u32 {
    armed_for.saturating_sub(u32::try_from(spent.as_secs()).unwrap_or(u32::MAX))
}

/// Идёт ли этот прогон в программе прямо сейчас.
pub(crate) fn run_active(run_id: &str) -> bool {
    runs().lock().is_ok_and(|map| map.contains_key(run_id))
}

pub(crate) fn unregister_run(run_id: &str) {
    if let Ok(mut map) = runs().lock() {
        map.remove(run_id);
    }
}

/// Запустить прогон. Только по команде окна после подтверждения: подтверждение
/// одноразовое и привязано к тексту (хеш), серверу и времени подготовки.
#[tauri::command]
pub async fn protect_run(app: AppHandle, request: RunRequest) -> Result<String, String> {
    let state = app.state::<AppState>();
    // Одноразовость: подготовка берётся и уходит из хранилища одним замком.
    let ctx = take_prepared(&request.prepared_id)?;
    let mut pairs: Vec<(String, String)> = request.choices.clone().into_iter().collect();
    pairs.extend(
        request
            .open_ports
            .iter()
            .map(|spec| ("open".to_string(), spec.clone())),
    );
    let (view, plan) = prepare::evaluate_with_plan(
        &ctx,
        Some((request.measure_ids.as_slice(), pairs.as_slice())),
    )
    .map_err(|_| codes::PROTECT_UNREADABLE.to_string())?;
    // То, что человек видел, и то, что выполнится, — один и тот же текст.
    let Some(plan) = plan else {
        return Err(codes::PROTECT_UNREADABLE.to_string());
    };
    if view.text_hash.is_empty() || view.text_hash != request.text_hash {
        return Err(codes::PROTECT_TEXT_CHANGED.to_string());
    }
    if view.no_client_address && !request.accept_no_address {
        return Err(codes::PROTECT_NEED_ADDRESS_CONSENT.to_string());
    }
    // Тот же сервер: адрес, пользователь, доступ агента — как при подготовке.
    let fingerprint = crate::agent::trust::host_fingerprint(&state.db, ctx.host_id).await;
    if fingerprint.as_deref() != Some(ctx.fingerprint.as_str()) {
        return Err(codes::PROTECT_HOST_CHANGED.to_string());
    }
    let mode = sudo_mode(ctx.facts.sudo, request.sudo_password.clone()).map_err(str::to_string)?;

    // Один прогон на сервер; замок общий с очередью агента (#318): идёт задача
    // агента — прогон не стартует.
    let run_id = Uuid::new_v4().to_string();
    let cancel_rx = register_run(&run_id, ctx.host_id, CheckKind::Protect)?;
    note_if_gone(&run_id, IfGone::Untouched);
    let Some(hold) = state.queue.hold_human(app.clone(), ctx.host_id) else {
        unregister_run(&run_id);
        return Err(codes::PROTECT_AGENT_BUSY.to_string());
    };

    if view.no_client_address {
        tracing::info!(
            target: "protect",
            "прогон {run_id}: адрес человека неизвестен и не исключён, запущен с его согласия"
        );
    }

    let id = run_id.clone();
    let started_at = chrono::Utc::now().timestamp();
    let journal = Journal {
        text_hash: view.text_hash.clone(),
        file_path: plan.file.0.clone(),
        hash_before: view.files.first().and_then(|f| f.hash_before.clone()),
        // У П2 файла нет: хеша после нет.
        hash_after: (!ctx.remove && !plan.file.0.is_empty())
            .then(|| sha256_hex(plan.file.1.as_bytes())),
        removal: ctx.remove,
        started_at,
        enabled_timers: if ctx.protocol_id == "updates" && !ctx.remove {
            protect::plan::timers_to_enable(&ctx.facts)
        } else {
            Vec::new()
        },
    };
    let host_id = ctx.host_id;
    let protocol_id = ctx.protocol_id;
    let dead_hand = protect::protocol(protocol_id).and_then(|p| p.dead_hand.map(|d| d.seconds));
    let limit = Duration::from_secs(u64::from(view.run_limit_seconds));
    let require_key = ctx.login.by_key();
    let held_ids: Vec<String> = view
        .measures
        .iter()
        .filter(|m| m.state == "holds")
        .map(|m| m.id.clone())
        .collect();
    let picked = plan.chosen.clone();
    let removal = ctx.remove;
    tauri::async_runtime::spawn(async move {
        let finished = run_session(
            &app,
            &id,
            host_id,
            mode,
            require_key,
            cancel_rx,
            &plan,
            dead_hand,
            limit,
        )
        .await;
        drop(hold);
        unregister_run(&id);
        let (outcomes, error_code) = match &finished {
            Ok(outcome) => {
                tracing::info!(target: "protect", "прогон {id}: {outcome:?}");
                outcomes_of(outcome, &picked, &held_ids, removal)
            }
            Err(code) => {
                let map = picked.iter().map(|m| (m.clone(), "skipped")).collect();
                (map, Some(code.clone()))
            }
        };
        write_journal(
            &app,
            &id,
            host_id,
            protocol_id,
            &picked,
            &finished,
            &outcomes,
            &journal,
        )
        .await;
        let payload = DonePayload {
            run_id: id,
            host_id,
            protocol_id: protocol_id.to_string(),
            outcomes,
            error_code,
        };
        if let Err(e) = app.emit(PROTECT_DONE_EVENT, &payload) {
            tracing::warn!(target: "protect", "итог не ушёл: {e}");
        }
    });
    Ok(run_id)
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    app: &AppHandle,
    run_id: &str,
    host_id: i64,
    mode: SudoMode,
    require_key: bool,
    cancel: watch::Receiver<bool>,
    plan: &protect::plan::Plan,
    dead_hand: Option<u32>,
    limit: Duration,
) -> Result<Outcome, String> {
    let (session, opened_here) = session_for(app, host_id).await?;
    // Пароль sudo сверяется заново, одной попыткой: между подготовкой и запуском
    // прошло время, и неверный пароль не должен дойти до шагов.
    if let SudoMode::Password(password) = &mode {
        if let Err(code) = verify_sudo_password(app, session, password).await {
            if opened_here {
                let ssh = &app.state::<AppState>().ssh;
                ssh.cancel_prompts(session).await;
                let _ = ssh.send_cmd(session, SessionCmd::Disconnect).await;
            }
            return Err(code);
        }
    }
    let ticker = std::sync::Arc::new(Mutex::new((Phase::Stage, None)));
    let ticker_for_env = ticker.clone();
    let env = SessionEnv {
        app: app.clone(),
        session,
        host_id,
        run_id: run_id.to_string(),
        mode,
        require_key,
        cancel,
        started: tokio::time::Instant::now(),
        ticker: ticker_for_env,
    };
    // Отсчёт «мёртвой руки» раз в секунду, пока таймер взведён.
    let tick_app = app.clone();
    let tick_id = run_id.to_string();
    let tick = tauri::async_runtime::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(1));
        every.tick().await;
        loop {
            every.tick().await;
            let snapshot = ticker_state(&ticker);
            let Some((phase, left)) = snapshot else {
                continue;
            };
            let payload = ProgressPayload {
                run_id: tick_id.clone(),
                measure_id: None,
                phase,
                dead_hand_left: Some(left),
            };
            let _ = tick_app.emit(PROTECT_PROGRESS_EVENT, &payload);
        }
    });
    let outcome = run::run(&env, plan, dead_hand, limit).await;
    tick.abort();
    if opened_here {
        let ssh = &app.state::<AppState>().ssh;
        ssh.cancel_prompts(session).await;
        let _ = ssh.send_cmd(session, SessionCmd::Disconnect).await;
    }
    Ok(outcome)
}

/// «Убрать след»: остаток прошлого прогона (`/run/darwaza-protect`, упавшая
/// единица таймера), который закрывает П1 и П4 до перезагрузки. Только по
/// подтверждению в окне. Взведённый таймер не трогаем: он ещё вернёт прежнее сам.
#[tauri::command]
pub async fn protect_cleanup(
    app: AppHandle,
    host_id: i64,
    sudo_password: Option<String>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let run_id = Uuid::new_v4().to_string();
    let _cancel = register_run(&run_id, host_id, CheckKind::Protect)?;
    let Some(hold) = state.queue.hold_human(app.clone(), host_id) else {
        unregister_run(&run_id);
        return Err(codes::PROTECT_AGENT_BUSY.to_string());
    };
    let started_at = chrono::Utc::now().timestamp();
    let result = cleanup_inner(&app, host_id, sudo_password).await;
    drop(hold);
    unregister_run(&run_id);
    write_cleanup_journal(&app, &run_id, host_id, started_at, &result).await;
    result
}

/// «Убрать след» — тоже действие на сервере: оно попадает в журнал прогонов
/// (протокол `cleanup`, вид `cleanup`).
async fn write_cleanup_journal(
    app: &AppHandle,
    run_id: &str,
    host_id: i64,
    started_at: i64,
    result: &Result<(), String>,
) {
    use sha2::{Digest, Sha256};
    let state = app.state::<AppState>();
    let text_hash: String = Sha256::digest(plan::LEFTOVER_CLEANUP.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let saved = sqlx::query(
        "INSERT INTO protect_runs \
         (id, host_id, protocol_id, started_at, finished_at, outcome, error_code, \
          text_hash, file_path, measures, outcomes, kind) \
         VALUES (?1, ?2, 'cleanup', ?3, ?4, ?5, ?6, ?7, '/run/darwaza-protect', '[]', '{}', 'cleanup')",
    )
    .bind(run_id)
    .bind(host_id)
    .bind(started_at)
    .bind(chrono::Utc::now().timestamp())
    .bind(if result.is_ok() { "done" } else { "failed" })
    .bind(result.as_ref().err().cloned())
    .bind(text_hash)
    .execute(&state.db)
    .await;
    if let Err(e) = saved {
        tracing::warn!(target: "protect", "«Убрать след» не записан в журнал: {e}");
    }
}

async fn cleanup_inner(
    app: &AppHandle,
    host_id: i64,
    sudo_password: Option<String>,
) -> Result<(), String> {
    let (session, opened_here) = session_for(app, host_id).await?;
    let result = async {
        // Права читает та же проба; пароль sudo проверяется там же.
        let ctx = read_server(
            app,
            session,
            host_id,
            "kernel",
            false,
            sudo_password.clone().map(SudoPassword::new),
        )
        .await?;
        // Свежая метка — прогон идёт прямо сейчас (с другого устройства): уборка
        // сняла бы у него след из-под ног.
        if ctx
            .facts
            .lock_age
            .is_some_and(|age| age < prepare::LOCK_STALE_SECS)
        {
            return Err(codes::PROTECT_RUNNING.to_string());
        }
        let mode = sudo_mode(ctx.facts.sudo, sudo_password).map_err(str::to_string)?;
        let script = plan::dz_wrap(plan::LEFTOVER_CLEANUP);
        let out = exec_script(app, session, &mode, &script, Duration::from_secs(40))
            .await
            .map_err(|_| codes::PROTECT_UNREADABLE.to_string())?;
        match out.exit_code {
            Some(0) => Ok(()),
            Some(code) if code == plan::LEFTOVER_PENDING_EXIT => {
                Err(codes::PROTECT_ROLLBACK_PENDING.to_string())
            }
            _ => Err("errors.protectStepFailed".to_string()),
        }
    }
    .await;
    if opened_here {
        let ssh = &app.state::<AppState>().ssh;
        ssh.cancel_prompts(session).await;
        let _ = ssh.send_cmd(session, SessionCmd::Disconnect).await;
    }
    result
}

/// Остановить прогон: до записи — просто стоп, после — откат.
#[tauri::command]
pub fn protect_cancel(run_id: String) -> Result<(), String> {
    let map = runs().lock().map_err(|_| codes::NOT_FOUND.to_string())?;
    match map.get(&run_id) {
        Some(r) => {
            let _ = r.cancel.send(true);
            Ok(())
        }
        None => Err(codes::NOT_FOUND.to_string()),
    }
}

// ───────────────────────────── журнал (К8) ─────────────────────────────

struct Journal {
    text_hash: String,
    file_path: String,
    hash_before: Option<String>,
    /// `None` у снятия: файла после прогона нет.
    hash_after: Option<String>,
    removal: bool,
    started_at: i64,
    /// П3: таймеры, которые включил этот прогон (через пробел).
    enabled_timers: Vec<&'static str>,
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn outcome_word(result: &Result<Outcome, String>) -> &'static str {
    match result {
        Ok(Outcome::Done) => "done",
        Ok(Outcome::NothingChanged { .. }) => "nothingChanged",
        Ok(Outcome::RolledBack { .. }) => "rolledBack",
        Ok(Outcome::RollbackFailed { .. }) => "rollbackFailed",
        Ok(Outcome::ServerWillRollBack { .. }) => "serverWillRollBack",
        Ok(Outcome::AppliedUnconfirmed { .. }) => "appliedUnconfirmed",
        Err(_) => "failed",
    }
}

/// Записать итог в журнал; удачные меры — в состояние. Ошибка записи не
/// мешает показать итог: она идёт в журнал приложения.
async fn write_journal(
    app: &AppHandle,
    run_id: &str,
    host_id: i64,
    protocol_id: &str,
    picked: &[String],
    result: &Result<Outcome, String>,
    outcomes: &HashMap<String, &'static str>,
    j: &Journal,
) {
    let state = app.state::<AppState>();
    let now = chrono::Utc::now().timestamp();
    let error_code = match result {
        Ok(Outcome::Done) => None,
        Ok(Outcome::NothingChanged { why })
        | Ok(Outcome::RolledBack { why })
        | Ok(Outcome::RollbackFailed { why })
        | Ok(Outcome::ServerWillRollBack { why })
        | Ok(Outcome::AppliedUnconfirmed { why }) => Some(failure_code(why).to_string()),
        Err(code) => Some(code.clone()),
    };
    // Файл на сервере после прогона: только при удаче он такой, как написали.
    let after = matches!(result, Ok(Outcome::Done))
        .then(|| j.hash_after.clone())
        .flatten();
    let outcomes_json = serde_json::to_string(outcomes).unwrap_or_else(|_| "{}".to_string());
    let measures = serde_json::to_string(picked).unwrap_or_else(|_| "[]".to_string());
    let inserted = sqlx::query(
        "INSERT INTO protect_runs \
         (id, host_id, protocol_id, started_at, finished_at, outcome, error_code, \
          text_hash, file_path, hash_before, hash_after, measures, outcomes, kind) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )
    .bind(run_id)
    .bind(host_id)
    .bind(protocol_id)
    .bind(j.started_at)
    .bind(now)
    .bind(outcome_word(result))
    .bind(error_code)
    .bind(&j.text_hash)
    .bind(&j.file_path)
    .bind(&j.hash_before)
    .bind(after)
    .bind(measures)
    .bind(outcomes_json)
    .bind(if j.removal { "remove" } else { "apply" })
    .execute(&state.db)
    .await;
    if let Err(e) = inserted {
        tracing::warn!(target: "protect", "запись в журнал прогонов не удалась: {e}");
        return;
    }
    if matches!(result, Ok(Outcome::Done)) && j.removal {
        // Снято: Darwaza больше не считает эти меры стоящими.
        // Только меры этого протокола: идентификатор мер начинается с его имени.
        let cleared = sqlx::query(
            "DELETE FROM protect_state WHERE host_id = ?1 AND measure_id LIKE ?2 || '.%'",
        )
        .bind(host_id)
        .bind(protocol_id)
        .execute(&state.db)
        .await;
        if let Err(e) = cleared {
            tracing::warn!(target: "protect", "состояние мер не очищено: {e}");
        }
    } else if matches!(result, Ok(Outcome::Done)) {
        // У П2 файла нет, хеша нет: состояние всё равно пишем.
        let hash = j.hash_after.as_deref().unwrap_or("");
        // Таймеры, включённые раньше (и ещё нашими считающиеся), не теряются.
        let mut timers: Vec<&'static str> = if protocol_id == "updates" {
            load_timers_ours(&state.db, host_id).await
        } else {
            Vec::new()
        };
        for t in &j.enabled_timers {
            if !timers.contains(t) {
                timers.push(*t);
            }
        }
        let timers = timers.join(" ");
        for measure in picked {
            let saved = sqlx::query(
                "INSERT INTO protect_state \
                 (host_id, measure_id, applied_at, run_id, file_hash, enabled_timers) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(host_id, measure_id) DO UPDATE SET \
                     applied_at = excluded.applied_at, run_id = excluded.run_id, \
                     file_hash = excluded.file_hash, enabled_timers = excluded.enabled_timers",
            )
            .bind(host_id)
            .bind(measure)
            .bind(now)
            .bind(run_id)
            .bind(hash)
            .bind(&timers)
            .execute(&state.db)
            .await;
            if let Err(e) = saved {
                tracing::warn!(target: "protect", "состояние меры не записано: {e}");
            }
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RunRow {
    id: String,
    host_id: i64,
    protocol_id: String,
    started_at: i64,
    finished_at: i64,
    outcome: String,
    error_code: Option<String>,
    file_path: String,
    hash_before: Option<String>,
    hash_after: Option<String>,
    measures: String,
    outcomes: Option<String>,
    kind: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    pub id: String,
    pub host_id: i64,
    pub protocol_id: String,
    pub started_at: i64,
    pub finished_at: i64,
    pub outcome: String,
    pub error_code: Option<String>,
    pub file_path: String,
    pub hash_before: Option<String>,
    pub hash_after: Option<String>,
    /// JSON-список идентификаторов мер.
    pub measures: String,
    /// Итог по каждой мере, как в `protect://done`; пусто у записей до этого поля.
    pub outcomes: HashMap<String, String>,
    /// `apply` — установка мер, `remove` — «Снять меры Darwaza».
    pub kind: String,
}

impl From<RunRow> for RunRecord {
    fn from(r: RunRow) -> Self {
        let outcomes = r
            .outcomes
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default();
        Self {
            id: r.id,
            host_id: r.host_id,
            protocol_id: r.protocol_id,
            started_at: r.started_at,
            finished_at: r.finished_at,
            outcome: r.outcome,
            error_code: r.error_code,
            file_path: r.file_path,
            hash_before: r.hash_before,
            hash_after: r.hash_after,
            measures: r.measures,
            outcomes,
            kind: r.kind,
        }
    }
}

/// История прогонов сервера, новые первыми (до 100).
#[tauri::command]
pub async fn protect_history(
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<Vec<RunRecord>, String> {
    let rows = sqlx::query_as::<_, RunRow>(
        "SELECT id, host_id, protocol_id, started_at, finished_at, outcome, error_code, \
         file_path, hash_before, hash_after, measures, outcomes, kind \
         FROM protect_runs WHERE host_id = ?1 ORDER BY started_at DESC LIMIT 100",
    )
    .bind(host_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| format!("{e}"))?;
    Ok(rows.into_iter().map(RunRecord::from).collect())
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct MeasureState {
    pub measure_id: String,
    pub applied_at: i64,
    pub run_id: String,
}

/// Меры, которые Darwaza поставила на этот сервер и которые считаются стоящими.
#[tauri::command]
pub async fn protect_state(
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<Vec<MeasureState>, String> {
    sqlx::query_as::<_, MeasureState>(
        "SELECT measure_id, applied_at, run_id FROM protect_state WHERE host_id = ?1 \
         ORDER BY measure_id",
    )
    .bind(host_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| format!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(code: u32) -> Result<StepOut, ExecError> {
        Ok(StepOut {
            stdout: String::new(),
            exit_code: Some(code),
        })
    }

    #[test]
    fn a_server_that_asks_for_a_password_gets_one_or_the_run_does_not_start() {
        // Спросил, пароля нет — отдельный код: окно спросит и повторит.
        assert_eq!(
            sudo_mode(probe::Sudo::NeedsPassword, None).err(),
            Some(codes::PROTECT_NEED_SUDO_PASSWORD)
        );
        assert_eq!(
            sudo_mode(probe::Sudo::NeedsPassword, Some(String::new())).err(),
            Some(codes::PROTECT_NEED_SUDO_PASSWORD)
        );
        assert!(matches!(
            sudo_mode(probe::Sudo::NeedsPassword, Some("x".into())),
            Ok(SudoMode::Password(_))
        ));
        // Не спросил: пароль, если его прислали, не используется вовсе.
        assert!(matches!(
            sudo_mode(probe::Sudo::NoPassword, Some("x".into())),
            Ok(SudoMode::NoPassword)
        ));
        assert!(matches!(
            sudo_mode(probe::Sudo::Root, Some("x".into())),
            Ok(SudoMode::Root)
        ));
        assert!(sudo_mode(probe::Sudo::None, None).is_err());
    }

    #[test]
    fn a_wrong_password_stops_with_its_own_code_and_a_broken_link_does_not_blame_it() {
        assert_eq!(password_verdict(out(0)), Ok(()));
        assert_eq!(
            password_verdict(out(1)),
            Err(codes::PROTECT_SUDO_PASSWORD_WRONG)
        );
        assert_eq!(
            password_verdict(Err(ExecError::Lost)),
            Err(codes::PROTECT_UNREADABLE)
        );
        assert_eq!(
            password_verdict(Err(ExecError::Timeout)),
            Err(codes::PROTECT_UNREADABLE)
        );
    }

    #[test]
    fn steps_always_force_sudo_to_ask_and_the_password_is_checked_on_its_own_input() {
        let with_password = step_command(&SudoMode::Password(SudoPassword::new("p".into())));
        assert!(
            with_password.starts_with("sudo -k -S -p \"\" "),
            "{with_password}"
        );
        assert!(with_password.ends_with("/bin/sh -s"));
        assert!(step_command(&SudoMode::NoPassword).starts_with("sudo -n "));
        assert!(!step_command(&SudoMode::Root).contains("sudo"));
        // Проверка пароля — только `true`: ни скрипта, ни чужого входа за ним.
        assert_eq!(VERIFY_SUDO_COMMAND, "LC_ALL=C sudo -k -S -p \"\" true");
        // Пароль не попадает ни в отладочный вывод, ни в запрос.
        let secret = SudoPassword::new("hunter2".into());
        assert!(!format!("{secret:?}").contains("hunter2"));
    }

    #[test]
    fn outcomes_show_unchanged_only_for_measures_that_hold() {
        let held = vec!["b".to_string()];
        let picked = vec!["a".to_string()];
        let (map, code) = outcomes_of(&Outcome::Done, &picked, &held, false);
        assert_eq!(map["a"], "done");
        assert_eq!(map["b"], "unchanged");
        // Невыбранные и «нельзя» в итоге не названы.
        assert!(!map.contains_key("c") && map.len() == 2);
        assert!(code.is_none());
        let (map, _) = outcomes_of(&Outcome::Done, &picked, &[], true);
        assert_eq!(map["a"], "removed");
        let (map, code) = outcomes_of(
            &Outcome::ServerWillRollBack {
                why: Failure::TimerInterfered,
            },
            &picked,
            &held,
            false,
        );
        assert_eq!(map["a"], "serverRolledBack");
        assert_eq!(code.as_deref(), Some("errors.protectServerRolledBack"));
    }
}
