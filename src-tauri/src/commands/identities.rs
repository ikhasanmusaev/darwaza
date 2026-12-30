use crate::db::models::{Identity, IdentityInput};
use crate::keyring_store::kinds;
use crate::AppState;
use tauri::State;

const SELECT_FIELDS: &str = "id, label, kind, key_path, keyring_ref, has_passphrase, \
    has_totp, public_key, created_at, updated_at";

/// Ошибка базы при чтении: занятая пара и мёртвая ссылка разбираются
/// отдельно, остальное — «не удалось прочитать» (#177).
fn load_err(e: sqlx::Error) -> String {
    crate::errors::db_load("identities", e)
}

/// То же при записи.
fn save_err(e: sqlx::Error) -> String {
    crate::errors::db_save("identities", e)
}

fn validate_kind(value: &str) -> Result<(), String> {
    match value {
        "password" | "private_key" | "agent" => Ok(()),
        other => Err(crate::errors::opaque(
            "validate_kind",
            format!("недопустимый kind: {other}"),
        )),
    }
}

/// Запись списка: ключ и сколько хостов им пользуется (#236).
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityListItem {
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub identity: Identity,
    /// Сколько хостов ссылаются на этот ключ. Удаление молча обнуляет у них
    /// `identity_id` (`ON DELETE SET NULL`), и без этого числа человек
    /// не узнал бы, скольких оно коснётся.
    pub used_by: i64,
    /// Создана полем «Пароль» в форме хоста, а не руками в «Ключах».
    pub made_by_host_form: bool,
    /// На запись ничего не ссылается: ни хост, ни ожидающая ссылка из
    /// синхронизации. Ключи и пароли, созданные руками, тоже бывают такими.
    pub unused: bool,
    /// «Не используется» и это пароль, заведённый формой хоста: такую запись
    /// предлагается удалить. Одно значение, которому окно может верить;
    /// ядро перепроверяет его при самом удалении.
    pub cleanable: bool,
}

/// Условие «ни на что не ссылается» для записи с псевдонимом `identities`.
const UNUSED_SQL: &str = "NOT EXISTS (SELECT 1 FROM hosts WHERE hosts.identity_id = identities.id) \
     AND NOT EXISTS (SELECT 1 FROM sync_deferred_refs d \
                     WHERE d.target_table = 'identities' AND d.target_sync_id = identities.sync_id)";

/// Заведена формой хоста — наверняка или, у старых записей, судя по метке. Второго
/// хватает, чтобы предложить удаление: его подтверждает человек. Перезаписывать по
/// догадке нельзя, там смотрят только на `made_by_host_form`.
const FROM_FORM_SQL: &str = "(made_by_host_form = 1 OR maybe_host_form = 1)";

pub async fn list_with_usage(db: &sqlx::SqlitePool) -> Result<Vec<IdentityListItem>, sqlx::Error> {
    let sql = format!(
        "SELECT {SELECT_FIELDS}, \
         (SELECT COUNT(*) FROM hosts WHERE hosts.identity_id = identities.id) AS used_by, \
         made_by_host_form, \
         ({UNUSED_SQL}) AS unused, \
         (kind = 'password' AND {FROM_FORM_SQL} AND {UNUSED_SQL}) AS cleanable \
         FROM identities ORDER BY label"
    );
    sqlx::query_as::<_, IdentityListItem>(&sql)
        .fetch_all(db)
        .await
}

/// Имена хостов, которые останутся без входа, если удалить ключ.
pub async fn host_names_using(db: &sqlx::SqlitePool, id: i64) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT name FROM hosts WHERE identity_id = ?1 ORDER BY name")
        .bind(id)
        .fetch_all(db)
        .await
}

#[tauri::command]
pub async fn identities_list(state: State<'_, AppState>) -> Result<Vec<IdentityListItem>, String> {
    list_with_usage(&state.db).await.map_err(load_err)
}

/// Какие хосты пользуются ключом — показать перед удалением.
#[tauri::command]
pub async fn identities_used_by(
    state: State<'_, AppState>,
    id: i64,
) -> Result<Vec<String>, String> {
    host_names_using(&state.db, id).await.map_err(load_err)
}

#[tauri::command]
pub async fn identities_get(state: State<'_, AppState>, id: i64) -> Result<Identity, String> {
    let sql = format!("SELECT {SELECT_FIELDS} FROM identities WHERE id = ?1");
    sqlx::query_as::<_, Identity>(&sql)
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(load_err)?
        .ok_or_else(|| crate::errors::not_found("identities", "идентификация", id))
}

