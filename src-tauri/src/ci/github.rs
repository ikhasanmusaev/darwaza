//! GitHub Actions: запросы, разбор ответов, причины отказов.
//!
//! Адрес только `api.github.com`; из ввода человека в него попадают лишь
//! `owner`, `name`, ветка и файл workflow, прошедшие строгую проверку
//! (`model`). Токен уходит только в заголовок и нигде не пишется в журнал.

use super::model::{
    branch_ok, clean, parse_repo, safe_url, workflow_ok, CiJob, CiRun, CiStep, Problem, RunStatus,
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::time::Duration;

const API: &str = "https://api.github.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Сколько запусков и заданий берём: больше окну не нужно.
const PER_PAGE: usize = 20;
const MAX_ITEMS: usize = 50;
/// Ответ больше этого не разбираем.
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Сколько байт лога оставляем (хвост: ошибка обычно в конце).
const LOG_KEEP_BYTES: usize = 2 * 1024 * 1024;
/// Больше этого лог не читаем вовсе.
const LOG_READ_MAX_BYTES: usize = 64 * 1024 * 1024;
const LOG_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_STEPS: usize = 100;

/// Статус и итог GitHub → нормализованный статус.
pub fn map_status(status: &str, conclusion: Option<&str>) -> RunStatus {
    match status {
        "queued" | "requested" | "pending" => RunStatus::Queued,
        "waiting" => RunStatus::Manual,
        "in_progress" => RunStatus::Running,
        "completed" => match conclusion {
            Some("success") => RunStatus::Success,
            Some("failure" | "timed_out" | "startup_failure") => RunStatus::Failed,
            Some("cancelled") => RunStatus::Cancelled,
            Some("skipped" | "neutral") => RunStatus::Skipped,
            Some("action_required") => RunStatus::Manual,
            _ => RunStatus::Unknown,
        },
        _ => RunStatus::Unknown,
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .map(clean)
        .unwrap_or_default()
}

fn time(v: &Value, key: &str) -> Option<i64> {
    let s = v.get(key)?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.timestamp())
}

fn id_of(v: &Value) -> Option<String> {
    v.get("id")?.as_u64().map(|n| n.to_string())
}

/// Репозиторий, откуда пришёл код запуска, если это не репозиторий связи.
/// Нет сведений об источнике у запуска из `pull_request` — тоже чужой: так
/// удаление форка не превращает чужой запуск в «свой».
fn fork_of(run: &Value, repo: &str) -> Option<String> {
    let head = run
        .get("head_repository")
        .and_then(|h| h.get("full_name"))
        .and_then(Value::as_str)
        .map(clean);
    match head {
        Some(name) if !name.eq_ignore_ascii_case(repo) => Some(name),
        Some(_) => None,
        None if run.get("event").and_then(Value::as_str) == Some("pull_request") => {
            Some("?".to_string())
        }
        None => None,
    }
}

/// Разобрать `GET /repos/{o}/{r}/actions/runs`.
pub fn parse_runs(body: &Value, repo: &str) -> Vec<CiRun> {
    let Some(items) = body.get("workflow_runs").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|run| {
            let id = id_of(run)?;
            let status = map_status(
                run.get("status").and_then(Value::as_str).unwrap_or(""),
                run.get("conclusion").and_then(Value::as_str),
            );
            let finished = if matches!(status, RunStatus::Queued | RunStatus::Running) {
                None
            } else {
                time(run, "updated_at")
            };
            Some(CiRun {
                id,
                number: run.get("run_number").and_then(Value::as_i64),
                name: text(run, "name"),
                status,
                branch: text(run, "head_branch"),
                sha: text(run, "head_sha").chars().take(40).collect(),
                title: text(run, "display_title"),
                actor: run
                    .get("actor")
                    .map(|a| text(a, "login"))
                    .unwrap_or_default(),
                started_at: time(run, "run_started_at").or_else(|| time(run, "created_at")),
                finished_at: finished,
                url: run
                    .get("html_url")
                    .and_then(Value::as_str)
                    .and_then(safe_url),
                fork: fork_of(run, repo),
            })
        })
        .collect()
}

