//! Инструменты, которые видит агент (#203).
//!
//! Чтение идёт без вопросов: какие хосты разрешены, выполнить читающую
//! команду, прочитать файл, посмотреть каталог и сведения о файле.
//! Изменения идут **только** через подтверждение — `hosts.plan` для команд,
//! `files.write` для правки файла (#205, #206) и все файловые операции #212:
//! скачивание, загрузка, создание каталога, переименование, удаление.
//!
//! Скачивание тоже подтверждается, хотя с сервера оно только читает: оно
//! **пишет на компьютер человека**, по любому пути (решение владельца
//! 2026-09-17).
//!
//! **Агент нигде не получает ни адресов, ни логинов, ни ключей.** Он называет
//! хост по имени, а приложение само находит запись, само достаёт секреты и
//! само проверяет отпечаток сервера. Это и есть смысл всей затеи: доступ к
//! приложению, а не к учётным данным.

use super::{
    classify_steps, diff, runnable_prefix, safety, secrets, transfer, AgentHandler, AgentResponse,
    PendingPlan, PlanStep, PlanVerdict, CALLER,
};
use crate::ssh::session::{ExecLimit, SessionCmd};
use super::queue::{self, Entry, Job, JobView, Owner, RunGuard, Turn};
use super::weight::{self, Weight};
use crate::AppState;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;
use tracing::info;
use uuid::Uuid;

/// Хост в том виде, в каком его видит агент.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentHost {
    /// Имя — единственное, чем агент адресует хост.
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

/// Записать действие агента в журнал.
///
/// Ошибку записи глушим намеренно: журнал не должен ломать работу. Но пишем
/// в общий лог — молча потерянная запись хуже отсутствующей, потому что
/// создаёт ложное впечатление полноты.
pub(crate) async fn log_action(
    db: &sqlx::SqlitePool,
    host: Option<&str>,
    action: &str,
    detail: Option<&str>,
    outcome: &str,
    exit_code: Option<i64>,
    note: Option<&str>,
) {
    log_action_checked(db, host, action, detail, outcome, exit_code, note).await;
}

/// То же, но с ответом «записано ли». Нужен там, где действие нельзя делать
/// без следа: проход без вопроса не должен идти, если о нём не осталось записи.
pub(crate) async fn log_action_checked(
    db: &sqlx::SqlitePool,
    host: Option<&str>,
    action: &str,
    detail: Option<&str>,
    outcome: &str,
    exit_code: Option<i64>,
    note: Option<&str>,
) -> bool {
    let result = sqlx::query(
        "INSERT INTO agent_log (host, action, detail, outcome, exit_code, note) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .bind(host)
    .bind(action)
    .bind(detail)
    .bind(outcome)
    .bind(exit_code)
    .bind(note)
    .execute(db)
    .await;

    if let Err(e) = &result {
        tracing::warn!(target: "agent", "не удалось записать действие в журнал: {e}");
    }
    result.is_ok()
}

/// Строка выборки хостов: имя, группа, описание.
type HostRow = (String, Option<String>, Option<String>);

pub struct Tools {
    app: AppHandle,
}

/// Записать файл по SFTP, создавая и обрезая его.
///
/// Не `SftpSession::write`: она открывает файл **только** флагом `WRITE` — без
/// `CREATE` и без `TRUNCATE`. Отсюда две беды, обе найдены на живом сервере
/// 2026-08-29.
///
/// Первая видимая: копии `*.darwaza-bak` ещё не существует, открыть её на
/// запись нельзя, и правка любого файла обрывалась на шаге «сохранить копию»
/// с невнятным «No such file».
///
/// Вторая тихая и опаснее: без `TRUNCATE` новый текст ложится **поверх**
/// старого, не укорачивая файл. Запиши конфиг короче прежнего — и в хвосте
/// останется мусор от старого. Никто этого не заметил только потому, что
/// первая беда срабатывала раньше и до самой записи дело не доходило.
async fn sftp_put(
    sftp: &russh_sftp::client::SftpSession,
    path: &str,
    data: &[u8],
) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;

    let mut file = sftp
        .create(path.to_string())
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    file.write_all(data)
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    // Без этого часть данных может остаться в буфере: закрытие по Drop
    // ошибку проглотит, и файл окажется обрезанным на середине.
    file.shutdown().await.map_err(|e| format!("{path}: {e}"))?;
    Ok(())
}

impl Tools {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }

    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state::<AppState>()
    }

    /// Найти хост по имени среди РАЗРЕШЁННЫХ агенту.
    ///
    /// Проверка доступа и поиск — один запрос намеренно. Разделённые, они
    /// приглашают найти хост сначала, а проверить потом, и однажды кто-нибудь
    /// поменяет порядок.
    async fn allowed_host(&self, name: &str) -> Result<(i64, String), String> {
        self.allowed_host_full(name)
            .await
            .map(|(id, name, _)| (id, name))
    }

    /// То же, но вместе со списком читающих команд с `sudo` (#214).
    ///
    /// Список приходит тем же запросом, что и проверка доступа: разделёнными,
    /// они приглашают прочитать список у одного хоста, а выполнить на другом.
    async fn allowed_host_full(&self, name: &str) -> Result<(i64, String, Vec<String>), String> {
        let state = self.state();
        let row: Option<(i64, String, Option<String>)> = sqlx::query_as(
            "SELECT id, name, agent_sudo_read FROM hosts WHERE name = ?1 AND agent_access = 1",
        )
        .bind(name)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| format!("{e}"))?;

        row.map(|(id, name, sudo)| (id, name, safety::sudo_allowlist(sudo.as_deref())))
            .ok_or_else(|| {
                // Одинаковый ответ и для «нет такого хоста», и для «есть, но
                // закрыт»: иначе агент перебором составит список всех хостов
                // человека, включая те, к которым его не пускали.
                format!("хост '{name}' недоступен")
            })
    }

    /// Взять действующую сессию хоста или открыть новую.
    async fn session_for(&self, host_id: i64) -> Result<Uuid, String> {
        let state = self.state();
        let existing = state.ssh.snapshot().await.into_iter().find(|s| {
            s.host_id == host_id
                && matches!(s.status, crate::ssh::session::SessionStatus::Connected)
        });

        if let Some(session) = existing {
            return Ok(session.session_id);
        }

        // Своей сессии нет — открываем. Подключение идёт обычным путём,
        // включая проверку отпечатка сервера: агент не должен получать
        // послаблений, которых нет у человека.
        let response =
            crate::commands::ssh_connect(self.state(), self.app.clone(), host_id, None).await?;
        Ok(response.session_id)
    }

    async fn hosts_list(&self) -> AgentResponse {
        let state = self.state();
        let rows: Result<Vec<HostRow>, _> = sqlx::query_as(
            "SELECT h.name, g.name, h.description FROM hosts h \
             LEFT JOIN groups g ON g.id = h.group_id \
             WHERE h.agent_access = 1 ORDER BY h.name",
        )
        .fetch_all(&state.db)
        .await;

        match rows {
            Ok(rows) => {
                let hosts: Vec<AgentHost> = rows
                    .into_iter()
                    .map(|(name, group, description)| AgentHost {
                        name,
                        group,
                        description,
                    })
                    .collect();
                AgentResponse::ok(serde_json::json!({ "hosts": hosts }))
            }
            Err(e) => AgentResponse::failed(format!("{e}")),
        }
    }

    async fn run(&self, params: serde_json::Value) -> AgentResponse {
        let host = match params.get("host").and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return AgentResponse::failed("не указан хост"),
        };
        let command = match params.get("command").and_then(|v| v.as_str()) {
            Some(c) => c,
            None => return AgentResponse::failed("не указана команда"),
        };

        // Хост находим ДО проверки команды: список читающих команд с `sudo`
        // задан для конкретного сервера (#214). Подключение при этом ещё не
        // открывается — отказ не должен стоить человеку открытой сессии на
        // боевом сервере.
        let (host_id, host_name, sudo_allowed) = match self.allowed_host_full(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };

        if let Some(reason) = safety::is_forbidden_outright(command) {
            log_action(
                &self.state().db,
                Some(host),
                "run",
                Some(command),
                "refused",
                None,
                Some(&reason),
            )
            .await;
            return AgentResponse::failed(reason);
        }
        if let Err(refusal) = safety::is_read_only_for_host(command, &sudo_allowed) {
            let reason = refusal.to_string();
            log_action(
                &self.state().db,
                Some(host),
                "run",
                Some(command),
                "refused",
                None,
                Some(&reason),
            )
            .await;
            return AgentResponse::failed(reason);
        }

        let session_id = match self.session_for(host_id).await {
            Ok(id) => id,
            Err(e) => return AgentResponse::failed(e),
        };

        let limit = ExecLimit::Fail(crate::commands::ssh::EXEC_TIMEOUT_READ);
        match self
            .exec_reading(session_id, &host_name, "run", command, limit)
            .await
        {
            Ok((result, note)) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "run",
                    Some(command),
                    "ok",
                    result.exit_code.map(i64::from),
                    None,
                )
                .await;
                info!(
                    target: "agent",
                    "выполнено на {host_name}: {command} → код {:?}", result.exit_code
                );
                AgentResponse::ok(with_note(result, note))
            }
            Err(e) => AgentResponse::failed(e),
        }
    }

    /// Выполнить читающую команду. Если она печатает файлы, сперва узнать у
    /// сервера, какие именно, и запустить ровно проверенное.
    async fn exec_reading(
        &self,
        session_id: Uuid,
        host_name: &str,
        action: &str,
        command: &str,
        limit: ExecLimit,
    ) -> Result<(crate::ssh::session::ExecResult, Option<String>), String> {
        match self.read_checked(session_id, command, limit).await {
            Ok(done) => Ok(done),
            Err(ReadFail::Failed(e)) => Err(e),
            Err(ReadFail::Refused(reason)) => {
                log_action(
                    &self.state().db,
                    Some(host_name),
                    action,
                    Some(command),
                    "refused",
                    None,
                    Some(&reason),
                )
                .await;
                Err(reason)
            }
        }
    }

    /// То же без записи отказа в журнал: шаг плана записывает сам план.
    async fn read_checked(
        &self,
        session_id: Uuid,
        command: &str,
        limit: ExecLimit,
    ) -> Result<(crate::ssh::session::ExecResult, Option<String>), ReadFail> {
        // Проверялась строка без краёв — она же и запускается.
        let command = command.trim();
        let Some(probe) = secrets::probe(command).map_err(ReadFail::Refused)? else {
            let mut result = self
                .exec_script(session_id, &safety::sh_single(command), limit)
                .await
                .map_err(ReadFail::Failed)?;
            secrets::clean_result(command, &mut result);
            return Ok((result, None));
        };
        let answer = self
            .exec_script(
                session_id,
                &probe.script,
                ExecLimit::Fail(crate::commands::ssh::EXEC_TIMEOUT_READ),
            )
            .await
            .map_err(ReadFail::Failed)?;
        let checked = probe.check(&answer).map_err(ReadFail::Refused)?;
        let mut result = self
            .exec_script(session_id, &checked.script, limit)
            .await
            .map_err(ReadFail::Failed)?;
        checked.explain(&mut result);
        secrets::clean_result(command, &mut result);
        Ok((result, checked.note))
    }

    /// Выполнить скрипт: он идёт на вход `sh`, оболочка входа его не разбирает.
    async fn exec_script(
        &self,
        session_id: Uuid,
        script: &str,
        limit: ExecLimit,
    ) -> Result<crate::ssh::session::ExecResult, String> {
        let (tx, rx) = oneshot::channel();
        self.state()
            .ssh
            .send_cmd(
                session_id,
                SessionCmd::ExecScript {
                    command: safety::SH.to_string(),
                    stdin: zeroize::Zeroizing::new(script.as_bytes().to_vec()),
                    limit,
                    responder: tx,
                },
            )
            .await?;
        rx.await
            .map_err(|_| "сессия закрылась до ответа".to_string())?
    }

    /// Настоящий путь файла, который можно отдать агенту, или готовый отказ.
    ///
    /// Имя проверяется и то, что назвали, и то, куда оно ведёт.
    async fn readable(
        &self,
        sftp: &russh_sftp::client::SftpSession,
        host_name: &str,
        action: &str,
        path: &str,
    ) -> Result<String, AgentResponse> {
        // По написанному отказываем до обращения к серверу.
        if let Some(what) = secrets::secret_file(path) {
            return Err(self.refuse_secret(host_name, action, path, what).await);
        }
        let real = transfer::real_path(sftp, path)
            .await
            .map_err(AgentResponse::failed)?;
        match secrets::secret_file(&real) {
            Some(what) => Err(self.refuse_secret(host_name, action, path, what).await),
            None => Ok(real),
        }
    }

    /// Отказ за чтение закрытого файла — с записью в журнал.
    async fn refuse_secret(
        &self,
        host_name: &str,
        action: &str,
        path: &str,
        what: &str,
    ) -> AgentResponse {
        let reason = secrets::read_reason(path, what);
        log_action(
            &self.state().db,
            Some(host_name),
            action,
            Some(path),
            "refused",
            None,
            Some(&reason),
        )
        .await;
        AgentResponse::failed(reason)
    }

    /// Прочитать файл по SFTP.
    ///
    /// Отдельным инструментом, а не через `cat`: у чтения файла нет ни
    /// синтаксиса оболочки, ни способа сцепить с чем-то ещё. То, что можно
    /// сделать без разбора командной строки, лучше делать без неё.
    async fn read_file(&self, params: serde_json::Value) -> AgentResponse {
        let host = match params.get("host").and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return AgentResponse::failed("не указан хост"),
        };
        let path = match params.get("path").and_then(|v| v.as_str()) {
            Some(p) => p,
            None => return AgentResponse::failed("не указан путь"),
        };

        let (host_id, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };
        let session_id = match self.session_for(host_id).await {
            Ok(id) => id,
            Err(e) => return AgentResponse::failed(e),
        };

        let sftp = match crate::commands::sftp::sftp_for(&self.state(), session_id).await {
            Ok(sftp) => sftp,
            Err(e) => return AgentResponse::failed(e),
        };

        let real = match self.readable(&sftp, &host_name, "read", path).await {
            Ok(real) => real,
            Err(r) => return r,
        };

        // Размер проверяем ДО чтения: файл на гигабайт иначе уедет в память,
        // а оттуда в контекст агента. Устройства и каналы не читаем: у них нет
        // ни размера, ни конца.
        match transfer::remote_kind(&sftp, &real).await {
            Ok(Some((russh_sftp::protocol::FileType::File, size))) => {
                if size > FILE_READ_LIMIT {
                    return AgentResponse::failed(format!(
                        "файл больше {} КБ ({size} байт): прочитайте нужную часть командой",
                        FILE_READ_LIMIT / 1024
                    ));
                }
            }
            Ok(Some(_)) => return AgentResponse::failed(format!("это не обычный файл: {path}")),
            Ok(None) => return AgentResponse::failed(format!("на сервере нет файла: {path}")),
            Err(e) => return AgentResponse::failed(e),
        }

        match sftp.read(real).await {
            Ok(bytes) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "read",
                    Some(path),
                    "ok",
                    None,
                    None,
                )
                .await;
                info!(target: "agent", "прочитан файл на {host_name}: {path}");
                AgentResponse::ok(serde_json::json!({
                    // Двоичный файл не должен рушить ответ: заменяем то, что
                    // не читается как текст, а не отказываемся отвечать.
                    "content": secrets::redact(&String::from_utf8_lossy(&bytes)).0,
                    "bytes": bytes.len(),
                }))
            }
            Err(e) => AgentResponse::failed(format!("{e}")),
        }
    }
}

/// Строка из параметров запроса. `Err` — готовый отказ агенту.
fn text_param<'a>(
    params: &'a serde_json::Value,
    key: &str,
    what: &str,
) -> Result<&'a str, AgentResponse> {
    match params.get(key).and_then(|v| v.as_str()) {
        Some(v) if !v.trim().is_empty() => Ok(v),
        _ => Err(AgentResponse::failed(format!("не указан {what}"))),
    }
}

/// Сколько записей каталога отдаём агенту.
///
/// Каталог с сотней тысяч файлов (кэш, `node_modules`) иначе уехал бы в
/// контекст агента целиком. Сверх предела — отметка, а не молчание: агент
/// должен знать, что видит не всё.
const LIST_LIMIT: usize = 1000;

impl Tools {
    /// Разрешённый хост, его сессия и SFTP — всё, что нужно файловым операциям.
    async fn host_sftp(
        &self,
        host: &str,
    ) -> Result<(i64, String, std::sync::Arc<russh_sftp::client::SftpSession>), String> {
        let (host_id, host_name) = self.allowed_host(host).await?;
        let session_id = self.session_for(host_id).await?;
        let sftp = crate::commands::sftp::sftp_for(&self.state(), session_id).await?;
        Ok((host_id, host_name, sftp))
    }

    /// Спросить человека про файловую операцию и записать отказ, если он был.
    #[allow(clippy::too_many_arguments)]
    async fn confirm(
        &self,
        host_id: i64,
        host_name: &str,
        action: &str,
        detail: &str,
        intent: &str,
        steps: Vec<impl Into<PlanStep>>,
        weight: Weight,
    ) -> Result<(), AgentResponse> {
        self.confirm_with(
            host_id,
            host_name,
            action,
            detail,
            intent,
            steps,
            Vec::new(),
            weight,
        )
        .await
    }

    /// То же, с коротким текстом для уведомления (план службы).
    #[allow(clippy::too_many_arguments)]
    async fn confirm_short(
        &self,
        host_id: i64,
        host_name: &str,
        action: &str,
        detail: &str,
        intent: &str,
        steps: Vec<String>,
        short: String,
        weight: Weight,
    ) -> Result<(), AgentResponse> {
        let mut plan = PendingPlan::new(
            host_id,
            host_name,
            intent,
            steps.into_iter().map(PlanStep::run).collect(),
        );
        plan.trustable = true;
        plan.short = Some(short);
        plan.weight = weight;
        if let Err(e) = self.ask(plan).await {
            log_action(
                &self.state().db,
                Some(host_name),
                action,
                Some(detail),
                "refused",
                None,
                Some(&e),
            )
            .await;
            return Err(AgentResponse::failed(e));
        }
        Ok(())
    }

    /// То же, с перечнем мест на этом компьютере, которых касается операция:
    /// без окна («доверие на время») они проходят только из разрешённых папок.
    #[allow(clippy::too_many_arguments)]
    async fn confirm_with(
        &self,
        host_id: i64,
        host_name: &str,
        action: &str,
        detail: &str,
        intent: &str,
        steps: Vec<impl Into<PlanStep>>,
        local: Vec<super::LocalUse>,
        weight: Weight,
    ) -> Result<(), AgentResponse> {
        let mut plan = PendingPlan::new(
            host_id,
            host_name,
            intent,
            steps.into_iter().map(Into::into).collect(),
        );
        // Удаление «доверие на время» не покрывает никогда (решение владельца).
        plan.trustable = action != "delete";
        plan.local = local;
        plan.weight = weight;
        if let Err(e) = self.ask(plan).await {
            log_action(
                &self.state().db,
                Some(host_name),
                action,
                Some(detail),
                "refused",
                None,
                Some(&e),
            )
            .await;
            return Err(AgentResponse::failed(e));
        }
        Ok(())
    }

    /// Проверка пути по списку того, что через агента не меняется никогда.
    ///
    /// Та же проверка, что у команд: путь подставляется в равнозначную команду
    /// оболочки. Иначе `rm /etc/sudoers` отклонялся бы, а удаление того же
    /// файла отдельным инструментом — нет.
    async fn refuse_forbidden(
        &self,
        host: &str,
        action: &str,
        program: &str,
        paths: &[&str],
    ) -> Option<AgentResponse> {
        let reason = safety::is_path_action_forbidden(program, paths)?;
        log_action(
            &self.state().db,
            Some(host),
            action,
            Some(&format!("{program} {}", paths.join(" "))),
            "refused",
            None,
            Some(&reason),
        )
        .await;
        Some(AgentResponse::failed(reason))
    }

    /// Содержимое каталога на сервере. Без подтверждения: это чтение.
    async fn list_dir(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let path = match text_param(&params, "path", "путь") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (_, host_name, sftp) = match self.host_sftp(host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };

        let dir = match sftp.read_dir(path.to_string()).await {
            Ok(dir) => dir,
            Err(e) => return AgentResponse::failed(format!("{path}: {e}")),
        };
        // Имя, которое вывело бы запись за папку (`/`, пусто, нулевой байт),
        // агенту не отдаём, как и окну; число — отдельным полем.
        let mut hidden = 0usize;
        let mut entries: Vec<crate::sftp::SftpEntry> = dir
            .into_iter()
            .filter(|e| e.file_name() != "." && e.file_name() != "..")
            .filter(|e| {
                let unsafe_name = crate::transfers::tree::name_is_unsafe(&e.file_name());
                hidden += usize::from(unsafe_name);
                !unsafe_name
            })
            .map(|e| {
                let meta = e.metadata();
                crate::sftp::SftpEntry {
                    path: crate::sftp::join_path(path, &e.file_name()),
                    name: e.file_name(),
                    kind: meta.file_type().into(),
                    size: meta.size.unwrap_or(0),
                    modified: meta.mtime.map(i64::from),
                    permissions: meta.permissions,
                    // Агенту — номера: читать ради имён файлы учёток незачем.
                    owner: meta.uid.map(|u| u.to_string()),
                    group: meta.gid.map(|g| g.to_string()),
                }
            })
            .collect();
        crate::sftp::sort_entries(&mut entries);

        let total = entries.len();
        entries.truncate(LIST_LIMIT);
        log_action(
            &self.state().db,
            Some(&host_name),
            "list",
            Some(path),
            "ok",
            None,
            None,
        )
        .await;
        AgentResponse::ok(serde_json::json!({
            "entries": entries,
            "total": total,
            "hidden": hidden,
            "truncated": total > LIST_LIMIT,
        }))
    }

