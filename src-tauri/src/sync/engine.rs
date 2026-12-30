//! Один проход синхронизации: забрать, применить, отправить.
//!
//! Порядок именно такой и он не случаен. **Сначала забираем, потом
//! отправляем**: отправив первыми, мы получили бы конфликт по каждой записи,
//! которую сосед изменил и которую мы могли бы спокойно принять до своей
//! правки. Конфликт стоит человеку решения, а лишних решений быть не должно.
//!
//! Проход **не бросает всё при первой ошибке одной записи**. Одна битая
//! запись не повод оставить остальные несинхронизированными: она попадает в
//! отчёт, а работа продолжается. Иначе один испорченный блоб замораживал бы
//! синхронизацию навсегда, и человек не понимал бы, почему ничего не
//! происходит.

use super::api::{table_kind, wire_kind, ApiClient, WireRecord, MAX_BLOB_BYTES};
use super::refused::{self, Direction, Refusal};
use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::Serialize;
use sqlx::SqlitePool;
use tracing::{info, warn};

/// Сколько записей отправляем за раз. Сервер принимает не более 500.
const PUSH_BATCH: i64 = 200;

/// Предел кругов отправки и страниц получения за проход: сервер, который
/// отвечает так, что работа не кончается, не должен держать проход вечно.
#[cfg(not(test))]
const MAX_PUSH_ROUNDS: usize = 50;
#[cfg(not(test))]
const MAX_PULL_PAGES: usize = 200;
#[cfg(test)]
const MAX_PUSH_ROUNDS: usize = 20;
#[cfg(test)]
const MAX_PULL_PAGES: usize = 20;

/// Выход из аккаунта прерывает идущий проход: счётчик растёт при каждом
/// выходе, проход сверяет его между кругами и страницами.
static CANCEL_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Текущее значение счётчика отмены. Читается **до** ожидания очереди проходов:
/// выход, случившийся в очереди, иначе не виден (#309).
pub fn current_epoch() -> u64 {
    CANCEL_EPOCH.load(std::sync::atomic::Ordering::SeqCst)
}

/// Прерван ли проход, начатый при значении `epoch`.
pub fn is_cancelled(epoch: u64) -> bool {
    current_epoch() != epoch
}

/// Остановить идущий проход при ближайшей проверке (вызывается при выходе).
pub fn cancel_running() {
    CANCEL_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Проход прерван выходом из аккаунта.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("проход прерван выходом из аккаунта")
    }
}

impl std::error::Error for Cancelled {}

fn check_not_cancelled(epoch: u64) -> Result<()> {
    match CANCEL_EPOCH.load(std::sync::atomic::Ordering::SeqCst) == epoch {
        true => Ok(()),
        false => Err(Cancelled.into()),
    }
}

/// Версии с сервера принимаем только в этих пределах (целое, точное в JSON).
fn revision_ok(revision: i64) -> bool {
    (1..=(1i64 << 53)).contains(&revision)
}

/// Сколько получаем за раз.
const PULL_LIMIT: i64 = 500;

/// Что вышло за проход. Показывается человеку, поэтому счётчики раздельные:
/// «синхронизировано 12» не отвечает на вопрос, что произошло.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    /// Принято с сервера.
    pub received: usize,
    /// Отправлено и принято сервером.
    pub sent: usize,
    /// Конфликтов, где наша версия сохранена отдельной записью.
    pub conflicts: usize,
    /// Записи, которые не удалось обработать. Не роняют проход.
    pub failed: Vec<String>,
    /// Курсор после прохода.
    pub cursor: i64,
    /// Удаления, которые не применены и ждут согласия человека (#275).
    /// Ноль — ничего не задержано.
    pub held_deletes: i64,
    /// Сработал предел кругов или страниц: работа не закончена. Расписание
    /// считает такой проход неудачным и удлиняет паузу.
    pub limit_hit: bool,
    /// Записи, вернувшиеся после собственного неотправленного удаления: их
    /// изменили на другом устройстве (#316). Имена лежат в списке до закрытия
    /// человеком (`sync_restored_list`).
    pub restored: usize,
    /// Записей вида, которого эта версия не знает, в этом проходе. Не ошибка
    /// записи: так сервер может вести себя, когда приложение старее него.
    pub unknown_kind: usize,
}

/// Предохранитель от массового удаления (ревью 2026-11-17, S2 этап 2, #275).
///
/// Надгробия сервер не подписывает, и взломанный сервер мог бы одним
/// проходом стереть у человека весь список хостов на всех устройствах.
/// Криптографией это не закрыть без правки сервера, а вред — потеря данных —
/// закрывается вопросом: много удалений разом без согласия не применяются.
///
/// «Много» — не меньше `MASS_DELETE_MIN` и не меньше половины живых записей.
/// Удалить пару хостов на другом устройстве — обычное дело, спрашивать о нём
/// значило бы приучить нажимать «да» не глядя.
const MASS_DELETE_MIN: i64 = 5;
///
/// Счёт **накопительный, за окно `DELETE_WINDOW_SECS`**: иначе то же самое
/// делается частями, по несколько штук за проход (с «доверием на время» агент
/// на самом сервере синхронизации может и это). Складываются применённые за
/// окно чужие удаления и пришедшие сейчас, а доля берётся от того, сколько
/// записей было в начале окна (живые плюс удалённые за окно).
///
/// Окно, а не «наибольшее число записей, что видели»: от максимума человек,
/// годами заводящий и убирающий хосты, рано или поздно получал бы вопрос на
/// каждом удалении, да и свои местные удаления считались бы чужими. Неделя
/// с запасом перекрывает суточное доверие; кто готов ждать дольше, теряет не
/// больше половины в неделю, и это видно глазами.
const DELETE_WINDOW_SECS: i64 = 7 * 24 * 60 * 60;
/// Применённые чужие удаления: `[(когда, сколько)]`.
pub(super) const RECENT_DELETES: &str = "sync.recent_deletes";
/// Сколько удалений задержано — для окна, переживает перезапуск.
pub const HELD_DELETES: &str = "sync.held_deletes";
/// Задержанные надгробия, у которых здесь есть живая копия: `[(вид, id,
/// версия надгробия)]`, не больше `HELD_LIST_MAX`. Из них человек может
/// восстановить запись (#302).
pub(super) const HELD_LIST: &str = "sync.held_list";
const HELD_LIST_MAX: usize = 200;
/// Человек согласился: следующий проход применяет удаления без порога.
pub const ALLOW_MASS_DELETE: &str = "sync.allow_mass_delete";

fn is_mass_delete(deleting: i64, live: i64) -> bool {
    deleting >= MASS_DELETE_MIN && deleting * 2 >= live
}

/// Спрашивать ли: `earlier` уже удалено за окно, `deleting` приходит сейчас,
/// `live` — живых перед проходом. Без новых удалений не спрашиваем: спрашивать
/// не о чем, и синхронизация не должна вставать из-за прошлого.
fn needs_consent(earlier: i64, deleting: i64, live: i64) -> bool {
    deleting > 0 && is_mass_delete(earlier + deleting, live + earlier)
}

/// Удаления, применённые за окно.
async fn recent_deletes(db: &SqlitePool, now: i64) -> Result<Vec<(i64, i64)>> {
    let Some(text) = get_setting(db, RECENT_DELETES).await? else {
        return Ok(Vec::new());
    };
    // Нечитаемую историю не прощаем молча: это поломка защиты.
    let all: Vec<(i64, i64)> = serde_json::from_str(&text).context("счётчик удалений")?;
    Ok(all
        .into_iter()
        .filter(|(at, _)| now - at < DELETE_WINDOW_SECS)
        .collect())
}

async fn note_delete(db: &SqlitePool, now: i64) -> Result<()> {
    let mut history = recent_deletes(db, now).await?;
    match history.last_mut() {
        Some((at, n)) if *at == now => *n += 1,
        _ => history.push((now, 1)),
    }
    put_setting(db, RECENT_DELETES, &serde_json::to_string(&history)?).await
}

/// Отвергнутые правки со старой версии приложения: `[(таблица, sync_id, версия
/// на сервере в тот момент)]`. Версия нужна для «Перезаписать своей».
///
/// Хранятся, а не только попадают в отчёт: проход идёт и в фоне, а курсор
/// уходит дальше, и второй раз эта запись уже не придёт.
// Ключ со вторым номером: формат записи изменился (добавилась версия).
pub(super) const OLD_VERSION_EDITS: &str = "sync.old_version_edits2";

/// Правка, которую не приняли, потому что она пришла в прежнем формате.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OldVersionEdit {
    /// Ключ текста в локалях.
    pub code: &'static str,
    pub kind: String,
    pub sync_id: String,
    /// Название записи, как оно записано на этом устройстве.
    pub name: String,
    /// Можно перезаписать серверную версию своей (`sync_overwrite_old_version_edit`).
    pub can_overwrite: bool,
}

