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

/// Принять/обновить fingerprint. Upsert по уникальному индексу (hostname, key_type).
pub async fn accept(
    pool: &SqlitePool,
    hostname: &str,
    key_type: &str,
    fingerprint: &str,
) -> Result<KnownHost, sqlx::Error> {
    let sql = format!(
        "INSERT INTO known_hosts (hostname, key_type, fingerprint, sync_id) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(hostname, key_type) DO UPDATE \
            SET fingerprint = excluded.fingerprint, accepted_at = CURRENT_TIMESTAMP \
         RETURNING {FIELDS}"
    );
    sqlx::query_as::<_, KnownHost>(&sql)
        .bind(hostname)
        .bind(key_type)
        .bind(fingerprint)
        .bind(crate::db::new_sync_id())
        .fetch_one(pool)
        .await
}

/// Что делать с ключом, который предъявил сервер.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Этот ключ уже принят — подключаемся молча.
    Known,
    /// Об этом хосте не знаем ничего — обычный вопрос «доверять?».
    New,
    /// Хост знаком, а ключ другой. `previous` — что было принято раньше.
    Changed { previous: String },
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
    if let Some(same_type) = accepted.iter().find(|k| k.key_type == key_type) {
        return Ok(Verdict::Changed {
            previous: same_type.fingerprint.clone(),
        });
    }
    match accepted.first() {
        Some(other) => Ok(Verdict::Changed {
            previous: format!("{} {}", other.key_type, other.fingerprint),
        }),
        None => Ok(Verdict::New),
    }
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<KnownHost>, sqlx::Error> {
    let sql = format!("SELECT {FIELDS} FROM known_hosts ORDER BY hostname, key_type");
    sqlx::query_as::<_, KnownHost>(&sql).fetch_all(pool).await
}

pub async fn remove(pool: &SqlitePool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM known_hosts WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn clear(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM known_hosts").execute(pool).await?;
    Ok(())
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
                previous: "ssh-ed25519 SHA256:edkey".into()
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
            Verdict::New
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
                previous: "SHA256:edkey".into()
            }
        );
        // Принятый ключ любого из типов хоста — знакомый.
        assert_eq!(
            verdict(&pool, HOST, "ssh-rsa", "SHA256:rsa").await.unwrap(),
            Verdict::Known
        );
    }
}
