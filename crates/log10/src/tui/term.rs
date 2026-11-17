//! The one owner of the terminal: raw mode, bracketed paste, cursor, and the alternate screen
//! while the pager is open. The conversation itself stays on the main screen, in the terminal's
//! scrollback. A single `restore` undoes all of it; it runs from `Drop`, from the panic hook, and
//! (through `Signals` ending the loop) on every termination signal. SIGKILL cannot be caught.

use crossterm::cursor::Show;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use std::io::{self, stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static KEYS: AtomicBool = AtomicBool::new(false);
static ALT: AtomicBool = AtomicBool::new(false);

fn restore() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut o = stdout();
    if KEYS.swap(false, Ordering::SeqCst) {
        crossterm::execute!(o, crossterm::event::PopKeyboardEnhancementFlags).ok();
    }
    if ALT.swap(false, Ordering::SeqCst) {
        crossterm::execute!(o, LeaveAlternateScreen).ok();
    }
    crossterm::execute!(o, Show, DisableBracketedPaste).ok();
    disable_raw_mode().ok();
}

pub struct Guard;

impl Guard {
    pub fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        let guard = Self;
        crossterm::execute!(stdout(), EnableBracketedPaste)?;
        // Shift+Enter is only distinguishable from Enter with the kitty keyboard protocol;
        // elsewhere Alt+Enter and Ctrl+J make newlines. The probe runs once, before input starts.
        #[cfg(unix)]
        if crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false) {
            use crossterm::event::{KeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
            let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
            if crossterm::execute!(stdout(), PushKeyboardEnhancementFlags(flags)).is_ok() {
                KEYS.store(true, Ordering::SeqCst);
            }
        }
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            prev(info);
        }));
        Ok(guard)
    }

    /// The pager's screen; the main screen and its scrollback are untouched underneath.
    pub fn alternate(&self, on: bool) -> io::Result<()> {
        ALT.store(on, Ordering::SeqCst);
        if on {
            crossterm::execute!(stdout(), EnterAlternateScreen)
        } else {
            crossterm::execute!(stdout(), LeaveAlternateScreen)
        }
    }

    /// Hands the terminal to another program (the external editor) and takes it back.
    pub fn lend(&self, on: bool) -> io::Result<()> {
        if on {
            crossterm::execute!(stdout(), DisableBracketedPaste, Show)?;
            disable_raw_mode()
        } else {
            enable_raw_mode()?;
            crossterm::execute!(stdout(), EnableBracketedPaste)
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sig {
    /// SIGINT / Ctrl-Break from outside (a Ctrl-C key press arrives as a key event in raw mode).
    Interrupt,
    /// SIGTERM, SIGHUP, SIGQUIT; console close, logoff, shutdown.
    Terminate,
}

#[cfg(unix)]
pub struct Signals([tokio::signal::unix::Signal; 4]);

#[cfg(unix)]
impl Signals {
    pub fn new() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        let kinds = [
            SignalKind::interrupt(),
            SignalKind::terminate(),
            SignalKind::hangup(),
            SignalKind::quit(),
        ];
        Ok(Self([
            signal(kinds[0])?,
            signal(kinds[1])?,
            signal(kinds[2])?,
            signal(kinds[3])?,
        ]))
    }

    pub async fn next(&mut self) -> Sig {
        let [int, term, hup, quit] = &mut self.0;
        tokio::select! {
            _ = int.recv() => Sig::Interrupt,
            _ = term.recv() => Sig::Terminate,
            _ = hup.recv() => Sig::Terminate,
            _ = quit.recv() => Sig::Terminate,
        }
    }
}

#[cfg(windows)]
pub struct Signals {
    c: tokio::signal::windows::CtrlC,
    brk: tokio::signal::windows::CtrlBreak,
    close: tokio::signal::windows::CtrlClose,
    off: tokio::signal::windows::CtrlLogoff,
    down: tokio::signal::windows::CtrlShutdown,
}

#[cfg(windows)]
impl Signals {
    pub fn new() -> io::Result<Self> {
        use tokio::signal::windows as w;
        Ok(Self {
            c: w::ctrl_c()?,
            brk: w::ctrl_break()?,
            close: w::ctrl_close()?,
            off: w::ctrl_logoff()?,
            down: w::ctrl_shutdown()?,
        })
    }

    pub async fn next(&mut self) -> Sig {
        tokio::select! {
            _ = self.c.recv() => Sig::Interrupt,
            _ = self.brk.recv() => Sig::Interrupt,
            _ = self.close.recv() => Sig::Terminate,
            _ = self.off.recv() => Sig::Terminate,
            _ = self.down.recv() => Sig::Terminate,
        }
    }
}

/// A one-shot deadline armed only while there is something to wait for. It never repeats, so an
/// idle program has no timer at all. Arming twice keeps the first deadline: a stream of
/// events is drawn at most once per `gap`.
pub struct Timer {
    due: Option<Instant>,
    gap: Duration,
}

impl Timer {
    pub fn new(gap: Duration) -> Self {
        Self { due: None, gap }
    }

    pub fn arm(&mut self, now: Instant) {
        self.due.get_or_insert(now + self.gap);
    }

    pub fn clear(&mut self) {
        self.due = None;
    }

    pub fn due(&self) -> Option<Instant> {
        self.due
    }
}

/// Resolves at `due`; never resolves when there is no deadline.
pub async fn until(due: Option<Instant>) {
    match due {
        Some(d) => tokio::time::sleep_until(d.into()).await,
        None => std::future::pending().await,
    }
}

/// Removes terminal control sequences (CSI, OSC and other ESC forms), C0/C1 controls and bidi
/// overrides from model or tool text. Newline stays, tab becomes four spaces; emoji and ZWJ stay.
pub fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' | '\u{9b}' | '\u{9d}' => {
                let osc = c == '\u{9d}' || (c == '\u{1b}' && it.peek() == Some(&']'));
                let csi = c == '\u{9b}' || (c == '\u{1b}' && it.peek() == Some(&'['));
                if c == '\u{1b}' {
                    it.next(); // the byte after ESC: `[`, `]`, or a two-byte sequence's end
                }
                if csi {
                    // Parameters 0x30-0x3F, intermediates 0x20-0x2F, then one final byte.
                    while it.next_if(|n| ('\u{20}'..='\u{3f}').contains(n)).is_some() {}
                    it.next_if(|n| ('\u{40}'..='\u{7e}').contains(n));
                } else if osc {
                    // Ends at BEL or ST (ESC \).
                    while let Some(n) = it.next() {
                        if n == '\u{7}' || n == '\u{9c}' {
                            break;
                        }
                        if n == '\u{1b}' {
                            it.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
            }
            '\t' => out.push_str("    "),
            '\n' => out.push('\n'),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_sequences_and_controls_but_keeps_emoji() {
        let cases = [
            ("a\u{1b}[31mred\u{1b}[0m b", "ared b"),
            ("x\u{1b}]0;title\u{7}y", "xy"),
            (
                "x\u{1b}]8;;http://e\u{1b}\\link\u{1b}]8;;\u{1b}\\y",
                "xlinky",
            ),
            ("a\u{1b}[2J\u{1b}[Hb", "ab"),
            ("a\rb\u{8}c\u{0}d", "abcd"),
            ("a\u{9b}31mb", "ab"),
            ("tab\there\nnext", "tab    here\nnext"),
            ("a\u{202e}b", "ab"),
            ("end\u{1b}", "end"),
            ("👨‍👩‍👧 ok 日本語", "👨‍👩‍👧 ok 日本語"),
        ];
        for (input, want) in cases {
            assert_eq!(sanitize(input), want, "{input:?}");
        }
    }

    #[test]
    fn timer_arms_once_and_clears() {
        let t0 = Instant::now();
        let mut t = Timer::new(Duration::from_millis(33));
        assert_eq!(t.due(), None);
        t.arm(t0);
        t.arm(t0 + Duration::from_millis(20));
        assert_eq!(t.due(), Some(t0 + Duration::from_millis(33)));
        t.clear();
        assert_eq!(t.due(), None);
        t.arm(t0 + Duration::from_millis(50));
        assert_eq!(t.due(), Some(t0 + Duration::from_millis(83)));
    }
}
