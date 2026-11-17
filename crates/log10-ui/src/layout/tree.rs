//! Tree invariants I1-I7, the product default and the shared tree helpers (design §5 + R2).
//! I1 unique views; I2 registered contributions; I3 0<ratio<1 finite; I4 depth/pane/view limits;
//! I5 non-closable contributions present; I6 singletons at most once; I7 `0 <= active < tabs.len()`.
use super::*;
use crate::contrib::ViewDecl;

pub(super) const MAX_PANES: usize = 16;
pub(super) const MAX_VIEWS: usize = 64;
pub(super) const MAX_DEPTH: usize = 16;
pub(super) const MAX_SIZE: f64 = 1_000_000.;
pub(super) const PROJECT: ContribId = ContribId("gui.project");
pub(super) const SESSION: ContribId = ContribId("gui.session");
pub(super) const COMMAND: ContribId = ContribId("gui.command");

pub(super) fn decl(reg: &[ViewDecl], contrib: ContribId) -> Option<&ViewDecl> {
    reg.iter().find(|d| d.id == contrib)
}
fn key_ok(key: &Option<Rc<str>>) -> bool {
    key.as_ref()
        .is_none_or(|k| !k.is_empty() && k.len() <= 64 && k.bytes().all(|b| b.is_ascii_graphic()))
}
pub(super) fn split(axis: Axis, ratio: f64, a: Node, b: Node) -> Node {
    Node::Split {
        axis,
        ratio,
        a: Box::new(a),
        b: Box::new(b),
    }
}
pub(super) fn leaf(view: ViewRef) -> Node {
    Node::Pane(Pane {
        tabs: vec![view],
        active: 0,
    })
}
pub(super) fn view(contrib: ContribId) -> ViewRef {
    ViewRef { contrib, key: None }
}
/// A finite size in `0..=MAX_SIZE`; anything else keeps `fallback`.
pub(super) fn clean(size: Size, fallback: Size) -> Size {
    let ok = |v: f64| v.is_finite() && (0.0..=MAX_SIZE).contains(&v);
    Size {
        w: if ok(size.w) { size.w } else { fallback.w },
        h: if ok(size.h) { size.h } else { fallback.h },
    }
}
pub(super) fn clean_scale(scale: f64, fallback: f64) -> f64 {
    if scale.is_finite() && (0.25..=8.).contains(&scale) {
        scale
    } else {
        fallback
    }
}

/// Panes in depth-first order (`PaneId` order).
pub(super) fn panes(node: &Node) -> Vec<&Pane> {
    fn go<'a>(node: &'a Node, out: &mut Vec<&'a Pane>) {
        match node {
            Node::Pane(p) => out.push(p),
            Node::Split { a, b, .. } => {
                go(a, out);
                go(b, out);
            }
        }
    }
    let mut out = Vec::new();
    go(node, &mut out);
    out
}
/// `(pane index, tab index)` of a view.
pub(super) fn locate(node: &Node, v: &ViewRef) -> Option<(usize, usize)> {
    panes(node)
        .iter()
        .enumerate()
        .find_map(|(i, p)| p.tabs.iter().position(|t| t == v).map(|t| (i, t)))
}
/// Rebuild the tree with the `i`th pane replaced by `f(pane)`; `f` runs at most once.
pub(super) fn map_pane(node: Node, i: &mut usize, f: &mut dyn FnMut(Pane) -> Node) -> Node {
    match node {
        Node::Pane(p) => {
            if *i == 0 {
                *i = usize::MAX;
                f(p)
            } else {
                *i = i.wrapping_sub(1);
                Node::Pane(p)
            }
        }
        Node::Split { axis, ratio, a, b } => {
            let a = map_pane(*a, i, f);
            let b = map_pane(*b, i, f);
            split(axis, ratio, a, b)
        }
    }
}
/// Remove one tab; an emptied pane disappears and its sibling takes the parent's space. `None` when no pane is left.
pub(super) fn remove_view(node: Node, v: &ViewRef) -> Option<Node> {
    match node {
        Node::Pane(mut p) => {
            let Some(at) = p.tabs.iter().position(|t| t == v) else {
                return Some(Node::Pane(p));
            };
            p.tabs.remove(at);
            if p.tabs.is_empty() {
                return None;
            }
            if at < p.active {
                p.active -= 1;
            }
            p.active = p.active.min(p.tabs.len() - 1);
            Some(Node::Pane(p))
        }
        Node::Split { axis, ratio, a, b } => match (remove_view(*a, v), remove_view(*b, v)) {
            (Some(a), Some(b)) => Some(split(axis, ratio, a, b)),
            (a, b) => a.or(b),
        },
    }
}
/// Mutable access to the `i`th pane.
pub(super) fn nth_pane_mut<'a>(node: &'a mut Node, i: &mut usize) -> Option<&'a mut Pane> {
    match node {
        Node::Pane(p) => {
            if *i == 0 {
                Some(p)
            } else {
                *i -= 1;
                None
            }
        }
        Node::Split { a, b, .. } => nth_pane_mut(a, i).or_else(|| nth_pane_mut(b, i)),
    }
}

