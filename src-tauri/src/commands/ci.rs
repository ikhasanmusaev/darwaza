//! CI в терминале (#180, этап 1): токены, связи, запуски GitHub Actions.
//!
//! Окно передаёт только номера сохранённых сущностей и проверенный ввод.
//! Адреса, пути и заголовки собирает ядро по постоянным шаблонам; токен лежит
//! в хранилище секретов и уходит только на адрес своей записи.

use crate::ci::github::{self, Client, Meta, Refused, Reply};
use crate::ci::model::{
    branch_ok, clean, parse_repo, workflow_ok, CiJob, CiRun, Problem, RunStatus, RunsResult,
};
use crate::errors::codes;
use crate::keyring_store::kinds;
use crate::master::MasterKeyring;
use crate::AppState;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Как часто фоновый опрос заглядывает в связи (не чаще раза в минуту).
const NOTIFY_INTERVAL: Duration = Duration::from_secs(60);
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use zeroize::Zeroizing;

pub const CI_RUNS_EVENT: &str = "ci://runs";
const POLL_INTERVAL: Duration = Duration::from_secs(45);
const LABEL_MAX_CHARS: usize = 60;
const TOKEN_MAX_BYTES: usize = 255;

fn db_err(e: sqlx::Error) -> String {
    crate::errors::db_load("ci", e)
}

fn save_err(e: sqlx::Error) -> String {
    crate::errors::db_save("ci", e)
}

fn bad_input(why: &str) -> String {
    crate::errors::invalid("ci", why, codes::CI_BAD_INPUT)
}

/// Причина отказа → код ошибки для команд, которые не могут вернуть «состояние».
pub(super) fn problem_code(problem: Problem) -> &'static str {
    match problem {
        Problem::NoToken | Problem::TokenRejected => codes::CI_TOKEN_REJECTED,
        Problem::Forbidden => codes::CI_FORBIDDEN,
        Problem::NotFound => codes::CI_NOT_FOUND,
        Problem::Offline => codes::CI_OFFLINE,
        Problem::RateLimited => codes::CI_RATE_LIMITED,
        Problem::Redirected => codes::CI_REDIRECTED,
        Problem::Renamed => codes::CI_RENAMED,
        Problem::Certificate => codes::CI_CERTIFICATE,
        Problem::Locked => codes::CI_LOCKED,
        Problem::Conflict => codes::CI_CONFLICT,
        Problem::Unprocessable => codes::CI_UNPROCESSABLE,
        Problem::TooLarge => codes::CI_LOG_TOO_LARGE,
        Problem::Unknown => codes::CI_FAILED,
    }
}

// ───────────────────────── токены ─────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    pub id: i64,
    pub provider: String,
    pub label: String,
    /// Куда токен отправляется. Другого адреса у него нет.
    pub host: String,
    pub login: Option<String>,
    /// Названия прав так, как их называет сервис (`read:org`, `repo`);
    /// пусто — сервис права не сообщает (тонкий токен).
    pub rights: Vec<String>,
    pub wide: bool,
    pub expires_at: Option<i64>,
    pub created_at: i64,
}

type TokenRow = (
    i64,
    String,
    String,
    String,
    Option<String>,
    String,
    bool,
    Option<i64>,
    i64,
);

const TOKEN_COLUMNS: &str =
    "id, provider, label, host, login, rights, wide, expires_at, created_at";

