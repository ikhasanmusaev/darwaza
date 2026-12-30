//! Фоновые передачи файлов: запуск, прогресс, отмена (#124).
//!
//! Отличие от `sftp_upload`/`sftp_download` в том, что здесь команда
//! возвращается **сразу**, отдав `id` передачи, а сама работа идёт в фоновой
//! задаче. Это нужно перетаскиванию: жест заканчивается мгновенно, а файл
//! качается дальше и виден в панели передач.

use crate::transfers::resume::{
    decide, move_into_place, open_part, part_paths, parts_dir, PartMeta, Resume,
};
use crate::transfers::upload_resume::{
    decide as decide_upload, meta_path as upload_meta_path, with_progress, RemotePart, UploadMeta,
    UploadResume, REMOTE_PART_SUFFIX, SAVE_EVERY,
};
use crate::transfers::{
    should_emit, NameClaim, TransferKind, TransferManager, TransferProgress, TransferStatus,
};
use crate::AppState;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::{info, warn};
use uuid::Uuid;

const TRANSFER_CHUNK: usize = 32 * 1024;
const TRANSFER_EVENT: &str = "transfer:progress";

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("transfers", e)
}

fn file_name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// Каталог, куда складывать перетащенное наружу.
///
/// Какую папку пользователь выбрал при дропе, WebView не сообщает — эта
/// информация до нас не доходит. Поэтому кладём в заданный каталог, а
/// пользователь при желании перенесёт файл сам.
#[tauri::command]
pub async fn transfers_download_dir(state: State<'_, AppState>) -> Result<String, String> {
    download_dir_for(&state.db).await
}

pub(crate) async fn download_dir_for(db: &sqlx::SqlitePool) -> Result<String, String> {
    let configured: Option<(String,)> =
        sqlx::query_as("SELECT value FROM settings WHERE key = 'sftp.download_dir'")
            .fetch_optional(db)
            .await
            .map_err(map_err)?;

    if let Some((value,)) = configured {
        if !value.trim().is_empty() {
            return Ok(value);
        }
    }

    let dirs = directories::UserDirs::new().ok_or("не удалось определить домашний каталог")?;
    let dir = dirs
        .download_dir()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| dirs.home_dir().to_path_buf());
    Ok(dir.to_string_lossy().to_string())
}

/// Не затирать существующий файл: `report.txt` → `report (2).txt`.
///
/// Перетаскивание легко повторить дважды, и молча перезаписать уже скачанное
/// было бы неприятным сюрпризом.
pub(crate) fn unique_path_in(dir: &Path, name: &str) -> PathBuf {
    candidate_names(name)
        .map(|n| dir.join(n))
        .find(|path| !path.exists())
        .unwrap_or_else(|| dir.join(name))
}

/// `report.txt`, `report (2).txt`, `report (3).txt`…
fn candidate_names(name: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(name.to_string()).chain((2..1000).map(move |n| numbered_name(name, n)))
}

/// Свободное имя в папке компьютера, занятое за этой передачей: файл появится
/// только в конце, и без этого две одновременные выбрали бы одно и то же.
///
/// Сначала занимаем, потом смотрим на диск: соседняя передача освобождает имя
/// уже после того, как поставила файл на место.
fn claim_path_in(
    transfers: &TransferManager,
    dir: &Path,
    name: &str,
) -> Option<(PathBuf, NameClaim)> {
    candidate_names(name).find_map(|n| {
        let path = dir.join(n);
        let claim = transfers.claim(format!("local\0{}", path.display()))?;
        (!path.exists()).then_some((path, claim))
    })
}

/// Куда на компьютере ляжет скачанный файл: имя берётся из пути на сервере по
/// правилу сервера (последняя часть после `/`, как в `transfer_tree`), проверяется
/// теми же правилами, что у дерева, и результат обязан лежать прямо в выбранной
/// папке. `Err` — код ошибки для окна. Чистая функция, без обращений к сети.
pub(crate) fn download_target(
    transfers: &TransferManager,
    dir: &Path,
    remote_path: &str,
) -> Result<(PathBuf, NameClaim), &'static str> {
    download_target_for(transfers, dir, remote_path, cfg!(windows))
}

/// То же с явным признаком Windows (проверяется на любой системе).
fn download_target_for(
    transfers: &TransferManager,
    dir: &Path,
    remote_path: &str,
    windows: bool,
) -> Result<(PathBuf, NameClaim), &'static str> {
    use crate::errors::codes;
    use crate::transfers::tree::{name_is_unsafe, windows_forbids};
    let name = remote_path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    if name_is_unsafe(name) {
        return Err(codes::TRANSFER_UNSAFE_NAME);
    }
    if windows && windows_forbids(name) {
        return Err(codes::TRANSFER_NAME_NOT_FOR_WINDOWS);
    }
    let (target, claim) = claim_path_in(transfers, dir, name).ok_or(codes::UNEXPECTED)?;
    // Одна обычная часть имени, и родитель результата — выбранная папка.
    let mut parts = Path::new(name).components();
    let single = matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none();
    if !single || target.parent() != Some(dir) {
        return Err(codes::TRANSFER_UNSAFE_NAME);
    }
    Ok((target, claim))
}

/// «отчёт.txt» → «отчёт (2).txt»: номер перед расширением.
fn numbered_name(name: &str, n: u32) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    match path.extension() {
        Some(e) => format!("{stem} ({n}).{}", e.to_string_lossy()),
        None => format!("{stem} ({n})"),
    }
}

