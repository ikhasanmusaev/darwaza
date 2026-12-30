//! Команды записи сессий (#144).

use crate::recording::{self, RecordingChunk, RecordingFile};
use crate::ssh::session::SessionCmd;
use crate::AppState;
use tauri::State;
use tokio::sync::oneshot;
use uuid::Uuid;

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("recordings", e)
}

/// Начать запись активной сессии. Возвращает путь к файлу.
#[tauri::command]
pub async fn session_recording_start(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<String, String> {
    let (tx, rx) = oneshot::channel();
    state
        .ssh
        .send_cmd(session_id, SessionCmd::StartRecording { responder: tx })
        .await?;
    rx.await
        .map_err(|_| format!("сессия {session_id} закрылась при старте записи"))?
}

/// Остановить запись. Возвращает путь к закрытому файлу.
#[tauri::command]
pub async fn session_recording_stop(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<String, String> {
    let (tx, rx) = oneshot::channel();
    state
        .ssh
        .send_cmd(session_id, SessionCmd::StopRecording { responder: tx })
        .await?;
    rx.await
        .map_err(|_| format!("сессия {session_id} закрылась при остановке записи"))?
}

#[tauri::command]
pub async fn recordings_list() -> Result<Vec<RecordingFile>, String> {
    recording::list().await.map_err(map_err)
}

#[tauri::command]
pub async fn recordings_remove(name: String) -> Result<(), String> {
    recording::remove_named(&name).await.map_err(map_err)
}

/// Прочитать кусок записи для проигрывателя по **имени файла** из списка
/// записей (без каталогов, `..` и ссылок). `offset` — байт, с которого читать;
/// первый вызов с нуля, дальше — `nextOffset` из ответа. Кусок не больше
/// 512 КиБ; строка длиннее куска отдаётся целиком, но не длиннее 8 МиБ.
#[tauri::command]
pub async fn recording_read(
    name: String,
    offset: u64,
    max_bytes: Option<u64>,
) -> Result<RecordingChunk, String> {
    recording::read_named(&name, offset, max_bytes.unwrap_or(recording::CHUNK_MAX))
        .await
        .map_err(map_err)
}

/// Идущие записи: окно узнаёт при запуске, какие сессии пишутся (в том числе
/// автозаписью, которую начало ядро, а не кнопка).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRecording {
    pub session_id: Uuid,
    pub path: String,
    pub name: String,
}

#[tauri::command]
pub async fn recordings_active() -> Result<Vec<ActiveRecording>, String> {
    Ok(recording::running_sessions()
        .into_iter()
        .map(|(session_id, path, name)| ActiveRecording { session_id, path, name })
        .collect())
}

/// Сколько занимает вся папка записей, байт. Записи сами не удаляются, и
/// человеку показывают, сколько места они съели.
#[tauri::command]
pub async fn recordings_total_size() -> Result<u64, String> {
    recording::total_size().await.map_err(map_err)
}

/// Каталог с записями — чтобы UI мог показать его пользователю.
#[tauri::command]
pub async fn recordings_dir() -> Result<String, String> {
    recording::recordings_dir()
        .map(|p| p.to_string_lossy().to_string())
        .map_err(map_err)
}