/// Разобрать `GET /repos/{o}/{r}/actions/runs/{id}/jobs`.
pub fn parse_jobs(body: &Value) -> Vec<CiJob> {
    let Some(items) = body.get("jobs").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|job| {
            Some(CiJob {
                id: id_of(job)?,
                name: text(job, "name"),
                status: map_status(
                    job.get("status").and_then(Value::as_str).unwrap_or(""),
                    job.get("conclusion").and_then(Value::as_str),
                ),
            })
        })
        .collect()
}

/// Действие над запуском. Собирается ядром из номеров связи и запуска.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Запустить workflow на ветке (`workflow_dispatch`).
    Start { workflow: String, branch: String },
    /// Перезапустить запуск целиком.
    Rerun { run_id: String },
    /// Перезапустить только упавшие задания.
    RerunFailed { run_id: String },
    /// Отменить идущий запуск.
    Cancel { run_id: String },
}

/// Адрес и тело запроса действия. Ввод проверяется здесь же.
pub fn action_request(repo: &str, action: &Action) -> Result<(String, Option<Value>)> {
    let (owner, name) = parse_repo(repo).context("репозиторий не owner/name")?;
    let run = |id: &str, tail: &str| -> Result<String> {
        anyhow::ensure!(
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && id.len() <= 20,
            "номер запуска не число"
        );
        Ok(format!(
            "{API}/repos/{owner}/{name}/actions/runs/{id}/{tail}"
        ))
    };
    Ok(match action {
        Action::Start { workflow, branch } => {
            anyhow::ensure!(workflow_ok(workflow), "недопустимый workflow");
            anyhow::ensure!(branch_ok(branch), "недопустимая ветка");
            (
                format!("{API}/repos/{owner}/{name}/actions/workflows/{workflow}/dispatches"),
                Some(serde_json::json!({ "ref": branch })),
            )
        }
        Action::Rerun { run_id } => (run(run_id, "rerun")?, None),
        Action::RerunFailed { run_id } => (run(run_id, "rerun-failed-jobs")?, None),
        Action::Cancel { run_id } => (run(run_id, "cancel")?, None),
    })
}

/// Задание: состояние и шаги.
pub fn parse_job_detail(body: &Value) -> (RunStatus, Vec<CiStep>) {
    let status = map_status(
        body.get("status").and_then(Value::as_str).unwrap_or(""),
        body.get("conclusion").and_then(Value::as_str),
    );
    let steps = body
        .get("steps")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(MAX_STEPS)
                .map(|s| CiStep {
                    name: text(s, "name"),
                    status: map_status(
                        s.get("status").and_then(Value::as_str).unwrap_or(""),
                        s.get("conclusion").and_then(Value::as_str),
                    ),
                })
                .collect()
        })
        .unwrap_or_default();
    (status, steps)
}

/// Временный адрес лога, который назвал GitHub: только `https` на обычный
/// домен (не IP, не localhost), порт 443, без имени и пароля. Это проверка
/// вида адреса, а не защита от внутренних адресов: домен может указывать на
/// что угодно. От отправки токена не по адресу защищает другое — токен в
/// этот запрос не попадает вовсе (`fetch_log`).
pub fn log_url_ok(url: &str) -> bool {
    if url.len() > 2048 {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && parsed.host_str().is_some_and(|h| {
            h.contains('.')
                && h != "localhost"
                && !h.starts_with('[')
                && h.parse::<std::net::IpAddr>().is_err()
        })
}

/// Что видно из ответа об отказе: код, лимит оставшихся запросов, когда сброс.
#[derive(Debug, Clone, Copy, Default)]
pub struct Failure {
    pub status: u16,
    pub remaining: Option<u64>,
    pub reset_at: Option<i64>,
    pub retry_after: Option<i64>,
}

/// Отказ → причина и момент повтора (если упёрлись в лимит).
pub fn classify(failure: Failure, now: i64) -> (Problem, Option<i64>) {
    let limited = failure.status == 429
        || (failure.status == 403
            && (failure.remaining == Some(0) || failure.retry_after.is_some()));
    if limited {
        // Не раньше чем через секунду и не позже чем через час: чужое
        // число не должно ни переполнить сумму, ни остановить опрос навсегда.
        let wait = failure
            .retry_after
            .map(|s| s.clamp(0, 3600))
            .or_else(|| {
                failure
                    .reset_at
                    .map(|at| at.saturating_sub(now).clamp(0, 3600))
            })
            .unwrap_or(60);
        return (Problem::RateLimited, Some(now.saturating_add(wait.max(1))));
    }
    let problem = match failure.status {
        401 => Problem::TokenRejected,
        403 => Problem::Forbidden,
        404 => Problem::NotFound,
        409 => Problem::Conflict,
        422 => Problem::Unprocessable,
        _ => Problem::Unknown,
    };
    (problem, None)
}

/// Отказ с причиной: для окна и для опроса.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub problem: Problem,
    pub retry_at: Option<i64>,
    /// Хост перенаправления, очищенный.
    pub host: Option<String>,
}

