pub mod models;

use anyhow::{Context, Result};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::path::PathBuf;
use std::str::FromStr;
use tracing::info;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub fn data_dir() -> Result<PathBuf> {
    let dir = crate::paths::data_dir()?;
    crate::paths::ensure_private_dir(&dir)?;
    Ok(dir)
}

pub fn db_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("app.db"))
}

pub async fn init_pool() -> Result<SqlitePool> {
    let path = db_path()?;
    crate::paths::tighten_existing_data();
    info!(target: "db", "opening sqlite at {}", path.display());

    let url = format!("sqlite://{}", path.display());
    let opts = SqliteConnectOptions::from_str(&url)?
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(opts)
        .await
        .context("failed to open sqlite pool")?;

    MIGRATOR
        .run(&pool)
        .await
        .context("failed to apply migrations")?;

    // Файлы журнала SQLite появляются после первого обращения.
    crate::paths::tighten_existing_data();

    info!(target: "db", "migrations applied");
    Ok(pool)
}

/// Стабильный идентификатор записи для синхронизации (#180).
///
/// Первичные ключи остаются числовыми — они связывают таблицы и адресуют
/// секреты в keyring. Этот идентификатор нужен для другого: он должен
/// совпадать на всех устройствах, а автоинкремент на каждой машине свой.
///
/// Проставляется **явно при вставке**. Триггер, дописывающий его сам, был бы
/// фокусом: журнал изменений заполняется тем же триггером, и разобраться,
/// откуда взялось значение, стало бы заметно труднее.
pub fn new_sync_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// База в файле и занятый замок записи — для проверок «ждёт, а не падает».
#[cfg(test)]
pub(crate) mod busy_tests {
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
    use sqlx::SqlitePool;
    use std::path::PathBuf;
    use std::time::Duration;

    /// Те же настройки, что у `init_pool`; каталог убирает тест.
    pub async fn file_db() -> (SqlitePool, PathBuf) {
        let dir = std::env::temp_dir().join(format!("darwaza-db-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let opts = SqliteConnectOptions::new()
            .filename(dir.join("app.db"))
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(opts)
            .await
            .unwrap();
        super::MIGRATOR.run(&pool).await.unwrap();
        (pool, dir)
    }

    /// Выполнить работу, пока первые полсекунды базу держит другая запись.
    pub async fn while_locked<T>(
        pool: &SqlitePool,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        let holder = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let release = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            holder.rollback().await.unwrap();
        };
        tokio::join!(work, release).0
    }
}

#[cfg(test)]
mod migration_order_tests {
    //! База, прожившая на одной ветке, получает миграции остальных позже
    //! применённых (их версии меньше). sqlx такое принимает: порядок версий он
    //! не проверяет, только то, что применённое на месте и не изменилось.
    //! Тест держит это под присмотром: появится версия-дубль, правка применённого
    //! файла или миграция, зависящая от более поздней, — он упадёт.

    use super::MIGRATOR;
    use sqlx::migrate::Migrator;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::path::PathBuf;

    /// Последняя версия, общая для всех: то, что было в `main` до пилотов.
    const MAIN_LAST: &str = "20261104000001";

    fn dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations")
    }

