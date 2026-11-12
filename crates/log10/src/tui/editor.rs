//! The input editor: a pure state machine over chars, no terminal and no I/O.

/// Most bytes the buffer holds; typing and paste are cut here (bounded input).
pub const CAP: usize = 64 * 1024;
const HIST: usize = 100;

#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    New,
    Cancel,
    Quit,
    Text(String),
}

/// Only a line that is exactly a known command is a command. `//x` sends the text `/x`; every
/// other line (`/usr/bin` paths, unknown `/x`) is text as typed.
pub fn parse(line: &str) -> Input {
    match line.trim() {
        "/new" => Input::New,
        "/cancel" => Input::Cancel,
        "/quit" => Input::Quit,
        _ => Input::Text(match line.trim_end().strip_prefix("//") {
            Some(rest) => format!("/{rest}"),
            None => line.trim_end().to_owned(),
        }),
    }
}

#[derive(Default)]
pub struct Editor {
    buf: Vec<char>,
    cur: usize,
    hist: Vec<String>,
    at: Option<usize>,
    stash: String,
    /// Bumped by every change to the text, so callers can tell an edit from a cursor move.
    pub rev: u64,
}

impl Editor {
    pub fn text(&self) -> String {
        self.buf.iter().collect()
    }

    pub fn before_cursor(&self) -> String {
        self.buf.iter().take(self.cur).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn set(&mut self, s: &str) {
        self.buf = s.chars().take(CAP).collect();
        self.cur = self.buf.len();
        self.rev += 1;
    }

    /// Returns the text, remembers it for Up, and clears the buffer.
    pub fn take(&mut self) -> String {
        let t = self.text();
        if !t.trim().is_empty() && self.hist.last() != Some(&t) {
            self.hist.push(t.clone());
            if self.hist.len() > HIST {
                self.hist.remove(0);
            }
        }
        self.buf.clear();
        self.cur = 0;
        self.at = None;
        self.rev += 1;
        t
    }

    /// Inserts at the cursor; false when the byte cap cut the text short. Control characters
    /// other than newline are dropped.
    pub fn insert(&mut self, s: &str) -> bool {
        let mut room = CAP.saturating_sub(self.buf.iter().map(|c| c.len_utf8()).sum());
        let mut add = Vec::new();
        for c in s.chars().filter(|c| !c.is_control() || *c == '\n') {
            if c.len_utf8() > room {
                break;
            }
            room -= c.len_utf8();
            add.push(c);
        }
        let n = add.len();
        self.buf.splice(self.cur..self.cur, add);
        self.cur += n;
        self.rev += 1;
        s.chars().filter(|c| !c.is_control() || *c == '\n').count() == n
    }

    pub fn backspace(&mut self) {
        if self.cur > 0 {
            self.cur -= 1;
            self.buf.remove(self.cur);
            self.rev += 1;
        }
    }

    pub fn delete(&mut self) {
        if self.cur < self.buf.len() {
            self.buf.remove(self.cur);
            self.rev += 1;
        }
    }

    pub fn left(&mut self) {
        self.cur = self.cur.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cur = (self.cur + 1).min(self.buf.len());
    }

    pub fn home(&mut self) {
        self.cur = self.line_start(self.cur);
    }

    pub fn end(&mut self) {
        self.cur = self.line_end(self.cur);
    }

    fn ws(&self, i: usize) -> bool {
        self.buf.get(i).is_some_and(|c| c.is_whitespace())
    }

    pub fn word_left(&mut self) {
        while self.cur > 0 && self.ws(self.cur - 1) {
            self.cur -= 1;
        }
        while self.cur > 0 && !self.ws(self.cur - 1) {
            self.cur -= 1;
        }
    }

    pub fn word_right(&mut self) {
        while self.cur < self.buf.len() && self.ws(self.cur) {
            self.cur += 1;
        }
        while self.cur < self.buf.len() && !self.ws(self.cur) {
            self.cur += 1;
        }
    }

    fn line_start(&self, i: usize) -> usize {
        let before = self.buf.get(..i).unwrap_or_default();
        before.iter().rposition(|&c| c == '\n').map_or(0, |p| p + 1)
    }

    fn line_end(&self, i: usize) -> usize {
        let after = self.buf.get(i..).unwrap_or_default();
        after
            .iter()
            .position(|&c| c == '\n')
            .map_or(self.buf.len(), |p| i + p)
    }

    /// Up inside a multi-line buffer moves a line; on the first line it walks the history.
    pub fn up(&mut self) {
        let s = self.line_start(self.cur);
        if s == 0 {
            return self.recall(true);
        }
        let ps = self.line_start(s - 1);
        self.cur = ps + (self.cur - s).min(s - 1 - ps);
    }

    pub fn down(&mut self) {
        let e = self.line_end(self.cur);
        if e >= self.buf.len() {
            return self.recall(false);
        }
        let col = self.cur - self.line_start(self.cur);
        self.cur = e + 1 + col.min(self.line_end(e + 1) - (e + 1));
    }

    fn recall(&mut self, older: bool) {
        let next = match (self.at, older) {
            (None, true) => self.hist.len().checked_sub(1),
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) if i + 1 < self.hist.len() => Some(i + 1),
            (Some(_), false) => None,
            (None, false) => return,
        };
        if self.at.is_none() {
            self.stash = self.text();
        }
        let Some(i) = next else {
            if self.at.take().is_some() {
                let s = std::mem::take(&mut self.stash);
                self.set(&s);
            }
            return;
        };
        self.at = Some(i);
        let t = self.hist.get(i).cloned().unwrap_or_default();
        self.set(&t);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn ed(s: &str) -> Editor {
        let mut e = Editor::default();
        e.set(s);
        e
    }

    #[test]
    fn insert_move_and_delete() {
        let mut e = ed("héllo");
        e.left();
        e.left();
        e.insert("X");
        assert_eq!(e.text(), "hélXlo");
        e.backspace();
        e.delete();
        assert_eq!(e.text(), "hélo");
        e.home();
        e.delete();
        assert_eq!(e.text(), "élo");
        e.end();
        e.backspace();
        assert_eq!(e.text(), "él");
        e.backspace();
        e.backspace();
        e.backspace();
        assert!(e.is_empty());
        e.insert("a\u{1b}b\tc");
        assert_eq!(e.text(), "abc", "control characters are dropped");
    }

    #[test]
    fn word_jump() {
        let mut e = ed("one  two three");
        e.word_left();
        assert_eq!(e.before_cursor(), "one  two ");
        e.word_left();
        e.word_left();
        assert_eq!(e.before_cursor(), "");
        e.word_right();
        assert_eq!(e.before_cursor(), "one");
        e.word_right();
        assert_eq!(e.before_cursor(), "one  two");
    }

    #[test]
    fn lines_move_with_the_column() {
        let mut e = ed("abcd\nxy\nlonger");
        e.up();
        assert_eq!(e.before_cursor(), "abcd\nxy");
        e.up();
        assert_eq!(e.before_cursor(), "ab");
        e.down();
        e.down();
        assert_eq!(e.before_cursor(), "abcd\nxy\nlo");
        e.home();
        assert_eq!(e.before_cursor(), "abcd\nxy\n");
        e.end();
        assert_eq!(e.before_cursor(), "abcd\nxy\nlonger");
    }

    #[test]
    fn history_walks_and_restores_the_draft() {
        let mut e = Editor::default();
        for s in ["first", "second"] {
            e.insert(s);
            e.take();
        }
        e.insert("draft");
        e.up();
        assert_eq!(e.text(), "second");
        e.up();
        e.up();
        assert_eq!(e.text(), "first");
        e.down();
        assert_eq!(e.text(), "second");
        e.down();
        assert_eq!(e.text(), "draft");
        e.down();
        assert_eq!(e.text(), "draft");
    }

    #[test]
    fn paste_is_capped_in_bytes() {
        let mut e = Editor::default();
        let big = "あ".repeat(CAP);
        assert!(!e.insert(&big));
        assert_eq!(e.text().len(), CAP - 1, "whole chars only");
        assert!(!e.insert("あ"), "no room for another");
        assert!(ed("ok").insert("\n"));
    }

    #[test]
    fn only_known_commands_are_commands() {
        let text = |s: &str| Input::Text(s.into());
        assert_eq!(parse("/new"), Input::New);
        assert_eq!(parse("  /cancel "), Input::Cancel);
        assert_eq!(parse("/quit"), Input::Quit);
        assert_eq!(parse("//new"), text("/new"));
        assert_eq!(parse("//x"), text("/x"));
        assert_eq!(parse("/usr/bin/env"), text("/usr/bin/env"));
        assert_eq!(parse("look at /new"), text("look at /new"));
        assert_eq!(parse("/new now"), text("/new now"));
        assert_eq!(parse("/nope"), text("/nope"));
    }
}
