// TOFU + работа с таблицей known_hosts.
// См. docs/01-architecture/ssh-flow.md (раздел TOFU)

pub mod import;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownHost {
    pub id: i64,
    pub hostname: String,
    pub key_type: String,
    pub fingerprint: String,
    pub accepted_at: DateTime<Utc>,
}

const FIELDS: &str = "id, hostname, key_type, fingerprint, accepted_at";

/// Найти запись по hostname (нормализованному до "host:port") и алгоритму ключа.
pub async fn find(
    pool: &SqlitePool,
    hostname: &str,
    key_type: &str,
) -> Result<Option<KnownHost>, sqlx::Error> {
    let sql = format!("SELECT {FIELDS} FROM known_hosts WHERE hostname = ?1 AND key_type = ?2");
    sqlx::query_as::<_, KnownHost>(&sql)
        .bind(hostname)
        .bind(key_type)
        .fetch_optional(pool)
        .await
}

/// Хеш тройки (сервер:порт, тип ключа, отпечаток) для списка забытых.
pub fn triple_hash(hostname: &str, key_type: &str, fingerprint: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for part in [hostname, key_type, fingerprint] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Начать запись с блокировкой сразу (`BEGIN IMMEDIATE`).
///
/// Обычное `begin()` у SQLite ленивое: сначала читает, и первая запись в WAL
/// у другого писателя падает «database is locked» без ожидания — `busy_timeout`
/// сюда не применяется. Блокировка записи сразу ждёт её штатно.
async fn begin_write(
    pool: &SqlitePool,
) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, sqlx::Error> {
    pool.begin_with("BEGIN IMMEDIATE").await
}

/// Закончить запись, начатую `begin_write`: принять при успехе, откатить при ошибке.
async fn end_write<T>(
    tx: sqlx::Transaction<'static, sqlx::Sqlite>,
    result: Result<T, sqlx::Error>,
) -> Result<T, sqlx::Error> {
    match result {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(e) => {
            // Ошибка отката не важнее причины, по которой откатываем.
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn forget_in(
    tx: &mut sqlx::SqliteConnection,
    hostname: &str,
    key_type: &str,
    fingerprint: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR IGNORE INTO forgotten_host_keys (hash) VALUES (?1)")
        .bind(triple_hash(hostname, key_type, fingerprint))
        .execute(tx)
        .await?;
    Ok(())
}

/// Этот ключ человек убирал на этом устройстве.
pub async fn is_forgotten(
    pool: &SqlitePool,
    hostname: &str,
    key_type: &str,
    fingerprint: &str,
) -> Result<bool, sqlx::Error> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM forgotten_host_keys WHERE hash = ?1")
            .bind(triple_hash(hostname, key_type, fingerprint))
            .fetch_optional(pool)
            .await?;
    Ok(found.is_some())
}

/// Принять/обновить fingerprint. Upsert по уникальному индексу (hostname, key_type).
///
/// Прежний отпечаток той же пары, если он другой, считается убранным человеком
/// (он заменил его «ключ изменился»); принятый — снимается с забытых.
pub async fn accept(
    pool: &SqlitePool,
    hostname: &str,
    key_type: &str,
    fingerprint: &str,
) -> Result<KnownHost, sqlx::Error> {
    let mut conn = begin_write(pool).await?;
    let written = async {
        let previous: Option<String> = sqlx::query_scalar(
            "SELECT fingerprint FROM known_hosts WHERE hostname = ?1 AND key_type = ?2",
        )
        .bind(hostname)
        .bind(key_type)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(old) = previous.filter(|old| old != fingerprint) {
            forget_in(&mut conn, hostname, key_type, &old).await?;
        }
        sqlx::query("DELETE FROM forgotten_host_keys WHERE hash = ?1")
            .bind(triple_hash(hostname, key_type, fingerprint))
            .execute(&mut *conn)
            .await?;
        let sql = format!(
            "INSERT INTO known_hosts (hostname, key_type, fingerprint, sync_id) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(hostname, key_type) DO UPDATE \
            SET fingerprint = excluded.fingerprint, accepted_at = CURRENT_TIMESTAMP \
         RETURNING {FIELDS}"
        );
        let accepted = sqlx::query_as::<_, KnownHost>(&sql)
            .bind(hostname)
            .bind(key_type)
            .bind(fingerprint)
            .bind(crate::db::new_sync_id())
            .fetch_one(&mut *conn)
            .await?;
        Ok::<KnownHost, sqlx::Error>(accepted)
    }
    .await;
    let accepted = end_write(conn, written).await?;
    // Человек принял ключ снова: отказ «вы это убирали» неактуален. Ошибка
    // уборки списка не должна отменять принятие.
    if let Err(e) = crate::sync::refused::clear_host_key_forgotten(
        pool,
        &triple_hash(hostname, key_type, fingerprint),
    )
    .await
    {
        tracing::warn!(target: "sync", "не снят отказ по забытому ключу: {e:#}");
    }
    Ok(accepted)
}

/// Что делать с ключом, который предъявил сервер.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Этот ключ уже принят — подключаемся молча.
    Known,
    /// Об этом хосте не знаем ничего — обычный вопрос «доверять?».
    /// `forgotten` — этот самый ключ человек уже убирал на этом устройстве.
    New { forgotten: bool },
    /// Хост знаком, а ключ другой. `previous` — что было принято раньше;
    /// `forgotten` — предъявленный ключ человек когда-то уже убирал здесь.
    Changed { previous: String, forgotten: bool },
}

/// Сверить ключ сервера со всеми принятыми ключами этого хоста.
///
/// Искать только по `(hostname, key_type)` нельзя (ревью 2026-11-17, H1):
/// хост знаком по ключу ed25519, а посредник предъявляет ecdsa — записи
/// для ecdsa нет, и человек видел спокойный вопрос «новый хост» вместо
/// предупреждения «ключ изменился». Тип ключа выбирает тот, кто отвечает,
/// то есть и посредник тоже. Поэтому любой принятый ключ хоста другого типа
/// означает «изменился», как и у OpenSSH.
///
/// Когда тип другой, в `previous` пишется и тип: отпечатки разных типов
/// иначе выглядели бы просто разными, без объяснения, почему.
pub async fn verdict(
    pool: &SqlitePool,
    hostname: &str,
    key_type: &str,
    fingerprint: &str,
) -> Result<Verdict, sqlx::Error> {
    let sql = format!("SELECT {FIELDS} FROM known_hosts WHERE hostname = ?1 ORDER BY id");
    let accepted = sqlx::query_as::<_, KnownHost>(&sql)
        .bind(hostname)
        .fetch_all(pool)
        .await?;

    if accepted
        .iter()
        .any(|k| k.key_type == key_type && k.fingerprint == fingerprint)
    {
        return Ok(Verdict::Known);
    }
    let forgotten = is_forgotten(pool, hostname, key_type, fingerprint).await?;
    if let Some(same_type) = accepted.iter().find(|k| k.key_type == key_type) {
        return Ok(Verdict::Changed {
            previous: same_type.fingerprint.clone(),
            forgotten,
        });
    }
    match accepted.first() {
        Some(other) => Ok(Verdict::Changed {
            previous: format!("{} {}", other.key_type, other.fingerprint),
            forgotten,
        }),
        None => Ok(Verdict::New { forgotten }),
    }
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<KnownHost>, sqlx::Error> {
    let sql = format!("SELECT {FIELDS} FROM known_hosts ORDER BY hostname, key_type");
    sqlx::query_as::<_, KnownHost>(&sql).fetch_all(pool).await
}

pub async fn remove(pool: &SqlitePool, id: i64) -> Result<(), sqlx::Error> {
    let mut conn = begin_write(pool).await?;
    let done = async {
        let row: Option<(String, String, String)> =
            sqlx::query_as("SELECT hostname, key_type, fingerprint FROM known_hosts WHERE id = ?1")
                .bind(id)
                .fetch_optional(&mut *conn)
                .await?;
        if let Some((hostname, key_type, fingerprint)) = row {
            forget_in(&mut conn, &hostname, &key_type, &fingerprint).await?;
        }
        sqlx::query("DELETE FROM known_hosts WHERE id = ?1")
            .bind(id)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }
    .await;
    end_write(conn, done).await
}

pub async fn clear(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut conn = begin_write(pool).await?;
    let done = async {
        let rows: Vec<(String, String, String)> =
            sqlx::query_as("SELECT hostname, key_type, fingerprint FROM known_hosts")
                .fetch_all(&mut *conn)
                .await?;
        for (hostname, key_type, fingerprint) in rows {
            forget_in(&mut conn, &hostname, &key_type, &fingerprint).await?;
        }
        sqlx::query("DELETE FROM known_hosts")
            .execute(&mut *conn)
            .await?;
        Ok(())
    }
    .await;
    end_write(conn, done).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn fresh_db() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("подключение к памяти");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");
        pool
    }

    const HOST: &str = "srv.example:22";

    /// Посредник предъявляет ключ другого алгоритма — это «изменился», а не
    /// «новый хост» (ревью 2026-11-17, H1). Поиск по паре (хост, тип) давал
    /// здесь `New`: записи для ecdsa нет, и человек видел спокойный вопрос.
    #[tokio::test]
    async fn a_key_of_another_type_on_a_known_host_is_a_change() {
        let pool = fresh_db().await;
        accept(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
            .await
            .unwrap();

        let v = verdict(&pool, HOST, "ecdsa-sha2-nistp256", "SHA256:mitm")
            .await
            .unwrap();
        assert_eq!(
            v,
            Verdict::Changed {
                previous: "ssh-ed25519 SHA256:edkey".into(),
                forgotten: false
            }
        );
    }

    #[tokio::test]
    async fn the_accepted_key_is_known_and_a_new_host_is_new() {
        let pool = fresh_db().await;
        accept(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
            .await
            .unwrap();

        assert_eq!(
            verdict(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
                .await
                .unwrap(),
            Verdict::Known
        );
        assert_eq!(
            verdict(&pool, "other.example:22", "ssh-ed25519", "SHA256:edkey")
                .await
                .unwrap(),
            Verdict::New { forgotten: false }
        );
    }

    /// Убранный ключ при следующем подключении — «новый сервер» с пометкой.
    #[tokio::test]
    async fn a_removed_key_is_new_but_marked() {
        let pool = fresh_db().await;
        let row = accept(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
            .await
            .unwrap();
        remove(&pool, row.id).await.unwrap();
        assert_eq!(
            verdict(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
                .await
                .unwrap(),
            Verdict::New { forgotten: true }
        );
        assert_eq!(
            verdict(&pool, HOST, "ssh-ed25519", "SHA256:other")
                .await
                .unwrap(),
            Verdict::New { forgotten: false }
        );
        accept(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
            .await
            .unwrap();
        assert_eq!(
            verdict(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
                .await
                .unwrap(),
            Verdict::Known
        );
    }

    /// Тот же тип с другим отпечатком — прежний отпечаток без приписки типа.
    #[tokio::test]
    async fn a_different_key_of_the_same_type_is_a_change() {
        let pool = fresh_db().await;
        accept(&pool, HOST, "ssh-rsa", "SHA256:rsa").await.unwrap();
        accept(&pool, HOST, "ssh-ed25519", "SHA256:edkey")
            .await
            .unwrap();

        assert_eq!(
            verdict(&pool, HOST, "ssh-ed25519", "SHA256:other")
                .await
                .unwrap(),
            Verdict::Changed {
                previous: "SHA256:edkey".into(),
                forgotten: false
            }
        );
        // Принятый ключ любого из типов хоста — знакомый.
        assert_eq!(
            verdict(&pool, HOST, "ssh-rsa", "SHA256:rsa").await.unwrap(),
            Verdict::Known
        );
    }

    /// Ключ, убранный человеком, на знакомом хосте в окне «ключ изменился»
    /// тоже помечен (ревью cyber, М3).
    #[tokio::test]
    async fn a_removed_key_is_marked_in_a_change_prompt_too() {
        let pool = fresh_db().await;
        let old = accept(&pool, HOST, "ssh-ed25519", "SHA256:old")
            .await
            .unwrap();
        remove(&pool, old.id).await.unwrap();
        accept(&pool, HOST, "ssh-ed25519", "SHA256:new")
            .await
            .unwrap();
        assert_eq!(
            verdict(&pool, HOST, "ssh-ed25519", "SHA256:old")
                .await
                .unwrap(),
            Verdict::Changed {
                previous: "SHA256:new".into(),
                forgotten: true
            }
        );
    }

    /// Запись берёт блокировку сразу: другой писатель уже внутри — ждём, а не
    /// падаем «database is locked» посреди транзакции (ревью cyber, С3).
    #[tokio::test]
    async fn accept_waits_for_another_writer_instead_of_failing() {
        let dir = std::env::temp_dir().join(format!("dz-kh-{}", crate::db::new_sync_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let url = format!("sqlite://{}?mode=rwc", dir.join("t.db").display());
        let pool = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(
                url.parse::<sqlx::sqlite::SqliteConnectOptions>()
                    .unwrap()
                    .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
                    .busy_timeout(std::time::Duration::from_secs(5)),
            )
            .await
            .unwrap();
        crate::db::MIGRATOR.run(&pool).await.unwrap();

        let mut other = pool.acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *other)
            .await
            .unwrap();
        let waiting = {
            let pool = pool.clone();
            tokio::spawn(async move { accept(&pool, HOST, "ssh-ed25519", "SHA256:k").await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        sqlx::query("COMMIT").execute(&mut *other).await.unwrap();
        drop(other);
        waiting.await.unwrap().expect("запись дождалась блокировки");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
