//! Старая и новая версии приложения в одном аккаунте, смена аккаунта.
//!
//! Сервер здесь маленький, но с теми же правилами, что настоящий
//! (`server/src/routes/sync.ts`), и ходят к нему по HTTP — весь путь прохода.
//! Старая версия изображена тем, что от неё остаётся: блоб без AAD на сервере
//! и курсор, сдвинутый мимо непрочитанных записей.

use super::*;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ID: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
const KEY: [u8; 32] = [3u8; 32];

#[derive(Default)]
struct Server {
    /// Запись и её место в ленте изменений.
    records: Vec<(WireRecord, i64)>,
    cursor: i64,
    /// С какого места просили изменения.
    asked_since: Vec<i64>,
    pushes: usize,
    /// Что другое устройство отправит перед следующей нашей отправкой.
    intruder: Option<WireRecord>,
    /// Лживый сервер: перед КАЖДОЙ отправкой подкладывает эту запись, и
    /// отправка с прежним номером версии всякий раз конфликтует.
    liar: Option<WireRecord>,
    /// Ответ на отправку, составленный вручную (сервер лжёт целиком).
    forged_reply: Option<serde_json::Value>,
    /// На каждую отправку отвечает конфликтом-надгробием по отправленной записи.
    tombstone_conflicts: bool,
    /// На каждое получение отвечает пустой страницей и «есть ещё».
    endless: bool,
    /// Человек правит группу на этом устройстве, пока идёт запрос отправки: после
    /// сборки пачки и до того, как ответ дошёл (имя, база устройства).
    edit_during_push: Option<(SqlitePool, String)>,
}

impl Server {
    /// Принять запись; `None` — конфликт.
    fn put(&mut self, mut record: WireRecord) -> Option<i64> {
        let at = self.records.iter().position(|(r, _)| r.id == record.id);
        let sent = record.revision;
        record.revision = match at {
            Some(i) => {
                let current = self.records[i].0.revision;
                if current != sent && !record.deleted {
                    return None;
                }
                self.records.remove(i);
                current + 1
            }
            None => 1,
        };
        self.cursor += 1;
        let revision = record.revision;
        self.records.push((record, self.cursor));
        Some(revision)
    }

    fn changes(&mut self, since: i64) -> serde_json::Value {
        self.asked_since.push(since);
        if self.endless {
            return serde_json::json!({
                "changes": [], "cursor": since + 1, "hasMore": true,
            });
        }
        let page: Vec<_> = self.records.iter().filter(|(_, at)| *at > since).collect();
        let cursor = page.last().map_or(self.cursor, |(_, at)| *at);
        let changes: Vec<_> = page.iter().map(|(r, _)| r).collect();
        serde_json::json!({ "changes": changes, "cursor": cursor, "hasMore": false })
    }

    fn push(&mut self, body: &[u8]) -> serde_json::Value {
        self.pushes += 1;
        assert!(self.pushes < 50, "отправка ходит по кругу");
        if let Some(reply) = self.forged_reply.take() {
            return reply;
        }
        if self.tombstone_conflicts {
            let body: serde_json::Value = serde_json::from_slice(body).unwrap();
            let sent: Vec<WireRecord> = serde_json::from_value(body["changes"].clone()).unwrap();
            let conflicts: Vec<_> = sent
                .iter()
                .map(|r| {
                    let mut gone = r.clone();
                    gone.blob = None;
                    gone.deleted = true;
                    gone.revision = r.revision + 1;
                    serde_json::json!({
                        "id": r.id, "serverRevision": gone.revision, "server": gone,
                    })
                })
                .collect();
            return serde_json::json!({
                "cursor": self.cursor, "accepted": [], "conflicts": conflicts,
            });
        }
        if let Some(record) = self.intruder.take() {
            self.put(record).expect("запись другого устройства");
        }
        if let Some(mut record) = self.liar.clone() {
            record.revision = self
                .records
                .iter()
                .find(|(r, _)| r.id == record.id)
                .map_or(1, |(r, _)| r.revision);
            self.put(record).expect("лживая запись");
        }
        let body: serde_json::Value = serde_json::from_slice(body).unwrap();
        let sent: Vec<WireRecord> = serde_json::from_value(body["changes"].clone()).unwrap();
        let (mut accepted, mut conflicts) = (Vec::new(), Vec::new());
        for record in sent {
            let id = record.id.clone();
            match self.put(record) {
                Some(revision) => {
                    accepted.push(serde_json::json!({ "id": id, "revision": revision }))
                }
                None => {
                    let (ours, _) = self.records.iter().find(|(r, _)| r.id == id).unwrap();
                    conflicts.push(serde_json::json!({
                        "id": id, "serverRevision": ours.revision, "server": ours,
                    }));
                }
            }
        }
        serde_json::json!({
            "cursor": self.cursor, "accepted": accepted, "conflicts": conflicts,
        })
    }
}

async fn start() -> (Arc<Mutex<Server>>, ApiClient) {
    let server = Arc::new(Mutex::new(Server::default()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let shared = server.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let (head, body_at, length) = loop {
                let mut part = [0u8; 4096];
                let n = stream.read(&mut part).await.unwrap();
                assert!(n > 0, "запрос оборвался");
                request.extend_from_slice(&part[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse::<usize>().unwrap());
                    break (head, end + 4, length);
                }
            };
            while request.len() < body_at + length {
                let mut part = [0u8; 4096];
                let n = stream.read(&mut part).await.unwrap();
                assert!(n > 0, "тело оборвалось");
                request.extend_from_slice(&part[..n]);
            }
            let (answer, edit) = {
                let mut server = shared.lock().unwrap();
                match head.split_once("since=") {
                    Some((_, rest)) => {
                        let digits: String =
                            rest.chars().take_while(char::is_ascii_digit).collect();
                        (server.changes(digits.parse().unwrap()), None)
                    }
                    None => {
                        let answer = server.push(&request[body_at..]);
                        (answer, server.edit_during_push.take())
                    }
                }
            };
            let answer = answer.to_string();
            // Правка человека — после ответа сервера, но до того, как клиент его
            // прочёл: ровно то окно, что между сборкой пачки и отметкой «отправлено».
            if let Some((pool, name)) = edit {
                rename(&pool, &name).await;
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            let _ = stream.shutdown().await;
        }
    });
    (server, ApiClient::new(&url).unwrap())
}

async fn device() -> SqlitePool {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    crate::db::MIGRATOR.run(&pool).await.unwrap();
    pool
}

/// Устройство, где уже есть группа «Prod», синхронизированная до версии `revision`.
async fn device_with_group(revision: i64) -> SqlitePool {
    let db = device().await;
    sqlx::query("INSERT INTO groups (name, sort_order, sync_id) VALUES ('Prod', 0, ?1)")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();
    crate::sync::mark_synced(&db, "groups", ID, revision)
        .await
        .unwrap();
    db
}

fn payload(name: &str) -> serde_json::Value {
    serde_json::json!({ "name": name, "parentSyncId": null, "sortOrder": 0 })
}

fn wire(id: &str, revision: i64, blob: String) -> WireRecord {
    WireRecord {
        id: id.into(),
        kind: "group".into(),
        blob: Some(blob),
        nonce: None,
        revision,
        deleted: false,
    }
}

/// Отправка версии 0.1.2: блоб без AAD и без версии внутри.
fn from_old(id: &str, base: i64, name: &str) -> WireRecord {
    let text = serde_json::to_vec(&payload(name)).unwrap();
    wire(
        id,
        base,
        crate::sync::keys::seal_for_wire(&KEY, &text).unwrap(),
    )
}

/// Отправка новой версии с другого устройства.
fn from_new(id: &str, base: i64, name: &str) -> WireRecord {
    let mut value = payload(name);
    value[crate::sync::REV_FIELD] = base.into();
    let text = serde_json::to_vec(&value).unwrap();
    let aad = crate::sync::record_aad("groups", id);
    wire(
        id,
        base,
        crate::sync::keys::seal_for_wire_with_aad(&KEY, &text, &aad).unwrap(),
    )
}

async fn pass(db: &SqlitePool, api: &ApiClient, key: [u8; 32]) -> SyncReport {
    run(db, &crate::sync::RecordKeys::only(key), api, "access")
        .await
        .expect("проход")
}

async fn names(db: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM groups ORDER BY name")
        .fetch_all(db)
        .await
        .unwrap()
}

async fn rename(db: &SqlitePool, name: &str) {
    sqlx::query("UPDATE groups SET name = ?1 WHERE sync_id = ?2")
        .bind(name)
        .bind(ID)
        .execute(db)
        .await
        .unwrap();
}

/// 0.1.2 синхронизировалась после новой (записей не прочла, курсор сдвинула),
/// затем её обновили. Раньше каждая запись уходила в копию.
#[tokio::test]
async fn updating_the_second_device_does_not_duplicate_records() {
    let (server, api) = start().await;
    let second = device_with_group(1).await;
    {
        let mut server = server.lock().unwrap();
        server.put(from_old(ID, 1, "Prod")).unwrap();
        server.put(from_new(ID, 1, "Prod, новое имя")).unwrap();
    }
    crate::sync::set_cursor(&second, 2).await.unwrap();

    let report = pass(&second, &api, KEY).await;

    assert_eq!(names(&second).await, ["Prod, новое имя"]);
    assert_eq!(report.conflicts, 0);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let server = server.lock().unwrap();
    assert_eq!(server.records.len(), 1);
    assert_eq!(server.pushes, 0, "на сервере всё уже в новом формате");
}

/// Новая → прежняя сборка → снова новая: пропущенное прежней приходит.
#[tokio::test]
async fn going_back_to_an_old_build_and_forward_loses_nothing() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    // Прежняя сборка: запись не прочла, курсор сдвинула.
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 1, "Prod 2"))
        .unwrap();
    crate::sync::set_cursor(&db, 2).await.unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(names(&db).await, ["Prod 2"]);

    // Дальше — обычным порядком, с курсора.
    pass(&db, &api, KEY).await;
    let server = server.lock().unwrap();
    assert_eq!(server.asked_since, [0, 0, 2]);
}

/// Запись прежнего формата переводится один раз, и второе обновлённое
/// устройство не переводит её снова.
#[tokio::test]
async fn old_records_are_resent_once_by_whoever_comes_first() {
    let (server, api) = start().await;
    server.lock().unwrap().put(from_old(ID, 1, "Prod")).unwrap();
    let (first, second) = (device_with_group(1).await, device_with_group(1).await);
    for db in [&first, &second] {
        crate::sync::set_cursor(db, 1).await.unwrap();
    }

    for db in [&first, &second, &first, &second] {
        let report = pass(db, &api, KEY).await;
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(names(db).await, ["Prod"]);
    }

    let server = server.lock().unwrap();
    assert_eq!(server.pushes, 1);
    assert_eq!(server.records[0].0.revision, 2);
    let keys = crate::sync::RecordKeys::only(KEY);
    assert!(
        open_blob(&keys, &server.records[0].0).unwrap().1,
        "формат v2"
    );
}

