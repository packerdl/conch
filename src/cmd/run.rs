use std::collections::BTreeMap;

use serde::Serialize;

use super::{Ctx, worker};
use crate::error::StoreError;
use crate::model::{Dispatch, Gate, Run, Task};
use crate::output::{emit, table};
use crate::reap;
use crate::store::StatusTable;

fn line(r: &Run) -> String {
    format!("{} {} {}", r.id, r.status, r.objective)
}

pub fn create(ctx: &mut Ctx, objective: &str) -> anyhow::Result<()> {
    let r = ctx.store.create_run(objective)?;
    emit(
        ctx.json,
        &r,
        &format!("{}\nexport CONCH_RUN={}", r.id, r.id),
    )
}

pub fn list(ctx: &Ctx) -> anyhow::Result<()> {
    let runs = ctx.store.list_runs()?;
    let rows: Vec<_> = runs
        .iter()
        .map(|r| vec![r.id.clone(), r.status.clone(), r.objective.clone()])
        .collect();
    emit(
        ctx.json,
        &runs,
        &table(&["ID", "STATUS", "OBJECTIVE"], &rows, "no runs"),
    )
}

/// A run plus what needs the coordinator's attention.
#[derive(Serialize)]
struct Summary {
    #[serde(flatten)]
    run: Run,
    tasks: BTreeMap<String, i64>,
    dispatches: BTreeMap<String, i64>,
    open_gates: Vec<Gate>,
    unread_messages: usize,
    /// Messages to running workers that were neither typed in nor read yet.
    undelivered_to_workers: usize,
}

fn counts(c: &BTreeMap<String, i64>) -> String {
    if c.is_empty() {
        return "none".into();
    }
    c.iter()
        .map(|(k, n)| format!("{n} {k}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn show(ctx: &mut Ctx) -> anyhow::Result<()> {
    let run = ctx.store.get_run(&ctx.run_id()?)?;
    reap::reap_due(&mut ctx.store, &run.id);
    let sum = Summary {
        tasks: ctx.store.status_counts(StatusTable::Tasks, &run.id)?,
        dispatches: ctx.store.status_counts(StatusTable::Dispatches, &run.id)?,
        open_gates: ctx.store.list_gates(&run.id, Some("pending"))?,
        unread_messages: ctx.store.unread_count(&format!("run:{}", run.id))?,
        undelivered_to_workers: ctx.store.undelivered_to_workers(&run.id)?,
        run,
    };
    let mut out = vec![
        line(&sum.run),
        format!("tasks: {}", counts(&sum.tasks)),
        format!("workers: {}", counts(&sum.dispatches)),
        format!("open gates: {}", sum.open_gates.len()),
    ];
    out.extend(
        sum.open_gates
            .iter()
            .map(|g| format!("  {} {}", g.id, g.question)),
    );
    out.push(format!("unread messages: {}", sum.unread_messages));
    out.push(format!(
        "undelivered to workers: {}",
        sum.undelivered_to_workers
    ));
    emit(ctx.json, &sum, &out.join("\n"))
}

pub fn close(ctx: &mut Ctx, force: bool) -> anyhow::Result<()> {
    let id = ctx.run_id()?;
    let run = ctx.store.get_run(&id)?;
    if run.status != "active" {
        return Err(StoreError::Conflict(format!("run {id} already closed")).into());
    }
    let running = ctx.store.list_dispatches(&id, true)?;
    let open: Vec<Task> = ctx
        .store
        .list_tasks(&id, false, None)?
        .into_iter()
        .filter(|t| t.status == "pending" || t.status == "dispatched")
        .collect();
    if !force && (!running.is_empty() || !open.is_empty()) {
        let blockers: Vec<String> = open
            .iter()
            .map(|t| format!("  task {} {}: {}", t.id, t.status, t.title))
            .chain(running.iter().map(|d| format!("  worker {} running", d.id)))
            .collect();
        return Err(StoreError::Conflict(format!(
            "run {id} has open work, finish it or pass --force to stop workers and cancel tasks\n{}",
            blockers.join("\n")
        ))
        .into());
    }
    // Settled workers whose pane is still open, including ones counting down to close.
    let panes: Vec<Dispatch> = ctx
        .store
        .list_dispatches(&id, false)?
        .into_iter()
        .filter(|d| d.status != "running" && !reap::is_closed(d))
        .collect();
    let mut undelivered: Vec<UndeliveredMsg> = vec![];
    for d in ctx.store.list_dispatches(&id, false)? {
        for m in ctx.store.undelivered(&d.id)? {
            undelivered.push(UndeliveredMsg {
                id: m.id,
                to: format!("dispatch:{}", d.id),
                kind: m.kind,
            });
        }
    }
    for d in &running {
        worker::force_stop(ctx, d)?;
    }
    ctx.store.cancel_open_tasks(&id)?;
    worker::close_all_panes(ctx, &id)?;
    let r = ctx.store.close_run(&id)?;
    let stopped: Vec<String> = running.iter().map(|d| d.id.clone()).collect();
    let cancelled: Vec<String> = open.iter().map(|t| t.id.clone()).collect();
    let closed_panes: Vec<String> = panes.iter().map(|d| d.id.clone()).collect();
    let mut out = vec![line(&r)];
    out.extend(stopped.iter().map(|d| format!("  stopped worker {d}")));
    out.extend(
        open.iter()
            .map(|t| format!("  cancelled task {} (was {}): {}", t.id, t.status, t.title)),
    );
    out.extend(
        panes
            .iter()
            .map(|d| format!("  closed pane {} ({})", d.id, d.status)),
    );
    if stopped.is_empty() && cancelled.is_empty() && panes.is_empty() {
        out.push("  nothing to stop or cancel".into());
    }
    // Last, so the indented lines above never read as part of the warning.
    if !undelivered.is_empty() {
        out.push(format!(
            "warning: {} message(s) to workers were never delivered: {}",
            undelivered.len(),
            undelivered
                .iter()
                .map(|m| format!("msg {} -> {}", m.id, &m.to["dispatch:".len()..]))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    emit(
        ctx.json,
        &Closed {
            run: r,
            stopped,
            cancelled,
            closed_panes,
            undelivered_to_workers: undelivered,
        },
        &out.join("\n"),
    )
}

/// A closed run plus what `--force` stopped and cancelled, and the panes it closed.
#[derive(Serialize)]
struct Closed {
    #[serde(flatten)]
    run: Run,
    stopped: Vec<String>,
    cancelled: Vec<String>,
    closed_panes: Vec<String>,
    /// Messages no worker received or read.
    undelivered_to_workers: Vec<UndeliveredMsg>,
}

#[derive(Serialize)]
struct UndeliveredMsg {
    id: i64,
    to: String,
    #[serde(rename = "type")]
    kind: String,
}