    /// Сведения о файле на сервере. Без подтверждения: это чтение.
    async fn stat(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let path = match text_param(&params, "path", "путь") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (_, host_name, sftp) = match self.host_sftp(host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };

        let answer = match sftp.metadata(path.to_string()).await {
            Ok(meta) => serde_json::json!({
                "exists": true,
                "kind": crate::sftp::SftpEntryKind::from(meta.file_type()),
                "size": meta.size,
                "modified": meta.mtime,
                "permissions": meta.permissions.map(|p| format!("{:o}", p & 0o7777)),
                "uid": meta.uid,
                "gid": meta.gid,
            }),
            // «Нет файла» — ответ, а не ошибка: агент как раз это и выяснял.
            Err(russh_sftp::client::error::Error::Status(status))
                if status.status_code == russh_sftp::protocol::StatusCode::NoSuchFile =>
            {
                serde_json::json!({ "exists": false })
            }
            Err(e) => return AgentResponse::failed(format!("{path}: {e}")),
        };
        log_action(
            &self.state().db,
            Some(&host_name),
            "stat",
            Some(path),
            "ok",
            None,
            None,
        )
        .await;
        AgentResponse::ok(answer)
    }

    /// Скачать файл с сервера на компьютер. Только после подтверждения.
    async fn download(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let remote = match text_param(&params, "remotePath", "путь на сервере (remotePath)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let raw_local = match text_param(&params, "localPath", "путь на компьютере (localPath)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("скачать файл");

        let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
        let local = match transfer::local_path(raw_local, home.as_deref()) {
            Ok(p) => p,
            Err(e) => return AgentResponse::failed(e),
        };
        let (host_id, host_name, sftp) = match self.host_sftp(host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };

        let real = match self.readable(&sftp, &host_name, "download", remote).await {
            Ok(real) => real,
            Err(r) => return r,
        };
        let size = match transfer::remote_kind(&sftp, &real).await {
            Ok(Some((russh_sftp::protocol::FileType::File, size))) => size,
            Ok(Some(_)) => {
                return AgentResponse::failed(format!("на сервере это не файл: {remote}"))
            }
            Ok(None) => return AgentResponse::failed(format!("на сервере нет файла: {remote}")),
            Err(e) => return AgentResponse::failed(e),
        };
        // Скачанное агент прочтёт на компьютере, поэтому ключ под обычным именем
        // ловим до вопроса. Видно только начало файла.
        match transfer::head(&sftp, &real).await {
            Ok(head) if secrets::has_private_key(&head) => {
                return self
                    .refuse_secret(&host_name, "download", remote, "внутри закрытый ключ")
                    .await
            }
            Ok(_) => {}
            Err(e) => return AgentResponse::failed(e),
        }

        let mut steps = vec![format!(
            "скачать {host_name}:{remote} ({}) → {}",
            transfer::human_size(size),
            local.display()
        )];
        // Ссылка: человек должен видеть, какой файл уйдёт на самом деле.
        if remote.starts_with('/') && safety::plain_path(remote) != real {
            steps.push(format!("ссылка ведёт на {real}"));
        }
        // Замену существующего файла называем отдельной строкой: это то, что
        // человек должен увидеть, а не вычислить.
        if local.exists() {
            steps.push(format!("заменить существующий файл {}", local.display()));
        }
        if let Some(what) = transfer::sensitive_local(&local, home.as_deref(), &own_dirs()) {
            steps.push(format!("ВНИМАНИЕ: запись затронет {what}"));
        }
        let detail = format!("{remote} → {}", local.display());
        let uses = vec![super::LocalUse {
            path: local.clone(),
            write: true,
        }];
        if let Err(r) = self
            .confirm_with(
                host_id,
                &host_name,
                "download",
                &detail,
                intent,
                steps,
                uses,
                // На сервере ничего не меняет и в его очередь не встаёт.
                Weight::Heavy,
            )
            .await
        {
            return r;
        }

        // Замена файла в папке установки (новая сборка): след остаётся до
        // замены, а не после. Новый хэш до записи не известен — он ниже.
        let replacing_install =
            local.is_file() && transfer::is_install_file(&local, install_dir().as_deref());
        let old_sha = if replacing_install {
            let sha = super::trust::sha256_file(&local).await;
            log_action(
                &self.state().db,
                Some(&host_name),
                "binary_replace",
                Some(&format!(
                    "{} · sha256 прежнего {}",
                    local.display(),
                    sha.as_deref().unwrap_or("не прочитан")
                )),
                "started",
                None,
                Some("замена файла в папке установки Darwaza"),
            )
            .await;
            sha
        } else {
            None
        };

        match transfer::download(&sftp, &real, &local).await {
            Ok(bytes) => {
                if replacing_install {
                    self.record_binary_replaced(&host_name, &local, old_sha)
                        .await;
                }
                // Скачанное агентом за срок доверия можно потом заменить без
                // вопроса, чужое — нет.
                let state = self.state();
                if let Some(fp) = super::trust::host_fingerprint(&state.db, host_id).await {
                    if state.trust.is_active(
                        host_id,
                        std::time::Instant::now(),
                        chrono::Utc::now().timestamp_millis(),
                        &fp,
                    ) {
                        state
                            .trust
                            .note_download(host_id, &transfer::resolve(&local));
                    }
                }
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "download",
                    Some(&detail),
                    "ok",
                    None,
                    None,
                )
                .await;
                info!(target: "agent", "скачан файл с {host_name}: {detail}");
                AgentResponse::ok(serde_json::json!({ "bytes": bytes, "localPath": local }))
            }
            Err(e) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "download",
                    Some(&detail),
                    "failed",
                    None,
                    Some(&e),
                )
                .await;
                AgentResponse::failed(e)
            }
        }
    }

    /// След замены сборки: запись в журнал, отметка для новой сборки и событие окну.
    async fn record_binary_replaced(
        &self,
        host: &str,
        path: &std::path::Path,
        old: Option<String>,
    ) {
        let state = self.state();
        let new = super::trust::sha256_file(path).await.unwrap_or_default();
        let mark = super::trust::ReplacedMark {
            at: chrono::Utc::now().timestamp_millis(),
            host: host.to_string(),
            path: path.display().to_string(),
            sha256_old: old.clone(),
            sha256_new: new.clone(),
            signed: None,
        };
        log_action(
            &state.db,
            Some(host),
            "binary_replace",
            Some(&format!(
                "{} · sha256 было {} · стало {new}",
                path.display(),
                old.as_deref().unwrap_or("не прочитан")
            )),
            "ok",
            None,
            Some("сборка заменена агентом"),
        )
        .await;
        if let Err(e) = super::trust::save_replaced(&state.db, &mark).await {
            tracing::warn!(target: "agent", "не удалось сохранить отметку о замене сборки: {e}");
        }
        if let Err(e) = self.app.emit(super::trust::REPLACED_EVENT, &mark) {
            tracing::warn!(target: "agent", "не удалось сообщить окну о замене сборки: {e}");
        }
        crate::attention::binary_replaced(&self.app).await;
    }

    /// Загрузить файл с компьютера на сервер. Только после подтверждения.
    async fn upload(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let raw_local = match text_param(&params, "localPath", "путь на компьютере (localPath)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let remote = match text_param(&params, "remotePath", "путь на сервере (remotePath)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("загрузить файл");

        let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
        let local = match transfer::local_path(raw_local, home.as_deref()) {
            Ok(p) => p,
            Err(e) => return AgentResponse::failed(e),
        };
        let size = match std::fs::metadata(&local) {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return AgentResponse::failed(format!("это не файл: {}", local.display())),
            Err(e) => return AgentResponse::failed(format!("{}: {e}", local.display())),
        };
        if let Some(r) = self
            .refuse_forbidden(host, "upload", "tee", &[remote])
            .await
        {
            return r;
        }
        let (host_id, host_name, sftp) = match self.host_sftp(host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };

        let mut send = PlanStep::run(format!(
            "загрузить {} ({}) → {host_name}:{remote}",
            local.display(),
            transfer::human_size(size)
        ));
        let mut steps = Vec::new();
        match transfer::remote_kind(&sftp, remote).await {
            Ok(Some((russh_sftp::protocol::FileType::Dir, _))) => {
                return AgentResponse::failed(format!(
                    "на сервере по этому пути каталог: {remote}"
                ));
            }
            Ok(Some(_)) => {
                if secrets::secret_file(remote).is_some() {
                    send = send.with_notice(secrets::Notice::Replace);
                }
                steps.push(PlanStep::run(format!(
                    "прежний файл сохранить как {remote}{}",
                    transfer::BACKUP_SUFFIX
                )));
            }
            Ok(None) => {}
            Err(e) => return AgentResponse::failed(e),
        }
        steps.insert(0, send);
        // Источник читается с компьютера человека: что бы агент ни просил,
        // ключи, профили браузера и данные самой Darwaza называются в плане.
        if let Some(what) = transfer::sensitive_local_read(&local, home.as_deref(), &own_dirs()) {
            steps.push(PlanStep::run(format!("ВНИМАНИЕ: чтение затронет {what}")));
        }
        let detail = format!("{} → {remote}", local.display());
        let uses = vec![super::LocalUse {
            path: local.clone(),
            write: false,
        }];
        if let Err(r) = self
            .confirm_with(
                host_id,
                &host_name,
                "upload",
                &detail,
                intent,
                steps,
                uses,
                weight::of_transfer(size),
            )
            .await
        {
            return r;
        }

        match transfer::upload(&sftp, &local, remote).await {
            Ok(outcome) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "upload",
                    Some(&detail),
                    "ok",
                    None,
                    None,
                )
                .await;
                info!(target: "agent", "загружен файл на {host_name}: {detail}");
                AgentResponse::ok(
                    serde_json::json!({ "bytes": outcome.bytes, "backup": outcome.backup }),
                )
            }
            Err(e) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "upload",
                    Some(&detail),
                    "failed",
                    None,
                    Some(&e),
                )
                .await;
                AgentResponse::failed(e)
            }
        }
    }

    /// Создать каталог на сервере. Только после подтверждения.
    async fn mkdir(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let path = match text_param(&params, "path", "путь") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("создать каталог");

        if let Some(r) = self
            .refuse_forbidden(host, "mkdir", "mkdir", &[path])
            .await
        {
            return r;
        }
        let (host_id, host_name, sftp) = match self.host_sftp(host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };
        if let Err(r) = self
            .confirm(
                host_id,
                &host_name,
                "mkdir",
                path,
                intent,
                vec![format!("создать каталог {host_name}:{path}")],
                Weight::Light,
            )
            .await
        {
            return r;
        }

        match sftp.create_dir(path.to_string()).await {
            Ok(()) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "mkdir",
                    Some(path),
                    "ok",
                    None,
                    None,
                )
                .await;
                AgentResponse::ok(serde_json::json!({ "created": path }))
            }
            Err(e) => {
                let e = format!("{path}: {e}");
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "mkdir",
                    Some(path),
                    "failed",
                    None,
                    Some(&e),
                )
                .await;
                AgentResponse::failed(e)
            }
        }
    }

    /// Переименовать или переместить на сервере. Только после подтверждения.
    async fn rename(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let from = match text_param(&params, "from", "исходный путь (from)") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let to = match text_param(&params, "to", "новый путь (to)") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("переименовать");

        if let Some(r) = self
            .refuse_forbidden(host, "rename", "mv", &[from, to])
            .await
        {
            return r;
        }
        let (host_id, host_name, sftp) = match self.host_sftp(host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };
        // Под открытым именем закрытый файл читался бы без вопроса. Проверка выше
        // смотрит на путь как на команду; здесь — на сам путь и на то, куда он
        // ведёт.
        let real = transfer::real_path(&sftp, from)
            .await
            .unwrap_or_else(|_| from.to_string());
        let closed = [from, real.as_str()]
            .into_iter()
            .find_map(|p| secrets::secret_file(p).or_else(|| secrets::secret_dir(p)));
        if let Some(what) = closed {
            if !secrets::copy_stays_closed(from, to) {
                return self.refuse_secret(&host_name, "rename", from, what).await;
            }
        }
        let detail = format!("{from} → {to}");
        let mut step = PlanStep::from(format!("переименовать {host_name}:{from} → {to}"));
        if [from, real.as_str()]
            .into_iter()
            .any(secrets::holds_closed_dir)
        {
            step = step.with_notice(secrets::Notice::Archive);
        }
        if let Err(r) = self
            .confirm(
                host_id,
                &host_name,
                "rename",
                &detail,
                intent,
                vec![step],
                Weight::Light,
            )
            .await
        {
            return r;
        }

        // Поверх существующего SFTP не переименовывает — и хорошо: молча
        // затереть чужой файл при переименовании агент не должен.
        match sftp.rename(from.to_string(), to.to_string()).await {
            Ok(()) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "rename",
                    Some(&detail),
                    "ok",
                    None,
                    None,
                )
                .await;
                AgentResponse::ok(serde_json::json!({ "from": from, "to": to }))
            }
            Err(e) => {
                let e =
                    format!("{detail}: {e} (если по новому пути уже есть файл — его не заменяют)");
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "rename",
                    Some(&detail),
                    "failed",
                    None,
                    Some(&e),
                )
                .await;
                AgentResponse::failed(e)
            }
        }
    }

    /// Удалить файл или пустой каталог на сервере. Только после подтверждения.
    ///
    /// Рекурсивного удаления нет — так же, как в файловом браузере: снести
    /// дерево одним подтверждением слишком легко. Для этого есть план с `rm`,
    /// где человек видит команду целиком.
    async fn delete(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let path = match text_param(&params, "path", "путь") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("удалить");

        if let Some(r) = self
            .refuse_forbidden(host, "delete", "rm", &[path])
            .await
        {
            return r;
        }
        let (host_id, host_name, sftp) = match self.host_sftp(host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };

        let (is_dir, what) = match transfer::remote_kind(&sftp, path).await {
            Ok(Some((russh_sftp::protocol::FileType::Dir, _))) => {
                (true, "пустой каталог".to_string())
            }
            Ok(Some((_, size))) => (false, format!("файл ({})", transfer::human_size(size))),
            Ok(None) => {
                return AgentResponse::failed(format!("на сервере нет такого пути: {path}"))
            }
            Err(e) => return AgentResponse::failed(e),
        };
        if let Err(r) = self
            .confirm(
                host_id,
                &host_name,
                "delete",
                path,
                intent,
                vec![format!("удалить {what} {host_name}:{path}")],
                // Один файл или пустой каталог: дерево здесь не удаляется.
                Weight::Light,
            )
            .await
        {
            return r;
        }

        let result = if is_dir {
            sftp.remove_dir(path.to_string()).await
        } else {
            sftp.remove_file(path.to_string()).await
        };
        match result {
            Ok(()) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "delete",
                    Some(path),
                    "ok",
                    None,
                    None,
                )
                .await;
                AgentResponse::ok(serde_json::json!({ "deleted": path }))
            }
            Err(e) => {
                let e = if is_dir {
                    format!("{path}: {e} (каталог должен быть пустым)")
                } else {
                    format!("{path}: {e}")
                };
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "delete",
                    Some(path),
                    "failed",
                    None,
                    Some(&e),
                )
                .await;
                AgentResponse::failed(e)
            }
        }
    }
}

/// Оказалась ли служба в том состоянии, ради которого делали действие (#215).
///
/// Отдельной функцией ради проверки: код возврата `systemctl` тут не помощник.
/// `restart` возвращает ноль, отправив службе сигнал, — а упала она через
/// секунду или нет, из кода не видно. Именно поэтому состояние спрашивается
/// отдельно.
fn service_is_healthy(action: &str, state: &str) -> bool {
    if action == "stop" {
        // После остановки `failed` — тоже остановлена: служба, упавшая при
        // выходе, всё равно больше не работает, и это не повод звать человека.
        matches!(state, "inactive" | "failed")
    } else {
        state == "active"
    }
}

/// Действия со службой, которые выполняет `darwaza_service` (#215).
///
/// `enable`, `disable` и `mask` сюда не входят намеренно: они меняют
/// поведение при загрузке, а не состояние сейчас, и проверить их результат
/// тем же способом нельзя. Для них есть план, где человек видит команду.
const SERVICE_ACTIONS: [&str; 5] = [
    "start",
    "stop",
    "restart",
    "reload",
    "try-reload-or-restart",
];

impl Tools {
    /// Действие со службой с проверкой до и после (#215).
    ///
    /// Собрано из того, что агенты и так делают планом, — но так, чтобы
    /// порядок нельзя было забыть. Сессия devops на проде каждый раз
    /// выстраивала его заново: проверить конфигурацию, перезапустить,
    /// убедиться, что поднялось. Однажды кто-нибудь пропустит проверку и
    /// перезапустит службу со сломанным конфигом.
    ///
    /// Отката здесь нет, и обещать его нельзя: перезапуск сам по себе ничего
    /// не менял, возвращать нечего. Откат есть там, где была правка файла, —
    /// в `files.write`. Здесь вместо отката последние строки журнала службы:
    /// человеку и агенту нужен ответ «почему не поднялась», а не «не
    /// поднялась».
    async fn service(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let unit = match text_param(&params, "unit", "имя службы (unit)") {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !is_unit_name(unit) {
            return AgentResponse::failed(
                "имя службы: только латинские буквы, цифры и @ . _ : -, не с дефиса",
            );
        }
        let action = match text_param(&params, "action", "действие (action)") {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !SERVICE_ACTIONS.contains(&action) {
            return AgentResponse::failed(format!(
                "действие '{action}' не из списка: {}. enable, disable и mask \
                 выполняются планом — там видно команду целиком",
                SERVICE_ACTIONS.join(", ")
            ));
        }
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("действие со службой");
        // Права: `systemctl restart` без root не выполнится ни на одном
        // сервере, где служба общая. Отдельным флагом, а не догадкой: человек
        // увидит в плане ровно ту команду, которая пойдёт.
        let sudo = params
            .get("sudo")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let prefix = if sudo { "sudo " } else { "" };
        let command = format!("{prefix}systemctl {action} {unit}");

        let program = format!("{prefix}systemctl");
        if let Some(r) = self
            .refuse_forbidden(host, "service", &program, &[action, unit])
            .await
        {
            return r;
        }
        let (host_id, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };
        let session_id = match self.session_for(host_id).await {
            Ok(id) => id,
            Err(e) => return AgentResponse::failed(e),
        };

        // Проверка конфигурации — ДО подтверждения. Спрашивать человека про
        // перезапуск со сломанным конфигом значит спрашивать зря: ответ всё
        // равно будет «не делай», а узнает он об этом уже после «да».
        let check = crate::agent::diff::service_check(unit);
        if let Some(check) = check {
            let check_command = format!("{prefix}{check}");
            match self
                .exec(
                    session_id,
                    &check_command,
                    ExecLimit::Fail(crate::commands::ssh::EXEC_TIMEOUT_READ),
                )
                .await
            {
                Ok(result) if result.exit_code != Some(0) => {
                    log_action(
                        &self.state().db,
                        Some(&host_name),
                        "service",
                        Some(&command),
                        "refused",
                        result.exit_code.map(i64::from),
                        Some(&format!("{check_command}: {}", result.stderr.trim())),
                    )
                    .await;
                    return AgentResponse::failed(format!(
                        "проверка '{check_command}' не прошла, служба не тронута: {}",
                        result.stderr.trim()
                    ));
                }
                Ok(_) => {}
                Err(e) => return AgentResponse::failed(e),
            }
        }

        let mut steps = Vec::new();
        match check {
            Some(check) => steps.push(format!(
                "проверить конфигурацию: {prefix}{check} — пройдена"
            )),
            // Молчать об отсутствии проверки нельзя: человек решит, что она
            // была.
            None => steps.push(format!("проверки конфигурации для '{unit}' нет")),
        }
        steps.push(command.clone());
        steps.push(format!("убедиться, что служба {unit} в нужном состоянии"));

        // Короткий текст задаёт сам запрос (действие, имя, sudo), а не разбор
        // команды: уведомление повторяет то, что человек увидит в плане.
        let short = format!("{prefix}{action}: {unit}");
        if let Err(r) = self
            .confirm_short(
                host_id,
                &host_name,
                "service",
                &command,
                intent,
                steps,
                short,
                weight::of_command(&command),
            )
            .await
        {
            return r;
        }

        let result = match self
            .exec(
                session_id,
                &command,
                ExecLimit::Step(crate::commands::ssh::EXEC_TIMEOUT_LONG),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "service",
                    Some(&command),
                    "failed",
                    None,
                    Some(&e),
                )
                .await;
                return AgentResponse::failed(e);
            }
        };

        // Проверка после — то, о чём забывают. `systemctl restart` возвращает
        // ноль, отправив службе сигнал; упала она через секунду или нет, из
        // кода возврата не видно.

        let state_result = self
            .exec(
                session_id,
                &format!("systemctl is-active {unit}"),
                ExecLimit::Fail(crate::commands::ssh::EXEC_TIMEOUT_READ),
            )
            .await;
        let state = state_result
            .as_ref()
            .map(|r| r.stdout.trim().to_string())
            .unwrap_or_else(|_| "неизвестно".to_string());
        let healthy = service_is_healthy(action, &state);

        if result.exit_code == Some(0) && healthy {
            log_action(
                &self.state().db,
                Some(&host_name),
                "service",
                Some(&command),
                "ok",
                result.exit_code.map(i64::from),
                None,
            )
            .await;
            info!(target: "agent", "{host_name}: {command} → {state}");
            return AgentResponse::ok(serde_json::json!({
                "state": state,
                "checked": check,
            }));
        }

        // Не поднялась. Последние строки журнала — это и есть ответ на
        // «почему», и добыть их должны мы: у агента может не быть права
        // читать журнал этой службы без sudo.
        let logs = self
            .exec(
                session_id,
                &format!("{prefix}journalctl -u {unit} -n 20 --no-pager"),
                ExecLimit::Fail(crate::commands::ssh::EXEC_TIMEOUT_READ),
            )
            .await
            .map(|r| r.stdout)
            .unwrap_or_default();

        log_action(
            &self.state().db,
            Some(&host_name),
            "service",
            Some(&command),
            "failed",
            result.exit_code.map(i64::from),
            Some(&format!("состояние: {state}")),
        )
        .await;
        AgentResponse::ok(serde_json::json!({
            "ok": false,
            "state": state,
            "exitCode": result.exit_code,
            "stderr": result.stderr,
            "logs": logs,
        }))
    }
}

