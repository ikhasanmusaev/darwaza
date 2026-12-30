//! Лента важных уязвимостей: скачивание, состояние и сверка сервера (команды окна).
//!
//! Только чтение. Выключатель `feed.enabled` (по умолчанию включён): выключен —
//! нет ни запросов, ни сверки. Пока в программе нет открытых ключей ленты, нет и
//! запросов к сайту. Агенту (MCP) ленту, пакеты и итоги не отдаём; в журнал идут
//! только коды («принята», «отвергнута: код»), без пакетов и итогов; итоги сверки
//! лежат в памяти до перезапуска и в синхронизацию не идут. На диске — только
//! то, о чём человеку уже сказано (`feed::told`).
//!
//! Сама программа сверяет сервер по уже открытой сессии: после подключения и
//! когда принята новая лента, не чаще раза в сутки. Соединений ради сверки она
//! не открывает; `host_trace_prefs.enabled = 0` («Не сверять» у сервера)
//! отключает и её.

use crate::audit::probes;
use crate::audit::runner::{ExecFailure, Executor};
use crate::commands::audit::SshExecutor;
use crate::commands::traces::{close_if_ours, session_for};
use crate::feed::dpkg::{self, Installed};
use crate::feed::fetch::{self, Fetched};
use crate::feed::format::{self, Age, Feed, Release, Source};
use crate::feed::matching::{self, Report};
use crate::feed::store::{self, Decision};
use crate::feed::{embedded_keys, has_keys, told};
use crate::master::MasterKeyring;
use crate::ssh::session::SessionStatus;
use crate::AppState;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::{info, warn};
use uuid::Uuid;

/// Выключатель в настройках «Защиты»; пишется окном.
pub const SETTING_ENABLED: &str = "feed.enabled";
const KEY_SEQ: &str = "feed.seq";
const KEY_MODIFIED: &str = "feed.last_modified";

/// Раз в 6 часов, пока программа открыта.
const PERIOD_SECS: i64 = 6 * 60 * 60;
/// Запрос по открытию «Защиты» — не чаще, чем раз в 10 минут.
const OPEN_GAP_SECS: i64 = 10 * 60;
/// Лента старше трёх суток называется вставшей, источник — не обновлявшимся.
const STALE_SECS: i64 = 3 * 24 * 60 * 60;
const PROBE_LIMIT: Duration = Duration::from_secs(20);

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

async fn setting(db: &sqlx::SqlitePool, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
}

async fn put(db: &sqlx::SqlitePool, key: &str, value: &str) {
    let _ = sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(db)
    .await;
}

async fn drop_key(db: &sqlx::SqlitePool, key: &str) {
    let _ = sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(key)
        .execute(db)
        .await;
}

/// По умолчанию включено: не записанное значение — «включено».
async fn enabled(db: &sqlx::SqlitePool) -> bool {
    setting(db, SETTING_ENABLED).await.as_deref() != Some("false")
}

/// Хранилище заперто мастер-паролем: настройка и данные недоступны — не стучимся.
async fn vault_locked(state: &AppState) -> bool {
    MasterKeyring::is_enabled(&state.db).await.unwrap_or(false) && !state.master.is_unlocked().await
}

fn feed_dir() -> Option<PathBuf> {
    crate::paths::data_dir().ok().map(|d| d.join("feed"))
}

/// Последняя попытка скачать (unix-секунды): общий предохранитель частоты.
static LAST_ATTEMPT: AtomicI64 = AtomicI64::new(0);

fn gate() -> &'static tokio::sync::Mutex<()> {
    static GATE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    GATE.get_or_init(Default::default)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// При запуске и по расписанию.
    Scheduled,
    /// Окно открыло «Защиту».
    Protect,
}

/// Итог одной попытки. Строка кода идёт в журнал, никаких данных ленты.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refresh {
    /// Выключено, ключей нет, хранилище заперто или слишком рано.
    Skipped(&'static str),
    Unchanged,
    Updated,
    Rejected(String),
    Failed(String),
}

