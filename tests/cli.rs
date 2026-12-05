use std::path::{Path, PathBuf};

use assert_cmd::cargo::cargo_bin_cmd;
use conch::driver::WorkerStatus;
use conch::driver::mock::MockState;
use serde_json::Value;

struct Env {
    dir: tempfile::TempDir,
    run: Option<String>,
    /// `CONCH_DELIVERY_GRACE_MS`, 0 unless a test is about the boot grace.
    grace: &'static str,
}

impl Env {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            run: None,
            grace: "0",
        }
    }

    fn mock_dir(&self) -> PathBuf {
        self.dir.path().join("mock")
    }

    fn cmd(&self, args: &[&str]) -> assert_cmd::Command {
        let mut c = cargo_bin_cmd!("conch");
        c.args(args)
            .current_dir(self.dir.path())
            .env("CONCH_DB", self.dir.path().join("conch.db"))
            .env("CONCH_MOCK_DIR", self.mock_dir())
            .env("CONCH_DRIVER", "mock")
            .env("CONCH_CLOSE_DELAY", "3600")
            .env("CONCH_DELIVERY_GRACE_MS", self.grace)
            .env_remove("CONCH_RUN")
            .env_remove("CONCH_DISPATCH")
            .env_remove("CONCH_TASK");
        if let Some(r) = &self.run {
            c.env("CONCH_RUN", r);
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
            .env("CONCH_DISPATCH", dispatch)
            .env("CONCH_TASK", task)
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

    /// Worker `done` with a given `CONCH_CLOSE_DELAY` (seconds).
    fn done_delay(&self, d: &Value, delay: &str) {
        self.cmd(&["done", "--outcome", "succeeded", "--json"])
            .env("CONCH_DISPATCH", s(d, "id"))
            .env("CONCH_TASK", s(d, "task_id"))
            .env("CONCH_CLOSE_DELAY", delay)
            .assert()
            .success();
    }

    fn set_status(&self, d: &Value, status: WorkerStatus) {
        let mut st = self.mock();
        st.statuses.insert(s(d, "handle"), status);
        st.save(&self.mock_dir()).unwrap();
    }

    /// The detached reaper is asynchronous, so poll the dispatch until `f` holds.
    fn wait_for(&self, d: &Value, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..100 {
            let v = self.show(d);
            if f(&v) {
                return v;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("timed out waiting for {what}");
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

    // worker-start records a dispatch and the mock sees a spawn with CONCH_* env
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
    assert_eq!(started["driver_status"], "working");
    let handle = s(&started, "handle");
    let st = env.mock();
    assert_eq!(st.spawned.len(), 1);
    let spawn = &st.spawned[0].spec;
    assert_eq!(spawn.argv[0], "claude");
    for (k, v) in [
        ("CONCH_RUN", env.run.clone().unwrap()),
        ("CONCH_DISPATCH", dsp.clone()),
        ("CONCH_TASK", a.clone()),
    ] {
        assert!(spawn.env.contains(&(k.to_string(), v)), "missing {k}");
    }
    assert!(
        spawn
            .env
            .iter()
            .any(|(k, v)| k == "CONCH_DB" && Path::new(v).is_absolute())
    );
    assert!(spawn.env.iter().any(|(k, v)| k == "CONCH_BIN"
        && Path::new(v).is_absolute()
        && Path::new(v).file_name().is_some_and(|n| n == "conch")));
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
fn done_schedules_close_and_keep_open_never_does() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&["--keep-open"]);
    env.done(&a, &[]);
    env.done(&b, &[]);
    let (sa, sb) = (env.show(&a), env.show(&b));
    assert_eq!(
        sa["close_at"].as_i64().unwrap() - sa["settled_at"].as_i64().unwrap(),
        3_600_000
    );
    assert!(sb["close_at"].is_null());
    assert!(sa["closed_at"].is_null());
    let human = env.text(&["worker-show", "--dispatch", &s(&a, "id")]);
    assert!(human.contains("pane: closes in "), "{human}");
    let human = env.text(&["worker-show", "--dispatch", &s(&b, "id")]);
    assert!(human.contains("pane: kept open"), "{human}");
    // Reporting the message to the coordinator no longer closes anything.
    assert_eq!(types(&env.json(&["check"])), ["worker_done", "worker_done"]);
    assert!(env.mock().stopped.is_empty());
}

#[test]
fn zero_delay_closes_the_pane_right_away() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.done_delay(&a, "0");
    let v = env.wait_for(&a, "pane close", |v| v["closed_at"].is_i64());
    assert_eq!(v["status"], "succeeded");
    assert_eq!(env.mock().stopped, vec![s(&a, "handle")]);
}

#[test]
fn overdue_panes_are_reaped_by_later_verbs() {
    let mut env = Env::new();
    let run = env.run();
    let a = env.start(&[]);
    // Settle straight through the store, as if the detached reaper had died.
    let mut store = conch::store::Store::open(&env.dir.path().join("conch.db")).unwrap();
    store
        .settle_dispatch(&s(&a, "id"), "succeeded", "ok", None, None, 1000)
        .unwrap();
    assert!(env.text(&["worker-list"]).contains("pane closes in"));
    assert!(env.mock().stopped.is_empty());
    std::thread::sleep(std::time::Duration::from_millis(1300));
    env.json(&["run-show"]);
    assert_eq!(env.mock().stopped, vec![s(&a, "handle")]);
    assert!(env.show(&a)["closed_at"].is_i64());
    assert_eq!(s(&env.json(&["run-show"]), "id"), run);
}

#[test]
fn focused_pane_is_kept_open() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let mut st = env.mock();
    st.focused.push(s(&a, "handle"));
    st.save(&env.mock_dir()).unwrap();
    env.done_delay(&a, "0");
    let v = env.wait_for(&a, "keep_open", |v| v["keep_open"] == true);
    assert!(v["close_at"].is_null() && v["closed_at"].is_null());
    assert!(env.mock().stopped.is_empty());
    // Later verbs leave it alone.
    env.json(&["worker-list"]);
    assert!(env.mock().stopped.is_empty());
}

#[test]
fn worker_keep_open_cancels_the_close() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&[]);
    env.done(&a, &[]);
    let kept = env.json(&["worker-keep-open", "--dispatch", &s(&a, "id")]);
    assert_eq!(kept["keep_open"], true);
    assert!(kept["close_at"].is_null());
    // Also works while the worker still runs, and then settling sets no close_at.
    env.json(&["worker-keep-open", "--dispatch", &s(&b, "id")]);
    env.done(&b, &[]);
    assert!(env.show(&b)["close_at"].is_null());
    let human = env.text(&["worker-show", "--dispatch", &s(&b, "id")]);
    assert!(human.contains("pane: kept open"), "{human}");
    env.json(&["worker-stop", "--dispatch", &s(&a, "id")]);
    env.cmd(&["worker-keep-open", "--dispatch", &s(&a, "id")])
        .assert()
        .code(5);
}

