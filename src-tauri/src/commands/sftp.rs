//! SFTP-команды поверх активной SSH-сессии (#120, #123).
//!
//! Подсистема поднимается лениво — при первой файловой операции — и дальше
//! живёт в `SshManager` до конца сессии.

use crate::sftp::{join_path, parent_path, sort_entries, SftpEntry};
use crate::ssh::session::SessionCmd;
use crate::AppState;
use base64::Engine;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use std::sync::Arc;
use tauri::State;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tracing::{info, warn};
use uuid::Uuid;

/// Сколько байт за раз гоняем при загрузке/скачивании.
/// 32 КиБ — компромисс: заметно быстрее мелких чтений и не раздувает память
/// при параллельных передачах.
const TRANSFER_CHUNK: usize = 32 * 1024;

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("sftp", e)
}

/// Сессии уже нет или она закрылась, пока открывался SFTP.
fn session_closed(e: impl std::fmt::Display) -> String {
    crate::errors::invalid(
        "sftp",
        format!("сессия закрыта: {e}"),
        crate::errors::codes::SFTP_SESSION_CLOSED,
    )
}

/// Получить SFTP-подсистему сессии, открыв её при первом обращении.
pub(crate) async fn sftp_for(
    state: &AppState,
    session_id: Uuid,
) -> Result<Arc<SftpSession>, String> {
    if let Some(existing) = state.ssh.get_sftp(session_id).await {
        return Ok(existing);
    }

    let (tx, rx) = oneshot::channel();
    state
        .ssh
        .send_cmd(session_id, SessionCmd::OpenSftp { responder: tx })
        .await
        .map_err(session_closed)?;

    let channel = rx.await.map_err(session_closed)??;

    let sftp = SftpSession::new_with_config(channel.into_stream(), crate::sftp::session_config())
        .await
        .map_err(|e| format!("sftp handshake failed: {e}"))?;
    info!(target: "sftp", "session {session_id}: sftp subsystem ready");

    Ok(state.ssh.put_sftp(session_id, Arc::new(sftp)).await)
}

/// Домашняя директория пользователя на сервере — точка входа файлового браузера.
#[tauri::command]
pub async fn sftp_home(state: State<'_, AppState>, session_id: Uuid) -> Result<String, String> {
    let sftp = sftp_for(&state, session_id).await?;
    sftp.canonicalize(".").await.map_err(map_err)
}

/// Список папки и сколько записей из него скрыто (недопустимые имена).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpListing {
    pub entries: Vec<SftpEntry>,
    /// Записей, которых нет в `entries`: сервер прислал имя, с которым действие
    /// над записью пошло бы по чужому пути.
    pub hidden: usize,
}

async fn list_visible(
    state: &AppState,
    session_id: Uuid,
    path: String,
) -> Result<SftpListing, String> {
    let sftp = sftp_for(state, session_id).await?;
    // Имена читаются раз за соединение и одновременно со списком.
    let (dir, names) = tokio::join!(
        sftp.read_dir(path.clone()),
        state.owner_names.get(session_id, &sftp)
    );
    let dir = dir.map_err(map_err)?;

    let mut hidden = 0usize;
    let mut first_hidden: Option<String> = None;
    let mut entries: Vec<SftpEntry> = dir
        .into_iter()
        .filter_map(|e| {
            let name = e.file_name();
            // "." и ".." навигацией занимается UI (кнопка "вверх"),
            // в списке они только мешают.
            if name == "." || name == ".." {
                return None;
            }
            // Имя с `/`, пустое или с нулевым байтом выглядело бы в окне
            // обычной записью, а действие над ней (открыть, скачать, удалить)
            // пошло бы по чужому пути. Такую запись не показываем, считаем
            // (окно скажет сколько) и пишем в журнал.
            if crate::transfers::tree::name_is_unsafe(&name) {
                hidden += 1;
                if first_hidden.is_none() {
                    // Имя от сервера: в журнал не больше ста знаков.
                    first_hidden = Some(name.chars().take(100).collect());
                }
                return None;
            }
            let meta = e.metadata();
            Some(SftpEntry {
                path: join_path(&path, &name),
                name,
                kind: meta.file_type().into(),
                size: meta.size.unwrap_or(0),
                modified: meta.mtime.map(|t| t as i64),
                permissions: meta.permissions,
                owner: meta.user.clone().or_else(|| names.owner(meta.uid)),
                group: meta.group.clone().or_else(|| names.group(meta.gid)),
            })
        })
        .collect();

    // Одна строка на список, а не на запись: сервер мог прислать их тысячи.
    if let Some(first) = first_hidden {
        tracing::warn!(
            target: "sftp",
            "сервер прислал недопустимые имена записей, скрыто: {hidden}, первое: {first:?}"
        );
    }
    sort_entries(&mut entries);
    Ok(SftpListing { entries, hidden })
}