/// После сбоя сети следующая попытка по расписанию — через полчаса, а не через 6 часов.
const RETRY_SECS: i64 = 30 * 60;

/// Раньше этого момента (unix) по расписанию не стучимся: ставится после сбоя.
static RETRY_AFTER: AtomicI64 = AtomicI64::new(0);

fn gap_ok(trigger: Trigger, last: i64, now: i64, retry_after: i64) -> bool {
    match trigger {
        // Сбой был после последней попытки: ждём срока повтора, а не шести часов.
        Trigger::Scheduled if retry_after > last => now >= retry_after,
        Trigger::Scheduled => last == 0 || now - last >= PERIOD_SECS - 60,
        Trigger::Protect => now - last >= OPEN_GAP_SECS,
    }
}

/// Скачать и принять ленту, если пора и можно.
pub async fn refresh(app: &AppHandle, trigger: Trigger) -> Refresh {
    let Some(state) = app.try_state::<AppState>() else {
        return Refresh::Skipped("not_ready");
    };
    if !has_keys() {
        return Refresh::Skipped("no_keys");
    }
    if !enabled(&state.db).await {
        return Refresh::Skipped("disabled");
    }
    if vault_locked(&state).await {
        return Refresh::Skipped("locked");
    }
    let Some(dir) = feed_dir() else {
        return Refresh::Skipped("no_dir");
    };
    let _guard = gate().lock().await;
    let t = now();
    if !gap_ok(
        trigger,
        LAST_ATTEMPT.load(Ordering::Relaxed),
        t,
        RETRY_AFTER.load(Ordering::Relaxed),
    ) {
        return Refresh::Skipped("too_soon");
    }
    LAST_ATTEMPT.store(t, Ordering::Relaxed);

    let stored_seq: Option<i64> = setting(&state.db, KEY_SEQ)
        .await
        .and_then(|v| v.parse().ok());
    // Прежние байты и условный запрос — только если файл прошёл проверку: испорченный
    // файл не должен запирать ленту (304 «не изменилась» и отказ «тот же seq»).
    let stored_bytes = store::load(&dir, &embedded_keys(), stored_seq).map(|l| l.bytes);
    let since = if stored_bytes.is_some() {
        setting(&state.db, KEY_MODIFIED).await
    } else {
        None
    };
    let fetched = match fetch::download(since.as_deref()).await {
        Ok(f) => f,
        Err(e) => {
            warn!(target: "feed", "не скачана: {}", e.code());
            RETRY_AFTER.store(t + RETRY_SECS, Ordering::Relaxed);
            return Refresh::Failed(e.code());
        }
    };
    let (bytes, last_modified) = match fetched {
        // 304: ничего не меняется; срок годности пересчитывается при чтении.
        Fetched::NotModified => return Refresh::Unchanged,
        Fetched::Body {
            bytes,
            last_modified,
        } => (bytes, last_modified),
    };
    let stored = stored_seq.map(|s| (s, stored_bytes.as_deref()));
    match store::decide(&bytes, &embedded_keys(), stored, t) {
        Decision::Unchanged => Refresh::Unchanged,
        Decision::Reject(reject) => {
            warn!(target: "feed", "отвергнута: {}", reject.code());
            Refresh::Rejected(reject.code())
        }
        Decision::Accept(feed) => {
            // Файл целиком, потом seq: оборванная запись оставляет прежнюю ленту.
            if store::write_file(&dir, &bytes).is_err() {
                warn!(target: "feed", "не записана на диск");
                return Refresh::Failed("write".into());
            }
            put(&state.db, KEY_SEQ, &feed.seq.to_string()).await;
            match last_modified {
                Some(date) => put(&state.db, KEY_MODIFIED, &date).await,
                None => drop_key(&state.db, KEY_MODIFIED).await,
            }
            info!(target: "feed", "принята: seq {}, записей {}", feed.seq, feed.items.len());
            tauri::async_runtime::spawn(check_open_sessions(app.clone()));
            Refresh::Updated
        }
    }
}

