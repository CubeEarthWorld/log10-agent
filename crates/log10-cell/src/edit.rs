//! `edit`: exact replacement with CRLF preservation and useful failures.

use crate::files::{clip, write_atomic};
use crate::{Output, Res, Tools, s};
use serde_json::Value;
use similar::TextDiff;

fn line_of(text: &str, idx: usize) -> usize {
    text.as_bytes()
        .get(..idx)
        .map_or(0, |b| b.iter().filter(|&&c| c == b'\n').count())
        + 1
}

/// A replacement may match at most this often, and may not grow the file past `MAX_FILE`.
const MAX_MATCHES: usize = 10_000;
const MAX_FILE: usize = 64 << 20;
/// Longest screen diff kept; JSON escaping may double it and it must stay under `exec::MAX_LINE`.
const MAX_DIFF: usize = 1 << 20;

/// Line numbers of the sorted byte offsets `idx`, in one pass over `text`.
fn line_numbers(text: &str, idx: &[usize]) -> Vec<usize> {
    let (mut line, mut pos) = (1, 0);
    idx.iter()
        .map(|&i| {
            let seg = text.as_bytes().get(pos..i).unwrap_or_default();
            line += seg.iter().filter(|&&c| c == b'\n').count();
            pos = i;
            line
        })
        .collect()
}

