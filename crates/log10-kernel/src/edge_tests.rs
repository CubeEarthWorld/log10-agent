//! Cross-module edge cases: projection and restart agree on which calls are open, repeated and
//! empty call ids pair per Turn, the chain link is the same over an entry and its stored value,
//! and large logs stay linear.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

use crate::batch::plan;
use crate::log::{blob, link_of, next_link};
use crate::project::{Cfg, Part, Role, project};
use crate::recover::recover;
use log10_proto::{
    Blob, Call, CallId, Class, Entry, Json, Labels, Outcome, Part as Said, Speaker, Target, Touch,
    Usage,
};
use proptest::prelude::*;

fn cfg() -> Cfg {
    Cfg {
        system: "s".into(),
        tools: vec![],
    }
}

fn said(t: &str) -> Entry {
    Entry::Said {
        speaker: Speaker::System { from: "x".into() },
        parts: vec![Said::Text(t.into())],
        labels: Labels::default(),
    }
}

fn turn(ids: &[&str]) -> Entry {
    Entry::Turn {
        text: String::new(),
        reasoning: vec![],
        calls: ids
            .iter()
            .map(|i| Call {
                id: CallId((*i).into()),
                tool: "t".into(),
                args: Json("{}".into()),
            })
            .collect(),
        usage: Usage::default(),
        model: "m".into(),
    }
}

fn result(id: &str, body: &[u8]) -> Entry {
    Entry::Result {
        call: CallId(id.into()),
        status: Outcome::Ok,
        body: blob(body),
        display: None,
        labels: Labels::default(),
        rules: vec![],
    }
}

/// (call id, body) of every Result part, in request order.
fn paired(entries: &[Entry]) -> Vec<(String, Blob)> {
    project(entries, &cfg())
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            Part::Result { call, body, .. } => Some((call.0.clone(), *body)),
            _ => None,
        })
        .collect()
}

fn assistants(entries: &[Entry]) -> usize {
    project(entries, &cfg())
        .messages
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .count()
}

#[test]
fn a_repeated_call_id_pairs_each_turn_with_its_own_result() {
    // Providers that number calls per answer reuse `call_0` in every Turn.
    let log = vec![
        said("env"),
        turn(&["call_0"]),
        result("call_0", b"first"),
        turn(&["call_0"]),
        result("call_0", b"second"),
    ];
    assert_eq!(
        paired(&log),
        vec![
            ("call_0".into(), blob(b"first")),
            ("call_0".into(), blob(b"second"))
        ]
    );
    assert!(recover(&log, |_| false).is_empty());
}

#[test]
fn empty_call_ids_in_one_turn_pair_in_order() {
    let log = vec![
        said("env"),
        turn(&["", ""]),
        result("", b"a"),
        result("", b"b"),
    ];
    assert_eq!(
        paired(&log),
        vec![("".into(), blob(b"a")), ("".into(), blob(b"b"))]
    );
    // One result short: the group is open for both views.
    let short = &log[..3];
    assert_eq!(recover(short, |_| false).len(), 1);
    assert_eq!(assistants(short), 0);
}

#[test]
fn a_result_logged_before_its_turn_never_answers_it() {
    // A stale Result with the same id from an earlier Turn is not this Turn's.
    let log = vec![
        said("env"),
        turn(&["x"]),
        result("x", b"old"),
        result("x", b"orphan"),
        turn(&["x"]),
    ];
    assert_eq!(recover(&log, |_| false).len(), 1);
    assert_eq!(assistants(&log), 1);
}

#[test]
fn an_orphan_result_breaks_nothing() {
    let log = vec![said("env"), result("ghost", b"g"), turn(&[]), said("next")];
    let p = project(&log, &cfg());
    assert_eq!(p.messages.len(), 3);
    assert!(paired(&log).is_empty());
}

#[test]
fn a_fold_between_a_turn_and_its_result_leaves_later_turns_visible() {
    let log = vec![
        said("env"),
        turn(&["a"]),
        Entry::Fold {
            summary: "sum".into(),
        },
        result("a", b"late"),
        said("go on"),
        turn(&["b"]),
        result("b", b"ok"),
    ];
    let p = project(&log, &cfg());
    // env, summary, "go on", the Turn, its Result.
    assert_eq!(p.messages.len(), 5);
    assert_eq!(paired(&log), vec![("b".into(), blob(b"ok"))]);
}

