//! SQLite persistence. Never imports `driver`.
mod dispatches;
mod gates;
mod mail;
mod runs;
mod tasks;

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use rusqlite_migration::{M, Migrations};

pub use runs::StatusTable;

use crate::error::StoreError;

pub struct Store {
    conn: Connection,
}

fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(include_str!("../../migrations/0001_init.sql")),
        M::up(include_str!("../../migrations/0002_worker_lifecycle.sql")),
        M::up(include_str!(
            "../../migrations/0003_delayed_close_delivery.sql"
        )),
        M::up(include_str!("../../migrations/0004_seen_working.sql")),
    ])
}

/// Closed runs are read-only: every mutating verb calls this first, inside its transaction.
pub(super) fn ensure_active(conn: &Connection, run_id: &str) -> Result<(), StoreError> {
    let status: Option<String> = conn
        .query_row("SELECT status FROM runs WHERE id = ?1", [run_id], |r| {
            r.get(0)
        })
        .optional()?;
    match status.as_deref() {
        Some("active") => Ok(()),
        Some(_) => Err(StoreError::Conflict(format!("run {run_id} is closed"))),
        None => Err(StoreError::NotFound(format!("run {run_id}"))),
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Prefix plus 8 hex chars from the per-instance random hasher seed.
pub fn new_id(prefix: &str) -> String {
    let n = RandomState::new().build_hasher().finish();
    format!("{prefix}_{:08x}", n as u32)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(5000))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrations().to_latest(&mut conn)?;
        Ok(Self { conn })
    }

    /// Exit 5 `run <id> is closed` unless the run is active, for checks before any other work.
    pub fn require_active(&self, run_id: &str) -> Result<(), StoreError> {
        ensure_active(&self.conn, run_id)
    }

    /// Runs `f` in an IMMEDIATE transaction. Callers must not call a driver inside `f`.
    fn write<T>(
        &mut self,
        f: impl FnOnce(&Transaction) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let v = f(&tx)?;
        tx.commit()?;
        Ok(v)
    }
}
