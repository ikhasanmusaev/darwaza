//! Уведомления с кнопками (#319).
//!
//! Правила — `docs/06-web/13-queue-and-notify-rules.md`, часть «#319». Главное:
//! «Подтвердить» в уведомлении есть только у запроса, который (а) при доверии
//! прошёл бы без вопроса и (б) целиком помещается в текст, составленный
//! ядром. «Открыть» и «Отклонить» — всегда, когда есть кнопки. Кнопки только
//! там, где ядро умеет узнать блокировку сеанса и принять нажатие (Linux).
//!
//! Текст составляет `compose` — чистая функция без окна и шины, под тестами.
//! Всё, что приходит от агента, проходит очистку; не поместилось или
//! пришлось заменять знаки — «Подтвердить» нет.

use crate::agent::weight::Weight;
use crate::agent::{safety, PendingPlan, StepKind};
use crate::notify_text::Lang;

/// Подробности в уведомлениях (по умолчанию выключено).
pub const KEY_DETAILS: &str = "notify.details";
/// «Подтверждать простые запросы из уведомления» (по умолчанию выключено).
pub const KEY_CONFIRM: &str = "notify.confirm";
/// Подтверждать из уведомления и план из нескольких шагов (по умолчанию выключено;
/// действует только вместе с `KEY_CONFIRM`).
pub const KEY_CONFIRM_LONG: &str = "notify.confirm_long";

const TITLE_MAX: usize = 40;
const BODY_MAX: usize = 120;
/// Как долго кнопки живы.
#[cfg(target_os = "linux")]
const BUTTONS_TTL: std::time::Duration = std::time::Duration::from_secs(300);
/// Первую секунду после показа «Подтвердить» не принимается: защита от
/// случайного нажатия по появившемуся под курсором уведомлению.
#[cfg(target_os = "linux")]
const CONFIRM_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

pub const CONSTANT_TITLE: &str = "Darwaza";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Prefs {
    pub details: bool,
    pub confirm: bool,
    pub confirm_long: bool,
    pub lang: Lang,
    /// Имя сервера среди серверов одно (регистр не считается). Не зависит от
    /// настроек: ставится при показе. Без него «Подтвердить» нет — по имени
    /// в уведомлении нельзя понять, о каком из двух одноимённых речь (С2).
    pub host_unique: bool,
}

pub async fn prefs(db: &sqlx::SqlitePool) -> Prefs {
    async fn on(db: &sqlx::SqlitePool, key: &str) -> bool {
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?1")
            .bind(key)
            .fetch_optional(db)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
    }
    Prefs {
        details: on(db, KEY_DETAILS).await,
        confirm: on(db, KEY_CONFIRM).await,
        confirm_long: on(db, KEY_CONFIRM_LONG).await,
        lang: crate::notify_text::lang(db).await,
        host_unique: false,
    }
}

/// Имя сервера одно среди серверов?
///
/// Регистр сравнивается в Rust: `lower()` в SQLite понимает только ASCII, и
/// «Сервер» с «сервер» считались бы разными.
pub async fn host_name_is_unique(db: &sqlx::SqlitePool, host_id: i64) -> bool {
    let Ok(rows) = sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM hosts")
        .fetch_all(db)
        .await
    else {
        return false;
    };
    names_unique(&rows, host_id)
}

fn names_unique(rows: &[(i64, String)], host_id: i64) -> bool {
    let Some((_, mine)) = rows.iter().find(|(id, _)| *id == host_id) else {
        return false;
    };
    let mine = mine.to_lowercase();
    rows.iter()
        .filter(|(_, name)| name.to_lowercase() == mine)
        .count()
        == 1
}

/// Подходит ли рабочий стол: подробности и кнопки только там, где службу
/// уведомлений и её кнопки знаем (GNOME, KDE). Переменная — список через `:`.
pub fn desktop_supported(xdg_current_desktop: &str) -> bool {
    let parts: Vec<String> = xdg_current_desktop
        .split(':')
        .map(|d| d.trim().to_ascii_lowercase())
        .collect();
    // Budgie и GNOME Flashback называют себя ещё и GNOME, но кнопок службы
    // уведомлений GNOME у них нет.
    if parts
        .iter()
        .any(|d| d == "budgie" || d == "gnome-flashback")
    {
        return false;
    }
    parts
        .iter()
        .any(|d| d == "gnome" || d == "kde" || d.ends_with("-gnome"))
}

