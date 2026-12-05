//! Typing pending messages into a worker's terminal once it is waiting for input.
use crate::driver::{self, Handle, WorkerStatus};
use crate::error::pane_gone;
use crate::model::Message;
use crate::store::Store;

/// Inline text for one short single-line message, else a pointer to `conch check`.
fn text(pending: &[Message]) -> String {
    match pending {
        [m] if m.body.len() < 1024 && !m.body.contains('\n') => {
            if m.kind == "reply" {
                format!("Reply to your question: {}", m.body)
            } else {
                let from = if m.from_addr.starts_with("run:") {
                    "coordinator"
                } else {
                    &m.from_addr
                };
                format!("Note from {from}: {}", m.body)
            }
        }
        _ => "You have new conch messages. Run: conch check".to_string(),
    }
}

/// How long after start a worker may receive messages without having been seen `working`.
fn grace_ms() -> i64 {
    std::env::var("CONCH_DELIVERY_GRACE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30_000)
}

/// If the running worker `dispatch_id` is Idle or Done and has undelivered messages, types them in and
/// sets `delivered_at`. A Working, Starting or Blocked worker keeps them pending (typing into a blocked
/// worker would answer its permission dialog), and so does a worker with an unanswered question, and one never seen `working` until the grace
/// period after start has passed. Returns whether anything was typed.
pub fn deliver(store: &mut Store, dispatch_id: &str) -> anyhow::Result<bool> {
    let pending = store.undelivered(dispatch_id)?;
    if pending.is_empty() {
        return Ok(false);
    }
    // A worker waiting on its question gets everything together once the reply is stored.
    if store.has_open_question(dispatch_id)? {
        return Ok(false);
    }
    let d = store.get_dispatch(dispatch_id)?;
    let Some(h) = d.handle.map(Handle).filter(|_| d.status == "running") else {
        return Ok(false);
    };
    let drv = driver::select(&d.driver)?;
    let status = drv.status(&h).map_err(|e| pane_gone(dispatch_id, e))?;
    if status == WorkerStatus::Working {
        store.mark_seen_working(dispatch_id)?;
    }
    if let WorkerStatus::Idle | WorkerStatus::Done = status
        && store.delivery_ready(dispatch_id, grace_ms())?
    {
        drv.send(&h, &text(&pending))
            .map_err(|e| pane_gone(dispatch_id, e))?;
        let ids: Vec<i64> = pending.iter().map(|m| m.id).collect();
        store.mark_delivered(&ids)?;
        return Ok(true);
    }
    Ok(false)
}
