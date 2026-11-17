//! How a session's log is laid out on screen (ui.md §1-8, §5 "セッション"): one tool line per
//! response (results folded into it), and a change summary at the end of each of the agent's
//! turns. Display only: it reads the Session topic and decides nothing.
use log10_proto::{CallId, Entry, Item, Outcome, Seq, Speaker};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CallView {
    pub id: CallId,
    pub tool: String,
    /// The path, the command or the arguments, cut.
    pub what: String,
    pub args: String,
    pub status: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FileChange {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    /// (old, new) per edit; a `write` is ("", content).
    pub hunks: Vec<(String, String)>,
    /// The file runs things by itself (CI, hooks, build scripts): shown in red (a hint, not a guard).
    pub autorun: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Row {
    Item(Box<Item>),
    Tools {
        seq: Seq,
        calls: Vec<CallView>,
    },
    /// The files the agent changed since the person last spoke; `seq` is the last entry.
    Changes {
        seq: Seq,
        files: Vec<FileChange>,
    },
}

const AUTORUN: &[&str] = &[
    ".github/workflows/",
    ".gitlab-ci.yml",
    ".git/hooks/",
    ".husky/",
    ".vscode/tasks.json",
    ".pre-commit-config.yaml",
    ".envrc",
    "Makefile",
    "justfile",
    "package.json",
    "build.rs",
];

pub(crate) fn autorun(path: &str) -> bool {
    let p = path.replace('\\', "/");
    let p = p.trim_start_matches("./");
    AUTORUN.iter().any(|a| {
        if a.ends_with('/') {
            p.starts_with(a) || p.contains(&format!("/{a}"))
        } else {
            p == *a || p.ends_with(&format!("/{a}"))
        }
    })
}

fn cut(s: &str, n: usize) -> String {
    crate::text::cut(s.lines().next().unwrap_or(""), n)
}

fn call_view(c: &log10_proto::Call) -> CallView {
    let v: Value = serde_json::from_str(&c.args.0).unwrap_or(Value::Null);
    let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let what = field("path")
        .or_else(|| field("command"))
        .unwrap_or_else(|| cut(&c.args.0, 80));
    CallView {
        id: c.id.clone(),
        tool: c.tool.clone(),
        what: cut(&what, 80),
        args: serde_json::to_string_pretty(&v).unwrap_or_else(|_| c.args.0.clone()),
        status: None,
    }
}

/// The change an `edit` or `write` call makes, from its arguments.
fn change(c: &log10_proto::Call) -> Option<FileChange> {
    let v: Value = serde_json::from_str(&c.args.0).ok()?;
    let path = v.get("path")?.as_str()?.to_owned();
    let hunks: Vec<(String, String)> = match c.tool.as_str() {
        "edit" => v
            .get("edits")?
            .as_array()?
            .iter()
            .filter_map(|e| {
                Some((
                    e.get("old_string")?.as_str()?.to_owned(),
                    e.get("new_string")?.as_str()?.to_owned(),
                ))
            })
            .collect(),
        "write" => vec![(String::new(), v.get("content")?.as_str()?.to_owned())],
        _ => return None,
    };
    let lines = |s: &str| if s.is_empty() { 0 } else { s.lines().count() };
    Some(FileChange {
        autorun: autorun(&path),
        added: hunks.iter().map(|(_, n)| lines(n)).sum(),
        removed: hunks.iter().map(|(o, _)| lines(o)).sum(),
        path,
        hunks,
    })
}

fn merge(files: &mut Vec<FileChange>, f: FileChange) {
    match files.iter_mut().find(|x| x.path == f.path) {
        Some(x) => {
            x.added += f.added;
            x.removed += f.removed;
            x.hunks.extend(f.hunks);
        }
        None => files.push(f),
    }
}

/// The rows for a session's items. `done`: no turn is running, so the last change summary closes.
pub(crate) fn rows(items: &[Item], done: bool) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let mut changes: Vec<FileChange> = Vec::new();
    let mut last = Seq(0);
    for it in items {
        match &it.entry {
            Entry::Said {
                speaker: Speaker::Operator { .. },
                ..
            } => {
                if !changes.is_empty() {
                    out.push(Row::Changes {
                        seq: last,
                        files: std::mem::take(&mut changes),
                    });
                }
                out.push(Row::Item(Box::new(it.clone())));
            }
            Entry::Turn { calls, .. } => {
                out.push(Row::Item(Box::new(it.clone())));
                if !calls.is_empty() {
                    out.push(Row::Tools {
                        seq: it.seq,
                        calls: calls.iter().map(call_view).collect(),
                    });
                    for f in calls.iter().filter_map(change) {
                        merge(&mut changes, f);
                    }
                }
            }
            // A result folds into its call's line.
            Entry::Result { call, status, .. } => {
                for r in out.iter_mut().rev() {
                    if let Row::Tools { calls, .. } = r
                        && let Some(c) = calls.iter_mut().find(|c| c.id == *call)
                    {
                        c.status = Some(*status);
                        break;
                    }
                }
            }
            _ => out.push(Row::Item(Box::new(it.clone()))),
        }
        last = it.seq;
    }
    if done && !changes.is_empty() {
        out.push(Row::Changes {
            seq: last,
            files: changes,
        });
    }
    out
}

/// The changed files of the summary that ends at `seq`.
pub(crate) fn changes_at(items: &[Item], seq: Seq) -> Vec<FileChange> {
    rows(items, true)
        .into_iter()
        .find_map(|r| match r {
            Row::Changes { seq: s, files } if s == seq => Some(files),
            _ => None,
        })
        .unwrap_or_default()
}

/// The one-line summary of a tool line: `read ×3 · bash · edit`.
pub(crate) fn tools_line(calls: &[CallView]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for c in calls {
        match counts.iter_mut().find(|(t, _)| *t == c.tool) {
            Some((_, n)) => *n += 1,
            None => counts.push((&c.tool, 1)),
        }
    }
    counts
        .iter()
        .map(|(t, n)| {
            if *n > 1 {
                format!("{t} ×{n}")
            } else {
                (*t).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{Blob, Call, Json, Labels, OperatorId, Part, RoleName, Usage};

    fn item(seq: u64, entry: Entry) -> Item {
        Item {
            seq: Seq(seq),
            entry,
        }
    }
    fn said(seq: u64) -> Item {
        item(
            seq,
            Entry::Said {
                speaker: Speaker::Operator {
                    id: OperatorId("o".into()),
                    role: RoleName("admin".into()),
                },
                parts: vec![Part::Text("go".into())],
                labels: Labels::default(),
            },
        )
    }
    fn call(id: &str, tool: &str, args: &str) -> Call {
        Call {
            id: CallId(id.into()),
            tool: tool.into(),
            args: Json(args.into()),
        }
    }
    fn turn(seq: u64, calls: Vec<Call>) -> Item {
        item(
            seq,
            Entry::Turn {
                text: "t".into(),
                reasoning: vec![],
                calls,
                usage: Usage::default(),
                model: "m".into(),
            },
        )
    }
    fn result(seq: u64, id: &str) -> Item {
        item(
            seq,
            Entry::Result {
                call: CallId(id.into()),
                status: Outcome::Ok,
                body: Blob([0; 32]),
                display: None,
                labels: Labels::default(),
                rules: vec![],
            },
        )
    }

    #[test]
    fn results_fold_into_the_tool_line_and_changes_close_the_turn() {
        let items = vec![
            said(0),
            turn(
                1,
                vec![
                    call("a", "read", r#"{"path":"src/a.rs"}"#),
                    call(
                        "b",
                        "edit",
                        r#"{"path":"src/a.rs","edits":[{"old_string":"x\ny","new_string":"z"}]}"#,
                    ),
                    call(
                        "c",
                        "write",
                        r#"{"path":".github/workflows/ci.yml","content":"on: push\n"}"#,
                    ),
                ],
            ),
            result(2, "a"),
            result(3, "b"),
            turn(
                4,
                vec![call(
                    "d",
                    "edit",
                    r#"{"path":"src/a.rs","edits":[{"old_string":"q","new_string":"r\ns"}]}"#,
                )],
            ),
            said(5),
        ];
        let r = rows(&items, true);
        assert_eq!(r.len(), 7, "{r:#?}");
        let Row::Tools { calls, .. } = &r[2] else {
            panic!("{r:#?}")
        };
        assert_eq!(calls[0].status, Some(Outcome::Ok));
        assert_eq!(calls[2].status, None);
        assert_eq!(tools_line(calls), "read · edit · write");
        let Row::Changes { files, seq } = &r[5] else {
            panic!("{r:#?}")
        };
        assert_eq!(*seq, Seq(4));
        assert_eq!((files[0].added, files[0].removed), (3, 3));
        assert!(files[1].autorun && !files[0].autorun);
        assert_eq!(changes_at(&items, Seq(4)).len(), 2);
        // While a turn runs, the open summary is not shown yet.
        assert!(
            rows(&items[..5], false)
                .iter()
                .all(|r| !matches!(r, Row::Changes { .. }))
        );
    }

    #[test]
    fn autorun_files_are_recognised() {
        for p in [
            "Makefile",
            "sub/package.json",
            ".git/hooks/pre-commit",
            "a/.github/workflows/x.yml",
            "build.rs",
        ] {
            assert!(autorun(p), "{p}");
        }
        for p in ["src/main.rs", "docs/Makefile.md", "builder.rs"] {
            assert!(!autorun(p), "{p}");
        }
    }
}
