//! Состояние сервера в окне (#320): проба по SSH, пока экран открыт.
//!
//! Опрос идёт только пока человек смотрит на экран: скрытых соединений с
//! серверами и сбора «на всякий случай» нет. Проба закрытая и читающая
//! (`metrics::probe`), агенту (MCP) эти команды не отданы.

use super::audit::{wait_connected, WaitFailed};
use crate::errors::codes;
use crate::metrics::history::{self, HistPoint};
use crate::metrics::probe::{self, Failure};
use crate::metrics::{self, Counters, Point, Sample};
use crate::ssh::session::{ExecLimit, SessionCmd, SessionStatus};
use crate::AppState;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

pub const METRICS_SAMPLE_EVENT: &str = "metrics://sample";
pub const METRICS_STATE_EVENT: &str = "metrics://state";

/// Точек в оперативном буфере: 30 минут при шаге 5 секунд.
const RING_MAX: usize = 360;
/// Срок одной пробы.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Подряд неудач до остановки.
const MAX_FAILURES: u8 = 3;
/// Сколько ждать конца цикла после сигнала остановки.
const STOP_WAIT: Duration = Duration::from_secs(15);

/// Запущенный опрос: задача и сигнал остановки (канал отмены цикла).
struct Watcher {
    handle: tauri::async_runtime::JoinHandle<()>,
    stop: watch::Sender<bool>,
    /// Своё соединение этого опроса. Хранится здесь, а не в общей карте по
    /// хосту: выход с экрана и быстрый возврат запускают второй опрос того же
    /// хоста, и общий ключ затёр бы след первого.
    own: OwnSession,
}

type OwnSession = Arc<Mutex<Option<Uuid>>>;

fn watchers() -> &'static Mutex<HashMap<i64, Watcher>> {
    static WATCHERS: OnceLock<Mutex<HashMap<i64, Watcher>>> = OnceLock::new();
    WATCHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn rings() -> &'static Mutex<HashMap<i64, VecDeque<Point>>> {
    static RINGS: OnceLock<Mutex<HashMap<i64, VecDeque<Point>>>> = OnceLock::new();
    RINGS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SampleEvent {
    host_id: i64,
    #[serde(flatten)]
    sample: Sample,
}

/// `connecting`, `running`, `stopped`, `error` (с кодом причины).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StateEvent {
    host_id: i64,
    state: &'static str,
    reason: Option<String>,
}

fn emit_state(app: &AppHandle, host_id: i64, state: &'static str, reason: Option<String>) {
    let event = StateEvent {
        host_id,
        state,
        reason,
    };
    if let Err(e) = app.emit(METRICS_STATE_EVENT, &event) {
        tracing::warn!(target: "metrics", "событие состояния не ушло: {e}");
    }
}

enum ProbeFail {
    Gone,
    Timeout,
    Refused,
}

async fn run_probe(app: &AppHandle, session: Uuid) -> Result<String, ProbeFail> {
    let state = app.state::<AppState>();
    let (tx, rx) = oneshot::channel();
    state
        .ssh
        .send_cmd(
            session,
            SessionCmd::Exec {
                command: probe::wrap(),
                limit: ExecLimit::Fail(PROBE_TIMEOUT),
                responder: tx,
            },
        )
        .await
        .map_err(|_| ProbeFail::Gone)?;
    match rx.await {
        Ok(Ok(result)) if result.truncated => Err(ProbeFail::Refused),
        Ok(Ok(result)) => Ok(result.stdout),
        Ok(Err(code)) if code == codes::SSH_COMMAND_TIMEOUT => Err(ProbeFail::Timeout),
        Ok(Err(_)) => Err(ProbeFail::Refused),
        Err(_) => Err(ProbeFail::Gone),
    }
}