#[test]
fn exited_worker_escalates_in_plain_words_and_schedules_close() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&[]);
    env.set_status(&a, WorkerStatus::Exited { code: Some(3) });
    env.set_status(&b, WorkerStatus::Exited { code: None });
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    let bodies: Vec<String> = out
        .as_array()
        .unwrap()
        .iter()
        .map(|m| s(m, "body"))
        .collect();
    let keep = |id: &str| {
        format!("pane closes in 3600s; keep it with: conch worker-keep-open --dispatch {id}")
    };
    assert!(
        bodies.contains(&format!(
            "dispatch {} exited with code 3 without running conch done\n{}",
            s(&a, "id"),
            keep(&s(&a, "id"))
        )),
        "{bodies:?}"
    );
    assert!(
        bodies.contains(&format!(
            "dispatch {} exited without running conch done\n{}",
            s(&b, "id"),
            keep(&s(&b, "id"))
        )),
        "{bodies:?}"
    );
    assert!(env.show(&a)["close_at"].is_i64());
    assert!(env.show(&a)["closed_at"].is_null());
}

#[test]
fn exited_worker_with_zero_delay_is_closed_by_check() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.set_status(&a, WorkerStatus::Exited { code: Some(1) });
    env.cmd(&["check", "--wait", "--timeout", "5"])
        .env("CONCH_CLOSE_DELAY", "0")
        .assert()
        .success();
    assert!(env.show(&a)["closed_at"].is_i64());
    assert_eq!(env.mock().stopped, vec![s(&a, "handle")]);
}

#[test]
fn send_to_idle_worker_types_it_in_and_busy_worker_gets_it_when_idle() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let id = s(&a, "id");
    let to = format!("dispatch:{id}");

    env.set_status(&a, WorkerStatus::Idle);
    let m = env.json(&[
        "send",
        "--to",
        &to,
        "--type",
        "note",
        "--body",
        "use python 3",
    ]);
    assert!(m["delivered_at"].is_i64());
    let sent = env.mock().sent;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].text, "Note from coordinator: use python 3");

    // A long body is replaced by a pointer to `conch check`.
    let long = "x".repeat(2000);
    env.json(&["send", "--to", &to, "--type", "note", "--body", &long]);
    assert_eq!(
        env.mock().sent[1].text,
        "You have new conch messages. Run: conch check"
    );

    // A working worker keeps it pending.
    env.set_status(&a, WorkerStatus::Working);
    let m = env.json(&["send", "--to", &to, "--type", "note", "--body", "later"]);
    assert!(m["delivered_at"].is_null());
    assert_eq!(env.mock().sent.len(), 2);
    let show = env.text(&["run-show"]);
    assert!(show.contains("undelivered to workers: 1"), "{show}");
    assert_eq!(env.json(&["run-show"])["undelivered_to_workers"], 1);

    // check --wait delivers it when it sees the worker idle.
    env.set_status(&a, WorkerStatus::Idle);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    let sent = env.mock().sent;
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2].text, "Note from coordinator: later");
    assert!(
        env.text(&["run-show"])
            .contains("undelivered to workers: 0")
    );
    // Delivered once only.
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert_eq!(env.mock().sent.len(), 3);
}

#[test]
fn reply_to_busy_worker_waits_and_inbox_shows_receipts() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let (id, task) = (s(&a, "id"), s(&a, "task_id"));
    let ask = env.worker_json(&id, &task, &["ask", "--question", "q?"]);
    let ask_id = ask["id"].as_i64().unwrap().to_string();
    let reply = env.json(&["reply", "--id", &ask_id, "--body", "yes"]);
    assert!(reply["delivered_at"].is_null());
    assert!(env.mock().sent.is_empty());

    let to = format!("dispatch:{id}");
    let human = env.text(&["inbox", "--to", &to]);
    assert!(
        human.contains("reply") && human.contains("CREATED"),
        "{human}"
    );
    let list = env.json(&["inbox", "--to", &to]);
    assert!(list[0]["delivered_at"].is_null() && list[0]["read_at"].is_null());

    env.json(&["check"]);
    env.set_status(&a, WorkerStatus::Idle);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert_eq!(env.mock().sent[0].text, "Reply to your question: yes");
    let list = env.json(&["inbox", "--to", &to]);
    assert!(list[0]["delivered_at"].is_i64() && list[0]["read_at"].is_null());

    // The worker reading it records read_at.
    env.worker_json(&id, &task, &["check"]);
    let list = env.json(&["inbox", "--to", &to]);
    assert!(list[0]["read_at"].is_i64());
    // Without --to a coordinator lists its own mailbox.
    assert_eq!(env.json(&["inbox"])[0]["type"], "question");
}

#[test]
fn task_list_marks_gated_tasks() {
    let mut env = Env::new();
    env.run();
    let t = s(
        &env.json(&["task-create", "--title", "hold", "--spec", "x"]),
        "id",
    );
    let gate = s(
        &env.json(&[
            "gate-create",
            "--task",
            &t,
            "--question",
            "ok?",
            "--options",
            "yes,no",
        ]),
        "id",
    );
    let human = env.text(&["task-list"]);
    assert!(human.contains("pending (gated)"), "{human}");
    assert_eq!(env.json(&["task-list"])[0]["gated"], true);
    env.json(&["gate-resolve", "--gate", &gate, "--choice", "yes"]);
    let human = env.text(&["task-list"]);
    assert!(!human.contains("gated"), "{human}");
    assert_eq!(env.json(&["task-list"])[0]["gated"], false);
}

#[test]
fn worker_stop_says_what_it_did() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&[]);
    env.done(&b, &[]);
    let (ia, ib) = (s(&a, "id"), s(&b, "id"));
    assert_eq!(
        env.text(&["worker-stop", "--dispatch", &ia]).trim(),
        format!("{ia} stopped, pane closed")
    );
    assert_eq!(
        env.text(&["worker-stop", "--dispatch", &ib]).trim(),
        format!("{ib} pane closed (status unchanged: succeeded)")
    );
}

