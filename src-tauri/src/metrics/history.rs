//! История метрик (#320): минутные точки в SQLite и усреднение.

use super::Point;
use serde::Serialize;
use sqlx::SqlitePool;

/// Сколько суток храним, если настройка не задана.
pub const DEFAULT_RETENTION_DAYS: i64 = 7;
pub const MAX_RETENTION_DAYS: i64 = 90;
/// Сколько точек отдаём окну за раз.
const MAX_POINTS: i64 = 1500;

pub const KEY_ENABLED: &str = "metrics.history";
pub const KEY_RETENTION: &str = "metrics.retention_days";
pub const KEY_INTERVAL: &str = "metrics.interval";

/// Сколько суток хранить: значение настройки в пределах 1–90.
pub fn retention_days(value: Option<&str>) -> i64 {
    value
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(DEFAULT_RETENTION_DAYS)
        .clamp(1, MAX_RETENTION_DAYS)
}

/// Писать ли историю: нет записи — да, выключает только «0».
pub fn enabled(value: Option<&str>) -> bool {
    value != Some("0")
}

/// Раз в сколько секунд опрашивать: 2–60, по умолчанию 5.
pub fn interval_secs(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(5)
        .clamp(2, 60)
}

/// Точка истории (то, что хранится и отдаётся для графика).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistPoint {
    pub ts: i64,
    pub cpu_pct: Option<f32>,
    pub mem_used_kb: u64,
    pub mem_total_kb: u64,
    pub swap_used_kb: u64,
    pub swap_total_kb: u64,
    pub load1: Option<f32>,
    pub disk_root_pct: Option<u8>,
    pub net_rx_bps: Option<u64>,
    pub net_tx_bps: Option<u64>,
}

fn mean_f(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, n) = values.fold((0.0, 0u32), |(s, n), v| (s + v, n + 1));
    (n > 0).then(|| sum / f64::from(n))
}

fn mean_u(values: impl Iterator<Item = u64>) -> Option<u64> {
    let (sum, n) = values.fold((0u128, 0u128), |(s, n), v| (s + u128::from(v), n + 1));
    (n > 0).then(|| (sum / n) as u64)
}

/// Среднее по точкам одной минуты; `ts` — начало минуты.
pub fn average(points: &[Point], minute_ts: i64) -> Option<HistPoint> {
    if points.is_empty() {
        return None;
    }
    let last = points.last()?;
    Some(HistPoint {
        ts: minute_ts,
        cpu_pct: mean_f(points.iter().filter_map(|p| p.cpu_pct).map(f64::from)).map(|v| v as f32),
        mem_used_kb: mean_u(points.iter().map(|p| p.mem_used_kb)).unwrap_or(0),
        mem_total_kb: last.mem_total_kb,
        swap_used_kb: mean_u(points.iter().map(|p| p.swap_used_kb)).unwrap_or(0),
        swap_total_kb: last.swap_total_kb,
        load1: mean_f(
            points
                .iter()
                .filter_map(|p| p.load)
                .map(|l| f64::from(l[0])),
        )
        .map(|v| v as f32),
        disk_root_pct: last.disk_root_pct,
        net_rx_bps: mean_u(points.iter().filter_map(|p| p.net_rx_bps)),
        net_tx_bps: mean_u(points.iter().filter_map(|p| p.net_tx_bps)),
    })
}

pub async fn write(db: &SqlitePool, host_id: i64, p: &HistPoint) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO metrics_samples \
         (host_id, ts, cpu_pct, mem_used_kb, mem_total_kb, swap_used_kb, swap_total_kb, \
          load1, disk_root_pct, net_rx_bps, net_tx_bps, source) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'probe')",
    )
    .bind(host_id)
    .bind(p.ts)
    .bind(p.cpu_pct.map(f64::from))
    .bind(p.mem_used_kb as i64)
    .bind(p.mem_total_kb as i64)
    .bind(p.swap_used_kb as i64)
    .bind(p.swap_total_kb as i64)
    .bind(p.load1.map(f64::from))
    .bind(p.disk_root_pct.map(i64::from))
    .bind(p.net_rx_bps.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))
    .bind(p.net_tx_bps.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))
    .execute(db)
    .await?;
    Ok(())
}