fn token_info(row: TokenRow) -> TokenInfo {
    TokenInfo {
        id: row.0,
        provider: row.1,
        label: row.2,
        host: row.3,
        login: row.4,
        rights: serde_json::from_str(&row.5).unwrap_or_default(),
        wide: row.6,
        expires_at: row.7,
        created_at: row.8,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspected {
    pub host: String,
    pub login: Option<String>,
    pub rights: Vec<String>,
    pub wide: bool,
    pub expires_at: Option<i64>,
}

fn token_text_ok(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= TOKEN_MAX_BYTES
        && token.bytes().all(|b| b.is_ascii_graphic())
}

fn require_github(provider: &str) -> Result<(), String> {
    if provider == "github" {
        Ok(())
    } else {
        Err(bad_input("поддерживается только github"))
    }
}

/// Спросить у сервера, чей токен и какие у него права.
async fn inspect(token: &str) -> Result<Inspected, String> {
    let client = Client::new().map_err(|e| crate::errors::opaque("ci", e))?;
    match client.whoami(token).await {
        Reply::Body(body, meta) => {
            let (rights, wide) = github::rights_of(meta.scopes.as_deref());
            Ok(Inspected {
                host: github::TOKEN_HOST.to_string(),
                login: github::login_of(&body),
                rights,
                wide,
                expires_at: meta.expires_at,
            })
        }
        Reply::NotModified => Err(codes::CI_FAILED.to_string()),
        Reply::Refused(r) => Err(problem_code(r.problem).to_string()),
    }
}

/// Проверить токен до сохранения: права, срок, широкий ли. Ничего не сохраняет.
#[tauri::command]
pub async fn ci_token_inspect(provider: String, token: String) -> Result<Inspected, String> {
    require_github(&provider)?;
    let token = Zeroizing::new(token);
    if !token_text_ok(&token) {
        return Err(bad_input("токен пуст или содержит лишнее"));
    }
    inspect(&token).await
}

#[tauri::command]
pub async fn ci_tokens_list(state: State<'_, AppState>) -> Result<Vec<TokenInfo>, String> {
    let rows: Vec<TokenRow> = sqlx::query_as(&format!(
        "SELECT {TOKEN_COLUMNS} FROM ci_tokens ORDER BY id"
    ))
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;
    Ok(rows.into_iter().map(token_info).collect())
}

#[tauri::command]
pub async fn ci_token_add(
    state: State<'_, AppState>,
    provider: String,
    label: String,
    token: String,
    accept_wide: Option<bool>,
) -> Result<TokenInfo, String> {
    require_github(&provider)?;
    let token = Zeroizing::new(token);
    if !token_text_ok(&token) {
        return Err(bad_input("токен пуст или содержит лишнее"));
    }
    let label = clean(label.trim());
    if label.is_empty() || label.chars().count() > LABEL_MAX_CHARS {
        return Err(bad_input("название токена"));
    }
    // Хранилище закрыто — не спрашиваем сервис: токен всё равно некуда класть.
    if vault_locked(&state).await {
        return Err(codes::CI_LOCKED.to_string());
    }
    let info = inspect(&token).await?;
    // Широкий токен без явного согласия не сохраняется.
    if info.wide && accept_wide != Some(true) {
        return Err(codes::CI_TOKEN_WIDE.to_string());
    }
    let rights = serde_json::to_string(&info.rights).unwrap_or_else(|_| "[]".into());
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO ci_tokens (provider, label, host, login, rights, wide, expires_at, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) RETURNING id",
    )
    .bind(&provider)
    .bind(&label)
    .bind(&info.host)
    .bind(&info.login)
    .bind(&rights)
    .bind(info.wide)
    .bind(info.expires_at)
    .bind(chrono::Utc::now().timestamp())
    .fetch_one(&state.db)
    .await
    .map_err(save_err)?;
    if let Err(e) = crate::secrets::set(&state.db, &state.master, kinds::CI_TOKEN, id, &token).await
    {
        // Запись без секрета не оставляем.
        let _ = sqlx::query("DELETE FROM ci_tokens WHERE id = ?1")
            .bind(id)
            .execute(&state.db)
            .await;
        return Err(e);
    }
    one_token(&state, id).await
}

async fn one_token(state: &AppState, id: i64) -> Result<TokenInfo, String> {
    let row: Option<TokenRow> = sqlx::query_as(&format!(
        "SELECT {TOKEN_COLUMNS} FROM ci_tokens WHERE id = ?1"
    ))
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(db_err)?;
    row.map(token_info)
        .ok_or_else(|| crate::errors::not_found("ci", "токен", id))
}

async fn vault_locked(state: &AppState) -> bool {
    MasterKeyring::is_enabled(&state.db).await.unwrap_or(false) && !state.master.is_unlocked().await
}

/// Токен для запроса по связи этого сервиса: единственный путь к токену.
/// Он существует, того же сервиса и привязан к адресу, на который уходят
/// запросы; иначе секрет даже не читается.
pub(super) async fn token_for(
    state: &AppState,
    token_id: i64,
    provider: &str,
) -> Result<Zeroizing<String>, Problem> {
    let bound: Option<(String, String)> =
        sqlx::query_as("SELECT provider, host FROM ci_tokens WHERE id = ?1")
            .bind(token_id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or(None);
    if !is_bound(bound.as_ref(), provider) {
        return Err(Problem::NoToken);
    }
    load_token(state, token_id).await
}

/// Запуск связи из памяти ядра: сведения для окна подтверждения берутся
/// оттуда, а не из того, что прислало окно.
pub(super) fn cached_run(link_id: i64, run_id: &str) -> Option<CiRun> {
    cache()
        .lock()
        .ok()?
        .get(&link_id)?
        .result
        .runs
        .iter()
        .find(|r| r.id == run_id)
        .cloned()
}

/// Токен (сервис, адрес) годится для связи этого сервиса.
fn is_bound(token: Option<&(String, String)>, provider: &str) -> bool {
    token.is_some_and(|(p, h)| p == provider && h == github::TOKEN_HOST)
}

/// Достать токен для запроса: заблокированное хранилище и отсутствие секрета
/// — это состояния, а не ошибки.
async fn load_token(state: &AppState, id: i64) -> Result<Zeroizing<String>, Problem> {
    if MasterKeyring::is_enabled(&state.db).await.unwrap_or(false)
        && !state.master.is_unlocked().await
    {
        return Err(Problem::Locked);
    }
    match crate::secrets::get(&state.db, &state.master, kinds::CI_TOKEN, id).await {
        Ok(Some(token)) => Ok(Zeroizing::new(token)),
        Ok(None) => Err(Problem::NoToken),
        Err(_) => Err(Problem::Unknown),
    }
}

#[tauri::command]
pub async fn ci_token_check(state: State<'_, AppState>, id: i64) -> Result<TokenInfo, String> {
    let current = one_token(&state, id).await?;
    let token = token_for(&state, id, &current.provider)
        .await
        .map_err(|p| problem_code(p).to_string())?;
    let info = inspect(&token).await?;
    let rights = serde_json::to_string(&info.rights).unwrap_or_else(|_| "[]".into());
    sqlx::query(
        "UPDATE ci_tokens SET login = ?2, rights = ?3, wide = ?4, expires_at = ?5 WHERE id = ?1",
    )
    .bind(id)
    .bind(&info.login)
    .bind(&rights)
    .bind(info.wide)
    .bind(info.expires_at)
    .execute(&state.db)
    .await
    .map_err(save_err)?;
    one_token(&state, id).await
}

/// Связи, ссылавшиеся на токен, остаются без токена (`ON DELETE SET NULL`).
#[tauri::command]
pub async fn ci_token_remove(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    crate::secrets::delete(&state.db, &state.master, kinds::CI_TOKEN, id).await;
    sqlx::query("DELETE FROM ci_tokens WHERE id = ?1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(save_err)?;
    forget_cached_for_token(&state, id).await;
    Ok(())
}

/// Страница создания токена с нужным правом. Адрес постоянный, окно его не собирает.
#[tauri::command]
pub async fn ci_token_create_url(
    app: AppHandle,
    provider: String,
    write: bool,
) -> Result<(), String> {
    require_github(&provider)?;
    let access = if write { "write" } else { "read" };
    let url = format!(
        "https://github.com/settings/personal-access-tokens/new?name=Darwaza&actions={access}"
    );
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| crate::errors::opaque("ci", e))
}

// ───────────────────────── связи ─────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CiLink {
    pub id: i64,
    pub host_id: i64,
    pub provider: String,
    pub repo: String,
    pub token_id: Option<i64>,
    pub branch: Option<String>,
    pub workflow: Option<String>,
}

type LinkRow = (
    i64,
    i64,
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<String>,
);
const LINK_COLUMNS: &str = "id, host_id, provider, repo, token_id, branch, workflow";

fn link_of(row: LinkRow) -> CiLink {
    CiLink {
        id: row.0,
        host_id: row.1,
        provider: row.2,
        repo: row.3,
        token_id: row.4,
        branch: row.5,
        workflow: row.6,
    }
}

pub(super) async fn one_link(db: &sqlx::SqlitePool, id: i64) -> Result<CiLink, String> {
    let row: Option<LinkRow> = sqlx::query_as(&format!(
        "SELECT {LINK_COLUMNS} FROM ci_links WHERE id = ?1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_err)?;
    row.map(link_of)
        .ok_or_else(|| crate::errors::not_found("ci", "связь", id))
}

#[tauri::command]
pub async fn ci_links_list(
    state: State<'_, AppState>,
    host_id: Option<i64>,
) -> Result<Vec<CiLink>, String> {
    let rows: Vec<LinkRow> = match host_id {
        Some(host) => {
            sqlx::query_as(&format!(
                "SELECT {LINK_COLUMNS} FROM ci_links WHERE host_id = ?1 ORDER BY id"
            ))
            .bind(host)
            .fetch_all(&state.db)
            .await
        }
        None => {
            sqlx::query_as(&format!("SELECT {LINK_COLUMNS} FROM ci_links ORDER BY id"))
                .fetch_all(&state.db)
                .await
        }
    }
    .map_err(db_err)?;
    Ok(rows.into_iter().map(link_of).collect())
}

/// Проверенные поля связи: пустые строки — «не задано».
struct Checked {
    repo: String,
    branch: Option<String>,
    workflow: Option<String>,
}

fn non_empty(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

fn check_link_input(
    repo: &str,
    branch: Option<&str>,
    workflow: Option<&str>,
) -> Result<Checked, String> {
    let repo = repo.trim();
    parse_repo(repo).ok_or_else(|| bad_input("репозиторий должен быть вида owner/name"))?;
    let branch = non_empty(branch);
    if branch.is_some_and(|b| !branch_ok(b)) {
        return Err(bad_input("ветка"));
    }
    let workflow = non_empty(workflow);
    if workflow.is_some_and(|w| !workflow_ok(w)) {
        return Err(bad_input("workflow"));
    }
    Ok(Checked {
        repo: repo.to_string(),
        branch: branch.map(str::to_string),
        workflow: workflow.map(str::to_string),
    })
}

/// Токен связи существует и того же сервиса.
async fn check_token_for(
    db: &sqlx::SqlitePool,
    token_id: Option<i64>,
    provider: &str,
) -> Result<(), String> {
    let Some(id) = token_id else { return Ok(()) };
    let found: Option<String> = sqlx::query_scalar("SELECT provider FROM ci_tokens WHERE id = ?1")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(db_err)?;
    match found {
        Some(p) if p == provider => Ok(()),
        Some(_) => Err(bad_input("токен другого сервиса")),
        None => Err(crate::errors::not_found("ci", "токен", id)),
    }
}

#[tauri::command]
pub async fn ci_link_add(
    state: State<'_, AppState>,
    host_id: i64,
    provider: String,
    repo: String,
    token_id: Option<i64>,
    branch: Option<String>,
    workflow: Option<String>,
) -> Result<CiLink, String> {
    require_github(&provider)?;
    let checked = check_link_input(&repo, branch.as_deref(), workflow.as_deref())?;
    check_token_for(&state.db, token_id, &provider).await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO ci_links (host_id, provider, repo, token_id, branch, workflow) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
    )
    .bind(host_id)
    .bind(&provider)
    .bind(&checked.repo)
    .bind(token_id)
    .bind(&checked.branch)
    .bind(&checked.workflow)
    .fetch_one(&state.db)
    .await
    .map_err(save_err)?;
    one_link(&state.db, id).await
}

/// Меняются токен, ветка и workflow (значения целиком, `null` — «не задано»).
/// Репозиторий и сервер не меняются: для другого репозитория связь заводят заново.
#[tauri::command]
pub async fn ci_link_update(
    state: State<'_, AppState>,
    id: i64,
    token_id: Option<i64>,
    branch: Option<String>,
    workflow: Option<String>,
) -> Result<CiLink, String> {
    let link = one_link(&state.db, id).await?;
    let checked = check_link_input(&link.repo, branch.as_deref(), workflow.as_deref())?;
    check_token_for(&state.db, token_id, &link.provider).await?;
    sqlx::query("UPDATE ci_links SET token_id = ?2, branch = ?3, workflow = ?4 WHERE id = ?1")
        .bind(id)
        .bind(token_id)
        .bind(&checked.branch)
        .bind(&checked.workflow)
        .execute(&state.db)
        .await
        .map_err(save_err)?;
    forget_cached(id);
    one_link(&state.db, id).await
}

#[tauri::command]
pub async fn ci_link_remove(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    sqlx::query("DELETE FROM ci_links WHERE id = ?1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(save_err)?;
    forget_cached(id);
    stop_watch(id);
    Ok(())
}

// ───────────────────────── запуски ─────────────────────────

struct Cached {
    host_id: i64,
    etag: Option<String>,
    result: RunsResult,
}

fn cache() -> &'static Mutex<HashMap<i64, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<i64, Cached>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn watchers() -> &'static Mutex<HashMap<i64, tauri::async_runtime::JoinHandle<()>>> {
    static WATCHERS: OnceLock<Mutex<HashMap<i64, tauri::async_runtime::JoinHandle<()>>>> =
        OnceLock::new();
    WATCHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn forget_cached(link_id: i64) {
    if let Ok(mut t) = tracker().lock() {
        t.forget(link_id);
    }
    if let Ok(mut map) = cache().lock() {
        map.remove(&link_id);
    }
}

async fn forget_cached_for_token(state: &AppState, token_id: i64) {
    // Связи уже без токена (`SET NULL`): кэш по ним устарел.
    let _ = token_id;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM ci_links WHERE token_id IS NULL")
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    for id in ids {
        forget_cached(id);
    }
}

/// Окно перезагружено: прежние подписки пропали вместе со страницей, а опрос
/// без слушателя только ходит в сеть. Новая страница включит нужные заново.
pub fn stop_all_ci_watchers() {
    if let Ok(mut map) = watchers().lock() {
        for (_, handle) in map.drain() {
            handle.abort();
        }
    }
}

/// Открыть запуск в браузере. Адрес берётся из памяти ядра (из ответа
/// сервиса, прошедший `safe_url`), окно его не присылает.
#[tauri::command]
pub async fn ci_run_open(app: AppHandle, link_id: i64, run_id: String) -> Result<(), String> {
    let url = cache()
        .lock()
        .ok()
        .and_then(|m| {
            m.get(&link_id)
                .and_then(|c| c.result.runs.iter().find(|r| r.id == run_id))
                .and_then(|r| r.url.clone())
        })
        .and_then(|u| crate::ci::model::safe_url(&u))
        .ok_or_else(|| crate::errors::not_found("ci", "запуск", link_id))?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| crate::errors::opaque("ci", e))
}

fn stop_watch(link_id: i64) {
    if let Ok(mut map) = watchers().lock() {
        if let Some(handle) = map.remove(&link_id) {
            handle.abort();
        }
    }
}

fn problem_result(refused: Refused, now: i64) -> RunsResult {
    RunsResult {
        runs: Vec::new(),
        fetched_at: now,
        problem: Some(refused.problem),
        problem_host: refused.host,
        retry_at: refused.retry_at,
    }
}

fn plain_problem(problem: Problem, now: i64) -> RunsResult {
    problem_result(
        Refused {
            problem,
            retry_at: None,
            host: None,
        },
        now,
    )
}

type FullLink = (
    i64,
    i64,
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<String>,
);

/// Одно обращение к API по связи. Токен ищется по номеру и привязан к адресу:
/// чужому адресу не отправляется.
async fn fetch_runs(state: &AppState, link_id: i64) -> (RunsResult, Option<String>, i64) {
    let now = chrono::Utc::now().timestamp();
    let link: Option<FullLink> = sqlx::query_as(&format!(
        "SELECT {LINK_COLUMNS} FROM ci_links WHERE id = ?1"
    ))
    .bind(link_id)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);
    let Some((_, host_id, provider, repo, token_id, branch, workflow)) = link else {
        return (plain_problem(Problem::NotFound, now), None, 0);
    };
    let Some(token_id) = token_id else {
        return (plain_problem(Problem::NoToken, now), None, host_id);
    };
    let token = match token_for(state, token_id, &provider).await {
        Ok(t) => t,
        Err(p) => return (plain_problem(p, now), None, host_id),
    };
    let client = match Client::new() {
        Ok(c) => c,
        Err(_) => return (plain_problem(Problem::Unknown, now), None, host_id),
    };
    let etag = cache()
        .lock()
        .ok()
        .and_then(|m| m.get(&link_id).and_then(|c| c.etag.clone()));
    let reply = client
        .runs(
            &token,
            &repo,
            branch.as_deref(),
            workflow.as_deref(),
            etag.as_deref(),
        )
        .await;
    let now = chrono::Utc::now().timestamp();
    match reply {
        Ok(Reply::Body(body, Meta { etag, .. })) => (
            RunsResult {
                runs: github::parse_runs(&body, &repo),
                fetched_at: now,
                problem: None,
                problem_host: None,
                retry_at: None,
            },
            etag,
            host_id,
        ),
        Ok(Reply::NotModified) => {
            let cached = cache()
                .lock()
                .ok()
                .and_then(|m| m.get(&link_id).map(|c| (c.result.clone(), c.etag.clone())));
            match cached {
                Some((mut result, etag)) => {
                    result.fetched_at = now;
                    (result, etag, host_id)
                }
                None => (plain_problem(Problem::Unknown, now), None, host_id),
            }
        }
        Ok(Reply::Refused(refused)) => (problem_result(refused, now), None, host_id),
        Err(_) => (plain_problem(Problem::Unknown, now), None, host_id),
    }
}

fn tracker() -> &'static Mutex<crate::ci::notify::Tracker> {
    static TRACKER: OnceLock<Mutex<crate::ci::notify::Tracker>> = OnceLock::new();
    TRACKER.get_or_init(|| Mutex::new(crate::ci::notify::Tracker::default()))
}

/// Свежий список связи: заметить запуски, закончившиеся на наших глазах, и
/// уведомить о них по настройке. Состояние отказа список не меняет.
async fn observe(app: &AppHandle, link_id: i64, result: &RunsResult) {
    if result.problem.is_some() {
        return;
    }
    let finished = match tracker().lock() {
        Ok(mut t) => t.observe(link_id, &result.runs),
        Err(_) => return,
    };
    if finished.is_empty() {
        return;
    }
    let state = app.state::<AppState>();
    let value: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(crate::ci::notify::SETTING_KEY)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let mode = crate::ci::notify::mode_of(value.as_deref());
    // Одно уведомление на проход: десять запусков сразу — не десять звонков.
    let wanted: Vec<RunStatus> = finished
        .into_iter()
        .filter(|s| crate::ci::notify::wanted(mode, *s))
        .collect();
    if wanted.is_empty() {
        return;
    }
    crate::attention::ci_finished(app, wanted.contains(&RunStatus::Failed)).await;
}

/// Связь не опрашиваем, пока человек не вмешается: отказ, который сам не пройдёт.
fn is_settled_refusal(link_id: i64, now: i64) -> bool {
    let Some(result) = cache()
        .lock()
        .ok()
        .and_then(|m| m.get(&link_id).map(|c| c.result.clone()))
    else {
        return false;
    };
    match result.problem {
        Some(
            Problem::TokenRejected
            | Problem::Forbidden
            | Problem::NoToken
            | Problem::NotFound
            | Problem::Renamed
            | Problem::Redirected,
        ) => true,
        // Сертификат могли поправить (часы, корневой центр): повтор раз в
        // 12 минут, а не навсегда и не каждые 45 секунд.
        Some(Problem::Certificate) => now - result.fetched_at < 12 * 60,
        Some(Problem::RateLimited) => result.retry_at.is_some_and(|at| at > now),
        _ => false,
    }
}

fn is_watched(link_id: i64) -> bool {
    watchers()
        .lock()
        .ok()
        .is_some_and(|m| m.contains_key(&link_id))
}

/// Фоновый опрос ради уведомлений: раз в минуту, пока приложение открыто.
/// Связи, которые уже опрашивает открытая панель, не трогает (их список
/// обновляет она). Без настройки, без связей и при заблокированном хранилище
/// ничего не делает и в сеть не ходит.
pub fn spawn_ci_notifier(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(NOTIFY_INTERVAL).await;
            let state = app.state::<AppState>();
            let value: Option<String> =
                sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
                    .bind(crate::ci::notify::SETTING_KEY)
                    .fetch_optional(&state.db)
                    .await
                    .unwrap_or(None);
            if crate::ci::notify::mode_of(value.as_deref()) == crate::ci::notify::Mode::Off {
                continue;
            }
            let ids: Vec<i64> =
                sqlx::query_scalar("SELECT id FROM ci_links WHERE token_id IS NOT NULL")
                    .fetch_all(&state.db)
                    .await
                    .unwrap_or_default();
            for link_id in ids {
                let now = chrono::Utc::now().timestamp();
                if is_watched(link_id) || is_settled_refusal(link_id, now) {
                    continue;
                }
                let (result, etag, host_id) = fetch_runs(&state, link_id).await;
                if result.problem == Some(Problem::Locked) {
                    // Хранилище закрыто: остальные связи тоже не откроются.
                    break;
                }
                store(link_id, host_id, etag, &result);
                observe(&app, link_id, &result).await;
                // Связи не гоним пачкой: между запросами пауза.
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    });
}

fn store(link_id: i64, host_id: i64, etag: Option<String>, result: &RunsResult) {
    if let Ok(mut map) = cache().lock() {
        map.insert(
            link_id,
            Cached {
                host_id,
                etag,
                result: result.clone(),
            },
        );
    }
}

#[tauri::command]
pub async fn ci_runs(
    app: AppHandle,
    state: State<'_, AppState>,
    link_id: i64,
) -> Result<RunsResult, String> {
    let (result, etag, host_id) = fetch_runs(&state, link_id).await;
    store(link_id, host_id, etag, &result);
    observe(&app, link_id, &result).await;
    Ok(result)
}

#[tauri::command]
pub async fn ci_jobs(
    state: State<'_, AppState>,
    link_id: i64,
    run_id: String,
) -> Result<Vec<CiJob>, String> {
    let link = one_link(&state.db, link_id).await?;
    let token_id = link
        .token_id
        .ok_or_else(|| codes::CI_TOKEN_REJECTED.to_string())?;
    let token = token_for(&state, token_id, &link.provider)
        .await
        .map_err(|p| problem_code(p).to_string())?;
    let client = Client::new().map_err(|e| crate::errors::opaque("ci", e))?;
    match client.jobs(&token, &link.repo, &run_id).await {
        Ok(Reply::Body(body, _)) => Ok(github::parse_jobs(&body)),
        Ok(Reply::NotModified) => Ok(Vec::new()),
        Ok(Reply::Refused(r)) => Err(problem_code(r.problem).to_string()),
        Err(_) => Err(bad_input("номер запуска")),
    }
}

/// Лог задания для окна. Агенту эта команда не отдаётся: лог — чужой текст.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobLog {
    pub status: crate::ci::model::RunStatus,
    pub steps: Vec<crate::ci::model::CiStep>,
    /// Лог есть. У идущего и ожидающего задания его нет: только шаги.
    pub available: bool,
    /// Лога у задания не будет совсем (пропущено, нейтрально, состояние
    /// неизвестно) — окно не должно писать «ещё не закончилось».
    pub no_log: bool,
    pub lines: Vec<crate::ci::log::Line>,
    /// Начало лога отброшено (размер или число строк).
    pub truncated: bool,
    /// Оформление кончилось на пределе кусков: дальше текст без цвета.
    pub unstyled: bool,
}

