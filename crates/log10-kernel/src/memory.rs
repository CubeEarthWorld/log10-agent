//! The labels of long-term memory traces (extensions §6.2, design §3.10). Model and frozen
//! statements: `spec/why3/model/memory.mlw`, `statements_memory.mlw`.
//!
//! A trace's row holds its labels and whether it also carries the strictest labels. A trace
//! with no row in the label table reads as [`Row::MISSING`] (a crash between the memory's
//! write and the table's falls to the safe side). The strictest labels are computed when a
//! result is made, from the rules then; a row never stores them as a list.

use crate::decide::Rules;
use log10_proto::{EXTERNAL, Label, Labels, PRIVATE, Rule};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A trace's labels as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// Carries the strictest labels too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    #[serde(default, skip_serializing_if = "Labels::is_empty")]
    pub labels: Labels,
}

impl Row {
    /// A trace with no row.
    pub const MISSING: Row = Row {
        strict: true,
        labels: Labels(BTreeSet::new()),
    };
}

/// Every label the rules, the mandate's rules (`mandate`) and the restricted table name, with
/// `private` and `external`.
fn named(rules: &Rules, mandate: &[Rule]) -> BTreeSet<Label> {
    let mut out: BTreeSet<Label> = [PRIVATE, EXTERNAL]
        .iter()
        .map(|l| Label((*l).to_owned()))
        .collect();
    out.extend(rules.restricted.iter().map(|r| r.label.clone()));
    let lists: [&[Rule]; 7] = [
        &rules.developer,
        &rules.operator,
        rules.answers(),
        &rules.project,
        &rules.votes,
        &rules.labels,
        mandate,
    ];
    for r in lists.into_iter().flatten() {
        out.extend(r.labels.0.iter().cloned());
    }
    out
}

/// A label no rule names: no allow rule's labels can hold a context that has it.
fn fresh(named: &BTreeSet<Label>) -> Label {
    let mut n = "memory-unlabelled".to_owned();
    while named.contains(&Label(n.clone())) {
        n.push('\'');
    }
    Label(n)
}

/// The strictest labels under these rules (statement `strictest_is_strictest`): no labels give
/// a tighter decision. Every tightening rule applies, every restricted label is present, and
/// no allow rule applies.
pub fn strictest(rules: &Rules, mandate: &[Rule]) -> Labels {
    let mut all = named(rules, mandate);
    let f = fresh(&all);
    all.insert(f);
    Labels(all)
}

/// The labels a result made from these traces carries (a recall, a dream cluster): every
/// row's, and `strictest` when a row is strict.
pub fn carried<'a>(rows: impl IntoIterator<Item = &'a Row>, strictest: &Labels) -> Labels {
    let mut out = Labels::default();
    let mut strict = false;
    for r in rows {
        out.0.extend(r.labels.0.iter().cloned());
        strict |= r.strict;
    }
    if strict {
        out.0.extend(strictest.0.iter().cloned());
    }
    out
}

/// The row of a trace made from these traces (a dream gist).
pub fn merge<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Row {
    let mut out = Row {
        strict: false,
        labels: Labels::default(),
    };
    for r in rows {
        out.labels.0.extend(r.labels.0.iter().cloned());
        out.strict |= r.strict;
    }
    out
}

/// The row after a save under the context labels `ctx`. `prev`: `None` when the save made a
/// new trace; `Some(row)` when the same text was there (joined, never lowered).
pub fn save_row(prev: Option<&Row>, ctx: &Labels) -> Row {
    match prev {
        None => Row {
            strict: false,
            labels: ctx.clone(),
        },
        Some(r) => Row {
            strict: r.strict,
            labels: r.labels.join(ctx),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decide::decide_decision;
    use crate::decide::tests::{arb_labels, arb_mode, arb_rules, arb_subject, rule};
    use crate::mandate::tests::mandate;
    use log10_proto::{Class, Pattern, Permit};
    use proptest::prelude::*;

    fn row(strict: bool, l: &[&str]) -> Row {
        Row {
            strict,
            labels: Labels::of(l),
        }
    }

    #[test]
    fn a_missing_row_carries_the_strictest_and_merges_keep_every_label() {
        let top = Labels::of(&["private", "external", "memory-unlabelled"]);
        let a = row(false, &["x"]);
        assert_eq!(carried([&a], &top), Labels::of(&["x"]));
        assert_eq!(carried([&Row::MISSING], &top), top);
        assert_eq!(
            carried([&a, &Row::MISSING], &top),
            top.join(&Labels::of(&["x"]))
        );
        let m = merge([&a, &Row::MISSING]);
        assert_eq!(m, row(true, &["x"]));
        assert_eq!(carried([&m], &top), carried([&a, &Row::MISSING], &top));
        let ctx = Labels::of(&["external"]);
        assert_eq!(save_row(None, &ctx), row(false, &["external"]));
        assert_eq!(
            save_row(Some(&Row::MISSING), &ctx),
            row(true, &["external"])
        );
        assert_eq!(save_row(Some(&a), &ctx), row(false, &["x", "external"]));
        // Stored as JSON; a plain row stays small.
        assert_eq!(serde_json::to_string(&a).unwrap(), r#"{"labels":["x"]}"#);
    }

    #[test]
    fn the_fresh_label_avoids_every_named_one() {
        let mut rules = Rules::default();
        let mut r = rule(Pattern::Any, Pattern::Any, Class::Commit, Permit::Allow);
        r.labels = Labels::of(&["memory-unlabelled"]);
        rules.operator.push(r);
        let s = strictest(&rules, &mandate(log10_proto::Mode::Normal).rules);
        assert!(s.0.contains(&Label("memory-unlabelled'".into())));
    }

    proptest! {
        /// `strictest_is_strictest` (statements_memory.mlw), checked on the Rust `decide`,
        /// with a label no rule names among the context's.
        #[test]
        fn no_labels_decide_tighter_than_the_strictest(
            s in arb_subject(), rules in arb_rules(), ls in arb_labels(), odd in any::<bool>(), md in arb_mode()
        ) {
            let m = mandate(md);
            let ls = if odd { ls.join(&Labels::of(&["unnamed"])) } else { ls };
            let top = strictest(&rules, &m.rules);
            prop_assert!(decide_decision(&s, &rules, &ls, &m) <= decide_decision(&s, &rules, &top, &m));
        }
    }
}