/// Экранирование для служб, читающих тело как разметку (`body-markup`):
/// `&`, `<`, `>`. Длина считается до замены, в `compose`.
pub fn escape_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// Короткий текст типового запроса: «действие: параметр». Только для строго
/// узнаваемых команд (служба, каталог, переименование); всё остальное —
/// `None`, и показывается сам шаг. Параметры — из узкого набора знаков:
/// пробелов, кавычек и подстановок в них нет.
pub fn short_text(command: &str) -> Option<String> {
    fn safe(word: &str, extra: &[char]) -> bool {
        !word.is_empty()
            && word.chars().count() <= 80
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    const VERBS: [&str; 7] = [
        "start", "stop", "restart", "reload", "status", "enable", "disable",
    ];
    match words.as_slice() {
        ["systemctl", verb, unit]
            if VERBS.contains(verb) && safe(unit, &['@', '.', '_', ':', '-']) =>
        {
            Some(format!("{verb}: {unit}"))
        }
        ["service", unit, verb]
            if VERBS.contains(verb) && safe(unit, &['@', '.', '_', ':', '-']) =>
        {
            Some(format!("{verb}: {unit}"))
        }
        ["mkdir", path] | ["mkdir", "-p", path] if safe(path, &['/', '.', '_', '-']) => {
            Some(format!("mkdir: {path}"))
        }
        ["mv", from, to]
            if safe(from, &['/', '.', '_', '-']) && safe(to, &['/', '.', '_', '-']) =>
        {
            Some(format!("mv: {from} → {to}"))
        }
        _ => None,
    }
}

/// Что показать.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub title: String,
    pub body: String,
    /// Есть кнопка «Подтвердить».
    pub confirmable: bool,
}

impl Shown {
    fn constant(lang: Lang) -> Self {
        Self {
            title: CONSTANT_TITLE.to_string(),
            body: lang.texts().waiting.to_string(),
            confirmable: false,
        }
    }
}

/// Строка в одну линию без управляющих и невидимых знаков. Второе значение —
/// пришлось ли что-то заменить (тогда «Подтвердить» нет: человек увидел бы не
/// то, что выполнится).
fn one_line(text: &str) -> (String, bool) {
    let mut replaced = false;
    let out = text
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || crate::agent::is_invisible(c) {
                replaced = true;
                '?'
            } else {
                c
            }
        })
        .collect();
    (out, replaced)
}

/// Похоже ли на секрет: такой текст в уведомление не попадает вовсе.
/// Список нарочно широкий: лишний раз промолчать дешевле утечки.
pub fn looks_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    const MARKERS: [&str; 18] = [
        "password",
        "passwd",
        "passphrase",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "bearer",
        "authorization",
        "credential",
        "private key",
        "-----begin",
        "--pass",
        "pwd=",
        "key=",
        "sshpass",
        "mysql -p",
    ];
    if MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }
    // Пароль в адресе: `схема://имя:пароль@хост`.
    lower.split("://").skip(1).any(|rest| {
        let authority = rest.split(['/', ' ']).next().unwrap_or("");
        authority.contains('@') && authority.split('@').next().is_some_and(|u| u.contains(':'))
    })
}

/// Подходит ли запрос для «Подтвердить»: то, что при доверии прошло бы без
/// вопроса, и ничего из запретного списка (запись файла, чувствительные места,
/// конвейеры, перенаправления, «ВНИМАНИЕ», места на этом компьютере, секреты).
/// Короткий текст, заданный самим запросом службы: необязательный `sudo `,
/// действие и имя службы из узкого набора знаков.
fn valid_short(text: &str) -> bool {
    let rest = text.strip_prefix("sudo ").unwrap_or(text);
    let Some((action, unit)) = rest.split_once(": ") else {
        return false;
    };
    !action.is_empty()
        && action.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        && !unit.is_empty()
        && unit.chars().count() <= 80
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | ':' | '-'))
}

fn own_short(plan: &PendingPlan) -> Option<&str> {
    plan.short.as_deref().filter(|s| valid_short(s))
}

fn eligible(plan: &PendingPlan, prefs: &Prefs) -> bool {
    let steps = &plan.steps;
    !steps.is_empty()
        && (steps.len() == 1 || own_short(plan).is_some() || prefs.confirm_long)
        && plan.trustable
        && plan.local.is_empty()
        && steps.iter().all(|s| {
            s.will_run()
                && s.kind != StepKind::Edit
                && s.notice_code.is_none()
                && safety::trust_exempt(&s.title).is_none()
                && !looks_secret(&s.title)
        })
}

