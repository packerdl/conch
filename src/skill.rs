//! Skill distribution: the guide and a stub SKILL.md are embedded in the binary, `skill install` puts
//! the stub in `~/.agents/skills/conch` and links `~/.claude/skills/conch` to it.
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::cli::SkillCmd;
use crate::error::CliError;
use crate::output::{emit, table};

pub const GUIDE: &str = include_str!("../guides/conch.md");
pub const STUB: &str = include_str!("../skills/conch/SKILL.md");

/// SHA-256 of every stub this project has shipped, newest last. Append when the stub changes.
const SHIPPED_DIGESTS: &[&str] = &[
    "23f60286478cfa4263cbb68290dae523910aa7e135b60b2e084ca154e8d594b1",
    "490cc744ecba28ea32fc848f0bdb625a48481c63c7e5bd5fe824cfe9fdd2571b",
    "ce15692185d977e6d1a0ed33569b55344848d22fcd5eadf8c1d12e4deb8885d3",
];

/// Relative to `~/.claude/skills`, so the link survives moving `$HOME`.
const LINK_TARGET: &str = "../../.agents/skills/conch";

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Canonical,
    Link,
}

#[derive(Debug, PartialEq)]
enum State {
    Missing,
    Current,
    /// A shipped stub of an older version, safe to replace.
    Outdated,
    /// A symlink that is not our link, such as one into a repo checkout.
    OldSymlink,
    Modified(String),
}

impl State {
    fn label(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Current => "installed",
            Self::Outdated => "outdated",
            Self::OldSymlink => "old-style symlink",
            Self::Modified(_) => "modified",
        }
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The digest of SKILL.md when `dir` holds exactly that one regular file.
fn stub_digest(dir: &Path) -> Result<String, String> {
    let names: Vec<_> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let file = dir.join("SKILL.md");
    let regular = fs::symlink_metadata(&file).is_ok_and(|m| m.is_file());
    if names.len() != 1 || !regular {
        return Err("directory holds more than a single SKILL.md".into());
    }
    fs::read(&file)
        .map(|b| digest(&b))
        .map_err(|e| e.to_string())
}

fn classify(path: &Path, want: Want) -> anyhow::Result<State> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(State::Missing),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    if meta.is_symlink() {
        let ours = want == Want::Link && fs::read_link(path)? == Path::new(LINK_TARGET);
        return Ok(if ours {
            State::Current
        } else {
            State::OldSymlink
        });
    }
    if !meta.is_dir() {
        return Ok(State::Modified("not a directory".into()));
    }
    Ok(match stub_digest(path) {
        Err(why) => State::Modified(why),
        Ok(d) if want == Want::Canonical && d == digest(STUB.as_bytes()) => State::Current,
        Ok(d) if SHIPPED_DIGESTS.contains(&d.as_str()) => State::Outdated,
        Ok(_) => State::Modified("SKILL.md was edited".into()),
    })
}

struct Paths {
    canonical: PathBuf,
    link: PathBuf,
}

fn paths() -> anyhow::Result<Paths> {
    let home = PathBuf::from(
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .context("HOME is not set")?,
    );
    Ok(Paths {
        canonical: home.join(".agents/skills/conch"),
        link: home.join(".claude/skills/conch"),
    })
}

impl Paths {
    fn each(&self) -> [(&Path, Want); 2] {
        [(&self.canonical, Want::Canonical), (&self.link, Want::Link)]
    }
}

#[derive(Serialize)]
struct Entry {
    path: String,
    action: &'static str,
    note: String,
}

fn write_canonical(path: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(path)?;
    fs::write(path.join("SKILL.md"), STUB)?;
    Ok(())
}

fn write_link(path: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(path.parent().context("link has no parent")?)?;
    std::os::unix::fs::symlink(LINK_TARGET, path)?;
    Ok(())
}

