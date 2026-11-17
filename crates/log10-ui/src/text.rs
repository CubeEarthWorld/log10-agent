//! Composer text helpers (ui.md §2): the word being typed, and the runs that are a recognised
//! `/name` (drawn in blue). Pure, so they are tested off the browser.

/// The word being typed: after the last whitespace.
pub(crate) fn last_token(t: &str) -> &str {
    t.rsplit(char::is_whitespace).next().unwrap_or("")
}

/// `t` with its last word replaced by `/name ` (the `/` list's completion).
pub(crate) fn complete(t: &str, name: &str) -> String {
    let keep = t.len().saturating_sub(last_token(t).len());
    let mut out = t.get(..keep).unwrap_or("").to_owned();
    out.push('/');
    out.push_str(name);
    out.push(' ');
    out
}

/// Splits text into runs; `true` marks a `/name` word whose name `known` accepts. Plain runs are
/// merged, so a line is a few spans, not one per word.
pub(crate) fn spans<'a>(t: &'a str, known: &dyn Fn(&str) -> bool) -> Vec<(bool, &'a str)> {
    let mut runs: Vec<(bool, usize, usize)> = Vec::new();
    let mut push = |a: usize, b: usize| {
        let cmd = t
            .get(a..b)
            .and_then(|w| w.strip_prefix('/'))
            .is_some_and(|n| !n.is_empty() && known(n));
        match runs.last_mut() {
            Some((false, _, end)) if !cmd => *end = b,
            _ => runs.push((cmd, a, b)),
        }
    };
    let (mut start, mut ws) = (0, None);
    for (i, c) in t.char_indices() {
        let w = c.is_whitespace();
        if ws.is_some_and(|p| p != w) {
            push(start, i);
            start = i;
        }
        ws = Some(w);
    }
    if start < t.len() {
        push(start, t.len());
    }
    runs.into_iter()
        .filter_map(|(c, a, b)| t.get(a..b).map(|s| (c, s)))
        .collect()
}

/// At most `n` characters of `s`, with an ellipsis when cut.
pub(crate) fn cut(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((at, _)) => format!("{}…", s.get(..at).unwrap_or(s)),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_mark_known_commands_only() {
        let known = |n: &str| ["help", "model", "diff"].contains(&n);
        assert_eq!(
            spans("/help me /nope  /model\nx", &known),
            vec![
                (true, "/help"),
                (false, " me /nope  "),
                (true, "/model"),
                (false, "\nx")
            ]
        );
        assert!(spans("", &known).is_empty());
        assert_eq!(
            spans("日本語 /diff", &known),
            vec![(false, "日本語 "), (true, "/diff")]
        );
        assert_eq!(spans("/", &known), vec![(false, "/")]);
    }

    #[test]
    fn completion_replaces_the_last_word() {
        assert_eq!(last_token("a /mo"), "/mo");
        assert_eq!(complete("a /mo", "model"), "a /model ");
        assert_eq!(complete("/", "help"), "/help ");
        assert_eq!(complete("日本 /d", "diff"), "日本 /diff ");
        assert_eq!(cut("あいうえお", 3), "あいう…");
        assert_eq!(cut("abc", 3), "abc");
    }
}
