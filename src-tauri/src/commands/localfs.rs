//! Листинг локальной файловой системы для левой колонки файлового браузера (#122).
//!
//! Отдельно от `sftp.rs`: там удалённая сторона, здесь локальная. Структуры
//! записей намеренно продублированы, а не переиспользованы — у локальной ФС
//! свои особенности (symlink'и резолвятся через `std::fs`, путь платформенный),
//! и связывать их одним типом значит потом расплетать.
//!
//! Наружу отдаём **только листинг**: содержимое файлов в WebView не уходит,
//! чтением при выгрузке занимается `sftp_upload` внутри Rust.

use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEntry {
    pub name: String,
    pub path: String,
    pub kind: LocalEntryKind,
    pub size: u64,
    /// Unix-секунды. `None` если ФС не отдала время модификации.
    pub modified: Option<i64>,
    /// Unix-режим вместе с типом, как у записей сервера. На Windows `None`.
    pub permissions: Option<u32>,
    /// Имя владельца, если известно, иначе номер. На Windows `None`.
    pub owner: Option<String>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocalEntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("localfs", e)
}

/// Домашняя директория пользователя — точка входа левой колонки.
#[tauri::command]
pub async fn local_home() -> Result<String, String> {
    let dir = directories::UserDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .ok_or_else(|| "cannot resolve home directory".to_string())?;
    Ok(dir.to_string_lossy().to_string())
}

/// Путь на уровень выше. Для корня возвращает сам корень.
#[tauri::command]
pub async fn local_parent(path: String) -> Result<String, String> {
    let p = PathBuf::from(&path);
    Ok(match p.parent() {
        Some(parent) => parent.to_string_lossy().to_string(),
        None => path,
    })
}

