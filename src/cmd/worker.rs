use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use serde::Serialize;

use super::{Ctx, driver_by_name, read_text};
use crate::cli::{WorkerStart, Worktree};
use crate::driver::{Driver, Handle, SpawnSpec, WorkerStatus};
use crate::error::{CliError, StoreError, pane_gone};
use crate::model::{Dispatch, Gate, Task};
use crate::output::{emit, table, truncate_words};
use crate::store::now_ms;
use crate::{agents, reap};

/// A dispatch plus the driver's live status. Named `driver_status` because `status` is the dispatch state.
#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    dispatch: Dispatch,
    driver_status: Option<WorkerStatus>,
    /// Exact prompt text, only with `worker-show --prompt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    /// Elapsed time from spawn to settle, or to now while running.
    duration_ms: Option<i64>,
    /// Only from `worker-start`: dep branches the new worktree's base does not contain.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unmerged_dep_branches: Vec<String>,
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

/// What is going to happen to the pane: closed, kept open, closing in N seconds, or just open.
fn pane(d: &Dispatch) -> String {
    if reap::is_closed(d) {
        "closed".into()
    } else if d.keep_open {
        "kept open".into()
    } else if let Some(at) = d.close_at {
        match at - now_ms() {
            left if left > 0 => format!("closes in {}s", (left + 999) / 1000),
            _ => "closing".into(),
        }
    } else {
        "open".into()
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
        prompt: None,
        unmerged_dep_branches: vec![],
    }
}

fn line(v: &View) -> String {
    let d = &v.dispatch;
    let live = v
        .driver_status
        .as_ref()
        .map(|s| format!(" ({s})"))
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

/// `<repo_parent>/<repo_name>-worktrees/<dispatch_id>` on a new branch `conch/<dispatch_id>`.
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
    let branch = format!("conch/{dispatch_id}");
    let path_s = path.to_string_lossy();
    let mut args = vec!["worktree", "add", "-b", &branch, &path_s];
    args.extend(base);
    git(&cwd, &args)?;
    if let Err(e) = exclude_reports(&path) {
        eprintln!("conch: could not add .conch/ to the repo's exclude file: {e:#}");
    }
    Ok(path)
}

