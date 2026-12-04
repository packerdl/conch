//! `check --wait`: poll the mailbox, and for a coordinator fold driver events into messages.
use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::driver;
use crate::error::CliError;
use crate::model::{Handle, Message};
use crate::store::Store;

const POLL: Duration = Duration::from_millis(250);

pub struct Wait<'a> {
    pub run_id: &'a str,
    pub addr: &'a str,
    /// Only coordinators watch driver events.
    pub coordinator: bool,
    pub types: &'a [String],
    pub peek: bool,
    pub timeout: Duration,
    pub driver: &'a str,
}

impl Wait<'_> {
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
            if let Ok(drv) = driver::select(self.driver) {
                for (h, id) in &by_handle {
                    if let Ok(status) = drv.status(h) {
                        store.apply_status(id, &status)?;
                    }
                }
            }
            if !by_handle.is_empty() {
                let handles: Vec<Handle> = by_handle.keys().cloned().collect();
                let (tx, r) = mpsc::channel();
                let name = self.driver.to_string();
                // Detached on purpose: a blocking events() must not delay the timeout exit.
                thread::spawn(move || {
                    let res = driver::select(&name).and_then(|d| d.events(&handles, tx));
                    if let Err(e) = res {
                        eprintln!("orch: driver events: {e}");
                    }
                });
                rx = Some(r);
            }
        }
        loop {
            let msgs = store.inbox(self.addr, self.types, self.peek)?;
            if !msgs.is_empty() {
                return Ok(msgs);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(CliError::Timeout.into());
            }
            let step = left.min(POLL);
            let mut gone = false;
            match &rx {
                Some(r) => match r.recv_timeout(step) {
                    Ok((h, status)) => {
                        if let Some(id) = by_handle.get(&h) {
                            store.apply_status(id, &status)?;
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
