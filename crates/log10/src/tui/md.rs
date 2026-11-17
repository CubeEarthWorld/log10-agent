//! Styled text, word wrapping and Markdown, all pure. A line is a run of styled cells; it is
//! wrapped at the width it is printed with, so committed text and the live region wrap alike.

use unicode_width::UnicodeWidthChar;

/// The five colours (ui.md §4); each is remappable in `home/colors.json`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Ink {
    #[default]
    Text,
    Dim,
    Orange,
    Red,
    Blue,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sty {
    pub ink: Ink,
    pub bold: bool,
    /// The terminal's slow blink: "running" without a timer of ours.
    pub blink: bool,
}

pub const fn ink(ink: Ink) -> Sty {
    Sty {
        ink,
        bold: false,
        blink: false,
    }
}

pub type Cell = (char, Sty);

/// One logical line: wrapped later; continuation rows are indented by `hang` columns.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Line {
    pub cells: Vec<Cell>,
    pub hang: usize,
    /// Break anywhere (code), not only between words.
    pub hard: bool,
    /// One row only: cut with `…`, `right` aligned to the right edge when it fits.
    pub cut: bool,
    pub right: Vec<Cell>,
}

/// The rows `line` takes at width `w`.
pub fn layout(line: &Line, w: usize) -> Vec<Vec<Cell>> {
    if !line.cut {
        return wrap(line, w);
    }
    let rw: usize = line.right.iter().map(|c| cw(c.0)).sum();
    let room = if rw + 2 < w { w - rw - 2 } else { w };
    let mut row = truncate(&line.cells, room);
    if room < w {
        let used: usize = row.iter().map(|c| cw(c.0)).sum();
        row.extend((used..w - rw).map(|_| (' ', Sty::default())));
        row.extend(line.right.iter().copied());
    }
    vec![row]
}

impl Line {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(mut self, s: &str, st: Sty) -> Self {
        self.add(s, st);
        self
    }

    pub fn add(&mut self, s: &str, st: Sty) {
        self.cells.extend(s.chars().map(|c| (c, st)));
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.cells.iter().map(|c| c.0).collect()
    }
}

pub fn cw(c: char) -> usize {
    c.width().unwrap_or(0)
}

pub fn str_width(s: &str) -> usize {
    s.chars().map(cw).sum()
}

/// Cuts to `w` columns with a trailing `…` when anything was cut.
pub fn truncate(cells: &[Cell], w: usize) -> Vec<Cell> {
    let total: usize = cells.iter().map(|c| cw(c.0)).sum();
    if total <= w {
        return cells.to_vec();
    }
    let mut out = Vec::new();
    let mut used = 0;
    let st = cells.first().map(|c| c.1).unwrap_or_default();
    for &c in cells {
        if used + cw(c.0) + 1 > w {
            break;
        }
        used += cw(c.0);
        out.push(c);
    }
    if w > 0 {
        out.push(('…', st));
    }
    out
}

