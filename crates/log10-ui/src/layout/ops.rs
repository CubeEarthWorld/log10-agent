//! Operations. Each returns a new valid `Desktop` (validated against the registry); on `Err` the
//! input is untouched because every operation works on a copy. Signatures are frozen.
use super::geometry::{EDGE_SHARE, SplitFull, split_full, walk};
use super::tree::{
    PROJECT, SESSION, clean, clean_scale, decl, default_root, leaf, locate, map_pane, nth_pane_mut,
    panes, project_side, remove_view, split,
};
use super::*;

use crate::contrib::ViewDecl;

const SNAPS: [f64; 5] = [240., 320., 480., 640., 800.];
const SNAP_PX: f64 = 8.;
const STEP_PX: f64 = 16.;
/// Share of the target pane a view docked on one of its sides takes.
const PANE_SHARE: f64 = 0.5;

/// Validate `root` as the tree of `d` and return the new desktop.
fn finish(d: &Desktop, reg: &[ViewDecl], root: Node) -> Result<Desktop, LayoutError> {
    let next = Desktop { root, ..d.clone() };
    validate(&next, reg)?;
    Ok(next)
}
fn set_ratio(node: &mut Node, path: &[bool], value: f64) -> bool {
    match (node, path.split_first()) {
        (Node::Split { ratio, .. }, None) => {
            *ratio = value;
            true
        }
        (Node::Split { a, b, .. }, Some((step, rest))) => {
            set_ratio(if *step { b } else { a }, rest, value)
        }
        _ => false,
    }
}
/// Store the split so its first child is `px` wide, projected into the feasible range (stored =
/// displayed). Minima that do not fit leave nothing to move: the call is a no-op.
pub(super) fn store(
    d: &Desktop,
    reg: &[ViewDecl],
    path: &SplitPath,
    px: f64,
    snap: bool,
) -> Result<Desktop, LayoutError> {
    if !px.is_finite() {
        return Err(LayoutError::Shape);
    }
    let s = split_full(d, reg, path)?;
    let cands = if snap { snaps(d, reg, &s) } else { Vec::new() };
    store_near(d, reg, &s, px, &cands)
}
/// `store` with the snap candidates given: the nearest one within `SNAP_PX` wins.
fn store_near(
    d: &Desktop,
    reg: &[ViewDecl],
    s: &SplitFull,
    px: f64,
    cands: &[f64],
) -> Result<Desktop, LayoutError> {
    let path = &s.geom.path;
    let (lo, hi) = (s.geom.min, s.geom.max);
    if s.avail <= 0. || hi <= lo {
        return Ok(d.clone());
    }
    let near = cands
        .iter()
        .filter(|c| (**c - px).abs() <= SNAP_PX)
        .min_by(|a, b| (**a - px).abs().total_cmp(&(**b - px).abs()));
    let target = near.copied().unwrap_or(px);
    let ratio = (target.max(lo).min(hi) / s.avail).clamp(1e-6, 1. - 1e-6);
    let mut root = d.root.clone();
    if !set_ratio(&mut root, &path.0, ratio) {
        return Err(LayoutError::NoSplit);
    }
    finish(d, reg, root)
}
/// Snap sizes of the first child: the fixed widths from either end, the midpoint, and the line of
/// every parallel splitter in another branch (see `lines`).
fn snaps(d: &Desktop, reg: &[ViewDecl], s: &SplitFull) -> Vec<f64> {
    SNAPS
        .iter()
        .flat_map(|w| [*w, s.avail - *w])
        .chain([s.avail / 2.])
        .filter(|c| *c > 0. && *c < s.avail)
        .chain(lines(d, reg, s))
        .collect()
}
/// First-child sizes that put the line of `s` on the line of a parallel splitter in another branch
/// whose span overlaps or touches it (rows above and below), skipping ancestors and descendants,
/// which move with `s`.
fn lines(d: &Desktop, reg: &[ViewDecl], s: &SplitFull) -> Vec<f64> {
    let x = matches!(s.geom.axis, Axis::X);
    let at = |r: &Rect| {
        if x {
            (r.x, r.y, r.y + r.h)
        } else {
            (r.y, r.x, r.x + r.w)
        }
    };
    let (start, lo, hi) = at(&s.geom.rect);
    let origin = start - s.geom.value;
    let own = &s.geom.path.0;
    walk(d, reg)
        .1
        .iter()
        .filter(|o| {
            o.geom.axis == s.geom.axis
                && !o.geom.path.0.starts_with(own)
                && !own.starts_with(&o.geom.path.0)
        })
        .filter_map(|o| {
            let (pos, a, b) = at(&o.geom.rect);
            (a.max(lo) <= b.min(hi) + 2. && pos > origin).then_some(pos - origin)
        })
        .collect()
}

/// Drag or set the split at `path` so its first child is `px` wide: projected into the feasible
/// range, snapped to 240/320/480/640/800 within 8 px; the stored ratio equals the displayed one.
pub(crate) fn set_split(
    d: &Desktop,
    reg: &[ViewDecl],
    path: &SplitPath,
    px: f64,
) -> Result<Desktop, LayoutError> {
    store(d, reg, path, px, true)
}
/// Keyboard resize of a focused splitter (Arrow ±16 px, Shift+Arrow ±next snap point, Home/End).
pub(crate) fn step_split(
    d: &Desktop,
    reg: &[ViewDecl],
    path: &SplitPath,
    key: SplitKey,
) -> Result<Desktop, LayoutError> {
    let s = split_full(d, reg, path)?;
    let v = s.geom.value;
    let px = match key {
        SplitKey::Dec => v - STEP_PX,
        SplitKey::Inc => v + STEP_PX,
        SplitKey::Min => s.geom.min,
        SplitKey::Max => s.geom.max,
        SplitKey::SnapInc => snaps(d, reg, &s)
            .into_iter()
            .filter(|c| *c > v + 1e-6)
            .fold(s.geom.max, f64::min),
        SplitKey::SnapDec => snaps(d, reg, &s)
            .into_iter()
            .filter(|c| *c < v - 1e-6)
            .fold(s.geom.min, f64::max),
    };
    store(d, reg, path, px, false)
}

