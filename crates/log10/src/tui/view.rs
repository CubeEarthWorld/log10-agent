//! Pure rendering: `App` and a size in, rows of text and a cursor out. Nothing here touches the
//! terminal, so a frame can be checked as plain text.

use super::app::{App, Item};
use super::term::sanitize;
use log10_proto::Scope;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const EDITOR_ROWS: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Plain,
    Dim,
    Accent,
    Err,
    /// Full-width reverse video (the status line).
    Bar,
}

pub struct Row {
    pub text: String,
    pub style: Style,
}

pub struct Frame {
    pub rows: Vec<Row>,
    /// (column, row)
    pub cursor: (u16, u16),
}

fn row(text: impl Into<String>, style: Style) -> Row {
    Row {
        text: text.into(),
        style,
    }
}

/// Splits on newlines, then breaks each line at `w` display columns (characters, not words).
/// Always returns at least one row.
pub fn wrap(text: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let (mut cur, mut used) = (String::new(), 0);
        for c in line.chars() {
            let cw = c.width().unwrap_or(0);
            if used + cw > w && used > 0 {
                rows.push(std::mem::take(&mut cur));
                used = 0;
            }
            cur.push(c);
            used += cw;
        }
        rows.push(cur);
    }
    rows
}

fn truncate(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push('…');
    out
}

fn prefixed(text: &str, first: &str, w: usize, style: Style) -> Vec<Row> {
    let pad = " ".repeat(first.width());
    let body = wrap(text, w.saturating_sub(first.width()));
    let rows = body.into_iter().enumerate();
    rows.map(|(i, r)| row(format!("{}{r}", if i == 0 { first } else { &pad }), style))
        .collect()
}

fn item_rows(it: &Item, w: usize) -> Vec<Row> {
    match it {
        Item::User(t) => {
            let mut rows = vec![row("", Style::Plain)];
            rows.extend(prefixed(t, "> ", w, Style::Accent));
            rows
        }
        Item::Assistant(t) => wrap(t, w)
            .into_iter()
            .map(|r| row(r, Style::Plain))
            .collect(),
        Item::Call { text, status, .. } => {
            let (mark, style) = match status.as_deref() {
                None => (" …".to_owned(), Style::Dim),
                Some("ok") => (" ✓".to_owned(), Style::Dim),
                Some(s) => (format!(" ✗ {s}"), Style::Err),
            };
            let line = format!("{text}{mark}");
            vec![row(truncate(&line, w), style)]
        }
        Item::Note(t) => prefixed(t, "· ", w, Style::Dim),
        Item::Error(t) => prefixed(t, "! ", w, Style::Err),
    }
}

fn status(app: &App) -> String {
    let session = app
        .session
        .as_ref()
        .map_or("-", |s| s.0.get(..8).unwrap_or(&s.0));
    let state = match (app.running, app.cancelling) {
        (_, true) => "cancelling",
        (true, _) => "running",
        _ => "idle",
    };
    let tok = format!("{}↑ {}↓", app.tokens_in, app.tokens_out);
    format!(" {} · {session} · {state} · {tok}", app.model)
}

fn approval(app: &App, w: usize) -> Vec<Row> {
    let Some(a) = app.attention.first() else {
        return Vec::new();
    };
    let more = app.attention.len().saturating_sub(1);
    let who = if a.count > 1 {
        format!(" (x{})", a.count)
    } else {
        String::new()
    };
    let tail = if more > 0 {
        format!("  +{more} more")
    } else {
        String::new()
    };
    let head = format!("? {}{who}{tail}", a.summary.replace('\n', " "));
    let keys = [
        (Scope::Once, "Alt+Y once"),
        (Scope::Run, "Alt+R run"),
        (Scope::Always, "Alt+A always"),
    ];
    let allow: Vec<_> = keys
        .iter()
        .filter(|(s, _)| a.scopes.contains(s))
        .map(|(_, k)| *k)
        .collect();
    let line = format!("  {} · Alt+N deny", allow.join(" · "));
    vec![
        row(truncate(&sanitize(&head), w), Style::Accent),
        row(truncate(&line, w), Style::Accent),
    ]
}

