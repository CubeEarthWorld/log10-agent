//! Restart rule (§3.3): what to do with a call that has no Result in the log.

use log10_proto::{Call, CallId, Entry};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// Declared retryable: running it again is harmless.
    Retry,
    /// It may have crossed the boundary. The Host records an `Unknown` Result and never re-runs it.
    Unknown,
}

/// One entry per call without a Result, in log order. `retryable` is the tool's declaration
/// (`ToolSpec::retryable`; the kernel does not guess from names). Calls take Results the way
/// `project` pairs them: each call claims the first unclaimed Result with its id after its own
/// Turn, so a repeated (or empty) id is judged per Turn, never log-wide.
pub fn recover(entries: &[Entry], retryable: impl Fn(&Call) -> bool) -> Vec<(Call, Recovery)> {
    enum Seen {
        One(usize),
        Done,
        Many(usize, Vec<usize>),
    }
    let mut results: HashMap<&CallId, Seen> = HashMap::new();
    for (j, e) in entries.iter().enumerate() {
        if let Entry::Result { call, .. } = e {
            match results.get_mut(call) {
                None => {
                    results.insert(call, Seen::One(j));
                }
                Some(slot) => match slot {
                    Seen::One(first) => {
                        let v = vec![*first, j];
                        *slot = Seen::Many(0, v);
                    }
                    Seen::Many(_, v) => v.push(j),
                    Seen::Done => {}
                },
            }
        }
    }
    let mut open = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let Entry::Turn { calls, .. } = e else {
            continue;
        };
        for c in calls {
            let hit = results.get_mut(&c.id).is_some_and(|slot| match slot {
                Seen::One(j) if *j > i => {
                    *slot = Seen::Done;
                    true
                }
                Seen::One(_) | Seen::Done => false,
                Seen::Many(cur, v) => {
                    while let Some(&j) = v.get(*cur)
                        && j <= i
                    {
                        *cur += 1;
                    }
                    if v.get(*cur).is_some() {
                        *cur += 1;
                        true
                    } else {
                        false
                    }
                }
            });
            if !hit {
                let r = if retryable(c) {
                    Recovery::Retry
                } else {
                    Recovery::Unknown
                };
                open.push((c.clone(), r));
            }
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::blob;
    use log10_proto::{Json, Labels, Outcome, Usage};

    fn call(id: &str, tool: &str) -> Call {
        Call {
            id: CallId(id.into()),
            tool: tool.into(),
            args: Json("{}".into()),
        }
    }

    fn turn(calls: Vec<Call>) -> Entry {
        Entry::Turn {
            text: String::new(),
            reasoning: vec![],
            calls,
            usage: Usage::default(),
            model: "m".into(),
        }
    }

    fn done(id: &str) -> Entry {
        Entry::Result {
            call: CallId(id.into()),
            status: Outcome::Ok,
            body: blob(b"x"),
            display: None,
            labels: Labels::default(),
            rules: vec![],
        }
    }

    #[test]
    fn open_calls_retry_only_when_retryable() {
        let log = [
            turn(vec![
                call("1", "read"),
                call("2", "write"),
                call("3", "read"),
                call("4", "bash"),
            ]),
            done("3"),
        ];
        let ids: Vec<(String, Recovery)> = recover(&log, |c| c.tool == "read")
            .into_iter()
            .map(|(c, r)| (c.id.0, r))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("1".to_owned(), Recovery::Retry),
                ("2".to_owned(), Recovery::Unknown),
                ("4".to_owned(), Recovery::Unknown),
            ]
        );
        assert!(recover(&[], |_| true).is_empty());
    }

    /// Resuming twice does nothing the second time: once the Host has closed every open call
    /// (an `Unknown` Result, or the Result of the retry), nothing is open.
    #[test]
    fn resume_is_idempotent() {
        let mut log = vec![
            turn(vec![call("1", "read"), call("2", "write")]),
            done("1"),
            turn(vec![call("3", "read"), call("4", "bash")]),
        ];
        let retryable = |c: &Call| c.tool == "read";
        let open = recover(&log, retryable);
        assert_eq!(open, recover(&log, retryable));
        for (c, r) in &open {
            log.push(Entry::Result {
                call: c.id.clone(),
                status: if *r == Recovery::Retry {
                    Outcome::Ok
                } else {
                    Outcome::Unknown
                },
                body: blob(b""),
                display: None,
                labels: Labels::default(),
                rules: vec![],
            });
        }
        assert!(recover(&log, retryable).is_empty());
    }

    /// A model that reuses an id (or sends none) must not hide an open call behind an old Result.
    #[test]
    fn a_repeated_id_is_judged_per_turn() {
        let log = [
            turn(vec![call("", "w")]),
            done(""),
            turn(vec![call("", "w")]),
        ];
        let open = recover(&log, |_| false);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].1, Recovery::Unknown);
    }
}
