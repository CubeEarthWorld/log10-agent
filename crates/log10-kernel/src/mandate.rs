//! Mandates: a child's is never more than its parent's (§3.3, Lean 5).

use crate::decide::strictness;
use crate::log::canonical;
pub use log10_proto::{Budget, Mandate, View, Workspace};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exceeds;

/// `a` grants no more than `b`: no more workspace, hides and protects at least as much, labels at
/// least as much, a mode at least as strict, every tightening rule of `b`, no more budget.
pub fn le(a: &Mandate, b: &Mandate) -> bool {
    let view = a.view.workspace <= b.view.workspace
        && b.view.hidden.is_subset(&a.view.hidden)
        && b.view.readonly.is_subset(&a.view.readonly)
        && b.view
            .labelled
            .iter()
            .all(|(p, l)| a.view.labelled.get(p).is_some_and(|m| l.is_subset(m)));
    let (x, y) = (&a.budget, &b.budget);
    let deadline = match (x.deadline_ms, y.deadline_ms) {
        (_, None) => true,
        (Some(c), Some(p)) => c <= p,
        (None, Some(_)) => false,
    };
    let budget = deadline
        && x.tokens <= y.tokens
        && x.cost_micros <= y.cost_micros
        && x.agents <= y.agents
        && x.concurrency <= y.concurrency
        && x.writers <= y.writers
        && x.questions <= y.questions;
    let policy =
        strictness(a.mode) >= strictness(b.mode) && b.rules.iter().all(|r| a.rules.contains(r));
    view && budget && policy
}

/// blake3 (hex) of the canonical encoding.
pub fn digest(m: &Mandate) -> String {
    let mut bytes = Vec::new();
    let ok = serde_json::to_value(m).is_ok_and(|v| canonical(&v, &mut bytes).is_ok());
    if !ok {
        bytes = format!("{m:?}").into_bytes();
    }
    blake3::hash(&bytes).to_hex().to_string()
}

