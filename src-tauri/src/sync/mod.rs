//! Клиентская часть синхронизации (#181).
//!
//! Запись превращается в зашифрованный блоб перед отправкой и обратно при
//! приёме. Сервер содержимого не видит и видеть не должен — см.
//! `docs/06-web/04-sync-protocol.md`.
//!
//! Главная тонкость здесь — **ссылки между записями**. Локально хост
//! ссылается на группу числовым ключом, но на другом устройстве у той же
//! группы будет другой номер: автоинкремент у каждой машины свой. Поэтому
//! внутри блоба ссылки хранятся по `sync_id`, а при приёме переводятся
//! обратно в локальные номера.

pub mod account;
pub mod api;
pub mod engine;
pub mod keys;
pub mod refused;
pub mod schedule;
pub mod session;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

/// Запись в том виде, в каком она уезжает на сервер.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordEnvelope {
    pub kind: String,
    pub sync_id: String,
    pub revision: i64,
    pub deleted: bool,
    /// Номер изменения записи в журнале на момент выбора (#315): читается тем
    /// же запросом, что и версия, чтобы правка между двумя чтениями не
    /// потерялась. Ноль — не читался (запись собрана не из очереди отправки).
    #[serde(default)]
    pub seq: i64,
}

/// Перевести локальный номер записи в её `sync_id`.
///
/// `Ok(None)` — записи нет. Это не ошибка: на неё могли ссылаться, а её
/// успели удалить.
pub async fn local_to_sync(db: &SqlitePool, table: &str, local_id: i64) -> Result<Option<String>> {
    // Имя таблицы подставляется форматированием, а не параметром: SQLite не
    // умеет параметризовать имена. Значения приходят из нашего же списка
    // ниже, а не снаружи, так что подстановки извне здесь быть не может.
    let table = validated_table(table)?;
    let sql = format!("SELECT sync_id FROM {table} WHERE id = ?1");
    Ok(sqlx::query_scalar(&sql)
        .bind(local_id)
        .fetch_optional(db)
        .await?
        .flatten())
}

/// Обратный перевод: `sync_id` в локальный номер.
pub async fn sync_to_local(db: &SqlitePool, table: &str, sync_id: &str) -> Result<Option<i64>> {
    let table = validated_table(table)?;
    let sql = format!("SELECT id FROM {table} WHERE sync_id = ?1");
    Ok(sqlx::query_scalar(&sql)
        .bind(sync_id)
        .fetch_optional(db)
        .await?)
}

/// Таблицы, участвующие в синхронизации.
///
/// Список закрытый именно потому, что имя таблицы подставляется в запрос
/// текстом: так проверка становится единственным входом, и добавить туда
/// произвольную строку неоткуда.
pub(crate) const SYNCABLE: [&str; 6] = [
    "groups",
    "hosts",
    "identities",
    "snippets",
    "port_forwards",
    "known_hosts",
];

fn validated_table(table: &str) -> Result<&'static str> {
    SYNCABLE
        .iter()
        .find(|t| **t == table)
        .copied()
        .with_context(|| format!("таблица '{table}' не синхронизируется"))
}

/// Зашифровать полезную нагрузку записи.
pub fn seal(key: &[u8; 32], payload: &serde_json::Value) -> Result<(Vec<u8>, Vec<u8>)> {
    let text = serde_json::to_vec(payload)?;
    crate::crypto::encrypt(key, &text)
}

/// Расшифровать полезную нагрузку.
pub fn open(key: &[u8; 32], nonce: &[u8], ciphertext: &[u8]) -> Result<serde_json::Value> {
    let text = crate::crypto::decrypt(key, nonce, ciphertext)?;
    // Отдельное сообщение: «расшифровалось, но внутри не то» и «не
    // расшифровалось» — разные беды, и путать их при разборе дорого.
    serde_json::from_slice(&text).context("расшифрованная запись не разбирается как JSON")
}

/// AAD блоба записи (ревью 2026-11-17, S2): вид записи и её `sync_id`.
///
/// Сервер видит блобы и может переложить их как угодно: блоб хоста P — под
/// `sync_id` хоста Q, отпечаток одного сервера — к другому. Без AAD такой блоб
/// честно расшифровывался. С ним — открывается только на своём месте.
///
/// Вид — имя таблицы, а не вид на проводе: обе стороны клиента знают его, и
/// соответствие таблица ↔ вид закрытое.
pub fn record_aad(table: &str, sync_id: &str) -> Vec<u8> {
    let mut aad = b"darwaza:record:v2\0".to_vec();
    aad.extend_from_slice(table.as_bytes());
    aad.push(0);
    aad.extend_from_slice(sync_id.as_bytes());
    aad
}

/// Поле внутри блоба: версия, от которой запись отправлена (S2).
pub const REV_FIELD: &str = "_rev";

/// Сверить версию внутри блоба v2 с версией, которую назвал сервер.
///
/// Сервер принимает запись, присланную с версией `n`, и хранит `n + 1`; новую
/// — с версией 1 (клиент шлёт её как `n = 1`). Значит честная пара — `R = n + 1`
/// или `R = n = 1`. Иначе это старый блоб под новым номером: откат записи,
/// например прежний адрес хоста, который уже принадлежит кому-то другому.
pub fn check_bound_revision(payload: &serde_json::Value, revision: i64) -> Result<()> {
    let inner = payload
        .get(REV_FIELD)
        .and_then(|v| v.as_i64())
        .context("в записи v2 нет версии")?;
    if inner.checked_add(1) == Some(revision) || (revision == 1 && inner == 1) {
        return Ok(());
    }
    Err(
        anyhow::anyhow!("версия записи {inner} не сходится с версией сервера {revision}")
            .context(refused::Refusal::Rollback),
    )
}

