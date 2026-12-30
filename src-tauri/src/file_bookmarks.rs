//! Закладки папок в панелях SFTP (#135): по хосту и для компьютера.
//! Только на этом устройстве, в синхронизацию не входят.

use serde::Serialize;
use sqlx::{FromRow, SqlitePool};

pub const MAX_PATH_BYTES: usize = 4096;
pub const MAX_LABEL_CHARS: usize = 80;
pub const MAX_PER_HOST: i64 = 50;

pub const ERR_INVALID: &str = "errors.bookmarkInvalid";
pub const ERR_LIMIT: &str = "errors.bookmarkLimit";

#[derive(Debug, Clone, FromRow, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileBookmark {
    pub id: i64,
    pub host_id: Option<i64>,
    pub path: String,
    pub label: Option<String>,
    pub created_at: String,
}

const FIELDS: &str = "id, host_id, path, label, CAST(created_at AS TEXT) AS created_at";

fn db_err(e: sqlx::Error) -> String {
    crate::errors::db_save("file_bookmarks", e)
}

/// Абсолютный путь: unix «/…» или Windows «C:\…» / «C:/…» / «\\сервер».
fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/'))
}

fn check_path(path: &str) -> Result<(), String> {
    match path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.contains('\0')
        || !is_absolute(path)
    {
        true => Err(ERR_INVALID.to_string()),
        false => Ok(()),
    }
}

/// Пустая подпись — `None`; слишком длинная — отказ.
fn clean_label(label: Option<String>) -> Result<Option<String>, String> {
    let Some(label) = label
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
    else {
        return Ok(None);
    };
    match label.chars().count() > MAX_LABEL_CHARS || label.contains('\0') {
        true => Err(ERR_INVALID.to_string()),
        false => Ok(Some(label)),
    }
}

pub async fn list(db: &SqlitePool, host_id: Option<i64>) -> Result<Vec<FileBookmark>, String> {
    let sql = format!(
        "SELECT {FIELDS} FROM file_bookmarks WHERE COALESCE(host_id, 0) = COALESCE(?1, 0) ORDER BY id"
    );
    sqlx::query_as(&sql)
        .bind(host_id)
        .fetch_all(db)
        .await
        .map_err(|e| crate::errors::db_load("file_bookmarks", e))
}

