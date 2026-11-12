//! `AppState`: the single store (design §4 + R2 M2). Plain data, no signals, no I/O. Only the
//! reducer mutates it; `select` projects it into view models.
use super::control::{
    ControlId, DragHandle, Epoch, FocusTarget, PaneId, RequestId, SessionKey, Wait,
};
use super::history::History;
use crate::layout::{Desktop, Zone};
use crate::screens::settings_catalog::{KeyState, Page};
use crate::text::{Choice, Lang};
use crate::compat::{SettingsKind, Snapshot};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, rc::Rc, time::Instant};

/// Per-slice revision counters bumped by the reducer; `select` re-projects the expensive regions
/// only when their inputs changed (pointer moves touch `layout`, typing touches nothing else).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Revisions {
    pub layout: u64,
    pub overlays: u64,
    pub host: u64,
    /// Bumps only when the desktop's own inputs from the Host change.
    pub desk_host: u64,
    pub prefs: u64,
    pub session: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct AppState {
    pub rev: Revisions,
    pub layout: Desktop,
    /// Bottom to top, at most 4. While non-empty the reducer ignores controls the top overlay does not own.
    pub overlays: Vec<Overlay>,
    pub focus: Option<FocusTarget>,
    /// Counts focus requests sent to the page; each `Effect::Focus` carries the next value.
    pub focus_req: u32,
    /// A new conversation opened without the dialog: its composer takes focus when its facts arrive.
    pub focus_composer_next: bool,
    pub invalid_fields: std::collections::HashSet<super::control::FieldId>,
    pub restored: Vec<crate::persist::DraftText>,
    pub sessions: BTreeMap<SessionKey, SessionSlice>,
    /// The Host's history list of this project (rows, view, rename in progress); refreshed, never edited here.
    pub list: SessionList,
    /// The pane whose header menu is open (a `PaneId` is valid only until the next layout change).
    pub pane_menu: Option<PaneId>,
    /// One draft per selection; reselecting its exact saved head moves its ownership, never copies it.
    pub composers: BTreeMap<SessionKey, Draft>,
    pub host: HostFacts,
    pub approval: ApprovalUi,
    pub settings: SettingsState,
    pub picker: Picker,
    pub command: CommandState,
    /// The session window's tabs (R8).
    pub tabs: super::tabs::Tabs,
    /// The work panes and the command palette.
    pub work: super::work::Work,
    /// The open-folder dialog's path text.
    pub folder: Draft,
    pub prefs: Prefs,
    pub system_lang: Lang,
    /// False while the window is hidden; reads pause.
    pub visible: bool,
    /// The OS folder dialog is available (the desktop window only). It only saves typing: the path field
    /// and the recent projects open a project without it.
    pub browse: bool,
    pub requests: BTreeMap<RequestId, PendingEffect>,
    pub next_request: u32,
    pub toasts: Vec<Toast>,
    pub next_toast: u32,
    pub drag: Option<DragState>,
    /// The message just sent and not yet in the Log (R10 optimistic send). Its text left the draft at
    /// once; a failed send puts it back.
    pub sending: Option<Sending>,
    /// The time of the latest reduction, so projections can show elapsed seconds.
    pub now: Option<Instant>,
    /// The rows of the conversation just left, shown until the new one has its first page (no blank frame).
    pub prior: Option<Vec<Row>>,
    /// The conversation `prior` belongs to: its tab stays selected while its rows are on screen.
    pub prior_key: Option<SessionKey>,
}
/// A sent message waiting for its Log row: shown dimmed in the history until `head` is passed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sending {
    pub key: SessionKey,
    pub text: Rc<String>,
    /// The Log head when it was sent; the message is confirmed by a User row after it.
    pub head: Option<u64>,
    pub at: Instant,
}
/// The last streamed reply of a finished run, kept until its final row has text, so the hand-off from
/// the stream to the Log row shows no placeholder. `head` is the Log head while it streamed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LastPartial {
    pub key: SessionKey,
    pub text: Rc<String>,
    pub head: Option<u64>,
}
impl AppState {
    pub fn new(layout: Desktop, prefs: Prefs, browse: bool) -> Self {
        Self {
            rev: Revisions::default(),
            layout,
            overlays: Vec::new(),
            focus: None,
            focus_req: 0,
            focus_composer_next: false,
            invalid_fields: Default::default(),
            restored: Vec::new(),
            sessions: BTreeMap::new(),
            list: SessionList::default(),
            pane_menu: None,
            composers: BTreeMap::new(),
            host: HostFacts::default(),
            approval: ApprovalUi::default(),
            settings: SettingsState::default(),
            picker: Picker::default(),
            command: CommandState::default(),
            tabs: Default::default(),
            work: Default::default(),
            folder: Draft::default(),
            prefs,
            system_lang: Lang::Ja,
            visible: true,
            browse,
            requests: BTreeMap::new(),
            next_request: 1,
            toasts: Vec::new(),
            next_toast: 1,
            drag: None,
            sending: None,
            now: None,
            prior: None,
            prior_key: None,
        }
    }
    /// The conversation on screen: the Host's current one, else the one the tabs showed last, so a
    /// switch in flight keeps its tab, history and composer (R10). Actions use `active()`.
    pub fn shown(&self) -> Option<&SessionKey> {
        self.active().or(self.tabs.shown.as_ref())
    }
    /// The key the shown conversation's history and draft are stored under: `shown()`, or, once a
    /// switch reply parked them under their saved head, `log:{head}` (`park_draft`).
    pub fn shown_owner(&self) -> Option<SessionKey> {
        let key = self.shown()?;
        if self.active().is_some()
            || self.sessions.contains_key(key)
            || self.composers.contains_key(key)
        {
            return Some(key.clone());
        }
        let head = self
            .tabs
            .list
            .iter()
            .find(|tab| tab.key.as_ref() == Some(key))?
            .head?;
        SessionKey::new(&format!("log:{head}"))
    }
    /// The text of an unconfirmed send, for the saved drafts until the Log has it (`Shell::snapshot`).
    pub fn sending_draft(&self) -> Option<(&SessionKey, &Rc<String>)> {
        self.sending.as_ref().map(|s| (&s.key, &s.text))
    }
    /// The language in effect: the person's choice, else the OS language the page reported.
    pub fn lang(&self) -> Lang {
        self.prefs.language.resolve(self.system_lang)
    }
    /// The Host's current conversation, if any.
    pub fn active(&self) -> Option<&SessionKey> {
        self.host.facts.session.as_ref()
    }
    /// The inline card of the front request, if the Host published one and this page has begun it.
    pub fn card(&self) -> Option<&InlineApproval> {
        self.host
            .facts
            .approval
            .as_ref()
            .filter(|card| self.approval.nonce.as_deref() == Some(card.nonce.as_str()))
    }
    /// The card's buttons take an answer now: 500 ms since this page got the card, none sent yet.
    pub fn approval_ready(&self) -> bool {
        self.card().is_some() && self.approval.armed && !self.approval.sent
    }
}