/// После прежней сборки её записи снова переводятся в новый формат.
#[tokio::test]
async fn what_an_old_build_sent_is_resent_again() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    server.lock().unwrap().put(from_old(ID, 1, "Prod")).unwrap();
    crate::sync::mark_synced(&db, "groups", ID, 2)
        .await
        .unwrap();
    crate::sync::set_cursor(&db, 2).await.unwrap();
    pass(&db, &api, KEY).await;

    let server = server.lock().unwrap();
    let keys = crate::sync::RecordKeys::only(KEY);
    assert!(
        open_blob(&keys, &server.records[0].0).unwrap().1,
        "формат v2"
    );
}

/// Неотправленная правка: то же содержимое — без копии, другое — с копией.
#[tokio::test]
async fn only_a_real_difference_makes_a_copy() {
    for (edit, copies) in [("Prod", 1), ("Моё имя", 2)] {
        let (server, api) = start().await;
        let db = device_with_group(1).await;
        server.lock().unwrap().put(from_old(ID, 1, "Prod")).unwrap();
        server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
        rename(&db, edit).await;

        pass(&db, &api, KEY).await;
        assert_eq!(names(&db).await.len(), copies, "{edit}");
    }
}

/// Запись другого устройства, попавшая между получением и отправкой, не
/// перепрыгивается курсором.
#[tokio::test]
async fn a_change_made_between_pull_and_push_is_not_skipped() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    rename(&db, "Своё").await;
    server.lock().unwrap().intruder = Some(from_new(OTHER, 1, "Чужое"));
    pass(&db, &api, KEY).await;
    pass(&db, &api, KEY).await;
    assert_eq!(names(&db).await, ["Своё", "Чужое"]);
}

/// Откат отвергается, и отправка на нём не зацикливается.
#[tokio::test]
async fn a_rollback_is_refused_and_does_not_loop() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 1, "Старое"))
        .unwrap();
    rename(&db, "Своё").await;

    let report = pass(&db, &api, KEY).await;
    assert!(!report.failed.is_empty());
    assert_eq!(names(&db).await, ["Своё"]);
    assert_eq!(server.lock().unwrap().pushes, 1);
}

/// Другой аккаунт с той же базой: записи уходят с честной версией, и другое
/// устройство принимает их без «возможен откат».
#[tokio::test]
async fn another_account_starts_counting_from_one() {
    const KEY_2: [u8; 32] = [4u8; 32];
    let (_first, api_1) = start().await;
    let (second, api_2) = start().await;
    let db = device_with_group(5).await;
    pass(&db, &api_1, KEY).await;

    rename(&db, "Переехало").await;
    let report = pass(&db, &api_2, KEY_2).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(second.lock().unwrap().records.len(), 1);

    let fresh = device().await;
    let report = pass(&fresh, &api_2, KEY_2).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(names(&fresh).await, ["Переехало"]);
}

/// Ушли в другой аккаунт и вернулись — откат прежнего всё равно отвергается.
#[tokio::test]
async fn leaving_and_returning_keeps_rollback_protection() {
    let (server, api_1) = start().await;
    let (_other, api_2) = start().await;
    let db = device_with_group(5).await;
    pass(&db, &api_1, KEY).await;
    pass(&db, &api_2, [4u8; 32]).await;

    // Пока нас не было, сервер подсунул прошлое.
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 1, "Старое"))
        .unwrap();
    let report = pass(&db, &api_1, KEY).await;
    assert!(
        report.failed.iter().any(|f| f.contains("откат")),
        "{:?}",
        report.failed
    );
    assert_eq!(names(&db).await, ["Prod"]);
}

/// Тот же аккаунт при каждом проходе счёт не сбрасывает.
#[tokio::test]
async fn the_same_account_keeps_its_versions() {
    let db = device_with_group(5).await;
    for _ in 0..2 {
        crate::sync::account::enter(&db, &KEY).await.unwrap();
    }
    let revision = crate::sync::local_revision(&db, "groups", ID)
        .await
        .unwrap();
    assert_eq!(revision, Some(5));
}

/// Старый блоб прежнего формата под новым номером — откат (С2).
#[tokio::test]
async fn a_v1_blob_for_a_record_seen_in_v2_is_refused() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 1, "Prod 2"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(names(&db).await, ["Prod 2"]);

    server
        .lock()
        .unwrap()
        .put(from_old(ID, 2, "Старое"))
        .unwrap();
    let report = pass(&db, &api, KEY).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(names(&db).await, ["Prod 2"]);
    let edits = old_version_edits(&db).await.unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(
        (edits[0].sync_id.as_str(), edits[0].name.as_str()),
        (ID, "Prod 2")
    );

    // Следующий проход записи уже не получает, а сообщение держится.
    pass(&db, &api, KEY).await;
    assert_eq!(old_version_edits(&db).await.unwrap().len(), 1);

    // Обновлённое устройство переслало правку в новом формате.
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 3, "Старое"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(names(&db).await, ["Старое"]);
    assert!(old_version_edits(&db).await.unwrap().is_empty());
}

/// Правка настоящей прежней сборки на одном устройстве доходит до другого: та
/// же база, обновившись, переводит её в новый формат раньше, чем она дойдёт.
#[tokio::test]
async fn an_edit_from_an_old_build_reaches_the_other_device() {
    let (server, api) = start().await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    let (a, b) = (device_with_group(1).await, device_with_group(1).await);
    for db in [&a, &b] {
        pass(db, &api, KEY).await;
    }

    // Прежняя сборка на A: переименовала, отправила, сдвинула курсор.
    rename(&a, "Prod 3").await;
    server
        .lock()
        .unwrap()
        .put(from_old(ID, 1, "Prod 3"))
        .unwrap();
    crate::sync::mark_synced(&a, "groups", ID, 2).await.unwrap();
    crate::sync::set_cursor(&a, 2).await.unwrap();

    for db in [&a, &b] {
        let report = pass(db, &api, KEY).await;
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(names(db).await, ["Prod 3"]);
        assert!(old_version_edits(db).await.unwrap().is_empty());
    }
    let server = server.lock().unwrap();
    let keys = crate::sync::RecordKeys::only(KEY);
    let (payload, v2) = open_blob(&keys, &server.records[0].0).unwrap();
    assert!(v2, "формат v2");
    assert_eq!(payload["name"], "Prod 3");
}

/// Удаления частями по нескольку проходов тоже требуют согласия (С3).
#[tokio::test]
async fn deletions_in_parts_are_held_too() {
    let (server, api) = start().await;
    let db = device().await;
    let ids: Vec<String> = (1..=8)
        .map(|n| format!("{n:08}-0000-4000-8000-000000000000"))
        .collect();
    for id in &ids {
        sqlx::query("INSERT INTO groups (name, sort_order, sync_id) VALUES (?1, 0, ?1)")
            .bind(id)
            .execute(&db)
            .await
            .unwrap();
        crate::sync::mark_synced(&db, "groups", id, 1)
            .await
            .unwrap();
        server.lock().unwrap().put(from_new(id, 1, id)).unwrap();
    }
    pass(&db, &api, KEY).await;

    let remove = |part: &[String]| {
        for id in part {
            let mut record = from_new(id, 1, id);
            record.deleted = true;
            record.blob = None;
            server.lock().unwrap().put(record).unwrap();
        }
    };
    remove(&ids[..3]);
    let first = pass(&db, &api, KEY).await;
    assert_eq!(first.held_deletes, 0);
    assert_eq!(names(&db).await.len(), 5);

    // Выход и вход в тот же аккаунт счёт не обнуляют.
    forget_mass_delete(&db).await.unwrap();
    pass(&db, &api, KEY).await;

    remove(&ids[3..6]);
    let second = pass(&db, &api, KEY).await;
    assert_eq!(second.held_deletes, 3);
    assert_eq!(names(&db).await.len(), 5);

    // Согласие снимает задержку и начинает счёт заново.
    sqlx::query("INSERT INTO settings (key, value) VALUES (?1, '1')")
        .bind(ALLOW_MASS_DELETE)
        .execute(&db)
        .await
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(names(&db).await.len(), 2);
    remove(&ids[6..7]);
    assert_eq!(pass(&db, &api, KEY).await.held_deletes, 0);
}

async fn refusals(db: &SqlitePool) -> Vec<(String, String, Direction)> {
    refused::list(db)
        .await
        .unwrap()
        .into_iter()
        .map(|r| (r.code, r.name, r.direction))
        .collect()
}

/// Подмена и откат, пойманные проходом, остаются в списке для окна, а
/// исправная запись снимает свою строку.
#[tokio::test]
async fn tampering_and_rollback_stay_listed_until_the_record_is_sound() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    // Чужой блоб под нашим `sync_id`.
    let mut moved = from_new(OTHER, 1, "Чужое");
    moved.id = ID.into();
    server.lock().unwrap().put(moved).unwrap();
    rename(&db, "Своё").await;
    pass(&db, &api, KEY).await;
    assert_eq!(
        refusals(&db).await,
        [(
            "errors.syncRecordTampered".to_string(),
            "Своё".to_string(),
            Direction::In
        )]
    );
    assert_eq!(names(&db).await, ["Своё"], "своя правка не уехала в копию");

    // Старый блоб под новым номером — фоновый проход, отчёт никто не читает.
    let mut old = from_new(ID, 1, "Старое");
    old.revision = 2;
    server.lock().unwrap().put(old).unwrap();
    pass(&db, &api, KEY).await;
    // Название — местное, а не из отвергнутого блоба: там старое имя.
    assert_eq!(
        refusals(&db).await,
        [(
            "errors.syncRecordRollback".to_string(),
            "Своё".to_string(),
            Direction::In
        )]
    );
    assert_eq!(names(&db).await, ["Своё"], "своя правка не уехала в копию");

    // Исправная запись от сервера строку подмены не снимает: это может
    // сделать сам сервер, а человек ничего бы не увидел. Снимает «Закрыть».
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 3, "Новое"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(refusals(&db).await.len(), 1);
    assert_eq!(refused::alerts(&db).await.unwrap(), 1);
    refused::forget(&db).await.unwrap();
    assert!(refusals(&db).await.is_empty());
    assert_eq!(refused::alerts(&db).await.unwrap(), 0);
}

/// Прочие отказы (не собралось, не влезло) снимает исправная отправка.
#[tokio::test]
async fn an_ordinary_refusal_goes_away_when_the_record_is_sound() {
    let db = device_with_group(1).await;
    let error = anyhow::anyhow!("не собралось");
    refused::note(&db, "groups", ID, Direction::Out, &error)
        .await
        .unwrap();
    assert_eq!(refusals(&db).await.len(), 1);
    assert_eq!(refused::alerts(&db).await.unwrap(), 0);
    refused::resolve(&db, "groups", ID, None).await.unwrap();
    assert!(refusals(&db).await.is_empty());
}

