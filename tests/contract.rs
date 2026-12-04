use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use agent_orchestration::driver::mock::MockDriver;
use agent_orchestration::driver::rex::RexDriver;
use agent_orchestration::driver::{Driver, Handle, SpawnSpec, WorkerStatus};

/// Behavior every driver must provide.
fn contract<D: Driver>(d: &D) {
    let spec = SpawnSpec {
        argv: vec!["sh".into(), "-c".into(), "cat".into()],
        cwd: std::env::temp_dir(),
        env: vec![("ORCH_TEST".into(), "1".into())],
        label: "contract".into(),
    };
    let h = d.spawn(&spec).unwrap();
    assert_eq!(d.status(&h).unwrap(), WorkerStatus::Working);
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
#[ignore = "needs a live Rex, run with ORCH_TEST_REX=1 cargo test -- --ignored"]
fn rex_satisfies_contract() {
    if std::env::var("ORCH_TEST_REX").is_err() {
        eprintln!("ORCH_TEST_REX is not set, skipping");
        return;
    }
    let name = format!("orch-test-{}", std::process::id());
    let out = Command::new("rex")
        .args(["new", &name, "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "rex new failed");
    let _session = Session(name.clone());
    // Safe: this test is the only one in the binary that reads these variables, and it is #[ignore]d.
    unsafe {
        std::env::set_var("ORCH_REX_SESSION", &name);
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
}