#[test]
fn spawned_argv_carries_the_full_prompt() {
    let mut env = Env::new();
    env.run();
    let spec =
        "Line one\nsay \"hi\" and 'bye' with `ticks` and $HOME and {prompt_file}\nLine three";
    let a = env.json(&["worker-start", "--spec", spec, "--agent", "claude"]);
    let argv = env.mock().spawned[0].spec.argv.clone();
    assert_eq!(argv.len(), 2);
    assert!(argv[1].contains(spec), "{}", argv[1]);
    assert!(argv[1].contains(&format!("Dispatch id: {}", s(&a, "id"))));
    assert!(argv[1].contains("\"${CONCH_BIN:-conch}\" done"));
    // The prompt file is still written for the record.
    let file = env
        .dir
        .path()
        .join("prompts")
        .join(format!("{}.md", s(&a, "id")));
    assert_eq!(std::fs::read_to_string(file).unwrap(), argv[1]);

    // Overrides can use {prompt} and {prompt_file}.
    let out = env
        .cmd(&[
            "worker-start",
            "--spec",
            "other",
            "--agent",
            "mine",
            "--json",
        ])
        .env(
            "CONCH_AGENT_MINE",
            "mybin --msg {prompt} --file {prompt_file}",
        )
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let b: Value = serde_json::from_slice(&out).unwrap();
    let argv = env.mock().spawned[1].spec.argv.clone();
    assert_eq!(argv[0..2], ["mybin", "--msg"]);
    assert!(argv[2].contains("other"));
    assert!(argv[4].ends_with(&format!("{}.md", s(&b, "id"))));
}

#[test]
fn run_close_force_lists_what_it_stopped_and_cancelled() {
    let mut env = Env::new();
    env.run();
    let pending = s(
        &env.json(&["task-create", "--title", "later", "--spec", "x"]),
        "id",
    );
    let a = env.start(&[]);
    let human = env.text(&["run-close", "--force"]);
    assert!(
        human.contains(&format!("stopped worker {}", s(&a, "id"))),
        "{human}"
    );
    assert!(
        human.contains(&format!("cancelled task {pending} (was pending): later")),
        "{human}"
    );
    assert!(
        human.contains(&format!(
            "cancelled task {} (was dispatched): ",
            s(&a, "task_id")
        )),
        "{human}"
    );
    assert!(!human.contains("nothing to stop"), "{human}");
}

#[test]
fn run_close_lists_panes_it_closed_and_says_when_idle() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.done(&a, &[]);
    let id = s(&a, "id");
    let human = env.text(&["run-close"]);
    assert!(
        human.contains(&format!("closed pane {id} (succeeded)")),
        "{human}"
    );
    assert!(!human.contains("nothing to stop"), "{human}");

    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.done(&a, &[]);
    env.json(&["worker-stop", "--dispatch", &s(&a, "id")]);
    let closed = env.json(&["run-close"]);
    assert_eq!(closed["closed_panes"], serde_json::json!([]));

    let mut env = Env::new();
    env.run();
    assert!(
        env.text(&["run-close"])
            .contains("nothing to stop or cancel")
    );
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

    env.cmd(&["task-update", "--task", &task, "--status", "pending"])
        .assert()
        .code(5);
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
    assert_eq!(list[0]["last_status"], "idle");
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

    let b = env.start(&[
        "--worktree",
        &format!("dispatch:{}", s(&a, "id")),
        "--allow-shared",
    ]);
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
    let body = s(&env.json(&["check", "--types", "worker_done"])[0], "body");
    assert!(body.contains(&format!("report: {report}")), "{body}");
    assert!(shown["started_at"].as_i64().unwrap() <= shown["settled_at"].as_i64().unwrap());
    assert!(shown["duration_ms"].as_i64().unwrap() >= 0);

    let human = env.text(&["worker-show", "--dispatch", &s(&a, "id")]);
    for want in [
        "status: succeeded",
        "summary: added util",
        "REVIEW.md",
        "pane: closes in",
        "task: ",
    ] {
        assert!(human.contains(want), "missing {want} in {human}");
    }
    assert!(env.text(&["worker-list"]).contains("pane closes in"));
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
    let raw = "hello   \n\n\n┃  \n▀▀▀▀▀▀\n\nworld\t \n";
    st.sent.push(conch::driver::mock::Sent {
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
    let out = cargo_bin_cmd!("conch")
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
        let out = cargo_bin_cmd!("conch")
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

#[test]
fn subcommand_help_lists_command_options_before_global_ones() {
    let out = cargo_bin_cmd!("conch")
        .args(["worker-start", "-h"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let help = String::from_utf8(out).unwrap();
    let at = |needle: &str| {
        help.find(needle)
            .unwrap_or_else(|| panic!("no {needle} in {help}"))
    };
    assert!(at("--keep-open") < at("Global options"), "{help}");
    assert!(at("Global options") < at("--json"), "{help}");
    assert!(at("Global options") < at("--run"), "{help}");
}

/// Removes the handle from the mock, so the driver reports the pane as gone.
fn forget_pane(env: &Env, d: &Value) {
    let mut st = env.mock();
    st.spawned.retain(|x| x.handle != s(d, "handle"));
    st.save(&env.mock_dir()).unwrap();
}

#[test]
fn worker_read_on_a_closed_pane_says_so() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&[]);
    let c = env.start(&[]);
    env.done_delay(&a, "0");
    env.wait_for(&a, "pane close", |v| v["closed_at"].is_i64());
    forget_pane(&env, &b);
    for (d, closed_by_conch) in [(&a, true), (&b, false)] {
        let id = s(d, "id");
        let out = env
            .cmd(&["worker-read", "--dispatch", &id])
            .assert()
            .code(3)
            .get_output()
            .clone();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(
            err.trim(),
            format!("conch: {id} pane closed"),
            "{closed_by_conch}"
        );
    }
    // An open pane still reads.
    env.cmd(&["worker-read", "--dispatch", &s(&c, "id")])
        .assert()
        .success();
    // Stop and keep-open on a conch-closed pane stay plain conflicts.
    for verb in ["worker-stop", "worker-keep-open"] {
        let err = env
            .cmd(&[verb, "--dispatch", &s(&a, "id")])
            .assert()
            .code(5)
            .get_output()
            .stderr
            .clone();
        let err = String::from_utf8(err).unwrap();
        assert!(
            err.contains("pane already closed") && !err.contains("driver"),
            "{err}"
        );
    }
}

#[test]
fn delivery_to_a_vanished_pane_says_pane_closed() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    forget_pane(&env, &a);
    let to = format!("dispatch:{}", s(&a, "id"));
    let err = env
        .cmd(&["send", "--to", &to, "--type", "note", "--body", "hi"])
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8(err).unwrap();
    assert!(
        err.contains("pane closed") && !err.contains("driver not found"),
        "{err}"
    );
}

#[test]
fn settle_messages_end_with_the_pane_fate() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&["--keep-open"]);
    env.done_delay(&a, "120");
    env.done(&b, &[]);
    let out = env.json(&["check"]);
    let body_of = |d: &Value| {
        out.as_array()
            .unwrap()
            .iter()
            .find(|m| m["from_addr"] == format!("dispatch:{}", s(d, "id")))
            .map(|m| s(m, "body"))
            .unwrap()
    };
    assert!(
        body_of(&a).ends_with(&format!(
            "\npane closes in 120s; keep it with: conch worker-keep-open --dispatch {}",
            s(&a, "id")
        )),
        "{}",
        body_of(&a)
    );
    assert!(body_of(&b).ends_with("\npane kept open"), "{}", body_of(&b));
}

