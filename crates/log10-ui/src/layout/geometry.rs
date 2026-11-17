//! G1-G5 geometry (panes and gaps tile the bounds exactly; minima hold or shrink proportionally),
//! the feasible range of a splitter, the pointer hit test and the drop preview. All pure.
use super::tree::decl;
#[cfg(test)]
use super::tree::panes;
use super::*;
use crate::contrib::ViewDecl;

/// Gap between panes (the 1 px splitter line); axes shorter than 20 px use 5 % of the axis instead (G5).
pub(super) const GAP: f64 = 1.;
/// Width of the desktop-edge docking band, and the share a view docked on the edge takes.
pub(super) const EDGE_BAND: f64 = 24.;
pub(super) const EDGE_SHARE: f64 = 0.3;
/// A drop within this normalised distance of a pane edge docks on that side; the middle is a tab.
const ZONE_BAND: f64 = 0.3;

/// Minimum size of a pane: the largest minimum of its tabs times the text-size factor.
fn pane_min(p: &Pane, reg: &[ViewDecl], scale: f64) -> [f64; 2] {
    p.tabs
        .iter()
        .filter_map(|t| decl(reg, t.contrib))
        .fold([0., 0.], |m, d| {
            [m[0].max(d.minimum.w * scale), m[1].max(d.minimum.h * scale)]
        })
}
/// Minimum size of a subtree (both axes), including the gaps between its panes.
pub(super) fn min_size(node: &Node, reg: &[ViewDecl], scale: f64) -> [f64; 2] {
    match node {
        Node::Pane(p) => pane_min(p, reg, scale),
        Node::Split { axis, a, b, .. } => {
            let (a, b) = (min_size(a, reg, scale), min_size(b, reg, scale));
            match axis {
                Axis::X => [a[0] + b[0] + GAP, a[1].max(b[1])],
                Axis::Y => [a[0].max(b[0]), a[1] + b[1] + GAP],
            }
        }
    }
}
/// `(cut, lo, hi)`: the first child's size, the feasible range, with `cut` stored = displayed.
/// When the minima do not fit, both children shrink by one common factor and the range collapses.
pub(super) fn cut_of(avail: f64, amin: f64, bmin: f64, ratio: f64) -> (f64, f64, f64) {
    if amin + bmin <= avail {
        let (lo, hi) = (amin, avail - bmin);
        ((avail * ratio).max(lo).min(hi), lo, hi)
    } else {
        let c = amin * avail / (amin + bmin);
        (c, c, c)
    }
}
pub(super) struct SplitFull {
    pub geom: SplitGeom,
    pub avail: f64,
}
/// Walk the tree once: pane rectangles (depth-first) and splitters (parent before children).
pub(super) fn walk(d: &Desktop, reg: &[ViewDecl]) -> (Vec<PaneGeom>, Vec<SplitFull>) {
    fn visit(
        node: &Node,
        rect: Rect,
        d: &Desktop,
        reg: &[ViewDecl],
        path: &mut Vec<bool>,
        panes: &mut Vec<PaneGeom>,
        splits: &mut Vec<SplitFull>,
    ) {
        match node {
            Node::Pane(p) => panes.push(PaneGeom {
                id: PaneId(panes.len() as u16),
                rect,
                tabs: p.tabs.clone(),
                active: p.active,
            }),
            Node::Split { axis, ratio, a, b } => {
                let x = matches!(axis, Axis::X);
                let len = if x { rect.w } else { rect.h };
                let gap = GAP.min(len * 0.05);
                let avail = len - gap;
                let along = |[w, h]: [f64; 2]| if x { w } else { h };
                let (cut, lo, hi) = cut_of(
                    avail,
                    along(min_size(a, reg, d.scale)),
                    along(min_size(b, reg, d.scale)),
                    *ratio,
                );
                let (mut ar, mut br, mut handle) = (rect, rect, rect);
                if x {
                    ar.w = cut;
                    br.x += cut + gap;
                    br.w = avail - cut;
                    handle.x += cut;
                    handle.w = gap;
                } else {
                    ar.h = cut;
                    br.y += cut + gap;
                    br.h = avail - cut;
                    handle.y += cut;
                    handle.h = gap;
                }
                splits.push(SplitFull {
                    geom: SplitGeom {
                        path: SplitPath(path.clone()),
                        axis: *axis,
                        rect: handle,
                        value: cut,
                        min: lo,
                        max: hi,
                    },
                    avail,
                });
                path.push(false);
                visit(a, ar, d, reg, path, panes, splits);
                path.pop();
                path.push(true);
                visit(b, br, d, reg, path, panes, splits);
                path.pop();
            }
        }
    }
    let (mut ps, mut ss) = (Vec::new(), Vec::new());
    visit(
        &d.root,
        Rect {
            x: 0.,
            y: 0.,
            w: d.bounds.w,
            h: d.bounds.h,
        },
        d,
        reg,
        &mut Vec::new(),
        &mut ps,
        &mut ss,
    );
    (ps, ss)
}
pub(super) fn split_full(
    d: &Desktop,
    reg: &[ViewDecl],
    path: &SplitPath,
) -> Result<SplitFull, LayoutError> {
    walk(d, reg)
        .1
        .into_iter()
        .find(|s| &s.geom.path == path)
        .ok_or(LayoutError::NoSplit)
}

