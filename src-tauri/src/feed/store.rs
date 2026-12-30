//! Принятая лента на диске и решение «брать ли скачанное».
//!
//! Файл пишется целиком (временный рядом и переименование), и только потом
//! обновляется сохранённый `seq`: оборванная запись оставляет прежнюю ленту
//! целой, а файл со `seq` больше сохранённого при чтении принимается. Файл с
//! меньшим `seq`, чем сохранён, — откат, отказ. Отвергнутая новая лента
//! принятую прежнюю не стирает.

use super::format::{self, Age, Feed, Reject, MAX_BYTES};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "threats-v1.txt";

pub fn feed_path(dir: &Path) -> PathBuf {
    dir.join(FILE_NAME)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Тот же `seq` и те же байты: ничего не меняется, в журнал не пишем.
    Unchanged,
    Accept(Feed),
    Reject(Reject),
}

/// Решить, что делать со скачанным файлом.
/// `stored` — сохранённый `seq` и байты принятого файла; файла может уже не быть
/// (`None`): тогда тот же `seq` принимается, а меньший — по-прежнему откат.
pub fn decide(
    candidate: &[u8],
    keys: &[[u8; 32]],
    stored: Option<(i64, Option<&[u8]>)>,
    now: i64,
) -> Decision {
    let feed = match format::open(candidate, keys) {
        Ok(feed) => feed,
        Err(reject) => return Decision::Reject(reject),
    };
    match format::age(&feed, now) {
        Age::FromFuture => return Decision::Reject(Reject::Format("from_future")),
        Age::Expired => return Decision::Reject(Reject::Format("expired")),
        Age::Fresh => {}
    }
    if let Some((seq, bytes)) = stored {
        if feed.seq < seq {
            return Decision::Reject(Reject::Format("seq_rollback"));
        }
        if feed.seq == seq {
            return match bytes {
                None => Decision::Accept(feed),
                Some(b) if b == candidate => Decision::Unchanged,
                Some(_) => Decision::Reject(Reject::Format("seq_same_other_bytes")),
            };
        }
    }
    Decision::Accept(feed)
}

/// Записать файл целиком: временный рядом, `fsync`, переименование.
pub fn write_file(dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    crate::paths::ensure_private_dir(dir).map_err(|e| std::io::Error::other(e.to_string()))?;
    let target = feed_path(dir);
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, &target)
}

/// Что лежит на диске.
#[derive(Debug, PartialEq, Eq)]
pub struct Loaded {
    pub feed: Feed,
    pub bytes: Vec<u8>,
}

/// Прочитать принятую ленту и проверить её заново: подпись, формат и то, что её
/// `seq` не меньше сохранённого. Срок годности здесь не судится: устаревшую
/// ленту показываем как устаревшую.
pub fn load(dir: &Path, keys: &[[u8; 32]], stored_seq: Option<i64>) -> Option<Loaded> {
    use std::io::Read;
    let file = std::fs::File::open(feed_path(dir)).ok()?;
    let mut bytes = Vec::new();
    // Лишний байт сверх предела — признак чужого файла; `open` откажет по размеру.
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    let feed = format::open(&bytes, keys).ok()?;
    if stored_seq.is_some_and(|seq| feed.seq < seq) {
        return None;
    }
    Some(Loaded { feed, bytes })
}

#[cfg(test)]
mod tests {
    use super::super::format::fixtures::*;
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("darwaza-feed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn file_with_seq(seq: i64) -> Vec<u8> {
        let mut v: serde_json::Value = serde_json::from_str(&sample_json()).unwrap();
        v["seq"] = seq.into();
        signed(&v.to_string(), 7)
    }

    const NOW: i64 = 1_700_000_100;

