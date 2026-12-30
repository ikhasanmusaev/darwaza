//! Правка файла сервера в своём редакторе (#132).
//!
//! Файл скачивается во временную копию, открывается программой, которой
//! человек обычно открывает такие файлы, а мы следим за копией: сохранил — и
//! правка сама уходит назад на сервер. Так работает «Открыть на сервере» в
//! привычных клиентах, и редактор человека остаётся его собственным.
//!
//! Что здесь важно, а что нет:
//! - **Чужую правку не затираем.** Пока человек правил, файл на сервере мог
//!   измениться (деплой, другой админ). Перед отправкой сверяем размер и дату
//!   с теми, что были при скачивании; расходятся — спрашиваем, а не пишем.
//! - **Тот же безопасный путь, что у загрузки.** Файл кладётся через
//!   `agent::transfer::upload`: прежний уходит в `.darwaza-bak`, при обрыве
//!   возвращается на место.
//! - **Права сохраняются.** Заменённый файл создаётся заново, и без этого
//!   скрипт с `0755` стал бы `0644`.
//! - **Копия на диске временная.** Лежит в закрытом каталоге и удаляется,
//!   когда правка закончена и при следующем запуске приложения.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{mpsc, Mutex};
use uuid::Uuid;

/// Событие для интерфейса: состояние одной правки.
pub const EVENT: &str = "files:edit";

/// Сколько файл должен пролежать без изменений, чтобы считать сохранение
/// законченным. Редакторы пишут по частям или через переименование; без этого
/// на сервер ушла бы половина.
pub const STABLE_FOR: Duration = Duration::from_millis(1200);

/// Как часто смотрим на копию.
pub const POLL_EVERY: Duration = Duration::from_millis(700);

/// Больше этого размера файл в редакторе не открываем: правят текст, а
/// гигабайтный лог редактор не откроет, зато мы скачаем его целиком.
pub const MAX_EDIT_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EditState {
    /// Следим за копией.
    Watching,
    /// Правка уходит на сервер.
    Uploading,
    /// Правка на сервере.
    Saved,
    /// Файл на сервере изменился, пока его правили: ждём решения человека.
    Conflict,
    /// Отправить не вышло, но слежение продолжается: следующее сохранение
    /// попробует снова.
    Error,
    /// Человек отказался отправлять. Слежение остановлено, копия осталась.
    Declined,
    /// Слежение остановилось само: отправлять больше некуда. Копия осталась.
    Stopped,
}

impl EditState {
    /// Правка не дошла до сервера, и человек об этом не решал. Копии чистятся при
    /// следующем запуске, так что выход потерял бы её совсем.
    pub fn is_unsent(self) -> bool {
        matches!(
            self,
            Self::Uploading | Self::Conflict | Self::Error | Self::Stopped
        )
    }
}

/// Что видит интерфейс об одной правке.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EditInfo {
    pub id: uuid::Uuid,
    pub session_id: uuid::Uuid,
    pub remote_path: String,
    pub local_path: String,
    pub state: EditState,
    /// Почему такое состояние: ключ локали `errors.*`. Текст причины — только
    /// в журнале: окно говорит на языке человека.
    pub code: Option<String>,
}

/// Отпечаток локальной копии: по нему видно, что файл сохранили.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Stamp> {
        let meta = std::fs::metadata(path).ok()?;
        meta.is_file().then(|| Stamp {
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// Отпечаток файла на сервере: размер и время изменения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteStamp {
    pub size: u64,
    pub modified: Option<u32>,
}

/// Изменился ли файл на сервере с тех пор, как мы его скачали.
pub fn remote_changed(base: RemoteStamp, now: RemoteStamp) -> bool {
    base != now
}

/// Решает, когда копию пора отправлять: сохранили и больше не трогают.
pub struct SaveWatch {
    /// Какой была копия при последней отправке (или скачивании).
    sent: Stamp,
    seen: Stamp,
    seen_since: Instant,
}

impl SaveWatch {
    pub fn new(initial: Stamp, now: Instant) -> Self {
        SaveWatch {
            sent: initial,
            seen: initial,
            seen_since: now,
        }
    }

    /// Очередной взгляд на копию. `true` — пора отправлять.
    pub fn poll(&mut self, now: Instant, current: Stamp) -> bool {
        if current != self.seen {
            self.seen = current;
            self.seen_since = now;
            return false;
        }
        current != self.sent && now.duration_since(self.seen_since) >= STABLE_FOR
    }

    /// Копия отправлена (или признана равной отправленной).
    pub fn mark_sent(&mut self, stamp: Stamp) {
        self.sent = stamp;
        self.seen = stamp;
    }
}

/// Имя файла для копии на диске: только последняя часть пути и без знаков,
/// которые нельзя в именах файлов. Расширение сохраняется — по нему система
/// выбирает программу.
pub fn safe_file_name(remote_path: &str) -> String {
    let base = remote_path.rsplit('/').next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == ' ' || c == '.');
    let name = if trimmed.is_empty() {
        "file".to_string()
    } else if cleaned.starts_with('.') && !trimmed.is_empty() {
        // Скрытые файлы (`.env`, `.bashrc`) оставляем скрытыми: точка в начале
        // — часть имени, а по ней же редактор угадывает тип.
        format!(".{trimmed}")
    } else {
        trimmed.to_string()
    };
    // Имя устройства Windows (`aux.c`, `nul.txt`): копия легла бы не в файл.
    // `\` и `:` выше уже заменены, так что сработать может только оно.
    let name = if crate::transfers::tree::windows_forbids(&name) {
        format!("_{name}")
    } else {
        name
    };
    if runs_when_opened(&name) {
        format!("{name}.txt")
    } else {
        name
    }
}

