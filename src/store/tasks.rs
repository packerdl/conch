use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Store, ensure_active, new_id, now_ms};
use crate::error::StoreError;
use crate::model::{TASK_STATUSES, Task};

const COLS: &str =
    "t.id, t.run_id, t.parent_id, t.title, t.spec, t.status, t.note, t.created_at, t.updated_at,
    EXISTS (SELECT 1 FROM gates g WHERE g.task_id = t.id AND g.status = 'pending') AS gated";

/// A task is ready when its run is active, it is pending, all deps completed, and no pending gate.
pub(super) const READY: &str = "t.status = 'pending'
    AND EXISTS (SELECT 1 FROM runs r WHERE r.id = t.run_id AND r.status = 'active')
    AND NOT EXISTS (SELECT 1 FROM task_deps d JOIN tasks p ON p.id = d.dep_id
                    WHERE d.task_id = t.id AND p.status != 'completed')
    AND NOT EXISTS (SELECT 1 FROM gates g WHERE g.task_id = t.id AND g.status = 'pending')";

fn task_from(r: &Row) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get("id")?,
        run_id: r.get("run_id")?,
        parent_id: r.get("parent_id")?,
        title: r.get("title")?,
        spec: r.get("spec")?,
        status: r.get("status")?,
        note: r.get("note")?,
        deps: vec![],
        gated: r.get("gated")?,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

fn load_deps(conn: &Connection, t: &mut Task) -> rusqlite::Result<()> {
    let mut stmt =
        conn.prepare("SELECT dep_id FROM task_deps WHERE task_id = ?1 ORDER BY dep_id")?;
    t.deps = stmt
        .query_map([&t.id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(())
}

impl Store {
    pub fn create_task(
        &mut self,
        run_id: &str,
        title: &str,
        spec: &str,
        deps: &[String],
        parent: Option<&str>,
    ) -> Result<Task, StoreError> {
        let id = new_id("tsk");
        self.write(|tx| {
            ensure_active(tx, run_id)?;
            for other in deps.iter().map(String::as_str).chain(parent) {
                let found: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE id = ?1 AND run_id = ?2",
                    params![other, run_id],
                    |r| r.get(0),
                )?;
                if found == 0 {
                    return Err(StoreError::NotFound(format!(
                        "task {other} in run {run_id}"
                    )));
                }
            }
            let now = now_ms();
            tx.execute(
                "INSERT INTO tasks (id, run_id, parent_id, title, spec, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![id, run_id, parent, title, spec, now],
            )?;
            for d in deps {
                tx.execute(
                    "INSERT OR IGNORE INTO task_deps (task_id, dep_id) VALUES (?1, ?2)",
                    params![id, d],
                )?;
            }
            Ok(())
        })?;
        self.get_task(&id)
    }

    pub fn get_task(&self, id: &str) -> Result<Task, StoreError> {
        let mut t = self
            .conn
            .query_row(
                &format!("SELECT {COLS} FROM tasks t WHERE t.id = ?1"),
                [id],
                task_from,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("task {id}")))?;
        load_deps(&self.conn, &mut t)?;
        Ok(t)
    }

    pub fn list_tasks(
        &self,
        run_id: &str,
        ready: bool,
        status: Option<&str>,
    ) -> Result<Vec<Task>, StoreError> {
        let mut sql = format!(
            "SELECT {COLS} FROM tasks t WHERE t.run_id = ?1 AND (?2 IS NULL OR t.status = ?2)"
        );
        if ready {
            sql.push_str(" AND ");
            sql.push_str(READY);
        }
        sql.push_str(" ORDER BY t.created_at, t.rowid");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut tasks: Vec<Task> = stmt
            .query_map(params![run_id, status], task_from)?
            .collect::<Result<_, _>>()?;
        for t in &mut tasks {
            load_deps(&self.conn, t)?;
        }
        Ok(tasks)
    }

    /// Marks every pending or dispatched task of the run `cancelled`. Returns how many changed.
    pub fn cancel_open_tasks(&mut self, run_id: &str) -> Result<usize, StoreError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE tasks SET status = 'cancelled', updated_at = ?2
                 WHERE run_id = ?1 AND status IN ('pending', 'dispatched')",
                params![run_id, now_ms()],
            )?)
        })
    }

    pub fn update_task(
        &mut self,
        id: &str,
        status: Option<&str>,
        note: Option<&str>,
    ) -> Result<Task, StoreError> {
        if let Some(s) = status
            && !TASK_STATUSES.contains(&s)
        {
            return Err(StoreError::Invalid(format!("unknown task status {s}")));
        }
        self.write(|tx| {
            let run: Option<String> = tx
                .query_row("SELECT run_id FROM tasks WHERE id = ?1", [id], |r| r.get(0))
                .optional()?;
            ensure_active(tx, &run.ok_or_else(|| StoreError::NotFound(format!("task {id}")))?)?;
            let n = tx.execute(
                "UPDATE tasks SET status = COALESCE(?2, status), note = COALESCE(?3, note), updated_at = ?4 WHERE id = ?1",
                params![id, status, note, now_ms()],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("task {id}")));
            }
            Ok(())
        })?;
        self.get_task(id)
    }
}
