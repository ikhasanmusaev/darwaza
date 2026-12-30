//! Просмотр журналов из настроек.
//!
//! Ошибки обещают «подробности записаны в журнал», а действия помощника пишутся
//! ради доверия (#204). И то и другое бесполезно, если человеку негде это увидеть.

use crate::AppState;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqlitePool};
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("logs", e)
}

#[derive(Debug, Clone, FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLogEntry {
    pub id: i64,
    pub at: DateTime<Utc>,
    pub host: Option<String>,
    pub action: String,
    pub detail: Option<String>,
    pub outcome: String,
    pub exit_code: Option<i64>,
    pub note: Option<String>,
}

/// Последние действия по всем хостам, новые сверху. Порядок по `id`: время
/// пишется с точностью до секунды. `after_id` — только записи новее этого
/// номера, `action` — только этого вида (например, `trusted`).
async fn agent_log_recent(
    pool: &SqlitePool,
    limit: i64,
    after_id: Option<i64>,
    action: Option<&str>,
) -> Result<Vec<AgentLogEntry>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, at, host, action, detail, outcome, exit_code, note FROM agent_log \
         WHERE id > ?1 AND (?2 IS NULL OR action = ?2) \
         ORDER BY id DESC LIMIT ?3",
    )
    .bind(after_id.unwrap_or(0))
    .bind(action)
    .bind(limit)
    .fetch_all(pool)
    .await
}

#[tauri::command]
pub async fn agent_log_list(
    state: State<'_, AppState>,
    limit: Option<i64>,
    after_id: Option<i64>,
    action: Option<String>,
) -> Result<Vec<AgentLogEntry>, String> {
    agent_log_recent(
        &state.db,
        limit.unwrap_or(200).clamp(1, 1000),
        after_id,
        action.as_deref(),
    )
    .await
    .map_err(map_err)
}

// ────────────────────────────────────────────────────────────────────
// Планы, прошедшие без вопроса («доверие на время»)
// ────────────────────────────────────────────────────────────────────

/// Ключ отметки «просмотрено» в `settings`: номер записи журнала.
const UNATTENDED_SEEN_KEY: &str = "agent.unattended_seen_id";
/// Событие для окон: сводка изменилась (появилась запись или сдвинута отметка).
pub const UNATTENDED_CHANGED_EVENT: &str = "agent://unattended_changed";
/// Вид записи журнала о плане, прошедшем без вопроса. Его же пишет агент
/// (`agent::tools`), поэтому одно слово на двоих.
pub const TRUSTED_ACTION: &str = "trusted";
/// Сколько имён серверов уходит в сводку.
const UNATTENDED_HOSTS_MAX: i64 = 50;

/// Сводка по записям `trusted`, которые человек ещё не просмотрел.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnattendedSummary {
    pub count: i64,
    /// Время самой старой непросмотренной записи.
    pub since: Option<DateTime<Utc>>,
    /// Имена хостов как в журнале, без повторов, от последнего к первому.
    pub hosts: Vec<String>,
    /// Отметка «просмотрено»: записи с `id` больше неё непросмотрены.
    pub after_id: i64,
}

async fn unattended_seen(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    Ok(sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(UNATTENDED_SEEN_KEY)
        .fetch_optional(pool)
        .await?
        .and_then(|v: String| v.parse().ok())
        .unwrap_or(0))
}

pub(crate) async fn unattended_summary(pool: &SqlitePool) -> Result<UnattendedSummary, sqlx::Error> {
    let after_id = unattended_seen(pool).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agent_log WHERE action = ?1 AND id > ?2",
    )
    .bind(TRUSTED_ACTION)
    .bind(after_id)
    .fetch_one(pool)
    .await?;
    let since: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT at FROM agent_log WHERE action = ?1 AND id > ?2 ORDER BY id ASC LIMIT 1",
    )
    .bind(TRUSTED_ACTION)
    .bind(after_id)
    .fetch_optional(pool)
    .await?;
    let hosts: Vec<String> = sqlx::query_scalar(
        "SELECT host FROM agent_log WHERE action = ?1 AND id > ?2 AND host IS NOT NULL \
         GROUP BY host ORDER BY MAX(id) DESC LIMIT ?3",
    )
    .bind(TRUSTED_ACTION)
    .bind(after_id)
    .bind(UNATTENDED_HOSTS_MAX)
    .fetch_all(pool)
    .await?;
    Ok(UnattendedSummary { count, since, hosts, after_id })
}

