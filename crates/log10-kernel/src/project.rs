//! Projection of a log into one model request (§3.3, §3.4 prefix rules). Pure.
//!
//! Except at a Summary, appending an entry only appends messages: nothing already projected is
//! rewritten. Bodies stay as blob references; the Host resolves them when encoding for a provider.

use crate::entry::{Blob, Call, Entry, Outcome, Source};
use serde_json::Value;
use std::collections::HashMap;

/// (tools + system) is fixed per Builder. The dynamic facts (`<env>`) are the log's first `User` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Cfg {
    pub system: String,
    pub tools: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Reasoning(Blob),
    Call(Call),
    Result {
        call: String,
        status: Outcome,
        body: Blob,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub system: String,
    pub tools: Vec<Value>,
    pub messages: Vec<Message>,
}

fn label(s: Source) -> &'static str {
    match s {
        Source::External => "external",
        Source::Child => "child",
        Source::Peer => "peer",
        Source::Host => "host",
    }
}

fn user(text: String) -> Message {
    Message {
        role: Role::User,
        parts: vec![Part::Text(text)],
    }
}

pub fn project(entries: &[Entry], cfg: &Cfg) -> Request {
    let start = entries
        .iter()
        .rposition(|e| matches!(e, Entry::Summary { .. }))
        .unwrap_or(0);
    let mut tail = entries.get(start..).unwrap_or_default();
    // The first entry (the Host's `<env>` User text) survives compaction as message 0.
    let pinned = match entries.first() {
        Some(e @ Entry::User { .. }) if start > 0 => Some(e),
        _ => None,
    };
    let owned: Vec<Entry>;
    if let Some(p) = pinned {
        owned = std::iter::once(p.clone())
            .chain(tail.iter().cloned())
            .collect();
        tail = &owned;
    }
    let mut results: HashMap<&str, Vec<(usize, Outcome, Blob)>> = HashMap::new();
    for (j, e) in tail.iter().enumerate() {
        if let Entry::Result {
            call, status, body, ..
        } = e
        {
            results
                .entry(call.as_str())
                .or_default()
                .push((j, *status, *body));
        }
    }
    let mut used = vec![false; tail.len()];
    let mut messages = Vec::new();
    for (i, e) in tail.iter().enumerate() {
        match e {
            Entry::User { text } | Entry::Summary { text } => messages.push(user(text.clone())),
            Entry::Observation { source, text } => {
                messages.push(user(format!("[{}] {text}", label(*source))))
            }
            Entry::Assistant {
                text,
                reasoning,
                calls,
                ..
            } => {
                // A call group is emitted whole or not at all; nothing after an incomplete group is emitted.
                let mut tool = Vec::new();
                for c in calls {
                    let hit = results.get(c.id.as_str()).and_then(|v| {
                        v.iter()
                            .find(|(j, ..)| *j > i && !used.get(*j).copied().unwrap_or(true))
                    });
                    let Some((j, status, body)) = hit else { break };
                    if let Some(u) = used.get_mut(*j) {
                        *u = true;
                    }
                    tool.push(Part::Result {
                        call: c.id.clone(),
                        status: *status,
                        body: *body,
                    });
                }
                if tool.len() < calls.len() {
                    break;
                }
                let mut parts: Vec<Part> = reasoning.iter().copied().map(Part::Reasoning).collect();
                if !text.is_empty() {
                    parts.push(Part::Text(text.clone()));
                }
                parts.extend(calls.iter().cloned().map(Part::Call));
                messages.push(Message {
                    role: Role::Assistant,
                    parts,
                });
                if !tool.is_empty() {
                    messages.push(Message {
                        role: Role::Tool,
                        parts: tool,
                    });
                }
            }
            Entry::Result { .. } | Entry::Admin(_) => {}
        }
    }
    Request {
        system: cfg.system.clone(),
        tools: cfg.tools.clone(),
        messages,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{Admin, Usage};
    use crate::taint::Taint;
    use proptest::prelude::*;
    use serde_json::json;

    fn cfg() -> Cfg {
        Cfg {
            system: "sys".into(),
            tools: vec![json!({"name": "read"})],
        }
    }

    fn call(id: &str) -> Call {
        Call {
            id: id.into(),
            name: "read".into(),
            input: json!({}),
        }
    }

    fn assistant(ids: &[&str]) -> Entry {
        Entry::Assistant {
            text: "t".into(),
            reasoning: vec![Blob::of(b"r")],
            calls: ids.iter().map(|i| call(i)).collect(),
            usage: Usage::default(),
            model: "m".into(),
        }
    }

    fn result(id: &str) -> Entry {
        Entry::Result {
            call: id.into(),
            status: Outcome::Ok,
            body: Blob::of(id.as_bytes()),
            display: None,
        }
    }

    fn arb_entry() -> impl Strategy<Value = Entry> {
        let id = prop_oneof![Just("a"), Just("b"), Just("c")];
        prop_oneof![
            Just(Entry::User { text: "u".into() }),
            Just(Entry::Observation {
                source: Source::External,
                text: "o".into()
            }),
            prop::collection::vec(id.clone(), 0..3).prop_map(|ids| assistant(&ids)),
            id.prop_map(result),
            Just(Entry::Admin(Admin::Taint(Taint::default()))),
        ]
    }

    proptest! {
        #[test]
        fn appending_only_extends(
            mut log in prop::collection::vec(prop_oneof![arb_entry(), Just(Entry::Summary { text: "s".into() })], 0..25),
            e in arb_entry(),
        ) {
            let before = project(&log, &cfg());
            log.push(e);
            let after = project(&log, &cfg());
            prop_assert_eq!(&before.system, &after.system);
            prop_assert_eq!(&before.tools, &after.tools);
            prop_assert!(after.messages.starts_with(&before.messages));
        }
    }

    fn display_result(id: &str, display: Option<Blob>) -> Entry {
        Entry::Result {
            call: id.into(),
            status: Outcome::Ok,
            body: Blob::of(id.as_bytes()),
            display,
        }
    }

    #[test]
    fn display_never_reaches_the_request() {
        let log = |d| {
            vec![
                Entry::User { text: "go".into() },
                assistant(&["a"]),
                display_result("a", d),
            ]
        };
        assert_eq!(
            project(&log(None), &cfg()),
            project(&log(Some(Blob::of(b"pretty"))), &cfg())
        );
    }

    /// The Host's first entry is the `<env>` User text; later entries never change message 0.
    #[test]
    fn env_in_log_keeps_first_message_stable() {
        let env = "<env>cwd=/w</env>";
        let mut log = vec![Entry::User { text: env.into() }];
        let first = project(&log, &cfg()).messages[0].clone();
        assert_eq!(first.parts, vec![Part::Text(env.into())]);
        for e in [
            Entry::User { text: "go".into() },
            assistant(&["a"]),
            result("a"),
            Entry::Observation {
                source: Source::Host,
                text: "x".into(),
            },
        ] {
            log.push(e);
            assert_eq!(project(&log, &cfg()).messages[0], first);
        }
    }

    #[test]
    fn group_waits_for_all_results_and_keeps_call_order() {
        let mut log = vec![
            Entry::User {
                text: "<env>cwd=/w</env>".into(),
            },
            assistant(&["a", "b"]),
            result("b"),
        ];
        let p = project(&log, &cfg());
        assert_eq!(p.messages.len(), 1);
        assert_eq!(
            p.messages[0].parts[0],
            Part::Text("<env>cwd=/w</env>".into())
        );
        log.push(Entry::User {
            text: "late".into(),
        });
        assert_eq!(project(&log, &cfg()).messages.len(), 1);
        log.push(result("a"));
        let p = project(&log, &cfg());
        assert_eq!(p.messages.len(), 4);
        let ids: Vec<_> = p.messages[2]
            .parts
            .iter()
            .map(|x| match x {
                Part::Result { call, .. } => call.as_str(),
                _ => "?",
            })
            .collect();
        assert_eq!(ids, ["a", "b"]);
        log.push(Entry::Summary { text: "sum".into() });
        let p = project(&log, &cfg());
        assert_eq!(
            p.messages,
            vec![user("<env>cwd=/w</env>".into()), user("sum".into())]
        );
    }

    #[test]
    fn env_survives_compaction_and_prefix_holds_after_it() {
        let env = Entry::User {
            text: "<env>x</env>".into(),
        };
        let mut log = vec![
            env,
            Entry::User { text: "go".into() },
            assistant(&["a"]),
            result("a"),
        ];
        log.push(Entry::Summary { text: "s1".into() });
        let first = project(&log, &cfg()).messages;
        assert_eq!(first, vec![user("<env>x</env>".into()), user("s1".into())]);
        log.push(Entry::User {
            text: "more".into(),
        });
        assert!(project(&log, &cfg()).messages.starts_with(&first));
        // A second Summary replaces the tail but keeps the pin.
        log.push(Entry::Summary { text: "s2".into() });
        assert_eq!(
            project(&log, &cfg()).messages,
            vec![user("<env>x</env>".into()), user("s2".into())]
        );
    }
}
