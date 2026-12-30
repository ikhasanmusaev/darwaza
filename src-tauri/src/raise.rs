//! Поднять окно приложения на передний план (уведомление, повторный запуск).
//!
//! На Wayland без токена активации (xdg-activation) композитор не отдаёт фокус
//! чужому запросу: KWin и Mutter лишь подсвечивают значок в панели. Токен
//! получает тот процесс, которого человек «трогал»: нажатая кнопка уведомления
//! (сигнал `ActivationToken`) или запуск из лаунчера (переменная
//! `XDG_ACTIVATION_TOKEN` у НОВОГО процесса, а не у работающего). На X11 то же
//! делает `DESKTOP_STARTUP_ID` с временем события.
//!
//! Токен — обычная строка, проверяется по виду перед использованием и в журнал
//! не пишется.

use tauri::{AppHandle, Manager};

/// Токен годится, если это короткая строка печатных ASCII-знаков. Всё прочее
/// (управляющие знаки, пробелы по краям, длинный мусор) отбрасывается.
pub fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 256
        && token.chars().all(|c| c.is_ascii_graphic() || c == ' ')
        && token.trim() == token
}

/// Сколько живёт токен, переданный вторым экземпляром первому.
const LAUNCH_TOKEN_TTL_MS: u128 = 10_000;

/// Поднять главное окно. `token` — токен активации, если он есть.
///
/// Без токена или если окно всё же не получило фокус, остаётся подсветка в
/// панели задач; причина пишется в журнал.
pub fn raise(app: &AppHandle, token: Option<String>) {
    let window = app
        .get_webview_window("main")
        .or_else(|| app.webview_windows().into_values().next());
    let Some(window) = window else {
        tracing::warn!(target: "attention", "окно не поднято: окна нет");
        return;
    };
    let token = token.filter(|t| valid_token(t));
    let had_token = token.is_some();

    #[cfg(target_os = "linux")]
    {
        let w = window.clone();
        if let Err(e) = window.run_on_main_thread(move || {
            let _ = w.unminimize();
            let _ = w.show();
            match w.gtk_window() {
                Ok(gtk_window) => {
                    use gtk::prelude::GtkWindowExt;
                    if let Some(token) = &token {
                        // GTK передаёт его композитору при `present`: на Wayland
                        // как токен xdg-activation, на X11 — как startup-id с временем.
                        gtk_window.set_startup_id(token);
                    }
                    gtk_window.present();
                }
                Err(e) => {
                    tracing::warn!(target: "attention", "нет окна GTK, фокус без токена: {e}");
                    let _ = w.set_focus();
                }
            }
        }) {
            tracing::warn!(target: "attention", "окно не поднято: {e}");
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = token;
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }

    // Фокус мог не дойти (композитор отказал или токена не было): проверяем
    // чуть позже и в этом случае хотя бы зовём к окну подсветкой панели.
    let w = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if !w.is_focused().unwrap_or(false) {
            tracing::warn!(
                target: "attention",
                "окно не получило фокус (токен активации был: {had_token}); остаётся подсветка в панели"
            );
            if let Err(e) = w.request_user_attention(Some(tauri::UserAttentionType::Critical)) {
                tracing::warn!(target: "attention", "подсветка окна не удалась: {e}");
            }
        }
    });
}

/// Токен запуска из переменных окружения этого процесса.
#[cfg(target_os = "linux")]
fn launch_token_from_env() -> Option<String> {
    ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|t| valid_token(t))
}

#[cfg(target_os = "linux")]
fn launch_token_path() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(std::path::Path::new(&dir).join("darwaza-launch-token"))
}

/// Записать `токен` и время в файл: прочитает работающий экземпляр.
#[cfg(target_os = "linux")]
fn stash_to(path: &std::path::Path, token: &str, now_ms: u128) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    write!(file, "{now_ms}\n{token}")
}

/// Прочитать и забрать токен, если он свежий и по виду годится.
#[cfg(target_os = "linux")]
fn take_from(path: &std::path::Path, now_ms: u128) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let _ = std::fs::remove_file(path);
    let (stamp, token) = text.split_once('\n')?;
    let stamp: u128 = stamp.parse().ok()?;
    if now_ms.saturating_sub(stamp) > LAUNCH_TOKEN_TTL_MS || !valid_token(token) {
        return None;
    }
    Some(token.to_string())
}

#[cfg(target_os = "linux")]
fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Самый первый шаг запуска: если процессу из лаунчера дали токен, оставить
/// его работающему экземпляру. Второй экземпляр сразу завершается и свой
/// токен унести с собой не может, а плагин single-instance передаёт только
/// аргументы.
pub fn stash_launch_token() {
    #[cfg(target_os = "linux")]
    {
        let (Some(token), Some(path)) = (launch_token_from_env(), launch_token_path()) else {
            return;
        };
        if let Err(e) = stash_to(&path, &token, now_ms()) {
            tracing::warn!(target: "attention", "токен запуска не оставлен: {e}");
        }
    }
}

/// Токен, оставленный только что запущенным вторым экземпляром.
pub fn take_launch_token() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let path = launch_token_path()?;
        take_from(&path, now_ms())
    }
    #[cfg(not(target_os = "linux"))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_short_printable_tokens_pass() {
        assert!(valid_token("kwin-1234_TIME99"));
        assert!(!valid_token(""));
        assert!(!valid_token("a\nb"));
        assert!(!valid_token(" lead"));
        assert!(!valid_token(&"x".repeat(257)));
        assert!(!valid_token("токен"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_launch_token_is_one_shot_and_expires() {
        let dir = std::env::temp_dir().join(format!("darwaza-raise-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t");
        stash_to(&path, "tok123", 1_000).unwrap();
        assert_eq!(take_from(&path, 2_000).as_deref(), Some("tok123"));
        // Забран: второй раз его нет.
        assert_eq!(take_from(&path, 2_000), None);
        // Просрочен.
        stash_to(&path, "tok123", 1_000).unwrap();
        assert_eq!(take_from(&path, 1_000 + LAUNCH_TOKEN_TTL_MS + 1), None);
        // Неверный вид.
        stash_to(&path, "bad token ", 1_000).unwrap();
        assert_eq!(take_from(&path, 1_500), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