impl Refused {
    fn of(problem: Problem) -> Self {
        Self {
            problem,
            retry_at: None,
            host: None,
        }
    }
}

/// Что полезного в заголовках ответа.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub etag: Option<String>,
    /// `X-OAuth-Scopes` классического токена; у тонкого пусто.
    pub scopes: Option<String>,
    /// Конец срока токена, секунды Unix.
    pub expires_at: Option<i64>,
}

/// Обращение к API: либо тело, либо причина.
pub enum Reply {
    Body(Value, Meta),
    NotModified,
    Refused(Refused),
}

fn header_u64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

/// Заголовок целиком, без обрезки: решение «токен широкий» не должно зависеть
/// от того, сколько прав поместилось в показ. Нечитаемый или огромный —
/// `unreadable`, а это уже «широкий».
fn header_raw(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    let value = headers.get(name)?;
    match value.to_str() {
        Ok(text) if text.len() <= 4096 => Some(text.to_string()),
        _ => Some("unreadable".to_string()),
    }
}

fn header_text(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(clean)
}

/// `github-authentication-token-expiration: 2026-12-31 10:00:00 UTC`.
pub fn parse_expiry(text: &str) -> Option<i64> {
    let naive = chrono::NaiveDateTime::parse_from_str(
        text.trim().trim_end_matches(" UTC"),
        "%Y-%m-%d %H:%M:%S",
    )
    .ok()?;
    Some(naive.and_utc().timestamp())
}

/// Хост из заголовка `Location` — для текста «сервер перенаправляет на …».
/// Только хост: путь и параметры (с подписью) никуда не идут.
pub fn redirect_host(location: &str) -> Option<String> {
    let url = reqwest::Url::parse(location).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    Some(clean(&host))
}

/// Ошибка соединения: сертификат или просто сеть.
fn connection_problem(error: &reqwest::Error) -> Problem {
    // Только цепочка причин: верхний текст reqwest содержит адрес запроса, а
    // у временного адреса лога в нём подпись.
    let mut chain = String::new();
    let mut source = std::error::Error::source(error);
    while let Some(e) = source {
        chain.push(' ');
        chain.push_str(&e.to_string().to_ascii_lowercase());
        source = e.source();
    }
    if chain.contains("certificate") || chain.contains("cert verify") || chain.contains("ssl") {
        Problem::Certificate
    } else {
        Problem::Offline
    }
}

pub struct Client {
    http: reqwest::Client,
}

