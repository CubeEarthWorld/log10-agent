//! `files` (design §3.6): read, edit, write, bash, grep and glob, each a thin port to the cell
//! executor. Schemas come from `log10_cell::definitions_with` so the model and the executor agree
//! on the arguments. read/edit/write/bash are shown whole (the fixed prefix, ≤ 1.3 KB); grep and
//! glob are found by search.
//!
//! Touches name the path, so the planner runs reads, and writes to different files, at once;
//! `bash` can reach anything in the cell and is one `cell:` Change.

use futures_util::future::LocalBoxFuture;
use log10_host::tool::{Cx, Extension, Output, SessionCx, Tool};
use log10_kernel::grant::Grant;
use log10_proto::{
    Callers, Class, Entry, Exposure, Json, Outcome, Part, SessionId, Target, ToolSpec, Touch,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What `read` returned, by (session, arguments): a hash of the body the model got whole.
type Seen = RefCell<HashMap<(String, String), blake3::Hash>>;

/// Body of a read whose result equals one still in the model's context (design §3.13 item 3).
pub const UNCHANGED: &str =
    "[unchanged since your last read with these arguments; that content is still above]";

/// The one sentence the model gets about `tool` (the fixed prefix has a token budget).
const TOOL_NOTE: &str = "your other tools are not commands, but `tool NAME key=value` (or `tool NAME '{json}'`) runs one from a command and prints its result: pipe, loop or branch on results there instead of spending a round on each";

#[derive(Default)]
pub struct Files {
    seen: Rc<Seen>,
    confined: bool,
}

/// The extension as the Host registers it. `confined` is true when tools run inside an OS cell.
pub fn extension(confined: bool) -> Rc<dyn Extension> {
    Rc::new(Files {
        seen: Rc::default(),
        confined,
    })
}

impl Extension for Files {
    fn id(&self) -> &str {
        "files"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let defs = log10_cell::definitions_with(&["grep", "glob"]);
        let Some(list) = defs.as_array() else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|d| {
                let name = d.get("name")?.as_str()?;
                let summary = d.get("description")?.as_str()?;
                let schema = d.get("parameters")?;
                let reads = matches!(name, "read" | "grep" | "glob");
                Some(Rc::new(FileTool {
                    spec: ToolSpec {
                        name: name.to_owned(),
                        summary: summary.to_owned(),
                        schema: Json(schema.to_string()),
                        callers: Callers::Both,
                        retryable: reads,
                        paths: if name == "bash" {
                            Vec::new()
                        } else {
                            vec!["path".into()]
                        },
                    },
                    exposure: if matches!(name, "grep" | "glob") {
                        Exposure::Deferred
                    } else {
                        Exposure::Direct
                    },
                    seen: Rc::clone(&self.seen),
                }) as Rc<dyn Tool>)
            })
            .collect()
    }

    /// The shell note and `<files>`, the workspace's top levels read through the cell; only for
    /// a role that lists `files`, and the scratch note only when the listing came.
    fn session_context<'a>(&'a self, cx: &'a SessionCx<'a>) -> LocalBoxFuture<'a, Vec<Part>> {
        Box::pin(async move {
            if !cx.data.extensions.iter().any(|x| x == "files") {
                return Vec::new();
            }
            let (_keep, rx) = tokio::sync::watch::channel(false);
            let list = cx.cell.run("list", json!({}), rx);
            // A hung mount must not block the session's start.
            let o = tokio::time::timeout(std::time::Duration::from_secs(2), list).await;
            let Some(files) = o.ok().and_then(|o| listing(&o.model)) else {
                return self.note(false).into_iter().collect();
            };
            self.note(true)
                .into_iter()
                .chain([Part::Text(files)])
                .collect()
        })
    }

    /// A fold drops earlier results from the context: their reads are no longer "above".
    /// Ending a session also drops its per-session read cache.
    fn on_entry(&self, session: &SessionId, entry: &Entry) {
        if matches!(entry, Entry::Fold { .. })
            || matches!(entry.admin(), Some(log10_proto::Admin::End { .. }))
        {
            self.seen.borrow_mut().retain(|(s, _), _| *s != session.0);
        }
    }
}

