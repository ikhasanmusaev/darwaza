use crate::db::models::{Host, Identity};
use crate::keyring_store::kinds;
use crate::known_hosts::{self, KnownHost};
use crate::master::MasterKeyring;
use crate::ssh::login_method::{login_method, First, LoginMethod, Outcome};
use crate::ssh::manager::{PendingHostKeyPrompt, SessionSnapshot};
use crate::ssh::session::{CloseReason, SessionCmd, SessionEvent, SessionHandle, SessionStatus};
use crate::AppState;
use russh::client::{self, Handle};
use russh::keys::ssh_key::HashAlg;
use russh::keys::agent::AgentIdentity;
use russh::keys::{load_secret_key, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, ChannelOpenFailure};
use serde::Serialize;
use sqlx::SqlitePool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::{mpsc, oneshot};
use tracing::{error, info, warn};
use uuid::Uuid;

// Списки колонок перечислены руками, потому что `SELECT *` вернул бы и
// служебные поля синхронизации, которых в модели нет. Цена этого решения —
// список обязан ходить в ногу со структурой: забытая колонка не ломает
// сборку, она ломает подключение в рантайме. Ровно так и случилось с
// `agent_access` (см. тест ниже).
const HOST_FIELDS: &str = "id, group_id, name, hostname, port, username, identity_id, \
    auth_method, color, icon, jump_host_id, forward_agent, agent_access, agent_sudo_read, \
    agent_notes, keep_alive_interval, description, record_mode, last_connected_at, os_id, avatar, created_at, updated_at";

const IDENTITY_FIELDS: &str = "id, label, kind, key_path, keyring_ref, has_passphrase, \
    has_totp, public_key, created_at, updated_at";

const SESSION_STATUS_EVENT: &str = "session:status";
const SESSION_DATA_EVENT: &str = "session:data";
/// Текущая папка терминала по OSC 7 (#133).
const SESSION_CWD_EVENT: &str = "session:cwd";
const SESSION_CLOSED_EVENT: &str = "session:closed";
/// Запись сессии началась или кончилась (кнопкой, автозаписью или вместе с сессией).
const RECORDING_EVENT: &str = "recording://changed";
const SESSION_HOST_KEY_PROMPT_EVENT: &str = "session:host_key_prompt";
const SESSION_AUTH_PROMPT_EVENT: &str = "session:auth_prompt";