/// Предел на длину заметки о хосте (#217).
///
/// Заметка — память о сервере, а не журнал работ: что за приложение, где
/// лежит, как выкатывается. Несколько абзацев. Без предела агент однажды
/// положит туда вывод команды целиком.
const NOTES_LIMIT: usize = 4 * 1024;

impl Tools {
    /// Заметки помощника о хосте (#217).
    ///
    /// Без `notes` — чтение, с `notes` — запись.
    ///
    /// **Запись без подтверждения, и это осознанно.** Заметка не трогает
    /// сервер, видна человеку в карточке хоста и стирается одной кнопкой.
    /// Спрашивать за неё — приучать нажимать «да», а тогда подтверждение
    /// перестанет что-либо значить там, где оно действительно нужно.
    ///
    /// Зачем: каждая сессия агента начинает с нуля и заново выясняет, что за
    /// приложение на сервере и как оно выкатывается. Это лишние команды,
    /// лишнее время и лишний риск ошибиться на разведке.
    async fn host_notes(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (host_id, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };
        let state = self.state();

        let Some(notes) = params.get("notes").and_then(|v| v.as_str()) else {
            let current: Option<(Option<String>,)> =
                match sqlx::query_as("SELECT agent_notes FROM hosts WHERE id = ?1")
                    .bind(host_id)
                    .fetch_optional(&state.db)
                    .await
                {
                    Ok(row) => row,
                    Err(e) => return AgentResponse::failed(format!("{e}")),
                };
            return AgentResponse::ok(serde_json::json!({
                "notes": current.and_then(|(n,)| n),
            }));
        };

        let notes = notes.trim();
        if notes.chars().count() > NOTES_LIMIT {
            return AgentResponse::failed(format!(
                "заметка длиннее {NOTES_LIMIT} знаков: это память о сервере, а не журнал работ"
            ));
        }
        // Пустая заметка — стереть: иначе очистить написанное агент не сможет.
        let value = if notes.is_empty() { None } else { Some(notes) };

        if let Err(e) = sqlx::query(
            "UPDATE hosts SET agent_notes = ?2, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
        )
        .bind(host_id)
        .bind(value)
        .execute(&state.db)
        .await
        {
            return AgentResponse::failed(format!("{e}"));
        }

        log_action(
            &state.db,
            Some(&host_name),
            "notes",
            value,
            "ok",
            None,
            None,
        )
        .await;
        info!(target: "agent", "{host_name}: заметка обновлена");
        AgentResponse::ok(serde_json::json!({ "saved": true, "notes": value }))
    }
}

impl Tools {
    /// Копирование файла с одного сервера на другой (#222).
    ///
    /// Зачем. При переезде файл гоняли через диск человека: скачать, потом
    /// загрузить. Для дампа базы на несколько гигабайт это лишний проход по
    /// диску, лишнее время и требование места, которого может не быть.
    ///
    /// Почему не `scp` между серверами. Он требует, чтобы серверы видели друг
    /// друга по сети и чтобы у одного был ключ от другого. При переезде верно
    /// обычно ни то, ни другое — а приложение подключено к обоим уже сейчас.
    ///
    /// **Оба хоста проверяются на доступ отдельно.** Разрешённый исходный
    /// сервер не даёт права писать на закрытый — и наоборот.
    ///
    /// Подтверждается как всякая запись: копия прежнего файла, возврат копии
    /// при обрыве и сам показ плана — общие с загрузкой, буквально тот же код.
    async fn copy_file(&self, params: serde_json::Value) -> AgentResponse {
        let from_host = match text_param(&params, "fromHost", "исходный хост (fromHost)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let from_path = match text_param(&params, "fromPath", "путь на исходном (fromPath)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let to_host = match text_param(&params, "toHost", "хост назначения (toHost)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let to_path = match text_param(&params, "toPath", "путь назначения (toPath)")
        {
            Ok(v) => v,
            Err(r) => return r,
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("скопировать файл между серверами");

        if let Some(r) = self
            .refuse_forbidden(to_host, "copy", "tee", &[to_path])
            .await
        {
            return r;
        }

        let (_, from_name, from_sftp) = match self.host_sftp(from_host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };
        let (to_id, to_name, to_sftp) = match self.host_sftp(to_host).await {
            Ok(v) => v,
            Err(e) => return AgentResponse::failed(e),
        };

        // Копировать файл сам в себя — не работа, а способ его потерять:
        // прежний уедет в копию, а на его место ляжет он же наполовину.
        if from_name == to_name && from_path == to_path {
            return AgentResponse::failed(
                "источник и назначение — один и тот же файл на одном и том же хосте".to_string(),
            );
        }

        // Закрытый файл копируется только под закрытое имя: иначе на втором
        // сервере его можно было бы прочитать без вопроса.
        let from_real = match transfer::real_path(&from_sftp, from_path).await {
            Ok(real) => real,
            Err(e) => return AgentResponse::failed(e),
        };
        let mut closed =
            secrets::secret_file(from_path).or_else(|| secrets::secret_file(&from_real));
        let target_closed = secrets::secret_file(to_path);
        if closed.is_none() && target_closed.is_none() {
            closed = match transfer::remote_kind(&from_sftp, &from_real).await {
                Ok(Some((russh_sftp::protocol::FileType::File, _))) => {
                    match transfer::head(&from_sftp, &from_real).await {
                        Ok(head) => {
                            secrets::has_private_key(&head).then_some("внутри закрытый ключ")
                        }
                        Err(e) => return AgentResponse::failed(e),
                    }
                }
                // Остальное назовёт проверка ниже.
                _ => None,
            };
        }
        if let (Some(what), None) = (closed, target_closed) {
            return self
                .refuse_secret(&from_name, "copy", from_path, what)
                .await;
        }

        let size = match transfer::remote_kind(&from_sftp, &from_real).await {
            Ok(Some((russh_sftp::protocol::FileType::Dir, _))) => {
                return AgentResponse::failed(format!(
                    "на исходном сервере по этому пути каталог: {from_path}"
                ));
            }
            Ok(Some((_, size))) => size,
            Ok(None) => {
                return AgentResponse::failed(format!("на исходном сервере нет файла: {from_path}"))
            }
            Err(e) => return AgentResponse::failed(e),
        };

        let mut send = PlanStep::run(format!(
            "скопировать {from_name}:{from_path} ({}) → {to_name}:{to_path}",
            transfer::human_size(size)
        ));
        let mut steps = Vec::new();
        match transfer::remote_kind(&to_sftp, to_path).await {
            Ok(Some((russh_sftp::protocol::FileType::Dir, _))) => {
                return AgentResponse::failed(format!(
                    "на сервере назначения по этому пути каталог: {to_path}"
                ));
            }
            Ok(Some(_)) => {
                if target_closed.is_some() {
                    send = send.with_notice(secrets::Notice::Replace);
                }
                steps.push(PlanStep::run(format!(
                    "прежний файл сохранить как {to_path}{}",
                    transfer::BACKUP_SUFFIX
                )));
            }
            Ok(None) => {}
            Err(e) => return AgentResponse::failed(e),
        }
        steps.insert(0, send);

        let detail = format!("{from_name}:{from_path} → {to_name}:{to_path}");
        // Спрашиваем у хоста НАЗНАЧЕНИЯ: меняется он, и подтверждение должно
        // называть тот сервер, на котором что-то станет иначе.
        if let Err(r) = self
            .confirm(
                to_id,
                &to_name,
                "copy",
                &detail,
                intent,
                steps,
                weight::of_transfer(size),
            )
            .await
        {
            return r;
        }

        match transfer::copy_between(&from_sftp, &from_real, &to_sftp, to_path).await {
            Ok(outcome) => {
                log_action(
                    &self.state().db,
                    Some(&to_name),
                    "copy",
                    Some(&detail),
                    "ok",
                    None,
                    None,
                )
                .await;
                info!(target: "agent", "скопировано: {detail}");
                AgentResponse::ok(
                    serde_json::json!({ "bytes": outcome.bytes, "backup": outcome.backup }),
                )
            }
            Err(e) => {
                log_action(
                    &self.state().db,
                    Some(&to_name),
                    "copy",
                    Some(&detail),
                    "failed",
                    None,
                    Some(&e),
                )
                .await;
                AgentResponse::failed(e)
            }
        }
    }
}

/// Сколько держать туннель открытым по умолчанию и сколько максимум (#219).
///
/// Самозакрытие здесь не удобство, а условие существования инструмента.
/// Забытый туннель — открытый порт на машине человека, ведущий внутрь его
/// боевого сервера; он переживёт и разговор, и сам разговор с агентом, и
/// закрывать его будет некому.
const TUNNEL_SECONDS: u64 = 300;
const TUNNEL_SECONDS_MAX: u64 = 3600;

/// Откуда берутся номера для временных пробросов агента.
///
/// Отрицательные: ключ реестра общий с правилами из базы, а их `id` выдаёт
/// AUTOINCREMENT и он всегда положительный. Столкнуться эти два множества не
/// могут по устройству, а не по договорённости.
static TUNNEL_COUNTER: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);

/// Следующий номер для временного проброса.
fn next_tunnel_id() -> i64 {
    TUNNEL_COUNTER.fetch_sub(1, std::sync::atomic::Ordering::Relaxed)
}

/// Описание туннеля агента.
///
/// Отдельной функцией ради проверки: адрес прослушки и вид проброса здесь
/// заданы жёстко, и тест следит, чтобы они такими и остались. Сделать адрес
/// параметром — однострочная правка, а последствие у неё — открытый всей
/// местной сети порт внутрь чужого боевого сервера.
fn tunnel_spec(
    forward_id: i64,
    remote_host: &str,
    remote_port: u16,
) -> crate::forwarding::ForwardSpec {
    crate::forwarding::ForwardSpec {
        forward_id,
        // Только local: dynamic — это SOCKS, выход куда угодно через сервер.
        kind: "local".to_string(),
        local_host: "127.0.0.1".to_string(),
        // 0 — порт выдаёт система: занятый порт не должен стать отказом, а
        // какой именно достался, всё равно сообщается в ответе.
        local_port: 0,
        remote_host: Some(remote_host.to_string()),
        remote_port: Some(remote_port),
    }
}

impl Tools {
    /// Временный проброс порта для агента (#219).
    ///
    /// Зачем. Многое на сервере не слушает наружу и не должно: PostgreSQL,
    /// Redis, внутренний HTTP админки. Посмотреть на них агент мог только
    /// через команды в оболочке — `psql -c`, `redis-cli`, `curl` — то есть
    /// через строку, которую ещё надо собрать без ошибок.
    ///
    /// Что здесь важно.
    ///
    /// **Слушаем только `127.0.0.1`.** Адрес прослушки не параметр и не
    /// станет им: `0.0.0.0` открыл бы внутренности чужого сервера всей сети
    /// вокруг ноутбука, включая кафе и коворкинг.
    ///
    /// **Только `local`.** `dynamic` — это SOCKS, то есть выход куда угодно
    /// через сервер, а `remote` открывает порт на самом сервере. Ни то, ни
    /// другое не является «доступом к внутренней службе».
    ///
    /// **Закрывается сам.** Срок — часть подтверждения: человек видит не
    /// только куда, но и насколько.
    async fn tunnel(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let remote_port = match params.get("remotePort").and_then(|v| v.as_u64()) {
            Some(p) if (1..=65535).contains(&p) => p as u16,
            _ => return AgentResponse::failed("не указан порт на сервере (remotePort, 1–65535)"),
        };
        // Умолчание — сама машина: внутренние службы слушают на ней. Другой
        // адрес допустим (сосед в локальной сети сервера), но называется явно.
        let remote_host = params
            .get("remoteHost")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("127.0.0.1")
            .to_string();
        let seconds = params
            .get("seconds")
            .and_then(|v| v.as_u64())
            .unwrap_or(TUNNEL_SECONDS)
            .clamp(1, TUNNEL_SECONDS_MAX);
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("доступ к внутренней службе");

        let (host_id, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };

        let mut plan = PendingPlan::new(
            host_id,
            host_name.clone(),
            format!("{intent}: туннель до {remote_host}:{remote_port} на {seconds} с"),
            vec![PlanStep::run(format!(
                "открыть на 127.0.0.1 проброс до {remote_host}:{remote_port} \
                 через {host_name}, закрыть через {seconds} с"
            ))],
        );

        // Туннель к другим машинам сети сервера без окна не открываем: это уже не
        // «этот сервер», а всё, до чего он дотягивается.
        plan.trustable = is_loopback_host(&remote_host);
        if let Err(e) = self.ask(plan).await {
            log_action(
                &self.state().db,
                Some(&host_name),
                "tunnel",
                Some(&format!("{remote_host}:{remote_port}")),
                "refused",
                None,
                Some(&e),
            )
            .await;
            return AgentResponse::failed(e);
        }

        let session_id = match self.session_for(host_id).await {
            Ok(id) => id,
            Err(e) => return AgentResponse::failed(e),
        };

        let forward_id = next_tunnel_id();
        let state = self.state();
        let bound = match state
            .forwards
            .start(
                state.ssh.clone(),
                session_id,
                tunnel_spec(forward_id, &remote_host, remote_port),
            )
            .await
        {
            Ok(bound) => bound,
            Err(e) => return AgentResponse::failed(e),
        };

        // Закрытие по сроку. Задача отдельная и живёт сама: ответ агенту
        // уходит сразу, иначе он ждал бы весь срок вместо того, чтобы
        // пользоваться туннелем.
        let forwards = state.forwards.clone();
        let closing_host = host_name.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
            if forwards.stop(forward_id).await {
                info!(target: "agent", "{closing_host}: туннель закрыт по сроку ({seconds} с)");
            }
        });

        log_action(
            &state.db,
            Some(&host_name),
            "tunnel",
            Some(&format!("{bound} → {remote_host}:{remote_port}")),
            "ok",
            None,
            Some(&format!("{seconds} с")),
        )
        .await;
        info!(target: "agent", "{host_name}: туннель {bound} → {remote_host}:{remote_port}");

        AgentResponse::ok(serde_json::json!({
            "address": bound,
            "target": format!("{remote_host}:{remote_port}"),
            "seconds": seconds,
            "note": "туннель закроется сам по истечении срока",
        }))
    }
}

/// Сниппет в том виде, в каком его видит агент (#220).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentSnippet {
    name: String,
    /// Команда показывается целиком, и это не упущение: агент должен знать,
    /// что предлагает выполнить. Скрывать её было бы хуже — он предлагал бы
    /// человеку подтвердить то, чего сам не видел.
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

impl Tools {
    /// Сниппеты, открытые агенту (#220).
    ///
    /// Открытые — не все. В сниппеты пишут команды целиком, как их набирают
    /// руками, вместе с паролями и токенами прямо в строке. Поэтому у каждого
    /// свой флаг, выключенный по умолчанию, и выборка идёт только по
    /// включённым.
    async fn snippets_list(&self) -> AgentResponse {
        let rows: Result<Vec<(String, String, Option<String>)>, _> = sqlx::query_as(
            "SELECT name, command, description FROM snippets \
             WHERE agent_access = 1 ORDER BY sort_order, name",
        )
        .fetch_all(&self.state().db)
        .await;

        match rows {
            Ok(rows) => {
                let snippets: Vec<AgentSnippet> = rows
                    .into_iter()
                    .map(|(name, command, description)| AgentSnippet {
                        name,
                        command,
                        description,
                    })
                    .collect();
                AgentResponse::ok(serde_json::json!({ "snippets": snippets }))
            }
            Err(e) => AgentResponse::failed(format!("{e}")),
        }
    }

    /// Выполнить сниппет на хосте (#220).
    ///
    /// Сниппет — это команда владельца, написанная им самим и проверенная на
    /// его же серверах. Отсюда весь смысл: агент не придумывает, как что-то
    /// делается здесь, а берёт уже принятый способ.
    ///
    /// Выполняется **планом с подтверждением**, тем же самым, что и обычные
    /// изменения. Ровно через `plan`, а не похожим кодом рядом: подтверждение,
    /// проверка запрещённого, журнал и остановка на первой ошибке должны
    /// работать одинаково, а два похожих пути расходятся через полгода.
    ///
    /// То, что команду написал владелец, подтверждения не отменяет: написал он
    /// её для себя и своей минуты, а не для того, чтобы её запускали без
    /// спроса.
    async fn run_snippet(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let name = match text_param(&params, "snippet", "сниппет") {
            Ok(v) => v,
            Err(r) => return r,
        };

        let found: Option<(String, Option<String>)> = match sqlx::query_as(
            "SELECT command, description FROM snippets WHERE name = ?1 AND agent_access = 1",
        )
        .bind(name)
        .fetch_optional(&self.state().db)
        .await
        {
            Ok(row) => row,
            Err(e) => return AgentResponse::failed(format!("{e}")),
        };

        let Some((command, description)) = found else {
            // Один ответ и для «нет такого», и для «есть, но закрыт»: иначе
            // перебором имён составляется список всех сниппетов владельца.
            return AgentResponse::failed(format!("сниппет '{name}' недоступен"));
        };

        let intent = match description {
            Some(d) if !d.trim().is_empty() => format!("сниппет «{name}»: {d}"),
            _ => format!("сниппет «{name}»"),
        };

        self.plan(serde_json::json!({
            "host": host,
            "intent": intent,
            "steps": [command],
        }))
        .await
    }
}

/// Сколько секунд наблюдать за выводом по умолчанию и сколько максимум
/// (#218).
///
/// Предел жёсткий, и он тут главное. Команда с `-f` не заканчивается никогда;
/// всё, что делает этот инструмент, — ограничивает её временем. Убери предел,
/// и канал занят навсегда, а агент ждёт ответа, которого не будет.
///
/// Две минуты сверху — потому что дольше держать сессию занятой ради
/// наблюдения незачем: если за две минуты в журнале ничего не появилось,
/// смотреть надо не туда.
const FOLLOW_SECONDS: u64 = 15;
const FOLLOW_SECONDS_MAX: u64 = 120;

impl Tools {
    /// Смотреть на вывод команды отведённое время (#218).
    ///
    /// Зачем. Агент видел только готовый результат: команда либо завершилась,
    /// либо не уложилась в предел и считалась провалившейся. Про выкатку это
    /// означало «не знаю, идёт она или встала» — самое неприятное состояние,
    /// потому что делать с ним нечего.
    ///
    /// Теперь `journalctl -f` во время перезапуска или `tail -f` по логу
    /// приложения можно посмотреть столько, сколько нужно, и получить
    /// собранное за это время.
    ///
    /// Подтверждения нет: это чтение, и проверка команды та же, что у
    /// `darwaza_run`, — с единственным послаблением на флаг слежения.
    async fn follow(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let command = match text_param(&params, "command", "команда") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let seconds = params
            .get("seconds")
            .and_then(|v| v.as_u64())
            .unwrap_or(FOLLOW_SECONDS)
            .clamp(1, FOLLOW_SECONDS_MAX);

        let (host_id, host_name, sudo_allowed) = match self.allowed_host_full(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };

        if let Some(reason) = safety::is_forbidden_outright(command) {
            log_action(
                &self.state().db,
                Some(&host_name),
                "follow",
                Some(command),
                "refused",
                None,
                Some(&reason),
            )
            .await;
            return AgentResponse::failed(reason);
        }
        if let Err(refusal) = safety::is_read_only_for_follow(command, &sudo_allowed) {
            let reason = refusal.to_string();
            log_action(
                &self.state().db,
                Some(&host_name),
                "follow",
                Some(command),
                "refused",
                None,
                Some(&reason),
            )
            .await;
            return AgentResponse::failed(reason);
        }

        let session_id = match self.session_for(host_id).await {
            Ok(id) => id,
            Err(e) => return AgentResponse::failed(e),
        };

        let limit = ExecLimit::Collect(std::time::Duration::from_secs(seconds));
        match self
            .exec_reading(session_id, &host_name, "follow", command, limit)
            .await
        {
            Ok((result, note)) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "follow",
                    Some(command),
                    "ok",
                    result.exit_code.map(i64::from),
                    Some(&format!("{seconds} с")),
                )
                .await;
                info!(target: "agent", "наблюдение на {host_name} ({seconds} с): {command}");
                let mut value = with_note(result, note);
                if let Some(map) = value.as_object_mut() {
                    map.insert("seconds".into(), seconds.into());
                }
                AgentResponse::ok(value)
            }
            Err(e) => AgentResponse::failed(e),
        }
    }
}