impl Files {
    /// The shell's facts the model needs beyond `<env>`'s `shell=` (C5: brush in the cell), and,
    /// with `scratch`, the scratch place (`Tools::new` makes it).
    fn note(&self, scratch: bool) -> Option<Part> {
        let note = log10_cell::Shell::for_cell(self.confined).note();
        let scratch =
            scratch.then_some("scratch=.log10/tmp (not part of the project; no cleanup needed)");
        let tool = log10_cell::tool_command().then_some(TOOL_NOTE);
        let text = [note, scratch, tool]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; ");
        (!text.is_empty()).then(|| Part::Text(format!("<shell>{text}</shell>")))
    }
}

struct FileTool {
    spec: ToolSpec,
    exposure: Exposure,
    seen: Rc<Seen>,
}

impl FileTool {
    /// A read equal to the last one with the same arguments, while that one is still in the
    /// context whole (no fold since, not cut by shaping), becomes [`UNCHANGED`].
    fn unchanged(&self, session: &SessionId, args: &Value, mut out: Output) -> Output {
        let key = (session.0.clone(), args.to_string());
        let mut seen = self.seen.borrow_mut();
        if out.status != Outcome::Ok
            || out.model.len() > log10_host::shape::LIMIT
            || !out.attachments.is_empty()
        {
            seen.remove(&key);
            return out;
        }
        let h = blake3::hash(out.model.as_bytes());
        if seen.insert(key, h) == Some(h) {
            out.model = UNCHANGED.to_owned();
        }
        out
    }
}

impl Tool for FileTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, args: &Value) -> Vec<Touch> {
        let (target, class) = match self.spec.name.as_str() {
            // A command can reach anything in the cell: one barrier touch for the whole of it.
            "bash" => (Target("cell:".into()), Class::Change),
            "read" | "grep" | "glob" => (path_target(args), Class::Read),
            _ => (path_target(args), Class::Change),
        };
        vec![Touch { target, class }]
    }

    fn run<'a>(
        &'a self,
        args: Value,
        _grants: Vec<Grant>,
        cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            let o = cx.cell.run(&self.spec.name, args.clone(), cx.cancel).await;
            let out = Output::from_cell(o);
            if self.spec.name == "read" {
                self.unchanged(cx.session, &args, out)
            } else {
                out
            }
        })
    }

    fn exposure(&self) -> Exposure {
        self.exposure
    }

    /// bash may ask for up to 1800 s (`log10_cell::bash`); the backstop sits just past it.
    fn deadline(&self) -> Option<std::time::Duration> {
        (self.spec.name == "bash")
            .then_some(std::time::Duration::from_secs(1860))
            .or(Some(log10_host::tool::DEADLINE))
    }
}

/// Most bytes of `<files>`, tags included.
const LISTING_BUDGET: usize = 1024;

/// `<files>` from the cell's `list` (one `name` or `name/` per line, a directory followed by its
/// children as `dir/child`): the top level, closed directories with their entry count, then as
/// many directories opened (children indented) as fit, in name order. `None` when there is
/// nothing to show or the cell failed.
fn listing(raw: &str) -> Option<String> {
    if raw.starts_with("error:") {
        return None;
    }
    // (line as the cell gave it, children)
    let mut top: Vec<(&str, Vec<&str>)> = Vec::new();
    for l in raw.lines().filter(|l| !l.is_empty()) {
        match (l.trim_end_matches('/').split_once('/'), top.last_mut()) {
            (Some(_), Some((_, kids))) => kids.push(l.split_once('/').map_or(l, |x| x.1)),
            _ => top.push((l, Vec::new())),
        }
    }
    let wrap = |body: &str| format!("<files>\n{body}\n</files>");
    let render = |open: &[bool]| {
        let mut lines = Vec::new();
        for ((name, kids), open) in top.iter().zip(open) {
            match (name.ends_with('/'), open) {
                (false, _) => lines.push((*name).to_owned()),
                (true, false) => lines.push(format!("{name} ({})", kids.len())),
                (true, true) => {
                    lines.push((*name).to_owned());
                    lines.extend(kids.iter().map(|k| format!("  {k}")));
                }
            }
        }
        lines
    };
    let mut open = vec![false; top.len()];
    let mut lines = render(&open);
    if lines.is_empty() {
        return None;
    }
    if wrap(&lines.join("\n")).len() > LISTING_BUDGET {
        // Even the top level is too long: as many entries as fit, then a marker.
        let room = LISTING_BUDGET - wrap("...").len() - 1;
        let mut used = 0;
        lines.retain(|l| {
            used += l.len() + 1;
            used <= room
        });
        lines.push("...".into());
        return Some(wrap(&lines.join("\n")));
    }
    for (i, (name, kids)) in top.iter().enumerate() {
        if name.ends_with('/') && !kids.is_empty() {
            let set = |open: &mut Vec<bool>, v| open.get_mut(i).map(|o| *o = v);
            set(&mut open, true);
            if wrap(&render(&open).join("\n")).len() > LISTING_BUDGET {
                set(&mut open, false);
            }
        }
    }
    Some(wrap(&render(&open).join("\n")))
}