/// Расширения, которые система по двойному щелчку **выполняет**, а не
/// открывает в редакторе (ревью 2026-12-04, E1).
///
/// Копия открывается программой по умолчанию, а имя файла задаёт сервер.
/// `deploy.js` на Windows уходит в Windows Script Host, `x.command` на macOS —
/// в Terminal, `x.desktop` на Linux — в запуск программы. «Изменить» не должно
/// означать «запустить чужой файл на своём компьютере». Такой копии дописываем
/// `.txt`: откроется редактор, а загрузка назад идёт по пути сервера, не по
/// имени копии.
const RUNS_WHEN_OPENED: &str = "\
    bat cmd com exe msi msp scr pif cpl js jse vbs vbe wsf wsh hta lnk url ps1 psm1 reg \
    inf scf appref-ms application msc jar gadget settingcontent-ms library-ms search-ms \
    command tool terminal app pkg mpkg workflow webloc inetloc fileloc scpt applescript \
    desktop appimage run deb rpm flatpakref";

fn runs_when_opened(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    RUNS_WHEN_OPENED
        .split_whitespace()
        .any(|known| known == ext)
}

/// Каталог для временных копий. Закрыт от других пользователей.
pub fn edit_root() -> Result<PathBuf, String> {
    let root = crate::paths::state_dir()
        .map_err(|e| format!("{e:#}"))?
        .join("edit");
    crate::paths::ensure_private_dir(&root).map_err(|e| format!("{e:#}"))?;
    Ok(root)
}

/// Убрать копии, оставшиеся от прошлого запуска (приложение закрыли или оно
/// упало, не дождавшись конца правки). В них чужие файлы с серверов, лежать
/// им незачем.
pub fn clean_leftovers() {
    let Ok(root) = crate::paths::state_dir().map(|d| d.join("edit")) else {
        return;
    };
    if root.is_dir() {
        if let Err(e) = std::fs::remove_dir_all(&root) {
            tracing::warn!(target: "file_edit", "не удалось убрать {}: {e}", root.display());
        }
    }
}

/// Одна идущая правка.
pub struct ActiveEdit {
    pub info: EditInfo,
    /// Каталог с копией: удаляется целиком, когда правка закончена.
    pub dir: PathBuf,
    pub cancel: Arc<AtomicBool>,
    /// Ответ человека на конфликт: `true` — записать поверх, `false` — не писать.
    pub resolve: mpsc::Sender<bool>,
}

/// Реестр идущих правок.
#[derive(Clone, Default)]
pub struct EditManager {
    active: Arc<Mutex<HashMap<Uuid, ActiveEdit>>>,
}

