//! Команды синхронизации: вход, выход, проход, состояние.
//!
//! Все они устроены так, чтобы **отсутствие аккаунта не мешало работать**.
//! Приложение было локальным и остаётся им: не вошёл — ничего не сломалось,
//! сервер недоступен — ничего не сломалось. Это принцип, а не любезность.

use crate::sync::api::ApiClient;
use crate::sync::session::{Active, EMAIL_KEY};
use crate::sync::{engine, keys, refused};
use crate::AppState;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tracing::{info, warn};

/// Ключи настроек. Адрес сервера и адрес почты — не секреты, им место здесь.
const ENDPOINT_KEY: &str = "sync.endpoint";

/// Адрес по умолчанию.
///
/// Пусто намеренно: пока публичного сервера нет, подставленный адрес отправлял
/// бы запросы в никуда и порождал невнятные ошибки. Кому нужно — вписывает
/// свой, в том числе поднятый самостоятельно.
/// Адрес нашего сервера синхронизации.
///
/// Раньше здесь была пустая строка, и человек видел поле «Адрес сервера»,
/// которое обязан заполнить значением, известным только разработчику. Для
/// него это выглядело как «введите то, чего вы не знаете», и синхронизация не
/// работала ни у кого.
///
/// Свой сервер поднять по-прежнему можно — поле осталось, но убрано под
/// «изменить»: это редкий случай, а не первый шаг.
const DEFAULT_ENDPOINT: &str = "https://api.darwaza.uz/api/v1";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    /// Куда ходим. Пусто — синхронизация не настроена.
    pub endpoint: String,
    pub email: Option<String>,
    pub signed_in: bool,
    /// Сколько записей ждёт отправки.
    pub pending: i64,
    /// Последняя ошибка. Показывается ненавязчиво, не мешая работать.
    pub last_error: Option<String>,
    /// Когда последний проход удался, Unix-секунды. `None` — ещё не было.
    pub last_sync_at: Option<i64>,
    pub cursor: i64,
    /// Удаления с сервера, задержанные предохранителем и ждущие согласия
    /// (#275). Ноль — ничего не ждёт.
    pub held_deletes: i64,
    /// Правки со старой версии приложения, которые не приняты. Держатся, пока
    /// запись не придёт в новом формате или человек не закроет сообщение.
    pub old_version_edits: Vec<engine::OldVersionEdit>,
    /// Прочие записи, не принятые с сервера или не отправленные. Держатся так же.
    pub refused_records: Vec<refused::RefusedRecord>,
    /// Сколько из `refused_records` ждут своего сервера/хоста (код
    /// `errors.syncRecordWaiting`): это не отказ, окно считает их отдельно.
    pub refused_waiting: i64,
    /// В списке не все отказы: самые старые отброшены (предел 200).
    pub refused_truncated: bool,
    /// Сколько из `refused_records` могла вызвать подмена (код Tampered,
    /// Rollback или HostKeyMismatch): их закрывает только человек.
    pub refused_alerts: i64,
    /// Записей вида, которого эта версия не знает. Уходит с обновлением
    /// приложения или по «Закрыть» (та же команда, что у списка отказов).
    pub unknown_kind_records: i64,
}

/// Событие для окна: состояние синхронизации изменилось — проход удался или
/// нет. Окно обновляет подвал и настройки само, а не опрашивает по таймеру.
pub const SYNC_STATE_EVENT: &str = "sync://state";

async fn account_status(state: &AppState) -> Result<AccountStatus, String> {
    let health = crate::sync::health(&state.db)
        .await
        .map_err(|e| format!("{e}"))?;

    let refused_records = refused::list(&state.db).await.map_err(|e| format!("{e}"))?;
    let refused_waiting = refused_records
        .iter()
        .filter(|r| r.code == "errors.syncRecordWaiting")
        .count() as i64;

    Ok(AccountStatus {
        endpoint: endpoint_of(state).await,
        email: setting(state, EMAIL_KEY).await,
        signed_in: state.sync.is_signed_in().await,
        pending: health.pending,
        last_error: health.last_error,
        last_sync_at: health.last_sync_at,
        cursor: crate::sync::cursor(&state.db).await.unwrap_or(0),
        held_deletes: setting(state, engine::HELD_DELETES)
            .await
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        old_version_edits: engine::old_version_edits(&state.db)
            .await
            .map_err(|e| format!("{e}"))?,
        refused_records,
        refused_waiting,
        refused_truncated: refused::truncated(&state.db)
            .await
            .map_err(|e| format!("{e}"))?,
        refused_alerts: refused::alerts(&state.db)
            .await
            .map_err(|e| format!("{e}"))?,
        unknown_kind_records: refused::unknown_kind_count(&state.db)
            .await
            .map_err(|e| format!("{e}"))?,
    })
}