/// Insert `view` as a new pane (or tab) next to the pane holding `anchor`, or on the desktop edge.
fn place(root: Node, view: ViewRef, anchor: Option<&ViewRef>, zone: Zone) -> Option<Node> {
    if let Zone::Edge(side) = zone {
        let (x, first, share) = match side {
            Side::Left => (true, true, EDGE_SHARE),
            Side::Right => (true, false, 1. - EDGE_SHARE),
            Side::Top => (false, true, EDGE_SHARE),
            Side::Bottom => (false, false, 1. - EDGE_SHARE),
        };
        let axis = if x { Axis::X } else { Axis::Y };
        return Some(if first {
            split(axis, share, leaf(view), root)
        } else {
            split(axis, share, root, leaf(view))
        });
    }
    let mut at = locate(&root, anchor?)?.0;
    Some(map_pane(root, &mut at, &mut |mut p| match zone {
        Zone::Center => {
            p.tabs.push(view.clone());
            p.active = p.tabs.len() - 1;
            Node::Pane(p)
        }
        Zone::Left => split(Axis::X, PANE_SHARE, leaf(view.clone()), Node::Pane(p)),
        Zone::Right => split(Axis::X, PANE_SHARE, Node::Pane(p), leaf(view.clone())),
        Zone::Top => split(Axis::Y, PANE_SHARE, leaf(view.clone()), Node::Pane(p)),
        _ => split(Axis::Y, PANE_SHARE, Node::Pane(p), leaf(view.clone())),
    }))
}
/// A tab of pane `target` other than `view` (the active one when possible), the stable handle of that pane.
fn anchor(d: &Desktop, target: PaneId, view: &ViewRef) -> Result<Option<ViewRef>, LayoutError> {
    let ps = panes(&d.root);
    let p = ps.get(target.0 as usize).ok_or(LayoutError::NoPane)?;
    Ok(p.tabs
        .get(p.active)
        .filter(|t| *t != view)
        .or_else(|| p.tabs.iter().find(|t| *t != view))
        .cloned())
}
/// Dock `view` (moving it when open, adding it otherwise) on `zone` of `target`; `Center` adds a
/// tab and `Edge` docks on the desktop border. Docking a lone view onto its own pane is a no-op.
pub(crate) fn dock(
    d: &Desktop,
    reg: &[ViewDecl],
    view: &ViewRef,
    target: PaneId,
    zone: Zone,
) -> Result<Desktop, LayoutError> {
    if decl(reg, view.contrib).is_none() {
        return Err(LayoutError::Unknown);
    }
    let anchor = anchor(d, target, view)?;
    if anchor.is_none() && !matches!(zone, Zone::Edge(_)) {
        return Ok(d.clone());
    }
    let Some(rest) = remove_view(d.root.clone(), view) else {
        return Ok(d.clone());
    };
    let root = place(rest, view.clone(), anchor.as_ref(), zone).ok_or(LayoutError::NoPane)?;
    let next = finish(d, reg, root)?;
    Ok(if zone == Zone::Center {
        next
    } else {
        align_new_split(&next, reg, view)
    })
}
/// Steps from `node` to the pane holding `v`.
fn pane_path(node: &Node, v: &ViewRef) -> Option<Vec<bool>> {
    match node {
        Node::Pane(p) => p.tabs.contains(v).then(Vec::new),
        Node::Split { a, b, .. } => [(a, false), (b, true)].into_iter().find_map(|(n, step)| {
            pane_path(n, v).map(|mut p| {
                p.insert(0, step);
                p
            })
        }),
    }
}
/// D-GSNAP31: the split a dock just created takes the line of a parallel splitter within `SNAP_PX`.
fn align_new_split(next: &Desktop, reg: &[ViewDecl], view: &ViewRef) -> Desktop {
    let Some(mut path) = pane_path(&next.root, view) else {
        return next.clone();
    };
    if path.pop().is_none() {
        return next.clone();
    }
    let Ok(s) = split_full(next, reg, &SplitPath(path)) else {
        return next.clone();
    };
    store_near(next, reg, &s, s.geom.value, &lines(next, reg, &s)).unwrap_or_else(|_| next.clone())
}
/// D-GDRAG31: the project is the fixed full-height edge column (left or right), so a desktop-edge
/// dock of another view lands on that edge of the area beside it (the root's other side) instead of
/// being refused.
pub(crate) fn dock_beside_project(
    d: &Desktop,
    reg: &[ViewDecl],
    view: &ViewRef,
    side: Side,
) -> Result<Desktop, LayoutError> {
    let held = project_side(&d.root).ok_or(LayoutError::Shape)?;
    let Some(Node::Split {
        axis: Axis::X,
        ratio,
        a,
        b,
    }) = remove_view(d.root.clone(), view)
    else {
        return Err(LayoutError::NoPane);
    };
    let edge = |n: Node| place(n, view.clone(), None, Zone::Edge(side)).ok_or(LayoutError::NoPane);
    let root = if held == Side::Left {
        split(Axis::X, ratio, *a, edge(*b)?)
    } else {
        split(Axis::X, ratio, edge(*a)?, *b)
    };
    finish(d, reg, root)
}
/// R10: move the project column to `side` (Left or Right) keeping its pixel width. The project must
/// sit on an edge spine (`project_side`); anything else is refused with `Shape`.
pub(crate) fn set_project_side(
    d: &Desktop,
    reg: &[ViewDecl],
    side: Side,
) -> Result<Desktop, LayoutError> {
    let held = project_side(&d.root).ok_or(LayoutError::Shape)?;
    if !matches!(side, Side::Left | Side::Right) {
        return Err(LayoutError::Shape);
    }
    let project = ViewRef {
        contrib: PROJECT,
        key: None,
    };
    let Some(rest) = remove_view(d.root.clone(), &project) else {
        return Ok(d.clone());
    };
    if held == side {
        return Ok(d.clone());
    }
    let width = geometry::rects(d, reg)
        .panes
        .iter()
        .find(|p| p.tabs.contains(&project))
        .map_or(0., |p| p.rect.w);
    let avail = d.bounds.w - geometry::GAP.min(d.bounds.w * 0.05);
    let share = if avail > 0. {
        (width / avail).clamp(1e-6, 1. - 1e-6)
    } else {
        0.14
    };
    let root = if side == Side::Left {
        split(Axis::X, share, leaf(project), rest)
    } else {
        split(Axis::X, 1. - share, rest, leaf(project))
    };
    finish(d, reg, root)
}
/// Display-only close; non-closable views are refused (`Required`), and so is closing the last view.
pub(crate) fn close(d: &Desktop, reg: &[ViewDecl], view: &ViewRef) -> Result<Desktop, LayoutError> {
    if locate(&d.root, view).is_none() {
        return Err(LayoutError::Absent);
    }
    if !decl(reg, view.contrib)
        .ok_or(LayoutError::Unknown)?
        .closable
    {
        return Err(LayoutError::Required);
    }
    let root = remove_view(d.root.clone(), view).ok_or(LayoutError::Required)?;
    finish(d, reg, root)
}
/// Product rule: sessions dock Center into the first session pane, everything else (Command) docks
/// Right of the root. Already open ⇒ `Present`.
pub(crate) fn open(d: &Desktop, reg: &[ViewDecl], view: &ViewRef) -> Result<Desktop, LayoutError> {
    if decl(reg, view.contrib).is_none() {
        return Err(LayoutError::Unknown);
    }
    if locate(&d.root, view).is_some() {
        return Err(LayoutError::Present);
    }
    let session = panes(&d.root)
        .iter()
        .find_map(|p| p.tabs.iter().find(|t| t.contrib == SESSION).cloned());
    let root = match (view.contrib == SESSION, session) {
        (true, Some(a)) => place(d.root.clone(), view.clone(), Some(&a), Zone::Center),
        _ => place(d.root.clone(), view.clone(), None, Zone::Edge(Side::Right)),
    }
    .ok_or(LayoutError::NoPane)?;
    finish(d, reg, root)
}
/// Move an open view to tab position `index` (clamped) of `pane`; it becomes the active tab.
pub(crate) fn move_tab(
    d: &Desktop,
    reg: &[ViewDecl],
    view: &ViewRef,
    pane: PaneId,
    index: usize,
) -> Result<Desktop, LayoutError> {
    if locate(&d.root, view).is_none() {
        return Err(LayoutError::Absent);
    }
    let Some(anchor) = anchor(d, pane, view)? else {
        return Ok(d.clone());
    };
    let rest = remove_view(d.root.clone(), view).ok_or(LayoutError::NoPane)?;
    let mut at = locate(&rest, &anchor).ok_or(LayoutError::NoPane)?.0;
    let root = map_pane(rest, &mut at, &mut |mut p| {
        let i = index.min(p.tabs.len());
        p.tabs.insert(i, view.clone());
        p.active = i;
        Node::Pane(p)
    });
    finish(d, reg, root)
}
pub(crate) fn activate(d: &Desktop, pane: PaneId, index: usize) -> Result<Desktop, LayoutError> {
    let mut next = d.clone();
    let mut i = pane.0 as usize;
    let p = nth_pane_mut(&mut next.root, &mut i).ok_or(LayoutError::NoPane)?;
    if index >= p.tabs.len() {
        return Err(LayoutError::Shape);
    }
    p.active = index;
    Ok(next)
}
/// Activate the tab holding `view` (`Absent` when `view` is not in `d`).
pub(crate) fn focus(d: &Desktop, view: &ViewRef) -> Result<Desktop, LayoutError> {
    let (pane, tab) = locate(&d.root, view).ok_or(LayoutError::Absent)?;
    activate(d, PaneId(pane as u16), tab)
}
/// Whether `view` is currently the active tab of its pane.
pub(crate) fn is_active(d: &Desktop, view: &ViewRef) -> bool {
    panes(&d.root)
        .iter()
        .any(|p| p.tabs.get(p.active) == Some(view))
}
/// New measured size and text-size factor; minima scale with `scale`. Invalid values keep the old ones.
pub(crate) fn resize(d: &Desktop, bounds: Size, scale: f64) -> Desktop {
    let mut next = Desktop {
        bounds: clean(bounds, d.bounds),
        scale: clean_scale(scale, d.scale),
        ..d.clone()
    };
    fn horizontal(node: &Node) -> bool {
        match node {
            Node::Pane(p) => p.tabs.len() == 1,
            Node::Split {
                axis: Axis::X,
                a,
                b,
                ..
            } => horizontal(a) && horizontal(b),
            _ => false,
        }
    }
    if !horizontal(&next.root)
        || !bounds.w.is_finite()
        || !bounds.h.is_finite()
        || !scale.is_finite()
    {
        return next;
    }
    let (_, nav, command) = crate::theme::dock_widths(next.bounds.w, next.scale);
    // A dock the person sized keeps its width in px (R8: a splitter drag must survive window resizes
    // and relaunches); a dock still at the default width follows the window as before.
    let reg = crate::contrib::view_decls();
    let (_, nav0, command0) = crate::theme::dock_widths(d.bounds.w, d.scale);
    let width = |id: &str| {
        geometry::rects(d, &reg)
            .panes
            .iter()
            .find(|p| p.tabs.len() == 1 && p.tabs.first().is_some_and(|t| t.contrib.0 == id))
            .map(|p| p.rect.w)
    };
    let old_available = (d.bounds.w - geometry::GAP.min(d.bounds.w * 0.05)).max(1.);
    // The product default's own ratios (before its first measured size) also count as untouched.
    let (raw_nav, raw_command) = match &d.root {
        Node::Split {
            axis: Axis::X,
            ratio,
            b,
            ..
        } => (
            Some(*ratio),
            match &**b {
                Node::Split {
                    axis: Axis::X,
                    ratio,
                    ..
                } => Some(*ratio),
                _ => None,
            },
        ),
        _ => (None, None),
    };
    let (default_nav, default_command) = match default_root() {
        Node::Split { ratio, b, .. } => (
            ratio,
            match *b {
                Node::Split { ratio, .. } => ratio,
                _ => 0.,
            },
        ),
        _ => (0., 0.),
    };
    let kept = |current: Option<f64>, default: f64, share: f64, fluid: f64, raw: bool| match current
    {
        Some(w) if !raw && (w - default.min(old_available * share)).abs() > 1. => w,
        _ => fluid,
    };
    let nav = kept(
        width("gui.project"),
        nav0,
        0.4,
        nav,
        raw_nav == Some(default_nav),
    );
    // Only the sidebar is fixed px; a command window the person sized keeps its stored ratio (None).
    let command = (kept(
        width("gui.command"),
        command0,
        0.5,
        f64::NAN,
        raw_command == Some(default_command),
    )
    .is_nan())
    .then_some(command);
    let has_session = next.views().iter().any(|v| v.contrib.0 == "gui.session");
    fn fluid(
        node: &mut Node,
        width: f64,
        nav: f64,
        command: Option<f64>,
        has_session: bool,
        reg: &[ViewDecl],
        scale: f64,
    ) {
        if let Node::Split {
            axis: Axis::X,
            ratio,
            a,
            b,
        } = node
        {
            let single = |n: &Node, id: &str| matches!(n,Node::Pane(p) if p.tabs.len()==1&&p.tabs.first().is_some_and(|t|t.contrib.0==id));
            let available = (width - geometry::GAP.min(width * 0.05)).max(1.);
            if single(a, "gui.project") {
                *ratio = nav.min(available * 0.4) / available;
            }
            if single(b, "gui.project") {
                *ratio = 1. - nav.min(available * 0.4) / available;
            }
            if has_session
                && single(b, "gui.command")
                && let Some(command) = command
            {
                *ratio = 1. - command.min(available * 0.5) / available;
            }
            let (cut, _, _) = geometry::cut_of(
                available,
                geometry::min_size(a, reg, scale)[0],
                geometry::min_size(b, reg, scale)[0],
                *ratio,
            );
            fluid(a, cut, nav, command, has_session, reg, scale);
            fluid(b, available - cut, nav, command, has_session, reg, scale);
        }
    }
    fluid(
        &mut next.root,
        next.bounds.w,
        nav,
        command,
        has_session,
        &reg,
        next.scale,
    );
    next
}
/// Remember the current tree as the registered initial layout.
pub(crate) fn register_initial(d: &Desktop) -> Desktop {
    Desktop {
        initial: Some(d.root.clone()),
        ..d.clone()
    }
}
/// Return to the registered initial layout (or the product default when none or no longer valid).
pub(crate) fn to_initial(d: &Desktop, reg: &[ViewDecl]) -> Desktop {
    let with = |root: Node| Desktop { root, ..d.clone() };
    let wanted = with(d.initial.clone().unwrap_or_else(default_root));
    if validate(&wanted, reg).is_ok() {
        return wanted;
    }
    let initial = d.initial.clone().filter(|i| {
        validate(
            &Desktop {
                root: i.clone(),
                initial: None,
                ..d.clone()
            },
            reg,
        )
        .is_ok()
    });
    Desktop {
        initial,
        ..with(default_root())
    }
}
/// Validate a decoded tree (and initial) against the registry.
pub(crate) fn restore(
    reg: &[ViewDecl],
    root: Node,
    initial: Option<Node>,
    bounds: Size,
    scale: f64,
) -> Result<Desktop, LayoutError> {
    let d = Desktop {
        root,
        bounds,
        scale,
        initial,
    };
    validate(&d, reg)?;
    Ok(d)
}