/// Ошибка наружу уходит кодом, причина — в журнал (#177).
fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("ssh", e)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectResponse {
    pub session_id: Uuid,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostKeyPromptPayload {
    pub session_id: Uuid,
    /// Номер самого вопроса: в цепочке через промежуточный хост номер сессии
    /// один на все звенья, а ответ должен попасть в тот вопрос, что на экране.
    pub prompt_id: Uuid,
    pub hostname: String,
    pub key_type: String,
    pub fingerprint: String,
    pub kind: HostKeyPromptKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_fingerprint: Option<String>,
    /// Этот самый ключ человек уже убирал на этом устройстве (вопрос «новый
    /// сервер»): окну стоит сказать об этом, а не показывать спокойный вопрос.
    pub previously_forgotten: bool,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostKeyPromptKind {
    New,
    Changed,
}

/// russh client::Handler. Хранит контекст сессии для TOFU.
struct ClientHandler {
    session_id: Uuid,
    hostname: String,
    db: SqlitePool,
    app: AppHandle,
    manager: crate::ssh::SshManager,
    forwards: crate::forwarding::ForwardManager,
    allowed: AllowedChannels,
}

/// Какие каналы сервер вправе открывать к нам сам.
///
/// Решаем мы, а не библиотека: обработчик она вызывает для любого сервера
/// цепочки, просили мы его об этом или нет.
struct AllowedChannels {
    /// Промежуточным серверам нельзя ничего: они только передают поток дальше.
    is_target: bool,
    /// Запрашивали ли мы проброс агента.
    agent_requested: Arc<AtomicBool>,
}

impl AllowedChannels {
    fn agent(&self) -> bool {
        self.is_target && self.agent_requested.load(Ordering::SeqCst)
    }

    /// Соединения с проброшенного порта. Есть ли для порта правило, проверяет
    /// рантайм пробросов; номер подключения у всей цепочки один, поэтому
    /// промежуточный сервер он от целевого не отличит.
    fn forwarded_port(&self) -> bool {
        self.is_target
    }
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    /// Чем договорились с сервером. Иначе не узнать, был ли обмен ключами
    /// постквантовым. Зовётся и при каждом повторном обмене.
    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        // У этих шифров проверка целостности своя: названный MAC не используется.
        let cipher = names.client_cipher.as_ref();
        let mac = if cipher.contains("poly1305") || cipher.contains("gcm") {
            "внутри шифра"
        } else {
            names.client_mac.as_ref()
        };
        info!(
            target: "ssh",
            "session {}: обмен ключами {}, шифр {cipher}, MAC {mac}",
            self.session_id,
            names.kex.as_ref(),
        );
        Ok(())
    }

    /// Соединение, пришедшее на проброшенный порт сервера (#130a).
    ///
    /// Здесь только передаём канал в рантайм пробросов: он знает, на какой
    /// локальный адрес его тянуть. Ошибку не поднимаем наверх — оборванный
    /// проброс не повод ронять всю SSH-сессию.
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let forwards = self.forwards.clone();
        let session_id = self.session_id;
        let address = connected_address.to_string();
        if !self.allowed.forwarded_port() {
            warn!(
                target: "forward",
                "session {session_id}: промежуточный сервер {} открыл канал на {address}:{connected_port} — отказано",
                self.hostname
            );
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        tokio::spawn(async move {
            if let Err(e) = forwards
                .serve_remote_connection(session_id, connected_port, channel, reply)
                .await
            {
                warn!(
                    target: "forward",
                    "session {session_id}: соединение с {address}:{connected_port} не обслужено: {e}"
                );
            }
        });
        Ok(())
    }

    /// Сервер просит доступ к нашему агенту по проброшенному каналу (#150a).
    ///
    /// Проксируем канал на локальный сокет агента. Ключи при этом остаются
    /// у агента: наружу уходят только подписи, как и при обычной работе.
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let session_id = self.session_id;
        if !self.allowed.agent() {
            warn!(
                target: "ssh.agent",
                "session {session_id}: {} просит агента без нашего запроса — отказано", self.hostname
            );
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        // Нет агента — отказываем сразу: иначе удалённый `ssh` или `git` ждали
        // бы его ответа до тайм-аута.
        let Some(sock) = agent_socket_path() else {
            warn!(
                target: "ssh.agent",
                "session {session_id}: сервер запросил агента, но SSH_AUTH_SOCK не задан"
            );
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        };

        tokio::spawn(async move {
            match open_agent_stream(&sock).await {
                Ok(mut agent) => {
                    reply.accept().await;
                    let mut stream = channel.into_stream();
                    if let Err(e) = tokio::io::copy_bidirectional(&mut agent, &mut stream).await {
                        warn!(target: "ssh.agent", "session {session_id}: обмен с агентом прерван: {e}");
                    }
                }
                Err(e) => {
                    warn!(target: "ssh.agent", "session {session_id}: не удалось открыть сокет агента: {e}");
                    reply.reject(ChannelOpenFailure::ConnectFailed).await;
                }
            }
        });
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Сертификатов мы не предлагаем, и прислать его сервер не может. Прислал —
        // отказ: проверить, кто его выдал, нечем.
        let PublicKeyOrCertificate::PublicKey {
            key: server_public_key,
            ..
        } = server_key
        else {
            warn!(target: "ssh.tofu", "session {}: сервер прислал сертификат вместо ключа — отказано", self.session_id);
            return Ok(false);
        };
        let fingerprint = server_public_key.fingerprint(HashAlg::Sha256).to_string();
        let key_type = server_public_key.algorithm().as_str().to_string();

        // Сверяем со всеми принятыми ключами хоста, а не только того же типа:
        // иначе посредник с ключом другого алгоритма выглядел бы «новым хостом».
        let verdict = known_hosts::verdict(&self.db, &self.hostname, &key_type, &fingerprint)
            .await
            .map_err(|e| {
                error!(target: "ssh.tofu", "DB lookup failed: {e}");
                russh::Error::Inconsistent
            })?;

        match verdict {
            known_hosts::Verdict::Known => {
                info!(target: "ssh.tofu", "session {}: known host key matches", self.session_id);
                crate::traces::note_server_key(self.session_id, format!("{key_type} {fingerprint}"));
                Ok(true)
            }
            other => {
                let (kind, previous, previously_forgotten) = match other {
                    known_hosts::Verdict::Changed {
                        previous,
                        forgotten,
                    } => (HostKeyPromptKind::Changed, Some(previous), forgotten),
                    known_hosts::Verdict::New { forgotten } => {
                        (HostKeyPromptKind::New, None, forgotten)
                    }
                    known_hosts::Verdict::Known => (HostKeyPromptKind::New, None, false),
                };
                info!(target: "ssh.tofu", "session {}: TOFU prompt needed, kind={:?}", self.session_id, kind);

                let (key_type_note, fingerprint_note) = (key_type.clone(), fingerprint.clone());
                let (tx, rx) = oneshot::channel();
                let prompt_id = Uuid::new_v4();
                let prompt = PendingHostKeyPrompt {
                    prompt_id,
                    hostname: self.hostname.clone(),
                    key_type: key_type.clone(),
                    fingerprint: fingerprint.clone(),
                    responder: tx,
                };

                if let Err(e) = self.manager.register_prompt(self.session_id, prompt).await {
                    error!(target: "ssh.tofu", "register_prompt failed: {e}");
                    return Ok(false);
                }
                info!(target: "ssh.tofu", "session {}: prompt registered, emitting event", self.session_id);

                let payload = HostKeyPromptPayload {
                    session_id: self.session_id,
                    prompt_id,
                    hostname: self.hostname.clone(),
                    key_type,
                    fingerprint,
                    kind,
                    previous_fingerprint: previous,
                    previously_forgotten,
                };
                crate::attention::needs_decision(&self.app).await;
                if let Err(e) = self.app.emit(SESSION_HOST_KEY_PROMPT_EVENT, &payload) {
                    error!(target: "ssh.tofu", "emit host_key_prompt failed: {e}");
                    return Ok(false);
                }
                info!(target: "ssh.tofu", "session {}: event emitted, waiting for user response", self.session_id);

                match rx.await {
                    Ok(accepted) => {
                        info!(target: "ssh.tofu", "session {}: user responded accepted={}", self.session_id, accepted);
                        if accepted {
                            crate::traces::note_server_key(
                                self.session_id,
                                format!("{key_type_note} {fingerprint_note}"),
                            );
                        }
                        Ok(accepted)
                    }
                    Err(_) => {
                        warn!(target: "ssh.tofu", "session {}: prompt responder dropped", self.session_id);
                        Ok(false)
                    }
                }
            }
        }
    }
}

/// Хост, как его надо подключать: пробелы по краям адреса и имени
/// пользователя убраны. Запись могла быть сохранена старой версией или
/// импортирована с пробелом (« 1.1.1.1» давало `root@ 1.1.1.1`).
fn trimmed(mut host: Host) -> Host {
    host.hostname = host.hostname.trim().to_string();
    host.username = host.username.trim().to_string();
    host.name = host.name.trim().to_string();
    host
}

async fn load_host(pool: &SqlitePool, host_id: i64) -> Result<Host, String> {
    let sql = format!("SELECT {HOST_FIELDS} FROM hosts WHERE id = ?1");
    sqlx::query_as::<_, Host>(&sql)
        .bind(host_id)
        .fetch_optional(pool)
        .await
        .map_err(map_err)?
        .map(trimmed)
        .ok_or_else(|| crate::errors::not_found("ssh", "хост", host_id))
}

async fn load_identity(pool: &SqlitePool, identity_id: i64) -> Result<Identity, String> {
    let sql = format!("SELECT {IDENTITY_FIELDS} FROM identities WHERE id = ?1");
    sqlx::query_as::<_, Identity>(&sql)
        .bind(identity_id)
        .fetch_optional(pool)
        .await
        .map_err(map_err)?
        .ok_or_else(|| crate::errors::not_found("ssh", "идентификация", identity_id))
}

fn emit_status(app: &AppHandle, session_id: Uuid, status: SessionStatus, error: Option<String>) {
    emit_status_with(app, session_id, status, error, None);
}

fn emit_status_with(
    app: &AppHandle,
    session_id: Uuid,
    status: SessionStatus,
    error: Option<String>,
    reason: Option<CloseReason>,
) {
    let payload = SessionEvent::Status {
        session_id,
        status,
        error,
        reason,
    };
    if let Err(e) = app.emit(SESSION_STATUS_EVENT, &payload) {
        error!(target: "ssh", "emit status failed: {e}");
    }
}

fn emit_data(app: &AppHandle, session_id: Uuid, chunk: Vec<u8>) {
    let payload = SessionEvent::Data { session_id, chunk };
    if let Err(e) = app.emit(SESSION_DATA_EVENT, &payload) {
        error!(target: "ssh", "emit data failed: {e}");
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionCwd<'a> {
    session_id: Uuid,
    path: &'a str,
}

fn emit_cwd(app: &AppHandle, session_id: Uuid, path: &str) {
    if let Err(e) = app.emit(SESSION_CWD_EVENT, &SessionCwd { session_id, path }) {
        error!(target: "ssh", "emit cwd failed: {e}");
    }
}

fn emit_closed(app: &AppHandle, session_id: Uuid, exit_code: Option<u32>) {
    let payload = SessionEvent::Closed {
        session_id,
        exit_code,
    };
    if let Err(e) = app.emit(SESSION_CLOSED_EVENT, &payload) {
        error!(target: "ssh", "emit closed failed: {e}");
    }
}

enum AuthMaterial {
    Password(String),
    PrivateKey {
        path: String,
        passphrase: Option<String>,
    },
    /// Аутентификация через ssh-agent (#150).
    ///
    /// Секрета у нас нет и быть не должно: приватный ключ не покидает агента,
    /// подпись делает он сам. Если у identity записан публичный ключ — берём
    /// из агента только его, иначе перебираем все предложенные.
    Agent {
        public_key: Option<String>,
    },
}

async fn resolve_auth(
    host: &Host,
    pool: &SqlitePool,
    master: &MasterKeyring,
) -> Result<AuthMaterial, String> {
    match host.auth_method.as_str() {
        "password" => {
            let identity_id = host
                .identity_id
                .ok_or_else(|| "host has no identity for password auth".to_string())?;
            let password = crate::secrets::get(pool, master, kinds::PASSWORD, identity_id)
                .await?
                .ok_or_else(|| {
                    crate::errors::not_found_secret(
                        "ssh",
                        "пароль",
                        identity_id,
                        crate::errors::codes::SSH_NO_PASSWORD,
                    )
                })?;
            Ok(AuthMaterial::Password(password))
        }
        "publickey" => {
            let identity_id = host
                .identity_id
                .ok_or_else(|| "host has no identity for publickey auth".to_string())?;
            let identity = load_identity(pool, identity_id).await?;
            let path = identity.key_path.ok_or_else(|| {
                crate::errors::invalid(
                    "ssh",
                    format!("identity {identity_id} без key_path"),
                    crate::errors::codes::SSH_NO_KEY_PATH,
                )
            })?;
            let passphrase = if identity.has_passphrase {
                let stored =
                    crate::secrets::get(pool, master, kinds::PASSPHRASE, identity_id).await?;
                if stored.is_none() {
                    return Err(crate::errors::not_found_secret(
                        "ssh",
                        "ключевая фраза",
                        identity_id,
                        crate::errors::codes::SSH_NO_PASSPHRASE,
                    ));
                }
                stored
            } else {
                None
            };
            Ok(AuthMaterial::PrivateKey { path, passphrase })
        }
        "agent" => {
            // identity необязательна: без неё просто перебираем всё, что
            // предлагает агент.
            let public_key = match host.identity_id {
                Some(id) => load_identity(pool, id).await?.public_key,
                None => None,
            };
            Ok(AuthMaterial::Agent { public_key })
        }
        other => Err(crate::errors::opaque(
            "ssh",
            format!("неизвестный auth_method '{other}'"),
        )),
    }
}

fn host_address_label(host: &Host) -> String {
    format!("{}:{}", host.hostname, host.port)
}

/// Предел длины цепочки jump-хостов (#151).
///
/// Ограничение не техническое, а защитное: каждый лишний хоп — это ещё одно
/// TCP-соединение и ещё одно рукопожатие, а цепочки длиннее пары хостов на
/// практике означают ошибку в конфигурации, а не замысел.
const MAX_JUMP_DEPTH: usize = 8;

/// Собрать цепочку подключения по `jump_host_id`.
///
/// Возвращает хосты в порядке подключения: от самого дальнего jump-хоста
/// к целевому (целевой — всегда последний). Без jump-хостов вернёт цепочку
/// из одного элемента, то есть обычное прямое подключение.
async fn build_jump_chain(pool: &SqlitePool, target: Host) -> Result<Vec<Host>, String> {
    let mut visited = vec![target.id];
    let mut chain = vec![target];

    while let Some(jump_id) = chain.last().and_then(|h| h.jump_host_id) {
        // Цикл (A → B → A) иначе увёл бы обход в бесконечность.
        if visited.contains(&jump_id) {
            return Err(crate::errors::invalid(
                "ssh",
                format!("цикл в цепочке jump-хостов: host {jump_id} повторяется"),
                crate::errors::codes::SSH_JUMP_LOOP,
            ));
        }
        if chain.len() >= MAX_JUMP_DEPTH {
            return Err(crate::errors::invalid(
                "ssh",
                format!("цепочка jump-хостов длиннее {MAX_JUMP_DEPTH}"),
                crate::errors::codes::SSH_JUMP_TOO_DEEP,
            ));
        }
        let jump = load_host(pool, jump_id).await?;
        visited.push(jump_id);
        chain.push(jump);
    }

    chain.reverse();
    Ok(chain)
}

/// Канал агента OpenSSH для Windows (служба `ssh-agent`).
#[cfg(windows)]
const WINDOWS_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Где слушает ssh-agent.
///
/// На unix — только `SSH_AUTH_SOCK`. На Windows агент OpenSSH слушает
/// именованный канал, и переменную обычно никто не задаёт; а если её выставил
/// Git Bash, там unix-путь msys, который нам не открыть, — такой пропускаем.
fn agent_socket_path() -> Option<String> {
    let env = std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|v| !v.is_empty());
    #[cfg(windows)]
    {
        Some(
            env.filter(|v| v.starts_with(r"\\.\pipe\"))
                .unwrap_or_else(|| WINDOWS_AGENT_PIPE.to_string()),
        )
    }
    #[cfg(not(windows))]
    {
        env
    }
}

#[cfg(unix)]
type AgentIo = tokio::net::UnixStream;
#[cfg(windows)]
type AgentIo = tokio::net::windows::named_pipe::NamedPipeClient;

/// Открывает соединение с агентом: unix-сокет или именованный канал Windows.
///
/// Тип конкретный, не `Box<dyn AgentStream>`: с трейт-объектом rustc не может
/// доказать `Send` для future сессии целиком.
async fn open_agent_stream(path: &str) -> std::io::Result<AgentIo> {
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(path).await
    }
    #[cfg(windows)]
    {
        tokio::net::windows::named_pipe::ClientOptions::new().open(path)
    }
}

/// Отвечает ли агент: можно ли открыть его сокет (канал) прямо сейчас.
///
/// «Файл есть» не годится: агент мог завершиться, оставив сокет и переменную.
/// Проброс такого сокета оставил бы удалённый `ssh` ждать до тайм-аута.
async fn agent_reachable(path: &str) -> bool {
    open_agent_stream(path).await.is_ok()
}

/// Сообщение о недоступном агенте. Без имён переменных и путей: на Linux и
/// macOS агент ищется через `SSH_AUTH_SOCK`, на Windows — в именованном
/// канале OpenSSH, и подсказка про одну из схем на другой системе путает.
fn agent_connect_error(e: &dyn std::fmt::Display) -> String {
    format!(
        "не удалось подключиться к ssh-agent: {e}. \
         Проверьте, что агент ssh вашей системы запущен"
    )
}

/// Аутентификация через ssh-agent (#150).
///
/// Приватный ключ агент не отдаёт — он сам подписывает challenge, поэтому
/// `AgentClient` выступает как `Signer`. Ключи перебираем по очереди: сервер
/// может принимать не первый из предложенных.
async fn authenticate_via_agent(
    session: &mut Handle<ClientHandler>,
    host: &Host,
    wanted_public_key: Option<&str>,
) -> Result<bool, String> {
    let sock = agent_socket_path().ok_or_else(|| {
        "ssh-agent не найден: проверьте, что агент ssh вашей системы запущен".to_string()
    })?;
    let stream = open_agent_stream(&sock)
        .await
        .map_err(|e| agent_connect_error(&e))?;
    let mut agent = russh::keys::agent::client::AgentClient::connect(stream);

    let identities = agent
        .request_identities()
        .await
        .map_err(|e| format!("ssh-agent не отдал список ключей: {e}"))?;

    if identities.is_empty() {
        return Err("в ssh-agent нет ни одного ключа (добавьте через `ssh-add`)".to_string());
    }

    // Если у identity записан конкретный публичный ключ — работаем только с ним.
    let candidates: Vec<_> = match wanted_public_key {
        Some(wanted) => {
            let parsed = russh::keys::ssh_key::PublicKey::from_openssh(wanted.trim())
                .map_err(|e| format!("не удалось разобрать публичный ключ identity: {e}"))?;
            let matched: Vec<_> = identities
                .into_iter()
                .filter(|k| k.public_key().key_data() == parsed.key_data())
                .collect();
            if matched.is_empty() {
                return Err(
                    "ключ, указанный в identity, не найден в ssh-agent (добавьте его через `ssh-add`)"
                        .to_string(),
                );
            }
            matched
        }
        None => identities,
    };

    let rsa_hash = session
        .best_supported_rsa_hash()
        .await
        .map_err(|e| format!("rsa hash negotiation failed: {e}"))?
        .flatten();

    for key in candidates {
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let user = host.username.clone();
        let result = match key {
            AgentIdentity::PublicKey { key, .. } => {
                session
                    .authenticate_publickey_with(user, key, rsa_hash, &mut agent)
                    .await
            }
            AgentIdentity::Certificate { certificate, .. } => {
                session
                    .authenticate_certificate_with(user, certificate, rsa_hash, &mut agent)
                    .await
            }
        }
        .map_err(|e| format!("ssh-agent auth failed: {e}"))?;
        if result.success() {
            info!(target: "ssh.agent", "принят ключ из агента {fingerprint}");
            return Ok(true);
        }
        info!(target: "ssh.agent", "сервер отклонил ключ {fingerprint}, пробуем следующий");
    }

    Ok(false)
}

/// Payload запроса кода, уходящий в UI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPromptPayload {
    pub session_id: Uuid,
    pub hostname: String,
    /// Заголовок от сервера (может быть пустым).
    pub name: String,
    /// Пояснение от сервера (может быть пустым).
    pub instructions: String,
    pub prompts: Vec<AuthPromptField>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPromptField {
    pub prompt: String,
    /// `false` — ввод скрывать (пароль, а не код).
    pub echo: bool,
}

/// Интерактивная аутентификация: цикл «вопрос сервера → ответ человека» (#153).
///
/// Сервер может задать сколько угодно наборов вопросов, в том числе пустых
/// (так реализуют «нажмите подтверждение в приложении»), поэтому это цикл,
/// а не один обмен.
async fn authenticate_keyboard_interactive(
    session: &mut Handle<ClientHandler>,
    host: &Host,
    app: &AppHandle,
    manager: &crate::ssh::SshManager,
    session_id: Uuid,
) -> Result<bool, String> {
    use russh::client::KeyboardInteractiveAuthResponse as Resp;

    // Ограничение на число раундов: сервер, зациклившийся на запросах, иначе
    // держал бы пользователя в диалоге бесконечно.
    const MAX_ROUNDS: usize = 10;

    let mut response = session
        .authenticate_keyboard_interactive_start(host.username.clone(), None)
        .await
        .map_err(|e| format!("keyboard-interactive start failed: {e}"))?;

    for _ in 0..MAX_ROUNDS {
        match response {
            Resp::Success => return Ok(true),
            Resp::Failure { .. } => return Ok(false),
            Resp::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                // Пустой набор вопросов отвечаем пустым списком, не дёргая
                // пользователя: сервер так подтверждает промежуточный шаг.
                let answers = if prompts.is_empty() {
                    Vec::new()
                } else {
                    request_answers_from_user(
                        app,
                        manager,
                        session_id,
                        host,
                        name,
                        instructions,
                        &prompts,
                    )
                    .await?
                };

                response = session
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .map_err(|e| format!("keyboard-interactive respond failed: {e}"))?;
            }
        }
    }

    Err(crate::errors::invalid(
        "ssh",
        format!("сервер запросил больше {MAX_ROUNDS} раундов интерактивной аутентификации"),
        crate::errors::codes::SSH_TOO_MANY_ROUNDS,
    ))
}

/// Спросить у пользователя ответы и дождаться их.
async fn request_answers_from_user(
    app: &AppHandle,
    manager: &crate::ssh::SshManager,
    session_id: Uuid,
    host: &Host,
    name: String,
    instructions: String,
    prompts: &[russh::client::Prompt],
) -> Result<Vec<String>, String> {
    let (tx, rx) = oneshot::channel();
    manager
        .register_auth_prompt(
            session_id,
            crate::ssh::manager::PendingAuthPrompt { responder: tx },
        )
        .await?;

    let payload = AuthPromptPayload {
        session_id,
        hostname: host_address_label(host),
        name,
        instructions,
        prompts: prompts
            .iter()
            .map(|p| AuthPromptField {
                prompt: p.prompt.clone(),
                echo: p.echo,
            })
            .collect(),
    };
    crate::attention::needs_decision(app).await;
    app.emit(SESSION_AUTH_PROMPT_EVENT, &payload)
        .map_err(|e| format!("emit auth prompt failed: {e}"))?;

    match rx.await {
        Ok(Some(answers)) => Ok(answers),
        // Пользователь отменил ввод или сессия закрылась.
        Ok(None) => Err("ввод кода отменён".to_string()),
        Err(_) => Err("окно ввода кода закрылось раньше ответа".to_string()),
    }
}

/// Сколько байт вывода принимаем от одной команды.
///
/// Предел нужен не из экономии: команда вроде `cat` на большом файле или
/// `journalctl` без `-n` вернёт сотни мегабайт, и они пойдут в память, а
/// оттуда — в контекст агента. Полмегабайта хватает любому разумному выводу,
/// а обрезку мы честно отмечаем.
pub(crate) const EXEC_OUTPUT_LIMIT: usize = 512 * 1024;

/// Сколько ждать читающую команду.
///
/// Без предела `tail -f`, `journalctl -f` или зависшая на сетевой файловой
/// системе `ls` держат канал вечно: агент не получает ответа, а мы — не
/// освобождаем сессию. Ограничение по объёму вывода тут не спасает, потому
/// что молчащая команда ничего не печатает.
pub const EXEC_TIMEOUT_READ: std::time::Duration = std::time::Duration::from_secs(30);

/// Сколько ждать шаг подтверждённого плана (#213).
///
/// Те же 30 секунд обрывали `docker build`, миграцию базы и `apt upgrade` —
/// причём **посреди изменения**, оставляя сервер в наполовину изменённом
/// состоянии. Это худший исход из возможных: не «не сделали», а «сделали
/// половину и не сказали, какую».
///
/// Предел всё же есть: подтверждённый план не должен держать сессию вечно,
/// если шаг ушёл в бесконечный цикл или ждёт ввода, которого не будет.
pub const EXEC_TIMEOUT_LONG: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Выполнить одну команду в отдельном канале.
/// Обработчик здесь не важен: команда выполняется одинаково, кто бы ни принял
/// ключ сервера. Обобщение сделано ради проверки — иначе тест обязан был бы
/// собрать `ClientHandler`, которому нужен `AppHandle` целого приложения.
async fn run_exec<H: client::Handler>(
    session: &Handle<H>,
    command: &str,
    limit: crate::ssh::session::ExecLimit,
) -> Result<crate::ssh::session::ExecResult, String> {
    run_exec_in(session, command, None, limit).await
}

/// То же, но с данными на входе команды: отправляются сразу после запуска, затем
/// вход закрывается (`sh -s` читает до конца).
async fn run_exec_in<H: client::Handler>(
    session: &Handle<H>,
    command: &str,
    stdin: Option<&[u8]>,
    limit: crate::ssh::session::ExecLimit,
) -> Result<crate::ssh::session::ExecResult, String> {
    let mut channel = session
        .channel_open_session()
        .await
        .map_err(|e| format!("не удалось открыть канал: {e}"))?;

    // Без PTY намеренно: с ним программы включают раскраску и переносы под
    // ширину терминала, и вывод, предназначенный человеку, приходится потом
    // очищать от управляющих последовательностей.
    channel
        .exec(true, command)
        .await
        .map_err(|e| format!("не удалось запустить команду: {e}"))?;
    if let Some(bytes) = stdin {
        channel
            .data(bytes)
            .await
            .map_err(|e| format!("не удалось передать данные команде: {e}"))?;
        channel
            .eof()
            .await
            .map_err(|e| format!("не удалось закрыть вход команды: {e}"))?;
    }

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_code = None;
    let mut truncated = false;
    let deadline = tokio::time::Instant::now() + limit.duration();

    loop {
        // Ждём следующего куска, но не дольше оставшегося времени. Проверять
        // срок только между сообщениями бесполезно: молчащая команда не
        // присылает ничего и цикл просто стоит.
        let Ok(next) = tokio::time::timeout_at(deadline, channel.wait()).await else {
            let _ = channel.close().await;
            return match limit {
                crate::ssh::session::ExecLimit::Fail(d)
                | crate::ssh::session::ExecLimit::Step(d) => Err(crate::errors::invalid(
                    "ssh",
                    format!("команда не уложилась в {} с", d.as_secs()),
                    crate::errors::codes::SSH_COMMAND_TIMEOUT,
                )),
                // Наблюдение за выводом (#218): срок истёк — это и есть конец
                // наблюдения, а собранное и было целью.
                crate::ssh::session::ExecLimit::Collect(_) => Ok(crate::ssh::session::ExecResult {
                    stdout: String::from_utf8_lossy(&stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&stderr).into_owned(),
                    exit_code: None,
                    truncated,
                    stopped_by_time: true,
                }),
            };
        };
        let Some(msg) = next else { break };

        match msg {
            ChannelMsg::Data { data } => {
                if stdout.len() + data.len() > EXEC_OUTPUT_LIMIT {
                    let room = EXEC_OUTPUT_LIMIT.saturating_sub(stdout.len());
                    stdout.extend_from_slice(&data[..room]);
                    truncated = true;
                    // Предел достигнут: у читающей команды дочитывать до срока
                    // незачем, а команда, которую не слушают, только занимает
                    // канал. Шаг плана дочитывается: закрытие убило бы его
                    // посреди изменения.
                    if limit.closes_on_output_limit() {
                        let _ = channel.close().await;
                        break;
                    }
                } else {
                    stdout.extend_from_slice(&data);
                }
            }
            // ext == 1 — это stderr; других расширенных потоков в SSH нет.
            ChannelMsg::ExtendedData { data, ext: 1 } => {
                if stderr.len() + data.len() > EXEC_OUTPUT_LIMIT {
                    let room = EXEC_OUTPUT_LIMIT.saturating_sub(stderr.len());
                    stderr.extend_from_slice(&data[..room]);
                    truncated = true;
                    if limit.closes_on_output_limit() {
                        let _ = channel.close().await;
                        break;
                    }
                } else {
                    stderr.extend_from_slice(&data);
                }
            }
            ChannelMsg::ExitStatus { exit_status } => exit_code = Some(exit_status),
            // Только Close, НЕ Eof. Порядок в протоколе такой: данные → Eof →
            // ExitStatus → Close. Выход по Eof теряет код возврата, и агент
            // не отличит успешную команду от провалившейся — то есть пойдёт
            // дальше по плану после неудачного шага.
            ChannelMsg::Close => break,
            _ => {}
        }
    }

    Ok(crate::ssh::session::ExecResult {
        // from_utf8_lossy, а не строгий разбор: вывод команд бывает каким
        // угодно, и падать из-за одного неудачного байта в логе нельзя.
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code,
        truncated,
        stopped_by_time: false,
    })
}

/// Аутентификация на одном хопе. Вынесена отдельно, потому что при ProxyJump
/// шагов несколько и у каждого своя identity.
async fn authenticate_hop(
    session: &mut Handle<ClientHandler>,
    host: &Host,
    material: AuthMaterial,
    app: &AppHandle,
    manager: &crate::ssh::SshManager,
    session_id: Uuid,
) -> Result<LoginMethod, String> {
    // Первый метод — тот, что выбрал пользователь: пароль, ключ или агент.
    // Ровно как `ssh user@host`.
    let first = match &material {
        AuthMaterial::Password(_) => First::Password,
        AuthMaterial::PrivateKey { .. } => First::Key,
        AuthMaterial::Agent { .. } => First::Agent,
    };
    let result = match material {
        AuthMaterial::Password(password) => session
            .authenticate_password(host.username.clone(), password)
            .await
            .map_err(|e| format!("auth send failed: {e}"))?,
        AuthMaterial::PrivateKey { path, passphrase } => {
            let key_pair = load_secret_key(&path, passphrase.as_deref())
                .map_err(|e| format!("load private key '{path}' failed: {e}"))?;
            let rsa_hash = session
                .best_supported_rsa_hash()
                .await
                .map_err(|e| format!("rsa hash negotiation failed: {e}"))?
                .flatten();
            session
                .authenticate_publickey(
                    host.username.clone(),
                    PrivateKeyWithHashAlg::new(Arc::new(key_pair), rsa_hash),
                )
                .await
                .map_err(|e| format!("auth send failed: {e}"))?
        }
        AuthMaterial::Agent { public_key } => {
            authenticate_via_agent_checked(session, host, public_key.as_deref()).await?;
            return Ok(LoginMethod::Agent);
        }
    };

    // Дальше — как в самом OpenSSH: если сервер говорит «этого мало, отвечай
    // на вопросы», отвечаем. Пользователь этот метод не выбирает и знать о нём
    // не обязан: так настроен сервер, а не наш клиент.
    //
    // Сюда попадают обе типовые ситуации: ключ принят частично и сервер ждёт
    // ещё чего-то, либо основной метод отклонён, но остался интерактивный.
    let (outcome, answered) = match result {
        russh::client::AuthResult::Success => (Outcome::Accepted, false),
        russh::client::AuthResult::Failure {
            remaining_methods,
            partial_success,
        } => {
            let outcome = if partial_success {
                Outcome::Partial
            } else {
                Outcome::Rejected
            };
            let can_ask = remaining_methods
                .iter()
                .any(|m| matches!(m, russh::MethodKind::KeyboardInteractive));
            let answered = can_ask
                && authenticate_keyboard_interactive(session, host, app, manager, session_id)
                    .await?;
            (outcome, answered)
        }
    };

    if let Some(method) = login_method(first, outcome, answered) {
        return Ok(method);
    }
    Err(crate::errors::invalid(
        "ssh",
        format!(
            "аутентификация отклонена для {}@{}",
            host.username,
            host_address_label(host)
        ),
        crate::errors::codes::SSH_AUTH_FAILED,
    ))
}

/// Аутентификация агентом с прежней проверкой результата.
async fn authenticate_via_agent_checked(
    session: &mut Handle<ClientHandler>,
    host: &Host,
    public_key: Option<&str>,
) -> Result<(), String> {
    if authenticate_via_agent(session, host, public_key).await? {
        Ok(())
    } else {
        Err(crate::errors::invalid(
            "ssh",
            format!(
                "аутентификация отклонена для {}@{}",
                host.username,
                host_address_label(host)
            ),
            crate::errors::codes::SSH_AUTH_FAILED,
        ))
    }
}

/// `by_user` — подключается человек; `false` — окно само (восстановление
/// вкладок), `None` — агент или сама программа, без вкладки. Нужно для «частых
/// серверов» (`hosts_popular`), времени последнего подключения и вопроса при
/// выходе.
#[tauri::command]
pub async fn ssh_connect(
    state: State<'_, AppState>,
    app: AppHandle,
    host_id: i64,
    by_user: Option<bool>,
) -> Result<ConnectResponse, String> {
    connect_session(state, app, host_id, false, by_user).await
}

/// Соединение только для файлов (экран SFTP): та же проверка ключа хоста и
/// вход, что у терминала, но без PTY и оболочки на сервере. Во вкладки не
/// попадает; закрывается обычным `ssh_disconnect`. `by_user` — как у
/// `ssh_connect`.
#[tauri::command]
pub async fn sftp_connect(
    state: State<'_, AppState>,
    app: AppHandle,
    host_id: i64,
    by_user: Option<bool>,
) -> Result<ConnectResponse, String> {
    connect_session(state, app, host_id, true, by_user).await
}

async fn connect_session(
    state: State<'_, AppState>,
    app: AppHandle,
    host_id: i64,
    files_only: bool,
    by_user: Option<bool>,
) -> Result<ConnectResponse, String> {
    let host = load_host(&state.db, host_id).await?;
    let auth_material = resolve_auth(&host, &state.db, &state.master).await?;
    let session_id = Uuid::new_v4();

    let (cmd_tx, cmd_rx) = mpsc::channel::<SessionCmd>(64);
    let handle = SessionHandle {
        host_id,
        files_only,
        background: by_user.is_none(),
        status: SessionStatus::Connecting,
        address: format!("{}:{}", host.hostname, host.port),
        user: host.username.clone(),
        login: None,
        cmd_tx,
    };
    state.ssh.insert(session_id, handle).await;

    let manager = state.ssh.clone();
    let forwards = state.forwards.clone();
    let master_clone = state.master.clone();
    let app_clone = app.clone();
    let db_clone = state.db.clone();

    // Connection log: record start
    let by_person = by_user.unwrap_or(false);
    let _ = crate::connection_log::start(&db_clone, host_id, session_id, by_person).await;

    tokio::spawn(async move {
        let result = run_session(
            SessionEnv {
                app: app_clone.clone(),
                manager: manager.clone(),
                forwards: forwards.clone(),
                db: db_clone.clone(),
                master: master_clone.clone(),
            },
            session_id,
            host,
            auth_material,
            cmd_rx,
            files_only,
        )
        .await;

        // Пробросы жили поверх этой сессии: без неё открывать каналы не через
        // что, а слушающий сокет остался бы висеть и занимать порт.
        forwards.stop_for_session(session_id).await;

        match &result {
            Ok(_) => {
                let _ = crate::connection_log::finish(&db_clone, session_id, "closed", None).await;
                emit_closed(&app_clone, session_id, result.unwrap());
            }
            Err(e) => {
                let _ =
                    crate::connection_log::finish(&db_clone, session_id, "failed", Some(e)).await;
                error!(target: "ssh", "session {session_id} failed: {e}");
                emit_status(
                    &app_clone,
                    session_id,
                    SessionStatus::Failed,
                    Some(e.clone()),
                );
                emit_closed(&app_clone, session_id, None);
            }
        }
        manager.remove(session_id).await;
    });

    Ok(ConnectResponse { session_id })
}

/// Окну: у хоста изменились сведения, которые не вводит человек.
pub const HOST_META_EVENT: &str = "host://meta";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HostMetaEvent {
    host_id: i64,
    /// ISO-строка UTC.
    last_connected_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Значение из `host_meta::OS_IDS` или `null`.
    os_id: Option<String>,
}

/// Текущие значения хоста для события; `None` — хоста уже нет.
async fn host_meta_event(db: &SqlitePool, host_id: i64) -> Option<HostMetaEvent> {
    let (last, os): (Option<chrono::DateTime<chrono::Utc>>, Option<String>) =
        sqlx::query_as("SELECT last_connected_at, os_id FROM hosts WHERE id = ?1")
            .bind(host_id)
            .fetch_optional(db)
            .await
            .ok()
            .flatten()?;
    Some(HostMetaEvent {
        host_id,
        last_connected_at: last,
        os_id: os.as_deref().and_then(crate::host_meta::clean_os).map(str::to_string),
    })
}

/// После успешного входа (терминал или файлы): записать время и узнать ОС.
///
/// Время идёт сразу и только для входа человека, а не агента.
/// ОС читается отдельным exec-каналом уже открытого
/// соединения — не терминалом человека и не записью сеанса, без нового
/// подключения и без вопросов; сбой молчаливый (в журнал, не человеку). Команда
/// постоянная, ответ ограничен по размеру и времени, и в базу попадает только
/// значение из закрытого списка.
fn spawn_host_meta(
    app: AppHandle,
    db: SqlitePool,
    host_id: i64,
    session_id: Uuid,
    session: Arc<tokio::sync::RwLock<Handle<ClientHandler>>>,
) {
    tokio::spawn(async move {
        // Запись времени не ждёт ОС и идёт мимо журнала синхронизации
        // (колонка не в списке триггера).
        match crate::connection_log::touch_host(&db, session_id).await {
            Ok(true) => {
                if let Some(event) = host_meta_event(&db, host_id).await {
                    let _ = app.emit(HOST_META_EVENT, event);
                }
            }
            Ok(false) => {}
            Err(e) => warn!(target: "ssh", "время подключения не записалось: {e}"),
        }

        let limit = crate::ssh::session::ExecLimit::Collect(Duration::from_secs(5));
        let result = {
            let handle = session.read().await;
            run_exec(&*handle, crate::host_meta::OS_PROBE, limit).await
        };
        let output = match result {
            Ok(r) => r.stdout,
            Err(e) => {
                info!(target: "ssh", "ОС хоста не определена: {e}");
                return;
            }
        };
        let os = crate::host_meta::parse_os(&output);
        match sqlx::query("UPDATE hosts SET os_id = ?2 WHERE id = ?1 AND os_id IS NOT ?2")
            .bind(host_id)
            .bind(os)
            .execute(&db)
            .await
        {
            Ok(done) if done.rows_affected() > 0 => {
                if let Some(event) = host_meta_event(&db, host_id).await {
                    let _ = app.emit(HOST_META_EVENT, event);
                }
            }
            Ok(_) => {}
            Err(e) => warn!(target: "ssh", "ОС хоста не записалась: {e}"),
        }
    });
}

/// Связать файл записи со строкой истории этой сессии. Сбой не мешает записи:
/// файл остаётся, и окно найдёт его по имени как «без истории».
async fn link_recording(db: &SqlitePool, session_id: Uuid, path: &std::path::Path) {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
        return;
    };
    if let Err(e) = crate::connection_log::link_recording(db, session_id, &name).await {
        warn!(target: "recording", "session {session_id}: запись не связана с историей: {e}");
    }
}

