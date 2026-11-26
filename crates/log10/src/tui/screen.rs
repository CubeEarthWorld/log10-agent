//! Writes to the terminal. Committed lines are printed once, above the live region, and scroll
//! into the terminal's own scrollback; only the live region is ever rewritten. Where the
//! terminal cannot rewrite (redirected output, a console without VT), only committed lines are
//! appended, as plain text.

use super::md::{Cell, Ink, Line, Sty, cw, layout};
use super::view::Live;
use crossterm::style::{Attribute, Color, Print, SetAttribute, SetForegroundColor};
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use crossterm::{cursor, queue};
use serde_json::Value;
use std::io::{self, Write};
use std::path::Path;

/// The five inks as terminal colours; `None` is the terminal's default foreground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette([Option<Color>; 5]);

impl Default for Palette {
    fn default() -> Self {
        Self([
            None,
            Some(Color::DarkGrey),
            Some(Color::AnsiValue(208)),
            Some(Color::Red),
            Some(Color::Blue),
        ])
    }
}

impl Palette {
    /// `home/colors.json`: `{"text": "default", "dim": 8, "orange": 208, "red": 9, "blue": 12}`;
    /// a number is an ANSI 256-colour index. Missing or bad entries keep the default.
    pub fn load(home: &Path) -> Self {
        let mut p = Self::default();
        let Some(v) = std::fs::read(home.join("colors.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return p;
        };
        let names = ["text", "dim", "orange", "red", "blue"];
        for (slot, name) in p.0.iter_mut().zip(names) {
            match v.get(name) {
                Some(Value::String(s)) if s == "default" => *slot = None,
                Some(n) => {
                    if let Some(i) = n.as_u64().and_then(|i| u8::try_from(i).ok()) {
                        *slot = Some(Color::AnsiValue(i));
                    }
                }
                None => {}
            }
        }
        p
    }

    fn color(&self, i: Ink) -> Option<Color> {
        let k = match i {
            Ink::Text => 0,
            Ink::Dim => 1,
            Ink::Orange => 2,
            Ink::Red => 3,
            Ink::Blue => 4,
        };
        self.0.get(k).copied().flatten()
    }
}

fn row(o: &mut impl Write, cells: &[Cell], pal: &Palette) -> io::Result<()> {
    let mut i = 0;
    let mut run = String::new();
    while let Some(&(_, st)) = cells.get(i) {
        run.clear();
        let tail = cells.get(i..).unwrap_or_default();
        let mut count = 0;
        for c in tail {
            if c.1 != st {
                break;
            }
            run.push(c.0);
            count += 1;
        }
        i += count;
        if st != Sty::default() {
            if let Some(c) = pal.color(st.ink) {
                queue!(o, SetForegroundColor(c))?;
            }
            if st.bold {
                queue!(o, SetAttribute(Attribute::Bold))?;
            }
            if st.blink {
                queue!(o, SetAttribute(Attribute::SlowBlink))?;
            }
        }
        queue!(o, Print(&run))?;
        if st != Sty::default() {
            queue!(o, SetAttribute(Attribute::Reset))?;
        }
    }
    Ok(())
}

fn width(cells: &[Cell]) -> usize {
    cells.iter().map(|c| cw(c.0)).sum()
}

pub struct Screen {
    pub inline: bool,
    pal: Palette,
    /// Widths of the live rows last drawn, and where the cursor was left among them.
    drawn: Vec<usize>,
    cursor: (usize, usize),
}

impl Screen {
    pub fn new(inline: bool, pal: Palette) -> Self {
        Self {
            inline,
            pal,
            drawn: Vec::new(),
            cursor: (0, 0),
        }
    }

    /// After a resize. The live region was drawn as hard rows; a terminal that reflows splits
    /// each row wider than `w` into several, so the cursor's distance from the region's top grows.
    // shortcut: assumes the terminal reflows (Windows Terminal, VTE, kitty, alacritty do); on one
    // that cuts instead (xterm), a narrowing resize may leave rows of the old region behind.
    pub fn resized(&mut self, w: usize) {
        let w = w.max(1);
        let (crow, ccol) = self.cursor;
        let above: usize = self
            .drawn
            .iter()
            .take(crow)
            .map(|&x| x.max(1).div_ceil(w))
            .sum();
        self.cursor = (above + ccol / w, ccol % w);
    }