/// Свободное имя в папке на сервере — то же правило, что и при скачивании.
///
/// Без этого загрузка файла с уже существующим именем затирала его, а отмена
/// или обрыв на середине удаляли недогруженное — то есть прежний файл пропадал
/// совсем.
///
/// Имя занимается за передачей (`host` — чей сервер): итоговый файл появится
/// только в конце, и до тех пор сервер ответил бы «свободно» и второй такой же.
async fn claim_remote_path<F, Fut>(
    transfers: &TransferManager,
    host: &str,
    dir: &str,
    name: &str,
    exists: F,
) -> Result<(String, NameClaim), String>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<bool, String>>,
{
    for n in candidate_names(name) {
        let candidate = crate::sftp::join_path(dir, &n);
        let Some(claim) = transfers.claim(format!("{host}\0{candidate}")) else {
            continue;
        };
        if !exists(candidate.clone()).await? {
            return Ok((candidate, claim));
        }
    }
    Err(map_err(format!(
        "в {dir} не нашлось свободного имени для {name}"
    )))
}

#[allow(clippy::too_many_arguments)]
fn emit(
    app: &AppHandle,
    id: Uuid,
    kind: TransferKind,
    name: &str,
    transferred: u64,
    total: Option<u64>,
    status: TransferStatus,
    error: Option<String>,
    local_path: Option<String>,
) {
    if status == TransferStatus::Running {
        if let Some(state) = app.try_state::<AppState>() {
            state.transfers.note_progress(id, transferred, total);
        }
    }
    let payload = TransferProgress {
        id,
        kind,
        name: name.to_string(),
        transferred,
        total,
        status,
        error,
        local_path,
        current_path: None,
    };
    if let Err(e) = app.emit(TRANSFER_EVENT, &payload) {
        warn!(target: "transfers", "не удалось отправить прогресс: {e}");
    }
}

