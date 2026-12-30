//! Фоновые передачи файлов с прогрессом и отменой (#124).
//!
//! Раньше загрузка и скачивание были синхронными: команда возвращалась только
//! по завершении, и на большом файле UI просто ждал молча. Для перетаскивания
//! это не годится — жест заканчивается сразу, а передача идёт дальше и должна
//! быть видимой.
//!
//! Поэтому передача запускается фоновой задачей, отдаёт `id` немедленно и
//! шлёт события прогресса. Отмена — через флаг, который задача проверяет
//! на каждом куске.

pub mod resume;
pub mod search;
pub mod tree;
pub mod upload_resume;

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferKind {
    Upload,
    Download,
    /// Между двумя серверами, потоком через приложение.
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TransferStatus {
    Running,
    Done,
    Failed,
    Cancelled,
}

/// Событие прогресса, уходящее в UI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub id: Uuid,
    pub kind: TransferKind,
    /// Имя файла — его и показывает панель передач.
    pub name: String,
    pub transferred: u64,
    /// Полный размер, если известен. У некоторых источников его нет.
    pub total: Option<u64>,
    pub status: TransferStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Куда легло — чтобы UI мог показать путь после скачивания.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    /// Файл внутри папки, на котором остановилась передача, или тот, что
    /// копируется сейчас.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_path: Option<String>,
}

struct TransferHandle {
    cancel: Arc<AtomicBool>,
    /// Сколько передано и всего. `None` — это не передача, а другая долгая
    /// операция с отменой (удаление папки).
    progress: Option<(u64, Option<u64>)>,
}

/// Реестр активных передач.
#[derive(Clone, Default)]
pub struct TransferManager {
    active: Arc<Mutex<HashMap<Uuid, TransferHandle>>>,
    /// Имена, занятые идущими передачами: итоговый файл появляется только в
    /// конце, и на диске или сервере до тех пор не видно, что имя уже выбрано.
    names: Arc<std::sync::Mutex<HashSet<String>>>,
}

