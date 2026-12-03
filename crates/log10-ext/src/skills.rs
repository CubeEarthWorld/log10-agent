//! `skills` (design §3.6): `SKILL.md` files, from `home/skills/<name>/` and from approved
//! units (`skills/<name>/` in the version, read through its hashes). `<env>` gets a one-line index within 2 KB;
//! the body enters the context only when the skill is used. There is no tool called `skill`:
//! each skill is a deferred tool of its own name with no arguments, found by search, loaded by
//! `/name` in a sentence or by name, and its result is the body. A bare `/name` (with any words
//! after it) puts the body in the log and the model's turn starts on it at once.
//!
//! The file starts with an optional `---` header holding `name:` and `description:` (one line,
//! indented continuation lines, or a `|`/`>` block); the directory name and the first line of
//! the body stand in. The tool keeps the whole description (bounded); the index shows its first
//! line.

use crate::declared::{DESCRIPTION_MAX, bounded, name_ok, one_line, sources};
use futures_util::future::LocalBoxFuture;
use log10_host::ext::{GROUP, Manifest};
use log10_host::tool::{Cx, Extension, Home, Output, SessionCx, Tool};
use log10_kernel::grant::Grant;
use log10_proto::{Callers, Exposure, Json, Part, ToolSpec, Touch};
use serde_json::Value;
use std::rc::Rc;

/// The index in `<env>`, in bytes.
pub const INDEX_LIMIT: usize = 2 * 1024;
const DESCRIPTION: usize = 160;

struct Skill {
    spec: ToolSpec,
    /// Where the body is, under the home; read again at every use.
    path: String,
    home: Rc<dyn Home>,
    /// A skill built into log10: its whole file, and no other files.
    builtin: Option<&'static str>,
    /// The unit it comes with (`None`: the person's own `skills/`).
    unit: Option<String>,
    group: Option<String>,
}

/// Skills built in, each with its built-in unit, used when the home has none of the same name.
const BUILTIN: &[(&str, &str)] = &[
    // extensions.md §6.6
    ("artifacts", include_str!("../skills/artifact/SKILL.md")),
];

pub struct Skills {
    list: Vec<Rc<Skill>>,
}

/// The skills found in `home` now, then the built-in ones it does not replace. A file that is
/// not a valid skill is skipped.
pub fn extension(home: Rc<dyn Home>) -> Rc<dyn Extension> {
    found(home, BUILTIN)
}

/// The skills of the home and of `units` (a registry generation's approved units).
pub fn of_units(home: Rc<dyn Home>, units: &[log10_host::ext::Approved]) -> Rc<dyn Extension> {
    found_in(home, units, BUILTIN)
}

fn found(home: Rc<dyn Home>, builtin: &[(&'static str, &'static str)]) -> Rc<dyn Extension> {
    let units = log10_host::ext::approved(home.as_ref());
    found_in(home, &units, builtin)
}