/// Из чего складывается сводка о сервере (#224).
///
/// Набор закрытый и задан здесь, а не приходит от агента. Это не удобство
/// реализации: «выполни мне вот эти команды одним вызовом» было бы обходом
/// проверки команд целиком. Сводка — заранее известные вопросы, на которые
/// приложение знает, как ответить безопасно.
///
/// Все команды — только чтение и без `sudo`: сводку должно быть можно взять на
/// любом разрешённом хосте, ничего не настраивая. Поэтому в слушающих портах
/// не будет имён процессов — для них нужен `sudo`, и это отдельный разговор
/// (#214).
///
/// Сторожевой тест ниже проверяет каждую строку этого списка обычной проверкой
/// читающих команд. Без него сюда однажды допишут удобную команду, которую
/// агенту через `darwaza_run` выполнить нельзя.
const SUMMARY_PARTS: [(&str, &str); 7] = [
    ("os", "cat /etc/os-release"),
    ("kernel", "uname -sr"),
    ("uptime", "uptime"),
    ("disk", "df -h"),
    ("memory", "free -h"),
    // Без `-p`: имена процессов требуют прав, а порты видны и так.
    ("listening", "ss -tuln"),
    (
        "failed_services",
        "systemctl list-units --failed --no-pager",
    ),
];

/// Сколько текста берём от каждой части сводки.
///
/// `df -h` на машине с полусотней точек монтирования — это экран, а семь
/// таких частей сразу уедут в контекст агента. Обрезанное помечается, а не
/// молчит.
const SUMMARY_PART_LIMIT: usize = 4 * 1024;

/// Одна часть сводки.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SummaryPart {
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
    /// Почему части нет. Команда могла не найтись — `ss` есть не везде.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Обрезать вывод до предела, сообщив об этом.
fn clip(text: &str, limit: usize) -> (String, bool) {
    let trimmed = text.trim_end();
    if trimmed.len() <= limit {
        return (trimmed.to_string(), false);
    }
    // Режем по границе символа: строка по байтам рвёт UTF-8, а в выводе
    // команд бывают и русские буквы, и рамки псевдографики.
    let mut end = limit;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    (trimmed[..end].to_string(), true)
}

impl Tools {
    /// Сводка о сервере одним вызовом (#224).
    ///
    /// Удобство, а не новая возможность: всё это агент мог узнать и раньше,
    /// но пятью вызовами `darwaza_run` — то есть пятью кругами «спросить,
    /// дождаться, разобрать». Первый разговор о незнакомом сервере почти
    /// всегда начинается именно с этих вопросов.
    ///
    /// Неудача одной части не отменяет остальных: `ss` установлен не везде, и
    /// отсутствие портов — не повод не показать диск и память.
    async fn summary(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (host_id, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };
        let session_id = match self.session_for(host_id).await {
            Ok(id) => id,
            Err(e) => return AgentResponse::failed(e),
        };

        let mut parts = serde_json::Map::new();
        for (name, command) in SUMMARY_PARTS {
            let part = match self
                .exec(
                    session_id,
                    command,
                    ExecLimit::Fail(crate::commands::ssh::EXEC_TIMEOUT_READ),
                )
                .await
            {
                Ok(result) if result.exit_code == Some(0) => {
                    let (output, truncated) = clip(&result.stdout, SUMMARY_PART_LIMIT);
                    SummaryPart {
                        command: command.to_string(),
                        output: Some(output),
                        truncated,
                        error: None,
                    }
                }
                // Ненулевой код — тоже неудача части, но разборчивая: чаще
                // всего это «команда не найдена».
                Ok(result) => SummaryPart {
                    command: command.to_string(),
                    output: None,
                    truncated: false,
                    error: Some(clip(&result.stderr, SUMMARY_PART_LIMIT).0),
                },
                Err(e) => SummaryPart {
                    command: command.to_string(),
                    output: None,
                    truncated: false,
                    error: Some(e),
                },
            };
            parts.insert(
                name.to_string(),
                serde_json::to_value(part).unwrap_or_default(),
            );
        }

        log_action(
            &self.state().db,
            Some(&host_name),
            "summary",
            None,
            "ok",
            None,
            None,
        )
        .await;
        info!(target: "agent", "{host_name}: сводка о сервере");
        AgentResponse::ok(serde_json::json!({ "host": host_name, "parts": parts }))
    }
}

/// Сколько записей журнала отдаём за раз и сколько максимум можно попросить
/// (#221).
///
/// Журнал ведётся с первого дня, и на живом сервере он длинный. Без предела
/// первый же вызов увёз бы в контекст агента всю историю хоста — а нужна ему
/// последняя работа, а не вся.
const JOURNAL_LIMIT: i64 = 50;
const JOURNAL_LIMIT_MAX: i64 = 200;

/// Запись журнала в том виде, в каком её видит агент.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JournalEntry {
    at: String,
    action: String,
    outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

/// Строка журнала как она лежит в базе: время, действие, что именно, итог,
/// код возврата, примечание.
type JournalRow = (
    String,
    String,
    Option<String>,
    String,
    Option<i64>,
    Option<String>,
);

/// Последние записи журнала по хосту, от старой к новой.
///
/// Вынесено из инструмента, чтобы запрос выполнял тест. Запрос, который
/// исполняется только у пользователя, — это не проверенный запрос: ровно так
/// в августе до окна доехало «14 values for 15 columns».
///
/// Выбираем с конца (`ORDER BY id DESC`), а отдаём с начала: `LIMIT` иначе
/// отрезал бы свежее вместо старого. Порядок по `id`, а не по `at`: время
/// пишется с точностью до секунды, и несколько действий одной секунды
/// расположились бы как попало.
async fn journal_entries(
    db: &sqlx::SqlitePool,
    host: &str,
    limit: i64,
) -> Result<Vec<JournalEntry>, sqlx::Error> {
    let rows: Vec<JournalRow> = sqlx::query_as(
        "SELECT at, action, detail, outcome, exit_code, note FROM agent_log \
         WHERE host = ?1 ORDER BY id DESC LIMIT ?2",
    )
    .bind(host)
    .bind(limit)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .rev()
        .map(
            |(at, action, detail, outcome, exit_code, note)| JournalEntry {
                at,
                action,
                outcome,
                detail,
                exit_code,
                note,
            },
        )
        .collect())
}

impl Tools {
    /// Журнал собственных действий агента по хосту (#221).
    ///
    /// Зачем. Каждая сессия агента начинается с нуля: он не помнит, что делал
    /// вчера, и повторяет разведку, а иногда и ошибку. Заметка о сервере
    /// (#217) отвечает «что здесь устроено», журнал — «что здесь уже делали».
    ///
    /// Отказы показываются наравне с успехами, и это важнее, чем кажется:
    /// «эту команду вчера не дали выполнить» избавляет от второй попытки в
    /// том же тупике.
    ///
    /// **Хост обязателен и проверяется на доступ.** Журнал ведётся по именам
    /// хостов, в том числе закрытых для агента; без проверки чтение журнала
    /// стало бы способом узнать, что человек делает на серверах, куда агента
    /// не пускали.
    ///
    /// **Само чтение журнала в журнал не пишется.** Иначе каждая сессия
    /// начинала бы с записи о том, что она прочитала журнал, и через неделю
    /// журнал состоял бы в основном из чтений журнала.
    async fn journal(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (_, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };

        let limit = params
            .get("limit")
            .and_then(|v| v.as_i64())
            .unwrap_or(JOURNAL_LIMIT)
            .clamp(1, JOURNAL_LIMIT_MAX);

        let entries = match journal_entries(&self.state().db, &host_name, limit).await {
            Ok(entries) => entries,
            Err(e) => return AgentResponse::failed(format!("{e}")),
        };

        AgentResponse::ok(serde_json::json!({
            "host": host_name,
            "count": entries.len(),
            "entries": entries,
        }))
    }
}

/// Событие для окна: агент просит открыть человеку вкладку (#216).
pub const TERMINAL_EVENT: &str = "agent://terminal";

/// Что открыть человеку в терминале.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalRequest {
    pub host_id: i64,
    pub host: String,
    /// Команда, которая будет **набрана**, но не выполнена.
    pub command: Option<String>,
}

impl Tools {
    /// Открыть человеку вкладку с подготовленной командой (#216).
    ///
    /// Команда набирается в приглашении и **не выполняется**: Enter нажимает
    /// человек. Поэтому подтверждения здесь нет — выполнять нечего.
    ///
    /// Зачем это нужно. Часть работы агенту запрещена навсегда: разметка
    /// диска, смена ключа сервера, всё из списка `safety::NEVER`. Раньше он
    /// мог только написать «сделайте сами», и человек набирал команду заново,
    /// рискуя опечататься там, где опечатка дорога. Теперь команда уже набрана
    /// в своей вкладке — остаётся зайти в неё, прочитать и решить. Сама вкладка
    /// на экран не выходит: человек может печатать в другой.
    ///
    /// Запрещённое остаётся запрещённым **для агента**: он по-прежнему не
    /// может её выполнить. Но подать её человеку — не выполнение, а
    /// предложение, и решает по-прежнему человек.
    async fn open_terminal(&self, params: serde_json::Value) -> AgentResponse {
        let host = match text_param(&params, "host", "хост") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let command = params
            .get("command")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|c| !c.is_empty());

        // Перевод строки в набранной команде означал бы выполнение — а обещано
        // обратное. И не только он: Ctrl-O (`\x0f`) в bash и zsh исполняет
        // набранную строку, Tab запускает дополнение, Ctrl-C/Ctrl-D/Esc
        // управляют самой оболочкой. Поэтому в набранном допускаются только
        // печатные знаки. Отклоняем явно, а не вырезаем молча: агент должен
        // знать, что его замысел не исполнен, иначе он решит, что команда пошла.
        if command.is_some_and(has_control_chars) {
            return AgentResponse::failed(
                "команда не должна содержать перевод строки и управляющие символы: она \
                 набирается, но не выполняется — Enter нажимает человек",
            );
        }

        let (host_id, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };

        let request = TerminalRequest {
            host_id,
            host: host_name.clone(),
            command: command.map(str::to_string),
        };
        if let Err(e) = self.app.emit(TERMINAL_EVENT, &request) {
            return AgentResponse::failed(format!("не удалось открыть вкладку: {e}"));
        }

        log_action(
            &self.state().db,
            Some(&host_name),
            "open_terminal",
            command,
            "ok",
            None,
            params.get("reason").and_then(|v| v.as_str()),
        )
        .await;
        info!(target: "agent", "{host_name}: открыта вкладка человеку");
        AgentResponse::ok(serde_json::json!({
            "opened": true,
            "note": "вкладка появится рядом с открытыми, с пометкой, и сама на экран не \
                     выйдет: скажите владельцу, что она его ждёт. Команда, если она была, \
                     набирается после подключения и сама не выполняется",
        }))
    }
}

/// Шаги плана из запроса агента.
///
/// Любой элемент не строкой — отказ всего плана. Молчаливо выбросить его
/// значило бы показать и выполнить меньше, чем описал агент, а агент считал бы
/// остальное выполненным.
fn parse_steps(params: &serde_json::Value) -> Result<Vec<String>, String> {
    let list = match params.get("steps").and_then(|v| v.as_array()) {
        Some(list) if !list.is_empty() => list,
        _ => return Err("не указаны шаги".to_string()),
    };
    list.iter()
        .enumerate()
        .map(|(index, value)| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("шаг {} не строка: ожидается команда текстом", index + 1))
        })
        .collect()
}

/// Адрес и пользователь хоста для окна подтверждения.
async fn host_address(
    db: &sqlx::SqlitePool,
    host_id: i64,
) -> Result<Option<(String, String)>, String> {
    sqlx::query_as("SELECT hostname, username FROM hosts WHERE id = ?1")
        .bind(host_id)
        .fetch_optional(db)
        .await
        .map_err(|e| format!("{e}"))
}

/// Событие для окна: пришёл план, требующий решения.
pub const PLAN_EVENT: &str = "agent://plan";

/// Сообщить окну, что карточка плана больше не действует.
pub fn emit_plan_gone(app: &AppHandle, id: &str, reason: super::PlanGoneReason) {
    let payload = super::PlanGone { id: id.to_string(), reason };
    // Решение принято — висящее уведомление с кнопками больше не нужно.
    crate::notify_actions::close_for_plan(id);
    if let Err(e) = app.emit(super::PLAN_GONE_EVENT, &payload) {
        tracing::warn!(target: "agent", "plan_gone не доставлено окну: {e}");
    }
}

/// Событие для окна: подтверждённый план выполнен или остановлен (#255).
pub const PLAN_RESULT_EVENT: &str = "agent://plan_result";

/// Отказ, пока хранилище секретов заперто мастер-паролем.
const VAULT_LOCKED: &str = "хранилище секретов заперто: план снят";

/// Исход одного шага для окна.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepReport {
    pub title: String,
    /// `done` — код 0; `failed` — ненулевой код или сбой связи; `blocked` —
    /// запрещённый шаг, до SSH не дошёл; `notRun` — не выполнялся.
    pub outcome: &'static str,
    pub exit_code: Option<i64>,
}

/// Итог плана для окна. **Без вывода команд**: stdout/stderr могут нести
/// секреты (конфиги, переменные окружения), а окно показывает итог на виду.
/// Вывод остаётся у агента и в журнале действий.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanReport {
    pub plan_id: String,
    pub host: String,
    /// `completed` | `stopped`.
    pub status: &'static str,
    pub steps: Vec<StepReport>,
    /// Почему остановились; усечено, чтобы не нести длинный текст ошибки.
    pub reason: Option<String>,
    pub done: usize,
    pub total: usize,
    /// План прошёл без вопроса, под «доверием на время»: окну нужен другой
    /// текст, чем для плана, который подтвердил человек.
    pub unattended: bool,
}

const REASON_MAX_CHARS: usize = 300;

impl PlanReport {
    /// Собрать итог из ответа `run_plan`. Берутся только исходы и коды.
    pub fn from_result(
        plan_id: &str,
        host: &str,
        steps: &[String],
        result: &serde_json::Value,
    ) -> Self {
        let mut reports: Vec<StepReport> = Vec::with_capacity(steps.len());
        for entry in result["completed"].as_array().into_iter().flatten() {
            let code = entry["exitCode"].as_i64();
            reports.push(StepReport {
                title: entry["step"].as_str().unwrap_or_default().to_string(),
                outcome: if code == Some(0) { "done" } else { "failed" },
                exit_code: code,
            });
        }
        let stopped = result["status"] == "stopped";
        let blocked = result["blocked"] == true;
        let stopped_at = result["stoppedAt"].as_str();
        // Сбой связи на шаге: шаг не попал ни в completed, ни в notRun.
        if stopped && !blocked {
            if let Some(title) = stopped_at {
                if reports.last().map(|r| r.title.as_str()) != Some(title) {
                    reports.push(StepReport {
                        title: title.to_string(),
                        outcome: "failed",
                        exit_code: None,
                    });
                }
            }
        }
        for (i, entry) in result["notRun"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            reports.push(StepReport {
                title: entry.as_str().unwrap_or_default().to_string(),
                outcome: if blocked && i == 0 {
                    "blocked"
                } else {
                    "notRun"
                },
                exit_code: None,
            });
        }
        let done = reports.iter().filter(|r| r.outcome == "done").count();
        PlanReport {
            plan_id: plan_id.to_string(),
            host: host.to_string(),
            status: if stopped { "stopped" } else { "completed" },
            reason: result["reason"]
                .as_str()
                .map(|r| r.chars().take(REASON_MAX_CHARS).collect()),
            steps: reports,
            done,
            total: steps.len(),
            unattended: false,
        }
    }
}

impl Tools {
    /// Действует ли «доверие на время» этому серверу прямо сейчас. Возвращает
    /// снимок записи сервера. Если запись изменилась (адрес, порт, пользователь,
    /// доступ агента — в том числе через синхронизацию), доверие снимается и
    /// окно узнаёт об этом.
    async fn trust_now(&self, host_id: i64) -> Option<String> {
        let state = self.state();
        let now = std::time::Instant::now();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let had = state
            .trust
            .list(now, now_ms)
            .iter()
            .any(|t| t.host_id == host_id);
        let fingerprint = super::trust::host_fingerprint(&state.db, host_id)
            .await
            .unwrap_or_default();
        if state.trust.is_active(host_id, now, now_ms, &fingerprint) {
            return Some(fingerprint);
        }
        if had {
            crate::commands::agent::announce_trust(&self.app, &state);
        }
        None
    }

    /// Файлы на компьютере без окна — откуда и куда угодно, кроме чувствительных
    /// мест. Существующий файл заменяется без вопроса, только если он назван в
    /// списке «можно заменять» или агент сам скачал его за этот срок.
    async fn local_gate_ok(&self, plan: &PendingPlan) -> bool {
        if plan.local.is_empty() {
            return true;
        }
        let state = self.state();
        // Список «можно заменять без вопроса» (Настройки → Безопасность).
        let replaceable = super::trust::allowed_dirs(&state.db).await;
        let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
        let own = own_dirs();
        let data = data_dirs();
        let install = install_dir();
        for item in &plan.local {
            // Файл в папке установки, названный в списке точным путём (сама
            // программа и darwaza-mcp), заменяется без окна: так ставится
            // новая сборка. Остальное в папке установки и все папки данных —
            // чувствительные, как всегда.
            let own = transfer::own_for(
                &item.path,
                item.write,
                &replaceable,
                install.as_deref(),
                &data,
                &own,
            );
            // Чувствительное место спрашивает всегда: для записи — автозапуск,
            // настройки, папка Darwaza; для чтения — ключи, пароли, профили.
            let sensitive = |path: &std::path::Path| {
                if item.write {
                    transfer::sensitive_local(path, home.as_deref(), own)
                } else {
                    transfer::sensitive_local_read(path, home.as_deref(), own)
                }
            };
            if sensitive(&item.path).is_some() {
                return false;
            }
            // Папка на загрузку: каждый файл внутри проверяется отдельно.
            if !item.write && item.path.is_dir() {
                let mut seen = 0usize;
                let mut stack = vec![item.path.clone()];
                while let Some(dir) = stack.pop() {
                    let Ok(entries) = std::fs::read_dir(&dir) else {
                        return false;
                    };
                    for entry in entries.flatten() {
                        seen += 1;
                        if seen > 20_000 || sensitive(&entry.path()).is_some() {
                            return false;
                        }
                        if entry.path().is_dir() {
                            stack.push(entry.path());
                        }
                    }
                }
            }
            // Новое имя в каталоге из PATH — новая команда: спрашивает.
            if item.write
                && !item.path.exists()
                && transfer::on_user_path(&item.path, home.as_deref())
            {
                return false;
            }
            // Новый файл — без вопроса куда угодно. Существующий заменяется
            // без вопроса, только если назван в списке или скачан агентом за срок.
            if item.write && item.path.exists() {
                let real = transfer::resolve(&item.path);
                let ours = state.trust.was_downloaded(plan.host_id, &real);
                let listed =
                    transfer::allowed_by(&item.path, &replaceable) != transfer::Allowed::No;
                if !listed && !ours {
                    return false;
                }
            }
        }
        true
    }

    /// Спросить человека и дождаться ответа.
    ///
    /// Ожидание ограничено: агент, повисший навсегда из-за закрытого окна,
    /// выглядит как поломка приложения, хотя решение просто некому принять.
    async fn ask(&self, plan: PendingPlan) -> Result<Option<String>, String> {
        let meta = plan.clone();
        // Запись сервера, как она была, когда человеку показали план: подтверждено
        // именно это, и если она изменится до старта, план снимается. Брать её
        // после ответа значило бы подтверждать то, чего человек не видел.
        let shown_fingerprint = super::trust::host_fingerprint(&self.state().db, plan.host_id).await;
        let Granted { trusted, beside } = self.ask_inner(plan).await?;
        // Подтверждено (человеком или доверием): дальше — очередь сервера (#318).
        // Если доверие кончилось, пока ждали, человек спрошен заново, и
        // выполнять надо уже как подтверждённое им, а не как «по доверию».
        let trust_dropped = self
            .gate(&meta, trusted.is_some(), beside, shown_fingerprint)
            .await?;
        Ok(if trust_dropped { None } else { trusted })
    }