fn known(id: &str, base: i64, host: &str, fingerprint: &str) -> WireRecord {
    let value = serde_json::json!({
        "hostname": host, "keyType": "ssh-ed25519", "fingerprint": fingerprint,
        crate::sync::REV_FIELD: base,
    });
    let aad = crate::sync::record_aad("known_hosts", id);
    let mut record = wire(
        id,
        base,
        crate::sync::keys::seal_for_wire_with_aad(&KEY, &serde_json::to_vec(&value).unwrap(), &aad)
            .unwrap(),
    );
    record.kind = "known_host".into();
    record
}

async fn local_known_host(db: &SqlitePool, fingerprint: &str) {
    sqlx::query(
        "INSERT INTO known_hosts (hostname, key_type, fingerprint, sync_id) \
         VALUES ('srv.example', 'ssh-ed25519', ?1, ?2)",
    )
    .bind(fingerprint)
    .bind(OTHER)
    .execute(db)
    .await
    .unwrap();
}

/// Тот же сервер с другого устройства — не отказ; другой отпечаток — отказ с
/// названием сервера, прежний ключ остаётся.
#[tokio::test]
async fn the_same_server_from_another_device_is_not_a_refusal() {
    let (server, api) = start().await;
    let db = device().await;
    local_known_host(&db, "SHA256:aaa").await;
    server
        .lock()
        .unwrap()
        .put(known(ID, 1, "srv.example", "SHA256:aaa"))
        .unwrap();

    let report = pass(&db, &api, KEY).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(refusals(&db).await.is_empty());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM known_hosts")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn another_fingerprint_for_a_known_server_keeps_ours_and_says_so() {
    let (server, api) = start().await;
    let db = device().await;
    local_known_host(&db, "SHA256:aaa").await;
    server
        .lock()
        .unwrap()
        .put(known(ID, 1, "srv.example", "SHA256:bbb"))
        .unwrap();

    pass(&db, &api, KEY).await;
    assert_eq!(
        refusals(&db).await,
        [(
            "errors.syncHostKeyMismatch".to_string(),
            "srv.example".to_string(),
            Direction::In
        )]
    );
    let kept: String = sqlx::query_scalar("SELECT fingerprint FROM known_hosts")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(kept, "SHA256:aaa");
    assert_eq!(refused::alerts(&db).await.unwrap(), 1);
}

/// Чужой идентификатор в журнал и список не попадает; вид, которого эта
/// версия не знает, считается отдельно.
#[tokio::test]
async fn bad_ids_are_skipped_and_unknown_kinds_are_counted() {
    let (server, api) = start().await;
    let db = device().await;
    let bad = "x\n\u{1b}[31m-не-uuid";
    server
        .lock()
        .unwrap()
        .put(from_new(bad, 1, "Плохая"))
        .unwrap();
    let mut unknown = from_new(OTHER, 1, "Новый вид");
    unknown.kind = "widget".into();
    server.lock().unwrap().put(unknown).unwrap();

    let report = pass(&db, &api, KEY).await;
    assert_eq!(report.unknown_kind, 1);
    assert!(
        report.failed.iter().all(|f| !f.contains("не-uuid")),
        "{:?}",
        report.failed
    );
    assert!(refusals(&db).await.is_empty());
    assert_eq!(refused::unknown_kind_count(&db).await.unwrap(), 1);
    assert_eq!(names(&db).await.len(), 0);
    refused::forget(&db).await.unwrap();
    assert_eq!(refused::unknown_kind_count(&db).await.unwrap(), 0);
}

/// Непринятая новая запись попадает в список без названия (его не берут из блоба), а «Закрыть» очищает список.
#[tokio::test]
async fn an_unreadable_new_record_is_listed_and_dismissed() {
    let (server, api) = start().await;
    let db = device().await;
    let mut moved = from_new(OTHER, 1, "Чужое");
    moved.id = ID.into();
    server.lock().unwrap().put(moved).unwrap();
    pass(&db, &api, KEY).await;

    assert_eq!(
        refusals(&db).await,
        [(
            "errors.syncRecordTampered".to_string(),
            String::new(),
            Direction::In
        )]
    );
    refused::forget(&db).await.unwrap();
    assert!(refusals(&db).await.is_empty());
}

/// Блоб чужой записи под нашим `sync_id` — «не открывается на своём месте».
fn moved_under(id: &str) -> WireRecord {
    let mut moved = from_new(OTHER, 1, "Чужое");
    moved.id = id.into();
    moved
}

async fn server_group(server: &Arc<Mutex<Server>>) -> (serde_json::Value, bool, i64) {
    let server = server.lock().unwrap();
    let (record, _) = server.records.iter().find(|(r, _)| r.id == ID).unwrap();
    let keys = crate::sync::RecordKeys::only(KEY);
    let (payload, v2) = open_blob(&keys, record).expect("запись открывается");
    (payload, v2, record.revision)
}

/// С4 по решению владельца: сервер держит мусор, у нас неотправленная правка —
/// сами ничего не перезаписываем; по согласию своё уходит поверх.
#[tokio::test]
async fn our_edit_replaces_what_the_server_cannot_prove_only_by_consent() {
    for garbage in ["tampered", "bound-mismatch"] {
        let (server, api) = start().await;
        let db = device_with_group(1).await;
        server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
        pass(&db, &api, KEY).await;

        let bad = match garbage {
            "tampered" => moved_under(ID),
            _ => {
                // Внутри версия 5, а сервер назовёт её 2: не сходится.
                let mut old = from_new(ID, 5, "Старое");
                old.revision = 1;
                old
            }
        };
        server.lock().unwrap().put(bad).unwrap();
        rename(&db, "Своё").await;
        let before = server.lock().unwrap().pushes;
        pass(&db, &api, KEY).await;
        pass(&db, &api, KEY).await;

        assert_eq!(
            server.lock().unwrap().pushes - before,
            2,
            "по одной попытке за проход, ничего поверх: {garbage}"
        );
        assert_eq!(names(&db).await, ["Своё"], "копий нет: {garbage}");
        assert!(crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
        let list = refused::list(&db).await.unwrap();
        assert_eq!(list.len(), 1, "{garbage}");
        assert!(list[0].can_overwrite, "{garbage}");
        assert_eq!(list[0].remedy, None);
        assert_eq!(list[0].name, "Своё");

        // Согласие человека.
        refused::overwrite_refused(&db, "groups", ID).await.unwrap();
        assert!(refused::list(&db).await.unwrap().is_empty());
        let report = pass(&db, &api, KEY).await;
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let (payload, v2, revision) = server_group(&server).await;
        assert_eq!(payload["name"], "Своё", "{garbage}");
        assert!(v2);
        assert_eq!(revision, 3, "{garbage}");
        assert_eq!(names(&db).await, ["Своё"]);
    }
}

/// Лживый сервер, конфликтующий всякий раз, получает одну отправку за проход
/// и ничего поверх; согласие тоже не зацикливает проход.
#[tokio::test]
async fn a_lying_server_gets_one_push_per_pass() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    server.lock().unwrap().put(moved_under(ID)).unwrap();
    server.lock().unwrap().liar = Some(moved_under(ID));
    rename(&db, "Своё").await;
    let before = server.lock().unwrap().pushes;
    pass(&db, &api, KEY).await;
    assert_eq!(server.lock().unwrap().pushes - before, 1);

    refused::overwrite_refused(&db, "groups", ID).await.unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(server.lock().unwrap().pushes - before, 2, "не по кругу");
    assert_eq!(names(&db).await, ["Своё"]);
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].can_overwrite);
}

/// Откат (версия сервера ниже нашей) не лечится: об этом сказано в строке.
#[tokio::test]
async fn a_lower_server_version_says_to_recreate_the_record() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 1, "Старое"))
        .unwrap();
    rename(&db, "Своё").await;
    pass(&db, &api, KEY).await;

    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].code, "errors.syncRecordRollback");
    assert_eq!(list[0].remedy, Some("recreate"));
    assert!(!list[0].can_overwrite, "ниже нашей — не перезаписать");
    assert_eq!(server.lock().unwrap().pushes, 1, "поверх не отправлялось");
}

/// v1 после v2 — только по согласию; согласие отправляет своё поверх.
#[tokio::test]
async fn an_old_version_edit_is_overwritten_only_when_the_person_agrees() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    server
        .lock()
        .unwrap()
        .put(from_old(ID, 1, "Со старой"))
        .unwrap();
    pass(&db, &api, KEY).await;
    pass(&db, &api, KEY).await;
    let edits = old_version_edits(&db).await.unwrap();
    assert_eq!(edits.len(), 1);
    assert!(edits[0].can_overwrite);
    assert_eq!(
        server.lock().unwrap().pushes,
        0,
        "без согласия ничего не уходит"
    );

    overwrite_old_version(&db, "groups", ID).await.unwrap();
    assert!(old_version_edits(&db).await.unwrap().is_empty());
    let report = pass(&db, &api, KEY).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);

    let (payload, v2, revision) = server_group(&server).await;
    assert_eq!(payload["name"], "Prod");
    assert!(v2);
    assert_eq!(revision, 3);
    assert_eq!(names(&db).await, ["Prod"]);
}

async fn add_second_group(db: &SqlitePool) {
    sqlx::query("INSERT INTO groups (name, sort_order, sync_id) VALUES ('Второй', 1, ?1)")
        .bind(OTHER)
        .execute(db)
        .await
        .unwrap();
    crate::sync::mark_synced(db, "groups", OTHER, 1)
        .await
        .unwrap();
}

fn conflict_reply(id: &str, server: &WireRecord) -> serde_json::Value {
    serde_json::json!({
        "cursor": 9, "accepted": [],
        "conflicts": [{ "id": id, "serverRevision": server.revision, "server": server }],
    })
}

/// Конфликт не по отправленной записи ничего не меняет на устройстве:
/// ни надгробие, ни старый честный блоб (Б1).
#[tokio::test]
async fn a_conflict_for_a_record_we_did_not_send_changes_nothing() {
    for forged in ["tombstone", "old-blob"] {
        let (server, api) = start().await;
        let db = device_with_group(3).await;
        add_second_group(&db).await;
        rename(&db, "Своё").await;

        // Отправляем только ID; «конфликт» приходит по OTHER, которого в пачке нет.
        let mut record = from_new(OTHER, 1, "Второй");
        match forged {
            "tombstone" => {
                record.deleted = true;
                record.blob = None;
                record.revision = 5;
            }
            _ => record.revision = 5,
        }
        server.lock().unwrap().forged_reply = Some(conflict_reply(OTHER, &record));
        let report = pass(&db, &api, KEY).await;

        assert_eq!(names(&db).await, ["Второй", "Своё"], "{forged}");
        assert!(report.failed.iter().any(|f| f.contains("ответ сервера")));
        let list = refused::list(&db).await.unwrap();
        assert_eq!(list.len(), 1, "{forged}");
        assert_eq!(list[0].code, "errors.syncRecordTampered");
        assert_eq!(list[0].sync_id, OTHER);
        let dirty = crate::sync::is_dirty(&db, "groups", ID).await.unwrap();
        assert!(dirty, "своя правка осталась к отправке");
    }
}