/// Скачать файл в фоне. Возвращает id передачи сразу.
#[tauri::command]
pub async fn transfer_download(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: Uuid,
    remote_path: String,
    // Каталог назначения. Пусто — берём настроенный по умолчанию.
    target_dir: Option<String>,
) -> Result<Uuid, String> {
    let sftp = super::sftp::sftp_for(&state, session_id).await?;
    let dir = match target_dir.filter(|d| !d.trim().is_empty()) {
        Some(d) => d,
        None => download_dir_for(&state.db).await?,
    };
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("не удалось создать '{dir}': {e}"))?;

    // Имя и путь — по правилам передачи дерева (одно правило, а не два).
    let (local_path, name_claim) =
        download_target(&state.transfers, Path::new(&dir), &remote_path).map_err(str::to_string)?;
    // Имя для показа — из того же места, что и путь (с номером, если имя занято).
    let name = local_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    // Размер нужен для прогресса и докачки; если сервер его не отдал — покажем
    // без процентов, а докачки не будет.
    let remote_meta = sftp.metadata(remote_path.clone()).await.ok();
    let total = remote_meta.as_ref().and_then(|m| m.size);

    // Докачка (#264): недокачанный файл от прошлой попытки, если файл на
    // сервере с тех пор не менялся. Лежит в закрытом каталоге приложения, а
    // не в папке загрузок (ревью 2026-12-04, D1). Без хоста (сессия уже
    // закрылась) — ключ по сессии: докачка тогда только в её пределах.
    let host = match state.ssh.host_of(session_id).await {
        Some(host_id) => format!("host:{host_id}"),
        None => format!("session:{session_id}"),
    };
    // Тот же файл уже качается — у этого скачивания свой кусок.
    let parts = parts_dir()?;
    let (part_path, meta_path, part_claim) = (0..1000)
        .find_map(|slot| {
            let (part, meta) = part_paths(&parts, &host, &remote_path, slot);
            let claim = state.transfers.claim(format!("part\0{}", part.display()))?;
            Some((part, meta, claim))
        })
        .ok_or_else(|| map_err("слишком много скачиваний одного файла"))?;
    let current = total.map(|size| PartMeta {
        host: host.clone(),
        remote_path: remote_path.clone(),
        size,
        mtime: remote_meta.as_ref().and_then(|m| m.mtime),
    });
    let resume = match &current {
        Some(current) => {
            let saved = tokio::fs::read_to_string(&meta_path)
                .await
                .ok()
                .and_then(|t| PartMeta::from_text(&t));
            let part_len = tokio::fs::metadata(&part_path).await.ok().map(|m| m.len());
            decide(saved.as_ref(), current, part_len)
        }
        None => Resume::Fresh,
    };

    let id = Uuid::new_v4();
    let cancel = state.transfers.register(id).await;
    let manager = state.transfers.clone();

    tokio::spawn(async move {
        // Имя и кусок заняты, пока передача не кончится.
        let _claims = (name_claim, part_claim);
        let result = run_download(
            &app,
            &manager,
            id,
            &sftp,
            &remote_path,
            DownloadTarget {
                final_path: &local_path,
                part_path: &part_path,
                meta_path: &meta_path,
                meta: current.as_ref(),
                resume,
            },
            total,
            &name,
            cancel,
        )
        .await;
        manager.finish(id).await;

        match result {
            Ok(true) => info!(target: "transfers", "скачано: {}", local_path.display()),
            // Отменённая и оборванная передачи оставляют недокачанный файл
            // `.darwaza-part`: он не выглядит целым (имя другое), а повтор
            // продолжит с него.
            Ok(false) => info!(target: "transfers", "скачивание отменено: {remote_path}"),
            Err(e) => warn!(target: "transfers", "скачивание не удалось: {e}"),
        }
    });

    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn run_download(
    app: &AppHandle,
    transfers: &TransferManager,
    id: Uuid,
    sftp: &Arc<russh_sftp::client::SftpSession>,
    remote_path: &str,
    target: DownloadTarget<'_>,
    total: Option<u64>,
    name: &str,
    cancel: Arc<AtomicBool>,
) -> Result<bool, String> {
    let local_path = target.final_path;
    let local_display = local_path.to_string_lossy().to_string();
    let resume_from = match target.resume {
        Resume::From(offset) => offset,
        Resume::Fresh => 0,
    };
    emit(
        app,
        id,
        TransferKind::Download,
        name,
        0,
        total,
        TransferStatus::Running,
        None,
        Some(local_display.clone()),
    );

    let mut remote = match crate::sftp::fast_read::open_from(sftp, remote_path, resume_from).await {
        Ok(f) => f,
        Err(e) => {
            let msg = map_err(e);
            emit(
                app,
                id,
                TransferKind::Download,
                name,
                0,
                total,
                TransferStatus::Failed,
                Some(msg.clone()),
                None,
            );
            return Err(msg);
        }
    };
    if resume_from == 0 {
        // С нуля: описание — до первого байта, чтобы оборванная попытка могла
        // докачаться. Без размера описания нет, и прежнее убираем.
        let _ = match target.meta {
            Some(meta) => tokio::fs::write(target.meta_path, meta.to_text()).await,
            None => tokio::fs::remove_file(target.meta_path).await,
        };
    }
    let opened = open_part(target.part_path, resume_from).await;
    let mut local = match opened {
        Ok(f) => f,
        Err(e) => {
            let msg = format!("не удалось создать '{local_display}': {e}");
            emit(
                app,
                id,
                TransferKind::Download,
                name,
                0,
                total,
                TransferStatus::Failed,
                Some(msg.clone()),
                None,
            );
            return Err(msg);
        }
    };

    let mut buf = vec![0u8; TRANSFER_CHUNK];
    let mut transferred: u64 = resume_from;
    let mut last = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            emit(
                app,
                id,
                TransferKind::Download,
                name,
                transferred,
                total,
                TransferStatus::Cancelled,
                None,
                None,
            );
            return Ok(false);
        }

        let n = match remote.read(&mut buf).await {
            Ok(n) => n,
            Err(e) => {
                let msg = map_err(e);
                emit(
                    app,
                    id,
                    TransferKind::Download,
                    name,
                    transferred,
                    total,
                    TransferStatus::Failed,
                    Some(msg.clone()),
                    None,
                );
                return Err(msg);
            }
        };
        if n == 0 {
            break;
        }
        if let Err(e) = local.write_all(&buf[..n]).await {
            let msg = format!("запись '{local_display}': {e}");
            emit(
                app,
                id,
                TransferKind::Download,
                name,
                transferred,
                total,
                TransferStatus::Failed,
                Some(msg.clone()),
                None,
            );
            return Err(msg);
        }
        transferred += n as u64;

        if should_emit(last.elapsed().as_millis(), false) {
            last = Instant::now();
            emit(
                app,
                id,
                TransferKind::Download,
                name,
                transferred,
                total,
                TransferStatus::Running,
                None,
                Some(local_display.clone()),
            );
        }
    }

    if let Err(e) = local.flush().await {
        let msg = format!("сброс на диск '{local_display}': {e}");
        emit(
            app,
            id,
            TransferKind::Download,
            name,
            transferred,
            total,
            TransferStatus::Failed,
            Some(msg.clone()),
            None,
        );
        return Err(msg);
    }

    // Готово: недокачанный файл становится целым. Имя выбираем сейчас, а не в
    // начале: за время скачивания рядом мог появиться файл с таким же именем.
    // Наше имя занято за нами от соседних передач, но не от других программ.
    let (final_path, _new_claim) = if target.final_path.exists() {
        claim_path_in(
            transfers,
            target.final_path.parent().unwrap_or(Path::new(".")),
            &name_of(target.final_path),
        )
        .map(|(path, claim)| (Some(path), Some(claim)))
        .unwrap_or((None, None))
    } else {
        (Some(target.final_path.to_path_buf()), None)
    };
    drop(local);
    let moved = match &final_path {
        Some(path) => move_into_place(target.part_path, path).await,
        None => Err(std::io::Error::other("не нашлось свободного имени")),
    };
    let final_path = final_path.unwrap_or_else(|| target.final_path.to_path_buf());
    if let Err(e) = moved {
        let msg = format!(
            "не удалось поставить файл на место '{}': {e}",
            final_path.display()
        );
        emit(
            app,
            id,
            TransferKind::Download,
            name,
            transferred,
            total,
            TransferStatus::Failed,
            Some(msg.clone()),
            None,
        );
        return Err(msg);
    }
    let _ = tokio::fs::remove_file(target.meta_path).await;
    crate::download_mark::mark_downloaded(&final_path);

    emit(
        app,
        id,
        TransferKind::Download,
        name,
        transferred,
        Some(transferred),
        TransferStatus::Done,
        None,
        Some(final_path.to_string_lossy().to_string()),
    );
    Ok(true)
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Куда и как пишет скачивание: итоговый файл, недокачанный и его описание.
struct DownloadTarget<'a> {
    final_path: &'a Path,
    part_path: &'a Path,
    meta_path: &'a Path,
    /// Описание файла на сервере; `None` — размера нет, докачки не будет.
    meta: Option<&'a PartMeta>,
    resume: Resume,
}

/// Куда и как пишет отправка: итоговое имя на сервере, кусок рядом и описание.
struct UploadTarget<'a> {
    remote_final: &'a str,
    remote_part: &'a str,
    meta_path: &'a Path,
    /// Описание отправки; `None` — размера нет, докачки не будет.
    meta: Option<&'a UploadMeta>,
    resume: UploadResume,
}

