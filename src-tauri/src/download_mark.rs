//! Метка «скачано из интернета» на файлах, пришедших с сервера (#303, #304).
//!
//! Файл с чужого сервера может оказаться чем угодно. Система должна знать, что
//! он пришёл извне, и спросить человека перед запуском:
//! - Windows — поток `Zone.Identifier` с `ZoneId=3` (SmartScreen, «Свойства →
//!   Разблокировать»);
//! - macOS — атрибут `com.apple.quarantine` (Gatekeeper);
//! - Linux — такой метки в системе нет, ничего не меняется.
//!
//! Метка — защита, а не условие скачивания: не вышло поставить (FAT, сетевой
//! диск, архив без поддержки потоков), файл остаётся, ошибка идёт в журнал.
//! Звать надо **после** того, как файл стал на своё итоговое место: при
//! переименовании метка едет вместе с файлом, но при копировании через новый
//! файл — нет.
//!
//! `HostUrl` и адрес сервера в метку не пишем: человек не просил выдавать
//! адрес своего сервера каждому, кто откроет свойства файла.

use std::ffi::OsString;
use std::path::Path;

/// Содержимое потока `Zone.Identifier`: зона 3 — интернет.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const ZONE_IDENTIFIER: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// Имя атрибута карантина на macOS.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
const QUARANTINE_ATTR: &str = "com.apple.quarantine";

/// Путь к альтернативному потоку `Zone.Identifier` файла (синтаксис NTFS).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn zone_stream_path(path: &Path) -> OsString {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    stream
}

/// Значение `com.apple.quarantine`: `флаги;время в hex;приложение;UUID`.
/// Флаги `0081` — как у браузеров: файл скачан и человек его ещё не одобрял.
/// UUID пустой: он нужен только записи в базе «последних загрузок».
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn quarantine_value(unix_secs: u64) -> String {
    format!("0081;{unix_secs:x};Darwaza;")
}

/// Пометить файл как скачанный извне. Ошибки не возвращает: см. заголовок.
pub fn mark_downloaded(path: &Path) {
    if let Err(e) = set_mark(path) {
        tracing::warn!(
            target: "download-mark",
            "метка «скачано из интернета» не поставлена на {}: {e}",
            path.display()
        );
    }
}

#[cfg(windows)]
fn set_mark(path: &Path) -> std::io::Result<()> {
    std::fs::write(zone_stream_path(path), ZONE_IDENTIFIER)
}

#[cfg(target_os = "macos")]
fn set_mark(path: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let value = quarantine_value(secs);
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::other("в пути нулевой байт"))?;
    let c_name = CString::new(QUARANTINE_ATTR).map_err(std::io::Error::other)?;
    // SAFETY: указатели ведут на живые строки и буфер на время вызова, размер
    // совпадает с длиной буфера. XATTR_NOFOLLOW: подложенная ссылка на месте
    // файла не отправит метку на её цель.
    let rc = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn set_mark(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darwaza-mark-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn zone_stream_is_the_file_name_plus_stream_name() {
        let stream = zone_stream_path(Path::new("C:\\Users\\a\\Downloads\\setup.exe"));
        assert_eq!(
            stream,
            OsString::from("C:\\Users\\a\\Downloads\\setup.exe:Zone.Identifier")
        );
    }

    #[test]
    fn zone_content_says_internet_and_hides_the_server() {
        assert!(ZONE_IDENTIFIER.starts_with("[ZoneTransfer]\r\n"));
        assert!(ZONE_IDENTIFIER.contains("ZoneId=3\r\n"));
        assert!(!ZONE_IDENTIFIER.contains("HostUrl"));
        assert!(!ZONE_IDENTIFIER.contains("ReferrerUrl"));
    }

    #[test]
    fn quarantine_value_has_four_fields_and_hex_time() {
        let value = quarantine_value(0x6750_1234);
        assert_eq!(value, "0081;67501234;Darwaza;");
        let fields: Vec<&str> = value.split(';').collect();
        assert_eq!(fields.len(), 4);
        assert!(u64::from_str_radix(fields[1], 16).is_ok());
    }

    #[test]
    fn a_missing_file_does_not_panic() {
        let dir = scratch();
        mark_downloaded(&dir.join("нет-такого"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn linux_changes_nothing() {
        let dir = scratch();
        let file = dir.join("a.bin");
        std::fs::write(&file, b"data").unwrap();
        mark_downloaded(&file);
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsString::from("a.bin")]);
        assert_eq!(std::fs::read(&file).unwrap(), b"data");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn windows_writes_the_zone_stream_and_keeps_the_content() {
        let dir = scratch();
        let file = dir.join("a.bin");
        std::fs::write(&file, b"data").unwrap();
        mark_downloaded(&file);
        assert_eq!(std::fs::read(&file).unwrap(), b"data");
        let zone = std::fs::read_to_string(zone_stream_path(&file)).unwrap();
        assert_eq!(zone, ZONE_IDENTIFIER);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_sets_the_quarantine_attribute_and_keeps_the_content() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = scratch();
        let file = dir.join("a.bin");
        std::fs::write(&file, b"data").unwrap();
        mark_downloaded(&file);
        assert_eq!(std::fs::read(&file).unwrap(), b"data");

        let c_path = CString::new(file.as_os_str().as_bytes()).unwrap();
        let c_name = CString::new(QUARANTINE_ATTR).unwrap();
        let mut buf = [0u8; 128];
        // SAFETY: буфер живой, размер передан верно.
        let n = unsafe {
            libc::getxattr(
                c_path.as_ptr(),
                c_name.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                0,
                0,
            )
        };
        assert!(
            n > 0,
            "атрибут не прочитался: {}",
            std::io::Error::last_os_error()
        );
        let got = std::str::from_utf8(&buf[..n as usize]).unwrap();
        assert!(got.starts_with("0081;"));
        assert!(got.ends_with(";Darwaza;"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
