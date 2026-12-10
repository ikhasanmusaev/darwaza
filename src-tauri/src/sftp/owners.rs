//! Имена владельцев и групп для списка файлов.
//!
//! SFTP третьей версии отдаёт только номера. Запрос на каждый файл замедлил бы
//! большие папки, поэтому с сервера один раз за соединение читаются
//! `/etc/passwd` и `/etc/group`. Чего там нет (учётки из LDAP, сервер без этих
//! файлов), показывается номером.
//!
//! Имена присылает чужая машина: невидимые символы заменяются, длина ограничена.

use russh_sftp::client::SftpSession;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Больше этого из файла учёток не читаем.
const FILE_LIMIT: u64 = 1024 * 1024;
const NAME_CHARS: usize = 64;
/// Список файлов не должен висеть из-за имён.
const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub struct Names {
    users: HashMap<u32, String>,
    groups: HashMap<u32, String>,
}

impl Names {
    /// Имя, а если его не знаем — номер. `None` — номера тоже нет.
    pub fn owner(&self, uid: Option<u32>) -> Option<String> {
        uid.map(|id| {
            self.users
                .get(&id)
                .cloned()
                .unwrap_or_else(|| id.to_string())
        })
    }

    pub fn group(&self, gid: Option<u32>) -> Option<String> {
        gid.map(|id| {
            self.groups
                .get(&id)
                .cloned()
                .unwrap_or_else(|| id.to_string())
        })
    }
}

fn clean(name: &str) -> String {
    name.chars()
        .take(NAME_CHARS)
        .map(|c| {
            if c.is_control() || crate::agent::is_invisible(c) {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// `имя:x:номер:…` — одинаково в `passwd` и `group`. Как у системы, при
/// повторе номера действует первая строка.
fn parse(text: &str) -> HashMap<u32, String> {
    let mut found = HashMap::new();
    for line in text.lines() {
        if line.starts_with(['#', '+', '-']) {
            continue;
        }
        let mut fields = line.split(':');
        let (Some(name), Some(_), Some(id)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        let Ok(id) = id.parse::<u32>() else { continue };
        if !name.is_empty() {
            found.entry(id).or_insert_with(|| clean(name));
        }
    }
    found
}

async fn read_ids(sftp: &SftpSession, path: &str) -> HashMap<u32, String> {
    let read = async {
        let file = sftp.open(path).await.ok()?;
        let mut bytes = Vec::new();
        file.take(FILE_LIMIT).read_to_end(&mut bytes).await.ok()?;
        Some(parse(&String::from_utf8_lossy(&bytes)))
    };
    tokio::time::timeout(WAIT, read)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Прочитанное по соединениям. Идентификаторы соединений не повторяются, так
/// что чужие имена новому соединению не достанутся.
#[derive(Clone, Default)]
pub struct RemoteNames(Arc<Mutex<HashMap<Uuid, Arc<Names>>>>);

impl RemoteNames {
    pub async fn get(&self, session_id: Uuid, sftp: &SftpSession) -> Arc<Names> {
        if let Some(names) = self.0.lock().await.get(&session_id) {
            return names.clone();
        }
        // Замок на время чтения не держим: он общий для всех серверов.
        let (users, groups) =
            tokio::join!(read_ids(sftp, "/etc/passwd"), read_ids(sftp, "/etc/group"));
        let names = Arc::new(Names { users, groups });
        self.0.lock().await.insert(session_id, names.clone());
        names
    }
}

/// Имена на этом компьютере. Спрашиваем систему, а не файлы: на macOS людей в
/// `/etc/passwd` нет. Каждый номер — один раз, вне потоков async.
pub async fn local_names(uids: HashSet<u32>, gids: HashSet<u32>) -> Names {
    tokio::task::spawn_blocking(move || Names {
        users: uids
            .into_iter()
            .filter_map(|id| Some((id, system::user(id)?)))
            .collect(),
        groups: gids
            .into_iter()
            .filter_map(|id| Some((id, system::group(id)?)))
            .collect(),
    })
    .await
    .unwrap_or_default()
}

#[cfg(unix)]
mod system {
    use std::ffi::CStr;

    const BUFFER: usize = 64 * 1024;

    pub fn user(uid: u32) -> Option<String> {
        let mut buffer = vec![0 as libc::c_char; BUFFER];
        // SAFETY: структура из указателей и чисел, нули для неё допустимы.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: все указатели живы на время вызова, длина буфера верна.
        let status = unsafe {
            libc::getpwuid_r(
                uid,
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: при успехе `pw_name` указывает на строку с нулём в буфере.
        let name = unsafe { CStr::from_ptr(entry.pw_name) };
        Some(super::clean(&name.to_string_lossy()))
    }

    pub fn group(gid: u32) -> Option<String> {
        let mut buffer = vec![0 as libc::c_char; BUFFER];
        // SAFETY: структура из указателей и чисел, нули для неё допустимы.
        let mut entry: libc::group = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::group = std::ptr::null_mut();
        // SAFETY: все указатели живы на время вызова, длина буфера верна.
        let status = unsafe {
            libc::getgrgid_r(
                gid,
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: при успехе `gr_name` указывает на строку с нулём в буфере.
        let name = unsafe { CStr::from_ptr(entry.gr_name) };
        Some(super::clean(&name.to_string_lossy()))
    }
}

#[cfg(not(unix))]
mod system {
    pub fn user(_: u32) -> Option<String> {
        None
    }

    pub fn group(_: u32) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_the_account_file_and_the_number_is_the_fallback() {
        let names = Names {
            users: parse(
                "# comment\nroot:x:0:0::/root:/bin/sh\ntoor:x:0:0::/:/bin/sh\n\
                 +nis\nbroken\nweb:x:33:33::/var/www:/bin/false\nbad:x:many:1::/:/\n",
            ),
            groups: parse("root:x:0:\nwww-data:x:33:web\n"),
        };
        assert_eq!(names.owner(Some(0)).as_deref(), Some("root"));
        assert_eq!(names.owner(Some(33)).as_deref(), Some("web"));
        assert_eq!(names.group(Some(33)).as_deref(), Some("www-data"));
        assert_eq!(names.owner(Some(1000)).as_deref(), Some("1000"));
        assert_eq!(names.owner(None), None);
    }

    #[test]
    fn a_hostile_account_name_is_defused_and_cut() {
        let line = format!("ro\u{202E}to{}:x:5:5::/:/", "a".repeat(200));
        let name = parse(&line).remove(&5).unwrap();
        assert!(name.starts_with("ro_to"));
        assert_eq!(name.chars().count(), NAME_CHARS);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_local_system_names_root() {
        let names = local_names([0].into(), [0].into()).await;
        assert_eq!(names.owner(Some(0)).as_deref(), Some("root"));
        assert!(names.group(Some(0)).is_some_and(|g| g != "0"));
    }
}