/// Составить уведомление для плана, ждущего решения.
///
/// `plan` — как пришёл от агента, до очистки для окна: замену невидимых знаков
/// надо заметить, а не скрыть.
pub fn compose(plan: &PendingPlan, prefs: &Prefs) -> Shown {
    if !prefs.details {
        return Shown::constant(prefs.lang);
    }
    // Признак секрета в любом шаге или замысле: ни текста, ни «Подтвердить».
    if plan.steps.iter().any(|s| looks_secret(&s.title)) || looks_secret(&plan.intent) {
        return Shown::constant(prefs.lang);
    }
    let (host, host_replaced) = one_line(&plan.host);
    let title = format!("Darwaza: {host}");
    let title_fits = title.chars().count() <= TITLE_MAX;

    if prefs.confirm && prefs.host_unique && eligible(plan, prefs) {
        let mut replaced = host_replaced;
        let parts: Vec<String> = match own_short(plan) {
            // План службы: текст задал сам запрос, а не разбор шагов.
            Some(short) => vec![short.to_string()],
            None => plan
                .steps
                .iter()
                .map(|s| {
                    let (text, r) = one_line(&s.title);
                    replaced |= r;
                    // Типовое — коротко («restart: nginx»), остальное — как есть.
                    short_text(&text).unwrap_or(text)
                })
                .collect(),
        };
        // Перезапуск службы рядом с чужой задачей подтверждают только в окне, где
        // она названа: из уведомления он её подождёт.
        let queued = plan.queue.as_ref().is_some_and(|q| {
            q.ahead > 0 || (plan.weight == Weight::LightService && q.beside.is_some())
        });
        let body = format!(
            "{}{}",
            if queued {
                prefs.lang.texts().queued
            } else {
                ""
            },
            parts.join(" ; ")
        );
        if !replaced && title_fits && body.chars().count() <= BODY_MAX {
            return Shown {
                title,
                body,
                confirmable: true,
            };
        }
    }

    // Не подтверждается из уведомления: замысел цитатой, обрезанный.
    let (intent, _) = one_line(&plan.intent);
    let mut body = format!("{}«{intent}»", prefs.lang.texts().asks);
    if body.chars().count() > BODY_MAX {
        body = body.chars().take(BODY_MAX - 1).collect::<String>() + "…";
    }
    let title: String = title.chars().take(TITLE_MAX).collect();
    Shown {
        title,
        body,
        confirmable: false,
    }
}

// ───────────────────────────── показ ──────────────────────────────────────

/// План ждёт решения. Окно в фокусе — молчим. Уведомление с кнопками только
/// если можно (Linux, GNOME или KDE, экран точно не заблокирован, служба
/// умеет кнопки); во всех остальных случаях — прежнее постоянное. При
/// выключенных подробностях текст постоянный, но кнопка «Открыть» есть.
pub async fn plan_waiting(app: &tauri::AppHandle, plan: PendingPlan) {
    // Окно в фокусе или уведомления выключены — молчим, как и раньше.
    if !crate::attention::highlight(app).await {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        use tauri::Manager;
        if let Some(state) = app.try_state::<crate::AppState>() {
            let mut prefs = prefs(&state.db).await;
            prefs.host_unique = host_name_is_unique(&state.db, plan.host_id).await;
            // Без подробностей уведомление постоянное: его частоту ограничивает
            // тот же ограничитель, что и у обычного.
            if prefs.details || crate::attention::constant_allowed() {
                let shown = if prefs.details {
                    compose(&plan, &prefs)
                } else {
                    Shown::constant(prefs.lang)
                };
                let open_only = !prefs.details;
                let app2 = app.clone();
                let plan_id = plan.id.clone();
                let host = plan.host.clone();
                let lang = prefs.lang;
                let done = tokio::task::spawn_blocking(move || {
                    linux::show_with_buttons(&app2, &plan_id, &host, &shown, lang, open_only)
                })
                .await
                .unwrap_or(false);
                if done {
                    return;
                }
                if !prefs.details {
                    // Ограничитель уже пропустил: показываем без второй проверки.
                    crate::attention::constant_notification_now(app).await;
                    return;
                }
            }
        }
    }
    crate::attention::constant_notification(app).await;
}

