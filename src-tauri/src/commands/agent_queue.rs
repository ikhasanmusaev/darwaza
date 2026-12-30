//! Очередь задач агента — команды окна (#318).
//!
//! Только человек: у агента для очереди есть лишь `hosts.job` и
//! `hosts.job_cancel` (свои задачи), а включить, настроить, поставить на паузу
//! или «запустить сейчас» он не может.

use crate::agent::queue::{self, HostSnapshot, Load, QueueSettings};
use crate::agent::tools::Tools;
use crate::errors::codes;
use crate::AppState;
use serde::Serialize;
use tauri::{AppHandle, State};
use tracing::info;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueState {
    pub settings: QueueSettings,
    #[serde(flatten)]
    pub snapshot: HostSnapshot,
}

/// Настройки и состояние очереди сервера.
#[tauri::command]
pub async fn agent_queue_get(
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<QueueState, String> {
    Ok(QueueState {
        settings: queue::settings(&state.db, host_id).await,
        snapshot: state.queue.snapshot(host_id),
    })
}

/// Включить, выключить и настроить очередь сервера. Выключение снимает ждущие
/// задачи: без очереди им негде ждать.
#[tauri::command]
pub async fn agent_queue_set(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
    enabled: bool,
    ttl_secs: u64,
    load_pct: u32,
    ram_free_pct: u32,
) -> Result<QueueSettings, String> {
    let value = QueueSettings {
        enabled,
        ttl_secs,
        load_pct,
        ram_free_pct,
    }
    .clamped();
    queue::save_settings(&state.db, host_id, &value)
        .await
        .map_err(|e| crate::errors::db_save("agent_queue", e))?;
    if !enabled {
        cancel_waiting(&state, host_id, "очередь сервера выключена");
    }
    queue::emit_snapshot(&app, &state.queue, host_id);
    info!(target: "agent", "очередь сервера {host_id}: включена={enabled}");
    Ok(value)
}

fn cancel_waiting(state: &AppState, host_id: i64, reason: &str) {
    for job in state.queue.snapshot(host_id).waiting {
        let _ = state.queue.cancel(&job.job_id, None, reason);
    }
}

/// Пауза: задачи не стартуют, но ставятся и ждут (в пределах срока).
#[tauri::command]
pub async fn agent_queue_pause(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
    on: bool,
) -> Result<(), String> {
    state.queue.set_paused(host_id, on);
    queue::emit_snapshot(&app, &state.queue, host_id);
    Ok(())
}

/// Снимки всех серверов, где есть идущая или ждущая задача или пауза, — окну
/// при запуске (значок «в очереди N» в списке серверов).
#[tauri::command]
pub async fn agent_queue_all(state: State<'_, AppState>) -> Result<Vec<HostSnapshot>, String> {
    Ok(state.queue.all_snapshots())
}

/// Отменить задачу любого агента. Ждущая снимается сразу; идущая бросается на
/// середине: без отката, начатая на сервере команда может дойти до конца.
/// Агент получает отказ в обоих случаях.
#[tauri::command]
pub async fn agent_queue_cancel(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
    job_id: String,
) -> Result<(), String> {
    if state
        .queue
        .cancel(&job_id, None, "отменено человеком")
        .is_err()
    {
        if !state.queue.cancel_running(&job_id) {
            return Err(codes::NOT_FOUND.to_string());
        }
        // Человек остановил идущую задачу: сервер ставится на паузу, чтобы
        // следующая не начала сразу же, пока он разбирается, что случилось.
        state.queue.set_paused(host_id, true);
    }
    // Идущая освободит сервер сама, когда работа будет брошена, и окно получит
    // снимок от сторожа.
    queue::emit_snapshot(&app, &state.queue, host_id);
    Ok(())
}

/// «Запустить сейчас»: без ожидания нагрузки и вне порядка, но не параллельно
/// с идущей задачей.
#[tauri::command]
pub async fn agent_queue_run_now(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
    job_id: String,
) -> Result<(), String> {
    if !state.queue.run_now(&job_id) {
        return Err(codes::NOT_FOUND.to_string());
    }
    queue::emit_snapshot(&app, &state.queue, host_id);
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueAdvice {
    pub load: Load,
    /// Сервер слаб или нагружен: ожидание стоит включить.
    pub recommended: bool,
    pub pressure: Option<queue::Pressure>,
}

/// Одна проба нагрузки и совет. `None` — узнать не удалось (не Linux, нет связи).
/// Подключение открывается обычным путём, с проверкой ключа сервера.
#[tauri::command]
pub async fn agent_queue_advice(
    app: AppHandle,
    state: State<'_, AppState>,
    host_id: i64,
) -> Result<Option<QueueAdvice>, String> {
    let settings = queue::settings(&state.db, host_id).await;
    let tools = Tools::new(app);
    Ok(tools.probe_load(host_id).await.map(|load| QueueAdvice {
        recommended: queue::recommends(&load, &settings),
        pressure: queue::pressure(&load, &settings),
        load,
    }))
}