#[cfg(test)]
pub(super) mod fuzz {
    use super::super::tree::fixtures::*;
    use super::*;
    use proptest::prelude::*;
    #[derive(Clone, Debug)]
    pub enum Op {
        Dock(u8, u8, u8),
        Close(u8),
        Open(u8),
        Move(u8, u8, u8),
        Activate(u8, u8),
        Set(u8, f64),
        Step(u8, u8),
        Resize(f64, f64, f64),
        InitialReset(bool),
    }
    pub fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (any::<u8>(), any::<u8>(), 0u8..10).prop_map(|(a, b, c)| Op::Dock(a, b, c)),
            any::<u8>().prop_map(Op::Close),
            any::<u8>().prop_map(Op::Open),
            (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(a, b, c)| Op::Move(a, b, c)),
            (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Op::Activate(a, b)),
            (any::<u8>(), -100.0f64..2500.).prop_map(|(a, b)| Op::Set(a, b)),
            (any::<u8>(), 0u8..6).prop_map(|(a, b)| Op::Step(a, b)),
            (0.0f64..4000., 0.0f64..4000., 0.5f64..2.).prop_map(|(a, b, c)| Op::Resize(a, b, c)),
            any::<bool>().prop_map(Op::InitialReset)
        ]
    }
    /// A pool of views: the three product views, one extra and eight sessions.
    pub fn pool() -> Vec<ViewRef> {
        [
            ViewRef {
                contrib: ContribId("gui.project"),
                key: None,
            },
            ViewRef {
                contrib: ContribId("gui.command"),
                key: None,
            },
            ViewRef {
                contrib: ContribId("gui.extra"),
                key: Some("x".into()),
            },
        ]
        .into_iter()
        .chain((0..8).map(sess))
        .collect()
    }
    pub fn zone(n: u8) -> Zone {
        match n % 10 {
            0 => Zone::Left,
            1 => Zone::Right,
            2 => Zone::Top,
            3 => Zone::Bottom,
            4 | 5 => Zone::Center,
            6 => Zone::Edge(Side::Left),
            7 => Zone::Edge(Side::Right),
            8 => Zone::Edge(Side::Top),
            _ => Zone::Edge(Side::Bottom),
        }
    }
    pub fn key(n: u8) -> SplitKey {
        [
            SplitKey::Dec,
            SplitKey::Inc,
            SplitKey::SnapDec,
            SplitKey::SnapInc,
            SplitKey::Min,
            SplitKey::Max,
        ][n as usize % 6]
    }
    /// Apply one op; the result must be valid and failure must leave the input as it was.
    pub fn apply(d: &Desktop, reg: &[ViewDecl], op: &Op) -> Desktop {
        let before = d.clone();
        let views = pool();
        let v = |n: u8| views[n as usize % views.len()].clone();
        let pid = |n: u8| PaneId((n as usize % d.pane_count()) as u16);
        let splits = rects(d, reg).splits;
        let path = |n: u8| {
            if splits.is_empty() {
                SplitPath::default()
            } else {
                splits[n as usize % splits.len()].path.clone()
            }
        };
        let r = match op {
            Op::Dock(a, b, z) => dock(d, reg, &v(*a), pid(*b), zone(*z)),
            Op::Close(a) => close(d, reg, &v(*a)),
            Op::Open(a) => open(d, reg, &v(*a)),
            Op::Move(a, b, i) => move_tab(d, reg, &v(*a), pid(*b), *i as usize % 4),
            Op::Activate(a, i) => activate(d, pid(*a), *i as usize % 4),
            Op::Set(a, px) => set_split(d, reg, &path(*a), *px),
            Op::Step(a, k) => step_split(d, reg, &path(*a), key(*k)),
            Op::Resize(w, h, s) => Ok(resize(d, Size { w: *w, h: *h }, *s)),
            Op::InitialReset(true) => Ok(register_initial(d)),
            Op::InitialReset(false) => Ok(to_initial(d, reg)),
        };
        assert_eq!(*d, before);
        match r {
            Ok(next) => {
                validate(&next, reg).unwrap_or_else(|e| panic!("{op:?} -> {e:?}"));
                next
            }
            Err(_) => d.clone(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::super::geometry::check::{EPS, geometry};
    use super::super::tree::fixtures::*;
    use super::super::tree::{COMMAND, PROJECT, view};
    use super::fuzz::*;
    use super::*;
    use proptest::prelude::*;
    fn value(d: &Desktop, p: &[bool]) -> f64 {
        rects(d, &reg())
            .splits
            .into_iter()
            .find(|s| s.path.0 == p)
            .unwrap()
            .value
    }

    #[test]
    fn close_and_open_follow_the_product_rule() {
        let r = reg();
        let d = desk(1280., 752.);
        assert_eq!(close(&d, &r, &view(PROJECT)), Err(LayoutError::Required));
        assert_eq!(close(&d, &r, &sess(1)), Err(LayoutError::Absent));
        let cmd = ViewRef {
            contrib: COMMAND,
            key: None,
        };
        let c = close(&d, &r, &cmd).unwrap();
        assert_eq!(c.pane_count(), 2);
        geometry(&c, &r);
        let o = open(&c, &r, &cmd).unwrap();
        assert_eq!(o.views().last(), Some(&cmd));
        assert_eq!(open(&o, &r, &cmd), Err(LayoutError::Present));
        // right of the root, 70 % / 30 %
        assert!((value(&o, &[]) - (1280. - 1.) * 0.7).abs() < EPS);
        // a second session joins the session pane as the active tab
        let s = ViewRef {
            contrib: SESSION,
            key: Some("a".into()),
        };
        let o = open(&d, &r, &s).unwrap();
        assert_eq!(o.pane_count(), 3);
        let l = rects(&o, &r);
        assert_eq!(l.panes[1].tabs.len(), 2);
        assert_eq!(l.panes[1].active, 1);
        assert_eq!(
            open(
                &d,
                &r,
                &ViewRef {
                    contrib: ContribId("gui.nope"),
                    key: None
                }
            ),
            Err(LayoutError::Unknown)
        );
        // singleton Command cannot be opened twice under another key
        assert_eq!(
            open(
                &d,
                &r,
                &ViewRef {
                    contrib: COMMAND,
                    key: Some("k".into())
                }
            ),
            Err(LayoutError::Singleton)
        );
    }
    #[test]
    fn closing_a_tab_keeps_the_active_one() {
        let r = reg();
        let mut d = desk(1280., 752.);
        for n in 1..4 {
            d = open(&d, &r, &sess(n)).unwrap();
        }
        let d2 = activate(&d, PaneId(1), 2).unwrap();
        let active = rects(&d2, &r).panes[1].tabs[2].clone();
        let d3 = close(&d2, &r, &rects(&d2, &r).panes[1].tabs[0].clone()).unwrap();
        let p = &rects(&d3, &r).panes[1];
        assert_eq!(p.tabs[p.active], active);
        assert_eq!(activate(&d, PaneId(1), 9), Err(LayoutError::Shape));
        assert_eq!(activate(&d, PaneId(9), 0), Err(LayoutError::NoPane));
    }
    #[test]
    fn focus_activates_an_already_open_tab() {
        let r = reg();
        let d = open(&desk(1280., 752.), &r, &sess(1)).unwrap();
        let d = open(&d, &r, &sess(2)).unwrap();
        assert!(is_active(&d, &sess(2)));
        assert!(!is_active(&d, &sess(1)));
        let focused = focus(&d, &sess(1)).unwrap();
        assert!(is_active(&focused, &sess(1)));
        assert!(!is_active(&focused, &sess(2)));
        assert_eq!(focus(&d, &sess(9)), Err(LayoutError::Absent));
    }
    #[test]
    fn dock_zones_keep_all_views_and_never_overlap() {
        let r = reg();
        let d0 = desk(1280., 752.);
        for z in 0..10u8 {
            for (v, t) in [
                (view(PROJECT), 1u16),
                (
                    ViewRef {
                        contrib: COMMAND,
                        key: None,
                    },
                    0,
                ),
                (sess(7), 2),
                (sess(7), 1),
            ] {
                let d = open(&d0, &r, &sess(7)).unwrap();
                let n = d.views().len();
                if let Ok(next) = dock(&d, &r, &v, PaneId(t), zone(z)) {
                    assert_eq!(next.views().len(), n, "{z} {v:?}");
                    geometry(&next, &r);
                    let mut a = next.views();
                    a.sort_by_key(|x| format!("{x:?}"));
                    let mut b = d.views();
                    b.sort_by_key(|x| format!("{x:?}"));
                    assert_eq!(a, b);
                }
            }
        }
        // docking a lone view on its own pane changes nothing; an unknown pane / contribution is refused
        assert_eq!(
            dock(&d0, &r, &view(PROJECT), PaneId(0), Zone::Right),
            Ok(d0.clone())
        );
        assert_eq!(
            dock(&d0, &r, &view(PROJECT), PaneId(9), Zone::Right),
            Err(LayoutError::NoPane)
        );
        assert_eq!(
            dock(
                &d0,
                &r,
                &ViewRef {
                    contrib: ContribId("x"),
                    key: None
                },
                PaneId(0),
                Zone::Right
            ),
            Err(LayoutError::Unknown)
        );
        // Center onto another pane makes a tab and removes the emptied pane
        let c = dock(
            &d0,
            &r,
            &ViewRef {
                contrib: COMMAND,
                key: None,
            },
            PaneId(1),
            Zone::Center,
        )
        .unwrap();
        assert_eq!(c.pane_count(), 2);
        // an edge dock wraps the whole desktop
        let e = dock(
            &d0,
            &r,
            &ViewRef {
                contrib: COMMAND,
                key: None,
            },
            PaneId(0),
            Zone::Edge(Side::Bottom),
        )
        .unwrap();
        geometry(&e, &r);
        assert_eq!(e.pane_count(), 3);
        assert!((rects(&e, &r).panes.last().unwrap().rect.h - (752. - 1.) * 0.3).abs() < EPS);
    }
    #[test]
    fn move_tab_reorders_and_moves() {
        let r = reg();
        let mut d = desk(1280., 752.);
        for n in 1..3 {
            d = open(&d, &r, &sess(n)).unwrap();
        }
        let first = rects(&d, &r).panes[1].tabs[0].clone();
        let m = move_tab(&d, &r, &first, PaneId(1), 2).unwrap();
        let p = &rects(&m, &r).panes[1];
        assert_eq!(p.tabs[2], first);
        assert_eq!(p.active, 2);
        let cmd = ViewRef {
            contrib: COMMAND,
            key: None,
        };
        let m = move_tab(&d, &r, &cmd, PaneId(1), 0).unwrap();
        assert_eq!(m.pane_count(), 2);
        assert_eq!(rects(&m, &r).panes[1].tabs[0], cmd);
        assert_eq!(
            move_tab(&d, &r, &sess(9), PaneId(0), 0),
            Err(LayoutError::Absent)
        );
        assert_eq!(
            move_tab(&d, &r, &cmd, PaneId(7), 0),
            Err(LayoutError::NoPane)
        );
        assert_eq!(
            move_tab(&d, &r, &cmd, PaneId(2), 0),
            Ok(d.clone()),
            "a lone view moved onto its own pane"
        );
    }
    #[test]
    fn splitter_has_no_dead_zone_and_stored_equals_displayed() {
        let r = reg();
        let d = desk(1280., 752.);
        let root = SplitPath(vec![]);
        // far past the limit: stored at the limit, so moving back reacts immediately
        let far = store(&d, &r, &root, 5000., false).unwrap();
        let (_, hi) = feasible(&d, &r, &root).unwrap();
        assert!((value(&far, &[]) - hi).abs() < EPS);
        let back = store(&far, &r, &root, hi - 100., false).unwrap();
        assert!((value(&back, &[]) - (hi - 100.)).abs() < EPS);
        let low = store(&d, &r, &root, -50., false).unwrap();
        assert!((value(&low, &[]) - 180.).abs() < EPS);
        // projection idempotent
        let again = store(&far, &r, &root, value(&far, &[]), false).unwrap();
        assert!((value(&again, &[]) - value(&far, &[])).abs() < EPS);
        assert_eq!(
            set_split(&d, &r, &SplitPath(vec![true, true]), 10.),
            Err(LayoutError::NoSplit)
        );
        assert_eq!(set_split(&d, &r, &root, f64::NAN), Err(LayoutError::Shape));
    }
    #[test]
    fn snapping_and_keys() {
        let r = reg();
        let d = desk(1280., 752.);
        let root = SplitPath(vec![]);
        let s = set_split(&d, &r, &root, 243.).unwrap();
        assert!((value(&s, &[]) - 240.).abs() < EPS);
        let s = set_split(&d, &r, &root, 252.).unwrap();
        assert!((value(&s, &[]) - 252.).abs() < EPS, "outside 8 px");
        // from the far side: second child 640 wide (two panes left, so the range allows it)
        let two = close(
            &d,
            &r,
            &ViewRef {
                contrib: COMMAND,
                key: None,
            },
        )
        .unwrap();
        let avail = 1280. - 1.;
        let s = set_split(&two, &r, &root, avail - 644.).unwrap();
        assert!((value(&s, &[]) - (avail - 640.)).abs() < EPS);
        // arrows move 16 px even next to a snap point
        let a = set_split(&d, &r, &root, 240.).unwrap();
        let b = step_split(&a, &r, &root, SplitKey::Inc).unwrap();
        assert!((value(&b, &[]) - 256.).abs() < EPS);
        let c = step_split(&b, &r, &root, SplitKey::Dec).unwrap();
        assert!((value(&c, &[]) - 240.).abs() < EPS);
        let n = step_split(&a, &r, &root, SplitKey::SnapInc).unwrap();
        assert!((value(&n, &[]) - 320.).abs() < EPS);
        let p = step_split(&a, &r, &root, SplitKey::SnapDec).unwrap();
        assert!(
            (value(&p, &[]) - 180.).abs() < EPS,
            "no snap point below: range minimum"
        );
        assert!(
            (value(&step_split(&a, &r, &root, SplitKey::Min).unwrap(), &[]) - 180.).abs() < EPS
        );
        let max = step_split(&a, &r, &root, SplitKey::Max).unwrap();
        assert!((value(&max, &[]) - feasible(&max, &r, &root).unwrap().1).abs() < EPS);
        assert_eq!(
            step_split(&a, &r, &SplitPath(vec![true, true]), SplitKey::Inc),
            Err(LayoutError::NoSplit)
        );
    }
    fn stacked(d: &Desktop) -> Desktop {
        // project | session on top, extra | command below: parallel lines in different branches
        Desktop {
            root: split(
                Axis::Y,
                0.5,
                split(Axis::X, 0.3, leaf(view(PROJECT)), leaf(sess(1))),
                split(
                    Axis::X,
                    0.6,
                    leaf(ViewRef {
                        contrib: ContribId("gui.extra"),
                        key: Some("x".into()),
                    }),
                    leaf(view(COMMAND)),
                ),
            ),
            ..d.clone()
        }
    }
    #[test]
    fn splitter_snaps_to_the_middle_and_to_a_parallel_line() {
        let r = reg();
        let d = stacked(&desk(1280., 752.));
        let avail = 1280. - 1.;
        let top = SplitPath(vec![false]);
        let line = value(&d, &[true]);
        let s = set_split(&d, &r, &top, line + 5.).unwrap();
        assert!((value(&s, &[false]) - line).abs() < EPS, "parallel line");
        let s = set_split(&d, &r, &top, line + 20.).unwrap();
        assert!(
            (value(&s, &[false]) - (line + 20.)).abs() < EPS,
            "outside 8 px"
        );
        let mid = set_split(&d, &r, &SplitPath(vec![true]), avail / 2. + 0.2).unwrap();
        assert!((value(&mid, &[true]) - avail / 2.).abs() < EPS, "midpoint");
        // the root Y split has no parallel sibling; ancestors and descendants never count
        let root = rects(&d, &r).splits[0].clone();
        assert_eq!(root.path.0, Vec::<bool>::new());
        let kids = set_split(&d, &r, &SplitPath(vec![]), root.value + 30.).unwrap();
        assert!((value(&kids, &[]) - (root.value + 30.)).abs() < EPS);
    }
    #[test]
    fn a_dropped_window_takes_the_line_of_a_parallel_splitter() {
        let r = reg();
        // top: project | session with its line at 50.5 %, bottom: the command pane alone
        let d = Desktop {
            root: split(
                Axis::Y,
                0.5,
                split(Axis::X, 0.505, leaf(view(PROJECT)), leaf(sess(1))),
                leaf(view(COMMAND)),
            ),
            ..desk(1280., 752.)
        };
        let line = value(&d, &[false]);
        // a 50 % dock on the bottom pane would put its line ~6 px left of the top one
        let docked = dock(&d, &r, &sess(2), PaneId(2), Zone::Right).unwrap();
        geometry(&docked, &r);
        assert!((value(&docked, &[true]) - line).abs() < EPS, "aligned");
        // a Center dock only adds a tab and moves no line
        let tab = dock(&d, &r, &sess(2), PaneId(2), Zone::Center).unwrap();
        assert!((value(&tab, &[false]) - line).abs() < EPS);
    }
    #[test]
    fn the_project_column_moves_to_the_other_side_keeping_its_width() {
        let r = reg();
        let d = set_split(&desk(1280., 752.), &r, &SplitPath(vec![]), 300.).unwrap();
        let width = |d: &Desktop| {
            rects(d, &r)
                .panes
                .iter()
                .find(|p| p.tabs[0].contrib == PROJECT)
                .unwrap()
                .rect
                .w
        };
        let right = set_project_side(&d, &r, Side::Right).unwrap();
        assert_eq!(project_side(&right.root), Some(Side::Right));
        assert!((width(&right) - width(&d)).abs() <= 1., "{}", width(&right));
        geometry(&right, &r);
        assert_eq!(set_project_side(&right, &r, Side::Right), Ok(right.clone()));
        let back = set_project_side(&right, &r, Side::Left).unwrap();
        assert_eq!(project_side(&back.root), Some(Side::Left));
        assert!((width(&back) - width(&d)).abs() <= 1.);
        // other windows stay beside it; an edge dock lands on the far side of the column
        let cmd = ViewRef {
            contrib: COMMAND,
            key: None,
        };
        let beside = dock_beside_project(&right, &r, &cmd, Side::Left).unwrap();
        assert_eq!(project_side(&beside.root), Some(Side::Right));
        // a project that is not on an edge spine is refused
        let low = Desktop {
            root: split(Axis::Y, 0.5, leaf(view(COMMAND)), leaf(view(PROJECT))),
            ..d.clone()
        };
        assert_eq!(
            set_project_side(&low, &r, Side::Right),
            Err(LayoutError::Shape)
        );
        // the person-sized dock keeps its width in px across window resizes on the right as well
        let w = width(&right);
        for size in [Size { w: 1600., h: 900. }, Size { w: 1100., h: 700. }] {
            assert!(
                (width(&resize(&right, size, 1.)) - w).abs() < 1.5,
                "{size:?}"
            );
        }
    }
    #[test]
    fn moving_the_project_column_keeps_every_other_pane_width() {
        let r = reg();
        for w in [900., 1024., 1280., 1440., 1920.] {
            let d = desk(w, 752.);
            let widths = |d: &Desktop| {
                let mut v: Vec<f64> = rects(d, &r)
                    .panes
                    .iter()
                    .filter(|p| p.tabs[0].contrib != PROJECT)
                    .map(|p| p.rect.w)
                    .collect();
                v.sort_by(f64::total_cmp);
                v
            };
            let right = set_project_side(&d, &r, Side::Right).unwrap();
            let back = set_project_side(&right, &r, Side::Left).unwrap();
            for (a, b) in widths(&d).iter().zip(widths(&right)) {
                assert!((a - b).abs() <= 1., "{w}: {a} vs {b}");
            }
            for (a, b) in widths(&d).iter().zip(widths(&back)) {
                assert!((a - b).abs() <= 1., "{w} back: {a} vs {b}");
            }
        }
    }
    #[test]
    fn tight_drag_is_a_no_op() {
        let r = reg();
        let d = desk(500., 752.);
        let root = SplitPath(vec![]);
        assert_eq!(set_split(&d, &r, &root, 300.), Ok(d.clone()));
        assert_eq!(step_split(&d, &r, &root, SplitKey::Max), Ok(d.clone()));
        let z = desk(0., 0.);
        assert_eq!(set_split(&z, &r, &root, 10.), Ok(z.clone()));
    }
    /// R8 item 9: a project window the person widened keeps its width when the window is resized or
    /// the app relaunches (the saved ratio is decoded at another size); untouched docks stay fluid.
    #[test]
    fn a_person_sized_dock_survives_window_resizes() {
        let reg = crate::contrib::view_decls();
        let d = crate::layout::product_default(Size { w: 1440., h: 900. });
        let project = |d: &Desktop| {
            rects(d, &reg)
                .panes
                .iter()
                .find(|p| p.tabs[0].contrib.0 == "gui.project")
                .unwrap()
                .rect
                .w
        };
        let fluid = project(&resize(&d, Size { w: 2560., h: 1080. }, 1.));
        assert!(fluid > project(&d), "the default dock follows the window");
        let wide = set_split(&d, &reg, &SplitPath(vec![]), 420.).unwrap();
        let w = project(&wide);
        assert!(w > project(&d) + 100.);
        for size in [
            Size { w: 1600., h: 900. },
            Size { w: 3440., h: 1393. },
            Size { w: 1280., h: 752. },
        ] {
            assert!(
                (project(&resize(&wide, size, 1.)) - w).abs() < 1.5,
                "{size:?}"
            );
        }
    }
    #[test]
    fn resize_initial_and_restore() {
        let r = reg();
        let d = desk(1280., 752.);
        let a = resize(
            &d,
            Size {
                w: f64::NAN,
                h: -5.,
            },
            f64::INFINITY,
        );
        assert_eq!(a, d);
        let b = resize(&d, Size { w: 900., h: 600. }, 1.25);
        assert_eq!((b.bounds, b.scale), (Size { w: 900., h: 600. }, 1.25));
        let c = resize(&d, Size { w: 9e9, h: 1. }, 1.);
        assert_eq!(
            c.bounds,
            Size {
                w: d.bounds.w,
                h: 1.
            }
        );
        let reg_d = register_initial(&d);
        let moved = close(
            &reg_d,
            &r,
            &ViewRef {
                contrib: COMMAND,
                key: None,
            },
        )
        .unwrap();
        assert_eq!(to_initial(&moved, &r).root, d.root);
        assert_eq!(
            to_initial(&desk(100., 100.), &r).root,
            d.root,
            "no initial: product default"
        );
        let bad = Desktop {
            initial: Some(leaf(sess(1))),
            ..moved.clone()
        };
        assert_eq!(to_initial(&bad, &r).root, d.root);
        assert!(restore(&r, d.root.clone(), Some(d.root.clone()), d.bounds, 1.).is_ok());
        assert_eq!(
            restore(&r, leaf(sess(1)), None, d.bounds, 1.),
            Err(LayoutError::Required)
        );
        assert_eq!(
            restore(&r, d.root.clone(), Some(leaf(sess(1))), d.bounds, 1.),
            Err(LayoutError::Required)
        );
        assert_eq!(
            restore(&r, d.root.clone(), None, Size { w: f64::NAN, h: 1. }, 1.),
            Err(LayoutError::Shape)
        );
        assert_eq!(
            restore(&r, d.root.clone(), None, d.bounds, 0.),
            Err(LayoutError::Shape)
        );
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]
        /// Invariants, tiling and minima survive arbitrary op sequences and bounds including 0 and 1.
        #[test]fn ops_preserve_invariants_and_geometry(w in prop_oneof![Just(0.),Just(1.),0.0f64..4000.],h in prop_oneof![Just(0.),Just(1.),0.0f64..4000.],ops in proptest::collection::vec(op(),0..40),px in -100.0f64..4100.,probe in (0.0f64..4000.,0.0f64..4000.)){
            let r=reg();let mut d=desk(w,h);
            for o in &ops{
                d=apply(&d,&r,o);geometry(&d,&r);
                let l=rects(&d,&r);
                // hit is unique and agrees with the rectangles
                let inside:Vec<_>=l.panes.iter().filter(|p|probe.0>=p.rect.x&&probe.0<p.rect.x+p.rect.w&&probe.1>=p.rect.y&&probe.1<p.rect.y+p.rect.h).collect();
                assert!(inside.len()<=1);
                assert_eq!(hit(&d,&r,probe.0,probe.1,None).map(|h|h.0),inside.first().map(|p|p.id));
                if let Some((id,z))=hit(&d,&r,probe.0,probe.1,None){assert!(preview(&d,&r,id,z).is_some());}
                // stored = displayed: re-storing a split's own size changes nothing
                for s in &l.splits{
                    assert!(s.value+EPS>=s.min&&s.value<=s.max+EPS);
                    let e=store(&d,&r,&s.path,s.value,false).unwrap();
                    let v=rects(&e,&r).splits.into_iter().find(|t|t.path==s.path).unwrap().value;
                    assert!((v-s.value).abs()<=1e-6,"{v} vs {}",s.value);
                }
                // projection: any px lands inside the range
                if let Some(s)=l.splits.first(){
                    let e=store(&d,&r,&s.path,px,false).unwrap();validate(&e,&r).unwrap();
                    let v=rects(&e,&r).splits.into_iter().find(|t|t.path==s.path).unwrap().value;
                    assert!(v+1e-6>=s.min.min(s.value)&&v<=s.max.max(s.value)+1e-6);
                }
            }
        }
    }
}