/// Every pane and splitter with its geometry; panes and gaps tile the bounds exactly (G1, G2).
pub(crate) fn rects(d: &Desktop, reg: &[ViewDecl]) -> Layout {
    let (panes, splits) = walk(d, reg);
    Layout {
        panes,
        splits: splits.into_iter().map(|s| s.geom).collect(),
    }
}
/// Feasible size in px of the first child of the split at `path`, from bounds and minima: `(lo, hi)`.
pub(crate) fn feasible(
    d: &Desktop,
    reg: &[ViewDecl],
    path: &SplitPath,
) -> Result<(f64, f64), LayoutError> {
    split_full(d, reg, path).map(|s| (s.geom.min, s.geom.max))
}
/// The pane and zone under a point of the desktop (`None` outside every pane or on a gap).
/// Within `EDGE_BAND` of the desktop border the zone is `Edge`; otherwise the pane edge nearest
/// to the point wins inside `ZONE_BAND`, and the middle is `Center`.
pub(crate) fn hit(
    d: &Desktop,
    reg: &[ViewDecl],
    x: f64,
    y: f64,
    from: Option<PaneId>,
) -> Option<(PaneId, Zone)> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let (ps, _) = walk(d, reg);
    let p = ps.iter().find(|p| {
        x >= p.rect.x && x < p.rect.x + p.rect.w && y >= p.rect.y && y < p.rect.y + p.rect.h
    })?;
    let (w, h) = (d.bounds.w, d.bounds.h);
    if w > 4. * EDGE_BAND && h > 4. * EDGE_BAND {
        let edges = [
            (x, Side::Left),
            (w - x, Side::Right),
            (y, Side::Top),
            (h - y, Side::Bottom),
        ];
        if let Some((_, side)) = edges
            .into_iter()
            .filter(|(dist, _)| *dist < EDGE_BAND)
            .min_by(|a, b| a.0.total_cmp(&b.0))
        {
            return Some((p.id, Zone::Edge(side)));
        }
    }
    if from == Some(p.id) {
        return None;
    }
    let r = p.rect;
    let (u, v) = ((x - r.x) / r.w, (y - r.y) / r.h);
    let sides = [
        (u, Zone::Left),
        (1. - u, Zone::Right),
        (v, Zone::Top),
        (1. - v, Zone::Bottom),
    ];
    let (near, zone) =
        sides.into_iter().fold(
            (f64::INFINITY, Zone::Center),
            |m, s| if s.0 < m.0 { s } else { m },
        );
    Some((
        p.id,
        if near >= ZONE_BAND {
            Zone::Center
        } else {
            zone
        },
    ))
}
/// The rectangle a drop on `pane`/`zone` would occupy (indicative: gaps and minima are not applied).
pub(crate) fn preview(d: &Desktop, reg: &[ViewDecl], pane: PaneId, zone: Zone) -> Option<Rect> {
    let (ps, _) = walk(d, reg);
    let r = ps.iter().find(|p| p.id == pane)?.rect;
    let b = Rect {
        x: 0.,
        y: 0.,
        w: d.bounds.w,
        h: d.bounds.h,
    };
    Some(match zone {
        Zone::Center => r,
        Zone::Left => Rect { w: r.w / 2., ..r },
        Zone::Right => Rect {
            x: r.x + r.w / 2.,
            w: r.w / 2.,
            ..r
        },
        Zone::Top => Rect { h: r.h / 2., ..r },
        Zone::Bottom => Rect {
            y: r.y + r.h / 2.,
            h: r.h / 2.,
            ..r
        },
        Zone::Edge(Side::Left) => Rect {
            w: b.w * EDGE_SHARE,
            ..b
        },
        Zone::Edge(Side::Right) => Rect {
            x: b.w * (1. - EDGE_SHARE),
            w: b.w * EDGE_SHARE,
            ..b
        },
        Zone::Edge(Side::Top) => Rect {
            h: b.h * EDGE_SHARE,
            ..b
        },
        Zone::Edge(Side::Bottom) => Rect {
            y: b.h * (1. - EDGE_SHARE),
            h: b.h * EDGE_SHARE,
            ..b
        },
    })
}