/// A missing path widens to the whole cell, so the planner still sees a barrier.
fn path_target(args: &Value) -> Target {
    let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
    Target(format!("cell:{path}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;
    use log10_host::cell::Cell;
    use log10_host::error::Error;
    use log10_kernel::batch;
    use serde_json::json;
    use tokio::sync::watch;

    fn tool(f: &Files, name: &str) -> Rc<dyn Tool> {
        f.tools()
            .into_iter()
            .find(|t| t.spec().name == name)
            .unwrap()
    }

    #[test]
    fn six_tools_four_shown_within_the_fixed_prefix_budget() {
        let f = Files::default();
        let tools = f.tools();
        let names: Vec<_> = tools.iter().map(|t| t.spec().name.clone()).collect();
        assert_eq!(names, ["read", "grep", "glob", "edit", "write", "bash"]);
        let mut direct = Vec::new();
        for t in &tools {
            let s = t.spec();
            assert_eq!(s.callers, Callers::Both);
            let v: Value = serde_json::from_str(&s.schema.0).unwrap();
            assert_eq!(v.get("type").and_then(Value::as_str), Some("object"));
            if t.exposure() == Exposure::Direct {
                let def = json!({"name": s.name, "description": s.summary, "parameters": v});
                direct.push(def);
            }
        }
        let bytes = Value::Array(direct).to_string().len();
        assert!(bytes <= 1300, "direct definitions are {bytes} bytes");
        assert_eq!(f.id(), "files");
    }

    #[test]
    fn touches_let_reads_and_different_files_run_together() {
        let f = Files::default();
        let t = |name: &str, args: Value| tool(&f, name).touches(&args);
        let want = |target: &str, class| {
            vec![Touch {
                target: Target(target.into()),
                class,
            }]
        };
        assert_eq!(t("read", json!({"path": "a"})), want("cell:a", Class::Read));
        assert_eq!(
            t("grep", json!({"pattern": "x"})),
            want("cell:", Class::Read)
        );
        assert_eq!(
            t("edit", json!({"path": "a"})),
            want("cell:a", Class::Change)
        );
        assert_eq!(
            t("bash", json!({"command": "ls"})),
            want("cell:", Class::Change)
        );
        // Two reads, then writes to two files: two groups; bash is its own.
        let plan = batch::plan(&[
            t("read", json!({"path": "a"})),
            t("glob", json!({"pattern": "*"})),
            t("write", json!({"path": "a"})),
            t("write", json!({"path": "b"})),
            t("bash", json!({"command": "ls"})),
        ]);
        let sizes: Vec<usize> = plan.iter().map(|g| g.len()).collect();
        assert_eq!(sizes, [2, 2, 1]);
        for n in ["read", "grep", "glob"] {
            assert!(tool(&f, n).spec().retryable, "{n}");
        }
        for n in ["edit", "write", "bash"] {
            assert!(!tool(&f, n).spec().retryable, "{n}");
        }
    }

    #[test]
    fn the_listing_opens_what_fits_counts_the_rest_and_stays_within_budget() {
        let raw = "Cargo.toml\nbig/\nbig/a\nbig/b\nsrc/\nsrc/lib.rs\nsrc/sub/\nz/";
        let l = listing(raw).unwrap();
        assert_eq!(
            l,
            "<files>\nCargo.toml\nbig/\n  a\n  b\nsrc/\n  lib.rs\n  sub/\nz/ (0)\n</files>"
        );
        assert_eq!(listing(raw), Some(l), "same input, same bytes");
        // Too many children for the budget: the directory stays closed and shows its count.
        let many: String = (0..200).map(|i| format!("d/file{i:03}\n")).collect();
        let l = listing(&format!("a.txt\nd/\n{many}e/\ne/x")).unwrap();
        assert!(l.contains("d/ (200)") && l.contains("e/\n  x"), "{l}");
        assert!(l.len() <= LISTING_BUDGET);
        // Too many top-level entries: cut with a marker, still within budget.
        let top: String = (0..500).map(|i| format!("file{i:03}.txt\n")).collect();
        let l = listing(&top).unwrap();
        assert!(
            l.len() <= LISTING_BUDGET && l.contains("file000.txt\n"),
            "{l}"
        );
        assert!(l.ends_with("...\n</files>"), "{l}");
        // Nothing to show, or the cell failed: no part.
        assert_eq!(listing(""), None);
        assert_eq!(listing("error: boom"), None);
    }

    async fn first_message(role: &str, extensions: &[&str], list: &[(&str, &str)]) -> String {
        let (id, role) = (SessionId("s".into()), log10_proto::RoleName(role.into()));
        let ws = std::path::PathBuf::new();
        let cell = crate::testkit::FakeCell::new("/w", list);
        let home = crate::testkit::FakeHome::default();
        let data = log10_host::roles::RoleData {
            extensions: extensions.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        };
        let cx = SessionCx {
            session: &id,
            role: &role,
            data: &data,
            workspace: &ws,
            cell: &cell,
            home: &home,
            shown: &std::collections::BTreeSet::new(),
        };
        let parts = Files::default().session_context(&cx).await;
        format!("{parts:?}")
    }

    #[tokio::test(flavor = "current_thread")]
    async fn files_and_scratch_text_only_for_a_role_with_files_and_a_list_that_worked() {
        let ok = [("<list>", "a.txt\nsrc/")];
        let t = first_message("code", &["files"], &ok).await;
        assert!(t.contains("<files>") && t.contains("scratch="), "{t}");
        // A role without `files` (the lead) gets neither.
        let t = first_message("lead", &["lead"], &ok).await;
        assert!(!t.contains("<files>") && !t.contains("scratch="), "{t}");
        // A failing `list` gives no `<files>` and no scratch note.
        let t = first_message("code", &["files"], &[]).await;
        assert!(!t.contains("<files>") && !t.contains("scratch="), "{t}");
    }

    /// A cell whose `read` answers the current `body`.
    struct Body(RefCell<String>);

    impl Cell for Body {
        fn root(&self) -> &str {
            "/w"
        }

        fn run<'a>(
            &'a self,
            _: &'a str,
            _: Value,
            _: watch::Receiver<bool>,
        ) -> LocalBoxFuture<'a, log10_cell::Output> {
            Box::pin(async move {
                log10_cell::Output {
                    model: self.0.borrow().clone(),
                    ..Default::default()
                }
            })
        }

        fn spill<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
        ) -> LocalBoxFuture<'a, Result<String, Error>> {
            Box::pin(async { Err(Error::Cell("no".into())) })
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_reread_is_unchanged_only_while_the_content_is_in_context() {
        let f = Files::default();
        let read = tool(&f, "read");
        let cell = Body(RefCell::new("one".into()));
        let (s1, s2) = (SessionId("s1".into()), SessionId("s2".into()));
        async fn run(read: &dyn Tool, cell: &Body, s: &SessionId, args: Value) -> String {
            let cx = Cx {
                session: s,
                cell,
                cancel: watch::channel(false).1,
                rules: &Default::default(),
                mandate: &[],
                labels: log10_proto::Labels::default(),
                role: "",
            };
            read.run(args, Vec::new(), cx).await.model
        }
        let go = |s, args| run(read.as_ref(), &cell, s, args);
        let a = json!({"path": "a.txt"});
        assert_eq!(go(&s1, a.clone()).await, "one");
        assert_eq!(go(&s1, a.clone()).await, UNCHANGED);
        // Other arguments or another session saw nothing yet.
        assert_eq!(go(&s1, json!({"path": "a.txt", "offset": 1})).await, "one");
        assert_eq!(go(&s2, a.clone()).await, "one");
        // Changed content is sent whole.
        *cell.0.borrow_mut() = "two".into();
        assert_eq!(go(&s1, a.clone()).await, "two");
        // A fold of s1 forgets s1 only.
        f.on_entry(
            &s1,
            &Entry::Fold {
                summary: "x".into(),
            },
        );
        assert_eq!(go(&s1, a.clone()).await, "two");
        assert_eq!(go(&s1, a.clone()).await, UNCHANGED);
        // A body the shaping would cut is never answered "unchanged".
        *cell.0.borrow_mut() = "x".repeat(log10_host::shape::LIMIT + 1);
        go(&s1, a.clone()).await;
        assert_ne!(go(&s1, a).await, UNCHANGED);
    }
}
