//! Привлечение внимания, когда нужно решение человека (#252).
//!
//! Окно не в фокусе — человек не знает, что его ждут (план агента к тому же
//! сам отклоняется по таймауту). Два сигнала: подсветка окна в панели задач и
//! системное уведомление.
//!
//! Уведомление **без деталей**, всегда один и тот же текст: оно видно на
//! заблокированном экране и остаётся в журнале ОС, поэтому ни команд, ни имён
//! хостов, ни путей в нём быть не может. Подробности человек увидит в окне.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use sqlx::SqlitePool;
use tauri::{AppHandle, Manager, UserAttentionType};
#[cfg(not(target_os = "linux"))]
use tauri_plugin_notification::NotificationExt;

/// Настройка «Уведомлять, когда нужно моё решение». Нет записи — включено;
/// выключает только значение «0».
pub const SETTING_KEY: &str = "notify.decision";

/// Не чаще одного уведомления в минуту: десять планов подряд — не десять звонков.
const MIN_GAP: Duration = Duration::from_secs(60);

/// Текст уведомления. Константа намеренно: подставлять в неё нечего.
pub const NOTIFICATION_TITLE: &str = "Darwaza";
pub const NOTIFICATION_BODY: &str = "Darwaza ждёт вашего решения";
/// Агент заменил файл программы. Текст постоянный, как и выше: подставлять в
/// уведомление нечего, подробности — в окне и в журнале.
pub const REPLACED_BODY: &str = "Агент заменил программу Darwaza. Новая сборка начнёт работать после перезапуска";

/// Системное уведомление о замене сборки агентом. Без ограничения частоты и
/// без настройки «уведомлять о решениях» (`enabled`): это сигнал безопасности,
/// и его не должна гасить настройка, которой человек отключил напоминания о
/// планах.
pub async fn binary_replaced(app: &AppHandle) {
    let app = app.clone();
    let lang = match app.try_state::<crate::AppState>() {
        Some(state) => crate::notify_text::lang(&state.db).await,
        None => Default::default(),
    };
    let body = lang.texts().replaced;
    let _ = tokio::task::spawn_blocking(move || show(&app, NOTIFICATION_TITLE, body)).await;
}

/// Задача из очереди агента (#318) стартовала. Текст постоянный, как у остальных:
/// ни сервера, ни замысла в уведомлении нет. Окно в фокусе — молчим.
pub const QUEUE_STARTED_BODY: &str = "Darwaza запустила подтверждённую ранее задачу агента";

pub async fn queue_started(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if window.is_focused().unwrap_or(false) {
        return;
    }
    let Some(state) = app.try_state::<crate::AppState>() else {
        return;
    };
    if !enabled(&state.db).await {
        return;
    }
    static QUEUE_THROTTLE: std::sync::OnceLock<Throttle> = std::sync::OnceLock::new();
    if !QUEUE_THROTTLE.get_or_init(Throttle::default).allow(Instant::now()) {
        return;
    }
    let body = crate::notify_text::lang(&state.db).await.texts().started;
    let app = app.clone();
    let _ = tokio::task::spawn_blocking(move || {
        show(&app, NOTIFICATION_TITLE, body)
    })
    .await;
}

static CI_FAILED_THROTTLE: std::sync::OnceLock<Throttle> = std::sync::OnceLock::new();
static CI_DONE_THROTTLE: std::sync::OnceLock<Throttle> = std::sync::OnceLock::new();

fn ci_body(t: &'static crate::notify_text::Texts, failed: bool) -> &'static str {
    if failed {
        t.ci_failed
    } else {
        t.ci_done
    }
}

/// Уведомить о законченной сборке (#183). Окно в фокусе — человек и так видит; не
/// чаще раза в минуту на каждый из двух видов. Выбор «уведомлять ли» (режим
/// `notify.ci`) сделан раньше, здесь только показ.
pub async fn ci_finished(app: &AppHandle, failed: bool) {
    if app
        .get_webview_window("main")
        .is_some_and(|w| w.is_focused().unwrap_or(false))
    {
        return;
    }
    let throttle = if failed {
        &CI_FAILED_THROTTLE
    } else {
        &CI_DONE_THROTTLE
    };
    if !throttle.get_or_init(Throttle::default).allow(Instant::now()) {
        return;
    }
    let lang = match app.try_state::<crate::AppState>() {
        Some(state) => crate::notify_text::lang(&state.db).await,
        None => crate::notify_text::remembered(),
    };
    let body = ci_body(lang.texts(), failed);
    let app = app.clone();
    let _ = tokio::task::spawn_blocking(move || show(&app, NOTIFICATION_TITLE, body)).await;
}

/// События окна, о которых системе сообщает ядро по коду из закрытого списка
/// (`attention_event`). Текст выбирает ядро и он постоянный: окно не может
/// подставить в системное уведомление ни слова.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowEvent {
    TransferFailed,
    RecordingStopped,
    SessionLost,
    SyncProblem,
    FileEditConflict,
    TracesFound,
    FeedFound,
}