#[test]
fn worker_show_prompt_prints_the_exact_prompt() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let id = s(&a, "id");
    let sent = env.mock().spawned[0].spec.argv[1].clone();
    let out = env.text(&["worker-show", "--dispatch", &id, "--prompt"]);
    assert_eq!(out, sent);
    let v = env.json(&["worker-show", "--dispatch", &id, "--prompt"]);
    assert_eq!(s(&v, "prompt"), sent);
    assert!(env.show(&a).get("prompt").is_none());
    let file = env.dir.path().join("prompts").join(format!("{id}.md"));
    std::fs::remove_file(file).unwrap();
    env.cmd(&["worker-show", "--dispatch", &id, "--prompt"])
        .assert()
        .code(3);
}

#[test]
fn derived_titles_are_cut_at_50_chars_and_the_prompt_shows_each_part_once() {
    let mut env = Env::new();
    env.run();
    let long =
        "Create mathutil.py with an add function and a unittest file test_mathutil.py covering it";
    let a = env.json(&[
        "worker-start",
        "--spec",
        &format!("{long}\nmore"),
        "--agent",
        "claude",
    ]);
    let title = s(&env.json(&["task-list"])[0], "title");
    assert!(
        title.ends_with('\u{2026}') && title.chars().count() <= 50,
        "{title}"
    );
    assert!(
        title.starts_with("Create mathutil.py with an add function"),
        "{title}"
    );
    let human = env.text(&["worker-show", "--dispatch", &s(&a, "id")]);
    assert!(
        human.contains(&format!("{} {title}\n", s(&a, "task_id"))),
        "{human}"
    );
    let prompt = env.mock().spawned[0].spec.argv[1].clone();
    assert_eq!(prompt.matches(&title).count(), 1, "{prompt}");
    assert_eq!(prompt.matches("more").count(), 1, "{prompt}");

    // A spec that is its own title is not repeated.
    env.json(&["worker-start", "--spec", "do it", "--agent", "claude"]);
    let prompt = env.mock().spawned[1].spec.argv[1].clone();
    assert_eq!(prompt.matches("do it").count(), 1, "{prompt}");
    assert!(!prompt.contains("Title:"), "{prompt}");

    // --title wins, and needs a spec to apply to.
    env.json(&[
        "worker-start",
        "--title",
        "Short",
        "--spec",
        "do it",
        "--agent",
        "claude",
    ]);
    assert_eq!(s(&env.json(&["task-list"])[2], "title"), "Short");
    let prompt = env.mock().spawned[2].spec.argv[1].clone();
    assert!(
        prompt.contains("Title: Short") && prompt.contains("do it"),
        "{prompt}"
    );
    let task = s(
        &env.json(&["task-create", "--title", "t", "--spec", "x"]),
        "id",
    );
    env.cmd(&[
        "worker-start",
        "--task",
        &task,
        "--title",
        "no",
        "--agent",
        "claude",
    ])
    .assert()
    .code(2);
}

#[test]
fn settled_dispatches_do_not_keep_a_stale_last_status() {
    let mut env = Env::new();
    env.run();
    let ds: Vec<Value> = (0..4).map(|_| env.start(&[])).collect();
    // Record `Working` for each, as a coordinator watching them would.
    for d in &ds {
        env.set_status(d, WorkerStatus::Working);
    }
    env.set_status(&ds[0], WorkerStatus::Idle);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert_eq!(env.show(&ds[0])["last_status"], "idle");

    env.done(&ds[0], &[]);
    env.set_status(&ds[1], WorkerStatus::Exited { code: Some(1) });
    env.cmd(&["check", "--wait", "--timeout", "5"])
        .assert()
        .success();
    env.json(&["worker-stop", "--dispatch", &s(&ds[2], "id")]);
    env.json(&["run-close", "--force"]);
    for d in &ds {
        let v = env.show(d);
        assert_ne!(s(&v, "status"), "running");
        assert!(v["last_status"].is_null(), "{v}");
    }
    assert!(
        env.json(&["worker-list"])
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["last_status"].is_null())
    );
}

#[test]
fn check_wait_timeout_lists_what_is_still_running() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&[]);
    let out = env
        .cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    let err = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    let want = |d: &Value| format!("{} (claude, ", s(d, "id"));
    assert!(
        err.starts_with("conch: timed out; still running: "),
        "{err}"
    );
    assert!(err.contains(&want(&a)) && err.contains(&want(&b)), "{err}");

    // A worker only learns that it timed out.
    let out = env
        .cmd(&["check", "--wait", "--timeout", "1"])
        .env("CONCH_DISPATCH", s(&a, "id"))
        .assert()
        .code(4);
    assert_eq!(out.get_output().stderr, b"conch: timed out\n");

    // Nothing running, and it says so.
    env.json(&["worker-stop", "--dispatch", &s(&a, "id")]);
    env.json(&["worker-stop", "--dispatch", &s(&b, "id")]);
    let out = env
        .cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert_eq!(
        out.get_output().stderr,
        b"conch: nothing to wait for; no workers running\n"
    );
}

#[test]
fn run_create_prints_an_export_hint_but_json_is_unchanged() {
    let env = Env::new();
    let human = env.text(&["run-create", "--objective", "o"]);
    let mut lines = human.lines();
    let id = lines.next().unwrap();
    assert!(id.starts_with("run_"), "{human}");
    assert_eq!(
        lines.next(),
        Some(format!("export CONCH_RUN={id}").as_str())
    );
    assert_eq!(lines.next(), None);
    let v = env.json(&["run-create", "--objective", "o"]);
    assert!(v["id"].as_str().unwrap().starts_with("run_") && v.get("export").is_none());
}

#[test]
fn worker_start_prints_the_task_title() {
    let mut env = Env::new();
    env.run();
    let out = env.text(&[
        "worker-start",
        "--spec",
        "first line of the spec\nsecond line",
        "--agent",
        "claude",
    ]);
    assert!(out.contains("\ntitle: first line of the spec"), "{out}");
}

fn err(a: assert_cmd::assert::Assert, code: i32) -> String {
    String::from_utf8(a.code(code).get_output().stderr.clone()).unwrap()
}