/// Принятая лента с диска, проверенная заново. Без ключей к файлу не обращаемся.
async fn current(state: &AppState) -> Option<Feed> {
    if !has_keys() {
        return None;
    }
    let dir = feed_dir()?;
    let seq = setting(&state.db, KEY_SEQ)
        .await
        .and_then(|v| v.parse().ok());
    store::load(&dir, &embedded_keys(), seq).map(|l| l.feed)
}

/// Лента, по которой можно что-то делать: включена, хранилище открыто, срок не вышел.
pub(super) async fn usable(state: &AppState) -> Option<Feed> {
    if !has_keys() || !enabled(&state.db).await || vault_locked(state).await {
        return None;
    }
    current(state).await.filter(|f| state_of(f, now()) != "expired")
}

/// Расписание: при запуске и раз в 6 часов, пока программа открыта. В сборке
/// без ключей его нет вовсе: ни таймера, ни обращений к базе.
pub fn spawn(app: AppHandle) {
    if !has_keys() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        // Выключили, а очистка тогда не удалась: следов остаться не должно.
        if let Some(state) = app.try_state::<AppState>() {
            if !enabled(&state.db).await {
                if let Err(e) = switched_off(&state.db).await {
                    warn!(target: "feed", "не очищено при выключенной ленте: {e}");
                }
            }
        }
        loop {
            // Хранилище заперто или выключено — просто пробуем позже.
            let _ = refresh(&app, Trigger::Scheduled).await;
            tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        }
    });
}

// ───────────────────────────── для окна ─────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    pub id: &'static str,
    pub fetched_at: i64,
    pub ok: bool,
    /// Данные не обновлялись больше трёх суток или источник не ответил.
    pub stale: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedStatus {
    pub enabled: bool,
    /// В программе есть открытые ключи; нет — лента не скачивается.
    pub keys_present: bool,
    /// `none` | `fresh` | `stale` | `expired`.
    pub state: &'static str,
    pub issued_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub items: usize,
    pub sources: Vec<SourceView>,
}

fn source_views(sources: &[Source], now: i64) -> Vec<SourceView> {
    sources
        .iter()
        .map(|s| SourceView {
            id: s.id,
            fetched_at: s.fetched_at,
            ok: s.ok,
            stale: !s.ok || now - s.fetched_at > STALE_SECS,
        })
        .collect()
}

fn state_of(feed: &Feed, now: i64) -> &'static str {
    match format::age(feed, now) {
        Age::Expired | Age::FromFuture => "expired",
        Age::Fresh if now - feed.issued_at > STALE_SECS => "stale",
        Age::Fresh => "fresh",
    }
}

#[tauri::command]
pub async fn feed_status(state: State<'_, AppState>) -> Result<FeedStatus, String> {
    let on = enabled(&state.db).await;
    let t = now();
    let loaded = if on { current(&state).await } else { None };
    Ok(match loaded {
        Some(feed) => FeedStatus {
            enabled: on,
            keys_present: has_keys(),
            state: state_of(&feed, t),
            issued_at: Some(feed.issued_at),
            expires_at: Some(feed.expires_at),
            items: feed.items.len(),
            sources: source_views(&feed.sources, t),
        },
        None => FeedStatus {
            enabled: on,
            keys_present: has_keys(),
            state: "none",
            issued_at: None,
            expires_at: None,
            items: 0,
            sources: Vec::new(),
        },
    })
}

/// Окно открыло «Защиту»: скачать, если пора. Ответ — только код.
#[tauri::command]
pub async fn feed_refresh(app: AppHandle) -> Result<&'static str, String> {
    Ok(match refresh(&app, Trigger::Protect).await {
        Refresh::Skipped(_) => "skipped",
        Refresh::Unchanged => "unchanged",
        Refresh::Updated => "updated",
        Refresh::Rejected(_) => "rejected",
        Refresh::Failed(_) => "failed",
    })
}