async fn old_version_keys(db: &SqlitePool) -> Result<Vec<(String, String, i64)>> {
    let Some(text) = get_setting(db, OLD_VERSION_EDITS).await? else {
        return Ok(Vec::new());
    };
    Ok(serde_json::from_str(&text).unwrap_or_else(|_| {
        warn!(target: "sync", "список правок со старой версии не читается, считаем пустым");
        Vec::new()
    }))
}

async fn note_old_version(
    db: &SqlitePool,
    table: &str,
    sync_id: &str,
    server_revision: i64,
) -> Result<()> {
    let mut keys = old_version_keys(db).await?;
    keys.retain(|(t, id, _)| t != table || id != sync_id);
    keys.push((table.to_string(), sync_id.to_string(), server_revision));
    put_setting(db, OLD_VERSION_EDITS, &serde_json::to_string(&keys)?).await
}

/// Запись снова пришла или ушла в новом формате — говорить о ней больше нечего.
pub(super) async fn resolve_old_version(db: &SqlitePool, table: &str, sync_id: &str) -> Result<()> {
    let mut keys = old_version_keys(db).await?;
    let before = keys.len();
    keys.retain(|(t, id, _)| t != table || id != sync_id);
    if keys.len() == before {
        return Ok(());
    }
    put_setting(db, OLD_VERSION_EDITS, &serde_json::to_string(&keys)?).await
}

/// Что показать человеку. Удалённые с тех пор записи не называем.
pub async fn old_version_edits(db: &SqlitePool) -> Result<Vec<OldVersionEdit>> {
    let mut edits = Vec::new();
    for (kind, sync_id, _) in old_version_keys(db).await? {
        let Some(payload) = super::record_payload(db, &kind, &sync_id).await? else {
            continue;
        };
        edits.push(OldVersionEdit {
            code: "errors.syncOldVersionEdit",
            kind,
            sync_id,
            name: super::record_name(&payload),
            can_overwrite: true,
        });
    }
    Ok(edits)
}

/// Человек решил перезаписать правку со старой версии своей: берём у сервера
/// только номер версии, оставляем своё содержимое к отправке. Если сервер за
/// это время ушёл дальше, отправка станет обычным конфликтом.
///
/// Правка с другого устройства при этом пропадёт у всех без копии: в прежнем
/// формате её не проверить, а значит и не сохранить как свою.
pub async fn overwrite_old_version(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<()> {
    let revision = old_version_keys(db)
        .await?
        .into_iter()
        .find(|(t, id, _)| t == kind && id == sync_id)
        .map(|(_, _, r)| r)
        .context("правки со старой версии нет в списке")?;
    let local = super::local_revision(db, kind, sync_id)
        .await?
        .context("записи нет на этом устройстве")?;
    anyhow::ensure!(
        revision >= local,
        "версия сервера ниже известной: перезаписывать нельзя"
    );
    sqlx::query(
        "UPDATE sync_journal SET revision = ?3, dirty = 1 \
         WHERE kind = ?1 AND sync_id = ?2 AND deleted = 0",
    )
    .bind(kind)
    .bind(sync_id)
    .bind(revision)
    .execute(db)
    .await?;
    resolve_old_version(db, kind, sync_id).await
}

/// Человек прочитал сообщение.
pub async fn forget_old_version_edits(db: &SqlitePool) -> Result<()> {
    clear_setting(db, OLD_VERSION_EDITS).await
}

/// Выполнить один проход.
pub async fn run(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    api: &ApiClient,
    access_token: &str,
) -> Result<SyncReport> {
    run_at(current_epoch(), db, keys, api, access_token).await
}

/// Проход, начатый при значении счётчика отмены `epoch`: так выход, случившийся
/// раньше, чем проход взялся за работу, его всё равно прерывает.
pub async fn run_at(
    epoch: u64,
    db: &SqlitePool,
    keys: &super::RecordKeys,
    api: &ApiClient,
    access_token: &str,
) -> Result<SyncReport> {
    let mut report = SyncReport::default();
    check_not_cancelled(epoch)?;

    super::account::enter(db, &keys.current).await?;
    let from_start = must_pull_everything(db).await?;

    // Перевоз — ДО pull, по состоянию на начало прохода. После pull в
    // журнале лежало бы и то, что приехало сейчас с другого устройства: чужие
    // записи перевезёт их же устройство, а лишняя отправка отсюда только
    // сдвинула бы версии и могла бы сделать конфликт там, где его не было.
    rekey_once(db, keys).await?;
    let consented = get_setting(db, ALLOW_MASS_DELETE).await?.is_some();
    let Some(unbound) = pull(db, keys, api, access_token, from_start, epoch, &mut report).await?
    else {
        // Отправку тоже не делаем: наши записи, которые сервер считает
        // удалёнными, вернулись бы конфликтом с надгробием — и оно применилось
        // бы в обход предохранителя.
        report.cursor = super::cursor(db).await?;
        warn!(
            target: "sync",
            "проход остановлен: {} удалений ждут согласия", report.held_deletes
        );
        return Ok(report);
    };
    clear_setting(db, HELD_DELETES).await?;
    clear_setting(db, HELD_LIST).await?;
    clear_setting(db, ALLOW_MASS_DELETE).await?;
    if consented {
        // Человек согласился с этими удалениями: счёт начинается заново.
        clear_setting(db, RECENT_DELETES).await?;
    }
    super::send_children_of_moved(db).await?;
    push(db, keys, api, access_token, epoch, &mut report).await?;
    // Отправка тоже находит удалённое на сервере: потомки уйдут следующим проходом.
    super::send_children_of_moved(db).await?;
    if from_start {
        resend(db, keys, api, access_token, &unbound, epoch, &mut report).await?;
        // Предел сработал — получение или отправка не закончены, и «перевод в v2
        // сделан» сказать нельзя: следующий проход пройдёт полное получение
        // заново (#310).
        if !report.limit_hit {
            put_setting(db, RECORDS_V2_DONE, "1").await?;
        }
    }

    report.cursor = super::cursor(db).await?;
    info!(
        target: "sync",
        "проход завершён: принято {}, отправлено {}, конфликтов {}, ошибок {}",
        report.received, report.sent, report.conflicts, report.failed.len()
    );
    Ok(report)
}

/// Ключ настройки: перевоз записей под новый ключ уже сделан.
const REKEY_DONE: &str = "sync.rekey_v2";

/// Один раз перевезти все свои записи под новый ключ (#180c).
///
/// **Почему это нельзя откладывать.** Запасной ключ — тот, что выведен из
/// пароля, — живёт ровно до смены пароля. Сменил человек пароль в кабинете, и
/// старого ключа больше нет ни у кого, включая его самого: он выводится из
/// старого пароля. Записи, оставшиеся под ним, в этот момент умирают
/// окончательно — их не вернёт ни восстановление по бумаге, ни что-либо ещё.
///
/// Поэтому «читаем обоими, пишем новым» само по себе — гонка: оно спасает
/// только того, кто не менял пароль. Перевоз превращает гонку в разовую
/// работу: все записи помечаются к отправке и уезжают уже новым ключом.
///
/// Делается один раз и только там, где есть что перевозить: без прежнего
/// ключа перевозить нечего. Цена — одна полная отправка своих записей.
pub async fn rekey_once(db: &SqlitePool, keys: &super::RecordKeys) -> Result<()> {
    if keys.legacy.is_none() {
        return Ok(());
    }
    // Устройство, которое ещё ни разу не синхронизировалось, перевозить
    // нечего: всё, что оно отправит, уйдёт уже новым ключом. Курсор здесь
    // единственный надёжный признак «я работал со старым кодом» — и смотреть
    // на него надо до pull, пока он не сдвинулся в этом же проходе.
    if super::cursor(db).await? == 0 {
        return Ok(());
    }
    let done: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?1")
        .bind(REKEY_DONE)
        .fetch_optional(db)
        .await?;
    if done.is_some() {
        return Ok(());
    }

    // Помечаем к отправке всё, что есть. Удалённое тоже: надгробие не
    // шифруется, но и вреда от лишней отметки нет, а разбирать исключения —
    // лишний повод ошибиться.
    let marked = sqlx::query("UPDATE sync_journal SET dirty = 1")
        .execute(db)
        .await?
        .rows_affected();

    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?1, '1') \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(REKEY_DONE)
    .execute(db)
    .await?;

    info!(
        target: "sync",
        "записи переводятся под новый ключ: помечено {marked}"
    );
    Ok(())
}

/// Ключ настройки: записи на сервере уже переведены в формат v2 (S2).
const RECORDS_V2_DONE: &str = "sync.records_v2";

/// Курсор, до которого дошла **эта** версия приложения.
///
/// Версии без формата v2 (0.1.2 и раньше) его записей не читают, но курсор
/// двигают — и прочитать пропущенное потом было бы неоткуда. Настоящий курсор
/// разошёлся с этим — значит, базой пользовалась старая версия.
pub(super) const SEEN_CURSOR: &str = "sync.seen_cursor";

/// Сдвинуть курсор и запомнить, что это сделали мы.
async fn save_cursor(db: &SqlitePool, value: i64) -> Result<()> {
    super::set_cursor(db, value).await?;
    put_setting(db, SEEN_CURSOR, &value.to_string()).await
}

