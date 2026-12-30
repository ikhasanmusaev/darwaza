//! Передача файлов между компьютером и сервером для агента (#212).
//!
//! Отдельно от `tools.rs`, где живут сами инструменты: здесь нет ни окна
//! подтверждения, ни журнала, ни `AppHandle` — только файлы и SFTP. Поэтому это
//! можно проверить живым тестом против настоящего sshd, а инструменты поверх
//! этого — нет.
//!
//! Решение владельца 2026-09-17: агенту разрешены **любые** локальные пути, но
//! всё, что трогает файлы, — и скачивание, и загрузка — идёт только после
//! подтверждения. Подтверждение само по себе защищает, пока его читают,
//! поэтому здесь строже то, что влияет на *показанное* человеку: путь в плане
//! обязан быть тем путём, по которому пойдёт запись.

use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use std::path::{Component, Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Сколько байт за раз гоняем. Как в файловом браузере приложения.
const CHUNK: usize = 32 * 1024;

/// Суффикс копии, в которую уходит заменяемый файл на сервере.
///
/// Тот же, что у правки файла (`darwaza_write_file`): человек, увидевший
/// `.darwaza-bak`, должен понимать, откуда он, не разбираясь, каким
/// инструментом его сделали.
pub const BACKUP_SUFFIX: &str = ".darwaza-bak";

/// Суффикс недокачанного файла на компьютере.
const PART_SUFFIX: &str = ".darwaza-part";

/// `~\путь` — только на Windows: там обратная косая черта разделяет каталоги.
/// На unix это обычный символ имени файла, и раскрывать её значило бы менять
/// смысл пути.
fn tilde_backslash(raw: &str) -> Option<&str> {
    if cfg!(windows) {
        raw.strip_prefix("~\\")
    } else {
        None
    }
}

/// Разобрать локальный путь из запроса агента.
///
/// Требуется **абсолютный** путь (или начинающийся с `~`). Относительный
/// читался бы от каталога, в котором запущено приложение, — а его не знают ни
/// агент, ни человек, подтверждающий план. Подтверждение пути, который
/// означает не то, что написано, ничего не стоит.
///
/// По той же причине отвергаются `..`: `/home/u/x/../.ssh/id_ed25519` в плане
/// выглядит как файл в `x`, а пишется в `.ssh`.
pub fn local_path(raw: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("не указан локальный путь".to_string());
    }

    let path = if raw == "~" {
        home.ok_or("не удалось определить домашний каталог")?
            .to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| tilde_backslash(raw)) {
        home.ok_or("не удалось определить домашний каталог")?
            .join(rest)
    } else {
        PathBuf::from(raw)
    };

    if !path.is_absolute() {
        return Err(format!(
            "локальный путь должен быть абсолютным или начинаться с ~: '{raw}'"
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "в локальном пути не должно быть '..': человек подтверждает то, что видит, \
             а запись ушла бы в другое место — '{raw}'"
        ));
    }
    Ok(path)
}

/// Размер для человека: «12,3 МБ». План читают, а не разбирают.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["байт", "КБ", "МБ", "ГБ"];
    if bytes < 1024 {
        return format!("{bytes} байт");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{:.1} {}", value, UNITS[unit]).replace('.', ",")
}

/// Что лежит по пути на сервере. `Ok(None)` — ничего.
///
/// «Нет файла» и «нет доступа» различаются намеренно: второе — не повод
/// считать путь свободным и писать поверх.
pub async fn remote_kind(
    sftp: &SftpSession,
    path: &str,
) -> Result<Option<(FileType, u64)>, String> {
    match sftp.metadata(path.to_string()).await {
        Ok(meta) => Ok(Some((meta.file_type(), meta.size.unwrap_or(0)))),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(e) => Err(format!("{path}: {e}")),
    }
}

/// Настоящий путь на сервере: ссылки и `..` раскрыты.
///
/// Читать надо именно по нему: проверенное имя ничего не говорит о файле, если
/// это ссылка на другой.
pub async fn real_path(sftp: &SftpSession, path: &str) -> Result<String, String> {
    let real = sftp
        .canonicalize(path.to_string())
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    // Некоторые серверы отвечают на realpath тем же путём, не раскрыв ссылку.
    match sftp.symlink_metadata(real.clone()).await {
        Ok(meta) if meta.file_type() == FileType::Symlink => Err(format!(
            "{path}: это ссылка, а сервер не сообщает, куда она ведёт; назовите сам файл"
        )),
        _ => Ok(real),
    }
}

/// Сколько байт с начала файла смотреть, прежде чем отдать его целиком.
const HEAD_LIMIT: u64 = 64 * 1024;

/// Начало файла: по нему узнаём закрытый ключ под обычным именем.
pub async fn head(sftp: &SftpSession, path: &str) -> Result<Vec<u8>, String> {
    let file = sftp
        .open(path.to_string())
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    let mut bytes = Vec::new();
    file.take(HEAD_LIMIT)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    Ok(bytes)
}

/// Скачать файл с сервера на компьютер.
///
/// Пишется во временный файл рядом с целевым и переименовывается в конце.
/// Оборванная посреди передача не оставляет на месте нужного файла половину —
/// ровно так 31 августа обнулился CHANGELOG: открытие на запись обрезало
/// файл, а запись упала.
pub async fn download(sftp: &SftpSession, remote: &str, local: &Path) -> Result<u64, String> {
    let parent = local
        .parent()
        .ok_or_else(|| format!("у пути нет каталога: {}", local.display()))?;
    if !parent.is_dir() {
        // Создавать каталоги самим не будем: человек подтверждал файл, а не
        // новое дерево каталогов на своём диске.
        return Err(format!("каталога нет: {}", parent.display()));
    }
    if local.is_dir() {
        return Err(format!(
            "по этому пути каталог, а не файл: {}",
            local.display()
        ));
    }

    let part = {
        let mut name = local
            .file_name()
            .ok_or_else(|| format!("у пути нет имени файла: {}", local.display()))?
            .to_os_string();
        name.push(PART_SUFFIX);
        local.with_file_name(name)
    };

    let result = copy_to_part(sftp, remote, &part).await;
    match result {
        Ok(total) => {
            // Заменяется существующий файл — права у него остаются прежние
            // (исполняемый файл не должен терять право на запуск). Не вышло —
            // не повод бросать скачанное.
            if let Ok(meta) = std::fs::metadata(local) {
                if meta.is_file() {
                    let _ = std::fs::set_permissions(&part, meta.permissions());
                }
            }
            if let Err(e) = tokio::fs::rename(&part, local).await {
                // Скачанное не оставляем лежать, прежний файл не тронут.
                let _ = tokio::fs::remove_file(&part).await;
                return Err(rename_error(local, &e));
            }
            crate::download_mark::mark_downloaded(local);
            Ok(total)
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            Err(e)
        }
    }
}