/// Сообщить окну о новом состоянии. Ошибку отправки глушим: некому показать —
/// не повод считать проход неудавшимся.
async fn announce(app: &AppHandle, state: &AppState) {
    if let Ok(status) = account_status(state).await {
        let _ = app.emit(SYNC_STATE_EVENT, &status);
    }
}

/// Восстановить сохранённый вход (#270) и, если вышло, сообщить окну: оно
/// иначе показывало бы «не вошли», пока человек не откроет настройки.
pub(crate) async fn restore_login(app: &AppHandle, state: &AppState) {
    if state.sync.restore_saved(&state.db, &state.master).await {
        // Вход восстановлен: то, что ждало до него, подтверждалось не под ним.
        super::agent::clear_agent_queue(app, state, "вход восстановлен");
        announce(app, state).await;
    }
}

/// Забыть вход: токены и ключ, а с ними задержанные удаления и согласие на
/// них — они относились к этому входу и этому серверу.
async fn forget_sign_in(state: &AppState) {
    // Идущий проход прерываем и дожидаемся: он не должен дописывать курсор и
    // записи под входом, которого уже нет (#309).
    engine::cancel_running();
    let _pass = state.sync.begin_pass().await;
    forget_sign_in_locked(state).await;
}

/// То же, но проход уже удерживает вызывающий (`sync_logout`): ждать второй
/// раз значило бы ждать самого себя.
async fn forget_sign_in_locked(state: &AppState) {
    state.sync.clear(&state.db, &state.master).await;
    if let Err(e) = engine::forget_mass_delete(&state.db).await {
        warn!(target: "sync", "не удалось забыть задержанные удаления: {e}");
    }
    // Список «вернулась» относится к этому входу.
    if let Err(e) = crate::sync::restored_clear(&state.db).await {
        warn!(target: "sync", "не удалось очистить список вернувшихся записей: {e}");
    }
}

/// Записи, вернувшиеся после своего неотправленного удаления: их изменили на
/// другом устройстве. Остаются, пока человек не закроет список (#316).
#[tauri::command]
pub async fn sync_restored_list(
    state: State<'_, AppState>,
) -> Result<Vec<crate::sync::RestoredNotice>, String> {
    crate::sync::restored_list(&state.db)
        .await
        .map_err(|e| format!("{e}"))
}

/// Человек закрыл список вернувшихся записей.
#[tauri::command]
pub async fn sync_restored_clear(state: State<'_, AppState>) -> Result<(), String> {
    crate::sync::restored_clear(&state.db)
        .await
        .map_err(|e| format!("{e}"))
}

async fn setting(state: &AppState, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
        .bind(key)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
        .filter(|v| !v.is_empty())
}

async fn save_setting(state: &AppState, key: &str, value: &str) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(&state.db)
    .await
    .map(|_| ())
    .map_err(|e| format!("{e}"))
}

fn client(endpoint: &str) -> Result<ApiClient, String> {
    if endpoint.trim().is_empty() {
        return Err("адрес сервера не задан".to_string());
    }
    ApiClient::new(endpoint).map_err(|e| format!("{e}"))
}

async fn endpoint_of(state: &AppState) -> String {
    setting(state, ENDPOINT_KEY)
        .await
        .unwrap_or_else(|| DEFAULT_ENDPOINT.to_string())
}

