//! Terminal control behind a swappable trait. Depends on `model` only.
pub mod mock;
pub mod rex;

use std::sync::mpsc::Sender;

pub use crate::model::{Handle, SpawnSpec, WorkerStatus};

use crate::error::DriverError;

pub trait Driver {
    fn name(&self) -> &'static str;
    fn spawn(&self, spec: &SpawnSpec) -> Result<Handle, DriverError>;
    /// Types text and submits it.
    fn send(&self, h: &Handle, text: &str) -> Result<(), DriverError>;
    fn read(&self, h: &Handle, lines: usize) -> Result<String, DriverError>;
    fn stop(&self, h: &Handle) -> Result<(), DriverError>;
    /// Whether a person is looking at the pane right now. Drivers that cannot tell say no.
    fn focused(&self, _h: &Handle) -> Result<bool, DriverError> {
        Ok(false)
    }
    /// Current status, for polling and dedupe.
    fn status(&self, h: &Handle) -> Result<WorkerStatus, DriverError>;
    /// Blocks while emitting status changes. Run on a thread.
    fn events(
        &self,
        handles: &[Handle],
        tx: Sender<(Handle, WorkerStatus)>,
    ) -> Result<(), DriverError>;
}

/// Builds a driver by name (`CONCH_DRIVER` or a dispatch's stored `driver` column).
pub fn select(name: &str) -> Result<Box<dyn Driver>, DriverError> {
    match name {
        "rex" => Ok(Box::new(rex::RexDriver)),
        "mock" => Ok(Box::new(mock::MockDriver::from_env()?)),
        other => Err(DriverError::UnknownDriver(other.to_string())),
    }
}