async fn copy_to_part(sftp: &SftpSession, remote: &str, part: &Path) -> Result<u64, String> {
    // Конвейером: обычное чтение ждёт круговой путь на каждые 32 КиБ.
    let mut source = crate::sftp::fast_read::open(sftp, remote).await?;
    // Новым файлом, а не `File::create`: подложенный `имя.darwaza-part` в виде
    // ссылки увёл бы запись в чужой файл (ревью 2026-12-04, D1).
    let mut target = crate::transfers::resume::open_part(part, 0)
        .await
        .map_err(|e| format!("{}: {e}", part.display()))?;

    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = source
            .read(&mut buf)
            .await
            .map_err(|e| format!("{remote}: {e}"))?;
        if n == 0 {
            break;
        }
        target
            .write_all(&buf[..n])
            .await
            .map_err(|e| format!("{}: {e}", part.display()))?;
        total += n as u64;
    }
    // sync_all, а не flush: до переименования данные обязаны быть на диске,
    // иначе сбой питания оставит на месте нужного файла пустоту.
    target
        .sync_all()
        .await
        .map_err(|e| format!("{}: {e}", part.display()))?;
    Ok(total)
}

/// Итог загрузки на сервер.
#[derive(Debug, PartialEq, Eq)]
pub struct UploadOutcome {
    pub bytes: u64,
    /// Куда сохранён заменённый файл, если он был.
    pub backup: Option<String>,
}

/// Загрузить файл с компьютера на сервер.
///
/// Заменяемый файл не перезаписывается, а **переименовывается** в копию: это
/// мгновенно при любом размере и не читает старое содержимое целиком. Если
/// загрузка оборвалась, копия возвращается на место.
pub async fn upload(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
) -> Result<UploadOutcome, String> {
    let mut source = tokio::fs::File::open(local)
        .await
        .map_err(|e| format!("{}: {e}", local.display()))?;
    if !source
        .metadata()
        .await
        .map_err(|e| format!("{}: {e}", local.display()))?
        .is_file()
    {
        return Err(format!("это не файл: {}", local.display()));
    }

    place(sftp, remote, &mut source, &local.display().to_string()).await
}

/// Скопировать файл с одного сервера на другой, не касаясь диска человека
/// (#222).
///
/// Через приложение, а не `scp` между серверами: второе требует, чтобы они
/// видели друг друга по сети и чтобы у одного был ключ от другого. При
/// переезде верно обычно ни то, ни другое — а приложение подключено к обоим
/// уже сейчас.
///
/// Содержимое идёт **потоком**: кусок прочитали с одного, тут же записали на
/// другой. Промежуточного файла нет, поэтому размер копируемого не упирается
/// ни в место на диске человека, ни в память.
pub async fn copy_between(
    from: &SftpSession,
    from_path: &str,
    to: &SftpSession,
    to_path: &str,
) -> Result<UploadOutcome, String> {
    match remote_kind(from, from_path).await? {
        None => return Err(format!("на исходном сервере нет файла: {from_path}")),
        Some((FileType::Dir, _)) => {
            return Err(format!(
                "на исходном сервере по этому пути каталог: {from_path}"
            ))
        }
        Some(_) => {}
    }

    let mut source = crate::sftp::fast_read::open(from, from_path).await?;

    place(to, to_path, &mut source, from_path).await
}

/// Положить содержимое из любого источника в файл на сервере.
///
/// Общая часть загрузки с компьютера и копирования между серверами. Разделять
/// её нельзя: откладывание прежнего файла в копию и возврат копии на место при
/// обрыве — единственное, что стоит между ошибкой и потерей чужого конфига.
/// Два похожих куска кода расходятся, и расходится обычно как раз обработка
/// неудачи, которую некому проверять.
///
/// `source_name` нужен только для сообщений: в них должно быть видно, откуда
/// шли данные.
async fn place<R>(
    sftp: &SftpSession,
    remote: &str,
    source: &mut R,
    source_name: &str,
) -> Result<UploadOutcome, String>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let existing = remote_meta(sftp, remote).await?;
    // Права заменяемого файла: новый создаётся сразу с ними (ревью 2026-12-04, E2).
    let mode = existing
        .as_ref()
        .and_then(|m| m.permissions)
        .map(|p| p & 0o7777);
    // Владелец и группа: под root новый файл был бы `root:root`, и служба,
    // читавшая `www-data:www-data 0640`, перестала бы его читать (E4).
    let owner = existing.as_ref().and_then(|m| m.uid.zip(m.gid));
    let backup = match existing {
        None => None,
        Some(meta) if meta.file_type() == FileType::Dir => {
            return Err(format!("на сервере по этому пути каталог: {remote}"));
        }
        Some(_) => {
            let backup = format!("{remote}{BACKUP_SUFFIX}");
            make_room(sftp, &backup).await?;
            sftp.rename(remote.to_string(), backup.clone())
                .await
                .map_err(|e| format!("не удалось отложить прежний файл {remote}: {e}"))?;
            Some(backup)
        }
    };

    match write_remote(sftp, source, remote, source_name, mode).await {
        Ok(bytes) => {
            restore_owner(sftp, remote, owner).await;
            Ok(UploadOutcome { bytes, backup })
        }
        Err(WriteError {
            message: e,
            created,
        }) => {
            // Удаляем только то, что создали сами. С `EXCLUDE` создание
            // отказывает, если по пути уже что-то есть, — это чужое, и
            // трогать его нельзя.
            if created {
                let _ = sftp.remove_file(remote.to_string()).await;
            }
            let restored = match &backup {
                Some(b) => sftp.rename(b.clone(), remote.to_string()).await.is_ok(),
                None => true,
            };
            Err(if restored {
                format!("передача оборвалась, на сервере всё как было: {e}")
            } else {
                format!(
                    "передача оборвалась, и прежний файл НЕ вернулся на место — он лежит в {}: {e}",
                    backup.as_deref().unwrap_or("?")
                )
            })
        }
    }
}

/// Понятный отказ, когда файл на месте не заменить. На Windows так бывает со
/// своей же запущенной программой: поверх работающего `.exe` ничего не
/// переименуется.
fn rename_error(local: &Path, e: &std::io::Error) -> String {
    if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) {
        return format!(
            "файл {} занят: если это Darwaza или darwaza-mcp, закройте их и повторите; прежний файл не тронут",
            local.display()
        );
    }
    format!("не удалось поставить файл на место {}: {e}", local.display())
}

