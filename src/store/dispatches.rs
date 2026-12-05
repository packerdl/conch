use rusqlite::{Connection, OptionalExtension, Row, params};

use super::mail::insert_message;
use super::tasks::READY;
use super::{Store, ensure_active, new_id, now_ms};
use crate::error::StoreError;
use crate::model::{Dispatch, WorkerStatus};

const COLS: &str = "id, run_id, task_id, agent, driver, handle, worktree, prompt_file, status, last_status, retry_of, keep_open, summary, report_path, created_at, started_at, settled_at, closed_at, close_at";

fn dispatch_from(r: &Row) -> rusqlite::Result<Dispatch> {
    Ok(Dispatch {
        id: r.get("id")?,
        run_id: r.get("run_id")?,
        task_id: r.get("task_id")?,
        agent: r.get("agent")?,
        driver: r.get("driver")?,
        handle: r.get("handle")?,
        worktree: r.get("worktree")?,
        prompt_file: r.get("prompt_file")?,
        status: r.get("status")?,
        last_status: r
            .get::<_, Option<String>>("last_status")?
            .and_then(|s| serde_json::from_str(&s).ok()),
        retry_of: r.get("retry_of")?,
        keep_open: r.get("keep_open")?,
        summary: r.get("summary")?,
        report_path: r.get("report_path")?,
        created_at: r.get("created_at")?,
        started_at: r.get("started_at")?,
        settled_at: r.get("settled_at")?,
        closed_at: r.get("closed_at")?,
        close_at: r.get("close_at")?,
    })
}

/// Last line of a settle message: what will happen to the pane and how to keep it.
fn pane_note(id: &str, keep_open: bool, close_delay_ms: i64) -> String {
    if keep_open {
        "pane kept open".into()
    } else if close_delay_ms <= 0 {
        "pane closes now".into()
    } else {
        format!(
            "pane closes in {}s; keep it with: conch worker-keep-open --dispatch {id}",
            (close_delay_ms + 999) / 1000
        )
    }
}