/// Removes a symlink, or a directory classified as ours (so it holds only SKILL.md).
fn remove(path: &Path) -> anyhow::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn install(json: bool, dry_run: bool, force: bool) -> anyhow::Result<()> {
    let p = paths()?;
    let mut plan = vec![];
    for (path, want) in p.each() {
        plan.push((path, want, classify(path, want)?));
    }
    let refused: Vec<_> = plan
        .iter()
        .filter_map(|(path, _, s)| match s {
            State::Modified(why) => Some(format!("{}: {why}", path.display())),
            _ => None,
        })
        .collect();
    if !refused.is_empty() && !force && !dry_run {
        return Err(CliError::Conflict(format!(
            "refusing to replace {}. Use --force to move it aside",
            refused.join("; ")
        ))
        .into());
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut out = vec![];
    for (path, want, state) in plan {
        let shown = path.display().to_string();
        let (action, note) = match &state {
            State::Current => ("up to date", String::new()),
            State::Modified(why) if dry_run && !force => {
                ("refuse", format!("{why}, needs --force"))
            }
            State::Modified(why) if dry_run => (
                "replace",
                format!("{why}, would back up to {shown}.bak-{stamp}"),
            ),
            State::Missing => ("create", String::new()),
            State::Modified(why) => (
                "replace",
                format!("{why}, backed up to {shown}.bak-{stamp}"),
            ),
            State::Outdated | State::OldSymlink => ("replace", state.label().to_string()),
        };
        if !dry_run && action != "up to date" {
            match &state {
                State::Modified(_) => fs::rename(path, format!("{shown}.bak-{stamp}"))?,
                State::Outdated | State::OldSymlink => remove(path)?,
                _ => {}
            }
            match want {
                Want::Canonical => write_canonical(path)?,
                Want::Link => write_link(path)?,
            }
        }
        out.push(Entry {
            path: shown,
            action: if dry_run || action == "up to date" || action == "refuse" {
                action
            } else if action == "create" {
                "created"
            } else {
                "replaced"
            },
            note,
        });
    }
    report(json, dry_run, &out)
}

fn report(json: bool, dry_run: bool, out: &[Entry]) -> anyhow::Result<()> {
    let human: Vec<String> = out
        .iter()
        .map(|e| {
            let prefix = if dry_run && e.action != "up to date" && e.action != "refuse" {
                "would "
            } else {
                ""
            };
            let note = if e.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", e.note)
            };
            format!("{prefix}{} {}{note}", e.action, e.path)
        })
        .collect();
    emit(json, &out, &human.join("\n"))
}

fn uninstall(json: bool) -> anyhow::Result<()> {
    let p = paths()?;
    let mut out = vec![];
    for (path, want) in p.each() {
        let shown = path.display().to_string();
        let state = classify(path, want)?;
        let ours = match want {
            // Checked by link text, not by resolving it: the canonical dir may be gone by now.
            Want::Link => state == State::Current,
            Want::Canonical => matches!(state, State::Current | State::Outdated),
        };
        let (action, note) = match (&state, ours) {
            (State::Missing, _) => ("skip", "not installed"),
            (_, true) => {
                remove(path)?;
                ("removed", "")
            }
            _ => ("skip", "not created by conch"),
        };
        out.push(Entry {
            path: shown,
            action,
            note: note.into(),
        });
    }
    report(json, false, &out)
}

fn status(json: bool) -> anyhow::Result<()> {
    let p = paths()?;
    let mut entries = vec![];
    let mut rows = vec![];
    for (path, want) in p.each() {
        let s = classify(path, want)?;
        rows.push(vec![path.display().to_string(), s.label().to_string()]);
        entries.push(Entry {
            path: path.display().to_string(),
            action: s.label(),
            note: match &s {
                State::Modified(why) => why.clone(),
                _ => String::new(),
            },
        });
    }
    emit(json, &entries, &table(&["PATH", "STATE"], &rows, ""))
}

pub fn execute(json: bool, cmd: SkillCmd) -> anyhow::Result<()> {
    match cmd {
        SkillCmd::Get => emit(
            json,
            &serde_json::json!({ "guide": GUIDE }),
            GUIDE.trim_end(),
        ),
        SkillCmd::Install { dry_run, force } => install(json, dry_run, force),
        SkillCmd::Uninstall => uninstall(json),
        SkillCmd::Status => status(json),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_stub_digest_is_in_the_shipped_list() {
        assert!(
            SHIPPED_DIGESTS.contains(&digest(STUB.as_bytes()).as_str()),
            "skills/conch/SKILL.md changed: append its sha256 to SHIPPED_DIGESTS"
        );
    }
}
