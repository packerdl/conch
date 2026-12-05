//! The verbs: the only code that sees both the store and a driver.
mod gate;
mod mail;
mod run;
mod task;
mod worker;

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::cli::{Cli, Command};
use crate::driver::{self, Driver};
use crate::error::CliError;
use crate::store::Store;

pub struct Ctx {
    pub json: bool,
    pub store: Store,
    pub db_path: PathBuf,
    run: Option<String>,
}

impl Ctx {
    fn run_id(&self) -> anyhow::Result<String> {
        Ok(self.store.resolve_run(self.run.as_deref())?)
    }

    /// `CONCH_DISPATCH` when running as a worker.
    fn my_dispatch() -> Option<String> {
        std::env::var("CONCH_DISPATCH")
            .ok()
            .filter(|s| !s.is_empty())
    }

    fn require_dispatch() -> anyhow::Result<String> {
        Self::my_dispatch().ok_or_else(|| {
            CliError::Usage("this verb needs CONCH_DISPATCH (worker only)".into()).into()
        })
    }

    /// The caller's own mailbox address.
    fn my_addr(run_id: &str) -> String {
        Self::my_dispatch().map_or_else(|| format!("run:{run_id}"), |d| format!("dispatch:{d}"))
    }

    fn current_driver_name() -> String {
        std::env::var("CONCH_DRIVER").unwrap_or_else(|_| "rex".into())
    }
}

fn driver_by_name(name: &str) -> anyhow::Result<Box<dyn Driver>> {
    Ok(driver::select(name)?)
}

fn db_path(flag: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let p = match flag {
        Some(p) => p,
        None => match std::env::var_os("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
            Some(x) => PathBuf::from(x).join("conch/conch.db"),
            None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?)
                .join(".local/state/conch/conch.db"),
        },
    };
    Ok(std::path::absolute(p)?)
}

/// Inline text or the contents of a file.
fn read_text(inline: Option<String>, file: Option<&Path>) -> anyhow::Result<String> {
    match (inline, file) {
        (Some(s), _) => Ok(s),
        (None, Some(f)) => {
            std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))
        }
        (None, None) => Err(CliError::Usage("missing text".into()).into()),
    }
}

pub fn execute(cli: Cli) -> anyhow::Result<()> {
    // Skill verbs touch no run state, so they must not create the database.
    if let Command::Skill { action } = cli.command {
        return crate::skill::execute(cli.json, action);
    }
    let db_path = db_path(cli.db)?;
    let store = Store::open(&db_path)?;
    let mut ctx = Ctx {
        json: cli.json,
        store,
        db_path,
        run: cli.run,
    };
    match cli.command {
        Command::RunCreate { objective } => run::create(&mut ctx, &objective),
        Command::RunList => run::list(&ctx),
        Command::RunShow => run::show(&mut ctx),
        Command::RunClose { force } => run::close(&mut ctx, force),
        Command::TaskCreate(a) => task::create(&mut ctx, a),
        Command::TaskList { ready, status } => task::list(&ctx, ready, status.as_deref()),
        Command::TaskUpdate { task, status, note } => {
            task::update(&mut ctx, &task, status.as_deref(), note.as_deref())
        }
        Command::WorkerStart(a) => worker::start(&mut ctx, a),
        Command::WorkerList => worker::list(&mut ctx),
        Command::WorkerShow { dispatch, prompt } => worker::show(&mut ctx, &dispatch, prompt),
        Command::WorkerRead {
            dispatch,
            lines,
            raw,
        } => worker::read(&ctx, &dispatch, lines, raw),
        Command::WorkerStop { dispatch } => worker::stop(&mut ctx, &dispatch),
        Command::WorkerKeepOpen { dispatch } => worker::keep_open(&mut ctx, &dispatch),
        Command::WorkerReap { dispatch } => worker::reaper(&mut ctx, &dispatch),
        Command::Inbox { to } => mail::inbox(&ctx, to.as_deref()),
        Command::Send(a) => mail::send(&mut ctx, a),
        Command::Done {
            outcome,
            report,
            summary,
        } => mail::done(&mut ctx, outcome, report.as_deref(), summary.as_deref()),
        Command::Ask { question, options } => mail::ask(&mut ctx, &question, &options),
        Command::Reply { id, body } => mail::reply(&mut ctx, id, &body),
        Command::Check {
            wait,
            timeout,
            types,
            peek,
        } => mail::check(&mut ctx, wait, timeout, &types, peek),
        Command::GateCreate {
            task,
            question,
            options,
        } => gate::create(&mut ctx, &task, &question, &options),
        Command::GateResolve { gate, choice } => gate::resolve(&mut ctx, &gate, &choice),
        Command::GateList => gate::list(&ctx),
        Command::Skill { .. } => unreachable!("handled above"),
    }
}
