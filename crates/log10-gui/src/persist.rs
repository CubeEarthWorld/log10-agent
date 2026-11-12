//! Schema v2 of the display state that survives a restart: the open project, both layout trees
//! (contribution ids as strings), the per-session drafts of the last project, display preferences,
//! recent folders and the window rect (design §4/§R2, brief U8).
//! The file must be private before any byte is trusted, parsing is strict and canonical,
//! an invalid file is set aside and a fresh state keeps saving, and `Saver` coalesces writes
//! to at most one per 250 ms with a flush on close. Conversations, execution state and authority
//! are never stored here; a restored draft is only composer text.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

const VERSION: u32 = 2;
/// The largest state file accepted or written.
const LIMIT: u64 = 2 * 1024 * 1024;
/// Recently opened project folders kept.
const RECENT: usize = 8;
/// Saves are coalesced to at most one per this interval.
const QUIET: Duration = Duration::from_millis(250);

/// A layout tree pair as stored: the v2 encoding with contribution ids as strings. U1's `codec`
/// produces and consumes these; this module keeps them opaque.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Layout {
    pub root: Value,
    pub initial: Option<Value>,
}
/// One unsent draft, bound to its project, session and Log head.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draft {
    pub workspace: PathBuf,
    pub session: String,
    #[serde(default)]
    pub head: Option<u64>,
    pub text: String,
}
/// The window rect restored on the next launch (M5's fail-closed restart stays seamless).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Window {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Theme {
    #[default]
    System,
    Light,
    Dark,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Language {
    #[default]
    System,
    Ja,
    En,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Motion {
    #[default]
    System,
    Reduce,
}

impl From<crate::app::state::ThemePref> for Theme {
    fn from(p: crate::app::state::ThemePref) -> Self {
        match p {
            crate::app::state::ThemePref::System => Self::System,
            crate::app::state::ThemePref::Light => Self::Light,
            crate::app::state::ThemePref::Dark => Self::Dark,
        }
    }
}
impl From<Theme> for crate::app::state::ThemePref {
    fn from(t: Theme) -> Self {
        match t {
            Theme::System => Self::System,
            Theme::Light => Self::Light,
            Theme::Dark => Self::Dark,
        }
    }
}
impl From<crate::text::Choice> for Language {
    fn from(c: crate::text::Choice) -> Self {
        match c {
            crate::text::Choice::System => Self::System,
            crate::text::Choice::Ja => Self::Ja,
            crate::text::Choice::En => Self::En,
        }
    }
}
impl From<Language> for crate::text::Choice {
    fn from(l: Language) -> Self {
        match l {
            Language::System => Self::System,
            Language::Ja => Self::Ja,
            Language::En => Self::En,
        }
    }
}
impl From<crate::app::state::MotionPref> for Motion {
    fn from(p: crate::app::state::MotionPref) -> Self {
        match p {
            crate::app::state::MotionPref::System => Self::System,
            crate::app::state::MotionPref::Reduce => Self::Reduce,
        }
    }
}
impl From<Motion> for crate::app::state::MotionPref {
    fn from(m: Motion) -> Self {
        match m {
            Motion::System => Self::System,
            Motion::Reduce => Self::Reduce,
        }
    }
}

/// Persisted display preferences (schema v2). `text_size` is per mille of 100 %:
/// 900, 1000, 1150 or 1300.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Prefs {
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub language: Language,
    #[serde(default = "default_text_size")]
    pub text_size: u16,
    #[serde(default)]
    pub motion: Motion,
    #[serde(default = "default_toast_secs")]
    pub toast_secs: u8,
}
fn default_text_size() -> u16 {
    1000
}
fn default_toast_secs() -> u8 {
    6
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            language: Language::System,
            text_size: default_text_size(),
            motion: Motion::System,
            toast_secs: default_toast_secs(),
        }
    }
}
impl Prefs {
    /// The reducer's preference record, with `recent` as display text.
    pub fn to_state(&self, recent: Vec<String>) -> crate::app::state::Prefs {
        crate::app::state::Prefs {
            theme: self.theme.into(),
            language: self.language.into(),
            text_size: self.text_size,
            motion: self.motion.into(),
            toast_secs: self.toast_secs,
            recent,
        }
    }
    /// The persistable record of the reducer's preferences (`recent` is stored beside it).
    pub fn from_state(p: &crate::app::state::Prefs) -> Self {
        Self {
            theme: p.theme.into(),
            language: p.language.into(),
            text_size: p.text_size,
            motion: p.motion.into(),
            toast_secs: p.toast_secs,
        }
    }
}