#[test]
fn a_long_log_with_one_reused_id_projects_in_linear_time() {
    let mut log = vec![said("env")];
    for i in 0..40_000u32 {
        log.push(turn(&["call_0"]));
        log.push(result("call_0", &i.to_le_bytes()));
    }
    let t = std::time::Instant::now();
    assert_eq!(assistants(&log), 40_000);
    assert!(recover(&log, |_| false).is_empty());
    assert!(t.elapsed().as_secs() < 10, "{:?}", t.elapsed());
}

fn touch(target: &str, class: Class) -> Vec<Touch> {
    vec![Touch {
        target: Target(target.into()),
        class,
    }]
}

#[test]
fn sibling_names_with_a_shared_prefix_do_not_clash() {
    // `cell:a` and `cell:ab` are different files; `cell:a/b` is inside `cell:a`.
    assert_eq!(
        plan(&[
            touch("cell:a", Class::Change),
            touch("cell:ab", Class::Change)
        ])
        .len(),
        1
    );
    assert_eq!(
        plan(&[
            touch("cell:a", Class::Change),
            touch("cell:a/b", Class::Read)
        ])
        .len(),
        2
    );
    assert_eq!(
        plan(&[
            touch("cell:./a", Class::Change),
            touch("cell:a", Class::Change)
        ])
        .len(),
        2
    );
    assert_eq!(
        plan(&[
            touch("net:a.org", Class::Read),
            touch("net:a.org", Class::Read)
        ])
        .len(),
        1
    );
    assert!(plan(&[]).is_empty());
}

fn arb_text() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        Just("\u{0}\u{1f}\u{7f}\u{2028}\u{feff}\"\\\n".to_owned()),
    ]
}

fn arb_entry() -> impl Strategy<Value = Entry> {
    let id = prop_oneof![Just("a"), Just("b"), Just(""), Just("call_0")];
    prop_oneof![
        arb_text().prop_map(|t| said(&t)),
        (
            prop::collection::vec(id.clone(), 0..3),
            arb_text(),
            any::<u64>()
        )
            .prop_map(|(ids, text, n)| {
                Entry::Turn {
                    text,
                    reasoning: vec![blob(b"r")],
                    calls: ids
                        .iter()
                        .map(|i| Call {
                            id: CallId((*i).into()),
                            tool: "t".into(),
                            args: Json("{\"a\":1}".into()),
                        })
                        .collect(),
                    usage: Usage {
                        input: n,
                        cost_micros: n,
                        ..Usage::default()
                    },
                    model: "m".into(),
                }
            }),
        (id, arb_text()).prop_map(|(i, b)| result(i, b.as_bytes())),
        arb_text().prop_map(|summary| Entry::Fold { summary }),
    ]
}

proptest! {
    /// The link over an entry and over its stored JSON value are the same: the store checks
    /// what it read with the one, the writer made it with the other.
    #[test]
    fn link_of_the_stored_value_is_the_entry_link(e in arb_entry(), prev in any::<[u8; 32]>()) {
        let v = serde_json::to_value(&e).unwrap();
        prop_assert_eq!(link_of(&prev, &v).unwrap(), next_link(&prev, &e).unwrap());
        let back: Entry = serde_json::from_value(v).unwrap();
        prop_assert_eq!(back, e);
    }

    /// Restart and projection agree: when no call is open, every Turn after the last Fold is
    /// projected; when one is, the projection stops at its group.
    #[test]
    fn recover_and_project_agree_on_open_calls(
        log in prop::collection::vec(arb_entry(), 0..30),
    ) {
        let mut log = log;
        log.insert(0, said("env"));
        let start = log.iter().rposition(|e| matches!(e, Entry::Fold { .. })).unwrap_or(0);
        // Calls before the Fold are summarised; judge only the tail, as the projection does.
        let tail: Vec<Entry> = log[start..].to_vec();
        let turns = tail.iter().filter(|e| matches!(e, Entry::Turn { .. })).count();
        if recover(&tail, |_| false).is_empty() {
            prop_assert_eq!(assistants(&log), turns);
        } else {
            prop_assert!(assistants(&log) < turns);
        }
    }
}
