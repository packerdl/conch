use std::process::{Command, Stdio};

use agent_orchestration::store::Store;

#[test]
fn eight_concurrent_sends_all_land() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("orch.db");
    let orch = env!("CARGO_BIN_EXE_orch");
    let base = |args: &[&str]| {
        let mut c = Command::new(orch);
        c.args(args)
            .env("ORCH_DB", &db)
            .env_remove("ORCH_RUN")
            .env_remove("ORCH_DISPATCH");
        c
    };
    let out = base(&["run-create", "--objective", "x", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let run = serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let to = format!("run:{run}");
    let children: Vec<_> = (0..8)
        .map(|i| {
            base(&[
                "send",
                "--run",
                &run,
                "--to",
                &to,
                "--type",
                "note",
                "--body",
                &format!("m{i}"),
            ])
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let mut store = Store::open(&db).unwrap();
    assert_eq!(store.inbox(&to, &[], true).unwrap().len(), 8);
}