/// Код для интерфейса из любой ошибки синхронизации (#178).
///
/// Отказ сервера переводится по своему коду, всё прочее — «синхронизация не
/// удалась». Полная причина уходит в журнал: раньше она попадала прямо на
/// экран, и человек читал «Запрос не соответствует контракту
/// (VALIDATION_FAILED)» — фразу, из которой не следует ни одного действия.
fn sync_error_code(e: &anyhow::Error) -> String {
    let code = e
        .downcast_ref::<crate::sync::api::ApiError>()
        .map(|api| api.ui_code())
        .unwrap_or("errors.syncFailed");
    tracing::warn!(target: "sync", code, error = %e, "проход синхронизации не удался");
    code.to_string()
}

/// Действующий токен доступа для одного запроса.
///
/// После перезапуска приложения токена доступа нет вовсе — в keyring лежит
/// только refresh, потому что access живёт минуты. Поэтому «обновить и
/// повторить» здесь обычный ход событий, а не восстановление после сбоя.
async fn with_access<F, Fut>(
    state: &AppState,
    api: &ApiClient,
    active: &Active,
    call: F,
) -> Result<(), String>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    let access = if active.access_token.is_empty() {
        let refreshed = api
            .refresh(&active.refresh_token)
            .await
            .map_err(|e| sync_error_code(&e))?;
        state
            .sync
            .refreshed(
                &state.db,
                &state.master,
                &active.refresh_token,
                refreshed.access_token.clone(),
                refreshed.refresh_token,
            )
            .await;
        refreshed.access_token
    } else {
        active.access_token.clone()
    };

    match call(access).await {
        Ok(()) => Ok(()),
        Err(e) => {
            let stale = e
                .downcast_ref::<crate::sync::api::ApiError>()
                .is_some_and(|api_err| api_err.needs_refresh());
            if !stale {
                return Err(sync_error_code(&e));
            }
            let refreshed = api
                .refresh(&active.refresh_token)
                .await
                .map_err(|e| sync_error_code(&e))?;
            state
                .sync
                .refreshed(
                    &state.db,
                    &state.master,
                    &active.refresh_token,
                    refreshed.access_token.clone(),
                    refreshed.refresh_token,
                )
                .await;
            call(refreshed.access_token)
                .await
                .map_err(|e| sync_error_code(&e))
        }
    }
}

#[tauri::command]
pub async fn sync_status(state: State<'_, AppState>) -> Result<AccountStatus, String> {
    account_status(&state).await
}

#[tauri::command]
pub async fn sync_set_endpoint(state: State<'_, AppState>, url: String) -> Result<(), String> {
    let trimmed = url.trim();
    // Узнать об опечатке при первой синхронизации — худший момент. И только
    // https: по открытому http уходят authHash и токены (ревью 2026-11-17, N1).
    if !trimmed.is_empty() && !crate::sync::api::endpoint_allowed(trimmed) {
        return Err(crate::errors::codes::INVALID_URL.to_string());
    }
    // Другой сервер — другой вход. Иначе следующий refresh-токен и ключ
    // ушли бы на новый адрес, кто бы его ни вписал. Вход забываем и адрес
    // сохраняем под одним замком прохода: вход, начатый на старый адрес,
    // дождётся нас и увидит новый (`sync_login`).
    if endpoint_changes(&endpoint_of(&state).await, trimmed) {
        engine::cancel_running();
        let _pass = state.sync.begin_pass().await;
        forget_sign_in_locked(&state).await;
        info!(target: "sync", "адрес сервера сменился — вход сброшен");
        return save_setting(&state, ENDPOINT_KEY, trimmed).await;
    }
    save_setting(&state, ENDPOINT_KEY, trimmed).await
}

/// Ведёт ли новая настройка адреса на другой сервер. Пустая настройка
/// означает адрес по умолчанию.
fn endpoint_changes(current: &str, new_setting: &str) -> bool {
    let effective = if new_setting.is_empty() {
        DEFAULT_ENDPOINT
    } else {
        new_setting
    };
    current.trim_end_matches('/') != effective.trim_end_matches('/')
}