impl Env {
    /// A worker call for `d` that may fail.
    fn as_worker(&self, d: &Value, args: &[&str]) -> assert_cmd::assert::Assert {
        self.cmd(args)
            .env("CONCH_DISPATCH", s(d, "id"))
            .env("CONCH_TASK", s(d, "task_id"))
            .assert()
    }
}

#[test]
fn closed_runs_are_read_only() {
    let mut env = Env::new();
    let run = env.run();
    let a = env.start(&[]);
    let pending = s(
        &env.json(&["task-create", "--title", "t", "--spec", "s"]),
        "id",
    );
    let gate = s(
        &env.json(&["gate-create", "--task", &pending, "--question", "q?"]),
        "id",
    );
    let ask = env.worker_json(&s(&a, "id"), &s(&a, "task_id"), &["ask", "--question", "q"]);
    let ask = ask["id"].as_i64().unwrap().to_string();
    env.json(&["run-close", "--force"]);

    let want = format!("run {run} is closed");
    let verbs: Vec<Vec<&str>> = vec![
        vec!["task-create", "--title", "x", "--spec", "y"],
        vec!["task-update", "--task", &pending, "--status", "pending"],
        vec!["worker-start", "--task", &pending, "--agent", "claude"],
        vec!["worker-start", "--spec", "y", "--agent", "claude"],
        vec!["send", "--to", "run:x", "--type", "note", "--body", "b"],
        vec!["reply", "--id", &ask, "--body", "b"],
        vec!["gate-create", "--task", &pending, "--question", "q"],
        vec!["gate-resolve", "--gate", &gate, "--choice", "yes"],
    ];
    for v in verbs {
        let e = err(env.cmd(&v).assert(), 5);
        assert!(e.contains(&want), "{v:?}: {e}");
    }
    for v in [
        vec!["ask", "--question", "q"],
        vec!["done", "--outcome", "failed"],
        vec!["send", "--to", "run:x", "--type", "note", "--body", "b"],
    ] {
        let e = err(env.as_worker(&a, &v), 5);
        assert!(e.contains(&want), "{v:?}: {e}");
    }
    assert_eq!(env.json(&["task-list"]).as_array().unwrap().len(), 2);
    env.json(&["run-show"]);
    env.json(&["worker-list"]);
    env.json(&["gate-list"]);
    env.json(&["inbox"]);
}

#[test]
fn settled_dispatches_cannot_post() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.done(&a, &[]);
    let want = format!("dispatch {} already settled", s(&a, "id"));
    for v in [
        vec!["send", "--to", "run:x", "--type", "note", "--body", "b"],
        vec!["ask", "--question", "q"],
        vec!["done", "--outcome", "failed"],
    ] {
        let e = err(env.as_worker(&a, &v), 5);
        assert!(e.contains(&want), "{v:?}: {e}");
    }
    // Only the done message exists, and nobody can talk to the settled worker.
    assert_eq!(types(&env.json(&["check"])), ["worker_done"]);
    let e = err(
        env.cmd(&[
            "send",
            "--to",
            &format!("dispatch:{}", s(&a, "id")),
            "--type",
            "note",
            "--body",
            "b",
        ])
        .assert(),
        5,
    );
    assert!(e.contains(&want), "{e}");
}

#[test]
fn workers_default_to_a_per_dispatch_report_and_reports_cannot_collide() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let b = env.start(&[]);
    let prompt = env.text(&["worker-show", "--dispatch", &s(&a, "id"), "--prompt"]);
    assert!(
        prompt.contains(&format!(".conch/{}.md", s(&a, "id"))),
        "{prompt}"
    );
    assert!(
        prompt.contains("make no further changes or commits"),
        "{prompt}"
    );

    // No --report changes nothing.
    let c = env.start(&[]);
    env.done(&c, &[]);
    assert!(env.show(&c)["report_path"].is_null());

    env.done(&a, &["--report", "REPORT.md"]);
    let e = err(
        env.as_worker(
            &b,
            &["done", "--outcome", "succeeded", "--report", "REPORT.md"],
        ),
        5,
    );
    assert!(e.contains("report path") && e.contains(&s(&a, "id")), "{e}");
    assert_eq!(s(&env.show(&b), "status"), "running");
    env.done(&b, &["--report", ".conch/b.md"]);
    assert_eq!(s(&env.show(&b), "status"), "succeeded");
}

#[test]
fn send_type_is_note_or_status() {
    let mut env = Env::new();
    let run = env.run();
    let to = format!("run:{run}");
    for bad in ["worker_done", "escalation", "question", "reply", "bogus"] {
        let e = err(
            env.cmd(&["send", "--to", &to, "--type", bad, "--body", "b"])
                .assert(),
            2,
        );
        assert!(e.contains("note") && e.contains("status"), "{e}");
    }
    for ok in ["note", "status"] {
        env.json(&["send", "--to", &to, "--type", ok, "--body", "b"]);
    }
    // Workers keep their own types.
    let a = env.start(&[]);
    env.worker_json(&s(&a, "id"), &s(&a, "task_id"), &["ask", "--question", "q"]);
    env.done(&a, &[]);
    assert_eq!(
        types(&env.json(&["check"])),
        ["note", "status", "question", "worker_done"]
    );
}

#[test]
fn shared_worktrees_need_allow_shared_while_another_worker_runs() {
    let mut env = Env::new();
    env.run();
    let sub = env.dir.path().join("wt");
    std::fs::create_dir(&sub).unwrap();
    let start = |args: &[&str]| {
        let mut full = vec!["worker-start", "--spec", "x", "--agent", "claude"];
        full.extend(args);
        full.push("--json");
        env.cmd(&full).current_dir(&sub).assert()
    };
    let a: Value = serde_json::from_slice(
        &start(&["--worktree", "current"])
            .success()
            .get_output()
            .stdout,
    )
    .unwrap();
    let a_id = s(&a, "id");
    let via = format!("dispatch:{a_id}");
    for wt in [via.as_str(), "current"] {
        let e = err(start(&["--worktree", wt]), 5);
        assert!(e.contains(&a_id) && e.contains("--allow-shared"), "{e}");
    }
    // Nothing was left behind by the refusals, not even a task.
    assert_eq!(env.json(&["worker-list"]).as_array().unwrap().len(), 1);
    assert_eq!(env.json(&["task-list"]).as_array().unwrap().len(), 1);
    start(&["--worktree", &via, "--allow-shared"]).success();

    env.json(&["worker-stop", "--dispatch", &a_id]);
    let list = env.json(&["worker-list"]);
    let other = s(&list[1], "id");
    env.json(&["worker-stop", "--dispatch", &other]);
    // Chained after the writer has finished, no flag needed.
    start(&["--worktree", &via]).success();
}