/// Открытая вкладка этого хоста или своё соединение «только для файлов».
/// Второе значение — своё ли оно (его закрываем сами).
async fn acquire(
    app: &AppHandle,
    host_id: i64,
    own: &OwnSession,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(Uuid, bool), String> {
    let state = app.state::<AppState>();
    let existing = state
        .ssh
        .snapshot()
        .await
        .into_iter()
        .find(|s| s.host_id == host_id && matches!(s.status, SessionStatus::Connected));
    if let Some(s) = existing {
        return Ok((s.session_id, false));
    }
    let response =
        crate::commands::ssh::sftp_connect(app.state::<AppState>(), app.clone(), host_id, None).await?;
    // Номер записываем сразу: остановка во время подключения закроет это
    // соединение по следу, даже если цикл до этого места не доберётся.
    if let Ok(mut slot) = own.lock() {
        *slot = Some(response.session_id);
    }
    match wait_connected(app, response.session_id, cancel).await {
        Ok(()) => Ok((response.session_id, true)),
        Err(WaitFailed::Cancelled) => Err(codes::UNEXPECTED.to_string()),
        Err(WaitFailed::Failed(code)) => Err(code),
    }
}

async fn setting(app: &AppHandle, key: &str) -> Option<String> {
    let state = app.state::<AppState>();
    sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(key)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None)
}

fn push_ring(host_id: i64, point: &Point) {
    if let Ok(mut map) = rings().lock() {
        let ring = map.entry(host_id).or_default();
        if ring.len() >= RING_MAX {
            ring.pop_front();
        }
        ring.push_back(point.clone());
    }
}

/// Записать минуту истории и убрать устаревшее. Ошибки — в журнал, не наружу:
/// график живёт и без истории.
async fn flush_minute(app: &AppHandle, host_id: i64, minute_ts: i64, points: &[Point]) {
    if !history::enabled(setting(app, history::KEY_ENABLED).await.as_deref()) {
        return;
    }
    let Some(avg) = history::average(points, minute_ts) else {
        return;
    };
    let state = app.state::<AppState>();
    if let Err(e) = history::write(&state.db, host_id, &avg).await {
        tracing::warn!(target: "metrics", "история не записалась: {e}");
        return;
    }
    let days = history::retention_days(setting(app, history::KEY_RETENTION).await.as_deref());
    if let Err(e) = history::prune(&state.db, host_id, minute_ts - days * 86_400).await {
        tracing::warn!(target: "metrics", "история не почистилась: {e}");
    }
}

/// Всё, чего цикл опроса касается снаружи: соединение, пробы, события, история.
/// Своя граница нужна ради проверки (подделка в тестах): остановку во время
/// подключения иначе не воспроизвести без живого сервера.
trait Link: Sync {
    /// Открытая вкладка хоста или своё соединение; второе значение — своё ли.
    fn acquire<'a>(
        &'a self,
        cancel: &'a mut watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<(Uuid, bool), String>> + Send + 'a;
    fn probe(
        &self,
        session: Uuid,
    ) -> impl std::future::Future<Output = Result<String, ProbeFail>> + Send;
    /// Закрыть своё соединение (идемпотентно: второй вызов ничего не делает).
    fn close(&self) -> impl std::future::Future<Output = ()> + Send;
    fn state(&self, state: &'static str, reason: Option<String>);
    fn sample(&self, sample: Sample);
    /// Период опроса в секундах (читается на каждом шаге).
    fn interval(&self) -> impl std::future::Future<Output = u64> + Send;
    fn flush_minute<'a>(
        &'a self,
        minute_ts: i64,
        points: &'a [Point],
    ) -> impl std::future::Future<Output = ()> + Send + 'a;
}

/// Настоящая связь: окно приложения, SSH-сессии, база.
struct TauriLink {
    app: AppHandle,
    host_id: i64,
    own: OwnSession,
}

