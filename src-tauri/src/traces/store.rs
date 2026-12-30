//! База «Следов» и «Атак»: прошлый снимок, известные входы, выключатели.
//! Только это устройство; в `SYNCABLE` ничего из этого нет.

use super::attacks::AcceptedLogin;
use super::diff::{Accepted, Stored};
use super::parse::Live;
use sqlx::{Row, SqlitePool};

/// Общий выключатель. Нет записи — включено.
pub const SETTING_KEY: &str = "traces.check";
/// Предел известных входов на сервер.
pub const KNOWN_LOGINS_MAX: i64 = 500;

pub type Result<T> = std::result::Result<T, sqlx::Error>;

/// Одно место, где потом встанет проверка подписки. Сейчас без ограничений.
pub fn traces_allowed(_host_id: i64) -> std::result::Result<(), &'static str> {
    Ok(())
}

async fn global_enabled(db: &SqlitePool) -> bool {
    match sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
        .bind(SETTING_KEY)
        .fetch_optional(db)
        .await
    {
        Ok(value) => value.as_deref() != Some("0"),
        Err(e) => {
            tracing::warn!(target: "traces", "не прочиталась настройка сверки: {e}");
            true
        }
    }
}

/// Идёт ли сверка при подключении к серверу: своя настройка сервера важнее общей.
pub async fn enabled_for(db: &SqlitePool, host_id: i64) -> bool {
    match sqlx::query_scalar::<_, i64>("SELECT enabled FROM host_trace_prefs WHERE host_id = ?1")
        .bind(host_id)
        .fetch_optional(db)
        .await
    {
        Ok(Some(v)) => v != 0,
        Ok(None) => global_enabled(db).await,
        Err(e) => {
            tracing::warn!(target: "traces", "не прочитан выключатель сервера: {e}");
            global_enabled(db).await
        }
    }
}

/// `None` — вернуть «как общий».
pub async fn set_host_pref(db: &SqlitePool, host_id: i64, enabled: Option<bool>) -> Result<()> {
    match enabled {
        Some(v) => {
            sqlx::query(
                "INSERT INTO host_trace_prefs (host_id, enabled) VALUES (?1, ?2) \
                 ON CONFLICT(host_id) DO UPDATE SET enabled = excluded.enabled",
            )
            .bind(host_id)
            .bind(i64::from(v))
            .execute(db)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM host_trace_prefs WHERE host_id = ?1")
                .bind(host_id)
                .execute(db)
                .await?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub server_key_fp: String,
    pub taken_at: i64,
    pub reviewed: bool,
    pub not_checked: Vec<String>,
}

pub async fn meta(db: &SqlitePool, host_id: i64, user: &str) -> Result<Option<SnapshotMeta>> {
    let row = sqlx::query(
        "SELECT server_key_fp, taken_at, reviewed, not_checked FROM host_snapshots \
         WHERE host_id = ?1 AND login_user = ?2",
    )
    .bind(host_id)
    .bind(user)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| SnapshotMeta {
        server_key_fp: r.get("server_key_fp"),
        taken_at: r.get("taken_at"),
        reviewed: r.get::<i64, _>("reviewed") != 0,
        not_checked: r
            .get::<String, _>("not_checked")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
    }))
}

pub async fn items(db: &SqlitePool, host_id: i64, user: &str) -> Result<Vec<Stored>> {
    let rows = sqlx::query(
        "SELECT kind, subject, digest, extra, first_seen FROM host_snapshot_items \
         WHERE host_id = ?1 AND login_user = ?2",
    )
    .bind(host_id)
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Stored {
            kind: r.get("kind"),
            subject: r.get("subject"),
            digest: r.get("digest"),
            extra: r.get("extra"),
            first_seen: r.get("first_seen"),
        })
        .collect())
}

/// Положить первый снимок (или заменить прежний, если сменился ключ сервера и
/// человек согласился начать заново). Одной транзакцией.
pub async fn save_initial(
    db: &SqlitePool,
    host_id: i64,
    user: &str,
    server_key_fp: &str,
    live: &Live,
    now: i64,
) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM host_snapshots WHERE host_id = ?1 AND login_user = ?2")
        .bind(host_id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO host_snapshots (host_id, login_user, server_key_fp, taken_at, reviewed, not_checked) \
         VALUES (?1, ?2, ?3, ?4, 0, ?5)",
    )
    .bind(host_id)
    .bind(user)
    .bind(server_key_fp)
    .bind(now)
    .bind(live.not_checked.join(","))
    .execute(&mut *tx)
    .await?;
    for item in live.items.iter().filter(|i| !super::diff::is_red(i)) {
        insert_item(&mut tx, host_id, user, item, now).await?;
    }
    tx.commit().await
}

