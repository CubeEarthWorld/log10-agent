//! TUI state: what the host's topics said and what the user typed. Pure: keys and events go in;
//! commands for the host (`out`), lines for the scrollback (`commit`) and requests for I/O
//! (`effects`) come out. The loop in `mod.rs` owns all waiting and all I/O.

use super::editor::Editor;
use super::md::{self, Ink, Line, Sty, ink};
use super::term::sanitize;
use crossterm::event::{Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use log10_genai::providers::{BUILTINS, builtin, connection as from_builtin};
use log10_host::catalog::{self, Catalog, Tool};
use log10_host::config::{Connection, NO_KEY, SECRET, adapter_of};
use log10_host::model::Table;
use log10_host::secrets::{HomeId, SecretName};
use log10_host::store::Header;
use log10_proto::{
    Admin, Approver, Blob, CardKind, CardView, Change, Choice, Command, Entry, Envelope, Event,
    Exposure, Mode, Outcome, Part, Question, RequestId, RoleName, Run, Scope, SessionId, Speaker,
    State, Status, ToolInfo, Topic, TurnEnd,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// An answer as typed: option numbers (`2`, or `1,3` where several may be chosen) become those
/// options; anything else is the answer as written.
fn pick(q: &Question, typed: &str) -> String {
    let nums: Option<Vec<&String>> = typed
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| {
            let i = s.parse::<usize>().ok()?.checked_sub(1)?;
            q.options.get(i)
        })
        .collect();
    match nums {
        Some(n) if !n.is_empty() && (q.multi || n.len() == 1) => {
            n.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        }
        _ => typed.trim().to_owned(),
    }
}

/// Streaming text kept for the live region; the finished Turn replaces it anyway.
const PARTIAL_MAX: usize = 256 * 1024;
pub const LIST_ROWS: usize = 8;

/// The operations of the `/` list (ui.md §4). Their names rank with the tools' by the host's
/// search, so `/` finds both the same way.
pub const OPS: [(&str, &str); 14] = [
    ("resume", "セッションを再開する（一覧と検索）"),
    ("model", "モデルを切り替える"),
    ("provider", "プロバイダ・接続・APIキーを設定する"),
    ("mode", "モードを選ぶ（読取・確認・全権）"),
    (
        "effort",
        "推論の強さを切り替える（default/off/low/medium/high）",
    ),
    ("agents", "子の一覧。Enter で入る、x で止める"),
    ("new", "新しいセッション"),
    ("queue", "送信待ちの操作"),
    ("cancel", "実行を止める"),
    ("stats", "使った費用・トークン・往復（子を含む）"),
    (
        "diff",
        "このセッションが変えたファイル。/diff <ファイル> で中身",
    ),
    (
        "ext",
        "拡張の一覧（有効・モデル・設定・承認・削除。/ext add フォルダ）",
    ),
    ("help", "操作とキーの一覧"),
    ("quit", "終了する"),
];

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

/// I/O the loop does for the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    ListSessions,
    ListFiles,
    Pager {
        title: String,
        blob: Blob,
    },
    Editor,
    /// Read this workspace file and hand it to `App::attach`.
    Attach(String),
    /// Store an API key under each of these names (`/provider <name> key`).
    SaveKey {
        names: Vec<SecretName>,
        key: KeyText,
    },
}

/// A key on its way to the secret store: never shown by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyText(pub String);

impl std::fmt::Debug for KeyText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyText(••••)")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    Resume,
    Model,
    Provider,
    Mode,
    Effort,
    Agents,
    History,
    Queue,
    Ext,
}

/// A list opened over the composer: typing filters it (except `Agents`, where `x` stops one).
pub struct Picker {
    pub kind: Pick,
    /// (label, value)
    pub items: Vec<(String, String)>,
    pub query: String,
    pub sel: usize,
}

impl Picker {
    pub fn shown(&self) -> Vec<&(String, String)> {
        let q = self.query.to_lowercase();
        self.items
            .iter()
            .filter(|(l, _)| l.to_lowercase().contains(&q))
            .collect()
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            Pick::Resume => "再開するセッション",
            Pick::Model => "モデル",
            Pick::Provider => "プロバイダと接続（Enter で選択）",
            Pick::Mode => "モード",
            Pick::Effort => "推論の強さ (effort)",
            Pick::Agents => "子（Enter で入る · x で止める）",
            Pick::History => "履歴の検索",
            Pick::Queue => "送信待ち（↑↓ で操作を選び Enter）",
            Pick::Ext => {
                "拡張（Enter 有効・無効 · Alt+m モデル · Alt+s 設定 · Alt+a 承認 · Alt+d 削除）"
            }
        }
    }
}

/// One model response's calls, shown as one line until every call has its result.
pub struct Calls {
    pub calls: Vec<(String, String, Value, Option<Outcome>)>,
    pub started: Option<Instant>,
    /// The Host ran some of them at once (its `Groups` event).
    pub together: bool,
}

impl Calls {
    fn done(&self) -> bool {
        self.calls.iter().all(|c| c.3.is_some())
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Req {
    /// `Some`: this session becomes the one on screen (new or resumed).
    Start(Option<SessionId>),
    Submit,
    Other,
}

/// What a card's button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Button {
    Answer(Choice, Scope),
    /// Says this in the card's session (a question's option, "continue" after a failure).
    Say(String),
    Dismiss,
}

/// The four names on screen for a (mode, approver) pair (design §3.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stance {
    Read,
    Confirm,
    /// Normal mode, the reviewer answers.
    Auto,
    Full,
}

impl Stance {
    pub fn of(mode: Mode, approver: Approver) -> Self {
        match (mode, approver) {
            (Mode::ReadOnly, _) => Self::Read,
            (Mode::Full, _) => Self::Full,
            (Mode::Normal, Approver::Reviewer) => Self::Auto,
            (Mode::Normal, _) => Self::Confirm,
        }
    }

    pub fn parts(self) -> (Mode, Approver) {
        match self {
            Self::Read => (Mode::ReadOnly, Approver::Human),
            Self::Confirm => (Mode::Normal, Approver::Human),
            Self::Auto => (Mode::Normal, Approver::Reviewer),
            Self::Full => (Mode::Full, Approver::Human),
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "read-only" | "read" | "読取" => Self::Read,
            "normal" | "confirm" | "確認" => Self::Confirm,
            "auto" | "自動" => Self::Auto,
            "full" | "全権" => Self::Full,
            _ => return None,
        })
    }
}

fn scope_name(s: Scope) -> &'static str {
    match s {
        Scope::Once => "1回だけ許可",
        Scope::Session => "このセッション",
        Scope::Run => "この作戦",
        Scope::Always => "常に",
    }
}

struct Queued {
    session: SessionId,
    text: String,
    files: Vec<(String, String, Vec<u8>)>,
}

/// How long a cancelled turn may take to end before the screen lets it go (the Host gives a
/// tool 5 s after Cancel, so this only fires when the Host itself is stuck).
const STUCK: Duration = Duration::from_secs(30);

pub struct App {
    pub editor: Editor,
    /// The session on screen; `root` is the one this TUI started (children are only viewed).
    pub session: Option<SessionId>,
    root: Option<SessionId>,
    pub running: bool,
    pub cancelling: bool,
    /// When Cancel went out; a Host that has not ended the turn by [`STUCK`] later is let go.
    cancel_sent: Option<Instant>,
    active_session: Option<SessionId>,
    queue: std::collections::VecDeque<Queued>,
    pub turn_started: Option<Instant>,
    /// Streaming text; `done` bytes of it are already in the scrollback.
    pub partial: String,
    done: usize,
    seen: Option<u64>,
    pub calls: Option<Calls>,
    last_result: Option<(String, Blob)>,
    // From the session's `Admin::Config` and Turns.
    pub mode: Mode,
    pub approver: Approver,
    pub model: String,
    /// Model ids from the settings topic (the Host's table).
    pub models: Vec<String>,
    /// Attachments waiting for the next send: (name, media type, bytes).
    pub attached: Vec<(String, String, Vec<u8>)>,
    pub place: String,
    pub context: u64,
    pub cost_micros: u64,
    /// The session's `Stats` topic (the Host prices it; `None` until its snapshot).
    pub stats: Option<log10_proto::Stats>,
    /// The session's `/goal` (its last `Admin::Goal`).
    pub goal: Option<String>,
    table: Table,
    /// The effort last chosen here (`None`: the provider's default).
    effort: Option<String>,
    /// The answers given so far to the waiting question card, in order.
    pub asked: Vec<String>,
    // Topics.
    pub cards: Vec<CardView>,
    pub card_sel: usize,
    pub card_confirm: bool,
    pub card_full: bool,
    card_head: Option<log10_proto::RequestId>,
    pub tools: Vec<ToolInfo>,
    catalog: Catalog,
    pub fleet: Vec<Run>,
    // Lists.
    pub picker: Option<Picker>,
    pub list_sel: usize,
    /// Esc closed the `/` or `@` list for this text revision.
    list_closed: Option<u64>,
    pub files: Option<Vec<String>>,
    /// A confirmation the user must give before entering full mode.
    pub confirm_full: bool,
    /// An extension operation that raises trust, waiting for `y` (extensions.md §3.2).
    pub ext_ask: Option<(String, log10_ui::msg::ExtOp)>,
    /// The build's units, gathered once when `/ext` first opens.
    ext_builtins: Option<Vec<log10_host::ext::Manifest>>,
    /// The screen-part units turned off (`stats`, `diff`; extensions.md §6.7).
    pub parts_off: Vec<String>,
    /// What this session's `edit` and `write` calls changed, in order (`/diff`).
    pub changed: Vec<Changed>,
    pub hint: Option<String>,
    quit_armed: bool,
    pub dirty: Dirty,
    /// The text changed: arm the draft timer.
    pub edited: bool,
    pub quit: Option<i32>,
    pub out: Vec<Envelope>,
    pub commit: Vec<Line>,
    pub effects: Vec<Effect>,
    next_id: u64,
    reqs: HashMap<u64, Req>,
    workspace: String,
    home: Option<PathBuf>,
    /// The text of a `Submit` the host has not accepted yet; its draft file stays until then.
    inflight: Option<String>,
    warned: bool,
    replay: bool,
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

/// The media type an attachment is sent as, from its name.
pub(crate) fn media_of(name: &str) -> &'static str {
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        _ => "text/plain",
    }
}

fn arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| args.get(k).and_then(Value::as_str))
}

fn first_line(s: &str, max: usize) -> String {
    let l = sanitize(s.lines().next().unwrap_or_default());
    let mut out: String = l.chars().take(max).collect();
    if l.chars().count() > max {
        out.push('…');
    }
    out
}

/// One call in a few words: `bash` shows its command, `edit` its file and line counts.
pub fn brief(tool: &str, args: &Value) -> String {
    let path = arg(args, &["path", "file_path"]).map(|p| {
        Path::new(p)
            .file_name()
            .map_or_else(|| p.to_owned(), |f| f.to_string_lossy().into_owned())
    });
    let tool = sanitize(tool);
    match tool.as_str() {
        "bash" => format!(
            "bash {}",
            first_line(arg(args, &["command", "cmd"]).unwrap_or_default(), 60)
        ),
        "edit" => {
            let n = |k: &str| arg(args, &[k]).map_or(0, |s| s.lines().count());
            format!(
                "edit {} +{} −{}",
                first_line(&path.unwrap_or_default(), 40),
                n("new_string"),
                n("old_string")
            )
        }
        _ => match path
            .or_else(|| arg(args, &["pattern", "query", "url", "command"]).map(str::to_owned))
        {
            Some(a) => format!("{tool} {}", first_line(&a, 50)),
            None => tool,
        },
    }
}

fn mark(o: Outcome) -> (&'static str, Ink) {
    match o {
        Outcome::Ok => ("✓", Ink::Dim),
        Outcome::Error => ("✗", Ink::Red),
        Outcome::Denied => ("拒否", Ink::Red),
        Outcome::Cancelled => ("取消", Ink::Dim),
        Outcome::Unknown => ("?", Ink::Red),
    }
}

/// The one line of a response's calls: `⋯ read ×3 · bash cargo test ✓     4回 · 0.9秒`.
pub fn calls_line(c: &Calls, now: Option<Instant>) -> Line {
    let running = !c.done();
    let lead = Sty {
        blink: running,
        ..ink(Ink::Dim)
    };
    let mut l = Line::new().push("⋯ ", lead);
    let mut order: Vec<&str> = Vec::new();
    for (_, t, _, _) in &c.calls {
        if !order.contains(&t.as_str()) {
            order.push(t);
        }
    }
    for (i, t) in order.iter().enumerate() {
        if i > 0 {
            l.add(" · ", ink(Ink::Dim));
        }
        let mine: Vec<_> = c.calls.iter().filter(|x| x.1 == *t).collect();
        let failed = mine.iter().any(|x| {
            x.3.is_some_and(|o| !matches!(o, Outcome::Ok | Outcome::Cancelled))
        });
        let text_ink = if failed { Ink::Red } else { Ink::Text };
        match mine.as_slice() {
            [(_, tool, args, out)] => {
                l.add(&brief(tool, args), ink(text_ink));
                if let Some(o) = out {
                    let (m, k) = mark(*o);
                    l.add(&format!(" {m}"), ink(k));
                }
            }
            _ => l.add(&format!("{} ×{}", sanitize(t), mine.len()), ink(text_ink)),
        }
    }
    let mut right = Vec::new();
    let n = c.calls.len();
    let mut r = match (n, c.together) {
        (0 | 1, _) => String::new(),
        (_, true) => format!("{n}回 同時"),
        (_, false) => format!("{n}回"),
    };
    if let (Some(s), Some(now)) = (c.started, now) {
        let secs = now.saturating_duration_since(s).as_secs_f64();
        if !r.is_empty() {
            r.push_str(" · ");
        }
        r.push_str(&format!("{secs:.1}秒"));
    }
    if running {
        r.push_str("   ^O 開く");
    }
    right.extend(r.chars().map(|ch| (ch, ink(Ink::Dim))));
    l.cut = true;
    l.right = right;
    l
}

fn new_id() -> SessionId {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    SessionId(format!("tui-{ms}"))
}