    /// Prints `commit` into the scrollback and redraws the live region below it.
    pub fn draw(
        &mut self,
        o: &mut impl Write,
        commit: &[Line],
        live: Option<&Live>,
        w: usize,
    ) -> io::Result<()> {
        if !self.inline {
            for l in commit {
                // Plain lines: the right part follows the text instead of padding to the edge.
                let mut l = l.clone();
                if l.cut && !l.right.is_empty() {
                    l.add("  ", Sty::default());
                    l.cells.append(&mut l.right);
                    l.cut = false;
                }
                for r in layout(&l, w) {
                    let s: String = r.iter().map(|c| c.0).collect();
                    writeln!(o, "{}", s.trim_end())?;
                }
            }
            return o.flush();
        }
        queue!(
            o,
            BeginSynchronizedUpdate,
            cursor::Hide,
            cursor::MoveToColumn(0)
        )?;
        if let Ok(up) = u16::try_from(self.cursor.0)
            && up > 0
        {
            queue!(o, cursor::MoveUp(up))?;
        }
        queue!(o, Clear(ClearType::FromCursorDown))?;
        for l in commit {
            for r in layout(l, w) {
                row(o, &r, &self.pal)?;
                queue!(o, Print("\r\n"))?;
            }
        }
        self.drawn.clear();
        self.cursor = (0, 0);
        if let Some(live) = live {
            let n = live.rows.len();
            for (i, r) in live.rows.iter().enumerate() {
                row(o, r, &self.pal)?;
                if i + 1 < n {
                    queue!(o, Print("\r\n"))?;
                }
                self.drawn.push(width(r));
            }
            let (crow, ccol) = live.cursor;
            let up = n.saturating_sub(1).saturating_sub(crow);
            if let Ok(up) = u16::try_from(up)
                && up > 0
            {
                queue!(o, cursor::MoveUp(up))?;
            }
            let col = u16::try_from(ccol).unwrap_or(0);
            queue!(o, cursor::MoveToColumn(col), cursor::Show)?;
            self.cursor = (crow.min(n.saturating_sub(1)), ccol);
        }
        queue!(o, EndSynchronizedUpdate)?;
        o.flush()
    }
}

/// Pre-wraps `text` into display rows at width `w` so scrolling only slices.
pub fn wrap_page(text: &str, w: usize) -> Vec<Vec<Cell>> {
    text.split('\n')
        .flat_map(|l| {
            let mut line = Line::new().push(l, Sty::default());
            line.hard = true;
            layout(&line, w)
        })
        .collect()
}

/// Slices `rows[top..top+h-1]` of pre-wrapped `all` and appends the key footer.
pub fn page_from(all: &[Vec<Cell>], h: usize, top: usize) -> (Vec<Vec<Cell>>, usize) {
    let body = h.saturating_sub(1).max(1);
    let max_top = all.len().saturating_sub(body);
    let top = top.min(max_top);
    let mut rows: Vec<Vec<Cell>> = all.iter().skip(top).take(body).cloned().collect();
    let keys = format!(
        "↑↓ PgUp PgDn Home End · q か Esc で閉じる   {}/{}",
        top + 1,
        max_top + 1
    );
    rows.push(
        keys.chars()
            .map(|c| (c, super::md::ink(Ink::Dim)))
            .collect(),
    );
    (rows, top)
}

pub fn draw_page(o: &mut impl Write, rows: &[Vec<Cell>], pal: &Palette) -> io::Result<()> {
    queue!(
        o,
        BeginSynchronizedUpdate,
        cursor::Hide,
        cursor::MoveTo(0, 0),
        Clear(ClearType::All)
    )?;
    for (y, r) in (0u16..).zip(rows) {
        queue!(o, cursor::MoveTo(0, y))?;
        row(o, r, pal)?;
    }
    queue!(o, EndSynchronizedUpdate)?;
    o.flush()
}

pub fn palette_of(s: &Screen) -> Palette {
    s.pal
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::tui::md::ink;

    fn live(rows: &[&str], cursor: (usize, usize)) -> Live {
        Live {
            rows: rows
                .iter()
                .map(|r| r.chars().map(|c| (c, Sty::default())).collect())
                .collect(),
            cursor,
        }
    }

    #[test]
    fn redraw_rewrites_only_the_live_region_and_commits_above_it() {
        let mut s = Screen::new(true, Palette::default());
        let mut o = Vec::new();
        s.draw(&mut o, &[], Some(&live(&["› hi", "status"], (0, 4))), 20)
            .unwrap();
        let first = String::from_utf8(o.clone()).unwrap();
        assert!(!first.contains("\u{1b}[2J"), "never clears the screen");
        o.clear();
        let said = Line::new().push("hello", ink(Ink::Text));
        s.draw(&mut o, &[said], Some(&live(&["› ", "status"], (0, 2))), 20)
            .unwrap();
        let t = String::from_utf8(o).unwrap();
        // Back to the region's top (the cursor was on its first row), clear down, commit, redraw.
        assert!(
            t.contains("\u{1b}[J") && t.contains("hello\r\n› \r\nstatus"),
            "{t:?}"
        );
        assert!(
            !t.contains("\u{1b}[1A\u{1b}[J"),
            "cursor row 0: no move up first"
        );
    }

    #[test]
    fn append_mode_prints_plain_committed_text_only() {
        let mut s = Screen::new(false, Palette::default());
        let mut o = Vec::new();
        let l = Line::new().push("plain ", ink(Ink::Red));
        s.draw(&mut o, &[l], Some(&live(&["x"], (0, 0))), 20)
            .unwrap();
        assert_eq!(String::from_utf8(o).unwrap(), "plain\n");
    }

    #[test]
    fn a_narrowing_resize_counts_reflowed_rows() {
        let mut s = Screen::new(true, Palette::default());
        let mut o = Vec::new();
        let l = live(&["0123456789", "abc", "› x"], (2, 3));
        s.draw(&mut o, &[], Some(&l), 20).unwrap();
        s.resized(5);
        assert_eq!(s.cursor, (3, 3), "10 columns take 2 rows at width 5");
    }

    #[test]
    fn colours_are_remappable() {
        let d = std::env::temp_dir().join(format!("log10-colors-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("colors.json"),
            r#"{"blue": 33, "text": "default", "red": "x"}"#,
        )
        .unwrap();
        let p = Palette::load(&d);
        assert_eq!(p.color(Ink::Blue), Some(Color::AnsiValue(33)));
        assert_eq!(
            p.color(Ink::Red),
            Some(Color::Red),
            "a bad value keeps the default"
        );
        assert_eq!(p.color(Ink::Text), None);
        std::fs::remove_dir_all(&d).ok();
    }
}