/// The whole current persisted state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Saved {
    pub version: u32,
    #[serde(default)]
    pub workspace: Option<PathBuf>,
    #[serde(default)]
    pub layout: Option<Layout>,
    #[serde(default)]
    pub drafts: Vec<Draft>,
    #[serde(default)]
    pub prefs: Prefs,
    #[serde(default)]
    pub recent: Vec<PathBuf>,
    #[serde(default)]
    pub window: Option<Window>,
    /// The session window's tabs (saved heads of the last project, in order; R8). A repeated head
    /// is read once: a hand-edited or older file must not reset the whole state (D-TABWS31).
    #[serde(default, deserialize_with = "heads")]
    pub tabs: Vec<u64>,
    /// The tabs of the other projects, so switching projects or a `-C` launch keeps them.
    #[serde(default)]
    pub parked_tabs: Vec<ParkedTabs>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParkedTabs {
    pub workspace: String,
    #[serde(deserialize_with = "heads")]
    pub tabs: Vec<u64>,
}
fn heads<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u64>, D::Error> {
    let mut heads = Vec::<u64>::deserialize(d)?;
    let mut seen = std::collections::BTreeSet::new();
    heads.retain(|head| seen.insert(*head));
    Ok(heads)
}

/// Every stated limit of the schema: counts, per-draft and total draft bytes, preference ranges.
fn validate(s: &Saved) -> Result<(), String> {
    if s.version != VERSION {
        return Err("unsupported GUI state version".into());
    }
    if s.drafts.len() > crate::limits::DRAFTS {
        return Err("GUI state has too many drafts".into());
    }
    let mut total = 0usize;
    for draft in &s.drafts {
        let size = draft.text.len();
        if size == 0 || size > crate::limits::MESSAGE_BYTES {
            return Err("saved draft is outside its limit".into());
        }
        if draft.session.is_empty()
            || draft.session.len() > 64
            || !draft.session.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("saved draft has an invalid session".into());
        }
        total = total.saturating_add(size);
    }
    if total > crate::limits::DRAFTS_TOTAL {
        return Err("saved drafts exceed their total limit".into());
    }
    if s.recent.len() > RECENT {
        return Err("GUI state has too many recent folders".into());
    }
    if s.tabs.len() > crate::app::tabs::MAX {
        return Err("GUI state has too many tabs".into());
    }
    if s.parked_tabs.len() > crate::app::tabs::PARKED
        || s.parked_tabs.iter().any(|p| {
            p.workspace.is_empty()
                || p.workspace.len() > 4096
                || p.tabs.len() > crate::app::tabs::MAX
        })
    {
        return Err("GUI state has too many parked tabs".into());
    }
    if let Some(layout) = &s.layout {
        desktop(layout)?;
    }
    if !matches!(s.prefs.text_size, 900 | 1000 | 1150 | 1300) {
        return Err("saved text size is unsupported".into());
    }
    if !(3..=30).contains(&s.prefs.toast_secs) {
        return Err("saved toast duration is unsupported".into());
    }
    Ok(())
}