/// Micro-USD as dollars; an unknown price as "—", never "$0".
pub(crate) fn money(m: Option<u64>) -> String {
    m.map_or_else(|| "—".into(), |m| format!("${:.4}", m as f64 / 1e6))
}

/// `/stats`: the session, each child, and the total, one line each.
pub fn stats_lines(s: &log10_proto::Stats) -> Vec<String> {
    let line = |who: &str, x: &log10_proto::Spent| {
        let u = &x.usage;
        let prompt = u.input.saturating_add(u.cache_read);
        let hit = if prompt == 0 {
            "—".to_owned()
        } else {
            format!("{:.0}%", u.cache_read as f64 * 100.0 / prompt as f64)
        };
        format!(
            "{who:<12} {} · 往復 {} · 入力 {} · 出力 {}（推論 {}）· キャッシュ読み {} ({hit}) · {}",
            if x.model.is_empty() { "-" } else { &x.model },
            x.rounds,
            u.input,
            u.output,
            u.reasoning,
            u.cache_read,
            money(x.cost_micros),
        )
    };
    let mut out = vec![line("このセッション", &s.own)];
    for c in &s.children {
        out.push(line(&c.name, c));
    }
    if !s.children.is_empty() {
        out.push(line("合計", &s.total));
    }
    out
}

fn catalog_of(infos: &[ToolInfo]) -> Catalog {
    let tool = |name: &str, group: &str, desc: &str| Tool {
        name: name.into(),
        group: group.into(),
        description: desc.into(),
        schema: serde_json::json!({}),
        exposure: Exposure::Deferred,
    };
    let mut tools: Vec<Tool> = OPS.iter().map(|(n, d)| tool(n, "op", d)).collect();
    tools.extend(
        infos
            .iter()
            .filter(|t| t.exposure != Exposure::Hidden)
            .map(|t| {
                tool(
                    &t.name,
                    if t.group.is_empty() { "tool" } else { &t.group },
                    &t.summary,
                )
            }),
    );
    // Every name is searchable: nothing is made direct, so the search sees them all.
    let s = catalog::Settings {
        direct_budget: 0,
        ..catalog::Settings::default()
    };
    Catalog::new(Vec::new(), tools, &s)
}

