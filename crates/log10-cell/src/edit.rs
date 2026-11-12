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

fn collapse(l: &str) -> String {
    l.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Why `old` was not found in `content`: line endings, whitespace, or something else.
fn diagnose(content: &str, old: &str) -> String {
    let (c, o) = (content.replace('\r', ""), old.replace('\r', ""));
    if let Some(i) = c.find(&o) {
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
        .enumerate()
        .take(20_000)
        .map(|(i, l)| {
            (
                i,
                TextDiff::from_chars(key.as_str(), clip(&collapse(l), 200).as_str()).ratio(),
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
    pub(crate) async fn edit(&self, a: &Value) -> Res {
        let shown = s(a, "path")?;
        let (old, new) = (s(a, "old_string")?, s(a, "new_string")?);
        let all = a
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let p = self.resolve(shown)?;
        if old.is_empty() || old == new {
            return Err("old_string must be non-empty and differ from new_string".into());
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
        let (old, new) = (fix(old), fix(new));
        let lines: Vec<usize> = content
            .match_indices(&old)
            .map(|(i, _)| line_of(&content, i))
            .collect();
        if lines.is_empty() {
            return Err(diagnose(&content, &old));
        }
        if lines.len() > 1 && !all {
            let at = lines
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "old_string matches {} times (lines {at}); add context or set replace_all",
                lines.len()
            ));
        }
        let updated = if all {
            content.replace(&old, &new)
        } else {
            content.replacen(&old, &new, 1)
        };
        write_atomic(&p, updated.as_bytes()).await?;
        let n = if all { lines.len() } else { 1 };
        let diff = TextDiff::from_lines(&content, &updated)
            .unified_diff()
            .context_radius(3)
            .header(shown, shown)
            .to_string();
        Ok(Output {
            model: format!(
                "edited {shown} ({n} replacement{})",
                if n == 1 { "" } else { "s" }
            ),
            display: Some(diff),
            exit: None,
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
            json!({"path": "f.txt", "old_string": old, "new_string": new, "replace_all": all}),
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
}
