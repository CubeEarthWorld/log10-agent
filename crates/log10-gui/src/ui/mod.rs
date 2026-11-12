//! Component library contract (design §8): prop enums shared by components, view models and
//! screens. The components themselves are U3b's files; events leave only through `ControlId`.
#![allow(dead_code, unused_imports)]
use serde::Serialize;
pub(crate) mod badge;
pub(crate) mod button;
pub(crate) mod field;
pub(crate) mod icon;
pub(crate) mod icon_button;
pub(crate) mod list;
pub(crate) mod markdown;
pub(crate) mod modal;
pub(crate) mod splitter;
pub(crate) mod toast;
#[cfg(test)]
mod tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Quiet,
}
/// Badge colour role; the text is always present, colour is never the only signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Tone {
    Neutral,
    Accent,
    Warn,
    Ok,
    Done,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum IconName {
    Close,
    Send,
    Stop,
    Steer,
    Settings,
    Folder,
    Plus,
    Menu,
    Fit,
    ZoomIn,
    ZoomOut,
    Eye,
    Check,
    Question,
    Pencil,
    Archive,
    Restore,
    Trash,
    More,
    Slash,
    Lock,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Selection {
    None,
    Single,
    Radio,
}
/// Pane chrome: the conversation is raised, the others are quiet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Variant {
    Raised,
    Quiet,
}
