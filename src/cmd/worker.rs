use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use serde::Serialize;

use super::{Ctx, driver_by_name, read_text};
use crate::agents;
use crate::cli::{WorkerStart, Worktree};
use crate::driver::{Driver, Handle, SpawnSpec, WorkerStatus};
use crate::error::{DriverError, StoreError};
use crate::model::{Dispatch, Task};
use crate::output::{emit, table};
use crate::store::now_ms;

/// A dispatch plus the driver's live status. Named `driver_status` because `status` is the dispatch state.
#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    dispatch: Dispatch,
    driver_status: Option<WorkerStatus>,
    /// Elapsed time from spawn to settle, or to now while running.
    duration_ms: Option<i64>,
}

fn duration_ms(d: &Dispatch) -> Option<i64> {
    let start = d.started_at.unwrap_or(d.created_at);
    Some(d.settled_at.unwrap_or_else(now_ms) - start).filter(|n| *n >= 0)
}

fn fmt_duration(ms: i64) -> String {
    let s = ms / 1000;
    match s {
        0..=59 => format!("{:.1}s", ms as f64 / 1000.0),
        60..=3599 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

/// A pane counts as closed once orch closed it, or when no pane was ever spawned.
fn pane(d: &Dispatch) -> &'static str {
    if d.closed_at.is_some() || d.handle.is_none() {
        "closed"
    } else {
        "open"
    }
}

fn view(d: Dispatch) -> View {
    let driver_status = (d.status == "running")
        .then(|| {
            let h = Handle(d.handle.clone()?);
            driver_by_name(&d.driver).ok()?.status(&h).ok()
        })
        .flatten();
    View {
        duration_ms: duration_ms(&d),
        dispatch: d,
        driver_status,
    }
}

fn line(v: &View) -> String {
    let d = &v.dispatch;
    let live = v
        .driver_status
        .as_ref()
        .map(|s| format!(" ({s:?})"))
        .unwrap_or_default();
    format!(
        "{} {} task={} agent={}{live}",
        d.id, d.status, d.task_id, d.agent
    )
}

fn git(cwd: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `<repo_parent>/<repo_name>-worktrees/<dispatch_id>` on a new branch `orch/<dispatch_id>`.
fn new_worktree(dispatch_id: &str, base: Option<&str>) -> anyhow::Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    let top = PathBuf::from(git(&cwd, &["rev-parse", "--show-toplevel"])?);
    let name = top
        .file_name()
        .context("repo has no name")?
        .to_string_lossy()
        .to_string();
    let parent = top.parent().context("repo has no parent directory")?;
    let path = parent.join(format!("{name}-worktrees")).join(dispatch_id);
    let branch = format!("orch/{dispatch_id}");
    let path_s = path.to_string_lossy();
    let mut args = vec!["worktree", "add", "-b", &branch, &path_s];
    args.extend(base);
    git(&cwd, &args)?;
    Ok(path)
}

fn prompt(task: &Task, dispatch_id: &str) -> String {
    format!(
        "You are a worker agent started by an orchestrator.\n\n\
         Task id: {task_id}\nDispatch id: {dispatch_id}\nTitle: {title}\n\n\
         How to work:\n\
         - Ask the coordinator when you are blocked or need a decision: orch ask --question \"...\" [--options a,b]\n\
         - Then run orch check --wait to receive the reply.\n\
         - When you are finished, run: orch done --outcome succeeded|failed --summary \"...\" [--report <path>]\n\
         - If a check, test or build fails, still report it with --outcome failed and say what failed.\n\
         - Never claim success without evidence, such as passing test output.\n\n\
         # Task spec\n\n{spec}\n",
        task_id = task.id,
        title = task.title,
        spec = task.spec,
    )
}

fn spawn(
    ctx: &mut Ctx,
    driver: &dyn Driver,
    a: &WorkerStart,
    task: &Task,
    d: &Dispatch,
    reuse: Option<PathBuf>,
) -> anyhow::Result<Dispatch> {
    let cwd = match reuse {
        Some(path) => path,
        None => new_worktree(&d.id, a.base_branch.as_deref())?,
    };
    let dir = ctx
        .db_path
        .parent()
        .context("db path has no parent")?
        .join("prompts");
    std::fs::create_dir_all(&dir)?;
    let prompt_file = dir.join(format!("{}.md", d.id));
    std::fs::write(&prompt_file, prompt(task, &d.id))?;
    let spec = SpawnSpec {
        argv: agents::argv_for(&a.agent, &prompt_file)?,
        cwd: cwd.clone(),
        env: vec![
            ("ORCH_RUN".into(), d.run_id.clone()),
            ("ORCH_DISPATCH".into(), d.id.clone()),
            ("ORCH_TASK".into(), task.id.clone()),
            ("ORCH_DB".into(), ctx.db_path.to_string_lossy().into_owned()),
        ],
        label: a.name.clone().unwrap_or_else(|| task.title.clone()),
    };
    // No store transaction is open here.
    let handle = driver.spawn(&spec)?;
    Ok(ctx.store.finish_spawn(
        &d.id,
        &handle.0,
        Some(&cwd.to_string_lossy()),
        &prompt_file.to_string_lossy(),
    )?)
}

pub fn start(ctx: &mut Ctx, a: WorkerStart) -> anyhow::Result<()> {
    let run = ctx.run_id()?;
    let task = match &a.task {
        Some(id) => {
            let t = ctx.store.get_task(id)?;
            if t.run_id != run {
                return Err(StoreError::NotFound(format!("task {id} in run {run}")).into());
            }
            t
        }
        None => {
            let spec = read_text(a.spec.clone(), a.spec_file.as_deref())?;
            let title: String = spec
                .lines()
                .next()
                .unwrap_or("task")
                .chars()
                .take(60)
                .collect();
            ctx.store.create_task(&run, &title, &spec, &[], None)?
        }
    };
    // Resolved before claiming the task so a bad `dispatch:<id>` leaves no failed dispatch behind.
    let reuse = match &a.worktree {
        Worktree::Current => Some(std::env::current_dir()?),
        Worktree::New => None,
        Worktree::Dispatch(id) => {
            let path = ctx
                .store
                .get_dispatch(id)?
                .worktree
                .ok_or_else(|| StoreError::NotFound(format!("worktree of dispatch {id}")))?;
            Some(PathBuf::from(path))
        }
    };
    let driver = driver_by_name(&Ctx::current_driver_name())?;
    let d = ctx
        .store
        .begin_dispatch(&run, &task.id, &a.agent, driver.name(), a.keep_open)?;
    match spawn(ctx, driver.as_ref(), &a, &task, &d, reuse) {
        Ok(d) => {
            let v = view(d);
            emit(ctx.json, &v, &line(&v))
        }
        Err(e) => {
            ctx.store.fail_spawn(&d.id)?;
            Err(e)
        }
    }
}

pub fn list(ctx: &Ctx) -> anyhow::Result<()> {
    let views: Vec<View> = ctx
        .store
        .list_dispatches(&ctx.run_id()?, false)?
        .into_iter()
        .map(view)
        .collect();
    let rows: Vec<_> = views
        .iter()
        .map(|v| {
            let d = &v.dispatch;
            let live = v
                .driver_status
                .as_ref()
                .map_or_else(|| format!("pane {}", pane(d)), |s| format!("{s:?}"));
            vec![
                d.id.clone(),
                d.task_id.clone(),
                d.agent.clone(),
                d.status.clone(),
                live,
            ]
        })
        .collect();
    emit(
        ctx.json,
        &views,
        &table(
            &["ID", "TASK", "AGENT", "STATUS", "LIVE"],
            &rows,
            "no workers",
        ),
    )
}

fn detail(ctx: &Ctx, v: &View) -> anyhow::Result<String> {
    let d = &v.dispatch;
    let task = ctx.store.get_task(&d.task_id)?;
    let mut out = vec![
        format!("id: {}", d.id),
        format!("status: {}", d.status),
        format!("agent: {}", d.agent),
        format!("task: {} {}", task.id, task.title),
    ];
    if let Some(w) = &d.worktree {
        out.push(format!("worktree: {w}"));
        if let Ok(b) = git(Path::new(w), &["rev-parse", "--abbrev-ref", "HEAD"]) {
            out.push(format!("branch: {b}"));
        }
    }
    if let Some(ms) = v.duration_ms {
        out.push(format!("duration: {}", fmt_duration(ms)));
    }
    if let Some(s) = &d.summary {
        out.push(format!("summary: {s}"));
    }
    if let Some(r) = &d.report_path {
        out.push(format!("report: {r}"));
    }
    if let Some(s) = &v.driver_status {
        out.push(format!("driver status: {s:?}"));
    }
    out.push(format!("pane: {}", pane(d)));
    Ok(out.join("\n"))
}

pub fn show(ctx: &Ctx, id: &str) -> anyhow::Result<()> {
    let v = view(ctx.store.get_dispatch(id)?);
    emit(ctx.json, &v, &detail(ctx, &v)?)
}

fn handle_of(d: &Dispatch) -> anyhow::Result<Handle> {
    d.handle
        .clone()
        .map(Handle)
        .ok_or_else(|| StoreError::Conflict(format!("dispatch {} has no handle yet", d.id)).into())
}

/// True for a line of only whitespace and box-drawing or block characters, with at least one of the latter.
fn is_chrome(line: &str) -> bool {
    let boxy = |c: char| ('\u{2500}'..='\u{259F}').contains(&c);
    line.chars().any(boxy) && line.chars().all(|c| c.is_whitespace() || boxy(c))
}

/// Drops TUI chrome lines and collapses runs of blank lines into one.
fn clean(out: &str) -> String {
    let mut lines: Vec<&str> = vec![];
    for l in out.lines().filter(|l| !is_chrome(l)) {
        if l.trim().is_empty() && lines.last().is_none_or(|p| p.trim().is_empty()) {
            continue;
        }
        lines.push(l);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

pub fn read(ctx: &Ctx, id: &str, lines: usize, raw: bool) -> anyhow::Result<()> {
    let d = ctx.store.get_dispatch(id)?;
    let out = driver_by_name(&d.driver)?.read(&handle_of(&d)?, lines)?;
    let human = if raw { out.clone() } else { clean(&out) };
    emit(ctx.json, &serde_json::json!({ "output": out }), &human)
}

/// Asks the driver to close the pane. A pane the driver no longer knows counts as closed.
fn driver_stop(d: &Dispatch) -> anyhow::Result<()> {
    match driver_by_name(&d.driver)?.stop(&handle_of(d)?) {
        Ok(()) | Err(DriverError::NotFound(_)) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Closes a dispatch's pane and records `closed_at`. No-op when it is already closed or never spawned.
fn close_pane(ctx: &mut Ctx, d: &Dispatch) -> anyhow::Result<()> {
    if pane(d) == "closed" {
        return Ok(());
    }
    driver_stop(d)?;
    Ok(ctx.store.mark_closed(&d.id)?)
}

/// Closes the pane after its `worker_done` was reported, unless the dispatch asked to keep it. Never fatal.
pub fn auto_close(ctx: &mut Ctx, id: &str) {
    let result = ctx
        .store
        .get_dispatch(id)
        .map_err(anyhow::Error::from)
        .and_then(|d| {
            if d.keep_open {
                Ok(())
            } else {
                close_pane(ctx, &d)
            }
        });
    if let Err(e) = result {
        eprintln!("orch: could not close pane of {id}: {e:#}");
    }
}

/// Closes every pane of the run that is still open. Failures are logged, not fatal.
pub fn close_all_panes(ctx: &mut Ctx, run_id: &str) -> anyhow::Result<()> {
    for d in ctx.store.list_dispatches(run_id, false)? {
        if let Err(e) = close_pane(ctx, &d) {
            eprintln!("orch: could not close pane of {}: {e:#}", d.id);
        }
    }
    Ok(())
}

/// Stops a running dispatch (task back to pending). Used by `run-close --force`, so failures only warn.
pub fn force_stop(ctx: &mut Ctx, d: &Dispatch) -> anyhow::Result<()> {
    if let Err(e) = driver_stop(d) {
        eprintln!("orch: could not close pane of {}: {e:#}", d.id);
    }
    ctx.store.stop_dispatch(&d.id)?;
    Ok(())
}

pub fn stop(ctx: &mut Ctx, id: &str) -> anyhow::Result<()> {
    let d = ctx.store.get_dispatch(id)?;
    let d = if d.status == "running" {
        driver_stop(&d)?;
        ctx.store.stop_dispatch(id)?
    } else if pane(&d) == "closed" {
        return Err(StoreError::Conflict(format!("dispatch {id} pane already closed")).into());
    } else {
        close_pane(ctx, &d)?;
        ctx.store.get_dispatch(id)?
    };
    let v = View {
        duration_ms: duration_ms(&d),
        dispatch: d,
        driver_status: None,
    };
    emit(ctx.json, &v, &line(&v))
}