impl Link for TauriLink {
    async fn acquire(
        &self,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(Uuid, bool), String> {
        acquire(&self.app, self.host_id, &self.own, cancel).await
    }
    async fn probe(&self, session: Uuid) -> Result<String, ProbeFail> {
        run_probe(&self.app, session).await
    }
    async fn close(&self) {
        close_own(&self.app, &self.own).await;
    }
    fn state(&self, state: &'static str, reason: Option<String>) {
        emit_state(&self.app, self.host_id, state, reason);
    }
    fn sample(&self, sample: Sample) {
        let event = SampleEvent {
            host_id: self.host_id,
            sample,
        };
        if let Err(e) = self.app.emit(METRICS_SAMPLE_EVENT, &event) {
            tracing::warn!(target: "metrics", "событие не ушло: {e}");
        }
    }
    async fn interval(&self) -> u64 {
        history::interval_secs(setting(&self.app, history::KEY_INTERVAL).await.as_deref())
    }
    async fn flush_minute(&self, minute_ts: i64, points: &[Point]) {
        flush_minute(&self.app, self.host_id, minute_ts, points).await;
    }
}

/// Чем кончился цикл.
struct WatchEnd {
    /// Остановили (сигнал или пропавший отправитель), а не кончилось само.
    stopped: bool,
    /// Код причины, если кончилось само.
    reason: String,
}

async fn watch_loop(
    app: AppHandle,
    host_id: i64,
    own: OwnSession,
    mut never: watch::Receiver<bool>,
) {
    let link = TauriLink {
        app: app.clone(),
        host_id,
        own,
    };
    let end = run_watch(&link, host_id, &mut never).await;
    // Остановка человеком: запись из карты и событие «остановлено» — дело
    // `stop_watch`, он же ждёт этого конца.
    if end.stopped {
        return;
    }
    if let Ok(mut map) = watchers().lock() {
        map.remove(&host_id);
    }
    link.state("error", Some(end.reason));
}

async fn run_watch<L: Link>(
    link: &L,
    host_id: i64,
    never: &mut watch::Receiver<bool>,
) -> WatchEnd {
    link.state("connecting", None);
    let mut first = true;
    let mut session: Option<(Uuid, bool)> = None;
    let mut prev: Option<Counters> = None;
    let mut failures = 0u8;
    let mut ever_ok = false;
    let mut minute_ts = 0i64;
    let mut minute: Vec<Point> = Vec::new();

    // Остановили (сигнал или пропавший отправитель), а не кончилось само.
    let mut stopped = false;
    let reason: String = loop {
        // Период читается на каждом шаге: смена настройки действует сразу, без
        // повторного открытия экрана.
        let interval = link.interval().await;
        // Первая проба сразу: человек уже смотрит на экран.
        if !std::mem::take(&mut first) {
            let sender_gone = tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(interval)) => false,
                // Сигнал остановки прерывает ожидание; пропавший отправитель
                // тоже остановка, иначе цикл пошёл бы без пауз.
                changed = never.changed() => changed.is_err(),
            };
            if sender_gone {
                stopped = true;
                break String::new();
            }
        }
        if *never.borrow() {
            stopped = true;
            break String::new();
        }
        if session.is_none() {
            match link.acquire(never).await {
                Ok(found) => {
                    session = Some(found);
                    link.state("running", None);
                }
                Err(code) => break code,
            }
        }
        let Some((id, _)) = session else { continue };
        match link.probe(id).await {
            Ok(stdout) => match probe::parse(&stdout) {
                Ok(raw) => {
                    failures = 0;
                    ever_ok = true;
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let sample = metrics::build(&raw, prev.as_ref(), now_ms);
                    prev = Some(Counters::of(&raw, now_ms));
                    push_ring(host_id, &sample.point);
                    // Новая минута: прежняя уходит в историю усреднённой.
                    let this_minute = sample.point.ts.div_euclid(60) * 60;
                    if this_minute != minute_ts {
                        if !minute.is_empty() {
                            link.flush_minute(minute_ts, &minute).await;
                            minute.clear();
                        }
                        minute_ts = this_minute;
                    }
                    minute.push(sample.point.clone());
                    link.sample(sample);
                }
                Err(Failure::Unsupported) => break codes::METRICS_UNSUPPORTED.to_string(),
                // Нет метки в ответе: сценарий не запускался (подменённая
                // команда в `authorized_keys` запустилась бы заново трижды).
                Err(Failure::NoLabel) => break codes::METRICS_UNSUPPORTED.to_string(),
                // Повторы — только после первой удачной пробы; до неё
                // непонятный ответ — это «недоступно», а не «сеть мигнула».
                Err(Failure::Incomplete) if !ever_ok => {
                    break codes::METRICS_UNSUPPORTED.to_string()
                }
                Err(Failure::Incomplete) => failures += 1,
            },
            Err(ProbeFail::Gone) => {
                // Сессии нет: следующая проба откроет заново; счётчики не сравниваем.
                session = None;
                prev = None;
                failures += 1;
            }
            Err(ProbeFail::Timeout | ProbeFail::Refused) => failures += 1,
        }
        // До первой удачной пробы любой сбой — остановка: принудительная
        // команда, которая висит дольше срока, иначе запустилась бы трижды.
        if failures >= MAX_FAILURES || (failures > 0 && !ever_ok) {
            break codes::METRICS_FAILED.to_string();
        }
    };

    if !minute.is_empty() {
        link.flush_minute(minute_ts, &minute).await;
    }
    // Своё соединение после экрана никому не нужно.
    link.close().await;
    WatchEnd {
        stopped: stopped || *never.borrow(),
        reason,
    }
}

