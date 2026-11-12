//! Typed identifiers and controls (design §4, R2 M1/M3/M6). Frozen contract: the reducer, not the
//! view, decides what a control means; the page only ever names a control the Rust render produced.
use super::state::{MotionPref, ThemePref};
use crate::link::inline::Remember;
use crate::layout::{ContribId, Side, SplitPath};
use crate::screens::settings_catalog::Page;
use crate::text::Choice;
use crate::compat::KeyId;
use serde::Serialize;
use std::rc::Rc;

/// A selected Log branch reference, or a launch-local key for a selection made while empty: 1..=64 printable ASCII bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) struct SessionKey(pub Rc<str>);
impl SessionKey {
    pub fn new(text: &str) -> Option<Self> {
        (!text.is_empty() && text.len() <= 64 && text.bytes().all(|b| b.is_ascii_graphic()))
            .then(|| Self(text.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Display for SessionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
/// Id of one outstanding Host request (allocated by the reducer, at most 32 live).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) struct RequestId(pub u32);
/// Generation of the open Host; stamped on every request, reply and pushed fact (R2 M5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
pub(crate) struct Epoch(pub u32);
impl Epoch {
    pub fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}
/// Depth-first index of a pane in the current layout tree; see `layout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) struct PaneId(pub u16);

/// A text field the page reports (`data-field`), declared by the Rust-rendered element (R2 M3).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FieldId {
    BrowserUrl(SessionKey),
    Draft(SessionKey),
    FolderPath,
    CommandChat,
    SessionName,
    Palette,
    TodoInput,
    CatalogSearch,
    CustomUrl,
    ModelFilter,
    CustomModel,
    PluginSource,
    PluginName,
}
impl FieldId {
    pub fn to_attr(&self) -> String {
        match self {
            Self::BrowserUrl(key) => format!("browser-url:{key}"),
            Self::Draft(key) => format!("draft:{key}"),
            Self::FolderPath => "folder-path".into(),
            Self::CommandChat => "command-chat".into(),
            Self::SessionName => "session-name".into(),
            Self::Palette => "palette".into(),
            Self::TodoInput => "todo-input".into(),
            Self::CatalogSearch => "catalog-search".into(),
            Self::CustomUrl => "custom-url".into(),
            Self::ModelFilter => "model-filter".into(),
            Self::CustomModel => "custom-model".into(),
            Self::PluginSource => "plugin-source".into(),
            Self::PluginName => "plugin-name".into(),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text.split_once(':') {
            Some(("browser-url", key)) => SessionKey::new(key).map(Self::BrowserUrl),
            Some(("draft", key)) => SessionKey::new(key).map(Self::Draft),
            None => match text {
                "folder-path" => Some(Self::FolderPath),
                "command-chat" => Some(Self::CommandChat),
                "session-name" => Some(Self::SessionName),
                "palette" => Some(Self::Palette),
                "todo-input" => Some(Self::TodoInput),
                "catalog-search" => Some(Self::CatalogSearch),
                "custom-url" => Some(Self::CustomUrl),
                "model-filter" => Some(Self::ModelFilter),
                "custom-model" => Some(Self::CustomModel),
                "plugin-source" => Some(Self::PluginSource),
                "plugin-name" => Some(Self::PluginName),
                _ => None,
            },
            _ => None,
        }
    }
}

/// What a pointer gesture grabbed, from the element's `data-drag`: `split:<a|b path>` or `pane:<n>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DragHandle {
    Split(SplitPath),
    Pane(PaneId),
    /// A session tab of the session window, by its position (reordered by dropping it on another tab).
    SessionTab(usize),
    /// A Command graph bubble, by its node id (D-GDRAG31).
    Bubble(String),
}
impl DragHandle {
    pub fn to_attr(&self) -> String {
        match self {
            Self::Split(path) => format!("split:{}", path.to_attr()),
            Self::Pane(id) => format!("pane:{}", id.0),
            Self::SessionTab(index) => format!("stab:{index}"),
            Self::Bubble(id) => format!("node:{id}"),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text.split_once(':')? {
            ("split", path) => SplitPath::parse(path).map(Self::Split),
            ("pane", n) => n.parse().ok().map(|n| Self::Pane(PaneId(n))),
            ("stab", n) => n
                .parse()
                .ok()
                .filter(|n| *n < crate::app::tabs::MAX)
                .map(Self::SessionTab),
            // Page input: a bounded, non-empty id; the reducer drags only a node that exists.
            ("node", id) if !id.is_empty() && id.len() <= 512 => Some(Self::Bubble(id.to_owned())),
            _ => None,
        }
    }
}

/// A keyboard chord such as `Ctrl+Shift+Enter` (key names as `KeyboardEvent.key`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: Rc<str>,
}
impl Chord {
    pub fn to_attr(&self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.meta, "Meta"),
        ] {
            if on {
                out.push_str(name);
                out.push('+');
            }
        }
        out.push_str(&self.key);
        out
    }
    pub fn parse(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > 40 {
            return None;
        }
        let (mods, key) = if let Some(head) = text.strip_suffix('+') {
            if text != "+" && !text.ends_with("++") {
                return None;
            }
            (head.strip_suffix('+').unwrap_or(head), "+")
        } else {
            text.rsplit_once('+').unwrap_or(("", text))
        };
        if key.is_empty() || key.len() > 16 || (key.contains('+') && key != "+") {
            return None;
        }
        let mut chord = Self {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            key: key.into(),
        };
        for name in mods.split('+').filter(|name| !name.is_empty()) {
            let flag = match name {
                "Ctrl" => &mut chord.ctrl,
                "Alt" => &mut chord.alt,
                "Shift" => &mut chord.shift,
                "Meta" => &mut chord.meta,
                _ => return None,
            };
            if std::mem::replace(flag, true) {
                return None;
            }
        }
        Some(chord)
    }
}

/// Keyboard scope, innermost first: overlay, focused splitter, composer, pane, global.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Scope {
    Global,
    Composer,
    Rename,
    Splitter,
    Overlay,
    Approval,
}
/// Keyboard resize of a focused splitter (R2 M12; arrows ±16 px, Shift+arrows snap, Home/End).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SplitKey {
    Dec,
    Inc,
    SnapDec,
    SnapInc,
    Min,
    Max,
}