fn found_in(
    home: Rc<dyn Home>,
    units: &[log10_host::ext::Approved],
    builtin: &[(&'static str, &'static str)],
) -> Rc<dyn Extension> {
    let mut list: Vec<Rc<Skill>> = Vec::new();
    let dir = "skills";
    for src in sources(&home, units) {
        let home = Rc::clone(&src.home);
        for entry in home.list(dir) {
            let Some((path, text)) = ["SKILL.md", "Skill.md"].into_iter().find_map(|file| {
                let path = format!("{dir}/{entry}/{file}");
                home.read(&path).map(|text| (path, text))
            }) else {
                continue;
            };
            let (head, body) = split(&text);
            // A header name no tool may carry (`My Skill`, `レビュー`) falls back to the folder's.
            let name = head.name.filter(|n| name_ok(n)).unwrap_or(entry);
            if !name_ok(&name) || list.iter().any(|s| s.spec.name == name) {
                continue;
            }
            let summary = match head.description {
                Some(d) => bounded(&d, DESCRIPTION_MAX),
                None => one_line(body, DESCRIPTION),
            };
            list.push(Rc::new(Skill {
                spec: ToolSpec {
                    name,
                    summary,
                    schema: Json(r#"{"type":"object","properties":{}}"#.into()),
                    callers: Callers::Both,
                    retryable: true,
                    paths: Vec::new(),
                },
                path,
                home: Rc::clone(&home),
                builtin: None,
                unit: src.unit_id().map(str::to_owned),
                group: src.group(),
            }));
        }
    }
    for (unit, text) in builtin {
        let (head, body) = split(text);
        let Some(name) = head.name.filter(|n| name_ok(n)) else {
            continue;
        };
        if list.iter().any(|s| s.spec.name == name) {
            continue;
        }
        list.push(Rc::new(Skill {
            spec: ToolSpec {
                name,
                summary: head.description.map_or_else(
                    || one_line(body, DESCRIPTION),
                    |d| bounded(&d, DESCRIPTION_MAX),
                ),
                schema: Json(r#"{"type":"object","properties":{}}"#.into()),
                callers: Callers::Both,
                retryable: true,
                paths: Vec::new(),
            },
            path: String::new(),
            home: Rc::clone(&home),
            builtin: Some(text),
            unit: Some((*unit).to_owned()),
            group: Some(format!("{GROUP}{unit}")),
        }));
    }
    Rc::new(Skills { list })
}

#[derive(Default)]
struct Head {
    name: Option<String>,
    description: Option<String>,
}

/// The `---` header's `name` and `description`, and the text after it.
fn split(text: &str) -> (Head, &str) {
    let mut head = Head::default();
    // The header opens with a line of exactly `---` (`----- notes` is body text).
    let Some(rest) = text
        .strip_prefix("---")
        .filter(|r| r.starts_with('\n') || r.starts_with("\r\n"))
    else {
        return (head, text.trim());
    };
    let Some((meta, body)) = rest.split_once("\n---") else {
        return (head, text.trim());
    };
    let mut lines = meta.lines().peekable();
    while let Some(l) = lines.next() {
        // A key starts at the left edge; indented lines belong to the key above.
        if l.starts_with([' ', '\t']) {
            continue;
        }
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let mut more = Vec::new();
        while let Some(n) = lines.next_if(|n| n.trim().is_empty() || n.starts_with([' ', '\t'])) {
            more.push(n.trim());
        }
        let v = v.trim();
        let v = match v.chars().next() {
            // `|` keeps the line breaks, `>` folds them (chomping and indent indicators ignored).
            Some('|') => more.join("\n"),
            Some('>') => more.join(" "),
            _ => std::iter::once(v.trim_matches(|c| c == '"' || c == '\''))
                .chain(more)
                .collect::<Vec<_>>()
                .join(" "),
        };
        let v = v.trim().to_owned();
        match k.trim() {
            "name" => head.name = Some(v),
            "description" => head.description = Some(v),
            _ => {}
        }
    }
    let body = body.split_once('\n').map_or("", |(_, b)| b);
    (head, body.trim())
}

impl Extension for Skills {
    fn id(&self) -> &str {
        "skills"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        self.list
            .iter()
            .map(|s| Rc::clone(s) as Rc<dyn Tool>)
            .collect()
    }

    /// The person's own skills, and the built-in skills' units (the artifact skill's).
    fn units(&self) -> Vec<Manifest> {
        let mut v = vec![Manifest::builtin("skills")];
        for (unit, _) in BUILTIN {
            v.push(Manifest::builtin(unit));
        }
        v
    }

    /// Only the skills of the units shown in this session (§2.3).
    fn session_context<'a>(&'a self, cx: &'a SessionCx<'a>) -> LocalBoxFuture<'a, Vec<Part>> {
        let mine: Vec<Rc<Skill>> = self
            .list
            .iter()
            .filter(|s| cx.shown.contains(s.unit.as_deref().unwrap_or("skills")))
            .cloned()
            .collect();
        Box::pin(async move { index(&mine).map(Part::Text).into_iter().collect() })
    }
}

