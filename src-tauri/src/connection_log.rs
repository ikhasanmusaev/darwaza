use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqlitePool};
use uuid::Uuid;

#[derive(Debug, Clone, FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionLogEntry {
    pub id: i64,
    pub host_id: i64,
    pub session_id: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub status: String,
    pub error: Option<String>,
}

const FIELDS: &str = "id, host_id, session_id, started_at, ended_at, status, error";

/// Записать начало подключения. `by_user` — его начал человек, а не агент,
/// проверка или восстановление вкладок.
pub async fn start(
    pool: &SqlitePool,
    host_id: i64,
    session_id: Uuid,
    by_user: bool,
) -> Result<i64, sqlx::Error> {
    let sid = session_id.to_string();
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO connection_log (host_id, session_id, by_user) VALUES (?1, ?2, ?3) \
         RETURNING id",
    )
    .bind(host_id)
    .bind(&sid)
    .bind(by_user)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Вход на сервер удался.
pub async fn connected(pool: &SqlitePool, session_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE connection_log SET connected_at = datetime('now') WHERE session_id = ?1")
        .bind(session_id.to_string())
        .execute(pool)
        .await?;
    Ok(())
}

/// Отметить у сервера время последнего подключения — только если подключился
/// человек: входы агента, проверок и восстановления вкладок его не меняют.
/// Отвечает, изменилось ли что-нибудь.
pub async fn touch_host(pool: &SqlitePool, session_id: Uuid) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE hosts SET last_connected_at = CURRENT_TIMESTAMP WHERE id = \
         (SELECT host_id FROM connection_log WHERE session_id = ?1 AND by_user = 1)",
    )
    .bind(session_id.to_string())
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Серверы, к которым человек чаще всего удачно подключался за последние `days`
/// дней. При равенстве раньше тот, к кому подключались позже.
pub async fn popular(pool: &SqlitePool, days: i64, limit: i64) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT host_id FROM connection_log \
         WHERE by_user = 1 AND connected_at >= datetime('now', ?1) \
         GROUP BY host_id ORDER BY COUNT(*) DESC, MAX(connected_at) DESC, MAX(id) DESC LIMIT ?2",
    )
    .bind(format!("-{} days", days.clamp(1, 365)))
    .bind(limit.clamp(1, 100))
    .fetch_all(pool)
    .await
}

pub async fn finish(
    pool: &SqlitePool,
    session_id: Uuid,
    status: &str,
    error: Option<&str>,
) -> Result<(), sqlx::Error> {
    let sid = session_id.to_string();
    sqlx::query(
        "UPDATE connection_log SET ended_at = datetime('now'), status = ?2, error = ?3 \
         WHERE session_id = ?1 AND ended_at IS NULL",
    )
    .bind(&sid)
    .bind(status)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list(pool: &SqlitePool, limit: i64) -> Result<Vec<ConnectionLogEntry>, sqlx::Error> {
    let sql = format!("SELECT {FIELDS} FROM connection_log ORDER BY started_at DESC LIMIT ?1");
    sqlx::query_as::<_, ConnectionLogEntry>(&sql)
        .bind(limit)
        .fetch_all(pool)
        .await
}

pub async fn list_by_host(
    pool: &SqlitePool,
    host_id: i64,
    limit: i64,
) -> Result<Vec<ConnectionLogEntry>, sqlx::Error> {
    let sql = format!(
        "SELECT {FIELDS} FROM connection_log WHERE host_id = ?1 ORDER BY started_at DESC LIMIT ?2"
    );
    sqlx::query_as::<_, ConnectionLogEntry>(&sql)
        .bind(host_id)
        .bind(limit)
        .fetch_all(pool)
        .await
}

/// Записать, что в этой сессии ведётся запись в файл `name` (имя, не путь).
/// Вызывается при старте записи — и кнопкой, и автозаписью. Повтор молча
/// игнорируется.
pub async fn link_recording(
    pool: &SqlitePool,
    session_id: Uuid,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR IGNORE INTO connection_log_recordings (log_id, name) \
         SELECT id, ?2 FROM connection_log WHERE session_id = ?1",
    )
    .bind(session_id.to_string())
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

/// Файлы записей строк истории этого хоста: `(строка, имя)` в порядке появления.
pub async fn recordings_of_host(
    pool: &SqlitePool,
    host_id: i64,
) -> Result<Vec<(i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.log_id, r.name FROM connection_log_recordings r \
         JOIN connection_log l ON l.id = r.log_id WHERE l.host_id = ?1 ORDER BY r.id",
    )
    .bind(host_id)
    .fetch_all(pool)
    .await
}

