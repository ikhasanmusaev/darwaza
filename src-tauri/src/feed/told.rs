//! О чём по серверу уже сказано и когда его можно сверить снова.
//!
//! Только это устройство: не в синхронизации, не агенту, не в журнал. Пары
//! удаляются, лишь когда доказано, что уязвимость закрыта (`matching::closed`):
//! запись, пропавшая из ленты и вернувшаяся, не должна напоминать о себе снова.

use super::matching::Report;
use sqlx::{Row, SqlitePool};
use std::collections::BTreeMap;

/// Сама программа сверяет сервер не чаще раза в сутки.
pub const CHECK_SECS: i64 = 24 * 60 * 60;
/// Связь оборвалась или сервер не успел ответить — не раньше чем через час.
pub const RETRY_SECS: i64 = 60 * 60;

pub type Result<T> = std::result::Result<T, sqlx::Error>;

/// То, о чём есть что сказать: уязвимость в исходном пакете.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub cve: String,
    pub source: String,
    /// Есть обычное исправление; иначе — используется в атаках, а исправления нет.
    pub fix: bool,
    pub kev: bool,
}

/// Пары из итога сверки. Без исправления и без атак говорить не о чем.
pub fn pairs(report: &Report) -> Vec<Pair> {
    let mut map: BTreeMap<(&str, &str), (bool, bool)> = BTreeMap::new();
    for m in &report.matches {
        if m.fixable() || m.kev {
            let e = map.entry((&m.cve, &m.source)).or_default();
            e.0 |= m.fixable();
            e.1 |= m.kev;
        }
    }
    map.into_iter()
        .map(|((cve, source), (fix, kev))| Pair {
            cve: cve.to_string(),
            source: source.to_string(),
            fix,
            kev,
        })
        .collect()
}

/// Есть ли новое: о паре не говорили, у неё появилось обычное исправление или
/// её начали использовать в атаках.
pub fn has_new(now: &[Pair], told: &[Pair]) -> bool {
    now.iter().any(|p| {
        match told.iter().find(|t| t.cve == p.cve && t.source == p.source) {
            None => true,
            Some(t) => (p.fix && !t.fix) || (p.kev && !t.kev),
        }
    })
}

pub async fn load(db: &SqlitePool, host_id: i64) -> Result<Vec<Pair>> {
    let rows = sqlx::query("SELECT cve, source, said, kev FROM feed_told WHERE host_id = ?1")
        .bind(host_id)
        .fetch_all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| Pair {
            cve: r.get("cve"),
            source: r.get("source"),
            fix: r.get::<String, _>("said") == "fix",
            kev: r.get::<i64, _>("kev") != 0,
        })
        .collect())
}