pub fn render(app: &App, w: usize, h: usize) -> Frame {
    let w = w.max(1);
    let edw = w.saturating_sub(2).max(1);
    let all = wrap(&app.editor.text(), edw);
    let before = wrap(&app.editor.before_cursor(), edw);
    let (crow, ccol) = (
        before.len().saturating_sub(1),
        before.last().map_or(0, |r| r.width()),
    );
    let ed_h = all.len().min(EDITOR_ROWS).min(h.saturating_sub(2).max(1));
    let top = (crow + 1).saturating_sub(ed_h);
    let editor: Vec<Row> = all
        .iter()
        .enumerate()
        .skip(top)
        .take(ed_h)
        .map(|(i, r)| {
            row(
                format!("{}{r}", if i == 0 { "> " } else { "  " }),
                Style::Plain,
            )
        })
        .collect();

    let card = if h >= 6 { approval(app, w) } else { Vec::new() };
    let tr_h = h.saturating_sub(editor.len() + card.len() + 1);

    // Build the transcript from the newest item backwards, only as far as the screen needs.
    let live = (!app.partial.is_empty()).then(|| Item::Assistant(app.partial.clone()));
    let need = tr_h + app.scroll;
    let (mut chunks, mut n) = (Vec::new(), 0);
    for it in live.iter().chain(app.items.iter().rev()) {
        let rows = item_rows(it, w);
        n += rows.len();
        chunks.push(rows);
        if n >= need {
            break;
        }
    }
    let mut rows: Vec<Row> = chunks.into_iter().rev().flatten().collect();
    let end = rows.len().saturating_sub(app.scroll);
    rows.truncate(end);
    let mut visible: Vec<Row> = rows.split_off(end.saturating_sub(tr_h));
    while visible.len() < tr_h {
        visible.insert(0, row("", Style::Plain));
    }

    let mut all_rows = visible;
    all_rows.extend(card);
    let cursor_y = all_rows.len() + crow.saturating_sub(top);
    all_rows.extend(editor);
    all_rows.push(row(truncate(&status(app), w), Style::Bar));
    all_rows.truncate(h);
    let x = (2 + ccol).min(w.saturating_sub(1));
    Frame {
        rows: all_rows,
        cursor: (
            u16::try_from(x).unwrap_or(u16::MAX),
            u16::try_from(cursor_y).unwrap_or(u16::MAX),
        ),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::tui::app::Item;

    fn plain(f: &Frame) -> String {
        f.rows
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn wrap_counts_display_columns() {
        assert_eq!(wrap("abcde", 2), ["ab", "cd", "e"]);
        assert_eq!(wrap("日本語", 4), ["日本", "語"]);
        assert_eq!(wrap("a\n\nb", 9), ["a", "", "b"]);
        assert_eq!(wrap("", 3), [""]);
    }

    #[test]
    fn a_small_transcript_renders_to_a_fixed_buffer() {
        let mut app = App::new("/w".into(), "model-x".into(), None);
        app.items = vec![
            Item::User("fix the bug".into()),
            Item::Assistant("Looking at it now.\nSecond line".into()),
            Item::Call {
                id: "1".into(),
                text: "▸ read src/x.rs".into(),
                status: Some("ok".into()),
            },
            Item::Call {
                id: "2".into(),
                text: "▸ bash cargo test".into(),
                status: None,
            },
            Item::Error("failed: boom".into()),
        ];
        app.partial = "typing…".into();
        app.editor.set("next\nstep");
        app.tokens_in = 120;
        app.tokens_out = 7;
        let f = render(&app, 30, 12);
        let want = "\n\n> fix the bug\nLooking at it now.\nSecond line\n▸ read src/x.rs ✓\n▸ bash cargo test …\n! failed: boom\ntyping…\n> next\n  step\n model-x · - · idle · 120↑ 7↓";
        assert_eq!(plain(&f), want);
        assert_eq!(f.rows.len(), 12);
        assert_eq!(f.cursor, (6, 10), "end of `  step`");
    }

    #[test]
    fn approval_card_and_scroll() {
        let mut app = App::new("/w".into(), "m".into(), None);
        app.attention.push(log10_proto::AttentionItem {
            request: log10_proto::RequestId("r".into()),
            effect_key: log10_proto::EffectKey("k".into()),
            summary: "pypi.org read".into(),
            count: 12,
            scopes: vec![log10_proto::Scope::Once, log10_proto::Scope::Run],
            detail: String::new(),
        });
        app.items = (0..20).map(|i| Item::Note(format!("n{i}"))).collect();
        let f = render(&app, 40, 8);
        let t = plain(&f);
        assert!(
            t.contains("? pypi.org read (x12)\n  Alt+Y once · Alt+R run · Alt+N deny"),
            "{t}"
        );
        assert!(t.contains("· n19") && !t.contains("n15"), "{t}");
        app.scroll = 2;
        assert!(plain(&render(&app, 40, 8)).contains("· n17"));
    }
}