/// Начать запись сессии: собрать имя файла и открыть рекордер (#144).
async fn start_recording(
    host: &Host,
    session_id: Uuid,
    cols: u32,
    rows: u32,
) -> Result<crate::recording::Recorder, String> {
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = crate::recording::build_path(&host.name, started)
        .map_err(|e| format!("не удалось выбрать файл записи: {e}"))?;
    crate::recording::Recorder::start(
        path,
        cols,
        rows,
        Some(format!("{} ({})", host.name, host_address_label(host))),
    )
    .await
    .map_err(|e| {
        warn!(target: "recording", "session {session_id}: старт записи не удался: {e}");
        format!("не удалось начать запись: {e}")
    })
}

/// Событие записи: окно держит кнопку и список в ногу с ядром, даже когда
/// запись начало ядро (автозапись), а не кнопка.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordingEvent {
    session_id: Uuid,
    /// Идёт ли запись после этого события.
    active: bool,
    path: Option<String>,
    /// Имя файла (для проигрывателя).
    name: Option<String>,
    /// `auto` — начало ядро; `manual` — кнопка (начало или остановка);
    /// `session_closed` — сессия кончилась и запись закрыта вместе с ней;
    /// `limit` — файл достиг предела размера; `failed` — запись не началась или
    /// оборвалась из-за ошибки диска.
    reason: &'static str,
}

