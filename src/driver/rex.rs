//! Rex driver: shells out to the `rex` CLI. See docs/rex-driver-notes.md.
//!
//! Handle format is `rex:<block_id>`. Rex resolves a block id only inside a session, so every call
//! passes `-s <session>`. shortcut: one session per process (`CONCH_REX_SESSION`, else the session of
//! `$REX_BLOCK`), so handles spawned under one session are unreachable from another, add the session to
//! the handle if cross-session coordination is needed.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use super::{Driver, Handle, SpawnSpec, WorkerStatus};
use crate::error::DriverError;

pub struct RexDriver;

/// How often `events` re-sends known statuses. `Sender` cannot report a closed receiver, so this is
/// how a stream with no traffic notices the waiter is gone and kills its `rex events` child.
const HEARTBEAT: Duration = Duration::from_secs(2);

fn failed(e: impl std::fmt::Display) -> DriverError {
    DriverError::Failed(e.to_string())
}

fn session() -> Result<String, DriverError> {
    for var in ["CONCH_REX_SESSION", "REX_BLOCK"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return Ok(v);
        }
    }
    Err(failed(
        "set CONCH_REX_SESSION, or run inside a Rex block (REX_BLOCK)",
    ))
}

fn block_of(h: &Handle) -> Result<&str, DriverError> {
    h.0.strip_prefix("rex:")
        .ok_or_else(|| failed(format!("not a rex handle: {}", h.0)))
}

/// Runs `rex <args>` and returns stdout. Rex reports a missing block or session on stderr.
fn rex(args: &[&str], stdin: Option<&str>) -> Result<String, DriverError> {
    let mut child = Command::new("rex")
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(format!("running rex: {e}")))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes()).map_err(failed)?;
    }
    let out = child.wait_with_output().map_err(failed)?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if err.contains("not found") {
        Err(DriverError::NotFound(err))
    } else {
        Err(failed(format!("rex {}: {err}", args.join(" "))))
    }
}

/// Maps a `program_status` record (also the payload of `program_status_changed`).
fn status_of_record(r: &Value) -> Option<WorkerStatus> {
    let text = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Some(match r.get("state")?.as_str()? {
        "working" => WorkerStatus::Working,
        "idle" => WorkerStatus::Idle,
        "blocked" => WorkerStatus::Blocked {
            kind: text("kind"),
            msg: text("msg"),
        },
        "done" => WorkerStatus::Done,
        "error" => WorkerStatus::Error { msg: text("msg") },
        _ => return None,
    })
}

fn exited(v: &Value) -> WorkerStatus {
    WorkerStatus::Exited {
        code: v.get("exit_code").and_then(Value::as_i64).map(|c| c as i32),
    }
}

/// Parses one `rex events --json` line into (block id, status). Unrelated or malformed lines give `None`.
fn parse_event(line: &str) -> Option<(String, WorkerStatus)> {
    let v: Value = serde_json::from_str(line).ok()?;
    let ev = v.get("payload")?.get("event")?;
    if ev.get("type")?.as_str()? != "block_event" {
        return None;
    }
    let p = ev.get("payload")?;
    let block = p.get("block_id")?.as_str()?.to_string();
    let inner = p.get("payload")?;
    let status = match p.get("name")?.as_str()? {
        "program_status_changed" => status_of_record(inner.get("record")?)?,
        "program_status_removed" => WorkerStatus::Working,
        "child_exited" => exited(inner),
        _ => return None,
    };
    Some((block, status))
}

/// True when `block` is the focused block of the active window and an app client views the session.
fn is_focused(inspect: &Value, block: &str) -> bool {
    let active = inspect["active_window_id"].as_str();
    let on_screen = inspect["windows"].as_array().is_some_and(|ws| {
        ws.iter().any(|w| {
            w["window_id"].as_str() == active && w["focused_block_id"].as_str() == Some(block)
        })
    });
    let viewed = inspect["clients"]
        .as_array()
        .is_some_and(|cs| cs.iter().any(|c| c["info"]["kind"] == "app"));
    on_screen && viewed
}

