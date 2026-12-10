//! Подготовка файлов сервера к перетаскиванию в системный файловый менеджер
//! (#124).
//!
//! Системе перетаскивания нужен файл, который уже лежит на диске: «обещать»
//! его и докачать в момент броска GTK не умеет. Поэтому сначала файлы
//! скачиваются во временную копию, и только готовые можно тащить.
//!
//! Правила (ревью 2026-12-04, D1 и E1): имя задаёт сервер, а значит
//! - копия лежит **только** в своём каталоге приложения (`0700`), не в
//!   «Загрузках», куда может писать кто угодно;
//! - файл создаётся заново (`create_new`): по подложенной ссылке не пойти;
//! - права `0600`, без права на исполнение;
//! - имя очищается (`copy_name`): мягче, чем у копии для редактора — мы файл не
//!   открываем, а отдаём человеку, поэтому `setup.exe` остаётся `setup.exe`;
//!   `.txt` получает только то, что срабатывает само или от одного щелчка;
//! - копия помечается «из интернета» (`download_mark`: Zone.Identifier на
//!   Windows, карантин на macOS), и система спросит перед запуском;
//! - из интерфейса пути на диске не принимаются вовсе: тащить можно только то,
//!   что подготовила эта подготовка.

pub mod system;

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Событие для интерфейса: ход подготовки.
pub const EVENT: &str = "files:drag";
/// Событие: системное перетаскивание кончилось.
pub const END_EVENT: &str = "files:drag-end";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DragEnd {
    pub id: Uuid,
    /// `false` — отменили или получатель не принял.
    pub dropped: bool,
}

/// Перетаскивают несколько файлов, а не каталог целиком: пределы защищают диск
/// от случайного выделения всего.
pub const MAX_FILES: usize = 100;
pub const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DragState {
    Preparing,
    /// Всё на диске, можно тащить.
    Ready,
    /// Не вышло; копии убраны.
    Failed,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DragInfo {
    pub id: Uuid,
    pub state: DragState,
    /// Имена копий — то, что увидит человек там, куда бросит.
    pub names: Vec<String>,
    pub transferred: u64,
    pub total: u64,
    /// Причина `Failed`: ключ локали `errors.*`.
    pub code: Option<String>,
}

/// Можно ли готовить такой набор.
pub fn check_limits(sizes: &[u64]) -> Result<u64, &'static str> {
    if sizes.is_empty() {
        return Err(crate::errors::codes::DRAG_NOTHING);
    }
    if sizes.len() > MAX_FILES {
        return Err(crate::errors::codes::DRAG_TOO_LARGE);
    }
    let total = sizes.iter().fold(0u64, |a, b| a.saturating_add(*b));
    if total > MAX_TOTAL_BYTES {
        return Err(crate::errors::codes::DRAG_TOO_LARGE);
    }
    Ok(total)
}

/// Расширения, которые действуют без вопроса: значок на рабочем столе Linux,
/// ярлыки и «библиотеки» Windows, что срабатывают при показе папки или щелчке,
/// запускаемые ссылки и сценарии macOS. Им дописывается `.txt`.
const ACTS_ON_ITS_OWN: &str = "\
    desktop lnk url scf library-ms search-ms searchconnector-ms settingcontent-ms \
    appref-ms application theme website webloc inetloc fileloc command terminal tool";

/// Эти действуют именем целиком, а не расширением.
const ACTS_BY_NAME: [&str; 2] = ["desktop.ini", "autorun.inf"];

/// Имена устройств Windows: `nul.txt` там — не файл.
fn is_reserved_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        other => {
            other.len() == 4
                && (other.starts_with("COM") || other.starts_with("LPT"))
                && matches!(other.as_bytes()[3], b'1'..=b'9')
        }
    }
}

/// Сколько байт имени оставляем: у файловых систем предел 255, а к имени ещё
/// могут дописаться `_`, ` (2)` и `.txt`.
const NAME_BYTES: usize = 230;

