//! Taint of a lineage: a monotone fold over its log (§3.3).

use crate::entry::{Admin, Entry, Source};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Taint {
    /// Private data has entered the context (set by the Host via `Admin::Taint`).
    pub private: bool,
    /// Content from outside the user's control has entered the context.
    pub external: bool,
}

impl Taint {
    pub fn join(self, o: Taint) -> Taint {
        Taint {
            private: self.private || o.private,
            external: self.external || o.external,
        }
    }
}

/// Host obligation: a Result is never marked external by the kernel. After an allowed Net read or
/// Connector read, the Host appends `Admin::Taint{external}` before the Result is committed, so the
/// content never reaches the model while the lineage still looks clean.
pub fn taint(entries: &[Entry]) -> Taint {
    entries.iter().fold(Taint::default(), |t, e| match e {
        Entry::Observation {
            source: Source::External,
            ..
        } => t.join(Taint {
            private: false,
            external: true,
        }),
        Entry::Admin(Admin::Taint(x)) => t.join(*x),
        _ => t,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    pub fn arb_taint() -> impl Strategy<Value = Taint> {
        (any::<bool>(), any::<bool>()).prop_map(|(private, external)| Taint { private, external })
    }

    fn arb_entry() -> impl Strategy<Value = Entry> {
        prop_oneof![
            Just(Entry::User { text: "u".into() }),
            Just(Entry::Observation {
                source: Source::External,
                text: "x".into()
            }),
            Just(Entry::Observation {
                source: Source::Child,
                text: "c".into()
            }),
            arb_taint().prop_map(|t| Entry::Admin(Admin::Taint(t))),
        ]
    }

    #[test]
    fn external_read_is_tainted_once_the_host_records_it() {
        use crate::entry::{Blob, Call, Outcome, Usage};
        let call = Entry::Assistant {
            text: String::new(),
            reasoning: vec![],
            calls: vec![Call {
                id: "c1".into(),
                name: "fetch".into(),
                input: serde_json::json!({}),
            }],
            usage: Usage::default(),
            model: "m".into(),
        };
        let result = Entry::Result {
            call: "c1".into(),
            status: Outcome::Ok,
            body: Blob::of(b"page"),
            display: None,
        };
        let external = Taint {
            private: false,
            external: true,
        };
        assert_eq!(taint(&[call.clone(), result.clone()]), Taint::default());
        let recorded = [call, Entry::Admin(Admin::Taint(external)), result];
        assert_eq!(taint(&recorded), external);
    }

    proptest! {
        #[test]
        fn appending_never_clears_a_bit(log in prop::collection::vec(arb_entry(), 0..20), e in arb_entry()) {
            let before = taint(&log);
            let mut longer = log.clone();
            longer.push(e);
            let after = taint(&longer);
            prop_assert_eq!(before.join(after), after);
        }
    }
}