/// Keeps worker reports out of `git status`. Worktrees share the common dir's `info/exclude`.
fn exclude_reports(worktree: &Path) -> anyhow::Result<()> {
    let file = worktree.join(git(worktree, &["rev-parse", "--git-path", "info/exclude"])?);
    let cur = std::fs::read_to_string(&file).unwrap_or_default();
    if cur.lines().any(|l| l.trim() == ".conch/") {
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let sep = if cur.is_empty() || cur.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    std::fs::write(&file, format!("{cur}{sep}.conch/\n"))?;
    Ok(())
}

/// The dep branches that the new worktree's base does not contain yet.
fn unmerged_deps(ctx: &Ctx, task: &Task, base: Option<&str>) -> Vec<String> {
    let Ok(ids) = ctx.store.succeeded_dispatches(&task.deps) else {
        return vec![];
    };
    let base = base.unwrap_or("HEAD");
    ids.into_iter()
        .map(|id| format!("conch/{id}"))
        .filter(|b| git(Path::new("."), &["rev-parse", "--verify", "--quiet", b]).is_ok())
        .filter(|b| git(Path::new("."), &["merge-base", "--is-ancestor", b, base]).is_err())
        .collect()
}

fn prompt(task: &Task, dispatch_id: &str, gates: &[Gate]) -> String {
    // A title that is the whole spec would only repeat it.
    let title = if task.title == task.spec.trim() {
        String::new()
    } else {
        format!("\nTitle: {}", task.title)
    };
    let decisions = if gates.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = gates
            .iter()
            .map(|g| {
                format!(
                    "- {} -> {}",
                    g.question,
                    g.choice.as_deref().unwrap_or_default()
                )
            })
            .collect();
        format!("Decisions:\n{}\n\n", items.join("\n"))
    };
    format!(
        "You are a worker agent started by a coordinator.\n\n\
         Task id: {task_id}\nDispatch id: {dispatch_id}{title}\n\n\
         How to work:\n\
         - Ask the coordinator when you are blocked or need a decision: \"${{CONCH_BIN:-conch}}\" ask --question \"...\" [--options a,b]\n\
         - Then end your turn. The answer is typed into your session. If told you have messages, run \"${{CONCH_BIN:-conch}}\" check.\n\
         - Before you finish, run \"${{CONCH_BIN:-conch}}\" check in case the coordinator sent you notes.\n\
         - When you are finished, run: \"${{CONCH_BIN:-conch}}\" done --outcome succeeded|failed --summary \"...\" [--report <path>]\n\
           --report is the path of a markdown write-up with details, not a code file. Write it to .conch/{dispatch_id}.md in your working directory (create .conch/) so reports never collide.\n\
         - After done, stop: make no further changes or commits.\n\
         - If a check, test or build fails, still report it with --outcome failed and say what failed.\n\
         - Never claim success without evidence, such as passing test output.\n\n\
         {decisions}# Task spec\n\n{spec}\n",
        task_id = task.id,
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
) -> anyhow::Result<(Dispatch, Vec<String>)> {
    let mut unmerged = vec![];
    let cwd = match reuse {
        Some(path) => path,
        None => {
            let path = new_worktree(&d.id, a.base_branch.as_deref())?;
            unmerged = unmerged_deps(ctx, task, a.base_branch.as_deref());
            path
        }
    };
    let dir = ctx
        .db_path
        .parent()
        .context("db path has no parent")?
        .join("prompts");
    std::fs::create_dir_all(&dir)?;
    let prompt_file = dir.join(format!("{}.md", d.id));
    let gates: Vec<Gate> = ctx
        .store
        .list_gates(&task.run_id, Some("resolved"))?
        .into_iter()
        .filter(|g| g.task_id == task.id)
        .collect();
    let prompt = prompt(task, &d.id, &gates);
    std::fs::write(&prompt_file, &prompt)?;
    let spec = SpawnSpec {
        argv: agents::argv_for(&a.agent, &prompt_file, &prompt)?,
        cwd: cwd.clone(),
        env: vec![
            ("CONCH_RUN".into(), d.run_id.clone()),
            ("CONCH_DISPATCH".into(), d.id.clone()),
            ("CONCH_TASK".into(), task.id.clone()),
            (
                "CONCH_DB".into(),
                ctx.db_path.to_string_lossy().into_owned(),
            ),
            // Workers run the coordinator's own binary, not whatever `conch` PATH finds first.
            (
                "CONCH_BIN".into(),
                std::env::current_exe()?.to_string_lossy().into_owned(),
            ),
        ],
        label: a
            .name
            .clone()
            .unwrap_or_else(|| truncate_words(&task.title, 60)),
    };
    // No store transaction is open here.
    let handle = driver.spawn(&spec)?;
    let d = ctx.store.finish_spawn(
        &d.id,
        &handle.0,
        Some(&cwd.to_string_lossy()),
        &prompt_file.to_string_lossy(),
    )?;
    Ok((d, unmerged))
}

pub fn start(ctx: &mut Ctx, a: WorkerStart) -> anyhow::Result<()> {
    let run = ctx.run_id()?;
    ctx.store.require_active(&run)?;
    // Everything that can fail on bad input is checked before a task, dispatch, worktree or branch exists.
    agents::argv_for(&a.agent, Path::new(""), "")?;
    let driver = driver_by_name(&Ctx::current_driver_name())?;
    // Resolved before creating or claiming a task so a bad or busy worktree leaves nothing behind.
    let reuse = match &a.worktree {
        Worktree::Current => Some(std::env::current_dir()?),
        Worktree::New => {
            let cwd = std::env::current_dir()?;
            if git(&cwd, &["rev-parse", "--is-inside-work-tree"]).is_ok() {
                let base = a.base_branch.as_deref().unwrap_or("HEAD");
                git(
                    &cwd,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("{base}^{{commit}}"),
                    ],
                )
                .map_err(|_| CliError::Usage(format!("cannot start from {base}: not a commit")))?;
                None
            } else {
                eprintln!("conch: not a git repo, starting the worker in the current directory");
                Some(cwd)
            }
        }
        Worktree::Dispatch(id) => {
            let path = ctx
                .store
                .get_dispatch(id)?
                .worktree
                .ok_or_else(|| StoreError::NotFound(format!("worktree of dispatch {id}")))?;
            Some(PathBuf::from(path))
        }
    };
    if let Some(path) = shared_path(&a.worktree, &reuse)
        && !a.allow_shared
        && let Some(other) = ctx.store.running_in_worktree(path)?
    {
        return Err(StoreError::Conflict(format!(
            "dispatch {other} is already running in {path}, wait for it to finish or pass --allow-shared"
        ))
        .into());
    }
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
            let title = a.title.clone().unwrap_or_else(|| {
                let first = spec.lines().map(str::trim).find(|l| !l.is_empty());
                truncate_words(first.unwrap_or("task"), 50)
            });
            ctx.store.create_task(&run, &title, &spec, &[], None)?
        }
    };
    let d = ctx
        .store
        .begin_dispatch(&run, &task.id, &a.agent, driver.name(), a.keep_open)?;
    match spawn(ctx, driver.as_ref(), &a, &task, &d, reuse) {
        Ok((d, unmerged)) => {
            let mut v = view(d);
            v.unmerged_dep_branches = unmerged;
            emit(
                ctx.json,
                &v,
                &format!("{}\ntitle: {}", line(&v), task.title),
            )?;
            // After the result line, so a script reading the first `dsp_` id never gets a dep's.
            if !ctx.json && !v.unmerged_dep_branches.is_empty() {
                eprintln!(
                    "conch: this worker's base does not contain the work of its deps. Merge them first if the worker needs that code. Unmerged dep branches: {}",
                    v.unmerged_dep_branches.join(", ")
                );
            }
            Ok(())
        }
        Err(e) => {
            ctx.store.fail_spawn(&d.id)?;
            Err(e)
        }
    }
}