#[tauri::command]
pub async fn sync_register(
    state: State<'_, AppState>,
    email: String,
    password: String,
) -> Result<String, String> {
    let api = client(&endpoint_of(&state).await)?;

    let master = keys::master_key(&email, &password).map_err(|e| format!("{e}"))?;
    let auth = keys::auth_hash(&master, &password).map_err(|e| format!("{e}"))?;
    let enc = keys::encryption_key(&master).map_err(|e| format!("{e}"))?;

    // Ключ записей — случайный, а не выведенный из пароля напрямую: смена
    // пароля тогда не требует перешифровать всё заново.
    let mut symmetric = [0u8; 32];
    getrandom::fill(&mut symmetric).map_err(|e| format!("нет случайности: {e}"))?;
    let protected = keys::seal_for_wire(&enc, &symmetric).map_err(|e| format!("{e}"))?;

    // Ключ восстановления выпускается **сразу**, а не когда-нибудь потом
    // (#180c). Та же логика, что у мастер-пароля: отложенный ключ не
    // выпускают никогда, а без него у забытого пароля нет запасного входа
    // вовсе — сброса по почте здесь не существует и не появится.
    let raw = crate::recovery_key::generate()?;
    let recovery = keys::recovery_keys(&raw).map_err(|e| format!("{e}"))?;
    let protected_rk =
        keys::seal_for_wire(&recovery.enc, &symmetric).map_err(|e| format!("{e}"))?;

    api.register(
        &email,
        &auth,
        &protected,
        &recovery.auth_hash,
        &protected_rk,
    )
    .await
    .map_err(|e| sync_error_code(&e))?;

    save_setting(&state, EMAIL_KEY, &email).await?;
    info!(target: "sync", "аккаунт заведён, ждём подтверждения адреса");
    Ok(crate::recovery_key::format(&raw))
}

#[tauri::command]
pub async fn sync_login(
    app: AppHandle,
    state: State<'_, AppState>,
    email: String,
    password: String,
    totp_code: Option<String>,
) -> Result<(), String> {
    let used_endpoint = endpoint_of(&state).await;
    let api = client(&used_endpoint)?;

    let master = keys::master_key(&email, &password).map_err(|e| format!("{e}"))?;
    let auth = keys::auth_hash(&master, &password).map_err(|e| format!("{e}"))?;
    let enc = keys::encryption_key(&master).map_err(|e| format!("{e}"))?;

    let session = api
        .login(&email, &auth, totp_code.as_deref())
        .await
        .map_err(|e| format!("{e}"))?;

    // Код, а не текст ошибки: человеку в окно уходит переводимый код, а
    // подробность — в журнал (#177).
    let (key, legacy_key) = keys::record_keys(&enc, session.protected_symmetric_key.as_deref())
        .map_err(|e| {
            warn!(target: "sync", "ключ записей не получен: {e}");
            crate::errors::codes::SYNC_PROTECTED_KEY_UNREADABLE.to_string()
        })?;

    // Адрес могли сменить, пока шёл вход: токены, выданные прежним сервером,
    // под новым адресом не нужны и уходить на него не должны.
    let _pass = state.sync.begin_pass().await;
    if endpoint_changes(&endpoint_of(&state).await, &used_endpoint) {
        return Err("errors.syncCancelled".to_string());
    }
    state
        .sync
        .set(
            &state.db,
            &state.master,
            Active {
                email: email.clone(),
                access_token: session.access_token,
                refresh_token: session.refresh_token,
                key,
                legacy_key,
            },
        )
        .await;
    save_setting(&state, EMAIL_KEY, &email).await?;
    // Другой аккаунт — другой человек за экраном: прежнее доверие не переходит (#307).
    super::agent::revoke_all_trust(&app, &state);
    info!(target: "sync", "вход выполнен");
    Ok(())
}

