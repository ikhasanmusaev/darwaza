//! Ответ человека на планы агента (#205, #206).
//!
//! Окно спрашивает, что ждёт решения, и отвечает. Ничего больше: сам план
//! составляет агент, выполняет — сторона инструментов.

use crate::agent::tools::emit_plan_gone;
use crate::agent::trust::{self, TrustInfo};
use crate::agent::{PendingPlan, PlanGoneReason, PlanVerdict};
use crate::AppState;
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::info;

#[tauri::command]
pub async fn agent_plans_pending(state: State<'_, AppState>) -> Result<Vec<PendingPlan>, String> {
    Ok(state.plans.list().await)
}

/// Какие строки списка `sudo` приложение не выполнит. Только проверка: к
/// серверу не обращается, ничего не сохраняет.
#[tauri::command]
pub async fn agent_sudo_list_check(
    lines: Vec<String>,
) -> Result<Vec<crate::agent::safety::SudoLineProblem>, String> {
    Ok(crate::agent::safety::sudo_list_problems(&lines))
}

/// Подтвердить план.
///
/// `false` означает, что плана уже нет: агент не дождался и ушёл, или
/// подтвердили дважды. Это не ошибка — окну надо просто убрать карточку.
///
/// `beside_job_id` — номер идущей задачи, которая была названа в окне в момент
/// нажатия (`queue.beside.jobId`); `null` — не названа.
#[tauri::command]
pub async fn agent_plan_approve(
    state: State<'_, AppState>,
    id: String,
    beside_job_id: Option<String>,
) -> Result<bool, String> {
    let verdict = match beside_job_id {
        Some(job) => PlanVerdict::ApprovedBeside(job),
        None => PlanVerdict::Approved,
    };
    let answered = state.plans.resolve(&id, verdict).await;
    crate::notify_actions::close_for_plan(&id);
    info!(target: "agent", "план {id} подтверждён: {answered}");
    Ok(answered)
}

#[tauri::command]
pub async fn agent_plan_reject(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<bool, String> {
    let answered = state.plans.resolve(&id, PlanVerdict::Rejected).await;
    info!(target: "agent", "план {id} отклонён: {answered}");
    emit_plan_gone(&app, &id, PlanGoneReason::Rejected);
    Ok(answered)
}

/// Отклонить всё разом — «стоп» на случай, когда агент делает не то.
///
/// Именно отклонить, а не забыть: агент должен узнать, что ему отказали, а
/// не остаться ждать ответа навсегда.
#[tauri::command]
pub async fn agent_plans_reject_all(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    let ids = state.plans.reject_all().await;
    for id in &ids {
        emit_plan_gone(&app, id, PlanGoneReason::Rejected);
    }
    // «Отключить агента от всего» снимает и подтверждённое, что ждёт в очереди.
    for host_id in state.queue.clear_all("агент отключён человеком") {
        crate::agent::queue::emit_snapshot(&app, &state.queue, host_id);
    }
    let count = ids.len();
    info!(target: "agent", "отклонено планов разом: {count}");
    Ok(count)
}

// ─────────────────────────────────────────────────────────────────────────
// «Доверие на время» (#307)
// ─────────────────────────────────────────────────────────────────────────
//
// Эти команды зовёт только окно приложения. Агент до них не достаёт: его
// протокол (`agent::tools::handle`) такого метода не знает.

/// Сообщить окну, что список доверий изменился.
pub fn announce_trust(app: &AppHandle, state: &AppState) {
    let list = state
        .trust
        .list(std::time::Instant::now(), chrono::Utc::now().timestamp_millis());
    if let Err(e) = app.emit(trust::EVENT, &list) {
        tracing::warn!(target: "agent", "не удалось сообщить окну о доверии: {e}");
    }
}

/// Снять всё доверие и очистить очередь агента: выход из аккаунта, блокировка
/// хранилища, смена аккаунта. Подтверждённое прежним входом не должно ждать в
/// очереди и стартовать под другим.
pub fn revoke_all_trust(app: &AppHandle, state: &AppState) {
    clear_agent_queue(app, state, "смена входа или блокировка хранилища");
    if state.trust.revoke_all() {
        info!(target: "agent", "доверие на время снято со всех серверов");
        announce_trust(app, state);
    }
}

/// Снять ждущие задачи очереди агента и сообщить окну.
pub fn clear_agent_queue(app: &AppHandle, state: &AppState, reason: &str) {
    for host_id in state.queue.clear_all(reason) {
        crate::agent::queue::emit_snapshot(app, &state.queue, host_id);
    }
}

#[tauri::command]
pub async fn agent_trust_list(state: State<'_, AppState>) -> Result<Vec<TrustInfo>, String> {
    Ok(state
        .trust
        .list(std::time::Instant::now(), chrono::Utc::now().timestamp_millis()))
}

/// Включить доверие серверу на 15 минут, час или 4 часа.
///
/// Сервер должен быть открыт агенту: доверять тому, кто сюда не допущен, нечем.
#[tauri::command]
pub async fn agent_trust_grant(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
    minutes: u64,
) -> Result<TrustInfo, String> {
    let allowed: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM hosts WHERE id = ?1 AND agent_access = 1")
            .bind(host_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| e.to_string())?;
    if allowed.is_none() {
        return Err("errors.trustHostNotAgent".to_string());
    }
    let fingerprint = trust::host_fingerprint(&state.db, host_id)
        .await
        .ok_or_else(|| "errors.trustHostMissing".to_string())?;
    let info = state.trust.grant(
        host_id,
        minutes,
        std::time::Instant::now(),
        chrono::Utc::now().timestamp_millis(),
        fingerprint,
    )?;
    info!(target: "agent", "доверие на время: сервер {host_id}, {minutes} мин");
    // В журнал агента: когда человек включил доверие и на какой срок.
    let name: Option<(String,)> = sqlx::query_as("SELECT name FROM hosts WHERE id = ?1")
        .bind(host_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
    let detail = format!("доверие на время включено на {minutes} мин");
    crate::agent::tools::log_action(
        &state.db,
        name.as_ref().map(|n| n.0.as_str()),
        "trust_on",
        Some(&detail),
        "ok",
        None,
        None,
    )
    .await;
    announce_trust(&app, &state);

    // Конец срока: окно и так считает отсчёт само, но список в нём должен
    // обновиться, даже если человек ничего не нажимал.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(minutes * 60 + 1)).await;
        let state = handle.state::<AppState>();
        if state
            .trust
            .sweep(std::time::Instant::now(), chrono::Utc::now().timestamp_millis())
        {
            announce_trust(&handle, &state);
        }
    });
    Ok(info)
}