#[cfg(test)]
pub(super) mod check {
    use super::*;
    pub const EPS: f64 = 1e-9;
    fn disjoint(a: &Rect, b: &Rect) -> bool {
        a.x + a.w <= b.x + EPS
            || b.x + b.w <= a.x + EPS
            || a.y + a.h <= b.y + EPS
            || b.y + b.h <= a.y + EPS
    }
    /// G1 disjoint, G2 coverage, containment, and G3 minima whenever the root minimum fits.
    pub fn geometry(d: &Desktop, reg: &[ViewDecl]) {
        let l = rects(d, reg);
        let (bw, bh) = (d.bounds.w, d.bounds.h);
        assert_eq!(l.panes.len(), d.pane_count());
        let inside = |r: &Rect| {
            r.x >= -EPS
                && r.y >= -EPS
                && r.w >= -EPS
                && r.h >= -EPS
                && r.x + r.w <= bw + EPS
                && r.y + r.h <= bh + EPS
        };
        for p in &l.panes {
            assert!(inside(&p.rect), "{:?}", p.rect);
        }
        for s in &l.splits {
            assert!(inside(&s.rect));
        }
        for (i, p) in l.panes.iter().enumerate() {
            for q in &l.panes[i + 1..] {
                assert!(disjoint(&p.rect, &q.rect), "{:?} {:?}", p.rect, q.rect);
            }
            for s in &l.splits {
                assert!(disjoint(&p.rect, &s.rect) || s.rect.w * s.rect.h <= EPS);
            }
        }
        let area = l.panes.iter().map(|p| p.rect.w * p.rect.h).sum::<f64>()
            + l.splits.iter().map(|s| s.rect.w * s.rect.h).sum::<f64>();
        assert!(
            (area - bw * bh).abs() <= 1e-6 * (1. + bw * bh),
            "coverage {area} vs {}",
            bw * bh
        );
        let m = min_size(&d.root, reg, d.scale);
        if m[0] <= bw && m[1] <= bh {
            for (p, pane) in l.panes.iter().zip(panes(&d.root)) {
                let pm = pane_min(pane, reg, d.scale);
                assert!(
                    p.rect.w + EPS >= pm[0] && p.rect.h + EPS >= pm[1],
                    "{:?} < {pm:?}",
                    p.rect
                );
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::super::tree::fixtures::*;
    use super::check::*;
    use super::*;
    fn at(d: &Desktop, p: &[bool]) -> SplitGeom {
        rects(d, &reg())
            .splits
            .into_iter()
            .find(|s| s.path.0 == p)
            .unwrap()
    }
    #[test]
    fn tiles_even_tiny_bounds() {
        let r = reg();
        for (w, h) in [
            (1280., 752.),
            (320., 200.),
            (1., 1.),
            (0., 0.),
            (239., 239.),
            (5000., 0.),
        ] {
            let d = desk(w, h);
            geometry(&d, &r);
        }
    }
    #[test]
    fn gap_rule() {
        let d = desk(1000., 700.);
        let s = at(&d, &[]);
        assert_eq!(s.rect.w, 1.);
        let d = desk(200., 700.);
        let s = at(&d, &[]);
        assert_eq!(s.rect.w, 1., "1 px even on a short axis");
    }
    #[test]
    fn minima_hold_then_shrink_proportionally() {
        let r = reg();
        let d = desk(1280., 752.);
        let l = rects(&d, &r);
        assert!(
            l.panes[0].rect.w >= 180. && l.panes[1].rect.w >= 320. && l.panes[2].rect.w >= 220.
        );
        // tight: minima sum 720 + 2 gap > 600, every pane shrinks by (nearly) one factor; gaps do not scale
        let d = desk(600., 752.);
        let l = rects(&d, &r);
        geometry(&d, &r);
        let f = (
            l.panes[0].rect.w / 180.,
            l.panes[1].rect.w / 320.,
            l.panes[2].rect.w / 220.,
        );
        assert!(
            (f.0 - f.1).abs() < 0.02 && (f.1 - f.2).abs() < 1e-6,
            "{f:?}"
        );
    }
    #[test]
    fn scale_multiplies_minima() {
        let r = reg();
        let mut d = desk(1280., 752.);
        d.scale = 1.5;
        geometry(&d, &r);
        assert!(rects(&d, &r).panes[1].rect.w >= 480. - EPS);
    }
    #[test]
    fn feasible_is_the_displayed_range() {
        let r = reg();
        let d = desk(1280., 752.);
        let (lo, hi) = feasible(&d, &r, &SplitPath(vec![])).unwrap();
        assert!((lo - 180.).abs() < EPS && hi > lo);
        assert_eq!(
            feasible(&d, &r, &SplitPath(vec![true, true])),
            Err(LayoutError::NoSplit)
        );
    }
    #[test]
    fn hit_zones_and_preview() {
        let r = reg();
        let d = desk(1280., 752.);
        let l = rects(&d, &r);
        let s = l.panes[1].rect;
        let c = (s.x + s.w / 2., s.y + s.h / 2.);
        assert_eq!(
            hit(&d, &r, c.0, c.1, None),
            Some((l.panes[1].id, Zone::Center))
        );
        assert_eq!(
            hit(&d, &r, s.x + s.w * 0.1, c.1, None),
            Some((l.panes[1].id, Zone::Left))
        );
        assert_eq!(
            hit(&d, &r, s.x + s.w * 0.9, c.1, None),
            Some((l.panes[1].id, Zone::Right))
        );
        assert_eq!(
            hit(&d, &r, c.0, s.y + s.h * 0.1, None),
            Some((l.panes[1].id, Zone::Top))
        );
        assert_eq!(
            hit(&d, &r, c.0, s.y + s.h * 0.9, None),
            Some((l.panes[1].id, Zone::Bottom))
        );
        assert_eq!(
            hit(&d, &r, 2., 300., None),
            Some((l.panes[0].id, Zone::Edge(Side::Left)))
        );
        assert_eq!(
            hit(&d, &r, 1278., 300., None),
            Some((l.panes[2].id, Zone::Edge(Side::Right)))
        );
        let gap = at(&d, &[]).rect;
        assert_eq!(hit(&d, &r, gap.x + 0.5, 300., None), None);
        assert_eq!(hit(&d, &r, -1., 5., None), None);
        assert_eq!(hit(&d, &r, f64::NAN, 5., None), None);
        let p = preview(&d, &r, l.panes[1].id, Zone::Right).unwrap();
        assert!((p.x - (s.x + s.w / 2.)).abs() < EPS && (p.w - s.w / 2.).abs() < EPS && p.h == s.h);
        assert_eq!(preview(&d, &r, l.panes[1].id, Zone::Center), Some(s));
        assert_eq!(preview(&d, &r, PaneId(9), Zone::Left), None);
        let e = preview(&d, &r, l.panes[0].id, Zone::Edge(Side::Right)).unwrap();
        assert!((e.x + e.w - 1280.).abs() < EPS);
    }
}
