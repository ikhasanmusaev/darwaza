//! Состояние входа в аккаунт.
//!
//! Живёт в памяти приложения, а не в базе открытым текстом: **ключ
//! шифрования не должен попадать в файл, который уезжает вместе с резервной
//! копией.** Токен и ключ сохраняются там же и так же, как пароли к серверам
//! — через `crate::secrets`: без мастер-пароля в системный keyring, с ним — в
//! зашифрованное хранилище `vault`, которое открывается только мастер-паролем.
//!
//! До ревью 2026-11-17 (S1) они всегда шли в keyring, мимо мастер-пароля:
//! процесс, читающий keyring, получал ключ записей и токен, то есть всё
//! синхронизированное, хотя человек включил мастер-пароль ровно против этого.
//!
//! Следствие, которое лучше назвать вслух: с мастер-паролем сохранить вход
//! можно только при открытом хранилище. Не вышло — вход в этом сеансе
//! работает, после перезапуска придётся войти снова.

use crate::master::MasterKeyring;
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

/// Под какими видами лежат данные аккаунта. Номер один и тот же: аккаунт
/// единственный.
pub const KIND_REFRESH: &str = "sync_refresh";
pub const KIND_KEY: &str = "sync_key";
/// Ключ, которым записи шифровались до перехода на `symmetricKey` (#180c).
/// Нужен, чтобы отправленное раньше продолжало читаться.
pub const KIND_LEGACY_KEY: &str = "sync_key_legacy";
pub const ONLY: i64 = 0;
/// Настройка с адресом почты последнего входа. Не секрет; сам по себе ничего
/// не открывает, но без неё восстановить вход не к чему.
pub const EMAIL_KEY: &str = "sync.email";
/// Все виды аккаунта — для переноса между хранилищами (`secrets::migrate`).
pub const KINDS: [&str; 3] = [KIND_REFRESH, KIND_KEY, KIND_LEGACY_KEY];

/// Сохранить одну запись; неудача не отменяет вход, но и не теряется молча.
async fn save(db: &SqlitePool, master: &MasterKeyring, kind: &str, value: &str) {
    if let Err(e) = crate::secrets::set(db, master, kind, ONLY, value).await {
        tracing::warn!(target: "sync", "не удалось сохранить {kind}: {e}");
    }
}

#[derive(Clone)]
pub struct Active {
    pub email: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Ключ шифрования записей — `symmetricKey` с сервера. Из него нельзя
    /// получить пароль.
    pub key: [u8; 32],
    /// Ключ, которым записи шифровались до 2026-09-22 (#180c): выведенный из
    /// пароля. Только для чтения старого, никогда для записи.
    pub legacy_key: Option<[u8; 32]>,
}

impl Active {
    /// Ключи в том виде, в каком их ждёт проход синхронизации.
    pub fn record_keys(&self) -> crate::sync::RecordKeys {
        crate::sync::RecordKeys {
            current: self.key,
            legacy: self.legacy_key,
        }
    }
}

#[derive(Clone, Default)]
pub struct SyncSession {
    inner: Arc<RwLock<Option<Active>>>,
    /// Вход, выход и восстановление — по одному. Иначе восстановление, успевшее
    /// прочитать токен до выхода, вернуло бы вход уже после него.
    change: Arc<Mutex<()>>,
    /// Один проход синхронизации за раз, см. `begin_pass`.
    pass: Arc<Mutex<()>>,
}