/// A resolved command (keymap, button, or palette). Never an authority: the approval commands only
/// name the card's buttons, and the Host decides whether the answer is admissible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CommandId {
    /// Enter: queue the composer text; Ctrl+Enter: steer; Esc: stop while running (R2 M10).
    Send,
    Steer,
    Stop,
    CloseOverlay,
    OpenSettings,
    OpenFolder,
    NewSession,
    /// Ctrl+T / Ctrl+W: a new session tab, and closing the current one (R8).
    NewTab,
    CloseTab,
    /// Ctrl+Tab / Ctrl+Shift+Tab: cycle through session tabs like a browser.
    NextTab,
    PrevTab,
    /// Esc: end a pane drag or close the pane menu.
    DragCancel,
    /// Enter and Esc in the session name field.
    RenameSave,
    RenameCancel,
    /// Ctrl+K, and Enter in the palette's field.
    OpenPalette,
    RunPalette,
    /// Pane-header menu (WCAG 2.5.7 alternative to dragging, M12).
    MovePane {
        pane: PaneId,
        to: Side,
    },
    ClosePane(PaneId),
    Split(SplitKey),
    /// While focus is on the approval card: the card's answers; anywhere: go to the card.
    ApproveOnce,
    ApproveOptions,
    ApproveDeny,
    FocusApproval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Direction {
    Prev,
    Next,
}
/// Effect lifetime policy shared by reducer and actor; contains no authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    Read,
    Inventory,
    Approval,
    Folder,
    Probe,
}
impl Wait {
    pub fn serial(self) -> bool {
        self != Self::Read
    }
    pub fn actor_seconds(self) -> u64 {
        match self {
            Self::Folder => 120,
            Self::Probe => 15,
            _ => 600,
        }
    }
    pub fn page_seconds(self) -> u64 {
        match self {
            Self::Approval => 605,
            Self::Folder => 125,
            Self::Probe => 20,
            _ => 120,
        }
    }
}
/// Which overlay (or the base) owns a control: the reducer drops a `Ui` event whose control is not
/// owned by the top overlay while the stack is non-empty (R2 M6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlScope {
    Base,
    Settings,
    Picker,
    Folder,
    NewSession,
    Palette,
    Toast,
    Approval,
}