impl EditManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn insert(&self, edit: ActiveEdit) {
        self.active.lock().await.insert(edit.info.id, edit);
    }

    pub async fn set_state(
        &self,
        id: Uuid,
        state: EditState,
        code: Option<&'static str>,
    ) -> Option<EditInfo> {
        let mut guard = self.active.lock().await;
        let edit = guard.get_mut(&id)?;
        edit.info.state = state;
        edit.info.code = code.map(str::to_string);
        Some(edit.info.clone())
    }

    pub async fn list(&self) -> Vec<EditInfo> {
        self.active.lock().await.values().map(|e| e.info.clone()).collect()
    }

    /// Ответ на конфликт. `false` — такой правки нет.
    pub async fn resolve(&self, id: Uuid, overwrite: bool) -> bool {
        let tx = self.active.lock().await.get(&id).map(|e| e.resolve.clone());
        match tx {
            Some(tx) => tx.send(overwrite).await.is_ok(),
            None => false,
        }
    }

    /// Закончить правку: остановить слежение и убрать копию. `false` — её нет.
    pub async fn stop(&self, id: Uuid) -> bool {
        let Some(edit) = self.active.lock().await.remove(&id) else {
            return false;
        };
        edit.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Err(e) = std::fs::remove_dir_all(&edit.dir) {
            tracing::warn!(target: "file_edit", "не удалось убрать {}: {e}", edit.dir.display());
        }
        true
    }

    /// Закончить все правки сессии — она закрылась.
    pub async fn stop_session(&self, session_id: Uuid) {
        let ids: Vec<Uuid> = self
            .active
            .lock()
            .await
            .values()
            .filter(|e| e.info.session_id == session_id)
            .map(|e| e.info.id)
            .collect();
        for id in ids {
            self.stop(id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_device_name_gets_a_prefix_and_ordinary_names_do_not() {
        assert_eq!(safe_file_name("/srv/aux.c"), "_aux.c");
        assert_eq!(safe_file_name("/srv/NUL"), "_NUL");
        assert_eq!(safe_file_name("/etc/nginx.conf"), "nginx.conf");
        assert_eq!(safe_file_name("/srv/console.txt"), "console.txt");
    }

    fn stamp(size: u64, secs: u64) -> Stamp {
        Stamp {
            size,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
        }
    }

    /// Сохранение отправляется только когда копия перестала меняться.
    #[test]
    fn upload_waits_until_the_file_stops_changing() {
        let t0 = Instant::now();
        let mut w = SaveWatch::new(stamp(10, 1), t0);

        // Ничего не менялось — ничего не отправляем.
        assert!(!w.poll(t0 + Duration::from_secs(5), stamp(10, 1)));

        // Сохранили: пока файл только что изменился, ждём.
        assert!(!w.poll(t0 + Duration::from_secs(6), stamp(12, 2)));
        assert!(!w.poll(t0 + Duration::from_millis(6500), stamp(12, 2)));
        // Прошло достаточно без изменений — пора.
        assert!(w.poll(t0 + Duration::from_millis(6000) + STABLE_FOR, stamp(12, 2)));

        w.mark_sent(stamp(12, 2));
        assert!(!w.poll(t0 + Duration::from_secs(60), stamp(12, 2)));
    }

    /// Запись частями не отправляется на полпути.
    #[test]
    fn a_save_in_several_writes_is_sent_once_at_the_end() {
        let t0 = Instant::now();
        let mut w = SaveWatch::new(stamp(10, 1), t0);
        assert!(!w.poll(t0 + Duration::from_secs(1), stamp(50, 2)));
        // Файл снова изменился — отсчёт начался заново.
        assert!(!w.poll(t0 + Duration::from_secs(2), stamp(90, 3)));
        assert!(!w.poll(t0 + Duration::from_millis(2500), stamp(90, 3)));
        assert!(w.poll(t0 + Duration::from_secs(2) + STABLE_FOR, stamp(90, 3)));
    }

    #[test]
    fn remote_change_is_noticed_by_size_or_date() {
        let base = RemoteStamp { size: 100, modified: Some(5) };
        assert!(!remote_changed(base, base));
        assert!(remote_changed(base, RemoteStamp { size: 101, modified: Some(5) }));
        assert!(remote_changed(base, RemoteStamp { size: 100, modified: Some(6) }));
    }

    /// Окно различает состояния по этим словам: отказ и остановка — не то же,
    /// что ошибка, после которой слежение продолжается.
    #[test]
    fn states_and_codes_are_spelled_as_the_screen_expects() {
        let spelled = |s: EditState| serde_json::to_value(s).unwrap();
        assert_eq!(spelled(EditState::Error), "error");
        assert_eq!(spelled(EditState::Declined), "declined");
        assert_eq!(spelled(EditState::Stopped), "stopped");
        let info = EditInfo {
            id: uuid::Uuid::nil(),
            session_id: uuid::Uuid::nil(),
            remote_path: "/x".into(),
            local_path: "/y".into(),
            state: EditState::Conflict,
            code: Some(crate::errors::codes::EDIT_REMOTE_CHANGED.to_string()),
        };
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["code"], "errors.editRemoteChanged");
        assert!(json.get("message").is_none());
    }

    #[test]
    fn local_copy_name_is_safe_and_keeps_the_extension() {
        assert_eq!(safe_file_name("/etc/nginx/nginx.conf"), "nginx.conf");
        assert_eq!(safe_file_name("/srv/.env"), ".env");
        assert_eq!(safe_file_name("/srv/a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(safe_file_name("/srv/.."), "file");
        assert_eq!(safe_file_name("/srv/"), "file");
        assert_eq!(safe_file_name("/srv/x\\y.sh"), "x_y.sh");
    }

    /// Файл, который система выполнила бы по открытию, получает `.txt`
    /// (ревью 2026-12-04, E1). Регистр и хвостовые точки не спасают.
    #[test]
    fn a_file_that_would_run_when_opened_gets_a_txt_suffix() {
        assert_eq!(safe_file_name("/srv/deploy.js"), "deploy.js.txt");
        assert_eq!(safe_file_name("/srv/RUN.BAT"), "RUN.BAT.txt");
        assert_eq!(safe_file_name("/srv/x.vbs. . "), "x.vbs.txt");
        assert_eq!(safe_file_name("/srv/start.command"), "start.command.txt");
        assert_eq!(safe_file_name("/home/u/app.desktop"), "app.desktop.txt");
        // Обычные файлы конфигурации и скрипты сервера не трогаем.
        assert_eq!(safe_file_name("/etc/nginx/nginx.conf"), "nginx.conf");
        assert_eq!(safe_file_name("/srv/deploy.sh"), "deploy.sh");
        assert_eq!(safe_file_name("/srv/Makefile"), "Makefile");
    }
}