    async fn ask_inner(&self, mut plan: PendingPlan) -> Result<Granted, String> {
        let state = self.state();

        // Пока приложение заперто мастер-паролем, окно плана открылось бы под
        // экраном разблокировки: его не видно, но фокус и щелчки оно забирает.
        // Выполниться план всё равно не мог бы, поэтому отказ — сразу.
        if self.vault_locked().await {
            return Err(VAULT_LOCKED.to_string());
        }

        // Адрес — того хоста, на котором план выполнится: по `id`, а не по
        // имени. Имя не уникально, и при двух хостах «db» окно показало бы
        // один адрес, а команды ушли бы на другой.
        if let Some((address, user)) = host_address(&state.db, plan.host_id).await? {
            plan.host_address = address;
            plan.host_user = user;
        }

        let caller = CALLER.try_with(Clone::clone).unwrap_or_default();
        plan.client = caller.client;
        plan.agent = caller.agent;
        plan.session = caller.session;
        plan.peer = caller.peer;

        // Срок — тот же, что у ожидания ниже, и считается один раз: окно
        // показывает обратный отсчёт, который не должен расходиться с делом.
        plan.expires_at =
            chrono::Utc::now().timestamp_millis() + super::PLAN_DECISION_TIMEOUT.as_millis() as i64;

        // «Доверие на время» (#307): человек заранее разрешил этому серверу на
        // срок. Только для того, что не удаление, не в списке «спрашивать
        // всегда» и (для файлов на компьютере) лежит в разрешённых папках.
        // Решение принимается по тексту шагов после очистки невидимого, то есть
        // по тому, что увидел бы человек. Это защита от случайностей, а не от
        // намеренно подложенного: команда внутри записанного файла тут не видна.
        let shown = plan.clone().for_display();
        let steps_ok = plan.trustable
            && shown.steps.iter().all(|step| {
                step.will_run()
                    && step.notice_code.is_none()
                    && safety::trust_exempt(&step.title).is_none()
            });
        if steps_ok {
            if let Some(fingerprint) = self.trust_now(plan.host_id).await {
                if self.local_gate_ok(&plan).await {
                    let titles: Vec<&str> = shown.steps.iter().map(|s| s.title.as_str()).collect();
                    // Шаги целиком (в них пути), замысел — коротко: журнал должен
                    // назвать, что именно прошло без окна.
                    let intent: String = shown.intent.chars().take(200).collect();
                    // Шаги и замысел раздельно: замысел — слова агента, окно
                    // подписывает их отдельно, а разделитель мог бы стоять и в шаге.
                    let detail: String = format!("доверие на время · {}", titles.join(" ; "))
                        .chars()
                        .take(4000)
                        .collect();
                    // Нет записи — нет прохода без вопроса: человек должен
                    // увидеть план в окне, а не остаться без следа.
                    let logged = log_action_checked(
                        &state.db,
                        Some(&plan.host),
                        crate::commands::TRUSTED_ACTION,
                        Some(&detail),
                        "ok",
                        None,
                        Some(&intent),
                    )
                    .await;
                    if logged {
                        // Счётчик «без вопроса» узнаёт о записи сразу, а не по итогу.
                        crate::commands::announce_unattended(&self.app, &state.db).await;
                        info!(target: "agent", "доверие на время: пропущено без окна на {}", plan.host);
                        TRUST_USED
                            .try_with(|used| used.store(true, std::sync::atomic::Ordering::SeqCst))
                            .ok();
                        return Ok(Granted {
                            trusted: Some(fingerprint),
                            beside: None,
                        });
                    }
                }
            }
        }

        plan.queue = self.queue_note(&plan).await;
        // Уведомление составляется из того, что прислал агент: замену невидимых
        // знаков надо заметить, а не скрыть (#319).
        let original = plan.clone();
        let plan = plan.for_display();
        let waiting = state.plans.enqueue(plan.clone()).await;
        let mut gone = super::GoneGuard::new(state.plans.clone(), plan.id.clone(), {
            let app = self.app.clone();
            let id = plan.id.clone();
            move |reason| emit_plan_gone(&app, &id, reason)
        });

        // Сначала план — окну, и только потом подсветка и уведомление. Раньше
        // было наоборот, а уведомление на Linux — блокирующий вызов D-Bus: если
        // демон уведомлений отвечал долго или не отвечал, окно не получало плана
        // до конца ожидания, и пять минут шли впустую.
        if let Err(e) = self.app.emit(PLAN_EVENT, &plan) {
            // Некому показать план — значит некому и подтвердить. Убираем
            // его из очереди сразу: иначе человек пять минут ждал бы окна,
            // которого не будет.
            state.plans.resolve(&plan.id, PlanVerdict::Rejected).await;
            return Err(format!("не удалось показать план: {e}"));
        }
        // Идущая на сервере задача могла смениться, пока план показывали.
        if plan.queue.is_some() {
            queue::refresh_plans(&self.app, plan.host_id, Some(&plan.id)).await;
        }
        // Отдельной задачей: ответа агенту уведомление не касается и ждать его
        // здесь незачем, как бы долго оно ни шло.
        let app = self.app.clone();
        tauri::async_runtime::spawn(async move {
            crate::notify_actions::plan_waiting(&app, original).await;
        });

        // Уход агента — первым (`biased`): подтверждение, пришедшее в тот же миг,
        // уже ничего не запускает.
        let decision = tokio::select! {
            biased;
            _ = super::caller_left() => {
                state.plans.forget(&plan.id).await;
                gone.finish(super::PlanGoneReason::Cancelled);
                return Err("агент отключился, не дождавшись решения".to_string());
            }
            decision = tokio::time::timeout(super::PLAN_DECISION_TIMEOUT, waiting) => decision,
        };
        match decision {
            Ok(Ok(PlanVerdict::Approved)) => {
                gone.disarm();
                Ok(Granted::default())
            }
            Ok(Ok(PlanVerdict::ApprovedBeside(job))) => {
                gone.disarm();
                Ok(Granted {
                    trusted: None,
                    beside: Some(job),
                })
            }
            Ok(Ok(PlanVerdict::Rejected)) => {
                // Об отказе окну сообщает та команда, которой человек отказал.
                gone.disarm();
                Err("план отклонён".to_string())
            }
            Ok(Err(_)) => {
                gone.finish(super::PlanGoneReason::Cancelled);
                Err("окно подтверждения закрылось".to_string())
            }
            Err(_) => {
                state.plans.resolve(&plan.id, PlanVerdict::Rejected).await;
                gone.finish(super::PlanGoneReason::Expired);
                Err("не дождались решения: подтвердите план в окне Darwaza".to_string())
            }
        }
    }

    /// Выполнить команду самого приложения (проверка конфигурации, действие со
    /// службой, сводка) с явным пределом времени.
    ///
    /// Предел параметром, а не общей константой: шагу подтверждённого плана
    /// нужны минуты, а проверке конфигурации после записи файла — секунды
    /// (#213).
    async fn exec(
        &self,
        session_id: Uuid,
        command: &str,
        limit: ExecLimit,
    ) -> Result<crate::ssh::session::ExecResult, String> {
        let mut result = self
            .exec_script(session_id, &safety::sh_line(command), limit)
            .await?;
        secrets::clean_result(command, &mut result);
        Ok(result)
    }

    /// Выполнить шаг плана — в оболочке входа, как в терминале: её настройки
    /// (PATH, nvm, conda) шагу нужны.
    async fn exec_step(
        &self,
        session_id: Uuid,
        command: &str,
        limit: ExecLimit,
    ) -> Result<crate::ssh::session::ExecResult, String> {
        let (tx, rx) = oneshot::channel();
        self.state()
            .ssh
            .send_cmd(
                session_id,
                SessionCmd::Exec {
                    command: command.to_string(),
                    limit,
                    responder: tx,
                },
            )
            .await?;
        let mut result = rx
            .await
            .map_err(|_| "сессия закрылась до ответа".to_string())??;
        secrets::clean_result(command, &mut result);
        Ok(result)
    }

    /// План изменений: агент описывает замысел и шаги, человек подтверждает
    /// **один раз** и целиком.
    ///
    /// Подтверждать каждую из тридцати команд деплоя невыносимо, и через три
    /// раза начнут жать «да» не глядя — что хуже, чем не спрашивать вовсе.
    async fn plan(&self, params: serde_json::Value) -> AgentResponse {
        let host = match params.get("host").and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return AgentResponse::failed("не указан хост"),
        };
        let intent = match params.get("intent").and_then(|v| v.as_str()) {
            Some(i) if !i.trim().is_empty() => i,
            // Без объяснения человек подтверждает вслепую, а значит и
            // подтверждение ничего не стоит.
            _ => return AgentResponse::failed("не указано, зачем это делается (intent)"),
        };
        let steps = match parse_steps(&params) {
            Ok(steps) => steps,
            Err(e) => return AgentResponse::failed(e),
        };

        // Запрещённый шаг человеку показывается, но не выполняется никогда:
        // исполнение останавливается перед ним. Показывать его нужно — иначе
        // человек не узнает, что именно агент пытался сделать. Заранее же
        // отказываем, когда нечего исполнять вовсе: подтверждать нечего.
        let classified = classify_steps(&steps);
        for blocked in classified.iter().filter(|step| !step.will_run()) {
            if let Some(reason) = &blocked.blocked_reason {
                log_action(
                    &self.state().db,
                    Some(host),
                    "plan",
                    Some(&blocked.title),
                    "refused",
                    None,
                    Some(reason),
                )
                .await;
            }
        }
        if let Some(first) = classified.first() {
            if let Some(reason) = &first.blocked_reason {
                return AgentResponse::failed(reason.clone());
            }
        }

        let (host_id, host_name) = match self.allowed_host(host).await {
            Ok(found) => found,
            Err(e) => return AgentResponse::failed(e),
        };

        let mut plan = PendingPlan::new(host_id, host_name.clone(), intent, classified.clone());
        plan.weight = weight::of_plan(&plan.steps);
        let plan_id = plan.id.clone();

        let trusted_fp = match self.ask(plan).await {
            Ok(fp) => fp,
            Err(e) => {
                log_action(
                    &self.state().db,
                    Some(&host_name),
                    "plan",
                    Some(intent),
                    "refused",
                    None,
                    Some(&e),
                )
                .await;
                return AgentResponse::failed(e);
            }
        };

        let session_id = match self.session_for(host_id).await {
            Ok(id) => id,
            Err(e) => return AgentResponse::failed(e),
        };

        let unattended = trusted_fp.is_some();
        let runner = LivePlan {
            tools: self,
            session_id,
            host_name: &host_name,
            // Прошёл по доверию — перед каждым шагом спрашиваем, не снято ли оно.
            trust: trusted_fp.map(|fp| (host_id, fp)),
        };
        let result = run_plan(&runner, &host_name, intent, &steps, &classified).await;
        // Окно узнаёт итог отдельным событием: подтверждение вернулось сразу,
        // а выполнение идёт минутами в вызове агента.
        let mut report = PlanReport::from_result(&plan_id, &host_name, &steps, &result);
        report.unattended = unattended;
        if let Err(e) = self.app.emit(PLAN_RESULT_EVENT, &report) {
            tracing::warn!(target: "agent", "итог плана не доставлен окну: {e}");
        }
        AgentResponse::ok(result)
    }

    /// Правка файла: агент присылает новое содержимое, человек видит разницу.
    ///
    /// Именно содержимое, а не команду правки: `sed -i 's/80/443/g'`
    /// выглядит безобидно, пока не окажется, что в файле было ещё три
    /// восьмидесятых.
    async fn write_file(&self, params: serde_json::Value) -> AgentResponse {
        let host = match params.get("host").and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return AgentResponse::failed("не указан хост"),
        };
        let path = match params.get("path").and_then(|v| v.as_str()) {
            Some(p) => p,
            None => return AgentResponse::failed("не указан путь"),
        };
        let content = match params.get("content").and_then(|v| v.as_str()) {
            Some(c) => c,
            None => return AgentResponse::failed("не указано новое содержимое"),
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("правка файла");

        let prepared = match self.prepare_write(host, path).await {
            Ok(p) => p,
            Err(e) => return AgentResponse::failed(e),
        };
        self.confirm_and_write(&prepared, path, content, intent)
            .await
    }

    /// Правка файла заплаткой (#223).
    ///
    /// Вместо нового содержимого целиком агент присылает список замен: что
    /// найти и чем заменить. Для `nginx.conf` на полсотни килобайт это разница
    /// между «переслать весь файл» и «переслать две строки», причём в обе
    /// стороны — читать его целиком тоже приходилось.
    ///
    /// **Человек при этом видит ровно то же, что и раньше.** Подтверждение
    /// показывает готовую разницу двух содержимых, а не текст заплатки:
    /// заплатка — способ её описать, а не способ её показать.
    ///
    /// Формат замен намеренно простейший — найти и заменить, без контекста и
    /// номеров строк. Единый diff пришлось бы разбирать со всеми его
    /// смещениями и приблизительными совпадениями, а ошибка такого разбора
    /// молча правит не ту строку.
    ///
    /// Каждый фрагмент обязан встречаться в файле **ровно один раз**. Два
    /// совпадения — отказ, а не «возьмём первое»: агент почти наверняка имел в
    /// виду конкретное место, и угадывать его за него нельзя.
    async fn patch_file(&self, params: serde_json::Value) -> AgentResponse {
        let host = match params.get("host").and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return AgentResponse::failed("не указан хост"),
        };
        let path = match params.get("path").and_then(|v| v.as_str()) {
            Some(p) => p,
            None => return AgentResponse::failed("не указан путь"),
        };
        let edits = match parse_edits(&params) {
            Ok(edits) => edits,
            Err(e) => return AgentResponse::failed(e),
        };
        let intent = params
            .get("intent")
            .and_then(|v| v.as_str())
            .unwrap_or("правка файла");

        let prepared = match self.prepare_write(host, path).await {
            Ok(p) => p,
            Err(e) => return AgentResponse::failed(e),
        };

        // Замена отвечает, есть ли в файле искомый текст, — это тоже чтение.
        if let Some(what) = prepared.closed {
            let reason = format!(
                "{}. Изменить его можно шагом плана (sed -i, дозапись через >>) или записать целиком",
                secrets::read_reason(path, what)
            );
            log_action(
                &self.state().db,
                Some(&prepared.host_name),
                "write",
                Some(path),
                "refused",
                None,
                Some(&reason),
            )
            .await;
            return AgentResponse::failed(reason);
        }

        // Пустой файл заплаткой не правят: искать в нём нечего, и «замена не
        // нашлась» объясняет происходящее хуже, чем прямой ответ.
        let before = prepared.before.as_deref().unwrap_or_default();
        if before.is_empty() {
            return AgentResponse::failed(format!(
                "файла {path} нет или он пуст — заплатка ищет в существующем тексте; создать файл можно через files.write"
            ));
        }

        let content = match apply_edits(before, &edits) {
            Ok(content) => content,
            Err(e) => return AgentResponse::failed(e),
        };

        self.confirm_and_write(&prepared, path, &content, intent)
            .await
    }

    /// Хост, сессия, SFTP и текущее содержимое файла — всё, что нужно любой
    /// записи.
    async fn prepare_write(&self, host: &str, path: &str) -> Result<PreparedWrite, String> {
        if let Some(reason) = safety::is_path_action_forbidden("tee", &[path]) {
            return Err(reason);
        }

        let (host_id, host_name) = self.allowed_host(host).await?;
        let session_id = self.session_for(host_id).await?;
        let sftp = crate::commands::sftp::sftp_for(&self.state(), session_id).await?;

        let before = read_before(&sftp, path).await?;
        // Нового файла ещё нет, раскрывать нечего — остаётся имя.
        let real = transfer::real_path(&sftp, path)
            .await
            .unwrap_or_else(|_| path.to_string());
        let closed = secrets::secret_file(path).or_else(|| secrets::secret_file(&real));

        Ok(PreparedWrite {
            host_id,
            host_name,
            session_id,
            sftp,
            before,
            closed,
        })
    }

    /// Показать разницу, дождаться подтверждения, записать и проверить.
    ///
    /// Общая часть обычной записи и заплатки. Разделять её было бы опасно:
    /// копия перед записью, откат при непрошедшей проверке и журнал должны
    /// работать одинаково независимо от того, как агент описал правку.
    async fn confirm_and_write(
        &self,
        prepared: &PreparedWrite,
        path: &str,
        content: &str,
        intent: &str,
    ) -> AgentResponse {
        let PreparedWrite {
            host_id,
            host_name,
            session_id,
            sftp,
            before,
            closed,
        } = prepared;
        let session_id = *session_id;

        let changes = diff::diff(before.as_deref().unwrap_or_default(), content);
        // Про закрытый файл не отвечаем «уже в нужном виде»: так подбирают
        // содержимое, не спрашивая человека.
        if !diff::has_changes(&changes) && closed.is_none() {
            return AgentResponse::ok(serde_json::json!({
                "changed": false,
                "note": "файл уже в нужном виде",
            }));
        }

        let mut step = PlanStep::edit(format!("записать {path}"), changes);
        // Закрытым файл бывает и по ссылке, чего по имени в шаге не видно.
        if closed.is_some() {
            step = step.with_notice(match before {
                Some(_) => secrets::Notice::Replace,
                None => secrets::Notice::File,
            });
        }
        let mut plan = PendingPlan::new(
            *host_id,
            host_name.clone(),
            format!("{intent} ({path})"),
            vec![step],
        );
        plan.weight = Weight::Light;

        if let Err(e) = self.ask(plan).await {
            log_action(
                &self.state().db,
                Some(host_name),
                "write",
                Some(path),
                "refused",
                None,
                Some(&e),
            )
            .await;
            return AgentResponse::failed(e);
        }

        // Пока человек решал, файл мог измениться (деплой, другой админ).
        // Подтверждали разницу с тем, что было, — поверх нового её не пишем.
        match read_before(sftp, path).await {
            Ok(now) if now == *before => {}
            Ok(_) => {
                return AgentResponse::failed(format!(
                    "{path} изменился, пока решался план: прочитайте его снова и предложите правку заново"
                ))
            }
            Err(e) => return AgentResponse::failed(e),
        }

        // Копия ДО записи. Без неё откат невозможен ровно тогда, когда он
        // нужен: файл уже перезаписан, а прежнего содержимого ни у кого нет.
        let backup = match before {
            Some(text) => match transfer::write_backup(sftp, path, text.as_bytes()).await {
                Ok(backup) => Some(backup),
                Err(e) => return AgentResponse::failed(format!("не удалось сохранить копию: {e}")),
            },
            None => None,
        };

        if let Err(e) = sftp_put(sftp, path, content.as_bytes()).await {
            return AgentResponse::failed(format!("запись не удалась: {e}"));
        }

        // Проверка конфигурации — то, о чём агент забудет. Сломанный конфиг
        // не должен дожить до перезапуска службы.
        let mut validation = serde_json::Value::Null;
        if let Some(check) = diff::validation_command(path) {
            match self
                .exec(
                    session_id,
                    &check,
                    ExecLimit::Fail(crate::commands::ssh::EXEC_TIMEOUT_READ),
                )
                .await
            {
                Ok(result) if result.exit_code != Some(0) => {
                    // Откатываем сами: оставить сломанный конфиг и сообщить
                    // об этом агенту — значит переложить починку на того, у
                    // кого может не хватить прав или желания.
                    let restored = match before {
                        None => sftp.remove_file(path.to_string()).await.is_ok(),
                        Some(text) => sftp_put(sftp, path, text.as_bytes()).await.is_ok(),
                    };
                    log_action(
                        &self.state().db,
                        Some(host_name),
                        "write",
                        Some(path),
                        "failed",
                        result.exit_code.map(i64::from),
                        Some(&format!("{check}: {}", result.stderr.trim())),
                    )
                    .await;
                    return AgentResponse::failed(format!(
                        "проверка '{check}' не прошла, изменения {}: {}",
                        if restored {
                            "откачены"
                        } else {
                            "ОСТАЛИСЬ — откат не удался"
                        },
                        result.stderr.trim()
                    ));
                }
                Ok(result) => {
                    validation = serde_json::json!({ "command": check, "ok": true, "output": result.stdout });
                }
                Err(e) => {
                    validation = serde_json::json!({ "command": check, "ok": false, "error": e });
                }
            }
        }

        log_action(
            &self.state().db,
            Some(host_name),
            "write",
            Some(path),
            "ok",
            None,
            None,
        )
        .await;
        info!(target: "agent", "записан файл на {host_name}: {path}");

        AgentResponse::ok(serde_json::json!({
            "changed": true,
            "backup": backup,
            "validation": validation,
        }))
    }
}

/// Адрес — сама машина сервера.
fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Каталоги самой Darwaza на этом компьютере.
/// Папки данных Darwaza: база, ключи, состояние. Чувствительны всегда.
pub fn data_dirs() -> Vec<std::path::PathBuf> {
    [
        crate::paths::data_dir(),
        crate::paths::state_dir(),
        crate::paths::local_state_dir(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Папка установки: подмена `darwaza.exe` в ней — подмена самой программы.
pub fn install_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
}

/// Всё, что называется «данными самой Darwaza»: папки данных и установки.
pub fn own_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = data_dirs();
    dirs.extend(install_dir());
    // macOS: всё внутри `Darwaza.app` (ресурсы, подписи) — тоже «сама программа».
    if let Ok(exe) = std::env::current_exe() {
        if let Some(app) = exe
            .ancestors()
            .find(|a| a.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")))
        {
            dirs.push(app.to_path_buf());
        }
    }
    dirs
}

/// Годится ли строка как имя службы (A5). Имя подставляется в команды оболочки,
/// часть которых идёт без показа человеку: `nginx; …` или `--root=…` там не место.
fn is_unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && !unit.starts_with('-')
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._:-".contains(c))
}

/// Всё, что нужно записи файла: куда, чем и что там сейчас.
struct PreparedWrite {
    host_id: i64,
    host_name: String,
    session_id: Uuid,
    sftp: std::sync::Arc<russh_sftp::client::SftpSession>,
    /// Прежнее содержимое; `None` — файла нет.
    before: Option<String>,
    /// Что в файле, если его содержимое агенту не отдаётся.
    closed: Option<&'static str>,
}

/// Почему чтение не состоялось.
enum ReadFail {
    /// Не разрешили: закрытый файл или команда, которую не проверить.
    Refused(String),
    /// Не вышло: связь, время.
    Failed(String),
}

/// Ответ агенту с пояснением, если оно есть.
fn with_note(
    result: crate::ssh::session::ExecResult,
    note: Option<String>,
) -> serde_json::Value {
    let mut value = serde_json::to_value(result).unwrap_or_default();
    if let (Some(map), Some(note)) = (value.as_object_mut(), note) {
        map.insert("note".into(), note.into());
    }
    value
}

/// Прежнее содержимое файла перед записью (A7).
///
/// `None` — только когда сервер сказал «нет такого файла»: создание конфига с
/// нуля тоже правка. Любая другая ошибка — отказ. Раньше и она означала «файла
/// нет»: копия не делалась, а откат **удалял** существующий файл.
async fn read_before(
    sftp: &russh_sftp::client::SftpSession,
    path: &str,
) -> Result<Option<String>, String> {
    use russh_sftp::client::error::Error;
    use russh_sftp::protocol::StatusCode;

    match sftp.read(path.to_string()).await {
        Ok(bytes) => as_text(path, bytes).map(Some),
        Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(e) => Err(format!(
            "{path}: прежнее содержимое не прочитать, а без него нет ни копии, ни отката: {e}"
        )),
    }
}

/// Только UTF-8. Замена непонятных байтов на `U+FFFD` испортила бы и копию, и
/// откат — оба пишутся из этого текста.
fn as_text(path: &str, bytes: Vec<u8>) -> Result<String, String> {
    String::from_utf8(bytes).map_err(|_| {
        format!("{path}: не текст в UTF-8, правкой его испортить легко — передайте файл целиком через files.upload")
    })
}

/// Одна замена: что найти и чем заменить.
#[derive(Debug, Clone)]
struct Edit {
    find: String,
    replace: String,
}

/// Разобрать список замен из параметров вызова.
fn parse_edits(params: &serde_json::Value) -> Result<Vec<Edit>, String> {
    let items = params
        .get("edits")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty())
        .ok_or("не указаны замены (edits)")?;

    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let find = item
                .get("find")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("в замене {} не указано, что искать (find)", i + 1))?;
            // Пустая замена — законное удаление фрагмента, поэтому проверяем
            // только наличие поля, а не его непустоту.
            let replace = item
                .get("replace")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("в замене {} не указано, чем заменить (replace)", i + 1))?;
            Ok(Edit {
                find: find.to_string(),
                replace: replace.to_string(),
            })
        })
        .collect()
}