impl WindowEvent {
    fn index(self) -> usize {
        self as usize
    }

    fn body(self, t: &'static crate::notify_text::Texts) -> &'static str {
        match self {
            Self::TransferFailed => t.transfer_failed,
            Self::RecordingStopped => t.recording_stopped,
            Self::SessionLost => t.session_lost,
            Self::SyncProblem => t.sync_problem,
            Self::FileEditConflict => t.file_edit_conflict,
            Self::TracesFound => t.traces_found,
            Self::FeedFound => t.feed_found,
        }
    }
}

/// Системное уведомление о событии окна. Окно в фокусе — молчим; не чаще раза
/// в минуту на каждый вид. Решение «показывать ли» (центр уведомлений, «Не
/// беспокоить») принимает окно до вызова.
pub async fn window_event(app: &AppHandle, event: WindowEvent) {
    if app
        .get_webview_window("main")
        .is_some_and(|w| w.is_focused().unwrap_or(false))
    {
        return;
    }
    static THROTTLES: [std::sync::OnceLock<Throttle>; 7] = [
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
    ];
    if !THROTTLES[event.index()]
        .get_or_init(Throttle::default)
        .allow(Instant::now())
    {
        return;
    }
    let Some(state) = app.try_state::<crate::AppState>() else {
        return;
    };
    let body = event.body(crate::notify_text::lang(&state.db).await.texts());
    let app = app.clone();
    let _ = tokio::task::spawn_blocking(move || show(&app, NOTIFICATION_TITLE, body)).await;
}

/// Ограничитель частоты. Отдельный тип, чтобы проверять без часов и окна.
#[derive(Default)]
pub struct Throttle {
    last: Mutex<Option<Instant>>,
}

impl Throttle {
    /// `true` — можно уведомлять, и момент запоминается.
    pub fn allow(&self, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        match *last {
            Some(prev) if now.saturating_duration_since(prev) < MIN_GAP => false,
            _ => {
                *last = Some(now);
                true
            }
        }
    }
}

static THROTTLE: std::sync::OnceLock<Throttle> = std::sync::OnceLock::new();

/// Включена ли настройка. Ошибка чтения — «включено»: молчать, когда человека
/// ждут, хуже, чем лишний раз напомнить; но в журнал пишем.
pub async fn enabled(db: &SqlitePool) -> bool {
    match sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
        .bind(SETTING_KEY)
        .fetch_optional(db)
        .await
    {
        Ok(value) => value.as_deref() != Some("0"),
        Err(e) => {
            tracing::warn!(target: "attention", "не прочиталась настройка уведомлений: {e}");
            true
        }
    }
}

/// Нужно решение человека. Если окно в фокусе — ничего не делаем: он и так
/// смотрит на него.
pub async fn needs_decision(app: &AppHandle) {
    if !highlight(app).await {
        return;
    }
    constant_notification(app).await;
}

/// Постоянное уведомление «ждёт решения» с ограничением частоты.
pub async fn constant_notification(app: &AppHandle) {
    if !constant_allowed() {
        return;
    }
    constant_notification_now(app).await;
}

/// Ограничитель частоты постоянного уведомления: `true` — можно, момент
/// запомнен. Вызывающий, получивший `true`, обязан показать уведомление сам
/// (`constant_notification_now`).
pub fn constant_allowed() -> bool {
    THROTTLE.get_or_init(Throttle::default).allow(Instant::now())
}

/// Показать постоянное уведомление без проверки частоты.
pub async fn constant_notification_now(app: &AppHandle) {
    // Вызов D-Bus блокирующий: его место в потоке для блокирующих задач, а не
    // в рабочем потоке исполнителя, который он мог бы занять надолго.
    let lang = match app.try_state::<crate::AppState>() {
        Some(state) => crate::notify_text::lang(&state.db).await,
        None => Default::default(),
    };
    let body = lang.texts().waiting;
    let app = app.clone();
    let _ = tokio::task::spawn_blocking(move || show(&app, NOTIFICATION_TITLE, body)).await;
}

/// Подсветка окна без уведомления. `false` — показывать нечего (окна нет,
/// оно в фокусе или уведомления выключены). Подсветка не ограничена по частоте
/// сознательно: она не звучит, снимается при фокусе и не копится.
pub async fn highlight(app: &AppHandle) -> bool {
    let Some(window) = app.get_webview_window("main") else {
        return false;
    };
    // Для разбора жалоб «план не показался»: в каком состоянии было окно.
    let focused = window.is_focused().unwrap_or(false);
    let minimized = window.is_minimized().unwrap_or(false);
    let visible = window.is_visible().unwrap_or(true);
    tracing::info!(
        target: "attention",
        "план ждёт решения: окно в фокусе={focused}, свёрнуто={minimized}, видимо={visible}"
    );
    if focused {
        return false;
    }
    // Без состояния настройку не прочитать, а значит и не проверить: молчим.
    let Some(state) = app.try_state::<crate::AppState>() else {
        return false;
    };
    if !enabled(&state.db).await {
        return false;
    }
    // Свёрнутое или скрытое окно подсветка не спасает (на Wayland это лишь
    // подсказка панели): план ждёт решения пять минут, а человек его не видит.
    // Показываем окно, но фокус не забираем.
    if minimized || !visible {
        let _ = window.unminimize();
        let _ = window.show();
    }
    // Подсветка не ограничена по частоте сознательно: она не звучит, снимается
    // при фокусе и не копится. Троттлинг — только у уведомления.
    if let Err(e) = window.request_user_attention(Some(UserAttentionType::Critical)) {
        tracing::warn!(target: "attention", "подсветка окна не удалась: {e}");
    }
    true
}

/// Единственное место, где уведомление уходит в систему. Тексты — `&'static
/// str`: собрать их из имени хоста или команды на лету здесь нельзя по типу.
fn show(app: &AppHandle, title: &'static str, body: &'static str) {
    #[cfg(target_os = "linux")]
    {
        linux::show(app, title, body);
    }
    // macOS: системный центр уведомлений, если запущены из .app. Иначе
    // (`pnpm tauri dev`) — плагин, как раньше: так хоть что-то видно.
    #[cfg(target_os = "macos")]
    if mac::available(app) {
        mac::show(app, title, body);
        return;
    }
    #[cfg(not(target_os = "linux"))]
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        tracing::warn!(target: "attention", "уведомление не показалось: {e}");
    }
}

