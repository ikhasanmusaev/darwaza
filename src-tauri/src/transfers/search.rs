//! Рекурсивный поиск файлов по именам в подпапках (продолжение #266).
//!
//! Обход идёт по `TreeFs`: на сервере это SFTP-чтение папок, а не `find` —
//! никаких команд на чужой машине. Ссылки на папки не обходятся (в дереве они
//! `Other`), ошибка одной папки не прерывает поиск, а считается в `skipped`.
//! У поиска есть пределы: глубина, число результатов, число просмотренных
//! записей и время. Упёрлись — отдаём найденное и говорим, в какой предел.

use super::tree::{NodeKind, TreeFs};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Верхние границы, выше которых окно просить не может.
pub const MAX_DEPTH: u32 = 12;
pub const MAX_RESULTS: usize = 500;
pub const MAX_SCANNED: u64 = 50_000;
pub const MAX_TIMEOUT_SECS: u64 = 30;
/// Прогресс и пачки — не чаще.
const EMIT_EVERY: Duration = Duration::from_millis(200);
/// Пачка уходит сразу, как набралось столько.
const BATCH: usize = 50;

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub include_hidden: bool,
    pub max_depth: u32,
    pub max_results: usize,
    pub max_scanned: u64,
    pub timeout_secs: u64,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            include_hidden: false,
            max_depth: MAX_DEPTH,
            max_results: MAX_RESULTS,
            max_scanned: MAX_SCANNED,
            timeout_secs: MAX_TIMEOUT_SECS,
        }
    }
}

/// Пределы, приведённые к допустимым: окно просит меньше — пожалуйста,
/// больше — получает максимум; ноль значит «по умолчанию».
#[derive(Debug, Clone)]
pub struct Limits {
    pub depth: u32,
    pub results: usize,
    pub scanned: u64,
    pub timeout: Duration,
}

impl SearchOptions {
    pub fn limits(&self) -> Limits {
        let pick = |asked: u64, max: u64| if asked == 0 { max } else { asked.min(max) };
        Limits {
            depth: pick(self.max_depth as u64, MAX_DEPTH as u64) as u32,
            results: pick(self.max_results as u64, MAX_RESULTS as u64) as usize,
            scanned: pick(self.max_scanned, MAX_SCANNED),
            timeout: Duration::from_secs(pick(self.timeout_secs, MAX_TIMEOUT_SECS)),
        }
    }
}

/// Найденная запись.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub path: String,
    pub name: String,
    /// `file`, `dir` или `other`.
    pub kind: &'static str,
    pub size: u64,
}

/// Событие `files://search`. Одна форма на все случаи: пачка найденного,
/// прогресс или итог (`done`).
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchEvent {
    pub op_id: String,
    pub found: Vec<Found>,
    pub scanned: u64,
    pub skipped: u64,
    pub done: bool,
    /// `results`, `scanned`, `depth`, `timeout` или `null`.
    pub truncated: Option<&'static str>,
    /// Код ошибки, если поиск не удался целиком.
    pub error: Option<String>,
    /// Остановлен человеком.
    pub cancelled: bool,
}

fn matches(name: &str, query: &str, case_sensitive: bool) -> bool {
    match case_sensitive {
        true => name.contains(query),
        false => name.to_lowercase().contains(&query.to_lowercase()),
    }
}