// ---------------------------------------------------------------- overlays

/// Dialogs; Settings is a dialog, not a window. `return_focus` is where focus goes on pop.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Overlay {
    pub kind: OverlayKind,
    pub return_focus: Option<FocusTarget>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayKind {
    Settings,
    ModelPicker,
    OpenFolder,
    NewSession,
    Palette,
}

// ---------------------------------------------------------------- drafts and sessions

/// Text of one field. `version` increases on every edit so a Send receipt clears only the text it
/// sent. The text lives here and in `values.fields`; it never enters the VDOM.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Draft {
    pub text: Rc<String>,
    pub version: u64,
    pub restored: Option<Restored>,
}
/// A draft restored from the last launch: the Log head it was written against. Shown as
/// restored; never a send target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Restored {
    pub head: Option<u64>,
}

/// One row of the Host's history list: a session leaf. The head changes with every append, so a
/// row is a snapshot to act on, never an identity.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ListRow {
    pub age_ms: Option<u64>,
    pub head: u64,
    pub name: Option<String>,
    pub current: bool,
}
/// The name being typed for the row whose leaf was `head` when editing began.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Renaming {
    pub head: u64,
    pub draft: Draft,
}
/// The project's session list. `archived` selects the view (active or archived); `stale` asks for a
/// refresh at the next chance, `more` says older rows exist beyond the bounded page.
#[derive(Clone, Debug, Default)]
pub(crate) struct SessionList {
    pub refreshed: Option<Instant>,
    pub archived: bool,
    pub before: Option<u64>,
    pub rows: Vec<ListRow>,
    pub more: bool,
    pub next: Option<u64>,
    pub stale: bool,
    pub renaming: Option<Renaming>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowKind {
    User,
    Assistant,
    ToolUse,
    ToolResult,
    Observation,
    /// The result of a human operation (a typed `/command`): shown as a summary (`screens::result`).
    HumanOp,
    Peer,
    /// A file the host attached (`Source::AttachmentOf`, e.g. AGENTS.md): never a person's words.
    /// Its path rides in `Row::peer`; it is drawn as one collapsed line.
    Attachment,
    Other,
}
/// One visible Log entry; the body text arrives in bounded chunks (`offset` .. `next`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub id: u64,
    pub kind: RowKind,
    pub tool: Option<crate::compat::transcript::Tool>,
    pub peer: Option<Rc<str>>,
    pub body: bool,
    pub text: Option<Rc<String>>,
    pub offset: u64,
    pub next: u64,
    pub eof: bool,
}
/// The bounded Log reader of one conversation (`app/history.rs`).
#[derive(Clone, Debug, Default)]
pub(crate) struct SessionSlice {
    pub history: History,
    pub sidebar: Sidebar,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Sidebar {
    pub tab: u8,
    pub closed: bool,
    pub address: Draft,
    pub url: Option<String>,
    pub revision: u32,
}

/// Bounded status facts from the Host; observation only, never a target or an authority.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub approval_reviews: Vec<String>,
    /// The front request of the inline approval card, with the Host-issued nonce its answer must name.
    pub approval: Option<InlineApproval>,
    pub model: String,
    /// The execution mode as text.
    pub mode: String,
    pub tokens: u64,
    pub queue: usize,
    pub queued_inputs: usize,
    pub pending_approvals: usize,
    pub pending_lands: usize,
    pub head: Option<u64>,
    pub running: bool,
    pub status: String,
    pub session: Option<SessionKey>,
    pub runtime_session: Option<SessionKey>,
    /// The Host runs in sandbox mode (a work layer exists).
    pub sandbox: bool,
    /// The reply the model is streaming right now: a bounded display projection with the final
    /// answer's label, never a Log row. The final row replaces it.
    pub partial: Option<Rc<String>>,
}
/// The inline card as the Host publishes it: Core's one-time nonce (hex), the shared derivation
/// (`Card`), the verified review pages and the numbered session-pattern candidates.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InlineApproval {
    pub nonce: String,
    pub card: crate::compat::approver::Card,
    pub pages: Vec<(String, String)>,
    pub patterns: Vec<String>,
    pub waiting: usize,
}
/// What the person has done to the front card; reset when another request becomes the front.
/// `since` is when this page first got the card: its buttons arm 500 ms later (`MIN_SHOWN`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ApprovalUi {
    pub nonce: Option<String>,
    pub since: Option<Instant>,
    pub armed: bool,
    pub reviewed: bool,
    pub options: bool,
    pub remember: Option<crate::link::inline::Remember>,
    pub chosen: u32,
    pub sent: bool,
}
/// `Facts` plus the Host-level flags of one Status read.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StatusFacts {
    pub facts: Facts,
    pub approver: bool,
    pub input_registered: bool,
    pub workspace: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HostFacts {
    pub epoch: Epoch,
    pub ready: bool,
    pub approver: bool,
    pub input_registered: bool,
    pub workspace: Option<String>,
    pub facts: Facts,
    /// When the current run began (running turned on, or a send went out); cleared when it ends.
    pub run_started: Option<Instant>,
    pub last_partial: Option<LastPartial>,
}

