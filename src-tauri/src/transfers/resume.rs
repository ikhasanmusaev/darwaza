//! Докачка скачивания (#264).
//!
//! Оборванное или отменённое скачивание оставляет недокачанный файл и его
//! описание — что это за файл на сервере. При повторе докачка идёт с места
//! обрыва, **только если файл на сервере тот же**: тот же хост, путь, размер
//! и время изменения. Иначе кусок от старой версии и хвост от новой склеились
//! бы в файл, который выглядит целым и не совпадает ни с одной из них.
//!
//! **Где они лежат** (ревью 2026-12-04, D1). Не в папке загрузок, а в
//! закрытом (`0700`) каталоге приложения. Тот, кто может положить файл в
//! `~/Downloads` (сайт через браузер, общая или синхронизируемая папка), иначе
//! выбирал бы **начало** скачиваемого файла. Описание угадывается: путь,
//! размер и время видит любой пользователь сервера в `ls -l`. Склейка «чужое
//! начало + настоящий хвост» была бы показана как «скачано». В папку загрузок
//! попадает только готовый файл.

use crate::sftp::fast_read::BLOCK;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const PART_SUFFIX: &str = ".darwaza-part";
pub const META_SUFFIX: &str = ".darwaza-part.meta";

/// Сколько недокачанный файл ждёт повтора. Дольше — это содержимое с сервера,
/// о котором человек забыл.
pub const KEEP_PARTS_FOR: Duration = Duration::from_secs(7 * 24 * 3600);

/// Что известно о файле на сервере.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartMeta {
    /// Чей это файл: id хоста (или сессии, если хоста нет).
    pub host: String,
    pub remote_path: String,
    pub size: u64,
    pub mtime: Option<u32>,
}

impl PartMeta {
    pub fn to_text(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}\n",
            self.size,
            self.mtime.map(|m| m.to_string()).unwrap_or_default(),
            self.host,
            self.remote_path
        )
    }

    /// Разобрать. Любая странность — `None`: докачка тогда не идёт, и файл
    /// качается заново.
    pub fn from_text(text: &str) -> Option<PartMeta> {
        let mut lines = text.lines();
        let size = lines.next()?.parse().ok()?;
        let mtime_raw = lines.next()?;
        let mtime = if mtime_raw.is_empty() {
            None
        } else {
            Some(mtime_raw.parse().ok()?)
        };
        let host = lines.next()?.to_string();
        let remote_path = lines.next()?.to_string();
        Some(PartMeta {
            host,
            remote_path,
            size,
            mtime,
        })
    }
}

/// Закрытый каталог недокачанных файлов.
pub fn parts_dir() -> Result<PathBuf, String> {
    let dir = crate::paths::state_dir()
        .map_err(|e| format!("{e:#}"))?
        .join("partial");
    crate::paths::ensure_private_dir(&dir).map_err(|e| format!("{e:#}"))?;
    Ok(dir)
}

/// Пути недокачанного файла и его описания. Имя — хэш хоста и пути: один и
/// тот же файл сервера всегда находит свой кусок, а чужой — нет.
///
/// `slot` — которое это скачивание того же файла из идущих сейчас: первое — 0,
/// у каждого следующего кусок свой, иначе они писали бы в один файл.
pub fn part_paths(dir: &Path, host: &str, remote_path: &str, slot: u32) -> (PathBuf, PathBuf) {
    let mut hasher = Sha256::new();
    hasher.update(host.as_bytes());
    hasher.update([0]);
    hasher.update(remote_path.as_bytes());
    if slot > 0 {
        hasher.update([0]);
        hasher.update(slot.to_be_bytes());
    }
    let digest = hasher.finalize();
    let key: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    (
        dir.join(format!("{key}{PART_SUFFIX}")),
        dir.join(format!("{key}{META_SUFFIX}")),
    )
}

/// Убрать недокачанные файлы старше `KEEP_PARTS_FOR`. Зовётся при запуске.
pub fn clean_stale(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > KEEP_PARTS_FOR);
        if old {
            if let Err(e) = std::fs::remove_file(&path) {
                tracing::warn!(target: "transfers", "не удалось убрать {}: {e}", path.display());
            }
        }
    }
}

