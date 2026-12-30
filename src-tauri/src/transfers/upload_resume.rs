//! Докачка отправки на сервер (#264, этап 3).
//!
//! Раньше отправка писала сразу в итоговое имя и при обрыве удаляла
//! недогруженный файл: недогруженный на сервере выглядит целым. Теперь пишем
//! в соседний `<имя>.darwaza-part` и переименовываем в итоговое, когда всё
//! записано и размер сошёлся. Оборванная или отменённая отправка оставляет
//! кусок на сервере, а на компьютере — описание в закрытом каталоге
//! приложения (там же, где куски скачивания).
//!
//! Продолжаем **только если** тот же хост, тот же файл на компьютере
//! (путь, размер, время изменения) и то же итоговое имя на сервере, а кусок
//! на сервере — обычный файл не длиннее самого файла. Иначе начинаем заново:
//! склейка начала старой версии с хвостом новой выглядела бы целым файлом.
//!
//! Откуда начинать: не дальше того, что мы записали до обрыва за вычетом
//! запаса (хвост мог не дойти), и не дальше длины куска на сервере. Лишнее
//! просто пишется заново.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Суффикс куска на сервере.
pub const REMOTE_PART_SUFFIX: &str = ".darwaza-part";
const META_SUFFIX: &str = ".darwaza-upload.meta";

/// Запас перед местом обрыва: столько могло быть записано и не дойти.
pub const SAFETY_MARGIN: u64 = 4 * 1024 * 1024;
/// Как часто сохранять место, дошедшее до сервера.
pub const SAVE_EVERY: u64 = 8 * 1024 * 1024;
/// Короче этого докачивать не стоит.
const MIN_RESUME: u64 = 1024 * 1024;

/// Описание отправки: чьё это и докуда дошло.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadMeta {
    /// Чей сервер: id хоста (или сессии, если хоста нет).
    pub host: String,
    pub local_path: String,
    /// Итоговое имя на сервере.
    pub remote_path: String,
    pub size: u64,
    pub mtime: Option<u64>,
    /// Сколько точно записано (с запасом).
    pub confirmed: u64,
}

impl UploadMeta {
    pub fn to_text(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n",
            self.size,
            self.mtime.map(|m| m.to_string()).unwrap_or_default(),
            self.confirmed,
            self.host,
            self.remote_path,
            self.local_path
        )
    }

    /// Любая странность — `None`: докачки не будет, отправка идёт заново.
    pub fn from_text(text: &str) -> Option<UploadMeta> {
        let mut lines = text.lines();
        let size = lines.next()?.parse().ok()?;
        let mtime_raw = lines.next()?;
        let mtime = if mtime_raw.is_empty() {
            None
        } else {
            Some(mtime_raw.parse().ok()?)
        };
        let confirmed = lines.next()?.parse().ok()?;
        let host = lines.next()?.to_string();
        let remote_path = lines.next()?.to_string();
        let local_path = lines.next()?.to_string();
        Some(UploadMeta {
            host,
            local_path,
            remote_path,
            size,
            mtime,
            confirmed,
        })
    }

    /// Тот же файл на том же месте (без учёта того, докуда дошли).
    fn same_upload(&self, other: &UploadMeta) -> bool {
        self.host == other.host
            && self.local_path == other.local_path
            && self.remote_path == other.remote_path
            && self.size == other.size
            && self.mtime == other.mtime
    }
}

/// Файл описания: имя — хеш хоста, итогового имени на сервере и пути на
/// компьютере; другой файл или другое место свой кусок не найдут.
pub fn meta_path(dir: &Path, host: &str, remote_path: &str, local_path: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    for part in [host, remote_path, local_path] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let key: String = hasher.finalize()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    dir.join(format!("{key}{META_SUFFIX}"))
}

/// Что известно о куске на сервере.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemotePart {
    /// Куска нет.
    Missing,
    /// Есть обычный файл такой длины.
    File(u64),
    /// На его месте что-то другое (ссылка, каталог): не трогаем и не пишем в него.
    Other,
}

/// С чего начинать отправку.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadResume {
    /// С начала; прежний кусок на сервере убирается.
    Fresh,
    /// С этого смещения: до него на сервере всё уже есть.
    From(u64),
}

/// Решить, можно ли докачивать.
pub fn decide(
    saved: Option<&UploadMeta>,
    current: &UploadMeta,
    remote: RemotePart,
) -> UploadResume {
    let (Some(saved), RemotePart::File(len)) = (saved, remote) else {
        return UploadResume::Fresh;
    };
    if !saved.same_upload(current) || len > current.size {
        return UploadResume::Fresh;
    }
    let from = saved.confirmed.min(len);
    if from < MIN_RESUME || from >= current.size {
        return UploadResume::Fresh;
    }
    UploadResume::From(from)
}