    #[test]
    fn a_new_feed_is_accepted_and_the_same_one_is_unchanged() {
        let keys = [public(7)];
        let a = file_with_seq(1_700_000_000);
        assert!(matches!(decide(&a, &keys, None, NOW), Decision::Accept(_)));
        assert_eq!(decide(&a, &keys, Some((1_700_000_000, Some(a.as_slice()))), NOW), Decision::Unchanged);
        let b = file_with_seq(1_700_000_001);
        assert!(matches!(decide(&b, &keys, Some((1_700_000_000, Some(a.as_slice()))), NOW), Decision::Accept(_)));
    }

    #[test]
    fn a_rollback_or_a_same_seq_with_other_bytes_is_refused() {
        let keys = [public(7)];
        let new = file_with_seq(1_700_000_005);
        let old = file_with_seq(1_700_000_000);
        assert_eq!(
            decide(&old, &keys, Some((1_700_000_005, Some(new.as_slice()))), NOW),
            Decision::Reject(Reject::Format("seq_rollback"))
        );
        // Тот же seq, но подписанная иначе (другие байты).
        let other = signed(&sample_json_with_seq_and_expiry(1_700_000_005), 7);
        assert_eq!(
            decide(&other, &keys, Some((1_700_000_005, Some(new.as_slice()))), NOW),
            Decision::Reject(Reject::Format("seq_same_other_bytes"))
        );
    }

    fn sample_json_with_seq_and_expiry(seq: i64) -> String {
        let mut v: serde_json::Value = serde_json::from_str(&sample_json()).unwrap();
        v["seq"] = seq.into();
        v["expiresAt"] = (1_700_000_000i64 + 13 * 86_400).into();
        v.to_string()
    }

    #[test]
    fn an_expired_or_far_future_feed_is_refused() {
        let keys = [public(7)];
        let file = file_with_seq(1_700_000_000);
        let expired = 1_700_000_000 + 15 * 86_400;
        assert_eq!(
            decide(&file, &keys, None, expired),
            Decision::Reject(Reject::Format("expired"))
        );
        let early = 1_700_000_000 - 3 * 86_400;
        assert_eq!(
            decide(&file, &keys, None, early),
            Decision::Reject(Reject::Format("from_future"))
        );
    }

    #[test]
    fn the_same_seq_is_accepted_again_when_the_file_is_gone() {
        let keys = [public(7)];
        let a = file_with_seq(1_700_000_000);
        assert!(matches!(
            decide(&a, &keys, Some((1_700_000_000, None)), NOW),
            Decision::Accept(_)
        ));
        assert_eq!(
            decide(&a, &keys, Some((1_700_000_001, None)), NOW),
            Decision::Reject(Reject::Format("seq_rollback"))
        );
    }

    #[test]
    fn without_keys_the_decision_is_no_keys() {
        let file = file_with_seq(1_700_000_000);
        assert_eq!(decide(&file, &[], None, NOW), Decision::Reject(Reject::NoKeys));
    }

    #[test]
    fn the_file_round_trips_and_is_verified_again_on_load() {
        let d = dir("roundtrip");
        let keys = [public(7)];
        let file = file_with_seq(1_700_000_000);
        write_file(&d, &file).unwrap();
        let loaded = load(&d, &keys, Some(1_700_000_000)).unwrap();
        assert_eq!(loaded.bytes, file);
        // Сохранён seq больше, чем у файла: откат.
        assert!(load(&d, &keys, Some(1_700_000_001)).is_none());
        // Чужой ключ: подпись не сходится.
        assert!(load(&d, &[public(9)], None).is_none());
        // Испорченный файл.
        let mut broken = file.clone();
        let last = broken.len() - 2;
        broken[last] ^= 1;
        std::fs::write(feed_path(&d), &broken).unwrap();
        assert!(load(&d, &keys, None).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn no_file_is_no_feed_and_no_temp_file_is_left() {
        let d = dir("empty");
        assert!(load(&d, &[public(7)], None).is_none());
        write_file(&d, &file_with_seq(1_700_000_000)).unwrap();
        assert!(!d.join(format!("{FILE_NAME}.tmp")).exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