/// I1-I7 of design §5 against the registered views (plus finite bounds and scale).
pub(crate) fn validate(d: &Desktop, reg: &[ViewDecl]) -> Result<(), LayoutError> {
    let size_ok = |v: f64| v.is_finite() && (0.0..=MAX_SIZE).contains(&v);
    if !size_ok(d.bounds.w) || !size_ok(d.bounds.h) || clean_scale(d.scale, f64::NAN).is_nan() {
        return Err(LayoutError::Shape);
    }
    check(&d.root, reg)?;
    if let Some(initial) = &d.initial {
        check(initial, reg)?;
    }
    Ok(())
}
fn check(root: &Node, reg: &[ViewDecl]) -> Result<(), LayoutError> {
    fn walk<'a>(
        node: &'a Node,
        depth: usize,
        panes: &mut usize,
        views: &mut Vec<&'a ViewRef>,
    ) -> Result<(), LayoutError> {
        if depth > MAX_DEPTH {
            return Err(LayoutError::Limit);
        }
        match node {
            Node::Pane(p) => {
                *panes += 1;
                if *panes > MAX_PANES || views.len() + p.tabs.len() > MAX_VIEWS {
                    return Err(LayoutError::Limit);
                }
                if p.tabs.is_empty() || p.active >= p.tabs.len() {
                    return Err(LayoutError::Shape);
                }
                views.extend(p.tabs.iter());
                Ok(())
            }
            Node::Split { ratio, a, b, .. } => {
                if !ratio.is_finite() || *ratio <= 0. || *ratio >= 1. {
                    return Err(LayoutError::Shape);
                }
                walk(a, depth + 1, panes, views)?;
                walk(b, depth + 1, panes, views)
            }
        }
    }
    let (mut panes, mut views) = (0, Vec::new());
    walk(root, 1, &mut panes, &mut views)?;
    for (i, v) in views.iter().enumerate() {
        if !key_ok(&v.key) {
            return Err(LayoutError::Shape);
        }
        if decl(reg, v.contrib).is_none() {
            return Err(LayoutError::Unknown);
        }
        if views.iter().take(i).any(|w| w == v) {
            return Err(LayoutError::Duplicate);
        }
    }
    for d in reg {
        let n = views.iter().filter(|v| v.contrib == d.id).count();
        if d.singleton && n > 1 {
            return Err(LayoutError::Singleton);
        }
        if !d.closable && n == 0 {
            return Err(LayoutError::Required);
        }
    }
    Ok(())
}
/// R8/R10: the project window is fixed at the left or right edge with the full height. Every split
/// above its pane is an X split holding it on the same side (Lean `Desk.fixed`, mirrored); a root
/// pane counts as left. This holds at every desktop size, unlike a comparison of rectangles, which a
/// zero-size desktop cannot tell apart. `None`: the project is not on an edge spine.
pub(crate) fn project_side(root: &Node) -> Option<Side> {
    /// `Some(None)`: the pane is the root, `Some(Some(held_on_b))`; `None`: not on an X spine.
    fn walk(node: &Node, side: Option<bool>) -> Option<Option<bool>> {
        match node {
            Node::Pane(p) => p.tabs.iter().any(|t| t.contrib == PROJECT).then_some(side),
            Node::Split {
                axis: Axis::X,
                a,
                b,
                ..
            } => [(a, false), (b, true)]
                .into_iter()
                .filter(|(_, on_b)| side.is_none_or(|s| s == *on_b))
                .find_map(|(n, on_b)| walk(n, Some(on_b))),
            Node::Split { .. } => None,
        }
    }
    walk(root, None).map(|held| {
        if held == Some(true) {
            Side::Right
        } else {
            Side::Left
        }
    })
}
/// Project (narrow) | Conversation (wide) | Command, full height; `initial` unset.
pub(crate) fn product_default(bounds: Size) -> Desktop {
    Desktop {
        root: default_root(),
        bounds: clean(bounds, Size::default()),
        scale: 1.,
        initial: None,
    }
}
pub(super) fn default_root() -> Node {
    split(
        Axis::X,
        0.14,
        leaf(view(PROJECT)),
        split(Axis::X, 0.77, leaf(view(SESSION)), leaf(view(COMMAND))),
    )
}
impl Desktop {
    /// Every view in depth-first order.
    pub fn views(&self) -> Vec<ViewRef> {
        panes(&self.root)
            .into_iter()
            .flat_map(|p| p.tabs.iter().cloned())
            .collect()
    }
    pub fn pane_count(&self) -> usize {
        panes(&self.root).len()
    }
}

