//! Delayed pane close. A settled dispatch gets `close_at`, a detached reaper closes the pane then, and
//! every `check`, `worker-list`, `worker-show` and `run-show` closes whatever is overdue as a backstop.
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::driver::{self, Handle};
use crate::error::DriverError;
use crate::model::Dispatch;
use crate::store::{Store, now_ms};

const DEFAULT_DELAY_SECS: i64 = 120;

/// `CONCH_CLOSE_DELAY` seconds, default 120. 0 closes as soon as the dispatch settles.
pub fn delay_ms() -> i64 {
    let secs = std::env::var("CONCH_CLOSE_DELAY")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|s| *s >= 0)
        .unwrap_or(DEFAULT_DELAY_SECS);
    secs * 1000
}

/// A pane counts as closed once conch closed it, or when no pane was ever spawned.
pub fn is_closed(d: &Dispatch) -> bool {
    d.closed_at.is_some() || d.handle.is_none()
}

fn handle_of(d: &Dispatch) -> Option<Handle> {
    d.handle.clone().map(Handle)
}

/// Asks the driver to close the pane. A pane the driver no longer knows counts as closed.
pub fn driver_stop(d: &Dispatch) -> anyhow::Result<()> {
    let Some(h) = handle_of(d) else {
        return Err(crate::error::StoreError::Conflict(format!(
            "dispatch {} has no handle yet",
            d.id
        ))
        .into());
    };
    match driver::select(&d.driver)?.stop(&h) {
        Ok(()) | Err(DriverError::NotFound(_)) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Closes a dispatch's pane and records `closed_at`. No-op when it is already closed or never spawned.
pub fn close_pane(store: &mut Store, d: &Dispatch) -> anyhow::Result<()> {
    // Claim first so the detached reaper and a backstop reap never both stop the same pane.
    if is_closed(d) || !store.claim_close(&d.id)? {
        return Ok(());
    }
    if let Err(e) = driver_stop(d) {
        store.unclaim_close(&d.id)?;
        return Err(e);
    }
    Ok(())
}

/// Closes one overdue pane, unless a person is looking at it: then it is kept open for good.
fn reap_one(store: &mut Store, d: &Dispatch) -> anyhow::Result<()> {
    let focused = handle_of(d)
        .zip(driver::select(&d.driver).ok())
        .is_some_and(|(h, drv)| drv.focused(&h).unwrap_or(false));
    if focused {
        store.set_keep_open(&d.id)?;
        return Ok(());
    }
    close_pane(store, d)
}

/// Closes every pane of the run whose `close_at` has passed. Failures are logged, not fatal.
pub fn reap_due(store: &mut Store, run_id: &str) {
    let due = match store.due_closes(run_id, now_ms()) {
        Ok(d) => d,
        Err(e) => return eprintln!("conch: could not look for panes to close: {e}"),
    };
    for d in due {
        if let Err(e) = reap_one(store, &d) {
            eprintln!("conch: could not close pane of {}: {e:#}", d.id);
        }
    }
}

/// Called right after a dispatch settled. `from_worker` is true when the settling process runs inside
/// the pane (`conch done`), which must not close its own pane, so it always hands over to a reaper.
pub fn schedule(store: &mut Store, db: &Path, id: &str, from_worker: bool) {
    let result = store
        .get_dispatch(id)
        .map_err(anyhow::Error::from)
        .and_then(|d| {
            let Some(at) = d.close_at.filter(|_| !d.keep_open) else {
                return Ok(());
            };
            if !from_worker && at <= now_ms() {
                reap_one(store, &d)
            } else {
                spawn_reaper(db, id)
            }
        });
    if let Err(e) = result {
        eprintln!("conch: could not schedule closing the pane of {id}: {e:#}");
    }
}

/// Starts `conch worker-reap` in its own process group with no stdio, so it outlives this process and
/// the pane (and its process group) this process may be running in.
fn spawn_reaper(db: &Path, id: &str) -> anyhow::Result<()> {
    Command::new(std::env::current_exe()?)
        .args(["worker-reap", "--dispatch", id])
        .env("CONCH_DB", db)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok(())
}

/// The reaper: sleeps until `close_at`, then closes the pane if it is still due. Gives up when the
/// pane is closed, kept open, or the database is gone.
pub fn run_reaper(store: &mut Store, db: &Path, id: &str) -> anyhow::Result<()> {
    loop {
        let d = store.get_dispatch(id)?;
        let Some(at) = d.close_at.filter(|_| !d.keep_open && !is_closed(&d)) else {
            return Ok(());
        };
        let left = at - now_ms();
        if left <= 0 {
            return reap_one(store, &d);
        }
        if !db.exists() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(left.min(1000) as u64));
    }
}