fn emit_recording(
    app: &AppHandle,
    session_id: Uuid,
    path: Option<&std::path::Path>,
    reason: &'static str,
) {
    let event = RecordingEvent {
        session_id,
        active: reason != "session_closed" && path.is_some(),
        path: path.map(|p| p.to_string_lossy().to_string()),
        name: path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()),
        reason,
    };
    if let Err(e) = app.emit(RECORDING_EVENT, &event) {
        warn!(target: "recording", "session {session_id}: событие записи не доставлено: {e}");
    }
}

/// Нужна ли запись этой сессии: у сервера «всегда»/«никогда», иначе общая
/// настройка `recordings.auto` (по умолчанию выключена).
async fn record_wanted(db: &SqlitePool, host: &Host) -> bool {
    match host.record_mode.as_str() {
        "always" => true,
        "never" => false,
        _ => sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = 'recordings.auto'")
            .fetch_optional(db)
            .await
            .ok()
            .flatten()
            .is_some_and(|v| v == "true"),
    }
}

/// Записать кусок вывода, если запись включена.
///
/// Ошибка записи не должна ронять сессию: диск мог кончиться, а терминал
/// пользователю нужен. Поэтому только предупреждение в лог.
async fn record_chunk(
    recorder: &mut Option<crate::recording::Recorder>,
    app: &AppHandle,
    session_id: Uuid,
    data: &[u8],
) {
    let Some(rec) = recorder.as_mut() else { return };
    // Первая же ошибка или предел размера закрывают запись и говорят об этом
    // окну: иначе точка на вкладке горит, а в файл ничего не идёт, и
    // предупреждение в журнале повторялось бы на каждый кусок.
    let end = match rec.write_output(data).await {
        Err(e) => {
            warn!(target: "recording", "session {session_id}: сбой записи, запись закрыта: {e}");
            Some("failed")
        }
        Ok(()) if rec.limit_reached() => {
            warn!(target: "recording", "session {session_id}: файл записи достиг предела размера");
            Some("limit")
        }
        Ok(()) => None,
    };
    if let Some(reason) = end {
        close_recorder(recorder, app, session_id, reason).await;
    }
}

