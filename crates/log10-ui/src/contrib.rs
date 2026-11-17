//! The window kinds (ui.md §5): the field column (left, fixed), sessions, the command window and
//! viewers. The layout engine validates trees against these declarations.
use crate::layout::{ContribId, Size};

/// How a window's surface is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Variant {
    Raised,
    Quiet,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewDecl {
    pub id: ContribId,
    pub minimum: Size,
    pub closable: bool,
    pub singleton: bool,
    pub variant: Variant,
}

/// The field column keeps its v1 id `gui.project`, so saved layouts stay valid.
pub(crate) const FIELD: ContribId = ContribId("gui.project");
pub(crate) const SESSION: ContribId = ContribId("gui.session");
pub(crate) const COMMAND: ContribId = ContribId("gui.command");
pub(crate) const VIEWER: ContribId = ContribId("gui.viewer");

const VIEWS: &[ViewDecl] = &[
    ViewDecl {
        id: FIELD,
        minimum: Size { w: 180., h: 160. },
        closable: false,
        singleton: true,
        variant: Variant::Quiet,
    },
    ViewDecl {
        id: SESSION,
        minimum: Size { w: 320., h: 240. },
        closable: true,
        singleton: false,
        variant: Variant::Raised,
    },
    ViewDecl {
        id: COMMAND,
        minimum: Size { w: 220., h: 160. },
        closable: true,
        singleton: true,
        variant: Variant::Quiet,
    },
    ViewDecl {
        id: VIEWER,
        minimum: Size { w: 280., h: 200. },
        closable: true,
        singleton: false,
        variant: Variant::Raised,
    },
];

/// Every view declaration, for the layout engine.
pub(crate) fn view_decls() -> Vec<ViewDecl> {
    VIEWS.to_vec()
}

/// The tab title of a window kind.
pub(crate) fn title(id: ContribId) -> &'static str {
    match id {
        FIELD => "場",
        SESSION => "セッション",
        COMMAND => "指揮",
        VIEWER => "ビューア",
        _ => "?",
    }
}
