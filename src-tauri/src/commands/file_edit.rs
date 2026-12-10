//! Правка файла сервера в своём редакторе (#132): команды и фоновое слежение.
//! Правила и причины — в `crate::file_edit`.

use crate::agent::transfer as xfer;
use crate::errors::codes;
use crate::file_edit::{
    edit_root, remote_changed, safe_file_name, ActiveEdit, EditInfo, EditState, RemoteStamp,
    SaveWatch, Stamp, EVENT, MAX_EDIT_BYTES, POLL_EVERY,
};
use crate::AppState;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::FileType;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;

fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("file_edit", e)
}

fn emit(app: &AppHandle, info: &EditInfo) {
    if let Err(e) = app.emit(EVENT, info) {
        warn!(target: "file_edit", "не удалось отправить состояние: {e}");
    }
}

async fn set_state(app: &AppHandle, id: Uuid, state: EditState, code: Option<&'static str>) {
    let manager = app.state::<AppState>().edits.clone();
    if let Some(info) = manager.set_state(id, state, code).await {
        emit(app, &info);
    }
}

async fn remote_stamp(sftp: &SftpSession, path: &str) -> Result<RemoteStamp, String> {
    let meta = sftp
        .metadata(path.to_string())
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    if meta.file_type() == FileType::Dir {
        return Err(format!("{path}: это папка"));
    }
    Ok(RemoteStamp {
        size: meta.size.unwrap_or(0),
        modified: meta.mtime,
    })
}

/// Если путь — символическая ссылка, править её цель (ревью 2026-12-04, E3).
///
/// Загрузка назад кладёт на место файла новый. По пути ссылки это заменило бы
/// саму ссылку обычным файлом: `sites-enabled/x` перестал бы указывать на
/// `sites-available/x`, а файл, который человек думал править, остался бы
/// прежним. Путь возвращается настоящий — его и видно в интерфейсе.
async fn link_target(sftp: &SftpSession, path: String) -> Result<String, String> {
    let meta = sftp
        .symlink_metadata(path.clone())
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    if meta.file_type() != FileType::Symlink {
        return Ok(path);
    }
    sftp.canonicalize(path.clone())
        .await
        .map_err(|e| format!("{path}: куда ведёт ссылка, не выяснить: {e}"))
}

fn sha256_of(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().into())
}

/// Скачать файл во временную копию и открыть его в программе по умолчанию.
/// Дальше правки уходят на сервер сами; состояние приходит событием `files:edit`.
#[tauri::command]
pub async fn sftp_edit_open(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: Uuid,
    remote_path: String,
) -> Result<EditInfo, String> {
    let sftp = super::sftp::sftp_for(&state, session_id).await?;
    let remote_path = link_target(&sftp, remote_path).await.map_err(map_err)?;
    let base = remote_stamp(&sftp, &remote_path).await.map_err(map_err)?;
    if base.size > MAX_EDIT_BYTES {
        return Err(map_err(format!(
            "{remote_path}: файл {} слишком велик для правки",
            xfer::human_size(base.size)
        )));
    }

    let id = Uuid::new_v4();
    let dir: PathBuf = edit_root().map_err(map_err)?.join(id.to_string());
    crate::paths::ensure_private_dir(&dir).map_err(map_err)?;
    let local = dir.join(safe_file_name(&remote_path));

    if let Err(e) = xfer::download(&sftp, &remote_path, &local).await {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(map_err(e));
    }
    let Some(stamp) = Stamp::of(&local) else {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(map_err("копия не создалась"));
    };
    let hash = sha256_of(&local).map_err(map_err)?;

    if let Err(e) = app.opener().open_path(local.to_string_lossy(), None::<&str>) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(map_err(e));
    }

    let info = EditInfo {
        id,
        session_id,
        remote_path: remote_path.clone(),
        local_path: local.to_string_lossy().to_string(),
        state: EditState::Watching,
        code: None,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel(4);
    state
        .edits
        .insert(ActiveEdit {
            info: info.clone(),
            dir,
            cancel: cancel.clone(),
            resolve: tx,
        })
        .await;
    info!(target: "file_edit", "правка {id}: {remote_path}");

    tauri::async_runtime::spawn(watch(
        app,
        Job {
            id,
            session_id,
            remote: remote_path,
            local,
            base,
            stamp,
            hash,
        },
        cancel,
        rx,
    ));
    Ok(info)
}

struct Job {
    id: Uuid,
    session_id: Uuid,
    remote: String,
    local: PathBuf,
    base: RemoteStamp,
    stamp: Stamp,
    hash: [u8; 32],
}