impl App {
    pub fn new(workspace: String, place: String, model: String, home: Option<PathBuf>) -> Self {
        let mut editor = Editor::default();
        if let Some(t) = home.as_deref().and_then(draft_load) {
            editor.set(&t);
        }
        let table = home
            .as_deref()
            .and_then(|h| Table::load(h).ok())
            .unwrap_or_else(Table::builtin);
        Self {
            editor,
            session: None,
            root: None,
            running: false,
            cancelling: false,
            cancel_sent: None,
            active_session: None,
            queue: Default::default(),
            turn_started: None,
            partial: String::new(),
            done: 0,
            seen: None,
            calls: None,
            last_result: None,
            mode: Mode::Normal,
            approver: Approver::Human,
            model,
            models: Vec::new(),
            attached: Vec::new(),
            place,
            context: 0,
            cost_micros: 0,
            stats: None,
            goal: None,
            table,
            effort: None,
            asked: Vec::new(),
            cards: Vec::new(),
            card_sel: 0,
            card_confirm: false,
            card_full: false,
            card_head: None,
            tools: Vec::new(),
            catalog: catalog_of(&[]),
            fleet: Vec::new(),
            picker: None,
            list_sel: 0,
            list_closed: None,
            files: None,
            confirm_full: false,
            ext_ask: None,
            ext_builtins: None,
            parts_off: parts_off(home.as_deref()),
            changed: Vec::new(),
            hint: None,
            quit_armed: false,
            dirty: Dirty::Full,
            edited: false,
            quit: None,
            out: Vec::new(),
            commit: Vec::new(),
            effects: Vec::new(),
            next_id: 0,
            reqs: HashMap::new(),
            workspace,
            home,
            inflight: None,
            warned: false,
            replay: false,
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

    /// `None` mode or approver: what the session's log says (a new session: normal, and a
    /// person answers).
    fn start_cmd(
        &self,
        session: SessionId,
        how: (Option<Mode>, Option<Approver>),
        model: String,
    ) -> Command {
        // shortcut: only PATH crosses to the cell's environment; widen when E-units need more.
        let env = std::env::var("PATH")
            .map(|p| vec![("PATH".to_owned(), p)])
            .unwrap_or_default();
        Command::Start {
            session,
            role: RoleName("general".into()),
            model,
            mode: how.0,
            approver: how.1,
            workspace: self.workspace.clone(),
            env,
            cell: "host".into(),
            exec: false,
        }
    }

    /// Starts a new session and subscribes to the global topics.
    pub fn start(&mut self) {
        for topic in [Topic::Attention, Topic::Fleet, Topic::Settings] {
            self.send(Command::Subscribe { topic, from: None }, Req::Other);
        }
        self.new_session();
    }

    fn new_session(&mut self) {
        let id = new_id();
        let how = (None, Some(Approver::Human));
        let cmd = self.start_cmd(id.clone(), how, self.model.clone());
        self.send(cmd, Req::Start(Some(id)));
    }

    /// Shows `id` (a started session or a child): its items and its tool list.
    fn view(&mut self, id: SessionId) {
        if let Some(old) = self.session.take() {
            for topic in [
                Topic::Session(old.clone()),
                Topic::Tools(old.clone()),
                Topic::Stats(old),
            ] {
                self.send(Command::Unsubscribe { topic }, Req::Other);
            }
        }
        self.flush_partial();
        self.seen = None;
        self.calls = None;
        self.context = 0;
        self.cost_micros = 0;
        self.goal = None;
        self.session = Some(id.clone());
        self.stats = None;
        for topic in [
            Topic::Session(id.clone()),
            Topic::Tools(id.clone()),
            Topic::Stats(id),
        ] {
            self.send(Command::Subscribe { topic, from: None }, Req::Other);
        }
        self.dirty.mark(Dirty::Full);
    }

    /// Whether the restart was sent (else a hint says why not).
    fn restart(&mut self, stance: Option<Stance>, model: Option<String>) -> bool {
        let Some(s) = self.session.clone() else {
            self.say_hint("セッションがまだない");
            return false;
        };
        if self.running {
            self.say_hint("実行中は切り替えられない（Ctrl+C で止める）");
            return false;
        }
        let model = model.unwrap_or_else(|| self.model.clone());
        let (m, a) = stance.unwrap_or_else(|| self.stance()).parts();
        let cmd = self.start_cmd(s, (Some(m), Some(a)), model);
        self.send(cmd, Req::Start(None));
        true
    }

    pub fn stance(&self) -> Stance {
        Stance::of(self.mode, self.approver)
    }

    /// The streaming text not yet in the scrollback.
    pub fn streaming(&self) -> &str {
        self.partial.get(self.done..).unwrap_or_default()
    }

    /// The last request's size against the model's window, when the table knows the window.
    pub fn context_pct(&self) -> Option<u64> {
        let w = self.table.info(&self.model).window;
        (w > 0 && self.context > 0).then(|| self.context * 100 / w)
    }

    pub fn say_hint(&mut self, s: &str) {
        self.hint = Some(s.to_owned());
        self.dirty.mark(Dirty::Full);
    }

    pub(crate) fn note(&mut self, s: &str) {
        self.commit
            .push(Line::new().push(&sanitize(s), ink(Ink::Dim)));
        self.dirty.mark(Dirty::Full);
    }

    fn fail(&mut self, s: &str) {
        self.commit
            .push(Line::new().push(&sanitize(s), ink(Ink::Red)));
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
            self.note(&format!("下書きを保存できない: {e}"));
        }
    }

    // --- host events ---

    pub fn on_host(&mut self, ev: Event, now: Instant) {
        match ev {
            Event::Reply { id, result } => self.reply(id, result),
            Event::Snapshot { topic, state, .. } => match (topic, state) {
                (Topic::Session(s), State::Session(items)) if self.is_mine(&s) => {
                    // A resync repeats what was seen; only newer items are shown.
                    self.replay = true;
                    for it in items {
                        self.item(it.seq.0, it.entry, now);
                    }
                    self.replay = false;
                }
                (Topic::Attention, State::Attention(cards)) => self.cards = cards,
                (Topic::Tools(s), State::Tools(t)) if self.is_mine(&s) => {
                    self.catalog = catalog_of(&t);
                    self.tools = t;
                }
                (Topic::Fleet, State::Fleet(runs)) => self.fleet = runs,
                (Topic::Settings, State::Settings(v)) => self.models = v.models,
                (Topic::Stats(s), State::Stats(st)) if self.is_mine(&s) => self.stats = Some(*st),
                _ => {}
            },
            Event::Delta { topic, change, .. } => match (topic, *change) {
                (Topic::Session(s), Change::Item(it)) if self.is_mine(&s) => {
                    self.item(it.seq.0, it.entry, now);
                }
                (Topic::Attention, Change::Card(c)) => {
                    match self.cards.iter_mut().find(|a| a.request == c.request) {
                        Some(a) => *a = c,
                        None => self.cards.push(c),
                    }
                }
                (Topic::Attention, Change::Resolved(r)) => self.cards.retain(|a| a.request != r),
                (Topic::Stats(s), Change::Stats(st)) if self.is_mine(&s) => self.stats = Some(*st),
                (Topic::Tools(s), Change::Tool(t)) if self.is_mine(&s) => {
                    match self.tools.iter_mut().find(|x| x.name == t.name) {
                        Some(x) => *x = t,
                        None => self.tools.push(t),
                    }
                    self.catalog = catalog_of(&self.tools);
                }
                (Topic::Fleet, Change::Task { run, task }) => {
                    match self.fleet.iter_mut().find(|r| r.run == run) {
                        Some(r) => match r.tasks.iter_mut().find(|t| t.session == task.session) {
                            Some(t) => *t = task,
                            None => r.tasks.push(task),
                        },
                        None => self.fleet.push(Run {
                            run,
                            tasks: vec![task],
                        }),
                    }
                }
                (Topic::Settings, Change::Settings(v)) => self.models = v.models,
                _ => {}
            },
            // The host follows every Lagged with a fresh snapshot of that topic.
            Event::Lagged { .. } | Event::Models { .. } => {}
            Event::Groups {
                session,
                calls,
                groups,
            } => {
                if let Some(c) = self
                    .calls
                    .as_mut()
                    .filter(|_| self.session == Some(session))
                {
                    c.together = groups < calls;
                }
            }
            Event::Partial { session, text } => {
                if self.is_mine(&session) && self.partial.len() < PARTIAL_MAX {
                    self.partial.push_str(&sanitize(&text));
                    if text.contains('\n') {
                        self.commit_closed();
                    }
                    self.dirty.mark(Dirty::Text);
                    return;
                }
            }
            // The answer broke off and is asked again: drop what is still streaming. Blocks
            // already in the scrollback stay; a note says the answer starts again below them.
            Event::PartialReset { session } => {
                if self.is_mine(&session) {
                    if self.done > 0 {
                        self.note("(the answer broke off; it starts again)");
                    }
                    self.partial.clear();
                    self.done = 0;
                    self.dirty.mark(Dirty::Text);
                    return;
                }
            }
            Event::TurnDone { session, outcome } => {
                if self.active_session.as_ref().or(self.root.as_ref()) == Some(&session) {
                    self.active_session = None;
                    self.running = false;
                    self.cancelling = false;
                    self.cancel_sent = None;
                    self.turn_started = None;
                    self.flush_partial();
                    match outcome {
                        TurnEnd::Done => {}
                        TurnEnd::Cancelled => self.note("止めた"),
                        TurnEnd::Failed { message } => {
                            let has_card = self.cards.iter().any(|c| {
                                matches!(&c.kind, CardKind::Failure { session: s, .. } if s == &session || c.root == session)
                            });
                            if !has_card {
                                self.fail(&format!("失敗: {message}"));
                            }
                        }
                    }
                    self.next_queued(now);
                }
            }
        }
        self.sync_card();
        self.dirty.mark(Dirty::Full);
    }

    fn is_mine(&self, s: &SessionId) -> bool {
        self.session.as_ref() == Some(s)
    }

    /// Commits the closed blocks of the streaming text.
    fn commit_closed(&mut self) {
        let rest = self.partial.get(self.done..).unwrap_or_default();
        let n = md::closed(rest);
        if n > 0 {
            let chunk = rest.get(..n).unwrap_or_default().to_owned();
            self.commit.extend(md::render(&chunk));
            self.done += n;
        }
    }

    /// Commits whatever is still streaming (a cancel, a switch).
    fn flush_partial(&mut self) {
        let rest = self.partial.get(self.done..).unwrap_or_default();
        if !rest.trim().is_empty() {
            let r = rest.to_owned();
            self.commit.extend(md::render(&r));
        }
        self.partial.clear();
        self.done = 0;
    }

    /// The response's line goes to the scrollback, with how long its calls took when measured.
    fn commit_calls(&mut self, now: Instant) {
        if let Some(c) = self.calls.take() {
            let end = c.started.is_some().then_some(now);
            self.commit.push(calls_line(&c, end));
        }
    }

    fn item(&mut self, seq: u64, entry: Entry, now: Instant) {
        if self.seen.is_some_and(|s| seq <= s) {
            return;
        }
        self.seen = Some(seq);
        match entry {
            Entry::Said { speaker, parts, .. } => {
                let text: String = parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text(t) => Some(t.as_str()),
                        Part::Attachment { .. } => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let text = sanitize(&text);
                match speaker {
                    Speaker::Operator { .. } | Speaker::Party { .. } => {
                        self.flush_partial();
                        self.commit.push(Line::new());
                        for (i, l) in text.split('\n').enumerate() {
                            let mut line =
                                Line::new().push(if i == 0 { "› " } else { "  " }, ink(Ink::Dim));
                            line.hang = 2;
                            line.add(l, Sty::default());
                            self.commit.push(line);
                        }
                    }
                    // The first System entry is the host's `<env>` facts.
                    Speaker::System { .. } if text.starts_with("<env>") => {}
                    Speaker::System { from } | Speaker::Agent { from } => {
                        self.note(&format!("{from}: {text}"));
                    }
                }
            }
            Entry::Turn {
                text,
                calls,
                usage,
                model,
                ..
            } => {
                self.commit_calls(now);
                let text = sanitize(&text);
                let seen = self.partial.get(..self.done).unwrap_or_default();
                // shortcut: a Turn that does not continue the streamed text is shown whole; the
                // overlap is shown twice then. Happens only when Partial text was dropped.
                let rest = text.strip_prefix(seen).unwrap_or(&text).to_owned();
                self.partial.clear();
                self.done = 0;
                if !rest.trim().is_empty() {
                    self.commit.extend(md::render(&rest));
                }
                self.context = usage.input + usage.cache_read + usage.cache_write + usage.output;
                self.cost_micros += usage.cost_micros;
                if !model.is_empty() {
                    self.model = sanitize(&model);
                }
                if !calls.is_empty() {
                    let calls = calls
                        .into_iter()
                        .map(|c| {
                            let args = serde_json::from_str(&c.args.0).unwrap_or(Value::Null);
                            (c.id.0, c.tool, args, None)
                        })
                        .collect();
                    self.calls = Some(Calls {
                        calls,
                        started: (!self.replay).then_some(now),
                        together: false,
                    });
                }
            }
            Entry::Result {
                call,
                status,
                body,
                display,
                ..
            } => {
                if let Some(c) = &mut self.calls
                    && let Some(x) = c.calls.iter_mut().find(|x| x.0 == call.0)
                {
                    x.3 = Some(status);
                    if status == Outcome::Ok
                        && let Some(c) = Changed::of(&x.1, &x.2)
                    {
                        self.changed.push(c);
                    }
                    self.last_result = Some((brief(&x.1, &x.2), display.unwrap_or(body)));
                }
                if self.calls.as_ref().is_some_and(Calls::done) {
                    self.commit_calls(now);
                }
            }
            Entry::Fold { .. } => self.note("（ここまでを要約した）"),
            Entry::Admin(a) => match *a {
                Admin::Config {
                    mode,
                    approver,
                    model,
                    workspace,
                    ..
                } => {
                    // A session's first entry: its changes start here (a resume replays them).
                    self.changed.clear();
                    self.mode = mode;
                    self.approver = approver;
                    if !model.is_empty() {
                        self.model = sanitize(&model);
                    }
                    if self.place.is_empty() {
                        self.place = sanitize(&workspace);
                    }
                }
                Admin::Goal { text } => self.goal = text.map(|g| sanitize(&g)),
                Admin::Spawn { name, .. } => {
                    self.note(&format!("子 {name} を始めた"));
                }
                _ => {}
            },
        }
    }

    fn reply(&mut self, id: u64, result: Result<(), String>) {
        let req = self.reqs.remove(&id).unwrap_or(Req::Other);
        match (req, result) {
            (Req::Other | Req::Start(None), Ok(())) => {}
            (Req::Start(Some(s)), Ok(())) => {
                self.root = Some(s.clone());
                self.view(s);
            }
            (Req::Submit, Ok(())) => {
                self.inflight = None;
                self.flush_draft();
            }
            (Req::Submit, Err(m)) => {
                self.running = false;
                self.active_session = None;
                self.cancelling = false;
                self.cancel_sent = None;
                self.turn_started = None;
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

    // --- cards ---

    /// The card waiting for this TUI's session; cards of other fronts are answered there.
    pub fn head_card(&self) -> Option<&CardView> {
        self.cards
            .iter()
            .find(|c| self.root.as_ref() == Some(&c.root))
    }

    fn sync_card(&mut self) {
        let head = self.head_card().map(|c| c.request.clone());
        if head != self.card_head {
            self.card_head = head;
            self.asked.clear();
            self.card_sel = 0;
            self.card_confirm = false;
            self.card_full = false;
        }
    }

    /// The waiting question card's current question (the first unanswered one), if any:
    /// (its number, how many there are, the question).
    pub fn question(&self) -> Option<(usize, usize, &Question)> {
        let CardKind::Question { questions, .. } = &self.head_card()?.kind else {
            return None;
        };
        let i = self.asked.len();
        Some((i + 1, questions.len(), questions.get(i)?))
    }

    /// Which card and which of its questions is showing (a new one is printed again).
    pub fn card_key(&self) -> Option<(RequestId, usize)> {
        self.head_card()
            .map(|c| (c.request.clone(), self.asked.len()))
    }

    /// The card's buttons. An approval's are narrowest first, so the default is always "once";
    /// a question's are the options of its question number `answered` + 1; a failure's are
    /// "continue" and "close".
    pub fn buttons(c: &CardView, answered: usize) -> Vec<(Button, String)> {
        match &c.kind {
            CardKind::Question { questions, .. } => {
                let options = questions.get(answered).map_or(&[][..], |q| &q.options[..]);
                let mut b: Vec<(Button, String)> = options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| (Button::Say(o.clone()), format!("{} {}", i + 1, sanitize(o))))
                    .collect();
                b.push((Button::Dismiss, "閉じる".into()));
                return b;
            }
            CardKind::Failure { .. } => {
                return vec![
                    (Button::Say("続けて".into()), "続ける".into()),
                    (Button::Dismiss, "閉じる".into()),
                ];
            }
            CardKind::Approval => {}
        }
        let mut scopes = vec![Scope::Once, Scope::Session, Scope::Run, Scope::Always];
        scopes.retain(|s| c.instances.iter().all(|i| i.scopes.contains(s)));
        let n: u32 = c.instances.iter().map(|i| i.count).sum();
        let mut b: Vec<(Button, String)> = scopes
            .into_iter()
            .map(|s| {
                let name = scope_name(s);
                let label = if s == Scope::Once && n > 1 {
                    format!("{name} ({n})")
                } else {
                    name.to_owned()
                };
                (Button::Answer(Choice::Allow, s), label)
            })
            .collect();
        b.push((Button::Answer(Choice::Deny, Scope::Once), "拒否".into()));
        b
    }

    fn answer(&mut self, choice: Choice, scope: Scope) {
        let Some(c) = self.head_card().cloned() else {
            return;
        };
        // One answer for the whole card: every listed instance gets it.
        for i in &c.instances {
            let cmd = Command::Answer {
                request: c.request.clone(),
                instance: i.key.clone(),
                choice,
                scope,
            };
            self.send(cmd, Req::Other);
        }
        self.cards.retain(|x| x.request != c.request);
        self.sync_card();
    }

    /// Enter on the selected button; a wider scope than "once" asks a second time.
    fn card_enter(&mut self, now: Instant) {
        let sel = self.card_sel;
        let Some(b) = self.head_card().and_then(|c| {
            Self::buttons(c, self.asked.len())
                .get(sel)
                .map(|b| b.0.clone())
        }) else {
            return;
        };
        self.press(b, now);
    }

    fn press(&mut self, b: Button, now: Instant) {
        let Some(c) = self.head_card().cloned() else {
            return;
        };
        match b {
            Button::Answer(choice, scope) => {
                if choice == Choice::Allow && scope != Scope::Once && !self.card_confirm {
                    self.card_confirm = true;
                    return;
                }
                self.answer(choice, scope);
            }
            Button::Say(text) if matches!(c.kind, CardKind::Question { .. }) => {
                self.record(text, now);
            }
            // Speaking in the card's session continues after a failure (the Host clears it).
            Button::Say(text) => {
                let session = match &c.kind {
                    CardKind::Failure { session, .. } => session.clone(),
                    _ => return,
                };
                if self.running {
                    return self.say_hint("実行中（Ctrl+C で止める）");
                }
                self.running = true;
                self.turn_started.get_or_insert(now);
                let parts = vec![Part::Text(text)];
                self.send(Command::Submit { session, parts }, Req::Other);
            }
            Button::Dismiss => {
                let cmd = Command::Answer {
                    request: c.request.clone(),
                    instance: log10_proto::InstanceKey(String::new()),
                    choice: Choice::Deny,
                    scope: Scope::Once,
                };
                self.send(cmd, Req::Other);
                self.cards.retain(|x| x.request != c.request);
                self.sync_card();
            }
        }
    }

    /// One answer to the waiting question card's current question (an option, the numbers of
    /// options, or written text). With the last one, all are said in its session as one message.
    fn record(&mut self, text: String, now: Instant) {
        let Some(c) = self.head_card().cloned() else {
            return;
        };
        let CardKind::Question { session, questions } = c.kind else {
            return;
        };
        let Some(q) = questions.get(self.asked.len()) else {
            return;
        };
        self.asked.push(pick(q, &text));
        self.card_sel = 0;
        self.dirty.mark(Dirty::Full);
        if self.asked.len() < questions.len() {
            return;
        }
        if self.running {
            self.asked.pop();
            return self.say_hint("実行中（Ctrl+C で止める）");
        }
        let msg = log10_proto::answers(&questions, &std::mem::take(&mut self.asked));
        self.running = true;
        self.turn_started.get_or_insert(now);
        let parts = vec![Part::Text(msg)];
        self.send(Command::Submit { session, parts }, Req::Other);
    }

    // --- lists ---

    /// The word after `/` while the line is a command being typed.
    pub fn slash_query(&self) -> Option<String> {
        if self.list_closed == Some(self.editor.rev) || self.picker.is_some() {
            return None;
        }
        let text = self.editor.text();
        if text.starts_with("//") {
            return None;
        }
        let word = self.editor.before_cursor();
        let w = word.strip_prefix('/')?;
        (!w.contains(char::is_whitespace)).then(|| w.to_owned())
    }

    /// The word after `@` at the cursor.
    pub fn at_query(&self) -> Option<String> {
        if self.list_closed == Some(self.editor.rev) || self.picker.is_some() {
            return None;
        }
        let before = self.editor.before_cursor();
        let tok = before.rsplit(char::is_whitespace).next()?;
        tok.strip_prefix('@').map(str::to_owned)
    }

    fn kind(&self, name: &str) -> &'static str {
        if OPS.iter().any(|(n, _)| *n == name) {
            "操作"
        } else if name.starts_with("mcp__") {
            "MCP"
        } else if self
            .catalog
            .tools()
            .iter()
            .any(|t| t.name == name && t.group == "skills")
        {
            "技能"
        } else {
            "道具"
        }
    }

    /// (name, kind, summary) rows of the open `/` or `@` list.
    pub fn list_items(&self) -> Vec<(String, &'static str, String)> {
        if let Some(q) = self.slash_query() {
            let tools = self.catalog.tools();
            let mut names: Vec<&str> = if q.is_empty() {
                OPS.iter().map(|(n, _)| *n).collect()
            } else {
                let found = catalog::search(&self.catalog, &q, LIST_ROWS);
                found.tools.iter().map(|t| t.name.as_str()).collect()
            };
            // The host's ranking first; names that merely start with the text are kept after it.
            let ql = q.to_lowercase();
            for t in tools {
                if names.len() >= LIST_ROWS {
                    break;
                }
                if t.name.to_lowercase().starts_with(&ql) && !names.contains(&t.name.as_str()) {
                    names.push(&t.name);
                }
            }
            names.truncate(LIST_ROWS);
            return names
                .into_iter()
                .map(|n| {
                    let summary = self
                        .catalog
                        .get(n)
                        .map(|t| t.description.clone())
                        .unwrap_or_default();
                    (n.to_owned(), self.kind(n), summary)
                })
                .collect();
        }
        if let Some(q) = self.at_query() {
            let ascii = q.is_ascii();
            let qb = q.as_bytes();
            let ql = (!ascii).then(|| q.to_lowercase());
            let needle = ql.as_deref().unwrap_or("");
            let matches_ci = |hay: &str| {
                if ascii {
                    qb.is_empty()
                        || hay
                            .as_bytes()
                            .windows(qb.len())
                            .any(|w| w.eq_ignore_ascii_case(qb))
                } else {
                    hay.to_lowercase().contains(needle)
                }
            };
            let starts_ci = |hay: &str| {
                if ascii {
                    hay.as_bytes()
                        .get(..qb.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(qb))
                } else {
                    hay.to_lowercase().starts_with(needle)
                }
            };
            let mut hits: Vec<((bool, usize), &str)> = Vec::with_capacity(LIST_ROWS);
            for p in self.files.iter().flatten() {
                if !matches_ci(p) {
                    continue;
                }
                let base = p.rsplit('/').next().unwrap_or(p);
                let key = (!starts_ci(base), p.len());
                if hits.len() < LIST_ROWS {
                    hits.push((key, p.as_str()));
                } else if let Some((max_i, max_k)) = hits
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, (k, _))| *k)
                    .map(|(i, (k, _))| (i, *k))
                    && key < max_k
                    && let Some(slot) = hits.get_mut(max_i)
                {
                    *slot = (key, p.as_str());
                }
            }
            hits.sort_by_key(|(k, _)| *k);
            return hits
                .into_iter()
                .map(|(_, p)| (p.to_owned(), "ファイル", String::new()))
                .collect();
        }
        Vec::new()
    }

    /// Whether `tok` (`/name` or `@path`) names something real: drawn blue in the composer.
    pub fn recognised(&self, tok: &str) -> bool {
        if let Some(n) = tok.strip_prefix('/') {
            return self.catalog.get(n).is_some();
        }
        if let Some(p) = tok.strip_prefix('@') {
            return self
                .files
                .as_deref()
                .is_some_and(|v| v.binary_search_by(|f| f.as_str().cmp(p)).is_ok());
        }
        false
    }

    /// Replaces the word being typed by the selected name.
    fn accept_list(&mut self) {
        let items = self.list_items();
        let Some((name, _, _)) = items.get(self.list_sel.min(items.len().saturating_sub(1))) else {
            return;
        };
        let (lead, n) = match (self.slash_query(), self.at_query()) {
            (Some(q), _) => ('/', q.chars().count()),
            (None, Some(q)) => ('@', q.chars().count()),
            _ => return,
        };
        let name = name.clone();
        for _ in 0..=n {
            self.editor.backspace();
        }
        self.editor.insert(&format!("{lead}{name} "));
        self.list_sel = 0;
        // A file chosen with `@` goes with the message as an attachment (the loop reads it).
        if lead == '@' {
            self.effects.push(Effect::Attach(name));
        }
    }