/// Список файлов директории. Директории идут первыми, дальше — по имени.
#[tauri::command]
pub async fn sftp_list(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
) -> Result<Vec<SftpEntry>, String> {
    Ok(list_visible(&state, session_id, path).await?.entries)
}

/// То же, но с числом скрытых записей: панели файлов говорят о них человеку.
#[tauri::command]
pub async fn sftp_list_counted(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
) -> Result<SftpListing, String> {
    list_visible(&state, session_id, path).await
}

/// Путь на уровень выше — чтобы UI не занимался разбором путей.
#[tauri::command]
pub async fn sftp_parent(path: String) -> Result<String, String> {
    Ok(parent_path(&path))
}

#[tauri::command]
pub async fn sftp_mkdir(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
) -> Result<(), String> {
    let sftp = sftp_for(&state, session_id).await?;
    sftp.create_dir(path).await.map_err(map_err)
}

/// Удалить файл или **пустую** директорию. Папку с содержимым удаляет
/// `sftp_remove_tree` — после подтверждения с числом файлов (#127).
#[tauri::command]
pub async fn sftp_remove(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
    is_dir: bool,
) -> Result<(), String> {
    let sftp = sftp_for(&state, session_id).await?;
    if is_dir {
        sftp.remove_dir(path).await.map_err(map_err)
    } else {
        sftp.remove_file(path).await.map_err(map_err)
    }
}

/// Корень сервера удалять не даём ни при каких условиях.
fn refuse_remote_root(path: &str) -> Result<(), String> {
    if path.trim().trim_end_matches('/').is_empty() {
        return Err(crate::errors::invalid(
            "sftp_remove_tree",
            "корень удалять нельзя",
            crate::errors::codes::UNEXPECTED,
        ));
    }
    Ok(())
}

/// Что внутри папки на сервере: файлов, папок, байт — для подтверждения (#127).
/// Внутрь ссылок не заходит.
#[tauri::command]
pub async fn sftp_tree_stat(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
) -> Result<crate::transfers::tree::TreeStat, String> {
    let sftp = sftp_for(&state, session_id).await?;
    let fs = crate::transfers::tree::RemoteTree(sftp);
    crate::transfers::tree::stat_tree(&fs, &path)
        .await
        .map_err(super::transfers::tree_stat_err)
}

/// Удалить папку на сервере со всем содержимым, снизу вверх (#127).
///
/// Ссылки удаляются сами, по ним не проходим. Остановить — `transfer_cancel(op_id)`;
/// `op_id` придумывает окно, чтобы кнопка «Остановить» знала его заранее.
#[tauri::command]
pub async fn sftp_remove_tree(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
    op_id: Uuid,
) -> Result<super::transfers::RemoveReport, String> {
    refuse_remote_root(&path)?;
    let sftp = sftp_for(&state, session_id).await?;
    let fs = crate::transfers::tree::RemoteTree(sftp);
    Ok(super::transfers::remove_tree_with_cancel(&state, &fs, &path, op_id).await)
}

#[tauri::command]
pub async fn sftp_rename(
    state: State<'_, AppState>,
    session_id: Uuid,
    from: String,
    to: String,
) -> Result<(), String> {
    let sftp = sftp_for(&state, session_id).await?;
    sftp.rename(from, to).await.map_err(map_err)
}

