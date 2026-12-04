use agent_orchestration::error::StoreError;
use agent_orchestration::store::Store;

fn open() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("orch.db")).unwrap();
    (dir, store)
}

fn ready_ids(s: &Store, run: &str) -> Vec<String> {
    s.list_tasks(run, true, None)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect()
}

#[test]
fn migrations_apply_on_fresh_db_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/orch.db");
    let mut s = Store::open(&path).unwrap();
    let run = s.create_run("obj").unwrap();
    drop(s);
    let s = Store::open(&path).unwrap();
    assert_eq!(s.get_run(&run.id).unwrap().objective, "obj");
}

#[test]
fn ready_respects_deps_and_gates() {
    let (_d, mut s) = open();
    let run = s.create_run("o").unwrap().id;
    let a = s.create_task(&run, "a", "spec", &[], None).unwrap();
    let b = s
        .create_task(&run, "b", "spec", std::slice::from_ref(&a.id), None)
        .unwrap();
    assert_eq!(ready_ids(&s, &run), vec![a.id.clone()]);

    s.update_task(&a.id, Some("dispatched"), None).unwrap();
    assert!(
        ready_ids(&s, &run).is_empty(),
        "dispatched task and blocked dependent"
    );
    s.update_task(&a.id, Some("failed"), None).unwrap();
    assert!(
        ready_ids(&s, &run).is_empty(),
        "failed dep does not unblock"
    );
    s.update_task(&a.id, Some("completed"), None).unwrap();
    assert_eq!(ready_ids(&s, &run), vec![b.id.clone()]);

    let gate = s
        .create_gate(&b.id, "ship it?", &["yes".into(), "no".into()])
        .unwrap();
    assert!(ready_ids(&s, &run).is_empty(), "pending gate blocks");
    assert!(matches!(
        s.resolve_gate(&gate.id, "maybe"),
        Err(StoreError::Invalid(_))
    ));
    s.resolve_gate(&gate.id, "yes").unwrap();
    assert_eq!(ready_ids(&s, &run), vec![b.id.clone()]);
    assert!(matches!(
        s.resolve_gate(&gate.id, "yes"),
        Err(StoreError::Conflict(_))
    ));
}

#[test]
fn unknown_dep_is_not_found() {
    let (_d, mut s) = open();
    let run = s.create_run("o").unwrap().id;
    let err = s
        .create_task(&run, "a", "s", &["tsk_nope".into()], None)
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound(_)));
}

#[test]
fn begin_dispatch_refuses_unready_task() {
    let (_d, mut s) = open();
    let run = s.create_run("o").unwrap().id;
    let a = s.create_task(&run, "a", "s", &[], None).unwrap();
    let b = s
        .create_task(&run, "b", "s", std::slice::from_ref(&a.id), None)
        .unwrap();
    assert!(matches!(
        s.begin_dispatch(&run, &b.id, "claude", "mock", false),
        Err(StoreError::Conflict(_))
    ));
    s.begin_dispatch(&run, &a.id, "claude", "mock", false)
        .unwrap();
    assert!(matches!(
        s.begin_dispatch(&run, &a.id, "claude", "mock", false),
        Err(StoreError::Conflict(_))
    ));
}

#[test]
fn mailbox_read_and_peek() {
    let (_d, mut s) = open();
    let run = s.create_run("o").unwrap().id;
    let addr = format!("run:{run}");
    for kind in ["note", "question"] {
        s.send_message((&run, "dispatch:x", &addr, kind), None, "hi", None)
            .unwrap();
    }
    s.send_message(
        (&run, "dispatch:x", "dispatch:other", "note"),
        None,
        "not mine",
        None,
    )
    .unwrap();

    assert_eq!(s.inbox(&addr, &[], true).unwrap().len(), 2);
    assert_eq!(
        s.inbox(&addr, &[], true).unwrap().len(),
        2,
        "peek does not consume"
    );
    let q = s.inbox(&addr, &["question".to_string()], false).unwrap();
    assert_eq!(q.len(), 1);
    assert!(q[0].read_at.is_some());
    assert_eq!(
        s.inbox(&addr, &[], false).unwrap().len(),
        1,
        "only the unread note remains"
    );
    assert!(s.inbox(&addr, &[], false).unwrap().is_empty());
    assert!(matches!(
        s.send_message((&run, "a", "nowhere", "note"), None, "x", None),
        Err(StoreError::Invalid(_))
    ));
}

#[test]
fn settle_is_single_shot() {
    let (_d, mut s) = open();
    let run = s.create_run("o").unwrap().id;
    let t = s.create_task(&run, "a", "s", &[], None).unwrap();
    let d = s
        .begin_dispatch(&run, &t.id, "claude", "mock", false)
        .unwrap();
    s.settle_dispatch(&d.id, "succeeded", "ok", None, None, 0)
        .unwrap();
    assert_eq!(s.get_task(&t.id).unwrap().status, "completed");
    assert!(matches!(
        s.settle_dispatch(&d.id, "failed", "again", None, None, 0),
        Err(StoreError::Conflict(_))
    ));
}
