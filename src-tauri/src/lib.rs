pub mod agent;
pub mod audit;
mod app_menu;
mod attention;
mod notify_actions;
mod notify_text;
mod ci;
mod commands;
mod connection_log;
mod crash;
mod crypto;
mod download_mark;
mod drag_out;
pub mod db;
pub mod errors;
mod exit_guard;
mod file_bookmarks;
mod feed;
mod file_edit;
mod forwarding;
mod host_meta;
mod traces;
pub mod keyring_store;
mod known_hosts;
mod master;
mod metrics;
mod paths;
mod preview;
mod raise;
pub mod protect;
#[cfg(windows)]
pub mod winsec;
mod pty;
pub mod recording;
pub mod recovery_key;
mod secrets;
mod sftp;
mod ssh;
mod startup;
pub mod sync;
mod totp;
pub mod transfers;

use sqlx::SqlitePool;
use std::path::PathBuf;
use std::time::Duration;
use tauri::{Manager, RunEvent};
use tracing::{error, info, warn};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

pub struct AppState {
    pub db: SqlitePool,
    pub ssh: ssh::SshManager,
    pub forwards: forwarding::ForwardManager,
    pub master: master::MasterKeyring,
    pub transfers: transfers::TransferManager,
    /// Файлы сервера, открытые в своём редакторе (#132).
    pub edits: file_edit::EditManager,
    /// Файлы сервера, подготовленные к перетаскиванию наружу (#124).
    pub drags: drag_out::DragManager,
    /// Имена владельцев файлов на серверах — для списка файлов.
    pub owner_names: sftp::owners::RemoteNames,
    /// Планы агента, ожидающие решения человека (#205).
    pub plans: agent::PlanQueue,
    /// Очередь подтверждённых задач агента по серверам (#318). Только в памяти.
    pub queue: agent::queue::AgentQueue,
    /// «Доверие на время»: серверы, где агент идёт без окна подтверждения.
    /// Только в памяти (#307).
    pub trust: agent::trust::TrustState,
    /// Вход в аккаунт синхронизации (#190-195).
    pub sync: sync::session::SyncSession,
}

/// Показать и сфокусировать окно уже запущенного приложения.
///
/// Окно могло быть свёрнуто, скрыто в трей или просто закрыто другими:
/// повторный запуск из лаунчера должен вернуть человека к нему, а не молча
/// ничего не сделать.
fn raise_main_window(app: &tauri::AppHandle) {
    // Токен активации — у только что запущенного процесса, а не у этого:
    // он оставил его файлом (`raise::stash_launch_token`).
    raise::raise(app, raise::take_launch_token());
}

/// Поднять канал для агента (#202).
///
/// Строго ПОСЛЕ регистрации состояния: обработчик достаёт из него базу и
/// менеджер сессий, и запущенный раньше он падал бы на первом же запросе.
///
/// Неудача канала **не мешает приложению работать**. Агент — дополнение, а
/// не условие: человек, у которого занят сокет или нет прав на каталог,
/// должен спокойно подключаться к своим серверам, а не смотреть на отказ
/// запуска.
async fn start_agent_channel(handle: &tauri::AppHandle) {
    let token = match agent::ensure_token() {
        Ok(token) => token,
        Err(e) => {
            warn!(target: "agent", "канал не поднят, нет токена: {e:#}");
            return;
        }
    };

    let tools = std::sync::Arc::new(agent::tools::Tools::new(handle.clone()));
    match agent::serve(tools, token).await {
        Ok(path) => info!(target: "agent", "канал агента открыт: {}", path.display()),
        Err(e) => warn!(target: "agent", "канал агента не открыт: {e:#}"),
    }
}

/// Каталог для логов: предпочтение XDG_STATE_HOME, иначе data_dir.
///
/// Закрыт от других пользователей компьютера: в журнале имена хостов, адреса
/// и пути. Закрыт и сам каталог состояния — там же токен агента и отчёты о
/// сбоях. Журнал ещё не запущен, поэтому неудача здесь молчит: без закрытого
/// каталога журнал не пишем вовсе, только в stderr.
fn log_dir() -> Option<PathBuf> {
    let state = paths::state_dir().ok()?;
    paths::ensure_private_dir(&state).ok()?;
    let dir = state.join("log");
    paths::ensure_private_tree(&dir).ok()?;
    Some(dir)
}

