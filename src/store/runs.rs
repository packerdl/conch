use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, Row, params};

use super::{Store, new_id, now_ms};
use crate::error::StoreError;
use crate::model::Run;

fn run_from(r: &Row) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get("id")?,
        objective: r.get("objective")?,
        status: r.get("status")?,
        created_at: r.get("created_at")?,
        closed_at: r.get("closed_at")?,
    })
}

/// Tables that carry a `run_id` and a `status`.
#[derive(Clone, Copy)]
pub enum StatusTable {
    Tasks,
    Dispatches,
}

impl StatusTable {
    fn name(self) -> &'static str {
        match self {
            Self::Tasks => "tasks",
            Self::Dispatches => "dispatches",
        }
    }
}

impl Store {
    pub fn create_run(&mut self, objective: &str) -> Result<Run, StoreError> {
        let id = new_id("run");
        self.write(|tx| {
            tx.execute(
                "INSERT INTO runs (id, objective, created_at) VALUES (?1, ?2, ?3)",
                params![id, objective, now_ms()],
            )?;
            Ok(())
        })?;
        self.get_run(&id)
    }

    pub fn get_run(&self, id: &str) -> Result<Run, StoreError> {
        self.conn
            .query_row("SELECT * FROM runs WHERE id = ?1", [id], run_from)
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("run {id}")))
    }

    pub fn list_runs(&self) -> Result<Vec<Run>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM runs ORDER BY created_at, rowid")?;
        let rows = stmt.query_map([], run_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn close_run(&mut self, id: &str) -> Result<Run, StoreError> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE runs SET status = 'closed', closed_at = ?2 WHERE id = ?1 AND status = 'active'",
                params![id, now_ms()],
            )?;
            if n == 0 {
                let exists: bool = tx.query_row("SELECT COUNT(*) FROM runs WHERE id = ?1", [id], |r| r.get::<_, i64>(0))? > 0;
                return Err(if exists {
                    StoreError::Conflict(format!("run {id} already closed"))
                } else {
                    StoreError::NotFound(format!("run {id}"))
                });
            }
            Ok(())
        })?;
        self.get_run(id)
    }

    /// Row counts per status for one run's `tasks` or `dispatches`.
    pub fn status_counts(
        &self,
        table: StatusTable,
        run_id: &str,
    ) -> Result<BTreeMap<String, i64>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT status, COUNT(*) FROM {} WHERE run_id = ?1 GROUP BY status",
            table.name()
        ))?;
        let rows = stmt.query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `--run` flag (or `CONCH_RUN`, which clap folds into the flag), else the single active run.
    pub fn resolve_run(&self, flag: Option<&str>) -> Result<String, StoreError> {
        if let Some(id) = flag.filter(|s| !s.is_empty()) {
            return Ok(self.get_run(id)?.id);
        }
        let mut active: Vec<Run> = self
            .list_runs()?
            .into_iter()
            .filter(|r| r.status == "active")
            .collect();
        match active.len() {
            1 => Ok(active.remove(0).id),
            0 => Err(StoreError::Invalid(
                "no active run, pass --run or set CONCH_RUN".into(),
            )),
            n => Err(StoreError::Invalid(format!(
                "{n} active runs, pass --run or set CONCH_RUN"
            ))),
        }
    }
}