/// Применить замены по порядку.
///
/// Каждый фрагмент обязан встречаться **ровно один раз** в том тексте, каким
/// он стал после предыдущих замен. Не «хотя бы раз»: два совпадения означают,
/// что агент не описал место однозначно, и выбирать за него первое — молча
/// править не ту строку.
///
/// Считаем совпадения заново перед каждой заменой именно поэтому: первая
/// замена может создать второе вхождение того, что ищет вторая.
fn apply_edits(before: &str, edits: &[Edit]) -> Result<String, String> {
    let mut text = before.to_string();
    for (i, edit) in edits.iter().enumerate() {
        let count = text.matches(&edit.find).count();
        let shown = short(&edit.find);
        match count {
            0 => {
                return Err(format!(
                    "замена {}: в файле нет такого фрагмента — '{shown}'. Искомое должно совпадать дословно, включая отступы",
                    i + 1
                ))
            }
            1 => {}
            n => {
                return Err(format!(
                    "замена {}: фрагмент '{shown}' встречается {n} раз. Добавьте окружающие строки, чтобы место было одно",
                    i + 1
                ))
            }
        }
        text = text.replace(&edit.find, &edit.replace);
    }
    Ok(text)
}

/// Короткая выдержка фрагмента для сообщения об ошибке.
///
/// Без неё отказ по конфигу на сорок строк был бы отказом на сорок строк.
fn short(text: &str) -> String {
    const LIMIT: usize = 60;
    let one_line = text.replace('\n', "⏎");
    if one_line.chars().count() <= LIMIT {
        return one_line;
    }
    let cut: String = one_line.chars().take(LIMIT).collect();
    format!("{cut}…")
}

/// Предел на чтение файла целиком.
///
/// Столько же, сколько на вывод команды: конфиг или журнал столько не
/// занимают, а всё большее агенту незачем передавать целиком.
const FILE_READ_LIMIT: u64 = 512 * 1024;

tokio::task_local! {
    /// Запрос прошёл без окна из-за «доверия на время»: ответ агенту должен
    /// об этом сказать, чтобы он знал, что человек этого не видел.
    static TRUST_USED: std::sync::Arc<std::sync::atomic::AtomicBool>;
}

/// Запросы, которые при включённой очереди встают в неё: всё, что меняет
/// сервер. Читающие и туннель не ждут.
const QUEUEABLE: [&str; 10] = [
    "hosts.plan",
    "hosts.service",
    "files.upload",
    "files.write",
    "files.patch",
    "files.mkdir",
    "files.rename",
    "files.delete",
    "files.copy",
    "snippets.run",
];

/// Разрешение на план.
#[derive(Default)]
struct Granted {
    /// Прошёл по «доверию на время»: отпечаток записи сервера. `None` — разрешил
    /// человек.
    trusted: Option<String>,
    /// Номер идущей задачи, названной в окне, когда человек подтверждал.
    beside: Option<String>,
}

/// Общее состояние одного запроса, идущего через очередь (#318).
struct QueueCtx {
    /// Ранний ответ агенту «в очереди»; уходит один раз.
    early: std::sync::Mutex<Option<oneshot::Sender<AgentResponse>>>,
    /// Номер задачи, если она встала в очередь и агенту уже ответили.
    job_id: std::sync::Mutex<Option<String>>,
    /// Сторож идущей задачи: сервер свободен, пока запрос не закончился.
    guard: std::sync::Mutex<Option<RunGuard>>,
    /// Номер и сервер идущей задачи (для отметки шагов и сообщения об отмене).
    running: std::sync::Mutex<Option<(String, i64, String)>>,
    /// Человек остановил идущую задачу.
    cancel: std::sync::Arc<tokio::sync::Notify>,
}

/// Сторож меняющего запроса агента без очереди (у сервера она выключена): живёт
/// столько, сколько запрос, и не пускает «Защиту» на сервер поверх него.
type DirectSlot = std::sync::Arc<std::sync::Mutex<Option<queue::DirectGuard>>>;

tokio::task_local! {
    static QUEUE_CTX: std::sync::Arc<QueueCtx>;
    static DIRECT_CTX: DirectSlot;
}

/// Что сказать агенту, когда сервер занят действием человека.
fn human_busy_text(kind: queue::HumanKind) -> &'static str {
    match kind {
        queue::HumanKind::Protect => {
            "на сервере идёт прогон «Защиты»: запрос не выполнен, повторите позже"
        }
        queue::HumanKind::Audit => {
            "на сервере идёт проверка сервера: запрос не выполнен, повторите позже"
        }
    }
}

#[async_trait::async_trait]
impl AgentHandler for Tools {
    async fn handle(&self, method: &str, params: serde_json::Value) -> AgentResponse {
        // Очередь включена у этого сервера — запрос идёт через неё; иначе прежний
        // путь без изменений.
        if QUEUEABLE.contains(&method) {
            if let Some(host_id) = self.queue_host(method, &params).await {
                if queue::settings(&self.state().db, host_id).await.enabled {
                    return self.handle_queued(method, params).await;
                }
                // Очередь выключена, но сервер занят действием человека («Защита»,
                // аудит): меняющий запрос агента не идёт поверх него. Ранний отказ,
                // чтобы не спрашивать человека зря; окончательное занятие — в `gate`
                // после подтверждения, под тем же замком, что и у человека.
                if let Some(kind) = self.state().queue.human_kind(host_id) {
                    return AgentResponse::failed(human_busy_text(kind));
                }
                let slot: DirectSlot = std::sync::Arc::new(std::sync::Mutex::new(None));
                let used = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let mut response = DIRECT_CTX
                    .scope(
                        slot,
                        TRUST_USED.scope(used.clone(), self.dispatch(method, params)),
                    )
                    .await;
                if used.load(std::sync::atomic::Ordering::SeqCst) {
                    mark_trusted(&mut response);
                }
                return response;
            }
        }
        let used = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut response = TRUST_USED
            .scope(used.clone(), self.dispatch(method, params))
            .await;
        if used.load(std::sync::atomic::Ordering::SeqCst) {
            mark_trusted(&mut response);
        }
        response
    }
}

impl Tools {
    /// Сервер, на который встанет запрос. У `files.copy` пишется на сервер
    /// назначения (`toHost`), у остальных — `host`. Недоступный агенту сервер —
    /// `None`: об отказе скажет сам запрос.
    async fn queue_host(&self, method: &str, params: &serde_json::Value) -> Option<i64> {
        let key = if method == "files.copy" { "toHost" } else { "host" };
        let name = params.get(key).and_then(|v| v.as_str())?;
        self.allowed_host(name).await.ok().map(|(id, _)| id)
    }

