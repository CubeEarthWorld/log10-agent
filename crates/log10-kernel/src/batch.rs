//! Splits one response's calls into concurrent groups by their declared touches (§3.3).

use crate::key::{canonical_target, under};
use log10_proto::{Class, Target, Touch};
use std::ops::Range;

/// Two touches clash when their targets overlap (equal, or one below the other) and either one
/// changes or commits. Reads of the same target never clash.
fn clash(a: &Touch, b: &Touch) -> bool {
    (a.class > Class::Read || b.class > Class::Read)
        && (under(&a.target.0, &b.target.0) || under(&b.target.0, &a.target.0))
}

/// Consecutive groups in call order: a call joins the open group unless one of its touches
/// clashes with a touch already in it. `touches[i]` are call i's touches; plan compares their
/// canonical names itself (`key::canonical_target`), so `cell:./a.rs` and `cell:a.rs` (and, on
/// Windows, `cell:A.rs`) are one target whatever the caller passed.
pub fn plan(touches: &[Vec<Touch>]) -> Vec<Range<usize>> {
    if touches.len() <= 1 {
        return if touches.is_empty() {
            Vec::new()
        } else {
            std::iter::once(0..1).collect()
        };
    }
    let touches: Vec<Vec<Touch>> = touches
        .iter()
        .map(|c| {
            c.iter()
                .map(|t| Touch {
                    target: Target(
                        canonical_target(&t.target.0).unwrap_or_else(|| t.target.0.clone()),
                    ),
                    class: t.class,
                })
                .collect()
        })
        .collect();
    let mut out = Vec::new();
    let mut start = 0;
    let mut open_has_write = false;
    for (i, t) in touches.iter().enumerate() {
        let t_has_write = t.iter().any(|n| n.class > Class::Read);
        let clashes = (open_has_write || t_has_write) && {
            let open = touches.get(start..i).unwrap_or_default();
            open.iter().flatten().any(|o| t.iter().any(|n| clash(o, n)))
        };
        if clashes {
            out.push(start..i);
            start = i;
            open_has_write = t_has_write;
        } else {
            open_has_write |= t_has_write;
        }
    }
    if start < touches.len() {
        out.push(start..touches.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::Target;
    use proptest::prelude::*;

    fn t(target: &str, class: Class) -> Touch {
        Touch {
            target: Target(target.into()),
            class,
        }
    }

    fn arb_touch() -> impl Strategy<Value = Touch> {
        let target = prop_oneof![
            Just("cell:"),
            Just("cell:a.rs"),
            Just("cell:b.rs"),
            Just("cell:src"),
            Just("cell:src/c.rs"),
            Just("net:a.org"),
        ];
        let class = prop_oneof![Just(Class::Read), Just(Class::Change), Just(Class::Commit)];
        (target, class).prop_map(|(g, c)| t(g, c))
    }

    proptest! {
        /// An order-keeping partition; no group holds two clashing calls, so no group holds two
        /// changes of one target; and each group is maximal.
        #[test]
        fn groups_partition_in_order_without_clashes(calls in prop::collection::vec(prop::collection::vec(arb_touch(), 0..3), 0..20)) {
            let groups = plan(&calls);
            let mut next = 0;
            for g in &groups {
                prop_assert_eq!(g.start, next);
                prop_assert!(g.end > g.start);
                let members = &calls[g.clone()];
                for (i, a) in members.iter().enumerate() {
                    for b in &members[i + 1..] {
                        prop_assert!(!a.iter().any(|x| b.iter().any(|y| clash(x, y))));
                    }
                }
                if g.end < calls.len() {
                    let first = &calls[g.end];
                    prop_assert!(members.iter().flatten().any(|o| first.iter().any(|n| clash(o, n))));
                }
                next = g.end;
            }
            prop_assert_eq!(next, calls.len());
        }
    }

    #[test]
    fn writes_to_different_files_share_a_group() {
        use Class::*;
        let calls = vec![
            vec![t("cell:a.rs", Change)],
            vec![t("cell:b.rs", Change)],
            vec![t("cell:a.rs", Read), t("net:a.org", Read)],
            vec![t("cell:src/c.rs", Change)],
            vec![t("cell:src", Commit)],
            vec![t("svc:mcp/x", Commit)],
            vec![t("svc:mcp/x", Commit)],
            vec![],
            vec![t("cell:", Commit)],
            vec![t("cell:a.rs", Read)],
        ];
        assert_eq!(plan(&calls), vec![0..2, 2..4, 4..6, 6..9, 9..10]);
        let same = vec![
            vec![t("cell:./src//a.rs", Change)],
            vec![t("CELL:src\\a.rs", Change)],
        ];
        assert_eq!(plan(&same), vec![0..1, 1..2]);
        assert!(plan(&[]).is_empty());
    }
}