// ---------------------------------------------------------------- settings registrations (host metadata pages)

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisteredProvider {
    pub id: String,
    pub wire: String,
    pub origin: String,
    pub api_prefix: Option<String>,
    pub local: bool,
    pub authenticated: bool,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisteredExtension {
    pub id: String,
    pub form: String,
    pub hash: Option<String>,
    pub enabled: bool,
    pub tools: usize,
    pub builders: usize,
    pub roles: usize,
}
/// An installed plugin as `plugins::rows` lists it; MCP launch argv/env are not kept here.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisteredPlugin {
    pub name: String,
    pub version: serde_json::Value,
    pub description: serde_json::Value,
    pub source: String,
    pub commit: Option<String>,
    pub skills: Vec<String>,
    pub mcp: Vec<PluginMcp>,
    pub unsupported: Vec<String>,
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct PluginMcp {
    pub name: String,
    pub enabled: bool,
    pub unavailable: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(
    tag = "kind",
    content = "entries",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(crate) enum Rows {
    Provider(Vec<RegisteredProvider>),
    Extension(Vec<RegisteredExtension>),
    Plugin(Vec<RegisteredPlugin>),
}
impl Rows {
    pub fn kind(&self) -> SettingsKind {
        match self {
            Self::Provider(_) => SettingsKind::Provider,
            Self::Extension(_) => SettingsKind::Extension,
            Self::Plugin(_) => SettingsKind::Plugin,
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Provider(rows) => rows.len(),
            Self::Extension(rows) => rows.len(),
            Self::Plugin(rows) => rows.len(),
        }
    }
}
/// One bounded page (16 rows / 16 KiB) of a registration list, as the Host sends it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsPage {
    pub page: Rows,
    pub from: usize,
    pub next: usize,
    pub more: bool,
}

/// One saved command permission as the Host lists it: no project means every project.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedEntry {
    pub project: Option<String>,
    pub pattern: String,
}
impl SavedEntry {
    pub fn permission(&self) -> crate::compat::SavedPermission {
        crate::compat::SavedPermission {
            project: self.project.clone(),
            pattern: self.pattern.clone(),
        }
    }
}
/// One bounded page (16 entries) of the user's saved permissions and whether safe actions are auto-approved now.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PermissionsPage {
    pub entries: Vec<SavedEntry>,
    pub from: usize,
    pub next: usize,
    pub more: bool,
    pub auto_approve_safe: bool,
}