/// Инициализирует tracing с двумя выходами: stderr (ANSI) и daily-ротированный
/// файл `app.log.YYYY-MM-DD` в state_dir.
///
/// Возвращает `WorkerGuard` — его нужно держать живым на всё время работы app,
/// иначе non-blocking writer может потерять последние записи при выходе.
fn init_logging() -> Option<WorkerGuard> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let stderr_layer = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);

    match log_dir() {
        Some(dir) => {
            let file_appender = tracing_appender::rolling::daily(&dir, "app.log");
            let (file_writer, guard) = tracing_appender::non_blocking(file_appender);
            let file_layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(file_writer);

            tracing_subscriber::registry()
                .with(filter)
                .with(stderr_layer)
                .with(file_layer)
                .init();
            info!(target: "logging", "logs writing to {}", dir.display());
            Some(guard)
        }
        None => {
            tracing_subscriber::registry()
                .with(filter)
                .with(stderr_layer)
                .init();
            None
        }
    }
}

/// Software-рендеринг там, где нет доступного GPU.
///
/// Без DRM-устройства (VM без GPU-проброса, headless-сервер, контейнер) Mesa
/// зависает при создании GL-контекста для WebKit: окно открывается **чёрным**,
/// `setup()` до инициализации БД не доходит, приложение выглядит намертво
/// повисшим. Проверено на чистой Ubuntu 24.04 (#078a): с
/// `LIBGL_ALWAYS_SOFTWARE=1` старт занимает 2 секунды, без него не стартует
/// вообще.
///
/// На системах с GPU (`/dev/dri` на месте) ничего не меняем — там аппаратный
/// рендеринг работает и он быстрее. Переменную, выставленную пользователем
/// вручную, тоже не трогаем.
#[cfg(target_os = "linux")]
fn ensure_software_gl_fallback() {
    if std::env::var_os("LIBGL_ALWAYS_SOFTWARE").is_some() {
        return;
    }
    if !std::path::Path::new("/dev/dri").exists() {
        std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
        info!(
            target: "startup",
            "/dev/dri не найден — включаю software-рендеринг (LIBGL_ALWAYS_SOFTWARE=1)"
        );
    }
}

