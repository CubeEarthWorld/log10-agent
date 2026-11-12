//! TUI state: what the host told us and what the user typed. Pure: keys and events go in,
//! commands for the host come out in `out`. The loop in `mod.rs` owns all waiting.

use super::editor::{Editor, Input, parse};
use super::term::sanitize;
use crossterm::event::{Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use log10_proto::{
    Answer, AttentionItem, Change, Choice, Command, Envelope, Event, Mode, RequestId, Scope,
    SessionId, SessionInfo, State, Topic, TurnEnd,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const ITEMS_MAX: usize = 4000;
/// Streaming text kept for the live bubble; the finished entry replaces it anyway.
const PARTIAL_MAX: usize = 256 * 1024;

pub enum Item {
    User(String),
    Assistant(String),
    /// A tool call on one line; `status` is the result's outcome once it arrives.
    Call {
        id: String,
        text: String,
        status: Option<String>,
    },
    Note(String),
    Error(String),
}

/// How much of the screen is stale. `Text` (streaming) is coalesced to the frame timer;
/// `Full` (anything the user does or the host decides) is drawn at once.
#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Dirty {
    #[default]
    No,
    Text,
    Full,
}

impl Dirty {
    pub fn mark(&mut self, d: Self) {
        *self = (*self).max(d);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Req {
    New,
    Attention,
    Submit,
    Other,
}

pub struct App {
    pub items: Vec<Item>,
    pub partial: String,
    pub editor: Editor,
    pub session: Option<SessionId>,
    pub running: bool,
    pub cancelling: bool,
    pub model: String,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub attention: Vec<AttentionItem>,
    /// The mode new sessions start in; the status line and `/mode` read it.
    #[allow(dead_code, reason = "read by the TUI commands unit (U-T)")]
    pub mode: Mode,
    #[allow(dead_code, reason = "read by the TUI commands unit (U-T)")]
    pub session_title: String,
    /// The last `ListSessions` reply, for `/sessions`.
    #[allow(dead_code, reason = "read by the TUI commands unit (U-T)")]
    pub sessions: Vec<SessionInfo>,
    pub scroll: usize,
    pub dirty: Dirty,
    /// The text changed: arm the draft timer.
    pub edited: bool,
    /// Exit code once the user or a signal asked to leave.
    pub quit: Option<i32>,
    pub out: Vec<Envelope>,
    next_id: u64,
    reqs: HashMap<u64, Req>,
    workspace: String,
    home: Option<PathBuf>,
    /// The text of a `Submit` the host has not accepted yet; its draft file stays until then.
    inflight: Option<String>,
    warned: bool,
}

pub fn draft_load(home: &Path) -> Option<String> {
    std::fs::read_to_string(home.join("draft.txt"))
        .ok()
        .filter(|t| !t.is_empty())
}

/// Writes through a temp file so a crash never leaves half a draft; empty text removes it.
pub fn draft_save(home: &Path, text: &str) -> std::io::Result<()> {
    let file = home.join("draft.txt");
    if text.is_empty() {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let tmp = home.join("draft.txt.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &file)
}

fn summarize(name: &str, input: &Value) -> String {
    let keys = [
        "path",
        "file_path",
        "command",
        "cmd",
        "pattern",
        "query",
        "url",
    ];
    let arg = keys
        .iter()
        .find_map(|k| input.get(k).and_then(Value::as_str))
        .map_or_else(|| input.to_string(), str::to_owned);
    let line = sanitize(arg.lines().next().unwrap_or_default());
    format!("▸ {} {}", sanitize(name), line)
}

impl App {
    pub fn new(workspace: String, model: String, home: Option<PathBuf>) -> Self {
        let mut editor = Editor::default();
        if let Some(t) = home.as_deref().and_then(draft_load) {
            editor.set(&t);
        }
        Self {
            items: Vec::new(),
            partial: String::new(),
            editor,
            session: None,
            running: false,
            cancelling: false,
            model,
            tokens_in: 0,
            tokens_out: 0,
            attention: Vec::new(),
            mode: Mode::ReadOnly,
            session_title: String::new(),
            sessions: Vec::new(),
            scroll: 0,
            dirty: Dirty::Full,
            edited: false,
            quit: None,
            out: Vec::new(),
            next_id: 0,
            reqs: HashMap::new(),
            workspace,
            home,
            inflight: None,
            warned: false,
        }
    }

    fn send(&mut self, cmd: Command, req: Req) {
        self.next_id += 1;
        self.reqs.insert(self.next_id, req);
        self.out.push(Envelope {
            id: self.next_id,
            cmd,
        });
    }

    pub fn start(&mut self) {
        self.new_session();
        // The host may still answer `not_yet`; that reply is dropped silently.
        self.send(
            Command::Subscribe {
                topic: Topic::Attention,
                from: None,
            },
            Req::Attention,
        );
    }

    fn new_session(&mut self) {
        let workspace = self.workspace.clone();
        let builder = "coding".into();
        self.send(Command::NewSession { builder, workspace }, Req::New);
    }

    fn subscribe_session(&mut self) {
        if let Some(s) = self.session.clone() {
            let cmd = Command::Subscribe {
                topic: Topic::Session(s),
                from: None,
            };
            self.send(cmd, Req::Other);
        }
    }

    fn push(&mut self, item: Item) {
        self.items.push(item);
        if self.items.len() > ITEMS_MAX {
            self.items.drain(..ITEMS_MAX / 4);
        }
    }

    fn note(&mut self, s: &str) {
        self.push(Item::Note(sanitize(s)));
        self.dirty.mark(Dirty::Full);
    }

    fn fail(&mut self, s: &str) {
        self.push(Item::Error(sanitize(s)));
        self.dirty.mark(Dirty::Full);
    }

    /// Saves the draft unless a submit is waiting for its answer. A failure is shown once.
    pub fn flush_draft(&mut self) {
        let (Some(home), None) = (self.home.as_deref(), &self.inflight) else {
            return;
        };
        if let Err(e) = draft_save(home, &self.editor.text())
            && !std::mem::replace(&mut self.warned, true)
        {
            self.note(&format!("draft not saved: {e}"));
        }
    }

    // --- host events ---

    pub fn on_host(&mut self, ev: Event) {
        match ev {
            Event::Reply { id, result } => self.reply(id, result),
            Event::Snapshot { topic, state, .. } => match (topic, state) {
                (Topic::Session(s), State::Session(entries)) if self.is_mine(&s) => {
                    self.items.clear();
                    entries.iter().for_each(|e| self.entry(e));
                    self.dirty.mark(Dirty::Full);
                }
                (Topic::Attention, State::Attention(items)) => {
                    self.attention = items;
                    self.dirty.mark(Dirty::Full);
                }
                _ => {}
            },
            Event::Delta { topic, change, .. } => match (topic, change) {
                (Topic::Session(s), Change::Entry(v)) if self.is_mine(&s) => {
                    self.entry(&v);
                    self.dirty.mark(Dirty::Full);
                }
                (Topic::Attention, Change::Attention(item)) => {
                    match self
                        .attention
                        .iter_mut()
                        .find(|a| a.request == item.request)
                    {
                        Some(a) => *a = item,
                        None => self.attention.push(item),
                    }
                    self.dirty.mark(Dirty::Full);
                }
                (Topic::Attention, Change::Resolved(r)) => {
                    self.attention.retain(|a| a.request != r);
                    self.dirty.mark(Dirty::Full);
                }
                _ => {}
            },
            Event::Lagged {
                topic: Topic::Session(s),
            } if self.is_mine(&s) => self.subscribe_session(),
            Event::Lagged { .. } => {}
            Event::Partial { session, text } => {
                if self.is_mine(&session) && self.partial.len() < PARTIAL_MAX {
                    self.partial.push_str(&sanitize(&text));
                    self.dirty.mark(Dirty::Text);
                }
            }
            Event::TurnDone { session, outcome } => {
                if self.is_mine(&session) {
                    self.running = false;
                    self.cancelling = false;
                    self.partial.clear();
                    match outcome {
                        TurnEnd::Done => {}
                        TurnEnd::Cancelled => self.note("cancelled"),
                        TurnEnd::Failed { message } => self.fail(&format!("failed: {message}")),
                    }
                    self.dirty.mark(Dirty::Full);
                }
            }
        }
    }

    fn is_mine(&self, s: &SessionId) -> bool {
        self.session.as_ref() == Some(s)
    }

    fn reply(&mut self, id: u64, result: Result<Value, String>) {
        let req = self.reqs.remove(&id).unwrap_or(Req::Other);
        match (req, result) {
            (Req::Attention, _) | (Req::Other, Ok(_)) => {}
            (Req::New, Ok(v)) => {
                let s = v.get("session").and_then(Value::as_str).unwrap_or_default();
                if let Some(old) = self.session.replace(SessionId(s.into())) {
                    let cmd = Command::Unsubscribe {
                        topic: Topic::Session(old),
                    };
                    self.send(cmd, Req::Other);
                }
                self.items.clear();
                self.partial.clear();
                self.subscribe_session();
                self.dirty.mark(Dirty::Full);
            }
            (Req::Submit, Ok(_)) => {
                self.inflight = None;
                self.flush_draft();
            }
            (Req::Submit, Err(m)) => {
                self.running = false;
                if let Some(t) = self.inflight.take()
                    && self.editor.is_empty()
                {
                    self.editor.set(&t);
                }
                self.fail(&m);
            }
            (_, Err(m)) => self.fail(&m),
        }
        self.dirty.mark(Dirty::Full);
    }

    fn entry(&mut self, v: &Value) {
        let Some((kind, body)) = v.as_object().and_then(|o| o.iter().next()) else {
            return;
        };
        let text = body.get("text").and_then(Value::as_str).unwrap_or_default();
        match kind.as_str() {
            // The first User entry is the host's `<env>` facts, not something the user said.
            "user" if !text.starts_with("<env>") => self.push(Item::User(sanitize(text))),
            "summary" => self.push(Item::Note(format!("summary: {}", sanitize(text)))),
            "assistant" => {
                self.partial.clear();
                if !text.trim().is_empty() {
                    self.push(Item::Assistant(sanitize(text)));
                }
                let calls = body.get("calls").and_then(Value::as_array);
                for c in calls.into_iter().flatten() {
                    let get = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or_default();
                    let text = summarize(get("name"), c.get("input").unwrap_or(&Value::Null));
                    let id = get("id").to_owned();
                    self.push(Item::Call {
                        id,
                        text,
                        status: None,
                    });
                }
                let n = |k: &str| {
                    let u = body.get("usage");
                    u.and_then(|u| u.get(k))
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                };
                self.tokens_in = n("input") + n("cache_read") + n("cache_write");
                self.tokens_out += n("output");
                if let Some(m) = body
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                {
                    self.model = sanitize(m);
                }
            }
            "result" => {
                let call = body.get("call").and_then(Value::as_str).unwrap_or_default();
                let st = body.get("status").and_then(Value::as_str).unwrap_or("ok");
                for it in self.items.iter_mut().rev() {
                    if let Item::Call { id, status, .. } = it
                        && id == call
                    {
                        *status = Some(st.to_owned());
                        break;
                    }
                }
            }
            _ => {}
        }
    }

    // --- terminal events ---

    pub fn on_term(&mut self, ev: Term) {
        let rev = self.editor.rev;
        match ev {
            Term::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Term::Paste(s) => {
                let whole = self.editor.insert(&sanitize(&s));
                if !whole {
                    self.note("paste cut at 64 KiB");
                }
            }
            _ => {}
        }
        self.edited |= self.editor.rev != rev;
        self.dirty.mark(Dirty::Full);
    }

    /// First press while a turn runs cancels it; the next one, or any press when idle, quits.
    pub fn interrupt(&mut self) {
        if self.running && !self.cancelling {
            self.cancel();
            self.note("cancelling; Ctrl-C again quits");
        } else {
            self.quit = Some(130);
        }
    }

    fn cancel(&mut self) {
        if let (true, Some(session)) = (self.running, self.session.clone()) {
            self.cancelling = true;
            self.send(Command::Cancel { session }, Req::Other);
        }
    }

    fn key(&mut self, k: KeyEvent) {
        let m = k.modifiers;
        let (ctrl, alt, shift) = (
            m.contains(KeyModifiers::CONTROL),
            m.contains(KeyModifiers::ALT),
            m.contains(KeyModifiers::SHIFT),
        );
        let word = ctrl || alt;
        let e = &mut self.editor;
        match k.code {
            KeyCode::Char('c') if ctrl && !alt => self.interrupt(),
            KeyCode::Char('d') if ctrl && !alt => {
                if e.is_empty() {
                    self.quit = Some(0);
                } else {
                    e.delete();
                }
            }
            KeyCode::Char('j') if ctrl && !alt => drop(e.insert("\n")),
            KeyCode::Char('a') if ctrl && !alt => e.home(),
            KeyCode::Char('e') if ctrl && !alt => e.end(),
            // Alt+letter answers the approval card; a bare letter is always text (IME-safe).
            KeyCode::Char(c) if alt && !ctrl && !self.attention.is_empty() => match c {
                'y' => self.answer(Choice::Allow, Scope::Once),
                'r' => self.answer(Choice::Allow, Scope::Run),
                'a' => self.answer(Choice::Allow, Scope::Always),
                'n' => self.answer(Choice::Deny, Scope::Once),
                _ => {}
            },
            // Ctrl+Alt is AltGr on some layouts and produces text.
            KeyCode::Char(c) if ctrl == alt => drop(e.insert(c.encode_utf8(&mut [0; 4]))),
            KeyCode::Enter if shift || alt => drop(e.insert("\n")),
            KeyCode::Enter => self.submit(),
            KeyCode::Esc => self.cancel(),
            KeyCode::Backspace => e.backspace(),
            KeyCode::Delete => e.delete(),
            KeyCode::Left if word => e.word_left(),
            KeyCode::Right if word => e.word_right(),
            KeyCode::Left => e.left(),
            KeyCode::Right => e.right(),
            KeyCode::Home => e.home(),
            KeyCode::End => e.end(),
            KeyCode::Up => e.up(),
            KeyCode::Down => e.down(),
            KeyCode::PageUp => self.scroll += 10,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
            _ => {}
        }
    }

    fn answer(&mut self, choice: Choice, scope: Scope) {
        let Some(item) = self.attention.first() else {
            return;
        };
        if choice == Choice::Allow && !item.scopes.contains(&scope) {
            return;
        }
        let request: RequestId = item.request.clone();
        self.attention.remove(0);
        self.send(
            Command::Answer(Answer {
                request,
                choice,
                scope,
            }),
            Req::Other,
        );
    }

    fn submit(&mut self) {
        let line = self.editor.text();
        if line.trim().is_empty() {
            return;
        }
        match parse(&line) {
            Input::Quit => self.quit = Some(0),
            Input::Cancel => {
                self.editor.take();
                self.cancel();
            }
            Input::New => {
                self.editor.take();
                if self.running {
                    self.note("a turn is running; /cancel it first");
                } else {
                    self.new_session();
                }
            }
            Input::Text(text) => self.submit_text(text),
        }
    }

    fn submit_text(&mut self, text: String) {
        let Some(session) = self.session.clone().filter(|_| !self.running) else {
            let why = if self.running {
                "a turn is running (Esc cancels)"
            } else {
                "no session yet"
            };
            return self.note(why);
        };
        // Saved before the host accepts; the file goes only after the host says yes.
        if let Some(home) = self.home.as_deref()
            && let Err(e) = draft_save(home, &self.editor.text())
        {
            return self.note(&format!("not sent, draft not saved: {e}"));
        }
        self.editor.take();
        self.inflight = Some(text.clone());
        self.running = true;
        self.scroll = 0;
        self.send(Command::Submit { session, text }, Req::Submit);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;
    use serde_json::json;

    fn key(code: KeyCode, m: KeyModifiers) -> Term {
        Term::Key(KeyEvent {
            code,
            modifiers: m,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    fn typ(app: &mut App, s: &str) {
        for c in s.chars() {
            app.on_term(key(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    fn home(name: &str) -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let d = exe
            .parent()
            .unwrap()
            .join(format!("tui-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn ready(h: Option<PathBuf>) -> App {
        let mut a = App::new("/w".into(), "m".into(), h);
        a.start();
        a.on_host(Event::Reply {
            id: 1,
            result: Ok(json!({"session": "s1"})),
        });
        a.out.clear();
        a
    }

    fn ids(a: &App) -> Vec<u64> {
        a.out.iter().map(|e| e.id).collect()
    }

    #[test]
    fn draft_round_trip_and_removal() {
        let h = home("draft");
        assert_eq!(draft_load(&h), None);
        draft_save(&h, "half a thought\nline 2").unwrap();
        assert_eq!(draft_load(&h).as_deref(), Some("half a thought\nline 2"));
        let a = App::new("/w".into(), "m".into(), Some(h.clone()));
        assert_eq!(
            a.editor.text(),
            "half a thought\nline 2",
            "restored on start"
        );
        draft_save(&h, "").unwrap();
        assert_eq!(draft_load(&h), None);
        draft_save(&h, "").unwrap();
    }

    #[test]
    fn submit_keeps_the_draft_until_the_host_accepts() {
        let h = home("submit");
        let mut a = ready(Some(h.clone()));
        typ(&mut a, "hello");
        a.flush_draft();
        assert_eq!(draft_load(&h).as_deref(), Some("hello"));
        a.on_term(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(a.running && a.editor.is_empty());
        assert_eq!(
            draft_load(&h).as_deref(),
            Some("hello"),
            "saved before accepted"
        );
        a.flush_draft();
        assert_eq!(
            draft_load(&h).as_deref(),
            Some("hello"),
            "timer cannot erase it"
        );
        let id = ids(&a)[0];
        a.on_host(Event::Reply {
            id,
            result: Ok(Value::Null),
        });
        assert_eq!(draft_load(&h), None, "deleted after the accept");

        typ(&mut a, "again");
        a.on_host(Event::TurnDone {
            session: SessionId("s1".into()),
            outcome: TurnEnd::Done,
        });
        a.on_term(key(KeyCode::Enter, KeyModifiers::NONE));
        let id = ids(&a)[1];
        a.on_host(Event::Reply {
            id,
            result: Err("busy".into()),
        });
        assert!(!a.running);
        assert_eq!(a.editor.text(), "again", "a refused text comes back");
    }

    #[test]
    fn bare_letters_are_text_and_keys_cancel_and_quit() {
        let mut a = ready(None);
        a.attention.push(AttentionItem {
            request: RequestId("r".into()),
            effect_key: log10_proto::EffectKey("k".into()),
            summary: "x".into(),
            count: 1,
            scopes: vec![Scope::Once],
            detail: String::new(),
        });
        typ(&mut a, "ynra");
        assert_eq!(a.editor.text(), "ynra");
        assert_eq!(a.attention.len(), 1, "no approval from a bare letter");
        a.on_term(key(KeyCode::Char('n'), KeyModifiers::ALT));
        assert!(a.attention.is_empty());
        assert!(matches!(&a.out[0].cmd, Command::Answer(x) if x.choice == Choice::Deny));

        a.on_term(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(a.running);
        a.out.clear();
        a.on_term(key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(a.out[0].cmd, Command::Cancel { .. }));
        a.on_term(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(a.quit, Some(130), "second Ctrl-C quits");

        let mut b = ready(None);
        b.on_term(key(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(b.quit, Some(0));
    }

    #[test]
    fn commands_and_literal_slash() {
        let mut a = ready(None);
        typ(&mut a, "//x");
        a.on_term(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(&a.out[0].cmd, Command::Submit { text, .. } if text == "/x"));
        let mut b = ready(None);
        typ(&mut b, "/new");
        b.on_term(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(b.out[0].cmd, Command::NewSession { .. }));
        assert!(!b.running);
    }

    #[test]
    fn entries_build_the_transcript() {
        let mut a = ready(None);
        let snap = |entries| Event::Snapshot {
            topic: Topic::Session(SessionId("s1".into())),
            seq: log10_proto::Seq(0),
            state: State::Session(entries),
        };
        a.on_host(snap(vec![
            json!({"user": {"text": "<env>cwd=/w</env>"}}),
            json!({"user": {"text": "hi"}}),
            json!({"assistant": {"text": "ok\u{1b}[31m", "calls": [{"id": "c1", "name": "read", "input": {"path": "src/x.rs"}}],
                "usage": {"input": 10, "output": 5}, "model": "mm"}}),
            json!({"result": {"call": "c1", "status": "ok", "body": []}}),
        ]));
        let calls: Vec<_> = a
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Call { text, status, .. } => Some((text.clone(), status.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            [("▸ read src/x.rs".to_owned(), Some("ok".to_owned()))]
        );
        assert_eq!(
            (a.items.len(), a.model.as_str(), a.tokens_in, a.tokens_out),
            (3, "mm", 10, 5)
        );
    }

    #[test]
    fn streaming_text_is_text_dirty_and_other_events_are_full() {
        let mut d = Dirty::No;
        d.mark(Dirty::Text);
        assert_eq!(d, Dirty::Text);
        d.mark(Dirty::Full);
        d.mark(Dirty::Text);
        assert_eq!(d, Dirty::Full);
        let mut a = ready(None);
        a.dirty = Dirty::No;
        let s = SessionId("s1".into());
        a.on_host(Event::Partial {
            session: s.clone(),
            text: "a".into(),
        });
        assert_eq!(a.dirty, Dirty::Text);
        a.on_host(Event::TurnDone {
            session: s,
            outcome: TurnEnd::Done,
        });
        assert_eq!((a.dirty, a.partial.as_str()), (Dirty::Full, ""));
    }
}
