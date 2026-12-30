use crate::db::models::{Host, HostInput};
use crate::keyring_store::kinds;
use crate::master::MasterKeyring;
use crate::AppState;
use tauri::State;

const SELECT_FIELDS: &str = "id, group_id, name, hostname, port, username, identity_id, \
    auth_method, color, icon, jump_host_id, forward_agent, agent_access, agent_sudo_read, \
    agent_notes, keep_alive_interval, description, record_mode, last_connected_at, os_id, avatar, created_at, updated_at";

/// SQL вставки хоста.
///
/// Вынесен из `hosts_create`, чтобы его мог выполнить тест: список колонок,
/// число плейсхолдеров и число `.bind()` обязаны совпадать, а компилятор за
/// этим не следит. Разъезд стоил сломанного добавления хоста — колонка
/// `agent_access` попала в список, а `?15` дописать забыли, и человек видел
/// «14 values for 15 columns».
fn insert_sql() -> String {
    format!(
        "INSERT INTO hosts (group_id, name, hostname, port, username, identity_id, \
            auth_method, color, icon, jump_host_id, forward_agent, agent_access, agent_sudo_read, \
            agent_notes, keep_alive_interval, description, sync_id, record_mode, avatar) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19) \
         RETURNING {SELECT_FIELDS}"
    )
}

/// Список команд с `sudo` в том виде, в каком он ложится в базу (#214).
///
/// Пустой список и «не задано» — одно и то же: строка из пробелов и переводов
/// строки не должна выглядеть как разрешение.
fn sudo_list(raw: Option<&str>) -> Option<String> {
    let cleaned: Vec<&str> = raw?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.join("\n"))
    }
}

/// Ошибка базы при чтении: занятая пара и мёртвая ссылка разбираются
/// отдельно, остальное — «не удалось прочитать» (#177).
fn load_err(e: sqlx::Error) -> String {
    crate::errors::db_load("hosts", e)
}

/// То же при записи.
fn save_err(e: sqlx::Error) -> String {
    crate::errors::db_save("hosts", e)
}

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("hosts", e)
}

fn validate_auth_method(value: &str) -> Result<(), String> {
    match value {
        "password" | "publickey" | "agent" => Ok(()),
        other => Err(crate::errors::opaque(
            "validate_auth_method",
            format!("недопустимый auth_method: {other}"),
        )),
    }
}

fn validate_port(port: i64) -> Result<(), String> {
    if !(1..=65535).contains(&port) {
        return Err(crate::errors::invalid(
            "validate_port",
            format!("порт {port} вне 1-65535"),
            crate::errors::codes::INVALID_PORT,
        ));
    }
    Ok(())
}

fn validate_keep_alive(value: i64) -> Result<(), String> {
    // 0 = disabled, верхняя граница 3600 (1 час) — за пределами теряет смысл
    if !(0..=3600).contains(&value) {
        return Err(crate::errors::invalid(
            "validate_keep_alive",
            format!("keep_alive {value} вне 0-3600"),
            crate::errors::codes::INVALID_KEEP_ALIVE,
        ));
    }
    Ok(())
}

/// Обрезать пробелы по краям у адреса, имени пользователя и названия.
///
/// Хост, сохранённый как « 1.1.1.1», превращал соединение в `root@ 1.1.1.1`,
/// и оно не работало, а причину в форме было не увидеть. Пустое после обрезки
/// и пробел внутри адреса или имени пользователя — ошибка проверки, а не
/// молчаливое «как есть».
fn normalize_host_input(data: &mut HostInput) -> Result<(), String> {
    use crate::errors::{codes, invalid};

    data.name = data.name.trim().to_string();
    data.hostname = data.hostname.trim().to_string();
    data.username = data.username.trim().to_string();

    if data.name.is_empty() {
        return Err(invalid(
            "normalize_host_input",
            "название пусто",
            codes::NAME_REQUIRED,
        ));
    }
    if data.hostname.is_empty() || data.hostname.chars().any(char::is_whitespace) {
        return Err(invalid(
            "normalize_host_input",
            "адрес пуст или содержит пробел",
            codes::INVALID_HOSTNAME,
        ));
    }
    if data.username.is_empty() || data.username.chars().any(char::is_whitespace) {
        return Err(invalid(
            "normalize_host_input",
            "имя пользователя пусто или содержит пробел",
            codes::INVALID_USERNAME,
        ));
    }
    Ok(())
}