/// Корректно закрыть все активные SSH-сессии перед выходом.
/// Шлём Disconnect в каждый mpsc → backend задачи отправят SSH disconnect
/// и закроют сокеты. Ждём короткий тайм-аут, дальше OS закроет всё что осталось.
async fn shutdown_sessions(manager: &ssh::SshManager) {
    let sessions = manager.snapshot().await;
    if sessions.is_empty() {
        return;
    }
    info!(target: "shutdown", "closing {} active session(s)", sessions.len());
    for s in sessions {
        if let Err(e) = manager
            .send_cmd(s.session_id, ssh::session::SessionCmd::Disconnect)
            .await
        {
            // norm — сессия могла уже сама завершиться
            tracing::debug!(target: "shutdown", "disconnect cmd for {}: {e}", s.session_id);
        }
    }
    // Дать backend-таскам ~300мс на отправку SSH disconnect и закрытие TCP.
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // _log_guard держим живым до конца run() чтобы non-blocking writer
    // успел сбросить буфер при выходе.
    let _log_guard = init_logging();

    // Токен активации, выданный лаунчером этому процессу: если он окажется
    // вторым экземпляром, работающий поднимет окно с этим токеном.
    raise::stash_launch_token();

    // Хук ставим до всего остального: паника на раннем старте тоже должна
    // попасть в отчёт, если сбор включён.
    crash::install_hook();

    // Перенос данных из-под прежнего имени продукта — до открытия базы,
    // иначе она создастся пустой в новом каталоге, а старая останется
    // лежать рядом никем не замеченной.
    paths::migrate_from_legacy_name();
    // Записи сеансов с %APPDATA% в локальный каталог: один раз, не на потоке терминала.
    #[cfg(windows)]
    std::thread::spawn(recording::migrate_roaming_recordings);

    // Временные копии файлов сервера от прошлого запуска больше не нужны.
    file_edit::clean_leftovers();
    drag_out::clean_leftovers();
    // Недокачанные файлы, которых не повторяли неделю (ревью 2026-12-04, D3).
    if let Ok(dir) = transfers::resume::parts_dir() {
        transfers::resume::clean_stale(&dir, std::time::SystemTime::now());
    }

    // До создания окна: GTK/WebKit подхватывают переменную при инициализации.
    #[cfg(target_os = "linux")]
    ensure_software_gl_fallback();

    let builder = tauri::Builder::default()
        // Один экземпляр. Регистрируется ПЕРВЫМ: плагин должен перехватить
        // повторный запуск до того, как остальное успеет поднять окно, базу и
        // сокет агента, — иначе второй процесс успел бы занять их раньше, чем
        // поймёт, что он второй. Второй экземпляр сразу завершается, а первому
        // приходит вызов ниже: поднять и сфокусировать окно.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            raise_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        // Проверка обновлений (#164). Плагин ничего не делает сам: он даёт
        // команды, которые зовёт интерфейс. Скачивание и установка — только по
        // кнопке; узнать о новой версии интерфейс может и сам, раз в сутки
        // (#355, src/lib/updateCheck.ts), это выключается в «О программе».
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Уведомление «ждут решения» (#252): текст без деталей, см. attention.rs.
        .plugin(tauri_plugin_notification::init());
    // ⌘W на Mac должен закрывать вкладку, а не окно: см. app_menu.rs.
    #[cfg(target_os = "macos")]
    let builder = builder.menu(app_menu::build).on_menu_event(|app, event| {
        if event.id().as_ref() == app_menu::QUIT_ID {
            exit_guard::quit(app);
        }
    });
    let app = builder
        .on_page_load(|webview, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                commands::stop_all_metrics_watchers(webview.app_handle().clone());
                commands::stop_all_ci_watchers();
            }
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::Focused(true) => attention::clear(window.app_handle()),
            // Крестик, Alt+F4, «Закрыть» в панели задач: спросить, если есть что терять.
            tauri::WindowEvent::CloseRequested { api, .. } => {
                if window.label() == "main" && exit_guard::hold(window.app_handle()) {
                    api.prevent_close();
                }
            }
            _ => {}
        })
        .setup(|app| {
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match db::init_pool().await {
                    Ok(pool) => {
                        // Поднимаем сохранённое согласие на сбор отчётов:
                        // panic-хук читает только память, в БД он не полезет.
                        if let Ok(Some((value,))) = sqlx::query_as::<_, (String,)>(
                            "SELECT value FROM settings WHERE key = ?1",
                        )
                        .bind(crash::SETTING_KEY)
                        .fetch_optional(&pool)
                        .await
                        {
                            crash::set_enabled(value == "true");
                        }

                        handle.manage(AppState {
                            db: pool,
                            ssh: ssh::SshManager::new(),
                            forwards: forwarding::ForwardManager::new(),
                            master: master::MasterKeyring::new(),
                            transfers: transfers::TransferManager::new(),
                            edits: file_edit::EditManager::new(),
                            drags: drag_out::DragManager::new(),
                            owner_names: Default::default(),
                            plans: agent::PlanQueue::new(),
                            queue: agent::queue::AgentQueue::new(),
                            trust: agent::trust::TrustState::new(),
                            sync: sync::session::SyncSession::new(),
                        });

                        // Уведомления о законченных сборках CI (#183): задача спит,
                        // пока нет связей и настройка не «выкл».
                        commands::spawn_ci_notifier(handle.clone());

                        // Однократный перенос паролей keyring со старого имени
                        // службы: чтение переносит только прочитанное.
                        {
                            let state = handle.state::<AppState>();
                            secrets::sweep_legacy_keyring(&state.db).await;
                        }

                        // Вход в синхронизацию после перезапуска (#270): без
                        // мастер-пароля всё лежит в keyring и читается сразу; с
                        // ним вызов ничего не найдёт, а восстановит
                        // разблокировка. Отдельной задачей: keyring может
                        // спрашивать пароль, и окно не должно его ждать.
                        {
                            let handle = handle.clone();
                            tauri::async_runtime::spawn(async move {
                                let state = handle.state::<AppState>();
                                commands::sync::restore_login(&handle, &state).await;
                            });
                        }

                        start_agent_channel(&handle).await;
                        // Синхронизация по расписанию. Строго после
                        // регистрации состояния: задача берёт из него базу и
                        // сессию.
                        sync::schedule::spawn(handle.clone());
                        // Лента уязвимостей: при запуске и раз в 6 часов; без
                        // открытых ключей в программе запросов нет.
                        commands::feed::spawn(handle.clone());
                    }
                    Err(e) => {
                        error!(target: "db", "failed to init db: {e:#}");
                        // Окно уже открыто и будет работать как ни в чём не
                        // бывало — без состояния, то есть никак. Человеку об
                        // этом говорим прямо, а не оставляем ему разбираться
                        // по сообщению про `state` (#168).
                        startup::record(&handle, format!("{e:#}"));
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            startup::startup_failure,
            exit_guard::exit_state,
            exit_guard::exit_shown,
            exit_guard::exit_confirm,
            commands::ping,
            commands::groups_list,
            commands::groups_create,
            commands::groups_update,
            commands::groups_remove,
            commands::hosts_list,
            commands::hosts_get,
            commands::hosts_create,
            commands::hosts_update,
            commands::hosts_remove,
            commands::ssh_config_preview,
            commands::traces_check,
            commands::traces_check_full,
            commands::feed_status,
            commands::feed_refresh,
            commands::feed_check_host,
            commands::feed_host_result,
            commands::feed_told,
            commands::feed_fix_prepare,
            commands::feed_lists_prepare,
            commands::feed_fix_run,
            commands::feed_fix_stop,
            commands::feed_fix_state,
            commands::traces_findings,
            commands::snapshot_accept,
            commands::traces_set_host,
            commands::traces_enabled,
            commands::traces_host_pref,
            commands::snapshot_review,
            commands::snapshot_rebase,
            commands::attacks_confirm_logins,
            commands::attacks_scan,
            commands::attacks_scan_full,
            commands::identities_list,
            commands::identities_used_by,
            commands::identities_get,
            commands::identities_create,
            commands::identities_update,
            commands::identities_remove,
            commands::identities_remove_unused_passwords,
            commands::identity_set_password,
            commands::identity_set_passphrase,
            commands::ssh_connect,
            commands::metrics_watch,
            commands::metrics_buffer,
            commands::metrics_history,
            commands::metrics_clear,
            commands::audit_start,
            commands::audit_cancel,
            commands::audit_last,
            commands::ci_token_inspect,
            commands::ci_tokens_list,
            commands::ci_token_add,
            commands::ci_token_check,
            commands::ci_token_remove,
            commands::ci_token_create_url,
            commands::ci_links_list,
            commands::ci_link_add,
            commands::ci_link_update,
            commands::ci_link_remove,
            commands::ci_runs,
            commands::ci_jobs,
            commands::ci_watch,
            commands::ci_latest,
            commands::ci_run_open,
            commands::ci_job_log,
            commands::ci_actions_state,
            commands::ci_action_prepare,
            commands::ci_action_confirm,
            commands::ci_action_dismiss,
            commands::sftp_connect,
            commands::ssh_send,
            commands::ssh_resize,
            commands::ssh_latency,
            commands::ssh_disconnect,
            commands::ssh_active_sessions,
            commands::ssh_accept_host_key,
            commands::ssh_reject_host_key,
            commands::ssh_submit_auth_prompt,
            commands::ssh_cancel_auth_prompt,
            commands::known_hosts_list,
            commands::known_hosts_remove,
            commands::known_hosts_clear,
            commands::known_hosts_import_preview,
            commands::known_hosts_import,
            commands::attention_event,
            commands::settings_get,
            commands::settings_set,
            commands::settings_remove,
            commands::settings_all,
            commands::system_fonts,
            commands::hosts_probe,
            commands::onboarding_needed,
            commands::onboarding_done,
            commands::recovery_key_save,
            commands::connection_logs_list,
            commands::connection_history,
            commands::hosts_popular,
            commands::host_unlinked_recordings,
            commands::agent_log_list,
            commands::agent_unattended_summary,
            commands::agent_unattended_list,
            commands::agent_unattended_mark_seen,
            commands::logs_dir,
            commands::logs_open_dir,
            commands::sync_status,
            commands::sync_set_endpoint,
            commands::sync_register,
            commands::sync_login,
            commands::sync_logout,
            commands::sync_recovery_issue,
            commands::sync_recover,
            commands::sync_now,
            commands::sync_restored_list,
            commands::sync_restored_clear,
            commands::protect::protect_catalog,
            commands::protect::protect_prepare,
            commands::protect::protect_prepare_removal,
            commands::protect::protect_preview,
            commands::protect::protect_run,
            commands::protect::protect_cancel,
            commands::protect::protect_cleanup,
            commands::protect::protect_history,
            commands::protect::protect_state,
            commands::sync_allow_mass_delete,
            commands::sync_restorable,
            commands::sync_restore,
            commands::sync_dismiss_old_version_edits,
            commands::sync_overwrite_old_version_edit,
            commands::sync_overwrite_refused_record,
            commands::sync_recreate_record,
            commands::sync_dismiss_refused_records,
            commands::sync_first_run_question,
            // sync_apply_first_choice снята с регистрации, пока окно первого
            // входа не вызывает её (#306, #313): команда без вызывающего —
            // лишняя поверхность.
            commands::agent_sudo_list_check,
            commands::agent_plans_pending,
            commands::agent_plan_approve,
            commands::agent_plan_reject,
            commands::agent_plans_reject_all,
            commands::agent_queue_get,
            commands::agent_queue_all,
            commands::agent_queue_set,
            commands::agent_queue_pause,
            commands::agent_queue_cancel,
            commands::agent_queue_run_now,
            commands::agent_queue_advice,
            commands::agent_trust_list,
            commands::agent_trust_grant,
            commands::agent_trust_revoke,
            commands::agent_trust_dirs_get,
            commands::agent_trust_dirs_set,
            commands::agent_replaced_get,
            commands::agent_replaced_ack,
            commands::snippets_list,
            commands::snippets_get,
            commands::snippets_create,
            commands::snippets_update,
            commands::snippets_remove,
            commands::sftp_home,
            commands::sftp_list,
            commands::sftp_list_counted,
            commands::sftp_parent,
            commands::sftp_mkdir,
            commands::sftp_remove,
            commands::sftp_tree_stat,
            commands::sftp_remove_tree,
            commands::sftp_rename,
            commands::sftp_preview,
            commands::local_preview,
            commands::sftp_stat,
            commands::sftp_chmod,
            commands::sftp_put_clipboard_image,
            commands::sftp_close,
            commands::sftp_root_open,
            commands::drag_prepare,
            commands::drag_discard,
            commands::drag_start,
            commands::sftp_edit_open,
            commands::sftp_edit_resolve,
            commands::sftp_edit_stop,
            commands::sftp_edit_list,
            commands::local_home,
            commands::local_parent,
            commands::local_list,
            commands::clipboard::clipboard_read_text,
            commands::clipboard::clipboard_write_text,
            commands::clipboard::clipboard_read_image,
            commands::local_mkdir,
            commands::local_rename,
            commands::local_stat,
            commands::local_chmod,
            commands::local_remove,
            commands::local_tree_stat,
            commands::local_remove_tree,
            commands::port_forwards_list,
            commands::port_forwards_create,
            commands::port_forwards_update,
            commands::port_forwards_remove,
            commands::port_forward_start,
            commands::port_forward_stop,
            commands::port_forwards_active,
            commands::master_status,
            commands::master_recovery_issue,
            commands::master_recover,
            commands::secrets_place,
            commands::master_enable,
            commands::master_disable,
            commands::master_unlock,
            commands::master_lock,
            commands::master_change_password,
            commands::master_totp_begin,
            commands::master_totp_confirm,
            commands::master_totp_disable,
            commands::session_recording_start,
            commands::session_recording_stop,
            commands::recordings_list,
            commands::recordings_remove,
            commands::recording_read,
            commands::recordings_active,
            commands::recordings_total_size,
            commands::recordings_dir,
            commands::transfer_tree,
            commands::transfer_cancel,
            commands::files_search,
            commands::files_search_cancel,
            commands::file_bookmarks_list,
            commands::file_bookmarks_add,
            commands::file_bookmarks_remove,
            commands::file_bookmarks_rename,
            commands::transfers_download_dir,
            commands::crash_reports_enabled,
            commands::crash_reports_set_enabled,
            commands::crash_reports_list,
            commands::crash_report_read,
            commands::crash_report_remove,
            commands::crash_reports_dir,
            commands::crash_endpoint_get,
            commands::crash_endpoint_set,
            commands::crash_report_send,
            commands::crash_report_export,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|handle, event| {
        // Graceful shutdown: при выходе из приложения корректно закрываем все
        // активные SSH-сессии прежде чем процесс умрёт.
        if let RunEvent::ExitRequested { .. } = event {
            if let Some(state) = handle.try_state::<AppState>() {
                let manager = state.ssh.clone();
                let plans = state.plans.clone();
                let queue = state.queue.clone();
                tauri::async_runtime::block_on(async move {
                    // Каким бы путём ни выходили, планы агента больше не подтвердить,
                    // а ждущие в очереди не начнутся.
                    plans.close().await;
                    queue.close();
                    // Зависшая сессия не должна мешать программе закрыться.
                    let limit = Duration::from_secs(2);
                    if tokio::time::timeout(limit, shutdown_sessions(&manager))
                        .await
                        .is_err()
                    {
                        warn!(target: "shutdown", "сессии не закрылись за {limit:?}: выходим так");
                    }
                });
            }
        }
    });
}