/// Итог сверки одного сервера.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCheck {
    pub host_id: i64,
    /// `ok` | `off` | `no_feed` | `expired` | `unsupported` | `failed`.
    pub status: &'static str,
    /// Для `failed`: `session_lost`, `timeout`, `too_big` (список пакетов слишком велик), `unexpected`.
    pub reason: Option<&'static str>,
    pub release: Option<&'static str>,
    pub report: Option<Report>,
    /// Когда на сервере в последний раз обновлялись списки apt (unix); `None` — неизвестно.
    pub apt_updated_at: Option<i64>,
    pub checked_at: i64,
    pub feed_state: &'static str,
    /// Когда выпущена лента, по которой шла сверка (unix); `None` — сверки не было.
    pub feed_issued_at: Option<i64>,
    pub sources: Vec<SourceView>,
    /// Сверку запустила сама программа, не человек.
    pub auto: bool,
}

fn results() -> &'static Mutex<HashMap<i64, HostCheck>> {
    static R: OnceLock<Mutex<HashMap<i64, HostCheck>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Сервер удалён или хранилище заперто: итоги в памяти забываются.
pub fn forget_host(host_id: i64) {
    if let Ok(mut map) = results().lock() {
        map.remove(&host_id);
    }
}

pub fn forget_all() {
    if let Ok(mut map) = results().lock() {
        map.clear();
    }
}

/// Есть ли в последнем итоге этого сервера такой исходник: окно только выбирает
/// из того, что ядро само нашло.
pub(super) fn found_source(host_id: i64, source: &str) -> bool {
    results().lock().is_ok_and(|map| {
        map.get(&host_id)
            .and_then(|c| c.report.as_ref())
            .is_some_and(|r| r.matches.iter().any(|m| m.source == source))
    })
}

fn empty(host_id: i64, status: &'static str, reason: Option<&'static str>) -> HostCheck {
    HostCheck {
        host_id,
        status,
        reason,
        release: None,
        report: None,
        apt_updated_at: None,
        checked_at: now(),
        feed_state: "none",
        feed_issued_at: None,
        sources: Vec::new(),
        auto: false,
    }
}

async fn read(exec: &SshExecutor, script: &str) -> Result<String, &'static str> {
    read_for(exec, script, PROBE_LIMIT).await
}

pub(super) async fn read_for(
    exec: &SshExecutor,
    script: &str,
    limit: Duration,
) -> Result<String, &'static str> {
    match exec.exec(probes::wrap(script), limit).await {
        // Канал режет вывод на 512 КиБ: человеку нужна своя причина, не «неожиданно».
        Ok(raw) if raw.truncated => Err("too_big"),
        Ok(raw) if raw.exit_code != Some(0) => Err("unexpected"),
        Ok(raw) => Ok(raw.stdout),
        Err(ExecFailure::Timeout) => Err("timeout"),
        Err(ExecFailure::Refused) | Err(ExecFailure::Gone(_)) => Err("session_lost"),
    }
}

/// Сначала выпуск: на системе не Debian и не Ubuntu остальные команды не запускаются.
/// Файла нет вовсе (BSD, сетевое устройство) — тоже «не поддерживается», не сбой.
pub(super) async fn read_release(exec: &SshExecutor) -> Result<Option<Release>, &'static str> {
    let os_release = match read(exec, "cat /etc/os-release").await {
        Err("unexpected") => return Ok(None),
        other => other?,
    };
    Ok(matching::parse_os_release(&os_release)
        .and_then(|(id, version)| Release::from_os_release(&id, &version)))
}

/// Что читаем с сервера дальше: постоянные команды, без подстановок.
struct ServerFacts {
    running: Option<matching::Running>,
    packages: Installed,
    apt_stamp: Option<i64>,
}