#[test]
fn not_ready_says_why() {
    let mut env = Env::new();
    env.run();
    let task = |extra: &[&str]| {
        let mut args = vec!["task-create", "--title", "t", "--spec", "s"];
        args.extend(extra);
        s(&env.json(&args), "id")
    };
    let a = task(&[]);
    let b = task(&["--deps", &a]);
    let c = task(&[]);
    let g1 = s(
        &env.json(&["gate-create", "--task", &c, "--question", "q"]),
        "id",
    );
    let d = task(&["--deps", &a]);
    let g2 = s(
        &env.json(&["gate-create", "--task", &d, "--question", "q"]),
        "id",
    );
    let start = |t: &str| {
        err(
            env.cmd(&["worker-start", "--task", t, "--agent", "claude"])
                .assert(),
            5,
        )
    };
    let e = start(&b);
    assert!(
        e.contains(&format!("waiting on deps: {a} (pending)")) && !e.contains("gated"),
        "{e}"
    );
    let e = start(&c);
    assert!(
        e.contains(&format!("gated: {g1} pending")) && !e.contains("deps"),
        "{e}"
    );
    let e = start(&d);
    assert!(
        e.contains(&format!(
            "waiting on deps: {a} (pending); gated: {g2} pending"
        )),
        "{e}"
    );
}

#[test]
fn small_output_and_help_gaps() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    assert_eq!(
        env.text(&["worker-read", "--dispatch", &s(&a, "id")])
            .trim(),
        "(no output)"
    );
    assert_eq!(
        env.json(&["worker-read", "--dispatch", &s(&a, "id")])["output"],
        ""
    );

    // A gate without options takes any choice.
    let g = s(
        &env.json(&[
            "gate-create",
            "--task",
            &s(&a, "task_id"),
            "--question",
            "which?",
        ]),
        "id",
    );
    let r = env.json(&["gate-resolve", "--gate", &g, "--choice", "anything at all"]);
    assert_eq!(s(&r, "choice"), "anything at all");

    let help = |v: &str| {
        String::from_utf8(
            cargo_bin_cmd!("conch")
                .args([v, "-h"])
                .assert()
                .success()
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap()
    };
    assert!(help("worker-start").contains("CONCH_AGENT_<NAME>"));
    assert!(help("gate-create").contains("optional"));
}

#[test]
fn blocked_worker_surfaces_once_per_transition() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let blocked = WorkerStatus::Blocked {
        kind: "permission".into(),
        msg: "Allow edit?".into(),
    };
    env.set_status(&a, blocked.clone());
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    assert_eq!(types(&out), ["escalation"]);
    let m = &out[0];
    assert!(s(m, "subject").contains("permission"), "{m}");
    assert!(s(m, "body").contains("Allow edit?"), "{m}");
    assert!(
        s(m, "body").contains(&format!("conch worker-read --dispatch {}", s(&a, "id"))),
        "{m}"
    );
    // The same status on the next wait is not a new transition.
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    // Unblocked and blocked again is one.
    env.set_status(&a, WorkerStatus::Working);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    env.set_status(&a, blocked);
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    assert_eq!(types(&out), ["escalation"]);
}

#[test]
fn turn_end_after_ask_is_not_reported_until_answered() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let q = env.worker_json(
        &s(&a, "id"),
        &s(&a, "task_id"),
        &["ask", "--question", "which?"],
    );
    env.set_status(&a, WorkerStatus::Done);
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    assert_eq!(types(&out), ["question"]);
    // Asking and ending the turn is what the worker was told to do.
    env.set_status(&a, WorkerStatus::Working);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    env.set_status(&a, WorkerStatus::Done);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    // Once answered, a turn end without `done` is reported again.
    env.json(&["reply", "--id", &q["id"].to_string(), "--body", "a"]);
    env.set_status(&a, WorkerStatus::Working);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    env.set_status(&a, WorkerStatus::Done);
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    assert_eq!(types(&out), ["status"]);
}

#[test]
fn messages_to_settled_dispatches_conflict_and_old_ones_are_counted() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let id = s(&a, "id");
    let to = format!("dispatch:{id}");
    let q = env.worker_json(&id, &s(&a, "task_id"), &["ask", "--question", "which?"]);
    let qid = q["id"].to_string();
    // Queued while the worker is busy, then the worker finishes without reading it.
    env.json(&["send", "--to", &to, "--type", "note", "--body", "late"]);
    env.done(&a, &[]);
    assert_eq!(env.json(&["run-show"])["undelivered_to_workers"], 1);
    let e = err(
        env.cmd(&["send", "--to", &to, "--type", "note", "--body", "x"])
            .assert(),
        5,
    );
    assert!(e.contains(&format!("dispatch {id} already settled")), "{e}");
    let e = err(env.cmd(&["reply", "--id", &qid, "--body", "a"]).assert(), 5);
    assert!(e.contains(&format!("dispatch {id} already settled")), "{e}");
    assert_eq!(
        env.json(&["inbox", "--to", &to]).as_array().unwrap().len(),
        1
    );
}

