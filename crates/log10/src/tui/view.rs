//! The live region at the bottom of the terminal: streaming paragraph, running tool line, card,
//! lists, composer, children line, status line. Pure: `App` and a size in, rows and a cursor out.

use super::app::{App, LIST_ROWS, calls_line};
use super::md::{self, Cell, Ink, Line, Sty, cw, ink, layout};
use log10_proto::{Class, Mode, Status};
use std::time::Instant;

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::ReadOnly => "読取",
        Mode::Normal => "確認",
        Mode::Full => "全権",
    }
}

pub struct Live {
    pub rows: Vec<Vec<Cell>>,
    /// (row, column) of the composer's cursor.
    pub cursor: (usize, usize),
}

const COMPOSER_ROWS: usize = 8;

fn text_line(s: &str, st: Sty) -> Line {
    Line::new().push(s, st)
}

fn cut(mut l: Line, right: &str) -> Line {
    l.cut = true;
    l.right = right.chars().map(|c| (c, ink(Ink::Dim))).collect();
    l
}

fn class_name(c: Class) -> &'static str {
    match c {
        Class::Read => "読み取り",
        Class::Change => "変更",
        Class::Commit => "確定する変更",
    }
}

fn card(app: &App, out: &mut Vec<Line>) {
    let Some(c) = app.head_card() else {
        return;
    };
    // A question card: its questions one at a time, options as buttons or numbers.
    if let Some((k, of, q)) = app.question() {
        let mut head = text_line("? ", ink(Ink::Orange));
        head.add(
            &format!("質問 {k}/{of}: {}", md_clean(&q.question)),
            ink(Ink::Orange),
        );
        head.hard = true;
        out.push(head);
        let mut row = text_line("  ", Sty::default());
        for (i, b) in App::buttons(c, app.asked.len()).iter().enumerate() {
            let label = if i == app.card_sel {
                format!("[{}]", b.1)
            } else {
                format!(" {} ", b.1)
            };
            row.add(
                &label,
                if i == app.card_sel {
                    ink(Ink::Blue)
                } else {
                    Sty::default()
                },
            );
        }
        let how = if q.multi {
            "番号を , で区切って複数選べる · 打って答えてもよい"
        } else {
            "←→ と Enter、番号、または打って Enter で答える"
        };
        out.push(cut(row, how));
        return;
    }
    let n: u32 = c.instances.iter().map(|i| i.count).sum();
    let mut head = text_line("? ", ink(Ink::Orange));
    let what = format!(
        "{} {} {}",
        md_clean(&c.scope.tool),
        class_name(c.scope.class),
        md_clean(&c.scope.target.0)
    );
    head.add(&what, ink(Ink::Orange));
    if n > 1 {
        head.add(&format!(" ×{n}"), ink(Ink::Orange));
    }
    let labels: Vec<String> = c.labels.0.iter().map(|l| md_clean(&l.0)).collect();
    let right = if labels.is_empty() {
        String::new()
    } else {
        format!("ラベル: {}", labels.join(", "))
    };
    out.push(cut(head, &right));
    let details: Vec<&String> = c.instances.iter().flat_map(|i| &i.details).collect();
    let shown = if app.card_full { details.len() } else { 1 };
    for d in details.iter().take(shown) {
        let mut l = text_line("  ", Sty::default());
        l.add(&md_clean(d), Sty::default());
        l.hang = 2;
        l.hard = true;
        l.cut = !app.card_full;
        out.push(l);
    }
    let more: u32 = c.instances.iter().map(|i| i.more).sum();
    if app.card_full && more > 0 {
        out.push(text_line(&format!("  （ほか {more} 件）"), ink(Ink::Dim)));
    }
    let buttons = App::buttons(c, app.asked.len());
    if app.card_confirm {
        let label = buttons
            .get(app.card_sel)
            .map(|b| b.1.clone())
            .unwrap_or_default();
        out.push(text_line(
            &format!("  「{label}」で答える。もう一度 Enter で確定 · ←→ で戻る"),
            ink(Ink::Orange),
        ));
        return;
    }
    let mut row = text_line("  ", Sty::default());
    for (i, b) in buttons.iter().enumerate() {
        if i == app.card_sel {
            row.add(&format!("[{}]", b.1), ink(Ink::Blue));
        } else {
            row.add(&format!(" {} ", b.1), Sty::default());
        }
        row.add(" ", Sty::default());
    }
    let keys = if app.editor.is_empty() {
        "←→ で選び Enter · y 許可 n 拒否 · v 全文"
    } else {
        "入力欄を空にすると答えられる"
    };
    out.push(cut(row, keys));
}

