//! Deterministic hierarchical packing for the prototype bubble map.
//! Each branch owns an angular sector. Descendants extend outwards within that
//! sector, so parent edges cannot cross or pass through unrelated bubbles.
// Sibling clearance: labels are placed collision-aware below, so the gap only keeps branches apart.
const AREA_GAP: f32 = 136.0;
const LEVEL_GAP: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Orchestrator,
    Session,
    Task,
}
impl Kind {
    pub(crate) fn radius(self) -> f32 {
        match self {
            Self::Orchestrator => 44.0,
            Self::Session => 19.0,
            Self::Task => 18.0,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Running,
    Waiting,
    Done,
    Failed,
    Idle,
}
impl State {
    /// The one mapping from a session's Host status and its open requests to what is drawn
    /// (bubbles, the project list, the attention rows).
    pub(crate) fn of(status: &str, pending_approvals: usize, pending_lands: usize) -> Self {
        if pending_approvals > 0 || pending_lands > 0 {
            return Self::Waiting;
        }
        match status {
            "running" => Self::Running,
            "failed" | "error" => Self::Failed,
            "stopped" | "closed" => Self::Done,
            _ => Self::Idle,
        }
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Idle => "idle",
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Node {
    pub id: String,
    pub parent: Option<usize>,
    pub kind: Kind,
    pub state: State,
    pub title: String,
}

/// Placed centres and the bounding rectangle of the whole tree.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Layout {
    pub centres: Vec<[f32; 2]>,
    pub min: [f32; 2],
    pub max: [f32; 2],
}
impl Layout {
    #[cfg(test)]
    pub(crate) fn size(&self) -> [f32; 2] {
        [self.max[0] - self.min[0], self.max[1] - self.min[1]]
    }
}

/// `nodes` must be parent-first with the orchestrator at index 0.
pub(crate) fn sync_slots(nodes: &[Node], slots: &mut std::collections::BTreeMap<String, u32>) {
    slots.retain(|id, _| nodes.iter().any(|n| &n.id == id));
    for node in nodes.iter().skip(1) {
        if slots.contains_key(&node.id) {
            continue;
        }
        // The lowest slot no current sibling holds: a removed bubble's place is reused, so slots stay
        // dense and the graph never spreads out over the life of a project.
        let taken: std::collections::BTreeSet<u32> = nodes
            .iter()
            .filter(|other| other.parent == node.parent && other.id != node.id)
            .filter_map(|other| slots.get(&other.id).copied())
            .collect();
        let next = (0..).find(|n| !taken.contains(n)).unwrap_or(0);
        slots.insert(node.id.clone(), next);
    }
}
fn fraction(slot: u32) -> f32 {
    let mut n = slot + 1;
    let (mut value, mut bit) = (0.0, 0.5);
    while n > 0 {
        value += (n & 1) as f32 * bit;
        n >>= 1;
        bit *= 0.5;
    }
    value
}
#[cfg(test)]
fn place(nodes: &[Node]) -> Layout {
    let mut slots = Default::default();
    sync_slots(nodes, &mut slots);
    place_sticky(nodes, &slots)
}
pub(crate) fn place_sticky(
    nodes: &[Node],
    slots: &std::collections::BTreeMap<String, u32>,
) -> Layout {
    let n = nodes.len();
    if n == 0 {
        return Layout::default();
    }
    let mut children = vec![Vec::new(); n];
    for (i, node) in nodes.iter().enumerate().skip(1) {
        if let Some(p) = node.parent.filter(|p| *p < i) {
            children[p].push(i);
        }
    }
    let mut angles = vec![-std::f32::consts::FRAC_PI_2 + 0.32; n];
    let mut sectors = vec![std::f32::consts::TAU; n];
    let mut reach = vec![0.0f32; n];
    let mut centres = vec![[0.0; 2]; n];
    for i in 0..n {
        let group = &children[i];
        if group.is_empty() {
            continue;
        }
        let band = if i == 0 {
            std::f32::consts::TAU
        } else {
            sectors[i].min(std::f32::consts::FRAC_PI_2)
        };
        let positions = group
            .iter()
            .map(|&c| fraction(*slots.get(&nodes[c].id).expect("slot assigned")))
            .collect::<Vec<_>>();
        for (rank, &child) in group.iter().enumerate() {
            let at = positions[rank];
            // The child's share of the band: half way to each neighbour, or to the band's edge (the
            // root's band is a circle). A lone child owns the whole band.
            let (mut left, mut right) = (
                if i == 0 { 1.0 } else { at },
                if i == 0 { 1.0 } else { 1.0 - at },
            );
            for (j, &other) in positions.iter().enumerate() {
                if j == rank {
                    continue;
                }
                let (below, above) = if i == 0 {
                    ((at - other).rem_euclid(1.0), (other - at).rem_euclid(1.0))
                } else {
                    (
                        (at - other).max(0.0) + if other > at { f32::INFINITY } else { 0.0 },
                        (other - at).max(0.0) + if other < at { f32::INFINITY } else { 0.0 },
                    )
                };
                left = left.min(below / 2.0);
                right = right.min(above / 2.0);
            }
            let gap = if i == 0 && positions.len() == 1 {
                1.0
            } else {
                2.0 * left.min(right)
            };
            let sector = (band * gap).min(std::f32::consts::PI);
            let radius = nodes[child].kind.radius();
            let clearance = (radius + AREA_GAP / 2.0) / (sector / 2.0).sin();
            let distance = reach[i] + nodes[i].kind.radius() + LEVEL_GAP + radius;
            let distance = if i == 0 {
                distance
            } else {
                distance / (band * (at - 0.5)).cos()
            };
            angles[child] = angles[i] - band / 2.0 + band * at;
            sectors[child] = sector;
            reach[child] = distance.max(clearance)
                + LEVEL_GAP * 0.55 * (*slots.get(&nodes[child].id).unwrap() % 3) as f32;
            centres[child] = [
                angles[child].cos() * reach[child],
                angles[child].sin() * reach[child],
            ];
        }
    }
    let (mut min, mut max) = ([f32::MAX; 2], [f32::MIN; 2]);
    for (i, centre) in centres.iter().enumerate() {
        let r = nodes[i].kind.radius() + 90.0;
        for a in 0..2 {
            min[a] = min[a].min(centre[a] - r);
            max[a] = max[a].max(centre[a] + r);
        }
    }
    Layout { centres, min, max }
}

/// Room kept between bubbles pushed aside by a drag: one label line.
const PUSH_GAP: f32 = 24.0;
const PUSH_ROUNDS: usize = 200;
/// Inverse mass of a bubble the person placed earlier: it yields a little, so even two dropped
/// bubbles never overlap, but the place it was given is nearly kept.
const PINNED_GIVE: f32 = 0.125;
/// D-GDRAG31: bubbles the person dragged stay where they were put (`pins`, graph centres by id)
/// and carry their descendants by the same shift; then every other bubble is pushed, in a bounded
/// number of rounds, out of overlap with its neighbours, so neighbours make room live while a drag
/// moves and keep that place once it ends. The central bubble and the bubble being held never
/// yield; earlier pinned ones barely do (`PINNED_GIVE`), so chains of pushed bubbles settle with no
/// pair closer than radii + `PUSH_GAP`. The result is deterministic, and without pins the sector
/// layout is left as it is.
pub(crate) fn pin(
    nodes: &[Node],
    centres: &mut [[f32; 2]],
    pins: &std::collections::BTreeMap<String, [f32; 2]>,
    held: Option<&str>,
) {
    if pins.is_empty() {
        return;
    }
    let n = nodes.len().min(centres.len());
    let mut shift = vec![[0.0f32; 2]; n];
    let mut give = vec![1.0f32; n];
    for i in 0..n {
        let inherited = nodes[i]
            .parent
            .filter(|p| *p < i)
            .map_or([0.0; 2], |p| shift[p]);
        let at = pins
            .get(&nodes[i].id)
            .filter(|at| at.iter().all(|v| v.is_finite()));
        give[i] = if i == 0 || held == Some(nodes[i].id.as_str()) {
            0.0
        } else if at.is_some() {
            PINNED_GIVE
        } else {
            1.0
        };
        shift[i] = at.map_or(inherited, |at| {
            [at[0] - centres[i][0], at[1] - centres[i][1]]
        });
        centres[i] = at
            .copied()
            .unwrap_or([centres[i][0] + shift[i][0], centres[i][1] + shift[i][1]]);
    }
    for round in 0..PUSH_ROUNDS {
        let mut moved = false;
        let mut hit = vec![false; n];
        for i in 0..n {
            for j in i + 1..n {
                // The held bubble yields to nothing but the central one: it cannot be put on top of it.
                let (gi, gj) = if give[i] + give[j] > 0.0 {
                    (give[i], give[j])
                } else if i == 0 {
                    (0.0, 1.0)
                } else {
                    continue;
                };
                let (dx, dy) = (centres[j][0] - centres[i][0], centres[j][1] - centres[i][1]);
                let (d, need) = (
                    dx.hypot(dy),
                    nodes[i].kind.radius() + nodes[j].kind.radius() + PUSH_GAP,
                );
                if d >= need {
                    continue;
                }
                // Coincident centres part along a fixed direction, so the outcome stays deterministic.
                let (ux, uy) = if d > 0.01 {
                    (dx / d, dy / d)
                } else {
                    (1.0, 0.0)
                };
                let push = need - d;
                let share = gi / (gi + gj);
                let (a, b) = (push * share, push * (1.0 - share));
                centres[i] = [centres[i][0] - ux * a, centres[i][1] - uy * a];
                centres[j] = [centres[j][0] + ux * b, centres[j][1] + uy * b];
                moved = true;
                (hit[i], hit[j]) = (gi > 0.0, gj > 0.0);
            }
        }
        if !moved {
            break;
        }
        // A bubble squeezed in a straight line between two that do not yield is pushed back and
        // forth forever; a small sideways step (deterministic) lets the pushes carry it out.
        if round % 8 == 7 {
            for i in (0..n).filter(|&i| hit[i]) {
                let a = (i * 7 + round) as f32;
                centres[i] = [centres[i][0] + a.cos() * 3.0, centres[i][1] + a.sin() * 3.0];
            }
        }
    }
}

/// Label boxes: a 13px line, at most 10rem wide (CSS clips longer text with an ellipsis).
pub(crate) const LABEL_H: f32 = 20.0;
pub(crate) const LABEL_MAX: f32 = 160.0;
const LABEL_GAP: f32 = 5.0;
const FRAME_PAD: f32 = 14.0;
/// Approximate rendered width: full-width glyphs are square, ASCII about half as wide.
pub(crate) fn label_width(text: &str) -> f32 {
    (text
        .chars()
        .map(|c| if c.is_ascii() { 7.6 } else { 13.6 })
        .sum::<f32>()
        + 8.0)
        .min(LABEL_MAX)
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Side {
    Below,
    Above,
    Right,
    Left,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Label {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub side: Side,
}
impl Label {
    fn rect(&self) -> [f32; 4] {
        [self.x, self.y, self.x + self.w, self.y + LABEL_H]
    }
}
fn rect_overlap(a: [f32; 4], b: [f32; 4]) -> f32 {
    ((a[2].min(b[2]) - a[0].max(b[0])).max(0.0)) * ((a[3].min(b[3]) - a[1].max(b[1])).max(0.0))
}
fn rect_hits_circle(r: [f32; 4], c: [f32; 2], radius: f32) -> bool {
    let (x, y) = (c[0].clamp(r[0], r[2]), c[1].clamp(r[1], r[3]));
    (x - c[0]).hypot(y - c[1]) < radius + 2.0
}
fn rect_hits_segment(r: [f32; 4], a: [f32; 2], b: [f32; 2]) -> bool {
    // Sampled: an edge is a thin line, a coarse test is enough to prefer a clear side.
    (0..=16).any(|k| {
        let u = k as f32 / 16.0;
        let (x, y) = (a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u);
        x > r[0] && x < r[2] && y > r[1] && y < r[3]
    })
}
/// Places each non-root label beside its bubble without covering another bubble or label.
/// The side facing away from the parent is tried first, so labels follow the branch outwards;
/// when every side is taken the least-covered one wins. Deterministic for the same input.
pub(crate) fn place_labels(
    nodes: &[Node],
    centres: &[[f32; 2]],
    widths: &[f32],
) -> Vec<Option<Label>> {
    let mut placed: Vec<Option<Label>> = vec![None; nodes.len()];
    for i in 1..nodes.len() {
        let (c, r, w) = (centres[i], nodes[i].kind.radius(), widths[i]);
        let p = nodes[i].parent.map(|p| centres[p]).unwrap_or([0.0, 0.0]);
        let (dx, dy) = (c[0] - p[0], c[1] - p[1]);
        let sides = if dy.abs() >= dx.abs() {
            if dy >= 0.0 {
                [Side::Below, Side::Right, Side::Left, Side::Above]
            } else {
                [Side::Above, Side::Right, Side::Left, Side::Below]
            }
        } else if dx >= 0.0 {
            [Side::Right, Side::Below, Side::Above, Side::Left]
        } else {
            [Side::Left, Side::Below, Side::Above, Side::Right]
        };
        let mut best: Option<(f32, Label)> = None;
        for (rank, side) in sides.into_iter().enumerate() {
            for step in 0..3 {
                let shift = step as f32 * (LABEL_H + 2.0);
                let (x, y) = match side {
                    Side::Below => (c[0] - w / 2.0, c[1] + r + LABEL_GAP + shift),
                    Side::Above => (c[0] - w / 2.0, c[1] - r - LABEL_GAP - LABEL_H - shift),
                    Side::Right => (c[0] + r + LABEL_GAP + shift, c[1] - LABEL_H / 2.0),
                    Side::Left => (c[0] - r - LABEL_GAP - w - shift, c[1] - LABEL_H / 2.0),
                };
                let label = Label { x, y, w, side };
                let rect = label.rect();
                let mut cost = (rank * 3 + step) as f32;
                for (j, centre) in centres.iter().enumerate() {
                    if rect_hits_circle(rect, *centre, nodes[j].kind.radius()) {
                        cost += 10_000.0;
                    }
                }
                for other in placed.iter().flatten() {
                    cost += 100.0 * rect_overlap(rect, other.rect());
                }
                for (j, node) in nodes.iter().enumerate().skip(1) {
                    if let Some(q) = node.parent
                        && j != i
                        && rect_hits_segment(rect, centres[q], centres[j])
                    {
                        cost += 40.0;
                    }
                }
                if best.is_none_or(|(b, _)| cost < b) {
                    best = Some((cost, label));
                }
            }
        }
        placed[i] = best.map(|(_, l)| l);
    }
    placed
}
/// The drawn extent: every bubble and label with a small margin, so the world is no larger than its content.
pub(crate) fn frame(
    nodes: &[Node],
    centres: &[[f32; 2]],
    labels: &[Option<Label>],
) -> ([f32; 2], [f32; 2]) {
    let (mut min, mut max) = ([f32::MAX; 2], [f32::MIN; 2]);
    for (i, c) in centres.iter().enumerate() {
        let r = nodes[i].kind.radius() + FRAME_PAD;
        for a in 0..2 {
            min[a] = min[a].min(c[a] - r);
            max[a] = max[a].max(c[a] + r);
        }
    }
    for l in labels.iter().flatten() {
        let r = l.rect();
        min[0] = min[0].min(r[0] - FRAME_PAD);
        min[1] = min[1].min(r[1] - FRAME_PAD);
        max[0] = max[0].max(r[2] + FRAME_PAD);
        max[1] = max[1].max(r[3] + FRAME_PAD);
    }
    if centres.is_empty() {
        ([0.0; 2], [0.0; 2])
    } else {
        (min, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(id: &str, parent: Option<usize>, kind: Kind) -> Node {
        Node {
            id: id.into(),
            parent,
            kind,
            state: State::Idle,
            title: String::new(),
        }
    }
    /// orchestrator -> `projects` projects -> `sessions` sessions each -> `tasks` tasks each.
    fn tree(projects: usize, sessions: usize, tasks: usize) -> Vec<Node> {
        let mut nodes = vec![node("orchestrator", None, Kind::Orchestrator)];
        for p in 0..projects {
            nodes.push(node(&format!("project-{p}"), Some(0), Kind::Session));
        }
        let first = nodes.len();
        for p in 0..projects {
            for s in 0..sessions {
                nodes.push(node(&format!("s{p}-{s}"), Some(1 + p), Kind::Session));
            }
        }
        for s in first..first + projects * sessions {
            for t in 0..tasks {
                nodes.push(node(&format!("t{s}-{t}"), Some(s), Kind::Task));
            }
        }
        nodes
    }
    fn overlaps(layout: &Layout, nodes: &[Node], a: usize, b: usize) -> bool {
        let d = ((layout.centres[a][0] - layout.centres[b][0]).powi(2)
            + (layout.centres[a][1] - layout.centres[b][1]).powi(2))
        .sqrt();
        d < nodes[a].kind.radius() + nodes[b].kind.radius()
    }
    #[test]
    fn a_dragged_bubble_stays_carries_its_subtree_and_pushes_neighbours_aside() {
        let nodes = tree(3, 2, 2);
        let base = place(&nodes).centres;
        let mut same = base.clone();
        pin(&nodes, &mut same, &Default::default(), None);
        assert_eq!(same, base, "no pins: the sector layout is unchanged");
        // Drop project-0 right on top of project-1.
        let (dragged, other) = (1, 2);
        let pins = [(nodes[dragged].id.clone(), base[other])]
            .into_iter()
            .collect();
        let mut moved = base.clone();
        pin(&nodes, &mut moved, &pins, Some(&nodes[dragged].id));
        assert_eq!(
            moved[dragged], base[other],
            "the dragged bubble stays where it was put"
        );
        assert_eq!(moved[0], base[0], "the central bubble never yields");
        let shift = [
            base[other][0] - base[dragged][0],
            base[other][1] - base[dragged][1],
        ];
        for (i, node) in nodes.iter().enumerate() {
            if node.parent == Some(dragged) {
                // Its children start from the same shift; pushes move them at most a little.
                let (dx, dy) = (
                    moved[i][0] - base[i][0] - shift[0],
                    moved[i][1] - base[i][1] - shift[1],
                );
                assert!(dx.hypot(dy) < 120.0, "child {i} follows its parent");
            }
        }
        let gap = |a: usize, b: usize| {
            (moved[a][0] - moved[b][0]).hypot(moved[a][1] - moved[b][1])
                - nodes[a].kind.radius()
                - nodes[b].kind.radius()
        };
        assert!(
            gap(dragged, other) >= PUSH_GAP - 0.5,
            "the covered neighbour made room"
        );
        for j in 0..nodes.len() {
            if j != dragged {
                assert!(
                    gap(dragged, j) > 0.0,
                    "nothing stays under the dragged bubble ({j})"
                );
            }
        }
        let mut again = base.clone();
        pin(&nodes, &mut again, &pins, Some(&nodes[dragged].id));
        assert_eq!(
            again, moved,
            "deterministic: the same drop settles the same way"
        );
        let mut bad = base.clone();
        pin(
            &nodes,
            &mut bad,
            &[(nodes[1].id.clone(), [f32::NAN, 0.0])]
                .into_iter()
                .collect(),
            None,
        );
        assert!(
            bad.iter().flatten().all(|v| v.is_finite()),
            "a non-finite pin is ignored"
        );
    }
    #[test]
    fn after_any_sequence_of_drags_no_two_bubbles_overlap() {
        let nodes = tree(3, 3, 2);
        let base = place(&nodes).centres;
        let mut seed = 12345u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let mut pins = std::collections::BTreeMap::new();
        for step in 0..40 {
            let i = 1 + (rnd() * (nodes.len() - 1) as f32) as usize;
            // Drops land anywhere near the graph, also on the centre or on other bubbles.
            pins.insert(
                nodes[i].id.clone(),
                [rnd() * 700.0 - 350.0, rnd() * 700.0 - 350.0],
            );
            for held in [Some(nodes[i].id.as_str()), None] {
                let mut c = base.clone();
                pin(&nodes, &mut c, &pins, held);
                for a in 0..nodes.len() {
                    for b in a + 1..nodes.len() {
                        let d = (c[a][0] - c[b][0]).hypot(c[a][1] - c[b][1]);
                        let need = nodes[a].kind.radius() + nodes[b].kind.radius() + PUSH_GAP;
                        assert!(
                            d >= need - 1.0,
                            "step {step}: {a} and {b} closer than {need}: {d}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn sibling_angles_survive_addition_and_removal() {
        let mut nodes = tree(3, 0, 0);
        let mut slots = Default::default();
        sync_slots(&nodes, &mut slots);
        let a = place_sticky(&nodes, &slots);
        nodes.push(node("late", Some(0), Kind::Session));
        sync_slots(&nodes, &mut slots);
        let b = place_sticky(&nodes, &slots);
        for i in 1..4 {
            assert_eq!(
                a.centres[i][1].atan2(a.centres[i][0]),
                b.centres[i][1].atan2(b.centres[i][0])
            );
        }
        nodes.remove(2);
        sync_slots(&nodes, &mut slots);
        let c = place_sticky(&nodes, &slots);
        assert_eq!(
            b.centres[3][1].atan2(b.centres[3][0]),
            c.centres[2][1].atan2(c.centres[2][0])
        );
    }
    #[test]
    fn layout_is_deterministic_and_keeps_the_prototype_radii() {
        assert_eq!(place(&tree(3, 4, 2)), place(&tree(3, 4, 2)));
        assert_eq!(
            [
                Kind::Orchestrator.radius(),
                Kind::Session.radius(),
                Kind::Task.radius()
            ],
            [44.0, 19.0, 18.0]
        );
        assert_eq!(place(&[]), Layout::default());
        let one = place(&[node("orchestrator", None, Kind::Orchestrator)]);
        assert_eq!(one.centres, vec![[0.0, 0.0]]);
        assert_eq!(one.size(), [268.0, 268.0]);
    }
    #[test]
    fn no_two_bubbles_overlap_and_children_stay_near_their_parent_area() {
        for (p, s, t) in [(1, 1, 0), (5, 10, 0), (5, 10, 4), (2, 30, 3)] {
            let nodes = tree(p, s, t);
            let layout = place(&nodes);
            for a in 0..nodes.len() {
                for b in a + 1..nodes.len() {
                    assert!(
                        !overlaps(&layout, &nodes, a, b),
                        "{} overlaps {} in {p}/{s}/{t}",
                        nodes[a].id,
                        nodes[b].id
                    );
                }
            }
            let [w, h] = layout.size();
            assert!(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0);
            for c in &layout.centres {
                assert!(
                    c[0] >= layout.min[0]
                        && c[0] <= layout.max[0]
                        && c[1] >= layout.min[1]
                        && c[1] <= layout.max[1]
                );
            }
        }
    }
    #[test]
    fn edges_never_cross_or_pass_through_unrelated_bubbles() {
        for (p, s, t) in [(4, 1, 2), (5, 10, 4), (2, 30, 3)] {
            let nodes = tree(p, s, t);
            let layout = place(&nodes);
            let cross = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
                (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
            };
            for i in 1..nodes.len() {
                let parent = nodes[i].parent.unwrap();
                let (a, b) = (layout.centres[parent], layout.centres[i]);
                for (j, node) in nodes.iter().enumerate().take(i).skip(1) {
                    let other = node.parent.unwrap();
                    if parent == other || parent == j || other == i {
                        continue;
                    }
                    let (c, d) = (layout.centres[other], layout.centres[j]);
                    assert!(
                        !(cross(a, b, c) * cross(a, b, d) < 0.0
                            && cross(c, d, a) * cross(c, d, b) < 0.0)
                    );
                }
                for (j, c) in layout.centres.iter().enumerate() {
                    if j == i || j == parent {
                        continue;
                    }
                    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                    let u = (((c[0] - a[0]) * dx + (c[1] - a[1]) * dy) / (dx * dx + dy * dy))
                        .clamp(0.0, 1.0);
                    assert!(
                        (c[0] - a[0] - u * dx).hypot(c[1] - a[1] - u * dy)
                            >= nodes[j].kind.radius(),
                        "edge {parent}->{i} hits {j}"
                    );
                }
            }
        }
    }
    #[test]
    fn a_new_node_does_not_rearrange_unrelated_branches_beyond_their_own_parent() {
        // Stable ids: the same sibling set gives the same relative placement.
        let a = tree(2, 3, 0);
        let la = place(&a);
        let mut b = a.clone();
        b.push(node("late", Some(1), Kind::Session));
        let lb = place(&b);
        let rel = |l: &Layout, i: usize, j: usize| {
            [
                l.centres[i][0] - l.centres[j][0],
                l.centres[i][1] - l.centres[j][1],
            ]
        };
        // Project 2 and its sessions keep their positions relative to project 2.
        let p2 = 2;
        for (i, node) in a.iter().enumerate() {
            if node.parent == Some(p2) {
                let (before, after) = (rel(&la, i, p2), rel(&lb, i, p2));
                for axis in 0..2 {
                    // World translations round before the relative coordinates subtract them again.
                    let scale = la.centres[i][axis]
                        .abs()
                        .max(la.centres[p2][axis].abs())
                        .max(lb.centres[i][axis].abs())
                        .max(lb.centres[p2][axis].abs())
                        .max(1.0);
                    assert!(
                        (before[axis] - after[axis]).abs() <= 8.0 * f32::EPSILON * scale,
                        "{} axis {axis}: {before:?} != {after:?}",
                        node.id
                    );
                }
            }
        }
    }
    #[test]
    fn labels_never_cover_bubbles_or_each_other_in_crowded_graphs() {
        for (p, s, t) in [(1, 1, 0), (3, 4, 2), (5, 10, 0), (5, 10, 4), (2, 30, 3)] {
            let nodes = tree(p, s, t);
            let layout = place(&nodes);
            let widths: Vec<f32> = nodes
                .iter()
                .map(|n| label_width(&format!("{} long session name", n.id)))
                .collect();
            let labels = place_labels(&nodes, &layout.centres, &widths);
            assert!(labels[0].is_none(), "the root label sits inside its bubble");
            let (min, max) = frame(&nodes, &layout.centres, &labels);
            for i in 1..nodes.len() {
                let a = labels[i].expect("label").rect();
                for (j, c) in layout.centres.iter().enumerate() {
                    assert!(
                        !rect_hits_circle(a, *c, nodes[j].kind.radius()),
                        "label {} covers bubble {} in {p}/{s}/{t}",
                        nodes[i].id,
                        nodes[j].id
                    );
                }
                for b in labels.iter().skip(i + 1).flatten() {
                    assert!(
                        rect_overlap(a, b.rect()) < 1.0,
                        "labels overlap in {p}/{s}/{t}"
                    );
                }
                assert!(a[0] >= min[0] && a[1] >= min[1] && a[2] <= max[0] && a[3] <= max[1]);
            }
        }
        let (n, w) = (tree(3, 4, 2), vec![60.0; 40]);
        assert_eq!(
            place_labels(&n, &place(&n).centres, &w),
            place_labels(&n, &place(&n).centres, &w)
        );
        assert_eq!(label_width("abc"), 7.6 * 3.0 + 8.0);
        assert_eq!(label_width(&"髟ｷ".repeat(40)), LABEL_MAX);
    }
}
