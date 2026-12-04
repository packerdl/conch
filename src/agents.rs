use std::path::Path;

use crate::error::CliError;

/// Built-in argv templates. `{prompt_file}` is replaced with the prompt path.
fn builtin(name: &str) -> Option<&'static [&'static str]> {
    const MSG: &str = "Read {prompt_file} and follow the instructions in it.";
    // Checked in a Rex block: opencode 2.4.3 answered MSG interactively, claude 2.1 and pi 1.7.0 took it as
    // the positional first message (stopped at the trust dialog and a missing API key respectively).
    // codex is not installed here, so its template is unverified.
    Some(match name {
        "claude" => &["claude", MSG],
        "opencode" => &["opencode", "--prompt", MSG],
        "pi" => &["pi", MSG],
        "codex" => &["codex", MSG],
        _ => return None,
    })
}

/// Splits on whitespace, honoring single and double quotes.
fn shell_split(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut has) = (vec![], String::new(), None, false);
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn argv_for(agent: &str, prompt_file: &Path) -> Result<Vec<String>, CliError> {
    let var = format!("ORCH_AGENT_{}", agent.to_uppercase().replace('-', "_"));
    let template: Vec<String> = match std::env::var(&var) {
        Ok(v) if !v.trim().is_empty() => shell_split(&v),
        _ => builtin(agent)
            .ok_or_else(|| {
                CliError::Usage(format!("unknown agent {agent}, set {var} to define it"))
            })?
            .iter()
            .map(|s| s.to_string())
            .collect(),
    };
    let pf = prompt_file.to_string_lossy();
    Ok(template
        .into_iter()
        .map(|t| t.replace("{prompt_file}", &pf))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::shell_split;

    #[test]
    fn splits_quotes() {
        assert_eq!(shell_split(r#"a "b c" 'd e' f"#), ["a", "b c", "d e", "f"]);
        assert_eq!(shell_split(r#"x """#), ["x", ""]);
    }
}
