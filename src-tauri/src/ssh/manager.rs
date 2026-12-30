use russh_sftp::client::SftpSession;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{oneshot, Mutex, RwLock};
use uuid::Uuid;

use super::session::{SessionHandle, SessionStatus};

/// Контекст ожидающего host-key prompt'а. Хранится в `SshManager` до тех пор,
/// пока UI не пришлёт accept/reject через `ssh_accept_host_key`/`ssh_reject_host_key`.
pub struct PendingHostKeyPrompt {
    /// Номер самого запроса (не сессии): в цепочке через промежуточный хост у
    /// всех звеньев один номер сессии, и ответ должен относиться к тому
    /// вопросу, который человек видел.
    pub prompt_id: Uuid,
    pub hostname: String,
    pub key_type: String,
    pub fingerprint: String,
    pub responder: oneshot::Sender<bool>,
}

/// Данные вопроса о ключе, которые нужны, чтобы решить его (копия).
pub struct PromptData {
    pub hostname: String,
    pub key_type: String,
    pub fingerprint: String,
}

/// Ожидающий ответа запрос аутентификации (#153).
///
/// Сервер с 2FA присылает набор вопросов («Verification code:»), на которые
/// отвечает человек. Ждём его ответа так же, как ждём решения по host-ключу.
pub struct PendingAuthPrompt {
    pub responder: oneshot::Sender<Option<Vec<String>>>,
}

#[derive(Clone, Default)]
pub struct SshManager {
    sessions: Arc<RwLock<HashMap<Uuid, SessionHandle>>>,
    pending_prompts: Arc<Mutex<HashMap<Uuid, PendingHostKeyPrompt>>>,
    pending_auth: Arc<Mutex<HashMap<Uuid, PendingAuthPrompt>>>,
    /// Открытые SFTP-подсистемы, по одной на сессию (#120).
    ///
    /// Кешируем: открытие канала + рукопожатие стоят round-trip, а файловый
    /// браузер дёргает операции пачками. `Arc`, потому что все методы
    /// `SftpSession` берут `&self` и её можно держать за пределами локов.
    sftp: Arc<Mutex<HashMap<Uuid, Arc<SftpSession>>>>,
    /// Каналы с файлами root (#262): id канала → id сессии, поверх которой он
    /// открыт. Канал живёт в том же кеше `sftp` под своим id, и без этой связи
    /// закрытие сессии его не находило: запись с правами root оставалась в
    /// кеше (ревью 2026-12-04, R1).
    root_parents: Arc<Mutex<HashMap<Uuid, Uuid>>>,
}

