//! Модели SFTP-слоя (#120).
//!
//! Сам транспорт — `russh_sftp::client::SftpSession` поверх дополнительного
//! канала той же SSH-сессии (см. `commands/sftp.rs`). Здесь только то, что
//! уходит в UI.

pub mod fast_read;
pub mod owners;

use russh_sftp::protocol::FileType;
use serde::Serialize;

/// Запись в списке файлов удалённой директории.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpEntry {
    /// Имя файла без пути.
    pub name: String,
    /// Полный абсолютный путь — по нему UI и ходит дальше.
    pub path: String,
    pub kind: SftpEntryKind,
    /// Размер в байтах. У директорий смысла не имеет, но сервер его отдаёт.
    pub size: u64,
    /// Время модификации, unix-секунды. `None` если сервер не прислал атрибут.
    pub modified: Option<i64>,
    /// Права в виде unix-режима (например 0o644). `None` если атрибута нет.
    pub permissions: Option<u32>,
    /// Имя владельца, если известно, иначе номер. `None` — нет и номера.
    pub owner: Option<String>,
    /// Группа — по тем же правилам.
    pub group: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SftpEntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

impl From<FileType> for SftpEntryKind {
    fn from(t: FileType) -> Self {
        match t {
            FileType::Dir => SftpEntryKind::Dir,
            FileType::File => SftpEntryKind::File,
            FileType::Symlink => SftpEntryKind::Symlink,
            FileType::Other => SftpEntryKind::Other,
        }
    }
}

/// Склеить путь родителя с именем ребёнка.
///
/// SFTP-пути всегда POSIX-овые (`/`), независимо от ОС клиента, поэтому
/// `std::path::Path` здесь не годится: на Windows он подставит `\`.
pub fn join_path(parent: &str, name: &str) -> String {
    if parent == "/" {
        format!("/{name}")
    } else {
        format!("{}/{}", parent.trim_end_matches('/'), name)
    }
}

/// Путь на уровень выше. Для корня возвращает сам корень.
pub fn parent_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => trimmed[..idx].to_string(),
    }
}