/// Окно открыло или закрыло экран «Состояние» хоста.
#[tauri::command]
pub async fn metrics_watch(app: AppHandle, host_id: i64, on: bool) -> Result<(), String> {
    if !on {
        stop_watch(&app, host_id).await;
        return Ok(());
    }
    let mut map = watchers()
        .lock()
        .map_err(|_| codes::UNEXPECTED.to_string())?;
    // Закончившийся сам опрос убирает себя из карты в конце `watch_loop`.
    if map.contains_key(&host_id) {
        return Ok(());
    }
    let (stop, cancel) = watch::channel(false);
    let own: OwnSession = Arc::default();
    let handle = tauri::async_runtime::spawn(watch_loop(app, host_id, own.clone(), cancel));
    map.insert(host_id, Watcher { handle, stop, own });
    Ok(())
}

async fn stop_watch(app: &AppHandle, host_id: i64) {
    let watcher = watchers().lock().ok().and_then(|mut m| m.remove(&host_id));
    if let Some(Watcher { mut handle, stop, own }) = watcher {
        // Сигналом, а не `abort()`: цикл, ждущий подключения, сам снимет
        // вопросы о ключе и закроет соединение (`wait_connected`).
        let _ = stop.send(true);
        // Ждём конца цикла. Не закончился за срок (проба по зависшей сети) —
        // прерываем, остаток закроет закрытие по следу ниже.
        if tokio::time::timeout(STOP_WAIT, &mut handle).await.is_err() {
            handle.abort();
        }
        close_own(app, &own).await;
        // Человек успел вернуться на экран и запустил новый опрос: «остановлено»
        // ему не нужно, он уже в «подключении».
        let restarted = watchers().lock().is_ok_and(|m| m.contains_key(&host_id));
        if !restarted {
            emit_state(app, host_id, "stopped", None);
        }
    }
}

/// Закрыть своё соединение этого опроса (и только его).
async fn close_own(app: &AppHandle, own: &OwnSession) {
    // Замок не держим через `.await`: сначала достаём номер.
    let id = own.lock().ok().and_then(|mut slot| slot.take());
    if let Some(id) = id {
        let _ = app
            .state::<AppState>()
            .ssh
            .send_cmd(id, SessionCmd::Disconnect)
            .await;
    }
}

/// Окно перезагружено: подписчиков нет, опрос без них только ходит по сети.
pub fn stop_all_metrics_watchers(app: AppHandle) {
    let all: Vec<Watcher> = match watchers().lock() {
        Ok(mut map) => map.drain().map(|(_, w)| w).collect(),
        Err(_) => Vec::new(),
    };
    // Сигнал каждому циклу, затем ждём концов; что не закрылось само, закрываем по следу.
    tauri::async_runtime::spawn(async move {
        for Watcher { mut handle, stop, own } in all {
            let _ = stop.send(true);
            if tokio::time::timeout(STOP_WAIT, &mut handle).await.is_err() {
                handle.abort();
            }
            close_own(&app, &own).await;
        }
    });
}

