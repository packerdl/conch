use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use assert_cmd::cargo::cargo_bin_cmd;
use conch::skill::{GUIDE, STUB};

fn conch(home: &Path, args: &[&str]) -> assert_cmd::Command {
    let mut c = cargo_bin_cmd!("conch");
    c.args(args).env("HOME", home).env_remove("XDG_STATE_HOME");
    c
}

fn out(c: &mut assert_cmd::Command, code: i32) -> String {
    let o = c.assert().code(code).get_output().clone();
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn canonical(home: &Path) -> std::path::PathBuf {
    home.join(".agents/skills/conch")
}

fn link(home: &Path) -> std::path::PathBuf {
    home.join(".claude/skills/conch")
}

#[test]
fn fresh_install_then_up_to_date() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let first = out(&mut conch(h, &["skill", "install"]), 0);
    assert!(first.contains("created"), "{first}");
    assert_eq!(
        fs::read_to_string(canonical(h).join("SKILL.md")).unwrap(),
        STUB
    );
    assert_eq!(fs::read_dir(canonical(h)).unwrap().count(), 1);
    assert_eq!(
        fs::read_link(link(h)).unwrap(),
        Path::new("../../.agents/skills/conch")
    );
    assert!(link(h).join("SKILL.md").is_file());
    let second = out(&mut conch(h, &["skill", "install"]), 0);
    assert_eq!(second.matches("up to date").count(), 2, "{second}");
    // skill verbs never create the run database
    assert!(!h.join(".local").exists());
}

#[test]
fn old_style_symlinks_into_a_repo_are_replaced() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let repo = h.join("repo/skills/conch");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("SKILL.md"), "old").unwrap();
    for p in [canonical(h), link(h)] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        symlink(&repo, p).unwrap();
    }
    out(&mut conch(h, &["skill", "install"]), 0);
    assert_eq!(fs::read_to_string(repo.join("SKILL.md")).unwrap(), "old");
    assert!(!fs::symlink_metadata(canonical(h)).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(link(h).join("SKILL.md")).unwrap(), STUB);
}

#[test]
fn modified_skill_is_refused_and_force_backs_it_up() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    out(&mut conch(h, &["skill", "install"]), 0);
    fs::write(canonical(h).join("SKILL.md"), "mine").unwrap();
    let msg = out(&mut conch(h, &["skill", "install"]), 5);
    assert!(msg.contains("--force") && msg.contains("edited"), "{msg}");
    assert_eq!(
        fs::read_to_string(canonical(h).join("SKILL.md")).unwrap(),
        "mine"
    );
    out(&mut conch(h, &["skill", "install", "--force"]), 0);
    assert_eq!(
        fs::read_to_string(canonical(h).join("SKILL.md")).unwrap(),
        STUB
    );
    let backups: Vec<_> = fs::read_dir(canonical(h).parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains("conch.bak-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read_to_string(backups[0].join("SKILL.md")).unwrap(),
        "mine"
    );
}

#[test]
fn extra_file_in_the_directory_counts_as_modified() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    out(&mut conch(h, &["skill", "install"]), 0);
    fs::write(canonical(h).join("notes.md"), "x").unwrap();
    out(&mut conch(h, &["skill", "install"]), 5);
}

#[test]
fn dry_run_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let plan = out(&mut conch(h, &["skill", "install", "--dry-run"]), 0);
    assert_eq!(plan.matches("would create").count(), 2, "{plan}");
    assert_eq!(fs::read_dir(h).unwrap().count(), 0);
    fs::create_dir_all(canonical(h)).unwrap();
    fs::write(canonical(h).join("SKILL.md"), "mine").unwrap();
    let plan = out(&mut conch(h, &["skill", "install", "--dry-run"]), 0);
    assert!(plan.contains("refuse"), "{plan}");
    assert_eq!(
        fs::read_to_string(canonical(h).join("SKILL.md")).unwrap(),
        "mine"
    );
    assert!(fs::symlink_metadata(link(h)).is_err());
}

#[test]
fn uninstall_removes_only_what_conch_created() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    out(&mut conch(h, &["skill", "install"]), 0);
    assert!(out(&mut conch(h, &["skill", "status"]), 0).contains("installed"));
    out(&mut conch(h, &["skill", "uninstall"]), 0);
    assert!(fs::symlink_metadata(canonical(h)).is_err());
    assert!(fs::symlink_metadata(link(h)).is_err());
    assert!(h.join(".agents/skills").is_dir());

    // a foreign symlink and an edited directory are left alone
    let other = h.join("other");
    fs::create_dir_all(&other).unwrap();
    fs::create_dir_all(link(h).parent().unwrap()).unwrap();
    symlink(&other, link(h)).unwrap();
    fs::create_dir_all(canonical(h)).unwrap();
    fs::write(canonical(h).join("SKILL.md"), "mine").unwrap();
    let msg = out(&mut conch(h, &["skill", "uninstall"]), 0);
    assert_eq!(msg.matches("not created by conch").count(), 2, "{msg}");
    assert!(fs::symlink_metadata(link(h)).is_ok() && canonical(h).is_dir());
    let st = out(&mut conch(h, &["skill", "status"]), 0);
    assert!(
        st.contains("old-style symlink") && st.contains("modified"),
        "{st}"
    );
}

#[test]
fn skill_get_prints_the_guide() {
    let home = tempfile::tempdir().unwrap();
    let text = out(&mut conch(home.path(), &["skill", "get"]), 0);
    assert_eq!(text.trim_end(), GUIDE.trim_end());
    let json = out(&mut conch(home.path(), &["skill", "get", "--json"]), 0);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["guide"], GUIDE);
}
