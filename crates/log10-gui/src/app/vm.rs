//! View models: pure projections of `AppState`, one per region (design §4, R2 M2). All
//! `PartialEq` (the shell sets a region signal only when its model changed). Bodies are `Rc` so
//! equal projections share memory. Draft text never appears here: only length and flags (the text
//! travels in `values.fields`). Static labels are looked up by the screens with `t(vm.lang, MSG)`.
use super::control::{ControlId, PaneId, SessionKey};
use super::state::{MotionPref, OverlayKind, RowKind, Severity, ThemePref};
use crate::link::inline::Remember;
use crate::layout::{Axis, ContribId, Rect, Side, SplitPath, ViewRef};
use crate::screens::settings_catalog::{Group, Page};
use crate::text::{Choice, Lang, Msg};
use crate::ui::Variant;
use crate::compat::Snapshot;
use crate::compat::KeyId;
use std::rc::Rc;

// ---------------------------------------------------------------- top bar

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusWord {
    NoProject,
    Ready,
    Running,
    Stopped,
}
/// Status left, facts right, notices (toasts) separate. Counts come from Host facts only.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TopBarVm {
    pub status: StatusWord,
    pub status_text: String,
    pub workspace: Option<String>,
    pub approver: bool,
    pub input_registered: bool,
    pub pending_approvals: usize,
    pub pending_lands: usize,
    pub approver_text: String,
    pub input_text: String,
    pub approvals_text: Option<String>,
    pub lands_text: Option<String>,
}