/// Обойти `root` и отдавать события в `sink`. Возвращает итоговое событие
/// (оно же уже отдано в `sink`).
pub async fn run_search(
    fs: &dyn TreeFs,
    op_id: &str,
    root: &str,
    query: &str,
    options: &SearchOptions,
    cancel: &AtomicBool,
    sink: &mut (dyn FnMut(SearchEvent) + Send),
) -> SearchEvent {
    let limits = options.limits();
    let started = Instant::now();
    let deadline = started + limits.timeout;
    let mut event = SearchEvent {
        op_id: op_id.to_string(),
        ..Default::default()
    };
    let mut batch: Vec<Found> = Vec::new();
    let mut found_total = 0usize;
    let mut truncated: Option<&'static str> = None;
    let mut cancelled = false;
    let mut last_emit = Instant::now();
    let mut error: Option<String> = None;

    // Стек (папка, глубина). Корень — глубина 0, его подпапки — 1.
    let mut stack: Vec<(String, u32)> = vec![(root.to_string(), 0)];
    'walk: while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if Instant::now() >= deadline {
            truncated.get_or_insert("timeout");
            break;
        }
        let listed = tokio::time::timeout_at(deadline.into(), fs.list(&dir)).await;
        let nodes = match listed {
            Err(_) => {
                truncated.get_or_insert("timeout");
                break;
            }
            Ok(Err(e)) => {
                if depth == 0 {
                    // Не открылся сам корень: искать нечего.
                    error = Some(crate::errors::opaque("search", e));
                    break;
                }
                event.skipped += 1;
                continue;
            }
            Ok(Ok(nodes)) => nodes,
        };

        for node in nodes {
            if event.scanned >= limits.scanned {
                truncated.get_or_insert("scanned");
                break 'walk;
            }
            event.scanned += 1;
            if !options.include_hidden && node.name.starts_with('.') {
                continue;
            }
            let path = fs.join(&dir, &node.name);
            if matches(&node.name, query, options.case_sensitive) {
                if found_total >= limits.results {
                    truncated.get_or_insert("results");
                    break 'walk;
                }
                found_total += 1;
                batch.push(Found {
                    path: path.clone(),
                    name: node.name.clone(),
                    kind: match node.kind {
                        NodeKind::Dir => "dir",
                        NodeKind::File => "file",
                        NodeKind::Other => "other",
                    },
                    size: node.size,
                });
            }
            if node.kind == NodeKind::Dir {
                match depth < limits.depth {
                    true => stack.push((path, depth + 1)),
                    false => {
                        truncated.get_or_insert("depth");
                    }
                }
            }
        }

        if batch.len() >= BATCH || (last_emit.elapsed() >= EMIT_EVERY && !batch.is_empty()) {
            let mut progress = event.clone();
            progress.found = std::mem::take(&mut batch);
            sink(progress);
            last_emit = Instant::now();
        } else if last_emit.elapsed() >= EMIT_EVERY {
            sink(event.clone());
            last_emit = Instant::now();
        }
    }

    event.found = batch;
    event.done = true;
    event.truncated = truncated;
    event.error = error;
    event.cancelled = cancelled;
    sink(event.clone());
    event
}

// ── Отмена ───────────────────────────────────────────────────────────────

fn registry() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Завести флаг отмены для поиска. Тот же `opId` второй раз — прежний
/// останавливается: окно запустило новый поиск вместо старого.
pub fn register(op_id: &str) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    if let Some(old) = registry()
        .lock()
        .expect("реестр поисков")
        .insert(op_id.to_string(), flag.clone())
    {
        old.store(true, Ordering::Relaxed);
    }
    flag
}

