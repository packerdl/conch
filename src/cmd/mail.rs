use std::path::Path;
use std::time::Duration;

use serde_json::json;

use super::{Ctx, read_text};
use crate::cli::{Outcome, Send};
use crate::model::Message;
use crate::output::{emit, fmt_ago, table};
use crate::store::now_ms;
use crate::wait::Wait;
use crate::{delivery, reap};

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
    let m = deliver_to(ctx, m);
    emit(ctx.json, &m, &sent_line(&m))
}

pub fn done(
    ctx: &mut Ctx,
    outcome: Outcome,
    report: Option<&Path>,
    summary: Option<&str>,
) -> anyhow::Result<()> {
    let id = Ctx::require_dispatch()?;
    // Absolute against the worker's cwd, since the coordinator reads it from elsewhere.
    let report = report.map(std::path::absolute).transpose()?;
    let mut body = format!("outcome: {}", outcome.as_str());
    if let Some(r) = &report {
        body.push_str(&format!("\nreport: {}", r.display()));
    }
    if let Some(s) = summary {
        body.push_str(&format!("\n{s}"));
    }
    ctx.store.settle_dispatch(
        &id,
        outcome.as_str(),
        &body,
        summary,
        report.as_deref().map(|p| p.to_str().unwrap_or_default()),
        reap::delay_ms(),
    )?;
    // This process runs inside the pane, so a detached reaper closes it later.
    reap::schedule(&mut ctx.store, &ctx.db_path, &id, true);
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

/// Types the message into a waiting worker. Failures only warn, the stored message is the source of truth.
fn deliver_to(ctx: &mut Ctx, m: Message) -> Message {
    if let Some(id) = m.to_addr.strip_prefix("dispatch:")
        && let Err(e) = delivery::deliver(&mut ctx.store, id)
    {
        eprintln!(
            "conch: message stored, could not deliver to {}: {e:#}",
            m.to_addr
        );
    }
    ctx.store.get_message(m.id).unwrap_or(m)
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
    let m = deliver_to(ctx, m);
    emit(ctx.json, &m, &sent_line(&m))
}

fn ago(t: Option<i64>) -> String {
    t.map_or_else(|| "-".into(), |t| fmt_ago(now_ms() - t))
}

pub fn inbox(ctx: &Ctx, to: Option<&str>) -> anyhow::Result<()> {
    let addr = match to {
        Some(a) => a.to_string(),
        None => Ctx::my_addr(&ctx.run_id()?),
    };
    let msgs = ctx.store.list_messages(&addr)?;
    let rows: Vec<_> = msgs
        .iter()
        .map(|m| {
            vec![
                format!("#{}", m.id),
                m.kind.clone(),
                m.from_addr.clone(),
                ago(Some(m.created_at)),
                ago(m.delivered_at),
                ago(m.read_at),
            ]
        })
        .collect();
    let human = table(
        &["ID", "TYPE", "FROM", "CREATED", "DELIVERED", "READ"],
        &rows,
        "no messages",
    );
    emit(ctx.json, &msgs, &human)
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
    reap::reap_due(&mut ctx.store, &run);
    let msgs = if wait {
        Wait {
            run_id: &run,
            addr: &addr,
            coordinator: Ctx::my_dispatch().is_none(),
            types,
            peek,
            timeout: Duration::from_secs(timeout),
            driver: &Ctx::current_driver_name(),
            db: &ctx.db_path,
        }
        .run(&mut ctx.store)?
    } else {
        ctx.store.inbox(&addr, types, peek)?
    };
    emit(ctx.json, &msgs, &render(&msgs))
}
