//! Доступ агента через MCP: подлинность и канал (#202).
//!
//! Агент разговаривает не с сервером напрямую, а с **работающим
//! приложением** — через локальный сокет. Такое устройство выбрано не для
//! красоты: секреты остаются внутри приложения, а подтверждения показываются
//! в окне, где человек уже ввёл мастер-пароль, а не в невидимом фоновом
//! процессе.
//!
//! Отсюда главное требование к этому модулю: **любой процесс на машине не
//! должен получить доступ к боевым серверам просто потому, что он тут
//! запущен.** Поэтому канал закрыт токеном, а сокет лежит в каталоге,
//! доступном только владельцу.

pub mod diff;
pub mod queue;
pub mod safety;
pub mod secrets;
pub mod tools;
pub mod transfer;
pub mod trust;
pub mod weight;

use anyhow::{Context, Result};
use std::path::PathBuf;

/// Длина токена. Тридцать два случайных байта — столько же, сколько у ключа
/// шифрования: подбирать бессмысленно при любой скорости.
const TOKEN_BYTES: usize = 32;

/// Где лежит токен. Права `0600`, как у приватного ключа.
pub fn token_path() -> Result<PathBuf> {
    Ok(crate::paths::local_state_dir()?.join("agent-token"))
}

/// Где токен лежал до 0.1.1 на Windows: каталог данных (Roaming). Нужен
/// только затем, чтобы убрать оттуда старый токен.
#[cfg(windows)]
fn roaming_token_path() -> Result<PathBuf> {
    Ok(crate::paths::state_dir()?.join("agent-token"))
}

/// Где слушаем. Предпочитаем каталог времени выполнения: он создаётся с
/// правами только для владельца и очищается при выходе из системы, то есть
/// забытый сокет не переживёт перезагрузку.
#[cfg(unix)]
pub fn socket_path() -> Result<PathBuf> {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        let dir = PathBuf::from(runtime).join("darwaza");
        std::fs::create_dir_all(&dir).with_context(|| format!("создание {}", dir.display()))?;
        return Ok(dir.join("agent.sock"));
    }
    Ok(crate::paths::state_dir()?.join("agent.sock"))
}

/// Прочитать токен или создать новый.
///
/// Права выставляются **до** записи содержимого: создать файл, положить в
/// него секрет и только потом закрыть доступ — значит оставить окно, в
/// котором его успеет прочитать посторонний.
pub fn ensure_token() -> Result<String> {
    let path = token_path()?;
    // Старый токен из Roaming не оставляем лежать: его могли скопировать
    // вместе с профилем на другую машину, и он не должен остаться рабочим.
    #[cfg(windows)]
    {
        if let Ok(old) = roaming_token_path() {
            if old != path {
                std::fs::remove_file(old).ok();
            }
        }
    }
    ensure_token_at(&path)
}

/// То же для заданного файла. Отдельно от `ensure_token` затем, чтобы тест
/// мог работать во временной папке и не трогать настоящий токен разработчика
/// (и не удалять его старую копию в Roaming на Windows).
pub fn ensure_token_at(path: &std::path::Path) -> Result<String> {
    let path = path.to_path_buf();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim().to_string();
        if !trimmed.is_empty() {
            // Токен мог быть создан прежней версией с правами каталога.
            #[cfg(windows)]
            {
                crate::winsec::restrict_to_current_user(&path)
                    .with_context(|| format!("права на {}", path.display()))?;
            }
            return Ok(trimmed);
        }
    }

    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("нет случайности: {e}"))?;
    let token = hex(&bytes);

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_private(&path, &token)?;
    Ok(token)
}

