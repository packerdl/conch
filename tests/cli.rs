use std::path::{Path, PathBuf};

use agent_orchestration::driver::WorkerStatus;
use agent_orchestration::driver::mock::MockState;
use assert_cmd::cargo::cargo_bin_cmd;
use serde_json::Value;

struct Env {
    dir: tempfile::TempDir,
    run: Option<String>,
}

impl Env {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            run: None,
        }
    }

    fn mock_dir(&self) -> PathBuf {
        self.dir.path().join("mock")
    }

    fn cmd(&self, args: &[&str]) -> assert_cmd::Command {
        let mut c = cargo_bin_cmd!("orch");
        c.args(args)
            .current_dir(self.dir.path())
            .env("ORCH_DB", self.dir.path().join("orch.db"))
            .env("ORCH_MOCK_DIR", self.mock_dir())
            .env("ORCH_DRIVER", "mock")
            .env_remove("ORCH_RUN")
            .env_remove("ORCH_DISPATCH")
            .env_remove("ORCH_TASK");
        if let Some(r) = &self.run {
            c.env("ORCH_RUN", r);
        }
        c
    }

    /// Coordinator call, expects success, returns parsed `--json` stdout.
    fn json(&self, args: &[&str]) -> Value {
        let mut full = args.to_vec();
        full.push("--json");
        let out = self
            .cmd(&full)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    }

    /// Same, but as the worker for `dispatch`.
    fn worker_json(&self, dispatch: &str, task: &str, args: &[&str]) -> Value {
        let mut full = args.to_vec();
        full.push("--json");
        let out = self
            .cmd(&full)
            .env("ORCH_DISPATCH", dispatch)
            .env("ORCH_TASK", task)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    }

    /// Coordinator call, expects success, returns human stdout.
    fn text(&self, args: &[&str]) -> String {
        let out = self
            .cmd(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(out).unwrap()
    }

    /// Creates a run, makes it the env's run and returns its id.
    fn run(&mut self) -> String {
        let id = s(&self.json(&["run-create", "--objective", "obj"]), "id");
        self.run = Some(id.clone());
        id
    }

    /// Starts a worker on a fresh inline task, returns the dispatch JSON.
    fn start(&self, extra: &[&str]) -> Value {
        let mut args = vec!["worker-start", "--spec", "do it", "--agent", "claude"];
        args.extend(extra);
        self.json(&args)
    }

    fn done(&self, d: &Value, extra: &[&str]) {
        let mut args = vec!["done", "--outcome", "succeeded"];
        args.extend(extra);
        self.worker_json(&s(d, "id"), &s(d, "task_id"), &args);
    }

    fn show(&self, d: &Value) -> Value {
        self.json(&["worker-show", "--dispatch", &s(d, "id")])
    }

    fn mock(&self) -> MockState {
        MockState::load(&self.mock_dir()).unwrap()
    }

    fn ready(&self) -> Vec<String> {
        self.json(&["task-list", "--ready"])
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str()
        .unwrap_or_else(|| panic!("no {k} in {v}"))
        .to_string()
}

fn types(msgs: &Value) -> Vec<String> {
    msgs.as_array()
        .unwrap()
        .iter()
        .map(|m| s(m, "type"))
        .collect()
}

#[test]
fn full_flow() {
    let mut env = Env::new();
    let run = s(&env.json(&["run-create", "--objective", "ship it"]), "id");
    env.run = Some(run);

    let a = s(
        &env.json(&["task-create", "--title", "A", "--spec", "do a"]),
        "id",
    );
    let b = s(
        &env.json(&[
            "task-create",
            "--title",
            "B",
            "--spec",
            "do b",
            "--deps",
            &a,
        ]),
        "id",
    );
    assert_eq!(env.ready(), vec![a.clone()]);
    env.cmd(&["worker-start", "--task", &b, "--agent", "claude"])
        .assert()
        .code(5);

    // worker-start records a dispatch and the mock sees a spawn with ORCH_* env
    let started = env.json(&[
        "worker-start",
        "--task",
        &a,
        "--agent",
        "claude",
        "--worktree",
        "current",
    ]);
    let dsp = s(&started, "id");
    assert_eq!(s(&started, "status"), "running");
    assert_eq!(started["driver_status"], "Working");
    let handle = s(&started, "handle");
    let st = env.mock();
    assert_eq!(st.spawned.len(), 1);
    let spawn = &st.spawned[0].spec;
    assert_eq!(spawn.argv[0], "claude");
    for (k, v) in [
        ("ORCH_RUN", env.run.clone().unwrap()),
        ("ORCH_DISPATCH", dsp.clone()),
        ("ORCH_TASK", a.clone()),
    ] {
        assert!(spawn.env.contains(&(k.to_string(), v)), "missing {k}");
    }
    assert!(
        spawn
            .env
            .iter()
            .any(|(k, v)| k == "ORCH_DB" && Path::new(v).is_absolute())
    );
    assert!(env.ready().is_empty());

    // worker asks, coordinator checks
    let ask = env.worker_json(
        &dsp,
        &a,
        &["ask", "--question", "which db?", "--options", "pg,sqlite"],
    );
    let msgs = env.json(&["check"]);
    assert_eq!(types(&msgs), ["question"]);
    assert!(s(&msgs[0], "body").contains("which db?"));
    assert!(
        env.json(&["check"]).as_array().unwrap().is_empty(),
        "check marks read"
    );

    // reply nudges the worker once it is idle
    let mut st = env.mock();
    st.statuses.insert(handle.clone(), WorkerStatus::Idle);
    st.save(&env.mock_dir()).unwrap();
    let id = ask["id"].as_i64().unwrap().to_string();
    env.json(&["reply", "--id", &id, "--body", "use sqlite"]);
    let sent = env.mock().sent;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].handle, handle);
    assert_eq!(sent[0].text, "Reply to your question: use sqlite");
    let got = env.worker_json(&dsp, &a, &["check"]);
    assert_eq!(types(&got), ["reply"]);

    // done settles dispatch and task, and unblocks B
    env.worker_json(
        &dsp,
        &a,
        &["done", "--outcome", "succeeded", "--summary", "all green"],
    );
    assert_eq!(
        s(&env.json(&["worker-show", "--dispatch", &dsp]), "status"),
        "succeeded"
    );
    assert_eq!(env.ready(), vec![b.clone()]);
    let done = env.json(&["check", "--types", "worker_done"]);
    assert_eq!(types(&done), ["worker_done"]);
    env.cmd(&["done", "--outcome", "failed"]).assert().code(2);

    // empty wait times out with exit 4
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);

    // a worker that exits without worker_done escalates to the coordinator
    let b_dsp = s(
        &env.json(&["worker-start", "--task", &b, "--agent", "claude"]),
        "id",
    );
    let b_handle = s(&env.json(&["worker-show", "--dispatch", &b_dsp]), "handle");
    let mut st = env.mock();
    st.statuses
        .insert(b_handle, WorkerStatus::Exited { code: Some(1) });
    st.save(&env.mock_dir()).unwrap();
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    assert_eq!(types(&out), ["escalation"]);
    assert_eq!(s(&out[0], "from_addr"), format!("dispatch:{b_dsp}"));
    let shown = env.json(&["worker-show", "--dispatch", &b_dsp]);
    assert_eq!(s(&shown, "status"), "failed");
    // same status again is deduped
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
}