/// The card as lines (the append-only display prints them once).
pub fn card_lines(app: &App) -> Vec<Line> {
    let mut v = Vec::new();
    card(app, &mut v);
    v
}

/// Model and tool text may hold anything; it reaches the terminal only sanitized.
fn md_clean(s: &str) -> String {
    super::term::sanitize(s).replace('\n', " ")
}

fn lists(app: &App, out: &mut Vec<Line>) {
    if let Some(p) = &app.picker {
        let mut t = text_line(p.title(), ink(Ink::Dim));
        if !p.query.is_empty() || p.kind != super::app::Pick::Agents {
            t.add(&format!("  {}▏", p.query), Sty::default());
        }
        out.push(t);
        let shown = p.shown();
        let top = p.sel.saturating_sub(LIST_ROWS - 1);
        for (i, (label, _)) in shown.iter().enumerate().skip(top).take(LIST_ROWS) {
            let st = if i == p.sel {
                ink(Ink::Blue)
            } else {
                Sty::default()
            };
            let mut l = text_line(if i == p.sel { "› " } else { "  " }, st);
            l.add(&md_clean(label), st);
            l.cut = true;
            out.push(l);
        }
        return;
    }
    let items = app.list_items();
    let width = items.iter().map(|i| md::str_width(&i.0)).max().unwrap_or(0) + 2;
    let lead = if app.slash_query().is_some() {
        "/"
    } else {
        "@"
    };
    for (i, (name, kind, summary)) in items.iter().enumerate() {
        let sel = i == app.list_sel.min(items.len().saturating_sub(1));
        let st = if sel { ink(Ink::Blue) } else { Sty::default() };
        let mut l = text_line(if sel { "› " } else { "  " }, st);
        let n = format!("{lead}{name}");
        l.add(&n, st);
        l.add(&" ".repeat(width.saturating_sub(md::str_width(&n))), st);
        l.add(&format!("{kind}  "), ink(Ink::Dim));
        l.add(&md_clean(summary), ink(Ink::Dim));
        l.cut = true;
        out.push(l);
    }
}

/// The composer's logical lines: `› ` then the text; recognised `/name` and `@name` are blue.
fn composer_lines(app: &App) -> Vec<Line> {
    let chars: Vec<char> = app.editor.text().chars().collect();
    let mut blue = vec![false; chars.len()];
    let mut i = 0;
    while i < chars.len() {
        if chars.get(i).is_some_and(|c| c.is_whitespace()) {
            i += 1;
            continue;
        }
        let j = (i..chars.len())
            .find(|&j| chars.get(j).is_some_and(|c| c.is_whitespace()))
            .unwrap_or(chars.len());
        let tok: String = chars.get(i..j).unwrap_or_default().iter().collect();
        if (tok.starts_with('/') || tok.starts_with('@')) && app.recognised(&tok) {
            for b in blue.get_mut(i..j).into_iter().flatten() {
                *b = true;
            }
        }
        i = j;
    }
    let mut lines = vec![prompt(true)];
    for (c, b) in chars.iter().zip(blue) {
        if *c == '\n' {
            lines.push(prompt(false));
        } else if let Some(l) = lines.last_mut() {
            l.cells
                .push((*c, if b { ink(Ink::Blue) } else { Sty::default() }));
        }
    }
    lines
}

fn prompt(first: bool) -> Line {
    let mut l = text_line(if first { "› " } else { "  " }, ink(Ink::Dim));
    l.hang = 2;
    l.hard = true;
    l
}