/// Имя, занятое передачей. Освобождается само, чем бы она ни кончилась.
#[derive(Debug)]
pub struct NameClaim {
    names: Arc<std::sync::Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for NameClaim {
    fn drop(&mut self) {
        self.names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

impl TransferManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Зарегистрировать передачу, получив флаг отмены для её задачи.
    pub async fn register(&self, id: Uuid) -> Arc<AtomicBool> {
        self.insert(id, Some((0, None))).await
    }

    /// Занять имя за передачей. `None` — оно уже за другой идущей передачей.
    pub fn claim(&self, key: String) -> Option<NameClaim> {
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        names.insert(key.clone()).then(|| NameClaim {
            names: self.names.clone(),
            key,
        })
    }

    /// Долгая операция с той же отменой, но не передача: удаление папки.
    pub async fn register_other(&self, id: Uuid) -> Arc<AtomicBool> {
        self.insert(id, None).await
    }

    async fn insert(&self, id: Uuid, progress: Option<(u64, Option<u64>)>) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.active.lock().await.insert(
            id,
            TransferHandle {
                cancel: cancel.clone(),
                progress,
            },
        );
        cancel
    }

    /// Запомнить, докуда дошла передача. Реестр занят — пропускаем: следующее
    /// событие через доли секунды.
    pub fn note_progress(&self, id: Uuid, transferred: u64, total: Option<u64>) {
        if let Ok(mut active) = self.active.try_lock() {
            if let Some(p) = active.get_mut(&id).and_then(|h| h.progress.as_mut()) {
                *p = (transferred, total);
            }
        }
    }

    /// Сколько передач идёт и общий процент. Процента нет, если размер хотя бы
    /// одной неизвестен.
    pub async fn running(&self) -> (usize, Option<u8>) {
        let active = self.active.lock().await;
        let all: Vec<_> = active.values().filter_map(|h| h.progress).collect();
        // Размер называет сервер: сумма не должна переполниться от выдуманного.
        let total = all
            .iter()
            .try_fold(0u64, |sum, (_, total)| total.map(|t| sum.saturating_add(t)));
        let done = all.iter().fold(0u64, |sum, (done, _)| sum.saturating_add(*done));
        let percent = total
            .filter(|t| *t > 0)
            .map(|t| (u128::from(done) * 100 / u128::from(t)).min(100) as u8);
        (all.len(), percent)
    }

    pub async fn finish(&self, id: Uuid) {
        self.active.lock().await.remove(&id);
    }

    /// Попросить передачу остановиться. `false` — такой передачи уже нет.
    pub async fn cancel(&self, id: Uuid) -> bool {
        match self.active.lock().await.get(&id) {
            Some(handle) => {
                handle.cancel.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    pub async fn cancel_all(&self) {
        for handle in self.active.lock().await.values() {
            handle.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Как часто слать прогресс.
///
/// На чанк по 32 КиБ файл в 500 МБ дал бы шестнадцать тысяч событий — WebView
/// захлебнётся, а пользователь всё равно не различит. Шлём по времени.
pub const PROGRESS_INTERVAL_MS: u128 = 120;

/// Нужно ли слать событие: прошёл интервал или передача завершилась.
pub fn should_emit(elapsed_ms: u128, finished: bool) -> bool {
    finished || elapsed_ms >= PROGRESS_INTERVAL_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn running_counts_transfers_only_and_sums_their_progress() {
        let manager = TransferManager::new();
        assert_eq!(manager.running().await, (0, None));

        let (a, b, removal) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        manager.register(a).await;
        manager.register(b).await;
        // Удаление папки — не передача.
        manager.register_other(removal).await;
        manager.note_progress(removal, 5, Some(10));
        manager.note_progress(a, 50, Some(100));
        // Размер второй неизвестен: процент был бы выдумкой.
        assert_eq!(manager.running().await, (2, None));

        manager.note_progress(b, 25, Some(200));
        assert_eq!(manager.running().await, (2, Some(25)));

        manager.finish(a).await;
        assert_eq!(manager.running().await, (1, Some(12)));
    }

    #[test]
    fn a_claimed_name_is_free_again_once_the_transfer_is_over() {
        let manager = TransferManager::new();
        let first = manager.claim("a".into()).expect("имя свободно");
        assert!(manager.clone().claim("a".into()).is_none(), "занято у всех копий реестра");
        assert!(manager.claim("b".into()).is_some());
        drop(first);
        assert!(manager.claim("a".into()).is_some());
    }

    #[tokio::test]
    async fn cancel_sets_the_flag_for_a_running_transfer() {
        let manager = TransferManager::new();
        let id = Uuid::new_v4();
        let flag = manager.register(id).await;

        assert!(!flag.load(Ordering::Relaxed));
        assert!(manager.cancel(id).await, "передача должна найтись");
        assert!(flag.load(Ordering::Relaxed), "флаг отмены должен встать");
    }

    #[tokio::test]
    async fn cancelling_unknown_transfer_reports_false() {
        let manager = TransferManager::new();
        assert!(!manager.cancel(Uuid::new_v4()).await);
    }

    #[tokio::test]
    async fn finished_transfer_can_no_longer_be_cancelled() {
        // Иначе отмена уже завершённой передачи выглядела бы успешной,
        // а UI показал бы «отменено» поверх готового файла.
        let manager = TransferManager::new();
        let id = Uuid::new_v4();
        manager.register(id).await;
        manager.finish(id).await;
        assert!(!manager.cancel(id).await);
    }

    #[test]
    fn progress_is_throttled_but_never_swallows_the_final_event() {
        assert!(!should_emit(10, false), "частые события давят WebView");
        assert!(should_emit(PROGRESS_INTERVAL_MS, false));
        assert!(
            should_emit(0, true),
            "завершение должно доехать независимо от таймера"
        );
    }
}