/// Что лежит на сервере на месте куска. Ссылка не проходится: `lstat`.
async fn remote_part_state(sftp: &russh_sftp::client::SftpSession, part: &str) -> RemotePart {
    match sftp.symlink_metadata(part.to_string()).await {
        Ok(meta) if meta.file_type() == russh_sftp::protocol::FileType::File => {
            RemotePart::File(meta.size.unwrap_or(0))
        }
        Ok(_) => RemotePart::Other,
        Err(_) => RemotePart::Missing,
    }
}

/// Загрузить файл на сервер в фоне.
///
/// Пишет в `<имя>.darwaza-part` и переименовывает по окончании (#264): оборванная
/// отправка не выглядит целым файлом и может быть продолжена.
#[tauri::command]
pub async fn transfer_upload(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: Uuid,
    local_path: String,
    remote_dir: String,
) -> Result<Uuid, String> {
    let sftp = super::sftp::sftp_for(&state, session_id).await?;
    let name = file_name_of(&local_path);
    // Пустое имя `file_name_of` заменяет всем путём: с `/` оно недопустимо.
    if crate::transfers::tree::name_is_unsafe(&name) {
        return Err(crate::errors::codes::TRANSFER_UNSAFE_NAME.to_string());
    }
    let host = match state.ssh.host_of(session_id).await {
        Some(host_id) => format!("host:{host_id}"),
        None => format!("session:{session_id}"),
    };
    let sftp_ref = &sftp;
    let (remote_path, name_claim) =
        claim_remote_path(&state.transfers, &host, &remote_dir, &name, |path| async move {
            sftp_ref.try_exists(path).await.map_err(map_err)
        })
        .await?;
    let remote_part = format!("{remote_path}{REMOTE_PART_SUFFIX}");

    let local_meta = tokio::fs::metadata(&local_path).await.ok();
    let total = local_meta.as_ref().map(|m| m.len());

    let meta_file = upload_meta_path(&parts_dir()?, &host, &remote_path, &local_path);
    let current = total.map(|size| UploadMeta {
        host: host.clone(),
        local_path: local_path.clone(),
        remote_path: remote_path.clone(),
        size,
        mtime: local_meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs()),
        confirmed: 0,
    });
    let resume = match &current {
        Some(current) => {
            let saved = tokio::fs::read_to_string(&meta_file)
                .await
                .ok()
                .and_then(|t| UploadMeta::from_text(&t));
            let remote = remote_part_state(&sftp, &remote_part).await;
            decide_upload(saved.as_ref(), current, remote)
        }
        None => UploadResume::Fresh,
    };

    let id = Uuid::new_v4();
    let cancel = state.transfers.register(id).await;
    let manager = state.transfers.clone();

    tokio::spawn(async move {
        // Имя занято, пока передача не кончится, включая уборку куска ниже.
        let _claim = name_claim;
        let result = run_upload(
            &app,
            id,
            &sftp,
            &local_path,
            UploadTarget {
                remote_final: &remote_path,
                remote_part: &remote_part,
                meta_path: &meta_file,
                meta: current.as_ref(),
                resume,
            },
            total,
            &name,
            cancel,
        )
        .await;
        manager.finish(id).await;

        match result {
            Ok(true) => info!(target: "transfers", "загружено: {remote_path}"),
            Ok(false) => info!(target: "transfers", "загрузка отменена: {local_path}"),
            Err(ref e) => warn!(target: "transfers", "загрузка не удалась: {e}"),
        }
        // Без размера докачки не будет: недогруженный кусок не нужен, и
        // лежать на сервере ему незачем. С размером он остаётся для повтора.
        if !matches!(result, Ok(true)) && current.is_none() {
            let _ = sftp.remove_file(remote_part.clone()).await;
        }
    });

    Ok(id)
}

#[allow(clippy::too_many_arguments)]
fn emit_upload(
    app: &AppHandle,
    id: Uuid,
    name: &str,
    transferred: u64,
    total: Option<u64>,
    status: TransferStatus,
    error: Option<String>,
) {
    emit(
        app,
        id,
        TransferKind::Upload,
        name,
        transferred,
        total,
        status,
        error,
        None,
    );
}

