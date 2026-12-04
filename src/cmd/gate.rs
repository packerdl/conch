use super::Ctx;
use crate::model::Gate;
use crate::output::{emit, table};

fn line(g: &Gate) -> String {
    format!("{} {} {}", g.id, g.status, g.question)
}

pub fn create(ctx: &mut Ctx, task: &str, question: &str, options: &[String]) -> anyhow::Result<()> {
    let g = ctx.store.create_gate(task, question, options)?;
    emit(ctx.json, &g, &line(&g))
}

pub fn resolve(ctx: &mut Ctx, gate: &str, choice: &str) -> anyhow::Result<()> {
    let g = ctx.store.resolve_gate(gate, choice)?;
    let chosen = g.choice.as_deref().unwrap_or_default();
    emit(
        ctx.json,
        &g,
        &format!("{} resolved: {chosen} ({})", g.id, g.question),
    )
}

pub fn list(ctx: &Ctx) -> anyhow::Result<()> {
    let gates = ctx.store.list_gates(&ctx.run_id()?, None)?;
    let rows: Vec<_> = gates
        .iter()
        .map(|g| {
            vec![
                g.id.clone(),
                g.task_id.clone(),
                g.status.clone(),
                g.choice.clone().unwrap_or_default(),
                g.question.clone(),
            ]
        })
        .collect();
    emit(
        ctx.json,
        &gates,
        &table(
            &["ID", "TASK", "STATUS", "CHOICE", "QUESTION"],
            &rows,
            "no gates",
        ),
    )
}