/// Свойства файла на сервере: размер, даты, права, владелец (#131).
///
/// Ссылка показывается как ссылка (с адресом, куда она ведёт), а не как её
/// цель: так человек видит, что именно он собирается менять.
#[tauri::command]
pub async fn sftp_stat(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
) -> Result<crate::sftp::FileProps, String> {
    let sftp = sftp_for(&state, session_id).await?;
    let meta = sftp.symlink_metadata(path.clone()).await.map_err(map_err)?;
    let kind: crate::sftp::SftpEntryKind = meta.file_type().into();
    let link_target = if kind == crate::sftp::SftpEntryKind::Symlink {
        sftp.read_link(path.clone()).await.ok()
    } else {
        None
    };
    let mode = meta.permissions.map(|p| p & crate::sftp::MAX_MODE);
    let names = state.owner_names.get(session_id, &sftp).await;
    Ok(crate::sftp::FileProps {
        name: path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("/").to_string(),
        path,
        kind,
        size: meta.size.unwrap_or(0),
        modified: meta.mtime.map(i64::from),
        accessed: meta.atime.map(i64::from),
        mode,
        symbolic: mode.map(crate::sftp::symbolic_mode),
        owner: meta.user.clone().or_else(|| names.owner(meta.uid)),
        group: meta.group.clone().or_else(|| names.group(meta.gid)),
        link_target,
    })
}

/// Сменить права файла или папки на сервере (#131). Только сами права,
/// владельца и даты не трогаем. Рекурсии нет: на каталог с тысячей файлов
/// такой вызов стал бы незаметным разрушением, и у него должен быть свой диалог.
#[tauri::command]
pub async fn sftp_chmod(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
    mode: u32,
) -> Result<(), String> {
    let mode = crate::sftp::check_chmod_mode(mode).map_err(map_err)?;
    let sftp = sftp_for(&state, session_id).await?;
    sftp.set_metadata(path, crate::sftp::mode_only(mode))
        .await
        .map_err(map_err)
}

/// Скачать удалённый файл в локальный путь (#123).
///
/// Гоняем чанками, а не `sftp.read()` целиком: иначе 2-гигабайтный лог
/// приедет в память процесса.
#[tauri::command]
pub async fn sftp_download(
    state: State<'_, AppState>,
    session_id: Uuid,
    remote_path: String,
    local_path: String,
) -> Result<u64, String> {
    let sftp = sftp_for(&state, session_id).await?;

    let mut remote = crate::sftp::fast_read::open(&sftp, &remote_path)
        .await
        .map_err(map_err)?;
    let mut local = tokio::fs::File::create(&local_path)
        .await
        .map_err(|e| format!("create '{local_path}' failed: {e}"))?;

    let mut buf = vec![0u8; TRANSFER_CHUNK];
    let mut total: u64 = 0;
    loop {
        let n = remote.read(&mut buf).await.map_err(map_err)?;
        if n == 0 {
            break;
        }
        local
            .write_all(&buf[..n])
            .await
            .map_err(|e| format!("write '{local_path}' failed: {e}"))?;
        total += n as u64;
    }
    local
        .flush()
        .await
        .map_err(|e| format!("flush '{local_path}' failed: {e}"))?;
    drop(local);
    crate::download_mark::mark_downloaded(std::path::Path::new(&local_path));

    info!(target: "sftp", "session {session_id}: downloaded {remote_path} ({total} bytes)");
    Ok(total)
}