impl SyncSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Дождаться конца идущего прохода и начать свой. Брать **до** `current()`:
    /// проход прежнего аккаунта не должен писать курсор поверх нового.
    pub async fn begin_pass(&self) -> OwnedMutexGuard<()> {
        self.pass.clone().lock_owned().await
    }

    pub async fn current(&self) -> Option<Active> {
        self.inner.read().await.clone()
    }

    pub async fn is_signed_in(&self) -> bool {
        self.inner.read().await.is_some()
    }

    /// Запомнить вход и сохранить его через `crate::secrets`.
    ///
    /// Неудача сохранения **не отменяет вход**: работать в этом сеансе
    /// человек сможет, просто после перезапуска придётся войти снова. Отказать
    /// во входе из-за недоступного хранилища было бы хуже.
    pub async fn set(&self, db: &SqlitePool, master: &MasterKeyring, active: Active) {
        let _change = self.change.lock().await;
        // Следы прежнего входа — из обоих хранилищ. Запись, сделанная до S1
        // в keyring при включённом мастер-пароле, иначе осталась бы там, а
        // чужой старый ключ пережил бы смену аккаунта.
        for kind in KINDS {
            crate::secrets::delete(db, master, kind, ONLY).await;
        }
        save(db, master, KIND_REFRESH, &active.refresh_token).await;
        if let Some(legacy) = active.legacy_key {
            save(db, master, KIND_LEGACY_KEY, &hex(&legacy)).await;
        }
        save(db, master, KIND_KEY, &hex(&active.key)).await;
        *self.inner.write().await = Some(active);
    }

    /// Обновить токены, не трогая ключ и адрес.
    ///
    /// `used` — токен, по которому обновляли. Пока шёл запрос, человек мог выйти
    /// или войти в другой аккаунт: тогда новые токены ничьи, и сохранять их
    /// нельзя.
    pub async fn refreshed(
        &self,
        db: &SqlitePool,
        master: &MasterKeyring,
        used: &str,
        access: String,
        refresh: String,
    ) {
        let _change = self.change.lock().await;
        let mut guard = self.inner.write().await;
        match guard.as_mut() {
            Some(active) if active.refresh_token == used => {
                active.access_token = access;
                active.refresh_token = refresh.clone();
            }
            _ => return,
        }
        drop(guard);
        save(db, master, KIND_REFRESH, &refresh).await;
    }

    /// Выйти: забыть всё и здесь, и в обоих хранилищах.
    pub async fn clear(&self, db: &SqlitePool, master: &MasterKeyring) {
        let _change = self.change.lock().await;
        *self.inner.write().await = None;
        for kind in KINDS {
            crate::secrets::delete(db, master, kind, ONLY).await;
        }
    }

    /// Восстановить сохранённый вход, если он есть и в память ещё не загружен.
    ///
    /// Зовут при запуске (без мастер-пароля всё в keyring) и после
    /// разблокировки хранилища (с мастер-паролем читать раньше нечем: вызов при
    /// запуске тогда тихо ничего не найдёт). Уже идущий вход не заменяется.
    /// `true` — вход восстановлен этим вызовом.
    pub async fn restore_saved(&self, db: &SqlitePool, master: &MasterKeyring) -> bool {
        let _change = self.change.lock().await;
        if self.is_signed_in().await {
            return false;
        }
        let email = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
            .bind(EMAIL_KEY)
            .fetch_optional(db)
            .await
            .ok()
            .flatten()
            .filter(|v| !v.is_empty());
        let Some(email) = email else { return false };
        let restored = self.restore(db, master, email).await;
        if restored {
            tracing::info!(target: "sync", "вход восстановлен после перезапуска");
        }
        restored
    }

    /// Восстановить вход после перезапуска.
    ///
    /// Возвращает `false`, если восстанавливать нечего. Отсутствие данных —
    /// обычное дело: человек мог не заводить аккаунт вовсе.
    ///
    /// С мастер-паролем читать можно только из открытого хранилища: звать
    /// после разблокировки, а не при старте.
    pub async fn restore(&self, db: &SqlitePool, master: &MasterKeyring, email: String) -> bool {
        let Ok(Some(refresh)) = crate::secrets::get(db, master, KIND_REFRESH, ONLY).await else {
            return false;
        };
        let Ok(Some(key_hex)) = crate::secrets::get(db, master, KIND_KEY, ONLY).await else {
            return false;
        };
        let Some(key) = unhex(&key_hex) else {
            tracing::warn!(target: "sync", "сохранённый ключ испорчен, нужен повторный вход");
            return false;
        };

        // Прежний ключ может и отсутствовать — его нет у аккаунтов,
        // заведённых после перехода. Испорченную запись просто не берём:
        // отказывать во входе из-за нечитаемого ключа от старых записей
        // было бы хуже, чем не прочитать эти записи.
        let legacy_key = match crate::secrets::get(db, master, KIND_LEGACY_KEY, ONLY).await {
            Ok(Some(hex)) => unhex(&hex),
            _ => None,
        };

        *self.inner.write().await = Some(Active {
            email,
            // Токен доступа живёт минуты, хранить его незачем: получим
            // обновлением по refresh при первом же обращении.
            access_token: String::new(),
            refresh_token: refresh,
            key,
            legacy_key,
        });
        true
    }
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, chunk) in text.as_bytes().chunks(2).enumerate() {
        let pair = std::str::from_utf8(chunk).ok()?;
        out[i] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_survives_the_round_trip_through_text() {
        let key = [
            0u8, 1, 15, 16, 127, 128, 254, 255, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 17, 18,
            19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
        ];
        assert_eq!(unhex(&hex(&key)), Some(key));
    }

    #[test]
    fn a_damaged_key_is_refused_instead_of_being_padded() {
        // Молча дополнить нулями значило бы получить ключ, которым ничего не
        // расшифруется, и искать причину в другом месте.
        assert_eq!(unhex(""), None);
        assert_eq!(unhex("abcd"), None);
        assert_eq!(unhex(&"z".repeat(64)), None);
    }

    async fn unlocked_vault() -> (SqlitePool, MasterKeyring) {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("подключение к памяти");
        crate::db::MIGRATOR.run(&db).await.expect("миграции");
        let master = MasterKeyring::new();
        master
            .enable(&db, "пароль-мастер-12")
            .await
            .expect("включение");
        (db, master)
    }

    fn active() -> Active {
        Active {
            email: "a@example.org".into(),
            access_token: "access".into(),
            refresh_token: "refresh-1".into(),
            key: [7u8; 32],
            legacy_key: Some([9u8; 32]),
        }
    }

    /// С мастер-паролем ключ записей и токен лежат в `vault`, а не в keyring
    /// (ревью 2026-11-17, S1). Раньше они всегда шли в keyring, и любой
    /// процесс, читающий keyring, получал всё синхронизированное.
    #[tokio::test]
    async fn with_a_master_password_the_sync_key_goes_to_the_vault() {
        let (db, master) = unlocked_vault().await;
        SyncSession::new().set(&db, &master, active()).await;

        let stored = |kind: &'static str| {
            let (db, master) = (db.clone(), master.clone());
            async move { master.load_secret(&db, kind, ONLY).await.unwrap() }
        };
        assert_eq!(stored(KIND_KEY).await, Some(hex(&[7u8; 32])));
        assert_eq!(stored(KIND_LEGACY_KEY).await, Some(hex(&[9u8; 32])));
        assert_eq!(stored(KIND_REFRESH).await, Some("refresh-1".into()));
    }

    /// Обновлённый токен, восстановление и выход работают через то же хранилище.
    #[tokio::test]
    async fn restore_and_sign_out_use_the_vault() {
        let (db, master) = unlocked_vault().await;
        let session = SyncSession::new();
        session.set(&db, &master, active()).await;
        session
            .refreshed(
                &db,
                &master,
                "refresh-1",
                "access-2".into(),
                "refresh-2".into(),
            )
            .await;

        let after_restart = SyncSession::new();
        assert!(
            after_restart
                .restore(&db, &master, "a@example.org".into())
                .await
        );
        let restored = after_restart.current().await.expect("вход восстановлен");
        assert_eq!(restored.key, [7u8; 32]);
        assert_eq!(restored.legacy_key, Some([9u8; 32]));
        assert_eq!(restored.refresh_token, "refresh-2");

        after_restart.clear(&db, &master).await;
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM vault WHERE kind LIKE 'sync_%'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(left, 0, "выход обязан стереть данные входа");
    }

    /// Вход переживает перезапуск (#270): раньше `restore` не звал никто, и
    /// после перезапуска приложение выглядело вышедшим из аккаунта. С
    /// мастер-паролем — только после разблокировки.
    #[tokio::test]
    async fn the_saved_login_comes_back_once_the_vault_is_open() {
        let (db, master) = unlocked_vault().await;
        sqlx::query("INSERT INTO settings (key, value) VALUES (?1, ?2)")
            .bind(EMAIL_KEY)
            .bind("a@example.org")
            .execute(&db)
            .await
            .unwrap();
        SyncSession::new().set(&db, &master, active()).await;

        // Перезапуск: новая сессия в памяти, хранилище закрыто.
        master.lock().await;
        let after_restart = SyncSession::new();
        assert!(!after_restart.restore_saved(&db, &master).await);
        assert!(!after_restart.is_signed_in().await);

        master
            .unlock(&db, "пароль-мастер-12", None)
            .await
            .expect("разблокировка");
        assert!(after_restart.restore_saved(&db, &master).await);
        let restored = after_restart.current().await.expect("вход восстановлен");
        assert_eq!(restored.email, "a@example.org");
        assert_eq!(restored.refresh_token, "refresh-1");
        assert_eq!(restored.key, [7u8; 32]);

        // Уже вошедшего не заменяют.
        assert!(!after_restart.restore_saved(&db, &master).await);
    }

    /// Выход и восстановление одновременно: после выхода входа нет, в каком бы
    /// порядке они ни шли.
    #[tokio::test]
    async fn signing_out_wins_over_a_restore_in_flight() {
        let (db, master) = unlocked_vault().await;
        sqlx::query("INSERT INTO settings (key, value) VALUES (?1, 'a@example.org')")
            .bind(EMAIL_KEY)
            .execute(&db)
            .await
            .unwrap();
        for restore_first in [true, false] {
            SyncSession::new().set(&db, &master, active()).await;
            let session = SyncSession::new();
            if restore_first {
                tokio::join!(
                    session.restore_saved(&db, &master),
                    session.clear(&db, &master)
                );
            } else {
                tokio::join!(
                    session.clear(&db, &master),
                    session.restore_saved(&db, &master)
                );
            }
            assert!(!session.is_signed_in().await);
            assert!(!session.restore_saved(&db, &master).await);
        }
    }

    /// Токены, пришедшие после выхода или смены аккаунта, не сохраняются.
    #[tokio::test]
    async fn late_tokens_do_not_come_back_after_sign_out() {
        let (db, master) = unlocked_vault().await;
        let session = SyncSession::new();
        session.set(&db, &master, active()).await;
        session.clear(&db, &master).await;
        session
            .refreshed(&db, &master, "refresh-1", "a".into(), "late".into())
            .await;
        let saved = master.load_secret(&db, KIND_REFRESH, ONLY).await.unwrap();
        assert_eq!(saved, None);

        let other = Active {
            refresh_token: "other".into(),
            ..active()
        };
        session.set(&db, &master, other).await;
        session
            .refreshed(&db, &master, "refresh-1", "a".into(), "late".into())
            .await;
        assert_eq!(session.current().await.unwrap().refresh_token, "other");
    }

    #[tokio::test]
    async fn without_a_saved_address_nothing_is_restored() {
        let (db, master) = unlocked_vault().await;
        SyncSession::new().set(&db, &master, active()).await;
        assert!(!SyncSession::new().restore_saved(&db, &master).await);
    }

    #[tokio::test]
    async fn a_fresh_session_is_signed_out() {
        let session = SyncSession::new();
        assert!(!session.is_signed_in().await);
        assert!(session.current().await.is_none());
    }
}