/// The size a saved layout is decoded at before the window reports its own.
pub(crate) const LAYOUT_SIZE: crate::layout::Size = crate::layout::Size { w: 1280., h: 752. };
/// The saved layout as a desktop: a valid tree of the registered views with the project window fixed
/// (also in the registered initial layout). The layout is part of the format: a file whose layout
/// fails here is set aside like any other invalid file, never half-applied (Lean
/// `Desk.an_unusable_layout_sets_the_file_aside`).
pub(crate) fn desktop(layout: &Layout) -> Result<crate::layout::Desktop, String> {
    let d = crate::layout::decode(
        &crate::contrib::view_decls(),
        &layout.root,
        layout.initial.as_ref(),
        LAYOUT_SIZE,
        1.,
    )
    .map_err(|e| format!("saved layout is invalid: {e:?}"))?;
    if crate::layout::project_side(&d.root).is_none()
        || d.initial
            .as_ref()
            .is_some_and(|initial| crate::layout::project_side(initial).is_none())
    {
        return Err("saved layout moves the fixed project window".into());
    }
    Ok(d)
}

/// Decode the current schema only; an unsupported version never enables saving.
fn decode(value: Value) -> Result<Saved, String> {
    if value.get("version").and_then(Value::as_u64) != Some(u64::from(VERSION)) {
        return Err("unsupported GUI state version".into());
    }
    let saved: Saved = serde_json::from_value(value).map_err(|e| e.to_string())?;
    validate(&saved)?;
    Ok(saved)
}

/// The GUI state file in the protected harness home.
pub(crate) fn path(home: &Path) -> PathBuf {
    home.join("gui-state.json")
}

pub(crate) struct Store {
    pub reset: bool,
    path: PathBuf,
    last: Vec<u8>,
    enabled: bool,
}
impl Store {
    /// Reads and validates the saved state; `files` checks the file is private before any byte is
    /// trusted. A missing file yields the empty state; an unreadable, public or invalid file yields
    /// an error for I/O/privacy failures; invalid data is set aside without decoding old formats.
    pub fn open(
        path: PathBuf,
        files: &dyn crate::compat::PrivateFiles,
    ) -> (Self, Result<Saved, String>) {
        let mut reset = false;
        let loaded = match load(&path, files) {
            Ok(saved) => Ok(saved),
            Err((true, error)) => reject(&path)
                .map(|()| {
                    reset = true;
                    Saved {
                        version: VERSION,
                        ..Saved::default()
                    }
                })
                .map_err(|e| format!("{error}; {e}")),
            Err((false, error)) => Err(error),
        };
        let store = Self {
            reset,
            path,
            last: Vec::new(),
            enabled: loaded.is_ok(),
        };
        (store, loaded)
    }
    /// Writes only when the state changed; an invalid state is never written and a write failure
    /// stops saving for this launch.
    pub fn save(&mut self, saved: &Saved) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if let Err(e) = validate(saved) {
            self.enabled = false;
            return Err(e);
        }
        let bytes = serde_json::to_vec(saved).map_err(|e| e.to_string())?;
        if bytes == self.last {
            return Ok(());
        }
        if bytes.len() as u64 > LIMIT {
            self.enabled = false;
            return Err("GUI state exceeds its limit".into());
        }
        match crate::compat::atomic_write(&self.path, &bytes) {
            Ok(()) => {
                self.last = bytes;
                Ok(())
            }
            Err(e) => {
                self.enabled = false;
                Err(format!("GUI state could not be saved: {e}"))
            }
        }
    }
    #[cfg(test)]
    fn path(&self) -> &Path {
        &self.path
    }
}
/// Reads the file once: private check, size cap, strict canonical parse, then `decode`.
fn reject(path: &Path) -> Result<(), String> {
    let parent = path.parent().ok_or("GUI state directory missing")?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let rejected = parent.join(format!("gui-state.rejected-{stamp}.json"));
    std::fs::rename(path, &rejected).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(parent).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.path() != rejected
            && name
                .strip_prefix("gui-state.rejected-")
                .and_then(|n| n.strip_suffix(".json"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && entry.file_type().map_err(|e| e.to_string())?.is_file()
        {
            std::fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
fn load(
    path: &Path,
    files: &dyn crate::compat::PrivateFiles,
) -> Result<Saved, (bool, String)> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Saved {
                version: VERSION,
                ..Saved::default()
            });
        }
        Err(e) => return Err((false, e.to_string())),
    };
    files
        .check_file(path)
        .map_err(|e| (false, format!("GUI state file is not private: {e}")))?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| (false, e.to_string()))?;
    if bytes.len() as u64 > LIMIT {
        return Err((true, "GUI state file exceeds its limit".into()));
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| (true, "GUI state file is not UTF-8".into()))?;
    decode(crate::compat::parse_json_strict(text).map_err(|e| (true, e.0))?)
        .map_err(|e| (true, e))
}