/// Выпустить или перевыпустить ключ восстановления аккаунта (#180c).
///
/// Требует текущий пароль, а не только открытую сессию: перевыпуск **отзывает
/// прежнюю бумажку**, и делать это по одной лишь украденной сессии нельзя.
///
/// Ключ возвращается **после** ответа сервера. Показанный заранее окажется
/// недействительным, если запрос не дойдёт, — а человек его уже переписал на
/// бумагу.
#[tauri::command]
pub async fn sync_recovery_issue(
    state: State<'_, AppState>,
    password: String,
    totp_code: Option<String>,
) -> Result<String, String> {
    let Some(active) = state.sync.current().await else {
        return Err(crate::errors::codes::SYNC_NOT_SIGNED_IN.to_string());
    };
    let api = client(&endpoint_of(&state).await)?;

    let master = keys::master_key(&active.email, &password).map_err(|e| format!("{e}"))?;
    let auth = keys::auth_hash(&master, &password).map_err(|e| format!("{e}"))?;

    let raw = crate::recovery_key::generate()?;
    let recovery = keys::recovery_keys(&raw).map_err(|e| format!("{e}"))?;
    // Под обёртку идёт тот же ключ записей, что и под пароль: обёрток две,
    // ключ один. Положи сюда что-то другое — и восстановление вернуло бы
    // ключ, которым ничего не зашифровано.
    let wrapped = keys::seal_for_wire(&recovery.enc, &active.key).map_err(|e| format!("{e}"))?;

    with_access(&state, &api, &active, |access| {
        let api = &api;
        let auth = &auth;
        let recovery_auth = &recovery.auth_hash;
        let wrapped = &wrapped;
        let totp_code = totp_code.as_deref();
        async move {
            api.recovery_reissue(&access, auth, recovery_auth, wrapped, totp_code)
                .await
        }
    })
    .await?;

    info!(target: "sync", "ключ восстановления выпущен");
    Ok(crate::recovery_key::format(&raw))
}

/// Восстановить доступ ключом с бумаги (#180c).
///
/// Возвращает **новый** ключ восстановления: прежний перестаёт работать в тот
/// же момент, когда начинает работать новый пароль, и оставить человека без
/// запасного входа нельзя.
///
/// Второй фактор здесь не спрашивается. Цена названа прямо в документации:
/// ключ на бумаге равносилен паролю и коду вместе, и защищать его надо так же.
#[tauri::command]
pub async fn sync_recover(
    app: AppHandle,
    state: State<'_, AppState>,
    email: String,
    recovery_key: String,
    new_password: String,
) -> Result<String, String> {
    if new_password.trim().is_empty() {
        return Err(crate::errors::codes::MASTER_EMPTY_PASSWORD.to_string());
    }
    let api = client(&endpoint_of(&state).await)?;

    let raw = crate::recovery_key::parse(&recovery_key)
        .ok_or_else(|| crate::errors::codes::MASTER_RECOVERY_MALFORMED.to_string())?;
    let recovery = keys::recovery_keys(&raw).map_err(|e| format!("{e}"))?;

    let begun = api
        .recover_begin(&email, &recovery.auth_hash)
        .await
        .map_err(|e| sync_error_code(&e))?;

    // Достаём ключ записей из обёртки, снимаемой бумагой. Не открылась —
    // ключ не тот; сервер этого не знает и знать не должен.
    let symmetric = keys::open_from_wire(&recovery.enc, &begun.protected_symmetric_key_rk)
        .map_err(|_| crate::errors::codes::MASTER_RECOVERY_WRONG.to_string())?;
    let symmetric: [u8; 32] = symmetric
        .try_into()
        .map_err(|_| crate::errors::codes::SYNC_PROTECTED_KEY_UNREADABLE.to_string())?;

    // Новый пароль и новая бумажка — считаем всё до отправки, чтобы запрос
    // ушёл один.
    let master = keys::master_key(&email, &new_password).map_err(|e| format!("{e}"))?;
    let new_auth = keys::auth_hash(&master, &new_password).map_err(|e| format!("{e}"))?;
    let new_enc = keys::encryption_key(&master).map_err(|e| format!("{e}"))?;
    let new_protected = keys::seal_for_wire(&new_enc, &symmetric).map_err(|e| format!("{e}"))?;

    let next_raw = crate::recovery_key::generate()?;
    let next = keys::recovery_keys(&next_raw).map_err(|e| format!("{e}"))?;
    let next_protected = keys::seal_for_wire(&next.enc, &symmetric).map_err(|e| format!("{e}"))?;

    api.recover_complete(
        &begun.recovery_token,
        &new_auth,
        &new_protected,
        &next.auth_hash,
        &next_protected,
    )
    .await
    .map_err(|e| sync_error_code(&e))?;

    // Все сессии отозваны, включая здешнюю: пароль сменился, входить заново
    // обязаны все. Забываем вход, чтобы приложение не делало вид, что он есть.
    forget_sign_in(&state).await;
    super::agent::revoke_all_trust(&app, &state);
    save_setting(&state, EMAIL_KEY, &email).await?;

    info!(target: "sync", "доступ восстановлен, выпущен новый ключ");
    Ok(crate::recovery_key::format(&next_raw))
}

