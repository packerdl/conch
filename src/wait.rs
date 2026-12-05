//! `check --wait`: poll the mailbox, and for a coordinator fold driver events into messages.
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::driver::{self, WorkerStatus};
use crate::error::CliError;
use crate::model::{Handle, Message};
use crate::output::fmt_elapsed;
use crate::store::{Store, now_ms};
use crate::{delivery, reap};

const POLL: Duration = Duration::from_millis(250);
/// Re-read driver status this often: some transitions (e.g. a trust prompt before the harness
/// reports status) never arrive as events.
const RESYNC: Duration = Duration::from_secs(5);

pub struct Wait<'a> {
    pub run_id: &'a str,
    pub addr: &'a str,
    /// Only coordinators watch driver events.
    pub coordinator: bool,
    pub types: &'a [String],
    pub peek: bool,
    pub timeout: Duration,
    pub driver: &'a str,
    pub db: &'a Path,
}

impl Wait<'_> {
    /// Records a status, schedules the pane close if it settled the dispatch, and delivers pending
    /// messages once the worker is idle (never while blocked on a dialog).
    fn apply(&self, store: &mut Store, id: &str, status: &WorkerStatus) -> anyhow::Result<()> {
        let posted = store.apply_status(id, status, reap::delay_ms())?;
        if matches!(status, WorkerStatus::Exited { .. }) && posted.is_some() {
            reap::schedule(store, self.db, id, false);
        }
        if let WorkerStatus::Idle | WorkerStatus::Done = status
            && let Err(e) = delivery::deliver(store, id)
        {
            eprintln!("conch: could not deliver messages to {id}: {e:#}");
        }
        Ok(())
    }

    /// Polls the driver for every watched worker; `apply_status` ignores repeats.
    fn resync(&self, store: &mut Store, by_handle: &HashMap<Handle, String>) -> anyhow::Result<()> {
        if let Ok(drv) = driver::select(self.driver) {
            for (h, id) in by_handle {
                if let Ok(status) = drv.status(h) {
                    self.apply(store, id, &status)?;
                }
            }
        }
        Ok(())
    }

    /// `; still running: dsp_x (opencode, 3m12s), ...` or `; no workers running` for a coordinator, else empty.
    fn outstanding(&self, store: &Store) -> String {
        if !self.coordinator {
            return String::new();
        }
        let running = match store.list_dispatches(self.run_id, true) {
            Ok(r) if !r.is_empty() => r,
            _ => return "; no workers running".into(),
        };
        let items: Vec<String> = running
            .iter()
            .map(|d| {
                let ms = now_ms() - d.started_at.unwrap_or(d.created_at);
                format!("{} ({}, {})", d.id, d.agent, fmt_elapsed(ms))
            })
            .collect();
        format!("; still running: {}", items.join(", "))
    }

    pub fn run(&self, store: &mut Store) -> anyhow::Result<Vec<Message>> {
        let deadline = Instant::now() + self.timeout;
        let mut by_handle: HashMap<Handle, String> = HashMap::new();
        let mut rx = None;
        if self.coordinator {
            for d in store.list_dispatches(self.run_id, true)? {
                if d.driver == self.driver
                    && let Some(h) = d.handle
                {
                    by_handle.insert(Handle(h), d.id);
                }
            }
            // A worker may have finished while nobody was waiting, so no event will ever arrive for it.
            self.resync(store, &by_handle)?;
            if !by_handle.is_empty() {
                let handles: Vec<Handle> = by_handle.keys().cloned().collect();
                let (tx, r) = mpsc::channel();
                let name = self.driver.to_string();
                // Detached on purpose: a blocking events() must not delay the timeout exit.
                thread::spawn(move || {
                    let res = driver::select(&name).and_then(|d| d.events(&handles, tx));
                    if let Err(e) = res {
                        eprintln!("conch: driver events: {e}");
                    }
                });
                rx = Some(r);
            }
        }
        let mut last_sync = Instant::now();
        loop {
            if self.coordinator {
                reap::reap_due(store, self.run_id);
                if last_sync.elapsed() >= RESYNC {
                    self.resync(store, &by_handle)?;
                    last_sync = Instant::now();
                }
            }
            let msgs = store.inbox(self.addr, self.types, self.peek)?;
            if !msgs.is_empty() {
                return Ok(msgs);
            }
            // Re-checked every pass: the last worker may settle without leaving a message.
            if self.coordinator && store.list_dispatches(self.run_id, true)?.is_empty() {
                return Err(CliError::NothingToWait.into());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(CliError::Timeout(self.outstanding(store)).into());
            }
            let step = left.min(POLL);
            let mut gone = false;
            match &rx {
                Some(r) => match r.recv_timeout(step) {
                    Ok((h, status)) => {
                        if let Some(id) = by_handle.get(&h) {
                            self.apply(store, id, &status)?;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => gone = true,
                },
                None => thread::sleep(step),
            }
            if gone {
                rx = None;
            }
        }
    }
}