/// What the window shows now, for one save check. Draft text is held by `Rc`, so typing costs no
/// copy; the saver compares allocations, never text.
pub(crate) struct Snapshot {
    pub workspace: Option<PathBuf>,
    pub layout: Option<Layout>,
    pub drafts: Vec<DraftText>,
    pub prefs: Prefs,
    pub recent: Vec<PathBuf>,
    pub window: Option<Window>,
    pub tabs: Vec<u64>,
    pub parked: Vec<(String, Vec<u64>)>,
}
/// One draft of the snapshot: its owner, the Log head it was written at and the live text.
#[derive(Clone, Debug)]
pub(crate) struct DraftText {
    pub workspace: PathBuf,
    pub session: String,
    pub head: Option<u64>,
    pub text: Rc<String>,
}

/// Saves changes at most every 250 ms (and at once when `flush` is set), never on every keystroke.
/// Drafts are held weakly so a text allocation cannot be confused with another text.
pub(crate) struct Saver {
    store: Store,
    last: Option<Seen>,
    pending: bool,
    written: Option<Instant>,
}
struct Seen {
    workspace: Option<PathBuf>,
    layout: Option<Layout>,
    drafts: Vec<SeenDraft>,
    prefs: Prefs,
    recent: Vec<PathBuf>,
    window: Option<Window>,
    tabs: Vec<u64>,
    parked: Vec<(String, Vec<u64>)>,
}
struct SeenDraft {
    workspace: PathBuf,
    session: String,
    head: Option<u64>,
    text: std::rc::Weak<String>,
}
impl Saver {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            last: None,
            pending: false,
            written: None,
        }
    }
    /// Returns when the next deferred save is due. `flush` writes at once (close).
    pub fn update(
        &mut self,
        now: &Snapshot,
        at: Instant,
        flush: bool,
    ) -> Result<Option<Instant>, String> {
        if !self.last.as_ref().is_some_and(|seen| seen.matches(now)) {
            self.last = Some(Seen::of(now));
            self.pending = true;
        }
        if !self.pending {
            return Ok(None);
        }
        if let Some(due) = self.written.map(|written| written + QUIET)
            && !flush
            && at < due
        {
            return Ok(Some(due));
        }
        self.pending = false;
        self.written = Some(at);
        self.store.save(&saved(now))?;
        Ok(None)
    }
}
impl Seen {
    fn of(now: &Snapshot) -> Self {
        Self {
            workspace: now.workspace.clone(),
            layout: now.layout.clone(),
            prefs: now.prefs.clone(),
            recent: now.recent.clone(),
            window: now.window,
            tabs: now.tabs.clone(),
            parked: now.parked.clone(),
            drafts: now
                .drafts
                .iter()
                .map(|d| SeenDraft {
                    workspace: d.workspace.clone(),
                    session: d.session.clone(),
                    head: d.head,
                    text: Rc::downgrade(&d.text),
                })
                .collect(),
        }
    }
    fn matches(&self, now: &Snapshot) -> bool {
        self.workspace == now.workspace
            && self.layout == now.layout
            && self.prefs == now.prefs
            && self.recent == now.recent
            && self.window == now.window
            && self.tabs == now.tabs
            && self.parked == now.parked
            && self.drafts.len() == now.drafts.len()
            && self.drafts.iter().zip(&now.drafts).all(|(seen, draft)| {
                seen.workspace == draft.workspace
                    && seen.session == draft.session
                    && seen.head == draft.head
                    && std::rc::Weak::ptr_eq(&seen.text, &Rc::downgrade(&draft.text))
            })
    }
}
/// Builds the value to write: drafts are dropped when there is no open project, when their text is
/// empty or outside a limit, so a saved file always validates.
fn saved(now: &Snapshot) -> Saved {
    let mut drafts = Vec::new();
    let mut total = 0usize;
    if now.workspace.is_some() {
        for draft in &now.drafts {
            let size = draft.text.len();
            if size == 0
                || size > crate::limits::MESSAGE_BYTES
                || drafts.len() == crate::limits::DRAFTS
                || total + size > crate::limits::DRAFTS_TOTAL
            {
                continue;
            }
            total += size;
            drafts.push(Draft {
                workspace: draft.workspace.clone(),
                session: draft.session.clone(),
                head: draft.head,
                text: draft.text.as_str().to_owned(),
            });
        }
    }
    Saved {
        version: VERSION,
        workspace: now.workspace.clone(),
        layout: now.layout.clone(),
        drafts,
        prefs: now.prefs.clone(),
        recent: now.recent.iter().take(RECENT).cloned().collect(),
        window: now.window,
        tabs: if now.workspace.is_some() {
            now.tabs
                .iter()
                .take(crate::app::tabs::MAX)
                .copied()
                .collect()
        } else {
            Vec::new()
        },
        parked_tabs: now
            .parked
            .iter()
            .filter(|(workspace, heads)| {
                !heads.is_empty()
                    && !workspace.is_empty()
                    && workspace.len() <= 4096
                    && now
                        .workspace
                        .as_ref()
                        .is_none_or(|w| w.to_string_lossy() != workspace.as_str())
            })
            .take(crate::app::tabs::PARKED)
            .map(|(workspace, heads)| ParkedTabs {
                workspace: workspace.clone(),
                tabs: heads.iter().take(crate::app::tabs::MAX).copied().collect(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Open;
    impl crate::compat::PrivateFiles for Open {
        fn protect_directory(&self, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
        fn check_file(&self, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
    }
    struct Public;
    impl crate::compat::PrivateFiles for Public {
        fn protect_directory(&self, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
        fn check_file(&self, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::other("public"))
        }
    }
    fn dir(name: &str) -> PathBuf {
        let pid = std::process::id();
        let d = std::env::temp_dir().join(format!("gui-persist-{name}-{pid}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn sample(d: &Path) -> Saved {
        let (root, initial) =
            crate::layout::encode(&crate::layout::product_default(crate::layout::Size {
                w: 1280.,
                h: 752.,
            }));
        Saved {
            version: VERSION,
            workspace: Some(d.to_path_buf()),
            layout: Some(Layout { root, initial }),
            drafts: vec![
                Draft {
                    workspace: d.to_path_buf(),
                    session: "3f1a".into(),
                    head: Some(7),
                    text: "\0\u{1b}".repeat(crate::limits::MESSAGE_BYTES / 2),
                },
                Draft {
                    workspace: d.to_path_buf(),
                    session: "unmatched".into(),
                    head: None,
                    text: "restored".into(),
                },
            ],
            prefs: Prefs {
                theme: Theme::Dark,
                language: Language::En,
                text_size: 1300,
                motion: Motion::Reduce,
                toast_secs: 30,
            },
            recent: vec![d.to_path_buf()],
            window: Some(Window {
                x: -10,
                y: 20,
                w: 1256,
                h: 752,
                maximized: false,
            }),
            tabs: vec![7, 2],
            parked_tabs: vec![ParkedTabs {
                workspace: "other".into(),
                tabs: vec![4],
            }],
        }
    }
    #[test]
    fn v2_round_trips_and_invalid_files_are_preserved_beside_fresh_saving_state() {
        let d = dir("round");
        let file = path(&d);
        let (mut store, loaded) = Store::open(file.clone(), &Open);
        assert_eq!(
            loaded.unwrap(),
            Saved {
                version: VERSION,
                ..Saved::default()
            }
        );
        let saved = sample(&d);
        store.save(&saved).unwrap();
        let first = std::fs::metadata(&file).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        store.save(&saved).unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            first,
            "unchanged state was rewritten"
        );
        assert_eq!(Store::open(file.clone(), &Open).1.unwrap(), saved);
        assert!(
            Store::open(file.clone(), &Public).1.is_err(),
            "a public file must not be trusted"
        );
        let too_many =
            vec![r#"{"workspace":"x","session":"s","text":"a"}"#; crate::limits::DRAFTS + 1]
                .join(",");
        let too_many = format!(r#"{{"version":2,"drafts":[{too_many}]}}"#);
        let long = "a".repeat(crate::limits::MESSAGE_BYTES + 1);
        let bad=[br#"{"version":3}"#.to_vec(),br#"{"version":1}"#.to_vec(),br#"{"version":2,"v1_layout":null}"#.to_vec(),br#"{"version":2,"prefs":{"text_size":1250}}"#.to_vec(),too_many.into_bytes(),
            format!(r#"{{"version":2,"drafts":[{{"workspace":"x","session":"s","text":"{long}"}}]}}"#).into_bytes(),
            br#"{"version":2,"prefs":{"text_size":1001}}"#.to_vec(),br#"{"version":2,"prefs":{"toast_secs":31}}"#.to_vec(),br#"{"version":2,"prefs":{"theme":"blue"}}"#.to_vec(),
            br#"{"version":2,"recent":["1","2","3","4","5","6","7","8","9"]}"#.to_vec(),br#"{"version":2,"unexpected":1}"#.to_vec(),
            br#"{"version":1,"workspace":null,"layout":null,"draft":{"workspace":"x","head":null,"text":""}}"#.to_vec(),b"{".to_vec(),vec![b' ';LIMIT as usize+1],
            // Lean `Desk.an_unusable_layout_sets_the_file_aside`: the layout is part of the format.
            br#"{"version":2,"layout":{"root":{"pane":[1]},"initial":null}}"#.to_vec(),
            br#"{"version":2,"layout":{"root":{"tabs":[{"view":"gui.nope"}],"active":0},"initial":null}}"#.to_vec(),
            // The project window is fixed at the left or right edge: a tree that moves it inward is not a GUI state.
            br#"{"version":2,"layout":{"root":{"axis":"x","ratio":0.5,"a":{"axis":"x","ratio":0.5,"a":{"tabs":[{"view":"gui.session"}],"active":0},"b":{"tabs":[{"view":"gui.project"}],"active":0}},"b":{"tabs":[{"view":"gui.command"}],"active":0}},"initial":null}}"#.to_vec(),
            br#"{"version":2,"layout":{"root":{"axis":"y","ratio":0.5,"a":{"tabs":[{"view":"gui.project"}],"active":0},"b":{"tabs":[{"view":"gui.session"}],"active":0}},"initial":null}}"#.to_vec(),
            br#"{"version":2,"parked_tabs":[{"workspace":"","tabs":[]}]}"#.to_vec(),
            br#"{"version":2,"tabs":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17]}"#.to_vec()];
        for bytes in bad {
            let len = bytes.len();
            std::fs::write(&file, &bytes).unwrap();
            let (mut store, loaded) = Store::open(file.clone(), &Open);
            assert!(loaded.is_ok() && store.reset, "not reset: {len} bytes");
            store.save(&saved).unwrap();
            assert_eq!(Store::open(file.clone(), &Open).1.unwrap(), saved);
            let rejected = std::fs::read_dir(&d)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("gui-state.rejected-")
                })
                .collect::<Vec<_>>();
            assert_eq!(rejected.len(), 1);
            assert_eq!(std::fs::read(rejected[0].path()).unwrap(), bytes);
        }
    }
    /// R10: the project column may sit on either edge; both survive a save and a load, and a
    /// non-edge project is still refused.
    #[test]
    fn the_project_column_on_either_edge_round_trips() {
        use crate::layout::{Side, project_side, set_project_side};
        let reg = crate::contrib::view_decls();
        let left = crate::layout::product_default(LAYOUT_SIZE);
        let right = set_project_side(&left, &reg, Side::Right).unwrap();
        for (desk, side) in [(left, Side::Left), (right, Side::Right)] {
            let (root, initial) = crate::layout::encode(&desk);
            let saved = Layout { root, initial };
            let json = serde_json::to_value(&saved).unwrap();
            let again: Layout = serde_json::from_value(json).unwrap();
            let back = desktop(&again).unwrap();
            assert_eq!(project_side(&back.root), Some(side));
            assert_eq!(back.root, desk.root);
        }
    }
    /// A repeated tab head is read once instead of rejecting the file (which would reset the
    /// layout and settings); older files without `parked_tabs` still load.
    #[test]
    fn repeated_tab_heads_are_deduplicated_not_rejected() {
        let d = dir("dedupe");
        let file = path(&d);
        std::fs::write(
            &file,
            br#"{"version":2,"tabs":[3,5,3],"parked_tabs":[{"workspace":"p","tabs":[1,1]}]}"#,
        )
        .unwrap();
        let (store, loaded) = Store::open(file.clone(), &Open);
        let loaded = loaded.unwrap();
        assert!(!store.reset, "the file was set aside");
        assert_eq!(loaded.tabs, vec![3, 5]);
        assert_eq!(loaded.parked_tabs[0].tabs, vec![1]);
        std::fs::write(&file, br#"{"version":2,"tabs":[3]}"#).unwrap();
        assert!(Store::open(file, &Open).1.unwrap().parked_tabs.is_empty());
    }
    #[test]
    fn saver_coalesces_typing_flushes_on_close_and_clears_sent_drafts() {
        let d = dir("saver");
        let file = path(&d);
        let mut saver = Saver::new(Store::open(file.clone(), &Open).0);
        let start = Instant::now();
        let snap = |text: &str| Snapshot {
            workspace: Some(d.clone()),
            layout: None,
            drafts: vec![DraftText {
                workspace: d.clone(),
                session: "3f1a".into(),
                head: Some(3),
                text: Rc::new(text.to_owned()),
            }],
            prefs: Prefs::default(),
            recent: Vec::new(),
            window: None,
            parked: Vec::new(),
            tabs: vec![3],
        };
        let first = snap("a");
        assert_eq!(saver.update(&first, start, false).unwrap(), None);
        let read = || Store::open(file.clone(), &Open).1.unwrap();
        assert_eq!(read().drafts[0].text, "a");
        let typed = snap("ab");
        let due = saver
            .update(&typed, start + Duration::from_millis(10), false)
            .unwrap()
            .expect("typing is deferred");
        assert_eq!(
            read().drafts[0].text,
            "a",
            "a keystroke wrote before the quiet period"
        );
        assert_eq!(saver.update(&typed, due, false).unwrap(), None);
        assert_eq!(read().drafts[0].text, "ab");
        let more = snap("abc");
        assert!(
            saver
                .update(&more, due + Duration::from_millis(1), false)
                .unwrap()
                .is_some()
        );
        saver
            .update(&more, due + Duration::from_millis(2), true)
            .unwrap();
        assert_eq!(read().drafts[0].text, "abc", "close did not flush");
        let sent = snap("");
        saver.update(&sent, due + QUIET * 2, false).unwrap();
        assert!(read().drafts.is_empty(), "a sent draft was kept");
        let none = Snapshot {
            workspace: None,
            ..snap("still here")
        };
        saver.update(&none, due + QUIET * 4, false).unwrap();
        assert!(
            read().drafts.is_empty(),
            "a draft without a project was saved"
        );
    }
}