/// Добавить. Тот же путь у того же хоста — не ошибка, вернётся прежняя запись.
pub async fn add(
    db: &SqlitePool,
    host_id: Option<i64>,
    path: &str,
    label: Option<String>,
) -> Result<FileBookmark, String> {
    check_path(path)?;
    let label = clean_label(label)?;
    if let Some(host_id) = host_id {
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM hosts WHERE id = ?1")
            .bind(host_id)
            .fetch_optional(db)
            .await
            .map_err(db_err)?;
        if exists.is_none() {
            return Err(ERR_INVALID.to_string());
        }
    }

    // Замок сразу: сначала чтение, потом запись — у ленивой транзакции такая
    // запись при занятой базе падает без ожидания.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(db_err)?;
    let find = format!(
        "SELECT {FIELDS} FROM file_bookmarks WHERE COALESCE(host_id, 0) = COALESCE(?1, 0) AND path = ?2"
    );
    let existing: Option<FileBookmark> = sqlx::query_as(&find)
        .bind(host_id)
        .bind(path)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
    if let Some(existing) = existing {
        return Ok(existing);
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM file_bookmarks WHERE COALESCE(host_id, 0) = COALESCE(?1, 0)",
    )
    .bind(host_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if count >= MAX_PER_HOST {
        return Err(ERR_LIMIT.to_string());
    }
    let insert = format!(
        "INSERT INTO file_bookmarks (host_id, path, label) VALUES (?1, ?2, ?3) RETURNING {FIELDS}"
    );
    let added: FileBookmark = sqlx::query_as(&insert)
        .bind(host_id)
        .bind(path)
        .bind(label)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(added)
}

/// Убрать. Несуществующая запись — не ошибка.
pub async fn remove(db: &SqlitePool, id: i64) -> Result<(), String> {
    sqlx::query("DELETE FROM file_bookmarks WHERE id = ?1")
        .bind(id)
        .execute(db)
        .await
        .map_err(db_err)?;
    Ok(())
}

pub async fn rename(
    db: &SqlitePool,
    id: i64,
    label: Option<String>,
) -> Result<FileBookmark, String> {
    let label = clean_label(label)?;
    let sql = format!("UPDATE file_bookmarks SET label = ?2 WHERE id = ?1 RETURNING {FIELDS}");
    sqlx::query_as(&sql)
        .bind(id)
        .bind(label)
        .fetch_optional(db)
        .await
        .map_err(db_err)?
        .ok_or_else(|| ERR_INVALID.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn db() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::MIGRATOR.run(&pool).await.unwrap();
        pool
    }

    async fn host(pool: &SqlitePool, name: &str) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES (?1, 'h.example', 22, 'u', 'agent', ?2) RETURNING id",
        )
        .bind(name)
        .bind(crate::db::new_sync_id())
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// Базу в это время пишет кто-то ещё (синхронизация): закладка ждёт, а не падает.
    #[tokio::test]
    async fn adding_waits_for_another_writer() {
        let (pool, dir) = crate::db::busy_tests::file_db().await;
        let h = host(&pool, "a").await;
        let added = crate::db::busy_tests::while_locked(&pool, add(&pool, Some(h), "/srv", None)).await;
        assert_eq!(added.unwrap().path, "/srv");
        pool.close().await;
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn adds_lists_in_order_and_is_idempotent() {
        let pool = db().await;
        let h = host(&pool, "a").await;
        let first = add(&pool, Some(h), "/srv/www", None).await.unwrap();
        add(&pool, Some(h), "/var/log", Some("  логи ".into()))
            .await
            .unwrap();
        let again = add(&pool, Some(h), "/srv/www", Some("другое".into()))
            .await
            .unwrap();
        assert_eq!(again, first, "повтор вернул прежнюю запись");
        let all = list(&pool, Some(h)).await.unwrap();
        assert_eq!(
            all.iter().map(|b| b.path.as_str()).collect::<Vec<_>>(),
            ["/srv/www", "/var/log"]
        );
        assert_eq!(all[1].label.as_deref(), Some("логи"));
    }

    #[tokio::test]
    async fn the_computer_and_each_host_have_their_own_lists() {
        let pool = db().await;
        let (a, b) = (host(&pool, "a").await, host(&pool, "b").await);
        add(&pool, None, "/home/u", None).await.unwrap();
        add(&pool, None, "/home/u", None).await.unwrap();
        add(&pool, Some(a), "/home/u", None).await.unwrap();
        add(&pool, Some(b), "/home/u", None).await.unwrap();
        assert_eq!(list(&pool, None).await.unwrap().len(), 1);
        assert_eq!(list(&pool, Some(a)).await.unwrap().len(), 1);
        assert_eq!(list(&pool, Some(b)).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn deleting_a_host_takes_its_bookmarks_along() {
        let pool = db().await;
        let h = host(&pool, "a").await;
        add(&pool, Some(h), "/srv", None).await.unwrap();
        add(&pool, None, "/home/u", None).await.unwrap();
        sqlx::query("DELETE FROM hosts WHERE id = ?1")
            .bind(h)
            .execute(&pool)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM file_bookmarks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 1, "осталась только закладка компьютера");
    }

    #[tokio::test]
    async fn bad_input_and_the_limit_are_refused() {
        let pool = db().await;
        let h = host(&pool, "a").await;
        for bad in [
            "",
            "относительный/путь",
            "a\0b",
            &format!("/{}", "x".repeat(MAX_PATH_BYTES)),
        ] {
            assert_eq!(
                add(&pool, Some(h), bad, None).await.unwrap_err(),
                ERR_INVALID
            );
        }
        assert_eq!(
            add(&pool, Some(h), "/ok", Some("я".repeat(81)))
                .await
                .unwrap_err(),
            ERR_INVALID
        );
        assert_eq!(
            add(&pool, Some(9999), "/ok", None).await.unwrap_err(),
            ERR_INVALID
        );
        assert!(add(&pool, None, r"C:\Users\u", None).await.is_ok());
        for i in 0..MAX_PER_HOST {
            add(&pool, Some(h), &format!("/d{i}"), None).await.unwrap();
        }
        assert_eq!(
            add(&pool, Some(h), "/more", None).await.unwrap_err(),
            ERR_LIMIT
        );
        // Уже существующая при полном списке — не ошибка.
        assert!(add(&pool, Some(h), "/d0", None).await.is_ok());
    }

    #[tokio::test]
    async fn remove_and_rename_behave() {
        let pool = db().await;
        let b = add(&pool, None, "/home/u", None).await.unwrap();
        let renamed = rename(&pool, b.id, Some("дом".into())).await.unwrap();
        assert_eq!(renamed.label.as_deref(), Some("дом"));
        assert_eq!(rename(&pool, b.id, None).await.unwrap().label, None);
        assert_eq!(rename(&pool, 777, None).await.unwrap_err(), ERR_INVALID);
        remove(&pool, b.id).await.unwrap();
        remove(&pool, b.id).await.unwrap();
        assert!(list(&pool, None).await.unwrap().is_empty());
    }
}