/// Закрыть запись по причине (`failed`, `limit`) и сказать окну.
async fn close_recorder(
    recorder: &mut Option<crate::recording::Recorder>,
    app: &AppHandle,
    session_id: Uuid,
    reason: &'static str,
) {
    if let Some(rec) = recorder.take() {
        crate::recording::set_session_file(session_id, None);
        if let Err(e) = rec.finish().await {
            warn!(target: "recording", "session {session_id}: не удалось закрыть запись: {e}");
        }
        emit_recording(app, session_id, None, reason);
    }
}

/// Поднять пробросы, помеченные `auto_start`, сразу после подключения (#133).
async fn start_auto_forwards(
    forwards: &crate::forwarding::ForwardManager,
    manager: &crate::ssh::SshManager,
    db: &SqlitePool,
    session_id: Uuid,
    host_id: i64,
) {
    let sql = "SELECT id, host_id, kind, label, local_host, local_port, remote_host, \
               remote_port, auto_start, created_at, updated_at \
               FROM port_forwards WHERE host_id = ?1 AND auto_start = 1";
    let rules = match sqlx::query_as::<_, crate::db::models::PortForward>(sql)
        .bind(host_id)
        .fetch_all(db)
        .await
    {
        Ok(r) => r,
        Err(e) => {
            warn!(target: "forward", "session {session_id}: не удалось прочитать правила: {e}");
            return;
        }
    };

    for rule in rules {
        if rule.kind == "remote" {
            warn!(target: "forward", "проброс {} пропущен: remote пока не поддерживается", rule.id);
            continue;
        }
        match forwards
            .start(
                manager.clone(),
                session_id,
                crate::forwarding::ForwardSpec {
                    forward_id: rule.id,
                    kind: rule.kind.clone(),
                    local_host: rule.local_host.clone(),
                    local_port: rule.local_port as u16,
                    remote_host: rule.remote_host.clone(),
                    remote_port: rule.remote_port.map(|p| p as u16),
                },
            )
            .await
        {
            Ok(bound) => info!(target: "forward", "автозапуск проброса {} на {bound}", rule.id),
            Err(e) => warn!(target: "forward", "автозапуск проброса {} не удался: {e}", rule.id),
        }
    }
}

/// Открыть дополнительный канал и запросить на нём подсистему `sftp` (#120).
///
/// Живёт рядом с `run_session`, потому что только там доступен `Handle`.
/// Само SFTP-рукопожатие делает вызывающая сторона — здесь только канал.
async fn open_sftp_channel(
    session: &Handle<ClientHandler>,
) -> Result<russh::Channel<client::Msg>, String> {
    let channel = session
        .channel_open_session()
        .await
        .map_err(|e| format!("sftp channel open failed: {e}"))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("sftp subsystem request failed: {e}"))?;
    Ok(channel)
}

/// Канал с `sftp-server` под `sudo` (#262). Команду строит вызывающий; здесь
/// только открытие и, если нужен пароль, его единственная строка в stdin.
async fn open_root_sftp_channel(
    session: &Handle<ClientHandler>,
    command: &str,
    password: Option<crate::ssh::session::SudoPassword>,
) -> Result<russh::Channel<client::Msg>, String> {
    let channel = session
        .channel_open_session()
        .await
        .map_err(|e| format!("root sftp channel open failed: {e}"))?;
    // Без PTY: по каналу пойдёт двоичный протокол, и терминал его испортил бы.
    channel
        .exec(true, command)
        .await
        .map_err(|e| format!("root sftp exec failed: {e}"))?;
    if let Some(password) = password {
        let line = password.stdin_line();
        channel
            .data(&line[..])
            .await
            .map_err(|e| format!("root sftp password send failed: {e}"))?;
    }
    Ok(channel)
}

/// Окружение сессии: всё, что нужно `run_session` от приложения.
/// Отдельной структурой, чтобы список аргументов не разрастался.
struct SessionEnv {
    app: AppHandle,
    manager: crate::ssh::SshManager,
    forwards: crate::forwarding::ForwardManager,
    db: SqlitePool,
    /// Нужен для секретов jump-хостов: их пароли разрешаются уже внутри сессии.
    master: MasterKeyring,
}