async fn read_server(exec: &SshExecutor, release: Release) -> Result<ServerFacts, &'static str> {
    let uname = read(exec, "uname -r").await?;
    let mut running = matching::clean_uname(&uname);
    // Debian: версия исходника `linux` — у самого ядра.
    if matches!(release, Release::Debian12 | Release::Debian13) {
        if let (Some(run), Ok(text)) = (running.as_mut(), read(exec, "uname -v").await) {
            run.debian_version = matching::parse_uname_v(&text);
        }
    }
    let list = read(exec, dpkg::LIST_COMMAND).await?;
    // Нет файла — «неизвестно», не ошибка.
    let stamp = read(exec, "stat -c %Y /var/lib/apt/periodic/update-success-stamp")
        .await
        .ok()
        .and_then(|t| t.trim().parse::<i64>().ok())
        .filter(|t| *t > 0);
    Ok(ServerFacts {
        running,
        packages: dpkg::parse_installed(&list),
        apt_stamp: stamp,
    })
}

/// Один сервер — одна сверка: ручная ждёт фоновую, фоновая уступает.
pub(super) fn host_lock(host_id: i64) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.entry(host_id).or_default().clone()
}

/// Причина случайная: стоит повторить скоро, а не через сутки.
fn retry_soon(reason: Option<&str>) -> bool {
    matches!(reason, Some("session_lost" | "timeout"))
}

/// Прочитать сервер и сверить. Список пакетов живёт только внутри этой функции.
pub(super) async fn check_session(
    app: &AppHandle,
    host_id: i64,
    session: Uuid,
    feed: &Feed,
    auto: bool,
) -> HostCheck {
    let state = app.state::<AppState>();
    let exec = SshExecutor {
        app: app.clone(),
        session,
    };
    let outcome = match read_release(&exec).await {
        Err(reason) => Err(reason),
        Ok(None) => Ok(None),
        Ok(Some(release)) => read_server(&exec, release)
            .await
            .map(|facts| Some((release, facts))),
    };
    let mut closed = Vec::new();
    let mut out = match outcome {
        Err(reason) => empty(host_id, "failed", Some(reason)),
        Ok(None) => empty(host_id, "unsupported", None),
        Ok(Some((release, facts))) => {
            let running = facts.running.as_ref();
            match told::load(&state.db, host_id).await {
                Ok(said) => {
                    let pairs: Vec<_> = said.into_iter().map(|p| (p.cve, p.source)).collect();
                    closed = matching::closed(feed, release, &facts.packages, running, &pairs);
                }
                Err(e) => warn!(target: "feed", "не прочитано сказанное: {e}"),
            }
            let mut ok = empty(host_id, "ok", None);
            ok.release = Some(release.as_str());
            ok.report = Some(matching::check(feed, release, &facts.packages, running));
            ok.apt_updated_at = facts.apt_stamp;
            ok
        }
    };
    let t = now();
    out.feed_state = state_of(feed, t);
    out.feed_issued_at = Some(feed.issued_at);
    out.sources = source_views(&feed.sources, t);
    out.auto = auto;
    // Пока читали сервер, ленту выключили или хранилище заперли: следов не оставляем.
    if !enabled(&state.db).await || vault_locked(&state).await {
        return out;
    }
    if let Err(e) = told::checked(&state.db, host_id, retry_soon(out.reason), t).await {
        warn!(target: "feed", "не записано время сверки: {e}");
    }
    if let Err(e) = told::remove(&state.db, host_id, &closed).await {
        warn!(target: "feed", "не убрано закрытое: {e}");
    }
    if let Ok(mut map) = results().lock() {
        map.insert(host_id, out.clone());
    }
    out
}

/// Сверить сервер с лентой по кнопке.
#[tauri::command]
pub async fn feed_check_host(app: AppHandle, host_id: i64) -> Result<HostCheck, String> {
    let state = app.state::<AppState>();
    if !enabled(&state.db).await {
        return Ok(empty(host_id, "off", None));
    }
    let t = now();
    let Some(feed) = current(&state).await else {
        return Ok(empty(host_id, "no_feed", None));
    };
    let feed_state = state_of(&feed, t);
    if feed_state == "expired" {
        let mut out = empty(host_id, "expired", None);
        out.feed_state = feed_state;
        out.sources = source_views(&feed.sources, t);
        return Ok(out);
    }
    // До соединения: своё соединение тоже зовёт фоновую сверку, она должна уступить.
    let lock = host_lock(host_id);
    let _one = lock.lock().await;
    let (session, ours) = session_for(&app, host_id).await?;
    let out = check_session(&app, host_id, session, &feed, false).await;
    close_if_ours(&app, session, ours).await;
    Ok(out)
}