/// Отметить сказанным. Уже сказанное не «забывается»: исправление, пропавшее из
/// ленты и вернувшееся, — не новость.
pub async fn mark(db: &SqlitePool, host_id: i64, pairs: &[Pair], now: i64) -> Result<()> {
    let mut tx = db.begin().await?;
    for p in pairs {
        sqlx::query(
            "INSERT INTO feed_told (host_id, cve, source, said, kev, told_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(host_id, cve, source) DO UPDATE SET \
               said = CASE WHEN feed_told.said = 'fix' THEN 'fix' ELSE excluded.said END, \
               kev = MAX(feed_told.kev, excluded.kev), \
               told_at = excluded.told_at",
        )
        .bind(host_id)
        .bind(&p.cve)
        .bind(&p.source)
        .bind(if p.fix { "fix" } else { "attacked" })
        .bind(i64::from(p.kev))
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// Убрать пары, о которых доказано, что они закрыты.
pub async fn remove(db: &SqlitePool, host_id: i64, closed: &[(String, String)]) -> Result<()> {
    let mut tx = db.begin().await?;
    for (cve, source) in closed {
        sqlx::query("DELETE FROM feed_told WHERE host_id = ?1 AND cve = ?2 AND source = ?3")
            .bind(host_id)
            .bind(cve)
            .bind(source)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// Лента выключена: следов не остаётся.
pub async fn clear(db: &SqlitePool) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM feed_told").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM feed_host_checks").execute(&mut *tx).await?;
    tx.commit().await
}

/// Пора ли сверять. Срок дальше суток вперёд — часы переводили: не ждём его.
fn is_due(next_at: Option<i64>, now: i64) -> bool {
    match next_at {
        Some(next) => now >= next || next - now > CHECK_SECS,
        None => true,
    }
}

pub async fn due(db: &SqlitePool, host_id: i64, now: i64) -> Result<bool> {
    let next: Option<i64> =
        sqlx::query_scalar("SELECT next_at FROM feed_host_checks WHERE host_id = ?1")
            .bind(host_id)
            .fetch_optional(db)
            .await?;
    Ok(is_due(next, now))
}

/// Сервер сверен. `retry_soon` — не вышло по случайной причине: уже назначенный
/// срок она не приближает. Постоянная причина — такой же срок, как у удачи: иначе
/// программа раз в час запускала бы команды там, где сверить нельзя.
pub async fn checked(db: &SqlitePool, host_id: i64, retry_soon: bool, now: i64) -> Result<()> {
    let sql = if retry_soon {
        "INSERT INTO feed_host_checks (host_id, next_at) VALUES (?1, ?2) \
         ON CONFLICT(host_id) DO UPDATE SET next_at = MAX(feed_host_checks.next_at, excluded.next_at)"
    } else {
        "INSERT INTO feed_host_checks (host_id, next_at) VALUES (?1, ?2) \
         ON CONFLICT(host_id) DO UPDATE SET next_at = excluded.next_at"
    };
    sqlx::query(sql)
        .bind(host_id)
        .bind(now + if retry_soon { RETRY_SECS } else { CHECK_SECS })
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::matching::Match;
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn db() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("PRAGMA foreign_keys = ON").execute(&pool).await.unwrap();
        crate::db::MIGRATOR.run(&pool).await.unwrap();
        pool
    }

    async fn host(pool: &SqlitePool) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES ('a', 'h.example', 22, 'u', 'agent', ?1) RETURNING id",
        )
        .bind(crate::db::new_sync_id())
        .fetch_one(pool)
        .await
        .unwrap()
    }

    fn pair(cve: &str, fix: bool, kev: bool) -> Pair {
        Pair { cve: cve.into(), source: "openssl".into(), fix, kev }
    }

    fn found(cve: &str, source: &str, fixed: Option<&str>, pro: bool, kev: bool) -> Match {
        Match {
            cve: cve.into(),
            kev,
            severity: None,
            severity_from: None,
            source: source.into(),
            installed: "1".into(),
            fixed: fixed.map(str::to_string),
            pro,
            kernel: false,
        }
    }

    #[test]
    fn only_a_plain_fix_or_an_attack_is_worth_telling() {
        let report = Report {
            matches: vec![
                found("CVE-1", "a", Some("2"), false, false),
                found("CVE-2", "a", None, false, false),
                found("CVE-3", "a", Some("2"), true, false),
                found("CVE-4", "a", Some("2"), true, true),
                found("CVE-5", "a", None, false, true),
            ],
            ..Default::default()
        };
        let said: Vec<(String, bool, bool)> =
            pairs(&report).into_iter().map(|p| (p.cve, p.fix, p.kev)).collect();
        assert_eq!(
            said,
            [
                ("CVE-1".to_string(), true, false),
                ("CVE-4".to_string(), false, true),
                ("CVE-5".to_string(), false, true),
            ]
        );
    }

    #[test]
    fn new_is_an_unknown_pair_a_first_fix_or_a_first_attack() {
        let told = [pair("CVE-1", true, false), pair("CVE-2", false, true)];
        assert!(!has_new(&told, &told));
        assert!(!has_new(&[], &told));
        assert!(has_new(&[pair("CVE-3", true, false)], &told));
        assert!(has_new(&[pair("CVE-2", true, true)], &told), "вышло исправление");
        assert!(has_new(&[pair("CVE-1", true, true)], &told), "начали использовать в атаках");
        // Исправление пропало из ленты, KEV снят — не новость.
        let both = [pair("CVE-1", true, true)];
        assert!(!has_new(&[pair("CVE-1", false, true)], &both));
        assert!(!has_new(&[pair("CVE-1", true, false)], &both));
    }

    #[tokio::test]
    async fn told_pairs_only_grow_and_go_away_one_by_one() {
        let db = db().await;
        let h = host(&db).await;
        mark(&db, h, &[pair("CVE-1", false, true), pair("CVE-2", true, false)], 1).await.unwrap();
        mark(&db, h, &[pair("CVE-1", true, false)], 2).await.unwrap();
        mark(&db, h, &[pair("CVE-1", false, false)], 3).await.unwrap();
        let told = load(&db, h).await.unwrap();
        assert!(told.contains(&pair("CVE-1", true, true)));
        remove(&db, h, &[("CVE-1".into(), "openssl".into())]).await.unwrap();
        assert_eq!(load(&db, h).await.unwrap(), [pair("CVE-2", true, false)]);
    }

    #[tokio::test]
    async fn the_rows_go_with_the_host_and_with_the_switch() {
        let db = db().await;
        let (a, b) = (host(&db).await, host(&db).await);
        for h in [a, b] {
            mark(&db, h, &[pair("CVE-1", true, false)], 1).await.unwrap();
            checked(&db, h, false, 1).await.unwrap();
        }
        sqlx::query("DELETE FROM hosts WHERE id = ?1").bind(a).execute(&db).await.unwrap();
        assert!(load(&db, a).await.unwrap().is_empty());
        assert!(!load(&db, b).await.unwrap().is_empty());
        clear(&db).await.unwrap();
        assert!(load(&db, b).await.unwrap().is_empty());
        assert!(due(&db, b, 2).await.unwrap());
    }

    #[tokio::test]
    async fn once_a_day_and_an_hour_after_a_failure() {
        let db = db().await;
        let h = host(&db).await;
        let t = 1_000_000;
        assert!(due(&db, h, t).await.unwrap());
        checked(&db, h, true, t).await.unwrap();
        assert!(!due(&db, h, t + RETRY_SECS - 1).await.unwrap());
        assert!(due(&db, h, t + RETRY_SECS).await.unwrap());
        checked(&db, h, false, t).await.unwrap();
        // Неудача посреди суток срок не приближает.
        checked(&db, h, true, t + 60).await.unwrap();
        assert!(!due(&db, h, t + CHECK_SECS - 1).await.unwrap());
        assert!(due(&db, h, t + CHECK_SECS).await.unwrap());
    }

    #[test]
    fn a_clock_moved_back_does_not_stop_the_checks() {
        assert!(is_due(Some(10 * CHECK_SECS), CHECK_SECS));
        assert!(!is_due(Some(2 * CHECK_SECS), CHECK_SECS));
    }
}