/// Открыть недокачанный файл для записи.
///
/// С нуля — только новым файлом (`create_new`, `0600`): прежний кусок
/// убирается, а то, что окажется на его месте, не перезаписывается и по
/// ссылке не открывается. Докачка — только обычный файл, не ссылка.
pub async fn open_part(path: &Path, resume_from: u64) -> std::io::Result<tokio::fs::File> {
    use tokio::io::AsyncSeekExt;

    if resume_from > 0 {
        let meta = tokio::fs::symlink_metadata(path).await?;
        if !meta.file_type().is_file() {
            return Err(std::io::Error::other("недокачанный файл — не обычный файл"));
        }
        let mut f = tokio::fs::OpenOptions::new().write(true).open(path).await?;
        // Обрезаем до границы блока (хвост мог записаться не до конца) и дописываем.
        f.set_len(resume_from).await?;
        f.seek(std::io::SeekFrom::Start(resume_from)).await?;
        return Ok(f);
    }
    match tokio::fs::remove_file(path).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path).await
}

/// Поставить готовый файл на место в папке загрузок.
///
/// Переименование, а если каталог приложения на другом диске — копия через
/// новый файл рядом с целевым и переименование. Целевой путь не должен
/// существовать: его выбирает вызывающий.
pub async fn move_into_place(from: &Path, to: &Path) -> std::io::Result<()> {
    if tokio::fs::rename(from, to).await.is_ok() {
        return Ok(());
    }
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(".darwaza-moving");
    let staging = to.with_file_name(name);
    let copied = async {
        let mut src = tokio::fs::File::open(from).await?;
        let mut dst = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
            .await?;
        tokio::io::copy(&mut src, &mut dst).await?;
        dst.sync_all().await?;
        drop(dst);
        tokio::fs::rename(&staging, to).await
    }
    .await;
    if let Err(e) = copied {
        let _ = tokio::fs::remove_file(&staging).await;
        return Err(e);
    }
    tokio::fs::remove_file(from).await
}

/// С чего начинать скачивание.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// С начала.
    Fresh,
    /// С этого смещения (кратно `BLOCK`); всё до него уже на диске.
    From(u64),
}

