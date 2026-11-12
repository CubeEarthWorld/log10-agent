//! Effects that cross the boundary and the single decision function (§3.3).

use crate::taint::Taint;
use log10_proto::{EffectKey, Mode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    Read,
    Reversible,
    /// Also what the Host uses for an undeclared connector operation.
    Irreversible,
    Communicates,
}

/// Built by the Host. `listed` and `within` are facts the Host derives from the mandate;
/// they are not part of the key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Net {
        host: String,
        send: bool,
        listed: bool,
    },
    ProtectedWrite {
        path: String,
    },
    Escalate {
        command: String,
    },
    Spawn {
        /// `Mandate::digest` of the requested child mandate: a grant or rule covers exactly that mandate.
        mandate: String,
        within: bool,
    },
    Connector {
        name: String,
        class: Class,
    },
    Config {
        key: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Net,
    ProtectedWrite,
    Escalate,
    Spawn,
    Connector,
    Config,
}

impl Kind {
    /// The kind as the leader reads it: a fixed word, never text an agent wrote.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Net => "net",
            Kind::ProtectedWrite => "protected_write",
            Kind::Escalate => "escalate",
            Kind::Spawn => "spawn",
            Kind::Connector => "connector",
            Kind::Config => "config",
        }
    }
}

impl Effect {
    pub fn kind(&self) -> Kind {
        match self {
            Effect::Net { .. } => Kind::Net,
            Effect::ProtectedWrite { .. } => Kind::ProtectedWrite,
            Effect::Escalate { .. } => Kind::Escalate,
            Effect::Spawn { .. } => Kind::Spawn,
            Effect::Connector { .. } => Kind::Connector,
            Effect::Config { .. } => Kind::Config,
        }
    }

    /// Stable across builds: hand-written, length-prefixed bytes, not Debug or serde output.
    /// Hosts are lowercased without a trailing dot; paths use `/` and lose `.` segments (symlinks are not resolved).
    pub fn key(&self) -> EffectKey {
        let s = match self {
            Effect::Net { host, send, .. } => {
                let host = host.to_lowercase();
                let host = host.trim_end_matches('.');
                format!("net:{}:{host}:{send}", host.len())
            }
            Effect::ProtectedWrite { path } => {
                let path = path.replace('\\', "/");
                let lead = if path.starts_with('/') { "/" } else { "" };
                let rest: Vec<&str> = path
                    .split('/')
                    .filter(|s| !s.is_empty() && *s != ".")
                    .collect();
                let path = format!("{lead}{}", rest.join("/"));
                format!("write:{}:{path}", path.len())
            }
            Effect::Escalate { command } => format!("escalate:{}:{command}", command.len()),
            Effect::Spawn { mandate, .. } => format!("spawn:{}:{mandate}", mandate.len()),
            Effect::Connector { name, class } => {
                let c = match class {
                    Class::Read => "read",
                    Class::Reversible => "reversible",
                    Class::Irreversible => "irreversible",
                    Class::Communicates => "communicates",
                };
                format!("connector:{}:{name}:{c}", name.len())
            }
            Effect::Config { key } => format!("config:{}:{key}", key.len()),
        };
        EffectKey(blake3::hash(s.as_bytes()).to_hex().to_string())
    }

    /// Escalate and Config are human-only: no rule or mode can make them Allow.
    pub fn human_only(&self) -> bool {
        matches!(self, Effect::Escalate { .. } | Effect::Config { .. })
    }
}

/// Ordered by strictness; `max` is the join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Human,
    /// Project files and built-in defaults: they can only tighten.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Key(EffectKey),
    Kind(Kind),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rule {
    pub origin: Origin,
    pub target: Target,
    pub decision: Decision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub mode: Mode,
    pub rules: Vec<Rule>,
}

/// 0 = loosest. Every mode-table cell is monotone in this order (mandate::le relies on it).
pub fn strictness(m: Mode) -> u8 {
    match m {
        Mode::FullAccess => 0,
        Mode::Auto => 1,
        Mode::ReadOnly => 2,
    }
}

fn mode_default(mode: Mode, e: &Effect) -> Decision {
    use Decision::{Allow, Ask, Deny};
    let writes = match mode {
        Mode::FullAccess => Allow,
        Mode::Auto => Ask,
        Mode::ReadOnly => Deny,
    };
    match e {
        Effect::Net { .. } if mode == Mode::FullAccess => Allow,
        Effect::Net {
            send: false,
            listed: true,
            ..
        } => Allow,
        Effect::Net { .. } => Ask,
        Effect::ProtectedWrite { .. } => writes,
        Effect::Escalate { .. } => writes.max(Ask),
        Effect::Spawn { within: true, .. } => Allow,
        Effect::Spawn { within: false, .. } => Ask,
        Effect::Connector {
            class: Class::Read, ..
        } => Allow,
        Effect::Connector { .. } => writes,
        Effect::Config { .. } => Ask,
    }
}