#[tauri::command]
pub async fn sync_logout(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    // Доверие снимаем первым: даже если сеть или хранилище подведут ниже, после
    // «выйти» агент не должен идти без окна (#307).
    super::agent::revoke_all_trust(&app, &state);
    // Идущий проход прерываем и дожидаемся: после «выйти» он не должен
    // писать в базу под старым входом.
    engine::cancel_running();
    let _pass = state.sync.begin_pass().await;
    if let Some(active) = state.sync.current().await {
        if let Ok(api) = client(&endpoint_of(&state).await) {
            // Отказ сервера не должен мешать выйти локально: человек нажал
            // «выйти», и после этого на его машине секретов быть не должно
            // независимо от того, что ответила сеть.
            if let Err(e) = api.logout(&active.refresh_token).await {
                warn!(target: "sync", "сервер не подтвердил выход: {e}");
            }
        }
    }
    forget_sign_in_locked(&state).await;
    Ok(())
}

/// Человек согласился на удаления, задержанные предохранителем (#275):
/// следующий проход применит их без порога, затем согласие снимается само.
#[tauri::command]
pub async fn sync_allow_mass_delete(state: State<'_, AppState>) -> Result<(), String> {
    save_setting(&state, engine::ALLOW_MASS_DELETE, "1").await
}

/// Записи, которые сервер считает удалёнными, а здесь они ещё есть и их можно
/// вернуть (#302): удаления, задержанные предохранителем.
#[tauri::command]
pub async fn sync_restorable(state: State<'_, AppState>) -> Result<Vec<engine::Restorable>, String> {
    engine::restorable(&state.db).await.map_err(|e| {
        warn!(target: "sync", "список восстановимых записей не прочитан: {e:#}");
        crate::errors::codes::SAVE_FAILED.to_string()
    })
}

/// Восстановить запись, удалённую на сервере (#302): она уйдёт на сервер как
/// живая со следующим проходом. Без копии на этом устройстве — отказ.
#[tauri::command]
pub async fn sync_restore(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
    sync_id: String,
) -> Result<(), String> {
    use crate::errors::codes;
    if !crate::sync::SYNCABLE.contains(&kind.as_str()) || !refused::is_record_id(&sync_id) {
        return Err(codes::SAVE_FAILED.to_string());
    }
    match engine::restore(&state.db, &kind, &sync_id).await {
        Ok(Ok(())) => {}
        Ok(Err(engine::RestoreError::NoLocalCopy)) => {
            return Err(codes::SYNC_NO_LOCAL_COPY.to_string())
        }
        Ok(Err(engine::RestoreError::NotRestorable)) => {
            return Err(codes::SYNC_NOT_RESTORABLE.to_string())
        }
        Err(e) => {
            warn!(target: "sync", "не удалось восстановить запись: {e:#}");
            return Err(codes::SAVE_FAILED.to_string());
        }
    }
    announce(&app, &state).await;
    // Проход запускается сам: восстановленная запись должна уехать, а не ждать
    // расписания. Ответ команды он не задерживает; итог придёт событием состояния.
    let background = app.clone();
    tauri::async_runtime::spawn(async move {
        use tauri::Manager;
        let state = background.state::<AppState>();
        if let Err(e) = sync_now_inner(&state).await {
            warn!(target: "sync", "проход после восстановления не удался: {e}");
        }
        announce(&background, &state).await;
    });
    Ok(())
}

/// Перезаписать правку со старой версии своей (по согласию человека) и сразу
/// отправить. Правка с другого устройства пропадёт у всех без копии.
#[tauri::command]
pub async fn sync_overwrite_old_version_edit(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
    sync_id: String,
) -> Result<(), String> {
    if !crate::sync::SYNCABLE.contains(&kind.as_str()) || !refused::is_record_id(&sync_id) {
        return Err("errors.saveFailed".to_string());
    }
    engine::overwrite_old_version(&state.db, &kind, &sync_id)
        .await
        .map_err(|e| {
            warn!(target: "sync", "не удалось подготовить перезапись: {e:#}");
            "errors.saveFailed".to_string()
        })?;
    announce(&app, &state).await;
    Ok(())
}