/// Breaks between words and around wide (CJK) characters; a word wider than the row is cut by
/// characters. Spaces at a wrapped row's start are dropped. Always returns at least one row.
pub fn wrap(line: &Line, w: usize) -> Vec<Vec<Cell>> {
    let w = w.max(1);
    let cells = &line.cells;
    let hang = line.hang.min(w.saturating_sub(1));
    let pad: Vec<Cell> = (0..hang).map(|_| (' ', Sty::default())).collect();
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let mut cur: Vec<Cell> = Vec::new();
    let mut used = 0;
    let mut i = 0;
    let newrow = |rows: &mut Vec<Vec<Cell>>, cur: &mut Vec<Cell>, used: &mut usize| {
        while cur.last().is_some_and(|c| c.0 == ' ') && cur.len() > hang {
            cur.pop();
        }
        rows.push(std::mem::replace(cur, pad.clone()));
        *used = hang;
    };
    while let Some(&c) = cells.get(i) {
        if line.hard {
            if used + cw(c.0) > w && used > hang {
                newrow(&mut rows, &mut cur, &mut used);
            }
            cur.push(c);
            used += cw(c.0);
            i += 1;
            continue;
        }
        if c.0 == ' ' {
            if !rows.is_empty() && used == hang {
                i += 1; // a wrapped row never starts with a space
                continue;
            }
            if used + 1 > w {
                newrow(&mut rows, &mut cur, &mut used);
            } else {
                cur.push(c);
                used += 1;
            }
            i += 1;
            continue;
        }
        let wide = cw(c.0) > 1;
        let mut j = i + 1;
        if !wide {
            while cells.get(j).is_some_and(|d| d.0 != ' ' && cw(d.0) <= 1) {
                j += 1;
            }
        }
        let word = cells.get(i..j).unwrap_or_default();
        let ww: usize = word.iter().map(|d| cw(d.0)).sum();
        if used + ww > w && used > hang {
            newrow(&mut rows, &mut cur, &mut used);
        }
        for &d in word {
            if used + cw(d.0) > w && used > hang {
                newrow(&mut rows, &mut cur, &mut used);
            }
            cur.push(d);
            used += cw(d.0);
        }
        i = j;
    }
    rows.push(cur);
    rows
}

/// Bytes of `text` made of closed blocks: up to a blank line, a heading, a rule, or the end of a
/// closed code fence. Only whole lines count; the rest is still being written.
pub fn closed(text: &str) -> usize {
    let (mut pos, mut safe, mut fence): (usize, usize, Option<&str>) = (0, 0, None);
    for line in text.split_inclusive('\n') {
        let start = pos;
        pos += line.len();
        if !line.ends_with('\n') {
            break;
        }
        let t = line.trim();
        match fence {
            Some(f) => {
                if t.starts_with(f)
                    && t.trim_start_matches(f.chars().next().unwrap_or('`'))
                        .is_empty()
                {
                    fence = None;
                    safe = pos;
                }
            }
            None => {
                if let Some(f) = fence_mark(t) {
                    fence = Some(f);
                    safe = start; // the paragraph before a fence is closed by it
                } else if t.is_empty() || t.starts_with('#') || is_rule(t) {
                    safe = pos;
                }
            }
        }
    }
    safe
}

fn fence_mark(t: &str) -> Option<&'static str> {
    if t.starts_with("```") {
        Some("```")
    } else if t.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn is_rule(t: &str) -> bool {
    t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*'))
}

/// Renders Markdown into logical lines. A chunk always starts outside a code fence (`closed`
/// commits only at block ends), so chunks render independently.
pub fn render(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    let body = text.strip_suffix('\n').unwrap_or(text);
    if body.is_empty() && text.is_empty() {
        return out;
    }
    for raw in body.split('\n') {
        let t = raw.trim();
        if let Some(f) = fence {
            if t.starts_with(f)
                && t.trim_start_matches(f.chars().next().unwrap_or('`'))
                    .is_empty()
            {
                fence = None;
                out.push(Line::new().push(raw, ink(Ink::Dim)));
            } else {
                let mut l = Line::new().push(raw, ink(Ink::Text));
                l.hard = true;
                out.push(l);
            }
            continue;
        }
        if let Some(f) = fence_mark(t) {
            fence = Some(f);
            out.push(Line::new().push(raw, ink(Ink::Dim)));
            continue;
        }
        let lead = raw.len() - raw.trim_start().len();
        let indent = " ".repeat(lead);
        if t.starts_with('#') {
            let h = t.trim_start_matches('#').trim_start();
            let mut l = Line::new();
            inline(&mut l, h, true);
            out.push(l);
        } else if is_rule(t) {
            out.push(Line::new().push(&"─".repeat(40), ink(Ink::Dim)));
        } else if let Some(q) = t.strip_prefix('>') {
            let mut l = Line::new().push(&format!("{indent}│ "), ink(Ink::Dim));
            l.hang = lead + 2;
            l.add(q.trim_start(), ink(Ink::Dim));
            out.push(l);
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|p| t.strip_prefix(p)) {
            let mut l = Line::new().push(&format!("{indent}• "), ink(Ink::Dim));
            l.hang = lead + 2;
            inline(&mut l, item, false);
            out.push(l);
        } else if let Some((num, rest)) = numbered(t) {
            let mut l = Line::new().push(&format!("{indent}{num} "), ink(Ink::Dim));
            l.hang = lead + num.len() + 1;
            inline(&mut l, rest, false);
            out.push(l);
        } else {
            let mut l = Line::new();
            l.add(&indent, Sty::default());
            inline(&mut l, t, false);
            out.push(l);
        }
    }
    out
}

