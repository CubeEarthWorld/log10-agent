//! The labels of a context: a monotone fold over its log (§3.3). They are fields of Said and
//! Result, so nothing has to be appended in a separate step before a result is committed.

use log10_proto::{Entry, Labels};

pub fn labels(entries: &[Entry]) -> Labels {
    let mut acc = Labels::default();
    for e in entries {
        if let Entry::Said { labels, .. } | Entry::Result { labels, .. } = e {
            for l in &labels.0 {
                if !acc.0.contains(l) {
                    acc.0.insert(l.clone());
                }
            }
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decide::tests::arb_labels;
    use log10_proto::{Blob, CallId, Outcome, Part, Speaker};
    use proptest::prelude::*;

    fn arb_entry() -> impl Strategy<Value = Entry> {
        prop_oneof![
            arb_labels().prop_map(|labels| Entry::Said {
                speaker: Speaker::System { from: "x".into() },
                parts: vec![Part::Text("t".into())],
                labels,
            }),
            arb_labels().prop_map(|labels| Entry::Result {
                call: CallId("c".into()),
                status: Outcome::Ok,
                body: Blob([0; 32]),
                display: None,
                labels,
                rules: vec![],
            }),
            Just(Entry::Fold {
                summary: "s".into()
            }),
        ]
    }

    proptest! {
        /// Lean 7: labels only grow, compaction included.
        #[test]
        fn appending_never_removes_a_label(log in prop::collection::vec(arb_entry(), 0..20), e in arb_entry()) {
            let before = labels(&log);
            let mut longer = log.clone();
            longer.push(e);
            prop_assert!(before.is_subset(&labels(&longer)));
        }
    }
}