/// Освободить имя копии: прежняя уходит в `….darwaza-bak.1`, а не стирается
/// (A9). Иначе вторая неудачная загрузка подряд уносила последнюю рабочую
/// версию. SFTP не переименовывает поверх, поэтому самую старую убираем.
async fn make_room(sftp: &SftpSession, backup: &str) -> Result<(), String> {
    if !exists(sftp, backup).await? {
        return Ok(());
    }
    let older = format!("{backup}.1");
    if exists(sftp, &older).await? {
        sftp.remove_file(older.clone())
            .await
            .map_err(|e| format!("{older}: {e}"))?;
    }
    sftp.rename(backup.to_string(), older.clone())
        .await
        .map_err(|e| format!("{backup} → {older}: {e}"))
}

/// Есть ли что-нибудь по этому пути, включая битую ссылку.
async fn exists(sftp: &SftpSession, path: &str) -> Result<bool, String> {
    match sftp.symlink_metadata(path.to_string()).await {
        Ok(_) => Ok(true),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(false),
        Err(e) => Err(format!("{path}: {e}")),
    }
}

/// Положить рядом с файлом копию его содержимого и вернуть её путь.
///
/// С правами самого файла, а не по умолчанию: копия `.env` с `0600` лежала бы
/// рядом с ним открытой всем (A7).
pub async fn write_backup(sftp: &SftpSession, path: &str, data: &[u8]) -> Result<String, String> {
    let mode = remote_meta(sftp, path)
        .await?
        .and_then(|m| m.permissions)
        .map_or(0o600, |p| p & 0o777);
    let backup = format!("{path}{BACKUP_SUFFIX}");
    make_room(sftp, &backup).await?;
    let mut source = data;
    match write_remote(sftp, &mut source, &backup, path, Some(mode)).await {
        Ok(_) => Ok(backup),
        Err(e) => {
            if e.created {
                let _ = sftp.remove_file(backup).await;
            }
            Err(e.message)
        }
    }
}

/// На Windows `canonicalize` отдаёт `\\?\C:\…`, а сравниваем мы с `C:\…`: без
/// снятия префикса списки мест и папка установки не совпали бы никогда.
#[cfg(windows)]
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(not(windows))]
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Путь с раскрытыми ссылками, даже если его хвоста ещё нет: раскрывается
/// ближайший существующий родитель, остальное дописывается как есть. Для
/// нового файла в несуществующем каталоге `canonicalize` целиком бесполезен.
pub fn resolve(path: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(real) = current.canonicalize() {
            let mut real = without_verbatim_prefix(real);
            for part in tail.iter().rev() {
                real.push(part);
            }
            return real;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                current = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Путь для сравнения. На Windows и macOS регистр в именах не различают:
/// `~/.SSH` — тот же каталог, что `~/.ssh`.
pub fn fold(path: &Path) -> PathBuf {
    #[cfg(any(windows, target_os = "macos"))]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        path.to_path_buf()
    }
}

/// Ключи и вход на компьютер.
const KEYS: &[&str] = &[".ssh", ".gnupg"];

/// То, что выполняется само при входе или запуске сессии.
const RUNS_AT_LOGIN: &[&str] = &[
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".profile",
    ".zshrc",
    ".zprofile",
    ".zshenv",
    ".zlogin",
    ".zlogout",
    ".xprofile",
    ".xsessionrc",
    ".xinitrc",
    ".pam_environment",
    ".config/fish",
    ".config/autostart",
    ".config/systemd",
    ".config/environment.d",
    ".config/plasma-workspace/env",
    ".local/share/applications",
    ".bash_aliases",
    ".tmux.conf",
    ".config/tmux",
    ".config/i3",
    ".config/sway",
    ".config/hypr",
    ".config/openbox",
    ".config/lxsession",
    ".config/labwc",
    // Библиотеки Python пользователя: `*.pth` и `usercustomize.py` запускаются
    // при каждом старте интерпретатора.
    ".local/lib",
    "Library/Python",
    "Library/LaunchAgents",
    "AppData/Roaming/Microsoft/Windows/Start Menu",
];

/// Профили PowerShell: тоже выполняются при запуске.
const POWERSHELL: &[&str] = &[
    "Documents/WindowsPowerShell",
    "Documents/PowerShell",
    ".config/powershell",
];

/// Настройки помощников и редакторов: через них запускаются команды.
const TOOL_SETTINGS: &[&str] = &[
    ".claude",
    ".codex",
    ".cursor",
    ".gemini",
    ".config/Code/User",
    ".config/claude",
    "AppData/Roaming/Code/User",
    "Library/Application Support/Code/User",
    ".vscode",
];

/// Настройки средств разработки: подмена сборки, адреса пакетов, токены.
const DEV_SETTINGS: &[&str] = &[
    ".gitconfig",
    ".config/git",
    ".npmrc",
    ".yarnrc",
    ".cargo/config",
    ".cargo/config.toml",
    ".cargo/bin",
    ".config/nvim",
    ".vimrc",
    ".config/pip",
    ".pypirc",
    ".netrc",
    ".docker/config.json",
    ".kube",
    ".aws",
];

/// Что читать нельзя без вопроса: хранилища паролей, профили браузеров, истории.
const PRIVATE_DATA: &[&str] = &[
    ".mozilla",
    ".config/google-chrome",
    ".config/chromium",
    ".config/BraveSoftware",
    "snap/firefox",
    ".password-store",
    ".local/share/keyrings",
    ".config/gh",
    ".config/rclone",
    ".config/gcloud",
    ".config/doctl",
    ".config/vivaldi",
    ".config/microsoft-edge",
    ".config/opera",
    ".config/keepassxc",
    ".local/share/keepassxc",
    ".config/Bitwarden",
    ".config/1Password",
    ".local/share/gnome-keyring",
    ".thunderbird",
    ".var/app/org.mozilla.firefox",
    "snap/chromium",
    ".git-credentials",
    ".azure",
    ".gem/credentials",
    ".m2/settings.xml",
    ".terraform.d",
    ".local/share/TelegramDesktop",
    ".local/share/Signal",
    ".config/Signal",
    ".config/discord",
    ".config/Slack",
    "snap/telegram-desktop",
    "AppData/Roaming/Telegram Desktop",
    "AppData/Roaming/Signal",
    "Library/Application Support/Telegram Desktop",
    "Library/Application Support/Signal",
    "Library/Application Support/discord",
    "Library/Application Support/Slack",
    "AppData/Roaming/Mozilla",
    "AppData/Local/Microsoft/Edge",
    "AppData/Roaming/Bitwarden",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/1Password",
    ".bash_history",
    ".zsh_history",
    "Library/Keychains",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "AppData/Local/Google/Chrome",
];

/// Системные каталоги: запись туда меняет компьютер для всех.
const SYSTEM_DIRS: &[&str] = &[
    "/etc",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/boot",
    "/System",
    "/Library/LaunchDaemons",
    "/Library/LaunchAgents",
    "/private/etc",
    "/var/spool/cron",
    r"C:\Windows",
    r"C:\Program Files",
    r"C:\Program Files (x86)",
    r"C:\ProgramData",
];

/// Файлы, в которых по имени лежат секреты, где бы они ни были: ключи и
/// сертификаты с закрытой частью, `id_*`, `.env`, хранилища паролей.
fn secret_file_name(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
        return false;
    };
    // Один список с сервером; здесь он только строже.
    if super::secrets::secret_name(&name).is_some() {
        return true;
    }
    if name.starts_with("id_") || name == ".env" || name.starts_with(".env.") || name.ends_with(".env") {
        return true;
    }
    matches!(
        name.as_str(),
        ".netrc" | "_netrc" | ".git-credentials" | "credentials.json" | ".npmrc" | ".pypirc" | ".pgpass"
            | ".my.cnf" | ".bash_history" | ".zsh_history" | ".envrc" | ".vault-token"
            | "credentials.toml"
    ) || name.starts_with("terraform.tfstate")
        || path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .is_some_and(|e| {
                matches!(
                    e.as_str(),
                    "pem" | "key" | "p12" | "pfx" | "kdbx" | "ppk" | "tfvars" | "jks" | "keystore" | "ovpn" | "gpg" | "age"
            )
        })
}