/// Надо ли получить с сервера всё с начала: перевод в v2 ещё не сделан или
/// базой между делом пользовалась старая версия.
///
/// Лишний раз это безвредно: запись той же версии пропускается.
async fn must_pull_everything(db: &SqlitePool) -> Result<bool> {
    let cursor = super::cursor(db).await?.to_string();
    if get_setting(db, SEEN_CURSOR).await? != Some(cursor) {
        // Старая версия могла и отправить своё в прежнем формате.
        clear_setting(db, RECORDS_V2_DONE).await?;
    }
    Ok(get_setting(db, RECORDS_V2_DONE).await?.is_none())
}

/// Переотправить в формате v2 записи, лежащие на сервере в прежнем (S2).
///
/// Без этого те, которых человек больше не касается, остались бы без защиты
/// от подмены и отката. Это **не правка**: `dirty` не трогаем, и конфликт
/// здесь не повод делать копию — другое устройство просто успело раньше, его
/// версию принесёт следующее получение.
async fn resend(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    api: &ApiClient,
    access: &str,
    records: &[(&'static str, String)],
    epoch: u64,
    report: &mut SyncReport,
) -> Result<()> {
    for chunk in records.chunks(PUSH_BATCH as usize) {
        check_not_cancelled(epoch)?;
        let mut batch = Vec::with_capacity(chunk.len());
        for (table, id) in chunk {
            let revision: Option<i64> = sqlx::query_scalar(
                "SELECT revision FROM sync_journal \
                 WHERE kind = ?1 AND sync_id = ?2 AND dirty = 0 AND deleted = 0",
            )
            .bind(*table)
            .bind(id)
            .fetch_optional(db)
            .await?;
            let Some(revision) = revision else { continue };
            let envelope = super::RecordEnvelope {
                kind: table.to_string(),
                sync_id: id.clone(),
                revision,
                deleted: false,
                seq: 0,
            };
            match build(db, keys, &envelope).await {
                Ok(Some(record)) => batch.push(record),
                Ok(None) => {}
                Err(e) => {
                    warn!(target: "sync", "не удалось собрать {id}: {e:#}");
                    report.failed.push(format!("{id} ({table}): {e:#}"));
                    refused::note(db, table, id, Direction::Out, &e).await?;
                }
            }
        }
        if batch.is_empty() {
            continue;
        }

        let base = super::cursor(db).await?;
        let result = api.push(access, base, &batch).await?;
        let mut rejected = !result.conflicts.is_empty() as usize;
        let mut seen = std::collections::HashSet::new();
        for accepted in &result.accepted {
            let sent = match vet_accepted(&batch, accepted, &mut seen) {
                Ok(sent) => sent,
                Err(e) => {
                    rejected += 1;
                    let wire = batch
                        .iter()
                        .find(|r| r.id == accepted.id)
                        .map_or("", |r| r.kind.as_str());
                    refuse_reply(db, &accepted.id, wire, &e, report).await?;
                    continue;
                }
            };
            let Some(table) = table_kind(&sent.kind) else {
                continue;
            };
            sqlx::query("UPDATE sync_journal SET revision = ?3 WHERE kind = ?1 AND sync_id = ?2")
                .bind(table)
                .bind(&accepted.id)
                .bind(accepted.revision)
                .execute(db)
                .await?;
            super::mark_v2(db, table, &accepted.id).await?;
            refused::resolve(db, table, &accepted.id, None).await?;
            report.sent += 1;
        }
        if rejected == 0 {
            advance_after_push(db, base, &result).await?;
        }
    }
    Ok(())
}

/// Сдвинуть курсор через собственную отправку, но не через чужую.
///
/// Сервер прибавляет к курсору единицу за каждую принятую запись. Прибавилось
/// больше — между получением и отправкой успело другое устройство, и прыжок
/// через его записи потерял бы их. Тогда курсор остаётся: следующий проход
/// принесёт и чужое, и своё (своё той же версии пропустится).
async fn advance_after_push(
    db: &SqlitePool,
    base: i64,
    result: &super::api::PushResult,
) -> Result<()> {
    if result.cursor > base && result.cursor == base + result.accepted.len() as i64 {
        save_cursor(db, result.cursor).await?;
    }
    Ok(())
}

/// Забыть задержанные удаления и согласие на них — при выходе и смене сервера.
///
/// Согласие дано на удаления от **этого** сервера и этого входа. Если проход
/// после «Удалить» оборвался, флаг остался бы, и первый проход с другим
/// сервером или аккаунтом применил бы его массовое удаление без вопроса.
///
/// Счёт `RECENT_DELETES` остаётся: иначе выход и вход в тот же аккаунт
/// обнуляли бы его, и удаления частями проходили бы без вопроса. Его снимают
/// согласие и `account::enter` при другом аккаунте.
pub async fn forget_mass_delete(db: &SqlitePool) -> Result<()> {
    clear_setting(db, HELD_DELETES).await?;
    clear_setting(db, HELD_LIST).await?;
    clear_setting(db, ALLOW_MASS_DELETE).await
}

pub(super) async fn get_setting(db: &SqlitePool, key: &str) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
            .bind(key)
            .fetch_optional(db)
            .await?,
    )
}

pub(super) async fn put_setting<'e, E>(db: E, key: &str, value: &str) -> Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(db)
    .await?;
    Ok(())
}

async fn clear_setting(db: &SqlitePool, key: &str) -> Result<()> {
    sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(key)
        .execute(db)
        .await?;
    Ok(())
}

/// Надгробия страницы, которые удалят у нас живую запись: `(вид, id, версия)`.
///
/// Запись, которую человек восстановил (#302), сюда не входит: её версия
/// поднята до версии надгробия, и надгробие для неё — эхо, а не удаление.
async fn held_tombstones(
    db: &SqlitePool,
    records: &[WireRecord],
) -> Result<Vec<(String, String, i64)>> {
    let mut out = Vec::new();
    for record in records.iter().filter(|r| r.deleted) {
        let Some(table) = table_kind(&record.kind) else {
            continue;
        };
        // Надгробие отпечатка ничего не удаляет и в счёт не идёт.
        if table == "known_hosts" {
            continue;
        }
        let row: Option<(i64, i64)> = sqlx::query_as(
            "SELECT deleted, revision FROM sync_journal WHERE kind = ?1 AND sync_id = ?2",
        )
        .bind(table)
        .bind(&record.id)
        .fetch_optional(db)
        .await?;
        if matches!(row, Some((0, local)) if local < record.revision) {
            out.push((table.to_string(), record.id.clone(), record.revision));
        }
    }
    Ok(out)
}

/// Сколько надгробий страницы удалят у нас живую запись.
async fn live_deletes(db: &SqlitePool, records: &[WireRecord]) -> Result<i64> {
    Ok(held_tombstones(db, records).await?.len() as i64)
}

/// Запись, которую сервер считает удалённой, а здесь она ещё есть.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Restorable {
    pub kind: String,
    pub id: String,
    /// Название из локальной копии; у видов без названия `None`. Строка своя,
    /// не с сервера.
    pub name: Option<String>,
    /// Версия надгробия на сервере.
    pub revision: i64,
}

async fn held_list(db: &SqlitePool) -> Result<Vec<(String, String, i64)>> {
    let Some(text) = get_setting(db, HELD_LIST).await? else {
        return Ok(Vec::new());
    };
    Ok(serde_json::from_str(&text).unwrap_or_else(|_| {
        warn!(target: "sync", "список задержанных удалений не читается, считаем пустым");
        Vec::new()
    }))
}

/// Колонка с названием записи; у остальных видов названия нет.
fn name_column(table: &str) -> Option<&'static str> {
    match table {
        "hosts" | "groups" | "snippets" => Some("name"),
        "identities" => Some("label"),
        _ => None,
    }
}

