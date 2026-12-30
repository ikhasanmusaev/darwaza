//! «Доверие на время» (#307): запросы агента через darwaza-mcp проходят без
//! окна подтверждения, пока идёт срок.
//!
//! Правила, которые держит этот модуль:
//! - включает **только человек**, из окна приложения. Здесь нет пути от агента:
//!   метода в протоколе агента нет, а команды ниже зовёт только интерфейс;
//! - на один сервер: доверие к одному не открывает остальные;
//! - срок задаёт человек, от минуты до суток; продлевать молча нечем: новое включение
//!   начинает отсчёт заново и только из окна;
//! - живёт только в памяти: перезапуск, выход из аккаунта, блокировка хранилища
//!   и смена аккаунта снимают его (`revoke_all`);
//! - что пропускается и что спрашивает всегда — `safety::trust_exempt`. Это
//!   проверка текста шагов: защита от случайного, а не от намеренного (команда
//!   внутри записанного файла в тексте шага не видна). Обещать большего нельзя;

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Допустимый срок доверия, в минутах: от минуты до суток включительно.
pub const MIN_MINUTES: u64 = 1;
pub const MAX_MINUTES: u64 = 24 * 60;

/// Событие для окна: список действующих доверий изменился.
pub const EVENT: &str = "agent://trust";

/// Действующее доверие — как его видит окно.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustInfo {
    pub host_id: i64,
    /// Когда кончится, Unix-миллисекунды: окно считает обратный отсчёт само.
    pub expires_at: i64,
}

struct Grant {
    until: Instant,
    expires_at: i64,
    /// Снимок записи сервера в момент включения (`host_fingerprint`): сменились
    /// адрес, порт, пользователь или доступ агента — это уже другой сервер.
    fingerprint: String,
    /// Файлы на компьютере, которые агент скачал за этот срок: их можно
    /// заменить без вопроса, чужие — нет.
    downloaded: HashSet<PathBuf>,
}

#[derive(Default)]
pub struct TrustState {
    inner: Mutex<HashMap<i64, Grant>>,
}

impl TrustState {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Grant>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Включить (или начать заново) доверие хосту на `minutes` минут.
    pub fn grant(
        &self,
        host_id: i64,
        minutes: u64,
        now: Instant,
        now_ms: i64,
        fingerprint: String,
    ) -> Result<TrustInfo, String> {
        if !(MIN_MINUTES..=MAX_MINUTES).contains(&minutes) {
            return Err("errors.trustBadDuration".to_string());
        }
        let expires_at = now_ms + (minutes as i64) * 60_000;
        self.lock().insert(
            host_id,
            Grant {
                until: now + Duration::from_secs(minutes * 60),
                expires_at,
                fingerprint,
                downloaded: HashSet::new(),
            },
        );
        Ok(TrustInfo { host_id, expires_at })
    }

    /// Действует ли доверие хосту сейчас. Истёкшее заодно убирается.
    ///
    /// Срок проверяется двумя часами: `Instant` во сне компьютера стоит, и
    /// доверие пережило бы пробуждение, а настенное время `now_ms` идёт. Верно
    /// только если не вышли оба. `fingerprint` — запись сервера сейчас: если она
    /// не та, что при включении, доверие снимается.
    pub fn is_active(&self, host_id: i64, now: Instant, now_ms: i64, fingerprint: &str) -> bool {
        let mut map = self.lock();
        let live = match map.get(&host_id) {
            Some(grant) => {
                grant.until > now && grant.expires_at > now_ms && grant.fingerprint == fingerprint
            }
            None => return false,
        };
        if !live {
            map.remove(&host_id);
        }
        live
    }

    /// Запомнить файл, скачанный агентом в этот срок.
    pub fn note_download(&self, host_id: i64, path: &Path) {
        if let Some(grant) = self.lock().get_mut(&host_id) {
            grant.downloaded.insert(path.to_path_buf());
        }
    }

    /// Скачан ли этот файл агентом в текущий срок.
    pub fn was_downloaded(&self, host_id: i64, path: &Path) -> bool {
        self.lock()
            .get(&host_id)
            .is_some_and(|grant| grant.downloaded.contains(path))
    }

    /// Снять доверие хоста. `true` — оно было.
    pub fn revoke(&self, host_id: i64) -> bool {
        self.lock().remove(&host_id).is_some()
    }

    /// Снять всё. `true` — что-то было.
    pub fn revoke_all(&self) -> bool {
        let mut map = self.lock();
        let had = !map.is_empty();
        map.clear();
        had
    }

    /// Убрать истёкшее. `true` — что-то убрано.
    pub fn sweep(&self, now: Instant, now_ms: i64) -> bool {
        let mut map = self.lock();
        let before = map.len();
        map.retain(|_, grant| grant.until > now && grant.expires_at > now_ms);
        map.len() != before
    }