#[cfg(test)]
pub(super) mod fixtures {
    use super::*;
    use crate::contrib::Variant;
    pub fn reg() -> Vec<ViewDecl> {
        let d = |id, w, h, closable, singleton| ViewDecl {
            id: ContribId(id),
            minimum: Size { w, h },
            closable,
            singleton,
            variant: Variant::Raised,
        };
        vec![
            d("gui.project", 180., 160., false, true),
            d("gui.session", 320., 240., true, false),
            d("gui.command", 220., 160., true, true),
            d("gui.extra", 240., 160., true, false),
        ]
    }
    pub fn sess(n: u8) -> ViewRef {
        ViewRef {
            contrib: SESSION,
            key: Some(format!("s{n}").into()),
        }
    }
    pub fn desk(w: f64, h: f64) -> Desktop {
        let mut d = product_default(Size { w, h });
        d.bounds = Size { w, h };
        d
    }
}
#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    fn fixed_left(root: &Node) -> bool {
        project_side(root) == Some(Side::Left)
    }
    #[test]
    fn project_side_reads_the_spine() {
        let right = split(
            Axis::X,
            0.86,
            split(Axis::X, 0.77, leaf(view(SESSION)), leaf(view(COMMAND))),
            leaf(view(PROJECT)),
        );
        assert_eq!(project_side(&right), Some(Side::Right));
        assert_eq!(project_side(&leaf(view(PROJECT))), Some(Side::Left));
        assert_eq!(project_side(&default_root()), Some(Side::Left));
        let mixed = split(
            Axis::X,
            0.5,
            split(Axis::X, 0.5, leaf(view(SESSION)), leaf(view(PROJECT))),
            leaf(view(COMMAND)),
        );
        assert_eq!(project_side(&mixed), None, "left then right is no edge");
        let low = split(Axis::Y, 0.5, leaf(view(SESSION)), leaf(view(PROJECT)));
        assert_eq!(project_side(&low), None);
    }
    #[test]
    fn default_is_valid_and_ordered() {
        let d = desk(1280., 752.);
        validate(&d, &reg()).unwrap();
        assert_eq!(d.pane_count(), 3);
        assert_eq!(
            d.views().iter().map(|v| v.contrib.0).collect::<Vec<_>>(),
            ["gui.project", "gui.session", "gui.command"]
        );
    }
    #[test]
    fn rejects_each_invariant() {
        let r = reg();
        let base = desk(800., 600.);
        let with = |root: Node| Desktop {
            root,
            ..base.clone()
        };
        let p = |c: ContribId, k: Option<&str>| ViewRef {
            contrib: c,
            key: k.map(Into::into),
        };
        let pane = |tabs: Vec<ViewRef>, active| Node::Pane(Pane { tabs, active });
        // I1 duplicate
        assert_eq!(
            validate(
                &with(split(
                    Axis::X,
                    0.5,
                    leaf(view(PROJECT)),
                    leaf(view(PROJECT))
                )),
                &r
            ),
            Err(LayoutError::Duplicate)
        );
        // I2 unknown
        assert_eq!(
            validate(
                &with(split(
                    Axis::X,
                    0.5,
                    leaf(view(PROJECT)),
                    leaf(view(ContribId("gui.nope")))
                )),
                &r
            ),
            Err(LayoutError::Unknown)
        );
        // I3 ratio
        for bad in [0., 1., -0.2, f64::NAN, f64::INFINITY] {
            assert_eq!(
                validate(
                    &with(split(
                        Axis::X,
                        bad,
                        leaf(view(PROJECT)),
                        leaf(view(COMMAND))
                    )),
                    &r
                ),
                Err(LayoutError::Shape)
            );
        }
        // I4 depth and panes
        let mut deep = leaf(view(PROJECT));
        for n in 0..16 {
            deep = split(Axis::X, 0.5, deep, leaf(sess(n)));
        }
        assert_eq!(validate(&with(deep), &r), Err(LayoutError::Limit));
        // I5 required
        assert_eq!(
            validate(&with(leaf(view(SESSION))), &r),
            Err(LayoutError::Required)
        );
        // I6 singleton
        assert_eq!(
            validate(
                &with(pane(
                    vec![view(PROJECT), p(COMMAND, Some("a")), p(COMMAND, Some("b"))],
                    0
                )),
                &r
            ),
            Err(LayoutError::Singleton)
        );
        // I7 pane shape
        assert_eq!(
            validate(&with(pane(vec![view(PROJECT)], 1)), &r),
            Err(LayoutError::Shape)
        );
        assert_eq!(
            validate(&with(pane(vec![], 0)), &r),
            Err(LayoutError::Shape)
        );
        // keys and bounds
        assert_eq!(
            validate(
                &with(pane(vec![view(PROJECT), p(SESSION, Some(""))], 0)),
                &r
            ),
            Err(LayoutError::Shape)
        );
        let mut bad = base.clone();
        bad.bounds.w = f64::NAN;
        assert_eq!(validate(&bad, &r), Err(LayoutError::Shape));
        let mut bad = base.clone();
        bad.initial = Some(leaf(view(SESSION)));
        assert_eq!(validate(&bad, &r), Err(LayoutError::Required));
        validate(&base, &r).unwrap();
    }
    /// Lean `Desk.fixed` and its theorems: closes and off-spine docks keep the project window fixed,
    /// only Right/Center on its own pane and the right desktop edge keep it, and a fixed tree pins it
    /// at x=0, y=0 with the full height at every size. A zero-size desktop cannot tell a Top dock
    /// apart by rectangles (the old relative check), the tree rule can.
    #[test]
    fn fixed_left_survives_closes_and_rejects_moves() {
        use crate::layout::{close, dock, rects};
        let r = reg();
        let d = desk(1280., 752.);
        assert!(fixed_left(&d.root));
        let command = view(COMMAND);
        let project = |d: &Desktop| {
            rects(d, &r)
                .panes
                .into_iter()
                .find(|p| p.tabs.contains(&view(PROJECT)))
                .unwrap()
                .rect
        };
        assert!(
            fixed_left(&close(&d, &r, &command).unwrap().root),
            "closing another window"
        );
        for (zone, kept) in [
            (Zone::Edge(Side::Right), true),
            (Zone::Edge(Side::Left), false),
            (Zone::Edge(Side::Top), false),
            (Zone::Edge(Side::Bottom), false),
        ] {
            assert_eq!(
                fixed_left(&dock(&d, &r, &command, PaneId(1), zone).unwrap().root),
                kept,
                "{zone:?}"
            );
        }
        for (zone, kept) in [
            (Zone::Right, true),
            (Zone::Center, true),
            (Zone::Left, false),
            (Zone::Top, false),
            (Zone::Bottom, false),
        ] {
            assert_eq!(
                fixed_left(&dock(&d, &r, &command, PaneId(0), zone).unwrap().root),
                kept,
                "on the project pane: {zone:?}"
            );
        }
        for zone in [
            Zone::Left,
            Zone::Right,
            Zone::Top,
            Zone::Bottom,
            Zone::Center,
        ] {
            assert!(
                fixed_left(&dock(&d, &r, &command, PaneId(1), zone).unwrap().root),
                "off the spine: {zone:?}"
            );
        }
        for (w, h) in [(0., 0.), (1., 1.), (1280., 752.), (3440., 1393.)] {
            let at = Desktop {
                bounds: Size { w, h },
                ..d.clone()
            };
            let p = project(&at);
            assert!(
                p.x == 0. && p.y == 0. && (p.h - h).abs() < 1e-9,
                "{w}x{h}: {p:?}"
            );
        }
        let zero = desk(0., 0.);
        let top = dock(&zero, &r, &command, PaneId(1), Zone::Edge(Side::Top)).unwrap();
        let (a, b) = (project(&zero), project(&top));
        assert!(
            a.x == b.x && a.y == b.y && a.h == b.h && !fixed_left(&top.root),
            "a zero-size desktop hides the move"
        );
    }
    #[test]
    fn many_tabs_are_limited() {
        let tabs = (0..65)
            .map(|n| sess(n as u8))
            .chain([view(PROJECT)])
            .collect::<Vec<_>>();
        let d = Desktop {
            root: Node::Pane(Pane { tabs, active: 0 }),
            ..desk(800., 600.)
        };
        assert_eq!(validate(&d, &reg()), Err(LayoutError::Limit));
    }
}