async fn insert_item(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    host_id: i64,
    user: &str,
    item: &super::parse::Item,
    now: i64,
) -> Result<()> {
    // `text` в базу не идёт: только вид, имя, хеш и признаки.
    sqlx::query(
        "INSERT INTO host_snapshot_items (host_id, login_user, kind, subject, digest, extra, first_seen) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(host_id, login_user, kind, subject) DO UPDATE SET \
             digest = excluded.digest, extra = excluded.extra",
    )
    .bind(host_id)
    .bind(user)
    .bind(item.kind)
    .bind(&item.subject)
    .bind(&item.digest)
    .bind(&item.extra)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Применить принятые человеком пункты. Снимок меняется только здесь.
pub async fn apply_accept(
    db: &SqlitePool,
    host_id: i64,
    user: &str,
    accepted: &Accepted,
    now: i64,
) -> Result<()> {
    let mut tx = db.begin().await?;
    for item in &accepted.upsert {
        insert_item(&mut tx, host_id, user, item, now).await?;
    }
    for (kind, subject) in &accepted.remove {
        sqlx::query(
            "DELETE FROM host_snapshot_items \
             WHERE host_id = ?1 AND login_user = ?2 AND kind = ?3 AND subject = ?4",
        )
        .bind(host_id)
        .bind(user)
        .bind(kind)
        .bind(subject)
        .execute(&mut *tx)
        .await?;
    }
    // Человек посмотрел сверку: первый снимок перестаёт быть «не просмотренным».
    sqlx::query("UPDATE host_snapshots SET reviewed = 1 WHERE host_id = ?1 AND login_user = ?2")
        .bind(host_id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

// ───────────────────────────── известные входы ─────────────────────────────

/// Известные успешные входы сервера: (пользователь, адрес).
pub async fn known_logins(db: &SqlitePool, host_id: i64) -> Result<Vec<(String, String, bool)>> {
    let rows = sqlx::query("SELECT user, ip, confirmed FROM known_logins WHERE host_id = ?1")
        .bind(host_id)
        .fetch_all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.get("user"), r.get("ip"), r.get::<i64, _>("confirmed") != 0))
        .collect())
}

/// Человек подтвердил показанные ему входы: только эти пары (пользователь, адрес).
pub async fn confirm_logins(db: &SqlitePool, host_id: i64, pairs: &[(String, String)]) -> Result<()> {
    let mut tx = db.begin().await?;
    for (user, ip) in pairs {
        sqlx::query("UPDATE known_logins SET confirmed = 1 WHERE host_id = ?1 AND user = ?2 AND ip = ?3")
            .bind(host_id)
            .bind(user)
            .bind(ip)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// Пометить новые входы и запомнить все. Первый запуск (таблица пуста):
/// все входы «известны с первой проверки», новыми не считаются.
pub async fn mark_and_remember(
    db: &SqlitePool,
    host_id: i64,
    logins: &mut [AcceptedLogin],
) -> Result<bool> {
    let known = known_logins(db, host_id).await?;
    let first_run = known.is_empty();
    let mut tx = db.begin().await?;
    for login in logins.iter_mut() {
        // Новый адрес остаётся новым при каждой проверке, пока человек не подтвердит.
        let confirmed = known
            .iter()
            .any(|(u, ip, ok)| *u == login.user && *ip == login.ip && *ok);
        login.is_new = !first_run && !confirmed;
        sqlx::query(
            "INSERT INTO known_logins (host_id, user, ip, first_seen, last_seen, confirmed) \
             VALUES (?1, ?2, ?3, ?4, ?4, ?5) \
             ON CONFLICT(host_id, user, ip) DO UPDATE SET last_seen = MAX(last_seen, excluded.last_seen)",
        )
        .bind(host_id)
        .bind(&login.user)
        .bind(&login.ip)
        .bind(login.time)
        .bind(i64::from(first_run))
        .execute(&mut *tx)
        .await?;
    }
    // Не больше предела на сервер: самые давние уходят.
    sqlx::query(
        "DELETE FROM known_logins WHERE host_id = ?1 AND rowid NOT IN ( \
             SELECT rowid FROM known_logins WHERE host_id = ?1 \
             ORDER BY last_seen DESC LIMIT ?2)",
    )
    .bind(host_id)
    .bind(KNOWN_LOGINS_MAX)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(first_run)
}

/// Человек посмотрел первый снимок: отметка без чтения сервера.
pub async fn mark_reviewed(db: &SqlitePool, host_id: i64, user: &str) -> Result<()> {
    sqlx::query(
        "UPDATE host_snapshots SET reviewed = 1 WHERE host_id = ?1 AND login_user IN (?2, ?2 || '+sudo')",
    )
    .bind(host_id)
    .bind(user)
    .execute(db)
        .await?;
    Ok(())
}

/// Своя настройка сервера: `None` — «как общий».
pub async fn host_pref(db: &SqlitePool, host_id: i64) -> Result<Option<bool>> {
    let value: Option<i64> =
        sqlx::query_scalar("SELECT enabled FROM host_trace_prefs WHERE host_id = ?1")
            .bind(host_id)
            .fetch_optional(db)
            .await?;
    Ok(value.map(|v| v != 0))
}