/// Решить, можно ли докачивать. `part_len` — размер недокачанного файла
/// (`None` — его нет).
///
/// Смещение округляется вниз до границы блока: конвейер чтения начинает с
/// блока, а последние байты недокачанного файла могли быть записаны не до
/// конца. Лишнее перечитывается, и это дешевле, чем править конвейер.
pub fn decide(on_disk: Option<&PartMeta>, current: &PartMeta, part_len: Option<u64>) -> Resume {
    let (Some(saved), Some(len)) = (on_disk, part_len) else {
        return Resume::Fresh;
    };
    if saved != current || len == 0 || len >= current.size {
        return Resume::Fresh;
    }
    let aligned = len - len % BLOCK as u64;
    if aligned == 0 {
        Resume::Fresh
    } else {
        Resume::From(aligned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(size: u64, mtime: Option<u32>) -> PartMeta {
        PartMeta {
            host: "7".into(),
            remote_path: "/srv/big.iso".into(),
            size,
            mtime,
        }
    }

    #[test]
    fn the_description_survives_a_round_trip() {
        for m in [meta(123, Some(1_700_000_000)), meta(0, None)] {
            assert_eq!(PartMeta::from_text(&m.to_text()), Some(m));
        }
        // Путь с пробелами и кириллицей.
        let odd = PartMeta {
            host: "7".into(),
            remote_path: "/srv/мой файл.iso".into(),
            size: 5,
            mtime: Some(7),
        };
        assert_eq!(PartMeta::from_text(&odd.to_text()), Some(odd));
        assert_eq!(PartMeta::from_text("мусор"), None);
        assert_eq!(PartMeta::from_text("12\nабв\n7\n/x\n"), None);
        // Описание прежнего формата (без хоста) не докачивается.
        assert_eq!(PartMeta::from_text("12\n5\n/x\n"), None);
    }

    #[test]
    fn the_same_file_is_continued_from_a_block_boundary() {
        let m = meta(10_000_000, Some(5));
        let got = decide(Some(&m), &m, Some(3 * BLOCK as u64 + 1000));
        assert_eq!(got, Resume::From(3 * BLOCK as u64));
    }

    /// Файл на сервере изменился — докачивать нельзя, как бы ни хотелось.
    #[test]
    fn a_changed_file_is_downloaded_again_from_scratch() {
        let saved = meta(10_000_000, Some(5));
        let len = Some(5 * BLOCK as u64);
        assert_eq!(
            decide(Some(&saved), &meta(10_000_001, Some(5)), len),
            Resume::Fresh
        );
        assert_eq!(
            decide(Some(&saved), &meta(10_000_000, Some(6)), len),
            Resume::Fresh
        );
        let mut other = saved.clone();
        other.remote_path = "/srv/other.iso".into();
        assert_eq!(decide(Some(&saved), &other, len), Resume::Fresh);
        // Тот же путь на другом сервере — другой файл.
        let mut elsewhere = saved.clone();
        elsewhere.host = "8".into();
        assert_eq!(decide(Some(&saved), &elsewhere, len), Resume::Fresh);
    }

    #[test]
    fn nothing_to_continue_means_fresh() {
        let m = meta(10_000_000, Some(5));
        assert_eq!(decide(None, &m, Some(BLOCK as u64 * 2)), Resume::Fresh);
        assert_eq!(decide(Some(&m), &m, None), Resume::Fresh);
        assert_eq!(decide(Some(&m), &m, Some(0)), Resume::Fresh);
        // Меньше одного блока — не стоит.
        assert_eq!(decide(Some(&m), &m, Some(1000)), Resume::Fresh);
        // Недокачанный не меньше целого — что-то не так, качаем заново.
        assert_eq!(decide(Some(&m), &m, Some(10_000_000)), Resume::Fresh);
        assert_eq!(decide(Some(&m), &m, Some(20_000_000)), Resume::Fresh);
    }

    /// Кусок одного файла сервера не находится по другому хосту или пути.
    #[test]
    fn a_part_is_found_only_by_its_host_and_path() {
        let dir = Path::new("/state/partial");
        let (part, meta) = part_paths(dir, "7", "/srv/big.iso", 0);
        assert_eq!(part_paths(dir, "7", "/srv/big.iso", 0), (part.clone(), meta));
        assert_ne!(part_paths(dir, "8", "/srv/big.iso", 0).0, part);
        assert_ne!(part_paths(dir, "7", "/srv/big.iso2", 0).0, part);
        // Второе скачивание того же файла пишет в свой кусок.
        assert_ne!(part_paths(dir, "7", "/srv/big.iso", 1).0, part);
        assert_ne!(part_paths(dir, "7", "/srv/big.iso", 1).1, part_paths(dir, "7", "/srv/big.iso", 0).1);
        // Склейка хоста и пути не путается: «7» + «1/x» ≠ «71» + «/x».
        assert_ne!(part_paths(dir, "71", "/x", 0).0, part_paths(dir, "7", "1/x", 0).0);
        assert_eq!(part.parent(), Some(dir));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("darwaza-resume-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// С нуля кусок создаётся заново, по ссылке на чужой файл не пишет.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fresh_part_never_writes_through_a_link() {
        use tokio::io::AsyncWriteExt;
        let dir = scratch("link");
        let victim = dir.join("bashrc");
        std::fs::write(&victim, "мой файл").unwrap();
        let part = dir.join("x.darwaza-part");
        std::os::unix::fs::symlink(&victim, &part).unwrap();

        let mut f = open_part(&part, 0).await.unwrap();
        f.write_all(b"from server").await.unwrap();
        drop(f);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "мой файл");
        assert!(std::fs::symlink_metadata(&part)
            .unwrap()
            .file_type()
            .is_file());

        // Докачка в ссылку — отказ.
        std::fs::remove_file(&part).unwrap();
        std::os::unix::fs::symlink(&victim, &part).unwrap();
        assert!(open_part(&part, BLOCK as u64).await.is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "мой файл");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn the_finished_file_is_moved_into_place() {
        let dir = scratch("move");
        let from = dir.join("k.darwaza-part");
        let to = dir.join("big.iso");
        std::fs::write(&from, "целый").unwrap();
        move_into_place(&from, &to).await.unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "целый");
        assert!(!from.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stale_parts_are_removed_and_fresh_ones_kept() {
        let dir = scratch("stale");
        let part = dir.join("a.darwaza-part");
        std::fs::write(&part, "x").unwrap();
        clean_stale(&dir, SystemTime::now());
        assert!(part.exists(), "свежий кусок удалён");
        clean_stale(
            &dir,
            SystemTime::now() + KEEP_PARTS_FOR + Duration::from_secs(60),
        );
        assert!(!part.exists(), "старый кусок остался");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