fn validate_host_input(data: &HostInput) -> Result<(), String> {
    validate_auth_method(&data.auth_method)?;
    validate_port(data.port)?;
    if let Some(ka) = data.keep_alive_interval {
        validate_keep_alive(ka)?;
    }
    if let Some(avatar) = data.avatar.as_deref() {
        // Пусто — «Авто»; иначе только `gen:<seed>` нужного вида.
        if !avatar.is_empty() && !crate::host_meta::valid_avatar(avatar) {
            return Err(crate::errors::invalid(
                "validate_host_input",
                "неверный вид аватарки",
                crate::errors::codes::UNEXPECTED,
            ));
        }
    }
    if let Some(mode) = data.record_mode.as_deref() {
        if !matches!(mode, "inherit" | "always" | "never") {
            return Err(crate::errors::invalid(
                "validate_host_input",
                format!("неизвестный режим записи: {mode}"),
                crate::errors::codes::UNEXPECTED,
            ));
        }
    }
    Ok(())
}

/// Пароль из формы, уже поставленный в транзакцию, но ещё не записанный в хранилище.
struct StagedPassword {
    identity_id: i64,
    /// Запись создана сейчас (а не взята прежняя).
    created: bool,
    password: zeroize::Zeroizing<String>,
}

/// Имя записи «пользователь@адрес».
fn form_label(data: &HostInput) -> String {
    format!("{}@{}", data.username, data.hostname)
}

/// Пришёл пароль из формы и записи не выбрано: подготовить запись «ключа»
/// внутри транзакции.
///
/// Прежняя запись переиспользуется, только если её создала форма хоста
/// (`made_by_host_form`), это пароль и ею пользуется один этот хост; иначе
/// заводится новая. Общую запись, которой пользуются другие хосты, правка
/// одного хоста не затронет.
async fn stage_inline_password(
    conn: &mut sqlx::SqliteConnection,
    host_id: Option<i64>,
    data: &mut HostInput,
) -> Result<Option<StagedPassword>, String> {
    let password = match data.password.take() {
        Some(p) if !p.is_empty() && data.identity_id.is_none() => zeroize::Zeroizing::new(p),
        _ => return Ok(None),
    };
    let label = form_label(data);

    let reusable: Option<i64> = match host_id {
        Some(hid) => sqlx::query_scalar(
            "SELECT i.id FROM hosts h JOIN identities i ON i.id = h.identity_id \
             WHERE h.id = ?1 AND i.made_by_host_form = 1 AND i.kind = 'password' \
               AND (SELECT COUNT(*) FROM hosts o WHERE o.identity_id = i.id) = 1 \
               AND NOT EXISTS (SELECT 1 FROM sync_deferred_refs d \
                               WHERE d.target_table = 'identities' AND d.target_sync_id = i.sync_id)",
        )
        .bind(hid)
        .fetch_optional(&mut *conn)
        .await
        .map_err(save_err)?,
        None => None,
    };

    let (identity_id, created) = match reusable {
        Some(id) => {
            // Имя хоста или пользователя могло смениться: метка идёт следом.
            sqlx::query(
                "UPDATE identities SET label = ?2, updated_at = CURRENT_TIMESTAMP \
                 WHERE id = ?1 AND label <> ?2",
            )
            .bind(id)
            .bind(&label)
            .execute(&mut *conn)
            .await
            .map_err(save_err)?;
            (id, false)
        }
        None => {
            let (id,): (i64,) = sqlx::query_as(
                "INSERT INTO identities (label, kind, has_passphrase, sync_id, made_by_host_form) \
                 VALUES (?1, 'password', false, ?2, 1) RETURNING id",
            )
            .bind(&label)
            .bind(crate::db::new_sync_id())
            .fetch_one(&mut *conn)
            .await
            .map_err(save_err)?;
            (id, true)
        }
    };

    data.identity_id = Some(identity_id);
    Ok(Some(StagedPassword {
        identity_id,
        created,
        password,
    }))
}