/// Последние точки из оперативного буфера (до 30 минут): экран открывается
/// сразу с графиком, а не с пустотой.
#[tauri::command]
pub async fn metrics_buffer(host_id: i64) -> Result<Vec<Point>, String> {
    let map = rings().lock().map_err(|_| codes::UNEXPECTED.to_string())?;
    Ok(map
        .get(&host_id)
        .map(|r| r.iter().cloned().collect())
        .unwrap_or_default())
}

/// История хоста за `range_secs` секунд (до срока хранения).
#[tauri::command]
pub async fn metrics_history(
    state: State<'_, AppState>,
    host_id: i64,
    range_secs: i64,
) -> Result<Vec<HistPoint>, String> {
    let now = chrono::Utc::now().timestamp();
    let max_days: i64 =
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
            .bind(history::KEY_RETENTION)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten()
            .map(|v| history::retention_days(Some(&v)))
            .unwrap_or(history::DEFAULT_RETENTION_DAYS);
    let range = range_secs.clamp(60, max_days * 86_400);
    history::read(&state.db, host_id, now - range, now)
        .await
        .map_err(|e| crate::errors::db_load("metrics", e))
}

/// Стереть историю хоста (и оперативный буфер).
#[tauri::command]
pub async fn metrics_clear(state: State<'_, AppState>, host_id: i64) -> Result<(), String> {
    if let Ok(mut map) = rings().lock() {
        map.remove(&host_id);
    }
    history::clear(&state.db, host_id)
        .await
        .map_err(|e| crate::errors::db_save("metrics", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::sync::Notify;

    /// Подделка связи: соединение «висит», пока не придёт сигнал остановки;
    /// проба — по сценарию. Считает вызовы.
    #[derive(Default)]
    struct Fake {
        /// `acquire` ждёт сигнала остановки (как `wait_connected`).
        hang_on_connect: bool,
        /// Проба ждёт `release_probe`.
        hang_on_probe: bool,
        probe_answer: Mutex<Option<Result<String, ProbeFail>>>,
        release_probe: Notify,
        entered_acquire: Notify,
        entered_probe: Notify,
        acquires: AtomicU32,
        probes: AtomicU32,
        closes: AtomicU32,
        states: Mutex<Vec<(&'static str, Option<String>)>>,
    }

    impl Link for Fake {
        async fn acquire(
            &self,
            cancel: &mut watch::Receiver<bool>,
        ) -> Result<(Uuid, bool), String> {
            self.acquires.fetch_add(1, Ordering::SeqCst);
            self.entered_acquire.notify_one();
            if self.hang_on_connect {
                while !*cancel.borrow() {
                    if cancel.changed().await.is_err() {
                        break;
                    }
                }
                return Err(codes::UNEXPECTED.to_string());
            }
            Ok((Uuid::nil(), true))
        }
        async fn probe(&self, _session: Uuid) -> Result<String, ProbeFail> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            self.entered_probe.notify_one();
            if self.hang_on_probe {
                self.release_probe.notified().await;
            }
            self.probe_answer
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Err(ProbeFail::Timeout))
        }
        async fn close(&self) {
            self.closes.fetch_add(1, Ordering::SeqCst);
        }
        fn state(&self, state: &'static str, reason: Option<String>) {
            self.states.lock().unwrap().push((state, reason));
        }
        fn sample(&self, _sample: Sample) {}
        async fn interval(&self) -> u64 {
            0
        }
        async fn flush_minute(&self, _minute_ts: i64, _points: &[Point]) {}
    }

    /// Запустить цикл на подделке; вернуть то, чем нужно управлять.
    fn start(
        fake: Fake,
    ) -> (
        Arc<Fake>,
        watch::Sender<bool>,
        tokio::task::JoinHandle<WatchEnd>,
    ) {
        let fake = Arc::new(fake);
        let (stop, mut cancel) = watch::channel(false);
        let link = fake.clone();
        let handle = tokio::spawn(async move { run_watch(&*link, 1, &mut cancel).await });
        (fake, stop, handle)
    }

    async fn finished(handle: tokio::task::JoinHandle<WatchEnd>) -> WatchEnd {
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("цикл не закончился после остановки")
            .expect("цикл упал")
    }

    #[tokio::test]
    async fn stop_during_connect_ends_the_loop_and_closes_once() {
        let (fake, stop, handle) = start(Fake {
            hang_on_connect: true,
            ..Fake::default()
        });
        fake.entered_acquire.notified().await;
        stop.send(true).unwrap();
        let end = finished(handle).await;
        assert!(end.stopped);
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
        assert_eq!(fake.probes.load(Ordering::SeqCst), 0, "пробы не было");
    }

    #[tokio::test]
    async fn stop_during_probe_ends_the_loop_and_closes_once() {
        let (fake, stop, handle) = start(Fake {
            hang_on_probe: true,
            ..Fake::default()
        });
        fake.entered_probe.notified().await;
        stop.send(true).unwrap();
        fake.release_probe.notify_one();
        let end = finished(handle).await;
        assert!(end.stopped, "остановка во время пробы — остановка, а не ошибка");
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
        assert_eq!(fake.probes.load(Ordering::SeqCst), 1, "второй пробы нет");
    }

    #[tokio::test]
    async fn a_restart_right_after_a_stop_gets_its_own_link() {
        // Первый опрос остановлен во время подключения; второй стартует сразу
        // и не задет закрытием первого: у каждого свои счётчики и свой «след».
        let (first, stop1, handle1) = start(Fake {
            hang_on_connect: true,
            ..Fake::default()
        });
        first.entered_acquire.notified().await;
        stop1.send(true).unwrap();
        let second_fake = Fake {
            hang_on_connect: true,
            ..Fake::default()
        };
        let (second, stop2, handle2) = start(second_fake);
        second.entered_acquire.notified().await;
        assert!(finished(handle1).await.stopped);
        assert_eq!(first.closes.load(Ordering::SeqCst), 1);
        assert_eq!(second.closes.load(Ordering::SeqCst), 0, "второй ещё работает");
        stop2.send(true).unwrap();
        assert!(finished(handle2).await.stopped);
        assert_eq!(second.closes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_answer_without_the_label_is_unsupported_after_one_probe() {
        let (fake, _stop, handle) = start(Fake {
            probe_answer: Mutex::new(Some(Ok("что-то чужое".into()))),
            ..Fake::default()
        });
        let end = finished(handle).await;
        assert!(!end.stopped);
        assert_eq!(end.reason, codes::METRICS_UNSUPPORTED);
        assert_eq!(fake.probes.load(Ordering::SeqCst), 1, "без повторов");
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failure_before_the_first_success_stops_at_once() {
        let (fake, _stop, handle) = start(Fake::default());
        let end = finished(handle).await;
        assert!(!end.stopped);
        assert_eq!(end.reason, codes::METRICS_FAILED);
        assert_eq!(fake.probes.load(Ordering::SeqCst), 1);
        let states = fake.states.lock().unwrap();
        assert_eq!(states.first().map(|s| s.0), Some("connecting"));
    }

    #[tokio::test]
    async fn a_stop_before_the_first_step_never_connects_but_still_closes_the_trace() {
        // След соединения мог остаться от прежнего шага: закрытие нужно всегда.
        let fake = Arc::new(Fake::default());
        let (stop, mut cancel) = watch::channel(false);
        stop.send(true).unwrap();
        let end = run_watch(&*fake, 1, &mut cancel).await;
        assert!(end.stopped);
        assert_eq!(fake.acquires.load(Ordering::SeqCst), 0, "до подключения не дошли");
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
    }
}