/// How a catalog entry connects: what the person must still give (nothing for a local server, a
/// key for a hosted one, an address for the custom entry) or why it cannot be added yet.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", content = "text", rename_all = "snake_case")]
pub(crate) enum CatalogKind {
    Hosted(String),
    Local,
    Custom,
    Unavailable(String),
}
/// One row of the Add-provider list: the catalog's id and name, as the shared catalog ordered them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogRow {
    pub id: String,
    pub name: String,
    pub kind: CatalogKind,
}
/// One model of a provider as the catalog extension lists it; `enabled` is the approved registration itself.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogModel {
    pub id: String,
    pub enabled: bool,
    pub selected: bool,
    pub context: u32,
    pub reasoning: bool,
    pub tools: bool,
    pub image: bool,
    pub estimated: bool,
    #[serde(default)]
    pub no_longer_listed: bool,
}
/// One bounded page of a provider's models. `source` and `fallback` say where the list came from.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelsPage {
    pub provider: String,
    pub source: String,
    pub stale: bool,
    pub fallback: Option<String>,
    pub from: usize,
    pub next: usize,
    pub more: bool,
    pub rows: Vec<CatalogModel>,
}
/// One enabled model, by its registration id; the only thing the session picker can select.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnabledRow {
    pub provider: String,
    pub id: String,
    pub model: String,
    pub selected: bool,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnabledPage {
    pub rows: Vec<EnabledRow>,
    pub from: usize,
    pub next: usize,
    pub more: bool,
}

