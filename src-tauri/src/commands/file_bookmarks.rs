//! Закладки папок в панелях SFTP (#135). Логика — в `crate::file_bookmarks`.

use crate::file_bookmarks::{self, FileBookmark};
use crate::AppState;
use tauri::State;

/// Закладки хоста; `host_id = null` — закладки этого компьютера.
#[tauri::command]
pub async fn file_bookmarks_list(
    state: State<'_, AppState>,
    host_id: Option<i64>,
) -> Result<Vec<FileBookmark>, String> {
    file_bookmarks::list(&state.db, host_id).await
}

/// Добавить. Тот же путь у того же хоста возвращает существующую запись.
#[tauri::command]
pub async fn file_bookmarks_add(
    state: State<'_, AppState>,
    host_id: Option<i64>,
    path: String,
    label: Option<String>,
) -> Result<FileBookmark, String> {
    file_bookmarks::add(&state.db, host_id, &path, label).await
}

#[tauri::command]
pub async fn file_bookmarks_remove(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    file_bookmarks::remove(&state.db, id).await
}

#[tauri::command]
pub async fn file_bookmarks_rename(
    state: State<'_, AppState>,
    id: i64,
    label: Option<String>,
) -> Result<FileBookmark, String> {
    file_bookmarks::rename(&state.db, id, label).await
}