fn numbered(t: &str) -> Option<(&str, &str)> {
    let digits = t.find(|c: char| !c.is_ascii_digit())?;
    let num = t.get(..=digits)?;
    if digits == 0 || !(num.ends_with('.') || num.ends_with(')')) {
        return None;
    }
    let rest = t.get(digits + 1..)?.strip_prefix(' ')?;
    Some((num, rest))
}

/// `**bold**` and `` `code` `` (code keeps its backticks and protects what is inside).
fn inline(l: &mut Line, s: &str, bold: bool) {
    let base = Sty {
        bold,
        ..Sty::default()
    };
    let (mut strong, mut code) = (false, false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '`' {
            code = !code;
            l.cells.push((c, ink(Ink::Dim)));
        } else if !code && c == '*' && it.peek() == Some(&'*') {
            it.next();
            strong = !strong;
        } else {
            let st = Sty {
                bold: base.bold || (strong && !code),
                ..base
            };
            l.cells.push((c, st));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn rows(s: &str, w: usize) -> Vec<String> {
        wrap(&Line::new().push(s, Sty::default()), w)
            .iter()
            .map(|r| r.iter().map(|c| c.0).collect())
            .collect()
    }

    #[test]
    fn wraps_at_words_and_cjk_and_cuts_long_words() {
        assert_eq!(rows("hello big world", 9), ["hello big", "world"]);
        assert_eq!(rows("日本語の文章です", 6), ["日本語", "の文章", "です"]);
        assert_eq!(rows("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(rows("", 4), [""]);
        assert_eq!(rows("a 日本", 4), ["a 日", "本"]);
        let mut l = Line::new().push("• one two three", Sty::default());
        l.hang = 2;
        let r: Vec<String> = wrap(&l, 9)
            .iter()
            .map(|r| r.iter().map(|c| c.0).collect())
            .collect();
        assert_eq!(r, ["• one two", "  three"]);
    }

    #[test]
    fn closed_blocks_end_at_blank_lines_and_fences() {
        assert_eq!(closed("para one\nstill"), 0);
        assert_eq!(closed("para\n\nnext"), 6);
        assert_eq!(closed("# Title\nbody"), 8);
        let f = "intro\n```rs\nlet x;\n\nmore\n";
        assert_eq!(closed(f), 6, "a blank inside a fence does not close it");
        let g = "```\na\n```\nafter";
        assert_eq!(closed(g), 10);
    }

    #[test]
    fn renders_lists_headings_code_and_bold() {
        let ls = render("# Head\n- item **b**\n1. one\n```\n*x*\n```\n");
        let t: Vec<String> = ls.iter().map(Line::text).collect();
        assert_eq!(t, ["Head", "• item b", "1. one", "```", "*x*", "```"]);
        assert!(ls[0].cells.iter().all(|c| c.1.bold));
        assert!(ls[1].cells.iter().any(|c| c.0 == 'b' && c.1.bold));
        assert!(ls[4].hard);
        assert!(render("").is_empty());
        assert_eq!(render("\n").len(), 1, "a blank line stays");
    }
}
