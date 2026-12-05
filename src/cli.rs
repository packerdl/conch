use std::path::PathBuf;
use std::str::FromStr;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "conch", version, about = "Coordinate coding agents")]
pub struct Cli {
    /// Print JSON instead of human text
    #[arg(long, global = true, help_heading = "Global options")]
    pub json: bool,
    /// SQLite database path (default: $XDG_STATE_HOME/conch/conch.db, else ~/.local/state/conch/conch.db)
    #[arg(long, global = true, env = "CONCH_DB", help_heading = "Global options")]
    pub db: Option<PathBuf>,
    /// Run id (default: the single active run)
    #[arg(
        long,
        global = true,
        env = "CONCH_RUN",
        help_heading = "Global options"
    )]
    pub run: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Create an active run and print its id
    RunCreate {
        /// What this run is meant to achieve
        #[arg(long)]
        objective: String,
    },
    /// List all runs
    RunList,
    /// Show a run with task, worker, gate and unread message counts
    RunShow,
    /// Close the run and every worker pane still open (refuses with open work unless --force)
    RunClose {
        /// Stop running workers and cancel unfinished tasks, then close
        #[arg(long)]
        force: bool,
    },
    /// Create a task, optionally depending on other tasks
    TaskCreate(TaskCreate),
    /// List tasks of the run
    TaskList {
        /// Only tasks that can start now (pending, deps completed, no pending gate, run active)
        #[arg(long)]
        ready: bool,
        /// Only tasks with this status
        #[arg(long)]
        status: Option<String>,
    },
    /// Change a task's status or note
    TaskUpdate {
        /// Task id
        #[arg(long)]
        task: String,
        /// New status: pending, dispatched, completed, failed or cancelled (manual correction, normal flow sets it)
        #[arg(long)]
        status: Option<String>,
        /// Free-form note to store on the task
        #[arg(long)]
        note: Option<String>,
    },
    /// Start a worker agent on a task in a terminal pane
    WorkerStart(WorkerStart),
    /// List the run's workers with their live status or pane state
    WorkerList,
    /// Show one worker: task, worktree, branch, duration, summary, report and pane state
    WorkerShow {
        /// Dispatch id
        #[arg(long)]
        dispatch: String,
        /// Print the exact prompt text conch sent to the worker instead
        #[arg(long)]
        prompt: bool,
    },
    /// Print the tail of a worker's terminal
    WorkerRead {
        /// Dispatch id
        #[arg(long)]
        dispatch: String,
        /// How many trailing lines to read
        #[arg(long, default_value_t = 50)]
        lines: usize,
        /// Keep box-drawing lines and repeated blank lines
        #[arg(long)]
        raw: bool,
    },
    /// Close a worker's pane now (a running worker becomes stopped, a settled one keeps its status)
    WorkerStop {
        /// Dispatch id
        #[arg(long)]
        dispatch: String,
    },
    /// Cancel a scheduled pane close and never close this worker's pane automatically
    WorkerKeepOpen {
        /// Dispatch id
        #[arg(long)]
        dispatch: String,
    },
    /// Internal: wait until a settled worker's pane is due, then close it
    #[command(hide = true)]
    WorkerReap {
        /// Dispatch id
        #[arg(long)]
        dispatch: String,
    },
    /// Send a message to a run or dispatch mailbox (typed into an idle worker, else delivered when it next idles)
    Send(Send),
    /// Worker only: report the task finished and settle the dispatch
    Done {
        /// Result of the task
        #[arg(long)]
        outcome: Outcome,
        /// Path of a report file the coordinator should read
        #[arg(long)]
        report: Option<PathBuf>,
        /// What changed or failed, with evidence
        #[arg(long)]
        summary: Option<String>,
    },
    /// Worker only: ask the coordinator a question
    Ask {
        /// The question
        #[arg(long)]
        question: String,
        /// Allowed answers, comma separated
        #[arg(long, value_delimiter = ',')]
        options: Vec<String>,
    },
    /// Answer a message and nudge the asking worker
    Reply {
        /// Id of the message being answered
        #[arg(long)]
        id: i64,
        /// The answer
        #[arg(long)]
        body: String,
    },
    /// List every message sent to an address with when it was created, delivered and read
    Inbox {
        /// Recipient address, run:<id> or dispatch:<id> (default: your own mailbox)
        #[arg(long)]
        to: Option<String>,
    },
    /// Print unread messages for the caller and mark them read, optionally blocking until one arrives
    Check {
        /// Block until a message arrives
        #[arg(long)]
        wait: bool,
        /// Seconds to wait before exiting 4
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Only messages of these types, comma separated
        #[arg(long, value_delimiter = ',')]
        types: Vec<String>,
        /// Do not mark messages read
        #[arg(long)]
        peek: bool,
    },
    /// Block a task until a human picks one of the options
    GateCreate {
        /// Task id to hold back
        #[arg(long)]
        task: String,
        /// The decision to make
        #[arg(long)]
        question: String,
        /// Allowed choices, comma separated (optional: without it any --choice is accepted)
        #[arg(long, value_delimiter = ',')]
        options: Vec<String>,
    },
    /// Resolve a gate with one of its options (any text if it has none)
    GateResolve {
        /// Gate id
        #[arg(long)]
        gate: String,
        /// The chosen option
        #[arg(long)]
        choice: String,
    },
    /// List the run's gates
    GateList,
    /// Print or install the conch agent skill
    Skill {
        #[command(subcommand)]
        action: SkillCmd,
    },
}

