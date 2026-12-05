use std::path::Path;

use crate::error::CliError;

/// Built-in argv templates. `{prompt}` is replaced with the full prompt text as one argv element,
/// `{prompt_file}` with the path of the file the prompt is also written to.
fn builtin(name: &str) -> Option<&'static [&'static str]> {
    // Checked in a Rex block with a 3 KB multi-line prompt full of quotes, backticks and `$`: claude 2.1 and
    // opencode 2.4 show it whole as the first message. pi 1.7.0 and codex are unverified: pi's configuration
    // here is broken and codex is not installed.
    Some(match name {
        "claude" => &["claude", "{prompt}"],
        "opencode" => &["opencode", "--prompt", "{prompt}"],
        "pi" => &["pi", "{prompt}"],
        "codex" => &["codex", "{prompt}"],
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

pub fn argv_for(agent: &str, prompt_file: &Path, prompt: &str) -> Result<Vec<String>, CliError> {
    let var = format!("CONCH_AGENT_{}", agent.to_uppercase().replace('-', "_"));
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
        // The prompt goes last so placeholders inside the prompt text are left alone.
        .map(|t| t.replace("{prompt_file}", &pf).replace("{prompt}", prompt))
        .collect())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{argv_for, shell_split};

    #[test]
    fn prompt_is_one_argv_element_and_not_reexpanded() {
        let prompt = "line one\n\"q\" `b` $HOME {prompt_file}";
        let argv = argv_for("opencode", Path::new("/p/f.md"), prompt).unwrap();
        assert_eq!(argv, ["opencode", "--prompt", prompt]);
    }

    #[test]
    fn splits_quotes() {
        assert_eq!(shell_split(r#"a "b c" 'd e' f"#), ["a", "b c", "d e", "f"]);
        assert_eq!(shell_split(r#"x """#), ["x", ""]);
    }
}