/// Имя копии из пути на сервере (ревью 2026-12-04, E1, для перетаскивания).
///
/// Невидимые и меняющие направление письма символы заменяются, как и
/// управляющие: `photo\u{202E}gpj.exe` в проводнике выглядел бы картинкой.
pub fn copy_name(remote_path: &str) -> String {
    let base = remote_path.rsplit('/').next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() || crate::agent::is_invisible(c) => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == ' ' || c == '.');
    let mut name = if trimmed.is_empty() {
        "file".to_string()
    } else if cleaned.starts_with('.') {
        // Скрытые файлы остаются скрытыми.
        format!(".{trimmed}")
    } else {
        trimmed.to_string()
    };

    // Слишком длинное имя обрезаем, сохраняя расширение.
    if name.len() > NAME_BYTES {
        let ext = match name.rfind('.') {
            Some(i) if i > 0 && name.len() - i <= 32 => name[i..].to_string(),
            _ => String::new(),
        };
        let mut cut = NAME_BYTES - ext.len();
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        name = format!("{}{ext}", &name[..cut]);
    }

    if is_reserved_on_windows(&name) {
        name = format!("_{name}");
    }
    let lower = name.to_lowercase();
    let acts = ACTS_BY_NAME.contains(&lower.as_str())
        || lower
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ACTS_ON_ITS_OWN.split_whitespace().any(|known| known == ext));
    if acts {
        name.push_str(".txt");
    }
    name
}

/// Имена копий в одном каталоге: очищенные и без повторов. Регистр не
/// различаем — на Windows и macOS `A.txt` и `a.txt` это один файл.
pub fn copy_names(remote_paths: &[String]) -> Vec<String> {
    let mut used: HashSet<String> = HashSet::new();
    remote_paths
        .iter()
        .map(|path| {
            let base = copy_name(path);
            let (stem, ext) = match base.rfind('.') {
                Some(i) if i > 0 => (&base[..i], &base[i..]),
                _ => (base.as_str(), ""),
            };
            let mut name = base.clone();
            let mut n = 2;
            while !used.insert(name.to_lowercase()) {
                name = format!("{stem} ({n}){ext}");
                n += 1;
            }
            name
        })
        .collect()
}

/// Каталог временных копий. Закрыт от других пользователей.
pub fn drag_root() -> Result<PathBuf, String> {
    let root = crate::paths::state_dir()
        .map_err(|e| format!("{e:#}"))?
        .join("drag");
    crate::paths::ensure_private_dir(&root).map_err(|e| format!("{e:#}"))?;
    Ok(root)
}

/// Убрать копии прошлого запуска.
pub fn clean_leftovers() {
    let Ok(root) = crate::paths::state_dir().map(|d| d.join("drag")) else {
        return;
    };
    if root.is_dir() {
        if let Err(e) = std::fs::remove_dir_all(&root) {
            tracing::warn!(target: "drag", "не удалось убрать {}: {e}", root.display());
        }
    }
}

/// Одна подготовка.
pub struct Prepared {
    pub info: DragInfo,
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub struct DragManager {
    active: Arc<Mutex<HashMap<Uuid, Prepared>>>,
}

impl DragManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn insert(&self, prepared: Prepared) {
        self.active.lock().await.insert(prepared.info.id, prepared);
    }

    /// Обновить состояние; `None` — подготовку уже отменили.
    pub async fn update(
        &self,
        id: Uuid,
        change: impl FnOnce(&mut DragInfo),
    ) -> Option<DragInfo> {
        let mut guard = self.active.lock().await;
        let prepared = guard.get_mut(&id)?;
        change(&mut prepared.info);
        Some(prepared.info.clone())
    }

    /// Файлы, которые можно тащить: только у готовой подготовки.
    pub async fn ready_files(&self, id: Uuid) -> Option<Vec<PathBuf>> {
        let guard = self.active.lock().await;
        let prepared = guard.get(&id)?;
        (prepared.info.state == DragState::Ready).then(|| prepared.files.clone())
    }