async fn run_session(
    env: SessionEnv,
    session_id: Uuid,
    host: Host,
    auth_material: AuthMaterial,
    mut cmd_rx: mpsc::Receiver<SessionCmd>,
    files_only: bool,
) -> Result<Option<u32>, String> {
    let SessionEnv {
        app,
        manager,
        forwards,
        db,
        master: master_keys,
    } = env;
    emit_status(&app, session_id, SessionStatus::Connecting, None);
    manager
        .set_status(session_id, SessionStatus::Connecting)
        .await;

    // `take()` ниже отдаёт материал целевому хосту ровно один раз.
    let mut auth_material = Some(auth_material);

    let keep_alive_interval = if host.keep_alive_interval > 0 {
        Some(Duration::from_secs(host.keep_alive_interval as u64))
    } else {
        None
    };

    let mut config = client::Config::default();
    config.inactivity_timeout = None;
    config.keepalive_interval = keep_alive_interval;
    config.keepalive_max = 3;
    config.preferred = crate::ssh::algorithms::preferred();
    let config = Arc::new(config);

    // Цепочка подключения: [дальний jump, ..., ближний jump, целевой хост] (#151).
    // Без jump-хостов в ней ровно один элемент — обычное прямое подключение.
    let chain = build_jump_chain(&db, host.clone()).await?;
    let hops = chain.len();
    if hops > 1 {
        info!(
            target: "ssh",
            "session {session_id}: подключение через {} jump-хост(ов)", hops - 1
        );
    }

    emit_status(&app, session_id, SessionStatus::Authenticating, None);
    manager
        .set_status(session_id, SessionStatus::Authenticating)
        .await;

    // Промежуточные хопы держим живыми до конца сессии: туннель до цели идёт
    // через их каналы, и если уронить хендл — оборвётся и целевая сессия.
    let mut jump_handles: Vec<Handle<ClientHandler>> = Vec::with_capacity(hops - 1);
    let mut target_session: Option<Handle<ClientHandler>> = None;
    let agent_requested = Arc::new(AtomicBool::new(false));

    for (index, hop) in chain.iter().enumerate() {
        let is_target = index + 1 == hops;
        let handler = ClientHandler {
            session_id,
            hostname: host_address_label(hop),
            db: db.clone(),
            app: app.clone(),
            manager: manager.clone(),
            forwards: forwards.clone(),
            allowed: AllowedChannels {
                is_target,
                agent_requested: agent_requested.clone(),
            },
        };

        let mut hop_session: Handle<ClientHandler> = if index == 0 {
            // Первый хоп — прямое TCP-подключение.
            client::connect(
                config.clone(),
                (hop.hostname.as_str(), hop.port as u16),
                handler,
            )
            .await
            .map_err(|e| crate::errors::ssh_connect("ssh", &e))?
        } else {
            // Остальные — поверх direct-tcpip канала предыдущего хопа.
            let previous = jump_handles
                .last()
                .expect("предыдущий хоп обязан существовать при index > 0");
            let channel = previous
                .channel_open_direct_tcpip(hop.hostname.clone(), hop.port as u32, "127.0.0.1", 0)
                .await
                .map_err(|e| {
                    crate::errors::invalid(
                        "ssh",
                        format!("туннель до {} не открылся: {e}", host_address_label(hop)),
                        crate::errors::codes::SSH_TUNNEL_FAILED,
                    )
                })?;
            client::connect_stream(config.clone(), channel.into_stream(), handler)
                .await
                .map_err(|e| {
                    format!(
                        "handshake через туннель до {} не удался: {e}",
                        host_address_label(hop)
                    )
                })?
        };

        info!(
            target: "ssh",
            "session {session_id}: handshake с {} ok", host_address_label(hop)
        );

        // Целевой хост использует материал, разрешённый ещё в `ssh_connect`
        // (чтобы отсутствующий пароль всплывал сразу). Для jump-хостов
        // достаём их собственные секреты здесь.
        let material = if is_target {
            auth_material
                .take()
                .ok_or_else(|| "auth material for target host is missing".to_string())?
        } else {
            resolve_auth(hop, &db, &master_keys).await?
        };
        let method =
            authenticate_hop(&mut hop_session, hop, material, &app, &manager, session_id).await?;
        if is_target {
            // Чем вошли на целевой сервер, знает только ядро (#321, К2).
            manager.set_login(session_id, method).await;
        }
        info!(
            target: "ssh",
            "session {session_id}: auth на {} ok", host_address_label(hop)
        );

        if is_target {
            target_session = Some(hop_session);
        } else {
            jump_handles.push(hop_session);
        }
    }

    let session = target_session.expect("цепочка не может быть пустой");

    // Экран SFTP: терминал не нужен, оболочку на сервере не заводим.
    let mut channel: Option<russh::Channel<client::Msg>> = None;
    if files_only {
        emit_status(&app, session_id, SessionStatus::Connected, None);
        manager
            .set_status(session_id, SessionStatus::Connected)
            .await;
        info!(target: "ssh", "session {session_id}: соединение для файлов готово");
    } else {
        emit_status(&app, session_id, SessionStatus::PtyOpening, None);
        manager
            .set_status(session_id, SessionStatus::PtyOpening)
            .await;

        let chan = session
            .channel_open_session()
            .await
            .map_err(|e| format!("channel open failed: {e}"))?;

        chan.request_pty(false, "xterm-256color", 80, 24, 0, 0, &[])
            .await
            .map_err(|e| format!("request pty failed: {e}"))?;

        // Проброс агента запрашивается ДО shell: сервер должен успеть выставить
        // SSH_AUTH_SOCK в окружение запускаемой оболочки (#150a).
        //
        // Просим проброс, только если у нас есть что пробрасывать. Иначе сервер
        // выставит `SSH_AUTH_SOCK` на агента, которого нет, и `ssh`/`git` на нём
        // зависнут в ожидании ответа.
        let forward_agent = host.forward_agent
            && match agent_socket_path() {
                Some(path) => agent_reachable(&path).await,
                None => false,
            };
        if host.forward_agent && !forward_agent {
            warn!(
                target: "ssh.agent",
                "session {session_id}: проброс агента включён, но локального агента нет (SSH_AUTH_SOCK) — не запрашиваю"
            );
        }
        if forward_agent {
            // До запроса: сервер может открыть канал сразу в ответ.
            agent_requested.store(true, Ordering::SeqCst);
            match chan.agent_forward(false).await {
                Ok(()) => {
                    info!(target: "ssh.agent", "session {session_id}: запрошен проброс агента")
                }
                // Сервер может запрещать проброс (`AllowAgentForwarding no`) — это
                // не повод не открывать терминал.
                Err(e) => {
                    agent_requested.store(false, Ordering::SeqCst);
                    warn!(target: "ssh.agent", "session {session_id}: проброс агента отклонён: {e}")
                }
            }
        }

        chan.request_shell(false)
            .await
            .map_err(|e| format!("request shell failed: {e}"))?;

        emit_status(&app, session_id, SessionStatus::Connected, None);
        manager
            .set_status(session_id, SessionStatus::Connected)
            .await;
        info!(target: "ssh", "session {session_id}: shell ready");
        channel = Some(chan);
    }

    // Автозапуск пробросов (#133). Ошибки не роняют сессию: занятый локальный
    // порт — обычная ситуация, а терять из-за него терминал незачем.
    if !files_only {
        start_auto_forwards(&forwards, &manager, &db, session_id, host.id).await;
    }

    let mut exit_code: Option<u32> = None;
    let mut disconnect_requested = false;
    // Оболочка или канал закрылись сами (пришли `Eof`/`Close` или код выхода).
    let mut shell_ended = false;
    // Запись сессии (#144). Размер PTY держим актуальным: он попадает
    // в заголовок записи, и с неверным размером плеер нарисует кашу.
    let mut recorder: Option<crate::recording::Recorder> = None;
    let mut cwd_scanner = crate::ssh::osc7::Osc7Scanner::default();
    let mut pty_cols: u32 = 80;
    let mut pty_rows: u32 = 24;

    // Автозапись: общая настройка или режим сервера. Сбой не мешает сессии.
    if !files_only && record_wanted(&db, &host).await {
        match start_recording(&host, session_id, pty_cols, pty_rows).await {
            Ok(rec) => {
                crate::recording::set_session_file(session_id, Some(rec.path()));
                link_recording(&db, session_id, rec.path()).await;
                info!(target: "recording", "session {session_id}: автозапись в {}", rec.path().display());
                emit_recording(&app, session_id, Some(rec.path()), "auto");
                recorder = Some(rec);
            }
            Err(e) => {
                warn!(target: "recording", "session {session_id}: автозапись не началась: {e}");
                emit_recording(&app, session_id, None, "failed");
            }
        }
    }
    // Сброс записи на диск по таймеру: событие не ждёт 8 КБ или закрытия.
    let mut record_flush = tokio::time::interval(crate::recording::FLUSH_EVERY);

    // Запросы, которые ждут ответа сервера (замер задержки, SFTP, команды
    // агента, пробросы), идут отдельными задачами. Раньше цикл ждал их сам, и
    // на плохой сети каждый замер задержки на секунды останавливал всё
    // остальное: ввод, вывод и закрытие вкладки.
    //
    // RwLock остался от russh 0.52, где `tcpip_forward` брал `&mut self`. Всем
    // хватает чтения, и запросы идут параллельно.
    let session = Arc::new(tokio::sync::RwLock::new(session));
    if let Err(e) = crate::connection_log::connected(&db, session_id).await {
        warn!(target: "ssh", "вход не отмечен в истории: {e}");
    }
    // Вход состоялся: помечаем хост и тихо узнаём ОС (не мешая сессии).
    spawn_host_meta(app.clone(), db.clone(), host.id, session_id, session.clone());
    // Сверка со снимком («Следы»): в фоне, тихо; выключатель и частота внутри.
    {
        let (app, host_id) = (app.clone(), host.id);
        tokio::spawn(async move {
            // Пусть цикл сессии уже слушает команды, когда канал откроется.
            tokio::time::sleep(Duration::from_secs(2)).await;
            crate::commands::traces::auto_check(app.clone(), session_id, host_id).await;
            // Следом — сверка с лентой угроз: свой выключатель и раз в сутки.
            crate::commands::feed::auto_check(app, session_id, host_id).await;
        });
    }
    let mut requests = tokio::task::JoinSet::new();
    // У соединения «только для файлов» канала нет, и обрыв иначе не заметить
    // вовсе: проверяем сами. Закрылась связь — выходим с причиной «обрыв», и
    // панели файлов переподключаются (#134).
    let mut liveness = tokio::time::interval(Duration::from_secs(3));

    loop {
        tokio::select! {
            biased;

            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(SessionCmd::Send(bytes)) => {
                        if let Some(channel) = channel.as_ref() {
                            if let Err(e) = channel.data(&bytes[..]).await {
                                warn!(target: "ssh", "session {session_id}: write failed: {e}");
                            }
                        }
                    }
                    Some(SessionCmd::Resize { cols, rows }) => {
                        pty_cols = cols;
                        pty_rows = rows;
                        if let Some(channel) = channel.as_ref() {
                            if let Err(e) = channel.window_change(cols, rows, 0, 0).await {
                                warn!(target: "ssh", "session {session_id}: resize failed: {e}");
                            }
                        }
                    }
                    Some(SessionCmd::StartRecording { responder }) => {
                        let result = if recorder.is_some() {
                            Err("запись уже идёт".to_string())
                        } else {
                            match start_recording(&host, session_id, pty_cols, pty_rows).await {
                                Ok(rec) => {
                                    let path = rec.path().to_string_lossy().to_string();
                                    crate::recording::set_session_file(session_id, Some(rec.path()));
                                    link_recording(&db, session_id, rec.path()).await;
                                    emit_recording(&app, session_id, Some(rec.path()), "manual");
                                    recorder = Some(rec);
                                    info!(target: "recording", "session {session_id}: запись в {path}");
                                    Ok(path)
                                }
                                Err(e) => Err(e),
                            }
                        };
                        let _ = responder.send(result);
                    }
                    Some(SessionCmd::StopRecording { responder }) => {
                        let result = match recorder.take() {
                            Some(rec) => {
                                crate::recording::set_session_file(session_id, None);
                                let closed = rec
                                    .finish()
                                    .await
                                    .map(|p| p.to_string_lossy().to_string())
                                    .map_err(|e| format!("не удалось закрыть запись: {e}"));
                                emit_recording(&app, session_id, None, "manual");
                                closed
                            }
                            None => Err("запись не велась".to_string()),
                        };
                        if let Ok(path) = &result {
                            info!(target: "recording", "session {session_id}: запись закрыта: {path}");
                        }
                        let _ = responder.send(result);
                    }
                    Some(SessionCmd::Latency { responder }) => {
                        let session = session.clone();
                        requests.spawn(async move {
                            let session = session.read().await;
                            let _ = responder.send(measure_latency(&session).await);
                        });
                    }
                    Some(SessionCmd::OpenSftp { responder }) => {
                        let session = session.clone();
                        requests.spawn(async move {
                            let result = open_sftp_channel(&*session.read().await).await;
                            if let Err(e) = &result {
                                warn!(target: "sftp", "session {session_id}: open sftp channel failed: {e}");
                            }
                            // Ошибку получателя игнорируем: вызывающая команда могла
                            // отвалиться по таймауту — сессию это ронять не должно.
                            let _ = responder.send(result);
                        });
                    }
                    Some(SessionCmd::OpenRootSftp {
                        command,
                        password,
                        responder,
                    }) => {
                        let session = session.clone();
                        requests.spawn(async move {
                            let result =
                                open_root_sftp_channel(&*session.read().await, &command, password)
                                    .await;
                            if let Err(e) = &result {
                                warn!(target: "sftp", "session {session_id}: open root sftp failed: {e}");
                            }
                            let _ = responder.send(result);
                        });
                    }
                    Some(SessionCmd::Exec {
                        command,
                        limit,
                        responder,
                    }) => {
                        let session = session.clone();
                        requests.spawn(async move {
                            let result = run_exec(&*session.read().await, &command, limit).await;
                            if let Err(e) = &result {
                                warn!(target: "ssh.exec", "session {session_id}: {e}");
                            }
                            let _ = responder.send(result);
                        });
                    }
                    Some(SessionCmd::ExecScript {
                        command,
                        stdin,
                        limit,
                        responder,
                    }) => {
                        let session = session.clone();
                        requests.spawn(async move {
                            let result =
                                run_exec_in(&*session.read().await, &command, Some(&stdin[..]), limit)
                                    .await;
                            if let Err(e) = &result {
                                warn!(target: "ssh.exec", "session {session_id}: {e}");
                            }
                            let _ = responder.send(result);
                        });
                    }
                    Some(SessionCmd::OpenDirectTcpip { host, port, originator_host, originator_port, responder }) => {
                        let session = session.clone();
                        requests.spawn(async move {
                            let result = session
                                .read()
                                .await
                                .channel_open_direct_tcpip(host.clone(), port, originator_host, originator_port)
                                .await
                                .map_err(|e| format!("direct-tcpip до {host}:{port} не открылся: {e}"));
                            if let Err(e) = &result {
                                warn!(target: "forward", "session {session_id}: {e}");
                            }
                            let _ = responder.send(result);
                        });
                    }
                    Some(SessionCmd::RequestRemoteForward { address, port, responder }) => {
                        // Снять прослушку интерфейс может только после ответа на
                        // этот запрос, поэтому порядок двух задач не путается.
                        let session = session.clone();
                        requests.spawn(async move {
                            let result = session
                                .read()
                                .await
                                .tcpip_forward(address.clone(), port)
                                .await
                                .map_err(|e| format!("сервер отказал в прослушке {address}:{port}: {e}"));
                            if let Err(e) = &result {
                                warn!(target: "forward", "session {session_id}: {e}");
                            }
                            let _ = responder.send(result);
                        });
                    }
                    Some(SessionCmd::CancelRemoteForward { address, port }) => {
                        let session = session.clone();
                        requests.spawn(async move {
                            if let Err(e) = session.read().await.cancel_tcpip_forward(address.clone(), port).await {
                                warn!(target: "forward", "session {session_id}: снятие прослушки {address}:{port}: {e}");
                            }
                        });
                    }
                    Some(SessionCmd::Disconnect) => {
                        disconnect_requested = true;
                        break;
                    }
                    None => break,
                }
            }

            // Без терминала канала нет: ветка не срабатывает никогда, а сессия
            // живёт, пока её не закроют командой или не оборвётся связь.
            msg = async {
                match channel.as_mut() {
                    Some(channel) => channel.wait().await,
                    None => std::future::pending().await,
                }
            } => {
                match msg {
                    Some(ChannelMsg::Data { data }) => {
                        record_chunk(&mut recorder, &app, session_id, &data).await;
                        emit_data(&app, session_id, data.to_vec());
                        for path in cwd_scanner.feed(&data) {
                            emit_cwd(&app, session_id, &path);
                        }
                    }
                    Some(ChannelMsg::ExtendedData { data, ext: _ }) => {
                        record_chunk(&mut recorder, &app, session_id, &data).await;
                        emit_data(&app, session_id, data.to_vec());
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        exit_code = Some(exit_status);
                    }
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) => {
                        shell_ended = true;
                        break;
                    }
                    Some(_) => {}
                    None => break,
                }
            }

            _ = liveness.tick() => {
                // `try_read`, не `read`: замок на запись держит запрос обратного
                // проброса, пока ждёт сервер, и при молча умершей связи цикл
                // встал бы вместе с ним — закрытие зависело бы от сети. Занят —
                // пропускаем тик.
                if session.try_read().is_ok_and(|s| s.is_closed()) {
                    warn!(target: "ssh", "session {session_id}: связь закрылась");
                    break;
                }
            }

            _ = record_flush.tick() => {
                // Ошибка сброса (на тихой вкладке нехватка места всплывает именно
                // здесь) закрывает запись и говорит окну, как и ошибка записи.
                let flush_failed = match recorder.as_mut() {
                    Some(rec) => match rec.flush_if_dirty().await {
                        Ok(()) => false,
                        Err(e) => {
                            warn!(target: "recording", "session {session_id}: сброс записи не удался, запись закрыта: {e}");
                            true
                        }
                    },
                    None => false,
                };
                if flush_failed {
                    close_recorder(&mut recorder, &app, session_id, "failed").await;
                }
            }

            // Убираем завершённые запросы, чтобы набор не рос.
            Some(_) = requests.join_next(), if !requests.is_empty() => {}
        }
    }

    // Недоделанные запросы сессии больше не нужны: их ответов никто не ждёт.
    requests.abort_all();

    // Сессия закончилась — закрываем запись, иначе на диске останется
    // файл без дописанного хвоста буфера.
    if let Some(rec) = recorder.take() {
        crate::recording::set_session_file(session_id, None);
        let result = rec.finish().await;
        emit_recording(&app, session_id, None, "session_closed");
        match result {
            Ok(path) => {
                info!(target: "recording", "session {session_id}: запись закрыта при выходе: {}", path.display())
            }
            Err(e) => {
                warn!(target: "recording", "session {session_id}: не удалось закрыть запись: {e}")
            }
        }
    }

    if disconnect_requested {
        emit_status(&app, session_id, SessionStatus::Disconnecting, None);
        manager
            .set_status(session_id, SessionStatus::Disconnecting)
            .await;
        // Вежливо попрощаться с сервером, но не дольше секунды: закрытие не
        // должно зависеть от сети. Не успели — соединение просто обрывается,
        // и сервер сам закроет сессию.
        let goodbye = async {
            if let Some(channel) = channel.as_ref() {
                let _ = channel.eof().await;
            }
            let _ = session
                .read()
                .await
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        };
        if tokio::time::timeout(DISCONNECT_GRACE, goodbye)
            .await
            .is_err()
        {
            warn!(target: "ssh", "session {session_id}: сервер не ответил на прощание, соединение закрыто без него");
        }
    }

    // Без явного `Close`/`Eof` канал, оборвавшийся вместе со связью, не
    // считается завершением оболочки; код выхода — считается.
    let reason = if disconnect_requested {
        CloseReason::Person
    } else if shell_ended || exit_code.is_some() {
        CloseReason::Shell
    } else {
        CloseReason::Lost
    };
    emit_status_with(&app, session_id, SessionStatus::Closed, None, Some(reason));
    manager.set_status(session_id, SessionStatus::Closed).await;
    Ok(exit_code)
}

