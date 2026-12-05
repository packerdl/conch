use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Store, ensure_active, now_ms};
use crate::error::StoreError;
use crate::model::{MESSAGE_TYPES, Message};

const COLS: &str = "id, run_id, from_addr, to_addr, type, subject, body, reply_to, created_at, delivered_at, read_at";

fn message_from(r: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get("id")?,
        run_id: r.get("run_id")?,
        from_addr: r.get("from_addr")?,
        to_addr: r.get("to_addr")?,
        kind: r.get("type")?,
        subject: r.get("subject")?,
        body: r.get("body")?,
        reply_to: r.get("reply_to")?,
        created_at: r.get("created_at")?,
        delivered_at: r.get("delivered_at")?,
        read_at: r.get("read_at")?,
    })
}

/// A worker whose dispatch left `running` (done, stopped, failed) may not post any more.
fn ensure_running(conn: &Connection, dispatch_id: &str) -> Result<(), StoreError> {
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM dispatches WHERE id = ?1",
            [dispatch_id],
            |r| r.get(0),
        )
        .optional()?;
    match status.as_deref() {
        Some("running") | None => Ok(()),
        Some(_) => Err(StoreError::Conflict(format!(
            "dispatch {dispatch_id} already settled"
        ))),
    }
}

/// Shared by every write path that posts a message inside its own transaction.
pub(super) fn insert_message(
    conn: &Connection,
    m: (&str, &str, &str, &str),
    subject: Option<&str>,
    body: &str,
    reply_to: Option<i64>,
) -> rusqlite::Result<i64> {
    let (run_id, from, to, kind) = m;
    conn.execute(
        "INSERT INTO messages (run_id, from_addr, to_addr, type, subject, body, reply_to, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![run_id, from, to, kind, subject, body, reply_to, now_ms()],
    )?;
    Ok(conn.last_insert_rowid())
}

fn unread(conn: &Connection, addr: &str, types: &[String]) -> Result<Vec<Message>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLS} FROM messages WHERE to_addr = ?1 AND read_at IS NULL ORDER BY id"
    ))?;
    let all = stmt.query_map([addr], message_from)?;
    let mut out = vec![];
    for m in all {
        let m = m?;
        if types.is_empty() || types.contains(&m.kind) {
            out.push(m);
        }
    }
    Ok(out)
}

impl Store {
    pub fn send_message(
        &mut self,
        (run_id, from, to, kind): (&str, &str, &str, &str),
        subject: Option<&str>,
        body: &str,
        reply_to: Option<i64>,
    ) -> Result<Message, StoreError> {
        if !MESSAGE_TYPES.contains(&kind) {
            return Err(StoreError::Invalid(format!(
                "unknown message type {kind}, expected one of {}",
                MESSAGE_TYPES.join(", ")
            )));
        }
        if !(to.starts_with("run:") || to.starts_with("dispatch:")) {
            return Err(StoreError::Invalid(format!(
                "address {to} must be run:<id> or dispatch:<id>"
            )));
        }
        let id = self.write(|tx| {
            ensure_active(tx, run_id)?;
            if let Some(d) = from.strip_prefix("dispatch:") {
                ensure_running(tx, d)?;
            }
            // A message to a settled worker would never be read, so a reply to one fails the same way.
            if let Some(d) = to.strip_prefix("dispatch:") {
                ensure_running(tx, d)?;
            }
            Ok(insert_message(
                tx,
                (run_id, from, to, kind),
                subject,
                body,
                reply_to,
            )?)
        })?;
        self.get_message(id)
    }

    pub fn get_message(&self, id: i64) -> Result<Message, StoreError> {
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM messages WHERE id = ?1"),
                [id],
                message_from,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("message {id}")))
    }

    pub fn unread_count(&self, addr: &str) -> Result<usize, StoreError> {
        Ok(unread(&self.conn, addr, &[])?.len())
    }

    /// Unread messages for `addr` (optionally filtered by type). Marks them read unless `peek`.
    pub fn inbox(
        &mut self,
        addr: &str,
        types: &[String],
        peek: bool,
    ) -> Result<Vec<Message>, StoreError> {
        if peek {
            return unread(&self.conn, addr, types);
        }
        self.write(|tx| {
            let mut msgs = unread(tx, addr, types)?;
            let now = now_ms();
            for m in &mut msgs {
                tx.execute(
                    "UPDATE messages SET read_at = ?2, delivered_at = COALESCE(delivered_at, ?2) WHERE id = ?1",
                    params![m.id, now],
                )?;
                m.read_at = Some(now);
                m.delivered_at.get_or_insert(now);
            }
            Ok(msgs)
        })
    }

    /// Every message to `addr`, oldest first, read or not.
    pub fn list_messages(&self, addr: &str) -> Result<Vec<Message>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM messages WHERE to_addr = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([addr], message_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Messages for a worker that were neither typed into its terminal nor read by it.
    pub fn undelivered(&self, dispatch_id: &str) -> Result<Vec<Message>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM messages
             WHERE to_addr = ?1 AND delivered_at IS NULL AND read_at IS NULL ORDER BY id"
        ))?;
        let rows = stmt.query_map([format!("dispatch:{dispatch_id}")], message_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether the worker asked a question nobody has replied to yet.
    pub fn has_open_question(&self, dispatch_id: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages q
             WHERE q.from_addr = ?1 AND q.type = 'question'
               AND NOT EXISTS (SELECT 1 FROM messages r WHERE r.reply_to = q.id))",
            [format!("dispatch:{dispatch_id}")],
            |r| r.get(0),
        )?)
    }

    /// Undelivered messages addressed to any of the run's workers, settled ones too (those were lost).
    pub fn undelivered_to_workers(&self, run_id: &str) -> Result<usize, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM messages m JOIN dispatches d ON m.to_addr = 'dispatch:' || d.id
             WHERE m.run_id = ?1 AND m.delivered_at IS NULL AND m.read_at IS NULL",
            [run_id],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    pub fn mark_delivered(&mut self, ids: &[i64]) -> Result<(), StoreError> {
        self.write(|tx| {
            for id in ids {
                tx.execute(
                    "UPDATE messages SET delivered_at = COALESCE(delivered_at, ?2) WHERE id = ?1",
                    params![id, now_ms()],
                )?;
            }
            Ok(())
        })
    }
}