impl Client {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            // Перенаправления у клиента с токеном выключены совсем: любой 3xx
            // — отказ. Сертификаты только из системного хранилища, настройки
            // «не проверять» нет.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("darwaza")
            .build()
            .context("создание HTTP-клиента")?;
        Ok(Self { http })
    }

    async fn get(&self, url: &str, token: &str, etag: Option<&str>) -> Reply {
        // `bearer_auth` помечает заголовок чувствительным: в журнал и в
        // `Debug` он не попадает.
        let mut request = self
            .http
            .get(url)
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(tag) = etag {
            request = request.header("If-None-Match", tag);
        }
        let mut response = match request.send().await {
            Ok(r) => r,
            Err(e) => return Reply::Refused(Refused::of(connection_problem(&e))),
        };
        let now = chrono::Utc::now().timestamp();
        let status = response.status().as_u16();
        if status == 304 {
            return Reply::NotModified;
        }
        if response.status().is_redirection() {
            let host = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(redirect_host);
            // 301 на тот же api.github.com — репозиторий переименован или
            // перенесён; адрес сам не меняется, человек правит связь.
            let problem = if status == 301 && host.as_deref() == Some(TOKEN_HOST) {
                Problem::Renamed
            } else {
                Problem::Redirected
            };
            return Reply::Refused(Refused {
                problem,
                retry_at: None,
                host,
            });
        }
        if !response.status().is_success() {
            let headers = response.headers();
            let failure = Failure {
                status,
                remaining: header_u64(headers, "x-ratelimit-remaining"),
                reset_at: header_u64(headers, "x-ratelimit-reset")
                    .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
                retry_after: header_u64(headers, "retry-after")
                    .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            };
            let (problem, retry_at) = classify(failure, now);
            return Reply::Refused(Refused {
                problem,
                retry_at,
                host: None,
            });
        }
        let meta = Meta {
            etag: header_text(response.headers(), "etag"),
            scopes: header_raw(response.headers(), "x-oauth-scopes"),
            expires_at: header_text(response.headers(), "github-authentication-token-expiration")
                .and_then(|v| parse_expiry(&v)),
        };
        if response
            .content_length()
            .is_some_and(|n| n as usize > MAX_BODY_BYTES)
        {
            return Reply::Refused(Refused::of(Problem::Unknown));
        }
        // Куски до предела, а не `text()` целиком.
        let mut body: Vec<u8> = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if body.len() + chunk.len() > MAX_BODY_BYTES {
                        return Reply::Refused(Refused::of(Problem::Unknown));
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(_) => return Reply::Refused(Refused::of(Problem::Offline)),
            }
        }
        match serde_json::from_slice::<Value>(&body) {
            Ok(value) => Reply::Body(value, meta),
            Err(_) => Reply::Refused(Refused::of(Problem::Unknown)),
        }
    }

    /// Запуски связи. Ввод проверяется здесь же: из строки в адрес не уходит ничего лишнего.
    pub async fn runs(
        &self,
        token: &str,
        repo: &str,
        branch: Option<&str>,
        workflow: Option<&str>,
        etag: Option<&str>,
    ) -> Result<Reply> {
        let url = runs_url(repo, branch, workflow)?;
        Ok(self.get(&url, token, etag).await)
    }

    /// Задания одного запуска.
    pub async fn jobs(&self, token: &str, repo: &str, run_id: &str) -> Result<Reply> {
        let (owner, name) = parse_repo(repo).context("репозиторий не owner/name")?;
        anyhow::ensure!(
            !run_id.is_empty() && run_id.bytes().all(|b| b.is_ascii_digit()) && run_id.len() <= 20,
            "номер запуска не число"
        );
        let url =
            format!("{API}/repos/{owner}/{name}/actions/runs/{run_id}/jobs?per_page={PER_PAGE}");
        Ok(self.get(&url, token, None).await)
    }

    /// Выполнить действие. Успех — любой 2xx; отказ — причина без текста ответа.
    pub async fn act(
        &self,
        token: &str,
        repo: &str,
        action: &Action,
    ) -> Result<std::result::Result<(), Refused>> {
        let (url, body) = action_request(repo, action)?;
        let mut request = self
            .http
            .post(&url)
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = match request.send().await {
            Ok(r) => r,
            Err(e) => return Ok(Err(Refused::of(connection_problem(&e)))),
        };
        if response.status().is_success() {
            return Ok(Ok(()));
        }
        if response.status().is_redirection() {
            return Ok(Err(Refused::of(Problem::Redirected)));
        }
        let headers = response.headers();
        let failure = Failure {
            status: response.status().as_u16(),
            remaining: header_u64(headers, "x-ratelimit-remaining"),
            reset_at: header_u64(headers, "x-ratelimit-reset")
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            retry_after: header_u64(headers, "retry-after")
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
        };
        let (problem, retry_at) = classify(failure, chrono::Utc::now().timestamp());
        Ok(Err(Refused {
            problem,
            retry_at,
            host: None,
        }))
    }

    /// Состояние и шаги одного задания.
    pub async fn job(&self, token: &str, repo: &str, job_id: &str) -> Result<Reply> {
        let (owner, name) = parse_repo(repo).context("репозиторий не owner/name")?;
        anyhow::ensure!(
            !job_id.is_empty() && job_id.bytes().all(|b| b.is_ascii_digit()) && job_id.len() <= 20,
            "номер задания не число"
        );
        let url = format!("{API}/repos/{owner}/{name}/actions/jobs/{job_id}");
        Ok(self.get(&url, token, None).await)
    }

    /// Временный адрес лога. GitHub отвечает 302 с `Location`; идём за ним
    /// отдельно и без токена (`fetch_log`). Адрес наружу и в журнал не уходит.
    pub async fn log_location(
        &self,
        token: &str,
        repo: &str,
        job_id: &str,
    ) -> Result<std::result::Result<String, Refused>> {
        let (owner, name) = parse_repo(repo).context("репозиторий не owner/name")?;
        anyhow::ensure!(
            !job_id.is_empty() && job_id.bytes().all(|b| b.is_ascii_digit()) && job_id.len() <= 20,
            "номер задания не число"
        );
        let url = format!("{API}/repos/{owner}/{name}/actions/jobs/{job_id}/logs");
        let response = match self
            .http
            .get(&url)
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => return Ok(Err(Refused::of(connection_problem(&e)))),
        };
        let status = response.status().as_u16();
        if status == 302 {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            return Ok(match location {
                Some(l) if log_url_ok(&l) => Ok(l),
                _ => Err(Refused::of(Problem::Unknown)),
            });
        }
        let now = chrono::Utc::now().timestamp();
        let headers = response.headers();
        let failure = Failure {
            status,
            remaining: header_u64(headers, "x-ratelimit-remaining"),
            reset_at: header_u64(headers, "x-ratelimit-reset")
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            retry_after: header_u64(headers, "retry-after")
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
        };
        let (problem, retry_at) = if response.status().is_success() {
            (Problem::Unknown, None)
        } else {
            classify(failure, now)
        };
        Ok(Err(Refused {
            problem,
            retry_at,
            host: None,
        }))
    }

    /// Скачать лог по временному адресу. Отдельный клиент без токена: только
    /// GET, только https, один переход (не следуем дальше), предел размера.
    /// Возвращает хвост до `LOG_KEEP_BYTES` и признак «начало отброшено».
    pub async fn fetch_log(url: &str) -> std::result::Result<(Vec<u8>, bool), Problem> {
        if !log_url_ok(url) {
            return Err(Problem::Unknown);
        }
        let http = reqwest::Client::builder()
            .timeout(LOG_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            .build()
            .map_err(|_| Problem::Unknown)?;
        let mut response = http
            .get(url)
            .send()
            .await
            .map_err(|e| connection_problem(&e))?;
        if !response.status().is_success() {
            return Err(if response.status().as_u16() == 404 {
                Problem::NotFound
            } else {
                Problem::Unknown
            });
        }
        let mut body: Vec<u8> = Vec::new();
        let mut total = 0usize;
        let mut head_cut = false;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    total += chunk.len();
                    if total > LOG_READ_MAX_BYTES {
                        return Err(Problem::TooLarge);
                    }
                    body.extend_from_slice(&chunk);
                    if body.len() > LOG_KEEP_BYTES * 2 {
                        body.drain(..body.len() - LOG_KEEP_BYTES);
                        head_cut = true;
                    }
                }
                Ok(None) => break,
                Err(_) => return Err(Problem::Offline),
            }
        }
        if body.len() > LOG_KEEP_BYTES {
            body.drain(..body.len() - LOG_KEEP_BYTES);
            head_cut = true;
        }
        Ok((body, head_cut))
    }

    /// Проверка токена: чей он, какие права и срок. `GET /user`.
    pub async fn whoami(&self, token: &str) -> Reply {
        self.get(&format!("{API}/user"), token, None).await
    }
}