/// Живая локальная копия есть: и в журнале, и в самой таблице.
async fn has_local_copy(db: &SqlitePool, table: &str, sync_id: &str) -> Result<bool> {
    let live: Option<i64> =
        sqlx::query_scalar("SELECT deleted FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(table)
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
    if live != Some(0) {
        return Ok(false);
    }
    let table = super::validated_table(table)?;
    let sql = format!("SELECT COUNT(*) FROM {table} WHERE sync_id = ?1");
    let n: i64 = sqlx::query_scalar(&sql).bind(sync_id).fetch_one(db).await?;
    Ok(n > 0)
}

/// Что можно восстановить: надгробия, задержанные предохранителем, у которых
/// на этом устройстве есть копия.
pub async fn restorable(db: &SqlitePool) -> Result<Vec<Restorable>> {
    let mut out = Vec::new();
    for (kind, id, revision) in held_list(db).await? {
        if !has_local_copy(db, &kind, &id).await? {
            continue;
        }
        let name = match name_column(&kind) {
            Some(column) => {
                let table = super::validated_table(&kind)?;
                let sql = format!("SELECT {column} FROM {table} WHERE sync_id = ?1");
                sqlx::query_scalar::<_, Option<String>>(&sql)
                    .bind(&id)
                    .fetch_optional(db)
                    .await?
                    .flatten()
                    .map(|n| {
                        n.chars()
                            .filter(|c| !c.is_control() && !crate::agent::is_invisible(*c))
                            .take(80)
                            .collect::<String>()
                    })
            }
            None => None,
        };
        out.push(Restorable {
            kind,
            id,
            name,
            revision,
        });
    }
    Ok(out)
}

/// Почему восстановить нельзя.
#[derive(Debug, PartialEq, Eq)]
pub enum RestoreError {
    /// Запись не в списке задержанных удалений.
    NotRestorable,
    /// Копии на этом устройстве нет.
    NoLocalCopy,
}

/// Восстановить запись: версия поднимается до версии надгробия и запись
/// помечается к отправке не удалённой. Сервер принимает такую запись поверх
/// надгробия (его версия совпадает) и сам называет следующую. Само надгробие
/// при этом не применяется: для записи оно становится эхом (`held_tombstones`).
pub async fn restore(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
) -> Result<std::result::Result<(), RestoreError>> {
    let mut list = held_list(db).await?;
    let Some(at) = list.iter().position(|(k, id, _)| k == kind && id == sync_id) else {
        return Ok(Err(RestoreError::NotRestorable));
    };
    if !has_local_copy(db, kind, sync_id).await? {
        return Ok(Err(RestoreError::NoLocalCopy));
    }
    let (_, _, revision) = list.remove(at);
    // Версия только растёт: копия, ушедшая дальше надгробия, остаётся как есть.
    sqlx::query(
        "UPDATE sync_journal SET revision = MAX(revision, ?3), dirty = 1 \
         WHERE kind = ?1 AND sync_id = ?2 AND deleted = 0",
    )
    .bind(kind)
    .bind(sync_id)
    .bind(revision)
    .execute(db)
    .await?;
    put_setting(db, HELD_LIST, &serde_json::to_string(&list)?).await?;
    put_setting(db, HELD_DELETES, &list.len().to_string()).await?;
    info!(target: "sync", "запись {kind} восстановлена поверх надгробия сервера");
    Ok(Ok(()))
}

/// Пришедшая версия не новее той, что у нас уже есть (ревью 2026-11-17, S2).
///
/// `Ok(true)` — пропустить. Та же версия — эхо своей же отправки, молча.
/// Старше — сервер прислал прошлое состояние записи: откат, и об этом надо
/// сказать, а не применить.
async fn is_stale(db: &SqlitePool, record: &WireRecord) -> Result<bool> {
    let Some(table) = table_kind(&record.kind) else {
        return Ok(false);
    };
    // Запись уже удалена здесь: версия в журнале — та, что назвал сервер
    // (удаление её не меняет). Всё, что не новее, пропускаем молча; новее — это
    // правка с другого устройства, и до неё очередь дойдёт (#316).
    let deleted_here: Option<i64> =
        sqlx::query_scalar("SELECT deleted FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(table)
            .bind(&record.id)
            .fetch_optional(db)
            .await?;
    if deleted_here == Some(1) {
        if let Some(local) = super::local_revision(db, table, &record.id).await? {
            if record.revision <= local {
                return Ok(true);
            }
        }
    }
    match super::local_revision(db, table, &record.id).await? {
        Some(local) if record.revision < local => Err(anyhow::anyhow!(
            "сервер прислал версию {} старше известной {local}",
            record.revision
        )
        .context(Refusal::OlderThanKnown)),
        Some(local) => Ok(record.revision == local),
        None => Ok(false),
    }
}

/// Забрать изменения и применить.
///
/// `Ok(None)` — остановлено предохранителем от массового удаления: страница
/// не применена и курсор не сдвинут, так что она придёт снова, когда человек
/// согласится. Иначе — записи, лежащие на сервере в прежнем формате; полный
/// список выходит только при `from_start`.
///
/// `from_start` — получить всё, а не с курсора. Курсор тогда сохраняется один
/// раз, в конце: оборвавшийся проход начнёт сначала, а не с середины.
async fn pull(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    api: &ApiClient,
    access: &str,
    from_start: bool,
    epoch: u64,
    report: &mut SyncReport,
) -> Result<Option<Vec<(&'static str, String)>>> {
    let mut unbound = Vec::new();
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sync_journal WHERE deleted = 0 AND kind != 'known_hosts'",
    )
    .fetch_one(db)
    .await?;
    let allowed: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(ALLOW_MASS_DELETE)
        .fetch_optional(db)
        .await?;
    let mut deleting = 0i64;
    let now = chrono::Utc::now().timestamp();
    // Читается один раз: удалённое этим же проходом уже сидит в `deleting`.
    let earlier: i64 = recent_deletes(db, now).await?.iter().map(|(_, n)| n).sum();
    let mut since = match from_start {
        true => 0,
        false => super::cursor(db).await?,
    };

    let mut pages = 0usize;
    loop {
        check_not_cancelled(epoch)?;
        let changes = api.changes(access, since, PULL_LIMIT).await?;
        pages += 1;
        // Страница больше запрошенной — не наш сервер или подмена: лишнее не берём.
        if changes.changes.len() as i64 > PULL_LIMIT {
            return Err(anyhow::anyhow!(
                "сервер вернул {} записей при запросе {PULL_LIMIT}",
                changes.changes.len()
            )
            .context(Refusal::Tampered));
        }

        deleting += live_deletes(db, &changes.changes).await?;
        if allowed.is_none() && needs_consent(earlier, deleting, live) {
            put_setting(db, HELD_DELETES, &deleting.to_string()).await?;
            let mut held = held_tombstones(db, &changes.changes).await?;
            held.truncate(HELD_LIST_MAX);
            put_setting(db, HELD_LIST, &serde_json::to_string(&held)?).await?;
            report.held_deletes = deleting;
            return Ok(None);
        }

        'records: for record in &changes.changes {
            // Чужой идентификатор в журнал не пускаем: он без предела длины.
            if !refused::is_record_id(&record.id) {
                warn!(target: "sync", "запись с недопустимым идентификатором пропущена");
                report
                    .failed
                    .push("запись с недопустимым идентификатором пропущена".to_string());
                continue;
            }
            if !revision_ok(record.revision) {
                let e = anyhow::anyhow!("версия записи вне допустимых пределов")
                    .context(Refusal::Tampered);
                refuse_incoming(db, record, &e, report).await?;
                continue;
            }
            if let (Some(table), Some((_, false))) =
                (table_kind(&record.kind), open_blob(keys, record))
            {
                unbound.push((table, record.id.clone()));
            }

            // Устаревшее отсеиваем ДО сохранения своей правки: иначе откат с
            // сервера оставил бы ещё и лишнюю копию записи.
            match is_stale(db, record).await {
                Ok(true) => {
                    // Эхо в v2 тоже говорит, что запись уже в новом формате.
                    if let (Some(table), Some((_, true))) =
                        (table_kind(&record.kind), open_blob(keys, record))
                    {
                        super::mark_v2(db, table, &record.id).await?;
                    }
                    // Сервер снова называет ту версию, что у нас: отказа больше нет.
                    if let Some(table) = table_kind(&record.kind) {
                        if record.deleted || open_blob(keys, record).is_some() {
                            refused::resolve(db, table, &record.id, Some(Direction::In)).await?;
                        }
                    }
                    continue;
                }
                Ok(false) => {}
                Err(e) => {
                    refuse_incoming(db, record, &e, report).await?;
                    continue;
                }
            }

            // Не применится — откажем ДО сохранения своей правки: иначе она
            // уехала бы в копию, а на её месте не осталось бы ничего.
            if let Some(e) = unfit(keys, record) {
                refuse_incoming(db, record, &e, report).await?;
                continue;
            }

            // Прежний формат для записи, уже бывшей в новом, — откат. Тоже до
            // сохранения своей правки.
            if let (Some(table), Some((_, false))) =
                (table_kind(&record.kind), open_blob(keys, record))
            {
                if let Err(e) = super::refuse_downgrade(db, table, &record.id).await {
                    warn!(target: "sync", "запись {} отвергнута: {e}", record.id);
                    note_old_version(db, table, &record.id, record.revision).await?;
                    continue;
                }
            }

            // Своя неотправленная правка не должна исчезнуть под серверной
            // версией. Это тот же конфликт, только обнаруженный при получении,
            // а не при отправке, — и разрешается он так же.
            // Своё неотправленное удаление, которое отменит чужая правка:
            // запомним, чтобы сказать об этом человеку, когда запись вернётся.
            let was_unsent_deletion = !record.deleted
                && match table_kind(&record.kind) {
                    Some(table) => super::is_unsent_deletion(db, table, &record.id).await?,
                    None => false,
                };
            // Номер изменения читается ДО проверки своей правки: правка между
            // ними поднимет номер, и сверка при записи её заметит.
            let mut seq = seq_of(db, record).await?;
            match preserve_if_dirty(db, keys, record).await {
                Ok(true) => {
                    report.conflicts += 1;
                    // Копия или отменённое удаление меняют журнал, а записи под
                    // этим именем больше нет — гонки нет, номер перечитывается.
                    seq = seq_of(db, record).await?;
                }
                Ok(false) => {}
                Err(e) => {
                    refuse_incoming(db, record, &e, report).await?;
                    continue;
                }
            }

            let removes_live =
                record.deleted && live_deletes(db, std::slice::from_ref(record)).await? == 1;

            // Между проверкой своей правки и записью человек мог успеть
            // изменить запись: номер изменения сверяется под блокировкой
            // записи (`apply_record`), и при расхождении ничего не пишется —
            // проверка своей правки и применение повторяются, не больше трёх раз.
            let mut tries = 0u8;
            let applied = loop {
                match apply_one(db, keys, record, seq).await {
                    Ok(super::Applied::Changed) if tries < 3 => {
                        tries += 1;
                        seq = seq_of(db, record).await?;
                        match preserve_if_dirty(db, keys, record).await {
                            Ok(true) => {
                                report.conflicts += 1;
                                seq = seq_of(db, record).await?;
                            }
                            Ok(false) => {}
                            Err(e) => {
                                refuse_incoming(db, record, &e, report).await?;
                                continue 'records;
                            }
                        }
                    }
                    Ok(super::Applied::Changed) => {
                        let e = anyhow::anyhow!("запись менялась во время применения");
                        refuse_incoming(db, record, &e, report).await?;
                        continue 'records;
                    }
                    Ok(applied) => break applied,
                    Err(e) => {
                        // Запись называем, но проход продолжаем: одна битая запись не
                        // повод заморозить остальные.
                        refuse_incoming(db, record, &e, report).await?;
                        continue 'records;
                    }
                }
            };
            if was_unsent_deletion && applied == super::Applied::Done {
                if let Some(table) = table_kind(&record.kind) {
                    // Список «вернулось» — справка человеку: ошибка его записи
                    // не обрывает проход синхронизации.
                    match super::note_restored(db, table, &record.id).await {
                        Ok(()) => report.restored += 1,
                        Err(e) => tracing::warn!(
                            target: "sync",
                            "запись в список «вернулось» не удалась: {e}"
                        ),
                    }
                }
            }
            // Отложенную запись (ждёт хоста) не снимаем: её строка — «ждёт».
            if applied == super::Applied::Done {
                if let Some(table) = table_kind(&record.kind) {
                    refused::resolve(db, table, &record.id, None).await?;
                }
            }
            if removes_live {
                note_delete(db, now).await?;
            }
            report.received += 1;
        }

        // Курсор двигаем **после** применения пачки и сохраняем ровно то, что
        // прислал сервер. Сохрани мы его заранее, упавшая посередине пачка
        // была бы потеряна навсегда: следующий запрос начал бы после неё.
        if !from_start {
            save_cursor(db, changes.cursor).await?;
        }

        // Защита от кружения на месте: сервер обещает двигать курсор, но если
        // он этого не сделает, цикл станет вечным.
        let stuck = changes.has_more && changes.cursor <= since;
        if stuck {
            warn!(target: "sync", "курсор не сдвинулся ({since}), прекращаем получение");
        }
        let too_long = changes.has_more && pages >= MAX_PULL_PAGES;
        if too_long {
            warn!(target: "sync", "страниц получения слишком много ({pages}), прекращаем");
            report
                .failed
                .push("предел страниц получения за проход".to_string());
            report.limit_hit = true;
        }
        if !changes.has_more || stuck || too_long {
            if from_start {
                save_cursor(db, changes.cursor).await?;
            }
            return Ok(Some(unbound));
        }
        since = changes.cursor;
    }
}