    pub fn sessions(&mut self, mut list: Vec<Header>) {
        // Ids carry their start time, so the newest sort last; newest first here.
        list.sort_by(|a, b| b.session.cmp(&a.session));
        let items = list
            .into_iter()
            .filter(|h| self.root.as_ref() != Some(&h.session))
            .map(|h| {
                let title = sanitize(&h.title).replace('\n', " ");
                (
                    format!("{}  {}", h.session.0, first_line(&title, 60)),
                    h.session.0,
                )
            })
            .collect();
        self.open(Pick::Resume, items);
    }

    pub fn files_listed(&mut self, mut files: Vec<String>) {
        files.sort_unstable();
        self.files = Some(files);
        self.dirty.mark(Dirty::Full);
    }

    fn open(&mut self, kind: Pick, items: Vec<(String, String)>) {
        if items.is_empty() {
            return self.say_hint(match kind {
                Pick::Resume => "再開できるセッションがない",
                Pick::Agents => "子はいない",
                _ => "一覧が空",
            });
        }
        self.picker = Some(Picker {
            kind,
            items,
            query: String::new(),
            sel: 0,
        });
        self.dirty.mark(Dirty::Full);
    }

    fn pick(&mut self, kind: Pick, value: String) {
        match kind {
            Pick::Resume => {
                let id = SessionId(value);
                let cmd = self.start_cmd(id.clone(), (None, None), self.model.clone());
                self.send(cmd, Req::Start(Some(id)));
            }
            Pick::Model => {
                if value == "__open_provider__" {
                    self.open_provider_picker();
                } else {
                    self.restart(None, Some(value));
                }
            }
            Pick::Provider => self.select_provider(&value),
            Pick::Ext => {
                let on = self
                    .ext_rows()
                    .ok()
                    .and_then(|rs| rs.into_iter().find(|r| r.id == value))
                    .is_some_and(|r| !r.enabled);
                self.ext_do(log10_ui::msg::ExtOp::Enable { id: value, on }, false);
            }
            Pick::Mode => self.set_mode(&value),
            Pick::Effort => self.set_effort(&value),
            Pick::Agents => match self.root.clone() {
                Some(r) if value.is_empty() => self.view(r),
                _ => self.view(SessionId(value)),
            },
            Pick::History => self.editor.set(&value),
            Pick::Queue => {
                let Some((index, action)) = value.split_once(':') else {
                    return;
                };
                let Ok(index) = index.parse() else { return };
                if action == "e" && (!self.editor.is_empty() || !self.attached.is_empty()) {
                    return self
                        .say_hint("編集中の下書きがあるため、先に送信または消去してください");
                }
                let Some(item) = self.queue.remove(index) else {
                    return;
                };
                match action {
                    "i" => {
                        self.queue.push_front(item);
                        self.cancel();
                        if !self.running {
                            self.next_queued(Instant::now());
                        }
                    }
                    "e" => {
                        self.editor.set(&item.text);
                        self.attached = item.files;
                    }
                    _ => {}
                }
            }
        }
    }

    fn set_mode(&mut self, name: &str) {
        let Some(s) = Stance::parse(name) else {
            return self
                .say_hint("モードは 読取（read）・確認（confirm）・自動（auto）・全権（full）");
        };
        if s == Stance::Full {
            self.confirm_full = true;
        } else {
            self.restart(Some(s), None);
        }
    }

    fn open_model_picker(&mut self) {
        let mut ids: Vec<(String, String)> = Vec::new();
        let mut push_id = |label: String, id: String| {
            if !ids.iter().any(|(_, existing)| existing == &id) {
                ids.push((label, id));
            }
        };
        if !self.model.is_empty() && self.model != "未設定" {
            push_id(format!("{} (現在)", self.model), self.model.clone());
        }
        let rows = self
            .home
            .as_deref()
            .and_then(|home| log10_host::config::load_table(home).ok())
            .unwrap_or_default();
        if let Some(home) = &self.home
            && let Ok(cache) = log10_host::db::list_model_cache(home)
        {
            for (prov, models) in cache {
                if !rows.get(&prov).is_some_and(|r| r.enabled) {
                    continue;
                }
                for m in models {
                    push_id(format!("{prov}: {}", m.id), m.id);
                }
            }
        }
        // The local engine's chat slots (extensions §6.4): `local/<slot>` chats through it.
        if let Some(home) = &self.home {
            for s in log10_genai::local::slots(home).unwrap_or_default() {
                if !s.embed {
                    push_id(format!("local: {}", s.name), format!("local/{}", s.name));
                }
            }
        }
        if rows.is_empty() {
            for id in self.table.ids() {
                push_id(id.to_owned(), id.to_owned());
            }
        }
        push_id(
            "プロバイダ設定を開く (/provider)".into(),
            "__open_provider__".into(),
        );
        self.open(Pick::Model, ids);
    }

    fn open_provider_picker(&mut self) {
        let Some(home) = &self.home else {
            return self.say_hint("home が未設定のためプロバイダ設定を開けません");
        };
        let rows = log10_host::config::load_table(home).unwrap_or_default();
        let mut items = Vec::new();
        for b in BUILTINS {
            let (id, label) = (&b.name, b.label);
            let status = match rows.get(*id) {
                Some(r) if r.enabled && r.key == SECRET => "有効 · キー設定済み(••••)",
                Some(r) if r.enabled => "有効",
                Some(_) => "オフ",
                None => "未設定",
            };
            items.push((format!("{label} ({id}) [{status}]"), (*id).to_owned()));
        }
        for (id, r) in &rows {
            if builtin(id).is_none() {
                let status = if r.enabled { "有効" } else { "オフ" };
                items.push((
                    format!("{id} (カスタム · {}) [{status}]", r.base_url),
                    id.clone(),
                ));
            }
        }
        self.open(Pick::Provider, items);
    }

    fn select_provider(&mut self, id: &str) {
        let Some(home) = &self.home else {
            return;
        };
        let rows = log10_host::config::load_table(home).unwrap_or_default();
        let has_key = rows.get(id).is_some_and(|r| r.key == SECRET);
        let is_local = builtin(id).is_some_and(|b| b.env.is_empty());
        if !has_key && !is_local {
            self.editor.set(&format!("/provider {id} key "));
            self.say_hint("API キーを貼り付けて Enter を押してください");
        } else {
            self.provider_cmd(&format!("{id} on"));
            self.note(&format!(
                "{id}: /provider {id} key <キー> · /provider {id} url <URL> · /provider {id} off"
            ));
        }
    }

    fn provider_cmd(&mut self, arg: &str) {
        let Some(home) = self.home.clone() else {
            return self.say_hint("home が未設定です");
        };
        let mut parts = arg.split_whitespace();
        let Some(name) = parts.next() else {
            return self.open_provider_picker();
        };
        let action = parts.next().unwrap_or("");
        let value = parts.collect::<Vec<_>>().join(" ");
        let mut rows = match log10_host::config::load_table(&home) {
            Ok(r) => r,
            Err(e) => return self.say_hint(&e),
        };
        let default_row = |name: &str| {
            builtin(name).map_or_else(
                || Connection {
                    adapter: "openai".into(),
                    base_url: String::new(),
                    key: NO_KEY.into(),
                    models: Vec::new(),
                    enabled: true,
                },
                from_builtin,
            )
        };
        let row = rows
            .entry(name.to_owned())
            .or_insert_with(|| default_row(name));
        match action {
            "" => {
                let key_disp = if row.key == SECRET {
                    "••••••••"
                } else {
                    row.key.as_str()
                };
                self.note(&format!(
                    "{name}: adapter={} url={} key={key_disp} enabled={}",
                    row.adapter, row.base_url, row.enabled
                ));
                return;
            }
            "key" => {
                let k = value.trim();
                if k.is_empty() {
                    return self.say_hint("使い方: /provider <名前> key <APIキー>");
                }
                row.key = SECRET.into();
                row.enabled = true;
                let mut conns = vec![(name.to_owned(), row.base_url.clone())];
                // OpenCode Zen and Go take the same key; set up the other unless it has its own.
                let sib = match name {
                    "opencode" => Some("opencode-go"),
                    "opencode-go" => Some("opencode"),
                    _ => None,
                };
                if let Some(sib) = sib
                    && let Some(b) = builtin(sib)
                {
                    let r = rows
                        .entry(sib.to_owned())
                        .or_insert_with(|| from_builtin(b));
                    if r.key != SECRET {
                        r.key = SECRET.into();
                        r.enabled = true;
                        conns.push((sib.to_owned(), r.base_url.clone()));
                    }
                }
                // The key goes to the secret store under each connection's name and origin.
                let hid = match HomeId::load(&home) {
                    Ok(h) => h,
                    Err(e) => return self.say_hint(&e),
                };
                let names: Result<Vec<SecretName>, String> = conns
                    .iter()
                    .map(|(n, u)| SecretName::provider(&hid, n, u))
                    .collect();
                match names {
                    Ok(names) => self.effects.push(Effect::SaveKey {
                        names,
                        key: KeyText(k.to_owned()),
                    }),
                    Err(e) => {
                        return self.say_hint(&format!(
                            "先に `/provider {name} url <接続先URL>` を設定してください（{e}）"
                        ));
                    }
                }
            }
            "url" => {
                let u = value.trim();
                if u.is_empty() {
                    return self.say_hint("使い方: /provider <名前> url <接続先URL>");
                }
                row.base_url = u.to_owned();
                row.enabled = true;
                self.note(&format!(
                    "プロバイダ `{name}` の URL を `{u}` に設定しました。"
                ));
            }
            "format" => {
                if !matches!(value.as_str(), "anthropic" | "chat" | "responses") {
                    return self.say_hint("形式は anthropic / chat / responses のいずれかです");
                }
                row.adapter = adapter_of(&value).unwrap_or("openai").into();
                self.note(&format!("プロバイダ `{name}` の形式を更新しました。"));
            }
            "on" => {
                row.enabled = true;
                self.note(&format!("プロバイダ `{name}` を有効にしました。"));
            }
            "off" => {
                row.enabled = false;
                self.note(&format!("プロバイダ `{name}` をオフにしました。"));
            }
            _ => {
                return self.say_hint(
                    "使い方: /provider <名前> [key <キー>|url <URL>|format <形式>|on|off]",
                );
            }
        }
        if let Err(e) = log10_host::config::save_table(&home, &rows) {
            self.say_hint(&e);
        }
    }

    /// The effort choices for `model`; `off` only where the table says thinking can be disabled.
    fn open_effort_picker(&mut self, model: &str) {
        let off = self.table.info(model).can_disable_thinking;
        let cur = self.effort.as_deref().unwrap_or("default");
        let items = [
            ("default", "既定 (プロバイダ既定)"),
            ("off", "off (考えない)"),
            ("low", "low"),
            ("medium", "medium"),
            ("high", "high"),
        ]
        .into_iter()
        .filter(|(v, _)| *v != "off" || off)
        .map(|(v, l)| {
            let l = if v == cur {
                format!("{l} (現在)")
            } else {
                l.to_owned()
            };
            (l, v.to_owned())
        })
        .collect();
        self.open(Pick::Effort, items);
    }

    /// Sets the session's effort by the Host's `/effort` front command.
    fn set_effort(&mut self, arg: &str) {
        let level = arg.trim();
        if !matches!(level, "default" | "off" | "low" | "medium" | "high") {
            return self.say_hint("effort は default / off / low / medium / high のいずれかです");
        }
        let Some(session) = self.session.clone() else {
            return self.say_hint("セッションがまだない");
        };
        if self.running {
            return self.say_hint("実行中は切り替えられない（Ctrl+C で止める）");
        }
        let parts = vec![Part::Text(format!("/effort {level}"))];
        self.send(Command::Submit { session, parts }, Req::Other);
        self.effort = (level != "default").then(|| level.to_owned());
        self.note(&format!(
            "推論の強さ (effort) を `{level}` に設定しました。"
        ));
    }

    // --- attachments ---

    /// A paste this large is attached as a text file instead of typed in.
    const PASTE_ATTACH: usize = 4 * 1024;

    /// Bytes read for an `@path` (the loop reads them) or a large paste, kept for the next send.
    pub fn attach(&mut self, name: String, data: Vec<u8>) {
        if data.len() > log10_host::transport::PUT_MAX {
            return self.say_hint(&format!("{name} は大きすぎて添付できない"));
        }
        let media = media_of(&name);
        self.attached.retain(|a| a.0 != name);
        self.attached.push((name, media.into(), data));
        self.dirty.mark(Dirty::Full);
    }

    // --- terminal events ---

    pub fn on_term(&mut self, ev: Term, now: Instant) {
        let rev = self.editor.rev;
        match ev {
            Term::Key(k) if k.kind != KeyEventKind::Release => self.key(k, now),
            Term::Paste(s) if self.picker.is_none() && s.len() > Self::PASTE_ATTACH => {
                let name = format!("paste-{}.txt", self.attached.len() + 1);
                self.attach(name, s.into_bytes());
            }
            Term::Paste(s) if self.picker.is_none() && !self.editor.insert(&sanitize(&s)) => {
                self.say_hint("貼り付けを 64 KiB で切った");
            }
            _ => {}
        }
        if self.editor.rev != rev {
            self.edited = true;
            self.list_sel = 0;
            if self.at_query().is_some() && self.files.is_none() {
                self.files = Some(Vec::new());
                self.effects.push(Effect::ListFiles);
            }
        }
        self.dirty.mark(Dirty::Full);
    }

    /// One line of the append-only fallback: `y`/`n` answer a waiting card, anything else is
    /// typed and sent.
    pub fn on_line(&mut self, line: &str, now: Instant) {
        let t = line.trim();
        let approval = self.head_card().is_some_and(|c| c.kind.is_approval());
        if approval && (t == "y" || t == "n") {
            let choice = if t == "y" {
                Choice::Allow
            } else {
                Choice::Deny
            };
            return self.answer(choice, Scope::Once);
        }
        self.editor.set(t);
        self.submit(now);
    }