/// Хост, на который уходит токен GitHub. Единственный адрес первой версии.
pub const TOKEN_HOST: &str = "api.github.com";

/// Права, которые только читают: токен с одними такими не считается широким.
fn read_only_scope(scope: &str) -> bool {
    scope.starts_with("read:") || scope == "user:email"
}

/// Названия прав токена (как их называет GitHub) и признак «широкий».
///
/// Классический токен: `X-OAuth-Scopes`, разбирается целиком. Широким
/// считается любой, у которого есть хоть одно право не из читающих; незнакомое,
/// нечитаемое и слишком длинное — тоже широкий. Тонкий токен этот заголовок не
/// присылает: прав нет, не широкий, а хватает ли их на запуски, покажет первый
/// запрос по связи. Названия чистятся и режутся только для показа.
pub fn rights_of(scopes: Option<&str>) -> (Vec<String>, bool) {
    const MAX_SHOWN: usize = 40;
    let Some(scopes) = scopes else {
        return (Vec::new(), false);
    };
    let all: Vec<&str> = scopes
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let wide = all.len() > MAX_SHOWN
        || all.iter().any(|s| {
            !read_only_scope(s) || s.len() > 64 || !s.bytes().all(|b| b.is_ascii_graphic())
        });
    let shown = all
        .iter()
        .take(MAX_SHOWN)
        .map(|s| clean(s))
        .collect::<Vec<_>>();
    (shown, wide)
}

