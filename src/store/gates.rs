use rusqlite::{OptionalExtension, Row, params};

use super::{Store, ensure_active, new_id, now_ms};
use crate::error::StoreError;
use crate::model::Gate;

const COLS: &str =
    "id, run_id, task_id, question, options, status, choice, created_at, resolved_at";

fn gate_from(r: &Row) -> rusqlite::Result<Gate> {
    let options: String = r.get("options")?;
    Ok(Gate {
        id: r.get("id")?,
        run_id: r.get("run_id")?,
        task_id: r.get("task_id")?,
        question: r.get("question")?,
        options: serde_json::from_str(&options).unwrap_or_default(),
        status: r.get("status")?,
        choice: r.get("choice")?,
        created_at: r.get("created_at")?,
        resolved_at: r.get("resolved_at")?,
    })
}

impl Store {
    pub fn create_gate(
        &mut self,
        task_id: &str,
        question: &str,
        options: &[String],
    ) -> Result<Gate, StoreError> {
        let id = new_id("gate");
        let opts = serde_json::to_string(options).unwrap_or_else(|_| "[]".into());
        self.write(|tx| {
            let run_id: String = tx
                .query_row("SELECT run_id FROM tasks WHERE id = ?1", [task_id], |r| r.get(0))
                .optional()?
                .ok_or_else(|| StoreError::NotFound(format!("task {task_id}")))?;
            ensure_active(tx, &run_id)?;
            tx.execute(
                "INSERT INTO gates (id, run_id, task_id, question, options, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, run_id, task_id, question, opts, now_ms()],
            )?;
            Ok(())
        })?;
        self.get_gate(&id)
    }

    pub fn get_gate(&self, id: &str) -> Result<Gate, StoreError> {
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM gates WHERE id = ?1"),
                [id],
                gate_from,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("gate {id}")))
    }

    pub fn list_gates(&self, run_id: &str, status: Option<&str>) -> Result<Vec<Gate>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM gates WHERE run_id = ?1 AND (?2 IS NULL OR status = ?2) ORDER BY created_at, rowid"
        ))?;
        let rows = stmt.query_map(params![run_id, status], gate_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn resolve_gate(&mut self, id: &str, choice: &str) -> Result<Gate, StoreError> {
        let gate = self.get_gate(id)?;
        self.require_active(&gate.run_id)?;
        if !gate.options.is_empty() && !gate.options.iter().any(|o| o == choice) {
            return Err(StoreError::Invalid(format!(
                "choice must be one of: {}",
                gate.options.join(", ")
            )));
        }
        self.write(|tx| {
            ensure_active(tx, &gate.run_id)?;
            let n = tx.execute(
                "UPDATE gates SET status = 'resolved', choice = ?2, resolved_at = ?3 WHERE id = ?1 AND status = 'pending'",
                params![id, choice, now_ms()],
            )?;
            if n == 0 {
                return Err(StoreError::Conflict(format!("gate {id} already resolved")));
            }
            Ok(())
        })?;
        self.get_gate(id)
    }
}