/// Which Host data the open dialog still has to ask for; each flag is cleared when its request
/// is issued, so a failed reply never loops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Need {
    pub provider: bool,
    pub models: bool,
    pub catalog: bool,
    pub ext: bool,
    pub plugins: bool,
    pub config: bool,
    pub permissions: bool,
}
/// The Add-provider panel: the catalog search and page, the entry picked (what it needs is shown
/// next), and the one address the custom entry asks for. Nothing here can hold a key.
#[derive(Clone, Debug, Default)]
pub(crate) struct Add {
    pub search: Draft,
    pub from: usize,
    pub chosen: Option<String>,
    pub url: Draft,
    pub keyless: bool,
}
/// The settings dialog: the chosen page, the Models page (added providers, the shown provider's
/// models, the Add panel) and the extension and config-key lists the other pages share.
#[derive(Clone, Debug, Default)]
pub(crate) struct SettingsState {
    pub page: Page,
    pub ext: Option<String>,
    pub provider: Option<SettingsPage>,
    pub provider_pick: Option<String>,
    /// The shown provider's models and the filter text; a page that arrives for another provider is dropped.
    pub models: Option<ModelsPage>,
    pub models_failed: Option<String>,
    pub filter: Draft,
    pub models_from: usize,
    pub models_all: bool,
    pub custom_model: Draft,
    /// Finished result only; running is derived from pending requests.
    pub probe: Option<(String, String, crate::compat::ProbeResult)>,
    pub probe_next: Option<(String, Option<String>)>,
    pub catalog: Option<Vec<CatalogRow>>,
    pub add: Option<Add>,
    /// The provider whose removal waits for a second press; the entry just added (the panel closes when the provider list shows it).
    pub removing: Option<String>,
    pub adding: Option<String>,
    /// The one open key form and the last form number issued (never reused, so a submit names exactly one form).
    pub key: Option<KeyForm>,
    pub forms: u64,
    /// None means never loaded; Some(empty) is a successfully read empty list.
    pub extensions: Option<Vec<RegisteredExtension>>,
    pub ext_next: usize,
    pub ext_more: bool,
    /// The licence shown on the Licenses page: (licence index, text page); None is the list.
    pub license: Option<(usize, usize)>,
    /// The shown page of installed plugins; the install form (source, optional name), its last
    /// error, and the plugin whose removal waits for a second press.
    pub plugins: Option<SettingsPage>,
    pub plugin_source: Draft,
    pub plugin_name: Draft,
    pub plugin_error: Option<String>,
    pub plugin_removing: Option<String>,
    pub config: Option<Vec<KeyState>>,
    pub need: Need,
    /// The saved command permissions (one page) and the session switch; `None` until read. `blocked`: the last
    /// attempt to turn the switch on was refused by a user or project ceiling.
    pub permissions: Option<PermissionsPage>,
    pub perm_from: usize,
    pub safe_blocked: bool,
}
/// A key field being open (D-G21): which provider it is for, the one-time number the page must name
/// when it submits, and whether that submit is in flight. It holds no key: the value goes from the
/// page to the Host in one message and is never part of this state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyForm {
    pub target: KeyTarget,
    pub form: u64,
    pub saving: bool,
}
/// `Provider`: a new key for an added provider. `Add`: the key of the catalog entry the Add panel has chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyTarget {
    Provider(String),
    Add,
}
/// The session model picker: the enabled models, a page at a time (see `GuiOp::Enabled`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Picker {
    pub page: Option<EnabledPage>,
    pub from: usize,
    pub stale: bool,
}

// ---------------------------------------------------------------- command