#[test]
fn stop_returns_task_to_pending_and_gates_block() {
    let mut env = Env::new();
    env.run = Some(s(&env.json(&["run-create", "--objective", "o"]), "id"));
    let started = env.json(&["worker-start", "--spec", "inline task", "--agent", "codex"]);
    let (dsp, task) = (s(&started, "id"), s(&started, "task_id"));
    env.json(&["worker-stop", "--dispatch", &dsp]);
    assert_eq!(env.ready(), vec![task.clone()]);
    env.cmd(&["worker-stop", "--dispatch", &dsp])
        .assert()
        .code(5);

    let gate = s(
        &env.json(&[
            "gate-create",
            "--task",
            &task,
            "--question",
            "ok?",
            "--options",
            "yes,no",
        ]),
        "id",
    );
    assert!(env.ready().is_empty());
    env.json(&["gate-resolve", "--gate", &gate, "--choice", "yes"]);
    assert_eq!(env.ready(), vec![task]);
    env.cmd(&["worker-show", "--dispatch", "dsp_missing"])
        .assert()
        .code(3);
}

#[test]
fn run_resolution_errors_without_a_run() {
    let env = Env::new();
    env.cmd(&["task-list"]).assert().code(2);
    env.cmd(&["no-such-verb"]).assert().code(2);
}

