//! Contribution registry (design §10 + R2 M9). A
//! contribution declares views, settings pages and commands; it never receives tool authority.
use crate::layout::{ContribId, Size};
use crate::text::Msg;
use crate::ui::Variant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewDecl {
    pub id: ContribId,
    pub minimum: Size,
    pub closable: bool,
    pub singleton: bool,
    pub variant: Variant,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Contribution {
    pub id: ContribId,
    pub title: Msg,
    pub views: &'static [ViewDecl],
}
const PROJECT: &[ViewDecl] = &[ViewDecl {
    id: ContribId("gui.project"),
    minimum: Size { w: 180., h: 160. },
    closable: false,
    singleton: true,
    variant: Variant::Quiet,
}];
const SESSION: &[ViewDecl] = &[ViewDecl {
    id: ContribId("gui.session"),
    minimum: Size { w: 320., h: 240. },
    closable: true,
    singleton: false,
    variant: Variant::Raised,
}];
const COMMAND: &[ViewDecl] = &[ViewDecl {
    id: ContribId("gui.command"),
    minimum: Size { w: 220., h: 160. },
    closable: true,
    singleton: true,
    variant: Variant::Quiet,
}];
const TODO: &[ViewDecl] = &[ViewDecl {
    id: ContribId("gui.todo"),
    minimum: Size { w: 240., h: 200. },
    closable: true,
    singleton: true,
    variant: Variant::Quiet,
}];
const TREE: &[ViewDecl] = &[ViewDecl {
    id: ContribId("gui.tree"),
    minimum: Size { w: 240., h: 200. },
    closable: true,
    singleton: true,
    variant: Variant::Quiet,
}];
const LAYER: &[ViewDecl] = &[ViewDecl {
    id: ContribId("gui.layer"),
    minimum: Size { w: 240., h: 200. },
    closable: true,
    singleton: true,
    variant: Variant::Quiet,
}];
const REGISTRY: &[Contribution] = &[
    Contribution {
        id: ContribId("gui.project"),
        title: crate::screens::project_text::WINDOW_PROJECT,
        views: PROJECT,
    },
    Contribution {
        id: ContribId("gui.session"),
        title: crate::screens::project_text::WINDOW_SESSION,
        views: SESSION,
    },
    Contribution {
        id: ContribId("gui.command"),
        title: crate::screens::project_text::WINDOW_COMMAND,
        views: COMMAND,
    },
    Contribution {
        id: ContribId("gui.todo"),
        title: crate::screens::work_text::TODO_TITLE,
        views: TODO,
    },
    Contribution {
        id: ContribId("gui.tree"),
        title: crate::screens::work_text::TREE_TITLE,
        views: TREE,
    },
    Contribution {
        id: ContribId("gui.layer"),
        title: crate::screens::work_text::LAYER_TITLE,
        views: LAYER,
    },
];
/// The registered contributions: project, session, command and the work panes (todo, Log forest, layer). Settings is a dialog, not a window.
pub(crate) fn registry() -> &'static [Contribution] {
    REGISTRY
}
/// The contribution that owns `view`'s contrib id.
pub(crate) fn contribution(id: ContribId) -> Option<&'static Contribution> {
    REGISTRY.iter().find(|c| c.id == id)
}
/// Every view declaration, flattened for the layout engine.
pub(crate) fn view_decls() -> Vec<ViewDecl> {
    registry()
        .iter()
        .flat_map(|c| c.views.iter().copied())
        .collect()
}
