//! CI в терминале, этап 3 (#181): запуск, перезапуск и отмена.
//!
//! Действие в два шага. `ci_action_prepare` принимает только номера связи и
//! запуска, а текст подтверждения (действие, сервер, репозиторий, ветка,
//! пайплайн, у перезапуска — номер, коммит и дата) собирает ядро из своей
//! памяти. `ci_action_confirm` выполняет ровно то, что было подготовлено, и
//! один раз. Доверие агенту и «не спрашивать» на эти команды не действуют,
//! агенту они не отданы.

use super::ci::{cached_run, forget_cached, one_link, problem_code, token_for};
use crate::ci::github::{Action, Client};
use crate::ci::model::RunStatus;
use crate::errors::codes;
use crate::AppState;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::State;
use uuid::Uuid;

/// Сколько подтверждение живёт: окно открыто и человек читает текст.
const TTL: Duration = Duration::from_secs(120);
/// Сколько неподтверждённых действий держим одновременно.
const MAX_PENDING: usize = 8;

struct Pending {
    link_id: i64,
    action: Action,
    created: Instant,
}

fn pending() -> &'static Mutex<HashMap<String, Pending>> {
    static PENDING: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Может ли токен связи запускать сборки.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionsState {
    /// `yes` — право есть; `no` — токен только читает; `unknown` — тонкий
    /// токен, сервис права не сообщает: узнаем по первому ответу.
    pub write: &'static str,
    /// У связи заданы ветка и workflow: без них запускать нечего.
    pub can_start: bool,
    /// `noToken` или `readOnly`, когда `write` = `no`.
    pub reason: Option<&'static str>,
}

/// Право записи по правам токена, как их называет GitHub.
pub fn write_of(rights: &[String]) -> &'static str {
    if rights.is_empty() {
        "unknown"
    } else if rights.iter().any(|r| r == "repo" || r == "public_repo") {
        "yes"
    } else {
        "no"
    }
}

async fn state_of(state: &AppState, link: &super::ci::CiLink) -> ActionsState {
    let can_start = link.workflow.is_some() && link.branch.is_some();
    let Some(token_id) = link.token_id else {
        return ActionsState {
            write: "no",
            can_start,
            reason: Some("noToken"),
        };
    };
    let rights: Option<String> = sqlx::query_scalar("SELECT rights FROM ci_tokens WHERE id = ?1")
        .bind(token_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let rights: Vec<String> = rights
        .and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default();
    let write = write_of(&rights);
    ActionsState {
        write,
        can_start,
        reason: (write == "no").then_some("readOnly"),
    }
}

#[tauri::command]
pub async fn ci_actions_state(
    state: State<'_, AppState>,
    link_id: i64,
) -> Result<ActionsState, String> {
    let link = one_link(&state.db, link_id).await?;
    Ok(state_of(&state, &link).await)
}

/// Сведения о запуске для окна подтверждения (у перезапуска и отмены).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBrief {
    pub number: Option<i64>,
    pub id: String,
    pub sha: String,
    pub started_at: Option<i64>,
    /// Запуск из чужого форка (`owner/name`): окно покажет это в подтверждении.
    pub fork: Option<String>,
}

/// Текст подтверждения: всё собрано ядром.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    pub action_id: String,
    /// `start`, `rerun`, `rerunFailed`, `cancel`.
    pub kind: &'static str,
    /// Название сервера (хоста) в приложении.
    pub host: String,
    pub repo: String,
    pub branch: Option<String>,
    /// Название пайплайна: у запуска — его имя, у старта — файл workflow.
    pub pipeline: Option<String>,
    pub run: Option<RunBrief>,
}

fn is_finished(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Success | RunStatus::Failed | RunStatus::Cancelled | RunStatus::Skipped
    )
}

/// Подходит ли действие состоянию запуска.
pub fn fits(kind: &str, status: RunStatus) -> bool {
    match kind {
        "rerun" => is_finished(status),
        "rerunFailed" => matches!(status, RunStatus::Failed | RunStatus::Cancelled),
        "cancel" => matches!(
            status,
            RunStatus::Queued | RunStatus::Running | RunStatus::Manual
        ),
        _ => false,
    }
}

