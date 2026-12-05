use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const TASK_STATUSES: [&str; 5] = ["pending", "dispatched", "completed", "failed", "cancelled"];
pub const MESSAGE_TYPES: [&str; 6] = [
    "status",
    "question",
    "reply",
    "worker_done",
    "escalation",
    "note",
];

#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub id: String,
    pub objective: String,
    pub status: String,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Task {
    pub id: String,
    pub run_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub spec: String,
    pub status: String,
    pub note: Option<String>,
    pub deps: Vec<String>,
    /// A pending gate holds the task back.
    pub gated: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Dispatch {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub agent: String,
    pub driver: String,
    pub handle: Option<String>,
    pub worktree: Option<String>,
    pub prompt_file: Option<String>,
    pub status: String,
    /// The last driver status seen, as a JSON value (stored encoded, decoded on read).
    pub last_status: Option<serde_json::Value>,
    pub retry_of: Option<String>,
    /// Never close the pane automatically.
    pub keep_open: bool,
    pub summary: Option<String>,
    pub report_path: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub settled_at: Option<i64>,
    /// When conch closed the pane, if it did.
    pub closed_at: Option<i64>,
    /// When the pane is due to close, set when the dispatch settles (never for `keep_open`).
    pub close_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub id: i64,
    pub run_id: String,
    pub from_addr: String,
    pub to_addr: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub subject: Option<String>,
    pub body: String,
    pub reply_to: Option<i64>,
    pub created_at: i64,
    /// When the text was typed into the worker's terminal, or the recipient read it.
    pub delivered_at: Option<i64>,
    pub read_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Gate {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub question: String,
    pub options: Vec<String>,
    pub status: String,
    pub choice: Option<String>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

/// Opaque driver-owned identifier of a spawned worker.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Handle(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnSpec {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub label: String,
}

/// Serialized in lowercase, matching the text output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerStatus {
    /// Nothing reported yet: the harness has not started. Never counts as `working`.
    #[serde(alias = "Starting")]
    Starting,
    // Aliases read rows written before the switch to lowercase.
    #[serde(alias = "Working")]
    Working,
    #[serde(alias = "Idle")]
    Idle,
    #[serde(alias = "Blocked")]
    Blocked { kind: String, msg: String },
    #[serde(alias = "Done")]
    Done,
    #[serde(alias = "Error")]
    Error { msg: String },
    #[serde(alias = "Exited")]
    Exited { code: Option<i32> },
}

impl std::fmt::Display for WorkerStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Starting => write!(f, "starting"),
            Self::Working => write!(f, "working"),
            Self::Idle => write!(f, "idle"),
            Self::Blocked { kind, msg } => write!(f, "blocked ({kind}): {msg}"),
            Self::Done => write!(f, "done"),
            Self::Error { msg } => write!(f, "error: {msg}"),
            Self::Exited { code: Some(c) } => write!(f, "exited with code {c}"),
            Self::Exited { code: None } => write!(f, "exited"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WorkerStatus;

    #[test]
    fn status_reads_old_capitalized_rows() {
        let old: WorkerStatus = serde_json::from_str(r#""Working""#).unwrap();
        assert_eq!(old, WorkerStatus::Working);
        let old: WorkerStatus = serde_json::from_str(r#"{"Exited":{"code":1}}"#).unwrap();
        assert_eq!(old, WorkerStatus::Exited { code: Some(1) });
        assert_eq!(
            serde_json::to_string(&WorkerStatus::Idle).unwrap(),
            r#""idle""#
        );
        let old: WorkerStatus = serde_json::from_str(r#""Starting""#).unwrap();
        assert_eq!(old, WorkerStatus::Starting);
        assert_eq!(WorkerStatus::Starting.to_string(), "starting");
    }
}
