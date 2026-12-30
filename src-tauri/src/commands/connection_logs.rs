use crate::connection_log::{self, ConnectionLogEntry};
use crate::AppState;
use tauri::State;

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("connection_logs", e)
}

#[tauri::command]
pub async fn connection_logs_list(
    state: State<'_, AppState>,
    host_id: Option<i64>,
    limit: Option<i64>,
) -> Result<Vec<ConnectionLogEntry>, String> {
    let lim = limit.unwrap_or(100);
    match host_id {
        Some(hid) => connection_log::list_by_host(&state.db, hid, lim)
            .await
            .map_err(map_err),
        None => connection_log::list(&state.db, lim).await.map_err(map_err),
    }
}

/// Серверы, к которым человек чаще всего удачно подключался за `days` дней, по
/// убыванию. Без таких подключений сервера в ответе нет.
#[tauri::command]
pub async fn hosts_popular(
    state: State<'_, AppState>,
    days: i64,
    limit: i64,
) -> Result<Vec<i64>, String> {
    connection_log::popular(&state.db, days, limit)
        .await
        .map_err(map_err)
}

/// Файл записи, привязанный к строке истории.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRecording {
    pub name: String,
    /// Файла уже нет (его удалили): строка истории остаётся, размера нет.
    pub missing: bool,
    pub size: Option<u64>,
    pub duration_seconds: Option<f64>,
    /// Unix-секунды из заголовка записи.
    pub started_at: Option<i64>,
    /// Пишется прямо сейчас.
    pub active: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    #[serde(flatten)]
    pub entry: ConnectionLogEntry,
    pub recordings: Vec<HistoryRecording>,
}

/// История подключений хоста вместе с файлами записей (новые сверху). Одной
/// командой: окно не склеивает её со списком записей само.
#[tauri::command]
pub async fn connection_history(
    state: State<'_, AppState>,
    host_id: i64,
    limit: Option<i64>,
) -> Result<Vec<HistoryEntry>, String> {
    let entries = connection_log::list_by_host(&state.db, host_id, limit.unwrap_or(100))
        .await
        .map_err(map_err)?;
    let links = connection_log::recordings_of_host(&state.db, host_id)
        .await
        .map_err(map_err)?;
    let wanted: std::collections::HashSet<&str> = links.iter().map(|(_, n)| n.as_str()).collect();
    let dir = crate::recording::recordings_dir().map_err(map_err)?;
    let files: std::collections::HashMap<String, crate::recording::RecordingFile> =
        crate::recording::list_in_matching(&dir, |name| wanted.contains(name))
            .await
            .map_err(map_err)?
            .into_iter()
            .map(|f| (f.name.clone(), f))
            .collect();

    Ok(entries
        .into_iter()
        .map(|entry| {
            let recordings = links
                .iter()
                .filter(|(log_id, _)| *log_id == entry.id)
                .map(|(_, name)| match files.get(name) {
                    Some(f) => HistoryRecording {
                        name: name.clone(),
                        missing: false,
                        size: Some(f.size),
                        duration_seconds: f.duration_seconds,
                        started_at: f.started_at,
                        active: f.active,
                    },
                    None => HistoryRecording {
                        name: name.clone(),
                        missing: true,
                        size: None,
                        duration_seconds: None,
                        started_at: None,
                        active: false,
                    },
                })
                .collect();
            HistoryEntry { entry, recordings }
        })
        .collect())
}

/// Старые записи хоста без связи с историей: файлы, чьё имя похоже на запись
/// этого хоста (`<имя хоста>-<дата>-<время>.cast`) и которые не привязаны ни к
/// одной строке. Окно показывает их в конце истории с пометкой «без истории».
/// Хосты с одинаковым названием различить нельзя.
#[tauri::command]
pub async fn host_unlinked_recordings(
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<Vec<crate::recording::RecordingFile>, String> {
    let name: String = sqlx::query_scalar("SELECT name FROM hosts WHERE id = ?1")
        .bind(host_id)
        .fetch_optional(&state.db)
        .await
        .map_err(map_err)?
        .ok_or_else(|| crate::errors::not_found("connection_logs", "хост", host_id))?;
    let linked = connection_log::linked_names(&state.db).await.map_err(map_err)?;
    let dir = crate::recording::recordings_dir().map_err(map_err)?;
    crate::recording::list_in_matching(&dir, |file| {
        crate::recording::is_file_of_host(&name, file) && !linked.contains(file)
    })
    .await
    .map_err(map_err)
}
