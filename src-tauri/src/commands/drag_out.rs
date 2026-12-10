//! Команды подготовки файлов к перетаскиванию (#124). Правила — в
//! `crate::drag_out`.

use crate::drag_out::{
    check_limits, copy_names, drag_root, DragEnd, DragInfo, DragState, Prepared, END_EVENT, EVENT,
};
use crate::errors::codes;
use crate::AppState;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::FileType;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::warn;
use uuid::Uuid;

const CHUNK: usize = 64 * 1024;

fn emit(app: &AppHandle, info: &DragInfo) {
    if let Err(e) = app.emit(EVENT, info) {
        warn!(target: "drag", "не удалось отправить состояние: {e}");
    }
}

/// Скачать файлы сервера во временные копии. Возвращает сразу; ход и готовность
/// приходят событием `files:drag`.
#[tauri::command]
pub async fn drag_prepare(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: Uuid,
    paths: Vec<String>,
) -> Result<DragInfo, String> {
    let sftp = super::sftp::sftp_for(&state, session_id).await?;

    let mut sizes = Vec::with_capacity(paths.len());
    for path in &paths {
        // По ссылке идём: тащат содержимое. Папки и устройства не берём.
        let meta = sftp
            .metadata(path.clone())
            .await
            .map_err(|e| crate::errors::opaque("drag", format!("{path}: {e}")))?;
        if meta.file_type() != FileType::File {
            return Err(codes::DRAG_NOT_A_FILE.to_string());
        }
        sizes.push(meta.size.unwrap_or(0));
    }
    let total = check_limits(&sizes).map_err(str::to_string)?;

    let id = Uuid::new_v4();
    let dir = drag_root()
        .map_err(|e| crate::errors::opaque("drag", e))?
        .join(id.to_string());
    crate::paths::ensure_private_dir(&dir).map_err(|e| crate::errors::opaque("drag", e))?;
    let names = copy_names(&paths);
    let files: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();

    let info = DragInfo {
        id,
        state: DragState::Preparing,
        names,
        transferred: 0,
        total,
        code: None,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    state
        .drags
        .insert(Prepared {
            info: info.clone(),
            dir,
            files: files.clone(),
            cancel: cancel.clone(),
        })
        .await;

    tauri::async_runtime::spawn(async move {
        let outcome = fetch_all(&app, id, &sftp, &paths, &files, &cancel).await;
        let drags = app.state::<AppState>().drags.clone();
        match outcome {
            Ok(true) => {
                if let Some(info) = drags.update(id, |i| i.state = DragState::Ready).await {
                    emit(&app, &info);
                }
            }
            // Отменили: `discard` уже всё убрал и сообщать нечего.
            Ok(false) => {}
            Err(e) => {
                warn!(target: "drag", "подготовка {id}: {e}");
                let failed = drags
                    .update(id, |i| {
                        i.state = DragState::Failed;
                        i.code = Some(codes::DRAG_FAILED.to_string());
                    })
                    .await;
                if let Some(info) = failed {
                    emit(&app, &info);
                }
                drags.discard(id).await;
            }
        }
    });
    Ok(info)
}

/// Скачать всё. `Ok(false)` — отменили.
async fn fetch_all(
    app: &AppHandle,
    id: Uuid,
    sftp: &SftpSession,
    remote: &[String],
    local: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let drags = app.state::<AppState>().drags.clone();
    let mut done = 0u64;
    let mut last = Instant::now();
    for (from, to) in remote.iter().zip(local) {
        let mut source = crate::sftp::fast_read::open(sftp, from).await?;
        let mut target = create_private(to).await.map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let n = source.read(&mut buf).await.map_err(|e| format!("{from}: {e}"))?;
            if n == 0 {
                break;
            }
            target.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
            done += n as u64;
            if crate::transfers::should_emit(last.elapsed().as_millis(), false) {
                last = Instant::now();
                if let Some(info) = drags.update(id, |i| i.transferred = done).await {
                    emit(app, &info);
                }
            }
        }
        target.flush().await.map_err(|e| e.to_string())?;
        drop(target);
        crate::download_mark::mark_downloaded(to);
    }
    drags.update(id, |i| i.transferred = done).await;
    Ok(true)
}

/// Новый файл только для владельца. `create_new` не идёт по ссылке и не
/// переписывает существующее.
async fn create_private(path: &Path) -> std::io::Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path).await
}

/// Начать системное перетаскивание готовых копий. Звать, пока левая кнопка
/// мыши зажата. Исход приходит событием `files:drag-end`.
///
/// Пути из интерфейса не принимаются: только то, что подготовил
/// `drag_prepare`. Копии после броска остаются — получатель может читать их и
/// после того, как перетаскивание кончилось.
#[tauri::command]
pub async fn drag_start(
    window: WebviewWindow,
    state: State<'_, AppState>,
    id: Uuid,
) -> Result<(), String> {
    let files = state
        .drags
        .ready_files(id)
        .await
        .ok_or_else(|| codes::DRAG_NOT_READY.to_string())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let source = window.clone();
    window
        .run_on_main_thread(move || {
            let app = source.app_handle().clone();
            let done = Box::new(move |dropped| {
                if let Err(e) = app.emit(END_EVENT, DragEnd { id, dropped }) {
                    warn!(target: "drag", "не удалось сообщить об окончании: {e}");
                }
            });
            // Получатель ушёл — значит, и ответа никто не ждёт.
            let _ = tx.send(crate::drag_out::system::start(&source, files, done));
        })
        .map_err(|e| crate::errors::opaque("drag_start", e))?;
    rx.await
        .map_err(|e| crate::errors::opaque("drag_start", e))?
        .map_err(str::to_string)
}

/// Отменить подготовку и убрать копии.
#[tauri::command]
pub async fn drag_discard(state: State<'_, AppState>, id: Uuid) -> Result<bool, String> {
    Ok(state.drags.discard(id).await)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Копия — только для владельца, не исполняемая, и по подложенной ссылке
    /// запись не идёт (D1).
    #[tokio::test]
    async fn a_copy_is_private_and_never_follows_a_planted_link() {
        let dir = std::env::temp_dir().join(format!("darwaza-drag-file-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();

        let fresh = dir.join("copy");
        create_private(&fresh).await.unwrap();
        assert_eq!(std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777, 0o600);

        let victim = dir.join("victim");
        std::fs::write(&victim, b"important").unwrap();
        let link = dir.join("planted");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        assert!(create_private(&link).await.is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"important");
        std::fs::remove_dir_all(&dir).ok();
    }
}