/// Название записи для сообщений: у разных видов оно в разных полях.
fn record_name(payload: &serde_json::Value) -> String {
    ["name", "label", "hostname", "localPort"]
        .iter()
        .filter_map(|field| payload.get(field))
        .find_map(|value| match value {
            serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Отказать блобу прежнего формата для записи, которую уже видели в v2.
///
/// В v1 нет версии внутри, так что откат от него не отличить: сервер мог бы
/// вернуть давний блоб (например с прежним адресом хоста) под новым номером.
pub async fn refuse_downgrade(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<()> {
    let seen: Option<i64> =
        sqlx::query_scalar("SELECT v2 FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
    if seen == Some(1) {
        anyhow::bail!("запись пришла в прежнем формате, хотя уже была в новом: возможен откат");
    }
    Ok(())
}

/// Запомнить, что эта запись лежит на сервере в формате v2.
pub async fn mark_v2(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<()> {
    sqlx::query("UPDATE sync_journal SET v2 = 1 WHERE kind = ?1 AND sync_id = ?2")
        .bind(kind)
        .bind(sync_id)
        .execute(db)
        .await?;
    engine::resolve_old_version(db, kind, sync_id).await
}

/// Последняя известная серверная версия записи. `None` — записи у нас нет.
pub async fn local_revision(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("SELECT revision FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .fetch_optional(db)
            .await?,
    )
}

/// Ключи записей: тот, которым пишем, и тот, которым ещё умеем читать.
///
/// Второй появился из-за исправления 2026-09-22 (#180c). До него приложение
/// шифровало записи ключом, выведенным **из пароля**, хотя по спецификации
/// (`docs/06-web/02-auth-and-crypto.md`) шифровать полагается случайным
/// `symmetricKey`, который лежит на сервере под обёрткой. Разница видна не
/// сразу, но она решающая: смена пароля меняет выведенный ключ, и все
/// записи, отправленные до смены, перестали бы читаться. По той же причине
/// невозможно было и восстановление по бумаге — там обёртку открывают ключом
/// с бумаги, а под обёрткой оказывался бы ключ, которым никто ничего не
/// шифровал.
///
/// Переход сделан без потерь: читаем обоими ключами, пишем только новым.
/// Записи, которых человек больше не касается, так и останутся под старым
/// ключом и будут читаться — а тронутые уедут под новый сами.
#[derive(Clone)]
pub struct RecordKeys {
    /// Которым шифруем всё новое.
    pub current: [u8; 32],
    /// Которым ещё читаем отправленное до перехода. `None` — нечего читать.
    pub legacy: Option<[u8; 32]>,
}

impl RecordKeys {
    /// Один ключ и никакого прошлого — для тестов и для аккаунтов, заведённых
    /// после перехода.
    pub fn only(current: [u8; 32]) -> Self {
        Self {
            current,
            legacy: None,
        }
    }

    /// Расшифровать тем ключом, каким получится.
    ///
    /// Порядок важен: сперва текущий. Иначе каждая свежая запись сначала
    /// безуспешно проверялась бы старым ключом — лишняя работа на каждой
    /// записи ради тех, которых со временем не останется.
    /// Расшифровать блоб записи: сперва как v2 (с AAD), затем как прежний.
    ///
    /// Возвращает и признак v2: только у таких есть версия внутри, и только
    /// их можно сверять (`check_bound_revision`). Прежние блобы читаются, пока
    /// на старых версиях приложения остаются устройства (этап 2 плана S2 —
    /// минимальная версия клиента — снимет это).
    pub fn open_record(
        &self,
        table: &str,
        sync_id: &str,
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<(serde_json::Value, bool)> {
        let aad = record_aad(table, sync_id);
        if let Ok(text) = crate::crypto::decrypt_with_aad(&self.current, nonce, ciphertext, &aad) {
            let payload = serde_json::from_slice(&text)
                .context("расшифрованная запись не разбирается как JSON")?;
            return Ok((payload, true));
        }
        Ok((self.open(nonce, ciphertext)?, false))
    }

    pub fn open(&self, nonce: &[u8], ciphertext: &[u8]) -> Result<serde_json::Value> {
        match open(&self.current, nonce, ciphertext) {
            Ok(payload) => Ok(payload),
            Err(e) => match self.legacy {
                Some(legacy) => open(&legacy, nonce, ciphertext).map_err(|_| e),
                None => Err(e),
            },
        }
    }
}

/// Выбрать записи, которые нужно отправить.
pub async fn pending(db: &SqlitePool, limit: i64) -> Result<Vec<RecordEnvelope>> {
    let rows = sqlx::query_as::<_, (String, String, i64, i64, i64)>(
        "SELECT kind, sync_id, revision, deleted, seq FROM sync_journal \
         WHERE dirty = 1 AND (parked = 0 OR deleted = 1) \
         ORDER BY CASE kind WHEN 'hosts' THEN 1 WHEN 'port_forwards' THEN 2 ELSE 0 END, \
                  updated_at LIMIT ?1",
    )
    .bind(limit)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(kind, sync_id, revision, deleted, seq)| RecordEnvelope {
            kind,
            sync_id,
            revision,
            deleted: deleted != 0,
            seq,
        })
        .collect())
}

/// Отметить записи отправленными и запомнить версию, которую принял сервер.
///
/// Отметить принятое надгробие: версия — большая из известной и названной
/// сервером. Сервер, не знающий запись, назовёт 1 — известную версию это не
/// понижает, иначе старый блоб снова оживил бы удалённую запись.
pub async fn mark_tombstone_synced(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
    revision: i64,
    seq: Option<i64>,
) -> Result<()> {
    mark_synced_at(db, kind, sync_id, revision, seq).await
}

/// Номер изменения записи в журнале: отправка запоминает его до чтения записи
/// (#315). `None` — записи в журнале нет.
pub async fn journal_seq(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("SELECT seq FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .fetch_optional(db)
            .await?,
    )
}

/// Отметить отправленным, запомнив версию сервера. Если задан `seq`, а запись
/// с тех пор менялась (номер другой), версия запоминается, а отметка «нужно
/// отправить» остаётся: правка, сделанная во время отправки, уедет следующим
/// кругом, а не потеряется (#315). Известную версию не понижает (#305).
pub async fn mark_synced_at(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
    revision: i64,
    seq: Option<i64>,
) -> Result<()> {
    sqlx::query(
        "UPDATE sync_journal SET \
             dirty = CASE WHEN ?4 IS NULL OR seq = ?4 THEN 0 ELSE 1 END, \
             revision = MAX(revision, ?3) \
         WHERE kind = ?1 AND sync_id = ?2",
    )
    .bind(kind)
    .bind(sync_id)
    .bind(revision)
    .bind(seq)
    .execute(db)
    .await?;
    Ok(())
}

/// Версия берётся **от сервера**, а не увеличивается локально: расхождение
/// версий — это и есть признак конфликта, и вести свой счёт значило бы
/// объявлять конфликт там, где его нет. Известную версию отметка не понижает
/// (#305): сервер, назвавший меньшую, не откатит запись на старую.
pub async fn mark_synced(db: &SqlitePool, kind: &str, sync_id: &str, revision: i64) -> Result<()> {
    mark_synced_at(db, kind, sync_id, revision, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_tables_are_allowed_in_queries() {
        // Имя таблицы попадает в текст запроса, поэтому проверка обязана быть
        // единственным входом. Список закрытый — добавить произвольное имя
        // неоткуда.
        assert!(validated_table("hosts").is_ok());
        assert!(validated_table("settings").is_err(), "не синхронизируется");
        assert!(validated_table("hosts; DROP TABLE hosts").is_err());
        assert!(validated_table("").is_err());
    }

    #[test]
    fn payload_survives_sealing_and_opening() {
        let key = [9u8; 32];
        let payload = serde_json::json!({
            "name": "web-1.prod",
            "hostname": "10.0.0.1",
            // Ссылка на группу — по sync_id, а не по локальному номеру
            "groupSyncId": "11111111-1111-4111-8111-111111111111",
            "port": 22,
        });

        let (nonce, ct) = seal(&key, &payload).expect("шифрование");
        assert_eq!(open(&key, &nonce, &ct).expect("расшифровка"), payload);
    }

    #[test]
    fn payload_with_non_ascii_survives() {
        // Имена хостов и описания бывают на любом языке; урок из веб-части:
        // ровные данные прячут ровно то, что ломается на настоящих.
        let key = [10u8; 32];
        let payload = serde_json::json!({
            "name": "сервер «Прод» — основной",
            "description": "Ünlü sunucu, 日本語, emoji 🚀",
        });
        let (nonce, ct) = seal(&key, &payload).expect("шифрование");
        assert_eq!(open(&key, &nonce, &ct).expect("расшифровка"), payload);
    }

    #[test]
    fn foreign_key_cannot_open_the_payload() {
        let payload = serde_json::json!({"secret": "пароль"});
        let (nonce, ct) = seal(&[1u8; 32], &payload).expect("шифрование");
        assert!(open(&[2u8; 32], &nonce, &ct).is_err());
    }

    /// Переход на ключ из обёртки не теряет отправленного раньше (#180c).
    ///
    /// Ради этого свойства весь переход и устроен так: записи, отправленные
    /// старым ключом, продолжают читаться, а новые пишутся новым. Иначе
    /// исправление означало бы «синхронизация у всех начинается с нуля».
    #[test]
    fn records_sealed_with_the_old_key_are_still_readable() {
        let old = [1u8; 32];
        let new = [2u8; 32];
        let payload = serde_json::json!({ "name": "prod-01" });
        let (nonce, ct) = seal(&old, &payload).expect("шифрование старым");

        let keys = RecordKeys {
            current: new,
            legacy: Some(old),
        };
        assert_eq!(keys.open(&nonce, &ct).expect("чтение старого"), payload);

        // И новое читается тоже — иначе переход сломал бы свежие записи.
        let (nonce, ct) = seal(&new, &payload).expect("шифрование новым");
        assert_eq!(keys.open(&nonce, &ct).expect("чтение нового"), payload);
    }

    /// Без прежнего ключа чужая запись остаётся ошибкой, а не пустотой.
    #[test]
    fn a_record_from_another_key_still_fails() {
        let payload = serde_json::json!({ "name": "x" });
        let (nonce, ct) = seal(&[3u8; 32], &payload).expect("шифрование");

        assert!(RecordKeys::only([4u8; 32]).open(&nonce, &ct).is_err());
        // И с прежним ключом, который тоже не подходит.
        let keys = RecordKeys {
            current: [4u8; 32],
            legacy: Some([5u8; 32]),
        };
        assert!(keys.open(&nonce, &ct).is_err());
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Отправка изменений (#192)
// ─────────────────────────────────────────────────────────────────────────

/// Что сервер ответил по одной записи.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PushOutcome {
    pub sync_id: String,
    /// Версия, которую присвоил сервер.
    pub revision: i64,
}

/// Конфликт: сервер не принял изменение, потому что у него другая версия.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub sync_id: String,
    pub kind: String,
    pub server_revision: i64,
    /// Блоб серверной версии — её и надо взять за основу.
    pub blob: Vec<u8>,
    pub nonce: Vec<u8>,
}

/// Курсор синхронизации: что мы уже получили с сервера.
///
/// Хранится как есть, **ровно то значение, что прислал сервер**. Вычислять
/// его самостоятельно нельзя: при постраничной выдаче курсор указывает на
/// последнюю отданную запись, а не на текущий счётчик сервера, и свой счёт
/// заставил бы клиента перескочить через неполученное.
pub async fn cursor(db: &SqlitePool) -> Result<i64> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT value FROM sync_state WHERE key = 'cursor'")
            .fetch_optional(db)
            .await?;
    Ok(value.and_then(|v| v.parse().ok()).unwrap_or(0))
}

pub async fn set_cursor(db: &SqlitePool, value: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO sync_state (key, value) VALUES ('cursor', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(value.to_string())
    .execute(db)
    .await?;
    Ok(())
}

/// Разрешить конфликт: серверная версия становится основной, наша
/// сохраняется рядом отдельной записью.
///
/// Молча выбросить свою правку нельзя. Сервер не видит содержимого и слить
/// изменения не может, а исчезнувший без следа пароль от боевого сервера
/// человек обнаружит в худший момент. Лишняя запись раздражает, но она
/// **видима**.
///
/// `gone` — под прежним именем записи больше не будет ни у кого (её удалили).
/// Тогда ссылающимся на неё (хостам ключа, записям группы) надо сообщить
/// серверу новое имя: см. [`send_children_of_moved`].
pub async fn keep_losing_version(
    db: &SqlitePool,
    kind: &str,
    losing_sync_id: &str,
    gone: bool,
) -> Result<String> {
    let table = validated_table(kind)?;
    let new_id = crate::db::new_sync_id();

    // Копия делается средствами SQLite: перечислять колонки в коде значило бы
    // ломать копирование каждый раз, когда в таблицу добавят поле.
    // Переименование и снятие старой строки журнала — одной транзакцией: сбой
    // между ними оставил бы строку журнала на запись, которой под этим именем нет.
    let mut tx = begin_immediate(db).await?;
    let sql = format!("UPDATE {table} SET sync_id = ?1 WHERE sync_id = ?2");
    sqlx::query(&sql)
        .bind(&new_id)
        .bind(losing_sync_id)
        .execute(&mut *tx)
        .await?;

    // Запись в журнале под новым идентификатором уже завёл триггер: смена
    // sync_id — это UPDATE, а он отмечается как всякое изменение.
    //
    // Остаётся убрать старую строку журнала. Переименовывать её нельзя —
    // строка с новым идентификатором уже есть, — а оставлять нельзя тем
    // более: она указывала бы на запись, которой под этим именем больше нет,
    // и отправка ушла бы под чужим идентификатором. Освобождённое имя займёт
    // серверная версия, которую мы вот-вот применим.
    sqlx::query("DELETE FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
        .bind(kind)
        .bind(losing_sync_id)
        .execute(&mut *tx)
        .await?;

    if gone && REFERENCES.iter().any(|r| r.2 == table) {
        let mut moved = moved_parents(&mut tx).await?;
        moved.push((table.to_string(), new_id.clone()));
        engine::put_setting(&mut *tx, MOVED_PARENTS, &serde_json::to_string(&moved)?).await?;
    }

    tx.commit().await?;

    Ok(new_id)
}

/// Ключ настройки: записи, переехавшие под новое имя из-за удаления на другом
/// устройстве, чьи потомки ещё не помечены к отправке.
const MOVED_PARENTS: &str = "sync.moved_parents";

async fn moved_parents(conn: &mut sqlx::SqliteConnection) -> Result<Vec<(String, String)>> {
    let raw: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(MOVED_PARENTS)
        .fetch_optional(conn)
        .await?;
    Ok(raw
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default())
}

/// Пометить к отправке тех, кто ссылается на переехавшие записи: у сервера они
/// всё ещё названы по удалённому имени, и другие устройства не нашли бы ключ.
///
/// Не сразу при переезде, а после получения. Удаляя ключ, другое устройство
/// отвязало его и от своих хостов, и эти правки идут следом за надгробием:
/// помеченный раньше хост разошёлся бы с ними и раздвоился. Те, кого правка
/// отвязала, сюда уже не попадают. Список лежит в настройке: оборванный проход
/// доделает следующий.
pub(crate) async fn send_children_of_moved(db: &SqlitePool) -> Result<()> {
    let mut tx = begin_immediate(db).await?;
    let moved = moved_parents(&mut tx).await?;
    if moved.is_empty() {
        return Ok(());
    }
    for (table, sync_id) in &moved {
        touch_children(&mut tx, table, sync_id).await?;
    }
    sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(MOVED_PARENTS)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Пустое присваивание срабатывает как правка: триггер помечает потомка.
async fn touch_children(
    conn: &mut sqlx::SqliteConnection,
    table: &str,
    sync_id: &str,
) -> Result<()> {
    for (child, column, parent) in REFERENCES.iter().filter(|r| r.2 == table) {
        sqlx::query(&format!(
            "UPDATE {child} SET {column} = {column} \
             WHERE {column} = (SELECT id FROM {parent} WHERE sync_id = ?1)"
        ))
        .bind(sync_id)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// Приём изменений (#193)
// ─────────────────────────────────────────────────────────────────────────

/// Что произошло при применении надгробия.
#[derive(Debug, Clone, PartialEq)]
pub enum TombstoneOutcome {
    /// Запись удалена.
    Applied,
    /// У нас была неотправленная правка — она сохранена под новым
    /// идентификатором, а удаление применено.
    LocalEditPreserved(String),
    /// Записи и не было: удалять нечего.
    Unknown,
}

/// Снять отметку «нужно отправить» после применения чужого изменения.
///
/// Обязательный шаг. Применение чужой записи — это локальный INSERT, UPDATE
/// или DELETE, а на них стоят триггеры, которые честно помечают запись к
/// отправке. Без снятия отметки клиент отправил бы серверу его же изменение
/// обратно, тот принял бы его новой версией, разослал остальным — и обмен
/// пошёл бы по кругу, не сходясь никогда.
///
/// Вызывать в одной транзакции с самой записью (`&mut *tx`): иначе между
/// записью и снятием отметки помещается местная правка, и снятие стирает её
/// пометку «нужно отправить» — правка остаётся только здесь (ревью M4).
async fn mark_applied_from_server<'e, E>(
    db: E,
    kind: &str,
    sync_id: &str,
    revision: i64,
) -> Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query(
        "UPDATE sync_journal SET dirty = 0, revision = ?3 WHERE kind = ?1 AND sync_id = ?2",
    )
    .bind(kind)
    .bind(sync_id)
    .bind(revision)
    .execute(db)
    .await?;
    Ok(())
}

/// Начать запись с блокировкой сразу (`BEGIN IMMEDIATE`): чтение внутри такой
/// транзакции не расходится с записью, а ожидание замка штатное (у ленивого
/// `begin()` первая запись при занятом замке падает без ожидания).
async fn begin_immediate(db: &SqlitePool) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>> {
    Ok(db.begin_with("BEGIN IMMEDIATE").await?)
}

/// Снять отметку «нужно отправить» и, для записи новой версии, поставить `v2` —
/// в той же транзакции, что и сама запись: «применена, но без отметки v2» не
/// бывает при сбое между ними.
async fn finish_applied(
    conn: &mut sqlx::SqliteConnection,
    kind: &str,
    sync_id: &str,
    revision: i64,
    v2: bool,
) -> Result<()> {
    mark_applied_from_server(&mut *conn, kind, sync_id, revision).await?;
    if v2 {
        sqlx::query("UPDATE sync_journal SET v2 = 1 WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Есть ли у записи неотправленная местная правка.
///
/// Нужна перед применением пришедшего с сервера: затереть свою правку молча
/// нельзя. Для удалений такая проверка уже была (`apply_tombstone`), для
/// обычного применения её не было — и правка пропадала бесследно.
pub async fn is_dirty(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<bool> {
    let dirty: Option<i64> =
        sqlx::query_scalar("SELECT dirty FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
    Ok(dirty.unwrap_or(0) != 0)
}

/// Запись вернулась: её изменили на другом устройстве, пока своё удаление ещё
/// не уехало (#316). Человек удалял — запись появилась снова, и об этом надо
/// сказать с именем, а не молча (ревью cyber, С2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredNotice {
    /// Вид: `groups`, `hosts`, `identities`, `snippets`, `port_forwards`, `known_hosts`.
    pub kind: String,
    /// Имя записи для строки в списке; пусто, если имени у вида нет.
    pub name: String,
    /// Секунды Unix.
    pub at: i64,
}

const RESTORED_KEY: &str = "sync.restored";
/// Сколько таких строк храним: человек, не закрывавший список месяцами, видит
/// последние, а не бесконечный хвост.
const RESTORED_MAX: usize = 50;

/// Имя записи для списка. Таблица — из закрытого списка видов, не из данных.
async fn stored_record_name(db: &SqlitePool, table: &str, sync_id: &str) -> Result<String> {
    let column = match table {
        "groups" | "hosts" | "snippets" => "name",
        "identities" => "label",
        "port_forwards" => "label",
        "known_hosts" => "hostname",
        _ => return Ok(String::new()),
    };
    let sql = format!("SELECT {column} FROM {table} WHERE sync_id = ?1");
    let name: Option<Option<String>> = sqlx::query_scalar(&sql)
        .bind(sync_id)
        .fetch_optional(db)
        .await?;
    Ok(name.flatten().unwrap_or_default())
}

/// Записать в список «вернулась» (после того, как запись применена).
pub async fn note_restored(db: &SqlitePool, table: &str, sync_id: &str) -> Result<()> {
    let name = stored_record_name(db, validated_table(table)?, sync_id).await?;
    let mut list = restored_list(db).await?;
    list.push(RestoredNotice {
        kind: table.to_string(),
        name,
        at: chrono::Utc::now().timestamp(),
    });
    if list.len() > RESTORED_MAX {
        let extra = list.len() - RESTORED_MAX;
        list.drain(..extra);
    }
    engine::put_setting(db, RESTORED_KEY, &serde_json::to_string(&list)?).await
}

/// Список вернувшихся записей, как есть. Нечитаемое — пусто: список не повод
/// ронять проход.
pub async fn restored_list(db: &SqlitePool) -> Result<Vec<RestoredNotice>> {
    let raw = engine::get_setting(db, RESTORED_KEY).await?;
    Ok(raw
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default())
}

/// Человек закрыл список.
pub async fn restored_clear(db: &SqlitePool) -> Result<()> {
    sqlx::query("DELETE FROM settings WHERE key = ?1")
        .bind(RESTORED_KEY)
        .execute(db)
        .await?;
    Ok(())
}

/// Удаление записи, ещё не отправленное серверу.
pub async fn is_unsent_deletion(db: &SqlitePool, kind: &str, sync_id: &str) -> Result<bool> {
    let row: Option<(i64, i64)> =
        sqlx::query_as("SELECT dirty, deleted FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
    Ok(row.is_some_and(|(dirty, deleted)| dirty != 0 && deleted != 0))
}

/// Применить удаление, пришедшее с сервера.
///
/// Если у нас есть **неотправленная** правка этой записи, она сохраняется
/// отдельной записью, а не пропадает. Удаление при этом всё равно
/// применяется: спорить с ним бессмысленно, но и работу человека терять
/// нельзя. Воскресшая под новым именем запись видима и удаляется повторно;
/// исчезнувшая правка не заметна, пока не понадобится.
pub async fn apply_tombstone(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
    revision: i64,
) -> Result<TombstoneOutcome> {
    let table = validated_table(kind)?;
    drop_deferred(db, table, sync_id).await?;
    drop_waiting_for(db, table, sync_id).await?;

    // Проверка «есть ли неотправленная правка», удаление и снятие отметки —
    // под одной блокировкой записи: правка между проверкой и удалением иначе
    // удалилась бы вместе со строкой, не сохранив копию.
    let mut tx = begin_immediate(db).await?;
    let existing: Option<(i64, i64)> =
        sqlx::query_as("SELECT dirty, deleted FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .fetch_optional(&mut *tx)
            .await?;

    let Some((dirty, deleted)) = existing else {
        return Ok(TombstoneOutcome::Unknown);
    };

    // Здешний отпечаток убирает только человек на этом устройстве: надгробия
    // не подписаны, а вид записи виден открыто, и иначе сервер снял бы все
    // отпечатки разом — человек увидел бы «новый сервер», а не «ключ изменился».
    // Уже удалена у нас — просто соглашаемся с версией сервера.
    if (table == "known_hosts" && deleted == 0) || deleted != 0 {
        mark_applied_from_server(&mut *tx, kind, sync_id, revision).await?;
        tx.commit().await?;
        return Ok(TombstoneOutcome::Applied);
    }

    // Запись «ключа», на которую здесь ссылается хост, чужое удаление не
    // убирает: `ON DELETE SET NULL` молча оставил бы хост без входа. Как и с
    // неотправленной правкой, она переезжает под новый идентификатор и остаётся.
    let in_use = table == "identities"
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM hosts WHERE identity_id = \
                (SELECT id FROM identities WHERE sync_id = ?1))",
        )
        .bind(sync_id)
        .fetch_one(&mut *tx)
        .await?;

    if dirty != 0 || in_use {
        // Наша правка ещё не уехала. Переносим её под новый идентификатор:
        // после этого записи с прежним именем в таблице нет, и удалять уже
        // нечего — надгробие применено самим переносом. Копия ходит в пул,
        // поэтому наша транзакция закрыта до неё.
        tx.rollback().await?;
        let preserved = keep_losing_version(db, kind, sync_id, true).await?;
        return Ok(TombstoneOutcome::LocalEditPreserved(preserved));
    }

    let sql = format!("DELETE FROM {table} WHERE sync_id = ?1");
    sqlx::query(&sql).bind(sync_id).execute(&mut *tx).await?;

    // Триггер удаления пометил надгробие к отправке — снимаем: удаление
    // пришло от сервера, отправлять его обратно незачем.
    mark_applied_from_server(&mut *tx, kind, sync_id, revision).await?;
    tx.commit().await?;
    Ok(TombstoneOutcome::Applied)
}

// ─────────────────────────────────────────────────────────────────────────
// Материализация записей по типам (#193a)
// ─────────────────────────────────────────────────────────────────────────

/// Кто на кого ссылается: (таблица-потомок, колонка, таблица-предок).
pub(crate) const REFERENCES: [(&str, &str, &str); 5] = [
    ("groups", "parent_id", "groups"),
    ("hosts", "group_id", "groups"),
    ("hosts", "identity_id", "identities"),
    ("hosts", "jump_host_id", "hosts"),
    ("port_forwards", "host_id", "hosts"),
];

/// Перевести ссылку из блоба в локальный номер.
///
/// `Ok(None)` и для «ссылки не было», и для «запись ещё не приехала». Второе —
/// обычное дело: порядок записей не гарантирован (полное получение идёт по
/// порядку изменений, а не по зависимостям), и хост может прийти раньше своей
/// группы. Тогда ссылка запоминается в `sync_deferred_refs` и проставляется,
/// когда цель приедет (`resolve_deferred`); а пока запись без группы — лучше,
/// чем отказаться её принимать.
async fn resolve_ref(
    db: &SqlitePool,
    child: (&str, &str),
    column: &str,
    parent: &str,
    value: Option<&serde_json::Value>,
) -> Result<Option<i64>> {
    let (child_table, child_id) = child;
    let Some(target) = value.and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    // Чужая строка идёт в таблицу и в запрос только как значение, но длину
    // всё равно держим в пределах настоящего идентификатора.
    if !refused::is_record_id(target) {
        return Ok(None);
    }
    let found = sync_to_local(db, parent, target).await?;
    if found.is_none() {
        sqlx::query(
            "INSERT OR REPLACE INTO sync_deferred_refs \
             (kind, sync_id, column_name, target_table, target_sync_id) VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(child_table)
        .bind(child_id)
        .bind(column)
        .bind(parent)
        .bind(target)
        .execute(db)
        .await?;
    }
    Ok(found)
}

/// Забыть отложенное по записи: она применяется заново или удалена.
async fn drop_deferred(db: &SqlitePool, table: &str, sync_id: &str) -> Result<()> {
    for sql in [
        "DELETE FROM sync_deferred_refs WHERE kind = ?1 AND sync_id = ?2",
        "DELETE FROM sync_deferred_records WHERE kind = ?1 AND sync_id = ?2",
    ] {
        sqlx::query(sql)
            .bind(table)
            .bind(sync_id)
            .execute(db)
            .await?;
    }
    Ok(())
}

/// Запись `(table, sync_id)` удалена: правила и ссылки, ждавшие её, ждать
/// больше нечего. Их строки ожидания снимаются вместе с ними.
async fn drop_waiting_for(db: &SqlitePool, table: &str, sync_id: &str) -> Result<()> {
    let waiting: Vec<(String, String)> = sqlx::query_as(
        "SELECT kind, sync_id FROM sync_deferred_records \
         WHERE target_table = ?1 AND target_sync_id = ?2",
    )
    .bind(table)
    .bind(sync_id)
    .fetch_all(db)
    .await?;
    for (kind, id) in waiting {
        refused::resolve(db, &kind, &id, Some(refused::Direction::In)).await?;
    }
    for sql in [
        "DELETE FROM sync_deferred_records WHERE target_table = ?1 AND target_sync_id = ?2",
        "DELETE FROM sync_deferred_refs WHERE target_table = ?1 AND target_sync_id = ?2",
    ] {
        sqlx::query(sql)
            .bind(table)
            .bind(sync_id)
            .execute(db)
            .await?;
    }
    Ok(())
}

/// Приехала запись `(table, sync_id)`: проставить ссылки на неё, ждавшие её, и
/// применить записи, которые без неё применить было нельзя.
async fn resolve_deferred(
    db: &SqlitePool,
    keys: &RecordKeys,
    table: &str,
    sync_id: &str,
) -> Result<()> {
    let Some(local) = sync_to_local(db, table, sync_id).await? else {
        return Ok(());
    };
    let refs: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT kind, sync_id, column_name FROM sync_deferred_refs \
         WHERE target_table = ?1 AND target_sync_id = ?2",
    )
    .bind(table)
    .bind(sync_id)
    .fetch_all(db)
    .await?;
    for (child, child_id, column) in refs {
        // Имя таблицы и колонки подставляются в запрос — только из своей таблицы.
        let Some((child_table, column, _)) = REFERENCES
            .iter()
            .find(|r| r.0 == child && r.1 == column && r.2 == table)
        else {
            continue;
        };
        // Чтение отметки, проставление ссылки и возврат отметки — одной
        // транзакцией: правка потомка между ними иначе потеряла бы отметку.
        let mut tx = begin_immediate(db).await?;
        let dirty: Option<i64> =
            sqlx::query_scalar("SELECT dirty FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
                .bind(child_table)
                .bind(&child_id)
                .fetch_optional(&mut *tx)
                .await?;
        // Догоняющая ссылка ставится только в пустое место: уже проставленную
        // (в том числе здешней правкой) не затираем. Неотправленную правку
        // записи она не отменяет: ссылка и правка совместимы.
        sqlx::query(&format!(
            "UPDATE {child_table} SET {column} = ?1 WHERE sync_id = ?2 AND {column} IS NULL"
        ))
        .bind(local)
        .bind(&child_id)
        .execute(&mut *tx)
        .await?;
        // Это серверное состояние, а не правка человека: триггер отметил запись
        // к отправке, возвращаем как было (неотправленная правка остаётся).
        if let Some(dirty) = dirty {
            sqlx::query("UPDATE sync_journal SET dirty = ?3 WHERE kind = ?1 AND sync_id = ?2")
                .bind(child_table)
                .bind(&child_id)
                .bind(dirty)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(
            "DELETE FROM sync_deferred_refs WHERE kind = ?1 AND sync_id = ?2 AND column_name = ?3",
        )
        .bind(child_table)
        .bind(&child_id)
        .bind(column)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }

    let records: Vec<(String, String, i64, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT kind, sync_id, revision, nonce, blob FROM sync_deferred_records \
         WHERE target_table = ?1 AND target_sync_id = ?2",
    )
    .bind(table)
    .bind(sync_id)
    .fetch_all(db)
    .await?;
    for (kind, id, revision, nonce, blob) in records {
        sqlx::query("DELETE FROM sync_deferred_records WHERE kind = ?1 AND sync_id = ?2")
            .bind(&kind)
            .bind(&id)
            .execute(db)
            .await?;
        // Своя неотправленная правка этой записи не затирается молча — так же,
        // как при обычном приёме: сохраняется копией под новым идентификатором.
        // Своё неотправленное удаление сохранять нечего (строки нет). Номер
        // изменения сверяется при записи: правка между проверкой и записью
        // даёт `Changed`, и проверка повторяется (не больше трёх раз).
        let Ok(checked) = validated_table(&kind) else {
            continue;
        };
        let mut outcome: Result<Applied> = Ok(Applied::Changed);
        for _ in 0..3 {
            // Номер читается ДО проверки своей правки: правка между ними поднимет
            // номер, и сверка при записи её заметит. После копии (строки под этим
            // именем больше нет) гонки нет — номер перечитывается.
            let mut seq = journal_seq(db, checked, &id).await?;
            if is_dirty(db, checked, &id).await? && !is_unsent_deletion(db, checked, &id).await? {
                tracing::warn!(target: "sync", "у отложенной записи {id} есть своя правка: сохранена копией");
                keep_losing_version(db, &kind, &id, false).await?;
                seq = journal_seq(db, checked, &id).await?;
            }
            // Ошибка отложенной записи не должна ронять применение той, что её ждала.
            outcome = Box::pin(apply_record(
                db,
                keys,
                &kind,
                &id,
                revision,
                &nonce,
                &blob,
                Some(seq),
            ))
            .await;
            if !matches!(outcome, Ok(Applied::Changed)) {
                break;
            }
        }
        match outcome {
            Ok(Applied::Done) => {
                refused::resolve(db, &kind, &id, Some(refused::Direction::In)).await?
            }
            Ok(Applied::Deferred) => {}
            Ok(Applied::Changed) => {
                tracing::warn!(target: "sync", "отложенная запись {id} менялась во время применения");
            }
            Err(e) => {
                tracing::warn!(target: "sync", "отложенная запись не применилась: {e:#}");
            }
        }
    }
    Ok(())
}

fn text(payload: &serde_json::Value, key: &str) -> Option<String> {
    payload
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn number(payload: &serde_json::Value, key: &str, default: i64) -> i64 {
    payload.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
}

fn flag(payload: &serde_json::Value, key: &str) -> bool {
    payload.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// Чем кончилось применение записи.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    Done,
    /// Запись ждёт другую, которой здесь ещё нет: лежит отложенной, строка
    /// ожидания остаётся, снимать её рано.
    Deferred,
    /// Запись изменили между проверкой своей правки и записью (номер изменения
    /// в журнале не совпал с ожидаемым): ничего не записано, проверку и
    /// применение надо повторить.
    Changed,
}

/// Номер изменения записи сейчас равен ожидаемому? Читается внутри транзакции
/// записи (`BEGIN IMMEDIATE`), поэтому после ответа «да» никто не успеет
/// вставить правку до коммита. `None` у ожидания — не сверять. Сверяется именно
/// `seq`, а не `dirty`: движок законно пишет поверх неотправленной записи, когда
/// содержимое совпало.
async fn unchanged(
    conn: &mut sqlx::SqliteConnection,
    kind: &str,
    sync_id: &str,
    expected: Option<Option<i64>>,
) -> Result<bool> {
    let Some(expected) = expected else {
        return Ok(true);
    };
    let now: Option<i64> =
        sqlx::query_scalar("SELECT seq FROM sync_journal WHERE kind = ?1 AND sync_id = ?2")
            .bind(kind)
            .bind(sync_id)
            .fetch_optional(&mut *conn)
            .await?;
    Ok(now == expected)
}

/// Применить пришедшую запись: расшифровать, разрешить ссылки, записать.
///
/// Вставка и обновление — одним запросом через `ON CONFLICT(sync_id)`:
/// проверять «есть ли уже такая» отдельным запросом значило бы оставить щель
/// между проверкой и записью, в которую поместится вторая синхронизация.
pub async fn apply_record(
    db: &SqlitePool,
    keys: &RecordKeys,
    kind: &str,
    sync_id: &str,
    revision: i64,
    nonce: &[u8],
    blob: &[u8],
    expected_seq: Option<Option<i64>>,
) -> Result<Applied> {
    let table = validated_table(kind)?;
    let (payload, v2) = keys
        .open_record(table, sync_id, nonce, blob)
        .context(refused::Refusal::Tampered)?;
    if v2 {
        check_bound_revision(&payload, revision)?;
    } else {
        refuse_downgrade(db, table, sync_id).await?;
    }

    // Прежние отложенные ссылки этой записи устарели: заведём заново из блоба.
    drop_deferred(db, table, sync_id).await?;

    match table {
        "groups" => {
            let parent = resolve_ref(
                db,
                (table, sync_id),
                "parent_id",
                "groups",
                payload.get("parentSyncId"),
            )
            .await?;
            let mut tx = begin_immediate(db).await?;
            if !unchanged(&mut tx, kind, sync_id, expected_seq).await? {
                return Ok(Applied::Changed);
            }
            sqlx::query(
                "INSERT INTO groups (name, parent_id, sort_order, sync_id) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(sync_id) DO UPDATE SET \
                    name = excluded.name, parent_id = excluded.parent_id, \
                    sort_order = excluded.sort_order, updated_at = CURRENT_TIMESTAMP",
            )
            .bind(text(&payload, "name").unwrap_or_default())
            .bind(parent)
            .bind(number(&payload, "sortOrder", 0))
            .bind(sync_id)
            .execute(&mut *tx)
            .await?;
            finish_applied(&mut *tx, kind, sync_id, revision, v2).await?;
            tx.commit().await?;
        }
        "hosts" => {
            let group = resolve_ref(
                db,
                (table, sync_id),
                "group_id",
                "groups",
                payload.get("groupSyncId"),
            )
            .await?;
            let identity = resolve_ref(
                db,
                (table, sync_id),
                "identity_id",
                "identities",
                payload.get("identitySyncId"),
            )
            .await?;
            let jump = resolve_ref(
                db,
                (table, sync_id),
                "jump_host_id",
                "hosts",
                payload.get("jumpHostSyncId"),
            )
            .await?;
            let mut tx = begin_immediate(db).await?;
            if !unchanged(&mut tx, kind, sync_id, expected_seq).await? {
                return Ok(Applied::Changed);
            }
            sqlx::query(
                "INSERT INTO hosts (group_id, name, hostname, port, username, identity_id, \
                    auth_method, color, icon, jump_host_id, forward_agent, \
                    keep_alive_interval, description, sync_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
                 ON CONFLICT(sync_id) DO UPDATE SET \
                    group_id = excluded.group_id, name = excluded.name, \
                    hostname = excluded.hostname, port = excluded.port, \
                    username = excluded.username, identity_id = excluded.identity_id, \
                    auth_method = excluded.auth_method, color = excluded.color, \
                    icon = excluded.icon, jump_host_id = excluded.jump_host_id, \
                    forward_agent = excluded.forward_agent, \
                    keep_alive_interval = excluded.keep_alive_interval, \
                    description = excluded.description, updated_at = CURRENT_TIMESTAMP",
            )
            .bind(group)
            .bind(text(&payload, "name").unwrap_or_default())
            .bind(text(&payload, "hostname").unwrap_or_default())
            .bind(number(&payload, "port", 22))
            .bind(text(&payload, "username").unwrap_or_default())
            .bind(identity)
            .bind(text(&payload, "authMethod").unwrap_or_else(|| "password".into()))
            .bind(text(&payload, "color"))
            .bind(text(&payload, "icon"))
            .bind(jump)
            .bind(flag(&payload, "forwardAgent"))
            .bind(number(&payload, "keepAliveInterval", 30))
            .bind(text(&payload, "description"))
            .bind(sync_id)
            .execute(&mut *tx)
            .await?;
            finish_applied(&mut *tx, kind, sync_id, revision, v2).await?;
            tx.commit().await?;
        }
        "identities" => {
            let mut tx = begin_immediate(db).await?;
            if !unchanged(&mut tx, kind, sync_id, expected_seq).await? {
                return Ok(Applied::Changed);
            }
            sqlx::query(
                "INSERT INTO identities (label, kind, key_path, keyring_ref, has_passphrase, \
                    public_key, sync_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(sync_id) DO UPDATE SET \
                    label = excluded.label, kind = excluded.kind, \
                    key_path = excluded.key_path, has_passphrase = excluded.has_passphrase, \
                    public_key = excluded.public_key, updated_at = CURRENT_TIMESTAMP",
            )
            .bind(text(&payload, "label").unwrap_or_default())
            .bind(text(&payload, "kind").unwrap_or_else(|| "password".into()))
            .bind(text(&payload, "keyPath"))
            .bind(text(&payload, "keyringRef"))
            .bind(flag(&payload, "hasPassphrase"))
            .bind(text(&payload, "publicKey"))
            .bind(sync_id)
            .execute(&mut *tx)
            .await?;
            finish_applied(&mut *tx, kind, sync_id, revision, v2).await?;
            tx.commit().await?;
        }
        "snippets" => {
            let mut tx = begin_immediate(db).await?;
            if !unchanged(&mut tx, kind, sync_id, expected_seq).await? {
                return Ok(Applied::Changed);
            }
            sqlx::query(
                "INSERT INTO snippets (name, command, description, sort_order, sync_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(sync_id) DO UPDATE SET \
                    name = excluded.name, command = excluded.command, \
                    description = excluded.description, sort_order = excluded.sort_order, \
                    updated_at = CURRENT_TIMESTAMP",
            )
            .bind(text(&payload, "name").unwrap_or_default())
            .bind(text(&payload, "command").unwrap_or_default())
            .bind(text(&payload, "description"))
            .bind(number(&payload, "sortOrder", 0))
            .bind(sync_id)
            .execute(&mut *tx)
            .await?;
            finish_applied(&mut *tx, kind, sync_id, revision, v2).await?;
            tx.commit().await?;
        }
        "port_forwards" => {
            // Правило проброса без хоста бессмысленно: запись откладывается
            // целиком и применится, когда хост приедет.
            let target = payload
                .get("hostSyncId")
                .and_then(|v| v.as_str())
                .filter(|id| refused::is_record_id(id));
            let host = match target {
                Some(id) => sync_to_local(db, "hosts", id).await?,
                None => None,
            };
            let Some(host_id) = host else {
                if let Some(target) = target {
                    sqlx::query(
                        "INSERT OR REPLACE INTO sync_deferred_records \
                         (kind, sync_id, revision, nonce, blob, target_table, target_sync_id) \
                         VALUES (?1, ?2, ?3, ?4, ?5, 'hosts', ?6)",
                    )
                    .bind(table)
                    .bind(sync_id)
                    .bind(revision)
                    .bind(nonce)
                    .bind(blob)
                    .bind(target)
                    .execute(db)
                    .await?;
                    // Не применена: человек видит это строкой в списке, а не
                    // только записью в журнале.
                    let label = text(&payload, "label").unwrap_or_default();
                    let waiting = anyhow::anyhow!("проброс ждёт хоста, которого здесь ещё нет")
                        .context(refused::Refusal::WaitingForParent(label));
                    refused::note(db, table, sync_id, refused::Direction::In, &waiting).await?;
                    return Ok(Applied::Deferred);
                }
                return Ok(Applied::Done);
            };
            let mut tx = begin_immediate(db).await?;
            if !unchanged(&mut tx, kind, sync_id, expected_seq).await? {
                return Ok(Applied::Changed);
            }
            sqlx::query(
                "INSERT INTO port_forwards (host_id, kind, label, local_host, local_port, \
                    remote_host, remote_port, auto_start, sync_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(sync_id) DO UPDATE SET \
                    host_id = excluded.host_id, kind = excluded.kind, label = excluded.label, \
                    local_host = excluded.local_host, local_port = excluded.local_port, \
                    remote_host = excluded.remote_host, remote_port = excluded.remote_port, \
                    auto_start = excluded.auto_start",
            )
            .bind(host_id)
            .bind(text(&payload, "kind").unwrap_or_else(|| "local".into()))
            .bind(text(&payload, "label"))
            .bind(text(&payload, "localHost").unwrap_or_else(|| "127.0.0.1".into()))
            .bind(number(&payload, "localPort", 0))
            .bind(text(&payload, "remoteHost"))
            .bind(payload.get("remotePort").and_then(|v| v.as_i64()))
            .bind(flag(&payload, "autoStart"))
            .bind(sync_id)
            .execute(&mut *tx)
            .await?;
            finish_applied(&mut *tx, kind, sync_id, revision, v2).await?;
            tx.commit().await?;
        }
        "known_hosts" => {
            // Здешний отпечаток синхронизация не меняет никогда. Пара (сервер,
            // тип ключа) на устройстве одна, а у каждого устройства свой
            // `sync_id`, так что тот же сервер часто приходит как «чужая»
            // запись. Тот же отпечаток — уже есть; другой — прежний остаётся,
            // а человек узнаёт об этом. То же при общем `sync_id`.
            let hostname = text(&payload, "hostname").unwrap_or_default();
            let key_type = text(&payload, "keyType").unwrap_or_default();
            let fingerprint = text(&payload, "fingerprint").unwrap_or_default();
            let same_id: Option<(String, String, String)> = sqlx::query_as(
                "SELECT hostname, key_type, fingerprint FROM known_hosts WHERE sync_id = ?1",
            )
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
            if let Some((ours_host, ours_type, ours)) = same_id {
                if (ours_host.as_str(), ours_type.as_str(), ours.as_str())
                    != (hostname.as_str(), key_type.as_str(), fingerprint.as_str())
                {
                    return Err(anyhow::anyhow!("прежний ключ сохранён")
                        .context(refused::Refusal::HostKeyMismatch(ours_host)));
                }
                refused::clear_host_key_mismatch(db, kind, sync_id).await?;
                // Записи нет, писать нечего: только снять отметку.
                mark_applied_from_server(db, kind, sync_id, revision).await?;
            } else {
                // Любой принятый здесь ключ этого сервера, не совпавший с
                // пришедшим, — отказ: ключ другого типа тоже подмена, как
                // в OpenSSH («ключ изменился»), а не повод добавить второй.
                let ours: Vec<(String, String)> = sqlx::query_as(
                    "SELECT key_type, fingerprint FROM known_hosts WHERE hostname = ?1",
                )
                .bind(&hostname)
                .fetch_all(db)
                .await?;
                if !ours.is_empty() {
                    if ours
                        .iter()
                        .any(|(t, f)| *t == key_type && *f == fingerprint)
                    {
                        refused::clear_host_key_mismatch(db, kind, sync_id).await?;
                        return Ok(Applied::Done);
                    }
                    return Err(anyhow::anyhow!("прежний ключ сохранён")
                        .context(refused::Refusal::HostKeyMismatch(hostname)));
                }
                // Решение человека о ключе синхронизация не отменяет.
                if crate::known_hosts::is_forgotten(db, &hostname, &key_type, &fingerprint).await? {
                    return Err(anyhow::anyhow!("ключ убран человеком на этом устройстве")
                        .context(refused::Refusal::HostKeyForgotten(
                            hostname.clone(),
                            crate::known_hosts::triple_hash(&hostname, &key_type, &fingerprint),
                        )));
                }
                let mut tx = begin_immediate(db).await?;
                if !unchanged(&mut tx, kind, sync_id, expected_seq).await? {
                    return Ok(Applied::Changed);
                }
                sqlx::query(
                    "INSERT INTO known_hosts (hostname, key_type, fingerprint, sync_id) \
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .bind(&hostname)
                .bind(&key_type)
                .bind(&fingerprint)
                .bind(sync_id)
                .execute(&mut *tx)
                .await?;
                finish_applied(&mut *tx, kind, sync_id, revision, v2).await?;
                tx.commit().await?;
            }
        }
        other => anyhow::bail!("нечем применить запись типа '{other}'"),
    }

    if v2 {
        mark_v2(db, kind, sync_id).await?;
    }
    resolve_deferred(db, keys, table, sync_id).await?;
    Ok(Applied::Done)
}

// ─────────────────────────────────────────────────────────────────────────
// Первый запуск на устройстве с непустой базой (#194)
// ─────────────────────────────────────────────────────────────────────────

/// Что делать с уже накопленными локально записями при подключении аккаунта.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FirstSyncChoice {
    /// Отправить локальное на сервер и принять серверное — получится
    /// объединение. Одинаковые имена дадут две записи, и это честнее, чем
    /// пытаться угадать, какая из них «та же самая».
    Merge,
    /// Отдать предпочтение серверу: локальное удаляется целиком.
    ReplaceLocal,
    /// Отдать предпочтение устройству: серверное игнорируется, локальное
    /// уезжает как есть.
    KeepLocal,
}

/// Сколько записей уже есть локально.
///
/// Нужно ровно для одного: понять, надо ли вообще спрашивать. На чистом
/// устройстве вопрос неуместен и только пугает.
pub async fn local_record_count(db: &SqlitePool) -> Result<i64> {
    let mut total = 0i64;
    // Отпечатки не считаем: «что делать с накопленным» к ним не относится, а
    // решение о ключах принимает только человек (#313).
    for table in SYNCABLE.iter().filter(|t| **t != "known_hosts") {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        total += sqlx::query_scalar::<_, i64>(&sql).fetch_one(db).await?;
    }
    Ok(total)
}

/// Спрашивать ли пользователя перед первой синхронизацией.
///
/// Спрашиваем, только если синхронизации ещё не было **и** локально что-то
/// есть. Молча слить нельзя: у человека могут оказаться одинаковые имена с
/// разными адресами, и объединение даст мусор, в котором он не разберётся.
///
/// Оба числа функция читает сама: раньше они были двумя `i64` в аргументах, и
/// вызов их переставил (#306).
pub async fn should_ask_before_first_sync(db: &SqlitePool) -> Result<bool> {
    Ok(cursor(db).await? == 0 && local_record_count(db).await? > 0)
}

/// Применить выбор пользователя. Возвращает число затронутых записей.
pub async fn apply_first_sync_choice(db: &SqlitePool, choice: FirstSyncChoice) -> Result<i64> {
    match choice {
        // Ничего не делаем: локальные записи уже помечены к отправке
        // триггерами, серверные приедут обычным путём.
        FirstSyncChoice::Merge => local_record_count(db).await,
        FirstSyncChoice::ReplaceLocal => {
            let mut removed = 0i64;
            // Отпечатки остаются: «заменить» не повод снять доверие к серверам,
            // а пришедшее с сервера сверится с ними обычным путём.
            for table in SYNCABLE.iter().filter(|t| **t != "known_hosts") {
                let sql = format!("DELETE FROM {table}");
                removed += sqlx::query(&sql).execute(db).await?.rows_affected() as i64;
            }
            // Журнал тоже чистим: иначе надгробия от этой очистки уедут на
            // сервер и удалят там ровно то, что мы собирались принять.
            sqlx::query("DELETE FROM sync_journal").execute(db).await?;
            Ok(removed)
        }
        FirstSyncChoice::KeepLocal => {
            // Локальное остаётся и уезжает; серверное игнорируем, сдвинув
            // курсор вперёд при первой же выгрузке. Отдельного действия
            // здесь не нужно — достаточно не применять пришедшее.
            local_record_count(db).await
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Работа без сети (#195)
// ─────────────────────────────────────────────────────────────────────────

/// Состояние последней попытки синхронизации.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SyncHealth {
    /// Последняя ошибка, если была. Показывается ненавязчиво.
    pub last_error: Option<String>,
    /// Когда последний проход удался, Unix-секунды.
    pub last_sync_at: Option<i64>,
    /// Сколько записей ждёт отправки.
    pub pending: i64,
}

/// Запомнить неудачу синхронизации.
///
/// Ошибка сохраняется, но **никуда не всплывает сама**: невозможность
/// достучаться до сервера не должна мешать подключаться к своим машинам.
/// Приложение работало без аккаунта до появления сервера и обязано работать
/// так же после.
pub async fn record_sync_failure(db: &SqlitePool, error: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO sync_state (key, value) VALUES ('last_error', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(error)
    .execute(db)
    .await?;
    Ok(())
}

/// Удачный проход: убрать прежнюю ошибку и запомнить время.
pub async fn record_sync_success(db: &SqlitePool) -> Result<()> {
    sqlx::query("DELETE FROM sync_state WHERE key = 'last_error'")
        .execute(db)
        .await?;
    sqlx::query(
        "INSERT INTO sync_state (key, value) VALUES ('last_sync_at', strftime('%s','now')) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn health(db: &SqlitePool) -> Result<SyncHealth> {
    let last_error: Option<String> =
        sqlx::query_scalar("SELECT value FROM sync_state WHERE key = 'last_error'")
            .fetch_optional(db)
            .await?
            .flatten();
    let last_sync_at: Option<i64> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM sync_state WHERE key = 'last_sync_at'",
    )
    .fetch_optional(db)
    .await?
    .flatten()
    .and_then(|v| v.parse().ok());
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sync_journal WHERE dirty = 1 AND (parked = 0 OR deleted = 1)",
    )
    .fetch_one(db)
    .await?;
    Ok(SyncHealth {
        last_error,
        last_sync_at,
        pending,
    })
}

// ─────────────────────────────────────────────────────────────────────────
// Сборка записи для отправки
// ─────────────────────────────────────────────────────────────────────────

/// Собрать полезную нагрузку записи для отправки на сервер.
///
/// Зеркало `apply_record`. **Имена полей обязаны совпадать до буквы**: разойдись
/// они, запись уедет на сервер, вернётся на второе устройство и молча потеряет
/// половину значений — а выглядеть это будет как «синхронизация работает».
/// Поэтому обе стороны стоят рядом, и на каждую пару есть тест.
///
/// Ссылки на другие записи уходят **по `sync_id`, а не по локальному номеру**:
/// локальные номера на разных устройствах разные, и хост уехал бы в чужую
/// группу.
///
/// `None` означает, что записи уже нет локально — обычное дело для удалённой:
/// её надгробие отправляется без содержимого.
pub async fn record_payload(
    db: &SqlitePool,
    kind: &str,
    sync_id: &str,
) -> Result<Option<serde_json::Value>> {
    let table = validated_table(kind)?;

    let value = match table {
        "groups" => {
            let row: Option<(String, Option<i64>, i64)> =
                sqlx::query_as("SELECT name, parent_id, sort_order FROM groups WHERE sync_id = ?1")
                    .bind(sync_id)
                    .fetch_optional(db)
                    .await?;
            match row {
                None => None,
                Some((name, parent_id, sort_order)) => Some(serde_json::json!({
                    "name": name,
                    "parentSyncId": ref_or_deferred(db, "groups", parent_id, "groups", sync_id, "parent_id").await?,
                    "sortOrder": sort_order,
                })),
            }
        }
        "hosts" => {
            let row: Option<HostPayloadRow> = sqlx::query_as(
                "SELECT group_id, name, hostname, port, username, identity_id, auth_method, \
                    color, icon, jump_host_id, forward_agent, keep_alive_interval, description \
                 FROM hosts WHERE sync_id = ?1",
            )
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
            match row {
                None => None,
                Some(r) => Some(serde_json::json!({
                    "groupSyncId": ref_or_deferred(db, "groups", r.0, "hosts", sync_id, "group_id").await?,
                    "name": r.1,
                    "hostname": r.2,
                    "port": r.3,
                    "username": r.4,
                    "identitySyncId": ref_or_deferred(db, "identities", r.5, "hosts", sync_id, "identity_id").await?,
                    "authMethod": r.6,
                    "color": r.7,
                    "icon": r.8,
                    "jumpHostSyncId": ref_or_deferred(db, "hosts", r.9, "hosts", sync_id, "jump_host_id").await?,
                    "forwardAgent": r.10 != 0,
                    "keepAliveInterval": r.11,
                    "description": r.12,
                })),
            }
        }
        "identities" => {
            let row: Option<IdentityPayloadRow> = sqlx::query_as(
                "SELECT label, kind, key_path, keyring_ref, has_passphrase, public_key \
                     FROM identities WHERE sync_id = ?1",
            )
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
            row.map(
                |(label, kind, key_path, keyring_ref, has_passphrase, public_key)| {
                    serde_json::json!({
                        "label": label,
                        "kind": kind,
                        "keyPath": key_path,
                        // Указатель на секрет в keyring, а НЕ сам секрет: приватные
                        // ключи и пароли на сервер не уезжают вообще, даже
                        // зашифрованными. Хранилище секретов остаётся местным.
                        "keyringRef": keyring_ref,
                        "hasPassphrase": has_passphrase != 0,
                        "publicKey": public_key,
                    })
                },
            )
        }
        "snippets" => {
            let row: Option<(String, String, Option<String>, i64)> = sqlx::query_as(
                "SELECT name, command, description, sort_order FROM snippets WHERE sync_id = ?1",
            )
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
            row.map(|(name, command, description, sort_order)| {
                serde_json::json!({
                    "name": name,
                    "command": command,
                    "description": description,
                    "sortOrder": sort_order,
                })
            })
        }
        "port_forwards" => {
            let row: Option<PortForwardPayloadRow> = sqlx::query_as(
                "SELECT host_id, kind, label, local_host, local_port, remote_host, \
                    remote_port, auto_start FROM port_forwards WHERE sync_id = ?1",
            )
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
            match row {
                None => None,
                Some(r) => Some(serde_json::json!({
                    "hostSyncId": opt_ref(db, "hosts", Some(r.0)).await?,
                    "kind": r.1,
                    "label": r.2,
                    "localHost": r.3,
                    "localPort": r.4,
                    "remoteHost": r.5,
                    "remotePort": r.6,
                    "autoStart": r.7 != 0,
                })),
            }
        }
        "known_hosts" => {
            let row: Option<(String, String, String)> = sqlx::query_as(
                "SELECT hostname, key_type, fingerprint FROM known_hosts WHERE sync_id = ?1",
            )
            .bind(sync_id)
            .fetch_optional(db)
            .await?;
            row.map(|(hostname, key_type, fingerprint)| {
                serde_json::json!({
                    "hostname": hostname,
                    "keyType": key_type,
                    "fingerprint": fingerprint,
                })
            })
        }
        other => anyhow::bail!("нечем собрать запись типа '{other}'"),
    };

    Ok(value)
}

/// Строка выборки хоста для отправки.
type HostPayloadRow = (
    Option<i64>,
    String,
    String,
    i64,
    String,
    Option<i64>,
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    i64,
    i64,
    Option<String>,
);

/// Строка выборки учётки для отправки.
type IdentityPayloadRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    Option<String>,
);

/// Строка выборки правила проброса для отправки.
type PortForwardPayloadRow = (
    i64,
    String,
    Option<String>,
    String,
    i64,
    Option<String>,
    Option<i64>,
    i64,
);

/// Перевести локальный номер в `sync_id` для отправки.
///
/// Отсутствие цели — не ошибка: на неё могли сослаться и тут же её удалить.
/// Ссылка для отправки: если локально она пуста, а цель ещё не приехала
/// (`sync_deferred_refs`), уходит цель из очереди, а не пустое место: иначе
/// правка записи стёрла бы ссылку у всех устройств.
async fn ref_or_deferred(
    db: &SqlitePool,
    table: &str,
    local_id: Option<i64>,
    own_kind: &str,
    own_id: &str,
    column: &str,
) -> Result<Option<String>> {
    if let Some(found) = opt_ref(db, table, local_id).await? {
        return Ok(Some(found));
    }
    if local_id.is_some() {
        return Ok(None);
    }
    let target: Option<String> = sqlx::query_scalar(
        "SELECT target_sync_id FROM sync_deferred_refs \
         WHERE kind = ?1 AND sync_id = ?2 AND column_name = ?3 AND target_table = ?4",
    )
    .bind(own_kind)
    .bind(own_id)
    .bind(column)
    .bind(table)
    .fetch_optional(db)
    .await?;
    Ok(target)
}

async fn opt_ref(db: &SqlitePool, table: &str, local_id: Option<i64>) -> Result<Option<String>> {
    match local_id {
        None => Ok(None),
        Some(id) => local_to_sync(db, table, id).await,
    }
}
