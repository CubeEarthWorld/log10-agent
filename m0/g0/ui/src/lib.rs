//! G0 shared part: the messages between Host and screen, the fake stream, the look, and the screen
//! itself (feature `view`). Both variants render exactly this code.
use serde::{Deserialize, Serialize};

#[cfg(feature = "view")]
mod view;
#[cfg(feature = "view")]
pub use view::Screen;

/// The current GUI's look, unchanged, plus the few G0 rules.
pub const CSS: &str = concat!(
    include_str!("../../../../crates/log10-ui/web/tokens.css"),
    include_str!("../../../../crates/log10-ui/web/components.css"),
    include_str!("../../../../crates/log10-ui/web/screens/session.css"),
    include_str!("g0.css"),
);
/// Defines `g0paint(cb)` and `g0bench(cb)`; the same file runs in both variants.
pub const HARNESS: &str = include_str!("harness.js");
pub const ROWS: usize = 1000;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub id: u32,
    pub text: String,
}

/// Host -> screen.
#[derive(Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum Down {
    Init { bench: bool },
    Rows { rows: Vec<Row> },
}

/// Screen -> Host.
#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t")]
pub enum Up {
    Ready,
    Loaded,
    Send { text: String },
    Decide { choice: String },
}

/// Ids are dense, so an id equal to the length is an append.
pub fn apply(rows: &mut Vec<Row>, new: Vec<Row>) {
    for r in new {
        match rows.get_mut(r.id as usize) {
            Some(slot) => *slot = r,
            None => rows.push(r),
        }
    }
}

/// A Host stand-in: a snapshot of 1,000 rows, then one row per tick (20 ticks/s = 20 rows/s),
/// mostly updates with an append every 5th tick.
pub struct Fake {
    len: u32,
    seq: u32,
    rng: u64,
}

impl Default for Fake {
    fn default() -> Self {
        Self { len: 0, seq: 0, rng: 0x9E37_79B9_7F4A_7C15 }
    }
}

impl Fake {
    pub const TICK_MS: u64 = 50;

    pub fn snapshot(&mut self) -> Vec<Row> {
        self.len = ROWS as u32;
        (0..self.len).map(|id| row(id, 0)).collect()
    }

    pub fn tick(&mut self) -> Vec<Row> {
        self.seq += 1;
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let id = if self.seq % 5 == 0 {
            self.len += 1;
            self.len - 1
        } else {
            (self.rng % u64::from(self.len.max(1))) as u32
        };
        vec![row(id, self.seq)]
    }
}

fn row(id: u32, seq: u32) -> Row {
    Row { id, text: format!("#{id:04}  tool  read_file crates/log10-host/src/actor.rs  更新 {seq}  ok") }
}

pub const COMMANDS: &[&str] =
    &["clear", "compact", "cost", "diff", "exit", "help", "init", "mode", "model", "resume", "review", "status"];

/// The word being typed (after the last whitespace).
pub fn last_token(t: &str) -> &str {
    t.rsplit(char::is_whitespace).next().unwrap_or("")
}

/// Splits text into runs; `true` marks a recognised `/name` word.
pub fn spans(t: &str) -> Vec<(bool, &str)> {
    // (is command, start, end); plain runs are merged so a line is a few spans, not one per word.
    let mut runs: Vec<(bool, usize, usize)> = Vec::new();
    let mut push = |a: usize, b: usize| {
        let cmd = t[a..b].strip_prefix('/').is_some_and(|n| COMMANDS.contains(&n));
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
    runs.into_iter().map(|(c, a, b)| (c, &t[a..b])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_mark_known_commands_only() {
        let s = spans("/help me /nope  /model\nx");
        assert_eq!(s, vec![(true, "/help"), (false, " me /nope  "), (true, "/model"), (false, "\nx")]);
        assert_eq!(spans("").len(), 0);
        assert_eq!(spans("日本語 /diff"), vec![(false, "日本語 "), (true, "/diff")]);
        assert_eq!(last_token("a /mo"), "/mo");
    }

    #[test]
    fn fake_appends_and_updates_within_range() {
        let mut f = Fake::default();
        let mut rows = f.snapshot();
        for _ in 0..100 {
            let new = f.tick();
            assert!(new[0].id as usize <= rows.len());
            apply(&mut rows, new);
        }
        assert_eq!(rows.len(), ROWS + 20);
        assert!(rows.iter().enumerate().all(|(i, r)| r.id as usize == i));
    }
}
