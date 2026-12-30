//! К какому аккаунту относится журнал синхронизации.
//!
//! Версии в `sync_journal` и курсор — счёт **одного** сервера и аккаунта. Вошли
//! в другой с той же базой — и прежний счёт врёт: новый сервер начинает с
//! единицы, и честная запись выглядела откатом.
//!
//! Просто забыть версии нельзя: вернувшись в прежний аккаунт, приложение
//! приняло бы от него любую старую запись. Поэтому версии прежнего аккаунта
//! откладываются и при возвращении восстанавливаются.
//!
//! Аккаунт узнаём по ключу записей, а не по словам сервера: тот же ключ — тот
//! же аккаунт, даже если сменились почта, пароль или адрес сервера.

use super::engine;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::collections::HashMap;

const ACCOUNT: &str = "sync.account";

/// Что было известно о записи, когда из аккаунта ушли.
#[derive(Serialize, Deserialize)]
struct Known {
    revision: i64,
    dirty: i64,
    /// Время последней правки. Другое при возвращении — запись меняли.
    updated_at: String,
    /// Запись видели в формате v2 (у отложенных до этого поля — нет).
    #[serde(default)]
    v2: i64,
}

fn fingerprint(key: &[u8; 32]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"darwaza:sync-account:v1\0");
    hash.update(key);
    hash.finalize()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn known_key(account: &str) -> String {
    format!("sync.known.{account}")
}

/// Начать проход от имени этого аккаунта: если он другой — сменить счёт.
pub async fn enter(db: &SqlitePool, key: &[u8; 32]) -> Result<()> {
    let account = fingerprint(key);
    let Some(previous) = engine::get_setting(db, ACCOUNT).await? else {
        return engine::put_setting(db, ACCOUNT, &account).await;
    };
    if previous == account {
        return Ok(());
    }

    let rows: Vec<(String, String, i64, i64, String, i64)> = sqlx::query_as(
        "SELECT kind, sync_id, revision, dirty, CAST(updated_at AS TEXT), v2 FROM sync_journal \
         WHERE deleted = 0 AND revision > 0",
    )
    .fetch_all(db)
    .await?;
    let leaving: HashMap<String, Known> = rows
        .into_iter()
        .map(|(kind, sync_id, revision, dirty, updated_at, v2)| {
            let known = Known {
                revision,
                dirty,
                updated_at,
                v2,
            };
            (format!("{kind}/{sync_id}"), known)
        })
        .collect();
    let returning: HashMap<String, Known> =
        match engine::get_setting(db, &known_key(&account)).await? {
            Some(text) => serde_json::from_str(&text).context("отложенные версии аккаунта")?,
            None => HashMap::new(),
        };

    let mut tx = db.begin().await?;
    for (key, value) in [
        (known_key(&previous), serde_json::to_string(&leaving)?),
        (ACCOUNT.to_string(), account),
    ] {
        sqlx::query(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }
    // Удаления относились к прежнему аккаунту — в новом их не повторяем.
    sqlx::query("DELETE FROM sync_journal WHERE deleted = 1")
        .execute(&mut *tx)
        .await?;
    // Ноль — «этот сервер о записи ещё не говорил». Отложенное и
    // «неизвестное серверу» относились к прежнему аккаунту.
    sqlx::query("UPDATE sync_journal SET revision = 0, v2 = 0, parked = 0")
        .execute(&mut *tx)
        .await?;
    for table in ["sync_deferred_refs", "sync_deferred_records"] {
        sqlx::query(&format!("DELETE FROM {table}"))
            .execute(&mut *tx)
            .await?;
    }
    for (name, known) in &returning {
        let Some((kind, sync_id)) = name.split_once('/') else {
            continue;
        };
        sqlx::query(
            "UPDATE sync_journal SET revision = ?3, v2 = ?6, \
                dirty = CASE WHEN CAST(updated_at AS TEXT) = ?4 THEN ?5 ELSE 1 END \
             WHERE kind = ?1 AND sync_id = ?2",
        )
        .bind(kind)
        .bind(sync_id)
        .bind(known.revision)
        .bind(&known.updated_at)
        .bind(known.dirty)
        .bind(known.v2)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("DELETE FROM sync_state WHERE key = 'cursor'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM settings WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")
        .bind(engine::SEEN_CURSOR)
        .bind(engine::HELD_DELETES)
        .bind(engine::ALLOW_MASS_DELETE)
        .bind(engine::RECENT_DELETES)
        .bind(engine::OLD_VERSION_EDITS)
        .bind(super::refused::REFUSED_RECORDS)
        .bind(super::refused::REFUSED_TRUNCATED)
        .bind(super::refused::UNKNOWN_KIND)
        .bind(engine::HELD_LIST)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    tracing::info!(target: "sync", "другой аккаунт: версии записей отсчитываются заново");
    Ok(())
}