    /// First press while a turn runs cancels it; otherwise a second press quits.
    pub fn interrupt(&mut self) {
        if self.running && !self.cancelling {
            self.cancel();
            self.say_hint("止めている · もう一度 Ctrl+C で終了");
            self.quit_armed = true;
        } else if self.quit_armed {
            self.quit = Some(if self.running { 130 } else { 0 });
        } else {
            self.quit_armed = true;
            self.say_hint("もう一度 Ctrl+C で終了");
        }
    }

    fn cancel(&mut self) {
        if let (true, Some(session)) = (
            self.running,
            self.active_session.clone().or_else(|| self.root.clone()),
        ) {
            self.cancelling = true;
            self.cancel_sent.get_or_insert_with(Instant::now);
            self.send(Command::Cancel { session }, Req::Other);
        }
    }

    /// When the screen gives up waiting for a cancelled turn to end.
    pub fn stuck_due(&self) -> Option<Instant> {
        self.cancel_sent
            .filter(|_| self.cancelling)
            .map(|t| t + STUCK)
    }

    /// The Host did not end a cancelled turn: free the screen so the person can go on.
    pub fn unstick(&mut self, now: Instant) {
        if self.stuck_due().is_some_and(|d| now >= d) {
            self.running = false;
            self.cancelling = false;
            self.cancel_sent = None;
            self.active_session = None;
            self.turn_started = None;
            self.flush_partial();
            self.fail("Host がこの回を止めないため、画面を解放した（/queue で送信待ちを送れる）");
            self.dirty.mark(Dirty::Full);
        }
    }

    fn key(&mut self, k: KeyEvent, now: Instant) {
        let m = k.modifiers;
        let (ctrl, alt, shift) = (
            m.contains(KeyModifiers::CONTROL),
            m.contains(KeyModifiers::ALT),
            m.contains(KeyModifiers::SHIFT),
        );
        if k.code == KeyCode::Char('c') && ctrl && !alt {
            return self.interrupt();
        }
        self.quit_armed = false;
        self.hint = None;
        if self.confirm_full {
            self.confirm_full = false;
            if k.code == KeyCode::Enter {
                self.restart(Some(Stance::Full), None);
            }
            return;
        }
        if let Some((_, op)) = self.ext_ask.take() {
            self.dirty.mark(Dirty::Full);
            if k.code == KeyCode::Char('y') && !ctrl && !alt {
                self.ext_do(op, true);
            }
            return;
        }
        if self.picker.is_some() {
            return self.picker_key(k);
        }
        if matches!(
            k.code,
            KeyCode::Up | KeyCode::Down | KeyCode::Esc | KeyCode::Tab
        ) || (k.code == KeyCode::Enter && !shift && !alt && !ctrl)
        {
            let items = self.list_items();
            if !items.is_empty() {
                match k.code {
                    KeyCode::Up => return self.list_sel = self.list_sel.saturating_sub(1),
                    KeyCode::Down => {
                        return self.list_sel = (self.list_sel + 1).min(items.len() - 1);
                    }
                    KeyCode::Esc => return self.list_closed = Some(self.editor.rev),
                    KeyCode::Tab => return self.accept_list(),
                    KeyCode::Enter => {
                        // A finished `/name` runs; anything shorter is completed first.
                        let done = self.slash_query().is_some_and(|q| {
                            items.get(self.list_sel).is_some_and(|(n, _, _)| *n == q)
                        });
                        if !done {
                            return self.accept_list();
                        }
                    }
                    _ => {}
                }
            }
        }
        // The card has the keys only while nothing is typed: it never takes focus from text,
        // and a key meant for the composer before the card appeared stays text.
        if self.editor.is_empty() && self.card_head.is_some() && !ctrl && !alt {
            let head = self.head_card();
            let n = head.map_or(0, |c| Self::buttons(c, self.asked.len()).len());
            let is_approval = head.is_some_and(|c| c.kind.is_approval());
            match k.code {
                KeyCode::Left => {
                    self.card_confirm = false;
                    return self.card_sel = self.card_sel.saturating_sub(1);
                }
                KeyCode::Right => {
                    self.card_confirm = false;
                    return self.card_sel = (self.card_sel + 1).min(n.saturating_sub(1));
                }
                KeyCode::Enter => return self.card_enter(now),
                KeyCode::Char('y') if !self.card_confirm && is_approval => {
                    return self.answer(Choice::Allow, Scope::Once);
                }
                KeyCode::Char('n') if !self.card_confirm && is_approval => {
                    return self.answer(Choice::Deny, Scope::Once);
                }
                KeyCode::Char('v') => return self.card_full = !self.card_full,
                KeyCode::Esc => {
                    self.card_confirm = false;
                    return self.card_full = false;
                }
                _ => self.card_confirm = false,
            }
        }
        let word = ctrl || alt;
        let e = &mut self.editor;
        match k.code {
            KeyCode::Char('d') if ctrl && !alt => {
                if e.is_empty() {
                    self.quit = Some(0);
                } else {
                    e.delete();
                }
            }
            KeyCode::Char('s') if ctrl && !alt => self.submit_with(now, true),
            KeyCode::Char('j') if ctrl && !alt => drop(e.insert("\n")),
            KeyCode::Char('a') if ctrl && !alt => e.home(),
            KeyCode::Char('e') if ctrl && !alt => e.end(),
            KeyCode::Char('o') if ctrl && !alt => match self.last_result.clone() {
                Some((title, blob)) => self.effects.push(Effect::Pager { title, blob }),
                None => self.say_hint("開ける結果がまだない"),
            },
            KeyCode::Char('g') if ctrl && !alt => self.effects.push(Effect::Editor),
            KeyCode::Char('r') if ctrl && !alt => {
                let items = e
                    .history()
                    .iter()
                    .rev()
                    .map(|h| (h.replace('\n', " ⏎ "), h.clone()))
                    .collect();
                self.open(Pick::History, items);
            }
            // Ctrl+Alt is AltGr on some layouts and produces text.
            KeyCode::Char(c) if ctrl == alt => drop(e.insert(c.encode_utf8(&mut [0; 4]))),
            KeyCode::Tab if !ctrl && !alt => {
                let next = match self.mode {
                    Mode::ReadOnly => Stance::Confirm,
                    Mode::Normal => Stance::Full,
                    Mode::Full => Stance::Read,
                };
                self.restart(Some(next), None);
            }
            KeyCode::BackTab => {
                let next = if self.mode == Mode::ReadOnly {
                    "normal"
                } else {
                    "read-only"
                };
                self.set_mode(next);
            }
            KeyCode::Enter if shift || alt => drop(e.insert("\n")),
            KeyCode::Enter => self.submit_with(now, ctrl),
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
            _ => {}
        }
    }

    fn picker_key(&mut self, k: KeyEvent) {
        let Some(p) = &mut self.picker else {
            return;
        };
        let n = p.shown().len();
        match k.code {
            KeyCode::Esc => self.picker = None,
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            // The list stays open: Enter turns the unit on or off and the list shows it.
            KeyCode::Enter if p.kind == Pick::Ext => {
                if let Some(v) = p.shown().get(p.sel).map(|x| x.1.clone()) {
                    self.pick(Pick::Ext, v);
                }
            }
            KeyCode::Enter | KeyCode::Tab => {
                let kind = p.kind;
                let v = p.shown().get(p.sel).map(|x| x.1.clone());
                self.picker = None;
                if let Some(v) = v {
                    self.pick(kind, v);
                }
            }
            KeyCode::Char('x') if p.kind == Pick::Agents => {
                if let Some(v) = p.shown().get(p.sel).map(|x| x.1.clone())
                    && !v.is_empty()
                {
                    self.send(
                        Command::Cancel {
                            session: SessionId(v),
                        },
                        Req::Other,
                    );
                }
            }
            KeyCode::Char(c @ ('m' | 's' | 'a' | 'd'))
                if p.kind == Pick::Ext && k.modifiers.contains(KeyModifiers::ALT) =>
            {
                if let Some(v) = p.shown().get(p.sel).map(|x| x.1.clone()) {
                    self.ext_key(c, v);
                }
            }
            KeyCode::Backspace => {
                p.query.pop();
                p.sel = 0;
            }
            KeyCode::Char(c) if p.kind != Pick::Agents => {
                p.query.push(c);
                p.sel = 0;
            }
            _ => {}
        }
    }

    fn submit(&mut self, now: Instant) {
        self.submit_with(now, false);
    }

    fn submit_with(&mut self, now: Instant, interrupt: bool) {
        let text = self.editor.text();
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        // While a question waits, what is typed answers it (a `/` command still runs).
        if self.question().is_some() && !t.starts_with('/') {
            let t = t.to_owned();
            self.editor.take();
            return self.record(t, now);
        }
        if let Some(rest) = t.strip_prefix('/')
            && !rest.starts_with('/')
        {
            let (name, arg) = rest
                .split_once(char::is_whitespace)
                .map_or((rest, ""), |(a, b)| (a, b.trim()));
            if OPS.iter().any(|(n, _)| *n == name) {
                let (name, arg) = (name.to_owned(), arg.to_owned());
                self.editor.take();
                return self.op(&name, &arg);
            }
        }
        let text = match t.strip_prefix("//") {
            Some(r) => format!("/{r}"),
            None => text.trim_end().to_owned(),
        };
        if self.running {
            let Some(session) = self.session.clone() else {
                return;
            };
            self.editor.take();
            let item = Queued {
                session,
                text,
                files: std::mem::take(&mut self.attached),
            };
            if interrupt {
                self.queue.push_front(item);
                self.cancel();
            } else {
                self.queue.push_back(item);
            }
        } else {
            self.submit_text(text, now);
        }
    }

    fn op(&mut self, name: &str, arg: &str) {
        match name {
            "resume" if arg.is_empty() => self.effects.push(Effect::ListSessions),
            "resume" => self.pick(Pick::Resume, arg.to_owned()),
            "model" if arg.is_empty() => self.open_model_picker(),
            "model" => {
                self.restart(None, Some(arg.to_owned()));
            }
            "provider" | "connect" if arg.is_empty() => self.open_provider_picker(),
            "provider" | "connect" => self.provider_cmd(arg),
            "ext" => self.ext_cmd(arg),
            "effort" if arg.is_empty() => {
                let model = self.model.clone();
                self.open_effort_picker(&model);
            }
            "effort" => self.set_effort(arg),
            "mode" if arg.is_empty() => {
                let items = [
                    ("読取 — 読むだけ", "read-only"),
                    ("確認 — 書き込みと実行の前に聞く", "normal"),
                    ("全権 — 聞かずに書き込み・実行する", "full"),
                ];
                let items = items
                    .iter()
                    .map(|(l, v)| ((*l).to_owned(), (*v).to_owned()))
                    .collect();
                self.open(Pick::Mode, items);
            }
            "mode" => self.set_mode(arg),
            "agents" => {
                let mut items = Vec::new();
                for t in self.fleet.iter().flat_map(|r| &r.tasks) {
                    let st = match t.status {
                        Status::Working => "走",
                        Status::Submitted => "待",
                        Status::Completed => "済",
                        Status::Failed => "失敗",
                        Status::Canceled => "止",
                    };
                    let line = format!(
                        "{st}  {} · {:?} {} · {} tok · {}s",
                        sanitize(&t.name),
                        t.tier,
                        sanitize(&t.model),
                        t.tokens,
                        t.elapsed_ms / 1000
                    );
                    items.push((line, t.session.0.clone()));
                }
                if !items.is_empty() && self.session != self.root {
                    items.insert(0, ("← 元のセッション".into(), String::new()));
                }
                self.open(Pick::Agents, items);
            }
            "new" if self.running => self.say_hint("実行中（Ctrl+C で止める）"),
            "new" => self.new_session(),
            "queue" => {
                let items = self
                    .queue
                    .iter()
                    .enumerate()
                    .flat_map(|(i, q)| {
                        [("i", "割り込み"), ("e", "編集"), ("x", "取り消し")].map(
                            |(key, action)| {
                                (
                                    format!(
                                        "{}. [{action}] {}",
                                        i + 1,
                                        sanitize(q.text.lines().next().unwrap_or_default())
                                    ),
                                    format!("{i}:{key}"),
                                )
                            },
                        )
                    })
                    .collect();
                self.open(Pick::Queue, items);
            }
            "cancel" => self.cancel(),
            "stats" | "diff" if !self.part_on(name) => {
                self.say_hint(&format!("{name} は無効（/ext で有効にできる）"));
            }
            "diff" => self.diff(arg),
            "stats" => match self.stats.clone() {
                Some(s) => {
                    for line in stats_lines(&s) {
                        self.note(&line);
                    }
                }
                None => self.say_hint("統計がまだ届いていない"),
            },
            "help" => {
                for (n, d) in OPS {
                    self.note(&format!("/{n:<8} {d}"));
                }
                self.note(
                    "Enter 送信待ち · Ctrl+Enter / Ctrl+S 割り込み · /queue 送信待ちを操作 · Shift+Enter/Ctrl+J 改行 · ↑ 履歴 · Ctrl+R 履歴の検索 · \
                     Ctrl+G 外部エディタ · Tab 権限切替 · Ctrl+O 直前の結果 · Ctrl+C 止める/終了",
                );
                self.note("札: ←→ で選び Enter · 入力欄が空なら y 許可 / n 拒否 · v 全文");
            }
            "quit" => self.quit = Some(0),
            _ => {}
        }
    }

    fn submit_text(&mut self, text: String, now: Instant) {
        let Some(session) = self.session.clone() else {
            return self.say_hint("セッションがまだない");
        };
        // Saved before the host accepts; the file goes only after the host says yes.
        if let Some(home) = self.home.as_deref()
            && let Err(e) = draft_save(home, &self.editor.text())
        {
            return self.say_hint(&format!("送れない（下書きを保存できない: {e}）"));
        }
        self.editor.take();
        let files = std::mem::take(&mut self.attached);
        self.start_queued(
            Queued {
                session,
                text,
                files,
            },
            now,
        );
    }

    pub fn queued_count(&self) -> usize {
        self.queue.len()
    }

    fn next_queued(&mut self, now: Instant) {
        if let Some(item) = self.queue.pop_front() {
            if self.picker.as_ref().is_some_and(|p| p.kind == Pick::Queue) {
                self.picker = None;
            }
            self.start_queued(item, now);
        }
    }

