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
    /// Keep the pane open after `worker_done` is reported.
    pub keep_open: bool,
    pub summary: Option<String>,
    pub report_path: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub settled_at: Option<i64>,
    /// When orch closed the pane, if it did.
    pub closed_at: Option<i64>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkerStatus {
    Working,
    Idle,
    Blocked { kind: String, msg: String },
    Done,
    Error { msg: String },
    Exited { code: Option<i32> },
}