#[test]
fn worker_done_closes_pane_unless_keep_open() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&["--keep-open"]);
    env.done(&a, &[]);
    env.done(&b, &[]);
    // Not reported yet, so nothing is closed, and peek reports nothing as consumed.
    env.json(&["check", "--peek"]);
    assert!(env.mock().stopped.is_empty());
    assert!(env.show(&a)["closed_at"].is_null());

    let got = env.json(&["check"]);
    assert_eq!(types(&got), ["worker_done", "worker_done"]);
    assert_eq!(env.mock().stopped, vec![s(&a, "handle")]);
    assert!(env.show(&a)["closed_at"].is_i64());
    assert!(env.show(&b)["closed_at"].is_null());
    assert_eq!(env.show(&a)["status"], "succeeded");
    assert_eq!(env.show(&b)["keep_open"], true);
}

#[test]
fn worker_stop_cleans_up_settled_dispatch() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.done(&a, &[]);
    let stopped = env.json(&["worker-stop", "--dispatch", &s(&a, "id")]);
    assert_eq!(s(&stopped, "status"), "succeeded");
    assert!(stopped["closed_at"].is_i64());
    assert_eq!(env.mock().stopped, vec![s(&a, "handle")]);
    // The task stays completed.
    let tasks = env.json(&["task-list", "--status", "completed"]);
    assert_eq!(tasks.as_array().unwrap().len(), 1);
    env.cmd(&["worker-stop", "--dispatch", &s(&a, "id")])
        .assert()
        .code(5);
}

#[test]
fn run_close_refuses_open_work_and_force_cleans_up() {
    let mut env = Env::new();
    let run = env.run();
    let pending = s(
        &env.json(&["task-create", "--title", "later", "--spec", "x"]),
        "id",
    );
    let a = env.start(&[]);
    let out = env.cmd(&["run-close"]).assert().code(5);
    let err = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    assert!(err.contains(&pending), "{err}");
    assert!(err.contains(&s(&a, "id")), "{err}");
    assert_eq!(s(&env.json(&["run-show"]), "status"), "active");

    let closed = env.json(&["run-close", "--force"]);
    assert_eq!(s(&closed, "id"), run);
    assert_eq!(s(&closed, "status"), "closed");
    assert_eq!(s(&env.show(&a), "status"), "stopped");
    assert!(env.show(&a)["closed_at"].is_i64());
    assert_eq!(env.mock().stopped, vec![s(&a, "handle")]);
    let cancelled = env.json(&["task-list", "--status", "cancelled"]);
    assert_eq!(cancelled.as_array().unwrap().len(), 2);
    env.cmd(&["run-close"]).assert().code(5);
}

#[test]
fn run_close_closes_keep_open_panes_and_closed_run_has_nothing_ready() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&["--keep-open"]);
    env.done(&a, &[]);
    env.json(&["check"]);
    assert!(env.mock().stopped.is_empty());
    let task = s(&a, "task_id");
    env.json(&["run-close"]);
    assert_eq!(env.mock().stopped, vec![s(&a, "handle")]);
    assert!(env.show(&a)["closed_at"].is_i64());

    env.json(&["task-update", "--task", &task, "--status", "pending"]);
    assert!(env.ready().is_empty());
    assert_eq!(env.text(&["task-list", "--ready"]).trim(), "no ready tasks");
    env.cmd(&["worker-start", "--task", &task, "--agent", "claude"])
        .assert()
        .code(5);
}

#[test]
fn last_status_is_a_json_value() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let mut st = env.mock();
    st.statuses.insert(s(&a, "handle"), WorkerStatus::Idle);
    st.save(&env.mock_dir()).unwrap();
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    let list = env.json(&["worker-list"]);
    assert_eq!(list[0]["last_status"], "Idle");
}

#[test]
fn worktree_current_is_recorded_and_dispatch_worktree_is_reused() {
    let mut env = Env::new();
    env.run();
    let sub = env.dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let sub = sub.canonicalize().unwrap();
    let out = env
        .cmd(&[
            "worker-start",
            "--spec",
            "impl",
            "--agent",
            "claude",
            "--worktree",
            "current",
            "--json",
        ])
        .current_dir(&sub)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let a: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(s(&a, "worktree"), sub.to_string_lossy());

    let b = env.start(&["--worktree", &format!("dispatch:{}", s(&a, "id"))]);
    assert_eq!(s(&b, "worktree"), s(&a, "worktree"));
    assert_eq!(env.mock().spawned[1].spec.cwd, sub);

    for bad in ["dispatch:dsp_missing", "dispatch:"] {
        let code = if bad.ends_with(':') { 2 } else { 3 };
        env.cmd(&[
            "worker-start",
            "--spec",
            "x",
            "--agent",
            "claude",
            "--worktree",
            bad,
        ])
        .assert()
        .code(code);
    }
    // Rejected worktrees leave no failed dispatch behind.
    assert_eq!(env.json(&["worker-list"]).as_array().unwrap().len(), 2);
}