/// Содержимое пришедшей записи и признак v2. `None` — не читается или удалена.
fn open_blob(keys: &super::RecordKeys, record: &WireRecord) -> Option<(serde_json::Value, bool)> {
    let table = table_kind(&record.kind)?;
    let raw = B64.decode(record.blob.as_ref()?).ok()?;
    let (nonce, ciphertext) = raw.split_at_checked(12)?;
    keys.open_record(table, &record.id, nonce, ciphertext).ok()
}

/// Почему живую запись известного вида заведомо не применить: не читается или
/// это старый блоб под новым номером. `None` — препятствий не видно.
fn unfit(keys: &super::RecordKeys, record: &WireRecord) -> Option<anyhow::Error> {
    if record.deleted || table_kind(&record.kind).is_none() {
        return None;
    }
    match open_blob(keys, record) {
        None => Some(
            anyhow::anyhow!("блоб не разбирается или не расшифровывается")
                .context(Refusal::Tampered),
        ),
        Some((payload, true)) => super::check_bound_revision(&payload, record.revision).err(),
        Some((_, false)) => None,
    }
}

/// Не принять запись с сервера: в журнал прохода и в список для человека.
async fn refuse_incoming(
    db: &SqlitePool,
    record: &WireRecord,
    error: &anyhow::Error,
    report: &mut SyncReport,
) -> Result<()> {
    warn!(target: "sync", "запись {} не принята: {error:#}", record.id);
    report.failed.push(format!(
        "{} ({}): {error:#}",
        record.id,
        refused::safe_kind(&record.kind)
    ));
    match table_kind(&record.kind) {
        Some(table) => refused::note(db, table, &record.id, Direction::In, error).await?,
        // Вид неизвестен этой версии: считаем отдельно, называть нечем.
        None => {
            report.unknown_kind += 1;
            refused::note_unknown(db, &record.id).await?;
        }
    }
    Ok(())
}

/// Совпадает ли пришедшее с тем, что уже лежит у нас. Тогда спорить не о чем и
/// копия не нужна: разошлись только номера версий.
async fn same_content(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    table: &str,
    record: &WireRecord,
) -> Result<bool> {
    let Some((mut theirs, _)) = open_blob(keys, record) else {
        return Ok(false);
    };
    if let Some(fields) = theirs.as_object_mut() {
        fields.remove(super::REV_FIELD);
    }
    Ok(super::record_payload(db, table, &record.id).await? == Some(theirs))
}

/// Увести свою неотправленную правку под новым именем, если она есть.
///
/// Возвращает `true`, если правка была и её сохранили. Сервер не видит
/// содержимого и слить изменения не может, а исчезнувший без следа пароль от
/// боевого сервера человек обнаружит в худший момент. Лишняя запись
/// раздражает, но она **видима**.
///
/// Так же бережём запись, о которой этот сервер ещё не говорил (версия 0, см.
/// `account`): молча заменить её чужой нельзя.
async fn preserve_if_dirty(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    record: &WireRecord,
) -> Result<bool> {
    let Some(table) = table_kind(&record.kind) else {
        return Ok(false);
    };
    let ours = super::is_dirty(db, table, &record.id).await?
        || super::local_revision(db, table, &record.id).await? == Some(0);
    if !ours {
        return Ok(false);
    }
    // Своё неотправленное удаление: сохранять нечего — строки уже нет, и
    // «сохранённой копии» не будет. Правка с другого устройства важнее
    // (данные не теряются): запись вернётся, а человеку это видно как
    // конфликт (#316). Прежде здесь молча стиралась строка журнала с
    // надгробием, а в журнал приложения писалось, что своя версия сохранена.
    if super::is_unsent_deletion(db, table, &record.id).await? {
        // Пришло надгробие: оба удалили, спорить не с чем и записи не будет.
        if record.deleted {
            return Ok(false);
        }
        warn!(
            target: "sync",
            "своё неотправленное удаление {} отменено: с другого устройства пришла правка", record.id
        );
        return Ok(true);
    }
    if same_content(db, keys, table, record).await? {
        return Ok(false);
    }
    let preserved = super::keep_losing_version(db, table, &record.id, record.deleted).await?;
    info!(
        target: "sync",
        "своя версия {} сохранена как {preserved}: с сервера пришла другая", record.id
    );
    Ok(true)
}

/// Номер изменения записи в журнале на сейчас: с ним применение сверяется под
/// блокировкой записи. Для неизвестного вида проверять нечего (`None` снаружи).
async fn seq_of(db: &SqlitePool, record: &WireRecord) -> Result<Option<Option<i64>>> {
    match table_kind(&record.kind) {
        Some(table) => Ok(Some(super::journal_seq(db, table, &record.id).await?)),
        None => Ok(None),
    }
}

/// `expected_seq`: `Some(номер)` — применять, только если номер в журнале
/// всё ещё этот (`Some(None)` — записи в журнале ещё нет); `None` — не сверять.
async fn apply_one(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    record: &WireRecord,
    expected_seq: Option<Option<i64>>,
) -> Result<super::Applied> {
    // Неизвестный вид пропускаем, а не роняем проход: сервер вправе завести
    // новый вид записи раньше, чем клиент научится его понимать, и старая
    // версия приложения не должна из-за этого переставать работать.
    let Some(table) = table_kind(&record.kind) else {
        anyhow::bail!(
            "вид '{}' этой версии приложения неизвестен",
            refused::safe_kind(&record.kind)
        );
    };

    if record.deleted {
        super::apply_tombstone(db, table, &record.id, record.revision).await?;
        return Ok(super::Applied::Done);
    }

    let blob = record
        .blob
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("запись не удалена, но блоба нет"))?;
    // Блоб приходит одной строкой: nonce впереди, внутри неё. Локально они
    // хранятся раздельно, поэтому здесь разбираем.
    let raw = B64.decode(blob)?;
    if raw.len() <= 12 {
        anyhow::bail!("блоб короче nonce");
    }
    let (nonce, ciphertext) = raw.split_at(12);
    super::apply_record(
        db,
        keys,
        table,
        &record.id,
        record.revision,
        nonce,
        ciphertext,
        expected_seq,
    )
    .await
}