/// `rex events` ignores a closed stdout until its next event, so a plain child would be orphaned when
/// `conch` exits. This wrapper runs it next to a `cat` on our stdin pipe and kills it when that pipe closes.
const EVENTS_SH: &str = r#"rex events -s "$1" --json & p=$!; exec 3<&0; (cat <&3 >/dev/null; kill $p) >/dev/null 2>&1 & wait $p"#;

/// Closing the stdin pipe makes the wrapper kill `rex events`.
fn kill(child: &mut Child) {
    drop(child.stdin.take());
    let _ = child.wait();
}

impl Driver for RexDriver {
    fn name(&self) -> &'static str {
        "rex"
    }

    fn spawn(&self, spec: &SpawnSpec) -> Result<Handle, DriverError> {
        let session = session()?;
        let cwd = spec.cwd.to_string_lossy();
        let envs: Vec<String> = spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut args = vec![
            "run",
            "-s",
            &session,
            "--focus=false",
            "--keep-open",
            "--label",
            &spec.label,
            "-c",
            &cwd,
            "--json",
        ];
        for e in &envs {
            args.extend(["--env", e]);
        }
        args.push("--");
        args.extend(spec.argv.iter().map(String::as_str));
        let out = rex(&args, None)?;
        let v: Value = serde_json::from_str(&out).map_err(failed)?;
        let id = v["block_ids"][0]
            .as_str()
            .ok_or_else(|| failed(format!("no block id in: {out}")))?;
        Ok(Handle(format!("rex:{id}")))
    }

    fn send(&self, h: &Handle, text: &str) -> Result<(), DriverError> {
        let block = block_of(h)?;
        if std::env::var("REX_BLOCK").is_ok_and(|b| b == block) {
            return Err(failed("refusing to send input to the caller's own block"));
        }
        let session = session()?;
        // Text goes over stdin so a leading dash or a long body is not parsed as flags or arguments.
        rex(&["send", "-b", block, "-s", &session], Some(text))?;
        rex(&["send-key", "-b", block, "-s", &session, "enter"], None)?;
        Ok(())
    }

    fn read(&self, h: &Handle, lines: usize) -> Result<String, DriverError> {
        let session = session()?;
        let out = rex(
            &[
                "capture",
                "-b",
                block_of(h)?,
                "-s",
                &session,
                "--trim",
                "--unwrap",
            ],
            None,
        )?;
        let all: Vec<&str> = out.lines().collect();
        Ok(all[all.len().saturating_sub(lines)..].join("\n"))
    }

    /// Closes only this block. The session is never killed, it belongs to the user.
    fn stop(&self, h: &Handle) -> Result<(), DriverError> {
        let session = session()?;
        rex(&["block", "close", "-s", &session, block_of(h)?], None).map(drop)
    }

    /// Focused block of the session's active window, with the Rex app attached. The app attaches to every
    /// session, so a pane focused in a background tab also counts.
    fn focused(&self, h: &Handle) -> Result<bool, DriverError> {
        let out = rex(&["session", "inspect", &session()?, "--json"], None)?;
        let v: Value = serde_json::from_str(&out).map_err(failed)?;
        Ok(is_focused(&v, block_of(h)?))
    }

    fn status(&self, h: &Handle) -> Result<WorkerStatus, DriverError> {
        let (block, session) = (block_of(h)?, session()?);
        let call = |method: &str| -> Result<Value, DriverError> {
            let out = rex(
                &["block", "call", "-b", block, "-s", &session, method],
                None,
            )?;
            serde_json::from_str(&out).map_err(failed)
        };
        let process = match call("process") {
            Ok(p) => p,
            Err(DriverError::NotFound(_)) => return Ok(WorkerStatus::Exited { code: None }),
            Err(e) => return Err(e),
        };
        if let Some(exit) = process.get("last_exit").filter(|v| !v.is_null()) {
            return Ok(exited(exit));
        }
        let records = call("program_status")?;
        Ok(records["records"]
            .as_array()
            .and_then(|r| r.last())
            .and_then(status_of_record)
            .unwrap_or(WorkerStatus::Starting))
    }

    /// Assumes every handle lives in the current session (see the module note).
    fn events(
        &self,
        handles: &[Handle],
        tx: Sender<(Handle, WorkerStatus)>,
    ) -> Result<(), DriverError> {
        let session = session()?;
        let by_block: HashMap<&str, &Handle> = handles
            .iter()
            .filter_map(|h| Some((block_of(h).ok()?, h)))
            .collect();
        let mut child = Command::new("sh")
            .args(["-c", EVENTS_SH, "sh", &session])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| failed(format!("running rex events: {e}")))?;
        let out = child.stdout.take().ok_or_else(|| failed("no stdout"))?;
        let (lt, lines) = mpsc::channel::<String>();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if lt.send(line).is_err() {
                    break;
                }
            }
        });
        // Seed after the stream is open so a change between the caller's last poll and now is not lost.
        let mut known: HashMap<Handle, WorkerStatus> = HashMap::new();
        for h in handles {
            if let Ok(s) = self.status(h) {
                known.insert(h.clone(), s);
            }
        }
        let mut pending: Vec<(Handle, WorkerStatus)> = known.clone().into_iter().collect();
        loop {
            for (h, s) in pending.drain(..) {
                if tx.send((h, s)).is_err() {
                    kill(&mut child);
                    return Ok(());
                }
            }
            match lines.recv_timeout(HEARTBEAT) {
                Ok(line) => {
                    if let Some((block, s)) = parse_event(&line)
                        && let Some(h) = by_block.get(block.as_str())
                    {
                        known.insert((*h).clone(), s.clone());
                        pending.push(((*h).clone(), s));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    pending = known.clone().into_iter().collect();
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    kill(&mut child);
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(name: &str, payload: &str) -> String {
        format!(
            r#"{{"type":"session_event","payload":{{"session_id":"s","event":{{"type":"block_event","payload":{{"block_id":"block:1","name":"{name}","payload":{payload}}}}}}}}}"#
        )
    }

    #[test]
    fn focus_needs_active_window_focus_and_an_app_client() {
        let inspect = |active: &str, focused: &str, kind: &str| {
            serde_json::json!({
                "active_window_id": active,
                "windows": [{"window_id": "w1", "focused_block_id": focused}],
                "clients": [{"info": {"kind": kind}}],
            })
        };
        assert!(is_focused(&inspect("w1", "b1", "app"), "b1"));
        assert!(!is_focused(&inspect("w1", "b2", "app"), "b1"));
        assert!(!is_focused(&inspect("w2", "b1", "app"), "b1"));
        assert!(!is_focused(&inspect("w1", "b1", "cli"), "b1"));
    }

    #[test]
    fn parses_events() {
        let blocked = ev(
            "program_status_changed",
            r#"{"record":{"state":"blocked","kind":"question","msg":"hi"}}"#,
        );
        assert_eq!(
            parse_event(&blocked),
            Some((
                "block:1".into(),
                WorkerStatus::Blocked {
                    kind: "question".into(),
                    msg: "hi".into()
                }
            ))
        );
        assert_eq!(
            parse_event(&ev("child_exited", r#"{"exit_code":3}"#))
                .unwrap()
                .1,
            WorkerStatus::Exited { code: Some(3) }
        );
        assert_eq!(parse_event("not json"), None);
        assert_eq!(
            parse_event(r#"{"payload":{"event":{"type":"block_created"}}}"#),
            None
        );
        assert_eq!(parse_event(&ev("process_changed", "{}")), None);
    }
}