/// Окно получило фокус — подсветку снимаем (на части окружений сама не гаснет).
pub fn clear(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.request_user_attention(None);
    }
    #[cfg(target_os = "linux")]
    linux::clear();
    #[cfg(target_os = "macos")]
    mac::clear();
}

/// Почему системный центр уведомлений macOS здесь недоступен; `None` — доступен.
///
/// `UNUserNotificationCenter` работает только у процесса внутри `.app` с
/// идентификатором: у голого исполняемого файла (`pnpm tauri dev`, `cargo run`)
/// он бросает NSInternalInconsistencyException и роняет приложение. Поэтому
/// проверяем заранее. Чистая функция — проверяется тестом на любой ОС.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mac_bundle_problem(bundle_path: &str, bundle_id: Option<&str>) -> Option<String> {
    let in_app = std::path::Path::new(bundle_path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    if !in_app {
        return Some(format!("запуск не из .app ({bundle_path})"));
    }
    match bundle_id {
        Some(id) if !id.is_empty() => None,
        _ => Some(format!("у {bundle_path} нет CFBundleIdentifier")),
    }
}

/// macOS: системный центр уведомлений (UNUserNotificationCenter).
///
/// Плагин уведомлений здесь не годится: он идёт через notify-rust и
/// NSUserNotification — API, снятый с поддержки с macOS 11; разрешения не
/// спрашивает (на вопрос всегда отвечает «разрешено»), о клике не сообщает,
/// а в разработке выдаёт себя за Terminal.
///
/// Разрешение спрашивается при первом уведомлении, а не при запуске: человек,
/// не включавший доступ агенту, вопроса не увидит вовсе. Повторный запрос
/// macOS не показывает — он сразу возвращает прежний ответ, поэтому
/// спрашиваем перед каждым уведомлением. Отказ пишем в журнал: подсветка
/// значка в Dock при этом остаётся.
///
/// Уведомление показывается от имени идентификатора пакета (`identifier` в
/// tauri.conf.json → CFBundleIdentifier в Info.plist); расхождение тоже в журнал.
#[cfg(target_os = "macos")]
mod mac {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Once, OnceLock};

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, ProtocolObject};
    use objc2::{define_class, msg_send, AnyThread, DefinedClass};
    use objc2_foundation::{NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use tauri::{AppHandle, Manager};

    /// Один идентификатор на все: новое уведомление заменяет прежнее, а не
    /// копится стопкой в Центре уведомлений (как и на Linux).
    const REQUEST_ID: &str = "decision";

    /// Было ли показано уведомление, которое стоит убрать при фокусе.
    static SHOWN: AtomicBool = AtomicBool::new(false);
    static DELEGATE: Once = Once::new();

    define_class!(
        // SAFETY: NSObject не требует ничего от подклассов; Drop не реализован.
        #[unsafe(super(NSObject))]
        #[ivars = AppHandle]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            /// Показывать и тогда, когда приложение активно, но окно не в фокусе
            /// (без этого macOS молча прячет уведомление активного приложения).
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                // Alert — для macOS 10.15, где Banner и List ещё нет.
                #[allow(deprecated)]
                let options = UNNotificationPresentationOptions::Alert
                    | UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound;
                handler.call((options,));
            }

            /// Щелчок по уведомлению: развернуть и поднять окно.
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                _response: &UNNotificationResponse,
                handler: &DynBlock<dyn Fn()>,
            ) {
                focus_main_window(self.ivars());
                handler.call(());
            }
        }
    );

    impl Delegate {
        fn new(app: AppHandle) -> Retained<Self> {
            let this = Self::alloc().set_ivars(app);
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Методы делегата приходят не обязательно в главном потоке, а окно
    /// трогают только из него.
    fn focus_main_window(app: &AppHandle) {
        let handle = app.clone();
        let res = app.run_on_main_thread(move || {
            let Some(window) = handle.get_webview_window("main") else {
                return;
            };
            let raised = window
                .unminimize()
                .and_then(|_| window.show())
                .and_then(|_| window.set_focus());
            if let Err(e) = raised {
                tracing::warn!(target: "attention", "macOS: окно не поднялось по щелчку: {e}");
            }
        });
        if let Err(e) = res {
            tracing::warn!(target: "attention", "macOS: щелчок по уведомлению не дошёл до окна: {e}");
        }
    }

    /// Можно ли звать системный центр (см. `mac_bundle_problem`). Считается
    /// один раз: пакет за время работы не меняется.
    pub fn available(app: &AppHandle) -> bool {
        static AVAILABLE: OnceLock<bool> = OnceLock::new();
        *AVAILABLE.get_or_init(|| {
            let bundle = NSBundle::mainBundle();
            let path = bundle.bundlePath().to_string();
            let id = bundle.bundleIdentifier().map(|s| s.to_string());
            if let Some(why) = super::mac_bundle_problem(&path, id.as_deref()) {
                tracing::warn!(
                    target: "attention",
                    "macOS: {why} — системный центр уведомлений недоступен, уведомление пойдёт через плагин"
                );
                return false;
            }
            let expected = &app.config().identifier;
            if id.as_deref() != Some(expected.as_str()) {
                tracing::warn!(
                    target: "attention",
                    "macOS: идентификатор пакета {id:?} не совпадает с tauri.conf.json ({expected}): уведомления и разрешение на них привяжутся к нему"
                );
            }
            true
        })
    }

    /// Центр держит делегата слабой ссылкой, поэтому держим его сами — до
    /// конца процесса. Ставится один раз, при первом уведомлении.
    fn install_delegate(app: &AppHandle) {
        DELEGATE.call_once(|| {
            let delegate = Delegate::new(app.clone());
            UNUserNotificationCenter::currentNotificationCenter()
                .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            std::mem::forget(delegate);
        });
    }

    fn describe(error: &NSError) -> String {
        format!("{} (код {})", error.localizedDescription(), error.code())
    }

    pub fn show(app: &AppHandle, title: &'static str, body: &'static str) {
        install_delegate(app);
        let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
        let handler = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            // SAFETY: указатель от системы — либо NULL, либо живой NSError на
            // время вызова.
            if let Some(e) = unsafe { error.as_ref() } {
                tracing::warn!(target: "attention", "macOS: запрос разрешения на уведомления не удался: {}", describe(e));
            }
            if !granted.as_bool() {
                tracing::warn!(
                    target: "attention",
                    "macOS: уведомления Darwaza запрещены (Системные настройки → Уведомления); остаётся сигнал в Dock"
                );
                return;
            }
            post(title, body);
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(options, &handler);
    }

    fn post(title: &str, body: &str) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(REQUEST_ID),
            &content,
            None,
        );
        let done = RcBlock::new(|error: *mut NSError| {
            // SAFETY: как выше — NULL или живой NSError.
            match unsafe { error.as_ref() } {
                Some(e) => tracing::warn!(target: "attention", "macOS: уведомление не показалось: {}", describe(e)),
                None => SHOWN.store(true, Ordering::Relaxed),
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&done));
    }

    /// Окно в фокусе: убрать висящее уведомление из Центра уведомлений.
    /// Центр не трогаем, если ничего не показывали: вне .app он роняет процесс.
    pub fn clear() {
        if SHOWN.swap(false, Ordering::Relaxed) {
            UNUserNotificationCenter::currentNotificationCenter().removeAllDeliveredNotifications();
        }
    }
}

