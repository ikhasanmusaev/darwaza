//! Единая точка доступа к секретам (#110).
//!
//! Куда именно ляжет пароль или passphrase, зависит от того, включён ли
//! мастер-пароль:
//!
//! - **выключен** — системный keyring, как и раньше;
//! - **включён** — зашифрованное хранилище в БД (`vault`), ключ от которого
//!   существует только в памяти после разблокировки.
//!
//! Смысл фасада в том, чтобы вызывающий код (identities, ssh) не знал об этом
//! выборе и не дублировал ветвление в пяти местах.

use crate::keyring_store;
use crate::master::MasterKeyring;
use sqlx::SqlitePool;

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("mod", e)
}

/// Сохранить секрет.
pub async fn set(
    db: &SqlitePool,
    master: &MasterKeyring,
    kind: &str,
    id: i64,
    value: &str,
) -> Result<(), String> {
    if MasterKeyring::is_enabled(db).await.map_err(map_err)? {
        master
            .store_secret(db, kind, id, value)
            .await
            .map_err(map_err)
    } else {
        keyring_store::set(kind, id, value)
    }
}

/// Достать секрет. `Ok(None)` — записи нет.
pub async fn get(
    db: &SqlitePool,
    master: &MasterKeyring,
    kind: &str,
    id: i64,
) -> Result<Option<String>, String> {
    if MasterKeyring::is_enabled(db).await.map_err(map_err)? {
        master.load_secret(db, kind, id).await.map_err(map_err)
    } else {
        keyring_store::get(kind, id)
    }
}

/// Удалить секрет из обоих хранилищ.
///
/// Чистим и keyring, и vault независимо от текущего режима: после
/// переключения режима в старом хранилище могли остаться записи, и
/// удаление identity не должно оставлять их висеть.
pub async fn delete(db: &SqlitePool, master: &MasterKeyring, kind: &str, id: i64) {
    let _ = keyring_store::delete(kind, id);
    let _ = master.delete_secret(db, kind, id).await;
}

/// Перенести секреты между хранилищами при включении/выключении мастер-пароля.
///
/// Вызывается **после** того, как режим уже переключён: направление переноса
/// определяется новым режимом.
///
/// Возвращает число перенесённых записей. Ошибки отдельных identity не
/// прерывают перенос: у одной может не быть пароля вовсе, и это норма.
///
/// Переносятся и данные входа в синхронизацию (ревью 2026-11-17, S1): иначе
/// ключ записей остался бы в keyring после включения мастер-пароля — ровно
/// там, откуда его и надо было убрать.
pub async fn migrate(
    db: &SqlitePool,
    master: &MasterKeyring,
    to_vault: bool,
) -> Result<usize, String> {
    let mut moved = 0usize;
    for (kind, id) in records(db).await? {
        if to_vault {
            // keyring → vault
            match keyring_store::get(kind, id) {
                Ok(Some(secret)) => {
                    master
                        .store_secret(db, kind, id, &secret)
                        .await
                        .map_err(map_err)?;
                    let _ = keyring_store::delete(kind, id);
                    moved += 1;
                }
                _ => continue,
            }
        } else {
            // vault → keyring
            match master.load_secret(db, kind, id).await {
                Ok(Some(secret)) => {
                    keyring_store::set(kind, id, &secret)?;
                    let _ = master.delete_secret(db, kind, id).await;
                    moved += 1;
                }
                _ => continue,
            }
        }
    }
    Ok(moved)
}

/// Все записи, которые живут то в keyring, то в `vault`: пароли и passphrase
/// учёток плюс данные входа в синхронизацию.
async fn records(db: &SqlitePool) -> Result<Vec<(&'static str, i64)>, String> {
    let ids: Vec<(i64,)> = sqlx::query_as("SELECT id FROM identities")
        .fetch_all(db)
        .await
        .map_err(map_err)?;
    let mut out = Vec::with_capacity(ids.len() * 2 + 3);
    for (id,) in ids {
        out.push((keyring_store::kinds::PASSWORD, id));
        out.push((keyring_store::kinds::PASSPHRASE, id));
    }
    for kind in crate::sync::session::KINDS {
        out.push((kind, crate::sync::session::ONLY));
    }
    // Токены CI: иначе при включении мастер-пароля токен остался бы в
    // системном хранилище (та же ошибка была у синхронизации, S1).
    let tokens: Vec<(i64,)> = sqlx::query_as("SELECT id FROM ci_tokens")
        .fetch_all(db)
        .await
        .map_err(map_err)?;
    for (id,) in tokens {
        out.push((keyring_store::kinds::CI_TOKEN, id));
    }
    Ok(out)
}

/// Настройка «перенос записей keyring со старого имени выполнен».
const SWEEP_FLAG: &str = "keyring.legacy_swept";

/// Однократный проход при запуске: перенести пароли и passphrase всех учёток
/// со старого имени службы в keyring (0.1.0 → 0.1.1).
///
/// Перенос при чтении не достаёт учётки без хостов. Флаг ставится только
/// после полного прохода без ошибок: если keyring недоступен, повторим при
/// следующем запуске. При включённом мастер-пароле keyring не используется,
/// проход пропускаем и флаг не ставим.
pub async fn sweep_legacy_keyring(db: &SqlitePool) {
    let done: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(SWEEP_FLAG)
        .fetch_optional(db)
        .await
        .unwrap_or(None);
    if done.is_some() {
        return;
    }
    if MasterKeyring::is_enabled(db).await.unwrap_or(true) {
        return;
    }
    let ids: Vec<i64> = match sqlx::query_scalar("SELECT id FROM identities").fetch_all(db).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(target: "keyring", "перенос записей: не прочитать учётки: {e}");
            return;
        }
    };
    // libsecret / Credential Manager блокирующие.
    let result = tokio::task::spawn_blocking(move || keyring_store::sweep_legacy(&ids)).await;
    match result {
        Ok(Ok(moved)) => {
            tracing::info!(target: "keyring", "перенос записей со старого имени: {moved}");
            if let Err(e) = sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, '1')")
                .bind(SWEEP_FLAG)
                .execute(db)
                .await
            {
                tracing::warn!(target: "keyring", "флаг переноса не записан: {e}");
            }
        }
        Ok(Err(e)) => tracing::warn!(target: "keyring", "перенос записей не завершён, повторим при запуске: {e}"),
        Err(e) => tracing::warn!(target: "keyring", "перенос записей: задача упала: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Токен CI переезжает вместе с остальными секретами при включении
    /// мастер-пароля: иначе он остался бы в системном хранилище.
    #[tokio::test]
    async fn ci_tokens_are_migrated_with_the_other_secrets() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::MIGRATOR.run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO ci_tokens (provider, label, host, created_at) \
             VALUES ('github', 't', 'api.github.com', 0)",
        )
        .execute(&db)
        .await
        .unwrap();
        let id: i64 = sqlx::query_scalar("SELECT id FROM ci_tokens")
            .fetch_one(&db)
            .await
            .unwrap();
        let list = records(&db).await.unwrap();
        assert!(list.contains(&(keyring_store::kinds::CI_TOKEN, id)));
    }
}