    fn start_queued(&mut self, item: Queued, now: Instant) {
        let Queued {
            session,
            text,
            files,
        } = item;
        self.inflight = Some(text.clone());
        self.active_session = Some(session.clone());
        self.running = true;
        self.turn_started.get_or_insert(now);
        let mut parts = vec![Part::Text(text)];
        // Each attachment's bytes go first (`Put`); the message names them by their hash.
        for (name, media, data) in files {
            let blob = Blob(*blake3::hash(&data).as_bytes());
            self.send(Command::Put { data }, Req::Other);
            parts.push(Part::Attachment { blob, media, name });
        }
        self.send(Command::Submit { session, parts }, Req::Submit);
    }
}

/// One file change of the session: an `edit` (its old and new text) or a `write`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub path: String,
    pub old: String,
    pub new: String,
    /// A whole file written (`old` is not known).
    pub whole: bool,
}

impl Changed {
    fn of(tool: &str, args: &Value) -> Option<Self> {
        let s = |k: &str| arg(args, &[k]).unwrap_or_default().to_owned();
        let path = arg(args, &["path", "file_path"])?.to_owned();
        match tool {
            "edit" => Some(Self {
                path,
                old: s("old_string"),
                new: s("new_string"),
                whole: false,
            }),
            "write" => Some(Self {
                path,
                old: String::new(),
                new: s("content"),
                whole: true,
            }),
            _ => None,
        }
    }
}

/// The screen-part units the state table turns off (built in, so on unless a row says off).
fn parts_off(home: Option<&Path>) -> Vec<String> {
    let Some(h) = home else {
        return Vec::new();
    };
    log10_host::ext::state(&log10_host::tool::FsHome(h.to_path_buf()))
        .into_iter()
        .filter(|(id, r)| ["stats", "diff"].contains(&id.as_str()) && r.enabled == Some(false))
        .map(|(id, _)| id)
        .collect()
}

/// `/diff` and the stats lines (extensions.md §6.7).
impl App {
    pub fn part_on(&self, id: &str) -> bool {
        !self.parts_off.iter().any(|p| p == id)
    }

    /// `/diff`: the files this session changed; `/diff PATH`: that file's changes.
    fn diff(&mut self, arg: &str) {
        if self.changed.is_empty() {
            return self.say_hint("このセッションはまだファイルを変えていない");
        }
        let n = |s: &str| s.lines().count();
        if arg.is_empty() {
            let mut files: Vec<(String, usize, usize)> = Vec::new();
            for c in &self.changed {
                match files.iter_mut().find(|f| f.0 == c.path) {
                    Some(f) => {
                        f.1 += n(&c.new);
                        f.2 += n(&c.old);
                    }
                    None => files.push((c.path.clone(), n(&c.new), n(&c.old))),
                }
            }
            for (p, a, r) in files {
                self.note(&format!("{} +{a} −{r}", sanitize(&p)));
            }
            return self.note("（/diff <ファイル> で中身）");
        }
        let mine: Vec<Changed> = self
            .changed
            .iter()
            .filter(|c| c.path == arg || c.path.ends_with(&format!("/{arg}")))
            .cloned()
            .collect();
        if mine.is_empty() {
            return self.say_hint(&format!("{arg} は変わっていない"));
        }
        for c in mine {
            self.note(&format!(
                "── {}{}",
                sanitize(&c.path),
                if c.whole {
                    "（全体を書いた）"
                } else {
                    ""
                }
            ));
            for l in c.old.lines() {
                self.note(&format!("- {}", sanitize(l)));
            }
            for l in c.new.lines() {
                self.note(&format!("+ {}", sanitize(l)));
            }
        }
    }
}

/// Runs `f`'s future on a runtime of its own in another thread (the TUI's own runtime is busy
/// drawing): the build's units and the secrets store are async.
fn blocking<T: Send>(f: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|s| s.spawn(f).join().ok())
}

fn on_runtime<T>(fut: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    tokio::task::LocalSet::new().block_on(&rt, fut)
}

/// `/ext` (extensions.md §3.2): the units as `log10 ext list` shows them, by keystroke. What
/// raises trust (approving, turning on a unit that brings code, turning off one that votes) waits
/// for `y` from the person at this terminal.
impl App {
    fn ext_units(&mut self) -> Result<(PathBuf, Vec<log10_host::ext::Manifest>), String> {
        let home = self.home.clone().ok_or("home が未設定です")?;
        if self.ext_builtins.is_none() {
            let h = home.clone();
            let b = blocking(move || on_runtime(crate::builtin_units(&h)))
                .ok_or("拡張の一覧を作れませんでした")??;
            self.ext_builtins = Some(b);
        }
        Ok((home, self.ext_builtins.clone().unwrap_or_default()))
    }

    fn ext_rows(&mut self) -> Result<Vec<log10_ui::msg::ExtRow>, String> {
        let (home, b) = self.ext_units()?;
        Ok(crate::ext_cmd::rows(&home, &b))
    }

    fn open_ext_picker(&mut self) {
        let rows = match self.ext_rows() {
            Ok(r) => r,
            Err(e) => return self.say_hint(&e),
        };
        let query = self.picker.as_ref().map(|p| p.query.clone());
        let items = rows
            .iter()
            .map(|r| {
                let state = if r.pending.is_some() {
                    "承認待ち"
                } else if r.tampered {
                    "書き換えられた"
                } else if r.active {
                    "有効"
                } else if r.enabled {
                    "止まっている"
                } else {
                    "無効"
                };
                let kind = if r.front {
                    "画面"
                } else if r.builtin {
                    "組み込み"
                } else {
                    "入れた"
                };
                let model = if r.model {
                    ""
                } else {
                    " · モデルに見せない"
                };
                (
                    format!("{} [{kind}] {state}{model} — {}", r.id, r.description),
                    r.id.clone(),
                )
            })
            .collect();
        self.open(Pick::Ext, items);
        if let (Some(p), Some(q)) = (&mut self.picker, query) {
            p.query = q;
        }
    }

    /// Runs one operation; `person`: the person said `y` to it here.
    fn ext_do(&mut self, op: log10_ui::msg::ExtOp, person: bool) {
        use log10_host::ext::{self, Who};
        use log10_ui::msg::ExtOp;
        let rows = match self.ext_rows() {
            Ok(r) => r,
            Err(e) => return self.say_hint(&e),
        };
        let Ok((home, b)) = self.ext_units() else {
            return;
        };
        let row = |id: &str| rows.iter().find(|r| r.id == id).cloned();
        let ask = |q: String, op: ExtOp| Err(Box::new((q, op)));
        let done: Result<String, Box<(String, ExtOp)>> = match op.clone() {
            ExtOp::Enable { id, on } => {
                let Some(r) = row(&id) else { return };
                let need = if on { r.code } else { r.votes };
                if need && !person {
                    ask(
                        if on {
                            format!(
                                "{id} を有効にする？ 動くもの（{}）を持ち込む。y で確定",
                                r.brings.join("、")
                            )
                        } else {
                            format!(
                                "{id} を無効にする？ この拡張が締めていた確認が外れる。y で確定"
                            )
                        },
                        op,
                    )
                } else {
                    let who = if need { Who::Person } else { Who::Front };
                    ext::set_enabled(&home, &b, who, &id, on)
                        .map(|()| {
                            format!(
                                "{id}: {}（新しいセッションから）",
                                if on { "有効" } else { "無効" }
                            )
                        })
                        .map_err(|e| Box::new((e, ExtOp::List)))
                }
            }
            ExtOp::Model { id, on } => ext::set_model(&home, &b, &id, on)
                .map(|()| format!("{id}: モデルに{}", if on { "見せる" } else { "見せない" }))
                .map_err(|e| Box::new((e, ExtOp::List))),
            ExtOp::Approve { id, hash } if !person => {
                let Some(r) = row(&id) else { return };
                match crate::ext_cmd::card(&home, &r, &hash) {
                    Ok(c) => ask(format!("{} — y で承認", c.replace('\n', " · ")), op),
                    Err(e) => Err(Box::new((e, ExtOp::List))),
                }
            }
            ExtOp::Approve { id, hash } => ext::approve(
                &home,
                &b,
                &id,
                &hash,
                &log10_ext::units::home_checker(&home),
            )
            .map(|()| format!("{id} を承認した（新しいセッションから）"))
            .map_err(|e| Box::new((e, ExtOp::List))),
            ExtOp::Remove { id } => {
                let (h, bb, i) = (home.clone(), b.clone(), id.clone());
                blocking(move || {
                    on_runtime(async {
                        let s = log10_secrets::OsSecrets::open("log10");
                        ext::remove_unit(&h, &bb, &i, &s).await
                    })
                })
                .unwrap_or_else(|| Err("止まりました".into()))
                .map(|()| format!("{id} を消した"))
                .map_err(|e| Box::new((e, ExtOp::List)))
            }
            ExtOp::Set { id, key, value } => {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                let (h, bb) = (home.clone(), b.clone());
                let (i, k) = (id.clone(), key.clone());
                blocking(move || {
                    on_runtime(async {
                        let s = log10_secrets::OsSecrets::open("log10");
                        let cx = crate::ext_cmd::Ctx {
                            builtins: &bb,
                            approvals: &|_| None,
                            secrets: &s,
                            confirm: &|_| false,
                            check: &|_| Ok(Default::default()),
                            get: &crate::ext_cmd::Offline,
                        };
                        crate::ext_cmd::set(&h, &cx, &i, &k, &text).await
                    })
                })
                .unwrap_or_else(|| Err("止まりました".into()))
                .map(|()| format!("{id} の {key} を設定した"))
                .map_err(|e| Box::new((e, ExtOp::List)))
            }
            // Adding is `/ext add <source>`; updating, `log10 ext update`.
            ExtOp::List
            | ExtOp::AddFolder
            | ExtOp::AddZip
            | ExtOp::Add { .. }
            | ExtOp::Update { .. } => Ok(String::new()),
        };
        match done {
            Ok(s) => {
                self.parts_off = parts_off(Some(&home));
                if self.picker.as_ref().is_some_and(|p| p.kind == Pick::Ext) {
                    self.open_ext_picker();
                }
                if !s.is_empty() {
                    self.say_hint(&s);
                }
            }
            Err(b) => match *b {
                (q, ExtOp::List) => self.say_hint(&q),
                ask => {
                    self.ext_ask = Some(ask);
                    self.dirty.mark(Dirty::Full);
                }
            },
        }
    }

    /// Alt+m, Alt+s, Alt+a, Alt+d on the selected unit.
    fn ext_key(&mut self, c: char, id: String) {
        use log10_ui::msg::ExtOp;
        let Some(r) = self
            .ext_rows()
            .ok()
            .and_then(|rs| rs.into_iter().find(|r| r.id == id))
        else {
            return;
        };
        match c {
            'm' => self.ext_do(ExtOp::Model { id, on: !r.model }, false),
            'a' => match r.pending {
                Some(hash) => self.ext_do(ExtOp::Approve { id, hash }, false),
                None => self.say_hint("承認を待つバージョンはない。追加は /ext add <フォルダ>"),
            },
            'd' => self.ext_do(ExtOp::Remove { id }, false),
            's' => {
                self.picker = None;
                let keys: Vec<String> = r
                    .settings
                    .iter()
                    .map(|s| format!("{}（{}）", s.key, s.kind))
                    .collect();
                if keys.is_empty() {
                    return self.say_hint(&format!("{id} に設定の項目はない"));
                }
                self.editor.set(&format!("/ext set {id} "));
                self.say_hint(&format!("項目: {}", keys.join("、")));
            }
            _ => {}
        }
    }