/// Записать секрет и закрыть транзакцию. Хранилище под мастер-паролем —
/// строкой в той же транзакции; системная связка внешняя, её запись идёт
/// прямо перед `COMMIT`, а при сбое закрытия созданная запись убирается.
/// Заперто хранилище или связка отказала — транзакция откатывается целиком,
/// записи без секрета не остаётся.
async fn commit_with_secret(
    mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
    master: &MasterKeyring,
    vault: bool,
    staged: Option<StagedPassword>,
) -> Result<(), String> {
    // Системная связка при переиспользовании: прежний пароль читается до записи
    // нового, чтобы вернуть его, если закрыть транзакцию не удастся.
    let previous: Option<zeroize::Zeroizing<String>> = match &staged {
        Some(st) if !vault && !st.created => {
            crate::keyring_store::get(kinds::PASSWORD, st.identity_id)?.map(zeroize::Zeroizing::new)
        }
        _ => None,
    };
    if let Some(st) = &staged {
        if vault {
            master
                .store_secret_in(&mut *tx, kinds::PASSWORD, st.identity_id, &st.password)
                .await
                .map_err(map_err)?;
        } else {
            crate::keyring_store::set(kinds::PASSWORD, st.identity_id, &st.password)?;
        }
    }
    if let Err(e) = tx.commit().await {
        if let Some(st) = &staged {
            if !vault {
                // Созданную запись убираем, переиспользованной возвращаем прежний пароль.
                let _ = match (&previous, st.created) {
                    (Some(old), false) => {
                        crate::keyring_store::set(kinds::PASSWORD, st.identity_id, old)
                    }
                    _ => crate::keyring_store::delete(kinds::PASSWORD, st.identity_id),
                };
            }
        }
        return Err(save_err(e));
    }
    Ok(())
}

/// Хост из строки базы — с проверкой того, что пришло не от человека.
fn sanitized(mut host: Host) -> Host {
    host.os_id = host
        .os_id
        .as_deref()
        .and_then(crate::host_meta::clean_os)
        .map(str::to_string);
    if host
        .avatar
        .as_deref()
        .is_some_and(|a| !crate::host_meta::valid_avatar(a))
    {
        host.avatar = None;
    }
    host
}

#[tauri::command]
pub async fn hosts_list(state: State<'_, AppState>) -> Result<Vec<Host>, String> {
    let sql = format!("SELECT {SELECT_FIELDS} FROM hosts ORDER BY name");
    sqlx::query_as::<_, Host>(&sql)
        .fetch_all(&state.db)
        .await
        .map(|hosts| hosts.into_iter().map(sanitized).collect())
        .map_err(load_err)
}

#[tauri::command]
pub async fn hosts_get(state: State<'_, AppState>, id: i64) -> Result<Host, String> {
    let sql = format!("SELECT {SELECT_FIELDS} FROM hosts WHERE id = ?1");
    sqlx::query_as::<_, Host>(&sql)
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(load_err)?
        .map(sanitized)
        .ok_or_else(|| crate::errors::not_found("hosts", "хост", id))
}

#[tauri::command]
pub async fn hosts_create(state: State<'_, AppState>, mut data: HostInput) -> Result<Host, String> {
    normalize_host_input(&mut data)?;
    validate_host_input(&data)?;
    let vault = MasterKeyring::is_enabled(&state.db).await.map_err(map_err)?;
    // Запись «ключа», секрет и хост — одной транзакцией.
    let mut tx = state.db.begin().await.map_err(save_err)?;
    let staged = stage_inline_password(&mut tx, None, &mut data).await?;
    let keep_alive = data.keep_alive_interval.unwrap_or(30);

    let sql = insert_sql();

    let host = sqlx::query_as::<_, Host>(&sql)
        .bind(data.group_id)
        .bind(&data.name)
        .bind(&data.hostname)
        .bind(data.port)
        .bind(&data.username)
        .bind(data.identity_id)
        .bind(&data.auth_method)
        .bind(&data.color)
        .bind(&data.icon)
        .bind(data.jump_host_id)
        .bind(data.forward_agent.unwrap_or(false))
        // Доступ агента не включается «по умолчанию из формы»: даже если поле
        // забудут прислать, хост останется закрытым.
        .bind(data.agent_access.unwrap_or(false))
        // Пустая строка — то же, что «не задано»: иначе список из одних
        // переводов строки выглядел бы как разрешение.
        .bind(sudo_list(data.agent_sudo_read.as_deref()))
        .bind(&data.agent_notes)
        .bind(keep_alive)
        .bind(&data.description)
        .bind(crate::db::new_sync_id())
        .bind(data.record_mode.as_deref().unwrap_or("inherit"))
        .bind(data.avatar.as_deref().filter(|a| !a.is_empty()))
        .fetch_one(&mut *tx)
        .await
        .map_err(save_err)?;
    commit_with_secret(tx, &state.master, vault, staged).await?;
    Ok(sanitized(host))
}