impl SshManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn insert(&self, id: Uuid, handle: SessionHandle) {
        self.sessions.write().await.insert(id, handle);
    }

    pub async fn remove(&self, id: Uuid) {
        self.sessions.write().await.remove(&id);
        // На всякий случай — если сессия умерла с висящим prompt'ом, вернуть false.
        if let Some(prompt) = self.pending_prompts.lock().await.remove(&id) {
            let _ = prompt.responder.send(false);
        }
        // Висящий запрос кода отменяем: отвечать уже некому.
        if let Some(auth) = self.pending_auth.lock().await.remove(&id) {
            let _ = auth.responder.send(None);
        }
        // SFTP-подсистема живёт поверх той же SSH-сессии: раз сессии нет,
        // держать её бессмысленно — иначе следующее подключение к тому же
        // хосту получит из кеша мёртвый канал.
        let mut sftp = self.sftp.lock().await;
        sftp.remove(&id);
        // Root-каналы этой сессии умирают вместе с ней.
        for child in self.forget_root_children(id).await {
            sftp.remove(&child);
        }
    }

    /// Убрать связи root-каналов сессии `parent`, вернуть их id.
    async fn forget_root_children(&self, parent: Uuid) -> Vec<Uuid> {
        let mut parents = self.root_parents.lock().await;
        let children: Vec<Uuid> = parents
            .iter()
            .filter(|(_, p)| **p == parent)
            .map(|(child, _)| *child)
            .collect();
        for child in &children {
            parents.remove(child);
        }
        children
    }

    /// Положить канал с файлами root, открытый поверх сессии `parent`.
    pub async fn put_root_sftp(&self, parent: Uuid, id: Uuid, sftp: Arc<SftpSession>) {
        self.root_parents.lock().await.insert(id, parent);
        self.sftp.lock().await.insert(id, sftp);
    }

    /// Хост, к которому относится сессия или root-канал поверх неё.
    pub async fn host_of(&self, id: Uuid) -> Option<i64> {
        let session = self
            .root_parents
            .lock()
            .await
            .get(&id)
            .copied()
            .unwrap_or(id);
        self.sessions.read().await.get(&session).map(|h| h.host_id)
    }

    /// Это канал с файлами root, а не обычная сессия.
    pub async fn is_root(&self, id: Uuid) -> bool {
        self.root_parents.lock().await.contains_key(&id)
    }

    /// Взять уже открытую SFTP-подсистему сессии, если она есть.
    pub async fn get_sftp(&self, id: Uuid) -> Option<Arc<SftpSession>> {
        self.sftp.lock().await.get(&id).cloned()
    }

    /// Положить открытую SFTP-подсистему в кеш.
    ///
    /// Если параллельный вызов успел положить свою — возвращаем ту, что уже
    /// в кеше, а свою отдаём вызывающему на выброс. Так оба вызова работают
    /// с одной подсистемой, и лишний канал не остаётся висеть незамеченным.
    pub async fn put_sftp(&self, id: Uuid, sftp: Arc<SftpSession>) -> Arc<SftpSession> {
        let mut guard = self.sftp.lock().await;
        guard.entry(id).or_insert(sftp).clone()
    }

    /// Убрать SFTP-подсистему из кеша (например, после ошибки транспорта).
    pub async fn drop_sftp(&self, id: Uuid) -> Option<Arc<SftpSession>> {
        self.root_parents.lock().await.remove(&id);
        self.sftp.lock().await.remove(&id)
    }

    /// Запомнить, чем вошли на целевой сервер сессии.
    pub async fn set_login(&self, id: Uuid, login: super::login_method::LoginMethod) {
        if let Some(h) = self.sessions.write().await.get_mut(&id) {
            h.login = Some(login);
        }
    }

    /// Чем вошла сессия; `None` — сессии нет или вход не завершён.
    pub async fn login_of(&self, id: Uuid) -> Option<super::login_method::LoginMethod> {
        self.sessions.read().await.get(&id).and_then(|h| h.login)
    }

    pub async fn set_status(&self, id: Uuid, status: SessionStatus) {
        if let Some(h) = self.sessions.write().await.get_mut(&id) {
            h.status = status;
        }
    }

    pub async fn send_cmd(&self, id: Uuid, cmd: super::session::SessionCmd) -> Result<(), String> {
        // Отправитель берём копией и замок отпускаем до отправки: если очередь
        // этой сессии полна, ждать должна только она, а не все вкладки разом.
        let cmd_tx = self
            .sessions
            .read()
            .await
            .get(&id)
            .map(|handle| handle.cmd_tx.clone())
            .ok_or_else(|| format!("session {id} not found"))?;
        cmd_tx
            .send(cmd)
            .await
            .map_err(|e| format!("session channel closed: {e}"))
    }

    /// Зарегистрировать ожидающий host-key prompt. Возвращает Err если для
    /// этой сессии уже есть незакрытый prompt.
    pub async fn register_prompt(
        &self,
        id: Uuid,
        prompt: PendingHostKeyPrompt,
    ) -> Result<(), String> {
        let mut guard = self.pending_prompts.lock().await;
        if guard.contains_key(&id) {
            return Err(format!("session {id} already has pending host-key prompt"));
        }
        guard.insert(id, prompt);
        Ok(())
    }

    /// Зарегистрировать ожидание ответа на запрос аутентификации.
    pub async fn register_auth_prompt(
        &self,
        id: Uuid,
        prompt: PendingAuthPrompt,
    ) -> Result<(), String> {
        let mut guard = self.pending_auth.lock().await;
        if guard.contains_key(&id) {
            return Err(format!("session {id} already waits for an auth response"));
        }
        guard.insert(id, prompt);
        Ok(())
    }

    pub async fn take_auth_prompt(&self, id: Uuid) -> Option<PendingAuthPrompt> {
        self.pending_auth.lock().await.remove(&id)
    }

    /// Ответить «нет» на ждущие вопросы о ключе сервера и о коде входа.
    ///
    /// Нужно тому, кто закрывает своё соединение, пока оно ещё входит: команда
    /// `Disconnect` лежит в очереди сессии, которую никто не читает, пока
    /// вход ждёт человека, и окно с вопросом осталось бы висеть.
    pub async fn cancel_prompts(&self, id: Uuid) {
        if let Some(prompt) = self.take_prompt(id).await {
            let _ = prompt.responder.send(false);
        }
        if let Some(auth) = self.take_auth_prompt(id).await {
            let _ = auth.responder.send(None);
        }
    }

    /// Извлечь pending prompt для отправки решения (accept/reject).
    pub async fn take_prompt(&self, id: Uuid) -> Option<PendingHostKeyPrompt> {
        self.pending_prompts.lock().await.remove(&id)
    }

    /// Ответить на вопрос о ключе: номер вопроса сверяется, `decide` решает
    /// (например, записывает ключ в базу), вопрос снимается и ответ уходит —
    /// всё под одним замком очереди. `decide` получает копию данных вопроса.
    /// Ошибка `decide` оставляет вопрос ждать: человек повторит или откажется.
    ///
    /// `Ok(false)` — вопроса с таким номером не ждёт ответа (другой номер или
    /// уже снят); запрос при этом остаётся как был.
    pub async fn answer_prompt<E, F, Fut>(
        &self,
        id: Uuid,
        prompt_id: Uuid,
        decide: F,
    ) -> Result<bool, E>
    where
        F: FnOnce(PromptData) -> Fut,
        Fut: std::future::Future<Output = Result<bool, E>>,
    {
        let mut guard = self.pending_prompts.lock().await;
        let Some(prompt) = guard.get(&id).filter(|p| p.prompt_id == prompt_id) else {
            return Ok(false);
        };
        let data = PromptData {
            hostname: prompt.hostname.clone(),
            key_type: prompt.key_type.clone(),
            fingerprint: prompt.fingerprint.clone(),
        };
        let accepted = decide(data).await?;
        if let Some(prompt) = guard.remove(&id) {
            if prompt.responder.send(accepted).is_err() {
                tracing::warn!(target: "ssh.tofu", "responder dropped before the answer reached handler");
            }
        }
        Ok(true)
    }

    /// Одна сессия по номеру, в том числе соединение только для файлов (его
    /// `snapshot` не показывает). Для тех, кто открыл своё соединение.
    pub async fn lookup(&self, id: Uuid) -> Option<SessionInfo> {
        self.sessions.read().await.get(&id).map(|h| SessionInfo {
            status: h.status,
            address: h.address.clone(),
            user: h.user.clone(),
        })
    }

    pub async fn snapshot(&self) -> Vec<SessionSnapshot> {
        self.sessions
            .read()
            .await
            .iter()
            // Соединения экрана SFTP — не вкладки: после перезагрузки окна
            // восстанавливать их терминалом нельзя.
            .filter(|(_, h)| !h.files_only)
            .map(|(id, h)| SessionSnapshot {
                session_id: *id,
                host_id: h.host_id,
                status: h.status,
                background: h.background,
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub status: SessionStatus,
    pub address: String,
    pub user: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub session_id: Uuid,
    pub host_id: i64,
    pub status: SessionStatus,
    /// Окну не нужно: вкладки у такого соединения нет.
    #[serde(skip)]
    pub background: bool,
}

#[cfg(test)]
mod root_tests {
    use super::*;
    use crate::ssh::session::SessionStatus;

    async fn with_session(host_id: i64) -> (SshManager, Uuid) {
        let manager = SshManager::new();
        let id = Uuid::new_v4();
        let (cmd_tx, _rx) = tokio::sync::mpsc::channel(1);
        manager
            .insert(
                id,
                SessionHandle {
                    host_id,
                    files_only: true,
                    background: false,
                    status: SessionStatus::Connected,
                    address: "h.example:22".into(),
                    user: "u".into(),
                    login: None,
                    cmd_tx,
                },
            )
            .await;
        (manager, id)
    }

    /// Root-канал относится к хосту своей сессии и уходит вместе с ней
    /// (ревью 2026-12-04, R1).
    #[tokio::test]
    async fn a_root_channel_belongs_to_its_session_and_dies_with_it() {
        let (manager, parent) = with_session(7).await;
        let root = Uuid::new_v4();
        manager.root_parents.lock().await.insert(root, parent);

        assert_eq!(manager.host_of(root).await, Some(7));
        assert_eq!(manager.host_of(parent).await, Some(7));
        assert!(manager.is_root(root).await);
        assert!(!manager.is_root(parent).await);

        manager.remove(parent).await;
        assert!(
            !manager.is_root(root).await,
            "связь root-канала пережила сессию"
        );
        assert_eq!(manager.host_of(root).await, None);
    }
}
