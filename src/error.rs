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
    /// A coordinator's `check --wait` with no running worker and no message: nothing can arrive.
    #[error("nothing to wait for; no workers running")]
    NothingToWait,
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

/// The `--json` form of a failure: first message line plus the remaining lines as details.
pub fn error_json(e: &anyhow::Error, code: i32) -> serde_json::Value {
    let text = format!("{e:#}");
    let mut lines = text.lines();
    let kind = match code {
        2 => "usage",
        3 => "not_found",
        4 => "timeout",
        5 => "conflict",
        _ => "error",
    };
    let first = lines.next().unwrap_or_default();
    // The kind already says it, so drop a duplicate "conflict: " style prefix from the message.
    let dup = match kind {
        "conflict" => "conflict: ",
        "not_found" => "not found: ",
        "usage" => "invalid: ",
        _ => "",
    };
    serde_json::json!({"error": {
        "code": code,
        "kind": kind,
        "message": first.strip_prefix(dup).unwrap_or(first),
        "details": lines.map(str::trim_start).collect::<Vec<_>>(),
    }})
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
            CliError::Timeout(_) | CliError::NothingToWait => 4,
            CliError::PaneClosed(_) => 3,
        };
    }
    match e.downcast_ref::<DriverError>() {
        Some(DriverError::NotFound(_)) => 3,
        Some(DriverError::UnknownDriver(_)) => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_message_drops_a_prefix_that_repeats_the_kind() {
        let e = anyhow::Error::from(StoreError::NotFound("task t".into()));
        let v = error_json(&e, 3);
        assert_eq!(v["error"]["message"], "task t");
        let e = anyhow::anyhow!("conflict: run r\n  - task t");
        let v = error_json(&e, 5);
        assert_eq!(v["error"]["message"], "run r");
        assert_eq!(v["error"]["details"][0], "- task t");
        let v = error_json(&anyhow::Error::from(CliError::Timeout("; x".into())), 4);
        assert_eq!(v["error"]["message"], "timed out; x");
    }
}