/// The composer's rows and the cursor's (row, column) among them.
fn composer(app: &App, w: usize) -> (Vec<Vec<Cell>>, (usize, usize)) {
    let lines = composer_lines(app);
    let before: Vec<char> = app.editor.before_cursor().chars().collect();
    let at_line = before.iter().filter(|c| **c == '\n').count();
    let col = before.iter().rev().take_while(|c| **c != '\n').count();
    let mut rows = Vec::new();
    let mut cursor = (0, 2);
    for (i, l) in lines.iter().enumerate() {
        if i == at_line {
            let mut part = l.clone();
            part.cells.truncate(2 + col);
            let r = md::wrap(&part, w);
            let last = r.last().map_or(0, |x| x.iter().map(|c| cw(c.0)).sum());
            cursor = if last >= w {
                (rows.len() + r.len(), 2)
            } else {
                (rows.len() + r.len() - 1, last)
            };
        }
        rows.extend(md::wrap(l, w));
    }
    if cursor.0 >= rows.len() {
        rows.push(Vec::new());
    }
    // Only a window of the composer shows; it follows the cursor.
    let top = (cursor.0 + 1).saturating_sub(COMPOSER_ROWS);
    let rows: Vec<_> = rows.into_iter().skip(top).take(COMPOSER_ROWS).collect();
    (rows, (cursor.0 - top, cursor.1))
}

fn status(app: &App, now: Instant) -> Line {
    let mode = match app.mode {
        Mode::Normal => ink(Ink::Dim),
        Mode::ReadOnly => Sty {
            bold: true,
            ..Sty::default()
        },
        Mode::Full => Sty {
            bold: true,
            ..ink(Ink::Red)
        },
    };
    let mut l = text_line(mode_name(app.mode), mode);
    // The TUI's cell is the plain executor: nothing encloses it yet (C2/C4).
    l.add(" · ", ink(Ink::Dim));
    l.add("囲いなし", ink(Ink::Red));
    l.add(&format!(" · {} · {}", app.model, app.place), ink(Ink::Dim));
    if let Some(g) = &app.goal {
        l.add(&format!(" · 目標: {g}"), Sty::default());
    }
    let mut right = Vec::new();
    if let Some(p) = app.context_pct() {
        right.push(format!("文脈 {p}%"));
    }
    if app.part_on("stats") {
        right.push(match &app.stats {
            Some(s) => super::app::money(s.total.cost_micros),
            None => format!("${:.2}", app.cost_micros as f64 / 1e6),
        });
    }
    if let Some(s) = app.turn_started {
        let secs = now.saturating_duration_since(s).as_secs();
        let word = if app.cancelling {
            "止めている"
        } else {
            "実行中"
        };
        right.push(format!("{word} {}:{:02}", secs / 60, secs % 60));
    }
    cut(l, &right.join(" · "))
}

fn children(app: &App) -> Option<Line> {
    let tasks: Vec<_> = app.fleet.iter().flat_map(|r| &r.tasks).collect();
    if tasks.is_empty() {
        return None;
    }
    let n = |s: &[Status]| tasks.iter().filter(|t| s.contains(&t.status)).count();
    let s = format!(
        "子 {} ▸ 走 {} · 待 {} · 済 {}",
        tasks.len(),
        n(&[Status::Working]),
        n(&[Status::Submitted]),
        n(&[Status::Completed, Status::Failed, Status::Canceled])
    );
    Some(cut(text_line(&s, ink(Ink::Dim)), ""))
}

