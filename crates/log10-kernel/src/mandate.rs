//! Mandates: view, policy and budget; a child's mandate is never more than its parent's (§3.9).

use crate::policy::{Decision, Origin, Policy, strictness};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Ordered by power: None < Ro < Rw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    None,
    Ro,
    Rw,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub workspace: Workspace,
    /// Net allowlist (hosts). The Host sets `Effect::Net::listed` from it.
    pub net: BTreeSet<String>,
    pub connectors: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub tokens: u64,
    pub agents: u32,
    pub concurrency: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mandate {
    pub view: View,
    pub policy: Policy,
    pub budget: Budget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exceeds;

/// `a` grants no more than `b`. Sound (not complete) for policies: a may be in a stricter mode,
/// add non-human rules, and drop human Allow rules; its human rules must be a subset of b's,
/// because adding any human rule can relax.
pub fn le(a: &Mandate, b: &Mandate) -> bool {
    let human = |p: &Policy| {
        p.rules
            .iter()
            .filter(|r| r.origin == Origin::Human)
            .cloned()
            .collect::<Vec<_>>()
    };
    let (ha, hb) = (human(&a.policy), human(&b.policy));
    let others_kept = b
        .policy
        .rules
        .iter()
        .filter(|r| r.origin != Origin::Human)
        .all(|r| a.policy.rules.contains(r));
    let view = a.view.workspace <= b.view.workspace
        && a.view.net.is_subset(&b.view.net)
        && a.view.connectors.is_subset(&b.view.connectors);
    let budget = a.budget.tokens <= b.budget.tokens
        && a.budget.agents <= b.budget.agents
        && a.budget.concurrency <= b.budget.concurrency;
    let policy = strictness(a.policy.mode) >= strictness(b.policy.mode)
        && others_kept
        && ha.iter().all(|r| hb.contains(r))
        && hb
            .iter()
            .all(|r| ha.contains(r) || r.decision == Decision::Allow);
    view && budget && policy
}

impl Mandate {
    /// blake3 (hex) of the canonical encoding. Every collection in a Mandate is ordered (struct
    /// fields, BTreeSet, Vec), so equal mandates have equal digests.
    pub fn digest(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        blake3::hash(&bytes).to_hex().to_string()
    }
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
    use crate::policy::decide;
    use crate::policy::tests::{arb_effect, arb_mode, arb_origin, arb_rule};
    use crate::taint::tests::arb_taint;
    use proptest::prelude::*;

    fn arb_set() -> impl Strategy<Value = BTreeSet<String>> {
        prop::collection::btree_set(
            prop_oneof![
                Just("a".to_owned()),
                Just("b".to_owned()),
                Just("c".to_owned())
            ],
            0..3,
        )
    }

    pub fn arb_mandate() -> impl Strategy<Value = Mandate> {
        let ws = prop_oneof![
            Just(Workspace::None),
            Just(Workspace::Ro),
            Just(Workspace::Rw)
        ];
        let rules = prop::collection::vec(arb_rule(arb_origin()), 0..3);
        (
            ws,
            arb_set(),
            arb_set(),
            arb_mode(),
            rules,
            0..4u64,
            0..4u32,
            0..4u32,
        )
            .prop_map(
                |(workspace, net, connectors, mode, rules, tokens, agents, concurrency)| Mandate {
                    view: View {
                        workspace,
                        net,
                        connectors,
                    },
                    policy: Policy { mode, rules },
                    budget: Budget {
                        tokens,
                        agents,
                        concurrency,
                    },
                },
            )
    }

    /// A mandate derived from `m` by random attenuating steps (so `le` holds often enough to test).
    fn arb_child(m: Mandate) -> impl Strategy<Value = Mandate> {
        (any::<[bool; 6]>(), arb_rule(Just(Origin::Other))).prop_map(move |(f, r)| {
            let mut c = m.clone();
            let [
                shrink_ws,
                drop_net,
                tighten_mode,
                add_rule,
                halve,
                drop_allow,
            ] = f;
            if shrink_ws {
                c.view.workspace = Workspace::None;
            }
            if drop_net {
                c.view.net.pop_first();
            }
            if tighten_mode {
                c.policy.mode = log10_proto::Mode::ReadOnly;
            }
            if add_rule {
                c.policy.rules.push(r);
            }
            if halve {
                c.budget.tokens /= 2;
            }
            if drop_allow {
                c.policy
                    .rules
                    .retain(|r| !(r.origin == Origin::Human && r.decision == Decision::Allow));
            }
            c
        })
    }

    /// Like `arb_child`, then maybe reorders the rules and adds a human rule (which `le` must judge).
    fn arb_variant(m: Mandate) -> impl Strategy<Value = Mandate> {
        (
            arb_child(m),
            any::<[bool; 2]>(),
            arb_rule(Just(Origin::Human)),
        )
            .prop_map(|(mut c, [reorder, add], h)| {
                if reorder {
                    c.policy.rules.reverse();
                }
                if add {
                    c.policy.rules.push(h);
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

        /// The implication is checked only where `le` holds; pairs are half random, half derived
        /// (shrunk, rules added, human rules added or reordered) so it holds often enough.
        #[test]
        fn le_implies_stricter_decisions(
            (a, b) in prop_oneof![
                (arb_mandate(), arb_mandate()),
                arb_mandate().prop_flat_map(|b| (arb_variant(b.clone()), Just(b))),
            ],
            e in arb_effect(), t in arb_taint(),
        ) {
            if le(&a, &b) {
                prop_assert!(decide(&e, &a.policy, t) >= decide(&e, &b.policy, t));
            }
        }
    }

    #[test]
    fn attenuate_rejects_more_budget_and_digest_ignores_nothing() {
        let p = Mandate {
            view: View {
                workspace: Workspace::Rw,
                net: BTreeSet::new(),
                connectors: BTreeSet::new(),
            },
            policy: Policy {
                mode: log10_proto::Mode::Auto,
                rules: vec![],
            },
            budget: Budget {
                tokens: 10,
                agents: 2,
                concurrency: 1,
            },
        };
        let mut more = p.clone();
        more.budget.tokens = 11;
        assert_eq!(attenuate(&p, more.clone()), Err(Exceeds));
        assert_ne!(more.digest(), p.digest());
        let mut less = p.clone();
        less.budget.tokens = 9;
        assert_eq!(attenuate(&p, less.clone()), Ok(less));
        assert_eq!(p.digest(), p.clone().digest());
    }
}
