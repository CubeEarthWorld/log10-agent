//! Projection of a log into one model request (§3.3, §3.4 prefix rules). Pure.
//!
//! Except at a Fold, appending an entry only appends messages: nothing already projected is
//! rewritten. Bodies stay as blob references; the Host resolves them when encoding for a provider.

use log10_proto::{Blob, Call, CallId, Entry, Outcome, Part as Said, Speaker};
use serde_json::Value;
use std::collections::HashMap;

/// (tools + system) is fixed per role. The dynamic facts (`<env>`) are the log's first Said.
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
    Attachment {
        blob: Blob,
        media: String,
    },
    Reasoning(Blob),
    Call(Call),
    Result {
        call: CallId,
        status: Outcome,
        body: Blob,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    /// Who said a user message, as a separate field: the wire encoder renders it in a form the
    /// speaker's own text cannot imitate (a tag, or an escaped header line). `None` for the
    /// model's turns, tool results and compaction summaries.
    pub from: Option<Speaker>,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub system: String,
    pub tools: Vec<Value>,
    pub messages: Vec<Message>,
}

fn said(speaker: &Speaker, parts: &[Said]) -> Message {
    let parts = parts
        .iter()
        .map(|p| match p {
            Said::Text(t) => Part::Text(t.clone()),
            Said::Attachment { blob, media, .. } => Part::Attachment {
                blob: *blob,
                media: media.clone(),
            },
        })
        .collect();
    Message {
        role: Role::User,
        from: Some(speaker.clone()),
        parts,
    }
}

fn user(text: String) -> Message {
    Message {
        role: Role::User,
        from: None,
        parts: vec![Part::Text(text)],
    }
}