/// SQL обновления хоста. Отдельной функцией, чтобы тест гонял тот же текст.
///
/// `icon`: не пришёл (`NULL`) — прежний остаётся, иначе клиент, не знающий о
/// поле, стёр бы его при каждом сохранении; пустая строка — убрать значок.
fn update_sql() -> String {
    format!(
        "UPDATE hosts SET \
            group_id = ?2, name = ?3, hostname = ?4, port = ?5, username = ?6, \
            identity_id = ?7, auth_method = ?8, color = ?9, \
            icon = CASE WHEN ?10 IS NULL THEN icon ELSE NULLIF(?10, '') END, \
            jump_host_id = ?11, forward_agent = COALESCE(?12, forward_agent), \
            agent_access = COALESCE(?15, agent_access), \
            agent_sudo_read = ?16, \
            agent_notes = COALESCE(?17, agent_notes), \
            record_mode = COALESCE(?18, record_mode), \
            avatar = CASE WHEN ?19 IS NULL THEN avatar ELSE NULLIF(?19, '') END, \
            keep_alive_interval = COALESCE(?13, keep_alive_interval), \
            description = ?14, updated_at = CURRENT_TIMESTAMP \
         WHERE id = ?1 \
         RETURNING {SELECT_FIELDS}"
    )
}

#[tauri::command]
pub async fn hosts_update(
    state: State<'_, AppState>,
    id: i64,
    data: HostInput,
) -> Result<Host, String> {
    update_host(&state.db, &state.master, id, data).await
}

async fn update_host(
    db: &sqlx::SqlitePool,
    master: &MasterKeyring,
    id: i64,
    mut data: HostInput,
) -> Result<Host, String> {
    normalize_host_input(&mut data)?;
    validate_host_input(&data)?;
    let vault = MasterKeyring::is_enabled(db).await.map_err(map_err)?;
    // Замок сразу: пароль из формы сначала читает прежнюю запись, потом пишет — у
    // ленивой транзакции такая запись при занятой базе падает без ожидания.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(save_err)?;
    let staged = stage_inline_password(&mut tx, Some(id), &mut data).await?;

    let sql = update_sql();

    let host = sqlx::query_as::<_, Host>(&sql)
        .bind(id)
        .bind(data.group_id)
        .bind(&data.name)
        .bind(&data.hostname)
        .bind(data.port)
        .bind(&data.username)
        .bind(data.identity_id)
        .bind(&data.auth_method)
        .bind(&data.color)
        .bind(&data.icon)
        .bind(data.jump_host_id)
        .bind(data.forward_agent)
        .bind(data.keep_alive_interval)
        .bind(&data.description)
        .bind(data.agent_access)
        .bind(sudo_list(data.agent_sudo_read.as_deref()))
        .bind(&data.agent_notes)
        .bind(data.record_mode.as_deref())
        .bind(data.avatar.as_deref())
        .fetch_optional(&mut *tx)
        .await
        .map_err(save_err)?
        .ok_or_else(|| crate::errors::not_found("hosts", "хост", id))?;
    commit_with_secret(tx, master, vault, staged).await?;
    Ok(sanitized(host))
}