/// Перезаписать серверную версию записи своей (по согласию человека). Что
/// сервер хранил вместо нашей правки, пропадёт у всех устройств без копии.
#[tauri::command]
pub async fn sync_overwrite_refused_record(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
    sync_id: String,
) -> Result<(), String> {
    if !crate::sync::SYNCABLE.contains(&kind.as_str()) || !refused::is_record_id(&sync_id) {
        return Err("errors.saveFailed".to_string());
    }
    refused::overwrite_refused(&state.db, &kind, &sync_id)
        .await
        .map_err(|e| {
            warn!(target: "sync", "не удалось подготовить перезапись: {e:#}");
            "errors.saveFailed".to_string()
        })?;
    announce(&app, &state).await;
    Ok(())
}

/// «Завести заново»: запись, которую сервер не знает, получает новый
/// идентификатор и версию 1, а ссылающиеся на неё записи перепривязываются.
/// Возвращает новый `syncId`.
#[tauri::command]
pub async fn sync_recreate_record(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
    sync_id: String,
) -> Result<String, String> {
    if !crate::sync::SYNCABLE.contains(&kind.as_str()) || !refused::is_record_id(&sync_id) {
        return Err("errors.saveFailed".to_string());
    }
    let new_id = refused::recreate(&state.db, &kind, &sync_id)
        .await
        .map_err(|e| {
            warn!(target: "sync", "не удалось завести запись заново: {e:#}");
            "errors.saveFailed".to_string()
        })?;
    announce(&app, &state).await;
    Ok(new_id)
}

/// Закрыть сообщение о непринятых правках со старой версии.
#[tauri::command]
pub async fn sync_dismiss_old_version_edits(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    engine::forget_old_version_edits(&state.db)
        .await
        .map_err(|e| {
            warn!(target: "sync", "не удалось закрыть сообщение: {e}");
            "errors.saveFailed".to_string()
        })?;
    announce(&app, &state).await;
    Ok(())
}

/// Закрыть сообщение о непринятых и неотправленных записях.
#[tauri::command]
pub async fn sync_dismiss_refused_records(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    refused::forget(&state.db).await.map_err(|e| {
        warn!(target: "sync", "не удалось закрыть сообщение: {e}");
        "errors.saveFailed".to_string()
    })?;
    announce(&app, &state).await;
    Ok(())
}