/// Описание для сохранения после обрыва: дошло `transferred`, с запасом.
pub fn with_progress(meta: &UploadMeta, transferred: u64) -> UploadMeta {
    UploadMeta {
        confirmed: transferred.saturating_sub(SAFETY_MARGIN),
        ..meta.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(confirmed: u64) -> UploadMeta {
        UploadMeta {
            host: "host:7".into(),
            local_path: "/home/u/big.iso".into(),
            remote_path: "/srv/big.iso".into(),
            size: 100 * 1024 * 1024,
            mtime: Some(1_700_000_000),
            confirmed,
        }
    }

    #[test]
    fn the_description_survives_a_round_trip() {
        let odd = UploadMeta {
            local_path: "/home/u/мой файл.iso".into(),
            mtime: None,
            ..meta(5)
        };
        for m in [meta(0), meta(123_456_789), odd] {
            assert_eq!(UploadMeta::from_text(&m.to_text()), Some(m));
        }
        assert_eq!(UploadMeta::from_text("мусор"), None);
        assert_eq!(UploadMeta::from_text("12\nабв\n0\nh\n/r\n/l\n"), None);
        assert_eq!(UploadMeta::from_text("12\n5\n0\nh\n/r\n"), None);
    }

    #[test]
    fn the_same_upload_continues_from_the_confirmed_place() {
        let m = meta(50 * 1024 * 1024);
        let len = RemotePart::File(60 * 1024 * 1024);
        assert_eq!(
            decide(Some(&m), &meta(0), len),
            UploadResume::From(50 * 1024 * 1024)
        );
    }

    /// Кусок на сервере короче записанного — берём то, что там есть.
    #[test]
    fn a_shorter_part_on_the_server_limits_the_start() {
        let m = meta(50 * 1024 * 1024);
        assert_eq!(
            decide(Some(&m), &meta(0), RemotePart::File(20 * 1024 * 1024)),
            UploadResume::From(20 * 1024 * 1024)
        );
    }

    /// Файл на компьютере или место на сервере другие — только заново.
    #[test]
    fn a_changed_file_or_place_starts_again() {
        let saved = meta(50 * 1024 * 1024);
        let len = RemotePart::File(60 * 1024 * 1024);
        let cases = [
            UploadMeta {
                size: saved.size + 1,
                ..meta(0)
            },
            UploadMeta {
                mtime: Some(1),
                ..meta(0)
            },
            UploadMeta {
                local_path: "/home/u/other.iso".into(),
                ..meta(0)
            },
            UploadMeta {
                remote_path: "/srv/other.iso".into(),
                ..meta(0)
            },
            UploadMeta {
                host: "host:8".into(),
                ..meta(0)
            },
        ];
        for current in cases {
            assert_eq!(decide(Some(&saved), &current, len), UploadResume::Fresh);
        }
    }

    #[test]
    fn nothing_trustworthy_to_continue_means_fresh() {
        let m = meta(50 * 1024 * 1024);
        let cur = meta(0);
        assert_eq!(
            decide(None, &cur, RemotePart::File(1 << 26)),
            UploadResume::Fresh
        );
        assert_eq!(
            decide(Some(&m), &cur, RemotePart::Missing),
            UploadResume::Fresh
        );
        // Ссылка или каталог на месте куска — в него не пишем.
        assert_eq!(
            decide(Some(&m), &cur, RemotePart::Other),
            UploadResume::Fresh
        );
        // Кусок длиннее самого файла — подмена или мусор.
        assert_eq!(
            decide(Some(&m), &cur, RemotePart::File(cur.size + 1)),
            UploadResume::Fresh
        );
        // Мало записано — не стоит.
        assert_eq!(
            decide(Some(&meta(1000)), &cur, RemotePart::File(1 << 26)),
            UploadResume::Fresh
        );
        // Записано всё или больше — что-то не так.
        assert_eq!(
            decide(Some(&meta(cur.size)), &cur, RemotePart::File(cur.size)),
            UploadResume::Fresh
        );
    }

    #[test]
    fn progress_is_saved_with_a_margin() {
        let m = meta(0);
        assert_eq!(
            with_progress(&m, 10 * 1024 * 1024).confirmed,
            6 * 1024 * 1024
        );
        assert_eq!(with_progress(&m, 1000).confirmed, 0);
        assert_eq!(with_progress(&m, 10).host, m.host);
    }

    #[test]
    fn a_description_is_found_only_by_its_host_file_and_place() {
        let dir = Path::new("/state/partial");
        let base = meta_path(dir, "host:7", "/srv/a", "/home/u/a");
        assert_eq!(base, meta_path(dir, "host:7", "/srv/a", "/home/u/a"));
        assert_ne!(base, meta_path(dir, "host:8", "/srv/a", "/home/u/a"));
        assert_ne!(base, meta_path(dir, "host:7", "/srv/b", "/home/u/a"));
        assert_ne!(base, meta_path(dir, "host:7", "/srv/a", "/home/u/b"));
        assert_ne!(
            meta_path(dir, "7", "1/x", "/l"),
            meta_path(dir, "71", "/x", "/l")
        );
        assert_eq!(base.parent(), Some(dir));
    }
}