/// Запомнить, докуда дошла отправка, чтобы повтор продолжил с этого места.
async fn save_upload_progress(target: &UploadTarget<'_>, transferred: u64) {
    if let Some(meta) = target.meta {
        let text = with_progress(meta, transferred).to_text();
        if let Err(e) = tokio::fs::write(target.meta_path, text).await {
            warn!(target: "transfers", "не удалось сохранить место отправки: {e}");
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_upload(
    app: &AppHandle,
    id: Uuid,
    sftp: &Arc<russh_sftp::client::SftpSession>,
    local_path: &str,
    target: UploadTarget<'_>,
    total: Option<u64>,
    name: &str,
    cancel: Arc<AtomicBool>,
) -> Result<bool, String> {
    use tokio::io::AsyncSeekExt;

    let resume_from = match target.resume {
        UploadResume::From(offset) => offset,
        UploadResume::Fresh => 0,
    };
    emit_upload(
        app,
        id,
        name,
        resume_from,
        total,
        TransferStatus::Running,
        None,
    );
    let failed = |transferred: u64, msg: String| {
        emit_upload(
            app,
            id,
            name,
            transferred,
            total,
            TransferStatus::Failed,
            Some(msg.clone()),
        );
        msg
    };

    let mut local = match tokio::fs::File::open(local_path).await {
        Ok(f) => f,
        Err(e) => return Err(failed(0, format!("не удалось открыть '{local_path}': {e}"))),
    };
    if resume_from > 0 {
        if let Err(e) = local.seek(std::io::SeekFrom::Start(resume_from)).await {
            return Err(failed(0, format!("чтение '{local_path}': {e}")));
        }
    }

    let mut remote = if resume_from > 0 {
        // Докачка: открываем существующий кусок на запись, без создания и
        // без усечения, и встаём на место обрыва.
        let opened = sftp
            .open_with_flags(
                target.remote_part.to_string(),
                russh_sftp::protocol::OpenFlags::WRITE,
            )
            .await;
        match opened {
            Ok(mut f) => {
                if let Err(e) = f.seek(std::io::SeekFrom::Start(resume_from)).await {
                    return Err(failed(0, map_err(e)));
                }
                f
            }
            Err(e) => return Err(failed(0, map_err(e))),
        }
    } else {
        // С нуля: прежний кусок (или ссылка на его месте) убирается — удаление
        // не проходит по ссылке, — и новый создаётся только новым файлом, так что
        // чужое не затрём.
        let _ = sftp.remove_file(target.remote_part.to_string()).await;
        let new_file = russh_sftp::protocol::OpenFlags::CREATE
            | russh_sftp::protocol::OpenFlags::EXCLUDE
            | russh_sftp::protocol::OpenFlags::WRITE;
        let created = sftp
            .open_with_flags(target.remote_part.to_string(), new_file)
            .await;
        match created {
            Ok(f) => f,
            Err(e) => return Err(failed(0, map_err(e))),
        }
    };
    if resume_from == 0 {
        // Описание — до первого байта, чтобы оборванная отправка могла
        // продолжиться. Без размера описания нет, и прежнее убираем.
        let _ = match target.meta {
            Some(meta) => tokio::fs::write(target.meta_path, meta.to_text()).await,
            None => tokio::fs::remove_file(target.meta_path).await,
        };
    }

    let mut buf = vec![0u8; TRANSFER_CHUNK];
    let mut transferred: u64 = resume_from;
    let mut saved_at = resume_from;
    let mut last = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            save_upload_progress(&target, transferred).await;
            emit_upload(
                app,
                id,
                name,
                transferred,
                total,
                TransferStatus::Cancelled,
                None,
            );
            return Ok(false);
        }

        let n = match local.read(&mut buf).await {
            Ok(n) => n,
            Err(e) => {
                save_upload_progress(&target, transferred).await;
                return Err(failed(transferred, format!("чтение '{local_path}': {e}")));
            }
        };
        if n == 0 {
            break;
        }
        if let Err(e) = remote.write_all(&buf[..n]).await {
            save_upload_progress(&target, transferred).await;
            return Err(failed(transferred, map_err(e)));
        }
        transferred += n as u64;
        // Место сохраняем и по ходу: приложение могут закрыть, не дав дойти до
        // обработки обрыва.
        if transferred - saved_at >= SAVE_EVERY {
            saved_at = transferred;
            save_upload_progress(&target, transferred).await;
        }

        if should_emit(last.elapsed().as_millis(), false) {
            last = Instant::now();
            emit_upload(
                app,
                id,
                name,
                transferred,
                total,
                TransferStatus::Running,
                None,
            );
        }
    }

    if let Err(e) = remote.flush().await {
        save_upload_progress(&target, transferred).await;
        return Err(failed(transferred, map_err(e)));
    }
    // Закрываем дескриптор до проверки и переименования.
    if let Err(e) = remote.shutdown().await {
        save_upload_progress(&target, transferred).await;
        return Err(failed(transferred, map_err(e)));
    }

    // Целым файл становится только после проверки длины: кусок, в который
    // что-то дописали или у которого что-то отняли, под итоговым именем не
    // появится.
    let written = sftp
        .metadata(target.remote_part.to_string())
        .await
        .ok()
        .and_then(|m| m.size);
    if written != Some(transferred) {
        let _ = tokio::fs::remove_file(target.meta_path).await;
        let _ = sftp.remove_file(target.remote_part.to_string()).await;
        return Err(failed(
            transferred,
            map_err(format!(
                "на сервере {written:?} байт вместо {transferred}: {}",
                target.remote_part
            )),
        ));
    }
    // SFTP v3 не переименовывает поверх существующего файла: если итоговое имя
    // успели занять, получим отказ, а не затирание.
    if let Err(e) = sftp
        .rename(
            target.remote_part.to_string(),
            target.remote_final.to_string(),
        )
        .await
    {
        return Err(failed(transferred, map_err(e)));
    }
    let _ = tokio::fs::remove_file(target.meta_path).await;

    emit_upload(
        app,
        id,
        name,
        transferred,
        Some(transferred),
        TransferStatus::Done,
        None,
    );
    Ok(true)
}

/// Остановить передачу. `false` — она уже завершилась.
#[tauri::command]
pub async fn transfer_cancel(state: State<'_, AppState>, id: Uuid) -> Result<bool, String> {
    Ok(state.transfers.cancel(id).await)
}

/// Заглушка, чтобы `Manager` не считался неиспользованным на некоторых сборках.
#[allow(dead_code)]
fn _assert_manager_in_scope(app: &AppHandle) -> bool {
    app.webview_windows().is_empty()
}

// ─────────────────────────────────────────────────────────────────────────
// Папки целиком и между серверами (экран SFTP)
// ─────────────────────────────────────────────────────────────────────────

/// Одна сторона передачи, как её называет окно.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Endpoint {
    Local,
    #[serde(rename_all = "camelCase")]
    Remote {
        session_id: Uuid,
    },
}