/// Версия, которую сервер называет принятой, должна сходиться с отправленной:
/// отправили `n` — стало `n + 1` (у новой записи отправлено и принято 1).
/// Надгробию достаточно «не меньше»: другое устройство могло уйти вперёд.
fn accepted_revision_ok(sent: &WireRecord, got: i64) -> bool {
    if !revision_ok(got) {
        return false;
    }
    match sent.deleted {
        // Надгробию годится любая версия в пределах: сервер принимает удаление
        // при любой версии, другое устройство могло уйти вперёд, а сервер, не
        // знающий запись, назовёт 1. Известную версию это не понижает
        // (`mark_tombstone_synced`).
        true => true,
        false => sent.revision.checked_add(1) == Some(got) || (sent.revision == 1 && got == 1),
    }
}

/// Проверить пункт «принято» из ответа сервера по тому, что отправляли.
fn vet_accepted<'a>(
    batch: &'a [WireRecord],
    accepted: &super::api::Accepted,
    seen: &mut std::collections::HashSet<String>,
) -> Result<&'a WireRecord> {
    let sent = batch
        .iter()
        .find(|r| r.id == accepted.id)
        .filter(|_| seen.insert(accepted.id.clone()))
        .ok_or_else(|| {
            anyhow::anyhow!("сервер принял запись, которую мы не отправляли")
                .context(Refusal::Tampered)
        })?;
    // Законное «1» для записи, которую сервер уже не знает (убрал за давностью),
    // — не подозрение к серверу, а отдельное сообщение.
    if !sent.deleted
        && revision_ok(accepted.revision)
        && accepted.revision == 1
        && sent.revision > 1
    {
        return Err(
            anyhow::anyhow!("сервер не знает эту запись, принял её как новую")
                .context(Refusal::UnknownToServer(true)),
        );
    }
    if !accepted_revision_ok(sent, accepted.revision) {
        return Err(anyhow::anyhow!(
            "отправлена версия {}, сервер назвал принятой {}",
            sent.revision,
            accepted.revision
        )
        .context(Refusal::Rollback));
    }
    Ok(sent)
}

/// Конфликт принимается только по записи из этой пачки, не принятой сервером,
/// и только если серверная версия — про ту же запись того же вида.
fn vet_conflict(
    batch: &[WireRecord],
    accepted: &[super::api::Accepted],
    conflict: &super::api::Conflict,
) -> Result<()> {
    let sent = batch.iter().find(|r| r.id == conflict.id);
    let honest = sent.is_some_and(|s| {
        s.id == conflict.server.id
            && s.kind == conflict.server.kind
            && !accepted.iter().any(|a| a.id == conflict.id)
            && revision_ok(conflict.server.revision)
    });
    match honest {
        true => Ok(()),
        false => {
            Err(anyhow::anyhow!("конфликт не по отправленной записи").context(Refusal::Tampered))
        }
    }
}

/// Отказать пункту ответа сервера: в журнал прохода и в список для человека.
/// Называем запись, только если она была в пачке или идентификатор годится.
async fn refuse_reply(
    db: &SqlitePool,
    id: &str,
    wire: &str,
    error: &anyhow::Error,
    report: &mut SyncReport,
) -> Result<()> {
    warn!(target: "sync", "ответ сервера отвергнут: {error:#}");
    report
        .failed
        .push(format!("ответ сервера отвергнут: {error:#}"));
    if let Some(table) = table_kind(wire) {
        // Запись, неизвестную серверу, называем неотправленной, остальное — непринятым.
        let direction = match error.downcast_ref::<Refusal>() {
            Some(Refusal::UnknownToServer(_)) => Direction::Out,
            _ => Direction::In,
        };
        refused::note(db, table, id, direction, error).await?;
    }
    Ok(())
}

/// Отправить накопленное.
async fn push(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    api: &ApiClient,
    access: &str,
    epoch: u64,
    report: &mut SyncReport,
) -> Result<()> {
    // Записи, которые за этот проход уже уводили под новый id: сервер,
    // отвечающий конфликтом на каждую отправку, иначе гонял бы нас по кругу.
    let mut moved = std::collections::HashSet::new();
    let mut rounds = 0usize;
    loop {
        check_not_cancelled(epoch)?;
        let waiting = super::pending(db, PUSH_BATCH).await?;
        if waiting.is_empty() {
            return Ok(());
        }
        rounds += 1;
        if rounds > MAX_PUSH_ROUNDS {
            warn!(target: "sync", "кругов отправки слишком много, прекращаем");
            report
                .failed
                .push("предел кругов отправки за проход".to_string());
            report.limit_hit = true;
            return Ok(());
        }

        // Номера изменений — до чтения записей: правка, сделанная после, даст
        // другой номер, и отметка «отправлено» её не снимет (#315).
        let mut seqs = std::collections::HashMap::new();
        for envelope in &waiting {
            seqs.insert(
                (envelope.kind.clone(), envelope.sync_id.clone()),
                envelope.seq,
            );
        }
        let mut batch = Vec::with_capacity(waiting.len());
        for envelope in &waiting {
            match build(db, keys, envelope).await {
                Ok(Some(record)) => batch.push(record),
                // Собрать нечего — обычное дело для записи, удалённой уже
                // после того, как она попала в очередь.
                Ok(None) => {}
                Err(e) => {
                    warn!(target: "sync", "не удалось собрать {}: {e:#}", envelope.sync_id);
                    report
                        .failed
                        .push(format!("{} ({}): {e:#}", envelope.sync_id, envelope.kind));
                    refused::note(db, &envelope.kind, &envelope.sync_id, Direction::Out, &e)
                        .await?;
                }
            }
        }

        if batch.is_empty() {
            return Ok(());
        }

        let base = super::cursor(db).await?;
        let result = api.push(access, base, &batch).await?;
        // Пунктов в ответе не больше, чем записей в пачке: «принято»,
        // «конфликт», «неизвестна» — каждое про отправленную запись.
        if result.accepted.len() > batch.len()
            || result.conflicts.len() > batch.len()
            || result.unknown.len() > batch.len()
        {
            return Err(anyhow::anyhow!(
                "ответ сервера длиннее пачки: {}/{}/{} пунктов на {} записей",
                result.accepted.len(),
                result.conflicts.len(),
                result.unknown.len(),
                batch.len()
            )
            .context(Refusal::Tampered));
        }

        let mut rejected = 0usize;
        let mut taken = 0usize;
        // Записи, отложенные этим ответом («сервер не знает»): из очереди
        // они ушли, значит отправка сдвинулась.
        let mut parked_now = 0usize;
        let mut seen = std::collections::HashSet::new();
        for accepted in &result.accepted {
            let sent = match vet_accepted(&batch, accepted, &mut seen) {
                Ok(sent) => sent,
                Err(e) => {
                    rejected += 1;
                    if matches!(
                        e.downcast_ref::<Refusal>(),
                        Some(Refusal::UnknownToServer(_))
                    ) {
                        parked_now += 1;
                    }
                    let wire = batch
                        .iter()
                        .find(|r| r.id == accepted.id)
                        .map_or("", |r| r.kind.as_str());
                    refuse_reply(db, &accepted.id, wire, &e, report).await?;
                    continue;
                }
            };
            // В журнале запись зовётся по таблице, а сервер вернул вид с
            // провода — переводим обратно, иначе отметка «отправлено» не
            // найдёт свою строку и запись поедет второй раз.
            let kind = table_kind(&sent.kind).unwrap_or_default();
            taken += 1;
            // Версию записываем ту, что назвал сервер, а не вычисляем: правило
            // «прислал N — стало N+1» неверно для новой записи, ей сервер
            // присваивает 1.
            let seq = seqs.get(&(kind.to_string(), accepted.id.clone())).copied();
            super::mark_synced_at(db, kind, &accepted.id, accepted.revision, seq).await?;
            if batch.iter().any(|r| r.id == accepted.id && !r.deleted) {
                super::mark_v2(db, kind, &accepted.id).await?;
            }
            refused::resolve(db, kind, &accepted.id, None).await?;
            report.sent += 1;
        }

        // «Сервер не знает запись»: честный ответ, а не подозрение. Запись
        // откладывается (`parked`) и уходит из очереди до решения человека, а
        // отказ показывается из журнала. Это шаг вперёд: остальные записи
        // отправляются дальше.
        let mut seen_unknown = std::collections::HashSet::new();
        for item in &result.unknown {
            let sent = batch.iter().find(|r| r.id == item.id);
            // Надгробие записи, которой у сервера нет: удалять нечего, дело
            // сделано. Отложенная запись, удалённая человеком, уходит этим путём.
            if let Some(tomb) = sent.filter(|s| {
                s.deleted
                    && !result.accepted.iter().any(|a| a.id == item.id)
                    && !result.conflicts.iter().any(|c| c.id == item.id)
                    && seen_unknown.insert(item.id.clone())
            }) {
                if let Some(table) = table_kind(&tomb.kind) {
                    let seq = seqs.get(&(table.to_string(), tomb.id.clone())).copied();
                    super::mark_tombstone_synced(db, table, &tomb.id, tomb.revision, seq).await?;
                    taken += 1;
                }
                continue;
            }
            let honest = sent.is_some_and(|s| {
                !s.deleted
                    && s.revision > 1
                    && !result.accepted.iter().any(|a| a.id == item.id)
                    && !result.conflicts.iter().any(|c| c.id == item.id)
                    && seen_unknown.insert(item.id.clone())
            });
            match sent.filter(|_| honest) {
                Some(sent) => {
                    let e =
                        anyhow::anyhow!("сервер не знает запись, правка версии {}", sent.revision)
                            .context(Refusal::UnknownToServer(false));
                    if let Some(table) = table_kind(&sent.kind) {
                        refused::note(db, table, &sent.id, Direction::Out, &e).await?;
                        parked_now += 1;
                    }
                }
                None => {
                    rejected += 1;
                    let e =
                        anyhow::anyhow!("сервер назвал неизвестной запись, которой нет в пачке")
                            .context(Refusal::Tampered);
                    let wire = sent.map_or("", |r| r.kind.as_str());
                    refuse_reply(db, &item.id, wire, &e, report).await?;
                }
            }
        }

        let mut resolved = false;
        let mut seen_conflicts = std::collections::HashSet::new();
        for conflict in &result.conflicts {
            let vetted =
                vet_conflict(&batch, &result.accepted, conflict).and_then(
                    |()| match seen_conflicts.insert(conflict.id.clone()) {
                        true => Ok(()),
                        false => Err(anyhow::anyhow!("повторный конфликт по одной записи")
                            .context(Refusal::Tampered)),
                    },
                );
            if let Err(e) = vetted {
                rejected += 1;
                // Называем запись из пачки; чужой идентификатор — только если он
                // выглядит как идентификатор, иначе остаётся строка в журнале.
                let (id, wire) = match batch.iter().find(|r| r.id == conflict.id) {
                    Some(sent) => (sent.id.as_str(), sent.kind.as_str()),
                    None => (conflict.server.id.as_str(), conflict.server.kind.as_str()),
                };
                refuse_reply(db, id, wire, &e, report).await?;
                continue;
            }
            resolved |= resolve(db, keys, conflict, report, &mut moved).await?;
        }

        // Курсор двигаем и после отправки: свои же записи иначе вернутся
        // следующим получением. Если в ответе было что-то не то, не двигаем:
        // непроверенный ответ не повод перепрыгивать чужие записи.
        if rejected == 0 {
            advance_after_push(db, base, &result).await?;
        }

        // Ни одна запись не сдвинулась — дальше пойдём по кругу. Конфликт, от
        // которого мы отказались (откат), записи тоже не двигает.
        if taken == 0 && !resolved && parked_now == 0 {
            warn!(target: "sync", "ни одна запись не сдвинулась, прекращаем отправку");
            return Ok(());
        }
    }
}