#[test]
fn resolved_gates_are_in_the_worker_prompt() {
    let mut env = Env::new();
    env.run();
    let t = s(
        &env.json(&["task-create", "--title", "T", "--spec", "do t"]),
        "id",
    );
    let g = s(
        &env.json(&[
            "gate-create",
            "--task",
            &t,
            "--question",
            "which db",
            "--options",
            "pg,sqlite",
        ]),
        "id",
    );
    env.json(&["gate-resolve", "--gate", &g, "--choice", "sqlite"]);
    let bad = env
        .cmd(&["gate-resolve", "--gate", &g, "--choice", "x"])
        .assert();
    err(bad, 2);
    env.json(&["worker-start", "--task", &t, "--agent", "claude"]);
    let prompt = env.mock().spawned[0].spec.argv[1].clone();
    assert!(
        prompt.contains("Decisions:\n- which db -> sqlite\n"),
        "{prompt}"
    );
    assert!(prompt.contains("started by a coordinator."), "{prompt}");
    // Tasks without gates get no section.
    env.start(&[]);
    assert!(!env.mock().spawned[1].spec.argv[1].contains("Decisions:"));
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Env {
    /// A git repo with one commit inside the env dir.
    fn repo(&self) -> PathBuf {
        let repo = self.dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-q", "-b", "main"]);
        git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        repo
    }
}

#[test]
fn bad_input_to_worker_start_leaves_no_state() {
    let mut env = Env::new();
    env.run();
    let repo = env.repo();
    let nothing = |env: &Env| {
        assert_eq!(env.json(&["task-list"]).as_array().unwrap().len(), 0);
        assert_eq!(env.json(&["worker-list"]).as_array().unwrap().len(), 0);
        assert!(!env.dir.path().join("repo-worktrees").exists());
        assert!(!git_in(&repo, &["branch", "--list", "conch/*"]).contains("conch/"));
    };
    let e = err(
        env.cmd(&["worker-start", "--spec", "x", "--agent", "nosuchagent"])
            .current_dir(&repo)
            .assert(),
        2,
    );
    assert!(e.contains("unknown agent"), "{e}");
    nothing(&env);
    err(
        env.cmd(&[
            "worker-start",
            "--spec",
            "x",
            "--agent",
            "claude",
            "--base-branch",
            "nosuch",
        ])
        .current_dir(&repo)
        .assert(),
        2,
    );
    nothing(&env);
    err(
        env.cmd(&["worker-start", "--spec", "x", "--agent", "claude"])
            .current_dir(&repo)
            .env("CONCH_DRIVER", "nosuchdriver")
            .assert(),
        2,
    );
    nothing(&env);
}

#[test]
fn new_worktrees_exclude_reports_and_hint_at_unmerged_dep_branches() {
    let mut env = Env::new();
    env.run();
    let repo = env.repo();
    let at = |env: &Env, args: &[&str]| {
        let mut full = args.to_vec();
        full.push("--json");
        let out = env.cmd(&full).current_dir(&repo).assert().success();
        let o = out.get_output().clone();
        (
            serde_json::from_slice::<Value>(&o.stdout).unwrap(),
            String::from_utf8(o.stderr).unwrap(),
        )
    };
    let a = s(
        &at(&env, &["task-create", "--title", "A", "--spec", "a"]).0,
        "id",
    );
    let b = s(
        &at(
            &env,
            &["task-create", "--title", "B", "--spec", "b", "--deps", &a],
        )
        .0,
        "id",
    );
    let (da, _) = at(&env, &["worker-start", "--task", &a, "--agent", "claude"]);
    let wt = PathBuf::from(s(&da, "worktree"));
    // The report dir is ignored in the worktree and the exclude line is written once.
    std::fs::create_dir_all(wt.join(".conch")).unwrap();
    std::fs::write(wt.join(".conch/r.md"), "r").unwrap();
    std::fs::write(wt.join("f.txt"), "f").unwrap();
    assert_eq!(git_in(&wt, &["status", "--porcelain"]), "?? f.txt");
    git_in(&wt, &["add", "f.txt"]);
    git_in(&wt, &["commit", "-q", "-m", "work"]);
    env.done(&da, &[]);
    let (_, hint) = at(
        &env,
        &["worker-start", "--spec", "other", "--agent", "claude"],
    );
    assert!(!hint.contains("Unmerged"), "{hint}");
    let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".conch/").count(), 1, "{exclude}");

    let branch = format!("conch/{}", s(&da, "id"));
    let (db, hint) = at(&env, &["worker-start", "--task", &b, "--agent", "claude"]);
    assert_eq!(db["unmerged_dep_branches"], serde_json::json!([branch]));
    assert!(hint.is_empty(), "{hint}");
    // Text mode: the hint is on stderr, and the result line comes first on a merged 2>&1.
    env.json(&["worker-stop", "--dispatch", &s(&db, "id")]);
    env.json(&["task-update", "--task", &b, "--status", "pending"]);
    let out = env
        .cmd(&["worker-start", "--task", &b, "--agent", "claude"])
        .current_dir(&repo)
        .assert()
        .success();
    let o = out.get_output();
    let hint = String::from_utf8(o.stderr.clone()).unwrap();
    assert!(
        hint.contains(&format!("Unmerged dep branches: {branch}")),
        "{hint}"
    );
    let stdout = String::from_utf8(o.stdout.clone()).unwrap();
    let dsp = stdout.split_whitespace().next().unwrap();
    assert!(
        dsp.starts_with("dsp_") && !hint.starts_with("dsp_"),
        "{stdout}"
    );
    let db = env.show(&serde_json::json!({ "id": dsp }));
    // Once merged into HEAD there is nothing to say.
    env.json(&["worker-stop", "--dispatch", &s(&db, "id")]);
    git_in(&repo, &["merge", "-q", &branch]);
    env.json(&["task-update", "--task", &b, "--status", "pending"]);
    let (_, hint) = at(&env, &["worker-start", "--task", &b, "--agent", "claude"]);
    assert!(!hint.contains("Unmerged"), "{hint}");
}

#[test]
fn coordinator_wait_returns_at_once_when_nothing_can_arrive() {
    let mut env = Env::new();
    env.run();
    let t = std::time::Instant::now();
    let out = env
        .cmd(&["check", "--wait", "--timeout", "30"])
        .assert()
        .code(4);
    assert!(t.elapsed().as_secs() < 10);
    assert_eq!(
        out.get_output().stderr,
        b"conch: nothing to wait for; no workers running\n"
    );

    // A settled worker's message is returned before the early exit.
    let a = env.start(&[]);
    env.done(&a, &[]);
    let msgs = env.json(&["check", "--wait", "--timeout", "30"]);
    assert_eq!(msgs[0]["type"], "worker_done");

    // A worker has nothing to infer from the run, so it still waits out its timeout.
    let t = std::time::Instant::now();
    let out = env
        .cmd(&["check", "--wait", "--timeout", "1"])
        .env("CONCH_DISPATCH", s(&a, "id"))
        .assert()
        .code(4);
    assert!(t.elapsed().as_millis() >= 900);
    assert_eq!(out.get_output().stderr, b"conch: timed out\n");
}

#[test]
fn wait_ends_soon_after_the_last_worker_settles_without_a_message() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let t = std::time::Instant::now();
    std::thread::scope(|sc| {
        let h = sc.spawn(|| {
            env.cmd(&["check", "--wait", "--timeout", "30"])
                .assert()
                .code(4)
        });
        std::thread::sleep(std::time::Duration::from_millis(1500));
        env.json(&["worker-stop", "--dispatch", &s(&a, "id")]);
        let out = h.join().unwrap();
        assert_eq!(
            out.get_output().stderr,
            b"conch: nothing to wait for; no workers running\n"
        );
    });
    assert!(t.elapsed().as_secs() < 15);
}

#[test]
fn run_close_warns_about_undelivered_messages_and_still_closes() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let id = s(&a, "id");
    env.json(&[
        "send",
        "--to",
        &format!("dispatch:{id}"),
        "--type",
        "note",
        "--body",
        "late",
    ]);
    env.done(&a, &[]);
    let human = env.text(&["run-close"]);
    assert!(
        human.contains("warning: 1 message(s) to workers were never delivered: msg 1 -> ")
            && human.contains(&id),
        "{human}"
    );

    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.json(&[
        "send",
        "--to",
        &format!("dispatch:{}", s(&a, "id")),
        "--type",
        "note",
        "--body",
        "late",
    ]);
    env.done(&a, &[]);
    let closed = env.json(&["run-close"]);
    assert_eq!(closed["status"], "closed");
    let u = closed["undelivered_to_workers"].as_array().unwrap();
    assert_eq!(u.len(), 1);
    assert_eq!(
        u[0],
        serde_json::json!({"id": 1, "to": format!("dispatch:{}", s(&a, "id")), "type": "note"})
    );
}