    /// `/ext`, `/ext set ID KEY VALUE`, `/ext add DIR`.
    fn ext_cmd(&mut self, arg: &str) {
        use log10_ui::msg::ExtOp;
        let mut it = arg.split_whitespace();
        match it.next() {
            None => self.open_ext_picker(),
            Some("set") => {
                let (Some(id), Some(key)) = (it.next(), it.next()) else {
                    return self.say_hint("使い方: /ext set <id> <項目> <値>");
                };
                let value: String = it.collect::<Vec<_>>().join(" ");
                self.ext_do(
                    ExtOp::Set {
                        id: id.into(),
                        key: key.into(),
                        value: Value::String(value),
                    },
                    false,
                );
            }
            Some("add") => {
                // Typed here by the person: a folder, a zip, github:OWNER/NAME or official:ID.
                let source = it.collect::<Vec<_>>().join(" ");
                let added = self.ext_units().and_then(|(home, b)| {
                    blocking(move || {
                        on_runtime(async {
                            let get =
                                log10_host::fetch::HttpFetch::new().map_err(|e| e.to_string())?;
                            let check = log10_ext::units::home_checker(&home);
                            log10_host::install::add(&home, &b, &source, &get, &check)
                                .await
                                .map(|a| (a.id, a.hash))
                        })
                    })
                    .unwrap_or_else(|| Err("止まりました".into()))
                });
                match added {
                    Ok((id, _)) => {
                        self.open_ext_picker();
                        self.say_hint(&format!("{id} を入れた。承認するまで何も読まない（Alt+a）"));
                    }
                    Err(e) => self.say_hint(&e),
                }
            }
            Some(_) => {
                self.say_hint("使い方: /ext · /ext set <id> <項目> <値> · /ext add <フォルダ>")
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;
    use log10_proto::{
        Call, CallId, InstanceKey, InstanceView, Item, Json, Labels, RequestId, ScopeKey, Seq,
        Target, Touch, Usage,
    };

    fn key(code: KeyCode, m: KeyModifiers) -> Term {
        Term::Key(KeyEvent {
            code,
            modifiers: m,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    fn press(a: &mut App, code: KeyCode, now: Instant) {
        a.on_term(key(code, KeyModifiers::NONE), now);
    }

    fn typ(a: &mut App, s: &str) {
        for c in s.chars() {
            press(a, KeyCode::Char(c), Instant::now());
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

    fn sid() -> SessionId {
        SessionId("s1".into())
    }

    /// `/ext` by keystroke: add, approve (only after `y`), toggle, model, remove.
    #[test]
    fn ext_list_approves_on_y_and_toggles_by_key() {
        let h = home("ext");
        let src = h.join("src").join("acme");
        std::fs::create_dir_all(src.join("tools")).unwrap();
        std::fs::write(
            src.join("tools/acme-hello.toml"),
            "name = \"acme-hello\"\ndescription = \"Say hello\"\ncommand = \"echo hello\"\n",
        )
        .unwrap();
        std::fs::write(src.join("extension.toml"), "id = \"acme\"").unwrap();
        let mut a = App::new("/w".into(), "~/w".into(), "m".into(), Some(h.clone()));
        let alt =
            |a: &mut App, c| a.on_term(key(KeyCode::Char(c), KeyModifiers::ALT), Instant::now());
        let row = |a: &mut App| {
            a.ext_rows()
                .unwrap()
                .into_iter()
                .find(|r| r.id == "acme")
                .unwrap()
        };
        a.op("ext", &format!("add {}", src.display()));
        assert!(row(&mut a).pending.is_some());
        typ(&mut a, "acme");
        alt(&mut a, 'a');
        assert!(a.ext_ask.is_some(), "the card waits for y");
        press(&mut a, KeyCode::Char('n'), Instant::now());
        assert!(
            row(&mut a).approved.is_none(),
            "anything but y approves nothing"
        );
        alt(&mut a, 'a');
        press(&mut a, KeyCode::Char('y'), Instant::now());
        let r = row(&mut a);
        assert!(r.active && r.pending.is_none(), "{r:?}");
        // Off needs no y; on again (it brings a tool) does.
        press(&mut a, KeyCode::Enter, Instant::now());
        assert!(!row(&mut a).enabled);
        press(&mut a, KeyCode::Enter, Instant::now());
        assert!(a.ext_ask.is_some());
        press(&mut a, KeyCode::Char('y'), Instant::now());
        assert!(row(&mut a).enabled);
        alt(&mut a, 'm');
        assert!(!row(&mut a).model);
        std::fs::remove_dir_all(&h).ok();
    }

    /// Started, with session `s1` on screen and nothing left to send.
    fn ready(h: Option<PathBuf>) -> App {
        let mut a = App::new("/w".into(), "~/w".into(), "m".into(), h);
        a.start();
        let start = a
            .out
            .iter()
            .find(|e| matches!(e.cmd, Command::Start { .. }));
        let id = start.unwrap().id;
        a.reqs.insert(id, Req::Start(Some(sid())));
        a.on_host(Event::Reply { id, result: Ok(()) }, Instant::now());
        a.out.clear();
        a.commit.clear();
        a.dirty = Dirty::No;
        a
    }

    fn item(a: &mut App, seq: u64, entry: Entry, now: Instant) {
        a.on_host(
            Event::Delta {
                topic: Topic::Session(sid()),
                seq: Seq(seq + 1),
                change: Box::new(Change::Item(Item {
                    seq: Seq(seq),
                    entry,
                })),
            },
            now,
        );
    }

    fn texts(a: &mut App) -> Vec<String> {
        a.commit.drain(..).map(|l| l.text()).collect()
    }

    fn turn(text: &str, calls: Vec<Call>) -> Entry {
        Entry::Turn {
            text: text.into(),
            reasoning: Vec::new(),
            calls,
            usage: Usage {
                input: 100,
                output: 5,
                cost_micros: 30_000,
                ..Usage::default()
            },
            model: "m".into(),
        }
    }

    fn card(count: u32) -> CardView {
        let touch = Touch {
            target: Target("net:crates.io".into()),
            class: log10_proto::Class::Read,
        };
        CardView {
            request: RequestId("r".into()),
            root: sid(),
            kind: log10_proto::CardKind::Approval,
            scope: ScopeKey {
                tool: "bash".into(),
                target: touch.target.clone(),
                class: touch.class,
            },
            labels: Labels::default(),
            instances: vec![InstanceView {
                key: InstanceKey("k".into()),
                touch,
                details: vec!["cargo test -p log10-host egress".into()],
                more: 0,
                count,
                scopes: vec![Scope::Once, Scope::Session, Scope::Always],
                roles: Vec::new(),
                human: true,
            }],
        }
    }

    fn answers(a: &App) -> Vec<(Choice, Scope)> {
        a.out
            .iter()
            .filter_map(|e| match &e.cmd {
                Command::Answer { choice, scope, .. } => Some((*choice, *scope)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn draft_round_trip_and_removal() {
        let h = home("draft");
        assert_eq!(draft_load(&h), None);
        draft_save(&h, "half a thought\nline 2").unwrap();
        let a = App::new("/w".into(), String::new(), "m".into(), Some(h.clone()));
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
        press(&mut a, KeyCode::Enter, Instant::now());
        assert!(a.running && a.editor.is_empty());
        assert_eq!(
            draft_load(&h).as_deref(),
            Some("hello"),
            "saved before accepted"
        );
        let id = a.out[0].id;
        a.on_host(Event::Reply { id, result: Ok(()) }, Instant::now());
        assert_eq!(draft_load(&h), None, "deleted after the accept");
        a.on_host(
            Event::TurnDone {
                session: sid(),
                outcome: TurnEnd::Done,
            },
            Instant::now(),
        );
        typ(&mut a, "again");
        a.out.clear();
        press(&mut a, KeyCode::Enter, Instant::now());
        let id = a.out[0].id;
        a.on_host(
            Event::Reply {
                id,
                result: Err("busy".into()),
            },
            Instant::now(),
        );
        assert!(!a.running);
        assert_eq!(a.editor.text(), "again", "a refused text comes back");
    }

    #[test]
    fn a_goal_entry_sets_and_clears_the_shown_goal() {
        let mut a = ready(None);
        let now = Instant::now();
        let goal = |t: Option<&str>| {
            Entry::Admin(Box::new(Admin::Goal {
                text: t.map(str::to_owned),
            }))
        };
        item(&mut a, 1, goal(Some("ship v2")), now);
        assert_eq!(a.goal.as_deref(), Some("ship v2"));
        item(&mut a, 2, goal(None), now);
        assert_eq!(a.goal, None);
    }

    #[test]
    fn streaming_commits_closed_paragraphs_and_the_turn_the_rest_once() {
        let mut a = ready(None);
        let now = Instant::now();
        let part = |a: &mut App, t: &str| {
            a.on_host(
                Event::Partial {
                    session: sid(),
                    text: t.into(),
                },
                now,
            );
        };
        part(&mut a, "First para");
        assert!(a.commit.is_empty() && a.dirty == Dirty::Text);
        assert_eq!(a.streaming(), "First para");
        part(&mut a, "graph.\n\nSecond");
        assert_eq!(texts(&mut a), ["First paragraph.", ""]);
        assert_eq!(a.streaming(), "Second");
        item(
            &mut a,
            1,
            turn("First paragraph.\n\nSecond one.", Vec::new()),
            now,
        );
        assert_eq!(
            texts(&mut a),
            ["Second one."],
            "only what was not committed"
        );
        assert_eq!(a.streaming(), "");
        assert_eq!((a.context, a.cost_micros), (105, 30_000));
        // A resync snapshot repeats seen items; they are not shown again.
        a.on_host(
            Event::Snapshot {
                topic: Topic::Session(sid()),
                seq: Seq(3),
                state: State::Session(vec![Item {
                    seq: Seq(1),
                    entry: turn("First paragraph.\n\nSecond one.", Vec::new()),
                }]),
            },
            now,
        );
        assert!(a.commit.is_empty());
    }

    /// `/stats` words the Host's numbers; an unknown price stays "—".
    #[test]
    fn stats_lines_show_children_and_an_unknown_cost_as_a_dash() {
        use log10_proto::{Spent, Stats};
        let own = Spent {
            model: "m".into(),
            rounds: 2,
            usage: Usage {
                input: 250,
                output: 10,
                cache_read: 750,
                ..Usage::default()
            },
            cost_micros: Some(1_120),
            ..Spent::new(sid())
        };
        let child = Spent {
            name: "task".into(),
            cost_micros: None,
            ..Spent::new(SessionId("c".into()))
        };
        let s = Stats {
            own: own.clone(),
            children: vec![child],
            total: Spent {
                cost_micros: None,
                ..own
            },
        };
        let l = stats_lines(&s);
        assert_eq!(l.len(), 3);
        assert!(l[0].contains("往復 2") && l[0].contains("(75%)") && l[0].contains("$0.0011"));
        assert!(l[1].starts_with("task") && l[1].ends_with("—"));
        assert!(l[2].starts_with("合計") && l[2].ends_with("—"));
    }

    /// A stream that broke and is asked again: the broken half is not shown twice.
    #[test]
    fn a_partial_reset_drops_the_broken_attempt() {
        let mut a = ready(None);
        let now = Instant::now();
        let part = |a: &mut App, t: &str| {
            a.on_host(
                Event::Partial {
                    session: sid(),
                    text: t.into(),
                },
                now,
            );
        };
        part(&mut a, "half an ans");
        a.on_host(Event::PartialReset { session: sid() }, now);
        assert_eq!(a.streaming(), "");
        assert!(a.commit.is_empty(), "nothing was in the scrollback yet");
        part(&mut a, "Whole answer.");
        item(&mut a, 1, turn("Whole answer.", Vec::new()), now);
        assert_eq!(texts(&mut a), ["Whole answer."]);
    }

    /// `/diff` lists what the session changed; the `diff` and `stats` units off hide them.
    #[test]
    fn diff_lists_changes_and_screen_parts_turn_off() {
        let h = home("parts");
        let mut a = ready(Some(h.clone()));
        let t0 = Instant::now();
        let call = |id: &str, tool: &str, args: &str| Call {
            id: CallId(id.into()),
            tool: tool.into(),
            args: Json(args.into()),
        };
        item(
            &mut a,
            1,
            turn(
                "",
                vec![
                    call(
                        "1",
                        "edit",
                        r#"{"path":"src/a.rs","old_string":"x","new_string":"y\nz"}"#,
                    ),
                    call("2", "write", r#"{"path":"b.md","content":"hi"}"#),
                    call(
                        "3",
                        "edit",
                        r#"{"path":"c.rs","old_string":"q","new_string":"r"}"#,
                    ),
                ],
            ),
            t0,
        );
        let result = |call: &str, status| Entry::Result {
            call: CallId(call.into()),
            status,
            body: Blob([0; 32]),
            display: None,
            labels: Labels::default(),
            rules: Vec::new(),
        };
        item(&mut a, 2, result("1", Outcome::Ok), t0);
        item(&mut a, 3, result("2", Outcome::Ok), t0);
        item(&mut a, 4, result("3", Outcome::Error), t0);
        texts(&mut a);
        a.op("diff", "");
        let t = texts(&mut a);
        assert!(t.iter().any(|l| l == "src/a.rs +2 −1"), "{t:?}");
        assert!(t.iter().any(|l| l == "b.md +1 −0"), "{t:?}");
        assert!(
            !t.iter().any(|l| l.starts_with("c.rs")),
            "a failed edit changed nothing"
        );
        a.op("diff", "a.rs");
        assert!(texts(&mut a).contains(&"+ z".to_owned()));
        // Off in the state table: `/diff` and `/stats` say so, and print nothing.
        std::fs::write(
            h.join("extensions.json"),
            r#"{"diff":{"enabled":false,"model":true},"stats":{"enabled":false,"model":true}}"#,
        )
        .unwrap();
        a.parts_off = parts_off(Some(&h));
        assert!(!a.part_on("diff") && !a.part_on("stats"));
        a.op("diff", "");
        a.op("stats", "");
        assert!(texts(&mut a).is_empty());
        assert!(a.hint.as_deref().is_some_and(|h| h.contains("無効")));
        std::fs::remove_dir_all(&h).ok();
    }

    #[test]
    fn the_tool_line_commits_when_every_call_has_its_result() {
        let mut a = ready(None);
        let t0 = Instant::now();
        let call = |id: &str, tool: &str, args: &str| Call {
            id: CallId(id.into()),
            tool: tool.into(),
            args: Json(args.into()),
        };
        let calls = vec![
            call("1", "read", r#"{"path":"a.rs"}"#),
            call("2", "read", r#"{"path":"b.rs"}"#),
            call("3", "bash", r#"{"command":"cargo test\nmore"}"#),
        ];
        item(&mut a, 1, turn("", calls), t0);
        assert!(
            a.commit.is_empty() && a.calls.is_some(),
            "running: in the live region"
        );
        let result = |call: &str, status| Entry::Result {
            call: CallId(call.into()),
            status,
            body: Blob([0; 32]),
            display: None,
            labels: Labels::default(),
            rules: Vec::new(),
        };
        item(&mut a, 2, result("1", Outcome::Ok), t0);
        item(&mut a, 3, result("3", Outcome::Error), t0);
        assert!(a.commit.is_empty());
        item(
            &mut a,
            4,
            result("2", Outcome::Ok),
            t0 + Duration::from_millis(900),
        );
        let l = a.commit.pop().unwrap();
        assert_eq!(l.text(), "⋯ read ×2 · bash cargo test ✗");
        let right: String = l.right.iter().map(|c| c.0).collect();
        assert_eq!(right, "3回 · 0.9秒");
        assert!(l.cells.iter().any(|c| c.0 == 'b' && c.1.ink == Ink::Red));
        assert!(a.calls.is_none());
        press(&mut a, KeyCode::Char('o'), Instant::now());
        a.on_term(
            key(KeyCode::Char('o'), KeyModifiers::CONTROL),
            Instant::now(),
        );
        assert!(
            matches!(a.effects.last(), Some(Effect::Pager { title, .. }) if title == "read b.rs")
        );
    }

    #[test]
    fn three_questions_are_answered_one_by_one_and_sent_as_one_message() {
        let mut a = ready(None);
        let t0 = Instant::now();
        let q = |text: &str, opts: &[&str], multi: bool| Question {
            question: text.into(),
            options: opts.iter().map(|o| (*o).to_owned()).collect(),
            multi,
        };
        let mut c = card(1);
        c.instances.clear();
        c.kind = CardKind::Question {
            session: sid(),
            questions: vec![
                q("Which colour?", &["red", "blue"], false),
                q("Which sizes?", &["S", "M", "L"], true),
                q("Any note?", &[], false),
            ],
        };
        a.on_host(
            Event::Delta {
                topic: Topic::Attention,
                seq: Seq(1),
                change: Box::new(Change::Card(c)),
            },
            t0,
        );
        let later = t0;
        assert_eq!(a.question().map(|(k, n, _)| (k, n)), Some((1, 3)));
        // A button for the first, numbers for the second, words for the third (as lines, too).
        press(&mut a, KeyCode::Right, later);
        press(&mut a, KeyCode::Enter, later);
        assert_eq!(a.question().map(|(k, _, _)| k), Some(2));
        a.on_line("1,3", later);
        assert!(a.out.is_empty(), "nothing is sent before the last answer");
        a.on_line("ship it friday", later);
        let said: Vec<String> = a
            .out
            .iter()
            .filter_map(|e| match &e.cmd {
                Command::Submit { parts, .. } => match parts.first() {
                    Some(Part::Text(t)) => Some(t.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            [
                "Answers:\n1. Which colour? → blue\n2. Which sizes? → S, L\n3. Any note? → ship it friday"
            ]
        );
        assert!(a.asked.is_empty());
    }

    #[test]
    fn cards_answer_at_once_and_never_take_typed_text() {
        let mut a = ready(None);
        let t0 = Instant::now();
        a.on_host(
            Event::Delta {
                topic: Topic::Attention,
                seq: Seq(1),
                change: Box::new(Change::Card(card(1))),
            },
            t0,
        );
        // An answer goes out the moment the card is seen.
        press(&mut a, KeyCode::Enter, t0);
        assert_eq!(
            answers(&a),
            [(Choice::Allow, Scope::Once)],
            "no delay after the card appeared"
        );
        let mut d = ready(None);
        d.cards.push(card(1));
        d.sync_card();
        press(&mut d, KeyCode::Char('n'), t0);
        assert_eq!(answers(&d), [(Choice::Deny, Scope::Once)]);

        let mut b = ready(None);
        b.on_host(
            Event::Snapshot {
                topic: Topic::Attention,
                seq: Seq(1),
                state: State::Attention(vec![card(3)]),
            },
            t0,
        );
        assert_eq!(App::buttons(&b.cards[0], 0)[0].1, "1回だけ許可 (3)");
        // While text is typed, y and Enter belong to the composer.
        typ(&mut b, "my");
        assert_eq!(b.editor.text(), "my");
        press(&mut b, KeyCode::Backspace, t0);
        press(&mut b, KeyCode::Backspace, t0);
        // A wider scope asks again; Enter twice answers it.
        press(&mut b, KeyCode::Right, t0);
        press(&mut b, KeyCode::Enter, t0);
        assert!(b.card_confirm && answers(&b).is_empty());
        press(&mut b, KeyCode::Enter, t0);
        assert_eq!(answers(&b), [(Choice::Allow, Scope::Session)]);
        assert!(b.head_card().is_none());
    }

    #[test]
    fn slash_lists_ops_and_tools_and_runs_a_finished_name() {
        let mut a = ready(None);
        a.on_host(
            Event::Snapshot {
                topic: Topic::Tools(sid()),
                seq: Seq(0),
                state: State::Tools(vec![ToolInfo {
                    name: "read".into(),
                    summary: "Read a file".into(),
                    exposure: Exposure::Direct,
                    loaded: true,
                    group: "files".into(),
                    asks: false,
                }]),
            },
            Instant::now(),
        );
        typ(&mut a, "/");
        let names: Vec<String> = a.list_items().into_iter().map(|i| i.0).collect();
        assert_eq!(names.first().map(String::as_str), Some("resume"));
        typ(&mut a, "rea");
        let items = a.list_items();
        assert_eq!(items[0].0, "read", "{items:?}");
        assert_eq!(items[0].1, "道具");
        press(&mut a, KeyCode::Tab, Instant::now());
        assert_eq!(a.editor.text(), "/read ");
        assert!(a.recognised("/read") && !a.recognised("/nope"));
        a.editor.take();
        typ(&mut a, "/resume");
        press(&mut a, KeyCode::Enter, Instant::now());
        assert_eq!(a.effects, [Effect::ListSessions]);
        assert!(a.editor.is_empty());
        // Esc closes the list and nothing else.
        typ(&mut a, "/mo");
        press(&mut a, KeyCode::Esc, Instant::now());
        assert!(a.list_items().is_empty() && a.editor.text() == "/mo");
    }

    #[test]
    fn mode_cycles_without_full_and_full_asks_first() {
        let mut a = ready(None);
        a.on_term(key(KeyCode::BackTab, KeyModifiers::SHIFT), Instant::now());
        assert!(
            matches!(&a.out[0].cmd, Command::Start { mode: Some(Mode::ReadOnly), session, .. } if *session == sid())
        );
        a.out.clear();
        a.mode = Mode::ReadOnly;
        a.on_term(key(KeyCode::BackTab, KeyModifiers::SHIFT), Instant::now());
        assert!(matches!(
            &a.out[0].cmd,
            Command::Start {
                mode: Some(Mode::Normal),
                ..
            }
        ));
        a.out.clear();
        typ(&mut a, "/mode full");
        press(&mut a, KeyCode::Enter, Instant::now());
        assert!(a.confirm_full && a.out.is_empty());
        press(&mut a, KeyCode::Enter, Instant::now());
        assert!(matches!(
            &a.out[0].cmd,
            Command::Start {
                mode: Some(Mode::Full),
                ..
            }
        ));
    }

    #[test]
    fn tab_cycles_permissions_read_confirm_full() {
        let mut a = ready(None);
        a.out.clear();
        a.mode = Mode::Normal;
        press(&mut a, KeyCode::Tab, Instant::now());
        assert!(matches!(
            &a.out[0].cmd,
            Command::Start {
                mode: Some(Mode::Full),
                ..
            }
        ));
        a.out.clear();
        a.mode = Mode::Full;
        press(&mut a, KeyCode::Tab, Instant::now());
        assert!(matches!(
            &a.out[0].cmd,
            Command::Start {
                mode: Some(Mode::ReadOnly),
                ..
            }
        ));
        a.out.clear();
        a.mode = Mode::ReadOnly;
        press(&mut a, KeyCode::Tab, Instant::now());
        assert!(matches!(
            &a.out[0].cmd,
            Command::Start {
                mode: Some(Mode::Normal),
                ..
            }
        ));
    }

    #[test]
    fn enter_queues_and_ctrl_enter_cancels_before_dispatching_priority_message() {
        let mut app = App::new("/w".into(), "/w".into(), "m".into(), None);
        let id = SessionId("queue".into());
        app.root = Some(id.clone());
        app.session = Some(id.clone());
        let now = Instant::now();
        app.editor.set("first");
        press(&mut app, KeyCode::Enter, now);
        app.out.clear();
        app.editor.set("second");
        press(&mut app, KeyCode::Enter, now);
        assert!(app.out.is_empty());
        app.editor.set("urgent");
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL), now);
        assert!(matches!(
            app.out.pop().map(|p| p.cmd),
            Some(Command::Cancel { .. })
        ));
        app.on_host(
            Event::TurnDone {
                session: id.clone(),
                outcome: TurnEnd::Cancelled,
            },
            now,
        );
        assert!(
            matches!(&app.out.last().unwrap().cmd, Command::Submit { parts, .. }
            if matches!(parts.as_slice(), [Part::Text(s)] if s == "urgent"))
        );
        app.on_host(
            Event::TurnDone {
                session: id,
                outcome: TurnEnd::Done,
            },
            now,
        );
        assert!(
            matches!(&app.out.last().unwrap().cmd, Command::Submit { parts, .. }
            if matches!(parts.as_slice(), [Part::Text(s)] if s == "second"))
        );
    }

    fn effort_items(a: &App) -> Vec<String> {
        let p = a.picker.as_ref().unwrap();
        assert_eq!(p.kind, Pick::Effort);
        p.items.iter().map(|x| x.1.clone()).collect()
    }

    fn sent_effort(a: &App) -> Option<String> {
        a.out.iter().rev().find_map(|e| match &e.cmd {
            Command::Submit { parts, .. } => match parts.as_slice() {
                [Part::Text(t)] if t.starts_with("/effort ") => Some(t.clone()),
                _ => None,
            },
            _ => None,
        })
    }

    #[test]
    fn effort_is_chosen_apart_from_the_model() {
        let mut a = ready(None);
        a.pick(Pick::Model, "claude-sonnet-5-5".into());
        assert!(a.out.iter().any(
            |e| matches!(&e.cmd, Command::Start { model, .. } if model == "claude-sonnet-5-5")
        ));
        // Picking a model opens nothing more; `/effort` opens the effort picker.
        assert!(a.picker.is_none());
        a.model = "claude-sonnet-5-5".into();
        a.op("effort", "");
        assert_eq!(
            effort_items(&a),
            ["default", "off", "low", "medium", "high"]
        );
        press(&mut a, KeyCode::Down, Instant::now());
        press(&mut a, KeyCode::Down, Instant::now());
        press(&mut a, KeyCode::Enter, Instant::now());
        assert_eq!(sent_effort(&a).as_deref(), Some("/effort low"));
        // A model that cannot turn thinking off has no `off`; Esc leaves effort alone.
        let mut b = ready(None);
        b.model = "claude-opus-5-5".into();
        b.op("effort", "");
        assert_eq!(effort_items(&b), ["default", "low", "medium", "high"]);
        press(&mut b, KeyCode::Esc, Instant::now());
        assert!(b.picker.is_none() && sent_effort(&b).is_none());
    }

    #[test]
    fn effort_default_clears_and_off_is_accepted() {
        let mut a = ready(None);
        a.op("effort", "high");
        assert_eq!(a.effort.as_deref(), Some("high"));
        a.op("effort", "default");
        assert_eq!(a.effort, None);
        assert_eq!(sent_effort(&a).as_deref(), Some("/effort default"));
        a.op("effort", "off");
        assert_eq!(sent_effort(&a).as_deref(), Some("/effort off"));
    }

    #[test]
    fn ctrl_c_cancels_then_quits() {
        let mut a = ready(None);
        let ctrl_c = || key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        a.on_term(ctrl_c(), Instant::now());
        assert_eq!(a.quit, None, "the first press only arms");
        a.on_term(ctrl_c(), Instant::now());
        assert_eq!(a.quit, Some(0));
        let mut b = ready(None);
        typ(&mut b, "go");
        press(&mut b, KeyCode::Enter, Instant::now());
        b.out.clear();
        b.on_term(ctrl_c(), Instant::now());
        assert!(matches!(b.out[0].cmd, Command::Cancel { .. }) && b.quit.is_none());
        b.on_term(ctrl_c(), Instant::now());
        assert_eq!(b.quit, Some(130));
        // Esc never cancels.
        let mut c = ready(None);
        typ(&mut c, "go");
        press(&mut c, KeyCode::Enter, Instant::now());
        c.out.clear();
        press(&mut c, KeyCode::Esc, Instant::now());
        assert!(c.out.is_empty());
    }

    #[test]
    fn a_cancel_the_host_never_ends_frees_the_screen_after_the_limit() {
        let mut a = ready(None);
        typ(&mut a, "go");
        let t0 = Instant::now();
        press(&mut a, KeyCode::Enter, t0);
        assert!(
            a.running && a.stuck_due().is_none(),
            "no watchdog without Cancel"
        );
        a.interrupt();
        let due = a.stuck_due().expect("armed by Cancel");
        a.unstick(due - Duration::from_secs(1));
        assert!(a.running, "not before the limit");
        a.unstick(due);
        assert!(!a.running && !a.cancelling && a.stuck_due().is_none());
    }

    #[test]
    fn said_entries_show_the_user_and_hide_the_env() {
        let mut a = ready(None);
        let said = |speaker, t: &str| Entry::Said {
            speaker,
            parts: vec![Part::Text(t.into())],
            labels: Labels::default(),
        };
        let now = Instant::now();
        let sys = Speaker::System {
            from: "host".into(),
        };
        item(&mut a, 0, said(sys, "<env>cwd=/w</env>"), now);
        let op = Speaker::Operator {
            id: log10_proto::OperatorId("o".into()),
            role: RoleName("owner".into()),
        };
        item(&mut a, 1, said(op, "fix it\u{1b}[2J"), now);
        assert_eq!(texts(&mut a), ["", "› fix it"]);
    }

    #[test]
    #[ignore]
    fn perf_bench() {
        use std::hint::black_box;
        use std::io::Write;
        use std::time::Instant;
        let mut a = ready(None);
        let files: Vec<String> = (0..20_000)
            .map(|i| format!("crates/mod{}/src/file_{i}.rs", i % 50))
            .collect();
        a.files_listed(files);
        a.editor.insert("@file_12");
        let t0 = Instant::now();
        for _ in 0..50 {
            black_box(a.list_items().len());
            black_box(a.recognised("crates/mod1/src/file_1201.rs"));
        }
        let at_us = t0.elapsed().as_micros();

        let mut b = ready(None);
        let mut tail = String::from("```rust\n");
        for i in 0..400 {
            tail.push_str(&format!("let x_{i} = {i} + 1; // streaming line\n"));
        }
        let now = Instant::now();
        let t1 = Instant::now();
        for _ in 0..60 {
            b.partial = tail.clone();
            b.done = 0;
            b.on_host(
                Event::Partial {
                    session: SessionId("s".into()),
                    text: "delta".into(),
                },
                now,
            );
            black_box(crate::tui::view::live(&b, 120, 40, now));
        }
        let stream_us = t1.elapsed().as_micros();

        let big_page = "line of output in pager with enough chars to wrap nicely\n".repeat(15_000);
        let t2 = Instant::now();
        let wrapped = crate::tui::screen::wrap_page(&big_page, 80);
        for i in 0..30 {
            black_box(crate::tui::screen::page_from(&wrapped, 30, i * 10));
        }
        let page_us = t2.elapsed().as_micros();

        let mut out = std::io::stdout().lock();
        writeln!(out, "tui_at_20k_files (50x)             {at_us:>8} us").ok();
        writeln!(out, "tui_stream_live_400l (60x)         {stream_us:>8} us").ok();
        writeln!(out, "tui_pager_15k_lines (30x)          {page_us:>8} us").ok();
    }
}