/// Собрать запись для отправки.
async fn build(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    envelope: &super::RecordEnvelope,
) -> Result<Option<WireRecord>> {
    let Some(wire) = wire_kind(&envelope.kind) else {
        anyhow::bail!("для '{}' нет вида на проводе", envelope.kind);
    };

    // Надгробие уходит без содержимого.
    if envelope.deleted {
        return Ok(Some(WireRecord {
            id: envelope.sync_id.clone(),
            kind: wire.to_string(),
            blob: None,
            nonce: None,
            revision: envelope.revision.max(1),
            deleted: true,
        }));
    }

    let Some(payload) = super::record_payload(db, &envelope.kind, &envelope.sync_id).await? else {
        return Ok(None);
    };

    // Формат v2 (ревью 2026-11-17, S2): версия, от которой отправляем, —
    // внутри блоба, а сам блоб привязан к своей записи через AAD.
    let mut payload = payload;
    let revision = envelope.revision.max(1);
    payload
        .as_object_mut()
        .context("полезная нагрузка записи не объект")?
        .insert(super::REV_FIELD.to_string(), revision.into());
    let text = serde_json::to_vec(&payload)?;
    let aad = super::record_aad(&envelope.kind, &envelope.sync_id);
    let sealed = super::keys::seal_for_wire_with_aad(&keys.current, &text, &aad)?;

    // Предел проверяем у себя: узнать о переполнении из отказа сервера можно,
    // но тогда впустую уедет вся пачка, а виноватую запись придётся вылавливать
    // из ответа.
    if sealed.len() > MAX_BLOB_BYTES {
        return Err(
            anyhow::anyhow!("{} байт при пределе {}", sealed.len(), MAX_BLOB_BYTES)
                .context(Refusal::TooLarge),
        );
    }

    Ok(Some(WireRecord {
        id: envelope.sync_id.clone(),
        kind: wire.to_string(),
        blob: Some(sealed),
        // Nonce едет первыми байтами внутри блоба, отдельным полем он не
        // нужен. Шлём null осознанно: пустая строка всё равно превращалась
        // сервером в null, только молча. Удалённую запись отличает `deleted`.
        nonce: None,
        // Версия не меньше единицы: нуля не бывает ни у одной записи.
        revision: envelope.revision.max(1),
        deleted: false,
    }))
}