#[tauri::command]
pub async fn ci_action_prepare(
    state: State<'_, AppState>,
    link_id: i64,
    kind: String,
    run_id: Option<String>,
) -> Result<Confirmation, String> {
    let link = one_link(&state.db, link_id).await?;
    let actions = state_of(&state, &link).await;
    if link.token_id.is_none() {
        return Err(codes::CI_TOKEN_REJECTED.to_string());
    }
    if actions.write == "no" {
        return Err(codes::CI_NEEDS_WRITE.to_string());
    }

    let (kind, action, branch, pipeline, run) = match kind.as_str() {
        "start" => {
            let (Some(workflow), Some(branch)) = (link.workflow.clone(), link.branch.clone())
            else {
                return Err(codes::CI_NEEDS_WORKFLOW.to_string());
            };
            (
                "start",
                Action::Start {
                    workflow: workflow.clone(),
                    branch: branch.clone(),
                },
                Some(branch),
                Some(workflow),
                None,
            )
        }
        other @ ("rerun" | "rerunFailed" | "cancel") => {
            let run_id = run_id.ok_or_else(|| codes::CI_BAD_INPUT.to_string())?;
            // Сведения о запуске — из памяти ядра, а не из того, что прислало окно.
            let run = cached_run(link_id, &run_id)
                .ok_or_else(|| crate::errors::not_found("ci", "запуск", link_id))?;
            if !fits(other, run.status) {
                return Err(codes::CI_CONFLICT.to_string());
            }
            let (kind, action) = match other {
                "rerun" => (
                    "rerun",
                    Action::Rerun {
                        run_id: run.id.clone(),
                    },
                ),
                "rerunFailed" => (
                    "rerunFailed",
                    Action::RerunFailed {
                        run_id: run.id.clone(),
                    },
                ),
                _ => (
                    "cancel",
                    Action::Cancel {
                        run_id: run.id.clone(),
                    },
                ),
            };
            let brief = RunBrief {
                number: run.number,
                id: run.id.clone(),
                sha: run.sha.chars().take(12).collect(),
                started_at: run.started_at,
                fork: run.fork.clone(),
            };
            (kind, action, Some(run.branch), Some(run.name), Some(brief))
        }
        _ => return Err(codes::CI_BAD_INPUT.to_string()),
    };

    let host: String = sqlx::query_scalar("SELECT name FROM hosts WHERE id = ?1")
        .bind(link.host_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| crate::errors::opaque("ci", e))?
        .unwrap_or_default();

    let action_id = Uuid::new_v4().to_string();
    let mut map = pending()
        .lock()
        .map_err(|_| codes::UNEXPECTED.to_string())?;
    map.retain(|_, p| p.created.elapsed() < TTL);
    if map.len() >= MAX_PENDING {
        // Самое старое уступает место новому.
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, p)| p.created)
            .map(|(id, _)| id.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(
        action_id.clone(),
        Pending {
            link_id,
            action,
            created: Instant::now(),
        },
    );
    Ok(Confirmation {
        action_id,
        kind,
        host,
        repo: link.repo,
        branch,
        pipeline,
        run,
    })
}

/// Выполнить подготовленное действие. Один раз: повтор по тому же номеру — отказ.
#[tauri::command]
pub async fn ci_action_confirm(
    state: State<'_, AppState>,
    action_id: String,
) -> Result<(), String> {
    let taken = pending()
        .lock()
        .map_err(|_| codes::UNEXPECTED.to_string())?
        .remove(&action_id);
    let Some(taken) = taken.filter(|p| p.created.elapsed() < TTL) else {
        return Err(codes::CI_ACTION_EXPIRED.to_string());
    };
    let link = one_link(&state.db, taken.link_id).await?;
    let token_id = link
        .token_id
        .ok_or_else(|| codes::CI_TOKEN_REJECTED.to_string())?;
    if state_of(&state, &link).await.write == "no" {
        return Err(codes::CI_NEEDS_WRITE.to_string());
    }
    let token = token_for(&state, token_id, &link.provider)
        .await
        .map_err(|p| problem_code(p).to_string())?;
    let client = Client::new().map_err(|e| crate::errors::opaque("ci", e))?;
    // В журнал — только то, что действие было и по какой связи: без имён.
    tracing::info!(target: "ci", "действие по связи {}", link.id);
    match client.act(&token, &link.repo, &taken.action).await {
        Ok(Ok(())) => {
            // Список запусков устарел: следующий опрос спрашивает без ETag.
            forget_cached(link.id);
            Ok(())
        }
        Ok(Err(refused)) => Err(problem_code(refused.problem).to_string()),
        Err(_) => Err(codes::CI_BAD_INPUT.to_string()),
    }
}

/// Человек закрыл окно подтверждения.
#[tauri::command]
pub async fn ci_action_dismiss(action_id: String) -> Result<(), String> {
    if let Ok(mut map) = pending().lock() {
        map.remove(&action_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_comes_from_the_rights_the_service_reports() {
        let r = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(write_of(&[]), "unknown");
        assert_eq!(write_of(&r(&["repo", "read:org"])), "yes");
        assert_eq!(write_of(&r(&["public_repo"])), "yes");
        assert_eq!(write_of(&r(&["read:org", "user:email"])), "no");
    }

    #[test]
    fn an_action_fits_only_its_state() {
        assert!(fits("cancel", RunStatus::Running));
        assert!(!fits("cancel", RunStatus::Success));
        assert!(fits("rerun", RunStatus::Success));
        assert!(!fits("rerun", RunStatus::Running));
        assert!(fits("rerunFailed", RunStatus::Failed));
        assert!(!fits("rerunFailed", RunStatus::Success));
        assert!(!fits("start", RunStatus::Success));
    }
}