fn collapse(l: &str) -> String {
    l.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Why `old` was not found in `content`: line endings, whitespace, or something else.
fn diagnose(content: &str, old: &str) -> String {
    use std::borrow::Cow;
    let c: Cow<str> = if content.contains('\r') {
        Cow::Owned(content.replace('\r', ""))
    } else {
        Cow::Borrowed(content)
    };
    let o: Cow<str> = if old.contains('\r') {
        Cow::Owned(old.replace('\r', ""))
    } else {
        Cow::Borrowed(old)
    };
    if let Some(i) = c.find(o.as_ref()) {
        return format!(
            "not found: line endings differ (the text is at line {})",
            line_of(&c, i)
        );
    }
    let fl: Vec<String> = c.lines().map(collapse).collect();
    let ol: Vec<String> = o.lines().map(collapse).collect();
    if !ol.is_empty()
        && let Some(i) = fl.windows(ol.len()).position(|w| w == ol.as_slice())
    {
        return format!(
            "not found: whitespace differs (indentation, tabs or trailing spaces) near line {}",
            i + 1
        );
    }
    let key = ol
        .iter()
        .find(|l| !l.is_empty())
        .map(|l| clip(l, 200))
        .unwrap_or_default();
    let best = c
        .lines()
        .zip(&fl)
        .enumerate()
        .take(20_000)
        .map(|(i, (l, collapsed))| {
            (
                i,
                TextDiff::from_chars(key.as_str(), clip(collapsed, 200).as_str()).ratio(),
                l,
            )
        })
        .max_by(|a, b| a.1.total_cmp(&b.1));
    match best {
        Some((i, r, l)) if r >= 0.6 => {
            format!(
                "not found: content differs; closest is line {}: {}",
                i + 1,
                clip(l.trim(), 160)
            )
        }
        _ => "not found: no similar text in the file".to_owned(),
    }
}

impl Tools {
    /// `edits` are applied in order to the text left by the previous one; any failure leaves the file untouched.
    pub(crate) async fn edit(&self, a: &Value) -> Res {
        let shown = s(a, "path")?;
        let edits = a
            .get("edits")
            .and_then(Value::as_array)
            .filter(|e| !e.is_empty())
            .ok_or("missing non-empty array argument `edits`")?;
        let p = self.resolve(shown)?;
        let meta = tokio::fs::metadata(&p).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("{shown} does not exist; create it with `write`")
            } else {
                format!("{shown}: {e}")
            }
        })?;
        if meta.len() > MAX_FILE as u64 {
            return Err(format!("{shown} is larger than {} MiB", MAX_FILE >> 20));
        }
        let bytes = tokio::fs::read(&p)
            .await
            .map_err(|e| format!("{shown}: {e}"))?;
        let content =
            String::from_utf8(bytes).map_err(|_| format!("{shown} is not valid UTF-8"))?;
        let crlf = content.contains("\r\n");
        let fix = |t: &str| {
            if crlf {
                t.replace("\r\n", "\n").replace('\n', "\r\n")
            } else {
                t.to_owned()
            }
        };
        let mut updated = content.clone();
        let mut count = 0;
        for (i, e) in edits.iter().enumerate() {
            let at = format!("edit {} of {}: ", i + 1, edits.len());
            let arg = |k| s(e, k).map_err(|m| format!("{at}{m}"));
            let (old, new) = (arg("old_string")?, arg("new_string")?);
            let all = e
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if old.is_empty() || old == new {
                return Err(format!(
                    "{at}old_string must be non-empty and differ from new_string"
                ));
            }
            // The bytes as given win when they are in the file (a file with mixed endings);
            // otherwise the CRLF form, and the new text follows the form that matched.
            let (old, new) = if !crlf || (old.contains('\n') && updated.contains(old)) {
                (old.to_owned(), new.to_owned())
            } else {
                (fix(old), fix(new))
            };
            let hits: Vec<usize> = updated
                .match_indices(&old)
                .map(|(i, _)| i)
                .take(MAX_MATCHES + 1)
                .collect();
            if hits.is_empty() {
                return Err(format!("{at}{}", diagnose(&updated, &old)));
            }
            if hits.len() > MAX_MATCHES {
                return Err(format!(
                    "{at}old_string matches more than {MAX_MATCHES} times; add context"
                ));
            }
            if hits.len() > 1 && !all {
                let list = line_numbers(&updated, &hits)
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "{at}old_string matches {} times (lines {list}); add context or set replace_all",
                    hits.len()
                ));
            }
            let n = if all { hits.len() } else { 1 };
            let grown = (updated.len() - n * old.len()).saturating_add(n.saturating_mul(new.len()));
            if grown > MAX_FILE {
                return Err(format!(
                    "{at}the file would grow past {} MiB",
                    MAX_FILE >> 20
                ));
            }
            // The offsets are already known: assemble instead of searching the text again.
            // Every index is a `match_indices` offset, so it always lands on a char boundary.
            let mut built = String::with_capacity(grown);
            let mut at = 0;
            for h in hits.iter().take(n) {
                built.push_str(updated.get(at..*h).unwrap_or_default());
                built.push_str(&new);
                at = h + old.len();
            }
            built.push_str(updated.get(at..).unwrap_or_default());
            updated = built;
            count += n;
        }
        write_atomic(&p, updated.as_bytes()).await?;
        // The diff is for the screen only: bounded in time (Myers is O(ND) on a big file) and in
        // size (the result travels as one JSONL line of at most `exec::MAX_LINE`).
        let mut diff = TextDiff::configure()
            .timeout(std::time::Duration::from_secs(2))
            .diff_lines(&content, &updated)
            .unified_diff()
            .context_radius(3)
            .header(shown, shown)
            .to_string();
        if diff.len() > MAX_DIFF {
            let total = diff.len();
            diff.truncate(diff.floor_char_boundary(MAX_DIFF));
            diff.push_str(&format!("\n[diff cut: {total} bytes]\n"));
        }
        Ok(Output {
            model: format!(
                "edited {shown} ({count} replacement{})",
                if count == 1 { "" } else { "s" }
            ),
            display: Some(diff),
            exit: None,
            attachments: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use serde_json::json;

    async fn edit(src: &str, old: &str, new: &str, all: bool) -> (String, crate::Output) {
        let (d, t) = tools();
        std::fs::write(d.path().join("f.txt"), src).expect("w");
        let o = call(
            &t,
            "edit",
            json!({"path": "f.txt", "edits": [{"old_string": old, "new_string": new, "replace_all": all}]}),
        )
        .await;
        (
            std::fs::read_to_string(d.path().join("f.txt")).expect("r"),
            o,
        )
    }

    #[tokio::test]
    async fn edit_success_is_short_and_diff_goes_to_display() {
        let (text, o) = edit("a\nb\nc\n", "b", "B", false).await;
        assert_eq!(text, "a\nB\nc\n");
        assert_eq!(o.model, "edited f.txt (1 replacement)");
        let d = o.display.expect("diff");
        assert!(d.contains("-b") && d.contains("+B"), "{d}");
    }

    #[tokio::test]
    async fn edit_preserves_crlf() {
        let (text, o) = edit("a\r\nb\r\nc\r\n", "a\nb", "x\ny\nz", false).await;
        assert_eq!(text, "x\r\ny\r\nz\r\nc\r\n", "{}", o.model);
    }

    #[tokio::test]
    async fn edit_multiple_matches_reports_lines() {
        let (text, o) = edit("x\ny\nx\n", "x", "z", false).await;
        assert_eq!(text, "x\ny\nx\n");
        assert!(
            o.model.contains("matches 2 times (lines 1, 3)"),
            "{}",
            o.model
        );
        let (text, _) = edit("x\ny\nx\n", "x", "z", true).await;
        assert_eq!(text, "z\ny\nz\n");
    }

    #[tokio::test]
    async fn edit_not_found_explains_the_difference() {
        let src = "fn a() {\n    let x = 1;\n}\n";
        let (_, o) = edit(src, "fn a() {\n\tlet x = 1;\n}", "q", false).await;
        assert!(
            o.model.contains("whitespace differs") && o.model.contains("line 1"),
            "{}",
            o.model
        );
        let (_, o) = edit(src, "let x = 2;", "q", false).await;
        assert!(
            o.model.contains("closest is line 2") && o.model.contains("let x = 1;"),
            "{}",
            o.model
        );
        let (_, o) = edit(src, "zzzzzzzzzz qqqqqqq", "q", false).await;
        assert!(o.model.contains("no similar text"), "{}", o.model);
        // mixed endings: file has CRLF only on some lines, old uses plain LF across them
        let (_, o) = edit("a\nb\r\nc\n", "a\nb\nc", "q", false).await;
        assert!(o.model.contains("line endings differ"), "{}", o.model);
    }

    #[tokio::test]
    async fn multi_edit_applies_in_order_and_is_atomic() {
        let (d, t) = tools();
        let f = d.path().join("f.txt");
        std::fs::write(&f, "a\nb\nc\n").expect("w");
        // The second edit sees the result of the first.
        let o = call(
            &t,
            "edit",
            json!({"path": "f.txt", "edits": [
                {"old_string": "a", "new_string": "b"},
                {"old_string": "b", "new_string": "X", "replace_all": true}]}),
        )
        .await;
        assert_eq!(std::fs::read_to_string(&f).expect("r"), "X\nX\nc\n");
        assert_eq!(o.model, "edited f.txt (3 replacements)");
        // A failing edit names itself, shows the near miss, and leaves the file as it was.
        let o = call(
            &t,
            "edit",
            json!({"path": "f.txt", "edits": [
                {"old_string": "c", "new_string": "C"},
                {"old_string": "C!", "new_string": "q"}]}),
        )
        .await;
        assert!(
            o.model.starts_with("error: edit 2 of 2: not found")
                && o.model.contains("closest is line 3"),
            "{}",
            o.model
        );
        assert_eq!(std::fs::read_to_string(&f).expect("r"), "X\nX\nc\n");
        let o = call(&t, "edit", json!({"path": "f.txt", "edits": []})).await;
        assert!(o.model.starts_with("error:"), "{}", o.model);
    }

    #[tokio::test]
    async fn edit_errors_name_the_edit_and_point_a_missing_file_to_write() {
        let (_, o) = edit("a\n", "zz", "q", false).await;
        assert!(
            o.model.starts_with("error: edit 1 of 1: not found"),
            "{}",
            o.model
        );
        let (_d, t) = tools();
        let o = call(
            &t,
            "edit",
            json!({"path": "new.txt", "edits": [{"old_string": "a", "new_string": "b"}]}),
        )
        .await;
        assert_eq!(
            o.model,
            "error: new.txt does not exist; create it with `write`"
        );
        let (d, t) = tools();
        std::fs::write(d.path().join("f.txt"), "a\n").expect("w");
        let o = call(
            &t,
            "edit",
            json!({"path": "f.txt", "edits": [{"old_string": "a", "new_string": "b"}, {"old_string": "b"}]}),
        )
        .await;
        assert_eq!(
            o.model,
            "error: edit 2 of 2: missing string argument `new_string`"
        );
    }

    #[tokio::test]
    async fn edit_bounds_matches_and_growth() {
        let (d, t) = tools();
        let f = d.path().join("f.txt");
        std::fs::write(&f, "x\n".repeat(10_001)).expect("w");
        let o = call(
            &t,
            "edit",
            json!({"path": "f.txt", "edits": [{"old_string": "x", "new_string": "y", "replace_all": true}]}),
        )
        .await;
        assert!(o.model.contains("more than 10000 times"), "{}", o.model);
        std::fs::write(&f, "a ".repeat(11)).expect("w");
        let big = "b".repeat(7 << 20);
        let o = call(
            &t,
            "edit",
            json!({"path": "f.txt", "edits": [{"old_string": "a", "new_string": big, "replace_all": true}]}),
        )
        .await;
        assert!(o.model.contains("grow past 64 MiB"), "{}", o.model);
        assert_eq!(std::fs::read_to_string(&f).expect("r"), "a ".repeat(11));
        // Line numbers of many matches come out right in one pass.
        std::fs::write(&f, "x\ny\nx\n\nx").expect("w");
        let o = call(
            &t,
            "edit",
            json!({"path": "f.txt", "edits": [{"old_string": "x", "new_string": "z"}]}),
        )
        .await;
        assert!(o.model.contains("(lines 1, 3, 5)"), "{}", o.model);
    }
}