/// Конфликт по отправленной записи, но с чужим id внутри, тоже отвергается.
#[tokio::test]
async fn a_conflict_that_carries_another_record_is_refused() {
    let (server, api) = start().await;
    let db = device_with_group(3).await;
    add_second_group(&db).await;
    rename(&db, "Своё").await;
    let mut tombstone = from_new(OTHER, 1, "Второй");
    tombstone.deleted = true;
    tombstone.blob = None;
    tombstone.revision = 5;
    server.lock().unwrap().forged_reply = Some(conflict_reply(ID, &tombstone));
    pass(&db, &api, KEY).await;

    assert_eq!(names(&db).await, ["Второй", "Своё"]);
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].sync_id, ID);
}

/// «Принято, версия 2» на запись с версией 10 — отказ, запись остаётся к отправке.
#[tokio::test]
async fn an_understated_accepted_revision_is_refused() {
    let (server, api) = start().await;
    let db = device_with_group(10).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [{ "id": ID, "revision": 2 }], "conflicts": [],
    }));
    let report = pass(&db, &api, KEY).await;

    assert_eq!(report.sent, 0);
    assert!(crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
    let revision = crate::sync::local_revision(&db, "groups", ID)
        .await
        .unwrap();
    assert_eq!(revision, Some(10), "заниженная версия не записана");
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].code, "errors.syncRecordRollback");
    assert_eq!(list[0].remedy, None);
}

/// Принято то, чего не отправляли, — отказ.
#[tokio::test]
async fn an_accepted_record_we_did_not_send_is_refused() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    add_second_group(&db).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [{ "id": OTHER, "revision": 2 }], "conflicts": [],
    }));
    let report = pass(&db, &api, KEY).await;
    assert_eq!(report.sent, 0);
    assert!(crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
}

/// Тот же отпечаток снова — строка о чужом отпечатке уходит сама.
#[tokio::test]
async fn a_host_key_mismatch_goes_away_when_the_fingerprints_agree() {
    let (server, api) = start().await;
    let db = device().await;
    local_known_host(&db, "SHA256:aaa").await;
    server
        .lock()
        .unwrap()
        .put(known(ID, 1, "srv.example", "SHA256:bbb"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(refusals(&db).await.len(), 1);

    server
        .lock()
        .unwrap()
        .put(known(ID, 1, "srv.example", "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert!(refusals(&db).await.is_empty(), "{:?}", refusals(&db).await);
}

/// Испорченный список не роняет проход и статус.
#[tokio::test]
async fn a_damaged_list_is_treated_as_empty() {
    let (_server, api) = start().await;
    let db = device().await;
    for key in [
        refused::REFUSED_RECORDS,
        refused::UNKNOWN_KIND,
        OLD_VERSION_EDITS,
    ] {
        put_setting(&db, key, "это не json").await.unwrap();
    }
    assert!(refused::list(&db).await.unwrap().is_empty());
    assert_eq!(refused::unknown_kind_count(&db).await.unwrap(), 0);
    assert!(old_version_edits(&db).await.unwrap().is_empty());
    pass(&db, &api, KEY).await;
}

#[test]
fn foreign_text_is_kept_out_of_the_log() {
    assert_eq!(refused::safe_kind("group"), "group");
    assert_eq!(refused::safe_kind("port_forward"), "port_forward");
    assert_eq!(
        refused::safe_kind("x\n\u{1b}[31mкрасный"),
        "неизвестный вид"
    );
    assert_eq!(refused::safe_kind(""), "неизвестный вид");
    assert_eq!(refused::safe_kind(&"a".repeat(40)), "неизвестный вид");
}

/// Общий `sync_id`: здешний отпечаток синхронизация не меняет никогда.
#[tokio::test]
async fn a_shared_sync_id_never_replaces_our_fingerprint() {
    let (server, api) = start().await;
    let db = device().await;
    sqlx::query(
        "INSERT INTO known_hosts (hostname, key_type, fingerprint, sync_id) \
         VALUES ('srv.example', 'ssh-ed25519', 'SHA256:aaa', ?1)",
    )
    .bind(ID)
    .execute(&db)
    .await
    .unwrap();
    crate::sync::mark_synced(&db, "known_hosts", ID, 1)
        .await
        .unwrap();
    server
        .lock()
        .unwrap()
        .put(known(ID, 1, "srv.example", "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert!(refusals(&db).await.is_empty());

    // Другой отпечаток под тем же `sync_id`.
    server
        .lock()
        .unwrap()
        .put(known(ID, 1, "srv.example", "SHA256:bbb"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(
        refusals(&db).await,
        [(
            "errors.syncHostKeyMismatch".to_string(),
            "srv.example".to_string(),
            Direction::In
        )]
    );
    let kept: String = sqlx::query_scalar("SELECT fingerprint FROM known_hosts")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(kept, "SHA256:aaa");

    // Под тем же `sync_id` назван другой сервер — тоже не применяется.
    server
        .lock()
        .unwrap()
        .put(known(ID, 2, "evil.example", "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY).await;
    let host: String = sqlx::query_scalar("SELECT hostname FROM known_hosts")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(host, "srv.example");

    // Тот же отпечаток снова: строка уходит, версия принята.
    server
        .lock()
        .unwrap()
        .put(known(ID, 3, "srv.example", "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert!(refusals(&db).await.is_empty(), "{:?}", refusals(&db).await);
    let revision = crate::sync::local_revision(&db, "known_hosts", ID)
        .await
        .unwrap();
    assert_eq!(revision, Some(4));
}

/// Надгробие отпечатка ничего не удаляет: убрать его может только человек.
#[tokio::test]
async fn a_tombstone_never_removes_a_known_fingerprint() {
    let (server, api) = start().await;
    let db = device().await;
    sqlx::query(
        "INSERT INTO known_hosts (hostname, key_type, fingerprint, sync_id) \
         VALUES ('srv.example', 'ssh-ed25519', 'SHA256:aaa', ?1)",
    )
    .bind(ID)
    .execute(&db)
    .await
    .unwrap();
    crate::sync::mark_synced(&db, "known_hosts", ID, 1)
        .await
        .unwrap();
    server
        .lock()
        .unwrap()
        .put(known(ID, 1, "srv.example", "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY).await;

    let mut gone = known(ID, 1, "srv.example", "SHA256:aaa");
    gone.blob = None;
    gone.deleted = true;
    server.lock().unwrap().put(gone).unwrap();
    let report = pass(&db, &api, KEY).await;

    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM known_hosts")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(left, 1, "отпечаток остался");
    assert_eq!(report.held_deletes, 0);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
}

/// Сервер отвечает конфликтом-надгробием на каждую отправку — круг не вечный.
#[tokio::test]
async fn a_server_that_answers_every_push_with_a_tombstone_gets_few_pushes() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().tombstone_conflicts = true;
    let report = pass(&db, &api, KEY).await;

    let pushes = server.lock().unwrap().pushes;
    assert!(pushes <= 3, "отправок: {pushes}");
    assert_eq!(names(&db).await, ["Своё"], "лишних копий нет");
    assert_eq!(report.conflicts, 1);
    assert!(refusals(&db)
        .await
        .iter()
        .any(|r| r.0 == "errors.syncRecordTampered"));
}

/// Получение тоже ограничено числом страниц.
#[tokio::test]
async fn an_endless_feed_is_cut_off() {
    let (server, api) = start().await;
    let db = device().await;
    server.lock().unwrap().endless = true;
    let report = pass(&db, &api, KEY).await;
    assert_eq!(server.lock().unwrap().asked_since.len(), MAX_PULL_PAGES);
    assert!(report.failed.iter().any(|f| f.contains("предел")));
    assert!(report.limit_hit, "расписание считает это неудачей");
}

#[test]
fn a_cancelled_pass_notices_the_logout() {
    let now = CANCEL_EPOCH.load(std::sync::atomic::Ordering::SeqCst);
    assert!(check_not_cancelled(now).is_ok());
    assert!(check_not_cancelled(now.wrapping_add(1)).is_err());
}

/// Повтор конфликта по одной записи в одном ответе отсекается.
#[tokio::test]
async fn a_repeated_conflict_in_one_reply_is_refused() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    rename(&db, "Своё").await;
    // В пачке две записи: ответ из двух пунктов не длиннее пачки (иначе его
    // отвергает проверка длины раньше), но пункт про одну запись повторён.
    add_second_group(&db).await;
    sqlx::query("UPDATE groups SET name = 'Другое' WHERE sync_id = ?1")
        .bind(OTHER)
        .execute(&db)
        .await
        .unwrap();
    let mut gone = from_new(ID, 1, "Prod");
    gone.blob = None;
    gone.deleted = true;
    gone.revision = 2;
    let one = serde_json::json!({ "id": ID, "serverRevision": 2, "server": gone });
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [one.clone(), one],
    }));
    let report = pass(&db, &api, KEY).await;
    assert_eq!(report.conflicts, 1);
    assert!(report.failed.iter().any(|f| f.contains("ответ сервера")));
}

/// Версии вне 1..2^53 не принимаются; сложение не переполняется.
#[test]
fn revisions_outside_the_range_are_refused() {
    assert!(revision_ok(1));
    assert!(revision_ok(1 << 53));
    assert!(!revision_ok(0));
    assert!(!revision_ok(-1));
    assert!(!revision_ok((1 << 53) + 1));
    assert!(!revision_ok(i64::MAX));
    let payload = serde_json::json!({ crate::sync::REV_FIELD: i64::MAX });
    assert!(crate::sync::check_bound_revision(&payload, 1).is_err());
}

/// Сервер принял давнюю запись как новую («1») — не подозрение, а своё сообщение.
#[tokio::test]
async fn a_record_the_server_forgot_gets_its_own_message() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [{ "id": ID, "revision": 1 }], "conflicts": [],
    }));
    pass(&db, &api, KEY).await;

    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].code, "errors.syncRecordUnknownToServer");
    assert_eq!(list[0].direction, Direction::Out);
    assert_eq!(list[0].remedy, Some("recreate"));
    assert_eq!(refused::alerts(&db).await.unwrap(), 0, "не подозрение");
    assert!(crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
}

fn delete_group(id: &str) -> String {
    format!("DELETE FROM groups WHERE sync_id = '{id}'")
}

/// Честное удаление синхронизированной записи принято с первого раза.
#[tokio::test]
async fn an_honest_deletion_is_accepted_at_once() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    sqlx::query(&delete_group(ID)).execute(&db).await.unwrap();
    let report = pass(&db, &api, KEY).await;

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.sent, 1);
    assert!(refusals(&db).await.is_empty());
    assert_eq!(refused::alerts(&db).await.unwrap(), 0);
    assert!(!crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
    let revision = crate::sync::local_revision(&db, "groups", ID)
        .await
        .unwrap();
    assert_eq!(revision, Some(2));
}

/// То же для записи, созданной и удалённой до первой отправки.
#[tokio::test]
async fn a_record_created_and_deleted_before_the_first_send_is_fine() {
    let (_server, api) = start().await;
    let db = device().await;
    sqlx::query("INSERT INTO groups (name, sort_order, sync_id) VALUES ('Prod', 0, ?1)")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(&delete_group(ID)).execute(&db).await.unwrap();
    let report = pass(&db, &api, KEY).await;

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(refusals(&db).await.is_empty());
    assert!(!crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
}

/// Сервер ответил на удаление «1», потом прислал старую версию — запись не
/// возвращается, а известная версия не опускается.
#[tokio::test]
async fn a_low_answer_to_a_deletion_does_not_bring_the_record_back() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    sqlx::query(&delete_group(ID)).execute(&db).await.unwrap();
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [{ "id": ID, "revision": 1 }], "conflicts": [],
    }));
    pass(&db, &api, KEY).await;
    let revision = crate::sync::local_revision(&db, "groups", ID)
        .await
        .unwrap();
    assert_eq!(revision, Some(5), "известная версия не понижена");
    assert!(refusals(&db).await.is_empty());

    server
        .lock()
        .unwrap()
        .put(from_new(ID, 1, "Старое"))
        .unwrap();
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 1, "Старое-2"))
        .unwrap();
    let report = pass(&db, &api, KEY).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(names(&db).await.is_empty(), "запись не вернулась");
    assert!(refusals(&db).await.is_empty());
}

