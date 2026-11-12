//! Restart rule (§3.3): what to do with a call that has no Result in the log.

use crate::batch::Access;
use crate::entry::{Call, Entry};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// Read-only: running it again changes nothing.
    Retry,
    /// It may have crossed the boundary. The Host records an "outcome unknown" Result and never re-executes it.
    Unknown,
}

/// One entry per call without a Result, in log order. `access` is the call's declared access
/// (the kernel does not guess from names). Calls take Results the way `project` pairs them: in
/// log order, each call claims the first unclaimed Result with its id after its own Assistant
/// entry, so a repeated (or empty) id is judged per Assistant entry, never log-wide.
pub fn recover(entries: &[Entry], access: impl Fn(&Call) -> Access) -> Vec<(Call, Recovery)> {
    let mut results: HashMap<&str, Vec<(usize, bool)>> = HashMap::new();
    for (j, e) in entries.iter().enumerate() {
        if let Entry::Result { call, .. } = e {
            results.entry(call.as_str()).or_default().push((j, false));
        }
    }
    let mut open = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let Entry::Assistant { calls, .. } = e else {
            continue;
        };
        for c in calls {
            let hit = results
                .get_mut(c.id.as_str())
                .and_then(|v| v.iter_mut().find(|(j, used)| *j > i && !*used));
            if let Some(h) = hit {
                h.1 = true;
            } else {
                let r = if access(c) == Access::Read {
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
    use crate::entry::{Blob, Outcome, Usage};
    use serde_json::json;

    #[test]
    fn open_calls_retry_only_when_read_only() {
        let call = |id: &str, name: &str| Call {
            id: id.into(),
            name: name.into(),
            input: json!({}),
        };
        let log = [
            Entry::User { text: "go".into() },
            Entry::Assistant {
                text: String::new(),
                reasoning: vec![],
                calls: vec![
                    call("1", "read"),
                    call("2", "write"),
                    call("3", "read"),
                    call("4", "bash"),
                ],
                usage: Usage::default(),
                model: "m".into(),
            },
            Entry::Result {
                call: "3".into(),
                status: Outcome::Ok,
                body: Blob::of(b"x"),
                display: None,
            },
        ];
        let access = |c: &Call| {
            if c.name == "read" {
                Access::Read
            } else {
                Access::Write
            }
        };
        let ids = |l: &[Entry]| -> Vec<(String, Recovery)> {
            recover(l, access)
                .into_iter()
                .map(|(c, r)| (c.id, r))
                .collect()
        };
        assert_eq!(
            ids(&log),
            vec![
                ("1".to_owned(), Recovery::Retry),
                ("2".to_owned(), Recovery::Unknown),
                ("4".to_owned(), Recovery::Unknown),
            ]
        );
        assert!(ids(&log[..1]).is_empty());
    }

    /// A model that reuses an id (or sends none) must not hide an open call behind an old Result.
    #[test]
    fn a_repeated_id_is_judged_per_assistant_entry() {
        let call = |id: &str| Call {
            id: id.into(),
            name: "write".into(),
            input: json!({}),
        };
        let asst = |id: &str| Entry::Assistant {
            text: String::new(),
            reasoning: vec![],
            calls: vec![call(id)],
            usage: Usage::default(),
            model: "m".into(),
        };
        let done = Entry::Result {
            call: String::new(),
            status: Outcome::Ok,
            body: Blob::of(b"x"),
            display: None,
        };
        let log = [asst(""), done, asst("")];
        let open = recover(&log, |_| Access::Write);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].1, Recovery::Unknown);
    }
}