/// Загрузить локальный файл на сервер (#123).
#[tauri::command]
pub async fn sftp_upload(
    state: State<'_, AppState>,
    session_id: Uuid,
    local_path: String,
    remote_path: String,
) -> Result<u64, String> {
    let sftp = sftp_for(&state, session_id).await?;

    let mut local = tokio::fs::File::open(&local_path)
        .await
        .map_err(|e| format!("open '{local_path}' failed: {e}"))?;
    let mut remote = sftp.create(remote_path.clone()).await.map_err(map_err)?;

    let mut buf = vec![0u8; TRANSFER_CHUNK];
    let mut total: u64 = 0;
    loop {
        let n = local
            .read(&mut buf)
            .await
            .map_err(|e| format!("read '{local_path}' failed: {e}"))?;
        if n == 0 {
            break;
        }
        remote.write_all(&buf[..n]).await.map_err(map_err)?;
        total += n as u64;
    }
    remote.flush().await.map_err(map_err)?;

    info!(target: "sftp", "session {session_id}: uploaded {remote_path} ({total} bytes)");
    Ok(total)
}

/// Больше не передаём: снимок экрана столько не весит, а в base64 всё это ещё и
/// проходит через память приложения целиком.
const MAX_CLIPBOARD_IMAGE: usize = 32 * 1024 * 1024;

/// Имя файла для картинки из буфера. Случайное: в `/tmp` его не должны угадать.
fn clipboard_image_name() -> String {
    format!("darwaza-paste-{}.png", Uuid::new_v4())
}

/// Создать файл только для владельца. Не через `sftp.create`: тот создаёт его с
/// правами по умолчанию, и снимок экрана в `/tmp` смог бы прочитать любой
/// пользователь сервера. `EXCLUDE` не даёт пройти по подложенной ссылке.
async fn create_private(
    sftp: &SftpSession,
    path: &str,
) -> Result<russh_sftp::client::fs::File, russh_sftp::client::error::Error> {
    let attributes = FileAttributes {
        permissions: Some(0o600),
        ..FileAttributes::empty()
    };
    sftp.open_with_flags_and_attributes(
        path,
        OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
        attributes,
    )
    .await
}

/// Передать картинку из буфера на сервер и вернуть путь к файлу (Ctrl+V).
///
/// Claude Code и другие программы на сервере читают буфер сервера, а картинка
/// лежит в буфере этого компьютера. Поэтому файл кладём на сервер, а программе
/// вставляем путь. Если `/tmp` нет или он закрыт, файл ложится в домашний каталог.
#[tauri::command]
pub async fn sftp_put_clipboard_image(
    state: State<'_, AppState>,
    session_id: Uuid,
    data: String,
) -> Result<String, String> {
    let image = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(map_err)?;
    if image.len() > MAX_CLIPBOARD_IMAGE {
        return Err(map_err(format!(
            "картинка {} байт больше предела {MAX_CLIPBOARD_IMAGE}",
            image.len()
        )));
    }

    let sftp = sftp_for(&state, session_id).await?;
    let name = clipboard_image_name();
    let tmp_path = join_path("/tmp", &name);
    let (path, mut remote) = match create_private(&sftp, &tmp_path).await {
        Ok(file) => (tmp_path, file),
        Err(e) => {
            warn!(target: "sftp", "session {session_id}: /tmp недоступен: {e}");
            let home = sftp.canonicalize(".").await.map_err(map_err)?;
            let home_path = join_path(&home, &name);
            let file = create_private(&sftp, &home_path).await.map_err(map_err)?;
            (home_path, file)
        }
    };

    remote.write_all(&image).await.map_err(map_err)?;
    remote.flush().await.map_err(map_err)?;
    remote.shutdown().await.map_err(map_err)?;

    info!(target: "sftp", "session {session_id}: clipboard image {path} ({} bytes)", image.len());
    Ok(path)
}

/// Закрыть SFTP-подсистему, не трогая саму SSH-сессию и терминал.
#[tauri::command]
pub async fn sftp_close(state: State<'_, AppState>, session_id: Uuid) -> Result<(), String> {
    // Без подсистемы правки отправлять некуда; временные копии убираем.
    state.edits.stop_session(session_id).await;
    if let Some(sftp) = state.ssh.drop_sftp(session_id).await {
        if let Err(e) = sftp.close().await {
            warn!(target: "sftp", "session {session_id}: sftp close failed: {e}");
        }
    }
    Ok(())
}