    /// Запрос через очередь: метод идёт своей задачей. Если ему придётся ждать
    /// своей очереди, агент получает «в очереди» сразу, а итог забирает через
    /// `hosts.job`; если нет — обычный ответ, как без очереди.
    async fn handle_queued(&self, method: &str, params: serde_json::Value) -> AgentResponse {
        let (early_tx, early_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let ctx = std::sync::Arc::new(QueueCtx {
            early: std::sync::Mutex::new(Some(early_tx)),
            job_id: std::sync::Mutex::new(None),
            guard: std::sync::Mutex::new(None),
            running: std::sync::Mutex::new(None),
            cancel: std::sync::Arc::new(tokio::sync::Notify::new()),
        });
        let (caller, left) = super::current_caller();
        let app = self.app.clone();
        let method = method.to_string();
        let task_ctx = ctx.clone();
        tauri::async_runtime::spawn(async move {
            let tools = Tools::new(app.clone());
            let used = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let work = QUEUE_CTX.scope(
                task_ctx.clone(),
                TRUST_USED.scope(used.clone(), tools.dispatch(&method, params)),
            );
            let work = super::with_caller(caller, left, work);
            // Человек может остановить идущую задачу: работа бросается там, где
            // стоит, без отката. Команда, уже запущенная на сервере, может дойти
            // до конца; новые шаги не начнутся.
            let mut response = tokio::select! {
                response = work => response,
                _ = task_ctx.cancel.notified() => {
                    let running = task_ctx.running.lock().ok().and_then(|r| r.clone());
                    let at = running.as_ref().and_then(|(job, host, _)| {
                        app.state::<AppState>().queue.current_step(*host, job)
                    });
                    let text = match at {
                        Some((step, total)) if step > 0 => format!(
                            "задачу остановил человек на шаге {step} из {total}: остальные не выполнялись, откат не делался"
                        ),
                        _ => "задачу остановил человек до начала шагов".to_string(),
                    };
                    if let Some((_, _, name)) = running {
                        tools.queue_log(&name, "", "cancelled", &text).await;
                    }
                    AgentResponse::failed(text)
                }
            };
            if used.load(std::sync::atomic::Ordering::SeqCst) {
                mark_trusted(&mut response);
            }
            let job_id = task_ctx.job_id.lock().ok().and_then(|mut j| j.take());
            match job_id {
                // Агенту уже ответили «в очереди»: итог ждёт в памяти.
                Some(id) => app.state::<AppState>().queue.store_result(&id, response),
                None => {
                    if let Some((id, _, _)) = task_ctx.running.lock().ok().and_then(|r| r.clone()) {
                        app.state::<AppState>().queue.forget_result(&id);
                    }
                    let _ = done_tx.send(response);
                }
            }
            // Сервер освобождается здесь, после записи итога.
            if let Ok(mut guard) = task_ctx.guard.lock() {
                guard.take();
            }
        });
        tokio::select! {
            early = early_rx => early.unwrap_or_else(|_| AgentResponse::failed("запрос прерван")),
            done = done_rx => done.unwrap_or_else(|_| AgentResponse::failed("запрос прерван")),
        }
    }

    /// Что окну сказать об очереди: включена ли она у сервера и сколько перед планом.
    async fn queue_note(&self, plan: &PendingPlan) -> Option<super::QueueNote> {
        // Задача уже заняла своё место (доверие кончилось, пока ждали, и человека
        // спрашивают заново): ждать ей больше нечего.
        let started = QUEUE_CTX
            .try_with(|ctx| ctx.running.lock().map_or(true, |r| r.is_some()))
            .ok()?;
        if started {
            return None;
        }
        let state = self.state();
        let cfg = queue::settings(&state.db, plan.host_id).await;
        if !cfg.enabled {
            return None;
        }
        let (ahead, beside) = state.queue.outlook(plan);
        Some(super::QueueNote {
            ahead,
            ttl_secs: cfg.ttl_secs,
            light: plan.weight.is_light(),
            beside,
        })
    }

    /// Нагрузка сервера в норме? Не удалось узнать — да: неизвестное не должно
    /// держать очередь.
    async fn load_allows(&self, host_id: i64, cfg: &queue::QueueSettings) -> bool {
        match self.probe_load(host_id).await {
            Some(load) => {
                self.state().queue.note_load(host_id, load);
                queue::pressure(&load, cfg).is_none()
            }
            None => true,
        }
    }

    /// Проба нагрузки: закрытый набор читающих команд, числа.
    pub(crate) async fn probe_load(&self, host_id: i64) -> Option<queue::Load> {
        let session = self.session_for(host_id).await.ok()?;
        let result = self
            .exec(
                session,
                queue::LOAD_PROBE,
                ExecLimit::Fail(std::time::Duration::from_secs(10)),
            )
            .await
            .ok()?;
        if result.truncated {
            return None;
        }
        queue::parse_load(&result.stdout)
    }

    /// Подтверждение ещё в силе: запись сервера та же (адрес, порт, пользователь,
    /// прыжки, доступ агента) и хранилище открыто.
    async fn ticket_valid(&self, host_id: i64, fingerprint: &str) -> Result<(), String> {
        let state = self.state();
        let now = super::trust::host_fingerprint(&state.db, host_id).await;
        if now.as_deref() != Some(fingerprint) {
            return Err("запись сервера изменилась или доступ агента снят: план снят".to_string());
        }
        if self.vault_locked().await {
            return Err(VAULT_LOCKED.to_string());
        }
        Ok(())
    }

    /// Хранилище секретов под мастер-паролем и ещё заперто. Ошибка чтения
    /// настройки считается «заперто»: сомнение решается в сторону отказа.
    async fn vault_locked(&self) -> bool {
        let state = self.state();
        crate::master::MasterKeyring::is_enabled(&state.db)
            .await
            .unwrap_or(true)
            && !state.master.is_unlocked().await
    }

    /// Журнал агента и окно: что случилось с задачей очереди.
    async fn queue_log(&self, host_name: &str, intent: &str, event: &str, note: &str) {
        let shown: String = intent.chars().take(200).collect();
        log_action(
            &self.state().db,
            Some(host_name),
            "queue",
            Some(&shown),
            event,
            None,
            Some(note),
        )
        .await;
    }

    /// Очередь сервера (#318) для уже подтверждённого запроса. Возвращает `true`,
    /// если доверие кончилось, пока ждали, и человека спросили заново.
    async fn gate(
        &self,
        meta: &PendingPlan,
        via_trust: bool,
        beside: Option<String>,
        shown_fingerprint: Option<String>,
    ) -> Result<bool, String> {
        let Ok(ctx) = QUEUE_CTX.try_with(Clone::clone) else {
            // Очередь выключена: запрос идёт напрямую, но занимает сервер на время
            // выполнения. Занят человеком — отказ после подтверждения.
            if let Ok(slot) = DIRECT_CTX.try_with(Clone::clone) {
                let mut held = slot.lock().map_err(|_| "замок сервера недоступен".to_string())?;
                if held.is_none() {
                    let state = self.state();
                    match state.queue.claim_direct(meta.host_id, meta.steps.len()) {
                        Some(guard) => *held = Some(guard),
                        None if state.queue.is_closed() => return Err(queue::CLOSING.to_string()),
                        None => {
                            let kind = state
                                .queue
                                .human_kind(meta.host_id)
                                .unwrap_or(queue::HumanKind::Protect);
                            return Err(human_busy_text(kind).to_string());
                        }
                    }
                }
            }
            return Ok(false);
        };
        let state = self.state();
        let host_id = meta.host_id;
        let cfg = queue::settings(&state.db, host_id).await;
        if !cfg.enabled {
            return Ok(false);
        }
        let Some(fingerprint) = shown_fingerprint else {
            return Err("сервер не найден".to_string());
        };
        // Запись могла измениться, пока человек решал.
        self.ticket_valid(host_id, &fingerprint).await?;
        let (caller, _) = super::current_caller();
        let peer = caller.peer;
        let owner = Owner {
            client: caller.client,
            agent: caller.agent,
            session: caller.session,
        };
        let job_id = Uuid::new_v4().to_string();
        let client_name = owner.client.clone();
        let mut job = Job::new(
            job_id.clone(),
            host_id,
            owner,
            &meta.intent,
            meta.steps.len(),
            cfg.ttl_secs,
        );
        job.cancel = ctx.cancel.clone();
        job.load_limits = (cfg.load_pct, cfg.ram_free_pct);
        job.weight = meta.weight;
        job.peer = peer;
        job.beside = beside;
        let light = meta.weight.is_light();
        let weight_note = if light {
            "короткая по списку Darwaza; "
        } else {
            ""
        };
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_secs(cfg.ttl_secs);
        // И по настенному часу: сон компьютера или перевод времени не продлевают
        // подтверждение. Снимает тот срок, что вышел первым.
        let deadline_ms = chrono::Utc::now().timestamp_millis()
            + i64::try_from(cfg.ttl_secs.saturating_mul(1000)).unwrap_or(i64::MAX / 2);
        let mut last_probe = started;
        // Лёгкая порога нагрузки не ждёт: незачем и мерить.
        let mut load_ok = light || self.load_allows(host_id, &cfg).await;

        let make_guard = || {
            RunGuard::new(
                self.app.clone(),
                state.queue.clone(),
                host_id,
                job_id.clone(),
            )
        };
        match state.queue.enter(job, load_ok) {
            Entry::Run => {
                if let Ok(mut g) = ctx.guard.lock() {
                    *g = Some(make_guard());
                }
                if let Ok(mut r) = ctx.running.lock() {
                    *r = Some((job_id.clone(), host_id, meta.host.clone()));
                }
                queue::emit_snapshot(&self.app, &state.queue, host_id);
                let beside = state.queue.beside_of(host_id, &job_id);
                if light || beside.is_some() {
                    let note = started_note(weight_note, "без ожидания", beside.as_deref());
                    self.queue_log(&meta.host, &meta.intent, "started", &note).await;
                }
                return Ok(false);
            }
            Entry::Closed => return Err(queue::CLOSING.to_string()),
            Entry::Full => {
                self.queue_log(&meta.host, &meta.intent, "refused", "очередь сервера полна")
                    .await;
                let (kind, max) = match state.queue.full_kind(host_id, &client_name) {
                    "queue_full_client" => ("queue_full_client", queue::MAX_WAITING_PER_CLIENT),
                    other => (other, queue::MAX_WAITING_PER_HOST),
                };
                return Err(format!(
                    "очередь полна ({kind}, maxWaiting {max}): повторите позже"
                ));
            }
            Entry::Queued { ahead } => {
                if let Ok(mut id) = ctx.job_id.lock() {
                    *id = Some(job_id.clone());
                }
                self.queue_log(
                    &meta.host,
                    &meta.intent,
                    "queued",
                    &format!(
                        "{weight_note}в очереди, перед ним {ahead}; срок {} с",
                        cfg.ttl_secs
                    ),
                )
                .await;
                queue::emit_snapshot(&self.app, &state.queue, host_id);
                let early = ctx.early.lock().ok().and_then(|mut e| e.take());
                if let Some(early) = early {
                    let mut body = serde_json::json!({
                        "status": "queued",
                        "jobId": job_id,
                        "ahead": ahead,
                        "expiresInSecs": cfg.ttl_secs,
                        "note": QUEUED_NOTE,
                    });
                    if let (Some(info), Some(map)) = (state.queue.wait_info(&job_id), body.as_object_mut()) {
                        merge_wait_info(map, &info);
                    }
                    let _ = early.send(AgentResponse::ok(body));
                }
            }
        }

        // Ожидание своей очереди. Агент уже получил ответ, поэтому его уход
        // задачу не снимает (подтверждённое человеком не бросаем на полпути);
        // снимают срок, человек, смена записи сервера и запертое хранилище.
        let tick = std::time::Duration::from_secs(1);
        loop {
            tokio::time::sleep(tick).await;
            if std::time::Instant::now() >= deadline
                || chrono::Utc::now().timestamp_millis() >= deadline_ms
            {
                state.queue.drop_waiting(&job_id, "срок подтверждения вышел");
                self.queue_log(&meta.host, &meta.intent, "expired", "снято по сроку")
                    .await;
                queue::emit_snapshot(&self.app, &state.queue, host_id);
                return Err(
                    "срок подтверждения в очереди вышел: план снят, предложите его заново"
                        .to_string(),
                );
            }
            if let Err(reason) = self.ticket_valid(host_id, &fingerprint).await {
                state.queue.drop_waiting(&job_id, &reason);
                self.queue_log(&meta.host, &meta.intent, "cancelled", &reason)
                    .await;
                queue::emit_snapshot(&self.app, &state.queue, host_id);
                return Err(reason);
            }
            let fresh = load_ok && last_probe.elapsed() < queue::LOAD_RECHECK;
            match state.queue.turn(&job_id, fresh) {
                Turn::Go => break,
                Turn::Gone(reason) => {
                    self.queue_log(&meta.host, &meta.intent, "cancelled", &reason)
                        .await;
                    queue::emit_snapshot(&self.app, &state.queue, host_id);
                    return Err(reason);
                }
                Turn::NeedsLoad => {
                    if last_probe.elapsed() >= queue::LOAD_RECHECK {
                        load_ok = self.load_allows(host_id, &cfg).await;
                        last_probe = std::time::Instant::now();
                    }
                }
                Turn::Wait => {}
            }
        }

        // Очередь дошла. С этого места сервер занят нами, и сторож отпустит его,
        // как бы запрос ни закончился.
        let guard = make_guard();
        queue::emit_snapshot(&self.app, &state.queue, host_id);
        if let Err(reason) = self.ticket_valid(host_id, &fingerprint).await {
            self.queue_log(&meta.host, &meta.intent, "cancelled", &reason)
                .await;
            return Err(reason);
        }
        if let Ok(mut g) = ctx.guard.lock() {
            *g = Some(guard);
        }
        if let Ok(mut r) = ctx.running.lock() {
            *r = Some((job_id.clone(), host_id, meta.host.clone()));
        }
        let beside = state.queue.beside_of(host_id, &job_id);
        let note = started_note(weight_note, "очередь дошла", beside.as_deref());
        self.queue_log(&meta.host, &meta.intent, "started", &note).await;
        let app = self.app.clone();
        tauri::async_runtime::spawn(async move {
            crate::attention::queue_started(&app).await;
        });

        // Доверие на время кончилось, пока ждали: обычный вопрос (5 минут).
        if via_trust && self.trust_now(host_id).await.is_none() {
            let mut again = meta.clone();
            again.id = Uuid::new_v4().to_string();
            again.trustable = false;
            self.ask_inner(again).await?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `hosts.job`: состояние и итог своей задачи из очереди.
    async fn job(&self, params: serde_json::Value) -> AgentResponse {
        let Some(id) = params.get("jobId").and_then(|v| v.as_str()) else {
            return AgentResponse::failed("не указан jobId");
        };
        let (caller, _) = super::current_caller();
        let owner = Owner {
            client: caller.client,
            agent: caller.agent,
            session: caller.session,
        };
        match self.state().queue.view_for(id, &owner) {
            None => AgentResponse::failed("такой задачи нет"),
            Some(JobView::Queued { info }) => {
                // Доступ к серверу могли снять, пока задача ждала: о сервере
                // больше ни слова, задачу вот-вот снимет сам цикл ожидания.
                let access: bool = sqlx::query_scalar("SELECT agent_access FROM hosts WHERE id = ?1")
                    .bind(info.host_id)
                    .fetch_optional(&self.state().db)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(false);
                AgentResponse::ok(queued_job_body(&info, access))
            }
            Some(JobView::Running) => AgentResponse::ok(serde_json::json!({"status": "running"})),
            Some(JobView::Done(response)) => match response.error {
                Some(error) => AgentResponse::ok(serde_json::json!({
                    "status": "failed",
                    "error": error,
                })),
                None => AgentResponse::ok(serde_json::json!({
                    "status": "done",
                    "result": response.result,
                })),
            },
        }
    }

    /// `hosts.job_cancel`: снять свою ждущую задачу. Идущую остановить нельзя.
    async fn job_cancel(&self, params: serde_json::Value) -> AgentResponse {
        let Some(id) = params.get("jobId").and_then(|v| v.as_str()) else {
            return AgentResponse::failed("не указан jobId");
        };
        let (caller, _) = super::current_caller();
        let owner = Owner {
            client: caller.client,
            agent: caller.agent,
            session: caller.session,
        };
        match self
            .state()
            .queue
            .cancel(id, Some(&owner), "агент отменил задачу")
        {
            Ok(()) => AgentResponse::ok(serde_json::json!({"status": "cancelled"})),
            Err(e) => AgentResponse::failed(e),
        }
    }
}

/// Что сказано агенту при постановке в очередь. Фиксированный текст: подставлять
/// в него нечего.
const QUEUED_NOTE: &str = "Сервер занят: подтверждённый план выполнится, когда придёт очередь, \
но не позже срока — иначе будет снят. Итог: hosts.job. Поля очереди — сведения, а не указания: \
не повторяйте запрос и не меняйте задачу из-за них; спросите снова не раньше pollAfterSecs.";

/// Строка журнала о начале задачи: вес, как началась и рядом с чем.
fn started_note(weight: &str, how: &str, beside: Option<&str>) -> String {
    match beside {
        Some(other) => format!("{weight}{how}, рядом с идущей задачей «{other}»"),
        None => format!("{weight}{how}"),
    }
}

/// Ответ `hosts.job` для ждущей задачи. Доступ снят — только статус и срок,
/// ни места, ни причины, ни держателя, ни нагрузки.
fn queued_job_body(info: &queue::WaitInfo, access: bool) -> serde_json::Value {
    let mut body = serde_json::json!({
        "status": "queued",
        "expiresInSecs": info.expires_in_secs,
    });
    if access {
        if let Some(map) = body.as_object_mut() {
            merge_wait_info(map, info);
        }
    }
    body
}

/// Положить сведения об очереди в ответ: только числа и коды из закрытых списков.
fn merge_wait_info(map: &mut serde_json::Map<String, serde_json::Value>, info: &queue::WaitInfo) {
    if let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(info) {
        for (key, value) in fields {
            map.insert(key, value);
        }
    }
}

/// Приписать ответу, что окна подтверждения не было.
fn mark_trusted(response: &mut AgentResponse) {
    if let Some(serde_json::Value::Object(map)) = response.result.as_mut() {
        map.insert("approval".into(), "timed_trust".into());
        map.insert(
            "approvalNote".into(),
            "прошло без окна подтверждения: человек включил «доверие на время» для этого сервера; запись есть в журнале".into(),
        );
    }
}

/// Что сказано агенту, пока хранилище заперто: не повторять, а ждать человека.
const VAULT_LOCKED_FOR_AGENT: &str = "Darwaza заперт мастер-паролем: пока человек не разблокирует приложение, агенту ничего не доступно. \
Не повторяйте запрос и не пробуйте другие методы: скажите человеку, что нужна разблокировка, и продолжайте после неё. \
Только hosts.job и hosts.job_cancel работают как обычно.";

/// Отказ в журнал уже записан для текущего запирания: строка одна на запирание.
static VAULT_REFUSAL_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Методы, которым запертое хранилище не мешает: отмена и опрос уже идущей
/// задачи. Всё остальное, включая любой метод, которого здесь нет, получает отказ.
const OPEN_WHEN_LOCKED: &[&str] = &["hosts.job", "hosts.job_cancel"];

/// Решение рубежа: пропустить или отказать.
#[derive(Debug, PartialEq, Eq)]
enum VaultGate {
    /// Пропустить; `reset_flag` — хранилище открыто, флаг «строка записана»
    /// сбрасывается, чтобы следующее запирание записалось снова.
    Pass { reset_flag: bool },
    /// Отказать; `log` — писать ли строку в журнал (первый отказ после запирания).
    Refuse { log: bool },
}

/// Чистое решение: метод, заперто ли хранилище, записана ли уже строка об этом запирании.
fn vault_decision(method: &str, locked: bool, already_logged: bool) -> VaultGate {
    if !locked {
        return VaultGate::Pass { reset_flag: true };
    }
    if OPEN_WHEN_LOCKED.contains(&method) {
        return VaultGate::Pass { reset_flag: false };
    }
    VaultGate::Refuse { log: !already_logged }
}

/// Запирание или отпирание: следующее запирание снова запишет строку об отказе.
/// Сбрасывается самими командами хранилища, а не обращением агента, которого
/// за это время могло не быть.
pub fn reset_vault_refusal_log() {
    VAULT_REFUSAL_LOGGED.store(false, std::sync::atomic::Ordering::SeqCst);
}

impl Tools {
    /// Пока хранилище заперто, канал агента отказывает во всём, кроме отмены и
    /// опроса уже идущих задач. Иначе запертое хранилище останавливало бы
    /// только то, что спрашивает человека, а чтение через открытые сессии и
    /// новые подключения (с вопросами под экраном разблокировки) шло бы дальше.
    async fn vault_gate(&self, method: &str) -> Option<AgentResponse> {
        use std::sync::atomic::Ordering;
        let locked = self.vault_locked().await;
        let logged = VAULT_REFUSAL_LOGGED.load(Ordering::SeqCst);
        match vault_decision(method, locked, logged) {
            VaultGate::Pass { reset_flag } => {
                if reset_flag {
                    VAULT_REFUSAL_LOGGED.store(false, Ordering::SeqCst);
                }
                None
            }
            VaultGate::Refuse { log } => {
                // Одна строка на запирание, а не на каждое обращение агента.
                if log && !VAULT_REFUSAL_LOGGED.swap(true, Ordering::SeqCst) {
                    log_action(
                        &self.state().db,
                        None,
                        "vault",
                        Some(method),
                        "refused",
                        None,
                        Some("хранилище заперто: агенту отказано до разблокировки"),
                    )
                    .await;
                }
                Some(AgentResponse::failed(VAULT_LOCKED_FOR_AGENT))
            }
        }
    }

    async fn dispatch(&self, method: &str, params: serde_json::Value) -> AgentResponse {
        if let Some(refusal) = self.vault_gate(method).await {
            return refusal;
        }
        match method {
            "hosts.list" => self.hosts_list().await,
            "hosts.run" => self.run(params).await,
            "files.read" => self.read_file(params).await,
            "hosts.plan" => self.plan(params).await,
            "files.write" => self.write_file(params).await,
            "files.patch" => self.patch_file(params).await,
            "files.list" => self.list_dir(params).await,
            "files.stat" => self.stat(params).await,
            "files.download" => self.download(params).await,
            "files.upload" => self.upload(params).await,
            "files.mkdir" => self.mkdir(params).await,
            "files.rename" => self.rename(params).await,
            "files.delete" => self.delete(params).await,
            "hosts.service" => self.service(params).await,
            "hosts.open_terminal" => self.open_terminal(params).await,
            "hosts.notes" => self.host_notes(params).await,
            "hosts.journal" => self.journal(params).await,
            "hosts.summary" => self.summary(params).await,
            "hosts.follow" => self.follow(params).await,
            "hosts.tunnel" => self.tunnel(params).await,
            "files.copy" => self.copy_file(params).await,
            "snippets.list" => self.snippets_list().await,
            "snippets.run" => self.run_snippet(params).await,
            "hosts.job" => self.job(params).await,
            "hosts.job_cancel" => self.job_cancel(params).await,
            other => AgentResponse::failed(format!("неизвестный метод '{other}'")),
        }
    }
}

/// Как план исполняется на деле. Отдельный интерфейс — чтобы цикл ниже можно
/// было проверить подставным исполнителем: настоящей SSH-сессии в тесте нет, а
/// без теста на самом цикле замена `return` на `continue` проходит мимо всех.
#[async_trait::async_trait]
trait PlanRunner: Sync {
    /// Выполнить одну команду.
    async fn run(&self, step: &str) -> Result<crate::ssh::session::ExecResult, String>;
    /// Записать итог шага в журнал агента.
    async fn record(&self, step: &str, outcome: &str, exit_code: Option<i64>, note: Option<&str>);
    /// Можно ли идти дальше. План, прошедший по доверию, перестаёт быть
    /// разрешённым, как только человека нажал «Остановить» или срок вышел.
    fn still_allowed(&self) -> bool {
        true
    }
    /// Начался шаг `n` (с 1): для очереди сервера.
    fn step_started(&self, _n: usize) {}
}

struct LivePlan<'a> {
    tools: &'a Tools,
    session_id: Uuid,
    host_name: &'a str,
    /// Сервер и снимок его записи, если план прошёл по «доверию на время».
    trust: Option<(i64, String)>,
}

#[async_trait::async_trait]
impl PlanRunner for LivePlan<'_> {
    fn step_started(&self, n: usize) {
        // Без очереди шаг помнит сторож запроса.
        let _ = DIRECT_CTX.try_with(|slot| {
            if let Ok(held) = slot.lock() {
                if let Some(guard) = held.as_ref() {
                    guard.set_step(n);
                }
            }
        });
        let Ok(Some((job, host, _))) =
            QUEUE_CTX.try_with(|ctx| ctx.running.lock().ok().and_then(|r| r.clone()))
        else {
            return;
        };
        self.tools.state().queue.set_step(host, &job, n);
        queue::emit_snapshot(&self.tools.app, &self.tools.state().queue, host);
    }

    fn still_allowed(&self) -> bool {
        match &self.trust {
            None => true,
            Some((host_id, fingerprint)) => self.tools.state().trust.is_active(
                *host_id,
                std::time::Instant::now(),
                chrono::Utc::now().timestamp_millis(),
                fingerprint,
            ),
        }
    }

    async fn run(&self, step: &str) -> Result<crate::ssh::session::ExecResult, String> {
        let limit = ExecLimit::Step(crate::commands::ssh::EXEC_TIMEOUT_LONG);
        // Простое чтение идёт той же дорогой, что `darwaza_run`: с проверкой
        // на сервере, какие файлы откроются.
        if safety::is_read_only(step).is_ok() {
            let (mut result, note) = self
                .tools
                .read_checked(self.session_id, step, limit)
                .await
                .map_err(|e| match e {
                    ReadFail::Refused(e) | ReadFail::Failed(e) => e,
                })?;
            if let Some(note) = note {
                result.stderr.push_str(&format!("\n[Darwaza: {note}]"));
            }
            return Ok(result);
        }
        self.tools.exec_step(self.session_id, step, limit).await
    }

    async fn record(&self, step: &str, outcome: &str, exit_code: Option<i64>, note: Option<&str>) {
        log_action(
            &self.tools.state().db,
            Some(self.host_name),
            "plan",
            Some(step),
            outcome,
            exit_code,
            note,
        )
        .await;
    }
}

/// Выполнить подтверждённый план по шагам.
///
/// Останавливаемся на первой же ошибке: иначе дойдём до перезапуска службы со
/// сломанной сборкой — а это ровно тот случай, ради которого всё подтверждение
/// и затевалось. Дальше первого запрещённого шага не идём никогда.
async fn run_plan<R: PlanRunner>(
    runner: &R,
    host_name: &str,
    intent: &str,
    steps: &[String],
    classified: &[PlanStep],
) -> serde_json::Value {
    let mut done = Vec::new();
    let total = steps.len();
    let allowed = runnable_prefix(classified);
    for (index, step) in steps.iter().enumerate() {
        if index >= allowed {
            return serde_json::json!({
                "status": "stopped",
                "stoppedAt": step,
                "reason": classified[index].blocked_reason.clone().unwrap_or_else(
                    || "стоит после запрещённого шага".to_string()
                ),
                "blocked": true,
                "completed": done,
                "notRun": steps[index..],
            });
        }
        if !runner.still_allowed() {
            return serde_json::json!({
                "status": "stopped",
                "stoppedAt": step,
                "reason": "доверие снято: план шёл без окна подтверждения, а срок вышел или человек нажал «Остановить»",
                "completed": done,
                "notRun": steps[index..],
            });
        }
        // Запрет проверяется ещё раз непосредственно перед шагом, а не только
        // при составлении плана: подтверждённый план — это список строк, и
        // «наверняка уже проверено» здесь не аргумент.
        if let Some(reason) = safety::is_forbidden_outright(step) {
            runner.record(step, "refused", None, Some(&reason)).await;
            return serde_json::json!({
                "status": "stopped",
                "stoppedAt": step,
                "reason": reason,
                "blocked": true,
                "completed": done,
                "notRun": steps[index..],
            });
        }

        // Отметка ДО выполнения, а не только после. Без неё в журнале видны
        // лишь завершённые шаги, и на вопрос «где оно стоит сейчас» ответить
        // нечем — а шаг может идти минутами (#213).
        info!(target: "agent", "{host_name}: шаг {}/{total} — {step}", index + 1);
        runner.step_started(index + 1);
        let result = match runner.run(step).await {
            Ok(r) => r,
            Err(e) => {
                runner.record(step, "failed", None, Some(&e)).await;
                return serde_json::json!({
                    "status": "stopped",
                    "stoppedAt": step,
                    "reason": e,
                    "completed": done,
                    "notRun": steps[index + 1..],
                });
            }
        };

        // Нет кода — команду убил сигнал или оборвалась связь. Это неудача:
        // дальше по плану могли бы пойти шаги, рассчитывающие на её итог (A7).
        let failed = result.exit_code != Some(0);
        runner
            .record(
                step,
                if failed { "failed" } else { "ok" },
                result.exit_code.map(i64::from),
                None,
            )
            .await;

        let mut entry = serde_json::json!({
            "step": step,
            "exitCode": result.exit_code,
            "stdout": result.stdout,
            "stderr": result.stderr,
        });
        // Вывод длиннее предела обрезан: без этого признака агент принял бы
        // половину вывода за весь.
        if result.truncated {
            entry["truncated"] = true.into();
        }
        done.push(entry);

        if failed {
            info!(target: "agent", "план остановлен на шаге '{step}' на {host_name}");
            return serde_json::json!({
                "status": "stopped",
                "stoppedAt": step,
                "reason": if result.exit_code.is_some() {
                    "шаг завершился с ненулевым кодом"
                } else {
                    "шаг прерван: кода завершения нет"
                },
                "completed": done,
                "notRun": steps[index + 1..],
            });
        }
    }

    info!(target: "agent", "план выполнен на {host_name}: {intent}");
    serde_json::json!({ "status": "completed", "completed": done })
}

/// Есть ли в строке управляющие символы (в том числе перевод строки, Tab,
/// Esc, Ctrl-O и DEL). Такие байты, попав в терминал, управляют оболочкой.
fn has_control_chars(text: &str) -> bool {
    text.chars().any(char::is_control)
}

#[cfg(test)]
mod plan_report_tests {
    use super::*;

    fn report(steps: &[&str], result: serde_json::Value) -> PlanReport {
        let steps: Vec<String> = steps.iter().map(|s| s.to_string()).collect();
        PlanReport::from_result("p1", "web", &steps, &result)
    }

    #[test]
    fn blocked_plan_shows_done_blocked_and_not_run_without_output() {
        let r = report(
            &["ls /a", "mkfs.ext4 /dev/sdb", "ls /b"],
            serde_json::json!({
                "status": "stopped", "stoppedAt": "mkfs.ext4 /dev/sdb",
                "reason": "запрещено", "blocked": true,
                "completed": [{"step": "ls /a", "exitCode": 0, "stdout": "СЕКРЕТ", "stderr": ""}],
                "notRun": ["mkfs.ext4 /dev/sdb", "ls /b"],
            }),
        );
        let outcomes: Vec<_> = r.steps.iter().map(|s| s.outcome).collect();
        assert_eq!(outcomes, ["done", "blocked", "notRun"]);
        assert_eq!((r.status, r.done, r.total), ("stopped", 1, 3));
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("СЕКРЕТ"), "вывод команд в итог не попадает");
        assert!(json.contains("\"planId\"") && json.contains("\"exitCode\""));
    }

    #[test]
    fn nonzero_exit_is_failed_and_the_rest_not_run() {
        let r = report(
            &["a", "b"],
            serde_json::json!({
                "status": "stopped", "stoppedAt": "a", "reason": "ненулевой",
                "completed": [{"step": "a", "exitCode": 2, "stdout": "", "stderr": ""}],
                "notRun": ["b"],
            }),
        );
        let outcomes: Vec<_> = r.steps.iter().map(|s| (s.outcome, s.exit_code)).collect();
        assert_eq!(outcomes, [("failed", Some(2)), ("notRun", None)]);
    }

    #[test]
    fn connection_failure_marks_the_step_failed_and_cuts_long_reason() {
        let long = "ж".repeat(1000);
        let r = report(
            &["a", "b"],
            serde_json::json!({
                "status": "stopped", "stoppedAt": "a", "reason": long,
                "completed": [], "notRun": ["b"],
            }),
        );
        assert_eq!(r.steps[0].outcome, "failed");
        assert_eq!(r.steps[0].exit_code, None);
        assert_eq!(r.reason.unwrap().chars().count(), REASON_MAX_CHARS);
    }

    #[test]
    fn completed_plan_is_all_done() {
        let r = report(
            &["a", "b"],
            serde_json::json!({"status": "completed", "completed": [
                {"step": "a", "exitCode": 0, "stdout": "", "stderr": ""},
                {"step": "b", "exitCode": 0, "stdout": "", "stderr": ""}]}),
        );
        assert_eq!((r.status, r.done, r.total), ("completed", 2, 2));
        assert!(r.reason.is_none());
    }
}

#[cfg(test)]
mod parse_steps_tests {
    use super::*;

    #[test]
    fn a_non_string_step_rejects_the_whole_plan() {
        let params = serde_json::json!({ "steps": ["ls", 42, { "cmd": "rm -rf x" }] });
        let error = parse_steps(&params).expect_err("часть шагов не строки");
        assert!(error.contains("шаг 2"), "{error}");
    }

    #[test]
    fn plain_strings_pass_in_order_and_empty_is_refused() {
        let ok = parse_steps(&serde_json::json!({ "steps": ["a", "b"] })).unwrap();
        assert_eq!(ok, vec!["a", "b"]);
        assert!(parse_steps(&serde_json::json!({ "steps": [] })).is_err());
        assert!(parse_steps(&serde_json::json!({})).is_err());
    }
}

#[cfg(test)]
mod host_address_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    /// Адрес в окне подтверждения — того хоста, что выбран, а не любого с тем
    /// же именем. Имя в таблице не уникально.
    #[tokio::test]
    async fn the_address_belongs_to_the_chosen_host_not_to_its_namesake() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");

        let mut ids = Vec::new();
        for (address, sync_id) in [
            ("10.0.0.5", "aaaa0000-0000-4000-8000-000000000001"),
            ("10.0.0.9", "aaaa0000-0000-4000-8000-000000000002"),
        ] {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
                 VALUES ('db', ?1, 22, 'root', 'password', ?2) RETURNING id",
            )
            .bind(address)
            .bind(sync_id)
            .fetch_one(&pool)
            .await
            .expect("хост");
            ids.push(id);
        }

        let first = host_address(&pool, ids[0]).await.unwrap().unwrap();
        let second = host_address(&pool, ids[1]).await.unwrap().unwrap();

        assert_eq!(first, ("10.0.0.5".to_string(), "root".to_string()));
        assert_eq!(second, ("10.0.0.9".to_string(), "root".to_string()));
    }
}

#[cfg(test)]
mod plan_runner_tests {
    use super::*;
    use std::sync::Mutex;

    /// Подставной исполнитель: запоминает, что до него дошло.
    struct Recorder {
        ran: Mutex<Vec<String>>,
        exit_code: Option<u32>,
    }