    /// Действующие доверия.
    pub fn list(&self, now: Instant, now_ms: i64) -> Vec<TrustInfo> {
        let mut out: Vec<TrustInfo> = self
            .lock()
            .iter()
            .filter(|(_, grant)| grant.until > now && grant.expires_at > now_ms)
            .map(|(host_id, grant)| TrustInfo {
                host_id: *host_id,
                expires_at: grant.expires_at,
            })
            .collect();
        out.sort_by_key(|info| info.host_id);
        out
    }
}

/// Снимок записи сервера: по нему видно, что хост тот же. `None` — записи нет.
///
/// Промежуточные серверы входят в снимок все по цепочке, с адресом и
/// пользователем: подменить любой из них (в том числе синхронизацией) — значит
/// поменять путь до сервера, не тронув ни его записи, ни номеров.
pub async fn host_fingerprint(db: &sqlx::SqlitePool, host_id: i64) -> Option<String> {
    let mut parts = Vec::new();
    let mut next = Some(host_id);
    // Предел — на случай кольца в записях.
    while let Some(id) = next.take() {
        if parts.len() > 8 {
            break;
        }
        let row: Option<(String, i64, String, i64, Option<i64>)> = sqlx::query_as(
            "SELECT hostname, port, username, CAST(agent_access AS INTEGER), jump_host_id \
             FROM hosts WHERE id = ?1",
        )
        .bind(id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
        let Some((hostname, port, user, access, jump)) = row else {
            break;
        };
        // Доступ агента важен только у самого сервера.
        let access = if parts.is_empty() { access } else { 0 };
        parts.push(format!("{user}@{hostname}:{port}/{access}/{}", jump.unwrap_or(0)));
        next = jump;
    }
    (!parts.is_empty()).then(|| parts.join(" via "))
}

/// Ключ настройки: разрешённые для работы без окна папки и файлы.
const DIRS_KEY: &str = "agent_trust_dirs";

/// Папки и файлы, с которыми агент при «доверии на время» работает без окна.
/// По умолчанию пусто — тогда загрузка и скачивание спрашивают всегда.
pub async fn allowed_dirs(db: &sqlx::SqlitePool) -> Vec<PathBuf> {
    let raw: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?1")
        .bind(DIRS_KEY)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    raw.and_then(|(value,)| serde_json::from_str::<Vec<PathBuf>>(&value).ok())
        .unwrap_or_default()
}

/// Отметка «сборка заменена агентом»: новая сборка прочтёт её при запуске и
/// покажет человеку один раз. Лежит в базе настроек, а не в памяти: переживает
/// перезапуск, ради этого и нужна. Само доверие в базу не пишется никогда.
pub const REPLACED_KEY: &str = "agent_binary_replaced";
/// Событие для окна: агент только что заменил файл в папке установки.
pub const REPLACED_EVENT: &str = "agent://binary-replaced";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacedMark {
    /// Когда, мс от начала эпохи.
    pub at: i64,
    pub host: String,
    pub path: String,
    pub sha256_old: Option<String>,
    pub sha256_new: String,
    /// Подписан ли файл ключом выпуска: пока не проверяется, всегда `None`.
    pub signed: Option<bool>,
}

/// sha256 файла в шестнадцатеричном виде. `None`, если файла нет или он не читается.
pub async fn sha256_file(path: &Path) -> Option<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Some(
            hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        )
    })
    .await
    .ok()
    .flatten()
}

pub async fn save_replaced(db: &sqlx::SqlitePool, mark: &ReplacedMark) -> Result<(), String> {
    let value = serde_json::to_string(mark).map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(REPLACED_KEY)
    .bind(value)
    .execute(db)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub async fn load_replaced(db: &sqlx::SqlitePool) -> Option<ReplacedMark> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?1")
        .bind(REPLACED_KEY)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    row.and_then(|(v,)| serde_json::from_str(&v).ok())
}