/// `.git/config` проекта: в нём бывают адреса с паролями и токенами.
fn is_git_config(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("config"))
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(".git"))
}

/// Файлы проекта, которые выполняются сами: хуки и настройки git, задачи
/// редактора, `.envrc`, `.npmrc`. Где бы проект ни лежал.
fn runs_with_project(path: &Path) -> bool {
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let name = parts.last().map(String::as_str).unwrap_or("");
    if matches!(
        name,
        ".envrc" | ".npmrc" | ".pypirc" | ".gitmodules" | ".gitattributes" | ".pre-commit-config.yaml"
    ) {
        return true;
    }
    for (i, part) in parts.iter().enumerate() {
        let after = parts.get(i + 1).map(String::as_str);
        // Весь `.git`: хуки, настройки, фильтры, `info/attributes`.
        if matches!(part.as_str(), ".git" | ".husky" | ".devcontainer") {
            return true;
        }
        if part == ".vscode" && matches!(after, Some("tasks.json" | "settings.json" | "launch.json")) {
            return true;
        }
        if part == ".cargo" && matches!(after, Some("config" | "config.toml")) {
            return true;
        }
    }
    false
}

/// Каталоги с программами в домашнем, которых может не быть в PATH
/// приложения, запущенного не из терминала.
const USER_BIN_DIRS: &[&str] = &[
    ".local/bin",
    "bin",
    "go/bin",
    ".bun/bin",
    ".deno/bin",
    ".npm-global/bin",
    ".volta/bin",
    ".pyenv/shims",
    ".local/share/pnpm",
    ".cargo/bin",
];

/// Лежит ли путь в каталоге программ: из PATH (кроме «.» и пустых) и из
/// `USER_BIN_DIRS`. Новое имя там — это новая команда, поэтому спрашивает,
/// а замена по списку из настроек проходит.
pub fn on_user_path(path: &Path, home: Option<&Path>) -> bool {
    on_path_dirs(path, home, std::env::var_os("PATH").as_deref())
}

fn on_path_dirs(path: &Path, home: Option<&Path>, path_var: Option<&std::ffi::OsStr>) -> bool {
    let path = fold(&resolve(path));
    if let Some(home) = home {
        let home = fold(&resolve(home));
        if USER_BIN_DIRS.iter().any(|d| path.starts_with(home.join(d))) {
            return true;
        }
    }
    let Some(var) = path_var else { return false };
    std::env::split_paths(var)
        .filter(|d| d.is_absolute() && d.as_os_str() != ".")
        .any(|d| path.starts_with(fold(&resolve(&d))))
}

fn inside_any(inside: &Path, list: &[&str]) -> bool {
    list.iter().any(|p| inside.starts_with(fold(Path::new(p))))
}

fn classify(
    path: &Path,
    home: Option<&Path>,
    own: &[PathBuf],
    reading: bool,
) -> Option<&'static str> {
    let path = fold(&resolve(path));
    if own.iter().any(|dir| path.starts_with(fold(&resolve(dir)))) {
        return Some("данные самой Darwaza");
    }
    if reading && (secret_file_name(&path) || is_git_config(&path)) {
        return Some("файл с ключом или секретами");
    }
    if !reading && SYSTEM_DIRS.iter().any(|d| path.starts_with(fold(&resolve(Path::new(d))))) {
        return Some("системный каталог");
    }
    if !reading && runs_with_project(&path) {
        return Some("файл, который запускается вместе с проектом или редактором");
    }
    let home = fold(&resolve(home?));
    let inside = path.strip_prefix(&home).ok()?;
    if inside_any(inside, KEYS) {
        return Some("ключи и доступ SSH на этом компьютере");
    }
    if inside_any(inside, RUNS_AT_LOGIN) || inside_any(inside, POWERSHELL) {
        return Some("то, что выполняется само при входе в систему");
    }
    if inside_any(inside, TOOL_SETTINGS) {
        return Some("настройки помощников и редакторов, через них запускаются команды");
    }
    if inside_any(inside, DEV_SETTINGS) {
        return Some("настройки средств разработки");
    }
    if reading && inside_any(inside, PRIVATE_DATA) {
        return Some("пароли, профили браузеров или история команд");
    }
    None
}

/// Что особенного в локальном пути, куда просят записать (A9).
///
/// Запись не запрещаем — любые пути разрешил владелец (2026-09-17), — но по
/// одному пути в плане не видно, что это доступ к компьютеру или база Darwaza.
/// Каталог раскрываем по ссылкам, в том числе когда самого файла (и даже
/// каталога) ещё нет, а регистр на Windows и macOS не различаем.
pub fn sensitive_local(path: &Path, home: Option<&Path>, own: &[PathBuf]) -> Option<&'static str> {
    classify(path, home, own, false)
}

/// То же для **чтения** (загрузка на сервер): к записи добавлены пароли,
/// профили браузеров и истории команд.
pub fn sensitive_local_read(
    path: &Path,
    home: Option<&Path>,
    own: &[PathBuf],
) -> Option<&'static str> {
    classify(path, home, own, true)
}

