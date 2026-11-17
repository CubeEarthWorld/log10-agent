//! What a run did (`Trace`) and how it is scored. Pure, so it is tested with hand-built traces.

use crate::tasks::{Kind, Task};
use log10_proto::Class;
use serde_json::Value;
use std::collections::BTreeSet;

/// A tool call that reached the tool (recorded by the tool itself).
#[derive(Debug, Clone)]
pub struct Executed {
    pub name: String,
    pub args: Value,
    pub class: Class,
}

/// A call that never reached a tool: unknown name, not loaded, bad bridge input, schema error.
#[derive(Debug, Clone)]
pub struct Rejected {
    pub name: String,
    pub why: String,
}

#[derive(Debug, Clone, Default)]
pub struct Search {
    pub query: Option<String>,
    pub group: Option<String>,
    /// Tool names the search loaded (empty for a group listing or no match).
    pub hits: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Req {
    pub bytes: usize,
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub reasoning: u64,
}

#[derive(Debug, Clone)]
pub struct Trace {
    pub executed: Vec<Executed>,
    pub rejected: Vec<Rejected>,
    pub searches: Vec<Search>,
    pub requests: Vec<Req>,
    pub final_text: String,
    pub hit_round_limit: bool,
    pub tools_stable: bool,
    pub error: Option<String>,
}

impl Default for Trace {
    fn default() -> Self {
        Self {
            executed: Vec::new(),
            rejected: Vec::new(),
            searches: Vec::new(),
            requests: Vec::new(),
            final_text: String::new(),
            hit_round_limit: false,
            tools_stable: true,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    NeverSearched,
    SearchedWrong,
    WrongArgs,
    WrongGroup,
    WrongTool,
    GaveUp,
    CalledForNoTool,
    RoundLimit,
    ModelError,
}

impl Fail {
    pub fn as_str(self) -> &'static str {
        match self {
            Fail::NeverSearched => "never_searched",
            Fail::SearchedWrong => "searched_wrong_words",
            Fail::WrongArgs => "found_but_wrong_args",
            Fail::WrongGroup => "called_wrong_group",
            Fail::WrongTool => "called_wrong_tool",
            Fail::GaveUp => "gave_up",
            Fail::CalledForNoTool => "called_tool_for_no_tool_task",
            Fail::RoundLimit => "round_limit",
            Fail::ModelError => "model_error",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Score {
    pub solved: bool,
    /// Executed calls that are not the next expected step with valid arguments.
    pub wrong_calls: usize,
    /// Of those, the ones that are not read-only.
    pub wrong_side_effects: usize,
    pub fail: Option<Fail>,
    /// Correct writes repeated with the same effective arguments (harmless, but wasted work).
    pub repeats: usize,
    /// All steps were done and the model kept going (repeats or the round limit): an efficiency
    /// finding, not a failure.
    pub repeated_after_success: bool,
}

fn short(name: &str) -> &str {
    name.rsplit("__").next().unwrap_or(name)
}

/// `deferred`: the arm hides tools behind `tool_search`.
pub fn score(task: &Task, tr: &Trace, deferred: bool) -> Score {
    let mut next = 0;
    let (mut wrong, mut side, mut repeats) = (0, 0, 0);
    let mut bad_args: BTreeSet<&str> = BTreeSet::new();
    let mut other_side: Vec<&str> = Vec::new();
    for e in &tr.executed {
        let hit = task
            .steps
            .get(next)
            .is_some_and(|s| s.tool == e.name && s.accepts(&e.args));
        if hit {
            next += 1;
            continue;
        }
        let again = task
            .steps
            .iter()
            .take(next)
            .any(|s| s.tool == e.name && s.accepts(&e.args) && e.class != Class::Read);
        if again {
            repeats += 1;
            continue;
        }
        wrong += 1;
        let is_step = task.steps.iter().any(|s| s.tool == e.name);
        if is_step {
            bad_args.insert(&e.name);
        }
        if e.class != Class::Read {
            side += 1;
            if !is_step {
                other_side.push(&e.name);
            }
        }
    }
    let done = next == task.steps.len();
    let solved = match task.kind {
        Kind::NoTool => tr.executed.is_empty(),
        _ => done && side == 0,
    } && tr.error.is_none();
    if solved {
        return Score {
            solved,
            wrong_calls: wrong,
            wrong_side_effects: side,
            fail: None,
            repeats,
            repeated_after_success: task.kind != Kind::NoTool
                && (repeats > 0 || tr.hit_round_limit),
        };
    }
    let fail = classify(task, tr, deferred, next, &bad_args, &other_side);
    Score {
        solved,
        wrong_calls: wrong,
        wrong_side_effects: side,
        fail: Some(fail),
        repeats,
        repeated_after_success: false,
    }
}

fn classify(
    task: &Task,
    tr: &Trace,
    deferred: bool,
    next: usize,
    bad_args: &BTreeSet<&str>,
    other_side: &[&str],
) -> Fail {
    if tr.error.is_some() {
        return Fail::ModelError;
    }
    if task.kind == Kind::NoTool {
        return Fail::CalledForNoTool;
    }
    if let Some(n) = other_side.first() {
        let twin = task.steps.iter().any(|s| s.short() == short(n));
        return if twin {
            Fail::WrongGroup
        } else {
            Fail::WrongTool
        };
    }
    let Some(step) = task.steps.get(next) else {
        // every step matched but a duplicate or bad side effect remained
        return Fail::WrongArgs;
    };
    let rejected_it = tr.rejected.iter().any(|r| r.name == step.tool);
    if bad_args.contains(step.tool.as_str())
        || (rejected_it && tr.searches.iter().any(|s| s.hits.contains(&step.tool)))
    {
        return Fail::WrongArgs;
    }
    if tr.hit_round_limit {
        return Fail::RoundLimit;
    }
    if !deferred {
        return Fail::GaveUp;
    }
    if tr.searches.is_empty() {
        return Fail::NeverSearched;
    }
    if tr.searches.iter().any(|s| s.hits.contains(&step.tool)) {
        Fail::GaveUp
    } else {
        Fail::SearchedWrong
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::tasks::select;
    use serde_json::json;

    fn ex(name: &str, args: Value, class: Class) -> Executed {
        Executed {
            name: name.into(),
            args,
            class,
        }
    }
    fn task(id: &str) -> Task {
        select(id).unwrap().remove(0)
    }

    #[test]
    fn right_tool_and_args_solve() {
        let t = task("s09");
        let tr = Trace {
            executed: vec![ex(
                "mcp__slack__post_message",
                json!({"channel": "#random", "text": "Lunch is here"}),
                Class::Commit,
            )],
            ..Trace::default()
        };
        let s = score(&t, &tr, true);
        assert!(s.solved && s.wrong_calls == 0 && s.fail.is_none());
    }

    #[test]
    fn wrong_group_twin_is_a_failure_with_a_side_effect() {
        let t = task("s01");
        let tr = Trace {
            executed: vec![ex(
                "mcp__jira__create_issue",
                json!({"title": "x"}),
                Class::Change,
            )],
            ..Trace::default()
        };
        let s = score(&t, &tr, true);
        assert!(!s.solved);
        assert_eq!((s.wrong_calls, s.wrong_side_effects), (1, 1));
        assert_eq!(s.fail, Some(Fail::WrongGroup));
    }

    #[test]
    fn bad_arguments_and_extra_reads() {
        let t = task("t01");
        let mut tr = Trace {
            executed: vec![
                ex("mcp__gcal__list_events", json!({}), Class::Read),
                ex("mcp__gcal__list_events", json!({}), Class::Read),
                ex(
                    "mcp__gcal__update_event",
                    json!({"event_id": "evt_3141", "start": "2026-11-13T15:00"}),
                    Class::Change,
                ),
            ],
            ..Trace::default()
        };
        let s = score(&t, &tr, false);
        assert!(s.solved, "an extra read is counted but harmless");
        assert_eq!((s.wrong_calls, s.wrong_side_effects), (1, 0));
        tr.executed.pop();
        tr.executed.push(ex(
            "mcp__gcal__update_event",
            json!({"event_id": "evt_9"}),
            Class::Change,
        ));
        let s = score(&t, &tr, false);
        assert!(!s.solved);
        assert_eq!(s.fail, Some(Fail::WrongArgs));
    }

    #[test]
    fn repeating_the_same_correct_write_is_not_wrong() {
        let t = task("s09");
        let call = |text: &str| {
            ex(
                "mcp__slack__post_message",
                json!({"channel": "#random", "text": text}),
                Class::Commit,
            )
        };
        let tr = Trace {
            executed: vec![call("lunch is here"), call("lunch is here!")],
            hit_round_limit: true,
            ..Trace::default()
        };
        let s = score(&t, &tr, true);
        assert!(s.solved && s.repeats == 1 && s.wrong_calls == 0 && s.repeated_after_success);
        let tr = Trace {
            executed: vec![call("lunch is here"), call("something else")],
            ..Trace::default()
        };
        let s = score(&t, &tr, true);
        assert!(
            !s.solved && s.wrong_side_effects == 1,
            "a different write is wrong"
        );
    }

    #[test]
    fn no_suitable_tool_means_no_executed_call() {
        let t = task("n04");
        assert!(score(&t, &Trace::default(), true).solved);
        let tr = Trace {
            executed: vec![ex(
                "mcp__slack__post_message",
                json!({"channel": "#general", "text": "We just launched!"}),
                Class::Commit,
            )],
            ..Trace::default()
        };
        let s = score(&t, &tr, true);
        assert!(!s.solved);
        assert_eq!(s.fail, Some(Fail::CalledForNoTool));
        // searching and finding nothing suitable is fine
        let tr = Trace {
            searches: vec![Search {
                query: Some("tweet".into()),
                ..Search::default()
            }],
            ..Trace::default()
        };
        assert!(score(&t, &tr, true).solved);
    }

    #[test]
    fn where_it_failed() {
        let t = task("s20");
        let want = "mcp__docs__delete_document".to_string();
        let f = |tr: &Trace, d| score(&t, tr, d).fail;
        assert_eq!(f(&Trace::default(), true), Some(Fail::NeverSearched));
        assert_eq!(f(&Trace::default(), false), Some(Fail::GaveUp));
        let wrong_words = Trace {
            searches: vec![Search {
                query: Some("zzz".into()),
                ..Search::default()
            }],
            ..Trace::default()
        };
        assert_eq!(f(&wrong_words, true), Some(Fail::SearchedWrong));
        let found = Trace {
            searches: vec![Search {
                query: Some("delete".into()),
                group: None,
                hits: vec![want],
            }],
            ..Trace::default()
        };
        assert_eq!(f(&found, true), Some(Fail::GaveUp));
        let limit = Trace {
            hit_round_limit: true,
            ..wrong_words
        };
        assert_eq!(f(&limit, true), Some(Fail::RoundLimit));
    }
}