/// Остановить поиск. `false` — такого нет (уже закончился).
pub fn cancel(op_id: &str) -> bool {
    match registry().lock().expect("реестр поисков").get(op_id) {
        Some(flag) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// Убрать из реестра, если там всё ещё наш флаг.
pub fn finish(op_id: &str, flag: &Arc<AtomicBool>) {
    let mut map = registry().lock().expect("реестр поисков");
    if map.get(op_id).is_some_and(|f| Arc::ptr_eq(f, flag)) {
        map.remove(op_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfers::tree::Node;
    use async_trait::async_trait;
    use tokio::io::{AsyncRead, AsyncWrite};

    /// Дерево в памяти: папка → записи или ошибка чтения.
    struct Fake(HashMap<String, Result<Vec<Node>, String>>);

    fn n(name: &str, kind: NodeKind) -> Node {
        Node {
            name: name.into(),
            kind,
            size: 7,
        }
    }

    #[async_trait]
    impl TreeFs for Fake {
        fn join(&self, dir: &str, name: &str) -> String {
            format!("{}/{}", dir.trim_end_matches('/'), name)
        }
        async fn kind_of(&self, _: &str) -> Result<Option<(NodeKind, u64)>, String> {
            Err("не нужно".into())
        }
        async fn list(&self, dir: &str) -> Result<Vec<Node>, String> {
            self.0.get(dir).cloned().unwrap_or(Ok(vec![]))
        }
        async fn mkdir(&self, _: &str) -> Result<(), String> {
            Err("не нужно".into())
        }
        async fn open_read(&self, _: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
            Err("не нужно".into())
        }
        async fn create_write(
            &self,
            _: &str,
        ) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> {
            Err("не нужно".into())
        }
        async fn remove_file(&self, _: &str) -> Result<(), String> {
            Err("не нужно".into())
        }
        async fn remove_dir(&self, _: &str) -> Result<(), String> {
            Err("не нужно".into())
        }
        async fn replace_with(&self, _: &str, _: &str) -> Result<(), String> {
            Err("не нужно".into())
        }
    }

    fn tree() -> Fake {
        let mut m = HashMap::new();
        m.insert(
            "/r".to_string(),
            Ok(vec![
                n("Report.txt", NodeKind::File),
                n("docs", NodeKind::Dir),
                n(".hidden", NodeKind::Dir),
                n("link-to-dir", NodeKind::Other),
                n("broken", NodeKind::Dir),
            ]),
        );
        m.insert(
            "/r/docs".to_string(),
            Ok(vec![
                n("annual report.pdf", NodeKind::File),
                n("deep", NodeKind::Dir),
            ]),
        );
        m.insert(
            "/r/docs/deep".to_string(),
            Ok(vec![n("report-final.md", NodeKind::File)]),
        );
        m.insert(
            "/r/.hidden".to_string(),
            Ok(vec![n("report-secret", NodeKind::File)]),
        );
        m.insert("/r/broken".to_string(), Err("нет доступа".into()));
        Fake(m)
    }

    async fn search(
        fs: &Fake,
        query: &str,
        options: SearchOptions,
    ) -> (SearchEvent, Vec<SearchEvent>) {
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let done = run_search(fs, "op", "/r", query, &options, &cancel, &mut |e| {
            events.push(e)
        })
        .await;
        (done, events)
    }

    fn all_found(events: &[SearchEvent]) -> Vec<String> {
        let mut paths: Vec<String> = events
            .iter()
            .flat_map(|e| e.found.iter().map(|f| f.path.clone()))
            .collect();
        paths.sort();
        paths
    }

    #[tokio::test]
    async fn finds_in_subfolders_ignoring_case_and_hidden() {
        let (done, events) = search(&tree(), "REPORT", SearchOptions::default()).await;
        assert_eq!(
            all_found(&events),
            [
                "/r/Report.txt",
                "/r/docs/annual report.pdf",
                "/r/docs/deep/report-final.md"
            ]
        );
        assert!(done.done && done.truncated.is_none() && done.error.is_none());
        // Ошибка одной папки — пропуск, не отказ.
        assert_eq!(done.skipped, 1);
        // Ссылка на папку не обходится (в дереве она Other): внутри ничего не искали.
        assert_eq!(events.iter().filter(|e| e.done).count(), 1);
    }

    #[tokio::test]
    async fn hidden_and_case_options_are_honoured() {
        let opts = SearchOptions {
            include_hidden: true,
            case_sensitive: true,
            ..Default::default()
        };
        let (_, events) = search(&tree(), "report", opts).await;
        assert_eq!(
            all_found(&events),
            [
                "/r/.hidden/report-secret",
                "/r/docs/annual report.pdf",
                "/r/docs/deep/report-final.md"
            ]
        );
    }

    #[tokio::test]
    async fn depth_limit_is_reported() {
        let opts = SearchOptions {
            max_depth: 1,
            ..Default::default()
        };
        let (done, events) = search(&tree(), "report", opts).await;
        assert_eq!(
            all_found(&events),
            ["/r/Report.txt", "/r/docs/annual report.pdf"]
        );
        assert_eq!(done.truncated, Some("depth"));
    }

    #[tokio::test]
    async fn result_and_scan_limits_are_reported() {
        let opts = SearchOptions {
            max_results: 1,
            ..Default::default()
        };
        let (done, events) = search(&tree(), "report", opts).await;
        assert_eq!(all_found(&events).len(), 1);
        assert_eq!(done.truncated, Some("results"));

        let opts = SearchOptions {
            max_scanned: 2,
            ..Default::default()
        };
        let (done, _) = search(&tree(), "report", opts).await;
        assert_eq!(done.truncated, Some("scanned"));
        assert_eq!(done.scanned, 2);
    }

    #[tokio::test]
    async fn a_cancelled_search_says_so() {
        let cancel = AtomicBool::new(true);
        let mut events = Vec::new();
        let done = run_search(
            &tree(),
            "op",
            "/r",
            "x",
            &SearchOptions::default(),
            &cancel,
            &mut |e| events.push(e),
        )
        .await;
        assert!(done.done && done.cancelled);
    }

    #[tokio::test]
    async fn an_unreadable_root_is_an_error() {
        let fs = Fake(HashMap::from([("/r".to_string(), Err("нет".to_string()))]));
        let (done, _) = search(&fs, "x", SearchOptions::default()).await;
        assert!(done.error.is_some());
    }

    #[test]
    fn limits_are_clamped_and_zero_means_default() {
        let big = SearchOptions {
            max_depth: 99,
            max_results: 99_999,
            max_scanned: u64::MAX,
            timeout_secs: 999,
            ..Default::default()
        };
        let l = big.limits();
        assert_eq!((l.depth, l.results, l.scanned), (12, 500, 50_000));
        assert_eq!(l.timeout, Duration::from_secs(30));
        let zero = SearchOptions {
            max_depth: 0,
            max_results: 0,
            max_scanned: 0,
            timeout_secs: 0,
            ..Default::default()
        };
        assert_eq!(zero.limits().results, 500);
        let small = SearchOptions {
            max_depth: 3,
            ..Default::default()
        };
        assert_eq!(small.limits().depth, 3);
    }

    #[test]
    fn a_second_search_with_the_same_id_stops_the_first() {
        let first = register("same");
        let second = register("same");
        assert!(first.load(Ordering::Relaxed));
        assert!(!second.load(Ordering::Relaxed));
        assert!(cancel("same"));
        assert!(second.load(Ordering::Relaxed));
        finish("same", &second);
        assert!(!cancel("same"));
    }
}