/// Все имена файлов, уже связанных с какой-либо строкой истории.
pub async fn linked_names(
    pool: &SqlitePool,
) -> Result<std::collections::HashSet<String>, sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar("SELECT DISTINCT name FROM connection_log_recordings")
        .fetch_all(pool)
        .await?;
    Ok(names.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::MIGRATOR.run(&pool).await.unwrap();
        pool
    }

    async fn new_host(pool: &SqlitePool, name: &str) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES (?1, 'example.org', 22, 'root', 'password', ?2) RETURNING id",
        )
        .bind(name)
        .bind(crate::db::new_sync_id())
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// Удачное подключение `days` дней назад.
    async fn login(pool: &SqlitePool, host: i64, by_user: bool, days: i64) {
        let session = Uuid::new_v4();
        start(pool, host, session, by_user).await.unwrap();
        connected(pool, session).await.unwrap();
        sqlx::query(
            "UPDATE connection_log SET connected_at = datetime('now', ?2) WHERE session_id = ?1",
        )
        .bind(session.to_string())
        .bind(format!("-{days} days"))
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn only_the_persons_login_moves_the_last_connection_time() {
        let pool = db().await;
        let host = new_host(&pool, "web").await;
        let other = new_host(&pool, "other").await;
        let last = |id: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
                    "SELECT last_connected_at FROM hosts WHERE id = ?1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

        let agent = Uuid::new_v4();
        start(&pool, host, agent, false).await.unwrap();
        assert!(!touch_host(&pool, agent).await.unwrap());
        assert!(last(host).await.is_none());

        let person = Uuid::new_v4();
        start(&pool, host, person, true).await.unwrap();
        assert!(touch_host(&pool, person).await.unwrap());
        assert!(last(host).await.is_some());
        assert!(last(other).await.is_none());
    }

    #[tokio::test]
    async fn popular_hosts_are_ordered_by_the_persons_successful_logins() {
        let pool = db().await;
        let mut hosts = Vec::new();
        for name in ["often", "older", "newer", "agent", "refused", "last-month"] {
            hosts.push(new_host(&pool, name).await);
        }
        let [often, older, newer, agent, refused, last_month] = hosts[..] else {
            unreachable!()
        };
        for _ in 0..3 {
            login(&pool, often, true, 5).await;
            login(&pool, agent, false, 1).await;
            login(&pool, last_month, true, 30).await;
            // Вход не удался: строка есть, отметки о входе нет.
            let session = Uuid::new_v4();
            start(&pool, refused, session, true).await.unwrap();
            finish(&pool, session, "failed", Some("отказ")).await.unwrap();
        }
        login(&pool, newer, true, 1).await;
        login(&pool, older, true, 2).await;

        assert_eq!(popular(&pool, 7, 10).await.unwrap(), [often, newer, older]);
        assert_eq!(popular(&pool, 7, 2).await.unwrap(), [often, newer]);
        assert_eq!(popular(&pool, 60, 1).await.unwrap().len(), 1);
    }

    /// Подключилась, а потом оборвалась — вход всё равно был.
    #[tokio::test]
    async fn a_session_that_broke_later_still_counts() {
        let pool = db().await;
        let host = new_host(&pool, "h").await;
        let session = Uuid::new_v4();
        start(&pool, host, session, true).await.unwrap();
        assert!(popular(&pool, 7, 10).await.unwrap().is_empty());
        connected(&pool, session).await.unwrap();
        finish(&pool, session, "failed", Some("обрыв")).await.unwrap();
        assert_eq!(popular(&pool, 7, 10).await.unwrap(), [host]);
    }

    #[tokio::test]
    async fn a_recording_is_linked_to_its_session_row_and_survives_in_history() {
        let pool = db().await;
        let host: i64 = sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES ('h', 'example.org', 22, 'root', 'password', ?1) RETURNING id",
        )
        .bind(crate::db::new_sync_id())
        .fetch_one(&pool)
        .await
        .unwrap();
        let (s1, s2) = (Uuid::new_v4(), Uuid::new_v4());
        let row1 = start(&pool, host, s1, true).await.unwrap();
        start(&pool, host, s2, true).await.unwrap();

        link_recording(&pool, s1, "h-20261231-100000.cast").await.unwrap();
        link_recording(&pool, s1, "h-20261231-100500.cast").await.unwrap();
        // Повтор и чужая сессия, которой нет, ничего не ломают.
        link_recording(&pool, s1, "h-20261231-100000.cast").await.unwrap();
        link_recording(&pool, Uuid::new_v4(), "x.cast").await.unwrap();

        let got = recordings_of_host(&pool, host).await.unwrap();
        assert_eq!(
            got,
            vec![
                (row1, "h-20261231-100000.cast".to_string()),
                (row1, "h-20261231-100500.cast".to_string())
            ]
        );
        assert_eq!(linked_names(&pool).await.unwrap().len(), 2);

        // Удалили хост — строки и связи уходят вместе.
        sqlx::query("DELETE FROM hosts WHERE id = ?1").bind(host).execute(&pool).await.unwrap();
        assert!(linked_names(&pool).await.unwrap().is_empty());
    }
}