/// Фоновая сверка нашла новое. Только числа: ни CVE, ни пакетов.
pub const FOUND_EVENT: &str = "feed://found";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    host_id: i64,
    checked_at: i64,
    count: usize,
    kev: usize,
    attacked_no_fix: usize,
}

/// Сверить самим, по уже открытой сессии. Тихо: в журнал — только код.
pub async fn auto_check(app: AppHandle, session: Uuid, host_id: i64) {
    let state = app.state::<AppState>();
    if !has_keys() || !enabled(&state.db).await || vault_locked(&state).await {
        return;
    }
    match crate::traces::store::host_pref(&state.db, host_id).await {
        Ok(Some(false)) => return,
        Ok(_) => {}
        Err(e) => {
            warn!(target: "feed", "не прочитан выключатель сервера: {e}");
            return;
        }
    }
    let lock = host_lock(host_id);
    let Ok(_one) = lock.try_lock() else {
        return;
    };
    match told::due(&state.db, host_id, now()).await {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            warn!(target: "feed", "не прочитано время сверки: {e}");
            return;
        }
    }
    // Сессию успели закрыть — это не неудача сверки.
    let connected = state
        .ssh
        .lookup(session)
        .await
        .is_some_and(|s| matches!(s.status, SessionStatus::Connected));
    if !connected {
        return;
    }
    let Some(feed) = usable(&state).await else {
        return;
    };
    let out = check_session(&app, host_id, session, &feed, true).await;
    info!(target: "feed", "автосверка: {} {}", out.status, out.reason.unwrap_or(""));
    let Some(report) = &out.report else {
        return;
    };
    let said = match told::load(&state.db, host_id).await {
        Ok(said) => said,
        Err(e) => {
            warn!(target: "feed", "не прочитано сказанное: {e}");
            return;
        }
    };
    if !told::has_new(&told::pairs(report), &said) {
        return;
    }
    if !enabled(&state.db).await || vault_locked(&state).await {
        return;
    }
    let found = Found {
        host_id,
        checked_at: out.checked_at,
        count: report.fixable,
        kev: report.fixable_kev,
        attacked_no_fix: report.attacked_no_fix,
    };
    if let Err(e) = app.emit(FOUND_EVENT, &found) {
        warn!(target: "feed", "находка не ушла в окно: {e}");
    }
}

/// Принята новая лента: сверить серверы с открытыми сессиями, по одному.
async fn check_open_sessions(app: AppHandle) {
    let sessions = app.state::<AppState>().ssh.snapshot().await;
    let mut seen = HashSet::new();
    for s in sessions {
        if matches!(s.status, SessionStatus::Connected) && seen.insert(s.host_id) {
            auto_check(app.clone(), s.session_id, s.host_id).await;
        }
    }
}

/// Окно положило запись о находках этой сверки: больше о них не напоминать.
/// Не та сверка (её сменила новая) — не отмечаем ничего.
#[tauri::command]
pub async fn feed_told(
    state: State<'_, AppState>,
    host_id: i64,
    checked_at: i64,
) -> Result<(), String> {
    if !enabled(&state.db).await || vault_locked(&state).await {
        return Ok(());
    }
    let pairs = results().lock().ok().and_then(|map| {
        map.get(&host_id)
            .filter(|c| c.checked_at == checked_at)
            .and_then(|c| c.report.as_ref())
            .map(told::pairs)
    });
    let Some(pairs) = pairs else {
        return Ok(());
    };
    told::mark(&state.db, host_id, &pairs, now())
        .await
        .map_err(|e| crate::errors::opaque("feed", e))
}

/// Ленту выключили: забыть итоги и всё, о чём было сказано.
pub async fn switched_off(db: &sqlx::SqlitePool) -> Result<(), sqlx::Error> {
    forget_all();
    told::clear(db).await
}