/// Выполнить проход синхронизации.
#[tauri::command]
pub async fn sync_now(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<engine::SyncReport, String> {
    let outcome = sync_now_inner(&state).await;
    announce(&app, &state).await;
    outcome
}

/// Итог прохода: удачный запоминаем, сработавший предел — неудача (расписание
/// удлиняет паузу), но отчёт отдаём: сделанное осталось сделанным.
async fn finish_pass(
    state: &AppState,
    report: engine::SyncReport,
) -> Result<engine::SyncReport, String> {
    match report.limit_hit {
        true => {
            let _ = crate::sync::record_sync_failure(&state.db, "errors.syncLimitReached").await;
        }
        false => crate::sync::record_sync_success(&state.db)
            .await
            .map_err(|e| format!("{e}"))?,
    }
    Ok(report)
}

async fn sync_now_inner(state: &AppState) -> Result<engine::SyncReport, String> {
    // Счётчик отмены читаем ДО очереди: выход или смена сервера, случившиеся
    // пока мы стояли в ней, отменяют и этот проход (#309).
    let epoch = engine::current_epoch();
    let _pass = state.sync.begin_pass().await;
    if engine::is_cancelled(epoch) {
        return Err("errors.syncCancelled".to_string());
    }
    let Some(active) = state.sync.current().await else {
        return Err(crate::errors::codes::SYNC_NOT_SIGNED_IN.to_string());
    };
    let api = client(&endpoint_of(state).await)?;

    // Токен доступа живёт минуты, поэтому одна попытка обновления — обычный
    // ход событий, а не восстановление после сбоя.
    let access =
        match engine::run_at(
            epoch,
            &state.db,
            &active.record_keys(),
            &api,
            &active.access_token,
        )
        .await
        {
            Ok(report) => return finish_pass(state, report).await,
            Err(e) => match e.downcast_ref::<crate::sync::api::ApiError>() {
                Some(api_err) if api_err.needs_refresh() => {
                    let refreshed = api
                        .refresh(&active.refresh_token)
                        .await
                        .map_err(|e| format!("{e}"))?;
                    state
                        .sync
                        .refreshed(
                            &state.db,
                            &state.master,
                            &active.refresh_token,
                            refreshed.access_token.clone(),
                            refreshed.refresh_token,
                        )
                        .await;
                    refreshed.access_token
                }
                _ => {
                    if e.downcast_ref::<engine::Cancelled>().is_some() {
                        return Err("errors.syncCancelled".to_string());
                    }
                    let code = sync_error_code(&e);
                    // Ошибку запоминаем, но она не мешает работать дальше.
                    let _ = crate::sync::record_sync_failure(&state.db, &code).await;
                    return Err(code);
                }
            },
        };

    match engine::run_at(epoch, &state.db, &active.record_keys(), &api, &access).await {
        Ok(report) => finish_pass(state, report).await,
        Err(e) => {
            if e.downcast_ref::<engine::Cancelled>().is_some() {
                return Err("errors.syncCancelled".to_string());
            }
            let code = sync_error_code(&e);
            let _ = crate::sync::record_sync_failure(&state.db, &code).await;
            Err(code)
        }
    }
}

/// Надо ли спросить, что делать с уже накопленными записями.
#[tauri::command]
pub async fn sync_first_run_question(state: State<'_, AppState>) -> Result<bool, String> {
    first_run_question(&state.db).await
}

/// Тело команды отдельно: `State` в тесте не собрать.
async fn first_run_question(db: &sqlx::SqlitePool) -> Result<bool, String> {
    crate::sync::should_ask_before_first_sync(db)
        .await
        .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub async fn sync_apply_first_choice(
    state: State<'_, AppState>,
    choice: crate::sync::FirstSyncChoice,
) -> Result<i64, String> {
    crate::sync::apply_first_sync_choice(&state.db, choice)
        .await
        .map_err(|e| format!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Смена сервера сбрасывает вход; тот же адрес (с косой чертой или через
    /// пустую настройку «по умолчанию») — нет (ревью 2026-11-17, N1).
    #[test]
    fn only_a_different_server_counts_as_a_change() {
        assert!(endpoint_changes(
            DEFAULT_ENDPOINT,
            "https://evil.example/api/v1"
        ));
        assert!(endpoint_changes("https://my.example/api/v1", ""));
        assert!(!endpoint_changes(DEFAULT_ENDPOINT, ""));
        assert!(!endpoint_changes(
            "https://my.example/api/v1",
            "https://my.example/api/v1/"
        ));
    }
}

#[cfg(test)]
mod first_run_tests {
    use super::*;

    async fn db() -> sqlx::SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");
        pool
    }

    async fn add_group(pool: &sqlx::SqlitePool) {
        sqlx::query(
            "INSERT INTO groups (name, sync_id) VALUES ('Prod', \
             '11111111-1111-4111-8111-111111111111')",
        )
        .execute(pool)
        .await
        .expect("группа");
    }

    /// Спрашиваем, только пока синхронизации не было и локально что-то есть.
    /// Обе проверки с одной ненулевой величиной ловят перестановку (#306).
    #[tokio::test]
    async fn asks_only_before_the_first_sync_with_local_records() {
        let pool = db().await;
        assert_eq!(first_run_question(&pool).await, Ok(false), "пусто");

        add_group(&pool).await;
        assert_eq!(
            first_run_question(&pool).await,
            Ok(true),
            "есть записи, курсор 0"
        );

        crate::sync::set_cursor(&pool, 5).await.expect("курсор");
        assert_eq!(
            first_run_question(&pool).await,
            Ok(false),
            "уже синхронизировались"
        );
    }

    #[tokio::test]
    async fn does_not_ask_after_a_sync_with_nothing_local() {
        let pool = db().await;
        crate::sync::set_cursor(&pool, 5).await.expect("курсор");
        assert_eq!(first_run_question(&pool).await, Ok(false));
    }
}