#[derive(Clone, Debug, Default)]
pub(crate) struct CommandState {
    /// Sticky sibling slots of the Command graph, by session id (stable bubble angles, R8).
    pub slots: std::collections::BTreeMap<String, u32>,
    /// The Host's latest orchestrator snapshot; labels are shown from it, never computed here.
    pub snapshot: Option<Rc<Snapshot>>,
    pub selected: Option<String>,
    pub recent: std::collections::BTreeSet<String>,
    pub chat: Draft,
    pub builder: Option<String>,
    /// Bubbles the person dragged, as graph centres by node id (D-GDRAG31): sticky while the node exists.
    pub pins: BTreeMap<String, [f32; 2]>,
    /// The bubble being dragged: the pointer-to-centre offset and its pin before the drag (Escape restores it).
    pub grab: Option<([f32; 2], Option<[f32; 2]>)>,
    /// When the commander's current reply began (first busy snapshot), for the status seconds.
    pub busy_since: Option<std::time::Instant>,
}
/// D-GTAB31: a conversation keeps one bubble id across tab switches. The Host names its live root by
/// the runtime id and saved leaves by their head, so a switch renamed both conversations (new slots,
/// a redrawn graph). The live root takes the conversation key (`facts.session`, fixed while it is
/// current) and a saved leaf that a tab follows (same head) takes that tab's key; descendants keep
/// their suffix. A name already in use is left as the Host gave it.
pub(crate) fn stable_ids(
    mut snapshot: Snapshot,
    tabs: &crate::app::tabs::Tabs,
    current: Option<&SessionKey>,
) -> Snapshot {
    let live = snapshot
        .sessions
        .first()
        .filter(|v| !v.id.contains('/') && !v.id.starts_with("log:"))
        .map(|v| v.id.clone());
    let mut renames = BTreeMap::new();
    for view in snapshot.sessions.iter().filter(|v| !v.id.contains('/')) {
        let name = if Some(&view.id) == live.as_ref() {
            current.map(|key| key.as_str().to_owned())
        } else {
            view.id
                .strip_prefix("log:")
                .and_then(|head| head.parse::<u64>().ok())
                .and_then(|head| tabs.list.iter().find(|tab| tab.head == Some(head)))
                .and_then(|tab| tab.key.as_ref())
                .map(|key| key.as_str().to_owned())
        };
        if let Some(name) = name.filter(|name| *name != view.id) {
            renames.insert(view.id.clone(), name);
        }
    }
    let taken: std::collections::BTreeSet<String> =
        snapshot.sessions.iter().map(|v| v.id.clone()).collect();
    renames.retain(|_, to| !taken.contains(to.as_str()));
    for view in &mut snapshot.sessions {
        let (root, rest) = view.id.split_once('/').unwrap_or((view.id.as_str(), ""));
        if let Some(name) = renames.get(root) {
            view.id = if rest.is_empty() {
                name.clone()
            } else {
                format!("{name}/{rest}")
            };
        }
    }
    snapshot
}
impl CommandState {
    pub fn observe(&mut self, snapshot: Snapshot) {
        // A completion is forgotten when its session runs again or fails, not when a switch makes the
        // Host omit it for a snapshot (it would come back as a grey bubble).
        self.recent.retain(|id| {
            snapshot
                .sessions
                .iter()
                .find(|s| &s.id == id)
                .is_none_or(|s| matches!(s.status.as_str(), "idle" | "stopped" | "closed"))
        });
        if let Some(previous) = &self.snapshot {
            for view in &snapshot.sessions {
                if matches!(view.status.as_str(), "idle" | "stopped" | "closed")
                    && previous
                        .sessions
                        .iter()
                        .any(|old| old.id == view.id && old.status == "running")
                {
                    self.recent.insert(view.id.clone());
                }
            }
        }
        // Slots and pins follow the nodes the graph shows (finished sessions are hidden, R10).
        let nodes =
            crate::screens::command::visible_nodes(&snapshot, &self.recent, crate::text::Lang::En);
        crate::screens::command_layout::sync_slots(&nodes, &mut self.slots);
        self.pins.retain(|id, _| nodes.iter().any(|n| &n.id == id));
        self.busy_since = match (snapshot.busy, self.busy_since) {
            (true, since) => since.or_else(|| Some(std::time::Instant::now())),
            (false, _) => None,
        };
        self.snapshot = Some(Rc::new(snapshot));
    }
}