    /// Отменить и убрать копии. `false` — такой подготовки нет.
    pub async fn discard(&self, id: Uuid) -> bool {
        let Some(prepared) = self.active.lock().await.remove(&id) else {
            return false;
        };
        prepared.cancel.store(true, Ordering::SeqCst);
        if let Err(e) = std::fs::remove_dir_all(&prepared.dir) {
            tracing::warn!(target: "drag", "не удалось убрать {}: {e}", prepared.dir.display());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_and_never_collide() {
        let paths: Vec<String> = ["/a/report.txt", "/b/report.txt", "/c/Report.TXT", "/d/x\ny", "/e/.."]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            copy_names(&paths),
            vec!["report.txt", "report (2).txt", "Report (3).TXT", "x_y", "file"]
        );
    }

    /// Перевод строки в имени не должен попасть в список перетаскиваемых URI, а
    /// то, что действует само, не приезжает под своим расширением.
    #[test]
    fn a_hostile_name_is_defused() {
        for (from, to) in [
            ("/x/evil\n.desktop", "evil_.desktop.txt"),
            ("/x/Shortcut.LNK", "Shortcut.LNK.txt"),
            ("/x/a.searchConnector-ms", "a.searchConnector-ms.txt"),
            ("/x/Desktop.ini", "Desktop.ini.txt"),
            ("/x/AUTORUN.INF", "AUTORUN.INF.txt"),
            ("/x/photo\u{202E}gpj.exe", "photo_gpj.exe"),
            ("/x/a\u{200B}b", "a_b"),
            ("/x/nul", "_nul"),
            ("/x/CON.txt", "_CON.txt"),
            ("/x/com7.log", "_com7.log"),
        ] {
            assert_eq!(copy_name(from), to, "{from:?}");
        }
    }

    /// Скачанное остаётся тем, что человек просил: программы не переименовываются.
    #[test]
    fn programs_keep_their_names() {
        for name in ["setup.exe", "app.AppImage", "pkg.deb", "deploy.js", "run.bat", ".env", "console.log", "com10"] {
            assert_eq!(copy_name(&format!("/srv/{name}")), name);
        }
    }

    #[test]
    fn a_very_long_name_is_cut_but_keeps_its_extension() {
        let long = format!("/srv/{}.tar", "я".repeat(200));
        let name = copy_name(&long);
        assert!(name.len() <= NAME_BYTES, "{}", name.len());
        assert!(name.ends_with(".tar"));
    }

    #[test]
    fn limits_protect_the_disk() {
        assert!(check_limits(&[]).is_err());
        assert_eq!(check_limits(&[1, 2, 3]), Ok(6));
        assert!(check_limits(&vec![0; MAX_FILES + 1]).is_err());
        assert!(check_limits(&[MAX_TOTAL_BYTES, 1]).is_err());
        assert!(check_limits(&[u64::MAX, u64::MAX]).is_err(), "переполнение");
    }

    #[tokio::test]
    async fn only_a_ready_preparation_can_be_dragged_and_discard_removes_the_copies() {
        let manager = DragManager::new();
        let dir = std::env::temp_dir().join(format!("darwaza-drag-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), b"x").unwrap();
        let id = Uuid::new_v4();
        manager
            .insert(Prepared {
                info: DragInfo {
                    id,
                    state: DragState::Preparing,
                    names: vec!["a".into()],
                    transferred: 0,
                    total: 1,
                    code: None,
                },
                dir: dir.clone(),
                files: vec![dir.join("a")],
                cancel: Arc::new(AtomicBool::new(false)),
            })
            .await;
        assert_eq!(manager.ready_files(id).await, None, "ещё не скачано");
        manager.update(id, |i| i.state = DragState::Ready).await;
        assert_eq!(manager.ready_files(id).await, Some(vec![dir.join("a")]));

        assert!(manager.discard(id).await);
        assert!(!dir.exists());
        assert_eq!(manager.ready_files(id).await, None);
        assert!(!manager.discard(id).await);
    }
}