/// Записать файл, доступный только владельцу.
#[cfg(unix)]
fn write_private(path: &std::path::Path, contents: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("создание {}", path.display()))?;
    file.write_all(contents.as_bytes())?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, contents: &str) -> Result<()> {
    // Сначала пустой файл и замок на него, потом секрет: в обратном порядке
    // осталось бы окно, в котором токен лежит с правами каталога.
    std::fs::write(path, "").with_context(|| format!("создание {}", path.display()))?;
    #[cfg(windows)]
    {
        crate::winsec::restrict_to_current_user(path)
            .with_context(|| format!("права на {}", path.display()))?;
    }
    std::fs::write(path, contents).with_context(|| format!("запись {}", path.display()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Сравнение токенов за постоянное время.
///
/// Обычное `==` прекращает сравнение на первом несовпавшем байте, и по
/// времени ответа токен подбирается по одному символу. Здесь дешевле пройти
/// строку целиком, чем объяснять потом, как утекли ключи от боевых серверов.
pub fn token_matches(expected: &str, provided: &str) -> bool {
    let a = expected.as_bytes();
    let b = provided.as_bytes();
    // Разная длина — уже несовпадение, но сравнение всё равно доводим до
    // конца по длине ожидаемого, чтобы не подсказать её замером.
    let mut diff = (a.len() ^ b.len()) as u8;
    for (i, expected_byte) in a.iter().enumerate() {
        // Недостающие байты заменяем нулём, а не прерываемся: выход раньше
        // времени и есть та самая утечка длины через замер.
        let other = b.get(i).copied().unwrap_or(0);
        diff |= expected_byte ^ other;
    }
    diff == 0
}

#[cfg(test)]
mod gone_tests {
    use super::*;

    /// Невидимое в плане становится видимым: человек подтверждает то, что
    /// выполнится (A5).
    #[test]
    fn invisible_characters_in_a_plan_are_shown() {
        assert_eq!(visible("ls /tmp"), "ls /tmp");
        assert_eq!(visible("имя\n\tотступ"), "имя\n\tотступ");
        assert_eq!(visible("rm \u{202E}fdp"), "rm ⟨U+202E⟩fdp");
        assert_eq!(
            visible("a\u{200B}b\u{00A0}c\r"),
            "a⟨U+200B⟩b⟨U+00A0⟩c⟨U+000D⟩"
        );
        assert_eq!(visible("\u{1b}[2K"), "⟨U+001B⟩[2K");

        let steps = vec![
            PlanStep::run("rm /srv\u{00A0}/x"),
            PlanStep::edit("записать /etc/\u{200D}a", diff::diff("a\n", "a\u{2066}\n")),
        ];
        let plan = PendingPlan::new(1, "web", "за\u{202E}чем", steps).for_display();
        assert_eq!(plan.intent, "за⟨U+202E⟩чем");
        assert_eq!(plan.steps[0].title, "rm /srv⟨U+00A0⟩/x");
        assert_eq!(plan.steps[1].title, "записать /etc/⟨U+200D⟩a");
        assert!(plan.steps[1]
            .diff
            .as_ref()
            .unwrap()
            .contains(&diff::DiffLine::Added {
                text: "a⟨U+2066⟩".into()
            }));
    }

    /// Длинное пояснение не вытесняет шаги из окна, а шаги не усекаются.
    #[test]
    fn a_long_intent_is_cut_but_steps_are_not() {
        let long = "я".repeat(5000);
        let plan = PendingPlan::new(1, "web", long.clone(), vec![PlanStep::run(long.clone())])
            .for_display();
        assert_eq!(plan.intent.chars().count(), INTENT_MAX_CHARS + 1);
        assert_eq!(plan.steps[0].title, long);
    }

    fn plan(id: &str) -> PendingPlan {
        let mut p = PendingPlan::new(1, "web", "проверка", Vec::new());
        p.id = id.into();
        p
    }

    /// Вызов агента отброшен посреди ожидания: план уходит из очереди, окно
    /// получает «cancelled».
    #[tokio::test]
    async fn dropped_wait_removes_the_plan_and_reports_cancelled() {
        let queue = PlanQueue::new();
        let _rx = queue.enqueue(plan("p1")).await;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let guard = GoneGuard::new(queue.clone(), "p1".into(), move |r| sink.lock().unwrap().push(r));

        drop(guard);
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        assert_eq!(queue.count().await, 0);
        assert_eq!(*seen.lock().unwrap(), vec![PlanGoneReason::Cancelled]);
    }

    #[tokio::test]
    async fn answered_plan_stays_silent_and_expiry_reports_expired() {
        let queue = PlanQueue::new();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let mut guard = GoneGuard::new(queue.clone(), "p2".into(), move |r| sink.lock().unwrap().push(r));
        guard.disarm();
        drop(guard);
        tokio::task::yield_now().await;
        assert!(seen.lock().unwrap().is_empty());

        let sink = seen.clone();
        let mut guard = GoneGuard::new(queue, "p3".into(), move |r| sink.lock().unwrap().push(r));
        guard.finish(PlanGoneReason::Expired);
        drop(guard);
        tokio::task::yield_now().await;
        assert_eq!(*seen.lock().unwrap(), vec![PlanGoneReason::Expired]);
    }

    #[test]
    fn event_payload_has_lowercase_reason() {
        let json = serde_json::to_string(&PlanGone { id: "x".into(), reason: PlanGoneReason::Expired }).unwrap();
        assert_eq!(json, r#"{"id":"x","reason":"expired"}"#);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    #[async_trait::async_trait]
    impl AgentHandler for Echo {
        async fn handle(&self, method: &str, _params: serde_json::Value) -> AgentResponse {
            AgentResponse::ok(serde_json::json!({ "echo": method }))
        }
    }

    /// Обработчик, который возвращает, кого он видит в `CALLER`.
    struct WhoAsked;

    #[async_trait::async_trait]
    impl AgentHandler for WhoAsked {
        async fn handle(&self, _method: &str, _params: serde_json::Value) -> AgentResponse {
            let caller = CALLER.try_with(Clone::clone).unwrap_or_default();
            AgentResponse::ok(serde_json::json!({
                "client": caller.client,
                "agent": caller.agent,
                "session": caller.session,
            }))
        }
    }

    /// Имя сессии, клиент и сессия доходят от запроса до обработчика, а без них
    /// остаются пустыми — слово «неизвестно» пишет окно на языке интерфейса.
    #[tokio::test]
    async fn the_caller_reaches_the_handler_and_stays_empty_when_unnamed() {
        let (client, server) = tokio::io::duplex(4096);
        let task = tokio::spawn(serve_connection(server, Arc::new(WhoAsked), "tok".into(), None));
        let (read, mut write) = tokio::io::split(client);
        let mut lines = BufReader::new(read).lines();

        write
            .write_all(
                b"{\"token\":\"tok\",\"method\":\"hosts.plan\",\"client\":\"claude-code\",\"agent\":\"darwaza-cyber\",\"session\":\"47f12-767f\"}\n\
                  {\"token\":\"tok\",\"method\":\"hosts.plan\"}\n",
            )
            .await
            .unwrap();

        let named: serde_json::Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(named["result"]["client"], "claude-code");
        assert_eq!(named["result"]["agent"], "darwaza-cyber");
        assert_eq!(named["result"]["session"], "47f12-767f");

        let anonymous: serde_json::Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(anonymous["result"]["client"], "");
        assert_eq!(anonymous["result"]["session"], "");

        // Оба конца закрываем: без `lines` сервер не увидит конец потока.
        drop(write);
        drop(lines);
        task.await.unwrap().unwrap();
    }

    /// Ждёт ухода агента, как ожидание решения по плану, и потом «доделывает».
    struct WaitsForLeave(tokio::sync::mpsc::UnboundedSender<&'static str>);

    #[async_trait::async_trait]
    impl AgentHandler for WaitsForLeave {
        async fn handle(&self, _method: &str, _params: serde_json::Value) -> AgentResponse {
            self.0.send("started").unwrap();
            caller_left().await;
            // Обработчик обязан пережить уход: обрыв подтверждённого плана на
            // полпути хуже, чем его завершение без зрителя.
            tokio::task::yield_now().await;
            self.0.send("finished").unwrap();
            AgentResponse::ok(serde_json::Value::Null)
        }
    }

    /// Агент закрыл соединение — ожидание узнаёт об этом, а обработчик не
    /// обрывается (A6).
    #[tokio::test]
    async fn a_waiting_handler_learns_that_the_agent_left() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut client, server) = tokio::io::duplex(4096);
        let task = tokio::spawn(serve_connection(
            server,
            Arc::new(WaitsForLeave(tx)),
            "tok".into(),
            None,
        ));
        client
            .write_all(b"{\"token\":\"tok\",\"method\":\"hosts.plan\"}\n")
            .await
            .unwrap();
        assert_eq!(rx.recv().await, Some("started"));
        drop(client);

        let done = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await;
        assert_eq!(done.expect("уход агента не замечен"), Some("finished"));
        // Писать ответ уже некуда — ошибка записи здесь нормальна.
        let _ = task.await.unwrap();
    }

    /// Обмен по любому потоку байтов, а не только по unix-сокету: на нём же
    /// держится именованный канал Windows (#160), который на Linux не поднять.
    #[tokio::test]
    async fn connection_logic_works_over_any_byte_stream() {
        let (client, server) = tokio::io::duplex(4096);
        let task = tokio::spawn(serve_connection(server, Arc::new(Echo), "tok".into(), None));

        let (read, mut write) = tokio::io::split(client);
        let mut lines = BufReader::new(read).lines();
        write
            .write_all(b"{\"token\":\"tok\",\"method\":\"hosts.list\"}\n{\"token\":\"bad\",\"method\":\"x\"}\n")
            .await
            .unwrap();
        let ok: serde_json::Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(ok["result"]["echo"].as_str(), Some("hosts.list"));
        let refused: serde_json::Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(refused["error"].as_str(), Some("доступ не разрешён"));

        drop(write);
        drop(lines);
        task.await.unwrap().unwrap();
    }

    #[test]
    fn pipe_name_hides_the_token() {
        let name = pipe_name("secret-token");
        assert!(name.starts_with(r"\\.\pipe\darwaza-agent-"));
        assert!(!name.contains("secret"));
        assert_ne!(name, pipe_name("another-token"));
    }

    #[test]
    fn token_is_long_enough_to_be_pointless_to_guess() {
        let token = hex(&[0xabu8; TOKEN_BYTES]);
        assert_eq!(token.len(), TOKEN_BYTES * 2, "32 байта в hex — 64 символа");
    }

    #[test]
    fn matching_accepts_only_the_exact_token() {
        let token = "a".repeat(64);
        assert!(token_matches(&token, &token));
        assert!(!token_matches(&token, &"a".repeat(63)), "короче");
        assert!(!token_matches(&token, &format!("{token}x")), "длиннее");
        assert!(
            !token_matches(&token, &("b".to_string() + &"a".repeat(63))),
            "первый байт"
        );
        assert!(
            !token_matches(&token, &("a".repeat(63) + "b")),
            "последний байт — именно его пропустило бы раннее прекращение сравнения"
        );
        assert!(!token_matches(&token, ""), "пустой");
    }

    #[test]
    fn hex_encoding_is_lowercase_and_fixed_width() {
        // Ведущий ноль обязан сохраниться: иначе токены разной длины и
        // сравнение по длине начнёт подсказывать содержимое.
        assert_eq!(hex(&[0x00, 0x0f, 0xff]), "000fff");
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Канал: локальный сокет
// ─────────────────────────────────────────────────────────────────────────

use serde::{Deserialize, Serialize};

/// Запрос от посредника. Одна строка JSON — один запрос.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRequest {
    /// Токен присылается в **каждом** запросе, а не один раз при
    /// подключении: соединение может пережить смену токена, и «однажды
    /// впустили» не должно значить «впускаем навсегда».
    pub token: String,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
    /// Как назвался агент (`clientInfo.name` из MCP). Со слов самого агента,
    /// проверить нечем — поэтому только для показа, решений на нём не строим.
    #[serde(default)]
    pub client: Option<String>,
    /// Имя сессии агента (`darwaza-cyber`): так человек отличает параллельные
    /// сессии. Тоже со слов самого агента, только для показа.
    #[serde(default)]
    pub agent: Option<String>,
    /// Идентификатор сессии агента, одинаковый у всех её запросов.
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl AgentResponse {
    pub fn ok(value: serde_json::Value) -> Self {
        Self {
            result: Some(value),
            error: None,
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            result: None,
            error: Some(message.into()),
        }
    }
}

/// Разобрать строку запроса и проверить токен.
///
/// Отдельная функция, потому что это единственное место, где решается
/// «пускать или нет», и его надо уметь проверить тестом без сокета.
pub fn authorize(expected_token: &str, line: &str) -> Result<AgentRequest, AgentResponse> {
    let request: AgentRequest =
        serde_json::from_str(line).map_err(|_| AgentResponse::failed("запрос не разбирается"))?;

    if !token_matches(expected_token, &request.token) {
        // Сообщение одинаковое и скупое: подсказывать, что именно не так —
        // длина, формат или содержимое, — значит помогать подбирать.
        return Err(AgentResponse::failed("доступ не разрешён"));
    }
    Ok(request)
}

#[cfg(test)]
mod channel_tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn valid_request_passes() {
        let line = format!(r#"{{"token":"{TOKEN}","method":"hosts.list"}}"#);
        let request = authorize(TOKEN, &line).expect("должен пройти");
        assert_eq!(request.method, "hosts.list");
    }

    #[test]
    fn wrong_token_is_refused_with_the_same_message_as_garbage() {
        // Разные сообщения на «неверный токен» и «кривой запрос» рассказали бы
        // перебирающему, что он хотя бы попал в формат.
        let wrong = format!(r#"{{"token":"{}","method":"hosts.list"}}"#, "f".repeat(64));
        let refused = authorize(TOKEN, &wrong).expect_err("не должен пройти");
        assert_eq!(refused.error.as_deref(), Some("доступ не разрешён"));
        assert!(
            refused.result.is_none(),
            "при отказе результата быть не должно"
        );
    }

    #[test]
    fn missing_token_is_refused() {
        let line = r#"{"method":"hosts.list"}"#;
        assert!(authorize(TOKEN, line).is_err(), "без токена — отказ");
    }

    #[test]
    fn garbage_does_not_panic() {
        // На вход приходит что угодно: посредник может быть чужой программой.
        for line in ["", "не json", "{", "[]", "null", r#"{"token":123}"#] {
            assert!(
                authorize(TOKEN, line).is_err(),
                "должно быть отказано: {line:?}"
            );
        }
    }

    #[test]
    fn params_default_to_null_when_absent() {
        let line = format!(r#"{{"token":"{TOKEN}","method":"hosts.list"}}"#);
        let request = authorize(TOKEN, &line).expect("проходит");
        assert!(
            request.params.is_null(),
            "отсутствующие параметры — не ошибка"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Слушатель
// ─────────────────────────────────────────────────────────────────────────

use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tracing::{info, warn};

/// Имя канала агента на Windows (#160).
///
/// Именованные каналы Windows живут в одном общем пространстве имён на всю
/// машину, и создать канал с любым именем может кто угодно. Если бы имя было
/// постоянным, посторонний пользователь мог бы занять его раньше нас, и
/// `darwaza-mcp` отдал бы ему токен вместе с первым же запросом. Поэтому имя
/// выводится из токена: хеш, по которому токен не восстановить, а имя без
/// токена не угадать. Токен при этом всё равно проверяется в каждом запросе.
///
/// Функция чистая и доступна на всех системах — её проверяет обычный тест.
/// Посредник `darwaza-mcp` повторяет её намеренно (см. там).
pub fn pipe_name(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("darwaza-agent-pipe:{token}").as_bytes());
    format!(r"\\.\pipe\darwaza-agent-{}", &hex(&digest)[..32])
}

/// Поднять слушатель на именованном канале Windows.
#[cfg(windows)]
pub async fn serve(handler: Arc<dyn AgentHandler>, token: String) -> Result<PathBuf> {
    let name = pipe_name(&token);
    serve_pipe(name, handler, token).await
}

/// Поднять слушатель на заданном имени канала. Имя параметром — по той же
/// причине, что и путь в `serve_at`: тесты не должны драться за один канал.
#[cfg(windows)]
pub async fn serve_pipe(
    name: String,
    handler: Arc<dyn AgentHandler>,
    token: String,
) -> Result<PathBuf> {
    use crate::winsec::create_owner_only_pipe;
    use tokio::net::windows::named_pipe::NamedPipeServer;

    // Первый экземпляр создаётся с `first_pipe_instance`: если канал с этим
    // именем уже есть, создание не удастся — не станем слушать поверх чужого.
    // Удалённые клиенты (по SMB) не допускаются, а список доступа — только
    // текущему пользователю: имена каналов видны всем, и умолчание системы
    // (чтение для всех) здесь не годится. Список не построился — канал не
    // поднимается вовсе.
    let mut server = create_owner_only_pipe(&name, true)
        .with_context(|| format!("не удалось занять {name}: приложение запущено дважды?"))?;
    info!(target: "agent", "слушаю {name}");

    let pipe = name.clone();
    tokio::spawn(async move {
        let next_instance = || -> std::io::Result<NamedPipeServer> {
            create_owner_only_pipe(&pipe, false)
        };
        loop {
            if let Err(e) = server.connect().await {
                // Одна неудачная попытка не повод переставать слушать.
                warn!(target: "agent", "не принял соединение на {pipe}: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if let Ok(fresh) = next_instance() {
                    server = fresh;
                }
                continue;
            }
            // Следующий экземпляр поднимаем ДО передачи этого в работу: иначе
            // между двумя клиентами канал на мгновение исчезает, и второй
            // получает «не запущено».
            let connected = server;
            server = loop {
                match next_instance() {
                    Ok(fresh) => break fresh,
                    Err(e) => {
                        warn!(target: "agent", "не создал следующий экземпляр {pipe}: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                }
            };
            let handler = handler.clone();
            let token = token.clone();
            let peer = known_pid(crate::winsec::client_process_id(&connected).ok());
            tokio::spawn(async move {
                if let Err(e) = serve_connection(connected, handler, token, peer).await {
                    warn!(target: "agent", "соединение оборвалось: {e}");
                }
            });
        }
    });

    Ok(PathBuf::from(name))
}

/// Что умеет обработчик запросов агента.
///
/// Отдельная черта, а не прямой вызов: слушатель ничего не знает ни про SSH,
/// ни про базу. Так его можно проверить тестом с подставным обработчиком, не
/// поднимая половину приложения.
#[async_trait::async_trait]
pub trait AgentHandler: Send + Sync + 'static {
    async fn handle(&self, method: &str, params: serde_json::Value) -> AgentResponse;
}

/// Поднять слушатель на стандартном пути.
#[cfg(unix)]
pub async fn serve(handler: Arc<dyn AgentHandler>, token: String) -> Result<PathBuf> {
    serve_at(socket_path()?, handler, token).await
}

/// Поднять слушатель на заданном пути.
///
/// Путь параметром, а не внутри: слушатель не должен решать, где ему жить.
/// Иначе два одновременных теста дерутся за один сокет — и падает не тот, кто
/// виноват.
#[cfg(unix)]
pub async fn serve_at(
    path: PathBuf,
    handler: Arc<dyn AgentHandler>,
    token: String,
) -> Result<PathBuf> {
    // Прежний файл сокета мог остаться от аварийно завершившегося запуска.
    // Слушать поверх него нельзя, а молча удалять чужой файл — тем более.
    if path.exists() {
        if UnixStream::connect(&path).await.is_ok() {
            anyhow::bail!(
                "сокет {} уже занят: приложение запущено дважды?",
                path.display()
            );
        }
        std::fs::remove_file(&path).ok();
    }

    let listener = UnixListener::bind(&path)
        .with_context(|| format!("не удалось занять {}", path.display()))?;
    restrict_socket(&path)?;
    info!(target: "agent", "слушаю {}", path.display());

    let accept_path = path.clone();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let handler = handler.clone();
                    let token = token.clone();
                    // Номер процесса называет система: `SO_PEERCRED` на Linux,
                    // `LOCAL_PEEREPID` на macOS.
                    let pid = stream.peer_cred().ok().and_then(|c| c.pid());
                    let peer = known_pid(pid.and_then(|p| u32::try_from(p).ok()));
                    tokio::spawn(async move {
                        if let Err(e) = serve_connection(stream, handler, token, peer).await {
                            warn!(target: "agent", "соединение оборвалось: {e}");
                        }
                    });
                }
                Err(e) => {
                    // Одна неудачная попытка не повод переставать слушать:
                    // иначе первый же сбой тихо отключит агента навсегда.
                    warn!(target: "agent", "не принял соединение на {}: {e}", accept_path.display());
                }
            }
        }
    });

    Ok(path)
}

/// Ограничить доступ к сокету владельцем.
#[cfg(unix)]
fn restrict_socket(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("права на {}", path.display()))
}

#[cfg(not(unix))]
fn restrict_socket(_path: &std::path::Path) -> Result<()> {
    Ok(())
}

/// Сколько запросов одного соединения ждут, пока выполняется текущий.
const MAX_QUEUED: usize = 16;

/// Ноль система отвечает, когда процесс на том конце ей не виден (агент в своём
/// пространстве процессов, песочница): это «узнать не удалось».
fn known_pid(pid: Option<u32>) -> Option<u32> {
    pid.filter(|p| *p != 0)
}

/// Обслужить одно соединение. Не знает, что под ним — сокет unix или канал
/// Windows: нужен только поток байтов. `peer` — номер процесса на том конце.
async fn serve_connection<S>(
    stream: S,
    handler: Arc<dyn AgentHandler>,
    token: String,
    peer: Option<u32>,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();

    // Пока обработчик занят, соединение продолжаем читать: только так видно,
    // что агент ушёл (A6). Пришедшие за это время запросы ждут здесь.
    let mut queued = std::collections::VecDeque::new();
    let (left_tx, left_rx) = tokio::sync::watch::channel(false);
    let mut open = true;

    loop {
        let line = match queued.pop_front() {
            Some(line) => line,
            None if !open => break,
            None => match lines.next_line().await? {
                Some(line) => line,
                None => break,
            },
        };
        if line.trim().is_empty() {
            continue;
        }
        let response = match authorize(&token, &line) {
            Ok(request) => {
                let caller = Caller {
                    peer,
                    ..Caller::from_request(&request)
                };
                let work = CALLER.scope(
                    caller,
                    CALLER_LEFT.scope(
                        left_rx.clone(),
                        handler.handle(&request.method, request.params),
                    ),
                );
                tokio::pin!(work);
                loop {
                    tokio::select! {
                        response = &mut work => break response,
                        next = lines.next_line(), if open && queued.len() < MAX_QUEUED => match next {
                            Ok(Some(line)) => queued.push_back(line),
                            // Обработчик не обрываем: подтверждённый план,
                            // брошенный на полпути, хуже выполненного без
                            // зрителя. Отменяется только ожидание решения.
                            Ok(None) | Err(_) => {
                                open = false;
                                queued.clear();
                                let _ = left_tx.send(true);
                            }
                        },
                    }
                }
            }
            Err(refusal) => refusal,
        };
        let mut out = serde_json::to_vec(&response)?;
        out.push(b'\n');
        write.write_all(&out).await?;
        write.flush().await?;
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// Подтверждение изменений (#205)
// ─────────────────────────────────────────────────────────────────────────

use std::collections::HashMap;
use tokio::sync::{oneshot, Mutex};

/// Кто прислал запрос. Нужен окну подтверждения: «агент просит» без имени и
/// сессии не отличает двух агентов, работающих одновременно.
#[derive(Debug, Clone, Default)]
pub struct Caller {
    pub client: String,
    pub agent: String,
    pub session: String,
    /// Процесс на том конце соединения — со слов системы, не из запроса.
    /// Только для порядка задач в очереди сервера: на доверие, видимость и
    /// журнал не влияет.
    pub peer: Option<u32>,
}

impl Caller {
    pub fn from_request(request: &AgentRequest) -> Self {
        // Пустая строка, а не заглушка: слово «неизвестно» говорит окно на
        // языке интерфейса, а Rust подставил бы русское посреди узбекского.
        let caller = Self {
            client: shown(request.client.as_deref()),
            agent: shown(request.agent.as_deref()),
            session: shown(request.session.as_deref()),
            peer: None,
        };
        if caller.session.is_empty() {
            // Агент (`darwaza-mcp`) всегда присылает сессию: пусто здесь значит,
            // что запрос пришёл не от него или поле потерялось по дороге.
            tracing::warn!(target: "agent", "запрос агента без сессии и клиента");
        }
        caller
    }
}

/// Невидимые и меняющие направление символы: категории `Cf` (форматирующие —
/// в том числе U+202E «справа налево», из-за которого подпись читается
/// зеркально), `Zl` и `Zp` (разделители строк и абзацев).
///
/// `char::is_control` — это только `Cc`, и всё перечисленное проходит мимо него.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x034F
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180D
            | 0x2800
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFFA0
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x16FE4
            | 0x1BCA0..=0x1BCA3
            | 0x1D159
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// Текст от агента — в окно подтверждения, невидимое сделать видимым (A5).
///
/// Не вырезаем, а показываем `⟨U+202E⟩`: команда с таким символом выполнится
/// вместе с ним, и человек должен видеть, что он там есть. Пробелы, кроме
/// обычного, тоже: `rm -rf /srv<NBSP>/x` выглядит как два пути, а это один.
/// Перевод строки и табуляция остаются — окно показывает их как есть.
fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let plain = matches!(c, ' ' | '\n' | '\t');
        if !plain && (c.is_control() || c.is_whitespace() || is_invisible(c)) {
            out.push_str(&format!("⟨U+{:04X}⟩", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// Длиннее этого пояснение агента не показываем: оно стоит над шагами и
/// вытеснило бы из окна то, что подтверждается.
const INTENT_MAX_CHARS: usize = 1000;

/// Строка от агента — в окно человеку. Режем длину и убираем управляющие
/// символы: имя клиента выводится рядом с кнопкой «подтвердить», и длинная
/// или многострочная подпись могла бы вытеснить из вида то, что подтверждается.
fn shown(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .take(64)
        .collect();
    cleaned.trim().to_string()
}

tokio::task_local! {
    /// Вызывающий в рамках одного запроса. Через локальную переменную задачи, а
    /// не параметром: иначе его пришлось бы протаскивать через два десятка
    /// инструментов ради одной строки в окне подтверждения.
    pub static CALLER: Caller;

    /// `true` — агент закрыл соединение, отвечать некому.
    static CALLER_LEFT: tokio::sync::watch::Receiver<bool>;
}

/// Дождаться ухода агента (A6). Вне соединения не завершается никогда.
///
/// Нужна ожиданию решения: план ушедшего агента подтверждать нельзя — итог
/// увидеть некому, а остановить его уже не сможет тот, кто его придумал.
/// Выполнить `work` с теми же «кто звонит» и «ушёл ли он», что у текущего
/// запроса: задача, вынесенная в свою (`spawn`), иначе их потеряла бы.
pub async fn with_caller<F: std::future::Future>(
    caller: Caller,
    left: Option<tokio::sync::watch::Receiver<bool>>,
    work: F,
) -> F::Output {
    CALLER
        .scope(caller, async move {
            match left {
                Some(left) => CALLER_LEFT.scope(left, work).await,
                None => work.await,
            }
        })
        .await
}

/// Текущие «кто звонит» и «ушёл ли он» — для `with_caller`.
pub fn current_caller() -> (Caller, Option<tokio::sync::watch::Receiver<bool>>) {
    (
        CALLER.try_with(Clone::clone).unwrap_or_default(),
        CALLER_LEFT.try_with(Clone::clone).ok(),
    )
}

pub async fn caller_left() {
    if let Ok(mut left) = CALLER_LEFT.try_with(Clone::clone) {
        if left.wait_for(|gone| *gone).await.is_ok() {
            return;
        }
    }
    std::future::pending().await
}

/// Вид шага плана. Определяет Rust, интерфейс его не переопределяет.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepKind {
    /// Запись файла.
    Edit,
    /// Команда проходит проверку «только читает».
    Check,
    /// Действие над службой: `systemctl`, `service`.
    Service,
    /// Всё остальное, что меняет.
    Run,
    /// Запрещено правилами насовсем. **Не выполняется ни при каких условиях.**
    Blocked,
    /// Стоит после заблокированного шага и поэтому не выполнится.
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub kind: StepKind,
    /// Команда или путь — целиком, интерфейс усекать не должен.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    /// Машинный вид причины запрета: окно показывает её на языке интерфейса, а
    /// `blocked_reason` (по-русски) остаётся запасным текстом.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_arg: Option<String>,
    /// О чём предупредить: шаг выполнится, но касается закрытого файла —
    /// `secret_file`, `secret_mask`, `secret_archive`, `secret_replace`
    /// (`secrets::Notice`). Шаг с ним спрашивает и при «доверии на время».
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice_code: Option<&'static str>,
    /// Разница, если шаг — правка файла. Строки «было/стало» человек читает
    /// глазами, а команду записи ему пришлось бы выполнять в уме.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<Vec<diff::DiffLine>>,
}

impl PlanStep {
    fn plain(kind: StepKind, title: impl Into<String>) -> Self {
        let title = title.into();
        let notice_code = match kind {
            StepKind::Blocked | StepKind::Skipped => None,
            _ => secrets::notice(&title).map(secrets::Notice::code),
        };
        Self {
            kind,
            title,
            notice_code,
            blocked_reason: None,
            blocked_code: None,
            blocked_arg: None,
            diff: None,
        }
    }

    /// Шаг, меняющий что-то, без более точного вида.
    pub fn run(title: impl Into<String>) -> Self {
        Self::plain(StepKind::Run, title)
    }

    /// Тот же шаг с предупреждением, которого по одному тексту не видно.
    pub fn with_notice(self, notice: secrets::Notice) -> Self {
        Self {
            notice_code: Some(notice.code()),
            ..self
        }
    }

    /// Правка файла с разницей.
    pub fn edit(title: impl Into<String>, diff: Vec<diff::DiffLine>) -> Self {
        Self {
            diff: Some(diff),
            ..Self::plain(StepKind::Edit, title)
        }
    }

    /// Выполнится ли шаг, если план подтвердят.
    pub fn will_run(&self) -> bool {
        !matches!(self.kind, StepKind::Blocked | StepKind::Skipped)
    }
}

/// Строка файловой операции — шаг без более точного вида.
impl From<String> for PlanStep {
    fn from(title: String) -> Self {
        Self::run(title)
    }
}

/// Разложить команды плана по видам.
///
/// Всё, что стоит после первого запрещённого шага, помечается `Skipped`:
/// исполнение остановится перед ним, и показывать такие шаги как обычные
/// значило бы обещать человеку то, чего не будет. Пропускать запрещённый
/// шаг и идти дальше нельзя — следующие могут рассчитывать на его результат.
pub fn classify_steps(commands: &[String]) -> Vec<PlanStep> {
    let mut stopped = false;
    commands
        .iter()
        .map(|command| {
            if stopped {
                return PlanStep::plain(StepKind::Skipped, command);
            }
            if let Some(forbidden) = safety::forbidden_detail(command) {
                stopped = true;
                return PlanStep {
                    blocked_reason: Some(forbidden.reason),
                    blocked_code: Some(forbidden.code.to_string()),
                    blocked_arg: forbidden.arg,
                    ..PlanStep::plain(StepKind::Blocked, command)
                };
            }
            PlanStep::plain(safety::step_kind(command), command)
        })
        .collect()
}

/// Сколько шагов с начала плана разрешено выполнять: все до первого
/// запрещённого. Исполнитель идёт именно по этому числу, а не по собственному
/// представлению о запретном: «что выполняется» и «что показано человеку»
/// решает одно и то же место.
pub fn runnable_prefix(steps: &[PlanStep]) -> usize {
    steps.iter().take_while(|step| step.will_run()).count()
}

/// План изменений, ожидающий решения человека.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlan {
    pub id: String,
    /// Хост плана по `id` — имя не уникально, и адрес в окне должен быть того
    /// хоста, на котором план выполнится.
    pub host_id: i64,
    pub host: String,
    /// Адрес и пользователь хоста, чтобы окно не искало их по имени само.
    pub host_address: String,
    pub host_user: String,
    /// Как назвался агент и из какой он сессии — со слов агента.
    pub client: String,
    /// Имя сессии агента; пусто, если не назвалась.
    pub agent: String,
    pub session: String,
    /// Зачем это делается — словами агента. Человек подтверждает замысел, а
    /// не набор строк, и без объяснения решение принимается вслепую.
    pub intent: String,
    pub steps: Vec<PlanStep>,
    /// Когда план будет отклонён сам, Unix-миллисекунды. Ставится в момент
    /// постановки в очередь и совпадает с настоящим сроком ожидания.
    pub expires_at: i64,
    /// Можно ли пропустить без окна при «доверии на время». Не уходит в окно.
    /// Удаление ставит `false` само, остальное проверяет `safety::trust_exempt`.
    #[serde(skip)]
    pub trustable: bool,
    /// Места на этом компьютере, которых касается операция. Не уходит в окно.
    #[serde(skip)]
    pub local: Vec<LocalUse>,
    /// У сервера включена очередь (#318): окно пишет, что план может встать в
    /// очередь, и сколько он в ней проживёт. Ставит ядро, не агент.
    pub queue: Option<QueueNote>,
    /// Короткий текст для уведомления, который задал сам запрос («sudo restart:
    /// nginx»). Только у плана службы: проверка конфигурации там идёт до вопроса,
    /// последний шаг читает, меняет один — такой план считается простым. Не
    /// уходит в окно.
    #[serde(skip)]
    pub short: Option<String>,
    /// Вес в очереди сервера (#333). Ставит ядро по своим спискам; не названо —
    /// тяжёлая. Не уходит в окно.
    #[serde(skip)]
    pub weight: weight::Weight,
    /// Процесс агента (`Caller::peer`): для порядка в очереди. Не уходит в окно.
    #[serde(skip)]
    pub peer: Option<u32>,
}

/// Что окну сказать об очереди сервера. Текст собирает окно из этих чисел.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueNote {
    /// Сколько задач план правда будет ждать: идущая и ждущие. Ноль — начнётся
    /// сразу.
    pub ahead: usize,
    /// Сколько подтверждённый план ждёт в очереди, не дольше.
    pub ttl_secs: u64,
    /// План лёгкий: тяжёлых и порога нагрузки не ждёт (#333).
    pub light: bool,
    /// Идущая задача, рядом с которой пойдёт лёгкий план.
    pub beside: Option<Beside>,
}

/// Идущая тяжёлая задача другой сессии агента, как её видит окно плана.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Beside {
    pub job_id: String,
    /// Замысел словами агента, очищен от невидимого.
    pub intent: String,
}

/// Событие `agent://plan_queue`: у плана, ждущего ответа, изменилась очередь.
#[derive(Debug, Clone, Serialize)]
pub struct PlanQueueChange<'a> {
    pub id: &'a str,
    pub queue: &'a QueueNote,
}

pub const PLAN_QUEUE_EVENT: &str = "agent://plan_queue";

/// Место на этом компьютере, которое читает или пишет операция агента.
#[derive(Debug, Clone)]
pub struct LocalUse {
    pub path: PathBuf,
    /// `true` — запись (скачивание), `false` — чтение (загрузка на сервер).
    pub write: bool,
}

impl PendingPlan {
    /// Остальное — адрес, клиента, срок — подставит очередь в момент показа.
    pub fn new(
        host_id: i64,
        host: impl Into<String>,
        intent: impl Into<String>,
        steps: Vec<PlanStep>,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            host_id,
            host: host.into(),
            host_address: String::new(),
            host_user: String::new(),
            client: String::new(),
            agent: String::new(),
            session: String::new(),
            intent: intent.into(),
            steps,
            expires_at: 0,
            trustable: true,
            local: Vec::new(),
            queue: None,
            short: None,
            weight: weight::Weight::default(),
            peer: None,
        }
    }

    /// Вид для окна: в каждом тексте от агента невидимое сделано видимым.
    ///
    /// Только показ. Выполняется то, что прислал агент, — исполнитель берёт
    /// команды не отсюда.
    pub fn for_display(mut self) -> Self {
        let mut intent = visible(&self.intent);
        if intent.chars().count() > INTENT_MAX_CHARS {
            intent = intent.chars().take(INTENT_MAX_CHARS).collect();
            intent.push('…');
        }
        self.intent = intent;
        for step in &mut self.steps {
            step.title = visible(&step.title);
            step.blocked_reason = step.blocked_reason.as_deref().map(visible);
            step.blocked_arg = step.blocked_arg.as_deref().map(visible);
            for line in step.diff.iter_mut().flatten() {
                let text = line.text_mut();
                *text = visible(text);
            }
        }
        self
    }
}

/// Почему план исчез из очереди без подтверждения (#257).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanGoneReason {
    /// Не дождались решения за `PLAN_DECISION_TIMEOUT`.
    Expired,
    /// Человек отклонил (кнопкой или «отклонить всё»).
    Rejected,
    /// Агент ушёл, не дождавшись: сессия закрыта, вызов оборван.
    Cancelled,
    /// Человек подтвердил кнопкой в уведомлении (#319): карточку убрать, итог
    /// придёт обычным событием результата.
    Approved,
}

/// Событие `agent://plan_gone`: карточка плана больше не действует.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanGone {
    pub id: String,
    pub reason: PlanGoneReason,
}

pub const PLAN_GONE_EVENT: &str = "agent://plan_gone";

/// Страж плана в очереди. Если ожидание оборвалось (вызов агента отброшен),
/// план убирается из очереди и окно узнаёт об этом: без стража карточка висела
/// бы с живой кнопкой «Подтвердить», нажатие на которую никому не нужно.
pub struct GoneGuard {
    queue: PlanQueue,
    id: String,
    notify: Option<Box<dyn FnOnce(PlanGoneReason) + Send>>,
}

impl GoneGuard {
    pub fn new(
        queue: PlanQueue,
        id: String,
        notify: impl FnOnce(PlanGoneReason) + Send + 'static,
    ) -> Self {
        Self { queue, id, notify: Some(Box::new(notify)) }
    }

    /// Ответ получен — сообщать нечего.
    pub fn disarm(&mut self) {
        self.notify = None;
    }

    /// Закончили сами с известной причиной.
    pub fn finish(&mut self, reason: PlanGoneReason) {
        if let Some(notify) = self.notify.take() {
            notify(reason);
        }
    }
}

impl Drop for GoneGuard {
    fn drop(&mut self) {
        if let Some(notify) = self.notify.take() {
            let queue = self.queue.clone();
            let id = std::mem::take(&mut self.id);
            tokio::spawn(async move {
                queue.forget(&id).await;
                notify(PlanGoneReason::Cancelled);
            });
        }
    }
}

/// Решение человека.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanVerdict {
    /// Подтверждено. Рядом с какой идущей задачей — человек не видел (в
    /// уведомлении её нет) или её не было.
    Approved,
    /// Подтверждено в окне, где была названа идущая задача с этим номером.
    ApprovedBeside(String),
    Rejected,
}

/// Планы, ожидающие ответа.
#[derive(Clone, Default)]
pub struct PlanQueue {
    pending: std::sync::Arc<Mutex<HashMap<String, Waiting>>>,
    /// Программа закрывается: новых планов и ответов больше нет. Меняется и
    /// читается под замком `pending`.
    closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// План вместе с тем, кто ждёт по нему ответа.
///
/// Хранить один только канал ответа было бы дешевле, но тогда окну нечего
/// показывать: подтверждать план, которого не видно, — то же самое, что
/// подтверждать вслепую.
struct Waiting {
    plan: PendingPlan,
    responder: oneshot::Sender<PlanVerdict>,
    /// Номера идущих задач, которые окно показывало у этого плана.
    shown: Vec<String>,
}

impl Waiting {
    /// Запомнить задачу, которую сейчас показывает окно.
    fn note_shown(&mut self) {
        let beside = self.plan.queue.as_ref().and_then(|q| q.beside.as_ref());
        if let Some(id) = beside.map(|b| &b.job_id) {
            if !self.shown.contains(id) {
                self.shown.push(id.clone());
            }
        }
    }
}

impl PlanQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Поставить план в очередь и получить ожидание ответа.
    pub async fn enqueue(&self, plan: PendingPlan) -> oneshot::Receiver<PlanVerdict> {
        let (tx, rx) = oneshot::channel();
        let mut pending = self.pending.lock().await;
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            // Отправитель пропадает здесь же: ждущий сразу узнаёт, что ответа не будет.
            return rx;
        }
        let id = plan.id.clone();
        let mut waiting = Waiting {
            plan,
            responder: tx,
            shown: Vec::new(),
        };
        waiting.note_shown();
        pending.insert(id, waiting);
        rx
    }

    /// Пересчитать, что окно говорит об очереди у планов этого сервера, и
    /// отдать изменившееся в `send`. `again` — план, о котором сообщить в любом
    /// случае: очередь могла измениться, пока его показывали.
    ///
    /// Всё под одним замком: последнее сообщение всегда о последнем состоянии.
    pub async fn update_queue(
        &self,
        host_id: i64,
        again: Option<&str>,
        look: impl Fn(&PendingPlan) -> (usize, Option<Beside>),
        send: impl Fn(&str, &QueueNote),
    ) {
        let mut pending = self.pending.lock().await;
        for (id, waiting) in pending.iter_mut() {
            if waiting.plan.host_id != host_id || waiting.plan.queue.is_none() {
                continue;
            }
            let (ahead, beside) = look(&waiting.plan);
            if let Some(note) = waiting.plan.queue.as_mut() {
                let same = note.ahead == ahead && note.beside == beside;
                if same && again != Some(id.as_str()) {
                    continue;
                }
                note.ahead = ahead;
                note.beside = beside;
            }
            waiting.note_shown();
            if let Some(note) = &waiting.plan.queue {
                send(id, note);
            }
        }
    }

    /// Что сейчас ждёт ответа — для окна подтверждения.
    ///
    /// Порядок по времени постановки: человек отвечает на то, что пришло
    /// раньше, а не на то, что случайно оказалось первым в отображении.
    pub async fn list(&self) -> Vec<PendingPlan> {
        let mut plans: Vec<PendingPlan> = self
            .pending
            .lock()
            .await
            .values()
            .map(|w| w.plan.clone())
            .collect();
        // По времени постановки (срок отсчитывается от неё), а не по случайному
        // номеру: окно показывает первым того, кто ждёт дольше.
        plans.sort_by(|a, b| a.expires_at.cmp(&b.expires_at).then_with(|| a.id.cmp(&b.id)));
        plans
    }

    /// Ответить на план. `false` — такого плана уже нет.
    pub async fn resolve(&self, id: &str, verdict: PlanVerdict) -> bool {
        match self.pending.lock().await.remove(id) {
            Some(waiting) => {
                let verdict = match verdict {
                    // Номера, которого окно не показывало, человек видеть не мог.
                    PlanVerdict::ApprovedBeside(job) if !waiting.shown.contains(&job) => {
                        PlanVerdict::Approved
                    }
                    other => other,
                };
                waiting.responder.send(verdict).is_ok()
            }
            None => false,
        }
    }

    /// Программа закрывается: убрать все планы без ответа и новых не принимать.
    /// После этого подтвердить нельзя ничего.
    pub async fn close(&self) {
        let mut pending = self.pending.lock().await;
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        pending.clear();
    }

    /// Убрать план без ответа (агент ушёл). `true` — он ещё был в очереди.
    pub async fn forget(&self, id: &str) -> bool {
        self.pending.lock().await.remove(id).is_some()
    }

    /// Отклонить всё разом — кнопка «отключить агента от всего».
    ///
    /// Именно отклонить, а не забыть: агент, оставшийся ждать ответа
    /// навсегда, выглядит как зависший, и человек не поймёт, что произошло.
    ///
    /// Возвращает номера отклонённых планов: окну нужно знать, какие карточки
    /// исчезли.
    pub async fn reject_all(&self) -> Vec<String> {
        let mut guard = self.pending.lock().await;
        let mut ids = Vec::with_capacity(guard.len());
        for (id, waiting) in guard.drain() {
            let _ = waiting.responder.send(PlanVerdict::Rejected);
            ids.push(id);
        }
        ids
    }

    pub async fn count(&self) -> usize {
        self.pending.lock().await.len()
    }
}

/// Сколько ждать решения человека.
///
/// Без предела агент висит бесконечно, если окно закрыли или человек ушёл.
/// Пять минут — достаточно, чтобы прочитать план, и мало, чтобы забыть о
/// висящем запросе.
pub const PLAN_DECISION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

#[cfg(test)]
mod plan_tests {
    fn commands(list: &[&str]) -> Vec<String> {
        list.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn steps_are_labelled_by_what_they_do() {
        let steps = classify_steps(&commands(&[
            "ls /etc/nginx",
            "systemctl reload nginx",
            "make deploy",
        ]));
        let kinds: Vec<StepKind> = steps.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [StepKind::Check, StepKind::Service, StepKind::Run]);
    }

    #[test]
    fn nothing_after_a_blocked_step_will_run() {
        // Пропустить запрещённый шаг и идти дальше нельзя: следующие могут
        // рассчитывать на его результат. Поэтому всё после него — Skipped.
        let steps = classify_steps(&commands(&[
            "ls /etc/nginx",
            "mkfs.ext4 /dev/sdb",
            "systemctl reload nginx",
        ]));
        assert!(steps[0].will_run());
        assert_eq!(steps[1].kind, StepKind::Blocked);
        assert!(steps[1].blocked_reason.is_some());
        assert!(!steps[1].will_run());
        assert_eq!(steps[2].kind, StepKind::Skipped);
        assert!(!steps[2].will_run());
        assert!(steps[2].blocked_reason.is_none());
    }

    #[test]
    fn nothing_from_the_blocked_step_onward_is_runnable() {
        // Исполнитель выполняет ровно `runnable_prefix` шагов. Если запрещённый
        // шаг пропускают и идут дальше, число становится 2, а не 1 — и тест
        // падает: шаг после запрещённого мог рассчитывать на его результат.
        let steps = classify_steps(&commands(&[
            "ls /etc/nginx",
            "mkfs.ext4 /dev/sdb",
            "systemctl reload nginx",
        ]));
        assert_eq!(runnable_prefix(&steps), 1);

        let blocked_first = classify_steps(&commands(&["mkfs.ext4 /dev/sdb", "ls /etc"]));
        assert_eq!(runnable_prefix(&blocked_first), 0);

        let clean = classify_steps(&commands(&["ls /etc", "systemctl reload nginx"]));
        assert_eq!(runnable_prefix(&clean), 2);
    }

    #[test]
    fn a_blocked_command_is_blocked_whatever_its_label_would_be() {
        // Вид — подпись, запрет — правило: проверяем, что `mkfs` в хвосте
        // длинной строки не прячется за безобидным началом.
        let steps = classify_steps(&commands(&["echo ok && mkfs.ext4 /dev/sdb"]));
        assert_eq!(steps[0].kind, StepKind::Blocked);
    }

    #[test]
    fn the_plan_reaches_the_window_in_the_agreed_shape() {
        // Контракт с интерфейсом записан в `backend-gaps.md`: имена полей и
        // вид шага. Расхождение здесь не ломает сборку ни с одной стороны.
        let plan = PendingPlan::new(
            1,
            "web-1.prod",
            "обновить",
            classify_steps(&commands(&["ls /etc/nginx", "mkfs.ext4 /dev/sdb"])),
        );
        let json = serde_json::to_value(&plan).expect("сериализуется");
        for key in [
            "id",
            "hostId",
            "host",
            "hostAddress",
            "hostUser",
            "client",
            "session",
            "intent",
            "steps",
            "expiresAt",
        ] {
            assert!(json.get(key).is_some(), "нет поля {key}");
        }
        assert!(json.get("diff").is_none(), "дифф живёт в шаге, не в плане");
        assert_eq!(json["steps"][0]["kind"], "check");
        assert_eq!(json["steps"][1]["kind"], "blocked");
        assert!(json["steps"][1]["blockedReason"].is_string());
        // Окно переводит причину по коду, а не по русскому тексту.
        assert_eq!(json["steps"][1]["blockedCode"], "never");
        assert_eq!(json["steps"][1]["blockedArg"], "mkfs");
        assert!(json["steps"][0].get("blockedCode").is_none());
        assert!(json["steps"][0].get("blockedReason").is_none());
    }

    #[test]
    fn the_callers_name_cannot_crowd_out_the_plan() {
        // Нет имени — пусто: «неизвестно» подписывает окно на языке интерфейса.
        assert_eq!(shown(None), "");
        assert_eq!(shown(Some("  \n ")), "");
        let long = "x".repeat(500);
        assert_eq!(shown(Some(&long)).chars().count(), 64);
        assert_eq!(shown(Some("claude\nmcp")), "claudemcp");
        // Направление текста и разделители строк не проходят: подпись рядом с
        // кнопкой «подтвердить» нельзя отразить зеркально или разорвать.
        assert_eq!(
            shown(Some("\u{202E}claude\u{2028}mcp\u{200B}")),
            "claudemcp"
        );
    }

    use super::*;

    /// План для тестов — содержание неважно, важна работа очереди.
    fn plan(id: &str) -> PendingPlan {
        let mut plan = PendingPlan::new(
            1,
            "prod",
            "обновить сборку",
            classify_steps(&["systemctl restart app".to_string()]),
        );
        plan.id = id.to_string();
        plan
    }

    #[tokio::test]
    async fn the_queue_shows_what_it_asks_about() {
        // Подтверждать план, которого не видно, — то же самое, что
        // подтверждать вслепую.
        let queue = PlanQueue::new();
        let _rx = queue.enqueue(plan("plan-1")).await;

        let shown = queue.list().await;
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].intent, "обновить сборку");
        assert_eq!(shown[0].steps[0].title, "systemctl restart app");
    }

    #[tokio::test]
    async fn approval_reaches_the_waiting_side() {
        let queue = PlanQueue::new();
        let rx = queue.enqueue(plan("plan-1")).await;
        assert_eq!(queue.count().await, 1);

        assert!(queue.resolve("plan-1", PlanVerdict::Approved).await);
        assert_eq!(rx.await.expect("ответ"), PlanVerdict::Approved);
        assert_eq!(
            queue.count().await,
            0,
            "отвеченный план не остаётся в очереди"
        );
    }

    #[tokio::test]
    async fn answering_an_unknown_plan_reports_false() {
        // Иначе повторное нажатие «подтвердить» выглядело бы успешным, а
        // второй раз выполнять уже нечего.
        let queue = PlanQueue::new();
        assert!(!queue.resolve("нет такого", PlanVerdict::Approved).await);
    }

    #[tokio::test]
    async fn rejecting_everything_answers_rather_than_forgets() {
        // Агент, оставшийся ждать навсегда, выглядит зависшим, и человек не
        // поймёт, что произошло. Поэтому именно отклоняем.
        let queue = PlanQueue::new();
        let first = queue.enqueue(plan("a")).await;
        let second = queue.enqueue(plan("b")).await;

        assert_eq!(queue.reject_all().await.len(), 2);
        assert_eq!(first.await.expect("ответ"), PlanVerdict::Rejected);
        assert_eq!(second.await.expect("ответ"), PlanVerdict::Rejected);
        assert_eq!(queue.count().await, 0);
    }

    #[tokio::test]
    async fn after_closing_no_plan_can_be_approved() {
        let queue = PlanQueue::new();
        let waiting = queue.enqueue(plan("before")).await;
        // Копия — та же очередь: подтверждение из уведомления идёт через свою.
        let other = queue.clone();
        queue.close().await;
        assert!(!other.resolve("before", PlanVerdict::Approved).await);
        assert!(waiting.await.is_err(), "ответа нет, а не «подтверждён»");

        // И пришедший вдогонку не встаёт в очередь.
        let late = other.enqueue(plan("after")).await;
        assert_eq!(other.count().await, 0);
        assert!(!other.resolve("after", PlanVerdict::Approved).await);
        assert!(late.await.is_err());
    }

    fn note(job: Option<&str>) -> QueueNote {
        QueueNote {
            beside: job.map(|id| Beside {
                job_id: id.into(),
                intent: "сборка".into(),
            }),
            ..QueueNote::default()
        }
    }

    /// Подтверждение засчитывает номер, только если окно его показывало.
    #[tokio::test]
    async fn only_a_task_the_window_named_counts_as_seen() {
        for (answer, expected) in [
            ("first", PlanVerdict::ApprovedBeside("first".into())),
            ("second", PlanVerdict::ApprovedBeside("second".into())),
            ("чужой", PlanVerdict::Approved),
        ] {
            let queue = PlanQueue::new();
            let mut plan = PendingPlan::new(1, "db", "замысел", Vec::new());
            plan.queue = Some(note(Some("first")));
            let id = plan.id.clone();
            let rx = queue.enqueue(plan).await;
            // Идущая сменилась, пока окно открыто: оно узнаёт об этом один раз.
            let sent = std::cell::RefCell::new(Vec::new());
            for _ in 0..2 {
                queue
                    .update_queue(
                        1,
                        None,
                        |_| (0, note(Some("second")).beside),
                        |_, n| sent.borrow_mut().push(n.beside.clone().unwrap().job_id),
                    )
                    .await;
            }
            assert_eq!(*sent.borrow(), ["second"]);
            assert_eq!(queue.list().await[0].queue.as_ref().unwrap().beside.as_ref().unwrap().job_id, "second");
            assert!(queue.resolve(&id, PlanVerdict::ApprovedBeside(answer.into())).await);
            assert_eq!(rx.await.unwrap(), expected);
        }
    }

    #[test]
    fn an_unseen_process_number_is_unknown() {
        assert_eq!(known_pid(Some(0)), None);
        assert_eq!(known_pid(Some(7)), Some(7));
        assert_eq!(known_pid(None), None);
    }

    #[tokio::test]
    async fn a_plan_answered_twice_only_counts_once() {
        let queue = PlanQueue::new();
        let _rx = queue.enqueue(plan("plan")).await;
        assert!(queue.resolve("plan", PlanVerdict::Approved).await);
        assert!(
            !queue.resolve("plan", PlanVerdict::Rejected).await,
            "второй ответ на тот же план не должен проходить"
        );
    }
}