/// Решение принято (окно, срок, агент ушёл): закрыть уведомление этого плана.
/// Вызов D-Bus блокирующий, поэтому уходит в поток для блокирующих задач.
pub fn close_for_plan(plan_id: &str) {
    #[cfg(target_os = "linux")]
    {
        let id = plan_id.to_string();
        tauri::async_runtime::spawn_blocking(move || linux::close_for_plan(&id));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = plan_id;
}

#[cfg(target_os = "linux")]
pub(crate) mod linux {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;
    use tauri::{AppHandle, Manager};
    use zbus::blocking::Connection;
    use zbus::zvariant::Value;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Button {
        Open,
        Reject,
        Confirm,
    }

    struct Active {
        notification_id: u32,
        plan_id: String,
        host: String,
        shown: Shown,
        shown_at: Instant,
        /// Одноразовые ключи кнопок: непредсказуемые, на каждую свой.
        keys: HashMap<String, Button>,
        /// Кто владел службой уведомлений при показе. Сменился — ключи недействительны.
        owner: String,
    }

    static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);
    static APP: OnceLock<AppHandle> = OnceLock::new();
    static LISTENER: OnceLock<()> = OnceLock::new();
    /// Токен активации от службы уведомлений: (номер уведомления, отправитель,
    /// токен). Приходит сигналом `ActivationToken` прямо перед `ActionInvoked`.
    static TOKEN: Mutex<Option<(u32, String, String)>> = Mutex::new(None);
    /// Номер постоянного уведомления «ждёт решения» (`attention.rs`): его
    /// нажатие поднимает окно.
    static ATTENTION_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    const SERVICE: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";

    /// Сеансовая шина: и вызов `Notify`, и приём сигналов идут по ЭТОМУ
    /// соединению. GNOME и dunst шлют `ActionInvoked` адресно тому, кто вызвал
    /// `Notify`, — со второго соединения нажатия не видно.
    fn conn() -> Option<&'static Connection> {
        static C: OnceLock<Option<Connection>> = OnceLock::new();
        C.get_or_init(|| Connection::session().ok()).as_ref()
    }

    /// Системная шина: `login1` живёт на ней, а не на сеансовой.
    fn system() -> Option<&'static Connection> {
        static C: OnceLock<Option<Connection>> = OnceLock::new();
        C.get_or_init(|| Connection::system().ok()).as_ref()
    }

    /// Соединение, с которого показываются уведомления `attention.rs`: нажатие
    /// приходит адресно тому, кто вызвал `Notify` (см. `conn`).
    pub fn session_bus() -> Option<&'static Connection> {
        conn()
    }

    /// Запомнить постоянное уведомление и начать слушать его нажатия.
    pub fn watch_attention(app: &AppHandle, id: u32) {
        let _ = APP.set(app.clone());
        ATTENTION_ID.store(id, std::sync::atomic::Ordering::Relaxed);
        start_listener();
    }

    /// Токен активации, пришедший для этого уведомления от этого отправителя.
    fn take_token(id: u32, sender: &str) -> Option<String> {
        let mut guard = TOKEN.lock().unwrap_or_else(|e| e.into_inner());
        match guard.take() {
            Some((tid, tsender, token)) if tid == id && tsender == sender => Some(token),
            _ => None,
        }
    }

    fn lock() -> std::sync::MutexGuard<'static, Option<Active>> {
        ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Экран заблокирован? `None` — не знаем: считается «заблокирован».
    pub fn screen_locked() -> Option<bool> {
        let bus = system()?;
        let reply = bus
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.login1.Session", "LockedHint"),
            )
            .ok()?;
        let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
        bool::try_from(value).ok()
    }

    fn owner() -> Option<String> {
        let reply = conn()?
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(SERVICE,),
            )
            .ok()?;
        reply.body().deserialize::<String>().ok()
    }

    /// Что умеет служба уведомлений. `None` — узнать не удалось.
    fn capabilities() -> Option<Vec<String>> {
        conn()?
            .call_method(Some(SERVICE), PATH, Some(SERVICE), "GetCapabilities", &())
            .ok()?
            .body()
            .deserialize::<Vec<String>>()
            .ok()
    }

    fn close_notification(id: u32) {
        if let Some(bus) = conn() {
            let _ = bus.call_method(
                Some(SERVICE),
                PATH,
                Some(SERVICE),
                "CloseNotification",
                &(id,),
            );
        }
    }

    fn key() -> String {
        uuid::Uuid::new_v4().simple().to_string()
    }

    /// Показать уведомление с кнопками. `true` — показано; `false` — условий
    /// нет (рабочий стол не тот, экран заблокирован или неизвестно, службу не
    /// узнали или кнопок нет, занято другим планом), и вызывающий покажет
    /// постоянное. `open_only` — только «Открыть» (текст постоянный).
    pub fn show_with_buttons(
        app: &AppHandle,
        plan_id: &str,
        host: &str,
        shown: &Shown,
        lang: Lang,
        open_only: bool,
    ) -> bool {
        // Подробности и кнопки — только на рабочих столах, службу которых знаем.
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if !desktop_supported(&desktop) {
            return false;
        }
        // Блокировка неизвестна или есть — только постоянное уведомление.
        if screen_locked() != Some(false) {
            return false;
        }
        // Что умеет служба: без списка (не узнали) — постоянный текст; без
        // `actions` кнопок нет; `body-markup` — тело читается как разметка и
        // его надо экранировать.
        let Some(caps) = capabilities() else {
            return false;
        };
        if !caps.iter().any(|c| c == "actions") {
            return false;
        }
        let markup = caps.iter().any(|c| c == "body-markup");
        let Some(owner) = owner() else { return false };
        let Some(bus) = conn() else { return false };
        let _ = APP.set(app.clone());
        start_listener();

        // «Занято» и запись — под одним замком: два плана одновременно не
        // получат по уведомлению с кнопками.
        let mut slot = lock();
        if slot.is_some() {
            return false;
        }

        let mut keys = HashMap::new();
        let mut actions: Vec<String> = Vec::new();
        let mut add = |button: Button, label: &str| {
            let k = key();
            actions.push(k.clone());
            actions.push(label.to_string());
            keys.insert(k, button);
        };
        let texts = lang.texts();
        add(Button::Open, texts.open);
        if !open_only {
            add(Button::Reject, texts.reject);
            if shown.confirmable {
                add(Button::Confirm, texts.approve);
            }
        }
        // Щелчок по самому уведомлению (спецификация: действие `default`) тоже
        // открывает окно; Plasma и GNOME отдельной кнопкой его не рисуют.
        actions.push("default".to_string());
        actions.push(texts.open.to_string());
        keys.insert("default".to_string(), Button::Open);

        let (title, body) = if markup {
            // Заголовок — простая строка спецификации, не разметка: экранируется
            // только тело.
            (shown.title.clone(), escape_markup(&shown.body))
        } else {
            (shown.title.clone(), shown.body.clone())
        };
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("urgency", Value::from(2u8));
        hints.insert("desktop-entry", Value::from("darwaza"));
        let reply = bus.call_method(
            Some(SERVICE),
            PATH,
            Some(SERVICE),
            "Notify",
            &(
                "Darwaza",
                0u32,
                "darwaza",
                title.as_str(),
                body.as_str(),
                actions,
                hints,
                BUTTONS_TTL.as_millis() as i32,
            ),
        );
        let id = match reply.and_then(|m| m.body().deserialize::<u32>()) {
            Ok(id) => id,
            Err(e) => {
                tracing::warn!(target: "attention", "уведомление с кнопками не показалось: {e}");
                return false;
            }
        };
        *slot = Some(Active {
            notification_id: id,
            plan_id: plan_id.to_string(),
            host: host.to_string(),
            shown: shown.clone(),
            shown_at: Instant::now(),
            keys,
            owner,
        });
        drop(slot);
        watch_lock(id);
        true
    }

    /// Пока уведомление живо, следим за блокировкой: при блокировке подробности
    /// отзываются, уведомление закрывается и кнопки перестают работать.
    fn watch_lock(id: u32) {
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let still = lock().as_ref().is_some_and(|a| a.notification_id == id);
            if !still {
                return;
            }
            if screen_locked() != Some(false) {
                retract(id);
                return;
            }
        });
    }

    fn retract(id: u32) {
        let taken = {
            let mut guard = lock();
            if guard.as_ref().is_some_and(|a| a.notification_id == id) {
                guard.take()
            } else {
                None
            }
        };
        if taken.is_some() {
            close_notification(id);
        }
    }

    pub fn close_for_plan(plan_id: &str) {
        let id = {
            let mut guard = lock();
            if guard.as_ref().is_some_and(|a| a.plan_id == plan_id) {
                guard.take().map(|a| a.notification_id)
            } else {
                None
            }
        };
        if let Some(id) = id {
            close_notification(id);
        }
    }

    fn start_listener() {
        LISTENER.get_or_init(|| {
            // То же соединение, с которого вызывается `Notify` (см. `conn`).
            let Some(bus) = conn().cloned() else {
                return;
            };
            std::thread::spawn(move || {
                let Ok(rule) = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface(SERVICE)
                    .map(|b| b.build())
                else {
                    return;
                };
                let Ok(iter) = zbus::blocking::MessageIterator::for_match_rule(rule, &bus, None)
                else {
                    return;
                };
                for message in iter.flatten() {
                    let header = message.header();
                    let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
                    match header.member().map(|m| m.as_str()) {
                        Some("ActivationToken") => {
                            if let Ok((id, token)) = message.body().deserialize::<(u32, String)>() {
                                *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some((id, sender.clone(), token));
                            }
                        }
                        Some("ActionInvoked") => {
                            if let Ok((id, action)) = message.body().deserialize::<(u32, String)>()
                            {
                                if let Some(app) = APP.get().cloned() {
                                    let sender = sender.clone();
                                    tauri::async_runtime::spawn(async move {
                                        invoked(app, id, action, sender).await;
                                    });
                                }
                            }
                        }
                        Some("NotificationClosed") => {
                            if let Ok((id, _reason)) = message.body().deserialize::<(u32, u32)>() {
                                let mut guard = lock();
                                // Закрытие, пришедшее не от службы, показавшей
                                // уведомление, ничего не отзывает.
                                if guard
                                    .as_ref()
                                    .is_some_and(|a| a.notification_id == id && a.owner == sender)
                                {
                                    *guard = None;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            });
        });
    }

    /// Нажатие. Принимается только от нынешнего владельца службы уведомлений,
    /// с нашим номером и непредсказуемым ключом, пока уведомление живо, экран
    /// точно не заблокирован и запрос ещё ждёт решения. Блокирующие вызовы
    /// D-Bus идут в потоке для блокирующих задач.
    async fn invoked(app: AppHandle, id: u32, action: String, sender: String) {
        let token = take_token(id, &sender);
        // Постоянное уведомление «ждёт решения»: любое нажатие — «Открыть».
        if id != 0 && id == ATTENTION_ID.load(std::sync::atomic::Ordering::Relaxed) {
            let from_service = {
                let sender = sender.clone();
                tokio::task::spawn_blocking(move || owner().as_deref() == Some(sender.as_str()))
                    .await
                    .unwrap_or(false)
            };
            if from_service {
                crate::raise::raise(&app, token);
            } else {
                tracing::warn!(target: "attention", "нажатие не от службы уведомлений: игнорируется");
            }
            return;
        }
        let taken = tokio::task::spawn_blocking(move || accept(id, &action, &sender))
            .await
            .ok()
            .flatten();
        if let Some((active, button)) = taken {
            decide(&app, active, button, token).await;
        }
    }

    /// Принять нажатие или отвергнуть: всё, что блокирует (шина), здесь.
    fn accept(id: u32, action: &str, sender: &str) -> Option<(Active, Button)> {
        let button = {
            let mut guard = lock();
            let active = guard.as_mut()?;
            if active.notification_id != id {
                return None;
            }
            // Подделка: сигнал не от того, кто показывал уведомление. Чужой
            // сигнал с нашим номером уведомление не отзывает: настоящее
            // нажатие ещё может прийти.
            if active.owner != sender {
                tracing::warn!(target: "attention", "нажатие не от службы уведомлений: игнорируется");
                return None;
            }
            if owner().as_deref() != Some(active.owner.as_str()) {
                *guard = None;
                return None;
            }
            if active.shown_at.elapsed() >= BUTTONS_TTL {
                *guard = None;
                return None;
            }
            let button = active.keys.get(action).copied()?;
            if button == Button::Confirm && active.shown_at.elapsed() < CONFIRM_DELAY {
                return None;
            }
            button
        };
        // Экран заблокирован или неизвестно: нажатие не принимаем, подробности отзываем.
        if screen_locked() != Some(false) {
            retract(id);
            return None;
        }
        // Ключ одноразовый: забираем уведомление целиком.
        let active = {
            let mut guard = lock();
            if guard.as_ref().is_some_and(|a| a.notification_id == id) {
                guard.take()
            } else {
                None
            }
        }?;
        close_notification(id);
        Some((active, button))
    }

    async fn decide(app: &AppHandle, active: Active, button: Button, token: Option<String>) {
        use crate::agent::{PlanGoneReason, PlanVerdict};
        let Some(state) = app.try_state::<crate::AppState>() else {
            return;
        };
        match button {
            Button::Open => crate::raise::raise(app, token),
            Button::Reject => {
                // Кто первый — окно или уведомление: `resolve` отвечает один раз.
                if state
                    .plans
                    .resolve(&active.plan_id, PlanVerdict::Rejected)
                    .await
                {
                    crate::agent::tools::emit_plan_gone(
                        app,
                        &active.plan_id,
                        PlanGoneReason::Rejected,
                    );
                    crate::agent::tools::log_action(
                        &state.db,
                        Some(&active.host),
                        "notify",
                        Some(&format!("{} | {}", active.shown.title, active.shown.body)),
                        "rejected",
                        None,
                        Some("отклонено из уведомления"),
                    )
                    .await;
                }
            }
            Button::Confirm => {
                // Настройки могли измениться, а запрос — нет: решаем заново по
                // тому, что ждёт сейчас, и по настройкам этого мгновения.
                let mut prefs = prefs(&state.db).await;
                let pending = state
                    .plans
                    .list()
                    .await
                    .into_iter()
                    .find(|p| p.id == active.plan_id);
                let Some(pending) = pending else { return };
                prefs.host_unique = host_name_is_unique(&state.db, pending.host_id).await;
                let allowed = prefs.details
                    && prefs.confirm
                    && prefs.host_unique
                    && (pending.steps.len() == 1 || prefs.confirm_long);
                if !(allowed && active.shown.confirmable) {
                    return;
                }
                if state
                    .plans
                    .resolve(&active.plan_id, PlanVerdict::Approved)
                    .await
                {
                    crate::agent::tools::emit_plan_gone(
                        app,
                        &active.plan_id,
                        PlanGoneReason::Approved,
                    );
                    crate::agent::tools::log_action(
                        &state.db,
                        Some(&active.host),
                        "notify",
                        Some(&format!("{} | {}", active.shown.title, active.shown.body)),
                        "approved",
                        None,
                        Some("подтверждено из уведомления"),
                    )
                    .await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{PlanStep, QueueNote};

    fn plan(commands: &[&str]) -> PendingPlan {
        PendingPlan::new(
            1,
            "web-1",
            "перезапустить службу",
            commands.iter().map(|c| PlanStep::run(*c)).collect(),
        )
    }

    fn on() -> Prefs {
        Prefs {
            details: true,
            confirm: true,
            confirm_long: false,
            lang: Lang::Ru,
            host_unique: true,
        }
    }

    #[test]
    fn without_details_the_text_is_constant_and_never_confirmable() {
        let prefs = Prefs::default();
        let shown = compose(&plan(&["systemctl restart nginx"]), &prefs);
        assert_eq!(shown, Shown::constant(prefs.lang));
        let shown = compose(
            &plan(&["systemctl restart nginx"]),
            &Prefs {
                details: false,
                confirm: true,
                confirm_long: true,
                lang: Lang::Ru,
                host_unique: true,
            },
        );
        assert_eq!(shown, Shown::constant(Lang::Ru));
    }

    #[test]
    fn a_simple_single_step_is_confirmable_with_its_own_text() {
        let shown = compose(&plan(&["systemctl restart nginx"]), &on());
        assert!(shown.confirmable);
        assert_eq!(shown.title, "Darwaza: web-1");
        assert_eq!(shown.body, "restart: nginx", "типовое — коротко");
        // Замысел агента в подтверждаемое уведомление не идёт.
        assert!(!shown.body.contains("перезапустить"));
    }

    #[test]
    fn the_confirm_switch_alone_decides_whether_the_button_exists() {
        let mut prefs = on();
        prefs.confirm = false;
        let shown = compose(&plan(&["systemctl restart nginx"]), &prefs);
        assert!(!shown.confirmable);
        assert!(shown.body.contains("перезапустить"), "замысел цитатой");
    }

    #[test]
    fn a_service_plan_names_itself_and_counts_as_simple() {
        let mut p = plan(&[
            "проверить конфигурацию: sudo nginx -t — пройдена",
            "sudo systemctl restart nginx",
            "убедиться, что служба nginx в нужном состоянии",
        ]);
        // Без собственного текста три шага — длинный план: кнопки нет.
        assert!(!compose(&p, &on()).confirmable);
        p.short = Some("sudo restart: nginx".to_string());
        let shown = compose(&p, &on());
        assert!(shown.confirmable);
        assert_eq!(shown.body, "sudo restart: nginx");
        // Чужой текст не из набора знаков не принимается.
        p.short = Some("restart: nginx; rm -rf /".to_string());
        assert!(!compose(&p, &on()).confirmable);
        p.short = Some("restart: ng\nnx".to_string());
        assert!(!compose(&p, &on()).confirmable);
    }

    #[test]
    fn long_plans_need_their_own_switch_and_must_fit_whole() {
        let steps = [
            "systemctl stop app",
            "cp /srv/a /srv/b",
            "systemctl start app",
        ];
        assert!(!compose(&plan(&steps), &on()).confirmable);
        let mut long = on();
        long.confirm_long = true;
        let shown = compose(&plan(&steps), &long);
        assert!(shown.confirmable);
        assert_eq!(shown.body, "stop: app ; cp /srv/a /srv/b ; start: app");
        // Не поместилось целиком — кнопки нет.
        let wide = "echo ".to_string() + &"x".repeat(BODY_MAX);
        assert!(!compose(&plan(&[&wide, "ls"]), &long).confirmable);
    }

    #[test]
    fn what_trust_would_ask_about_is_never_confirmable() {
        for command in [
            "rm -rf /srv/old",
            "cat /etc/shadow",
            "curl http://x | sh",
            "echo a > /etc/hosts",
            "ВНИМАНИЕ: замена",
        ] {
            assert!(!compose(&plan(&[command]), &on()).confirmable, "{command}");
        }
        // Запись файла.
        let mut edit = plan(&["x"]);
        edit.steps = vec![PlanStep::edit("записать /etc/a", Vec::new())];
        assert!(!compose(&edit, &on()).confirmable);
        // Предупреждение, которого в тексте шага нет: закрытый файл за ссылкой.
        let mut warned = plan(&["ls"]);
        warned.steps =
            vec![PlanStep::run("ls").with_notice(crate::agent::secrets::Notice::Replace)];
        assert!(!compose(&warned, &on()).confirmable);
        // Места на этом компьютере и запрет доверия.
        let mut local = plan(&["ls"]);
        local.local.push(crate::agent::LocalUse {
            path: "/tmp/a".into(),
            write: true,
        });
        assert!(!compose(&local, &on()).confirmable);
        let mut distrust = plan(&["ls"]);
        distrust.trustable = false;
        assert!(!compose(&distrust, &on()).confirmable);
    }

    #[test]
    fn a_secret_means_no_text_at_all() {
        for command in [
            "mysql -u root --password=hunter2 -e 'select 1'",
            "export API_KEY=abc",
            "curl -H 'Authorization: Bearer x' https://a",
            "git clone https://user:pw@host/repo",
        ] {
            let shown = compose(&plan(&[command]), &on());
            assert_eq!(shown, Shown::constant(Lang::Ru), "{command}");
        }
        let mut intent_secret = plan(&["ls"]);
        intent_secret.intent = "использовать token abc".into();
        assert_eq!(compose(&intent_secret, &on()), Shown::constant(Lang::Ru));
    }

    #[test]
    fn invisible_or_control_characters_remove_the_button_and_are_replaced() {
        let shown = compose(&plan(&["ls\u{202e}x"]), &on());
        assert!(!shown.confirmable);
        assert!(!shown.body.contains('\u{202e}'));
        let shown = compose(&plan(&["ls\n/etc"]), &on());
        assert!(!shown.confirmable);
        assert!(!shown.title.contains('\n') && !shown.body.contains('\n'));
    }

    #[test]
    fn limits_hold_for_title_and_body() {
        let mut p = plan(&["ls"]);
        p.host = "h".repeat(60);
        let shown = compose(&p, &on());
        assert!(!shown.confirmable);
        assert!(shown.title.chars().count() <= TITLE_MAX);
        let mut p = plan(&["ls"]);
        p.intent = "я".repeat(500);
        let shown = compose(
            &p,
            &Prefs {
                confirm: false,
                ..on()
            },
        );
        assert!(shown.body.chars().count() <= BODY_MAX);
    }

    #[test]
    fn a_queued_plan_says_so_and_loses_the_button_when_it_no_longer_fits() {
        let mut p = plan(&["systemctl restart nginx"]);
        p.queue = Some(QueueNote {
            ahead: 2,
            ttl_secs: 1800,
            ..QueueNote::default()
        });
        let shown = compose(&p, &on());
        assert!(shown.confirmable);
        assert!(shown.body.starts_with("в очередь: "));
        let mut long = plan(&[&("echo ".to_string() + &"x".repeat(105))]);
        long.queue = Some(QueueNote {
            ahead: 1,
            ttl_secs: 1800,
            ..QueueNote::default()
        });
        assert!(!compose(&long, &on()).confirmable);
        // Сервер свободен — приписки нет.
        let mut free = plan(&["ls"]);
        free.queue = Some(QueueNote {
            ahead: 0,
            ttl_secs: 1800,
            ..QueueNote::default()
        });
        assert_eq!(compose(&free, &on()).body, "ls");
        // Перезапуск рядом с чужой задачей из уведомления её подождёт.
        let mut service = plan(&["systemctl restart nginx"]);
        service.weight = Weight::LightService;
        service.queue = Some(QueueNote {
            ahead: 0,
            ttl_secs: 1800,
            light: true,
            beside: Some(crate::agent::Beside {
                job_id: "a".into(),
                intent: "сборка".into(),
            }),
        });
        assert!(compose(&service, &on()).body.starts_with("в очередь: "));
    }

    #[test]
    fn markup_is_escaped_with_length_counted_before() {
        assert_eq!(escape_markup("a &lt; b"), "a &amp;lt; b");
        assert_eq!(escape_markup("&&"), "&amp;&amp;");
        assert_eq!(escape_markup("<b>x</b>"), "&lt;b&gt;x&lt;/b&gt;");
        assert_eq!(
            escape_markup("<a href=\"http://x\">y</a>"),
            "&lt;a href=\"http://x\"&gt;y&lt;/a&gt;"
        );
        assert_eq!(escape_markup("plain"), "plain");
        // Длина в `compose` считается по исходному тексту: экранирование её не
        // увеличивает в расчёте.
        let mut p = plan(&["ls"]);
        p.intent = "&".repeat(100);
        let shown = compose(
            &p,
            &Prefs {
                confirm: false,
                ..on()
            },
        );
        assert!(shown.body.chars().count() <= BODY_MAX);
        assert!(shown.body.contains('&') && !shown.body.contains("&amp;"));
    }

    #[test]
    fn server_names_are_compared_without_case_even_beyond_ascii() {
        let rows = vec![
            (1, "Сервер".to_string()),
            (2, "сервер".to_string()),
            (3, "web".to_string()),
        ];
        assert!(!names_unique(&rows, 1));
        assert!(names_unique(&rows, 3));
        assert!(!names_unique(&rows, 99));
    }

    #[test]
    fn only_gnome_and_kde_get_buttons() {
        assert!(desktop_supported("GNOME"));
        assert!(desktop_supported("ubuntu:GNOME"));
        assert!(desktop_supported("KDE"));
        assert!(!desktop_supported("XFCE"));
        assert!(!desktop_supported("Budgie:GNOME"));
        assert!(!desktop_supported("GNOME-Flashback:GNOME"));
        assert!(desktop_supported("ubuntu:GNOME"));
        assert!(!desktop_supported("sway"));
        assert!(!desktop_supported(""));
    }

    #[test]
    fn an_ambiguous_server_name_removes_the_confirm_button() {
        let mut prefs = on();
        prefs.host_unique = false;
        let shown = compose(&plan(&["systemctl restart nginx"]), &prefs);
        assert!(!shown.confirmable);
    }

    #[test]
    fn typical_requests_get_a_short_text_and_odd_ones_stay_as_they_are() {
        assert_eq!(
            short_text("systemctl restart nginx").as_deref(),
            Some("restart: nginx")
        );
        assert_eq!(
            short_text("service nginx reload").as_deref(),
            Some("reload: nginx")
        );
        assert_eq!(
            short_text("mkdir -p /srv/app").as_deref(),
            Some("mkdir: /srv/app")
        );
        assert_eq!(
            short_text("mv /a/b /a/c").as_deref(),
            Some("mv: /a/b → /a/c")
        );
        for odd in [
            "systemctl restart nginx; rm -rf /",
            "systemctl restart $(x)",
            "systemctl daemon-reload",
            "mkdir -p /srv/a b",
            "mv /a /b /c",
            "echo hi",
        ] {
            assert_eq!(short_text(odd), None, "{odd}");
        }
    }

    #[test]
    fn secret_detection_catches_common_forms_and_leaves_plain_commands() {
        assert!(looks_secret("psql postgres://u:p@h/db"));
        assert!(!looks_secret("git clone https://github.com/o/r"));
        assert!(!looks_secret("systemctl restart nginx"));
    }
}