/// Лог задания: разобран ядром в строки из кусков «текст, цвет, флаги».
/// Лог живёт в памяти ответа: ни на диск, ни в журнал он не попадает.
#[tauri::command]
pub async fn ci_job_log(
    state: State<'_, AppState>,
    link_id: i64,
    job_id: String,
) -> Result<JobLog, String> {
    let link = one_link(&state.db, link_id).await?;
    let token_id = link
        .token_id
        .ok_or_else(|| codes::CI_TOKEN_REJECTED.to_string())?;
    let token = token_for(&state, token_id, &link.provider)
        .await
        .map_err(|p| problem_code(p).to_string())?;
    let client = Client::new().map_err(|e| crate::errors::opaque("ci", e))?;
    let detail = match client.job(&token, &link.repo, &job_id).await {
        Ok(Reply::Body(body, _)) => body,
        Ok(Reply::NotModified) => return Err(codes::CI_FAILED.to_string()),
        Ok(Reply::Refused(r)) => return Err(problem_code(r.problem).to_string()),
        Err(_) => return Err(bad_input("номер задания")),
    };
    let (status, steps) = github::parse_job_detail(&detail);
    // Лог читаем только у законченного задания: у идущего — шаги и их состояния.
    if !matches!(
        status,
        RunStatus::Success | RunStatus::Failed | RunStatus::Cancelled
    ) {
        return Ok(JobLog {
            status,
            steps,
            available: false,
            // Идущее и ожидающее ещё получат лог; пропущенное и неизвестное
            // не получат никогда.
            no_log: matches!(status, RunStatus::Skipped | RunStatus::Unknown),
            lines: Vec::new(),
            truncated: false,
            unstyled: false,
        });
    }
    let url = match client.log_location(&token, &link.repo, &job_id).await {
        Ok(Ok(url)) => url,
        Ok(Err(r)) => return Err(problem_code(r.problem).to_string()),
        Err(_) => return Err(bad_input("номер задания")),
    };
    drop(token);
    // Адрес временный и со вшитой подписью: дальше он только в этой переменной.
    let (bytes, head_cut) = Client::fetch_log(&url)
        .await
        .map_err(|p| problem_code(p).to_string())?;
    let parsed = crate::ci::log::parse_bytes(&bytes, head_cut);
    Ok(JobLog {
        status,
        steps,
        available: true,
        no_log: false,
        lines: parsed.lines,
        truncated: parsed.truncated,
        unstyled: parsed.unstyled,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunsEvent {
    link_id: i64,
    #[serde(flatten)]
    result: RunsResult,
}

/// Изменилось ли то, что видит окно (время обращения не считается).
fn same_view(a: &RunsResult, b: &RunsResult) -> bool {
    a.runs == b.runs && a.problem == b.problem && a.problem_host == b.problem_host
}

async fn watch_loop(app: AppHandle, link_id: i64) {
    let mut first = true;
    loop {
        if !first {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        first = false;
        let state = app.state::<AppState>();
        let previous = cache()
            .lock()
            .ok()
            .and_then(|m| m.get(&link_id).map(|c| c.result.clone()));
        let (result, etag, host_id) = fetch_runs(&state, link_id).await;
        // Заблокированное хранилище: молча ждём разблокировки, не шумим.
        if result.problem == Some(Problem::Locked) {
            continue;
        }
        let changed = previous.as_ref().map_or(true, |p| !same_view(p, &result));
        store(link_id, host_id, etag, &result);
        observe(&app, link_id, &result).await;
        if changed {
            let event = RunsEvent {
                link_id,
                result: result.clone(),
            };
            if let Err(e) = app.emit(CI_RUNS_EVENT, &event) {
                tracing::warn!(target: "ci", "событие не ушло: {e}");
            }
        }
        match result.problem {
            // Токен отозван или прав нет: до действия человека не повторяем.
            Some(Problem::TokenRejected | Problem::Forbidden | Problem::NoToken)
            | Some(Problem::NotFound | Problem::Renamed) => break,
            Some(Problem::RateLimited) => {
                if let Some(at) = result.retry_at {
                    let wait = (at - chrono::Utc::now().timestamp()).clamp(1, 3600) as u64;
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
            }
            _ => {}
        }
    }
    if let Ok(mut map) = watchers().lock() {
        map.remove(&link_id);
    }
}

/// Окно открыло или закрыло панель: ядро опрашивает связь, пока она открыта.
#[tauri::command]
pub async fn ci_watch(app: AppHandle, link_id: i64, on: bool) -> Result<(), String> {
    if !on {
        stop_watch(link_id);
        return Ok(());
    }
    let mut map = watchers()
        .lock()
        .map_err(|_| codes::UNEXPECTED.to_string())?;
    // Закончившийся сам опрос убирает себя из карты (конец `watch_loop`).
    if map.contains_key(&link_id) {
        return Ok(());
    }
    let handle = tauri::async_runtime::spawn(watch_loop(app, link_id));
    map.insert(link_id, handle);
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Latest {
    pub link_id: i64,
    pub host_id: i64,
    /// Состояние последнего запуска; `null` — запусков нет или причина отказа.
    pub status: Option<RunStatus>,
    pub problem: Option<Problem>,
    pub fetched_at: i64,
}

/// Последний известный статус каждой связи из памяти ядра, без запросов.
#[tauri::command]
pub async fn ci_latest() -> Result<Vec<Latest>, String> {
    let map = cache().lock().map_err(|_| codes::UNEXPECTED.to_string())?;
    let mut out: Vec<Latest> = map
        .iter()
        .map(|(link_id, c)| Latest {
            link_id: *link_id,
            host_id: c.host_id,
            // Запуски из чужих форков в «последний статус» не входят.
            status: c
                .result
                .runs
                .iter()
                .find(|r: &&CiRun| r.fork.is_none())
                .map(|r| r.status),
            problem: c.result.problem,
            fetched_at: c.result.fetched_at,
        })
        .collect();
    out.sort_by_key(|l| l.link_id);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_input_is_checked_before_it_reaches_an_address() {
        assert!(check_link_input("octo/cat", Some("main"), Some("ci.yml")).is_ok());
        let empty = check_link_input("octo/cat", Some(" "), Some("")).unwrap();
        assert_eq!((empty.branch, empty.workflow), (None, None));
        assert!(check_link_input("octo", None, None).is_err());
        assert!(check_link_input("octo/cat", Some("a b"), None).is_err());
        assert!(check_link_input("octo/cat", None, Some("../x")).is_err());
    }

    #[test]
    fn a_token_is_one_printable_word() {
        assert!(token_text_ok("ghp_abc123"));
        let long = "x".repeat(300);
        for bad in ["", "a b", "a\nb", "токен", long.as_str()] {
            assert!(!token_text_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn every_refusal_has_its_own_code_for_commands() {
        let all = [
            Problem::NoToken,
            Problem::Forbidden,
            Problem::NotFound,
            Problem::Offline,
            Problem::RateLimited,
            Problem::Redirected,
            Problem::Renamed,
            Problem::Certificate,
            Problem::Locked,
            Problem::Conflict,
            Problem::Unprocessable,
            Problem::Unknown,
        ];
        for problem in all {
            assert!(problem_code(problem).starts_with("errors.ci"));
        }
    }

    #[test]
    fn a_token_is_used_only_for_its_own_service_and_address() {
        let ok = ("github".to_string(), "api.github.com".to_string());
        assert!(is_bound(Some(&ok), "github"));
        assert!(!is_bound(Some(&ok), "gitlab"));
        assert!(!is_bound(None, "github"));
        let moved = ("github".to_string(), "evil.example".to_string());
        assert!(!is_bound(Some(&moved), "github"));
    }
}
