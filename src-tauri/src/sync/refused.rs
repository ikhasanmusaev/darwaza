//! Записи, которые синхронизация не приняла или не смогла отправить.
//!
//! Хранятся между проходами: проход идёт и в фоне, а курсор уходит дальше, так
//! что отказ, увиденный только в отчёте, человек не увидел бы вовсе.

use super::engine::{get_setting, put_setting};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

pub(super) const REFUSED_RECORDS: &str = "sync.refused_records";
/// Старые строки списка отброшены из-за предела: окно скажет, что видна не вся картина.
pub(super) const REFUSED_TRUNCATED: &str = "sync.refused_truncated";

/// Код отказа «сервер не знает запись».
const UNKNOWN_CODE: &str = "errors.syncRecordUnknownToServer";

/// Предел списка: испорченный сервер не должен растить настройку без конца.
const MAX_KEPT: usize = 200;

/// Причина отказа, которую различает окно. Кладётся контекстом в ошибку.
#[derive(Debug, Clone)]
pub(super) enum Refusal {
    /// Блоб не открывается на своём месте.
    Tampered,
    /// Сервер вернул прошлое состояние записи.
    Rollback,
    /// Запись не помещается в предел сервера.
    TooLarge,
    /// Для этого сервера уже есть отпечаток, другой: оставлен прежний ключ.
    /// В значении — имя сервера, оно здешнее.
    HostKeyMismatch(String),
    /// Ключ приходит с сервера, но человек убрал его на этом устройстве.
    /// Имя сервера и хеш тройки: снимается отказ только по тому же ключу.
    HostKeyForgotten(String, String),
    /// Сервер называет версию ниже известной нам: исправить это отсюда нельзя.
    OlderThanKnown,
    /// Запись ждёт другую, которой здесь ещё нет (проброс — своего хоста).
    /// В значении — название из блоба (очищенное, с пределом).
    WaitingForParent(String),
    /// Сервер принял запись как новую: он её уже не знает (убрал за давностью).
    /// `true` — сервер принял запись как новую (копия у него есть).
    UnknownToServer(bool),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Tampered => "запись не открывается на своём месте",
            Self::Rollback => "возможен откат",
            Self::TooLarge => "запись не влезает",
            Self::HostKeyMismatch(_) => "отпечаток сервера отличается от здешнего",
            Self::HostKeyForgotten(..) => "ключ убран человеком на этом устройстве",
            Self::OlderThanKnown => "версия сервера старше известной: возможен откат",
            Self::WaitingForParent(_) => "запись ждёт другую, которая ещё не приехала",
            Self::UnknownToServer(_) => "сервер не знает запись",
        })
    }
}

/// Ключ локали по ошибке.
fn code_of(error: &anyhow::Error) -> &'static str {
    match error.downcast_ref::<Refusal>() {
        Some(Refusal::Tampered) => "errors.syncRecordTampered",
        Some(Refusal::Rollback | Refusal::OlderThanKnown) => "errors.syncRecordRollback",
        Some(Refusal::TooLarge) => "errors.syncRecordTooLarge",
        Some(Refusal::HostKeyMismatch(_)) => "errors.syncHostKeyMismatch",
        Some(Refusal::HostKeyForgotten(..)) => "errors.syncHostKeyForgotten",
        Some(Refusal::UnknownToServer(_)) => "errors.syncRecordUnknownToServer",
        Some(Refusal::WaitingForParent(_)) => "errors.syncRecordWaiting",
        None => "errors.syncRecordFailed",
    }
}

/// Отказ, который может означать подмену на сервере: считается тревогой и
/// не вытесняется из списка прочими.
fn is_alert(code: &str) -> bool {
    matches!(
        code,
        "errors.syncRecordTampered" | "errors.syncRecordRollback" | "errors.syncHostKeyMismatch"
    )
}

/// Эти отказы может вызвать подмена, поэтому их снимает только человек.
fn is_sticky(code: &str) -> bool {
    matches!(
        code,
        "errors.syncRecordTampered"
            | "errors.syncRecordRollback"
            | "errors.syncHostKeyMismatch"
            | "errors.syncHostKeyForgotten"
    )
}