/// Директории идут первыми, дальше — по имени без учёта регистра.
/// Сортируем в backend, чтобы любой потребитель получал одинаковый порядок.
pub fn sort_entries(entries: &mut [SftpEntry]) {
    entries.sort_by(|a, b| {
        let a_dir = a.kind == SftpEntryKind::Dir;
        let b_dir = b.kind == SftpEntryKind::Dir;
        b_dir
            .cmp(&a_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_paths_posix_style() {
        assert_eq!(join_path("/", "etc"), "/etc");
        assert_eq!(join_path("/home/user", "file.txt"), "/home/user/file.txt");
        // лишний слэш у родителя не должен давать "//"
        assert_eq!(join_path("/home/user/", "file.txt"), "/home/user/file.txt");
    }

    #[test]
    fn walks_up_to_parent() {
        assert_eq!(parent_path("/home/user/file.txt"), "/home/user");
        assert_eq!(parent_path("/home"), "/");
        // из корня выше некуда
        assert_eq!(parent_path("/"), "/");
        assert_eq!(parent_path("/home/user/"), "/home");
    }

    #[test]
    fn sorts_dirs_first_then_case_insensitive() {
        let mk = |name: &str, kind: SftpEntryKind| SftpEntry {
            name: name.to_string(),
            path: join_path("/x", name),
            kind,
            size: 0,
            modified: None,
            permissions: None,
            owner: None,
            group: None,
        };
        let mut entries = vec![
            mk("beta.txt", SftpEntryKind::File),
            mk("Alpha", SftpEntryKind::Dir),
            mk("alpha.txt", SftpEntryKind::File),
            mk("zeta", SftpEntryKind::Dir),
        ];
        sort_entries(&mut entries);
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "zeta", "alpha.txt", "beta.txt"]);
    }
}

/// Настройки SFTP-сессии для передач.
///
/// Записи библиотека конвейеризует сама, но по умолчанию держит в полёте всего
/// 8 запросов (256 КиБ): на канале с задержкой скорость упирается в
/// `8 × 32 КиБ / RTT`. 32 запроса — окно в 1 МиБ. Срок ответа на запрос
/// поднят с 10 до 60 с: при глубоком окне ответ на последний запрос честно
/// ждёт, пока уйдёт всё, что перед ним, и на медленном канале 10 с не хватает.
pub fn session_config() -> russh_sftp::client::Config {
    russh_sftp::client::Config {
        max_concurrent_writes: 32,
        request_timeout_secs: 60,
        ..russh_sftp::client::Config::default()
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Свойства файла и права (#131)
// ─────────────────────────────────────────────────────────────────────────

/// Свойства записи для окна «Свойства» (сервер и компьютер).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileProps {
    pub path: String,
    pub name: String,
    pub kind: SftpEntryKind,
    pub size: u64,
    /// Unix-секунды; `None`, если не отдали.
    pub modified: Option<i64>,
    pub accessed: Option<i64>,
    /// Права `0..=0o7777` (с setuid/setgid/sticky), без битов типа файла.
    /// `None` — прав нет (Windows, сервер не сообщил).
    pub mode: Option<u32>,
    /// Права в виде `rwxr-xr-x`.
    pub symbolic: Option<String>,
    /// Владелец и группа: имя, если сервер его прислал, иначе число.
    pub owner: Option<String>,
    pub group: Option<String>,
    /// Куда указывает ссылка.
    pub link_target: Option<String>,
}

/// Верхняя граница прав для `chmod`: `rwx` для трёх + setuid, setgid, sticky.
pub const MAX_MODE: u32 = 0o7777;

/// Годятся ли права для `chmod`. Лишние биты (тип файла, старшие разряды)
/// отвергаются, а не обрезаются молча: «записал 0o100644» и «получил 0o644»
/// это разные вещи, и первое — ошибка вызывающего.
pub fn check_chmod_mode(mode: u32) -> Result<u32, String> {
    if mode > MAX_MODE {
        return Err(format!("права вне диапазона: {mode:o}"));
    }
    Ok(mode)
}

/// Атрибуты для `chmod`: только права, остальное — `None`.
///
/// Только через `FileAttributes::empty()`. `Default` в russh-sftp — заглушка
/// для пакетов, которым нужны «какие-нибудь» атрибуты: `size: Some(0)`,
/// `uid`/`gid: Some(0)`, `atime`/`mtime: Some(0)`. Всё, что `Some`, уходит в
/// SETSTAT, и `sftp-server` выполняет это по порядку: обрезает файл до нуля,
/// ставит дату 1970 и пробует отдать его root (ревью 2026-12-04). «Сменить
/// права» не должно означать «стереть файл».
pub fn mode_only(mode: u32) -> russh_sftp::protocol::FileAttributes {
    russh_sftp::protocol::FileAttributes {
        permissions: Some(mode),
        ..russh_sftp::protocol::FileAttributes::empty()
    }
}

/// Права в привычном виде: `rwxr-xr-x`, а с особыми битами — `rwsr-sr-t`
/// (прописная `S`/`T`, если исполнения под ними нет).
pub fn symbolic_mode(mode: u32) -> String {
    let mut out = String::with_capacity(9);
    for (shift, special_bit, special_on, special_off) in [
        (6u32, 0o4000u32, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let bits = (mode >> shift) & 0o7;
        out.push(if bits & 0o4 != 0 { 'r' } else { '-' });
        out.push(if bits & 0o2 != 0 { 'w' } else { '-' });
        let exec = bits & 0o1 != 0;
        out.push(match (mode & special_bit != 0, exec) {
            (true, true) => special_on,
            (true, false) => special_off,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    out
}

#[cfg(test)]
mod props_tests {
    use super::*;

    #[test]
    fn modes_are_written_the_familiar_way() {
        assert_eq!(symbolic_mode(0o644), "rw-r--r--");
        assert_eq!(symbolic_mode(0o755), "rwxr-xr-x");
        assert_eq!(symbolic_mode(0o000), "---------");
        assert_eq!(symbolic_mode(0o777), "rwxrwxrwx");
        // Особые биты: как их показывает `ls -l`.
        assert_eq!(symbolic_mode(0o4755), "rwsr-xr-x");
        assert_eq!(symbolic_mode(0o4644), "rwSr--r--");
        assert_eq!(symbolic_mode(0o2755), "rwxr-sr-x");
        assert_eq!(symbolic_mode(0o1777), "rwxrwxrwt");
        assert_eq!(symbolic_mode(0o1776), "rwxrwxrwT");
    }

    /// В SETSTAT уходят только права: размер, владелец и даты не трогаются.
    #[test]
    fn chmod_sends_nothing_but_the_mode() {
        let a = mode_only(0o640);
        assert_eq!(a.permissions, Some(0o640));
        assert_eq!(a.size, None, "размер в SETSTAT обрезал бы файл");
        assert_eq!((a.uid, a.gid), (None, None), "владелец сменился бы на root");
        assert_eq!((a.atime, a.mtime), (None, None), "дата стала бы 1970");
        assert_eq!((a.user, a.group), (None, None));
    }

    #[test]
    fn chmod_takes_only_permission_bits() {
        assert_eq!(check_chmod_mode(0o755), Ok(0o755));
        assert_eq!(check_chmod_mode(0o7777), Ok(0o7777));
        // Тип файла в правах — ошибка вызывающего, а не повод обрезать.
        assert!(check_chmod_mode(0o100644).is_err());
        assert!(check_chmod_mode(0o10000).is_err());
    }
}