#[tauri::command]
pub async fn identities_create(
    state: State<'_, AppState>,
    data: IdentityInput,
) -> Result<Identity, String> {
    validate_kind(&data.kind)?;
    let has_passphrase = data.has_passphrase.unwrap_or(false);

    let sql = format!(
        "INSERT INTO identities (label, kind, key_path, keyring_ref, has_passphrase, public_key, sync_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         RETURNING {SELECT_FIELDS}"
    );

    sqlx::query_as::<_, Identity>(&sql)
        .bind(&data.label)
        .bind(&data.kind)
        .bind(&data.key_path)
        .bind(&data.keyring_ref)
        .bind(has_passphrase)
        .bind(&data.public_key)
        .bind(crate::db::new_sync_id())
        .fetch_one(&state.db)
        .await
        .map_err(save_err)
}

#[tauri::command]
pub async fn identities_update(
    state: State<'_, AppState>,
    id: i64,
    data: IdentityInput,
) -> Result<Identity, String> {
    validate_kind(&data.kind)?;

    let sql = format!(
        "UPDATE identities SET \
            label = ?2, kind = ?3, key_path = ?4, keyring_ref = ?5, \
            has_passphrase = COALESCE(?6, has_passphrase), public_key = ?7, \
            updated_at = CURRENT_TIMESTAMP \
         WHERE id = ?1 \
         RETURNING {SELECT_FIELDS}"
    );

    sqlx::query_as::<_, Identity>(&sql)
        .bind(id)
        .bind(&data.label)
        .bind(&data.kind)
        .bind(&data.key_path)
        .bind(&data.keyring_ref)
        .bind(data.has_passphrase)
        .bind(&data.public_key)
        .fetch_optional(&state.db)
        .await
        .map_err(save_err)?
        .ok_or_else(|| crate::errors::not_found("identities", "идентификация", id))
}

#[tauri::command]
pub async fn identities_remove(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    // Удалить связанные секреты до удаления самой записи.
    // Чистим оба хранилища — см. `secrets::delete`.
    crate::secrets::delete(&state.db, &state.master, kinds::PASSWORD, id).await;
    crate::secrets::delete(&state.db, &state.master, kinds::PASSPHRASE, id).await;

    sqlx::query("DELETE FROM identities WHERE id = ?1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(save_err)?;
    Ok(())
}

/// Сколько записей можно удалять разом: окно показывает человеку весь список.
const REMOVE_UNUSED_MAX: usize = 500;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedIdentity {
    pub id: i64,
    /// `notFound` | `notPassword` | `notFromHostForm` | `inUse`.
    pub reason: &'static str,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveUnusedResult {
    pub removed: Vec<i64>,
    pub skipped: Vec<SkippedIdentity>,
    /// Запись удалена, а секрет в системной связке стереть не удалось.
    pub secrets_left: Vec<i64>,
    /// Сбой посреди списка: перечисленное выше уже сделано, остальное не тронуто.
    pub error: Option<String>,
}

/// Почему запись нельзя удалить как «неиспользуемый пароль формы»; `None` — можно.
async fn removal_blocker(
    conn: &mut sqlx::SqliteConnection,
    id: i64,
) -> Result<Option<&'static str>, sqlx::Error> {
    let row: Option<(String, i64)> =
        sqlx::query_as(&format!("SELECT kind, {FROM_FORM_SQL} FROM identities WHERE id = ?1"))
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((kind, from_form)) = row else {
        return Ok(Some("notFound"));
    };
    if kind != "password" {
        return Ok(Some("notPassword"));
    }
    if from_form != 1 {
        return Ok(Some("notFromHostForm"));
    }
    let sql = format!("SELECT {UNUSED_SQL} FROM identities WHERE id = ?1");
    let unused: bool = sqlx::query_scalar(&sql).bind(id).fetch_one(&mut *conn).await?;
    Ok((!unused).then_some("inUse"))
}

/// Одна запись: перепроверка и удаление в своей транзакции.
async fn remove_one_unused(
    db: &sqlx::SqlitePool,
    id: i64,
    out: &mut RemoveUnusedResult,
) -> Result<(), String> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(save_err)?;
    if let Some(reason) = removal_blocker(&mut tx, id).await.map_err(save_err)? {
        out.skipped.push(SkippedIdentity { id, reason });
        return Ok(());
    }
    // Строка хранилища под мастер-паролем уходит в той же транзакции.
    crate::master::MasterKeyring::delete_secret_in(&mut *tx, kinds::PASSWORD, id)
        .await
        .map_err(|e| crate::errors::opaque("identities", e))?;
    sqlx::query("DELETE FROM identities WHERE id = ?1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(save_err)?;
    tx.commit().await.map_err(save_err)?;
    // Системная связка внешняя: чистим после закрытия транзакции.
    if crate::keyring_store::delete(kinds::PASSWORD, id).is_err() {
        out.secrets_left.push(id);
    }
    out.removed.push(id);
    Ok(())
}