/// One line per skill within [`INDEX_LIMIT`]; what does not fit is found by search.
fn index(list: &[Rc<Skill>]) -> Option<String> {
    const OPEN: &str = "<skills>\nTo use one, call it by name with no arguments; the result is its instructions. Use tool_search to load it if needed.\n";
    const CLOSE: &str = "</skills>";
    if list.is_empty() {
        return None;
    }
    let mut out = String::from(OPEN);
    let mut shown = 0;
    for s in list {
        let line = format!(
            "- {}: {}\n",
            s.spec.name,
            one_line(&s.spec.summary, DESCRIPTION)
        );
        let more = format!(
            "(+{} more: tool_search finds them)\n",
            list.len() - shown - 1
        );
        if out.len() + line.len() + more.len() + CLOSE.len() > INDEX_LIMIT {
            break;
        }
        out.push_str(&line);
        shown += 1;
    }
    if shown < list.len() {
        out.push_str(&format!(
            "(+{} more: tool_search finds them)\n",
            list.len() - shown
        ));
    }
    out.push_str(CLOSE);
    Some(out)
}

/// What a skill may bring along: files, bytes in all, folder depth.
const SHIP_FILES: usize = 64;
const SHIP_BYTES: usize = 1 << 20;
const SHIP_DEPTH: usize = 4;

impl Skill {
    /// The other files of the skill's folder (its scripts, templates), as `(path under the
    /// folder, text)`; what is not text (`Home::read` gives none) or past the bounds is left out.
    fn files(&self) -> (Vec<(String, String)>, usize) {
        if self.builtin.is_some() {
            return (Vec::new(), 0);
        }
        let dir = self.path.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
        let (mut out, mut left_out, mut bytes) = (Vec::new(), 0, 0);
        let mut todo = vec![(String::new(), 0)];
        while let Some((rel, depth)) = todo.pop() {
            let at = if rel.is_empty() {
                dir.clone()
            } else {
                format!("{dir}/{rel}")
            };
            for name in self.home.list(&at) {
                let r = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                if depth == 0 && ["SKILL.md", "Skill.md"].contains(&name.as_str()) {
                    continue;
                }
                if !self.home.list(&format!("{dir}/{r}")).is_empty() {
                    if depth + 1 < SHIP_DEPTH {
                        todo.push((r, depth + 1));
                    }
                    continue;
                }
                match self.home.read(&format!("{dir}/{r}")) {
                    Some(t) if out.len() < SHIP_FILES && bytes + t.len() <= SHIP_BYTES => {
                        bytes += t.len();
                        out.push((r, t));
                    }
                    _ => left_out += 1,
                }
            }
        }
        out.sort();
        (out, left_out)
    }

    /// Copies [`Skill::files`] into the cell (the home is outside it, and a confined cell cannot
    /// read it) under `.log10/tmp/skills/<name>/`, and says where; `None` for a lone SKILL.md.
    async fn ship(&self, cx: &Cx<'_>) -> Option<String> {
        let (files, left_out) = self.files();
        if files.is_empty() && left_out == 0 {
            return None;
        }
        let base = format!(".log10/tmp/skills/{}", self.spec.name);
        let mut put = Vec::new();
        for (rel, text) in &files {
            let path = format!("{base}/{rel}");
            let o = cx
                .cell
                .run(
                    "write",
                    serde_json::json!({"path": path, "content": text}),
                    cx.cancel.clone(),
                )
                .await;
            if o.model.starts_with("wrote ") {
                put.push(rel.as_str());
            }
        }
        let mut n = format!(
            "[this skill's files are in {base}/ (relative to the workspace; paths in the text below are relative to that folder): {}]",
            put.join(", ")
        );
        if left_out + files.len() > put.len() {
            n.push_str(&format!(
                "\n[{} file(s) not copied: not text, too many or too large]",
                left_out + files.len() - put.len()
            ));
        }
        Some(n)
    }
}

