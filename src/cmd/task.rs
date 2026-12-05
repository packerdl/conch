use super::{Ctx, read_text};
use crate::cli::TaskCreate;
use crate::model::Task;
use crate::output::{emit, table, truncate_words};

fn line(t: &Task) -> String {
    format!("{} {} {}", t.id, t.status, t.title)
}

pub fn create(ctx: &mut Ctx, a: TaskCreate) -> anyhow::Result<()> {
    let run = ctx.run_id()?;
    let spec = read_text(a.spec, a.spec_file.as_deref())?;
    let t = ctx
        .store
        .create_task(&run, &a.title, &spec, &a.deps, a.parent.as_deref())?;
    emit(ctx.json, &t, &line(&t))
}

pub fn list(ctx: &Ctx, ready: bool, status: Option<&str>) -> anyhow::Result<()> {
    let tasks = ctx.store.list_tasks(&ctx.run_id()?, ready, status)?;
    let empty = if ready { "no ready tasks" } else { "no tasks" };
    let rows: Vec<_> = tasks
        .iter()
        .map(|t| {
            vec![
                t.id.clone(),
                if t.gated && t.status == "pending" {
                    "pending (gated)".into()
                } else {
                    t.status.clone()
                },
                truncate_words(&t.title, 50),
                t.deps.join(","),
            ]
        })
        .collect();
    emit(
        ctx.json,
        &tasks,
        &table(&["ID", "STATUS", "TITLE", "DEPS"], &rows, empty),
    )
}

pub fn update(
    ctx: &mut Ctx,
    id: &str,
    status: Option<&str>,
    note: Option<&str>,
) -> anyhow::Result<()> {
    let t = ctx.store.update_task(id, status, note)?;
    let mut human = line(&t);
    if let Some(n) = note {
        human.push_str(&format!("\nnote: {n}"));
    }
    emit(ctx.json, &t, &human)
}