/// Удалить неиспользуемые пароли, заведённые формой хоста, — ровно те `ids`,
/// которые окно показало человеку. Удаление только по его нажатию; автоматически
/// никакие записи не удаляются. Каждая запись перепроверяется в своей
/// транзакции в момент удаления: чужое и вновь занятое не трогается.
///
/// Секрет стирается вместе с записью. Хранилище под мастер-паролем заперто —
/// отказ целиком. Удаление уезжает на другие устройства надгробием, и у них
/// запись тоже пропадёт, если она там не занята хостом.
#[tauri::command]
pub async fn identities_remove_unused_passwords(
    state: State<'_, AppState>,
    ids: Vec<i64>,
) -> Result<RemoveUnusedResult, String> {
    if ids.len() > REMOVE_UNUSED_MAX {
        return Err(crate::errors::invalid(
            "identities_remove_unused_passwords",
            format!("слишком много записей: {}", ids.len()),
            crate::errors::codes::UNEXPECTED,
        ));
    }
    let vault = crate::master::MasterKeyring::is_enabled(&state.db)
        .await
        .map_err(|e| crate::errors::opaque("identities", e))?;
    if vault && !state.master.is_unlocked().await {
        return Err(crate::errors::invalid(
            "identities_remove_unused_passwords",
            "хранилище заперто",
            crate::errors::codes::VAULT_LOCKED,
        ));
    }

    let mut out = RemoveUnusedResult::default();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        // Ошибка посреди списка не теряет сведений об уже удалённом.
        if let Err(e) = remove_one_unused(&state.db, id, &mut out).await {
            out.error = Some(e);
            break;
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn identity_set_password(
    state: State<'_, AppState>,
    id: i64,
    password: String,
) -> Result<(), String> {
    // Проверяем, что identity существует, чтобы не плодить orphan-записи в keyring.
    let exists = sqlx::query("SELECT 1 FROM identities WHERE id = ?1")
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(save_err)?
        .is_some();
    if !exists {
        return Err(crate::errors::not_found("identities", "идентификация", id));
    }

    crate::secrets::set(&state.db, &state.master, kinds::PASSWORD, id, &password).await
}

#[tauri::command]
pub async fn identity_set_passphrase(
    state: State<'_, AppState>,
    id: i64,
    passphrase: String,
) -> Result<(), String> {
    let exists = sqlx::query("SELECT 1 FROM identities WHERE id = ?1")
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(save_err)?
        .is_some();
    if !exists {
        return Err(crate::errors::not_found("identities", "идентификация", id));
    }
    crate::secrets::set(&state.db, &state.master, kinds::PASSPHRASE, id, &passphrase).await
}

// ВАЖНО: НЕТ команд `identity_get_password` / `identity_get_passphrase`.
// Чтение секретов выполняется ТОЛЬКО внутри Rust-backend (`ssh::resolve_auth`),
// чтобы не выставлять plaintext-доступ в WebView — это снижает attack surface
// на случай XSS / уязвимости в зависимости. См. code-review f7ea788..caee272.

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> sqlx::SqlitePool {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&db).await.expect("миграции");
        db
    }

    async fn host(db: &sqlx::SqlitePool, n: i64, name: &str, identity: Option<i64>) {
        sqlx::query(
            "INSERT INTO hosts (id, name, hostname, username, auth_method, identity_id, sync_id) \
             VALUES (?1, ?2, 'h', 'u', 'password', ?3, ?4)",
        )
        .bind(n)
        .bind(name)
        .bind(identity)
        .bind(format!("00000000-0000-4000-8000-00000000000{n}"))
        .execute(db)
        .await
        .expect("хост");
    }

    #[tokio::test]
    async fn the_list_counts_hosts_using_each_key_and_removal_would_detach_them() {
        let db = db().await;
        for (id, label) in [(1, "a"), (2, "b")] {
            sqlx::query(
                "INSERT INTO identities (id, label, kind, sync_id) VALUES (?1, ?2, 'password', ?3)",
            )
            .bind(id)
            .bind(label)
            .bind(format!("10000000-0000-4000-8000-00000000000{id}"))
            .execute(&db)
            .await
            .expect("ключ");
        }
        host(&db, 1, "web", Some(1)).await;
        host(&db, 2, "db", Some(1)).await;
        host(&db, 3, "nas", None).await;

        let list = list_with_usage(&db).await.expect("список");
        assert_eq!(list[0].identity.label, "a");
        assert_eq!(list[0].used_by, 2);
        assert_eq!(list[1].used_by, 0);

        assert_eq!(
            host_names_using(&db, 1).await.expect("имена"),
            ["db", "web"]
        );

        // То, о чём предупреждает число: удаление отвязывает хосты молча.
        sqlx::query("DELETE FROM identities WHERE id = 1")
            .execute(&db)
            .await
            .expect("удалён");
        let left: Option<i64> = sqlx::query_scalar("SELECT identity_id FROM hosts WHERE id = 1")
            .fetch_one(&db)
            .await
            .expect("хост");
        assert!(left.is_none());
    }
}