/// The directory a `current` or `dispatch:<id>` worker would share with others, if any.
fn shared_path<'a>(w: &Worktree, reuse: &'a Option<PathBuf>) -> Option<&'a str> {
    match w {
        Worktree::Current | Worktree::Dispatch(_) => reuse.as_deref().and_then(Path::to_str),
        Worktree::New => None,
    }
}

pub fn list(ctx: &mut Ctx) -> anyhow::Result<()> {
    let run = ctx.run_id()?;
    reap::reap_due(&mut ctx.store, &run);
    let views: Vec<View> = ctx
        .store
        .list_dispatches(&run, false)?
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
                .map_or_else(|| format!("pane {}", pane(d)), |s| s.to_string());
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
        out.push(format!("driver status: {s}"));
    }
    out.push(format!("pane: {}", pane(d)));
    Ok(out.join("\n"))
}

pub fn show(ctx: &mut Ctx, id: &str, with_prompt: bool) -> anyhow::Result<()> {
    let run = ctx.store.get_dispatch(id)?.run_id;
    reap::reap_due(&mut ctx.store, &run);
    let mut v = view(ctx.store.get_dispatch(id)?);
    if !with_prompt {
        return emit(ctx.json, &v, &detail(ctx, &v)?);
    }
    let file = v.dispatch.prompt_file.clone();
    let text = file
        .as_deref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .ok_or_else(|| StoreError::NotFound(format!("prompt file of dispatch {id}")))?;
    if ctx.json {
        v.prompt = Some(text);
        return emit(true, &v, "");
    }
    // The prompt is printed as is, so the output is byte for byte what the worker was sent.
    print!("{text}");
    Ok(())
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
    for l in out.lines().map(str::trim_end).filter(|l| !is_chrome(l)) {
        if l.is_empty() && lines.last().is_none_or(|p| p.is_empty()) {
            continue;
        }
        lines.push(l);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

pub fn read(ctx: &Ctx, id: &str, lines: usize, raw: bool) -> anyhow::Result<()> {
    let d = ctx.store.get_dispatch(id)?;
    if d.closed_at.is_some() {
        return Err(CliError::PaneClosed(id.to_string()).into());
    }
    let out = driver_by_name(&d.driver)?
        .read(&handle_of(&d)?, lines)
        .map_err(|e| pane_gone(id, e))?;
    let mut human = if raw { out.clone() } else { clean(&out) };
    if human.trim().is_empty() {
        human = "(no output)".into();
    }
    emit(ctx.json, &serde_json::json!({ "output": out }), &human)
}

/// Closes every pane of the run that is still open. Failures are logged, not fatal.
pub fn close_all_panes(ctx: &mut Ctx, run_id: &str) -> anyhow::Result<()> {
    for d in ctx.store.list_dispatches(run_id, false)? {
        if let Err(e) = reap::close_pane(&mut ctx.store, &d) {
            eprintln!("conch: could not close pane of {}: {e:#}", d.id);
        }
    }
    Ok(())
}

/// Stops a running dispatch (task back to pending). Used by `run-close --force`, so failures only warn.
pub fn force_stop(ctx: &mut Ctx, d: &Dispatch) -> anyhow::Result<()> {
    if let Err(e) = reap::driver_stop(d) {
        eprintln!("conch: could not close pane of {}: {e:#}", d.id);
    }
    ctx.store.stop_dispatch(&d.id)?;
    Ok(())
}

pub fn stop(ctx: &mut Ctx, id: &str) -> anyhow::Result<()> {
    let d = ctx.store.get_dispatch(id)?;
    let (d, what) = if d.status == "running" {
        reap::driver_stop(&d)?;
        (
            ctx.store.stop_dispatch(id)?,
            "stopped, pane closed".to_string(),
        )
    } else if reap::is_closed(&d) {
        return Err(StoreError::Conflict(format!("dispatch {id} pane already closed")).into());
    } else {
        reap::close_pane(&mut ctx.store, &d)?;
        let d = ctx.store.get_dispatch(id)?;
        let what = format!("pane closed (status unchanged: {})", d.status);
        (d, what)
    };
    let v = View {
        duration_ms: duration_ms(&d),
        dispatch: d,
        driver_status: None,
        prompt: None,
        unmerged_dep_branches: vec![],
    };
    emit(ctx.json, &v, &format!("{id} {what}"))
}

/// Never close this pane automatically: cancels a scheduled close.
pub fn keep_open(ctx: &mut Ctx, id: &str) -> anyhow::Result<()> {
    let d = ctx.store.get_dispatch(id)?;
    if reap::is_closed(&d) {
        return Err(StoreError::Conflict(format!("dispatch {id} pane already closed")).into());
    }
    let d = ctx.store.set_keep_open(id)?;
    let v = view(d);
    emit(ctx.json, &v, &format!("{id} pane kept open"))
}

/// Hidden verb run by the detached reaper process.
pub fn reaper(ctx: &mut Ctx, id: &str) -> anyhow::Result<()> {
    reap::run_reaper(&mut ctx.store, &ctx.db_path, id)
}