const SEARCH_EVENT: &str = "files://search";

/// Найти файлы по имени в подпапках (продолжение #266). Возвращается сразу;
/// найденное приходит событиями `files://search` пачками, последнее — с
/// `done: true`. `source` — сторона, где искать (компьютер или сервер).
#[tauri::command]
pub async fn files_search(
    app: AppHandle,
    state: State<'_, AppState>,
    op_id: String,
    source: Endpoint,
    root: String,
    query: String,
    options: Option<crate::transfers::search::SearchOptions>,
) -> Result<(), String> {
    use crate::transfers::search;
    if op_id.is_empty() || op_id.len() > 64 || query.trim().is_empty() || query.len() > 256 {
        return Err("errors.saveFailed".to_string());
    }
    let fs = tree_side(&state, &source).await?;
    let options = options.unwrap_or_default();
    let flag = search::register(&op_id);

    tokio::spawn(async move {
        let mut sink = |event: search::SearchEvent| {
            if let Err(e) = app.emit(SEARCH_EVENT, &event) {
                warn!(target: "transfers", "не удалось отправить результаты поиска: {e}");
            }
        };
        search::run_search(
            &*fs,
            &op_id,
            &root,
            query.trim(),
            &options,
            &flag,
            &mut sink,
        )
        .await;
        search::finish(&op_id, &flag);
    });
    Ok(())
}

/// Остановить поиск. `false` — он уже закончился.
#[tauri::command]
pub async fn files_search_cancel(op_id: String) -> Result<bool, String> {
    Ok(crate::transfers::search::cancel(&op_id))
}

async fn tree_side(
    state: &AppState,
    endpoint: &Endpoint,
) -> Result<Arc<dyn crate::transfers::tree::TreeFs>, String> {
    use crate::transfers::tree::{LocalTree, RemoteTree};
    Ok(match endpoint {
        Endpoint::Local => Arc::new(LocalTree),
        Endpoint::Remote { session_id } => {
            Arc::new(RemoteTree(super::sftp::sftp_for(state, *session_id).await?))
        }
    })
}

/// Передать файл или папку целиком: компьютер ↔ сервер и сервер → сервер.
///
/// Возвращает id сразу; ход — событиями `transfer:progress` (по общему размеру
/// дерева), отмена — `transfer_cancel`. Подробности правил — `transfers::tree`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn transfer_tree(
    app: AppHandle,
    state: State<'_, AppState>,
    source: Endpoint,
    source_path: String,
    is_dir: bool,
    target: Endpoint,
    target_dir: String,
    // Что делать с одноимённым на месте назначения; по умолчанию — класть рядом.
    on_conflict: Option<crate::transfers::tree::OnConflict>,
) -> Result<Uuid, String> {
    use crate::transfers::tree::{copy_tree, Outcome};
    let on_conflict = on_conflict.unwrap_or_default();

    let kind = match (&source, &target) {
        (Endpoint::Local, Endpoint::Remote { .. }) => TransferKind::Upload,
        (Endpoint::Remote { .. }, Endpoint::Local) => TransferKind::Download,
        (Endpoint::Remote { .. }, Endpoint::Remote { .. }) => TransferKind::Copy,
        (Endpoint::Local, Endpoint::Local) => {
            return Err(crate::errors::invalid(
                "transfers",
                "копирование внутри компьютера не здесь",
                crate::errors::codes::UNEXPECTED,
            ))
        }
    };
    let src = tree_side(&state, &source).await?;
    let dst = tree_side(&state, &target).await?;

    // Файл или папка на этом компьютере — смотрим сами: при перетаскивании из
    // файлового менеджера система отдаёт только пути, и окно этого не знает.
    let is_dir = match &source {
        Endpoint::Local => tokio::fs::metadata(&source_path)
            .await
            .map(|m| m.is_dir())
            .unwrap_or(is_dir),
        Endpoint::Remote { .. } => is_dir,
    };

    // Имя берём по правилам источника: путь сервера всегда через `/`.
    let name = match &source {
        Endpoint::Local => file_name_of(&source_path),
        Endpoint::Remote { .. } => source_path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(&source_path)
            .to_string(),
    };
    if name.is_empty() {
        return Err("не удалось определить имя".to_string());
    }

    // Один файл между компьютером и сервером с обычным правилом имён — путь с
    // докачкой (#264): обрыв оставляет недокачанный кусок, и повтор (вручную
    // или после возврата связи, #134) продолжает с места обрыва. Дерево
    // потоком докачки не знает, поэтому до этого заменить файл (`Replace`) и
    // папки идут им.
    if !is_dir && on_conflict == crate::transfers::tree::OnConflict::Rename {
        match (&source, &target) {
            (Endpoint::Remote { session_id }, Endpoint::Local) => {
                let session_id = *session_id;
                return transfer_download(app, state, session_id, source_path, Some(target_dir))
                    .await;
            }
            (Endpoint::Local, Endpoint::Remote { session_id }) => {
                let session_id = *session_id;
                return transfer_upload(app, state, session_id, source_path, target_dir).await;
            }
            _ => {}
        }
    }

    let id = Uuid::new_v4();
    let cancel = state.transfers.register(id).await;
    let manager = state.transfers.clone();
    let shown = if is_dir {
        format!("{name}/")
    } else {
        name.clone()
    };

    tokio::spawn(async move {
        emit(
            &app,
            id,
            kind,
            &shown,
            0,
            None,
            TransferStatus::Running,
            None,
            None,
        );
        let mut last = Instant::now();
        let progress_app = app.clone();
        let progress_name = shown.clone();
        let progress_manager = manager.clone();
        let mut on_progress = move |p: crate::transfers::tree::Progress| {
            if should_emit(last.elapsed().as_millis(), false) {
                last = Instant::now();
                progress_manager.note_progress(id, p.transferred, p.total);
                let payload = TransferProgress {
                    id,
                    kind,
                    name: progress_name.clone(),
                    transferred: p.transferred,
                    total: p.total,
                    status: TransferStatus::Running,
                    error: None,
                    local_path: None,
                    current_path: Some(p.current),
                };
                let _ = progress_app.emit(TRANSFER_EVENT, &payload);
            }
        };

        let result = copy_tree(
            src.as_ref(),
            &source_path,
            &name,
            is_dir,
            dst.as_ref(),
            &target_dir,
            on_conflict,
            &cancel,
            &mut on_progress,
        )
        .await;
        manager.finish(id).await;

        match result {
            Ok(Outcome::Done {
                files,
                bytes,
                skipped,
                dest,
            }) => {
                info!(target: "transfers", "передано {files} файл(ов), {bytes} байт, пропущено ссылок и особых файлов: {skipped}");
                let local = matches!(target, Endpoint::Local).then_some(dest);
                emit(
                    &app,
                    id,
                    kind,
                    &shown,
                    bytes,
                    Some(bytes),
                    TransferStatus::Done,
                    None,
                    local,
                );
            }
            Ok(Outcome::Cancelled { files }) => {
                info!(target: "transfers", "передача отменена, готовых файлов: {files}");
                emit(
                    &app,
                    id,
                    kind,
                    &shown,
                    0,
                    None,
                    TransferStatus::Cancelled,
                    None,
                    None,
                );
            }
            Err(e) => {
                // Причина — в журнал; наружу идёт код и путь файла, на котором
                // остановились (#177).
                let code = tree_error_code("transfers", &e);
                warn!(target: "transfers", "передача остановилась на {}: {}", e.path, e.message);
                let payload = TransferProgress {
                    id,
                    kind,
                    name: shown.clone(),
                    transferred: 0,
                    total: None,
                    status: TransferStatus::Failed,
                    error: Some(code),
                    local_path: None,
                    current_path: Some(e.path),
                };
                let _ = app.emit(TRANSFER_EVENT, &payload);
            }
        }
    });

    Ok(id)
}