/// Every control of design §11, closed per screen. The view renders `onclick -> Ui::Click(id)`;
/// `key()` is the stable `data-focus` text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ControlId {
    SidebarTab {
        session: SessionKey,
        tab: u8,
    },
    #[allow(dead_code)] // constructed by WP-1 (settings) and handled by WP-2
    SidebarSide(crate::layout::Side),
    BrowserAddress(SessionKey),
    BrowserOpen(SessionKey),
    BrowserRefresh(SessionKey),
    // top bar and desktop chrome
    PaneMenu(PaneId),
    PaneMenuItem {
        pane: PaneId,
        command: CommandId,
    },
    PaneTab {
        pane: PaneId,
        index: usize,
    },
    Splitter(SplitPath),
    // project
    ProjectName,
    ListOlder,
    ListNewest,
    SessionRow(u64),
    SessionTab(usize),
    FooterFolder,
    SessionRename(u64),
    SessionArchive(u64),
    SessionUnarchive(u64),
    SessionDelete(u64),
    SessionNameInput,
    SessionNameSave,
    SessionNameCancel,
    ListView(bool),
    NewSession,
    OpenSettings,
    // session and composer
    Composer(SessionKey),
    Send(SessionKey),
    Stop(SessionKey),
    ModelChip(SessionKey),
    OlderRows(SessionKey),
    LatestRows(SessionKey),
    ViewerOpen {
        session: SessionKey,
        entry: u64,
    },
    ViewerClose(SessionKey),
    RowNext {
        session: SessionKey,
        entry: u64,
    },
    // settings overlay
    SettingsNav {
        page: Page,
        ext: Option<String>,
    },
    SettingsExtMore,
    /// Open one licence page (index, text page), or None for the list.
    License(Option<(usize, usize)>),
    SettingsClose,
    ConfigChoice {
        key: KeyId,
        index: usize,
    },
    ExtensionSwitch {
        name: String,
        enabled: bool,
    },
    // the Plugins page: a switch and a two-press remove per plugin, the install form, previous/next
    PluginSwitch {
        name: String,
        enabled: bool,
    },
    PluginRemove(String),
    PluginSourceInput,
    PluginNameInput,
    PluginInstall,
    PluginPage(Direction),
    // the Permissions page: a saved entry by its index in the shown page, the session switch (the value it asks for), previous/next
    PermissionRemove(usize),
    SafeActions(bool),
    PermissionsPage(Direction),
    // the Models page: added providers, then the shown provider's models (a switch each); the key is typed in the key field (D-G21)
    ProviderPick(String),
    ProviderPage(Direction),
    ProviderSecret(String),
    KeyInput,
    KeyCancel,
    ProviderRemove(String),
    ModelSwitch {
        model: String,
        enabled: bool,
    },
    ModelsRefresh,
    ModelsOlder,
    ModelsPage(Direction),
    ModelFilterInput,
    ModelProbe(String),
    CustomModelInput,
    CustomModelEnable,
    // the Add-provider panel: search the catalog, pick one, give only what it needs (a key in the native input; the custom entry also an address)
    ProviderAdd,
    AddSearchInput,
    CatalogPick(String),
    CatalogPage(Direction),
    AddBack,
    AddUrlInput,
    AddKeyless,
    AddConfirm,
    // the session model picker: the enabled models by provider
    PickerRow(String),
    PickerPage(Direction),
    PickerClose,
    PickerManage,
    PickerAdd,
    ThemeChoice(ThemePref),
    LanguageChoice(Choice),
    TextSize(u16),
    MotionChoice(MotionPref),
    LayoutRegister,
    LayoutInitial,
    LayoutDefault,
    WindowSwitch(ContribId),
    // open-folder overlay
    FolderPathInput,
    FolderBrowse,
    FolderRecent(usize),
    FolderOpen,
    FolderCancel,
    // new-session overlay
    NewSessionStart,
    NewSessionCancel,
    // command
    CommandRoot,
    CommandCard(String),
    CommandDismiss(String),
    CommandChatInput,
    CommandChatSend,
    CommandBuilder(String),
    CommandStart,
    // work panes: todo, Log forest, layer
    TodoTab(String),
    TodoItemState {
        list: String,
        item: String,
    },
    TodoItemEdit {
        list: String,
        item: String,
    },
    TodoItemRemove {
        list: String,
        item: String,
    },
    TodoHold {
        list: String,
        held: bool,
    },
    TodoDeleteList(String),
    TodoInput,
    TodoAdd,
    TodoNewList,
    TodoCancel,
    TodoPage(Direction),
    TreeRow(u64),
    TreeResume,
    TreeFork,
    TreeRewind,
    LayerRefresh,
    LayerLand,
    // command palette overlay
    PaletteInput,
    PaletteRun,
    PaletteClose,
    PaletteBrowser,
    PaletteCandidate(usize),
    // toasts
    ToastDismiss(u32),
    // the inline approval card (usable above every overlay)
    ApprovalAnchor,
    ApprovalJump,
    ApprovalOnce,
    ApprovalRemember(Remember),
    ApprovalOptions,
    ApprovalReviewed(String),
    ApprovalDeny,
    ApprovalPattern(u8),
}
impl ControlId {
    pub fn input_field(&self) -> Option<FieldId> {
        match self {
            Self::BrowserOpen(key) => Some(FieldId::BrowserUrl(key.clone())),
            Self::Send(key) => Some(FieldId::Draft(key.clone())),
            Self::SessionNameSave => Some(FieldId::SessionName),
            Self::FolderOpen => Some(FieldId::FolderPath),
            Self::CommandChatSend | Self::CommandStart => Some(FieldId::CommandChat),
            Self::PaletteRun => Some(FieldId::Palette),
            Self::TodoAdd | Self::TodoNewList => Some(FieldId::TodoInput),
            // The address typed for the custom entry must have reached Rust before it is sent.
            Self::AddConfirm => Some(FieldId::CustomUrl),
            Self::CustomModelEnable => Some(FieldId::CustomModel),
            Self::PluginInstall => Some(FieldId::PluginSource),
            _ => None,
        }
    }
    pub fn input_dependency(&self) -> Option<String> {
        self.input_field().map(|field| field.to_attr())
    }