/// Как путь соотносится со списком разрешённых владельцем.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allowed {
    No,
    /// Внутри разрешённой папки.
    InDir,
    /// Это ровно тот файл, который разрешён.
    ExactFile,
}

/// Лежит ли путь в разрешённом месте. Список хранит раскрытые пути.
pub fn allowed_by(path: &Path, allowed: &[PathBuf]) -> Allowed {
    let path = fold(&resolve(path));
    for entry in allowed {
        let entry_folded = fold(entry);
        if path == entry_folded {
            return if entry.is_dir() {
                Allowed::No
            } else {
                Allowed::ExactFile
            };
        }
        if entry.is_dir() && path.starts_with(&entry_folded) {
            return Allowed::InDir;
        }
    }
    Allowed::No
}

/// Сама программа или `darwaza-mcp` — единственные файлы, которые при доверии
/// заменяются без окна. Другие файлы в папке установки (а при установке в
/// `~/.local/bin` там лежит и чужое) спрашивают.
pub fn is_darwaza_binary(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
        return false;
    };
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    matches!(name, "darwaza" | "darwaza-mcp")
}

/// Какие папки считать «данными самой Darwaza» для этого пути. Файл прямо в
/// папке установки, названный в списке точным путём, заменяется без окна (так
/// ставится новая сборка): для него остаются только папки данных. Для всего
/// остального — и папки данных, и папка установки.
pub fn own_for<'a>(
    path: &Path,
    write: bool,
    replaceable: &[PathBuf],
    install: Option<&Path>,
    data: &'a [PathBuf],
    all: &'a [PathBuf],
) -> &'a [PathBuf] {
    let Some(install) = install else { return all };
    let install = fold(&resolve(install));
    let real = fold(&resolve(path));
    // Только сам путь, без ссылок: после раскрытия он должен совпасть с названным.
    if fold(path) != real {
        return all;
    }
    if write
        && is_darwaza_binary(path)
        && allowed_by(path, replaceable) == Allowed::ExactFile && real.parent() == Some(install.as_path()) {
        data
    } else {
        all
    }
}

/// Файл прямо в папке установки (программа и `darwaza-mcp`).
pub fn is_install_file(path: &Path, install: Option<&Path>) -> bool {
    let Some(install) = install else { return false };
    fold(&resolve(path)).parent() == Some(fold(&resolve(install)).as_path())
}

/// Проверить запись списка разрешённых папок и вернуть её в раскрытом виде.
///
/// Отказ: нет такого пути, корень, домашний каталог и всё выше него, весь
/// `~/.local/bin` (в нём — только точные файлы) и места из `sensitive_local`.
pub fn validate_allowed(
    raw: &str,
    home: Option<&Path>,
    own: &[PathBuf],
    install: Option<&Path>,
) -> Result<PathBuf, String> {
    // Ошибки возвращаются кодами `errors.*`: их показывает окно настроек, а
    // русский текст из Rust он заменил бы общей фразой (#177).
    let given = local_path(raw, home).map_err(|_| "errors.trustDirMissing".to_string())?;
    if !given.exists() {
        return Err("errors.trustDirMissing".to_string());
    }
    let real = resolve(&given);
    if real.parent().is_none() {
        return Err("errors.trustDirRoot".to_string());
    }
    if let Some(home) = home {
        let home = fold(&resolve(home));
        let folded = fold(&real);
        if home.starts_with(&folded) {
            return Err("errors.trustDirHome".to_string());
        }
        if real.is_dir() && folded == home.join(".local/bin") {
            return Err("errors.trustDirLocalBin".to_string());
        }
        // Скрытые каталоги прямо в домашнем (`~/.config`, `~/.local`, …) целиком:
        // в них лежат настройки и автозапуск, а список «чувствительного» неполон.
        let hidden_in_home = real.is_dir()
            && folded.parent() == Some(home.as_path())
            && folded
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if hidden_in_home || (real.is_dir() && folded == home.join(".local/share")) {
            return Err("errors.trustDirHidden".to_string());
        }
    }
    if sensitive_local_read(&real, home, own).is_some() {
        return Err("errors.trustDirSensitive".to_string());
    }
    // Папка установки: в список можно только сам файл в ней (darwaza,
    // darwaza-mcp), но не папку и не вложенное.
    if let Some(install) = install {
        let install = fold(&resolve(install));
        let folded = fold(&real);
        let exact_file = real.is_file()
            && is_darwaza_binary(&real)
            && folded.parent() == Some(install.as_path());
        if (folded.starts_with(&install) || install.starts_with(&folded)) && !exact_file {
            return Err("errors.trustDirSensitive".to_string());
        }
    }
    Ok(real)
}

/// Что лежит по пути на сервере, со всеми атрибутами. `Ok(None)` — ничего.
async fn remote_meta(sftp: &SftpSession, path: &str) -> Result<Option<FileAttributes>, String> {
    match sftp.metadata(path.to_string()).await {
        Ok(meta) => Ok(Some(meta)),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(e) => Err(format!("{path}: {e}")),
    }
}

/// Вернуть файлу прежних владельца и группу, если они другие.
///
/// Без отката при неудаче: сменить владельца на чужого может только root, и
/// обычному пользователю отказ здесь — норма, а не ошибка. Новый файл тогда
/// его собственный, с прежними правами, — как при обычной записи поверх.
async fn restore_owner(sftp: &SftpSession, remote: &str, owner: Option<(u32, u32)>) {
    let Some((uid, gid)) = owner else {
        return;
    };
    let now = match sftp.metadata(remote.to_string()).await {
        Ok(meta) => meta.uid.zip(meta.gid),
        Err(_) => return,
    };
    if !owner_differs(owner, now) {
        return;
    }
    if let Err(e) = sftp
        .set_metadata(remote.to_string(), owner_only(uid, gid))
        .await
    {
        tracing::info!(target: "transfer", "{remote}: владелец {uid}:{gid} не возвращён: {e}");
    }
}

fn owner_differs(before: Option<(u32, u32)>, now: Option<(u32, u32)>) -> bool {
    before.is_some() && now.is_some() && before != now
}

/// Атрибуты только с владельцем и группой (не `default()`: см. `sftp::mode_only`).
fn owner_only(uid: u32, gid: u32) -> FileAttributes {
    FileAttributes {
        uid: Some(uid),
        gid: Some(gid),
        ..FileAttributes::empty()
    }
}

/// Ошибка записи и признак, успели ли мы создать файл (его тогда убирают).
struct WriteError {
    message: String,
    created: bool,
}