// ─────────────────────────────────────────────────────────────────────────
// Удаление папки с содержимым (#127)
// ─────────────────────────────────────────────────────────────────────────

/// Итог удаления папки с содержимым.
///
/// Остановка на ошибке — не `Err`, а отчёт: окну нужны и путь, на котором
/// остановились, и сколько уже удалено, а наружу из команды уходит только код.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveReport {
    /// `DONE`, `CANCELLED` или `FAILED`.
    pub status: TransferStatus,
    /// Сколько записей удалено (файлы, ссылки, папки).
    pub removed: usize,
    /// Запись, которую удалить не удалось.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_path: Option<String>,
    /// Код ошибки; причина — в журнале (#177).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Удалить дерево, зарегистрировав его как операцию с отменой: остановить
/// можно тем же `transfer_cancel(op_id)`, что и передачу.
pub(crate) async fn remove_tree_with_cancel(
    state: &AppState,
    fs: &dyn crate::transfers::tree::TreeFs,
    path: &str,
    op_id: Uuid,
) -> RemoveReport {
    use crate::transfers::tree::{remove_tree, RemoveOutcome};
    let cancel = state.transfers.register_other(op_id).await;
    let result = remove_tree(fs, path, &cancel).await;
    state.transfers.finish(op_id).await;
    match result {
        Ok(RemoveOutcome::Done { removed }) => {
            info!(target: "transfers", "удалено {removed} записей: {path}");
            RemoveReport {
                status: TransferStatus::Done,
                removed,
                failed_path: None,
                error: None,
            }
        }
        Ok(RemoveOutcome::Cancelled { removed }) => {
            info!(target: "transfers", "удаление {path} остановлено, удалено {removed}");
            RemoveReport {
                status: TransferStatus::Cancelled,
                removed,
                failed_path: None,
                error: None,
            }
        }
        Err(e) => {
            let code = if e.message == crate::transfers::tree::UNSAFE_NAME {
                crate::errors::codes::TRANSFER_UNSAFE_NAME.to_string()
            } else {
                crate::errors::opaque(
                    "remove_tree",
                    format!("{}: {} (удалено до этого: {})", e.path, e.message, e.removed),
                )
            };
            RemoveReport {
                status: TransferStatus::Failed,
                removed: e.removed,
                failed_path: Some(e.path),
                error: Some(code),
            }
        }
    }
}

/// Код ошибки обхода дерева: недопустимое имя от сервера называем прямо
/// (человеку это надо знать), остальное — обезличенно, причина в журнале.
pub(crate) fn tree_error_code(context: &str, e: &crate::transfers::tree::TreeError) -> String {
    if e.message == crate::transfers::tree::UNSAFE_NAME {
        warn!(target: "transfers", "{context}: недопустимое имя записи: {:?}", e.path);
        return crate::errors::codes::TRANSFER_UNSAFE_NAME.to_string();
    }
    if e.message == crate::transfers::tree::NAME_NOT_FOR_WINDOWS {
        warn!(target: "transfers", "{context}: имя не подходит для Windows: {:?}", e.path);
        return crate::errors::codes::TRANSFER_NAME_NOT_FOR_WINDOWS.to_string();
    }
    crate::errors::opaque(context, format!("{}: {}", e.path, e.message))
}