pub async fn clear_replaced(db: &sqlx::SqlitePool) -> Result<(), String> {
    sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(REPLACED_KEY)
        .execute(db)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub async fn set_allowed_dirs(db: &sqlx::SqlitePool, dirs: &[PathBuf]) -> Result<(), String> {
    let value = serde_json::to_string(dirs).map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(DIRS_KEY)
    .bind(value)
    .execute(db)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "u@h:22/1";

    fn active(t: &TrustState, host: i64, now: Instant, ms: i64) -> bool {
        t.is_active(host, now, ms, FP)
    }

    #[test]
    fn trust_is_per_host_and_ends_by_itself() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 15, t0, 0, FP.into()).unwrap();
        assert!(active(&trust, 1, t0, 0));
        assert!(!active(&trust, 2, t0, 0), "другой сервер не доверен");
        let min = 60_000;
        assert!(active(&trust, 1, t0 + Duration::from_secs(14 * 60), 14 * min));
        assert!(!active(&trust, 1, t0 + Duration::from_secs(15 * 60), 15 * min));
        assert!(!active(&trust, 1, t0, 0), "истёкшее не возвращается");
    }

    /// Сон: монотонные часы стояли, настенные ушли вперёд.
    #[test]
    fn trust_does_not_survive_a_sleep() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 15, t0, 0, FP.into()).unwrap();
        // Instant прошёл только минуту, а по настенным часам — два часа.
        assert!(!active(&trust, 1, t0 + Duration::from_secs(60), 2 * 3_600_000));
        assert!(!active(&trust, 1, t0, 0), "после сна доверие снято совсем");
    }

    /// Часы переведены назад: Instant вышел, настенное время — нет.
    #[test]
    fn either_clock_running_out_ends_it() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 15, t0, 1_000_000, FP.into()).unwrap();
        assert!(!active(&trust, 1, t0 + Duration::from_secs(16 * 60), 1_000_000));
    }

    #[test]
    fn a_changed_host_record_ends_it() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 15, t0, 0, FP.into()).unwrap();
        assert!(!trust.is_active(1, t0, 0, "u@other:22/1"));
        assert!(!active(&trust, 1, t0, 0), "и обратно не возвращается");
    }

    #[test]
    fn any_term_from_a_minute_to_a_day_is_accepted() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        for minutes in [0, 1441, 1442, u64::MAX / 120, u64::MAX] {
            assert_eq!(
                trust.grant(1, minutes, t0, 0, FP.into()),
                Err("errors.trustBadDuration".to_string()),
                "{minutes}"
            );
        }
        for minutes in [1, 2, 15, 90, 1439, 1440] {
            assert!(trust.grant(1, minutes, t0, 0, FP.into()).is_ok(), "{minutes}");
        }
    }

    #[test]
    fn a_day_long_term_holds_on_both_clocks() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 1440, t0, 0, FP.into()).unwrap();
        let hour = Duration::from_secs(3600);
        assert!(trust.is_active(1, t0 + 23 * hour, 23 * 3_600_000, FP));
        // Instant во сне стоит, а настенное время ушло за срок.
        assert!(!trust.is_active(1, t0 + hour, 24 * 3_600_000 + 1, FP));
        trust.grant(1, 1440, t0, 0, FP.into()).unwrap();
        assert!(!trust.is_active(1, t0 + 24 * hour, 3_600_000, FP), "вышли обычные часы");
    }

    #[test]
    fn expiry_time_is_reported_in_milliseconds() {
        let trust = TrustState::new();
        let info = trust.grant(7, 60, Instant::now(), 5_000, FP.into()).unwrap();
        assert_eq!(info, TrustInfo { host_id: 7, expires_at: 5_000 + 3_600_000 });
    }

    #[test]
    fn stop_removes_one_host_and_stop_all_removes_everything() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 15, t0, 0, FP.into()).unwrap();
        trust.grant(2, 60, t0, 0, FP.into()).unwrap();
        assert!(trust.revoke(1));
        assert!(!trust.revoke(1));
        assert!(active(&trust, 2, t0, 0));
        assert!(trust.revoke_all());
        assert!(!active(&trust, 2, t0, 0));
        assert!(!trust.revoke_all());
    }

    #[test]
    fn sweep_drops_only_the_expired() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 15, t0, 0, FP.into()).unwrap();
        trust.grant(2, 240, t0, 0, FP.into()).unwrap();
        assert!(!trust.sweep(t0, 0));
        assert!(trust.sweep(t0 + Duration::from_secs(16 * 60), 16 * 60_000));
        assert_eq!(trust.list(t0, 0).len(), 1);
        assert_eq!(trust.list(t0, 0)[0].host_id, 2);
    }

    #[test]
    fn downloaded_files_are_remembered_only_for_the_term() {
        let trust = TrustState::new();
        let t0 = Instant::now();
        trust.grant(1, 15, t0, 0, FP.into()).unwrap();
        let file = Path::new("/home/u/out/a.bin");
        assert!(!trust.was_downloaded(1, file));
        trust.note_download(1, file);
        assert!(trust.was_downloaded(1, file));
        assert!(!trust.was_downloaded(2, file));
        trust.revoke(1);
        assert!(!trust.was_downloaded(1, file));
    }

    /// Смена адреса промежуточного сервера меняет снимок (М3).
    #[tokio::test]
    async fn the_snapshot_follows_the_jump_host() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");
        for (id, name, jump) in [(1, "jump", None), (2, "web", Some(1))] {
            sqlx::query(
                "INSERT INTO hosts (id, name, hostname, port, username, auth_method, jump_host_id, sync_id) \
                 VALUES (?1, ?2, ?2, 22, 'u', 'password', ?3, \
                 '00000000-0000-4000-8000-00000000000' || ?1)",
            )
            .bind(id)
            .bind(name)
            .bind(jump)
            .execute(&pool)
            .await
            .expect("хост");
        }
        let before = host_fingerprint(&pool, 2).await.expect("снимок");
        for change in ["hostname = 'evil'", "port = 2222", "username = 'x'"] {
            sqlx::query(&format!("UPDATE hosts SET {change} WHERE id = 1"))
                .execute(&pool)
                .await
                .expect("правка");
            let after = host_fingerprint(&pool, 2).await.expect("снимок");
            assert_ne!(before, after, "{change}");
        }
        assert_eq!(host_fingerprint(&pool, 99).await, None);
    }
}
