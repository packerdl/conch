use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use conch::driver::mock::MockDriver;
use conch::driver::rex::RexDriver;
use conch::driver::{Driver, Handle, SpawnSpec, WorkerStatus};

/// Behavior every driver must provide.
fn contract<D: Driver>(d: &D) {
    let spec = SpawnSpec {
        argv: vec!["sh".into(), "-c".into(), "cat".into()],
        cwd: std::env::temp_dir(),
        env: vec![("CONCH_TEST".into(), "1".into())],
        label: "contract".into(),
    };
    let h = d.spawn(&spec).unwrap();
    // A process that has not reported a status yet is Starting; drivers without status reporting may say Working.
    assert!(matches!(
        d.status(&h).unwrap(),
        WorkerStatus::Starting | WorkerStatus::Working
    ));
    d.send(&h, "hello contract").unwrap();
    assert!(d.read(&h, 10).unwrap().contains("hello contract"));
    d.stop(&h).unwrap();
    assert!(matches!(
        d.status(&h).unwrap(),
        WorkerStatus::Exited { .. } | WorkerStatus::Done | WorkerStatus::Error { .. }
    ));
}

#[test]
fn mock_satisfies_contract() {
    let dir = tempfile::tempdir().unwrap();
    contract(&MockDriver::new(dir.path()));
}

/// Kills the throwaway session even if an assertion panics.
struct Session(String);

impl Drop for Session {
    fn drop(&mut self) {
        let _ = Command::new("rex").args(["kill", &self.0]).output();
    }
}

/// Prints OSC 7501 states: working, blocked (question), done, then exits with 3.
const SCRIPT: &str = r#"sleep 2
printf '\033]7501;state=working\033\\'; sleep 1
printf '\033]7501;state=blocked:kind=question:msg=%s\033\\' "$(printf hi | base64)"; sleep 1
printf '\033]7501;state=done\033\\'; sleep 1
exit 3"#;

#[test]
#[ignore = "needs a live Rex, run with CONCH_TEST_REX=1 cargo test -- --ignored"]
fn rex_satisfies_contract() {
    if std::env::var("CONCH_TEST_REX").is_err() {
        eprintln!("CONCH_TEST_REX is not set, skipping");
        return;
    }
    let name = format!("conch-test-{}", std::process::id());
    let out = Command::new("rex")
        .args(["new", &name, "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "rex new failed");
    let _session = Session(name.clone());
    // Safe: this test is the only one in the binary that reads these variables, and it is #[ignore]d.
    unsafe {
        std::env::set_var("CONCH_REX_SESSION", &name);
        std::env::remove_var("REX_BLOCK");
    }

    let d = RexDriver;
    contract(&d);

    let h = d
        .spawn(&SpawnSpec {
            argv: vec!["sh".into(), "-c".into(), SCRIPT.into()],
            cwd: std::env::temp_dir(),
            env: vec![],
            label: "events".into(),
        })
        .unwrap();
    let (tx, rx) = mpsc::channel::<(Handle, WorkerStatus)>();
    let hs = vec![h.clone()];
    let t = std::thread::spawn(move || RexDriver.events(&hs, tx));
    let mut seen = vec![];
    while let Ok((got, s)) = rx.recv_timeout(Duration::from_secs(20)) {
        assert_eq!(got, h);
        if seen.last() != Some(&s) {
            seen.push(s.clone());
        }
        if matches!(s, WorkerStatus::Exited { .. }) {
            break;
        }
    }
    // Closing the receiver must end the events thread (and kill its rex child).
    drop(rx);
    t.join().unwrap().unwrap();
    let blocked = WorkerStatus::Blocked {
        kind: "question".into(),
        msg: "hi".into(),
    };
    let pos = |s: &WorkerStatus| seen.iter().position(|x| x == s);
    let (b, dn, ex) = (
        pos(&blocked),
        pos(&WorkerStatus::Done),
        pos(&WorkerStatus::Exited { code: Some(3) }),
    );
    assert!(
        b < dn && dn < ex && b.is_some(),
        "unexpected sequence {seen:?}"
    );

    focused_follows_rex_focus();
    detached_reaper_closes_a_real_pane();
}

/// A block spawned with `--focus=false` is not focused until someone focuses it.
fn focused_follows_rex_focus() {
    let session = std::env::var("CONCH_REX_SESSION").unwrap();
    let h = RexDriver
        .spawn(&SpawnSpec {
            argv: vec!["sleep".into(), "30".into()],
            cwd: std::env::temp_dir(),
            env: vec![],
            label: "focus".into(),
        })
        .unwrap();
    assert!(!RexDriver.focused(&h).unwrap());
    let block = h.0.strip_prefix("rex:").unwrap();
    let out = Command::new("rex")
        .args(["focus", "-s", &session, block])
        .output()
        .unwrap();
    assert!(out.status.success(), "rex focus failed");
    assert!(RexDriver.focused(&h).unwrap());
    RexDriver.stop(&h).unwrap();
}

/// A worker pane runs `conch done` with a 2 s close delay. The detached reaper must close that pane
/// later and still record `closed_at`, although the process that started it died with the pane.
/// Reads the session from `CONCH_REX_SESSION`, set by the caller. Polls the driver and the store
/// directly, because every `conch` read verb would close the overdue pane itself.
fn detached_reaper_closes_a_real_pane() {
    let bin = env!("CARGO_BIN_EXE_conch");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("conch.db");
    let conch = |args: &[&str], run: Option<&str>| -> serde_json::Value {
        let mut c = Command::new(bin);
        c.args(args)
            .arg("--json")
            .current_dir(std::env::temp_dir())
            .env("CONCH_DB", &db)
            .env("CONCH_DRIVER", "rex")
            .env(
                "CONCH_AGENT_REAPER",
                format!("sh -c 'CONCH_CLOSE_DELAY=2 {bin} done --outcome succeeded --summary ok; sleep 60'"),
            );
        if let Some(r) = run {
            c.env("CONCH_RUN", r);
        }
        let out = c.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let run = conch(&["run-create", "--objective", "reaper"], None);
    let run = run["id"].as_str().unwrap();
    let d = conch(
        &[
            "worker-start",
            "--spec",
            "x",
            "--agent",
            "reaper",
            "--worktree",
            "current",
        ],
        Some(run),
    );
    let (id, handle) = (
        d["id"].as_str().unwrap(),
        Handle(d["handle"].as_str().unwrap().into()),
    );

    let store = conch::store::Store::open(&db).unwrap();
    let wait_for = |what: &str, f: &dyn Fn() -> bool| {
        for _ in 0..100 {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("timed out waiting for {what}");
    };
    wait_for("conch done", &|| {
        store.get_dispatch(id).unwrap().status == "succeeded"
    });
    let settled = store.get_dispatch(id).unwrap();
    assert!(settled.close_at.unwrap() - settled.settled_at.unwrap() == 2000);
    assert!(
        !matches!(RexDriver.status(&handle), Ok(WorkerStatus::Exited { .. })),
        "pane closed before its delay"
    );
    wait_for("the reaper to close the pane", &|| {
        matches!(
            RexDriver.status(&handle),
            Ok(WorkerStatus::Exited { code: None })
        )
    });
    wait_for("closed_at", &|| {
        store.get_dispatch(id).unwrap().closed_at.is_some()
    });
}
