use std::path::Path;
use std::time::Duration;

use serde_json::json;

use super::{Ctx, driver_by_name, read_text, worker};
use crate::cli::{Outcome, Send};
use crate::driver::{Handle, WorkerStatus};
use crate::model::Message;
use crate::output::emit;
use crate::wait::Wait;

fn sent_line(m: &Message) -> String {
    format!("sent #{} to {}", m.id, m.to_addr)
}

fn render(msgs: &[Message]) -> String {
    msgs.iter()
        .map(|m| {
            let subject = m
                .subject
                .as_deref()
                .map(|s| format!(" {s}"))
                .unwrap_or_default();
            format!(
                "#{} [{}] {}{}\n{}",
                m.id, m.kind, m.from_addr, subject, m.body
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn send(ctx: &mut Ctx, a: Send) -> anyhow::Result<()> {
    let run = ctx.run_id()?;
    let body = read_text(a.body, a.body_file.as_deref())?;
    let from = Ctx::my_addr(&run);
    let m = ctx.store.send_message(
        (&run, &from, &a.to, &a.kind),
        a.subject.as_deref(),
        &body,
        None,
    )?;
    emit(ctx.json, &m, &sent_line(&m))
}

pub fn done(
    ctx: &mut Ctx,
    outcome: Outcome,
    report: Option<&Path>,
    summary: Option<&str>,
) -> anyhow::Result<()> {
    let id = Ctx::require_dispatch()?;
    let mut body = format!("outcome: {}", outcome.as_str());
    if let Some(r) = report {
        body.push_str(&format!("\nreport: {}", r.display()));
    }
    if let Some(s) = summary {
        body.push_str(&format!("\n{s}"));
    }
    let report = report.map(std::path::absolute).transpose()?;
    ctx.store.settle_dispatch(
        &id,
        outcome.as_str(),
        &body,
        summary,
        report.as_deref().map(|p| p.to_str().unwrap_or_default()),
    )?;
    emit(
        ctx.json,
        &json!({ "dispatch": id, "outcome": outcome.as_str() }),
        &format!("{id} {}", outcome.as_str()),
    )
}

pub fn ask(ctx: &mut Ctx, question: &str, options: &[String]) -> anyhow::Result<()> {
    let id = Ctx::require_dispatch()?;
    let run = ctx.store.get_dispatch(&id)?.run_id;
    let mut body = question.to_string();
    if !options.is_empty() {
        body.push_str(&format!("\noptions: {}", options.join(", ")));
    }
    let m = ctx.store.send_message(
        (
            &run,
            &format!("dispatch:{id}"),
            &format!("run:{run}"),
            "question",
        ),
        None,
        &body,
        None,
    )?;
    emit(ctx.json, &m, &sent_line(&m))
}

/// Pushes the reply into the worker's terminal when it is waiting on us. Failures only warn,
/// the stored message is the source of truth.
fn nudge(ctx: &Ctx, to: &str, body: &str) -> anyhow::Result<()> {
    let Some(id) = to.strip_prefix("dispatch:") else {
        return Ok(());
    };
    let d = ctx.store.get_dispatch(id)?;
    let Some(h) = d
        .handle
        .clone()
        .map(Handle)
        .filter(|_| d.status == "running")
    else {
        return Ok(());
    };
    let driver = driver_by_name(&d.driver)?;
    if let WorkerStatus::Idle | WorkerStatus::Done | WorkerStatus::Blocked { .. } =
        driver.status(&h)?
    {
        let text = if body.len() < 1024 {
            format!("Reply to your question: {body}")
        } else {
            "You have new orch messages. Run: orch check".to_string()
        };
        driver.send(&h, &text)?;
    }
    Ok(())
}

pub fn reply(ctx: &mut Ctx, id: i64, body: &str) -> anyhow::Result<()> {
    let orig = ctx.store.get_message(id)?;
    let from = Ctx::my_addr(&orig.run_id);
    let m = ctx.store.send_message(
        (&orig.run_id, &from, &orig.from_addr, "reply"),
        None,
        body,
        Some(id),
    )?;
    if let Err(e) = nudge(ctx, &orig.from_addr, body) {
        eprintln!(
            "orch: reply stored, could not nudge {}: {e:#}",
            orig.from_addr
        );
    }
    emit(ctx.json, &m, &sent_line(&m))
}

pub fn check(
    ctx: &mut Ctx,
    wait: bool,
    timeout: u64,
    types: &[String],
    peek: bool,
) -> anyhow::Result<()> {
    let run = ctx.run_id()?;
    let addr = Ctx::my_addr(&run);
    let msgs = if wait {
        Wait {
            run_id: &run,
            addr: &addr,
            coordinator: Ctx::my_dispatch().is_none(),
            types,
            peek,
            timeout: Duration::from_secs(timeout),
            driver: &Ctx::current_driver_name(),
        }
        .run(&mut ctx.store)?
    } else {
        ctx.store.inbox(&addr, types, peek)?
    };
    // The coordinator has now been told, so finished workers' panes are no longer needed.
    if !peek && Ctx::my_dispatch().is_none() {
        for id in msgs
            .iter()
            .filter(|m| m.kind == "worker_done")
            .filter_map(|m| m.from_addr.strip_prefix("dispatch:"))
        {
            worker::auto_close(ctx, id);
        }
    }
    emit(ctx.json, &msgs, &render(&msgs))
}