/// Сколько ждём сервер при закрытии вкладки.
const DISCONNECT_GRACE: Duration = Duration::from_secs(1);

/// Задержка до сервера: время открытия служебного канала. Больше трёх секунд
/// не ждём — такой ответ всё равно не нужен.
async fn measure_latency<H: client::Handler>(session: &Handle<H>) -> Result<u64, String> {
    let started = std::time::Instant::now();
    match tokio::time::timeout(Duration::from_secs(3), session.channel_open_session()).await {
        Ok(Ok(channel)) => {
            let millis = started.elapsed().as_millis() as u64;
            let _ = channel.close().await;
            Ok(millis)
        }
        Ok(Err(e)) => Err(crate::errors::opaque("ssh_latency", e)),
        Err(_) => Err(crate::errors::codes::SSH_TIMED_OUT.to_string()),
    }
}

#[tauri::command]
pub async fn ssh_send(
    state: State<'_, AppState>,
    session_id: Uuid,
    data: Vec<u8>,
) -> Result<(), String> {
    state.ssh.send_cmd(session_id, SessionCmd::Send(data)).await
}

#[tauri::command]
pub async fn ssh_resize(
    state: State<'_, AppState>,
    session_id: Uuid,
    cols: u32,
    rows: u32,
) -> Result<(), String> {
    state
        .ssh
        .send_cmd(session_id, SessionCmd::Resize { cols, rows })
        .await
}

/// Задержка до сервера в миллисекундах — для подписи «connected · 12 ms».
///
/// Окно спрашивает, пока вкладка на виду, раз в несколько секунд: событиями
/// от каждой сессии без нужды шумели бы и закрытые вкладки.
#[tauri::command]
pub async fn ssh_latency(state: State<'_, AppState>, session_id: Uuid) -> Result<u64, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    state
        .ssh
        .send_cmd(session_id, SessionCmd::Latency { responder: tx })
        .await?;
    rx.await
        .map_err(|e| crate::errors::opaque("ssh_latency", e))?
}

#[tauri::command]
pub async fn ssh_disconnect(state: State<'_, AppState>, session_id: Uuid) -> Result<(), String> {
    state.ssh.send_cmd(session_id, SessionCmd::Disconnect).await
}

#[tauri::command]
pub async fn ssh_active_sessions(
    state: State<'_, AppState>,
) -> Result<Vec<SessionSnapshot>, String> {
    Ok(state.ssh.snapshot().await)
}

// ────────────────────────────────────────────────────────────────────
// TOFU accept/reject (#046)
// ────────────────────────────────────────────────────────────────────

/// Ответ на вопрос о ключе без вопроса с таким номером: другой номер или
/// уже снят. Окну в обоих случаях делать одно — убрать карточку.
fn prompt_not_waiting(session_id: Uuid) -> String {
    crate::errors::invalid(
        "ssh",
        format!("запрос ключа для сессии {session_id} не ждёт этого ответа"),
        crate::errors::codes::HOST_KEY_PROMPT_NOT_WAITING,
    )
}

#[tauri::command]
pub async fn ssh_accept_host_key(
    state: State<'_, AppState>,
    session_id: Uuid,
    prompt_id: Uuid,
) -> Result<(), String> {
    // Сверка номера, запись ключа, снятие запроса и ответ сессии — под одним
    // замком очереди. Сбой записи оставляет вопрос ждать: окно покажет ошибку,
    // человек повторит или отключится. Fingerprint попадает в known_hosts до
    // ответа сессии: accept подтверждает доверие.
    let db = state.db.clone();
    let found = state
        .ssh
        .answer_prompt(session_id, prompt_id, |p| async move {
            known_hosts::accept(&db, &p.hostname, &p.key_type, &p.fingerprint)
                .await
                .map(|_| true)
        })
        .await
        .map_err(map_err)?;
    if found { Ok(()) } else { Err(prompt_not_waiting(session_id)) }
}

#[tauri::command]
pub async fn ssh_reject_host_key(
    state: State<'_, AppState>,
    session_id: Uuid,
    prompt_id: Uuid,
) -> Result<(), String> {
    let found = state
        .ssh
        .answer_prompt::<std::convert::Infallible, _, _>(session_id, prompt_id, |_| async {
            Ok(false)
        })
        .await
        .unwrap_or(false);
    if found { Ok(()) } else { Err(prompt_not_waiting(session_id)) }
}

/// Ответить на запрос интерактивной аутентификации (#153).
#[tauri::command]
pub async fn ssh_submit_auth_prompt(
    state: State<'_, AppState>,
    session_id: Uuid,
    responses: Vec<String>,
) -> Result<(), String> {
    let pending = state
        .ssh
        .take_auth_prompt(session_id)
        .await
        .ok_or_else(|| {
            crate::errors::opaque(
                "ssh",
                format!("нет ожидающего запроса входа для сессии {session_id}"),
            )
        })?;
    if pending.responder.send(Some(responses)).is_err() {
        warn!(target: "ssh.auth", "responder dropped before answers reached handler");
    }
    Ok(())
}

/// Отменить ввод — сессия уйдёт в FAILED.
#[tauri::command]
pub async fn ssh_cancel_auth_prompt(
    state: State<'_, AppState>,
    session_id: Uuid,
) -> Result<(), String> {
    if let Some(pending) = state.ssh.take_auth_prompt(session_id).await {
        let _ = pending.responder.send(None);
    }
    Ok(())
}

// ────────────────────────────────────────────────────────────────────
// known_hosts CRUD (#049)
// ────────────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn known_hosts_list(state: State<'_, AppState>) -> Result<Vec<KnownHost>, String> {
    known_hosts::list(&state.db).await.map_err(map_err)
}

#[tauri::command]
pub async fn known_hosts_remove(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    known_hosts::remove(&state.db, id).await.map_err(map_err)
}

#[tauri::command]
pub async fn known_hosts_clear(state: State<'_, AppState>) -> Result<(), String> {
    known_hosts::clear(&state.db).await.map_err(map_err)
}

// ────────────────────────────────────────────────────────────────────
// Импорт ~/.ssh/known_hosts (#175)
// ────────────────────────────────────────────────────────────────────

/// Запись из файла вместе с тем, что о ней уже известно нам.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownHostsImportItem {
    #[serde(flatten)]
    pub entry: crate::known_hosts::import::ImportEntry,
    /// Такая же запись уже есть и fingerprint совпадает — импортировать нечего.
    pub already_known: bool,
    /// Запись есть, но fingerprint **другой**.
    ///
    /// Это ровно тот случай, ради которого существует предупреждение о смене
    /// ключа: молча перезаписать его импортом значило бы обойти собственный
    /// TOFU. Показываем отдельно и по умолчанию не отмечаем.
    pub conflicts: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownHostsImportPreview {
    pub path: String,
    pub items: Vec<KnownHostsImportItem>,
    pub skipped_hashed: usize,
    pub skipped_wildcard: usize,
    pub skipped_marker: usize,
    pub skipped_unparsable: usize,
}

#[tauri::command]
pub async fn known_hosts_import_preview(
    state: State<'_, AppState>,
) -> Result<KnownHostsImportPreview, String> {
    let path = crate::known_hosts::import::default_path()
        .ok_or_else(|| "не удалось определить домашний каталог".to_string())?;
    let content = tokio::fs::read_to_string(&path)
        .await
        .map_err(|e| format!("не удалось прочитать {}: {e}", path.display()))?;

    let preview = crate::known_hosts::import::parse(&content, path.to_string_lossy().to_string());

    let mut items = Vec::with_capacity(preview.entries.len());
    for entry in preview.entries {
        let existing = known_hosts::find(&state.db, &entry.hostname, &entry.key_type)
            .await
            .map_err(map_err)?;
        let (already_known, conflicts, current) = match existing {
            Some(k) if k.fingerprint == entry.fingerprint => (true, false, Some(k.fingerprint)),
            Some(k) => (false, true, Some(k.fingerprint)),
            None => (false, false, None),
        };
        items.push(KnownHostsImportItem {
            entry,
            already_known,
            conflicts,
            current_fingerprint: current,
        });
    }

    Ok(KnownHostsImportPreview {
        path: preview.path,
        items,
        skipped_hashed: preview.skipped_hashed,
        skipped_wildcard: preview.skipped_wildcard,
        skipped_marker: preview.skipped_marker,
        skipped_unparsable: preview.skipped_unparsable,
    })
}