/// Убрать точки старше срока хранения.
pub async fn prune(db: &SqlitePool, host_id: i64, older_than_ts: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM metrics_samples WHERE host_id = ?1 AND ts < ?2")
        .bind(host_id)
        .bind(older_than_ts)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn clear(db: &SqlitePool, host_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM metrics_samples WHERE host_id = ?1")
        .bind(host_id)
        .execute(db)
        .await?;
    Ok(())
}

type Row = (
    i64,
    Option<f64>,
    f64,
    f64,
    f64,
    f64,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
);

/// Точки с `since_ts`; при длинном диапазоне усредняются корзинами, чтобы
/// окну не слать десять тысяч точек. Дыры (экран был закрыт) остаются дырами.
pub async fn read(
    db: &SqlitePool,
    host_id: i64,
    since_ts: i64,
    now_ts: i64,
) -> Result<Vec<HistPoint>, sqlx::Error> {
    let span = (now_ts - since_ts).max(60);
    // Минутная точка — предел разрешения; корзина кратна минуте.
    let bucket = ((span / MAX_POINTS) / 60 + 1) * 60;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT (ts / ?3) * ?3 AS t, AVG(cpu_pct), AVG(mem_used_kb), AVG(mem_total_kb), \
                AVG(swap_used_kb), AVG(swap_total_kb), AVG(load1), AVG(disk_root_pct), \
                AVG(net_rx_bps), AVG(net_tx_bps) \
         FROM metrics_samples WHERE host_id = ?1 AND ts >= ?2 \
         GROUP BY t ORDER BY t LIMIT ?4",
    )
    .bind(host_id)
    .bind(since_ts)
    .bind(bucket)
    .bind(MAX_POINTS * 2)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| HistPoint {
            ts: r.0,
            cpu_pct: r.1.map(|v| v as f32),
            mem_used_kb: r.2.max(0.0) as u64,
            mem_total_kb: r.3.max(0.0) as u64,
            swap_used_kb: r.4.max(0.0) as u64,
            swap_total_kb: r.5.max(0.0) as u64,
            load1: r.6.map(|v| v as f32),
            disk_root_pct: r.7.map(|v| v.round().clamp(0.0, 100.0) as u8),
            net_rx_bps: r.8.map(|v| v.max(0.0) as u64),
            net_tx_bps: r.9.map(|v| v.max(0.0) as u64),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(ts: i64, cpu: Option<f32>, mem: u64, rx: Option<u64>) -> Point {
        Point {
            ts,
            cpu_pct: cpu,
            mem_used_kb: mem,
            mem_total_kb: 1000,
            swap_used_kb: 0,
            swap_total_kb: 0,
            load: Some([1.0, 0.0, 0.0]),
            uptime_secs: None,
            cores: None,
            net_rx_bps: rx,
            net_tx_bps: None,
            disk_root_pct: Some(40),
        }
    }

    #[test]
    fn a_minute_is_the_mean_of_its_points_and_skips_missing_values() {
        let points = [
            point(0, None, 100, None),
            point(5, Some(10.0), 200, Some(1000)),
            point(10, Some(30.0), 300, Some(3000)),
        ];
        let avg = average(&points, 0).unwrap();
        assert_eq!(avg.cpu_pct, Some(20.0));
        assert_eq!(avg.mem_used_kb, 200);
        assert_eq!(avg.net_rx_bps, Some(2000));
        assert_eq!(avg.net_tx_bps, None);
        assert_eq!(avg.load1, Some(1.0));
        assert!(average(&[], 0).is_none());
    }

    #[test]
    fn settings_have_limits() {
        assert_eq!(retention_days(None), 7);
        assert_eq!(retention_days(Some("0")), 1);
        assert_eq!(retention_days(Some("9999")), 90);
        assert_eq!(retention_days(Some("мусор")), 7);
        assert!(enabled(None) && enabled(Some("1")) && !enabled(Some("0")));
        assert_eq!(interval_secs(None), 5);
        assert_eq!(interval_secs(Some("1")), 2);
        assert_eq!(interval_secs(Some("500")), 60);
    }

    async fn db_with_host() -> SqlitePool {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::MIGRATOR.run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO hosts (name, hostname, port, username, auth_method, sync_id) \
             VALUES ('h', 'h.example', 22, 'u', 'agent', 'host-sync-id')",
        )
        .execute(&db)
        .await
        .unwrap();
        db
    }

    #[tokio::test]
    async fn history_is_written_pruned_read_and_cleared() {
        let db = db_with_host().await;
        let host: i64 = sqlx::query_scalar("SELECT id FROM hosts")
            .fetch_one(&db)
            .await
            .unwrap();
        for minute in 0..5 {
            let p = average(
                &[point(minute * 60, Some(minute as f32), 100, Some(10))],
                minute * 60,
            )
            .unwrap();
            write(&db, host, &p).await.unwrap();
        }
        prune(&db, host, 120).await.unwrap();
        let got = read(&db, host, 0, 300).await.unwrap();
        assert_eq!(
            got.iter().map(|p| p.ts).collect::<Vec<_>>(),
            [120, 180, 240]
        );
        assert_eq!(got[0].cpu_pct, Some(2.0));
        clear(&db, host).await.unwrap();
        assert!(read(&db, host, 0, 300).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn history_goes_with_the_host() {
        let db = db_with_host().await;
        let host: i64 = sqlx::query_scalar("SELECT id FROM hosts")
            .fetch_one(&db)
            .await
            .unwrap();
        let p = average(&[point(0, Some(1.0), 1, None)], 0).unwrap();
        write(&db, host, &p).await.unwrap();
        sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM hosts WHERE id = ?1")
            .bind(host)
            .execute(&db)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM metrics_samples")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}