/// Сервер сказал «не знаю эту запись» отдельным полем: строка остаётся до
/// человека, запись — к отправке, круга нет.
#[tokio::test]
async fn an_unknown_record_stays_listed_and_pending_without_looping() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [], "unknown": [{ "id": ID }],
    }));
    let report = pass(&db, &api, KEY).await;

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(server.lock().unwrap().pushes, 1, "без повторной отправки");
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].code, "errors.syncRecordUnknownToServer");
    assert_eq!(list[0].remedy, Some("recreate"));
    assert_eq!(refused::alerts(&db).await.unwrap(), 0);
    assert!(
        crate::sync::is_dirty(&db, "groups", ID).await.unwrap(),
        "к отправке"
    );
    assert_eq!(
        crate::sync::local_revision(&db, "groups", ID)
            .await
            .unwrap(),
        // Правка версию не прибавляет (её даёт только сервер): осталась 5.
        Some(5),
        "версия не понижена"
    );
}

/// Сервер называет неизвестной запись, которой мы не отправляли, — подмена.
#[tokio::test]
async fn an_unknown_answer_about_a_record_not_sent_is_refused() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [],
        "unknown": [{ "id": "99999999-9999-4999-8999-999999999999" }],
    }));
    let report = pass(&db, &api, KEY).await;
    assert!(report.failed.iter().any(|f| f.contains("ответ сервера")));
}

/// «Завести заново»: новый id и версия 1, ссылающиеся записи перепривязаны и
/// помечены к отправке, строка отказа снята, надгробия старому id нет.
#[tokio::test]
async fn recreating_an_unknown_record_rebinds_whoever_points_at_it() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    let host_id = "33333333-3333-4333-8333-333333333333";
    sqlx::query(
        "INSERT INTO hosts (name, hostname, port, username, auth_method, group_id, sync_id) \
         VALUES ('h', 'h.example', 22, 'u', 'agent', \
                 (SELECT id FROM groups WHERE sync_id = ?1), ?2)",
    )
    .bind(ID)
    .bind(host_id)
    .execute(&db)
    .await
    .unwrap();
    crate::sync::mark_synced(&db, "hosts", host_id, 3)
        .await
        .unwrap();
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [], "unknown": [{ "id": ID }],
    }));
    pass(&db, &api, KEY).await;

    let new_id = refused::recreate(&db, "groups", ID).await.unwrap();
    assert_ne!(new_id, ID);
    assert!(refused::list(&db).await.unwrap().is_empty());
    assert_eq!(names(&db).await, ["Своё"], "запись одна и на месте");
    assert_eq!(
        crate::sync::local_revision(&db, "groups", new_id.as_str())
            .await
            .unwrap(),
        Some(1)
    );
    assert!(crate::sync::is_dirty(&db, "groups", &new_id).await.unwrap());
    // Строка прежнего id осталась закрытой (С2), версия прежняя.
    assert_eq!(
        crate::sync::local_revision(&db, "groups", ID)
            .await
            .unwrap(),
        Some(5)
    );
    // Хост указывает на ту же группу, но к отправке: в блобе будет новый id.
    assert!(crate::sync::is_dirty(&db, "hosts", host_id).await.unwrap());
    let group_of_host: String = sqlx::query_scalar(
        "SELECT g.sync_id FROM hosts h JOIN groups g ON g.id = h.group_id WHERE h.sync_id = ?1",
    )
    .bind(host_id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(group_of_host, new_id);
    // Прежняя строка журнала осталась закрытой (защита от отката): удалена,
    // не к отправке, версия прежняя. Копии у сервера нет — надгробия нет.
    let closed: (i64, i64, i64) = sqlx::query_as(
        "SELECT deleted, dirty, revision FROM sync_journal WHERE kind = 'groups' AND sync_id = ?1",
    )
    .bind(ID)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(closed, (1, 0, 5));
}

/// Без отказа «сервер не знает запись» заново не заводим.
#[tokio::test]
async fn recreate_needs_the_unknown_to_server_row() {
    let db = device_with_group(5).await;
    assert!(refused::recreate(&db, "groups", ID).await.is_err());
}

const SRV: &str = "srv.example:22";
const OTHER_ID: &str = "44444444-4444-4444-8444-444444444444";

async fn accept_key(db: &SqlitePool, fingerprint: &str) {
    crate::known_hosts::accept(db, SRV, "ssh-ed25519", fingerprint)
        .await
        .unwrap();
}

async fn key_count(db: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM known_hosts")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn remove_all_keys_one_by_one(db: &SqlitePool) {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM known_hosts")
        .fetch_all(db)
        .await
        .unwrap();
    for id in ids {
        crate::known_hosts::remove(db, id).await.unwrap();
    }
}

/// Убрал ключ — тот же, пришедший под другим sync_id, не возвращается.
#[tokio::test]
async fn a_forgotten_key_does_not_come_back_from_the_server() {
    let (server, api) = start().await;
    let db = device().await;
    accept_key(&db, "SHA256:aaa").await;
    remove_all_keys_one_by_one(&db).await;
    server
        .lock()
        .unwrap()
        .put(known(OTHER_ID, 1, SRV, "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY).await;

    assert_eq!(key_count(&db).await, 0);
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].code, "errors.syncHostKeyForgotten");
    assert_eq!(list[0].name, SRV);
    assert_eq!(
        refused::alerts(&db).await.unwrap(),
        0,
        "это не подозрение на подмену"
    );
}

/// Другой отпечаток того же сервера добавляется как раньше.
#[tokio::test]
async fn another_fingerprint_of_a_forgotten_server_is_added() {
    let (server, api) = start().await;
    let db = device().await;
    accept_key(&db, "SHA256:aaa").await;
    remove_all_keys_one_by_one(&db).await;
    server
        .lock()
        .unwrap()
        .put(known(OTHER_ID, 1, SRV, "SHA256:bbb"))
        .unwrap();
    pass(&db, &api, KEY).await;

    assert_eq!(key_count(&db).await, 1);
    assert!(refused::list(&db).await.unwrap().is_empty());
}