    pub fn key(&self) -> String {
        format!("{self:?}")
    }
    pub fn scope(&self) -> ControlScope {
        use ControlId::*;
        match self {
            SettingsNav { .. }
            | SettingsExtMore
            | License(_)
            | ConfigChoice { .. }
            | SettingsClose
            | ExtensionSwitch { .. }
            | PluginSwitch { .. }
            | PluginRemove(_)
            | PluginSourceInput
            | PluginNameInput
            | PluginInstall
            | PluginPage(_)
            | PermissionRemove(_)
            | SafeActions(_)
            | PermissionsPage(_)
            | ProviderPick(_)
            | ProviderPage(_)
            | ProviderSecret(_)
            | KeyInput
            | KeyCancel
            | ProviderRemove(_)
            | ModelSwitch { .. }
            | ModelsRefresh
            | ModelsOlder
            | ModelsPage(_)
            | ModelFilterInput
            | ModelProbe(_)
            | CustomModelInput
            | CustomModelEnable
            | ProviderAdd
            | AddSearchInput
            | CatalogPick(_)
            | CatalogPage(_)
            | AddBack
            | AddUrlInput
            | AddKeyless
            | AddConfirm
            | ThemeChoice(_)
            | LanguageChoice(_)
            | TextSize(_)
            | MotionChoice(_)
            | LayoutRegister
            | LayoutInitial
            | LayoutDefault
            | SidebarSide(_) => ControlScope::Settings,
            PickerRow(_) | PickerPage(_) | PickerClose | PickerManage | PickerAdd => {
                ControlScope::Picker
            }
            FolderPathInput | FolderBrowse | FolderRecent(_) | FolderOpen | FolderCancel => {
                ControlScope::Folder
            }
            NewSessionStart | NewSessionCancel => ControlScope::NewSession,
            PaletteInput | PaletteRun | PaletteClose | PaletteBrowser | PaletteCandidate(_) => {
                ControlScope::Palette
            }
            TreeRow(_) | TreeResume | TreeFork | TreeRewind => ControlScope::Base,
            ToastDismiss(_) => ControlScope::Toast,
            ApprovalAnchor | ApprovalJump | ApprovalOnce | ApprovalRemember(_)
            | ApprovalOptions | ApprovalReviewed(_) | ApprovalDeny | ApprovalPattern(_) => {
                ControlScope::Approval
            }
            _ => ControlScope::Base,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Region {
    TopBar,
    Overlay(u8),
}
/// Where focus is (or should go): a region and the control inside it. Rust is the authority;
/// the page reports real user focus with `Ui::Focus` so the model follows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FocusTarget {
    pub region: Region,
    pub key: ControlId,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_submit_controls_wait_for_fields() {
        let key = SessionKey::new("log:a").unwrap();
        for (control, field) in [
            (ControlId::Send(key.clone()), FieldId::Draft(key.clone())),
            (ControlId::SessionNameSave, FieldId::SessionName),
            (ControlId::FolderOpen, FieldId::FolderPath),
            (ControlId::CommandChatSend, FieldId::CommandChat),
            (ControlId::CommandStart, FieldId::CommandChat),
            (ControlId::PaletteRun, FieldId::Palette),
            (ControlId::TodoAdd, FieldId::TodoInput),
            (ControlId::TodoNewList, FieldId::TodoInput),
            (ControlId::AddConfirm, FieldId::CustomUrl),
            (ControlId::PluginInstall, FieldId::PluginSource),
        ] {
            assert_eq!(control.input_dependency(), Some(field.to_attr()));
        }
    }
    #[test]
    fn attributes_round_trip() {
        let key = SessionKey::new("3f1a").unwrap();
        for field in [
            FieldId::Draft(key.clone()),
            FieldId::FolderPath,
            FieldId::CommandChat,
            FieldId::SessionName,
            FieldId::Palette,
            FieldId::TodoInput,
            FieldId::CatalogSearch,
            FieldId::CustomUrl,
            FieldId::ModelFilter,
            FieldId::PluginSource,
            FieldId::PluginName,
        ] {
            assert_eq!(FieldId::parse(&field.to_attr()), Some(field));
        }
        for text in [
            "",
            "draft:",
            "draft:a b",
            "unknown",
            "folder-path:x",
            "command-chat:x",
            "form:",
            "form:other",
            "catalog-search:x",
        ] {
            assert!(FieldId::parse(text).is_none(), "{text}");
        }
        for handle in [
            DragHandle::Split(SplitPath(vec![false, true])),
            DragHandle::Split(SplitPath::default()),
            DragHandle::Pane(PaneId(3)),
        ] {
            assert_eq!(DragHandle::parse(&handle.to_attr()), Some(handle));
        }
        assert!(
            DragHandle::parse("split:abx").is_none()
                && DragHandle::parse("pane:-1").is_none()
                && DragHandle::parse("tab:1").is_none()
        );
        for text in [
            "Enter",
            "Ctrl+Enter",
            "Ctrl+Alt+Shift+Meta+F6",
            "Ctrl+,",
            "Ctrl++",
            "Escape",
            "Alt+ArrowLeft",
        ] {
            assert_eq!(Chord::parse(text).unwrap().to_attr(), text);
        }
        for text in ["", "Ctrl+", "Foo+Enter", "Ctrl+Ctrl+Enter", "Ctrl+a+b"] {
            assert!(Chord::parse(text).is_none(), "{text}");
        }
    }
    #[test]
    fn overlay_controls_are_not_base() {
        assert_eq!(ControlId::SettingsClose.scope(), ControlScope::Settings);
        assert_eq!(
            ControlId::Send(SessionKey::new("a").unwrap()).scope(),
            ControlScope::Base
        );
        assert_eq!(ControlId::FolderOpen.scope(), ControlScope::Folder);
    }
}
