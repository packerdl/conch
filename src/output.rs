use serde::Serialize;

/// Prints `value` as JSON with `--json`, otherwise the human text (skipped when empty).
pub fn emit<T: Serialize>(json: bool, value: &T, human: &str) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string(value)?);
    } else if !human.is_empty() {
        println!("{human}");
    }
    Ok(())
}

/// "40s", "3m12s", "1h05m" for a duration in milliseconds.
pub fn fmt_elapsed(ms: i64) -> String {
    match ms.max(0) / 1000 {
        s @ 0..=59 => format!("{s}s"),
        s @ 60..=3599 => format!("{}m{:02}s", s / 60, s % 60),
        s => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

/// "5s ago", "3m ago", "2h ago" for an age in milliseconds.
pub fn fmt_ago(ms: i64) -> String {
    match ms.max(0) / 1000 {
        s @ 0..=59 => format!("{s}s ago"),
        s @ 60..=3599 => format!("{}m ago", s / 60),
        s => format!("{}h ago", s / 3600),
    }
}

/// Left-aligned table with a header row, or `empty` when there are no rows.
pub fn table(header: &[&str], rows: &[Vec<String>], empty: &str) -> String {
    if rows.is_empty() {
        return empty.to_string();
    }
    let mut widths: Vec<usize> = header.iter().map(|h| h.len()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.len());
        }
    }
    let line = |cells: Vec<&str>| {
        let parts: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:<w$}"))
            .collect();
        parts.join("  ").trim_end().to_string()
    };
    let mut out = vec![line(header.to_vec())];
    out.extend(
        rows.iter()
            .map(|r| line(r.iter().map(String::as_str).collect())),
    );
    out.join("\n")
}

/// `s` cut at a word boundary with a trailing ellipsis when it is longer than `max` characters.
pub fn truncate_words(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max.saturating_sub(1)).collect();
    // Keep the whole head when the cut already falls on a word boundary.
    let at_boundary = s
        .chars()
        .nth(head.chars().count())
        .is_some_and(char::is_whitespace);
    let cut = match head.rfind(char::is_whitespace) {
        Some(i) if !at_boundary => &head[..i],
        _ => &head,
    };
    format!("{}\u{2026}", cut.trim_end())
}
