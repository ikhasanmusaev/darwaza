//! Файлы root через `sudo` (#262).
//!
//! Обычный SFTP работает с правами пользователя, под которым вошли, и файлы
//! root для него закрыты. Сам `sftp` под `sudo` не запустить, но можно
//! запустить под `sudo` серверную часть — `sftp-server` — в отдельном канале
//! и говорить с ней тем же протоколом. Тогда всё, что уже умеет панель
//! (список, передачи, правка файла), работает с правами root без единой
//! строчки нового кода для самих операций: открытый так канал получает свой
//! идентификатор и подставляется туда, где ждут идентификатор сессии.
//!
//! Это действие человека, а не агента: команда есть только в интерфейсе.

use crate::ssh::session::{ExecLimit, SessionCmd, SudoPassword};
use crate::AppState;
use russh_sftp::client::SftpSession;
use std::sync::Arc;
use std::time::Duration;
use tauri::State;
use tracing::info;
use uuid::Uuid;

/// Где `sftp-server` лежит на разных дистрибутивах.
const SFTP_SERVER_PATHS: [&str; 5] = [
    "/usr/lib/openssh/sftp-server",
    "/usr/libexec/openssh/sftp-server",
    "/usr/lib/ssh/sftp-server",
    "/usr/libexec/sftp-server",
    "/usr/lib/sftp-server",
];

/// Сколько ждать рукопожатия. Неверный пароль `sudo` читает следующую попытку
/// из того же канала и сам не завершится — без срока вызов висел бы вечно.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Команда для канала: `sudo` и перебор известных путей `sftp-server`.
///
/// Без пароля — `sudo -n`: если `NOPASSWD` нет, `sudo` сразу откажет, а не
/// станет ждать ввода в канале, которого нет. С паролем — `sudo -S -p ''`:
/// читает его первой строкой из stdin и не печатает приглашения (оно
/// испортило бы двоичный поток). Пароля в самой команде нет — её видят в
/// списке процессов все пользователи сервера.
fn root_sftp_command(with_password: bool) -> String {
    let sudo = if with_password {
        "sudo -S -p ''"
    } else {
        "sudo -n"
    };
    let paths = SFTP_SERVER_PATHS.join(" ");
    format!(
        "{sudo} /bin/sh -c 'for p in {paths}; do [ -x \"$p\" ] && exec \"$p\"; done; \
         echo \"sftp-server not found\" >&2; exit 127'"
    )
}

/// Проверка «sudo без пароля»: `sudo -n true`. Ничего не меняет, ввода не ждёт.
const PROBE: &str = "sudo -n true";
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Нужен ли пароль `sudo` (ревью 2026-12-04, R2).
///
/// Пароль отправляется только тогда, когда без него `sudo` отказал. Иначе
/// при `NOPASSWD` или ещё не истёкшей метке времени `sudo` его не прочтёт,
/// и строка с паролем уйдёт в `sftp-server` как байты протокола. Заодно
/// человек не вводит пароль, который не нужен.
fn password_needed(probe: &crate::ssh::session::ExecResult) -> bool {
    probe.exit_code != Some(0)
}

async fn sudo_needs_password(state: &AppState, session_id: Uuid) -> Result<bool, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    state
        .ssh
        .send_cmd(
            session_id,
            SessionCmd::Exec {
                command: PROBE.to_string(),
                limit: ExecLimit::Fail(PROBE_TIMEOUT),
                responder: tx,
            },
        )
        .await?;
    let probe = rx
        .await
        .map_err(|_| "сессия закрылась во время проверки sudo".to_string())??;
    Ok(password_needed(&probe))
}

/// Открыть файлы сервера от имени root. Возвращает идентификатор, который
/// дальше подставляется вместо идентификатора сессии во все SFTP-команды.
#[tauri::command]
pub async fn sftp_root_open(
    state: State<'_, AppState>,
    session_id: Uuid,
    password: Option<String>,
) -> Result<Uuid, String> {
    let password = password.filter(|p| !p.is_empty()).map(SudoPassword::new);
    let fail =
        |why: String| crate::errors::invalid("sftp", why, crate::errors::codes::ROOT_SFTP_FAILED);

    // Пароль — только если без него sudo отказал; лишний не отправляем.
    let password = if sudo_needs_password(&state, session_id)
        .await
        .map_err(fail)?
    {
        match password {
            Some(p) => Some(p),
            None => {
                return Err(crate::errors::invalid(
                    "sftp",
                    "sudo просит пароль",
                    crate::errors::codes::ROOT_SFTP_PASSWORD_REQUIRED,
                ))
            }
        }
    } else {
        None
    };
    let command = root_sftp_command(password.is_some());

    let (tx, rx) = tokio::sync::oneshot::channel();
    state
        .ssh
        .send_cmd(
            session_id,
            SessionCmd::OpenRootSftp {
                command,
                password,
                responder: tx,
            },
        )
        .await?;
    let channel = rx
        .await
        .map_err(|_| fail("сессия закрылась, пока открывался канал".to_string()))?
        .map_err(fail)?;

    let handshake =
        SftpSession::new_with_config(channel.into_stream(), crate::sftp::session_config());
    let sftp = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake)
        .await
        .map_err(|_| fail("sftp-server под sudo не ответил вовремя".to_string()))?
        .map_err(|e| fail(format!("рукопожатие не удалось: {e}")))?;

    let id = Uuid::new_v4();
    state
        .ssh
        .put_root_sftp(session_id, id, Arc::new(sftp))
        .await;
    info!(target: "sftp", "session {session_id}: файлы root открыты как {id}");
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_password_sudo_must_not_wait_for_input() {
        let cmd = root_sftp_command(false);
        assert!(cmd.starts_with("sudo -n /bin/sh -c "), "{cmd}");
        assert!(!cmd.contains("-S"), "{cmd}");
    }

    fn probe(exit_code: Option<u32>) -> crate::ssh::session::ExecResult {
        crate::ssh::session::ExecResult {
            stdout: String::new(),
            stderr: "sudo: a password is required".to_string(),
            exit_code,
            truncated: false,
            stopped_by_time: false,
        }
    }

    /// Пароль нужен только при отказе `sudo -n true`; убитая сигналом проверка
    /// (`None`) — тоже отказ, а не «можно без пароля».
    #[test]
    fn a_password_is_needed_only_when_sudo_refused_without_one() {
        assert!(!password_needed(&probe(Some(0))));
        assert!(password_needed(&probe(Some(1))));
        assert!(password_needed(&probe(None)));
    }

    #[test]
    fn with_a_password_sudo_reads_it_silently_from_stdin() {
        let cmd = root_sftp_command(true);
        assert!(cmd.starts_with("sudo -S -p '' /bin/sh -c "), "{cmd}");
    }

    /// Все известные пути перебираются, а не только Debian'овский.
    #[test]
    fn every_known_sftp_server_path_is_tried() {
        let cmd = root_sftp_command(false);
        for path in SFTP_SERVER_PATHS {
            assert!(cmd.contains(path), "нет {path}: {cmd}");
        }
        assert!(cmd.contains("exit 127"));
    }
}