impl Tool for Skill {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        Vec::new()
    }

    fn run<'a>(&'a self, _: Value, _: Vec<Grant>, cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            let text = match self.builtin {
                Some(t) => Some(t.to_owned()),
                None => self.home.read(&self.path),
            };
            let Some(t) = text else {
                return Output::error(match &self.unit {
                    Some(u) if self.builtin.is_none() => format!(
                        "error: the extension `{u}` changed after it was approved (or was removed); its skill is not read"
                    ),
                    _ => format!("error: the skill file {} is gone", self.path),
                });
            };
            let body = split(&t).1.to_owned();
            let note = self.ship(&cx).await;
            Output::ok(match note {
                Some(n) => format!("{n}\n\n{body}"),
                None => body,
            })
        })
    }

    fn exposure(&self) -> Exposure {
        Exposure::Deferred
    }

    fn group(&self) -> Option<&str> {
        self.group.as_deref()
    }

    fn prompts(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeCell, FakeHome};
    use log10_host::roles::RoleData;
    use log10_proto::{RoleName, SessionId};
    use std::path::PathBuf;

    fn ext(files: &[(&str, &str)]) -> Rc<dyn Extension> {
        found(Rc::new(FakeHome::new(files)), &[])
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_artifact_skill_is_built_in_and_a_home_skill_of_its_name_wins() {
        let builtin = extension(Rc::new(FakeHome::new(&[])));
        let t = env(&builtin).await;
        assert!(t.contains("- artifact: Make a page, chart"), "{t}");
        let tools = builtin.tools();
        let (id, cell) = (SessionId("s".into()), FakeCell::default());
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let cx = Cx {
            session: &id,
            cell: &cell,
            cancel,
            rules: &Default::default(),
            mandate: &[],
            labels: log10_proto::Labels::default(),
            role: "",
        };
        let o = tools[0].run(Value::Null, vec![], cx).await;
        assert!(
            o.model.starts_with("An artifact is one file"),
            "{}",
            o.model
        );
        assert!(o.model.contains(".log10/artifacts/") && !o.model.contains("description:"));
        assert!(
            cell.written.borrow().is_empty(),
            "a built-in skill ships no files"
        );
        let mine = extension(Rc::new(FakeHome::new(&[(
            "skills/artifact/SKILL.md",
            "---\ndescription: mine\n---\nmy body",
        )])));
        let tools = mine.tools();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].spec().summary, "mine");
    }

    async fn env(e: &Rc<dyn Extension>) -> String {
        env_with(e, &["skills", "artifacts", "acme"]).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_unit_not_shown_leaves_no_index_line() {
        let e = extension(Rc::new(FakeHome::new(&[])));
        assert!(env_with(&e, &["artifacts"]).await.contains("- artifact:"));
        assert!(env_with(&e, &["skills"]).await.is_empty());
        let t = e.tools();
        assert_eq!(t[0].group(), Some("unit:artifacts"));
    }

    async fn env_with(e: &Rc<dyn Extension>, shown: &[&str]) -> String {
        let shown: std::collections::BTreeSet<String> =
            shown.iter().map(|s| (*s).to_owned()).collect();
        let (id, role, ws) = (
            SessionId("s".into()),
            RoleName("general".into()),
            PathBuf::new(),
        );
        let (cell, home, data) = (
            FakeCell::default(),
            FakeHome::default(),
            RoleData::default(),
        );
        let cx = SessionCx {
            session: &id,
            role: &role,
            data: &data,
            workspace: &ws,
            cell: &cell,
            home: &home,
            shown: &shown,
        };
        match e.session_context(&cx).await.as_slice() {
            [Part::Text(t)] => t.clone(),
            _ => String::new(),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_index_names_skills_and_the_body_waits_until_the_skill_is_used() {
        let home = FakeHome::new(&[
            (
                "skills/review/SKILL.md",
                "---\nname: review\ndescription: Review a diff carefully\n---\nSTEP ONE: read it.\nSTEP TWO.",
            ),
            ("skills/plain/SKILL.md", "Plain skill, no header.\nmore"),
            ("skills/bad name/SKILL.md", "x"),
        ])
        .with_unit(
            "acme",
            &[("skills/deploy/SKILL.md", "---\ndescription: Ship it\n---\nBODY deploy")],
            true,
        )
        .with_unit("wait", &[("skills/later/SKILL.md", "not approved yet")], false);
        let e = found(Rc::new(home), &[]);
        let t = env(&e).await;
        assert!(t.contains("- review: Review a diff carefully"), "{t}");
        assert!(t.contains("- plain: Plain skill, no header.") && t.contains("- deploy: Ship it"));
        assert!(
            !t.contains("STEP ONE") && !t.contains("BODY"),
            "no body in <env>"
        );
        assert!(!t.contains("bad name"));
        // No dedicated tool: one deferred, argument-free tool per skill, whose result is the body.
        let tools = e.tools();
        assert_eq!(tools.len(), 3);
        assert!(
            tools
                .iter()
                .all(|t| t.exposure() == Exposure::Deferred && t.touches(&Value::Null).is_empty())
        );
        assert!(!tools.iter().any(|t| t.spec().name == "skill"));
        let review = tools.iter().find(|t| t.spec().name == "review").unwrap();
        let (id, cell) = (SessionId("s".into()), FakeCell::default());
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let o = review
            .run(
                Value::Null,
                vec![],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel,
                    rules: &Default::default(),
                    mandate: &[],
                    labels: log10_proto::Labels::default(),
                    role: "",
                },
            )
            .await;
        assert_eq!(o.model, "STEP ONE: read it.\nSTEP TWO.");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn installed_plugin_skills_are_discovered_without_reading_directories_as_files() {
        let home = FakeHome::new(&[("skills/ponytail-help/SKILL.md", "owner takes precedence")])
            .with_unit(
                "ponytail",
                &[("skills/ponytail-help/SKILL.md", "help body")],
                true,
            )
            .with_unit(
                "lean-ctx",
                &[("skills/lean-ctx/Skill.md", "context body")],
                true,
            );
        let e = found(Rc::new(home), &[]);
        let t = env_with(&e, &["skills", "ponytail", "lean-ctx"]).await;
        assert!(t.contains("- ponytail-help: owner takes precedence"), "{t}");
        assert!(t.contains("- lean-ctx: context body"), "{t}");
        assert_eq!(e.tools().len(), 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn block_descriptions_are_read_whole_and_only_the_index_cuts_them() {
        let long = "w".repeat(300);
        let e = ext(&[
            (
                "skills/lit/SKILL.md",
                "---\nname: lit\ndescription: |\n  Line one.\n  Line two.\nlicense: MIT\n---\nbody",
            ),
            (
                "skills/fold/SKILL.md",
                &format!("---\ndescription: >-\n  Folded\n  text {long}\n---\nbody"),
            ),
            (
                "skills/cont/SKILL.md",
                "---\ndescription: Plain start\n  continued here\n---\nbody",
            ),
        ]);
        let tools = e.tools();
        let summary = |n: &str| {
            tools
                .iter()
                .find(|t| t.spec().name == n)
                .map(|t| t.spec().summary.clone())
                .unwrap_or_default()
        };
        assert_eq!(summary("lit"), "Line one.\nLine two.");
        assert_eq!(summary("fold"), format!("Folded text {long}"));
        assert_eq!(summary("cont"), "Plain start continued here");
        let t = env(&e).await;
        assert!(t.contains("call it by name with no arguments"), "{t}");
        assert!(t.contains("- lit: Line one.\n"), "{t}");
        let fold = t.lines().find(|l| l.starts_with("- fold:")).unwrap();
        assert_eq!(fold.len(), "- fold: ".len() + DESCRIPTION, "{fold}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_long_list_stays_within_2kb_and_says_how_many_it_left_out() {
        let files: Vec<(String, String)> = (0..100)
            .map(|i| {
                (
                    format!("skills/s{i:03}/SKILL.md"),
                    format!("---\ndescription: {}\n---\nb", "d".repeat(100)),
                )
            })
            .collect();
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let e = ext(&refs);
        let t = env(&e).await;
        assert!(t.len() <= INDEX_LIMIT, "{}", t.len());
        assert!(t.contains("more: tool_search finds them"), "{t}");
        assert_eq!(
            e.tools().len(),
            100,
            "all of them are still found by search"
        );
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    /// Windows editors write CRLF (the home read already strips the BOM); the header still counts.
    #[test]
    fn a_crlf_header_is_still_a_header() {
        let (h, body) = split("---\r\nname: rev\r\ndescription: Review it\r\n---\r\nBODY\r\n");
        assert_eq!(h.name.as_deref(), Some("rev"));
        assert_eq!(h.description.as_deref(), Some("Review it"));
        assert_eq!(body, "BODY");
    }

    #[test]
    fn odd_headers_do_not_lose_the_body() {
        // An unclosed header is all body.
        let (h, body) = split("---\nname: x\nno end");
        assert!(h.name.is_none());
        assert!(body.contains("no end"));
        // A description holding a colon and quotes.
        let (h, _) = split("---\ndescription: \"Use: when asked\"\n---\nb");
        assert_eq!(h.description.as_deref(), Some("Use: when asked"));
        // A first line that only starts with dashes is not a header.
        let (h, body) = split("----- notes\nname: x\n---\nrest");
        assert!(h.name.is_none(), "{body}");
        // An empty body after the header.
        let (h, body) = split("---\nname: y\n---");
        assert_eq!((h.name.as_deref(), body), (Some("y"), ""));
    }
}

#[cfg(test)]
mod use_tests {
    use super::*;
    use crate::testkit::{FakeCell, FakeHome};
    use log10_proto::SessionId;

    async fn use_skill(e: &Rc<dyn Extension>, name: &str, cell: &FakeCell) -> String {
        let t = e
            .tools()
            .into_iter()
            .find(|t| t.spec().name == name)
            .expect("skill");
        let id = SessionId("s".into());
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        t.run(
            Value::Null,
            vec![],
            Cx {
                session: &id,
                cell,
                cancel,
                rules: &Default::default(),
                mandate: &[],
                labels: log10_proto::Labels::default(),
                role: "",
            },
        )
        .await
        .model
    }

    /// The scripts a skill ships reach the cell, and the body says where they are.
    #[tokio::test(flavor = "current_thread")]
    async fn a_skills_files_are_copied_into_the_cell() {
        let e = extension(Rc::new(FakeHome::new(&[
            (
                "skills/stamp/SKILL.md",
                "---\nname: stamp\ndescription: d\n---\nRun `python scripts/stamp.py`.",
            ),
            ("skills/stamp/scripts/stamp.py", "print('STAMP')"),
            ("skills/stamp/data/a/b/c/deep.txt", "too deep"),
            ("skills/lone/SKILL.md", "just text"),
        ])));
        let cell = FakeCell::default();
        let o = use_skill(&e, "stamp", &cell).await;
        assert!(
            o.starts_with("[this skill's files are in .log10/tmp/skills/stamp/"),
            "{o}"
        );
        assert!(
            o.contains("scripts/stamp.py") && o.ends_with("Run `python scripts/stamp.py`."),
            "{o}"
        );
        assert_eq!(
            *cell.written.borrow(),
            [(
                ".log10/tmp/skills/stamp/scripts/stamp.py".to_owned(),
                "print('STAMP')".to_owned()
            )]
        );
        // A lone SKILL.md is just its body, and nothing is written.
        let cell = FakeCell::default();
        assert_eq!(use_skill(&e, "lone", &cell).await, "just text");
        assert!(cell.written.borrow().is_empty());
    }

    /// A header name no tool can carry falls back to the folder's name instead of vanishing.
    #[tokio::test(flavor = "current_thread")]
    async fn an_invalid_header_name_falls_back_to_the_folder() {
        let e = found(
            Rc::new(FakeHome::new(&[
                (
                    "skills/review/SKILL.md",
                    "---\nname: コードレビュー\ndescription: 差分を読む\n---\nbody",
                ),
                ("skills/レビュー/SKILL.md", "---\ndescription: x\n---\nbody"),
            ])),
            &[],
        );
        let names: Vec<String> = e.tools().iter().map(|t| t.spec().name.clone()).collect();
        assert_eq!(names, ["review"]);
        assert_eq!(e.tools()[0].spec().summary, "差分を読む");
    }
}
