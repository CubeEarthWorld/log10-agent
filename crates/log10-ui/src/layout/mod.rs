//! Layout engine (ui.md §5, ported unchanged from the v1 GUI). Pure data and functions: no Dioxus,
//! no clock. `PaneId` is the depth-first index of a pane in the current tree and is valid only
//! until the next operation; persisted ids are `ContribId` strings, never registry positions.
#![allow(
    dead_code,
    unused_imports,
    reason = "ported layout API; tab drag-and-dock is wired in G3"
)]
use serde::Serialize;
use std::rc::Rc;
mod codec;
mod geometry;
mod ops;
mod tree;
pub(crate) use codec::{decode, encode};
pub(crate) use geometry::{feasible, hit, preview, rects};
pub(crate) use ops::{
    activate, close, dock, dock_beside_project, focus, is_active, move_tab, open, register_initial,
    resize, restore, set_project_side, set_split, step_split, to_initial,
};
pub(crate) use tree::{product_default, project_side, validate};

/// Depth-first index of a pane in the current layout tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) struct PaneId(pub u16);
/// Keyboard resize of a focused splitter (arrows ±16 px, Shift+arrows snap, Home/End).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SplitKey {
    Dec,
    Inc,
    SnapDec,
    SnapInc,
    Min,
    Max,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Axis {
    X,
    Y,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}
/// Where a dragged view lands on a pane (`Center` adds it as a tab) or on the desktop edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Zone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
    Edge(Side),
}
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize)]
pub(crate) struct Size {
    pub w: f64,
    pub h: f64,
}
/// A registered contribution/view id such as "gui.session"; stored as text, resolved by the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) struct ContribId(pub &'static str);
/// One view: its contribution and, for per-session views, the session key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub(crate) struct ViewRef {
    pub contrib: ContribId,
    pub key: Option<Rc<str>>,
}
/// A pane holds at least one tab; `active < tabs.len()`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pane {
    pub tabs: Vec<ViewRef>,
    pub active: usize,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Pane(Pane),
    Split {
        axis: Axis,
        ratio: f64,
        a: Box<Node>,
        b: Box<Node>,
    },
}
/// The tree, the measured desktop size (CSS px), the text-size factor that scales minima, and the
/// registered initial layout. Invariants I1-I7 of the design hold for every value U1 returns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Desktop {
    pub root: Node,
    pub bounds: Size,
    pub scale: f64,
    pub initial: Option<Node>,
}
/// Steps from the root to a split: `false` = into `a`, `true` = into `b` (at most 16).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
pub(crate) struct SplitPath(pub Vec<bool>);
impl SplitPath {
    /// The `data-drag` text form: "a"/"b" per step.
    pub fn to_attr(&self) -> String {
        self.0.iter().map(|b| if *b { 'b' } else { 'a' }).collect()
    }
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > 16 {
            return None;
        }
        text.chars()
            .map(|c| match c {
                'a' => Some(false),
                'b' => Some(true),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(Self)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayoutError {
    Unknown,
    Duplicate,
    Limit,
    Required,
    Absent,
    Present,
    Singleton,
    NoPane,
    NoSplit,
    Shape,
    Version,
}
/// Result of `rects`: every pane and every splitter with its geometry (G1-G5).
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Layout {
    pub panes: Vec<PaneGeom>,
    pub splits: Vec<SplitGeom>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaneGeom {
    pub id: PaneId,
    pub rect: Rect,
    pub tabs: Vec<ViewRef>,
    pub active: usize,
}
/// A splitter: its hit rectangle, the first child's size in px (`value`) and the feasible range.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SplitGeom {
    pub path: SplitPath,
    pub axis: Axis,
    pub rect: Rect,
    pub value: f64,
    pub min: f64,
    pub max: f64,
}