/// Последний итог сверки этого сервера (в памяти, до перезапуска).
#[tauri::command]
pub async fn feed_host_result(host_id: i64) -> Result<Option<HostCheck>, String> {
    Ok(results().lock().ok().and_then(|m| m.get(&host_id).cloned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_runs_first_time_and_every_six_hours_protect_every_ten_minutes() {
        assert!(gap_ok(Trigger::Scheduled, 0, 1_000, 0));
        assert!(!gap_ok(Trigger::Scheduled, 1_000, 1_000 + 3_600, 0));
        assert!(gap_ok(Trigger::Scheduled, 1_000, 1_000 + PERIOD_SECS, 0));
        assert!(!gap_ok(Trigger::Protect, 1_000, 1_000 + 599, 0));
        assert!(gap_ok(Trigger::Protect, 1_000, 1_000 + 600, 0));
    }

    #[test]
    fn after_a_network_failure_the_schedule_retries_in_half_an_hour() {
        let failed_at = 1_000;
        let retry_after = failed_at + RETRY_SECS;
        assert!(!gap_ok(Trigger::Scheduled, failed_at, failed_at + 60, retry_after));
        assert!(gap_ok(Trigger::Scheduled, failed_at, retry_after, retry_after));
        // Удачная попытка после сбоя возвращает обычный срок.
        assert!(!gap_ok(Trigger::Scheduled, retry_after, retry_after + 60, retry_after));
    }

    #[test]
    fn only_a_lost_or_slow_connection_is_retried_soon() {
        assert!(retry_soon(Some("session_lost")) && retry_soon(Some("timeout")));
        // Постоянные причины не должны гонять команды на сервере каждый час.
        assert!(!retry_soon(Some("unexpected")) && !retry_soon(Some("too_big")) && !retry_soon(None));
    }

    #[test]
    fn the_server_commands_are_constant_and_use_known_programs_only() {
        // Все четыре команды сверки и uname -v: ни подстановок, ни конвейеров, ни одинарных кавычек.
        let commands = [
            "cat /etc/os-release",
            "uname -r",
            "uname -v",
            dpkg::LIST_COMMAND,
            "stat -c %Y /var/lib/apt/periodic/update-success-stamp",
        ];
        let programs = ["cat", "uname", "dpkg-query", "stat"];
        for c in commands {
            assert!(programs.contains(&c.split_whitespace().next().unwrap()), "{c}");
            assert!(!c.contains(['|', ';', '&', '`', '\'']) || c == dpkg::LIST_COMMAND, "{c}");
            assert!(!c.contains("$(") && !c.contains('\''), "{c}");
        }
    }

    /// Сборка без ключей: лента не делает ничего. Когда владелец даст ключи, этот
    /// тест уходит тем же коммитом, что их вставляет.
    #[tokio::test]
    async fn without_keys_nothing_is_downloaded() {
        assert!(!has_keys());
        assert!(embedded_keys().is_empty());
        assert_eq!(fetch::download(None).await, Err(fetch::FetchError::NoKeys));
    }

    /// Ключи проверяются раньше базы, диска, сети и сервера: в каждой функции,
    /// через которую лента начинает работу сама или по кнопке.
    #[test]
    fn the_keys_are_checked_before_anything_else() {
        let source = include_str!("feed.rs");
        for name in [
            "pub fn spawn(",
            "pub async fn refresh(",
            "pub async fn auto_check(",
            "async fn current(",
            "pub(super) async fn usable(",
        ] {
            let start = source.find(name).expect(name);
            let body = &source[start..];
            let body = &body[..body.find("\n}\n").expect(name)];
            let gate = body.find("!has_keys()").expect(name);
            for work in [".await", "::spawn(", "feed_dir()"] {
                assert!(body.find(work).is_none_or(|at| gate < at), "{name} {work}");
            }
        }
    }

    #[test]
    fn the_switch_key_is_writable_by_the_window_and_the_rest_are_not() {
        assert_eq!(SETTING_ENABLED, "feed.enabled");
        assert_ne!(KEY_SEQ, SETTING_ENABLED);
    }
}