#[tauri::command]
pub async fn hosts_remove(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    super::traces::forget_host(id);
    super::feed::forget_host(id);
    sqlx::query("DELETE FROM hosts WHERE id = ?1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(save_err)?;
    // Итог аудита этого хоста без хоста не нужен.
    sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(format!("audit.last.{id}"))
        .execute(&state.db)
        .await
        .map_err(save_err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;
    use sqlx::SqlitePool;

    async fn fresh_db() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("подключение к памяти");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");
        pool
    }

    /// Вставка хоста обязана выполняться на настоящей базе.
    ///
    /// Проверка нужна потому, что SQL здесь — строка: ни список колонок, ни
    /// число `?N`, ни число `.bind()` компилятор не сверяет. Расхождение
    /// собирается зелёным и падает только у человека, нажавшего «Сохранить»:
    /// «14 values for 15 columns». Тест повторяет ровно ту же
    /// последовательность привязок, что и `hosts_create`.
    #[tokio::test]
    async fn insert_binds_every_column() {
        let pool = fresh_db().await;

        let host: Host = sqlx::query_as(&insert_sql())
            .bind(None::<i64>) // group_id
            .bind("тестовый")
            .bind("example.org")
            .bind(22)
            .bind("root")
            .bind(None::<i64>) // identity_id
            .bind("password")
            .bind(None::<String>) // color
            .bind(None::<String>) // icon
            .bind(None::<i64>) // jump_host_id
            .bind(false) // forward_agent
            .bind(false) // agent_access
            .bind(None::<String>) // agent_sudo_read
            .bind(None::<String>) // agent_notes
            .bind(30) // keep_alive_interval
            .bind(None::<String>) // description
            .bind(crate::db::new_sync_id())
            .bind("inherit") // record_mode
            .bind(None::<String>) // avatar
            .fetch_one(&pool)
            .await
            .expect("вставка хоста тем же SQL, каким её делает hosts_create");

        assert_eq!(host.name, "тестовый");
        // Хост, созданный из формы, закрыт для агента, пока его не откроют.
        assert!(!host.agent_access);
    }

    async fn update_icon(pool: &SqlitePool, id: i64, icon: Option<&str>) -> Host {
        sqlx::query_as::<_, Host>(&update_sql())
            .bind(id)
            .bind(None::<i64>)
            .bind("тестовый")
            .bind("example.org")
            .bind(22)
            .bind("root")
            .bind(None::<i64>)
            .bind("password")
            .bind(None::<String>) // color
            .bind(icon)
            .bind(None::<i64>) // jump_host_id
            .bind(None::<bool>) // forward_agent
            .bind(None::<i64>) // keep_alive_interval
            .bind(None::<String>) // description
            .bind(None::<bool>) // agent_access
            .bind(None::<String>) // agent_sudo_read
            .bind(None::<String>) // agent_notes
            .bind(None::<String>) // record_mode
            .bind(None::<String>) // avatar
            .fetch_one(pool)
            .await
            .expect("обновление")
    }

    fn input(name: &str, hostname: &str, username: &str) -> HostInput {
        serde_json::from_value(serde_json::json!({
            "name": name, "hostname": hostname, "port": 22,
            "username": username, "authMethod": "password",
        }))
        .expect("HostInput")
    }

    /// Пробелы по краям адреса, имени пользователя и названия убираются;
    /// пустое и пробел внутри — ошибка с кодом, а не «как есть».
    #[test]
    fn spaces_around_the_address_are_trimmed_and_bad_values_refused() {
        let mut ok = input("  prod  ", " 1.1.1.1 ", " root\t");
        normalize_host_input(&mut ok).expect("обрезка");
        assert_eq!(
            (ok.name.as_str(), ok.hostname.as_str(), ok.username.as_str()),
            ("prod", "1.1.1.1", "root")
        );

        use crate::errors::codes;
        let mut a = input("n", "   ", "root");
        assert_eq!(
            normalize_host_input(&mut a).unwrap_err(),
            codes::INVALID_HOSTNAME
        );
        let mut b = input("n", "1.1. 1.1", "root");
        assert_eq!(
            normalize_host_input(&mut b).unwrap_err(),
            codes::INVALID_HOSTNAME
        );
        let mut c = input("n", "1.1.1.1", " ");
        assert_eq!(
            normalize_host_input(&mut c).unwrap_err(),
            codes::INVALID_USERNAME
        );
        let mut d = input("n", "1.1.1.1", "ro ot");
        assert_eq!(
            normalize_host_input(&mut d).unwrap_err(),
            codes::INVALID_USERNAME
        );
        let mut e = input("  ", "1.1.1.1", "root");
        assert_eq!(
            normalize_host_input(&mut e).unwrap_err(),
            codes::NAME_REQUIRED
        );
    }

    /// Уже сохранённая запись с пробелами чистится миграцией.
    #[tokio::test]
    async fn the_trim_migration_cleans_existing_rows() {
        let pool = fresh_db().await;
        sqlx::query(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES (' old ', ' 1.1.1.1', 22, 'root ', 'password', 'sync-trim')",
        )
        .execute(&pool)
        .await
        .expect("вставка");
        sqlx::query(include_str!(
            "../../migrations/20261104000001_trim_host_fields.sql"
        ))
        .execute(&pool)
        .await
        .expect("миграция");
        let (n, h, u): (String, String, String) =
            sqlx::query_as("SELECT name, hostname, username FROM hosts")
                .fetch_one(&pool)
                .await
                .expect("чтение");
        assert_eq!(
            (n.as_str(), h.as_str(), u.as_str()),
            ("old", "1.1.1.1", "root")
        );
    }

    /// Клиент, не передавший `icon`, не стирает значок; пустая строка стирает.
    #[tokio::test]
    async fn update_without_icon_keeps_it_and_empty_string_clears_it() {
        let pool = fresh_db().await;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, icon, sync_id) \
             VALUES ('h', 'example.org', 22, 'root', 'password', 'server', ?1) RETURNING id",
        )
        .bind(crate::db::new_sync_id())
        .fetch_one(&pool)
        .await
        .expect("хост");

        assert_eq!(
            update_icon(&pool, id, None).await.icon.as_deref(),
            Some("server")
        );
        assert_eq!(
            update_icon(&pool, id, Some("db")).await.icon.as_deref(),
            Some("db")
        );
        assert_eq!(update_icon(&pool, id, Some("")).await.icon, None);
    }

    async fn host_with_identity(pool: &SqlitePool, name: &str, identity: Option<i64>) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, identity_id, sync_id) \
             VALUES (?1, 'example.org', 22, 'root', 'password', ?2, ?3) RETURNING id",
        )
        .bind(name)
        .bind(identity)
        .bind(crate::db::new_sync_id())
        .fetch_one(pool)
        .await
        .expect("хост")
    }

    fn with_password(hostname: &str) -> HostInput {
        let mut data = input("h", hostname, "root");
        data.password = Some("секрет".into());
        data
    }

    /// Первое сохранение заводит запись, помеченную как созданную формой.
    #[tokio::test]
    async fn the_form_creates_a_marked_identity() {
        let pool = fresh_db().await;
        let mut tx = pool.begin().await.unwrap();
        let mut data = with_password("a.example");
        let staged = stage_inline_password(&mut tx, None, &mut data)
            .await
            .unwrap()
            .expect("пароль есть");
        tx.commit().await.unwrap();
        assert!(staged.created);
        assert_eq!(data.identity_id, Some(staged.identity_id));
        assert!(data.password.is_none(), "пароль не остаётся во входных данных");
        let (label, marked): (String, i64) =
            sqlx::query_as("SELECT label, made_by_host_form FROM identities WHERE id = ?1")
                .bind(staged.identity_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((label.as_str(), marked), ("root@a.example", 1));
    }

    /// Правка хоста меняет пароль в той же записи, а метка идёт за адресом.
    #[tokio::test]
    async fn editing_a_host_reuses_its_own_form_identity() {
        let pool = fresh_db().await;
        let mut tx = pool.begin().await.unwrap();
        let mut first = with_password("a.example");
        let first = stage_inline_password(&mut tx, None, &mut first).await.unwrap().unwrap();
        tx.commit().await.unwrap();
        let host = host_with_identity(&pool, "h", Some(first.identity_id)).await;

        let mut tx = pool.begin().await.unwrap();
        let mut again = with_password("b.example");
        let second = stage_inline_password(&mut tx, Some(host), &mut again)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        assert!(!second.created);
        assert_eq!(second.identity_id, first.identity_id);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM identities")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
        let label: String = sqlx::query_scalar("SELECT label FROM identities")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(label, "root@b.example");
    }

    /// Идёт синхронизация, базу держит другая запись: сохранение хоста с новым
    /// паролем ждёт своей очереди, а не падает.
    #[tokio::test]
    async fn saving_a_password_waits_for_another_writer() {
        let (pool, dir) = crate::db::busy_tests::file_db().await;
        let master = MasterKeyring::new();
        master.enable(&pool, "пароль-мастер-12").await.expect("хранилище");
        let host = host_with_identity(&pool, "h", None).await;
        let data = with_password("a.example");
        let saved =
            crate::db::busy_tests::while_locked(&pool, update_host(&pool, &master, host, data))
                .await
                .expect("сохранено");
        let identity = saved.identity_id.expect("запись заведена");
        assert_eq!(
            master.load_secret(&pool, kinds::PASSWORD, identity).await.unwrap().as_deref(),
            Some("секрет")
        );
        pool.close().await;
        std::fs::remove_dir_all(dir).ok();
    }

    /// Общую запись и запись, созданную руками, правка хоста не трогает.
    #[tokio::test]
    async fn shared_or_hand_made_identities_are_never_overwritten() {
        let pool = fresh_db().await;
        // Создана формой, но ею пользуются два хоста.
        let shared: i64 = sqlx::query_scalar(
            "INSERT INTO identities (label, kind, sync_id, made_by_host_form) \
             VALUES ('root@x', 'password', ?1, 1) RETURNING id",
        )
        .bind(crate::db::new_sync_id())
        .fetch_one(&pool)
        .await
        .unwrap();
        let a = host_with_identity(&pool, "a", Some(shared)).await;
        host_with_identity(&pool, "b", Some(shared)).await;
        // Создана руками в «Ключах».
        let manual: i64 = sqlx::query_scalar(
            "INSERT INTO identities (label, kind, sync_id) VALUES ('мой', 'password', ?1) RETURNING id",
        )
        .bind(crate::db::new_sync_id())
        .fetch_one(&pool)
        .await
        .unwrap();
        let c = host_with_identity(&pool, "c", Some(manual)).await;
        // Старая запись с меткой «пользователь@адрес»: чья она, известно лишь по виду.
        let guessed: i64 = sqlx::query_scalar(
            "INSERT INTO identities (label, kind, sync_id, maybe_host_form) \
             VALUES ('deploy@prod', 'password', ?1, 1) RETURNING id",
        )
        .bind(crate::db::new_sync_id())
        .fetch_one(&pool)
        .await
        .unwrap();
        let d = host_with_identity(&pool, "d", Some(guessed)).await;

        for host in [a, c, d] {
            let mut tx = pool.begin().await.unwrap();
            let mut data = with_password("z.example");
            let staged = stage_inline_password(&mut tx, Some(host), &mut data)
                .await
                .unwrap()
                .unwrap();
            tx.commit().await.unwrap();
            assert!(staged.created, "для хоста {host} нужна новая запись");
            assert_ne!(staged.identity_id, shared);
            assert_ne!(staged.identity_id, manual);
            assert_ne!(staged.identity_id, guessed);
        }
        let label: String = sqlx::query_scalar("SELECT label FROM identities WHERE id = ?1")
            .bind(manual)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(label, "мой");
    }

    /// Запись и секрет, не дошедший до `COMMIT`, откатываются вместе.
    #[tokio::test]
    async fn a_rolled_back_save_leaves_no_identity() {
        let pool = fresh_db().await;
        {
            let mut tx = pool.begin().await.unwrap();
            let mut data = with_password("a.example");
            stage_inline_password(&mut tx, None, &mut data).await.unwrap();
            // tx сброшен без commit — как при отказе хранилища.
        }
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM identities")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
    }

    /// Запись подключения, ОС и аватарка не помечают хост к отправке.
    #[tokio::test]
    async fn local_only_columns_do_not_dirty_the_sync_journal() {
        let pool = fresh_db().await;
        let id = host_with_identity(&pool, "h", None).await;
        sqlx::query("UPDATE sync_journal SET dirty = 0 WHERE kind = 'hosts'")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE hosts SET last_connected_at = CURRENT_TIMESTAMP, os_id = 'ubuntu', \
             avatar = 'gen:abc123' WHERE id = ?1",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        let dirty: i64 = sqlx::query_scalar("SELECT dirty FROM sync_journal WHERE kind = 'hosts'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(dirty, 0);
        // А настоящая правка — помечает.
        sqlx::query("UPDATE hosts SET name = 'x' WHERE id = ?1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let dirty: i64 = sqlx::query_scalar("SELECT dirty FROM sync_journal WHERE kind = 'hosts'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(dirty, 1);
    }
}