#[test]
fn json_errors_are_objects_on_stdout_with_the_same_exit_code() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let out = env
        .cmd(&["run-close", "--json"])
        .assert()
        .code(5)
        .get_output()
        .clone();
    assert!(String::from_utf8_lossy(&out.stderr).contains("open work"));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let e = &v["error"];
    assert_eq!(e["code"], 5);
    assert_eq!(e["kind"], "conflict");
    assert!(s(e, "message").starts_with("run "), "{e}");
    assert!(
        e["details"][0]
            .as_str()
            .unwrap()
            .contains(&s(&a, "task_id")),
        "{e}"
    );

    env.done(&a, &[]);
    env.json(&["check"]);
    let out = env
        .cmd(&["check", "--wait", "--timeout", "30", "--json"])
        .assert()
        .code(4)
        .get_output()
        .clone();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["kind"], "timeout");
    assert_eq!(
        v["error"]["message"],
        "nothing to wait for; no workers running"
    );
    assert_eq!(v["error"]["details"], serde_json::json!([]));
}

#[test]
fn note_is_held_until_the_worker_was_seen_working_or_the_grace_passed() {
    let mut env = Env::new();
    env.grace = "3600000";
    env.run();
    let a = env.start(&[]);
    let to = format!("dispatch:{}", s(&a, "id"));
    let send = |body: &str| env.json(&["send", "--to", &to, "--type", "note", "--body", body]);

    // A booting harness reports idle before it ran its prompt.
    env.set_status(&a, WorkerStatus::Idle);
    assert!(send("early")["delivered_at"].is_null());
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert!(env.mock().sent.is_empty());

    // Seen working, then idle again: delivered.
    env.set_status(&a, WorkerStatus::Working);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    env.set_status(&a, WorkerStatus::Idle);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert_eq!(env.mock().sent[0].text, "Note from coordinator: early");

    // Never seen working, but the grace period has passed.
    let b = env.start(&[]);
    env.set_status(&b, WorkerStatus::Idle);
    let m = env.json(&[
        "send",
        "--to",
        &format!("dispatch:{}", s(&b, "id")),
        "--type",
        "note",
        "--body",
        "late",
    ]);
    assert!(m["delivered_at"].is_null());
    let mut c = env.cmd(&["check", "--wait", "--timeout", "1"]);
    c.env("CONCH_DELIVERY_GRACE_MS", "0").assert().code(4);
    assert_eq!(env.mock().sent[1].text, "Note from coordinator: late");
}

#[test]
fn blocked_worker_keeps_the_note_until_it_is_idle() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let to = format!("dispatch:{}", s(&a, "id"));
    env.set_status(&a, WorkerStatus::Working);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    // Typing into a permission dialog would press Enter and approve it.
    env.set_status(
        &a,
        WorkerStatus::Blocked {
            kind: "permission".into(),
            msg: "run rm".into(),
        },
    );
    let m = env.json(&["send", "--to", &to, "--type", "note", "--body", "hold"]);
    assert!(m["delivered_at"].is_null());
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    assert_eq!(types(&out), ["escalation"]);
    assert!(env.mock().sent.is_empty());

    env.set_status(&a, WorkerStatus::Idle);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert_eq!(env.mock().sent[0].text, "Note from coordinator: hold");
}

#[test]
fn note_to_a_worker_with_an_open_question_waits_for_the_reply() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let (id, task) = (s(&a, "id"), s(&a, "task_id"));
    let to = format!("dispatch:{id}");
    let q = env.worker_json(&id, &task, &["ask", "--question", "q?"]);
    env.set_status(&a, WorkerStatus::Idle);
    let m = env.json(&["send", "--to", &to, "--type", "note", "--body", "fyi"]);
    assert!(m["delivered_at"].is_null());
    assert!(env.mock().sent.is_empty());
    let qid = q["id"].as_i64().unwrap().to_string();
    env.json(&["reply", "--id", &qid, "--body", "yes"]);
    let sent = env.mock().sent;
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].text,
        "You have new conch messages. Run: conch check"
    );
}

#[test]
fn starting_neither_counts_as_working_nor_delivers() {
    let mut env = Env::new();
    env.grace = "3600000";
    env.run();
    let a = env.start(&[]);
    let to = format!("dispatch:{}", s(&a, "id"));
    env.set_status(&a, WorkerStatus::Starting);
    let m = env.json(&["send", "--to", &to, "--type", "note", "--body", "early"]);
    assert!(m["delivered_at"].is_null());
    // No message is posted for it either.
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    // Starting did not mark seen_working, so the boot-time idle still holds the note.
    env.set_status(&a, WorkerStatus::Idle);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert!(env.mock().sent.is_empty());
    let shown = env.text(&["worker-show", "--dispatch", &s(&a, "id")]);
    assert!(shown.contains("driver status: idle"), "{shown}");
    env.set_status(&a, WorkerStatus::Starting);
    let shown = env.text(&["worker-list"]);
    assert!(shown.contains("starting"), "{shown}");
}

#[test]
fn turn_end_with_a_pending_note_posts_no_status() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    env.json(&[
        "send",
        "--to",
        &format!("dispatch:{}", s(&a, "id")),
        "--type",
        "note",
        "--body",
        "keep going",
    ]);
    env.set_status(&a, WorkerStatus::Done);
    // The note is typed in and the worker continues, so there is nothing to report.
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    assert_eq!(env.mock().sent.len(), 1);
    // Without a pending note the same turn end is reported.
    env.set_status(&a, WorkerStatus::Working);
    env.cmd(&["check", "--wait", "--timeout", "1"])
        .assert()
        .code(4);
    env.set_status(&a, WorkerStatus::Done);
    let out = env.json(&["check", "--wait", "--timeout", "5"]);
    assert_eq!(types(&out), ["status"]);
}

#[test]
fn task_update_echoes_the_note() {
    let mut env = Env::new();
    env.run();
    let a = env.start(&[]);
    let human = env.text(&[
        "task-update",
        "--task",
        &s(&a, "task_id"),
        "--note",
        "hello",
    ]);
    assert!(human.ends_with("\nnote: hello\n"), "{human}");
}

#[test]
fn db_help_shows_the_default_path() {
    let env = Env::new();
    let out = env.text(&["--help"]);
    assert!(out.contains(".local/state/conch/conch.db"), "{out}");
    assert!(out.contains("XDG_STATE_HOME"), "{out}");
}