/// Убрал и снова принял — пометки нет, отказ снят.
#[tokio::test]
async fn accepting_again_clears_the_mark_and_the_refusal() {
    let (server, api) = start().await;
    let db = device().await;
    accept_key(&db, "SHA256:aaa").await;
    remove_all_keys_one_by_one(&db).await;
    server
        .lock()
        .unwrap()
        .put(known(OTHER_ID, 1, SRV, "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(refused::list(&db).await.unwrap().len(), 1);

    accept_key(&db, "SHA256:aaa").await;
    assert!(
        !crate::known_hosts::is_forgotten(&db, SRV, "ssh-ed25519", "SHA256:aaa")
            .await
            .unwrap()
    );
    assert!(refused::list(&db).await.unwrap().is_empty());
}

/// «Очистить всё» и полное получение — ни один ключ не вернулся.
#[tokio::test]
async fn clearing_all_keys_survives_a_full_pull() {
    let (server, api) = start().await;
    let db = device().await;
    accept_key(&db, "SHA256:aaa").await;
    crate::known_hosts::accept(&db, "b.example:22", "ssh-ed25519", "SHA256:bbb")
        .await
        .unwrap();
    crate::known_hosts::clear(&db).await.unwrap();
    server
        .lock()
        .unwrap()
        .put(known(OTHER_ID, 1, SRV, "SHA256:aaa"))
        .unwrap();
    server
        .lock()
        .unwrap()
        .put(known(
            "55555555-5555-4555-8555-555555555555",
            1,
            "b.example:22",
            "SHA256:bbb",
        ))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(key_count(&db).await, 0);
}

/// Заменил в «ключ изменился», удалил новый — прежний не вернулся.
#[tokio::test]
async fn a_key_replaced_by_the_human_stays_gone() {
    let (server, api) = start().await;
    let db = device().await;
    accept_key(&db, "SHA256:old").await;
    accept_key(&db, "SHA256:new").await;
    remove_all_keys_one_by_one(&db).await;
    server
        .lock()
        .unwrap()
        .put(known(OTHER_ID, 1, SRV, "SHA256:old"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(key_count(&db).await, 0);
}

/// Список переживает смену аккаунта и первый вход.
#[tokio::test]
async fn the_forgotten_list_survives_an_account_change() {
    const KEY_2: [u8; 32] = [4u8; 32];
    let (server, api) = start().await;
    let db = device().await;
    accept_key(&db, "SHA256:aaa").await;
    remove_all_keys_one_by_one(&db).await;
    pass(&db, &api, KEY).await;
    server
        .lock()
        .unwrap()
        .put(known(OTHER_ID, 1, SRV, "SHA256:aaa"))
        .unwrap();
    pass(&db, &api, KEY_2).await;
    assert_eq!(key_count(&db).await, 0);
}

// ─────────────────────────────────────────────────────────────────────────
// Ревью cyber: С1, С2, С5, М1, М2, М4, М7
// ─────────────────────────────────────────────────────────────────────────

const HOST_ID: &str = "55555555-5555-4555-8555-555555555555";

/// Хост с другого устройства, привязанный к группе `group`.
fn host_from_other_device(id: &str, base: i64, group: &str) -> WireRecord {
    let value = serde_json::json!({
        "name": "h", "hostname": "h.example", "port": 22, "username": "u",
        "authMethod": "agent", "groupSyncId": group,
        crate::sync::REV_FIELD: base,
    });
    let aad = crate::sync::record_aad("hosts", id);
    let mut record = wire(
        id,
        base,
        crate::sync::keys::seal_for_wire_with_aad(&KEY, &serde_json::to_vec(&value).unwrap(), &aad)
            .unwrap(),
    );
    record.kind = "host".into();
    record
}

async fn host_group(db: &SqlitePool) -> Option<String> {
    sqlx::query_scalar(
        "SELECT g.sync_id FROM hosts h LEFT JOIN groups g ON g.id = h.group_id \
         WHERE h.sync_id = ?1",
    )
    .bind(HOST_ID)
    .fetch_one(db)
    .await
    .unwrap()
}

/// С1: хост приехал раньше своей группы — ссылка проставляется, когда группа приедет.
#[tokio::test]
async fn a_host_that_arrives_before_its_group_is_bound_when_the_group_comes() {
    let (server, api) = start().await;
    {
        let mut server = server.lock().unwrap();
        server.put(host_from_other_device(HOST_ID, 1, ID)).unwrap();
        server.put(from_new(ID, 1, "Prod")).unwrap();
    }
    let db = device().await;
    pass(&db, &api, KEY).await;
    assert_eq!(host_group(&db).await.as_deref(), Some(ID));
    assert!(
        !crate::sync::is_dirty(&db, "hosts", HOST_ID).await.unwrap(),
        "привязка с сервера — не правка человека"
    );
}

/// С1: очередь отправляет предков раньше потомков, даже если потомок правился раньше.
#[tokio::test]
async fn the_queue_sends_groups_before_hosts() {
    let db = device_with_group(0).await;
    sqlx::query(
        "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
         VALUES ('h', 'h.example', 22, 'u', 'agent', ?1)",
    )
    .bind(HOST_ID)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("UPDATE sync_journal SET dirty = 1, updated_at = '2020-01-01 00:00:00' WHERE kind = 'hosts'")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("UPDATE sync_journal SET dirty = 1, updated_at = '2021-01-01 00:00:00' WHERE kind = 'groups'")
        .execute(&db)
        .await
        .unwrap();
    let kinds: Vec<String> = crate::sync::pending(&db, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(kinds, ["groups", "hosts"]);
}

/// С2 + М4: запись, неизвестная серверу, не в очереди; «заново» с копией у сервера
/// отправляет надгробие прежнему id.
#[tokio::test]
async fn an_unknown_record_is_parked_and_recreate_tombstones_a_server_copy() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [{ "id": ID, "revision": 1 }], "conflicts": [],
    }));
    pass(&db, &api, KEY).await;

    assert!(crate::sync::pending(&db, 10).await.unwrap().is_empty());
    assert_eq!(crate::sync::health(&db).await.unwrap().pending, 0);

    let new_id = refused::recreate(&db, "groups", ID).await.unwrap();
    let closed: (i64, i64, i64) = sqlx::query_as(
        "SELECT deleted, dirty, revision FROM sync_journal WHERE kind = 'groups' AND sync_id = ?1",
    )
    .bind(ID)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(
        closed,
        (1, 1, 5),
        "копия у сервера есть: надгробие к отправке"
    );
    assert!(crate::sync::is_dirty(&db, "groups", &new_id).await.unwrap());
}

/// С5: ключ другого типа для сервера, у которого здесь уже есть принятый, не вставляется.
#[tokio::test]
async fn a_key_of_another_type_for_a_known_server_is_not_inserted() {
    let (server, api) = start().await;
    let db = device().await;
    accept_key(&db, "SHA256:aaa").await;
    let value = serde_json::json!({
        "hostname": SRV, "keyType": "ecdsa-sha2-nistp256", "fingerprint": "SHA256:zzz",
        crate::sync::REV_FIELD: 1,
    });
    let aad = crate::sync::record_aad("known_hosts", OTHER_ID);
    let mut record = wire(
        OTHER_ID,
        1,
        crate::sync::keys::seal_for_wire_with_aad(&KEY, &serde_json::to_vec(&value).unwrap(), &aad)
            .unwrap(),
    );
    record.kind = "known_host".into();
    server.lock().unwrap().put(record).unwrap();
    pass(&db, &api, KEY).await;

    assert_eq!(key_count(&db).await, 1);
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].code, "errors.syncHostKeyMismatch");
}

fn tampered() -> anyhow::Error {
    anyhow::anyhow!("x").context(refused::Refusal::Tampered)
}

fn id_number(n: usize) -> String {
    format!("{n:08}-0000-4000-8000-000000000000")
}

/// М1: отказы «ключ убран» не вытесняют настоящие тревоги из предела списка.
#[tokio::test]
async fn forgotten_key_refusals_do_not_push_real_alerts_out() {
    let db = device().await;
    for n in 0..200 {
        refused::note(&db, "groups", &id_number(n), Direction::In, &tampered())
            .await
            .unwrap();
    }
    for n in 200..230 {
        let e = anyhow::anyhow!("x").context(refused::Refusal::HostKeyForgotten(
            format!("h{n}"),
            format!("hash{n}"),
        ));
        refused::note(&db, "known_hosts", &id_number(n), Direction::In, &e)
            .await
            .unwrap();
    }
    assert_eq!(refused::alerts(&db).await.unwrap(), 200);
}

/// М2: человек снова принял один ключ сервера — отказ по другому ключу остаётся.
#[tokio::test]
async fn accepting_one_key_clears_only_its_own_forgotten_refusal() {
    let db = device().await;
    for (n, fp) in [(1usize, "SHA256:a"), (2, "SHA256:b")] {
        let e = anyhow::anyhow!("x").context(refused::Refusal::HostKeyForgotten(
            SRV.to_string(),
            crate::known_hosts::triple_hash(SRV, "ssh-ed25519", fp),
        ));
        refused::note(&db, "known_hosts", &id_number(n), Direction::In, &e)
            .await
            .unwrap();
    }
    crate::known_hosts::accept(&db, SRV, "ssh-ed25519", "SHA256:a")
        .await
        .unwrap();
    let left = refused::list(&db).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].sync_id, id_number(2));
}

/// М7: ответ длиннее пачки — подмена, ничего не принимается.
#[tokio::test]
async fn a_reply_longer_than_the_batch_is_refused() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1,
        "accepted": [{ "id": ID, "revision": 6 }, { "id": OTHER, "revision": 1 }],
        "conflicts": [],
    }));
    let result = run(&db, &crate::sync::RecordKeys::only(KEY), &api, "access").await;
    assert!(result.is_err() || !result.unwrap().failed.is_empty());
    assert!(crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
}

/// М7: страница получения больше запрошенной — подмена.
#[tokio::test]
async fn a_page_longer_than_asked_is_refused() {
    let (server, api) = start().await;
    for n in 0..501 {
        server
            .lock()
            .unwrap()
            .put(wire(&id_number(n), 1, "AAAA".into()))
            .unwrap();
    }
    let db = device().await;
    let result = run(&db, &crate::sync::RecordKeys::only(KEY), &api, "access").await;
    // Проход упал целиком: ничего не принято, курсор не сдвинут.
    if let Ok(report) = result {
        assert_eq!(report.received, 0);
        assert_eq!(report.cursor, 0);
        assert!(!report.failed.is_empty());
    }
    assert_eq!(names(&db).await.len(), 0);
}

/// Н1: «Закрыть» список не прячет отложенную запись: строка строится из журнала.
#[tokio::test]
async fn closing_the_list_keeps_a_parked_record_visible() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [], "unknown": [{ "id": ID }],
    }));
    pass(&db, &api, KEY).await;
    assert_eq!(refused::list(&db).await.unwrap().len(), 1);

    refused::forget(&db).await.unwrap();
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1, "отложенная запись остаётся на виду");
    assert_eq!(list[0].code, "errors.syncRecordUnknownToServer");
    assert_eq!(list[0].remedy, Some("recreate"));

    // «Завести заново» работает и после «Закрыть».
    let new_id = refused::recreate(&db, "groups", ID).await.unwrap();
    assert_ne!(new_id, ID);
    assert!(refused::list(&db).await.unwrap().is_empty());
}

/// Н2: удаление отложенной записи уходит надгробием, очередь её видит.
#[tokio::test]
async fn deleting_a_parked_record_is_still_queued() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [], "unknown": [{ "id": ID }],
    }));
    pass(&db, &api, KEY).await;
    assert!(crate::sync::pending(&db, 10).await.unwrap().is_empty());

    sqlx::query("DELETE FROM groups WHERE sync_id = ?1")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();
    let queue = crate::sync::pending(&db, 10).await.unwrap();
    assert_eq!(queue.len(), 1);
    assert!(queue[0].deleted);
    assert_eq!(crate::sync::health(&db).await.unwrap().pending, 1);
}

/// Н3: заново заведённая группа уходит раньше своей подгруппы.
#[tokio::test]
async fn a_recreated_group_is_sent_before_its_subgroup() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    add_second_group(&db).await;
    sqlx::query(
        "UPDATE groups SET parent_id = (SELECT id FROM groups WHERE sync_id = ?1) WHERE sync_id = ?2",
    )
    .bind(ID)
    .bind(OTHER)
    .execute(&db)
    .await
    .unwrap();
    crate::sync::mark_synced(&db, "groups", OTHER, 1)
        .await
        .unwrap();
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [], "unknown": [{ "id": ID }],
    }));
    pass(&db, &api, KEY).await;

    let new_id = refused::recreate(&db, "groups", ID).await.unwrap();
    let queue = crate::sync::pending(&db, 10).await.unwrap();
    let at = |id: &str| queue.iter().position(|r| r.sync_id == id);
    assert!(at(&new_id).unwrap() < at(OTHER).unwrap());
}

fn sealed(table: &str, wire_kind: &str, id: &str, value: serde_json::Value) -> WireRecord {
    let mut value = value;
    value[crate::sync::REV_FIELD] = 1.into();
    let aad = crate::sync::record_aad(table, id);
    let mut record = wire(
        id,
        1,
        crate::sync::keys::seal_for_wire_with_aad(&KEY, &serde_json::to_vec(&value).unwrap(), &aad)
            .unwrap(),
    );
    record.kind = wire_kind.into();
    record
}