/// Идентификатор записи с сервера: только UUID. Всё прочее в журнал и в
/// настройку не попадает (строка без предела длины и с любыми символами).
pub(crate) fn is_record_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Не принято с сервера.
    In,
    /// Не отправлено.
    Out,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    kind: String,
    sync_id: String,
    direction: Direction,
    code: String,
    /// Название, когда самой записи на устройстве нет (берётся только из
    /// здешних данных, не из отвергнутого блоба).
    #[serde(default)]
    name: String,
    /// Хеш тройки (сервер, тип, отпечаток) для отказа «ключ убран человеком».
    #[serde(default)]
    triple: String,
    /// `recreate` — отсюда не исправить.
    #[serde(default)]
    remedy: Option<String>,
    /// Версия, которую сервер хранил, когда у нас была неотправленная правка:
    /// по согласию человека своя версия уходит поверх неё.
    #[serde(default)]
    server_revision: Option<i64>,
}

/// То, что видит окно.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RefusedRecord {
    pub code: String,
    pub kind: String,
    pub sync_id: String,
    /// Название, как оно записано здесь; пусто, если записи на устройстве нет.
    pub name: String,
    pub direction: Direction,
    /// `"recreate"` — сервер хранит версию ниже нашей, поправить это отсюда
    /// нельзя: совет — удалить запись и завести заново. Иначе `null`.
    pub remedy: Option<&'static str>,
    /// У нас неотправленная правка, а сервер хранит то, за что не может
    /// поручиться (подмену или откат): можно «Перезаписать своей версией» —
    /// `sync_overwrite_refused_record`. Правка, настоящая или нет, которую
    /// сервер хранит вместо неё, пропадёт у всех устройств без копии.
    pub can_overwrite: bool,
    /// «Закрыть» эту строку уберёт. `false` у ожидающих и отложенных «сервер не
    /// знает запись»: они уходят сами (хост приехал) или действием над записью.
    pub dismissible: bool,
}

async fn load(db: &SqlitePool) -> Result<Vec<Entry>> {
    let Some(text) = get_setting(db, REFUSED_RECORDS).await? else {
        return Ok(Vec::new());
    };
    // Испорченный список — не повод ронять проход и статус: он только для окна.
    Ok(serde_json::from_str(&text).unwrap_or_else(|_| {
        tracing::warn!(target: "sync", "список непринятых записей не читается, считаем пустым");
        Vec::new()
    }))
}

/// Вид записи с сервера для журнала и сообщений: только короткие строчные
/// буквы, остальное — не наше дело и в журнал не идёт.
pub(super) fn safe_kind(kind: &str) -> &str {
    let plain = !kind.is_empty()
        && kind.len() <= 20
        && kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    match plain {
        true => kind,
        false => "неизвестный вид",
    }
}

/// Тот же отпечаток, что у нас, пришёл снова: прежний отказ неактуален.
pub(super) async fn clear_host_key_mismatch(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
) -> Result<()> {
    let mut entries = load(db).await?;
    let before = entries.len();
    entries.retain(|e| {
        e.kind != kind || e.sync_id != sync_id || e.code != "errors.syncHostKeyMismatch"
    });
    if entries.len() == before {
        return Ok(());
    }
    save(db, &entries).await
}

/// Человек снова принял этот ключ: снимается отказ «вы это убирали» по той же
/// тройке (сервер, тип, отпечаток), а не по всему серверу.
pub async fn clear_host_key_forgotten(db: &SqlitePool, triple: &str) -> Result<()> {
    let mut entries = load(db).await?;
    let before = entries.len();
    entries.retain(|e| e.code != "errors.syncHostKeyForgotten" || e.triple != triple);
    if entries.len() == before {
        return Ok(());
    }
    save(db, &entries).await
}

async fn save(db: &SqlitePool, entries: &[Entry]) -> Result<()> {
    put_setting(db, REFUSED_RECORDS, &serde_json::to_string(entries)?).await
}