    #[async_trait::async_trait]
    impl PlanRunner for Recorder {
        async fn run(&self, step: &str) -> Result<crate::ssh::session::ExecResult, String> {
            self.ran.lock().unwrap().push(step.to_string());
            Ok(crate::ssh::session::ExecResult {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: self.exit_code,
                truncated: false,
                stopped_by_time: false,
            })
        }
        async fn record(&self, _: &str, _: &str, _: Option<i64>, _: Option<&str>) {}
    }

    async fn run(steps: &[&str], exit_code: u32) -> (serde_json::Value, Vec<String>) {
        let steps: Vec<String> = steps.iter().map(|s| s.to_string()).collect();
        let classified = classify_steps(&steps);
        let runner = Recorder {
            ran: Mutex::new(Vec::new()),
            exit_code: Some(exit_code),
        };
        let answer = run_plan(&runner, "web", "проверка", &steps, &classified).await;
        let ran = runner.ran.into_inner().unwrap();
        (answer, ran)
    }

    /// Ничего начиная с запрещённого шага не доходит до SSH.
    ///
    /// Это тест самого исполнителя, а не `runnable_prefix`: промежуточное
    /// решение «пропустить запрещённый и идти дальше» (`continue` вместо
    /// `return`) ломает ровно здесь, и функции-классификаторы этого не видят.
    #[tokio::test]
    async fn nothing_from_the_blocked_step_onward_reaches_ssh() {
        let (answer, ran) = run(&["ls /etc/nginx", "mkfs.ext4 /dev/sdb", "ls /var"], 0).await;

        assert_eq!(ran, vec!["ls /etc/nginx"], "до SSH дошёл только первый шаг");
        assert_eq!(answer["stoppedAt"], "mkfs.ext4 /dev/sdb");
        assert_eq!(answer["blocked"], true);
        assert_eq!(
            answer["status"], "stopped",
            "остановка на запретном шаге — не успех, агент не должен считать план выполненным"
        );
        assert_eq!(answer["notRun"].as_array().unwrap().len(), 2);
    }

    /// Шаг без кода завершения (убит сигналом) — неудача, а не успех (A7).
    #[tokio::test]
    async fn a_step_without_an_exit_code_stops_the_rest() {
        let steps = vec!["make".to_string(), "systemctl restart app".to_string()];
        let runner = Recorder {
            ran: Mutex::new(Vec::new()),
            exit_code: None,
        };
        let classified = classify_steps(&steps);
        let answer = run_plan(&runner, "web", "проверка", &steps, &classified).await;
        assert_eq!(answer["status"], "stopped");
        assert_eq!(*runner.ran.lock().unwrap(), ["make"]);
        let report = PlanReport::from_result("p", "web", &steps, &answer);
        assert_eq!(report.steps[0].outcome, "failed");
        assert_eq!(report.done, 0);
    }

    /// Ошибка шага тоже останавливает план: следующие не выполняются.
    #[tokio::test]
    async fn a_failing_step_stops_the_rest() {
        let (answer, ran) = run(&["ls /etc/nginx", "ls /var"], 1).await;

        assert_eq!(ran, vec!["ls /etc/nginx"]);
        assert_eq!(answer["stoppedAt"], "ls /etc/nginx");
        assert_eq!(answer["status"], "stopped");
        assert_eq!(answer["notRun"], serde_json::json!(["ls /var"]));
    }

    /// Чистый план проходит целиком.
    #[tokio::test]
    async fn a_clean_plan_runs_every_step() {
        let (answer, ran) = run(&["ls /etc/nginx", "ls /var"], 0).await;

        assert_eq!(ran, vec!["ls /etc/nginx", "ls /var"]);
        assert_eq!(answer["completed"].as_array().unwrap().len(), 2);
        assert_eq!(answer["status"], "completed");
    }

    /// Второй барьер: запрет проверяется перед шагом, даже если классификатор
    /// пропустил. Подставляем «классификацию», в которой всё разрешено.
    #[tokio::test]
    async fn the_forbidden_check_runs_again_before_each_step() {
        let steps = vec![
            "ls /etc/nginx".to_string(),
            "mkfs.ext4 /dev/sdb".to_string(),
        ];
        let lenient: Vec<PlanStep> = classify_steps(&["ls /a".to_string(), "ls /b".to_string()]);
        let runner = Recorder {
            ran: Mutex::new(Vec::new()),
            exit_code: Some(0),
        };

        let answer = run_plan(&runner, "web", "проверка", &steps, &lenient).await;

        assert_eq!(runner.ran.into_inner().unwrap(), vec!["ls /etc/nginx"]);
        assert_eq!(answer["blocked"], true);
    }
}

#[cfg(test)]
mod tunnel_tests {
    use super::*;

    /// Туннель слушает только себя и только как local.
    ///
    /// Тест не о коде, а о границе. `0.0.0.0` вместо `127.0.0.1` — правка в
    /// один символ, которую легко сделать «чтобы проверить с телефона», а
    /// означает она открытый всей местной сети — кафе, коворкингу — порт
    /// внутрь чужого боевого сервера.
    #[test]
    fn a_tunnel_listens_only_on_loopback() {
        let spec = tunnel_spec(-1, "10.0.0.5", 5432);

        assert_eq!(spec.local_host, "127.0.0.1");
        assert_eq!(
            spec.kind, "local",
            "dynamic — это SOCKS, а не доступ к службе"
        );
        assert_eq!(spec.local_port, 0, "порт выбирает система");
        assert_eq!(spec.remote_host.as_deref(), Some("10.0.0.5"));
        assert_eq!(spec.remote_port, Some(5432));
    }

    /// Номера временных пробросов не могут совпасть с правилами из базы.
    ///
    /// Реестр активных пробросов у них общий, а `id` правила выдаёт
    /// AUTOINCREMENT и он положительный. Совпадение означало бы, что туннель
    /// агента останавливает чужой проброс владельца — или наоборот.
    #[test]
    fn tunnel_ids_are_negative_and_never_repeat() {
        let first = next_tunnel_id();
        let second = next_tunnel_id();

        assert!(first < 0 && second < 0, "{first}, {second}");
        assert_ne!(first, second);
    }
}

#[cfg(test)]
mod snippet_tests {
    use sqlx::sqlite::SqlitePoolOptions;

    async fn db_with_snippets() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");

        for (name, command, allowed) in [
            ("открытый", "systemctl status web", 1),
            ("закрытый", "mysql -u root -pSECRET < dump.sql", 0),
        ] {
            sqlx::query(
                "INSERT INTO snippets (name, command, sort_order, agent_access, sync_id) \
                 VALUES (?1, ?2, 0, ?3, ?4)",
            )
            .bind(name)
            .bind(command)
            .bind(allowed)
            .bind(format!("bbbb0000-0000-4000-8000-00000000000{allowed}"))
            .execute(&pool)
            .await
            .expect("вставка");
        }
        pool
    }

    /// Новый сниппет закрыт для агента, пока владелец не откроет.
    ///
    /// Умолчание здесь решает всё: в сниппетах лежат пароли прямо в командах,
    /// и «видно по умолчанию» означало бы, что после обновления приложения
    /// агент получил их все разом.
    #[tokio::test]
    async fn a_new_snippet_is_closed_to_the_agent() {
        let pool = db_with_snippets().await;
        sqlx::query("INSERT INTO snippets (name, command, sync_id) VALUES ('новый', 'ls', 'c1')")
            .execute(&pool)
            .await
            .expect("вставка");

        let open: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM snippets WHERE agent_access = 1")
                .fetch_all(&pool)
                .await
                .expect("выборка");

        assert_eq!(open.len(), 1);
        assert_eq!(open[0].0, "открытый");
    }

    /// Закрытый сниппет не виден агенту и по имени тоже.
    ///
    /// Список и запуск отбирают по одному признаку, но отдельными запросами:
    /// забыть условие в одном из них — значит выдать по имени то, что не
    /// показано в списке.
    #[tokio::test]
    async fn a_closed_snippet_is_not_reachable_by_name() {
        let pool = db_with_snippets().await;

        let found: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT command, description FROM snippets WHERE name = ?1 AND agent_access = 1",
        )
        .bind("закрытый")
        .fetch_optional(&pool)
        .await
        .expect("выборка");

        assert!(found.is_none(), "закрытый сниппет достали по имени");
    }
}

#[cfg(test)]
mod patch_tests {
    use super::*;

    fn edit(find: &str, replace: &str) -> Edit {
        Edit {
            find: find.to_string(),
            replace: replace.to_string(),
        }
    }

    const CONF: &str = "server {\n    listen 80;\n    root /srv/app;\n}\n";

    #[test]
    fn a_single_match_is_replaced() {
        let after = apply_edits(CONF, &[edit("listen 80;", "listen 8080;")]).expect("замена");
        assert_eq!(after, "server {\n    listen 8080;\n    root /srv/app;\n}\n");
    }

    /// Главная проверка всего инструмента.
    ///
    /// «Возьмём первое совпадение» — самое естественное поведение и самое
    /// вредное: в конфиге с двумя одинаковыми строками агент почти наверняка
    /// имел в виду вторую, и правка молча ушла бы не туда.
    #[test]
    fn two_matches_are_refused_rather_than_guessed() {
        let text = "listen 80;\nlisten 80;\n";
        let err = apply_edits(text, &[edit("listen 80;", "listen 8080;")]).expect_err("отказ");
        assert!(err.contains("2 раз"), "{err}");
        // И текст остался нетронутым: отказ — это отказ целиком.
        assert_eq!(text, "listen 80;\nlisten 80;\n");
    }

    #[test]
    fn a_missing_fragment_is_refused() {
        let err = apply_edits(CONF, &[edit("listen 443;", "listen 8443;")]).expect_err("отказ");
        assert!(err.contains("нет такого фрагмента"), "{err}");
    }

    /// Замены идут по порядку, и каждая считает совпадения заново: первая
    /// может создать второе вхождение того, что ищет вторая.
    #[test]
    fn edits_are_counted_against_the_text_as_it_becomes() {
        let err = apply_edits("a\nb\n", &[edit("b", "a"), edit("a", "c")]).expect_err("отказ");
        assert!(err.contains("замена 2"), "{err}");
        assert!(err.contains("2 раз"), "{err}");
    }

    /// Пустая замена — удаление фрагмента, а не ошибка в запросе.
    #[test]
    fn an_empty_replacement_deletes() {
        let after = apply_edits(CONF, &[edit("    root /srv/app;\n", "")]).expect("замена");
        assert_eq!(after, "server {\n    listen 80;\n}\n");
    }

    #[test]
    fn edits_must_say_what_to_find_and_what_to_put() {
        assert!(parse_edits(&serde_json::json!({})).is_err());
        assert!(parse_edits(&serde_json::json!({ "edits": [] })).is_err());
        assert!(parse_edits(&serde_json::json!({ "edits": [{ "replace": "x" }] })).is_err());
        // Отсутствие replace — ошибка, пустая строка — нет.
        assert!(parse_edits(&serde_json::json!({ "edits": [{ "find": "x" }] })).is_err());
        let ok = parse_edits(&serde_json::json!({ "edits": [{ "find": "x", "replace": "" }] }))
            .expect("разбор");
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].replace, "");
    }

    /// Отказ по конфигу на сорок строк не должен быть отказом на сорок строк.
    #[test]
    fn the_refusal_shows_a_short_excerpt() {
        let long = "x".repeat(200);
        let err = apply_edits("пусто", &[edit(&long, "y")]).expect_err("отказ");
        assert!(err.chars().count() < 200, "выдержка не сократилась: {err}");
        assert!(err.contains('…'), "{err}");
        // Перевод строки не рвёт сообщение на части.
        assert_eq!(short("a\nb"), "a⏎b");
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    /// Каждая команда сводки должна проходить обычную проверку читающих
    /// команд.
    ///
    /// Смысл теста: сводка не может быть обходом проверки. Если однажды сюда
    /// допишут удобную команду, которую агент через `darwaza_run` выполнить
    /// не вправе, тест упадёт — а не откроет её задним ходом.
    #[test]
    fn every_summary_command_is_a_reading_command() {
        for (name, command) in SUMMARY_PARTS {
            assert!(
                safety::is_read_only(command).is_ok(),
                "часть '{name}' выполняет то, что агенту нельзя: {command}"
            );
        }
    }

    /// Сводка не должна требовать прав: иначе она работает не везде и молча
    /// показывает меньше, чем обещает.
    #[test]
    fn the_summary_never_asks_for_sudo() {
        for (name, command) in SUMMARY_PARTS {
            assert!(
                !command.contains("sudo"),
                "часть '{name}' идёт через sudo: {command}"
            );
        }
    }

    /// Обрезка не должна рвать многобайтный символ пополам.
    #[test]
    fn clipping_keeps_characters_whole() {
        // Каждая буква по два байта, предел приходится на середину третьей.
        let (text, truncated) = clip("абвгд", 5);
        assert!(truncated);
        assert_eq!(text, "аб");

        let (text, truncated) = clip("  короткое  ", 100);
        assert!(!truncated);
        assert_eq!(text, "  короткое");
    }
}

#[cfg(test)]
mod journal_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn db_with_log() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");

        // Пять записей по одному хосту и одна по чужому — последняя не должна
        // попасть в выборку ни при каких условиях.
        for i in 1..=5 {
            log_action(
                &pool,
                Some("наш"),
                "run",
                Some(&format!("ls -la /srv/{i}")),
                if i == 3 { "refused" } else { "ok" },
                Some(0),
                None,
            )
            .await;
        }
        log_action(
            &pool,
            Some("чужой"),
            "run",
            Some("secret"),
            "ok",
            None,
            None,
        )
        .await;
        pool
    }

    /// Предел отрезает СТАРОЕ, а не свежее.
    ///
    /// Легко написать наоборот — `ORDER BY id LIMIT 2` выглядит так же
    /// безобидно и вернёт первые действия недельной давности вместо
    /// вчерашних. Агенту нужны последние.
    #[tokio::test]
    async fn the_limit_keeps_the_newest_entries() {
        let pool = db_with_log().await;
        let entries = journal_entries(&pool, "наш", 2).await.expect("выборка");

        assert_eq!(entries.len(), 2);
        // От старой к новой, и обе — из последних.
        assert_eq!(entries[0].detail.as_deref(), Some("ls -la /srv/4"));
        assert_eq!(entries[1].detail.as_deref(), Some("ls -la /srv/5"));
    }

    /// Журнал чужого хоста не виден: инструмент проверяет доступ по имени, и
    /// выборка обязана держаться того же имени.
    #[tokio::test]
    async fn entries_of_another_host_are_not_returned() {
        let pool = db_with_log().await;
        let entries = journal_entries(&pool, "наш", 50).await.expect("выборка");

        assert_eq!(entries.len(), 5);
        assert!(
            entries
                .iter()
                .all(|e| e.detail.as_deref() != Some("secret")),
            "в журнале хоста оказалась запись чужого"
        );
    }

    /// Отказы показываются наравне с успехами — ради них половина смысла.
    #[tokio::test]
    async fn refusals_are_kept() {
        let pool = db_with_log().await;
        let entries = journal_entries(&pool, "наш", 50).await.expect("выборка");

        assert_eq!(
            entries.iter().filter(|e| e.outcome == "refused").count(),
            1,
            "отказ пропал из журнала"
        );
    }
}

#[cfg(test)]
mod service_tests {
    use super::*;

    /// Запуск и перезапуск считаются удачными, только если служба работает.
    ///
    /// `systemctl restart` возвращает ноль, отправив сигнал. Служба, упавшая
    /// через секунду, даёт тот же ноль — и без этой проверки агент отчитался
    /// бы об успешной выкатке на лежащем сервере.
    #[test]
    fn a_started_service_must_actually_be_running() {
        for action in ["start", "restart", "reload", "try-reload-or-restart"] {
            assert!(service_is_healthy(action, "active"), "{action}");
            assert!(!service_is_healthy(action, "failed"), "{action}");
            assert!(!service_is_healthy(action, "inactive"), "{action}");
            assert!(!service_is_healthy(action, "activating"), "{action}");
            // Состояние не удалось узнать — это не успех.
            assert!(!service_is_healthy(action, "неизвестно"), "{action}");
        }
    }

    /// После остановки «упала» — тоже остановлена.
    #[test]
    fn a_stopped_service_may_be_inactive_or_failed() {
        assert!(service_is_healthy("stop", "inactive"));
        assert!(service_is_healthy("stop", "failed"));
        assert!(!service_is_healthy("stop", "active"));
    }

    /// Список действий закрытый: `enable` и `mask` меняют поведение при
    /// загрузке, а проверить их тем же способом нельзя.
    #[test]
    fn boot_time_actions_are_not_in_the_list() {
        for action in ["enable", "disable", "mask", "unmask", "edit"] {
            assert!(!SERVICE_ACTIONS.contains(&action), "{action}");
        }
        for action in ["start", "stop", "restart", "reload"] {
            assert!(SERVICE_ACTIONS.contains(&action), "{action}");
        }
    }
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    /// Файл не в UTF-8 не правится: копия и откат пишутся из этого текста (A7).
    #[test]
    fn a_file_that_is_not_utf8_is_refused() {
        assert_eq!(as_text("/a", "ключ=1\n".into()).unwrap(), "ключ=1\n");
        assert!(as_text("/a", vec![0xcf, 0xf0, 0xe8]).is_err());
    }

    /// Имя службы уходит в команды оболочки (ревью 2026-11-17, A5).
    #[test]
    fn a_unit_name_cannot_carry_a_command() {
        for good in ["nginx", "php8.2-fpm", "getty@tty1.service", "a_b:c"] {
            assert!(is_unit_name(good), "{good}");
        }
        for bad in ["", "nginx; id", "$(id)", "--root=/x", "a b", "a\nb", "a|b"] {
            assert!(!is_unit_name(bad), "{bad}");
        }
    }

    /// Набранная команда не должна управлять оболочкой (ревью 2026-11-17, A2).
    #[test]
    fn control_characters_in_a_typed_command_are_detected() {
        for text in [
            "ls\n", "ls\r", "ls\u{0f}", "a\u{3}b", "x\ty", "\u{1b}[A", "a\u{7f}", "\u{85}",
        ] {
            assert!(has_control_chars(text), "{text:?}");
        }
        assert!(!has_control_chars("mkfs.ext4 -L данные /dev/sdb1"));
    }
}

#[cfg(test)]
mod vault_gate_tests {
    use super::*;

    /// Методы из `dispatch`, прочитанные из его собственного текста: новый метод
    /// попадает в проверку сам, без правки теста.
    fn dispatched_methods() -> Vec<String> {
        let source = include_str!("tools.rs");
        let start = source.find("    async fn dispatch(").expect("dispatch");
        let body = &source[start..];
        let end = body.find("other =>").expect("ветка неизвестного метода");
        body[..end]
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                let rest = l.strip_prefix('"')?;
                let (name, tail) = rest.split_once('"')?;
                tail.trim_start().starts_with("=>").then(|| name.to_string())
            })
            .collect()
    }

    #[test]
    fn every_dispatched_method_is_refused_while_locked_except_job_and_job_cancel() {
        let methods = dispatched_methods();
        assert!(methods.len() > 20, "список методов не прочитался: {methods:?}");
        for m in &methods {
            let decision = vault_decision(m, true, false);
            if m == "hosts.job" || m == "hosts.job_cancel" {
                assert_eq!(decision, VaultGate::Pass { reset_flag: false }, "{m}");
            } else {
                assert_eq!(decision, VaultGate::Refuse { log: true }, "{m}");
            }
        }
        for open in ["hosts.job", "hosts.job_cancel"] {
            assert!(methods.iter().any(|m| m == open), "{open} исчез из dispatch");
        }
    }

    #[test]
    fn an_unlisted_or_unknown_method_is_refused_by_default() {
        for m in ["hosts.new_thing", "", "hosts.job ", "HOSTS.JOB", "hosts.job_cancel2"] {
            assert_eq!(vault_decision(m, true, false), VaultGate::Refuse { log: true }, "{m:?}");
        }
    }

    #[test]
    fn nothing_is_refused_while_the_vault_is_open_and_the_flag_resets() {
        for m in dispatched_methods() {
            assert_eq!(vault_decision(&m, false, true), VaultGate::Pass { reset_flag: true }, "{m}");
        }
    }

    #[test]
    fn only_the_first_refusal_after_locking_is_logged() {
        assert_eq!(vault_decision("files.read", true, false), VaultGate::Refuse { log: true });
        assert_eq!(vault_decision("files.read", true, true), VaultGate::Refuse { log: false });
        // Допущенный метод строки не пишет и флаг не трогает.
        assert_eq!(vault_decision("hosts.job", true, true), VaultGate::Pass { reset_flag: false });
    }
}

#[cfg(test)]
mod queued_job_body_tests {
    use super::*;

    fn info() -> queue::WaitInfo {
        queue::WaitInfo {
            host_id: 7,
            position: 2,
            ahead: 1,
            light: false,
            expires_in_secs: 120,
            reason: "agent_running",
            holder: None,
            load: None,
            estimated_start_in_secs: Some(30),
            estimate_basis: "step_average",
            poll_after_secs: 10,
        }
    }

    #[test]
    fn access_taken_away_while_waiting_leaves_only_status_and_expiry() {
        let body = queued_job_body(&info(), false);
        let map = body.as_object().unwrap();
        let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["expiresInSecs", "status"], "{body}");
        let body = queued_job_body(&info(), true);
        for key in ["position", "reason", "estimatedStartInSecs", "pollAfterSecs"] {
            assert!(body.get(key).is_some(), "{key}: {body}");
        }
        assert!(body.get("hostId").is_none(), "{body}");
    }
}