/// м7: прежний id заново заведённой записи с версией не выше закрытой не возвращается.
#[tokio::test]
async fn the_previous_id_does_not_come_back_after_recreate() {
    let (server, api) = start().await;
    let db = device_with_group(5).await;
    rename(&db, "Своё").await;
    server.lock().unwrap().forged_reply = Some(serde_json::json!({
        "cursor": 1, "accepted": [], "conflicts": [], "unknown": [{ "id": ID }],
    }));
    pass(&db, &api, KEY).await;
    refused::recreate(&db, "groups", ID).await.unwrap();

    server.lock().unwrap().forged_reply = None;
    server
        .lock()
        .unwrap()
        .put(from_new(ID, 5, "Старое"))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(names(&db).await, ["Своё"], "прежняя запись не вернулась");
}

/// м7: проброс, пришедший раньше своего хоста, применяется, когда хост приехал.
#[tokio::test]
async fn a_port_forward_that_arrives_before_its_host_is_applied_later() {
    let (server, api) = start().await;
    let db = device().await;
    let host = "55555555-5555-4555-8555-555555555555";
    let forward = "66666666-6666-4666-8666-666666666666";
    {
        let mut s = server.lock().unwrap();
        s.put(sealed(
            "port_forwards",
            "port_forward",
            forward,
            serde_json::json!({
                "hostSyncId": host, "kind": "local", "label": "db",
                "localHost": "127.0.0.1", "localPort": 5432,
                "remoteHost": "127.0.0.1", "remotePort": 5432, "autoStart": false,
            }),
        ))
        .unwrap();
        s.put(sealed(
            "hosts",
            "host",
            host,
            serde_json::json!({
                "name": "h", "hostname": "h.example", "port": 22, "username": "u",
                "authMethod": "agent",
            }),
        ))
        .unwrap();
    }
    pass(&db, &api, KEY).await;

    let forwards: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM port_forwards")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(forwards, 1, "проброс применён после хоста");
    assert!(
        refused::list(&db).await.unwrap().is_empty(),
        "строка ожидания снята"
    );
}

/// Ключ удалили на другом устройстве, а здесь им пользуется хост. Ключ
/// остаётся под новым именем, и хост уходит на сервер с этим именем: иначе
/// у сервера он так и ссылался бы на удалённый.
#[tokio::test]
async fn a_host_whose_key_was_deleted_elsewhere_is_sent_with_the_kept_key() {
    let (server, api) = start().await;
    let db = device_with_a_host_and_its_key(&server, &api).await;
    server.lock().unwrap().put(key_tombstone()).unwrap();

    let report = pass(&db, &api, KEY).await;

    let kept = key_of_the_host(&db).await.expect("ключ у хоста остался");
    assert_ne!(kept, KEY_ID, "под удалённым именем его больше нет");
    assert_eq!(report.conflicts, 0);
    let s = server.lock().unwrap();
    assert!(s.records.iter().any(|(r, _)| r.id == kept && !r.deleted), "ключ отправлен");
    let (host, _) = s.records.iter().find(|(r, _)| r.id == HOST_ID).unwrap();
    let keys = crate::sync::RecordKeys::only(KEY);
    let (sent, _) = open_blob(&keys, host).expect("хост читается");
    assert_eq!(sent["identitySyncId"], kept.as_str());
}

/// Обычный случай: на том устройстве ключ был у того же хоста, и удаление его
/// отвязало. Обе правки приходят вместе — хост не раздваивается.
#[tokio::test]
async fn a_host_detached_from_the_deleted_key_elsewhere_is_not_duplicated() {
    let (server, api) = start().await;
    let db = device_with_a_host_and_its_key(&server, &api).await;
    {
        let mut s = server.lock().unwrap();
        s.put(key_tombstone()).unwrap();
        // Правка поверх первой версии хоста — её здесь уже приняли.
        s.put(sealed("hosts", "host", HOST_ID, host_payload(None)))
            .unwrap();
    }

    let report = pass(&db, &api, KEY).await;

    assert_eq!(report.conflicts, 0);
    let hosts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hosts")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(hosts, 1);
    assert_eq!(key_of_the_host(&db).await, None, "правка другого устройства принята");
}

const KEY_ID: &str = "77777777-7777-4777-8777-777777777777";

fn host_payload(key: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "name": "web", "hostname": "h.example", "port": 22, "username": "root",
        "identitySyncId": key, "authMethod": "publickey",
    })
}

fn key_tombstone() -> WireRecord {
    WireRecord {
        id: KEY_ID.into(),
        kind: "identity".into(),
        blob: None,
        nonce: None,
        revision: 1,
        deleted: true,
    }
}

async fn device_with_a_host_and_its_key(
    server: &Arc<Mutex<Server>>,
    api: &ApiClient,
) -> SqlitePool {
    let db = device().await;
    {
        let mut s = server.lock().unwrap();
        s.put(sealed(
            "identities",
            "identity",
            KEY_ID,
            serde_json::json!({ "label": "ключ", "kind": "private_key", "keyPath": "/k", "hasPassphrase": false }),
        ))
        .unwrap();
        s.put(sealed("hosts", "host", HOST_ID, host_payload(Some(KEY_ID))))
            .unwrap();
    }
    pass(&db, api, KEY).await;
    assert_eq!(key_of_the_host(&db).await.as_deref(), Some(KEY_ID));
    db
}

async fn key_of_the_host(db: &SqlitePool) -> Option<String> {
    sqlx::query_scalar(
        "SELECT i.sync_id FROM hosts h JOIN identities i ON i.id = h.identity_id \
         WHERE h.sync_id = ?1",
    )
    .bind(HOST_ID)
    .fetch_optional(db)
    .await
    .unwrap()
}

/// М4: приём записей видов «учётка» и «сниппет» (в тестах приёма их не было).
#[tokio::test]
async fn identities_and_snippets_from_the_server_are_applied_and_not_resent() {
    let (server, api) = start().await;
    let db = device().await;
    let identity = "77777777-7777-4777-8777-777777777777";
    let snippet = "88888888-8888-4888-8888-888888888888";
    {
        let mut s = server.lock().unwrap();
        s.put(sealed(
            "identities",
            "identity",
            identity,
            serde_json::json!({ "label": "ключ", "kind": "private_key", "keyPath": "/k", "hasPassphrase": false }),
        ))
        .unwrap();
        s.put(sealed(
            "snippets",
            "snippet",
            snippet,
            serde_json::json!({ "name": "ls", "command": "ls -la", "sortOrder": 1 }),
        ))
        .unwrap();
    }
    pass(&db, &api, KEY).await;

    let label: Option<String> =
        sqlx::query_scalar("SELECT label FROM identities WHERE sync_id = ?1")
            .bind(identity)
            .fetch_optional(&db)
            .await
            .unwrap();
    assert_eq!(label.as_deref(), Some("ключ"));
    let command: Option<String> =
        sqlx::query_scalar("SELECT command FROM snippets WHERE sync_id = ?1")
            .bind(snippet)
            .fetch_optional(&db)
            .await
            .unwrap();
    assert_eq!(command.as_deref(), Some("ls -la"));
    // Применённое с сервера обратно не уходит: отметка снята той же транзакцией.
    let dirty: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sync_journal WHERE sync_id IN (?1, ?2) AND dirty = 1",
    )
    .bind(identity)
    .bind(snippet)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(dirty, 0);
}

/// Ревью 5: пока группа хоста не приехала, правка хоста уносит на сервер
/// ссылку из очереди, а не пустую; приехавшая группа встаёт и при неотправленной правке.
#[tokio::test]
async fn an_edit_before_the_group_arrives_keeps_the_reference() {
    let (server, api) = start().await;
    let db = device().await;
    let host = "55555555-5555-4555-8555-555555555555";
    server
        .lock()
        .unwrap()
        .put(sealed(
            "hosts",
            "host",
            host,
            serde_json::json!({
                "name": "h", "hostname": "h.example", "port": 22, "username": "u",
                "authMethod": "agent", "groupSyncId": ID,
            }),
        ))
        .unwrap();
    pass(&db, &api, KEY).await;

    sqlx::query("UPDATE hosts SET name = 'правка' WHERE sync_id = ?1")
        .bind(host)
        .execute(&db)
        .await
        .unwrap();
    let payload = crate::sync::record_payload(&db, "hosts", host)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(payload["groupSyncId"], ID, "ссылка не стёрта");

    // Группа приехала: ссылка встаёт, хотя у хоста неотправленная правка.
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;
    let group: Option<String> = sqlx::query_scalar(
        "SELECT g.sync_id FROM hosts h JOIN groups g ON g.id = h.group_id WHERE h.sync_id = ?1",
    )
    .bind(host)
    .fetch_optional(&db)
    .await
    .unwrap();
    assert_eq!(group.as_deref(), Some(ID));
}

/// «Закрыть» не стирает строки ожидания: запись ждёт хоста, и вернуть строку было бы нечем.
#[tokio::test]
async fn closing_the_list_keeps_the_waiting_rows() {
    let (server, api) = start().await;
    let db = device().await;
    server
        .lock()
        .unwrap()
        .put(sealed(
            "port_forwards",
            "port_forward",
            "66666666-6666-4666-8666-666666666666",
            serde_json::json!({
                "hostSyncId": "55555555-5555-4555-8555-555555555555", "kind": "local",
                "label": "db", "localHost": "127.0.0.1", "localPort": 5432,
                "remoteHost": "127.0.0.1", "remotePort": 5432, "autoStart": false,
            }),
        ))
        .unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(refused::list(&db).await.unwrap().len(), 1);
    refused::forget(&db).await.unwrap();
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].code, "errors.syncRecordWaiting");
}

const FORWARD_ID: &str = "66666666-6666-4666-8666-666666666666";

fn forward_record() -> WireRecord {
    sealed(
        "port_forwards",
        "port_forward",
        FORWARD_ID,
        serde_json::json!({
            "hostSyncId": HOST_ID, "kind": "local", "label": "база\u{202e}х",
            "localHost": "127.0.0.1", "localPort": 5432,
            "remoteHost": "127.0.0.1", "remotePort": 5432, "autoStart": false,
        }),
    )
}

/// Ревью 6: строка ожидания переживает тот же проход и называется по метке из блоба.
#[tokio::test]
async fn a_waiting_row_survives_its_pass_and_carries_the_label() {
    let (server, api) = start().await;
    let db = device().await;
    server.lock().unwrap().put(forward_record()).unwrap();
    pass(&db, &api, KEY).await;
    let list = refused::list(&db).await.unwrap();
    assert_eq!(list.len(), 1, "строка ожидания не снята проходом");
    assert_eq!(list[0].code, "errors.syncRecordWaiting");
    assert!(list[0].name.starts_with("база"));
    assert!(
        !list[0].name.contains('\u{202e}'),
        "невидимые знаки вычищены"
    );
}