pub(super) async fn note(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
    direction: Direction,
    error: &anyhow::Error,
) -> Result<()> {
    if !is_record_id(sync_id) {
        return Ok(());
    }
    // Запись, которую сервер не знает, живёт в журнале (`parked`), а не в
    // списке настройки: из очереди она уходит, иначе расписание гоняло бы её
    // каждую минуту, а двести таких заняли бы всю пачку; в предел списка
    // она не входит, строку для окна строит `list` из журнала.
    if let Some(Refusal::UnknownToServer(copy)) = error.downcast_ref::<Refusal>() {
        // 1 — копии у сервера нет, 2 — сервер принял её как новую (есть копия).
        let parked: i64 = if *copy { 2 } else { 1 };
        sqlx::query("UPDATE sync_journal SET parked = ?3 WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .bind(parked)
            .execute(db)
            .await?;
        return Ok(());
    }
    let mut entries = load(db).await?;
    let code = code_of(error);
    // Вызывающий отказ не затирается безобидным: «Закрыть» — только у человека.
    let same = |e: &Entry| e.kind == kind && e.sync_id == sync_id && e.direction == direction;
    if !is_sticky(code) && entries.iter().any(|e| same(e) && is_sticky(&e.code)) {
        return Ok(());
    }
    entries.retain(|e| !same(e));
    entries.push(Entry {
        kind: kind.to_string(),
        sync_id: sync_id.to_string(),
        direction,
        code: code.to_string(),
        name: match error.downcast_ref::<Refusal>() {
            Some(Refusal::HostKeyMismatch(host) | Refusal::HostKeyForgotten(host, _)) => {
                host.clone()
            }
            // Название приходит из блоба: чистим и режем, как любую чужую строку.
            Some(Refusal::WaitingForParent(label)) => label
                .chars()
                .filter(|c| !c.is_control() && !crate::agent::is_invisible(*c))
                .take(80)
                .collect(),
            _ => String::new(),
        },
        triple: match error.downcast_ref::<Refusal>() {
            Some(Refusal::HostKeyForgotten(_, hash)) => hash.clone(),
            _ => String::new(),
        },
        remedy: matches!(
            error.downcast_ref::<Refusal>(),
            Some(Refusal::OlderThanKnown | Refusal::UnknownToServer(_))
        )
        .then(|| "recreate".to_string()),
        server_revision: None,
    });
    // Предел: сначала уходят самые старые отказы без тревоги (в том числе
    // «ключ убран человеком»), тревоги — только когда других не осталось.
    let mut dropped = false;
    while entries.len() > MAX_KEPT {
        let at = entries.iter().position(|e| !is_alert(&e.code)).unwrap_or(0);
        entries.remove(at);
        dropped = true;
    }
    if dropped {
        put_setting(db, REFUSED_TRUNCATED, "1").await?;
    }
    save(db, &entries).await?;
    Ok(())
}

/// Список обрезан: часть старых отказов в нём не показана.
pub async fn truncated(db: &SqlitePool) -> Result<bool> {
    Ok(get_setting(db, REFUSED_TRUNCATED).await?.is_some())
}

/// Запись пришла или ушла исправной. `only` — снять лишь это направление.
pub(super) async fn resolve(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
    only: Option<Direction>,
) -> Result<()> {
    let mut entries = load(db).await?;
    let before = entries.len();
    entries.retain(|e| {
        e.kind != kind
            || e.sync_id != sync_id
            || only.is_some_and(|d| d != e.direction)
            || is_sticky(&e.code)
    });
    if entries.len() == before {
        return Ok(());
    }
    if entries.is_empty() {
        clear_truncated(db).await?;
    }
    save(db, &entries).await
}

async fn clear_truncated(db: &SqlitePool) -> Result<()> {
    sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(REFUSED_TRUNCATED)
        .execute(db)
        .await?;
    Ok(())
}

/// Что показать человеку.
pub async fn list(db: &SqlitePool) -> Result<Vec<RefusedRecord>> {
    let mut records = Vec::new();
    for entry in load(db).await? {
        // «Сервер не знает запись» строится из журнала (ниже): список в
        // настройке закрывают и обрезают, а отложенная запись должна остаться
        // на виду, пока человек не решит.
        if entry.direction == Direction::Out && entry.code == UNKNOWN_CODE {
            continue;
        }
        let payload = super::record_payload(db, &entry.kind, &entry.sync_id).await?;
        // Неотправленную, а затем удалённую запись называть незачем. Непринятую
        // показываем и без местной записи: она могла быть новой.
        if payload.is_none() && entry.direction == Direction::Out {
            continue;
        }
        let dismissible = entry.code != "errors.syncRecordWaiting";
        records.push(RefusedRecord {
            name: payload
                .as_ref()
                .map(super::record_name)
                .unwrap_or(entry.name),
            code: entry.code,
            kind: entry.kind,
            sync_id: entry.sync_id,
            direction: entry.direction,
            remedy: match entry.remedy.as_deref() {
                Some("recreate") => Some("recreate"),
                _ => None,
            },
            can_overwrite: entry.server_revision.is_some() && payload.is_some(),
            dismissible,
        });
    }
    let parked: Vec<(String, String)> = sqlx::query_as(
        "SELECT kind, sync_id FROM sync_journal WHERE parked > 0 AND deleted = 0 \
         ORDER BY updated_at LIMIT 1000",
    )
    .fetch_all(db)
    .await?;
    for (kind, sync_id) in parked {
        // Записи уже нет на устройстве (удалена) — называть нечего.
        let Some(payload) = super::record_payload(db, &kind, &sync_id).await? else {
            continue;
        };
        records.push(RefusedRecord {
            name: super::record_name(&payload),
            code: UNKNOWN_CODE.to_string(),
            kind,
            sync_id,
            direction: Direction::Out,
            remedy: Some("recreate"),
            can_overwrite: false,
            dismissible: false,
        });
    }
    Ok(records)
}

/// Запомнить версию сервера у записи, по которой у нас есть своя правка.
pub(super) async fn set_server_revision(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
    revision: i64,
) -> Result<()> {
    let mut entries = load(db).await?;
    for entry in entries
        .iter_mut()
        .filter(|e| e.kind == kind && e.sync_id == sync_id && e.direction == Direction::In)
    {
        entry.server_revision = Some(revision);
    }
    save(db, &entries).await
}

/// Человек согласился перезаписать серверную версию своей: берём у сервера
/// только номер версии и оставляем своё содержимое к отправке. Если сервер за
/// это время ушёл дальше, отправка станет обычным конфликтом.
pub async fn overwrite_refused(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<()> {
    let mut entries = load(db).await?;
    let revision = entries
        .iter()
        .find(|e| e.kind == kind && e.sync_id == sync_id && e.direction == Direction::In)
        .and_then(|e| e.server_revision)
        .context("для записи нет версии сервера")?;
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
    entries.retain(|e| e.kind != kind || e.sync_id != sync_id);
    save(db, &entries).await
}

/// «Завести заново»: запись, которую сервер не знает (она отложена в журнале,
/// `parked`), получает новый `sync_id` и версию 1; прежняя строка журнала
/// остаётся закрытой (удалена, версия прежняя), строка отказа уходит.
///
/// Ссылки на запись другие записи хранят в блобе по её `sync_id`, поэтому
/// каждая ссылающаяся помечается к отправке: иначе на других устройствах она
/// указывала бы на прежнее имя. Всё в одной транзакции: упасть посередине и
/// оставить половину нельзя. Возвращает новый `sync_id`.
pub async fn recreate(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<String> {
    let table = super::validated_table(kind)?;
    let mut entries = load(db).await?;
    // Источник истины — журнал: список в настройке могли закрыть или обрезать.
    let parked: Option<i64> = sqlx::query_scalar(
        "SELECT parked FROM sync_journal WHERE kind = ?1 AND sync_id = ?2 AND deleted = 0",
    )
    .bind(kind)
    .bind(sync_id)
    .fetch_optional(db)
    .await?;
    let server_copy = match parked {
        Some(2) => true,
        Some(1) => false,
        _ => anyhow::bail!("для записи нет отказа «сервер не знает запись»"),
    };

    let new_id = crate::db::new_sync_id();
    let mut tx = db.begin().await?;

    let renamed = sqlx::query(&format!(
        "UPDATE {table} SET sync_id = ?1 WHERE sync_id = ?2"
    ))
    .bind(&new_id)
    .bind(sync_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    anyhow::ensure!(renamed == 1, "записи нет на этом устройстве");

    // Новую строку журнала завёл триггер (версия 1, к отправке). Прежнюю не
    // убираем, а оставляем закрытой: удалённой, с прежней версией. Без неё
    // защита от отката для прежнего id пропала бы, и старая версия могла бы
    // приехать второй записью. Если сервер принял копию как новую, она у него
    // есть — тогда закрытая строка уходит надгробием.
    sqlx::query(
        "UPDATE sync_journal SET deleted = 1, dirty = ?3, parked = 0, local_id = NULL \
         WHERE kind = ?1 AND sync_id = ?2",
    )
    .bind(kind)
    .bind(sync_id)
    .bind(i64::from(server_copy))
    .execute(&mut *tx)
    .await?;

    super::touch_children(&mut tx, table, &new_id).await?;
    // Новая запись раньше своих потомков того же вида (подгруппа, хост с этим
    // jump): очередь сортирует по времени, а потомок помечен только что.
    sqlx::query(
        "UPDATE sync_journal SET updated_at = datetime(updated_at, '-1 second') \
         WHERE kind = ?1 AND sync_id = ?2",
    )
    .bind(kind)
    .bind(&new_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    entries.retain(|e| e.kind != kind || e.sync_id != sync_id);
    if entries.is_empty() {
        clear_truncated(db).await?;
    }
    save(db, &entries).await?;
    Ok(new_id)
}

/// Сколько отказов могла вызвать подмена (откат, не открывается, чужой
/// отпечаток): окно помечает их заметнее прочих.
pub async fn alerts(db: &SqlitePool) -> Result<i64> {
    Ok(load(db).await?.iter().filter(|e| is_alert(&e.code)).count() as i64)
}

/// Записи неизвестного этой версии вида: `{версия приложения, [id]}`.
/// Версия нужна, чтобы после обновления приложения старое число не висело.
pub(super) const UNKNOWN_KIND: &str = "sync.unknown_kind";

#[derive(Serialize, Deserialize)]
struct Unknown {
    version: String,
    ids: Vec<String>,
}

pub(super) async fn note_unknown(db: &SqlitePool, sync_id: &str) -> Result<()> {
    if !is_record_id(sync_id) {
        return Ok(());
    }
    let version = env!("CARGO_PKG_VERSION").to_string();
    let mut unknown = match get_setting(db, UNKNOWN_KIND).await? {
        Some(text) => serde_json::from_str(&text).unwrap_or_else(|_| Unknown {
            version: version.clone(),
            ids: Vec::new(),
        }),
        None => Unknown {
            version: version.clone(),
            ids: Vec::new(),
        },
    };
    if unknown.version != version {
        unknown = Unknown {
            version,
            ids: Vec::new(),
        };
    }
    if unknown.ids.iter().any(|id| id == sync_id) || unknown.ids.len() >= MAX_KEPT {
        return Ok(());
    }
    unknown.ids.push(sync_id.to_string());
    put_setting(db, UNKNOWN_KIND, &serde_json::to_string(&unknown)?).await
}

/// Сколько записей неизвестного вида пришло и не принято этой версией.
pub async fn unknown_kind_count(db: &SqlitePool) -> Result<i64> {
    let Some(text) = get_setting(db, UNKNOWN_KIND).await? else {
        return Ok(0);
    };
    let Ok(unknown) = serde_json::from_str::<Unknown>(&text) else {
        return Ok(0);
    };
    Ok(match unknown.version == env!("CARGO_PKG_VERSION") {
        true => unknown.ids.len() as i64,
        false => 0,
    })
}

/// Человек прочитал сообщение.
pub async fn forget(db: &SqlitePool) -> Result<()> {
    sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(UNKNOWN_KIND)
        .execute(db)
        .await?;
    clear_truncated(db).await?;
    // Ожидающие записи (проброс без хоста) остаются, как отложенные «сервер не
    // знает»: сама запись лежит в `sync_deferred_records` и применится, когда
    // хост приедет, а строку после «Закрыть» ничто бы не вернуло.
    let mut entries = load(db).await?;
    entries.retain(|e| e.code == "errors.syncRecordWaiting");
    if entries.is_empty() {
        sqlx::query("DELETE FROM settings WHERE key = ?1")
            .bind(REFUSED_RECORDS)
            .execute(db)
            .await?;
    } else {
        save(db, &entries).await?;
    }
    Ok(())
}