#[tauri::command]
pub async fn local_list(path: String) -> Result<Vec<LocalEntry>, String> {
    let dir = Path::new(&path);
    let mut read = tokio::fs::read_dir(dir)
        .await
        .map_err(|e| format!("read dir '{path}' failed: {e}"))?;

    let mut entries = Vec::new();
    // Номера владельца и группы в порядке записей; имена спрашиваем после.
    let mut ids = Vec::new();
    while let Some(item) = read.next_entry().await.map_err(map_err)? {
        let name = item.file_name().to_string_lossy().to_string();

        // symlink_metadata, а не metadata: иначе битая ссылка уронит весь
        // листинг, а рабочая покажется типом цели, а не ссылкой.
        let meta = match tokio::fs::symlink_metadata(item.path()).await {
            Ok(m) => m,
            // Файл могли удалить между read_dir и stat — пропускаем, а не падаем.
            Err(_) => continue,
        };

        let kind = if meta.is_symlink() {
            LocalEntryKind::Symlink
        } else if meta.is_dir() {
            LocalEntryKind::Dir
        } else if meta.is_file() {
            LocalEntryKind::File
        } else {
            LocalEntryKind::Other
        };

        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);

        #[cfg(unix)]
        let (permissions, uid, gid) = {
            use std::os::unix::fs::MetadataExt;
            (Some(meta.mode()), Some(meta.uid()), Some(meta.gid()))
        };
        #[cfg(not(unix))]
        let (permissions, uid, gid): (Option<u32>, Option<u32>, Option<u32>) = (None, None, None);

        ids.push((uid, gid));
        entries.push(LocalEntry {
            path: item.path().to_string_lossy().to_string(),
            name,
            kind,
            size: meta.len(),
            modified,
            permissions,
            owner: None,
            group: None,
        });
    }

    let names = crate::sftp::owners::local_names(
        ids.iter().filter_map(|(uid, _)| *uid).collect(),
        ids.iter().filter_map(|(_, gid)| *gid).collect(),
    )
    .await;
    for (entry, (uid, gid)) in entries.iter_mut().zip(ids) {
        entry.owner = names.owner(uid);
        entry.group = names.group(gid);
    }

    // Тот же порядок, что и у удалённой панели: папки первыми, дальше по имени.
    entries.sort_by(|a, b| {
        let a_dir = a.kind == LocalEntryKind::Dir;
        let b_dir = b.kind == LocalEntryKind::Dir;
        b_dir
            .cmp(&a_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(entries)
}

// ─────────────────────────────────────────────────────────────────────────
// Правки локальной стороны экрана SFTP
// ─────────────────────────────────────────────────────────────────────────

/// Проверить имя новой записи: одно имя, не путь. `a/b` и `..` вывели бы запись
/// за пределы открытой папки, и человек не увидел бы, где она оказалась.
fn plain_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0');
    if bad {
        return Err("имя не может быть пустым и содержать разделители пути".to_string());
    }
    Ok(name)
}

/// Создать папку `name` внутри `dir`.
#[tauri::command]
pub async fn local_mkdir(dir: String, name: String) -> Result<String, String> {
    let path = Path::new(&dir).join(plain_name(&name)?);
    tokio::fs::create_dir(&path).await.map_err(map_err)?;
    Ok(path.to_string_lossy().to_string())
}

/// Переименовать запись внутри её же папки. Существующую запись не затирает.
#[tauri::command]
pub async fn local_rename(path: String, new_name: String) -> Result<String, String> {
    let from = PathBuf::from(&path);
    let parent = from
        .parent()
        .ok_or_else(|| "у корня нет имени".to_string())?;
    let to = parent.join(plain_name(&new_name)?);
    // `rename` на unix молча затирает существующий файл: проверяем сами.
    if tokio::fs::symlink_metadata(&to).await.is_ok() {
        return Err("запись с таким именем уже есть".to_string());
    }
    tokio::fs::rename(&from, &to).await.map_err(map_err)?;
    Ok(to.to_string_lossy().to_string())
}

/// Удалить файл или **пустую** папку. Папку с содержимым удаляет
/// `local_remove_tree` — после подтверждения с числом файлов (#127).
#[tauri::command]
pub async fn local_remove(path: String, is_dir: bool) -> Result<(), String> {
    if is_dir {
        tokio::fs::remove_dir(&path).await.map_err(map_err)
    } else {
        tokio::fs::remove_file(&path).await.map_err(map_err)
    }
}

/// Корень диска и пустой путь удалять не даём ни при каких условиях.
fn refuse_local_root(path: &str) -> Result<(), String> {
    if path.trim().is_empty() || Path::new(path).parent().is_none() {
        return Err(crate::errors::invalid(
            "local_remove_tree",
            "корень удалять нельзя",
            crate::errors::codes::UNEXPECTED,
        ));
    }
    Ok(())
}

/// Что внутри папки на компьютере: файлов, папок, байт (#127). Ссылка на папку
/// не раскрывается.
#[tauri::command]
pub async fn local_tree_stat(path: String) -> Result<crate::transfers::tree::TreeStat, String> {
    crate::transfers::tree::stat_tree(&crate::transfers::tree::LocalTree, &path)
        .await
        .map_err(super::transfers::tree_stat_err)
}

/// Удалить папку на компьютере со всем содержимым, снизу вверх (#127). Ссылки
/// удаляются сами, их цели не трогаются. Остановить — `transfer_cancel(op_id)`.
#[tauri::command]
pub async fn local_remove_tree(
    state: tauri::State<'_, crate::AppState>,
    path: String,
    op_id: uuid::Uuid,
) -> Result<super::transfers::RemoveReport, String> {
    refuse_local_root(&path)?;
    let fs = crate::transfers::tree::LocalTree;
    Ok(super::transfers::remove_tree_with_cancel(&state, &fs, &path, op_id).await)
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darwaza-localfs-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_root_is_never_removed_as_a_tree() {
        assert!(refuse_local_root("").is_err());
        assert!(refuse_local_root("/").is_err());
        assert!(refuse_local_root("/home/user/proj").is_ok());
    }

    #[test]
    fn a_new_name_cannot_be_a_path() {
        for bad in ["", "  ", ".", "..", "a/b", "../x", "a\\b"] {
            assert!(plain_name(bad).is_err(), "{bad:?} должно быть отвергнуто");
        }
        assert_eq!(plain_name(" новая папка ").unwrap(), "новая папка");
    }

    #[tokio::test]
    async fn rename_never_overwrites_and_remove_never_recurses() {
        let dir = scratch("ops");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();

        // Занятое имя — отказ, оба файла целы.
        assert!(local_rename(a.display().to_string(), "b.txt".into()).await.is_err());
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b");

        let renamed = local_rename(a.display().to_string(), "c.txt".into()).await.unwrap();
        assert!(Path::new(&renamed).exists() && !a.exists());

        // Папка с содержимым не удаляется.
        let sub = local_mkdir(dir.display().to_string(), "sub".into()).await.unwrap();
        std::fs::write(Path::new(&sub).join("x"), "x").unwrap();
        assert!(local_remove(sub.clone(), true).await.is_err());
        assert!(Path::new(&sub).join("x").exists());

        std::fs::remove_file(Path::new(&sub).join("x")).unwrap();
        local_remove(sub, true).await.unwrap();
        local_remove(b.display().to_string(), false).await.unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Свойства записи на компьютере (#131). Права и владелец — только на unix;
/// на Windows они `None`, окно показывает размер и даты.
#[tauri::command]
pub async fn local_stat(path: String) -> Result<crate::sftp::FileProps, String> {
    let meta = tokio::fs::symlink_metadata(&path).await.map_err(map_err)?;
    let kind = if meta.is_dir() {
        crate::sftp::SftpEntryKind::Dir
    } else if meta.file_type().is_symlink() {
        crate::sftp::SftpEntryKind::Symlink
    } else if meta.is_file() {
        crate::sftp::SftpEntryKind::File
    } else {
        crate::sftp::SftpEntryKind::Other
    };
    let secs = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
    };
    #[cfg(unix)]
    let (mode, owner, group) = {
        use std::os::unix::fs::MetadataExt;
        let names = crate::sftp::owners::local_names([meta.uid()].into(), [meta.gid()].into()).await;
        (
            Some(meta.mode() & crate::sftp::MAX_MODE),
            names.owner(Some(meta.uid())),
            names.group(Some(meta.gid())),
        )
    };
    #[cfg(not(unix))]
    let (mode, owner, group): (Option<u32>, Option<String>, Option<String>) = (None, None, None);
    let link_target = if kind == crate::sftp::SftpEntryKind::Symlink {
        tokio::fs::read_link(&path)
            .await
            .ok()
            .map(|p| p.to_string_lossy().to_string())
    } else {
        None
    };
    Ok(crate::sftp::FileProps {
        name: Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone()),
        path,
        kind,
        size: meta.len(),
        modified: secs(meta.modified()),
        accessed: secs(meta.accessed()),
        mode,
        symbolic: mode.map(crate::sftp::symbolic_mode),
        owner,
        group,
        link_target,
    })
}

/// Сменить права файла или папки на компьютере (#131). Только unix.
#[tauri::command]
pub async fn local_chmod(path: String, mode: u32) -> Result<(), String> {
    let mode = crate::sftp::check_chmod_mode(mode).map_err(map_err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
            .await
            .map_err(map_err)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Err(map_err("права доступа в стиле unix на этой системе не поддерживаются"))
    }
}

#[cfg(all(test, unix))]
mod props_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn stat_reports_mode_and_chmod_changes_only_the_mode() {
        let dir = std::env::temp_dir().join(format!("darwaza-props-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("script.sh");
        std::fs::write(&file, b"echo hi\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

        let before = local_stat(file.to_string_lossy().to_string()).await.unwrap();
        assert_eq!(before.mode, Some(0o644));
        assert_eq!(before.symbolic.as_deref(), Some("rw-r--r--"));
        assert_eq!(before.name, "script.sh");
        assert_eq!(before.size, 8);

        local_chmod(file.to_string_lossy().to_string(), 0o755).await.unwrap();
        let after = local_stat(file.to_string_lossy().to_string()).await.unwrap();
        assert_eq!(after.mode, Some(0o755));
        assert_eq!(after.size, 8, "содержимое не тронуто");

        // Лишние биты отвергаются, права остаются прежними.
        assert!(local_chmod(file.to_string_lossy().to_string(), 0o100644).await.is_err());
        assert_eq!(
            local_stat(file.to_string_lossy().to_string()).await.unwrap().mode,
            Some(0o755)
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_symlink_is_shown_as_a_link_with_its_target() {
        let dir = std::env::temp_dir().join(format!("darwaza-props-ln-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("real.txt");
        std::fs::write(&target, b"x").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let props = local_stat(link.to_string_lossy().to_string()).await.unwrap();
        assert_eq!(props.kind, crate::sftp::SftpEntryKind::Symlink);
        assert_eq!(props.link_target.as_deref(), Some(target.to_string_lossy().as_ref()));
        std::fs::remove_dir_all(&dir).ok();
    }
}