/// Импортировать выбранные записи. Возвращает число добавленных.
#[tauri::command]
pub async fn known_hosts_import(
    state: State<'_, AppState>,
    entries: Vec<crate::known_hosts::import::ImportEntry>,
) -> Result<usize, String> {
    let mut added = 0usize;
    for e in entries {
        known_hosts::accept(&state.db, &e.hostname, &e.key_type, &e.fingerprint)
            .await
            .map_err(map_err)?;
        added += 1;
    }
    info!(target: "known_hosts", "импортировано записей: {added}");
    Ok(added)
}

#[cfg(test)]
mod tests {
    #[test]
    fn agent_error_does_not_name_a_unix_only_variable() {
        let msg = super::agent_connect_error(&"connection refused");
        assert!(!msg.contains("SSH_AUTH_SOCK"), "{msg}");
        assert!(msg.contains("connection refused"));
    }

    use super::*;
    use crate::db::models::{Host, Identity};
    use sqlx::sqlite::SqlitePoolOptions;

    /// Канал к агенту — только целевому серверу и только после нашего запроса.
    #[test]
    fn agent_channel_needs_our_request_and_the_target() {
        let requested = Arc::new(AtomicBool::new(false));
        let server = |is_target| AllowedChannels {
            is_target,
            agent_requested: requested.clone(),
        };
        let (hop, target) = (server(false), server(true));
        assert!(!target.agent(), "проброс не запрашивали");
        assert!(!hop.agent());

        requested.store(true, Ordering::SeqCst);
        assert!(target.agent());
        assert!(!hop.agent(), "запрос к целевому не открывает агента промежуточному");
    }

    /// Проброшенный порт открыт целевому серверу, а не всей цепочке.
    #[test]
    fn a_jump_server_cannot_use_a_forwarded_port() {
        let server = |is_target| AllowedChannels {
            is_target,
            agent_requested: Arc::default(),
        };
        assert!(server(true).forwarded_port());
        assert!(!server(false).forwarded_port());
    }

    /// Свежая база со всеми миграциями — та же схема, что у пользователя.
    async fn fresh_db() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("подключение к памяти");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");
        pool
    }

    /// Список колонок хоста обязан покрывать структуру целиком.
    ///
    /// Это не придирка к стилю. `agent_access` появился 24 августа в модели и
    /// в командах хостов, а сюда его дописать забыли — и подключение к любому
    /// хосту падало с «no column found for name: agent_access» три дня.
    /// Сборка при этом была зелёной: список колонок — строка, компилятор её
    /// не читает. Значит проверять должен тест, и проверять на настоящей
    /// схеме, а не на выдуманной.
    /// Запись с пробелом (сохранена старой версией) подключается без него.
    #[tokio::test]
    async fn a_host_saved_with_spaces_is_connected_without_them() {
        let pool = fresh_db().await;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES (' h ', ' 1.1.1.1', 22, 'root ', 'password', 'sync-sp') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .expect("вставка");
        let host = load_host(&pool, id).await.expect("загрузка");
        assert_eq!(
            (host.hostname.as_str(), host.username.as_str()),
            ("1.1.1.1", "root")
        );
        assert_eq!(host_address_label(&host), "1.1.1.1:22");
    }

    #[tokio::test]
    async fn host_fields_cover_the_whole_model() {
        let pool = fresh_db().await;
        sqlx::query(
            // sync_id обязателен: его требует триггер журнала синхронизации.
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES ('t', 'example.org', 22, 'root', 'password', 'sync-host')",
        )
        .execute(&pool)
        .await
        .expect("вставка хоста");

        let sql = format!("SELECT {HOST_FIELDS} FROM hosts WHERE name = 't'");
        let host: Host = sqlx::query_as(&sql)
            .fetch_one(&pool)
            .await
            .expect("хост читается тем же списком колонок, каким его грузит подключение");

        assert_eq!(host.name, "t");
        // Значение неважно, важно что колонка вообще доехала до структуры.
        assert!(!host.agent_access);
    }

    /// Проброс агента без агента не запрашивается, а запрошенный канал не
    /// остаётся висеть: `ssh`/`git` на сервере иначе ждут ответа до тайм-аута.
    #[tokio::test]
    async fn a_missing_local_agent_is_not_offered_to_the_server() {
        assert!(!agent_reachable("/нет/такого/agent.sock").await);
        #[cfg(unix)]
        {
            let path =
                std::env::temp_dir().join(format!("darwaza-agent-{}.sock", std::process::id()));
            std::fs::remove_file(&path).ok();
            // Файл сокета есть, а слушателя нет — агент завершился.
            let dead = tokio::net::UnixListener::bind(&path).unwrap();
            drop(dead);
            assert!(path.exists());
            assert!(!agent_reachable(path.to_str().unwrap()).await);
            let alive = tokio::net::UnixListener::bind(path.with_extension("live")).unwrap();
            assert!(agent_reachable(path.with_extension("live").to_str().unwrap()).await);
            drop(alive);
            std::fs::remove_file(&path).ok();
            std::fs::remove_file(path.with_extension("live")).ok();
        }
    }

    /// То же для идентификаций: там точно так же не хватало `has_totp`.
    #[tokio::test]
    async fn identity_fields_cover_the_whole_model() {
        let pool = fresh_db().await;
        sqlx::query(
            "INSERT INTO identities (label, kind, sync_id) VALUES ('k', 'password', 'sync-id')",
        )
        .execute(&pool)
        .await
        .expect("вставка идентификации");

        let sql = format!("SELECT {IDENTITY_FIELDS} FROM identities WHERE label = 'k'");
        let identity: Identity = sqlx::query_as(&sql)
            .fetch_one(&pool)
            .await
            .expect("идентификация читается тем же списком колонок");

        assert_eq!(identity.label, "k");
        assert!(!identity.has_totp);
    }
}

/// Пределы времени проверяются на настоящем sshd.
///
/// Внутри процесса это не проверить: обрыв по времени — свойство разговора с
/// сервером, а не кода. Тест помечен `#[ignore]`, поднять сервер:
/// `scripts/live-sshd.sh start`.
#[cfg(test)]
mod exec_timeout_live_tests {
    use super::*;

    struct AcceptAnyKey;

    impl client::Handler for AcceptAnyKey {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            _key: &PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            // Отпечаток проверяется в другом месте (#046); здесь важно время.
            Ok(true)
        }
    }

    async fn connect_live() -> Handle<AcceptAnyKey> {
        let key_path = std::env::var("DARWAZA_LIVE_KEY")
            .unwrap_or_else(|_| "/tmp/darwaza-live-sshd/client_ed25519".to_string());
        let user = std::env::var("USER").unwrap_or_else(|_| "root".to_string());

        let config = Arc::new(client::Config::default());
        let mut session = client::connect(config, ("127.0.0.1", 2222u16), AcceptAnyKey)
            .await
            .expect("sshd на 2222 — scripts/live-sshd.sh start");
        let key = load_secret_key(&key_path, None).expect("ключ клиента");
        let ok = session
            .authenticate_publickey(
                user,
                PrivateKeyWithHashAlg::new(Arc::new(key), Some(HashAlg::Sha256)),
            )
            .await
            .expect("аутентификация");
        assert!(ok.success(), "сервер не принял ключ");
        session
    }

    use crate::ssh::session::ExecLimit;

    /// Долгая команда переживает свой предел, короткий — обрывает.
    ///
    /// Ради этого всё и делалось: общий предел в 30 секунд обрывал шаг плана
    /// посреди изменения (#213). Проверяем оба конца — что предел вообще
    /// работает и что он берётся из вызова, а не из общей константы.
    #[tokio::test]
    #[ignore = "требует локальный sshd на 2222 — scripts/live-sshd.sh"]
    async fn each_command_gets_its_own_time_limit() {
        let session = connect_live().await;

        let err = run_exec(
            &session,
            "sleep 3",
            ExecLimit::Fail(std::time::Duration::from_secs(1)),
        )
        .await
        .expect_err("короткий предел обязан оборвать команду");
        assert_eq!(err, crate::errors::codes::SSH_COMMAND_TIMEOUT);

        let result = run_exec(
            &session,
            "sleep 3",
            ExecLimit::Fail(std::time::Duration::from_secs(30)),
        )
        .await
        .expect("с длинным пределом та же команда обязана дойти до конца");
        assert_eq!(result.exit_code, Some(0));
    }

    /// Дойдя до предела вывода, команда не дочитывается до срока: канал
    /// закрывается сразу, вывод помечен обрезанным.
    #[tokio::test]
    #[ignore = "требует локальный sshd на 2222 — scripts/live-sshd.sh"]
    async fn output_over_the_limit_closes_the_channel() {
        let session = connect_live().await;
        let started = std::time::Instant::now();
        let result = run_exec(
            &session,
            "head -c 700000 /dev/zero; sleep 25",
            ExecLimit::Fail(std::time::Duration::from_secs(20)),
        )
        .await
        .expect("обрезанный вывод — не ошибка");
        assert!(result.truncated);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "ждали срок вместо закрытия канала"
        );
    }

    /// Шаг подтверждённого плана с выводом больше предела доходит до конца и
    /// возвращает код 0: канал не закрывается (ревью cyber Б1).
    #[tokio::test]
    #[ignore = "требует локальный sshd на 2222 — scripts/live-sshd.sh"]
    async fn a_plan_step_with_big_output_runs_to_the_end() {
        let session = connect_live().await;
        let result = run_exec(
            &session,
            "head -c 700000 /dev/zero; sleep 1; echo done",
            ExecLimit::Step(std::time::Duration::from_secs(20)),
        )
        .await
        .expect("шаг плана не должен падать");
        assert!(result.truncated);
        assert_eq!(result.exit_code, Some(0), "шаг оборван посреди работы");
    }

    /// Наблюдение за выводом отдаёт собранное, а не ошибку (#218).
    ///
    /// Проверяется оба свойства сразу: что вывод за отведённое время дошёл и
    /// что конец наблюдения помечен. Без пометки `exitCode: null` читается
    /// как «что-то сломалось», и агент решит, что команда не выполнялась.
    #[tokio::test]
    #[ignore = "требует локальный sshd на 2222 — scripts/live-sshd.sh"]
    async fn following_returns_what_it_collected() {
        let session = connect_live().await;

        let result = run_exec(
            &session,
            "echo первая; sleep 30",
            ExecLimit::Collect(std::time::Duration::from_secs(2)),
        )
        .await
        .expect("наблюдение обязано вернуть собранное, а не ошибку");

        assert!(result.stopped_by_time, "конец наблюдения не помечен");
        assert_eq!(result.exit_code, None, "команда не завершалась сама");
        assert!(
            result.stdout.contains("первая"),
            "вывод до конца наблюдения потерян: {:?}",
            result.stdout
        );
    }
}