/// Linux (KDE Plasma, Wayland): то, чего не умеют окно GTK и плагин уведомлений.
///
/// На Wayland `request_user_attention` сводится к подсказке urgency GTK, которую
/// композитор без токена xdg-activation игнорирует: кнопка в диспетчере задач не
/// мигает. Поэтому добавлены два канала, которые Plasma понимает без токена:
/// сигнал `com.canonical.Unity.LauncherEntry.Update` с `urgent` (кнопка
/// подсвечивается, пока человек не откроет окно) и уведомление с urgency=critical,
/// `desktop-entry` и без срока жизни (Plasma не закрывает такое само).
#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    use zbus::blocking::Connection;
    use zbus::zvariant::Value;

    /// Имя `.desktop`-файла без суффикса: по нему Plasma находит кнопку приложения.
    pub const DESKTOP_ENTRY: &str = "darwaza";
    const LAUNCHER_PATH: &str = "/com/canonical/unity/launcherentry/darwaza";
    const LAUNCHER_IFACE: &str = "com.canonical.Unity.LauncherEntry";

    static BUS: OnceLock<Option<Connection>> = OnceLock::new();
    /// Номер последнего уведомления: новое заменяет его, а не копится стопкой.
    static LAST_ID: AtomicU32 = AtomicU32::new(0);

    fn bus() -> Option<&'static Connection> {
        BUS.get_or_init(|| match Connection::session() {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!(target: "attention", "нет сессионной шины D-Bus: {e}");
                None
            }
        })
        .as_ref()
    }

    /// Аргументы сигнала LauncherEntry. Отдельно, чтобы проверять без шины.
    pub fn launcher_update(urgent: bool) -> (String, HashMap<&'static str, Value<'static>>) {
        let mut props = HashMap::new();
        props.insert("urgent", Value::from(urgent));
        (format!("application://{DESKTOP_ENTRY}.desktop"), props)
    }

    /// Подсказки уведомления: критичное, привязано к приложению.
    pub fn notification_hints() -> HashMap<&'static str, Value<'static>> {
        let mut hints = HashMap::new();
        hints.insert("urgency", Value::from(2u8));
        hints.insert("desktop-entry", Value::from(DESKTOP_ENTRY));
        hints
    }

    fn set_urgent(urgent: bool) {
        let Some(bus) = bus() else { return };
        let body = launcher_update(urgent);
        if let Err(e) = bus.emit_signal(None::<&str>, LAUNCHER_PATH, LAUNCHER_IFACE, "Update", &body) {
            tracing::warn!(target: "attention", "LauncherEntry не отправился: {e}");
        }
    }

    pub fn show(app: &tauri::AppHandle, title: &'static str, body: &'static str) {
        set_urgent(true);
        // Уведомление идёт с того же соединения, что слушает нажатия
        // (`notify_actions`): GNOME и dunst шлют `ActionInvoked` только вызвавшему.
        let Some(bus) = crate::notify_actions::linux::session_bus() else {
            return;
        };
        let open = crate::notify_text::remembered().texts().open;
        let reply = bus.call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            // expire_timeout 0 — не закрывать самому: человек мог отойти.
            &(
                "Darwaza",
                LAST_ID.load(Ordering::Relaxed),
                DESKTOP_ENTRY,
                title,
                body,
                // `default` — щелчок по самому уведомлению; подписанная кнопка —
                // то же самое словами. Без своих действий Plasma рисовала «Open»
                // по desktop-entry и запускала второй экземпляр без токена.
                vec!["default", open, "open", open],
                notification_hints(),
                0i32,
            ),
        );
        match reply.and_then(|m| m.body().deserialize::<u32>()) {
            Ok(id) => {
                LAST_ID.store(id, Ordering::Relaxed);
                crate::notify_actions::linux::watch_attention(app, id);
            }
            Err(e) => tracing::warn!(target: "attention", "уведомление не показалось: {e}"),
        }
    }

    /// Окно в фокусе: гасим подсветку и закрываем висящее уведомление.
    pub fn clear() {
        let id = LAST_ID.swap(0, Ordering::Relaxed);
        if id == 0 {
            return;
        }
        set_urgent(false);
        if let Some(bus) = bus() {
            let _ = bus.call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "CloseNotification",
                &(id,),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_notification_within_a_minute_is_dropped() {
        let t = Throttle::default();
        let start = Instant::now();
        assert!(t.allow(start));
        assert!(!t.allow(start + Duration::from_secs(59)));
        assert!(t.allow(start + Duration::from_secs(60)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_urgency_is_critical_and_tied_to_the_desktop_file() {
        use zbus::zvariant::Value;
        let (uri, props) = linux::launcher_update(true);
        assert_eq!(uri, "application://darwaza.desktop");
        assert!(matches!(props.get("urgent"), Some(Value::Bool(true))));
        assert!(matches!(linux::launcher_update(false).1.get("urgent"), Some(Value::Bool(false))));
        let hints = linux::notification_hints();
        assert!(matches!(hints.get("urgency"), Some(Value::U8(2))));
        assert!(matches!(hints.get("desktop-entry"), Some(Value::Str(s)) if s.as_str() == "darwaza"));
        // Только эти подсказки: ни хоста, ни команды в уведомление не попадает.
        assert_eq!(hints.len(), 2);
    }

    #[test]
    fn mac_system_center_only_inside_an_app_bundle_with_an_identifier() {
        // Собранное приложение: центр уведомлений доступен.
        assert_eq!(mac_bundle_problem("/Applications/Darwaza.app", Some("dev.darwaza.app")), None);
        // `pnpm tauri dev`: голый файл в target — центр уронил бы процесс.
        assert!(mac_bundle_problem("/Users/u/darwaza/src-tauri/target/debug", Some("dev.darwaza.app")).is_some());
        // Пакет без идентификатора: системе не к чему привязать разрешение.
        assert!(mac_bundle_problem("/Applications/Darwaza.app", None).is_some());
        assert!(mac_bundle_problem("/Applications/Darwaza.app", Some("")).is_some());
    }

    #[test]
    fn notification_text_is_the_fixed_one() {
        // Типы `show` (&'static str) не дают подставить имя хоста или команду;
        // тест фиксирует сам текст, чтобы его правка была осознанной.
        assert_eq!(NOTIFICATION_TITLE, "Darwaza");
        assert_eq!(NOTIFICATION_BODY, "Darwaza ждёт вашего решения");
    }

    /// О сборке в CI уведомление на языке окна, и неудача с удачей не перепутаны.
    #[test]
    fn a_finished_build_is_told_in_the_language_of_the_window() {
        use crate::notify_text::Lang;
        assert_eq!(ci_body(Lang::En.texts(), true), "A CI build failed");
        assert_eq!(ci_body(Lang::En.texts(), false), "A CI build finished");
        let all = [Lang::En, Lang::Ru, Lang::Uz, Lang::Kk, Lang::Ky, Lang::Tr];
        let told: std::collections::HashSet<&str> = all
            .iter()
            .flat_map(|l| [ci_body(l.texts(), true), ci_body(l.texts(), false)])
            .collect();
        assert_eq!(told.len(), all.len() * 2);
    }

    #[tokio::test]
    async fn setting_is_on_by_default_and_off_only_by_zero() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("память");
        crate::db::MIGRATOR.run(&db).await.expect("миграции");
        assert!(enabled(&db).await);
        sqlx::query("INSERT INTO settings (key, value) VALUES (?1, '0')")
            .bind(SETTING_KEY)
            .execute(&db)
            .await
            .unwrap();
        assert!(!enabled(&db).await);
        sqlx::query("UPDATE settings SET value = '1' WHERE key = ?1")
            .bind(SETTING_KEY)
            .execute(&db)
            .await
            .unwrap();
        assert!(enabled(&db).await);
    }
}