/// Чем кончилась попытка отправить сохранение.
enum Pushed {
    Sent,
    /// Человек сказал «не отправлять».
    Declined,
    /// Правку закрыли, пока ждали ответа: сообщать уже некому.
    Cancelled,
}

/// Сохранение: сверить сервер, отправить, вернуть права, запомнить новое состояние.
async fn push(
    app: &AppHandle,
    sftp: &SftpSession,
    job: &mut Job,
    cancel: &AtomicBool,
    resolve: &mut mpsc::Receiver<bool>,
) -> Result<Pushed, String> {
    let now = remote_stamp(sftp, &job.remote).await?;
    if remote_changed(job.base, now) {
        set_state(app, job.id, EditState::Conflict, Some(codes::EDIT_REMOTE_CHANGED)).await;
        // Ждём ответа человека; правку могут и закрыть.
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Ok(Pushed::Cancelled);
            }
            match tokio::time::timeout(Duration::from_millis(300), resolve.recv()).await {
                Ok(Some(true)) => break,
                Ok(Some(false)) => return Ok(Pushed::Declined),
                Ok(None) => return Ok(Pushed::Cancelled),
                Err(_) => continue,
            }
        }
    }

    set_state(app, job.id, EditState::Uploading, None).await;
    // Права прежнего файла `upload` ставит сам: новый файл рождается с ними
    // (ревью 2026-12-04, E2), а не получает их после записи.
    xfer::upload(sftp, &job.local, &job.remote).await?;
    job.base = remote_stamp(sftp, &job.remote).await?;
    Ok(Pushed::Sent)
}

async fn watch(
    app: AppHandle,
    mut job: Job,
    cancel: Arc<AtomicBool>,
    mut resolve: mpsc::Receiver<bool>,
) {
    let mut tracker = SaveWatch::new(job.stamp, Instant::now());
    loop {
        tokio::time::sleep(POLL_EVERY).await;
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        // В момент сохранения файл может на миг исчезнуть (запись через переименование).
        let Some(current) = Stamp::of(&job.local) else {
            continue;
        };
        if !tracker.poll(Instant::now(), current) {
            continue;
        }

        // Время изменилось, а содержимое то же — отправлять нечего.
        let hash = match sha256_of(&job.local) {
            Ok(h) => h,
            Err(_) => continue,
        };
        if hash == job.hash {
            tracker.mark_sent(current);
            continue;
        }

        let state = app.state::<AppState>();
        let Some(sftp) = state.ssh.get_sftp(job.session_id).await else {
            set_state(&app, job.id, EditState::Stopped, Some(codes::EDIT_SESSION_CLOSED)).await;
            return;
        };

        match push(&app, &sftp, &mut job, &cancel, &mut resolve).await {
            Ok(Pushed::Sent) => {
                job.hash = hash;
                tracker.mark_sent(current);
                set_state(&app, job.id, EditState::Saved, None).await;
            }
            // Не пишем: человек отказался. Копия остаётся на диске, пока
            // правку не закроют.
            Ok(Pushed::Declined) => {
                set_state(&app, job.id, EditState::Declined, None).await;
                return;
            }
            Ok(Pushed::Cancelled) => return,
            Err(e) => {
                // Подробности — в журнал; окну нужен код. Следующее сохранение
                // попробует снова.
                warn!(target: "file_edit", "правка {}: {e}", job.id);
                tracker.mark_sent(current);
                set_state(&app, job.id, EditState::Error, Some(codes::EDIT_UPLOAD_FAILED)).await;
            }
        }
    }
}

/// Ответ на конфликт: `overwrite` — записать поверх файла на сервере; иначе правка не отправляется.
#[tauri::command]
pub async fn sftp_edit_resolve(
    state: State<'_, AppState>,
    id: Uuid,
    overwrite: bool,
) -> Result<bool, String> {
    Ok(state.edits.resolve(id, overwrite).await)
}

/// Закончить правку: слежение останавливается, временная копия удаляется.
#[tauri::command]
pub async fn sftp_edit_stop(state: State<'_, AppState>, id: Uuid) -> Result<bool, String> {
    Ok(state.edits.stop(id).await)
}

/// Идущие правки — чтобы интерфейс после перезагрузки окна показал их снова.
#[tauri::command]
pub async fn sftp_edit_list(state: State<'_, AppState>) -> Result<Vec<EditInfo>, String> {
    Ok(state.edits.list().await)
}