pub fn project(entries: &[Entry], cfg: &Cfg) -> Request {
    let start = entries
        .iter()
        .rposition(|e| matches!(e, Entry::Fold { .. }))
        .unwrap_or(0);
    let tail = entries.get(start..).unwrap_or_default();
    // The first entry (the Host's `<env>` Said) survives compaction as message 0. Borrowed, not
    // cloned: the pinned entry lives in `entries` itself, so an iterator chain is the same list.
    let pinned = match entries.first() {
        Some(e @ Entry::Said { .. }) if start > 0 => Some(e),
        _ => None,
    };
    let items = || pinned.into_iter().chain(tail.iter());
    enum CallHits {
        One {
            idx: usize,
            status: Outcome,
            body: Blob,
            used: bool,
        },
        Many {
            cur: usize,
            items: Vec<(usize, Outcome, Blob)>,
        },
    }
    let mut results: HashMap<&CallId, CallHits> = HashMap::new();
    for (j, e) in items().enumerate() {
        if let Entry::Result {
            call, status, body, ..
        } = e
        {
            match results.get_mut(call) {
                None => {
                    results.insert(
                        call,
                        CallHits::One {
                            idx: j,
                            status: *status,
                            body: *body,
                            used: false,
                        },
                    );
                }
                Some(hit) => match hit {
                    CallHits::One {
                        idx,
                        status: s0,
                        body: b0,
                        ..
                    } => {
                        let items = vec![(*idx, *s0, *b0), (j, *status, *body)];
                        *hit = CallHits::Many { cur: 0, items };
                    }
                    CallHits::Many { items, .. } => items.push((j, *status, *body)),
                },
            }
        }
    }
    let mut messages = Vec::with_capacity(tail.len() + usize::from(pinned.is_some()));
    for (i, e) in items().enumerate() {
        match e {
            Entry::Said { speaker, parts, .. } => messages.push(said(speaker, parts)),
            Entry::Fold { summary } => messages.push(user(summary.clone())),
            Entry::Turn {
                text,
                reasoning,
                calls,
                ..
            } => {
                // A call group is emitted whole or not at all; nothing after an incomplete group is emitted.
                let mut tool = Vec::with_capacity(calls.len());
                for c in calls {
                    let hit = results.get_mut(&c.id).and_then(|h| match h {
                        CallHits::One {
                            idx,
                            status,
                            body,
                            used,
                        } => {
                            if !*used && *idx > i {
                                *used = true;
                                Some((*idx, *status, *body))
                            } else {
                                None
                            }
                        }
                        CallHits::Many { cur, items } => {
                            while let Some((j, ..)) = items.get(*cur)
                                && *j <= i
                            {
                                *cur += 1;
                            }
                            let found = items.get(*cur).copied();
                            if found.is_some() {
                                *cur += 1;
                            }
                            found
                        }
                    });
                    let Some((_, status, body)) = hit else { break };
                    tool.push(Part::Result {
                        call: c.id.clone(),
                        status,
                        body,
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
                    from: None,
                    parts,
                });
                if !tool.is_empty() {
                    messages.push(Message {
                        role: Role::Tool,
                        from: None,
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
    use crate::log::blob;
    use log10_proto::{Admin, Json, Labels, OperatorId, PartyId, RoleName, Usage};
    use proptest::prelude::*;
    use serde_json::json;

    fn cfg() -> Cfg {
        Cfg {
            system: "sys".into(),
            tools: vec![json!({"name": "read"})],
        }
    }

    fn op(text: &str) -> Entry {
        Entry::Said {
            speaker: Speaker::Operator {
                id: OperatorId("o".into()),
                role: RoleName("r".into()),
            },
            parts: vec![Said::Text(text.into())],
            labels: Labels::default(),
        }
    }

    fn call(id: &str) -> Call {
        Call {
            id: CallId(id.into()),
            tool: "read".into(),
            args: Json("{}".into()),
        }
    }

    fn turn(ids: &[&str]) -> Entry {
        Entry::Turn {
            text: "t".into(),
            reasoning: vec![blob(b"r")],
            calls: ids.iter().map(|i| call(i)).collect(),
            usage: Usage::default(),
            model: "m".into(),
        }
    }

    fn result(id: &str, display: Option<Blob>) -> Entry {
        Entry::Result {
            call: CallId(id.into()),
            status: Outcome::Ok,
            body: blob(id.as_bytes()),
            display,
            labels: Labels::of(&["external"]),
            rules: vec![],
        }
    }

    fn fold(s: &str) -> Entry {
        Entry::Fold { summary: s.into() }
    }

    fn arb_entry() -> impl Strategy<Value = Entry> {
        let id = prop_oneof![Just("a"), Just("b"), Just("c")];
        prop_oneof![
            Just(op("u")),
            Just(Entry::Said {
                speaker: Speaker::Party {
                    id: PartyId("p".into())
                },
                parts: vec![Said::Text("o".into())],
                labels: Labels::of(&["external"]),
            }),
            prop::collection::vec(id.clone(), 0..3).prop_map(|ids| turn(&ids)),
            id.prop_map(|i| result(i, None)),
            Just(Entry::Admin(Box::new(Admin::Loaded { tools: vec![] }))),
        ]
    }

    proptest! {
        /// Lean 4: except at a Fold, the projection only grows at its end.
        #[test]
        fn appending_only_extends(
            mut log in prop::collection::vec(prop_oneof![arb_entry(), Just(fold("s"))], 0..25),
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

    #[test]
    fn display_never_reaches_the_request() {
        let log = |d| vec![op("go"), turn(&["a"]), result("a", d)];
        assert_eq!(
            project(&log(None), &cfg()),
            project(&log(Some(blob(b"pretty"))), &cfg())
        );
    }

    #[test]
    fn speakers_and_attachments() {
        let party = Entry::Said {
            speaker: Speaker::Party {
                id: PartyId("p1".into()),
            },
            parts: vec![
                Said::Text("help".into()),
                Said::Attachment {
                    blob: blob(b"img"),
                    media: "image/png".into(),
                    name: "a.png".into(),
                },
            ],
            labels: Labels::of(&["external"]),
        };
        let p = project(&[op("<env/>"), party], &cfg());
        assert_eq!(p.messages[0].parts, vec![Part::Text("<env/>".into())]);
        // Provenance is a field, never text a Party could imitate.
        assert_eq!(
            p.messages[1].from,
            Some(Speaker::Party {
                id: PartyId("p1".into())
            })
        );
        assert_eq!(
            p.messages[1].parts,
            vec![
                Part::Text("help".into()),
                Part::Attachment {
                    blob: blob(b"img"),
                    media: "image/png".into()
                }
            ]
        );
    }

    #[test]
    fn group_waits_for_all_results_and_keeps_call_order() {
        let mut log = vec![op("<env/>"), turn(&["a", "b"]), result("b", None)];
        assert_eq!(project(&log, &cfg()).messages.len(), 1);
        log.push(op("late"));
        assert_eq!(project(&log, &cfg()).messages.len(), 1);
        log.push(result("a", None));
        let p = project(&log, &cfg());
        assert_eq!(p.messages.len(), 4);
        let ids: Vec<_> = p.messages[2]
            .parts
            .iter()
            .map(|x| match x {
                Part::Result { call, .. } => call.0.as_str(),
                _ => "?",
            })
            .collect();
        assert_eq!(ids, ["a", "b"]);
        let parts = |l: &[Entry]| -> Vec<Vec<Part>> {
            project(l, &cfg())
                .messages
                .into_iter()
                .map(|m| m.parts)
                .collect()
        };
        let text = |t: &str| vec![Part::Text(t.into())];
        log.push(fold("sum"));
        assert_eq!(parts(&log), vec![text("<env/>"), text("sum")]);
        assert_eq!(project(&log, &cfg()).messages[1], user("sum".into()));
        log.push(op("more"));
        log.push(fold("s2"));
        assert_eq!(parts(&log), vec![text("<env/>"), text("s2")]);
    }
}
