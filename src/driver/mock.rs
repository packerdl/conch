use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use serde::{Deserialize, Serialize};

use super::{Driver, Handle, SpawnSpec, WorkerStatus};
use crate::error::DriverError;

/// File-backed mock so separate `conch` processes (and tests) share state via `$CONCH_MOCK_DIR/state.json`.
/// Tests script behavior by editing `statuses`.
/// shortcut: read-modify-write without a file lock, fine for sequential test steps, add flock if tests go parallel.
pub struct MockDriver {
    dir: PathBuf,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct MockState {
    pub next: u64,
    pub spawned: Vec<Spawned>,
    pub sent: Vec<Sent>,
    pub statuses: BTreeMap<String, WorkerStatus>,
    pub stopped: Vec<String>,
    /// Handles whose pane a person is looking at.
    #[serde(default)]
    pub focused: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spawned {
    pub handle: String,
    pub spec: SpawnSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sent {
    pub handle: String,
    pub text: String,
}

fn failed(e: impl std::fmt::Display) -> DriverError {
    DriverError::Failed(e.to_string())
}

impl MockState {
    pub fn load(dir: &Path) -> Result<Self, DriverError> {
        match std::fs::read_to_string(dir.join("state.json")) {
            Ok(s) => serde_json::from_str(&s).map_err(failed),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(failed(e)),
        }
    }

    pub fn save(&self, dir: &Path) -> Result<(), DriverError> {
        std::fs::create_dir_all(dir).map_err(failed)?;
        let tmp = dir.join(format!("state.json.{}", std::process::id()));
        std::fs::write(&tmp, serde_json::to_string_pretty(self).map_err(failed)?)
            .map_err(failed)?;
        std::fs::rename(tmp, dir.join("state.json")).map_err(failed)
    }
}

impl MockDriver {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn from_env() -> Result<Self, DriverError> {
        std::env::var("CONCH_MOCK_DIR")
            .map(Self::new)
            .map_err(|_| failed("CONCH_MOCK_DIR is not set"))
    }

    fn known(state: &MockState, h: &Handle) -> Result<(), DriverError> {
        if state.spawned.iter().any(|s| s.handle == h.0) {
            Ok(())
        } else {
            Err(DriverError::NotFound(format!("handle {}", h.0)))
        }
    }
}

impl Driver for MockDriver {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn spawn(&self, spec: &SpawnSpec) -> Result<Handle, DriverError> {
        let mut st = MockState::load(&self.dir)?;
        st.next += 1;
        let handle = format!("mock-{}", st.next);
        st.spawned.push(Spawned {
            handle: handle.clone(),
            spec: spec.clone(),
        });
        st.save(&self.dir)?;
        Ok(Handle(handle))
    }

    fn send(&self, h: &Handle, text: &str) -> Result<(), DriverError> {
        let mut st = MockState::load(&self.dir)?;
        Self::known(&st, h)?;
        st.sent.push(Sent {
            handle: h.0.clone(),
            text: text.to_string(),
        });
        st.save(&self.dir)
    }

    fn read(&self, h: &Handle, lines: usize) -> Result<String, DriverError> {
        let st = MockState::load(&self.dir)?;
        Self::known(&st, h)?;
        let texts: Vec<&str> = st
            .sent
            .iter()
            .filter(|s| s.handle == h.0)
            .map(|s| s.text.as_str())
            .collect();
        Ok(texts[texts.len().saturating_sub(lines)..].join("\n"))
    }

    fn stop(&self, h: &Handle) -> Result<(), DriverError> {
        let mut st = MockState::load(&self.dir)?;
        Self::known(&st, h)?;
        st.stopped.push(h.0.clone());
        st.statuses
            .insert(h.0.clone(), WorkerStatus::Exited { code: None });
        st.save(&self.dir)
    }

    fn focused(&self, h: &Handle) -> Result<bool, DriverError> {
        let st = MockState::load(&self.dir)?;
        Self::known(&st, h)?;
        Ok(st.focused.contains(&h.0))
    }

    fn status(&self, h: &Handle) -> Result<WorkerStatus, DriverError> {
        let st = MockState::load(&self.dir)?;
        Self::known(&st, h)?;
        Ok(st
            .statuses
            .get(&h.0)
            .cloned()
            .unwrap_or(WorkerStatus::Working))
    }

    /// Emits every scripted status for the given handles, then returns.
    fn events(
        &self,
        handles: &[Handle],
        tx: Sender<(Handle, WorkerStatus)>,
    ) -> Result<(), DriverError> {
        let st = MockState::load(&self.dir)?;
        for h in handles {
            if let Some(s) = st.statuses.get(&h.0)
                && tx.send((h.clone(), s.clone())).is_err()
            {
                break;
            }
        }
        Ok(())
    }
}