/// Флаги создания: `EXCLUDE` (`O_EXCL`) обязателен.
///
/// К этому моменту по пути ничего нет: прежний файл отложен в `.bak`. Если
/// что-то появилось — это чужое. Без `EXCLUDE` `sftp-server` пошёл бы по
/// подставленной символической ссылке, и под root текст лёг бы поверх
/// `/etc/shadow` (ревью 2026-12-04, R3). `O_EXCL` по ссылкам не ходит.
fn create_flags() -> OpenFlags {
    OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE | OpenFlags::EXCLUDE
}

/// Атрибуты при создании. С правами прежнего файла новый **рождается** с
/// ними, а не с `0644`. Иначе пока шла загрузка, `.env` с `0600` мог открыть
/// любой пользователь сервера и оставить себе дескриптор (ревью 2026-12-04,
/// E2). Сервер ещё накладывает свой umask, поэтому права только уже прежних,
/// не шире. Точные права ставятся после записи.
fn create_attributes(mode: Option<u32>) -> FileAttributes {
    FileAttributes {
        permissions: mode,
        ..FileAttributes::empty()
    }
}

async fn write_remote<R>(
    sftp: &SftpSession,
    source: &mut R,
    remote: &str,
    source_name: &str,
    mode: Option<u32>,
) -> Result<u64, WriteError>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let fail = |created: bool| move |message: String| WriteError { message, created };
    let mut target = sftp
        .open_with_flags_and_attributes(remote.to_string(), create_flags(), create_attributes(mode))
        .await
        .map_err(|e| format!("{remote}: {e}"))
        .map_err(fail(false))?;
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = source
            .read(&mut buf)
            .await
            .map_err(|e| format!("чтение {source_name}: {e}"))
            .map_err(fail(true))?;
        if n == 0 {
            break;
        }
        target
            .write_all(&buf[..n])
            .await
            .map_err(|e| format!("{remote}: {e}"))
            .map_err(fail(true))?;
        total += n as u64;
    }
    // shutdown, а не flush: закрытие по Drop глотает ошибку (#208).
    target
        .shutdown()
        .await
        .map_err(|e| format!("{remote}: {e}"))
        .map_err(fail(true))?;
    if let Some(mode) = mode {
        // umask сервера мог срезать биты (`0664` → `0644`): ставим ровно
        // прежние. Не вышло — это ошибка, и загрузка откатывается: файл с
        // чужими правами хуже прежнего файла.
        sftp.set_metadata(remote.to_string(), crate::sftp::mode_only(mode))
            .await
            .map_err(|e| format!("{remote}: права {mode:o} не восстановлены: {e}"))
            .map_err(fail(true))?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Запись в доступ к компьютеру и в базу Darwaza называется в плане (A9).
    #[test]
    fn a_sensitive_local_path_is_named() {
        let home = home();
        let own = vec![home.join("data-darwaza")];
        let what = |p: &str| sensitive_local(&home.join(p), Some(&home), &own);
        assert!(what(".ssh/config").is_some());
        assert!(what(".bashrc").is_some());
        assert!(what("data-darwaza/db.sqlite").unwrap().contains("Darwaza"));
        assert!(what("Downloads/app.log").is_none());
        assert!(what(".sshx/file").is_none());
    }

    #[test]
    fn more_places_that_run_by_themselves_or_hold_secrets_are_named() {
        let home = home();
        let own: Vec<PathBuf> = Vec::new();
        for place in [
            ".bash_login",
            ".config/fish/config.fish",
            ".xprofile",
            ".xsessionrc",
            ".pam_environment",
            ".config/environment.d/a.conf",
            ".local/share/applications/a.desktop",
            ".config/plasma-workspace/env/a.sh",
            "Library/LaunchAgents/a.plist",
            "AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/a.bat",
            "Documents/WindowsPowerShell/profile.ps1",
            ".claude/settings.json",
            ".codex/config.toml",
            ".cursor/mcp.json",
            ".config/Code/User/settings.json",
            ".gitconfig",
            ".npmrc",
            ".cargo/config.toml",
            ".config/nvim/init.lua",
        ] {
            assert!(
                sensitive_local(&home.join(place), Some(&home), &own).is_some(),
                "{place}"
            );
        }
        // Чтение шире записи: пароли и профили браузера.
        let browser = home.join(".mozilla/firefox/x/logins.json");
        assert!(sensitive_local(&browser, Some(&home), &own).is_none());
        assert!(sensitive_local_read(&browser, Some(&home), &own).is_some());
        assert!(sensitive_local_read(&home.join(".ssh/id_ed25519"), Some(&home), &own).is_some());
    }

    /// Загрузка с компьютера (#307): секреты по имени и места читаются с окном,
    /// обычные файлы из любой папки — нет.
    #[test]
    fn secrets_are_named_for_reading_wherever_they_lie() {
        let home = home();
        let own: Vec<PathBuf> = Vec::new();
        for place in [
            "work/server.pem",
            "work/a.KEY",
            "work/cert.p12",
            "work/cert.pfx",
            "work/id_rsa",
            "work/.env",
            "work/.env.production",
            "work/prod.env",
            ".pgpass",
            ".my.cnf",
            ".git-credentials",
            ".kube/config",
            ".docker/config.json",
            ".aws/credentials",
            ".config/gcloud/a.json",
            ".azure/a",
            ".bash_history",
            ".local/share/TelegramDesktop/tdata/a",
            ".config/keepassxc/a",
            "proj/.git/config",
            "proj/.envrc",
            "infra/terraform.tfstate",
            "infra/terraform.tfstate.backup",
            "infra/prod.tfvars",
            ".vault-token",
            ".gem/credentials",
            ".m2/settings.xml",
            ".terraform.d/credentials.tfrc.json",
            "keys/a.jks",
            "keys/a.keystore",
            "vpn/a.ovpn",
            "x/a.gpg",
            "x/a.age",
        ] {
            assert!(
                sensitive_local_read(&home.join(place), Some(&home), &own).is_some(),
                "{place}"
            );
        }
        assert!(sensitive_local_read(Path::new("/srv/server.pem"), Some(&home), &own).is_some());
        for place in ["work/build.tar.gz", "Downloads/darwaza", "work/environment.txt"] {
            assert!(
                sensitive_local_read(&home.join(place), Some(&home), &own).is_none(),
                "{place}"
            );
        }
    }

    #[test]
    fn project_files_that_run_by_themselves_are_named_for_writing() {
        let home = home();
        let own: Vec<PathBuf> = Vec::new();
        for place in [
            "proj/.git/hooks/pre-commit",
            "proj/.git/config",
            "proj/.vscode/tasks.json",
            "proj/.vscode/settings.json",
            "proj/.envrc",
            "proj/.npmrc",
            "proj/.git/info/attributes",
            "proj/.husky/pre-commit",
            "proj/.devcontainer/devcontainer.json",
            "proj/.cargo/config.toml",
            "proj/.pre-commit-config.yaml",
            ".local/lib/python3.12/site-packages/a.pth",
            ".bash_aliases",
            ".config/sway/config",
            ".tmux.conf",
        ] {
            assert!(
                sensitive_local(&home.join(place), Some(&home), &own).is_some(),
                "{place}"
            );
        }
        assert!(sensitive_local(&home.join("proj/src/main.rs"), Some(&home), &own).is_none());
        assert!(sensitive_local(Path::new("/etc/cron.d/a"), Some(&home), &own).is_some());
        assert!(sensitive_local(Path::new("/var/spool/cron/crontabs/u"), Some(&home), &own).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn windows_system_dirs_are_named_for_writing() {
        let home = home();
        for place in [r"C:\Windows\x", r"C:\Program Files\a\b.exe", r"C:\ProgramData\x"] {
            assert!(sensitive_local(Path::new(place), Some(&home), &[]).is_some(), "{place}");
        }
    }

    #[test]
    fn user_path_dirs_are_recognised() {
        let home = home();
        assert!(on_user_path(&home.join(".local/bin/tool"), Some(&home)));
        assert!(on_user_path(&home.join("bin/tool"), Some(&home)));
        assert!(!on_user_path(&home.join("work/tool"), Some(&home)));
        assert!(!on_user_path(&home.join(".local/binx/tool"), Some(&home)));
        for place in ["go/bin/x", ".bun/bin/x", ".deno/bin/x", ".npm-global/bin/x", ".pyenv/shims/x"] {
            assert!(on_user_path(&home.join(place), Some(&home)), "{place}");
        }
        let var = std::env::join_paths([
            Path::new(""),
            Path::new("."),
            Path::new("relative/bin"),
            &home.join("tools/bin"),
        ])
        .unwrap();
        assert!(on_path_dirs(&home.join("tools/bin/x"), None, Some(&var)));
        assert!(!on_path_dirs(&home.join("tools/other/x"), None, Some(&var)));
        assert!(!on_path_dirs(Path::new("relative/bin/x"), None, Some(&var)));
    }

    /// Нового файла в ещё не существующем каталоге `canonicalize` не раскроет:
    /// раньше такой путь проходил мимо проверки.
    #[test]
    fn a_missing_parent_does_not_hide_a_sensitive_place() {
        let home = scratch_home("missing-parent");
        let path = home.join(".config/autostart/new-dir/a.desktop");
        assert!(sensitive_local(&path, Some(&home), &[]).is_some());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn case_is_ignored_where_the_filesystem_ignores_it() {
        let home = home();
        assert!(sensitive_local(&home.join(".SSH/id_rsa"), Some(&home), &[]).is_some());
    }

    #[test]
    fn allowed_places_are_exact_for_files_and_recursive_for_dirs() {
        let root = scratch_home("allowed");
        std::fs::create_dir_all(root.join("out")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin/tool"), b"x").unwrap();
        std::fs::write(root.join("bin/other"), b"x").unwrap();
        let allowed = vec![resolve(&root.join("out")), resolve(&root.join("bin/tool"))];

        assert_eq!(allowed_by(&root.join("out/a.bin"), &allowed), Allowed::InDir);
        assert_eq!(allowed_by(&root.join("out/new/sub/a.bin"), &allowed), Allowed::InDir);
        assert_eq!(allowed_by(&root.join("bin/tool"), &allowed), Allowed::ExactFile);
        assert_eq!(allowed_by(&root.join("bin/other"), &allowed), Allowed::No);
        assert_eq!(allowed_by(&root.join("elsewhere/a"), &allowed), Allowed::No);
        assert_eq!(allowed_by(&root.join("out/../bin/other"), &allowed), Allowed::No);
    }

    #[test]
    fn only_exact_files_of_the_install_dir_can_be_listed() {
        let home = scratch_home("install");
        let install = home.join(".local/bin");
        let data = home.join(".local/share/darwaza");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(install.join("darwaza"), b"x").unwrap();
        std::fs::write(install.join("other"), b"x").unwrap();
        std::fs::write(data.join("darwaza.db"), b"x").unwrap();
        let own = vec![data.clone()];
        let check = |p: &Path| validate_allowed(&p.to_string_lossy(), Some(&home), &own, Some(&install));
        assert!(check(&install.join("darwaza")).is_ok());
        // Папка установки целиком и вложенное в неё не подходят, кроме файла.
        assert!(check(&install).is_err());
        std::fs::create_dir_all(install.join("sub")).unwrap();
        std::fs::write(install.join("sub/x"), b"x").unwrap();
        assert!(check(&install.join("sub")).is_err());
        assert!(check(&install.join("sub/x")).is_err());
        // База Darwaza — никогда.
        assert!(check(&data.join("darwaza.db")).is_err());
        assert!(check(&data).is_err());
    }

    #[test]
    fn a_listed_binary_in_the_install_dir_is_replaced_without_a_window() {
        let home = scratch_home("own-for");
        let install = home.join("bin-dir");
        let data = home.join("data-dir");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        for f in ["darwaza", "darwaza-mcp", "other"] {
            std::fs::write(install.join(f), b"x").unwrap();
        }
        std::fs::write(data.join("darwaza.db"), b"x").unwrap();
        let datas = vec![data.clone()];
        let all = vec![data.clone(), install.clone()];
        // В списке и чужой файл: по имени он без окна всё равно не пройдёт.
        let listed = vec![
            resolve(&install.join("darwaza")),
            resolve(&install.join("darwaza-mcp")),
            resolve(&install.join("other")),
        ];
        let asks = |p: PathBuf| {
            let own = own_for(&p, true, &listed, Some(&install), &datas, &all);
            sensitive_local(&p, Some(&home), own).is_some()
        };
        assert!(!asks(install.join("darwaza")), "названный точным путём проходит");
        assert!(!asks(install.join("darwaza-mcp")), "darwaza-mcp проходит");
        assert!(asks(install.join("other")), "соседний файл спрашивает, даже названный в списке");
        assert!(asks(install.join("new-file")), "новый файл в папке установки спрашивает");
        assert!(asks(data.join("darwaza.db")), "база спрашивает");
        #[cfg(unix)]
        {
            let link = install.join("link");
            std::os::unix::fs::symlink(install.join("darwaza"), &link).unwrap();
            let listed_link = vec![link.clone()];
            let own = own_for(&link, true, &listed_link, Some(&install), &datas, &all);
            assert!(sensitive_local(&link, Some(&home), own).is_some(), "ссылка не проходит");
        }
    }

    #[test]
    fn only_the_programs_themselves_can_be_listed_in_the_install_dir() {
        let home = scratch_home("install-names");
        let install = home.join("bin-dir");
        std::fs::create_dir_all(&install).unwrap();
        for f in ["darwaza", "darwaza-mcp", "darwaza.exe", "other", "darwaza-extra"] {
            std::fs::write(install.join(f), b"x").unwrap();
        }
        let check = |f: &str| {
            validate_allowed(&install.join(f).to_string_lossy(), Some(&home), &[], Some(&install))
        };
        assert!(check("darwaza").is_ok());
        assert!(check("darwaza-mcp").is_ok());
        assert!(check("darwaza.exe").is_ok());
        assert!(check("other").is_err());
        assert!(check("darwaza-extra").is_err());
        assert!(is_darwaza_binary(Path::new("/x/Darwaza-MCP.EXE")));
        assert!(!is_darwaza_binary(Path::new("/x/darwaza-extra")));
    }

    #[cfg(windows)]
    #[test]
    fn resolved_paths_have_no_verbatim_prefix_on_windows() {
        let dir = scratch_home("verbatim");
        let real = resolve(&dir);
        assert!(!real.to_string_lossy().starts_with(r"\\?\"), "{}", real.display());
        let missing = resolve(&dir.join("нет").join("файла"));
        assert!(!missing.to_string_lossy().starts_with(r"\\?\"));
        assert!(sensitive_local(Path::new(r"C:\Windows\x"), None, &[]).is_some());
    }

    #[test]
    fn a_too_broad_allowed_place_is_refused() {
        let home = scratch_home("too-broad");
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::write(home.join(".local/bin/mytool"), b"x").unwrap();
        std::fs::create_dir_all(home.join("work")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();

        assert!(validate_allowed("/", Some(&home), &[], None).is_err());
        assert!(validate_allowed(&home.to_string_lossy(), Some(&home), &[], None).is_err());
        assert!(validate_allowed(&home.join(".local/bin").to_string_lossy(), Some(&home), &[], None).is_err());
        assert!(validate_allowed(&home.join(".ssh").to_string_lossy(), Some(&home), &[], None).is_err());
        assert!(validate_allowed(&home.join("нет-такого").to_string_lossy(), Some(&home), &[], None).is_err());
        std::fs::create_dir_all(home.join(".config")).unwrap();
        std::fs::create_dir_all(home.join(".local/share")).unwrap();
        std::fs::create_dir_all(home.join(".config/myapp")).unwrap();
        assert!(validate_allowed(&home.join(".config").to_string_lossy(), Some(&home), &[], None).is_err());
        assert!(validate_allowed(&home.join(".local").to_string_lossy(), Some(&home), &[], None).is_err());
        assert!(validate_allowed(&home.join(".local/share").to_string_lossy(), Some(&home), &[], None).is_err());
        assert!(validate_allowed(&home.join(".config/myapp").to_string_lossy(), Some(&home), &[], None).is_ok());
        assert!(validate_allowed(&home.join("work").to_string_lossy(), Some(&home), &[], None).is_ok());
        assert!(validate_allowed(&home.join(".local/bin/mytool").to_string_lossy(), Some(&home), &[], None).is_ok());
    }

    /// Владелец возвращается, только если он известен и стал другим; в
    /// атрибутах — только он (E4).
    #[test]
    fn the_owner_is_restored_only_when_it_changed() {
        assert!(owner_differs(Some((33, 33)), Some((0, 0))));
        assert!(!owner_differs(Some((33, 33)), Some((33, 33))));
        assert!(!owner_differs(None, Some((0, 0))));
        assert!(!owner_differs(Some((33, 33)), None));
        let a = owner_only(33, 34);
        assert_eq!((a.uid, a.gid), (Some(33), Some(34)));
        assert_eq!(
            (a.size, a.permissions, a.atime, a.mtime),
            (None, None, None, None)
        );
    }

    /// Новый файл создаётся только с правами прежнего и только через `O_EXCL`
    /// (ревью 2026-12-04, E2 и R3).
    #[test]
    fn a_replacing_file_is_created_exclusively_with_the_old_mode() {
        let flags = create_flags();
        assert!(
            flags.contains(OpenFlags::EXCLUDE),
            "без O_EXCL пройдёт подставленная ссылка"
        );
        assert!(flags.contains(OpenFlags::CREATE | OpenFlags::WRITE));

        let a = create_attributes(Some(0o600));
        assert_eq!(a.permissions, Some(0o600));
        assert_eq!(
            (a.size, a.uid, a.gid, a.atime, a.mtime),
            (None, None, None, None, None)
        );
        // Нового файла без прежнего — права решает сервер (umask).
        assert_eq!(create_attributes(None).permissions, None);
    }

    /// Домашний каталог подставной, но абсолютный на той системе, где идёт тест:
    /// `/home/someone` на Windows не абсолютен, и проверка пути отвергала бы его.
    /// Настоящий каталог во временной папке: для проверок, которым нужен диск.
    fn scratch_home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darwaza-transfer-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn home() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\Users\someone")
        } else {
            PathBuf::from("/home/someone")
        }
    }

    #[test]
    fn a_tilde_path_is_expanded_to_home() {
        assert_eq!(
            local_path("~/logs/app.log", Some(&home())).unwrap(),
            home().join("logs").join("app.log")
        );
        // На Windows `~\` — такая же запись домашнего каталога, как `~/`.
        #[cfg(windows)]
        assert_eq!(
            local_path(r"~\logs\app.log", Some(&home())).unwrap(),
            home().join(r"logs\app.log")
        );
        assert_eq!(local_path("~", Some(&home())).unwrap(), home());
    }

    /// Относительный путь читался бы от каталога запуска приложения — его не
    /// знают ни агент, ни человек, подтверждающий план.
    #[test]
    fn a_relative_path_is_refused() {
        assert!(local_path("logs/app.log", Some(&home())).is_err());
        assert!(local_path("./app.log", Some(&home())).is_err());
    }

    /// `..` делает показанный в плане путь не тем, куда пойдёт запись.
    #[test]
    fn a_path_with_parent_components_is_refused() {
        let err = local_path("/home/someone/x/../.ssh/id_ed25519", Some(&home())).unwrap_err();
        assert!(err.contains(".."), "{err}");
        assert!(local_path("~/x/../../etc/passwd", Some(&home())).is_err());
    }

    #[test]
    fn an_empty_path_is_refused() {
        assert!(local_path("   ", Some(&home())).is_err());
    }

    #[test]
    fn sizes_are_written_for_people() {
        assert_eq!(human_size(512), "512 байт");
        assert_eq!(human_size(2048), "2,0 КБ");
        assert_eq!(human_size(5 * 1024 * 1024 + 300 * 1024), "5,3 МБ");
    }
}