// ---------------------------------------------------------------- preferences

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub(crate) enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub(crate) enum MotionPref {
    #[default]
    System,
    Reduce,
}
/// Persisted display preferences (schema v2). `text_size` is per mille of 100 %: 900, 1000, 1150, 1300.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Prefs {
    pub theme: ThemePref,
    pub language: Choice,
    pub text_size: u16,
    pub motion: MotionPref,
    pub toast_secs: u8,
    pub recent: Vec<String>,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            language: Choice::System,
            text_size: 1000,
            motion: MotionPref::System,
            toast_secs: 6,
            recent: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- requests, toasts, drag

/// One outstanding effect: its id is the map key; its deadline also wakes the shell.
#[derive(Clone, Debug)]
pub(crate) struct PendingEffect {
    pub tag: RequestTag,
    pub deadline: Instant,
}
impl PendingEffect {
    pub fn new(tag: RequestTag, now: Instant) -> Self {
        let seconds = tag.wait().page_seconds();
        Self {
            tag,
            deadline: now + std::time::Duration::from_secs(seconds),
        }
    }
}

/// What an outstanding request is for; busy is derived per target, never one global flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RequestTag {
    /// None retires only display ownership; the actor still owns the serial request.
    Probe(Option<(String, String)>),
    Ready,
    Page(SessionKey),
    Body {
        session: SessionKey,
        entry: u64,
    },
    Settings(SettingsKind),
    Extensions,
    ConfigState,
    SetConfig,
    /// The Permissions page: its read, the removal of one saved entry and the session switch (the requested value).
    Permissions,
    PermissionRemove,
    SafeActions(bool),
    /// A registration change (add a provider, enable or disable a model, remove a provider). `added` is the
    /// provider to show afterwards; `focus` is the control the person was on, which a disabled button loses.
    Registry {
        added: Option<String>,
        focus: Option<ControlId>,
    },
    /// The model chosen in the session picker; then the reads: the catalog, a provider's models, the enabled models.
    Select,
    Catalog,
    Models {
        provider: String,
        refresh: bool,
    },
    Enabled,
    ProviderSecret,
    Extension(String),
    /// A plugin change (`install`: from the install form, whose failure the page shows in place).
    Plugin {
        install: bool,
    },
    OpenWorkspace,
    PickFolder,
    NewSession,
    Resume(u64),
    /// The history list of a view (`true`: archived); archive, unarchive and rename; and the approved delete.
    Sessions(bool),
    /// Where the saved heads of the session tabs lead now (the Host follows them to the leaf).
    ResolveTabs,
    ListOp,
    Delete,
    /// The work panes' documents and todo edits (`Some(v)`: made from the todo input at version `v`, cleared when it succeeds), and a palette line (`true`: waits on the Approver card).
    Todos,
    Tree,
    Layer,
    TodoEdit(Option<u64>),
    Line(bool),
    /// The inline approval card's choice and its "full text opened" report.
    Approve,
    Reviewed(String),
    Send {
        session: SessionKey,
        version: u64,
    },
    Cancel,
    CommandChat(u64),
    CommandStart(u64),
}
impl RequestTag {
    pub fn wait(&self) -> Wait {
        match self {
            Self::Probe(_) => Wait::Probe,
            Self::Models { refresh: true, .. } => Wait::Inventory,
            Self::PickFolder => Wait::Folder,
            Self::Registry { .. }
            | Self::Select
            | Self::ProviderSecret
            | Self::Extension(_)
            | Self::Plugin { .. }
            | Self::SetConfig
            | Self::PermissionRemove
            | Self::SafeActions(_)
            | Self::Delete
            | Self::Line(true) => Wait::Approval,
            _ => Wait::Read,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Severity {
    Info,
    Warn,
    Error,
}
/// At most 4. `Info` expires at `expires` (preference, default 6 s); `Warn` and `Error` stay until dismissed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Toast {
    pub count: u32,
    pub id: u32,
    pub severity: Severity,
    pub msg: crate::text::Msg,
    pub detail: Option<String>,
    pub expires: Option<Instant>,
}
/// A pointer gesture in progress: a splitter drag or a pane drag with its current drop target.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DragState {
    pub handle: DragHandle,
    pub start: (f64, f64),
    pub active: bool,
    pub over: Option<(crate::app::control::PaneId, Zone)>,
}