pub fn live(app: &App, w: usize, h: usize, now: Instant) -> Live {
    let w = w.max(4);
    let h = h.max(2);
    let mut top: Vec<Vec<Cell>> = Vec::new();
    let tail = app.streaming();
    if !tail.trim().is_empty() {
        let keep = (h / 3).max(3);
        let want = keep * 4;
        let slice_start = tail
            .rmatch_indices('\n')
            .nth(want)
            .map_or(0, |(i, _)| i + 1);
        let rendered = if slice_start == 0 {
            md::render(tail)
        } else {
            let prefix = tail.get(..slice_start).unwrap_or_default();
            let in_fence = prefix
                .lines()
                .filter(|l| l.trim_start().starts_with("```"))
                .count()
                % 2
                == 1;
            let sub = tail.get(slice_start..).unwrap_or_default();
            if in_fence {
                md::render(&format!("```\n{sub}"))
            } else {
                md::render(sub)
            }
        };
        let rows: Vec<_> = rendered.iter().flat_map(|l| layout(l, w)).collect();
        top.extend(rows.into_iter().rev().take(keep).rev());
    }
    let mut lines = Vec::new();
    if let Some(c) = &app.calls {
        lines.push(calls_line(c, Some(now)));
    }
    card(app, &mut lines);
    if app.confirm_full {
        lines.push(text_line(
            "全権に入る？（聞かずに書き込み・実行する） Enter で確定 · ほかのキーで戻る",
            ink(Ink::Red),
        ));
    } else if let Some((q, _)) = &app.ext_ask {
        lines.push(text_line(&format!("{q} · ほかのキーで戻る"), ink(Ink::Red)));
    } else if let Some(hn) = &app.hint {
        lines.push(text_line(hn, ink(Ink::Dim)));
    }
    lists(app, &mut lines);
    top.extend(lines.iter().flat_map(|l| layout(l, w)));
    let (ed, (crow, ccol)) = composer(app, w);
    let mut bottom: Vec<Vec<Cell>> = Vec::new();
    if let Some(c) = children(app) {
        bottom.extend(layout(&c, w));
    }
    // The `stats` unit (extensions.md §6.7): with children, the session, each child and the
    // total; alone, the cost on the status line says it.
    if app.part_on("stats")
        && let Some(s) = app.stats.as_ref().filter(|s| !s.children.is_empty())
    {
        for l in super::app::stats_lines(s) {
            bottom.extend(layout(&cut(text_line(&l, ink(Ink::Dim)), ""), w));
        }
    }
    if app.queued_count() > 0 {
        bottom.extend(layout(
            &text_line(
                &format!("送信待ち {} · /queue", app.queued_count()),
                ink(Ink::Dim),
            ),
            w,
        ));
    }
    bottom.extend(layout(&status(app, now), w));
    // Everything must fit above the last screen row; the oldest rows give way first.
    let room = (h - 1).saturating_sub(ed.len() + bottom.len());
    let skip = top.len().saturating_sub(room);
    let mut rows: Vec<Vec<Cell>> = top.into_iter().skip(skip).collect();
    let cursor = (rows.len() + crow, ccol);
    rows.extend(ed);
    rows.extend(bottom);
    Live { rows, cursor }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    pub fn plain(l: &Live) -> String {
        l.rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|c| c.0)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn empty_session_is_a_composer_and_a_status_line() {
        let mut app = App::new("/w".into(), "~/w".into(), "m-1".into(), None);
        app.editor.set("hi");
        let l = live(&app, 60, 20, Instant::now());
        let t = plain(&l);
        assert_eq!(t.lines().count(), 2, "{t}");
        assert!(t.starts_with("› hi"), "{t}");
        assert!(
            t.contains("確認 · 囲いなし · m-1 · ~/w") && t.ends_with("$0.00"),
            "{t}"
        );
        assert_eq!(l.cursor, (0, 4));
    }

    #[test]
    fn the_cursor_follows_wrapped_and_multiline_text() {
        let mut app = App::new("/w".into(), String::new(), "m".into(), None);
        app.editor.set("abcdefgh\nxy");
        let l = live(&app, 6, 20, Instant::now());
        // "› abcd" "  efgh" "  xy"
        assert_eq!(l.cursor, (2, 4));
        app.editor.set("日本語");
        let l = live(&app, 6, 20, Instant::now());
        assert_eq!(plain(&l).lines().next(), Some("› 日本"));
        assert_eq!(l.cursor, (1, 4));
    }
}