#[test]
fn done_stores_summary_report_and_timing() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.done(&a, &["--summary", "added util", "--report", "REVIEW.md"]);
    let shown = env.show(&a);
    assert_eq!(s(&shown, "summary"), "added util");
    let report = s(&shown, "report_path");
    assert!(Path::new(&report).is_absolute() && report.ends_with("REVIEW.md"));
    assert!(shown["started_at"].as_i64().unwrap() <= shown["settled_at"].as_i64().unwrap());
    assert!(shown["duration_ms"].as_i64().unwrap() >= 0);

    let human = env.text(&["worker-show", "--dispatch", &s(&a, "id")]);
    for want in [
        "status: succeeded",
        "summary: added util",
        "REVIEW.md",
        "pane: open",
        "task: ",
    ] {
        assert!(human.contains(want), "missing {want} in {human}");
    }
    assert!(env.text(&["worker-list"]).contains("pane open"));
    env.json(&["worker-stop", "--dispatch", &s(&a, "id")]);
    assert!(env.text(&["worker-list"]).contains("pane closed"));
}

#[test]
fn human_summaries_and_empty_lists() {
    let mut env = Env::new();
    env.run();
    assert_eq!(env.text(&["worker-list"]).trim(), "no workers");
    assert_eq!(env.text(&["task-list", "--ready"]).trim(), "no ready tasks");
    assert_eq!(env.text(&["gate-list"]).trim(), "no gates");
    assert_eq!(env.json(&["worker-list"]), serde_json::json!([]));

    let a = env.start(&[]);
    let gate = s(
        &env.json(&[
            "gate-create",
            "--task",
            &s(&a, "task_id"),
            "--question",
            "Ship it?",
            "--options",
            "yes,no",
        ]),
        "id",
    );
    env.worker_json(&s(&a, "id"), &s(&a, "task_id"), &["ask", "--question", "q"]);
    let show = env.text(&["run-show"]);
    for want in [
        "tasks: 1 dispatched",
        "workers: 1 running",
        "open gates: 1",
        &gate,
        "unread messages: 1",
    ] {
        assert!(show.contains(want), "missing {want} in {show}");
    }
    let json = env.json(&["run-show"]);
    assert_eq!(json["tasks"]["dispatched"], 1);
    assert_eq!(json["unread_messages"], 1);
    assert_eq!(json["open_gates"].as_array().unwrap().len(), 1);

    let resolved = env.text(&["gate-resolve", "--gate", &gate, "--choice", "yes"]);
    assert!(
        resolved.contains("yes") && resolved.contains("resolved"),
        "{resolved}"
    );
}

#[test]
fn worker_read_strips_chrome_unless_raw() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let mut st = env.mock();
    let raw = "hello\n\n\n┃  \n▀▀▀▀▀▀\n\nworld\n";
    st.sent.push(agent_orchestration::driver::mock::Sent {
        handle: s(&a, "handle"),
        text: raw.into(),
    });
    st.save(&env.mock_dir()).unwrap();
    let id = s(&a, "id");
    assert_eq!(
        env.text(&["worker-read", "--dispatch", &id]),
        "hello\n\nworld\n"
    );
    assert_eq!(
        env.text(&["worker-read", "--dispatch", &id, "--raw"]),
        format!("{raw}\n")
    );
}

#[test]
fn help_describes_every_subcommand_and_flag() {
    let out = cargo_bin_cmd!("orch")
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let help = String::from_utf8(out).unwrap();
    let names: Vec<String> = help
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next().map(String::from))
        .filter(|n| n != "help")
        .collect();
    assert!(names.len() >= 20, "{names:?}");
    for n in names {
        let out = cargo_bin_cmd!("orch")
            .args([&n, "-h"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let text = String::from_utf8(out).unwrap();
        for l in text
            .lines()
            .filter(|l| l.trim_start().starts_with("--") && !l.contains("--help"))
        {
            let described = l.split("  ").filter(|p| !p.trim().is_empty()).count() > 1;
            assert!(described, "{n}: flag without help: {l}");
        }
    }
}