/// Адрес запросов запусков. Отдельно ради теста.
pub fn runs_url(repo: &str, branch: Option<&str>, workflow: Option<&str>) -> Result<String> {
    let (owner, name) = parse_repo(repo).context("репозиторий не owner/name")?;
    let base = match workflow {
        Some(w) => {
            anyhow::ensure!(workflow_ok(w), "недопустимый workflow");
            format!("{API}/repos/{owner}/{name}/actions/workflows/{w}/runs")
        }
        None => format!("{API}/repos/{owner}/{name}/actions/runs"),
    };
    let mut url = format!("{base}?per_page={PER_PAGE}");
    if let Some(b) = branch {
        anyhow::ensure!(branch_ok(b), "недопустимая ветка");
        // Допустимые знаки ветки в запросе не требуют экранирования, кроме `/`:
        // он разрешён в значении параметра.
        url.push_str("&branch=");
        url.push_str(b);
    }
    Ok(url)
}

/// Имя пользователя из ответа `GET /user`.
pub fn login_of(body: &Value) -> Option<String> {
    body.get("login").and_then(Value::as_str).map(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn github_states_map_to_ours() {
        assert_eq!(map_status("queued", None), RunStatus::Queued);
        assert_eq!(map_status("in_progress", None), RunStatus::Running);
        assert_eq!(map_status("completed", Some("success")), RunStatus::Success);
        assert_eq!(
            map_status("completed", Some("timed_out")),
            RunStatus::Failed
        );
        assert_eq!(map_status("completed", Some("failure")), RunStatus::Failed);
        assert_eq!(
            map_status("completed", Some("cancelled")),
            RunStatus::Cancelled
        );
        assert_eq!(map_status("completed", Some("skipped")), RunStatus::Skipped);
        assert_eq!(
            map_status("completed", Some("action_required")),
            RunStatus::Manual
        );
        assert_eq!(map_status("waiting", None), RunStatus::Manual);
        assert_eq!(map_status("completed", None), RunStatus::Unknown);
        assert_eq!(map_status("weird", Some("success")), RunStatus::Unknown);
    }

    #[test]
    fn a_run_is_normalized_and_its_strings_are_cleaned() {
        let body = json!({ "workflow_runs": [{
            "id": 42, "name": "CI", "status": "completed", "conclusion": "success",
            "head_branch": "main", "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
            "display_title": "fix\u{202e}evil", "actor": { "login": "octo" },
            "run_started_at": "2026-12-22T10:00:00Z", "updated_at": "2026-12-22T10:05:00Z",
            "html_url": "https://github.com/o/r/actions/runs/42",
        }, { "id": "not-a-number" }]});
        let runs = parse_runs(&body, "o/r");
        assert_eq!(runs.len(), 1, "запись без числового id пропущена");
        let run = &runs[0];
        assert_eq!(run.id, "42");
        assert_eq!(run.title, "fix?evil");
        assert_eq!(run.status, RunStatus::Success);
        assert_eq!(run.finished_at.unwrap() - run.started_at.unwrap(), 300);
        assert!(run.url.is_some());
    }

    #[test]
    fn a_foreign_link_is_dropped_and_a_running_run_has_no_end() {
        let body = json!({ "workflow_runs": [{
            "id": 1, "status": "in_progress", "html_url": "https://evil.example/x",
            "updated_at": "2026-12-22T10:05:00Z",
        }]});
        let run = &parse_runs(&body, "o/r")[0];
        assert_eq!(run.url, None);
        assert_eq!(run.finished_at, None);
    }

    #[test]
    fn a_run_from_a_foreign_fork_is_marked() {
        let body = json!({ "workflow_runs": [
            { "id": 1, "event": "push", "head_repository": { "full_name": "O/R" } },
            { "id": 2, "event": "pull_request", "head_repository": { "full_name": "evil/r" } },
            { "id": 3, "event": "pull_request" },
            { "id": 4, "event": "push" },
        ]});
        let runs = parse_runs(&body, "o/r");
        assert_eq!(runs[0].fork, None, "регистр не важен");
        assert_eq!(runs[1].fork.as_deref(), Some("evil/r"));
        assert!(runs[2].fork.is_some(), "pull_request без источника — чужой");
        assert_eq!(runs[3].fork, None);
    }

    #[test]
    fn garbage_bodies_give_nothing() {
        assert!(parse_runs(&json!(null), "o/r").is_empty());
        assert!(parse_runs(&json!({ "workflow_runs": "x" }), "o/r").is_empty());
        assert!(parse_jobs(&json!([1, 2])).is_empty());
    }

    #[test]
    fn jobs_are_parsed() {
        let body = json!({ "jobs": [{ "id": 7, "name": "build", "status": "completed", "conclusion": "failure" }]});
        let jobs = parse_jobs(&body);
        assert_eq!(jobs[0].status, RunStatus::Failed);
        assert_eq!(jobs[0].id, "7");
    }

    #[test]
    fn refusals_become_separate_problems() {
        let at = |status, remaining, reset, retry| {
            classify(
                Failure {
                    status,
                    remaining,
                    reset_at: reset,
                    retry_after: retry,
                },
                1000,
            )
        };
        assert_eq!(at(401, None, None, None), (Problem::TokenRejected, None));
        assert_eq!(at(403, Some(50), None, None), (Problem::Forbidden, None));
        assert_eq!(at(404, None, None, None), (Problem::NotFound, None));
        assert_eq!(at(500, None, None, None), (Problem::Unknown, None));
        assert_eq!(
            at(403, Some(0), Some(1500), None),
            (Problem::RateLimited, Some(1500))
        );
        assert_eq!(
            at(429, None, None, Some(30)),
            (Problem::RateLimited, Some(1030))
        );
        // Сброс в прошлом: повторять не раньше чем через секунду.
        assert_eq!(
            at(403, Some(0), Some(10), None),
            (Problem::RateLimited, Some(1001))
        );
    }

    #[test]
    fn the_address_takes_only_checked_parts() {
        assert_eq!(
            runs_url("o/r", Some("main"), Some("ci.yml")).unwrap(),
            "https://api.github.com/repos/o/r/actions/workflows/ci.yml/runs?per_page=20&branch=main"
        );
        assert!(runs_url("o/r?x=1", None, None).is_err());
        assert!(runs_url("o/r", Some("a&b=c"), None).is_err());
        assert!(runs_url("o/r", None, Some("../x")).is_err());
        let url = runs_url("o/r", None, None).unwrap();
        assert!(url.starts_with("https://api.github.com/repos/o/r/"));
    }
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    #[test]
    fn only_read_scopes_are_not_wide() {
        assert_eq!(rights_of(None), (vec![], false));
        assert_eq!(rights_of(Some("")), (vec![], false));
        assert_eq!(
            rights_of(Some("read:org, user:email")),
            (
                vec!["read:org".to_string(), "user:email".to_string()],
                false
            )
        );
        for wide in [
            "repo",
            "public_repo",
            "workflow",
            "read:org, gist",
            "unreadable",
            "weird_new",
        ] {
            assert!(rights_of(Some(wide)).1, "{wide} должен быть широким");
        }
        // Длинный список: широкий по числу, хотя бы все читающие.
        let many = (0..60)
            .map(|n| format!("read:x{n}"))
            .collect::<Vec<_>>()
            .join(",");
        let (shown, wide) = rights_of(Some(&many));
        assert!(wide && shown.len() == 40);
    }

    #[test]
    fn the_retry_time_is_clamped_to_an_hour() {
        let base = Failure {
            status: 429,
            ..Failure::default()
        };
        let at = |retry, reset| {
            classify(
                Failure {
                    retry_after: retry,
                    reset_at: reset,
                    ..base
                },
                1000,
            )
            .1
        };
        assert_eq!(at(Some(i64::MAX), None), Some(1000 + 3600));
        assert_eq!(at(None, Some(i64::MAX)), Some(1000 + 3600));
        assert_eq!(at(Some(-5), None), Some(1001));
        assert_eq!(at(None, None), Some(1060));
    }

    #[test]
    fn the_expiry_header_and_redirect_host_are_parsed() {
        assert_eq!(parse_expiry("1970-01-02 00:00:00 UTC"), Some(86_400));
        assert_eq!(parse_expiry("never"), None);
        assert_eq!(
            redirect_host("https://Evil.Example/x?sig=secret").as_deref(),
            Some("evil.example")
        );
        assert_eq!(redirect_host("not a url"), None);
    }

    #[test]
    fn a_job_detail_gives_status_and_steps() {
        let body = serde_json::json!({"status": "in_progress", "steps": [
            {"name": "Set up", "status": "completed", "conclusion": "success"},
            {"name": "Test", "status": "in_progress"}]});
        let (status, steps) = parse_job_detail(&body);
        assert_eq!(status, RunStatus::Running);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].status, RunStatus::Success);
        assert_eq!(steps[1].status, RunStatus::Running);
    }

    #[test]
    fn only_plain_https_domains_are_followed_for_logs() {
        assert!(log_url_ok(
            "https://pipelines.actions.githubusercontent.com/abc?sig=x"
        ));
        for bad in [
            "http://pipelines.actions.githubusercontent.com/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://localhost/x",
            "https://intranet/x",
            "https://user:pw@a.example/x",
            "https://a.example:8443/x",
            "ftp://a.example/x",
            "not a url",
        ] {
            assert!(!log_url_ok(bad), "{bad}");
        }
    }

    #[test]
    fn action_requests_are_built_only_from_checked_parts() {
        let (url, body) = action_request(
            "o/r",
            &Action::Start {
                workflow: "ci.yml".into(),
                branch: "main".into(),
            },
        )
        .unwrap();
        assert_eq!(
            url,
            "https://api.github.com/repos/o/r/actions/workflows/ci.yml/dispatches"
        );
        assert_eq!(body.unwrap()["ref"], "main");
        let run = |a: Action| action_request("o/r", &a).unwrap().0;
        assert!(run(Action::Rerun { run_id: "7".into() }).ends_with("/runs/7/rerun"));
        assert!(
            run(Action::RerunFailed { run_id: "7".into() }).ends_with("/runs/7/rerun-failed-jobs")
        );
        assert!(run(Action::Cancel { run_id: "7".into() }).ends_with("/runs/7/cancel"));
        for bad in ["", "7/../x", "7a", "123456789012345678901"] {
            assert!(action_request("o/r", &Action::Cancel { run_id: bad.into() }).is_err());
        }
        assert!(action_request(
            "o/r",
            &Action::Start {
                workflow: "../x".into(),
                branch: "main".into()
            }
        )
        .is_err());
        assert!(action_request(
            "o/r",
            &Action::Start {
                workflow: "ci.yml".into(),
                branch: "a b".into()
            }
        )
        .is_err());
    }

    #[test]
    fn conflict_and_unprocessable_are_their_own_reasons() {
        let f = |status| Failure {
            status,
            ..Failure::default()
        };
        assert_eq!(classify(f(409), 0).0, Problem::Conflict);
        assert_eq!(classify(f(422), 0).0, Problem::Unprocessable);
    }
}