/// Total. Human rules replace the mode default (joined among themselves); other rules only join.
/// Then the taint floors and the human-only cap apply; every step is monotone in Deny > Ask > Allow.
pub fn decide(e: &Effect, p: &Policy, t: Taint) -> Decision {
    let key = e.key();
    let matching = p.rules.iter().filter(|r| match &r.target {
        Target::Key(k) => *k == key,
        Target::Kind(k) => *k == e.kind(),
    });
    let human = matching
        .clone()
        .filter(|r| r.origin == Origin::Human)
        .map(|r| r.decision)
        .max();
    let other = matching
        .filter(|r| r.origin != Origin::Human)
        .map(|r| r.decision)
        .max();
    let mut d = human
        .unwrap_or_else(|| mode_default(p.mode, e))
        .max(other.unwrap_or(Decision::Allow));
    let tainted = match e {
        Effect::Net { listed, .. } => t.private && !listed,
        Effect::Connector {
            class: Class::Irreversible | Class::Communicates,
            ..
        } => t.external,
        _ => false,
    };
    if tainted || e.human_only() {
        d = d.max(Decision::Ask);
    }
    d
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::taint::tests::arb_taint;
    use proptest::prelude::*;

    pub fn arb_mode() -> impl Strategy<Value = Mode> {
        prop_oneof![
            Just(Mode::ReadOnly),
            Just(Mode::Auto),
            Just(Mode::FullAccess)
        ]
    }

    fn arb_decision() -> impl Strategy<Value = Decision> {
        prop_oneof![
            Just(Decision::Allow),
            Just(Decision::Ask),
            Just(Decision::Deny)
        ]
    }

    pub fn arb_effect() -> impl Strategy<Value = Effect> {
        let host = prop_oneof![Just("a.org".to_owned()), Just("b.org".to_owned())];
        let class = prop_oneof![
            Just(Class::Read),
            Just(Class::Reversible),
            Just(Class::Irreversible),
            Just(Class::Communicates)
        ];
        prop_oneof![
            (host, any::<bool>(), any::<bool>()).prop_map(|(host, send, listed)| Effect::Net {
                host,
                send,
                listed
            }),
            Just(Effect::ProtectedWrite {
                path: ".git/hooks/pre-commit".into()
            }),
            Just(Effect::Escalate {
                command: "make".into()
            }),
            ("[a-f0-9]{0,3}", any::<bool>())
                .prop_map(|(mandate, within)| Effect::Spawn { mandate, within }),
            class.prop_map(|class| Effect::Connector {
                name: "mail".into(),
                class
            }),
            Just(Effect::Config { key: "mode".into() }),
        ]
    }

    pub fn arb_rule(origin: impl Strategy<Value = Origin>) -> impl Strategy<Value = Rule> {
        let kind = prop_oneof![
            Just(Kind::Net),
            Just(Kind::ProtectedWrite),
            Just(Kind::Escalate),
            Just(Kind::Spawn),
            Just(Kind::Connector),
            Just(Kind::Config)
        ];
        let target = prop_oneof![
            kind.prop_map(Target::Kind),
            arb_effect().prop_map(|e| Target::Key(e.key()))
        ];
        (origin, target, arb_decision()).prop_map(|(origin, target, decision)| Rule {
            origin,
            target,
            decision,
        })
    }

    pub fn arb_origin() -> impl Strategy<Value = Origin> {
        prop_oneof![Just(Origin::Human), Just(Origin::Other)]
    }

    pub fn arb_policy() -> impl Strategy<Value = Policy> {
        (
            arb_mode(),
            prop::collection::vec(arb_rule(arb_origin()), 0..6),
        )
            .prop_map(|(mode, rules)| Policy { mode, rules })
    }

    proptest! {
        #[test]
        fn non_human_rule_never_loosens(
            e in arb_effect(), p in arb_policy(), t in arb_taint(),
            r in arb_rule(Just(Origin::Other)),
        ) {
            let mut q = p.clone();
            q.rules.push(r);
            prop_assert!(decide(&e, &q, t) >= decide(&e, &p, t));
        }

        #[test]
        fn human_only_is_never_allowed(e in arb_effect(), p in arb_policy(), t in arb_taint()) {
            prop_assert!(!e.human_only() || decide(&e, &p, t) != Decision::Allow);
        }

        #[test]
        fn taint_never_loosens(e in arb_effect(), p in arb_policy(), a in arb_taint(), b in arb_taint()) {
            prop_assert!(decide(&e, &p, a.join(b)) >= decide(&e, &p, a));
        }
    }

    /// Free-form fields over an already-normal alphabet (includes the `:` separator).
    fn arb_free_effect() -> impl Strategy<Value = Effect> {
        let s = || "[a-c:]{0,4}";
        prop_oneof![
            (s(), any::<bool>(), any::<bool>()).prop_map(|(host, send, listed)| Effect::Net {
                host,
                send,
                listed
            }),
            s().prop_map(|path| Effect::ProtectedWrite { path }),
            s().prop_map(|command| Effect::Escalate { command }),
            (s(), any::<bool>()).prop_map(|(mandate, within)| Effect::Spawn { mandate, within }),
            (
                s(),
                prop_oneof![Just(Class::Read), Just(Class::Irreversible)]
            )
                .prop_map(|(name, class)| Effect::Connector { name, class }),
            s().prop_map(|key| Effect::Config { key }),
        ]
    }

    /// The same effect without the derived flags that are not part of the key.
    fn identity(e: &Effect) -> Effect {
        match e.clone() {
            Effect::Net { host, send, .. } => Effect::Net {
                host,
                send,
                listed: false,
            },
            Effect::Spawn { mandate, .. } => Effect::Spawn {
                mandate,
                within: false,
            },
            e => e,
        }
    }

    proptest! {
        #[test]
        fn keys_collide_only_for_the_same_identity(a in arb_free_effect(), b in arb_free_effect()) {
            prop_assert_eq!(a.key() == b.key(), identity(&a) == identity(&b));
        }
    }

    #[test]
    fn spawn_grant_and_rules_cover_only_their_mandate() {
        let spawn = |m: &str, within| Effect::Spawn {
            mandate: m.into(),
            within,
        };
        let auto = Policy {
            mode: Mode::Auto,
            rules: vec![],
        };
        let g = crate::grant::authorize(&spawn("aa", true), &auto, Taint::default()).unwrap();
        assert_eq!(g.redeem(&spawn("bb", false)), Err(crate::grant::Mismatch));
        assert_eq!(spawn("aa", true).key(), spawn("aa", false).key());
        let always = Policy {
            mode: Mode::Auto,
            rules: vec![Rule {
                origin: Origin::Human,
                target: Target::Key(spawn("aa", false).key()),
                decision: Decision::Allow,
            }],
        };
        assert_eq!(
            decide(&spawn("aa", false), &always, Taint::default()),
            Decision::Allow
        );
        assert_eq!(
            decide(&spawn("bb", false), &always, Taint::default()),
            Decision::Ask
        );
    }

    #[test]
    fn keys_are_normalised() {
        let net = |h: &str| Effect::Net {
            host: h.into(),
            send: false,
            listed: false,
        };
        let deny = Policy {
            mode: Mode::FullAccess,
            rules: vec![Rule {
                origin: Origin::Human,
                target: Target::Key(net("evil.org").key()),
                decision: Decision::Deny,
            }],
        };
        assert_eq!(
            decide(&net("EVIL.org."), &deny, Taint::default()),
            Decision::Deny
        );
        assert_ne!(net("evil.org").key(), net("evil.com").key());
        let w = |p: &str| Effect::ProtectedWrite { path: p.into() }.key();
        assert_eq!(w(".git\\hooks\\./pre-commit"), w(".git/hooks/pre-commit"));
        assert_eq!(w("./.git/./hooks/pre-commit"), w(".git/hooks/pre-commit"));
        assert_ne!(w("/a/b"), w("a/b"));
    }

    #[test]
    fn mode_table_spot_checks() {
        let p = Policy {
            mode: Mode::Auto,
            rules: vec![],
        };
        let clean = Taint::default();
        let read = |listed| Effect::Net {
            host: "a.org".into(),
            send: false,
            listed,
        };
        assert_eq!(decide(&read(true), &p, clean), Decision::Allow);
        assert_eq!(decide(&read(false), &p, clean), Decision::Ask);
        let private = Taint {
            private: true,
            external: false,
        };
        let full = Policy {
            mode: Mode::FullAccess,
            rules: vec![],
        };
        assert_eq!(decide(&read(false), &full, clean), Decision::Allow);
        assert_eq!(decide(&read(false), &full, private), Decision::Ask);
        let send = Effect::Connector {
            name: "mail".into(),
            class: Class::Communicates,
        };
        let allow = Rule {
            origin: Origin::Human,
            target: Target::Key(send.key()),
            decision: Decision::Allow,
        };
        let relaxed = Policy {
            mode: Mode::Auto,
            rules: vec![allow],
        };
        assert_eq!(decide(&send, &relaxed, clean), Decision::Allow);
        assert_eq!(
            decide(
                &send,
                &relaxed,
                Taint {
                    private: false,
                    external: true
                }
            ),
            Decision::Ask
        );
    }
}