/// Ревью 6: хост удалён надгробием — ждавшее его правило и его строка уходят.
#[tokio::test]
async fn a_tombstone_of_the_host_clears_the_rules_waiting_for_it() {
    let (server, api) = start().await;
    let db = device().await;
    server.lock().unwrap().put(forward_record()).unwrap();
    pass(&db, &api, KEY).await;
    assert_eq!(refused::list(&db).await.unwrap().len(), 1);

    let tombstone = WireRecord {
        id: HOST_ID.into(),
        kind: "host".into(),
        blob: None,
        nonce: None,
        revision: 2,
        deleted: true,
    };
    server.lock().unwrap().put(tombstone).unwrap();
    pass(&db, &api, KEY).await;
    assert!(refused::list(&db).await.unwrap().is_empty());
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sync_deferred_records")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

/// Ревью 6: здешняя правка колонки отменяет догоняющую ссылку на неё.
#[tokio::test]
async fn a_local_edit_of_the_column_drops_its_deferred_reference() {
    let (server, api) = start().await;
    let db = device().await;
    server
        .lock()
        .unwrap()
        .put(sealed(
            "hosts",
            "host",
            HOST_ID,
            serde_json::json!({
                "name": "h", "hostname": "h.example", "port": 22, "username": "u",
                "authMethod": "agent", "groupSyncId": ID,
            }),
        ))
        .unwrap();
    pass(&db, &api, KEY).await;
    add_second_group(&db).await;
    sqlx::query(
        "UPDATE hosts SET group_id = (SELECT id FROM groups WHERE sync_id = ?1) WHERE sync_id = ?2",
    )
    .bind(OTHER)
    .bind(HOST_ID)
    .execute(&db)
    .await
    .unwrap();
    let refs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sync_deferred_refs")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(refs, 0);
}

/// #305: отметка «отправлено» не понижает известную версию. Сервер, назвавший
/// меньшую, не должен позволить потом принять старую запись как новую.
#[tokio::test]
async fn marking_synced_never_lowers_the_known_revision() {
    let db = device_with_group(5).await;
    crate::sync::mark_synced(&db, "groups", ID, 2)
        .await
        .unwrap();
    let revision: i64 = sqlx::query_scalar(
        "SELECT revision FROM sync_journal WHERE kind = 'groups' AND sync_id = ?1",
    )
    .bind(ID)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(revision, 5);
}

/// #302: задержанное удаление можно отменить восстановлением записи.
#[tokio::test]
async fn a_held_deletion_can_be_restored_from_the_local_copy() {
    use crate::sync::engine::{restorable, restore, RestoreError, HELD_LIST};
    let db = device_with_group(1).await;
    // Без записи в списке задержанных восстановить нельзя.
    assert_eq!(
        restore(&db, "groups", ID).await.unwrap(),
        Err(RestoreError::NotRestorable)
    );
    // Сервер называет надгробие версией 4.
    sqlx::query("INSERT INTO settings (key, value) VALUES (?1, ?2)")
        .bind(HELD_LIST)
        .bind(format!(r#"[["groups","{ID}",4],["groups","{OTHER}",2]]"#))
        .execute(&db)
        .await
        .unwrap();
    let list = restorable(&db).await.unwrap();
    assert_eq!(list.len(), 1, "у второй записи копии нет");
    assert_eq!(list[0].name.as_deref(), Some("Prod"));
    assert_eq!(
        restore(&db, "groups", OTHER).await.unwrap(),
        Err(RestoreError::NoLocalCopy)
    );

    restore(&db, "groups", ID).await.unwrap().unwrap();
    let (revision, dirty): (i64, i64) = sqlx::query_as(
        "SELECT revision, dirty FROM sync_journal WHERE kind = 'groups' AND sync_id = ?1",
    )
    .bind(ID)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!((revision, dirty), (4, 1), "версия надгробия, к отправке");
    assert!(restorable(&db).await.unwrap().is_empty());
}

/// Правка, сделанная пока шла отправка, не теряется: «отправлено» снимает
/// отметку только у той версии, которую читала отправка (#315).
#[tokio::test]
async fn an_edit_made_during_a_push_stays_marked_to_send() {
    let db = device_with_group(1).await;
    rename(&db, "Первая").await;
    // Отправка запомнила номер до чтения записи…
    let seen = crate::sync::journal_seq(&db, "groups", ID)
        .await
        .unwrap()
        .unwrap();
    // …человек правит ещё раз, пока идёт запрос…
    rename(&db, "Вторая").await;
    // …и сервер отвечает «принято» на первую.
    crate::sync::mark_synced_at(&db, "groups", ID, 2, Some(seen))
        .await
        .unwrap();

    let (dirty, revision): (i64, i64) =
        sqlx::query_as("SELECT dirty, revision FROM sync_journal WHERE sync_id = ?1")
            .bind(ID)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(dirty, 1, "вторая правка ещё не отправлена");
    assert_eq!(revision, 2, "версия сервера запомнена");

    // Без правки за это время отметка снимается, как раньше.
    let seen = crate::sync::journal_seq(&db, "groups", ID)
        .await
        .unwrap()
        .unwrap();
    crate::sync::mark_synced_at(&db, "groups", ID, 3, Some(seen))
        .await
        .unwrap();
    assert!(!crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
}

/// Удаление во время отправки правки тоже не теряется (#315).
#[tokio::test]
async fn a_deletion_made_during_a_push_stays_marked_to_send() {
    let db = device_with_group(1).await;
    rename(&db, "Первая").await;
    let seen = crate::sync::journal_seq(&db, "groups", ID)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("DELETE FROM groups WHERE sync_id = ?1")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();
    crate::sync::mark_synced_at(&db, "groups", ID, 2, Some(seen))
        .await
        .unwrap();
    let (dirty, deleted): (i64, i64) =
        sqlx::query_as("SELECT dirty, deleted FROM sync_journal WHERE sync_id = ?1")
            .bind(ID)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!((dirty, deleted), (1, 1), "надгробие ещё не отправлено");
}

/// Своё неотправленное удаление и правка с другого устройства (#316): правка
/// важнее, запись возвращается, это считается конфликтом, и в журнале нет
/// строки о «сохранённой копии», которой не существует.
#[tokio::test]
async fn an_unsent_deletion_meets_a_newer_edit_from_another_device() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    {
        let mut server = server.lock().unwrap();
        server.put(from_new(ID, 1, "Prod")).unwrap();
        server.put(from_new(ID, 1, "Другое имя")).unwrap();
    }
    sqlx::query("DELETE FROM groups WHERE sync_id = ?1")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();

    let report = pass(&db, &api, KEY).await;

    assert_eq!(names(&db).await, ["Другое имя"], "чужая правка не потеряна");
    assert_eq!(report.conflicts, 1, "возвращение записи — конфликт");
    let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT dirty, deleted FROM sync_journal")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(rows, [(0, 0)], "ни надгробия, ни лишних строк");
}

/// Одна чужая правка на своё неотправленное удаление (#316, ревью cyber, Б1):
/// удаление не прибавляет версию, и правка не выглядит эхом.
#[tokio::test]
async fn one_foreign_edit_cancels_an_unsent_deletion() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    {
        // Запись у сервера уже была (версия 1, как у нас); чужая правка — 2.
        let mut server = server.lock().unwrap();
        server.put(from_new(ID, 1, "Prod")).unwrap();
        server.put(from_new(ID, 1, "Другое имя")).unwrap();
    }
    sqlx::query("DELETE FROM groups WHERE sync_id = ?1")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();
    // Удаление версию не трогает: она по-прежнему та, что назвал сервер.
    assert_eq!(
        crate::sync::local_revision(&db, "groups", ID).await.unwrap(),
        Some(1)
    );

    let report = pass(&db, &api, KEY).await;

    assert_eq!(names(&db).await, ["Другое имя"], "чужая правка не потеряна");
    assert_eq!(report.conflicts, 1);
    assert_eq!(report.restored, 1);
    let list = crate::sync::restored_list(&db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].kind, "groups");
    assert_eq!(list[0].name, "Другое имя");
}

/// И две чужие правки подряд.
#[tokio::test]
async fn two_foreign_edits_cancel_an_unsent_deletion_too() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    {
        let mut server = server.lock().unwrap();
        server.put(from_new(ID, 1, "Prod")).unwrap();
        server.put(from_new(ID, 1, "Первая")).unwrap();
        server.put(from_new(ID, 2, "Вторая")).unwrap();
    }
    sqlx::query("DELETE FROM groups WHERE sync_id = ?1")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();

    let report = pass(&db, &api, KEY).await;

    assert_eq!(names(&db).await, ["Вторая"]);
    assert_eq!(report.restored, 1);
}

/// Оба удалили (#316, С1): записи не будет, это не конфликт и не «вернулась».
#[tokio::test]
async fn both_devices_deleting_is_not_a_conflict() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    let mut tomb = from_new(ID, 1, "Prod");
    tomb.deleted = true;
    tomb.blob = None;
    server.lock().unwrap().put(tomb).unwrap();
    sqlx::query("DELETE FROM groups WHERE sync_id = ?1")
        .bind(ID)
        .execute(&db)
        .await
        .unwrap();

    let report = pass(&db, &api, KEY).await;

    assert!(names(&db).await.is_empty());
    assert_eq!(report.conflicts, 0);
    assert_eq!(report.restored, 0);
    assert!(crate::sync::restored_list(&db).await.unwrap().is_empty());
}

/// Список «вернулась» живёт, пока человек не закроет его.
#[tokio::test]
async fn the_restored_list_stays_until_it_is_cleared() {
    let db = device_with_group(1).await;
    crate::sync::note_restored(&db, "groups", ID).await.unwrap();
    crate::sync::note_restored(&db, "groups", ID).await.unwrap();
    assert_eq!(crate::sync::restored_list(&db).await.unwrap().len(), 2);
    crate::sync::restored_clear(&db).await.unwrap();
    assert!(crate::sync::restored_list(&db).await.unwrap().is_empty());
}

/// Сквозной случай (#315, М3): человек правит группу, пока идёт запрос отправки.
/// Проход целиком, без прямых вызовов отметок: первая версия принята сервером, а
/// вторая не теряется и уезжает следующим кругом.
#[tokio::test]
async fn an_edit_between_building_the_batch_and_the_reply_still_reaches_the_server() {
    let (server, api) = start().await;
    let db = device_with_group(1).await;
    server.lock().unwrap().put(from_new(ID, 1, "Prod")).unwrap();
    pass(&db, &api, KEY).await;

    rename(&db, "Первая").await;
    server.lock().unwrap().edit_during_push = Some((db.clone(), "Вторая".to_string()));
    let report = pass(&db, &api, KEY).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);

    // Две отправки: первая правка и вторая, сделанная во время первой.
    assert_eq!(server.lock().unwrap().pushes, 2);
    assert!(!crate::sync::is_dirty(&db, "groups", ID).await.unwrap());
    assert_eq!(names(&db).await, ["Вторая"]);

    // Чистое устройство получает с сервера вторую версию, а не первую.
    let fresh = device().await;
    pass(&fresh, &api, KEY).await;
    assert_eq!(names(&fresh).await, ["Вторая"]);
}
