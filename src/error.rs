use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid: {0}")]
    Invalid(String),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Migration(#[from] rusqlite_migration::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Error)]
pub enum DriverError {
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("unknown driver: {0}")]
    UnknownDriver(String),
    #[error("driver not found: {0}")]
    NotFound(String),
    #[error("driver failed: {0}")]
    Failed(String),
}

#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    Usage(String),
    #[error("conflict: {0}")]
    Conflict(String),
    /// Holds what is still outstanding, empty or starting with `; `.
    #[error("timed out{0}")]
    Timeout(String),
    #[error("{0} pane closed")]
    PaneClosed(String),
}

/// A driver error for dispatch `id`, where "the driver no longer knows the pane" reads as a closed pane.
pub fn pane_gone(id: &str, e: DriverError) -> anyhow::Error {
    match e {
        DriverError::NotFound(_) => CliError::PaneClosed(id.to_string()).into(),
        e => e.into(),
    }
}

/// Maps an error to the exit codes in the design: 2 usage, 3 not found, 4 timeout, 5 conflict, 1 other.
pub fn exit_code(e: &anyhow::Error) -> i32 {
    if let Some(s) = e.downcast_ref::<StoreError>() {
        return match s {
            StoreError::NotFound(_) => 3,
            StoreError::Conflict(_) => 5,
            StoreError::Invalid(_) => 2,
            _ => 1,
        };
    }
    if let Some(c) = e.downcast_ref::<CliError>() {
        return match c {
            CliError::Usage(_) => 2,
            CliError::Conflict(_) => 5,
            CliError::Timeout(_) => 4,
            CliError::PaneClosed(_) => 3,
        };
    }
    match e.downcast_ref::<DriverError>() {
        Some(DriverError::NotFound(_)) => 3,
        Some(DriverError::UnknownDriver(_)) => 2,
        _ => 1,
    }
}