#[tauri::command]
pub async fn agent_trust_revoke(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<bool, String> {
    let had = state.trust.revoke(host_id);
    if had {
        info!(target: "agent", "доверие на время снято: сервер {host_id}");
        announce_trust(&app, &state);
    }
    Ok(had)
}

/// Отметка «сборка заменена агентом», если она есть. Окно показывает плашку и
/// сразу зовёт `agent_replaced_ack`: один раз.
#[tauri::command]
pub async fn agent_replaced_get(
    state: State<'_, AppState>,
) -> Result<Option<trust::ReplacedMark>, String> {
    Ok(trust::load_replaced(&state.db).await)
}

/// Человек увидел плашку: отметку убираем.
#[tauri::command]
pub async fn agent_replaced_ack(state: State<'_, AppState>) -> Result<(), String> {
    trust::clear_replaced(&state.db).await
}

/// Папки и файлы, с которыми агент при «доверии на время» работает без окна.
/// Пусто по умолчанию: тогда загрузка и скачивание спрашивают всегда.
#[tauri::command]
pub async fn agent_trust_dirs_get(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    Ok(trust::allowed_dirs(&state.db)
        .await
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect())
}

/// Заменить список. Каждая запись проверяется (`transfer::validate_allowed`):
/// корень, домашний каталог, весь `~/.local/bin` и чувствительные места
/// отклоняются. Возвращает список в том виде, в каком он сохранён.
#[tauri::command]
pub async fn agent_trust_dirs_set(
    state: State<'_, AppState>,
    dirs: Vec<String>,
) -> Result<Vec<String>, String> {
    let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
    let own = crate::agent::tools::data_dirs();
    let install = crate::agent::tools::install_dir();
    let mut checked: Vec<std::path::PathBuf> = Vec::new();
    for raw in dirs.iter().map(|d| d.trim()).filter(|d| !d.is_empty()) {
        let real = crate::agent::transfer::validate_allowed(raw, home.as_deref(), &own, install.as_deref())?;
        if !checked.contains(&real) {
            checked.push(real);
        }
    }
    trust::set_allowed_dirs(&state.db, &checked).await?;
    Ok(checked
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect())
}