/// Разрешить конфликт: серверная версия становится основной, наша сохраняется
/// отдельной записью.
///
/// Молча выбросить свою правку нельзя. Сервер не видит содержимого и слить
/// изменения не может, а исчезнувший без следа пароль от боевого сервера
/// человек обнаружит в худший момент.
///
/// `Ok(false)` — не разрешён: запись осталась неотправленной.
async fn resolve(
    db: &SqlitePool,
    keys: &super::RecordKeys,
    conflict: &super::api::Conflict,
    report: &mut SyncReport,
    moved: &mut std::collections::HashSet<String>,
) -> Result<bool> {
    if !refused::is_record_id(&conflict.id) || !refused::is_record_id(&conflict.server.id) {
        warn!(target: "sync", "конфликт с недопустимым идентификатором пропущен");
        report
            .failed
            .push("конфликт с недопустимым идентификатором пропущен".to_string());
        return Ok(false);
    }
    let Some(kind) = table_kind(&conflict.server.kind) else {
        report.failed.push(format!(
            "конфликт по неизвестному виду '{}'",
            refused::safe_kind(&conflict.server.kind)
        ));
        return Ok(false);
    };

    // Запись, уведённую под новый id в этом проходе, второй раз не уводим:
    // конфликт по только что заведённой копии — не к добру.
    if moved.contains(&conflict.id) {
        let e = anyhow::anyhow!("конфликт по записи, уже уведённой в этом проходе")
            .context(Refusal::Tampered);
        refuse_incoming(db, &conflict.server, &e, report).await?;
        return Ok(false);
    }

    // Серверная «победившая» версия не может быть старше нашей: это откат,
    // и уводить ради него свою правку нельзя.
    if let Some(local) = super::local_revision(db, kind, &conflict.id).await? {
        if conflict.server.revision < local {
            let e = anyhow::anyhow!(
                "версия сервера {} старше известной {local}",
                conflict.server.revision
            )
            .context(Refusal::OlderThanKnown);
            refuse_incoming(db, &conflict.server, &e, report).await?;
            return Ok(false);
        }
    }

    // Та же проверка, что при получении: версия не новее нашей — не повод
    // применять серверную запись поверх своей.
    if matches!(is_stale(db, &conflict.server).await, Ok(true) | Err(_)) {
        let e = anyhow::anyhow!("версия сервера не новее известной").context(Refusal::Rollback);
        refuse_incoming(db, &conflict.server, &e, report).await?;
        return Ok(false);
    }

    if let Some(e) = unfit(keys, &conflict.server) {
        refuse_incoming(db, &conflict.server, &e, report).await?;
        // Сервер хранит мусор или откат, а у нас неотправленная правка. Сами
        // ничего не перезаписываем: настоящая правка с другого устройства при
        // этом пропала бы. Номер версии запоминаем — по согласию человека
        // (`overwrite_refused`) своё уйдёт поверх.
        refused::set_server_revision(db, kind, &conflict.id, conflict.server.revision).await?;
        return Ok(false);
    }

    // Прежний формат вместо нового — откат: свою правку ради него не уводим.
    if let Some((_, false)) = open_blob(keys, &conflict.server) {
        if let Err(e) = super::refuse_downgrade(db, kind, &conflict.id).await {
            warn!(target: "sync", "конфликт по {}: {e}", conflict.id);
            note_old_version(db, kind, &conflict.id, conflict.server.revision).await?;
            return Ok(false);
        }
    }

    // Содержимое одно и то же — принимаем номер версии, копия не нужна.
    // Номер в журнале читается до сравнения: если человек изменит запись
    // между сравнением и применением, `apply_record` заметит расхождение и
    // ничего не напишет — конфликт останется до следующего прохода.
    let seq = seq_of(db, &conflict.server).await?;
    if same_content(db, keys, kind, &conflict.server).await? {
        match apply_one(db, keys, &conflict.server, seq).await {
            Ok(super::Applied::Changed) => return Ok(false),
            Ok(_) => {}
            Err(e) => {
                refuse_incoming(db, &conflict.server, &e, report).await?;
                return Ok(false);
            }
        }
        refused::resolve(db, kind, &conflict.id, None).await?;
        return Ok(true);
    }

    // Сначала уводим свою версию под новым именем, потом кладём серверную на
    // прежнее место. Обратный порядок затёр бы нашу правку.
    let preserved =
        super::keep_losing_version(db, kind, &conflict.id, conflict.server.deleted).await?;
    info!(
        target: "sync",
        "конфликт по {}: наша версия сохранена как {preserved}", conflict.id
    );
    moved.insert(preserved);

    match apply_one(db, keys, &conflict.server, None).await {
        Ok(super::Applied::Done) => refused::resolve(db, kind, &conflict.id, None).await?,
        Ok(super::Applied::Deferred | super::Applied::Changed) => {}
        Err(e) => refuse_incoming(db, &conflict.server, &e, report).await?,
    }

    report.conflicts += 1;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fresh_db() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("подключение к памяти");
        crate::db::MIGRATOR.run(&pool).await.expect("миграции");
        pool
    }

    const ID: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER: &str = "22222222-2222-4222-8222-222222222222";

    async fn db_with_group(revision: i64) -> SqlitePool {
        let db = fresh_db().await;
        sqlx::query("INSERT INTO groups (name, sort_order, sync_id) VALUES ('Prod', 0, ?1)")
            .bind(ID)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE sync_journal SET revision = ?1, dirty = 0 WHERE sync_id = ?2")
            .bind(revision)
            .bind(ID)
            .execute(&db)
            .await
            .unwrap();
        db
    }

    fn wire(revision: i64) -> WireRecord {
        WireRecord {
            id: ID.into(),
            kind: wire_kind("groups").unwrap().into(),
            blob: None,
            nonce: None,
            revision,
            deleted: false,
        }
    }

    /// Отправляемый блоб — v2: версия внутри и привязка к своей записи.
    /// Тот же блоб под чужим `sync_id` не открывается (ревью 2026-11-17, S2):
    /// раньше сервер мог переложить запись куда угодно.
    #[tokio::test]
    async fn a_sent_record_is_bound_to_its_place_and_carries_its_revision() {
        let db = db_with_group(4).await;
        let keys = crate::sync::RecordKeys::only([3u8; 32]);
        let envelope = crate::sync::RecordEnvelope {
            kind: "groups".into(),
            sync_id: ID.into(),
            revision: 4,
            deleted: false,
            seq: 0,
        };
        let record = build(&db, &keys, &envelope).await.unwrap().unwrap();
        let raw = B64.decode(record.blob.unwrap()).unwrap();
        let (nonce, ct) = raw.split_at(12);

        let (payload, v2) = keys.open_record("groups", ID, nonce, ct).unwrap();
        assert!(v2);
        assert_eq!(payload[crate::sync::REV_FIELD], 4);
        crate::sync::check_bound_revision(&payload, 5).expect("честная следующая версия");

        assert!(keys.open_record("groups", OTHER, nonce, ct).is_err());
        assert!(keys.open_record("hosts", ID, nonce, ct).is_err());
    }

    /// Старый блоб под новым номером — откат, а не обновление.
    #[test]
    fn the_inner_revision_must_match_the_servers() {
        let at = |n: i64| serde_json::json!({ "name": "x", "_rev": n });
        assert!(crate::sync::check_bound_revision(&at(3), 4).is_ok());
        assert!(crate::sync::check_bound_revision(&at(1), 1).is_ok());
        assert!(crate::sync::check_bound_revision(&at(3), 9).is_err());
        assert!(crate::sync::check_bound_revision(&at(3), 3).is_err());
        assert!(crate::sync::check_bound_revision(&serde_json::json!({}), 2).is_err());
    }

    /// Версия старше известной отвергается, та же — пропускается молча.
    /// Раньше любая пришедшая версия применялась: сервер мог вернуть прошлое
    /// состояние записи.
    #[tokio::test]
    async fn an_older_version_from_the_server_is_refused() {
        let db = db_with_group(5).await;
        assert!(is_stale(&db, &wire(3)).await.is_err());
        assert!(is_stale(&db, &wire(5)).await.unwrap());
        assert!(!is_stale(&db, &wire(6)).await.unwrap());

        let mut unknown = wire(1);
        unknown.id = OTHER.into();
        assert!(!is_stale(&db, &unknown).await.unwrap());
    }

    /// Пара удалений проходит, большинство записей разом — нет (#275).
    /// Согласие и счётчик не переживают выход или смену сервера.
    #[tokio::test]
    async fn consent_to_mass_delete_is_forgotten_on_sign_out() {
        let db = fresh_db().await;
        for key in [HELD_DELETES, ALLOW_MASS_DELETE] {
            sqlx::query("INSERT INTO settings (key, value) VALUES (?1, '1')")
                .bind(key)
                .execute(&db)
                .await
                .unwrap();
        }
        forget_mass_delete(&db).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settings WHERE key IN (?1, ?2)")
            .bind(HELD_DELETES)
            .bind(ALLOW_MASS_DELETE)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }

    /// Частями — то же самое, что разом (С3).
    #[test]
    fn deletions_add_up_within_the_window() {
        assert!(!needs_consent(0, 3, 8));
        assert!(needs_consent(3, 3, 5), "6 из 8 за два прохода");
        assert!(needs_consent(4, 1, 4), "по одному тоже считается");
        assert!(!needs_consent(6, 0, 2), "новых нет — спрашивать не о чем");
        assert!(!needs_consent(10, 1, 100), "обычная уборка");
    }

    #[tokio::test]
    async fn old_deletions_leave_the_window() {
        let db = fresh_db().await;
        note_delete(&db, 1_000).await.unwrap();
        note_delete(&db, 1_000).await.unwrap();
        note_delete(&db, 2_000).await.unwrap();
        let sum = |h: Vec<(i64, i64)>| h.iter().map(|(_, n)| n).sum::<i64>();
        assert_eq!(sum(recent_deletes(&db, 2_000).await.unwrap()), 3);
        let later = 1_000 + DELETE_WINDOW_SECS;
        assert_eq!(sum(recent_deletes(&db, later).await.unwrap()), 1);
        // Выход счёт не снимает.
        forget_mass_delete(&db).await.unwrap();
        assert_eq!(sum(recent_deletes(&db, 2_000).await.unwrap()), 3);
    }

    #[test]
    fn many_deletions_at_once_need_consent() {
        assert!(!is_mass_delete(2, 100));
        assert!(!is_mass_delete(20, 100), "20 из 100 — обычная уборка");
        assert!(!is_mass_delete(4, 4), "меньше порога — не массово");
        assert!(is_mass_delete(5, 8));
        assert!(is_mass_delete(60, 100));
    }

    /// Считаются только надгробия, которые сотрут у нас живую запись.
    #[tokio::test]
    async fn only_deletions_of_live_records_are_counted() {
        let db = db_with_group(2).await;
        let mut gone = wire(3);
        gone.deleted = true;
        let mut unknown = gone.clone();
        unknown.id = OTHER.into();
        let alive = wire(3);
        assert_eq!(live_deletes(&db, &[gone, unknown, alive]).await.unwrap(), 1);
    }

    #[test]
    fn a_report_says_what_happened_not_just_how_many() {
        // «Синхронизировано 12» не отвечает на вопрос, что произошло.
        let report = SyncReport {
            received: 3,
            sent: 2,
            conflicts: 1,
            failed: vec!["abc (hosts): битый блоб".into()],
            cursor: 42,
            held_deletes: 0,
            unknown_kind: 0,
            limit_hit: false,
            restored: 0,
        };
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"received\":3"));
        assert!(json.contains("\"conflicts\":1"));
        assert!(
            json.contains("битый блоб"),
            "виноватая запись должна быть названа"
        );
    }

    #[test]
    fn the_batch_size_stays_within_what_the_server_accepts() {
        // Сравнение постоянных величин clippy справедливо считает бессмыслицей
        // в проверке, поэтому сверяем через переменные: смысл в том, чтобы
        // правка предела здесь не разошлась с тем, что принимает сервер.
        let limits = [PUSH_BATCH, PULL_LIMIT];
        assert!(
            limits.iter().all(|n| *n <= 500),
            "сервер принимает не более 500 за раз: {limits:?}"
        );
    }
}

#[cfg(test)]
#[path = "mixed_versions_tests.rs"]
mod mixed_versions_tests;