/// Why a task cannot start: its status, unfinished deps and pending gates.
fn not_ready_reasons(conn: &Connection, task_id: &str) -> Result<String, StoreError> {
    let ids = |sql: &str, fmt: fn(String, String) -> String| -> Result<Vec<String>, StoreError> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([task_id], |r| Ok(fmt(r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    };
    let status: String =
        conn.query_row("SELECT status FROM tasks WHERE id = ?1", [task_id], |r| {
            r.get(0)
        })?;
    let mut reasons = vec![];
    if status != "pending" {
        reasons.push(format!("status is {status}"));
    }
    let deps = ids(
        "SELECT p.id, p.status FROM task_deps d JOIN tasks p ON p.id = d.dep_id
         WHERE d.task_id = ?1 AND p.status != 'completed' ORDER BY p.id",
        |id, st| format!("{id} ({st})"),
    )?;
    if !deps.is_empty() {
        reasons.push(format!("waiting on deps: {}", deps.join(", ")));
    }
    let gates = ids(
        "SELECT id, status FROM gates WHERE task_id = ?1 AND status = 'pending' ORDER BY id",
        |id, st| format!("{id} {st}"),
    )?;
    if !gates.is_empty() {
        reasons.push(format!("gated: {}", gates.join(", ")));
    }
    Ok(reasons.join("; "))
}

impl Store {
    /// A running dispatch working in `path`, if any (any run: a directory is shared across runs too).
    pub fn running_in_worktree(&self, path: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM dispatches WHERE worktree = ?1 AND status = 'running' ORDER BY created_at, rowid LIMIT 1",
                [path],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Claims a ready task: inserts a `running` dispatch (no handle yet) and marks the task `dispatched`.
    /// Runs before the driver spawn so two racing starters cannot both win.
    pub fn begin_dispatch(
        &mut self,
        run_id: &str,
        task_id: &str,
        agent: &str,
        driver: &str,
        keep_open: bool,
    ) -> Result<Dispatch, StoreError> {
        let id = new_id("dsp");
        self.write(|tx| {
            ensure_active(tx, run_id)?;
            let ready: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM tasks t WHERE t.id = ?1 AND {READY}"),
                [task_id],
                |r| r.get(0),
            )?;
            if ready == 0 {
                let exists: i64 =
                    tx.query_row("SELECT COUNT(*) FROM tasks WHERE id = ?1", [task_id], |r| r.get(0))?;
                return Err(if exists == 0 {
                    StoreError::NotFound(format!("task {task_id}"))
                } else {
                    StoreError::Conflict(format!(
                        "task {task_id} is not ready: {}",
                        not_ready_reasons(tx, task_id)?
                    ))
                });
            }
            let retry_of: Option<String> = tx
                .query_row(
                    "SELECT id FROM dispatches WHERE task_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [task_id],
                    |r| r.get(0),
                )
                .optional()?;
            let now = now_ms();
            tx.execute(
                "INSERT INTO dispatches (id, run_id, task_id, agent, driver, retry_of, keep_open, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, run_id, task_id, agent, driver, retry_of, keep_open, now],
            )?;
            tx.execute(
                "UPDATE tasks SET status = 'dispatched', updated_at = ?2 WHERE id = ?1",
                params![task_id, now],
            )?;
            Ok(())
        })?;
        self.get_dispatch(&id)
    }

    /// Ids of the succeeded dispatches of the given tasks, the ones whose `conch/<id>` branches hold their work.
    pub fn succeeded_dispatches(&self, task_ids: &[String]) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM dispatches WHERE task_id = ?1 AND status = 'succeeded' ORDER BY created_at, rowid",
        )?;
        let mut out = vec![];
        for t in task_ids {
            for id in stmt.query_map([t], |r| r.get::<_, String>(0))? {
                out.push(id?);
            }
        }
        Ok(out)
    }

    pub fn finish_spawn(
        &mut self,
        id: &str,
        handle: &str,
        worktree: Option<&str>,
        prompt_file: &str,
    ) -> Result<Dispatch, StoreError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE dispatches SET handle = ?2, worktree = ?3, prompt_file = ?4, started_at = ?5 WHERE id = ?1",
                params![id, handle, worktree, prompt_file, now_ms()],
            )?;
            Ok(())
        })?;
        self.get_dispatch(id)
    }

    /// Spawn failed: mark the dispatch failed and give the task back.
    pub fn fail_spawn(&mut self, id: &str) -> Result<(), StoreError> {
        self.write(|tx| {
            let now = now_ms();
            tx.execute(
                "UPDATE dispatches SET status = 'failed', settled_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            tx.execute(
                "UPDATE tasks SET status = 'pending', updated_at = ?2
                 WHERE id = (SELECT task_id FROM dispatches WHERE id = ?1)",
                params![id, now],
            )?;
            Ok(())
        })
    }

    pub fn get_dispatch(&self, id: &str) -> Result<Dispatch, StoreError> {
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM dispatches WHERE id = ?1"),
                [id],
                dispatch_from,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("dispatch {id}")))
    }

    pub fn list_dispatches(
        &self,
        run_id: &str,
        only_running: bool,
    ) -> Result<Vec<Dispatch>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM dispatches WHERE run_id = ?1 AND (?2 = 0 OR status = 'running') ORDER BY created_at, rowid"
        ))?;
        let rows = stmt.query_map(params![run_id, only_running], dispatch_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Worker finished: posts `worker_done` to the coordinator, settles the dispatch and the task atomically.
    /// Unless the dispatch is `keep_open`, its pane is due to close `close_delay_ms` later.
    pub fn settle_dispatch(
        &mut self,
        id: &str,
        outcome: &str,
        body: &str,
        summary: Option<&str>,
        report_path: Option<&str>,
        close_delay_ms: i64,
    ) -> Result<(), StoreError> {
        if outcome != "succeeded" && outcome != "failed" {
            return Err(StoreError::Invalid(format!("unknown outcome {outcome}")));
        }
        self.write(|tx| {
            let (run_id, task_id, status, keep_open): (String, String, String, bool) = tx
                .query_row(
                    "SELECT run_id, task_id, status, keep_open FROM dispatches WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound(format!("dispatch {id}")))?;
            ensure_active(tx, &run_id)?;
            if status != "running" {
                return Err(StoreError::Conflict(format!(
                    "dispatch {id} already settled"
                )));
            }
            if let Some(p) = report_path {
                let other: Option<String> = tx
                    .query_row(
                        "SELECT id FROM dispatches WHERE run_id = ?1 AND id != ?2 AND report_path = ?3",
                        params![run_id, id, p],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(other) = other {
                    return Err(StoreError::Conflict(format!(
                        "report path {p} is already the report of dispatch {other}, write yours elsewhere (default: .conch/{id}.md)"
                    )));
                }
            }
            let now = now_ms();
            tx.execute(
                "UPDATE dispatches SET status = ?2, settled_at = ?3, summary = ?4, report_path = ?5, last_status = NULL,
                 close_at = CASE WHEN keep_open = 0 THEN ?3 + ?6 END WHERE id = ?1",
                params![id, outcome, now, summary, report_path, close_delay_ms],
            )?;
            let task_status = if outcome == "succeeded" {
                "completed"
            } else {
                "failed"
            };
            tx.execute(
                "UPDATE tasks SET status = ?2, updated_at = ?3 WHERE id = ?1",
                params![task_id, task_status, now],
            )?;
            insert_message(
                tx,
                (
                    &run_id,
                    &format!("dispatch:{id}"),
                    &format!("run:{run_id}"),
                    "worker_done",
                ),
                Some(outcome),
                &format!("{body}\n{}", pane_note(id, keep_open, close_delay_ms)),
                None,
            )?;
            Ok(())
        })
    }

    /// Marks a running dispatch stopped (pane closed too) and returns its task to `pending`.
    pub fn stop_dispatch(&mut self, id: &str) -> Result<Dispatch, StoreError> {
        self.write(|tx| {
            let now = now_ms();
            let n = tx.execute(
                "UPDATE dispatches SET status = 'stopped', settled_at = ?2, last_status = NULL, closed_at = COALESCE(closed_at, ?2) WHERE id = ?1 AND status = 'running'",
                params![id, now],
            )?;
            if n == 0 {
                return Err(StoreError::Conflict(format!("dispatch {id} is not running")));
            }
            tx.execute(
                "UPDATE tasks SET status = 'pending', updated_at = ?2
                 WHERE id = (SELECT task_id FROM dispatches WHERE id = ?1)",
                params![id, now],
            )?;
            Ok(())
        })?;
        self.get_dispatch(id)
    }

    /// Claims the pane close for this process. False when another process already closed it.
    pub fn claim_close(&mut self, id: &str) -> Result<bool, StoreError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE dispatches SET closed_at = ?2 WHERE id = ?1 AND closed_at IS NULL",
                params![id, now_ms()],
            )? == 1)
        })
    }

    /// Gives back a claim whose driver stop failed, so a later attempt can retry.
    pub fn unclaim_close(&mut self, id: &str) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute("UPDATE dispatches SET closed_at = NULL WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    /// Pane is no longer wanted open: scheduled to close and not yet closed. `keep_open` panes never are.
    pub fn due_closes(&self, run_id: &str, now: i64) -> Result<Vec<Dispatch>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM dispatches
             WHERE run_id = ?1 AND close_at <= ?2 AND closed_at IS NULL AND keep_open = 0 AND handle IS NOT NULL
             ORDER BY close_at, rowid"
        ))?;
        let rows = stmt.query_map(params![run_id, now], dispatch_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Records that the harness reported `working` at least once since spawn.
    pub fn mark_seen_working(&mut self, id: &str) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute("UPDATE dispatches SET seen_working = 1 WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    /// Whether messages may be typed into the worker: it has been seen working, or `grace_ms` have
    /// passed since it started (harnesses can report `idle` while still booting).
    pub fn delivery_ready(&self, id: &str, grace_ms: i64) -> Result<bool, StoreError> {
        let (seen, since): (bool, i64) = self
            .conn
            .query_row(
                "SELECT seen_working, COALESCE(started_at, created_at) FROM dispatches WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("dispatch {id}")))?;
        Ok(seen || now_ms() - since >= grace_ms)
    }

    /// Keeps the pane open from now on: cancels a scheduled close.
    pub fn set_keep_open(&mut self, id: &str) -> Result<Dispatch, StoreError> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE dispatches SET keep_open = 1, close_at = NULL WHERE id = ?1",
                [id],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("dispatch {id}")));
            }
            Ok(())
        })?;
        self.get_dispatch(id)
    }

    /// Settling clears `last_status`, so a settled dispatch never shows a stale `Working`.
    /// Records a driver status for a running dispatch. A status equal to `last_status` is a no-op.
    /// Returns the message posted to the coordinator, if the status needs its attention. `Exited`
    /// settles the dispatch, so it schedules the pane close like `settle_dispatch` does.
    pub fn apply_status(
        &mut self,
        id: &str,
        status: &WorkerStatus,
        close_delay_ms: i64,
    ) -> Result<Option<i64>, StoreError> {
        let encoded =
            serde_json::to_string(status).map_err(|e| StoreError::Invalid(e.to_string()))?;
        self.write(|tx| {
            let (run_id, cur, last, keep_open): (String, String, Option<String>, bool) = tx
                .query_row(
                    "SELECT run_id, status, last_status, keep_open FROM dispatches WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound(format!("dispatch {id}")))?;
            if matches!(status, WorkerStatus::Working) {
                tx.execute("UPDATE dispatches SET seen_working = 1 WHERE id = ?1", [id])?;
            }
            if cur != "running" || last.as_deref() == Some(encoded.as_str()) {
                return Ok(None);
            }
            tx.execute(
                "UPDATE dispatches SET last_status = ?2 WHERE id = ?1",
                params![id, encoded],
            )?;
            let (kind, subject, body) = match status {
                // Harnesses report `done` at the end of every turn, so it is not a failure.
                WorkerStatus::Done => {
                    // Ending the turn after `conch ask` is what the worker was told to do.
                    let asking: bool = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM messages q
                         WHERE q.from_addr = ?1 AND q.type = 'question'
                           AND NOT EXISTS (SELECT 1 FROM messages r WHERE r.reply_to = q.id))",
                        [format!("dispatch:{id}")],
                        |r| r.get(0),
                    )?;
                    // Pending notes are about to be typed in, so the worker will continue.
                    let pending: bool = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM messages
                         WHERE to_addr = ?1 AND delivered_at IS NULL AND read_at IS NULL)",
                        [format!("dispatch:{id}")],
                        |r| r.get(0),
                    )?;
                    if asking || pending {
                        return Ok(None);
                    }
                    (
                        "status",
                        "worker turn ended".to_string(),
                        format!("dispatch {id} finished a turn without running conch done"),
                    )
                }
                WorkerStatus::Exited { .. } => {
                    // Settle here so later events for this dispatch are ignored.
                    let now = now_ms();
                    tx.execute(
                        "UPDATE dispatches SET status = 'failed', settled_at = ?2, last_status = NULL,
                         close_at = CASE WHEN keep_open = 0 THEN ?2 + ?3 END WHERE id = ?1",
                        params![id, now, close_delay_ms],
                    )?;
                    tx.execute(
                        "UPDATE tasks SET status = 'failed', updated_at = ?2
                         WHERE id = (SELECT task_id FROM dispatches WHERE id = ?1)",
                        params![id, now],
                    )?;
                    (
                        "escalation",
                        "worker exited without reporting".to_string(),
                        format!(
                            "dispatch {id} {status} without running conch done\n{}",
                            pane_note(id, keep_open, close_delay_ms)
                        ),
                    )
                }
                WorkerStatus::Blocked { kind, msg } => (
                    "escalation",
                    format!("worker blocked: {kind}"),
                    format!(
                        "dispatch {id} is blocked ({kind}): {msg}\nLook at its pane with: conch worker-read --dispatch {id}"
                    ),
                ),
                WorkerStatus::Error { msg } => {
                    ("escalation", "worker error".to_string(), msg.clone())
                }
                WorkerStatus::Idle | WorkerStatus::Working | WorkerStatus::Starting => return Ok(None),
            };
            let mid = insert_message(
                tx,
                (
                    &run_id,
                    &format!("dispatch:{id}"),
                    &format!("run:{run_id}"),
                    kind,
                ),
                Some(&subject),
                &body,
                None,
            )?;
            Ok(Some(mid))
        })
    }
}