/// Ошибка подсчёта: путь и причина — в журнал, наружу код.
pub(crate) fn tree_stat_err(e: crate::transfers::tree::TreeError) -> String {
    tree_error_code("tree_stat", &e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darwaza-dl-{tag}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Два файла с одним именем в одну папку сервера одновременно: итоговых
    /// имён там ещё нет, но второй передаче достаётся своё.
    #[tokio::test]
    async fn uploads_running_side_by_side_never_share_a_name() {
        let transfers = TransferManager::new();
        let nothing_there = |_: String| async { Ok(false) };
        let claim = |host: &'static str| {
            claim_remote_path(&transfers, host, "/srv", "config.yml", nothing_there)
        };
        let (first, first_claim) = claim("host:1").await.unwrap();
        let (second, _second_claim) = claim("host:1").await.unwrap();
        assert_eq!(first, "/srv/config.yml");
        assert_eq!(second, "/srv/config (2).yml");
        // На другом сервере имя свободно.
        assert_eq!(claim("host:2").await.unwrap().0, "/srv/config.yml");
        // Передача кончилась (оборвалась) — повтор получает прежнее имя и
        // может продолжить.
        drop(first_claim);
        assert_eq!(claim("host:1").await.unwrap().0, "/srv/config.yml");
    }

    #[tokio::test]
    async fn a_name_taken_on_the_server_is_skipped_too() {
        let transfers = TransferManager::new();
        let taken = |path: String| async move { Ok(path == "/srv/config.yml") };
        let (path, _claim) = claim_remote_path(&transfers, "host:1", "/srv", "config.yml", taken)
            .await
            .unwrap();
        assert_eq!(path, "/srv/config (2).yml");
    }

    #[test]
    fn downloads_running_side_by_side_never_share_a_name() {
        let transfers = TransferManager::new();
        let dir = scratch("claims");
        let (first, _a) = download_target_for(&transfers, &dir, "/a/config.yml", false).unwrap();
        let (second, _b) = download_target_for(&transfers, &dir, "/b/config.yml", false).unwrap();
        assert_eq!(first, dir.join("config.yml"));
        assert_eq!(second, dir.join("config (2).yml"));
    }

    #[test]
    fn a_download_lands_directly_in_the_chosen_folder_under_the_servers_name() {
        let dir = scratch("ok");
        for (remote, want) in [
            ("/srv/r.txt", "r.txt"),
            ("/srv/app.conf", "app.conf"),
            ("/home/u/.env", ".env"),
            ("/srv/dir/", "dir"),
        ] {
            let (target, _claim) =
                download_target_for(&TransferManager::new(), &dir, remote, false).unwrap();
            assert_eq!(target, dir.join(want), "{remote}");
            assert_eq!(target.parent(), Some(dir.as_path()));
        }
        // Занятое имя получает номер, но остаётся в той же папке.
        std::fs::write(dir.join("r.txt"), b"x").unwrap();
        assert_eq!(
            download_target_for(&TransferManager::new(), &dir, "/srv/r.txt", false)
                .unwrap()
                .0,
            dir.join("r (2).txt")
        );
    }

    #[test]
    fn unsafe_server_names_are_refused_before_any_path_is_built() {
        use crate::errors::codes::TRANSFER_UNSAFE_NAME;
        let dir = scratch("bad");
        for remote in ["/srv/..", "..", "", "/", "/srv/a\0b"] {
            assert_eq!(
                download_target_for(&TransferManager::new(), &dir, remote, false).err(),
                Some(TRANSFER_UNSAFE_NAME),
                "{remote:?}"
            );
        }
    }

    #[test]
    fn windows_rules_apply_when_the_receiver_is_windows() {
        use crate::errors::codes::TRANSFER_NAME_NOT_FOR_WINDOWS;
        let dir = scratch("win");
        for remote in ["/srv/a\\b", "/srv/C:x", "/srv/aux.c", "/srv/NUL", "/srv/..\\..\\x"] {
            assert_eq!(
                download_target_for(&TransferManager::new(), &dir, remote, true).err(),
                Some(TRANSFER_NAME_NOT_FOR_WINDOWS),
                "{remote}"
            );
            // На других системах те же имена — обычные буквы. На самой Windows
            // «\» и «:» — не одна часть пути, и второй рубеж их отвергнет.
            if !cfg!(windows) {
                assert!(
                    download_target_for(&TransferManager::new(), &dir, remote, false).is_ok(),
                    "{remote}"
                );
            }
        }
    }

    #[test]
    fn the_two_name_refusals_have_their_own_codes() {
        use super::tree_error_code;
        use crate::transfers::tree::{TreeError, NAME_NOT_FOR_WINDOWS, UNSAFE_NAME};
        let err = |message: &str| TreeError { path: "a".into(), message: message.into() };
        assert_eq!(
            tree_error_code("t", &err(UNSAFE_NAME)),
            crate::errors::codes::TRANSFER_UNSAFE_NAME
        );
        assert_eq!(
            tree_error_code("t", &err(NAME_NOT_FOR_WINDOWS)),
            crate::errors::codes::TRANSFER_NAME_NOT_FOR_WINDOWS
        );
    }

    use super::numbered_name;

    #[test]
    fn the_number_goes_before_the_extension() {
        assert_eq!(numbered_name("отчёт.txt", 2), "отчёт (2).txt");
        assert_eq!(numbered_name("archive.tar.gz", 3), "archive.tar (3).gz");
        assert_eq!(numbered_name("Makefile", 2), "Makefile (2)");
        assert_eq!(numbered_name(".bashrc", 2), ".bashrc (2)");
    }
}