    /// Файлы миграций: общие (до `MAIN_LAST` включительно) и ещё перечисленные.
    fn files(extra: &[&str]) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = std::fs::read_dir(dir())
            .expect("каталог миграций")
            .map(|e| e.expect("файл").path())
            .filter(|p| p.extension().is_some_and(|e| e == "sql"))
            .filter(|p| {
                let name = p.file_name().unwrap().to_string_lossy().to_string();
                let version = name.split('_').next().unwrap().to_string();
                version.as_str() <= MAIN_LAST || extra.iter().any(|x| name.starts_with(x))
            })
            .collect();
        all.sort();
        all
    }

    /// Применить к пустой базе только эти файлы (как у человека, жившего на ветке).
    async fn lived_on(extra: &[&str]) -> sqlx::SqlitePool {
        let copy = std::env::temp_dir().join(format!("darwaza-mig-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&copy).unwrap();
        for file in files(extra) {
            std::fs::copy(&file, copy.join(file.file_name().unwrap())).unwrap();
        }
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        Migrator::new(copy.as_path())
            .await
            .expect("набор ветки читается")
            .run(&pool)
            .await
            .expect("миграции ветки применяются");
        let _ = std::fs::remove_dir_all(&copy);
        pool
    }

    async fn has_table(pool: &sqlx::SqlitePool, name: &str) -> bool {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1")
            .bind(name)
            .fetch_one(pool)
            .await
            .unwrap()
            > 0
    }

    #[tokio::test]
    async fn versions_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for m in MIGRATOR.iter() {
            assert!(seen.insert(m.version), "версия {} встречается дважды", m.version);
        }
    }

    #[tokio::test]
    async fn old_unsent_tombstones_lose_the_extra_revision_and_sent_ones_stay() {
        let pool = lived_on(&[]).await;
        MIGRATOR.run(&pool).await.unwrap();
        for (id, revision, dirty, deleted) in [
            ("old-unsent", 5, 1, 1),
            ("first-gen", 1, 1, 1),
            ("sent", 5, 0, 1),
            ("live-edit", 5, 1, 0),
        ] {
            sqlx::query(
                "INSERT INTO sync_journal (kind, sync_id, local_id, revision, dirty, deleted, updated_at) \
                 VALUES ('hosts', ?1, NULL, ?2, ?3, ?4, CURRENT_TIMESTAMP)",
            )
            .bind(id)
            .bind(revision)
            .bind(dirty)
            .bind(deleted)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(include_str!("../../migrations/20261229000010_sync_old_tombstones.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let rev = |id: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>("SELECT revision FROM sync_journal WHERE sync_id = ?1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(rev("old-unsent").await, 4);
        assert_eq!(rev("first-gen").await, 1);
        assert_eq!(rev("sent").await, 5);
        assert_eq!(rev("live-edit").await, 5);
    }

    /// Права перезаписи формой остаются у записей, которые форма создала сама;
    /// угаданные по метке их теряют, но предлагаются к удалению, как и прежде.
    #[tokio::test]
    async fn only_identities_the_form_really_made_stay_marked() {
        let pool = lived_on(&["20261231000001"]).await;
        for (label, marked, created) in [
            ("deploy@prod", 1, "datetime('now', '-30 days')"),
            ("root@new", 1, "datetime('now', '+1 minute')"),
            ("мой", 0, "datetime('now', '-30 days')"),
        ] {
            sqlx::query(&format!(
                "INSERT INTO identities (label, kind, sync_id, made_by_host_form, created_at) \
                 VALUES (?1, 'password', ?2, ?3, {created})"
            ))
            .bind(label)
            .bind(super::new_sync_id())
            .bind(marked)
            .execute(&pool)
            .await
            .unwrap();
        }
        MIGRATOR.run(&pool).await.unwrap();
        let rows: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT label, made_by_host_form, maybe_host_form FROM identities ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            [
                ("deploy@prod".to_string(), 0, 1),
                ("root@new".to_string(), 1, 0),
                ("мой".to_string(), 0, 0),
            ]
        );
    }

    #[tokio::test]
    async fn a_database_from_each_branch_takes_the_others_later() {
        let branches: [(&str, &[&str]); 5] = [
            ("main", &[]),
            ("ci", &["20261224000001"]),
            ("metrics", &["20261226000001"]),
            ("sync", &["20261221000001", "20261222000001", "20261223000001", "20261225000001"]),
            ("sftp", &["20261222000002"]),
        ];
        for (name, extra) in branches {
            let pool = lived_on(extra).await;
            MIGRATOR
                .run(&pool)
                .await
                .unwrap_or_else(|e| panic!("база с ветки {name} не приняла остальное: {e}"));
            for table in [
                "ci_tokens",
                "ci_links",
                "metrics_samples",
                "file_bookmarks",
                "sync_deferred_refs",
                "sync_deferred_records",
                "protect_runs",
                "protect_state",
            ] {
                assert!(has_table(&pool, table).await, "{name}: нет таблицы {table}");
            }
            // Счётчик изменений журнала на месте у всех.
            let seq: Result<i64, _> =
                sqlx::query_scalar("SELECT COUNT(seq) FROM sync_journal").fetch_one(&pool).await;
            assert!(seq.is_ok(), "{name}: в журнале нет колонки seq");
        }
    }
}
