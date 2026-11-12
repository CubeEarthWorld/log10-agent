//! Actions in, effects out (design §4 + R2 M1/M2/M5). One closed enum with three origins; none of
//! them is an authority: no variant grants or registers anything, and `Effect` only names the closed
//! `GuiOp` set. The one choice the page relays is the inline approval card's (`GuiOp::Approve`); the
//! Host admits it only for its pending nonce and the Approver child signs (D-G17). Frozen contract.
use super::state::{
    CatalogRow, EnabledPage, ListRow, ModelsPage, PermissionsPage, RowKind, SettingsPage,
    StatusFacts,
};
use super::{
    control::{Chord, ControlId, DragHandle, Epoch, FieldId, FocusTarget, RequestId},
    secret::Secret,
};
use crate::link::error_code::ErrorCode;
use crate::screens::settings_catalog::KeyState;
use crate::compat::{SettingsKind, Snapshot};
use crate::compat::KeyId;
use std::{rc::Rc, time::Instant};

#[derive(Debug)]
pub(crate) enum Action {
    /// The native window could not read its saved state (browser mode never restores; gui.md).
    SavedStateReset,
    /// From the page: decoded events, already ordered and exactly-once (R2 M1).
    Ui(Ui),
    /// A resolved command (keymap, button, or palette).
    #[cfg(test)]
    Cmd(super::control::CommandId),
    /// A typed Host reply or pushed fact.
    Host(HostMsg),
    /// Timers: toast expiry, save debounce, acknowledgement deadline.
    Tick(Instant),
}
#[derive(Debug)]
pub(crate) enum Ui {
    Click(ControlId),
    /// A `<select>`/switch/radio changed to `value`.
    /// A declared text field changed (latest wins per field).
    Field {
        field: FieldId,
        value: Rc<String>,
        edit: u64,
    },
    Key(Chord),
    Pointer(Pointer),
    /// The person moved focus (focusin); a Rust focus request older than this is dropped.
    Focus(FocusTarget),
    Resize {
        width: f64,
        height: f64,
    },
    /// The first frame was applied: the Host may start.
    Mounted,
    Visibility {
        hidden: bool,
    },
    /// OS language tag (`navigator.language`), at most 35 bytes.
    Locale {
        tag: Rc<str>,
    },
    /// Events whose node left the DOM before delivery (debug counter, no toast).
    StaleEvents(u32),
    Rejected(Rejection),
    /// The key field was submitted: the one-time form number it was typed in and the value (D-G21).
    /// Nothing else carries the value; the reducer keeps none of it.
    Secret {
        form: u64,
        value: Secret,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rejection {
    Limit,
    Queue,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerPhase {
    Down,
    Move,
    Up,
    Cancel,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pointer {
    pub phase: PointerPhase,
    pub handle: DragHandle,
    pub x: f64,
    pub y: f64,
    /// On `Up`: the drag handle under the pointer (a session tab drop target), as the page saw it.
    pub over: Option<DragHandle>,
}

/// What the reducer asks the driver to do. Order matters; the driver runs them after `reduce`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Effect {
    Host {
        id: RequestId,
        epoch: Epoch,
        op: GuiOp,
    },
    /// Save preferences, layout and drafts (coalesced by the saver).
    Persist,
    RejectField {
        field: FieldId,
        edit: u64,
    },
    /// Move focus; the page drops it when a newer user `focusin` was reported (`req` is increasing).
    Focus {
        target: FocusTarget,
        req: u32,
    },
}
pub(crate) type Effects = Vec<Effect>;

/// The closed set of Host operations the GUI may request: today's `backend::Operation` plus the
/// Command window's (R2 M8: person-origin only; never the orchestrator's model path).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GuiOp {
    Ready,
    /// Kept for actor diagnostics and embedding tests; normal clients use pushed Facts.
    #[cfg_attr(not(test), allow(dead_code))]
    Status,
    /// One page of registered metadata (the providers and the extensions).
    Settings {
        kind: SettingsKind,
        from: usize,
        max: usize,
    },
    /// The provider catalog as one bounded list of display rows, popular first and the custom entry last.
    Catalog,
    /// One page of a provider's models (automatic TTL listing or explicit refresh may use egress
    /// and wait on Core approval); `filter` narrows by name.
    Models {
        provider: String,
        from: usize,
        refresh: bool,
        filter: String,
        all: bool,
    },
    /// One page of the enabled models, grouped by provider: the only models the session picker offers.
    Enabled {
        from: usize,
    },
    /// Registration changes name a catalog entry, a provider or a model, never a credential or a
    /// metadata value: the Host derives the candidate `ports` once and the Core config approval
    /// decides. The key of a hosted provider is the one-time value of the key field (D-G21; `None`
    /// for a local or keyless server); it goes to the Host's keystore and is never echoed.
    AddProvider {
        catalog_id: String,
        custom_base_url: Option<String>,
        keyless: bool,
        key: Option<Secret>,
    },
    SetEnabled {
        provider: String,
        model: String,
        enabled: bool,
    },
    Probe {
        provider: String,
        model: String,
    },
    RemoveProvider {
        id: String,
    },
    SelectModel {
        id: String,
    },
    /// A new key for an added provider: a new immutable reference in the keystore after the Core grant.
    SetProviderSecret {
        id: String,
        key: Secret,
    },
    SetExtension {
        name: String,
        enabled: bool,
    },
    /// Plugins (Host only: they need the project's file port). Enabling waits on the /config approval.
    InstallPlugin {
        source: String,
        name: Option<String>,
    },
    SetPlugin {
        name: String,
        enabled: bool,
    },
    RemovePlugin {
        name: String,
    },
    ConfigState,
    SetConfig {
        key: KeyId,
        choice: usize,
    },
    /// One page of the saved command permissions; removing one entry (exactly as listed) and the session
    /// "auto-approve safe actions" switch both wait on the Core approval card.
    Permissions {
        from: usize,
    },
    RemovePermission {
        entry: crate::compat::SavedPermission,
    },
    SafeActions {
        enabled: bool,
    },
    OpenWorkspace {
        path: String,
    },
    PickFolder,
    New,
    Resume {
        head: u64,
    },
    Sessions {
        archived: bool,
        before: Option<u64>,
    },
    /// A read: where each saved tab head leads now (at most `tabs::MAX` heads).
    ResolveTabs {
        heads: Vec<u64>,
    },
    Archive {
        head: u64,
    },
    Unarchive {
        head: u64,
    },
    Rename {
        head: u64,
        name: String,
    },
    /// A human operation: the Host asks the Approver, which is the conversation card.
    Delete {
        head: u64,
    },
    Read {
        cursor: Option<u64>,
        max: usize,
    },
    ReadBody {
        entry: u64,
        offset: u64,
        max: usize,
    },
    Send {
        text: String,
        steer: bool,
    },
    Cancel,
    CommandChat {
        text: String,
    },
    CommandStart {
        builder: String,
        text: String,
    },
    /// A `/command` line `work::classify` allows without human input (`Direct` or `Switch`); the
    /// actor checks it again. `CommandNative` waits on the native Approver (`Native`).
    Line {
        line: String,
    },
    LineNative {
        line: String,
    },
    /// The work panes' documents and the todo operations the model's tool also has.
    Todos {
        from: usize,
    },
    Tree,
    Layer,
    Todo(super::work::TodoEdit),
    /// The person's choice on the inline approval card and that they opened its full text. These are
    /// requests, not answers: the Host admits one only for the pending front nonce, once, after the
    /// card was shown (`hostlink::inline`), and the Approver child still verifies and signs.
    Approve {
        nonce: String,
        decision: crate::link::inline::Decision,
    },
    Reviewed {
        nonce: String,
    },
}

impl GuiOp {
    pub fn wait(&self) -> super::control::Wait {
        use super::control::Wait;
        match self {
            Self::Probe { .. } => Wait::Probe,
            Self::Models { refresh: true, .. } => Wait::Inventory,
            Self::PickFolder => Wait::Folder,
            Self::SetProviderSecret { .. }
            | Self::AddProvider { .. }
            | Self::SetEnabled { .. }
            | Self::RemoveProvider { .. }
            | Self::SelectModel { .. }
            | Self::SetExtension { .. }
            | Self::InstallPlugin { .. }
            | Self::SetPlugin { .. }
            | Self::RemovePlugin { .. }
            | Self::SetConfig { .. }
            | Self::RemovePermission { .. }
            | Self::SafeActions { .. }
            | Self::Delete { .. }
            | Self::LineNative { .. } => Wait::Approval,
            _ => Wait::Read,
        }
    }
}

// ---------------------------------------------------------------- Host to UI

/// Everything the Host sends, stamped with the epoch it was produced in; the reducer drops any
/// message whose epoch differs from `state.host.epoch` (R2 M5).
#[derive(Debug)]
pub(crate) struct HostMsg {
    pub epoch: Epoch,
    pub body: HostBody,
}
#[derive(Debug)]
pub(crate) enum HostBody {
    Reply {
        id: RequestId,
        result: Result<HostReply, HostError>,
    },
    /// Pushed on change only (latest wins, one slot).
    Facts(Box<StatusFacts>),
    Command(Box<Snapshot>),
    /// A run finished; `error` is set when it failed.
    RunFinished {
        error: Option<HostError>,
    },
    /// An unsolicited Host error (peer inbox, native input registration).
    Notice(HostError),
}
/// One typed reply per request; serialized once by the actor, never a JSON value.
#[derive(Debug)]
pub(crate) enum HostReply {
    Probe(crate::compat::ProbeResult),
    Ready,
    Page(LogPage),
    Body(BodyPage),
    Settings(Box<SettingsPage>),
    Catalog(Vec<CatalogRow>),
    Models(Box<ModelsPage>),
    Enabled(EnabledPage),
    /// A conversation was started or resumed; `session` is the new current id.
    Folder(FolderOutcome),
    Workspace {
        path: String,
    },
    ConfigState(Vec<KeyState>),
    Permissions(Box<PermissionsPage>),
    /// What the session switch is after the request (a ceiling can refuse turning it on).
    Switched(bool),
    Sessions(ListPage),
    Tabs(Vec<(u64, super::tabs::Resolved)>),
    Command(Box<Snapshot>),
    /// The result text of a `/command` line (at most 4 KiB).
    Text(String),
    Todos(super::work::TodoPage),
    Tree(super::work::Tree),
    Layer(super::work::Layer),
    Ack,
}
#[derive(Debug, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum FolderOutcome {
    Selected { path: String },
    Cancelled {},
}
/// One bounded page of the history list, newest first; `more` says older rows were left out.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ListPage {
    pub rows: Vec<ListRow>,
    pub more: bool,
    pub next: Option<u64>,
}
/// A page of Log headers, newest first (`next` is the cursor of the following older page).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LogPage {
    pub entries: Vec<PageEntry>,
    pub head: Option<u64>,
    pub next: Option<u64>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PageEntry {
    pub id: u64,
    pub kind: RowKind,
    pub tool: Option<crate::compat::transcript::Tool>,
    pub peer: Option<String>,
    pub body: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BodyPage {
    pub entry: u64,
    pub offset: u64,
    pub bytes: Vec<u8>,
    pub next: u64,
    pub eof: bool,
}

/// A machine code plus bounded detail; text for the person is `error_text::error_msg(code)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostError {
    pub code: ErrorCode,
    pub detail: String,
}
impl HostError {
    /// Detail is cut to 4 KiB at a character boundary.
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        let mut detail = detail.into();
        if detail.len() > 4096 {
            let mut end = 4096;
            while !detail.is_char_boundary(end) {
                end -= 1;
            }
            detail.truncate(end);
        }
        Self { code, detail }
    }
}
