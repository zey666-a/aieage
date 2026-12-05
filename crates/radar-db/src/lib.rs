//! SQLite (WAL) persistence for AI Egg Radar.
//!
//! * [`Db`] — connection pool, migrations, and a `BEGIN IMMEDIATE` write
//!   transaction helper (SQLite allows one writer; taking the write lock up
//!   front avoids `SQLITE_BUSY` upgrade deadlocks).
//! * [`models`] — one row struct per table.
//! * [`repo`] — all SQL, grouped by aggregate. Nothing outside this crate
//!   writes SQL.

pub mod models;
pub mod repo;

use std::path::Path;
use std::time::Duration;

use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous,
};
use sqlx::{Sqlite, SqlitePool, Transaction};

/// Serialise a value for a TEXT JSON column.
pub fn j<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

/// Current UTC timestamp in storage format.
pub fn now_sql() -> String {
    radar_core::clock::fmt_sql(&radar_core::clock::now())
}

/// Marks SQL that was assembled at runtime from **static fragments only** as
/// executable, which sqlx 0.9 requires explicitly. Caller data never becomes
/// part of such a string: it always travels in bind parameters.
pub fn dyn_sql(sql: String) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(sql)
}

#[derive(Clone)]
pub struct Db {
    pool: SqlitePool,
}

pub type Tx = Transaction<'static, Sqlite>;

impl Db {
    /// Opens (creating if needed) the database at `path`, applies migrations
    /// and returns the pool wrapper.
    pub async fn open(path: &Path, max_connections: u32) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(15));
        Self::connect(options, max_connections).await
    }

    /// Private in-memory database (unit tests).
    pub async fn open_memory() -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::new().in_memory(true).foreign_keys(true);
        // A single connection keeps everybody on the same in-memory database.
        Self::connect(options, 1).await
    }

    async fn connect(options: SqliteConnectOptions, max_connections: u32) -> anyhow::Result<Self> {
        let pool = SqlitePoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(Duration::from_secs(30))
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// A write transaction that takes the database write lock immediately.
    pub async fn write(&self) -> sqlx::Result<Tx> {
        self.pool.begin_with("BEGIN IMMEDIATE").await
    }

    /// A read-only connection for multi-statement reads that must be
    /// consistent with each other.
    pub async fn read(&self) -> sqlx::Result<sqlx::pool::PoolConnection<Sqlite>> {
        self.pool.acquire().await
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn opens_migrates_and_writes_in_transactions() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("nested").join("radar.db"), 2).await.unwrap();
        {
            let mut tx = db.write().await.unwrap();
            sqlx::query("INSERT INTO settings(key, value, updated_at) VALUES ('k', 'v', '2026-01-01T00:00:00.000Z')")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let n: (i64,) = sqlx::query_as("SELECT count(*) FROM settings").fetch_one(db.pool()).await.unwrap();
        assert_eq!(n.0, 1);
        // Migrations are idempotent: reopening runs them again without error.
        db.close().await;
        let db = Db::open(&dir.path().join("nested").join("radar.db"), 2).await.unwrap();
        let n: (i64,) = sqlx::query_as("SELECT count(*) FROM settings").fetch_one(db.pool()).await.unwrap();
        assert_eq!(n.0, 1);
        // The one-active-run constraint is enforced by the database itself.
        let ins = "INSERT INTO runs(id, run_type, report_date, phase, status, started_at, created_at) VALUES (?, 'daily', '2026-12-05', 'collecting', 'active', '2026-12-05T00:00:00.000Z', '2026-12-05T00:00:00.000Z')";
        sqlx::query(ins).bind("r1").execute(db.pool()).await.unwrap();
        assert!(sqlx::query(ins).bind("r2").execute(db.pool()).await.is_err());
    }
}