pub fn attenuate(parent: &Mandate, requested: Mandate) -> Result<Mandate, Exceeds> {
    if le(&requested, parent) {
        Ok(requested)
    } else {
        Err(Exceeds)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::decide::decide;
    use crate::decide::tests::{arb_labels, arb_mode, arb_rule, arb_rules, arb_subject, stricter};
    use log10_proto::{Labels, Mode};
    use proptest::prelude::*;
    use std::collections::{BTreeMap, BTreeSet};

    pub fn mandate(mode: Mode) -> Mandate {
        Mandate {
            view: View {
                workspace: Workspace::Rw,
                hidden: BTreeSet::new(),
                readonly: BTreeSet::new(),
                labelled: BTreeMap::new(),
            },
            mode,
            rules: vec![],
            budget: Budget {
                tokens: 10,
                cost_micros: 10,
                deadline_ms: Some(10),
                agents: 2,
                concurrency: 1,
                writers: 1,
                questions: 1,
            },
        }
    }

    fn arb_set() -> impl Strategy<Value = BTreeSet<String>> {
        prop::collection::btree_set(
            prop_oneof![Just("a".to_owned()), Just("b".to_owned())],
            0..3,
        )
    }

    pub fn arb_mandate() -> impl Strategy<Value = Mandate> {
        let ws = prop_oneof![
            Just(Workspace::None),
            Just(Workspace::Ro),
            Just(Workspace::Rw)
        ];
        let labelled = prop::collection::btree_map(
            prop_oneof![Just("a".to_owned()), Just("b".to_owned())],
            arb_labels(),
            0..2,
        );
        (
            (ws, arb_set(), arb_set(), labelled),
            arb_mode(),
            prop::collection::vec(arb_rule(), 0..3),
            (
                0..4u64,
                0..4u32,
                0..4u32,
                prop::option::of(0..4u64),
                0..3u64,
            ),
        )
            .prop_map(
                |(
                    (workspace, hidden, readonly, labelled),
                    mode,
                    rules,
                    (tokens, agents, concurrency, deadline_ms, cost_micros),
                )| {
                    Mandate {
                        view: View {
                            workspace,
                            hidden,
                            readonly,
                            labelled,
                        },
                        mode,
                        rules,
                        budget: Budget {
                            tokens,
                            cost_micros,
                            deadline_ms,
                            agents,
                            concurrency,
                            writers: concurrency,
                            questions: agents,
                        },
                    }
                },
            )
    }

    /// A mandate derived from `m` by random attenuating steps (so `le` holds often enough to test).
    fn arb_child(m: Mandate) -> impl Strategy<Value = Mandate> {
        (any::<[bool; 6]>(), arb_rule(), arb_labels()).prop_map(move |(f, r, l)| {
            let mut c = m.clone();
            let [shrink, hide, strict, add, halve, label] = f;
            if shrink {
                c.view.workspace = Workspace::None;
            }
            if hide {
                c.view.hidden.insert("c".into());
            }
            if strict {
                c.mode = Mode::ReadOnly;
            }
            if add {
                c.rules.push(r);
            }
            if halve {
                c.budget.tokens /= 2;
                c.budget.cost_micros /= 2;
                c.budget.deadline_ms = Some(c.budget.deadline_ms.unwrap_or(3) / 2);
            }
            if label {
                let e = c.view.labelled.entry("a".into()).or_default();
                *e = e.join(&l);
            }
            c
        })
    }

    proptest! {
        #[test]
        fn le_is_reflexive(m in arb_mandate()) {
            prop_assert!(le(&m, &m));
        }

        #[test]
        fn le_is_transitive_on_chains(
            (a, b, c) in arb_mandate()
                .prop_flat_map(|c| (arb_child(c.clone()), Just(c)))
                .prop_flat_map(|(b, c)| (arb_child(b.clone()), Just(b), Just(c))),
        ) {
            prop_assert!(le(&a, &b) && le(&b, &c) && le(&a, &c));
        }

        #[test]
        fn le_is_transitive_random(a in arb_mandate(), b in arb_mandate(), c in arb_mandate()) {
            prop_assert!(!(le(&a, &b) && le(&b, &c)) || le(&a, &c));
        }

        #[test]
        fn attenuate_accepts_exactly_what_le_accepts(
            (p, r) in arb_mandate().prop_flat_map(|p| (prop_oneof![arb_child(p.clone()), arb_mandate()], Just(p))).prop_map(|(r, p)| (p, r)),
        ) {
            match attenuate(&p, r.clone()) {
                Ok(c) => prop_assert!(le(&r, &p) && c == r),
                Err(Exceeds) => prop_assert!(!le(&r, &p)),
            }
        }

        /// A child never decides more loosely than its parent.
        #[test]
        fn le_implies_stricter_verdicts(
            (a, b) in prop_oneof![
                (arb_mandate(), arb_mandate()),
                arb_mandate().prop_flat_map(|b| (arb_child(b.clone()), Just(b))),
            ],
            s in arb_subject(), rules in arb_rules(), l in arb_labels(),
        ) {
            if le(&a, &b) {
                prop_assert!(stricter(&decide(&s, &rules, &l, &a), &decide(&s, &rules, &l, &b)));
            }
        }
    }

    #[test]
    fn attenuate_rejects_more_and_digest_ignores_nothing() {
        let p = mandate(Mode::Normal);
        let mut more = p.clone();
        more.budget.tokens = 11;
        assert_eq!(attenuate(&p, more.clone()), Err(Exceeds));
        assert_ne!(digest(&more), digest(&p));
        let mut looser = p.clone();
        looser.mode = Mode::Full;
        assert_eq!(attenuate(&p, looser), Err(Exceeds));
        let mut shown = mandate(Mode::Normal);
        shown.view.hidden.insert(".env".into());
        assert_eq!(attenuate(&shown, p.clone()), Err(Exceeds));
        let mut unlabelled = p.clone();
        unlabelled
            .view
            .labelled
            .insert("x".into(), Labels::of(&["private"]));
        assert_eq!(attenuate(&unlabelled, p.clone()), Err(Exceeds));
        let mut less = p.clone();
        for later in [None, Some(11)] {
            let mut late = p.clone();
            late.budget.deadline_ms = later;
            assert_eq!(attenuate(&p, late), Err(Exceeds));
        }
        let mut costly = p.clone();
        costly.budget.cost_micros = 11;
        assert_eq!(attenuate(&p, costly), Err(Exceeds));
        less.budget.tokens = 9;
        less.budget.deadline_ms = Some(9);
        assert_eq!(attenuate(&p, less.clone()), Ok(less));
        assert_eq!(digest(&p), digest(&p.clone()));
    }
}