// ---------------------------------------------------------------- desktop

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TabVm {
    pub title: String,
    pub active: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaneVm {
    pub id: PaneId,
    pub rect: Rect,
    pub title: String,
    pub variant: Variant,
    /// The active view, so the shell mounts the right screen.
    pub view: ViewRef,
    pub tabs: Vec<TabVm>,
    pub drag_label: String,
    pub menu_label: String,
    /// The project window is fixed (no drag handle); `menu` is false when its "…" menu would be empty.
    pub fixed: bool,
    pub menu: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MenuItemVm {
    pub control: ControlId,
    pub label: String,
}
/// The open pane-header menu, placed at the desktop coordinates of its pane's top right.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MenuVm {
    pub x: f64,
    pub y: f64,
    pub label: String,
    pub items: Vec<MenuItemVm>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SplitVm {
    pub path: SplitPath,
    pub axis: Axis,
    pub rect: Rect,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub label: String,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreviewVm {
    pub rect: Rect,
    pub label: String,
}
/// One session tab of the session window (R8).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionTabVm {
    /// Stable key: the saved tab head, or `new-{index}` while it has none.
    pub id: String,
    pub index: usize,
    pub label: String,
    pub active: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DesktopVm {
    pub panes: Vec<PaneVm>,
    pub splits: Vec<SplitVm>,
    pub preview: Option<PreviewVm>,
    pub menu: Option<MenuVm>,
    pub dragging: bool,
    pub dragged: Option<PaneId>,
    pub session_tabs: Vec<SessionTabVm>,
    pub tabs_label: String,
    pub tabs_hint: String,
    pub sidebar: Side,
    /// True while an overlay is open: the desktop is `inert` (the top bar never is).
    pub inert: bool,
}

// ---------------------------------------------------------------- project

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectSessionVm {
    pub meta: String,
    pub head: u64,
    pub title: String,
    pub label: String,
    pub selected: bool,
    pub running: bool,
    pub waiting: bool,
    /// Switching is not possible now (this is the shown one, or a run or request is in the way).
    pub busy: bool,
    /// Rename, archive and unarchive wait for an idle Host; delete also asks the Approver (the card) and is not the shown one.
    pub can_change: bool,
    pub can_delete: bool,
    pub renaming: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectVm {
    pub lang: Lang,
    pub workspace: Option<String>,
    pub name: Option<String>,
    pub sessions: Vec<ProjectSessionVm>,
    pub can_new: bool,
    pub can_open: bool,
    /// The archived view is shown; `more` older rows are not listed; the rename field's length when open.
    pub archived: bool,
    pub more: bool,
    pub name_len: usize,
    /// The windows that can be opened or closed from the project pane (the registry, closable ones).
    pub windows: Vec<WindowSwitchVm>,
    /// A newer page exists above the shown older one.
    pub paged: bool,
}

// ---------------------------------------------------------------- session

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowVm {
    pub id: u64,
    pub kind: RowKind,
    pub tool: Option<crate::compat::transcript::Tool>,
    pub label: String,
    pub body: Option<Rc<String>>,
    pub has_body: bool,
    pub offset: u64,
    pub next: u64,
    pub eof: bool,
}
pub(crate) struct HistoryRunVm<'a> {
    pub rows: &'a [RowVm],
    pub turn: crate::compat::transcript::Turn,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ViewerVm {
    pub entry: u64,
    pub failed: bool,
    pub title: String,
    pub pages: Vec<Rc<String>>,
    pub more: bool,
}
/// Unanswered approvals drawn in the conversation: `after` is the last row of the open tool call
/// they belong to (the card follows it, and that row is unfolded); `None` puts the card at the end.
/// Facts only: the answer is given on the approval card, never here.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ApprovalVm {
    pub reviews: Vec<String>,
    pub after: Option<u64>,
    pub count: String,
    /// Present when the Host published an inline card; otherwise the request has no card to answer on.
    pub card: Option<CardVm>,
}
/// A run of review text: `private` runs are the verified `[PRIVATE a..b]…[/PRIVATE]` marks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seg {
    pub text: String,
    pub private: bool,
}
/// The inline approval card: one sentence and the answers; everything else is behind `details`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CardVm {
    pub nonce: String,
    pub lang: Lang,
    pub sentence: String,
    pub destination: Option<String>,
    pub confirm: bool,
    pub flags: Vec<String>,
    pub notices: Vec<String>,
    pub origins: Vec<String>,
    pub matches: Option<String>,
    pub more: Option<String>,
    pub armed: bool,
    pub options: bool,
    pub need_review: bool,
    pub can_remember: bool,
    pub can_answer: bool,
    /// Several same-kind requests share this card: the answers are "allow all once" and "deny all".
    pub group: bool,
    /// Which of the three "remember" answers is being previewed, the plain-words preview of the chosen
    /// candidates (before anything is saved) and the line about where it can be undone.
    pub remember: Option<Remember>,
    pub preview: Option<String>,
    pub hint: Option<String>,
    pub patterns: Vec<(String, bool)>,
    pub rows: Vec<(String, String)>,
    pub pages: Vec<(String, Vec<Seg>)>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HistoryVm {
    pub lang: Lang,
    pub project: bool,
    pub key: Option<SessionKey>,
    pub rows: Rc<[RowVm]>,
    pub older: bool,
    pub latest: bool,
    pub hidden: bool,
    /// The assistant reply being streamed into this conversation (display only).
    pub streaming: Option<Rc<String>>,
    pub approval: Option<ApprovalVm>,
    pub viewer: Option<ViewerVm>,
    pub sidebar: SidebarVm,
    /// The message just sent and not yet confirmed by the Host (shown dimmed).
    pub pending_user: Option<Rc<String>>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SidebarVm {
    pub tab: u8,
    pub closed: bool,
    pub url: Option<String>,
    pub revision: u32,
    pub agents: Vec<(String, String)>,
    pub tasks: Vec<(String, String)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendButton {
    Send,
    Stop,
}
/// The composer without its text. R2 M10: Stop only when running and the draft is empty;
/// otherwise Send, which queues (Ctrl+Enter steers).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ComposerVm {
    pub lang: Lang,
    pub key: Option<SessionKey>,
    pub len: usize,
    pub empty: bool,
    pub model: Option<String>,
    pub running: bool,
    pub button: SendButton,
    /// `disabled` holds only while the Host is not ready (Lean `Desk.shown_inputs_are_enabled`).
    pub queued: usize,
    pub restored: bool,
    pub busy_send: bool,
    pub disabled: bool,
    /// The footer under the composer (R8): the permission mode (index into the Settings choices),
    /// the project folder's name and whether it can still change (only before the first message).
    pub mode: Option<usize>,
    pub folder: Option<String>,
    pub folder_locked: bool,
    pub native_busy: bool,
    pub status: Option<StatusVm>,
    /// A tab switch is in flight: keep the composer, disabled.
    pub switching: bool,
}
pub(crate) use crate::compat::phase::Phase;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StatusVm {
    pub phase: Phase,
    pub secs: Option<u64>,
    pub tool: Option<String>,
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NavItemVm {
    pub label: String,
    pub page: Page,
    pub ext: Option<String>,
    pub current: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NavGroupVm {
    pub group: Group,
    pub items: Vec<NavItemVm>,
    pub note: Option<Msg>,
}
/// A model of the shown provider: its switch is the approved registration; `hint` is context, thinking, tools and images as small text.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelRowVm {
    pub id: String,
    pub enabled: bool,
    pub in_use: bool,
    pub hint: String,
}
/// A provider row: the address and whether a key is set (never the key or its reference).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProviderRowVm {
    pub id: String,
    pub origin: String,
    pub authed: bool,
    pub local: bool,
    pub selected: bool,
}
/// A catalog row of the Add panel: name, one line of hint (the catalog's reason in `title` when it cannot be added yet).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CatalogRowVm {
    pub id: String,
    pub name: String,
    pub hint: String,
    pub title: String,
    pub available: bool,
}
/// The picked entry and the only things it still needs: a key (the key field), for the custom entry an address.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChosenVm {
    pub name: String,
    pub custom: bool,
    pub needs_key: bool,
    pub keyless: bool,
    pub can_confirm: bool,
    pub key: Option<KeyVm>,
}
/// The open key field (D-G21): the one-time form number its submit must name, and whether a submit is
/// in flight. Never the key, which no state or view model holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyVm {
    pub form: u64,
    pub saving: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AddVm {
    pub rows: Vec<CatalogRowVm>,
    pub pager: Option<Pager>,
    pub chosen: Option<ChosenVm>,
    pub loading: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelsVm {
    pub providers: Vec<ProviderRowVm>,
    pub provider_pager: Option<Pager>,
    /// The shown provider's models; `loading` until its page arrived, `fetching` while the provider is asked.
    pub picked: Option<String>,
    pub models: Vec<ModelRowVm>,
    pub model_pager: Option<Pager>,
    pub loading: bool,
    pub fetching: bool,
    /// One line about where the list came from (and, as `title`, the fixed reason code of a failed fetch).
    pub note: Option<(Msg, String)>,
    pub failed: Option<String>,
    /// The failure is the missing `provider_catalog` extension, which the Extensions page turns on.
    pub needs_extension: bool,
    /// The filter box shows only when the list has more than one page or is filtered.
    pub filter: bool,
    pub models_all: bool,
    pub can_remove: bool,
    pub removing: bool,
    /// At least one model is on, so the person can start.
    pub start: bool,
    /// The key field of the shown provider (replace or set its key).
    pub key: Option<(String, KeyVm)>,
    pub custom: bool,
    pub can_add_model: bool,
    pub probe: Option<(String, Option<crate::compat::ProbeResult>)>,
    pub show_probe: bool,
    pub add: Option<AddVm>,
}
/// The session model picker: the enabled models only, grouped by provider (the provider first).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PickerRowVm {
    pub id: String,
    pub model: String,
    pub selected: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PickerGroupVm {
    pub provider: String,
    pub rows: Vec<PickerRowVm>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PickerVm {
    pub open: bool,
    pub lang: Lang,
    pub groups: Vec<PickerGroupVm>,
    pub pager: Option<Pager>,
    pub loading: bool,
    pub busy: bool,
    pub running: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtensionRowVm {
    pub id: String,
    pub trust: String,
    pub enabled: bool,
    pub tools: usize,
    pub builders: usize,
    pub roles: usize,
    pub form: String,
}
/// One installed plugin: `summary` is the version and part counts; `notes` are the parts left
/// out (unsupported, or an MCP server that cannot start), shown only on request.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PluginRowVm {
    pub name: String,
    pub summary: String,
    pub notes: Vec<String>,
    pub enabled: bool,
    pub removing: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PluginsVm {
    pub rows: Vec<PluginRowVm>,
    pub pager: Option<Pager>,
    pub error: Option<String>,
    pub can_install: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChoiceVm<T> {
    pub value: T,
    pub label: String,
    pub selected: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WindowSwitchVm {
    pub contrib: ContribId,
    pub title: Msg,
    pub open: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pager {
    pub from: usize,
    pub more: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeyRowVm {
    pub key: KeyId,
    pub title: Msg,
    pub note: Msg,
    pub in_development: bool,
    pub chosen: Option<usize>,
    pub labels: Vec<Msg>,
    pub enabled: bool,
}
/// One saved command permission: `project` is the workspace root, or `None` for every project.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PermissionRowVm {
    pub pattern: String,
    pub project: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PermissionsVm {
    pub rows: Vec<PermissionRowVm>,
    pub pager: Option<Pager>,
    pub auto_approve: bool,
    pub blocked: bool,
    pub user_default: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SettingsBody {
    Loading,
    Unavailable,
    Permissions(Box<PermissionsVm>),
    Models(Box<ModelsVm>),
    Appearance {
        theme: Vec<ChoiceVm<ThemePref>>,
        language: Vec<ChoiceVm<Choice>>,
        motion: Vec<ChoiceVm<MotionPref>>,
        layout_registered: bool,
        sidebar: Side,
    },
    Licenses(Option<(usize, usize)>),
    Extensions {
        rows: Vec<ExtensionRowVm>,
        more: bool,
    },
    ExtensionEntry {
        row: Option<ExtensionRowVm>,
    },
    Plugins(Box<PluginsVm>),
    Keys {
        rows: Vec<KeyRowVm>,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SettingsVm {
    pub text_size: u16,
    pub lang: Lang,
    pub page: Page,
    pub title: String,
    pub groups: Vec<NavGroupVm>,
    pub base: Vec<NavGroupVm>,
    pub ext_more: bool,
    pub body: SettingsBody,
    /// An approval-gated change is waiting for its card: every such button waits (one at a time).
    pub busy_native: bool,
    pub busy_load: bool,
}

// ---------------------------------------------------------------- dialogs

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RecentVm {
    pub name: String,
    pub path: String,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FolderVm {
    pub lang: Lang,
    pub path_len: usize,
    pub recent: Vec<RecentVm>,
    pub can_open: bool,
    pub busy_browse: bool,
    pub busy_open: bool,
    pub browse: bool,
    pub has_workspace: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NewSessionVm {
    pub lang: Lang,
    pub busy: bool,
    pub can_start: bool,
    pub note: Option<Msg>,
}

// ---------------------------------------------------------------- command

/// The Command window. Labels and floor come from the Host snapshot only (R2 M8); the GUI only
/// arranges them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CommandVm {
    pub slots: std::collections::BTreeMap<String, u32>,
    pub pins: std::collections::BTreeMap<String, [f32; 2]>,
    /// A bubble drag is moving: the graph follows it without move animations.
    pub dragging: bool,
    /// The bubble that follows the pointer (it never glides, and never yields to a push).
    pub held: Option<String>,
    /// A project is open (so a missing snapshot means Command could not connect, not "open a folder").
    pub project_open: bool,
    pub lang: Lang,
    pub selected: Option<String>,
    pub recent: std::collections::BTreeSet<String>,
    pub snapshot: Rc<Snapshot>,
    pub names: std::collections::BTreeMap<String, String>,
    pub connected: bool,
    pub builder: Option<String>,
    pub chat_empty: bool,
    pub busy_chat: bool,
    pub busy_start: bool,
    /// Whole seconds since the commander began replying (the status line counts them).
    pub busy_secs: Option<u64>,
}

// ---------------------------------------------------------------- overlays and toasts

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OverlayVm {
    pub lang: Lang,
    pub layers: Vec<OverlayKind>,
    /// The inline approval card, drawn above the open overlays so a request from Settings or the palette is never hidden.
    pub approval: Option<CardVm>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToastVm {
    pub id: u32,
    pub severity: Severity,
    pub text: String,
    pub detail: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToastsVm {
    pub lang: Lang,
    pub items: Vec<ToastVm>,
}