/// Непросмотренные записи `trusted` от отметки вперёд (старые первыми), чтобы
/// окно показало начало и отметило ровно то, что показало.
async fn unattended_entries(
    pool: &SqlitePool,
    limit: i64,
) -> Result<Vec<AgentLogEntry>, sqlx::Error> {
    let after_id = unattended_seen(pool).await?;
    sqlx::query_as(
        "SELECT id, at, host, action, detail, outcome, exit_code, note FROM agent_log \
         WHERE action = ?1 AND id > ?2 ORDER BY id ASC LIMIT ?3",
    )
    .bind(TRUSTED_ACTION)
    .bind(after_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Сдвинуть отметку на `up_to_id`: не назад и не дальше самой новой записи.
/// Одним запросом: два одновременных вызова не могут сдвинуть её назад.
async fn mark_unattended_seen(pool: &SqlitePool, up_to_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO settings (key, value) \
         SELECT ?1, CAST(MIN(?2, COALESCE(MAX(id), 0)) AS TEXT) FROM agent_log WHERE true \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value \
         WHERE CAST(excluded.value AS INTEGER) > CAST(settings.value AS INTEGER)",
    )
    .bind(UNATTENDED_SEEN_KEY)
    .bind(up_to_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Сообщить окнам о новой сводке. Ошибка не мешает делу: счётчик перечитается.
pub(crate) async fn announce_unattended(app: &AppHandle, pool: &SqlitePool) {
    use tauri::Emitter;
    match unattended_summary(pool).await {
        Ok(summary) => {
            if let Err(e) = app.emit(UNATTENDED_CHANGED_EVENT, &summary) {
                tracing::warn!(target: "agent", "сводка «без вопроса» не доставлена окну: {e}");
            }
        }
        Err(e) => tracing::warn!(target: "agent", "сводка «без вопроса» не прочитана: {e}"),
    }
}

#[tauri::command]
pub async fn agent_unattended_summary(
    state: State<'_, AppState>,
) -> Result<UnattendedSummary, String> {
    unattended_summary(&state.db).await.map_err(map_err)
}

/// Непросмотренные записи «без вопроса», от отметки вперёд: сначала старые.
#[tauri::command]
pub async fn agent_unattended_list(
    state: State<'_, AppState>,
    limit: Option<i64>,
) -> Result<Vec<AgentLogEntry>, String> {
    unattended_entries(&state.db, limit.unwrap_or(200).clamp(1, 1000))
        .await
        .map_err(map_err)
}

/// Отметить просмотренным всё до `up_to_id` включительно — то, что окно
/// показало. Только окно, по действию человека: в списке инструментов агента
/// (MCP) этой команды нет, а время, конец доверия и сам агент счётчик не
/// сбрасывают. Назад отметка не двигается, дальше самой новой записи — тоже.
#[tauri::command]
pub async fn agent_unattended_mark_seen(
    app: AppHandle,
    state: State<'_, AppState>,
    up_to_id: i64,
) -> Result<UnattendedSummary, String> {
    mark_unattended_seen(&state.db, up_to_id).await.map_err(map_err)?;
    let summary = unattended_summary(&state.db).await.map_err(map_err)?;
    // Второе окно или другой экран обнуляют счётчик без перечитывания.
    use tauri::Emitter;
    if let Err(e) = app.emit(UNATTENDED_CHANGED_EVENT, &summary) {
        tracing::warn!(target: "agent", "сводка «без вопроса» не доставлена окну: {e}");
    }
    Ok(summary)
}

#[tauri::command]
pub async fn logs_dir() -> Result<String, String> {
    crate::log_dir()
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| map_err("каталог журналов недоступен"))
}

/// Путь берётся здесь, а не с фронтенда: команда открывает только этот каталог.
#[tauri::command]
pub async fn logs_open_dir(app: AppHandle) -> Result<(), String> {
    let dir = crate::log_dir().ok_or_else(|| map_err("каталог журналов недоступен"))?;
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(map_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    /// Отказы видны наравне с выполненным, свежее сверху, лимит режет старое.
    #[tokio::test]
    async fn newest_first_refusals_included_and_limit_drops_oldest() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");

        for (action, outcome) in [("run", "ok"), ("read", "failed"), ("run", "refused")] {
            sqlx::query(
                "INSERT INTO agent_log (host, action, detail, outcome) VALUES ('db', ?1, 'x', ?2)",
            )
            .bind(action)
            .bind(outcome)
            .execute(&pool)
            .await
            .expect("запись");
        }

        let rows = agent_log_recent(&pool, 2, None, None).await.expect("чтение");
        let outcomes: Vec<_> = rows.iter().map(|r| r.outcome.as_str()).collect();
        assert_eq!(outcomes, ["refused", "failed"]);
    }

    async fn pool_with_log() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");
        pool
    }

    async fn put(pool: &SqlitePool, host: &str, action: &str) {
        sqlx::query("INSERT INTO agent_log (host, action, detail, outcome) VALUES (?1, ?2, 'x', 'ok')")
            .bind(host)
            .bind(action)
            .execute(pool)
            .await
            .expect("запись");
    }

    #[tokio::test]
    async fn the_list_can_be_cut_by_action_and_by_id() {
        let pool = pool_with_log().await;
        for (host, action) in [("a", "run"), ("a", "trusted"), ("b", "trusted")] {
            put(&pool, host, action).await;
        }
        let trusted = agent_log_recent(&pool, 10, None, Some("trusted")).await.unwrap();
        assert_eq!(trusted.len(), 2);
        let newer = agent_log_recent(&pool, 10, Some(2), None).await.unwrap();
        assert_eq!(newer.len(), 1);
        assert_eq!(newer[0].host.as_deref(), Some("b"));
    }

    #[tokio::test]
    async fn the_summary_counts_only_unseen_trusted_entries_latest_host_first() {
        let pool = pool_with_log().await;
        for (host, action) in [("a", TRUSTED_ACTION), ("b", "run"), ("b", "trusted"), ("a", TRUSTED_ACTION)] {
            put(&pool, host, action).await;
        }
        let s = unattended_summary(&pool).await.unwrap();
        assert_eq!((s.count, s.after_id), (3, 0));
        assert_eq!(s.hosts, ["a", "b"]);
        assert!(s.since.is_some());

        // Отметка переживает перечитывание из базы; новое после неё считается заново.
        sqlx::query("INSERT INTO settings (key, value) VALUES (?1, '3')")
            .bind(UNATTENDED_SEEN_KEY)
            .execute(&pool)
            .await
            .unwrap();
        let s = unattended_summary(&pool).await.unwrap();
        assert_eq!((s.count, s.after_id), (1, 3));
        assert_eq!(s.hosts, ["a"]);
    }

    #[tokio::test]
    async fn the_mark_moves_only_forward_and_not_past_the_newest_entry() {
        let pool = pool_with_log().await;
        for _ in 0..3 {
            put(&pool, "a", TRUSTED_ACTION).await;
        }
        mark_unattended_seen(&pool, 2).await.unwrap();
        let s = unattended_summary(&pool).await.unwrap();
        assert_eq!((s.count, s.after_id), (1, 2));
        // Назад не двигается.
        mark_unattended_seen(&pool, 1).await.unwrap();
        assert_eq!(unattended_summary(&pool).await.unwrap().after_id, 2);
        // Дальше самой новой записи тоже.
        mark_unattended_seen(&pool, 99).await.unwrap();
        let s = unattended_summary(&pool).await.unwrap();
        assert_eq!((s.count, s.after_id), (0, 3));
        // То, что пришло после отметки, считается заново.
        put(&pool, "b", TRUSTED_ACTION).await;
        assert_eq!(unattended_summary(&pool).await.unwrap().count, 1);
    }

    #[tokio::test]
    async fn the_unseen_list_goes_from_the_mark_forward_oldest_first() {
        let pool = pool_with_log().await;
        for host in ["a", "b", "c"] {
            put(&pool, host, TRUSTED_ACTION).await;
        }
        put(&pool, "x", "run").await;
        mark_unattended_seen(&pool, 1).await.unwrap();
        let rows = unattended_entries(&pool, 10).await.unwrap();
        let hosts: Vec<_> = rows.iter().map(|r| r.host.as_deref().unwrap()).collect();
        assert_eq!(hosts, ["b", "c"]);
        assert_eq!(unattended_entries(&pool, 1).await.unwrap().len(), 1);
    }
}