#[derive(Subcommand)]
pub enum SkillCmd {
    /// Print the usage guide embedded in this binary
    Get,
    /// Install the skill stub for Claude Code and other agents under $HOME
    Install {
        /// Print the plan and change nothing
        #[arg(long)]
        dry_run: bool,
        /// Move a modified or foreign target aside as <name>.bak-<unix> instead of refusing
        #[arg(long)]
        force: bool,
    },
    /// Remove only what install created
    Uninstall,
    /// Show the state of each installed path
    Status,
}

#[derive(Args)]
#[command(group(ArgGroup::new("spec_src").required(true).args(["spec", "spec_file"])))]
pub struct TaskCreate {
    /// Short task title
    #[arg(long)]
    pub title: String,
    /// Self-contained task spec as text
    #[arg(long)]
    pub spec: Option<String>,
    /// Read the task spec from a file
    #[arg(long)]
    pub spec_file: Option<PathBuf>,
    /// Task ids that must complete first, comma separated
    #[arg(long, value_delimiter = ',')]
    pub deps: Vec<String>,
    /// Parent task id
    #[arg(long)]
    pub parent: Option<String>,
}

#[derive(Args)]
#[command(group(ArgGroup::new("work").required(true).args(["task", "spec", "spec_file"])))]
pub struct WorkerStart {
    /// Start this existing ready task
    #[arg(long)]
    pub task: Option<String>,
    /// Create a task from this spec text and start it
    #[arg(long)]
    pub spec: Option<String>,
    /// Create a task from a spec file and start it
    #[arg(long)]
    pub spec_file: Option<PathBuf>,
    /// Title for the task created from --spec or --spec-file (default: the spec's first line, cut at 50 characters)
    #[arg(long, conflicts_with = "task")]
    pub title: Option<String>,
    /// Agent to run: claude, opencode, pi or codex, or any name defined by CONCH_AGENT_<NAME>
    #[arg(long)]
    pub agent: String,
    /// Where the worker runs: `new` (a fresh git worktree, the default; falls back to your cwd outside git), `current` (your cwd) or `dispatch:<id>` (that worker's worktree)
    #[arg(long, default_value = "new")]
    pub worktree: Worktree,
    /// Branch or commit a `new` worktree starts from
    #[arg(long)]
    pub base_branch: Option<String>,
    /// Label for the spawned worker
    #[arg(long)]
    pub name: Option<String>,
    /// Never close the worker's pane automatically after it finishes
    #[arg(long)]
    pub keep_open: bool,
    /// Allow `current` or `dispatch:<id>` to share a directory where another worker is still running
    #[arg(long)]
    pub allow_shared: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Worktree {
    Current,
    New,
    Dispatch(String),
}

impl FromStr for Worktree {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "current" => Ok(Self::Current),
            "new" => Ok(Self::New),
            _ => match s.strip_prefix("dispatch:").filter(|id| !id.is_empty()) {
                Some(id) => Ok(Self::Dispatch(id.to_string())),
                None => Err(format!(
                    "unknown worktree {s}, expected current, new or dispatch:<id>"
                )),
            },
        }
    }
}

#[derive(Args)]
#[command(group(ArgGroup::new("body_src").required(true).args(["body", "body_file"])))]
pub struct Send {
    /// Recipient address: run:<id> or dispatch:<id>
    #[arg(long)]
    pub to: String,
    /// Message type: note or status
    #[arg(long = "type", value_parser = ["note", "status"])]
    pub kind: String,
    /// Optional subject line
    #[arg(long)]
    pub subject: Option<String>,
    /// Message text
    #[arg(long)]
    pub body: Option<String>,
    /// Read the message text from a file
    #[arg(long)]
    pub body_file: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Outcome {
    /// The task is done and verified
    Succeeded,
    /// The task could not be completed
    Failed,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }
}
