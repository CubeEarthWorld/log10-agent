//! The two traits everything else is built from (design §3.6): a `Tool` declares what it is and
//! what one call touches; an `Extension` contributes tools. The Host's core knows no tool by name.

use crate::cell::Cell;
use crate::error::Error;
use futures_util::future::LocalBoxFuture;
use log10_kernel::grant::Grant;
use log10_kernel::seal::Operator;
use log10_proto::{
    Blob, Call, Exposure, Labels, Mode, Outcome, Part, Permit, RoleName, SessionId, ToolSpec, Touch,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::rc::Rc;
use tokio::sync::watch;

/// One call's result. `model` goes to the model (after [`crate::shape::shape`]), `display` to
/// screens only. `labels` are added to what the call's touches already imply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub status: Outcome,
    pub model: String,
    pub display: Option<String>,
    pub labels: Labels,
    /// The turn ends after this response's calls, with no further model round (a leader that
    /// handed over a plan, a question to a person).
    pub end_turn: bool,
    /// Files the result carries (a screenshot): (media type, bytes). A model that reads the
    /// type gets them after the round's results; another is told they were left out.
    pub attachments: Vec<(String, Vec<u8>)>,
}

impl Output {
    pub fn ok(model: impl Into<String>) -> Self {
        Self {
            status: Outcome::Ok,
            model: model.into(),
            display: None,
            labels: Labels::default(),
            end_turn: false,
            attachments: Vec::new(),
        }
    }

    pub fn error(model: impl Into<String>) -> Self {
        Self {
            status: Outcome::Error,
            ..Self::ok(model)
        }
    }

    /// A cell executor's answer: a non-zero exit or an `error:` body is an error.
    pub fn from_cell(o: log10_cell::Output) -> Self {
        let bad = o.exit.is_some_and(|x| x != 0) || o.model.starts_with("error:");
        Self {
            status: if bad { Outcome::Error } else { Outcome::Ok },
            model: o.model,
            display: o.display,
            labels: Labels::default(),
            end_turn: false,
            attachments: o.attachments,
        }
    }
}

/// What a running call may use: its session's cell and the session's cancel signal, and the
/// rules its gate reads (to compute labels that hold under them, as long-term memory does).
pub struct Cx<'a> {
    pub session: &'a SessionId,
    pub cell: &'a dyn Cell,
    pub cancel: watch::Receiver<bool>,
    /// The session's rules: settings, role, and its and its root's answers. Extension votes are
    /// cast per touch and name no labels, so they are not here.
    pub rules: &'a log10_kernel::decide::Rules,
    /// The session's mandate's rules (a child's tightening rules; a root has none).
    pub mandate: &'a [log10_proto::Rule],
    /// The session's labels at this call (its log's and what is in flight), from the Host: an
    /// extension keeps no copy of its own, which a resumed session would not refill.
    pub labels: Labels,
    /// The session's role, as its config records it.
    pub role: &'a str,
}

/// Files under the user's home directory, the one place besides the cell an extension reads from
/// (extensions never touch the file system themselves). Paths are relative to the home and may
/// not leave it.
pub trait Home {
    fn read(&self, rel: &str) -> Option<String>;
    /// A file's bytes as stored (an installed unit's files are checked against their hashes).
    fn read_bytes(&self, _rel: &str) -> Option<Vec<u8>> {
        None
    }
    /// The names (not paths) in a directory, sorted; empty when it does not exist.
    fn list(&self, rel: &str) -> Vec<String>;
    /// Replaces a file (whole, or not at all). Only the Host's own state goes through this (an
    /// approval), never anything a model said; a read-only home refuses.
    fn write(&self, _rel: &str, _text: &str) -> Result<(), String> {
        Err("this home is read-only".into())
    }
    /// The folder, for a home on the file system: the state table is written under its lock.
    fn root(&self) -> Option<&std::path::Path> {
        None
    }
}

/// A home file as text: UTF-8 without the byte-order mark Windows editors (Notepad) put first.
/// Every read of a person-written home file (settings, roles, models, providers, skills,
/// instructions, commands) goes through here, so none of them sees the mark.
pub fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    let body = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&bytes);
    String::from_utf8(body.to_vec())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// [`Home`] on the file system.
pub struct FsHome(pub std::path::PathBuf);

impl FsHome {
    fn path(&self, rel: &str) -> Option<std::path::PathBuf> {
        let ok = std::path::Path::new(rel)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
        ok.then(|| self.0.join(rel))
    }
}

impl Home for FsHome {
    fn read(&self, rel: &str) -> Option<String> {
        read_text(&self.path(rel)?).ok()
    }

    fn read_bytes(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path(rel)?).ok()
    }

    fn write(&self, rel: &str, text: &str) -> Result<(), String> {
        let p = self.path(rel).ok_or("bad path")?;
        let fail = |e: std::io::Error| format!("{rel}: {}", e.kind());
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(fail)?;
        }
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, text).map_err(fail)?;
        std::fs::rename(&tmp, &p).map_err(fail)
    }

    fn root(&self) -> Option<&std::path::Path> {
        Some(&self.0)
    }

    fn list(&self, rel: &str) -> Vec<String> {
        let Some(d) = self.path(rel).and_then(|p| std::fs::read_dir(p).ok()) else {
            return Vec::new();
        };
        let mut v: Vec<String> = d
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        v.sort();
        v
    }
}

/// Blob bodies, for an extension that reworks an attachment.
pub trait Blobs {
    fn get<'a>(&'a self, b: &'a Blob) -> LocalBoxFuture<'a, Result<Vec<u8>, Error>>;
    fn put<'a>(&'a self, bytes: &'a [u8]) -> LocalBoxFuture<'a, Result<Blob, Error>>;
}

/// What an extension sees of an attachment on its way into a session.
pub struct AdmitCx<'a> {
    pub session: &'a SessionId,
    /// The model the session runs on, and the media types it reads itself (`models.toml`).
    pub model: &'a str,
    pub accepts: &'a [String],
    pub cell: &'a dyn Cell,
    pub blobs: &'a dyn Blobs,
}

/// What an extension sees of a session that is starting, to write its part of `<env>`.
pub struct SessionCx<'a> {
    pub session: &'a SessionId,
    pub role: &'a RoleName,
    pub data: &'a crate::roles::RoleData,
    pub workspace: &'a std::path::Path,
    /// Where the session runs: workspace files are read through it, never directly.
    pub cell: &'a dyn Cell,
    pub home: &'a dyn Home,
    /// The units whose text the model is shown in this session: working, `model = true` and
    /// the role's (named or through `"*"`). Text of any other unit stays out of the context.
    pub shown: &'a std::collections::BTreeSet<String>,
}

/// (id, title, state) of a stored session.
pub type SessionRow = (String, String, String);

/// What a front tool may ask of the Host. Only a tool a person called gets it
/// ([`Tool::run_as_operator`]); a model's call never reaches one.
pub trait Control {
    fn set_mode(
        &self,
        op: &Operator,
        id: &SessionId,
        mode: Mode,
    ) -> LocalBoxFuture<'_, Result<(), Error>>;
    fn set_model(
        &self,
        op: &Operator,
        id: &SessionId,
        model: &str,
    ) -> LocalBoxFuture<'_, Result<(), Error>>;
    fn set_effort(
        &self,
        _op: &Operator,
        _id: &SessionId,
        _effort: Option<&str>,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        Box::pin(async { Ok(()) })
    }
    fn set_provider(
        &self,
        _op: &Operator,
        _id: &SessionId,
        _provider: Option<&str>,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        Box::pin(async { Ok(()) })
    }
    fn set_approver(
        &self,
        _op: &Operator,
        _id: &SessionId,
        _approver: log10_proto::Approver,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        Box::pin(async { Ok(()) })
    }
    /// The session's goal (`/goal`), if one is set.
    fn goal(&self, _id: &SessionId) -> LocalBoxFuture<'_, Result<Option<String>, Error>> {
        Box::pin(async { Ok(None) })
    }
    /// Sets the session's goal; `None` clears it.
    fn set_goal(
        &self,
        _op: &Operator,
        _id: &SessionId,
        _goal: Option<&str>,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        Box::pin(async { Ok(()) })
    }
    /// A new session whose log is this one's before `at` (the whole log when `None`).
    fn branch(
        &self,
        id: &SessionId,
        at: Option<usize>,
    ) -> LocalBoxFuture<'_, Result<SessionId, Error>>;
    /// Folds the log now; false when there was nothing to write or it was cancelled.
    fn compact(&self, id: &SessionId) -> LocalBoxFuture<'_, Result<bool, Error>>;
    /// (id, title, state) of the stored sessions.
    fn sessions(&self) -> LocalBoxFuture<'_, Result<Vec<SessionRow>, Error>>;
}

pub trait Tool {
    fn spec(&self) -> &ToolSpec;
    /// Pure: what this call touches. The gate judges each touch, the planner runs calls whose
    /// touches do not clash at once. Untrusted tools declare a `Commit` on their own name.
    fn touches(&self, args: &Value) -> Vec<Touch>;
    /// `grants[i]` is the grant for `touches(args)[i]`; ports that reach outside the cell take
    /// them by value.
    fn run<'a>(&'a self, args: Value, grants: Vec<Grant>, cx: Cx<'a>)
    -> LocalBoxFuture<'a, Output>;
    /// A call a person made (`/name`): the same as [`Tool::run`], plus the Operator and what
    /// they may ask of the Host. Front tools override this and refuse `run`.
    fn run_as_operator<'a>(
        &'a self,
        args: Value,
        grants: Vec<Grant>,
        cx: Cx<'a>,
        _op: &'a Operator,
        _control: &'a dyn Control,
    ) -> LocalBoxFuture<'a, Output> {
        self.run(args, grants, cx)
    }
    /// The developer's exposure; the exposure table may change it.
    fn exposure(&self) -> Exposure {
        Exposure::Direct
    }
    /// The group the tool is listed and searched under (`tool_search {"group": g}`); `None` is
    /// its extension's id.
    fn group(&self) -> Option<&str> {
        None
    }
    /// Its result is instructions for the model (a skill): a person's bare `/name` puts the result
    /// in the log and the model's turn goes on, instead of ending at the result.
    fn prompts(&self) -> bool {
        false
    }
    /// The Host's backstop: a call still running after this ends as an error, even when the tool
    /// ignores `Cx::cancel`. `None` for tools that wait on people or child sessions.
    fn deadline(&self) -> Option<std::time::Duration> {
        Some(DEADLINE)
    }
}

/// The default [`Tool::deadline`]: longer than any of a tool's own limits (web, MCP: 120 s).
pub const DEADLINE: std::time::Duration = std::time::Duration::from_secs(600);

pub trait Extension {
    fn id(&self) -> &str;
    fn tools(&self) -> Vec<Rc<dyn Tool>>;
    /// (name, one-line description) of the groups its tools name ([`Tool::group`]); a group
    /// left out is listed without a description.
    fn groups(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Text appended to the session's `<env>` (instructions, lists).
    fn context(&self) -> Vec<Part> {
        Vec::new()
    }
    /// A person's attachment on its way into the log: the parts it becomes (itself, a smaller
    /// copy, text, or a note naming where it was kept). Extensions run in order, each on what
    /// the one before made. Only attachments of Operator messages come here; none of this
    /// reaches the fixed prefix.
    fn admit<'a>(&'a self, _cx: &'a AdmitCx<'a>, part: Part) -> LocalBoxFuture<'a, Vec<Part>> {
        Box::pin(async move { vec![part] })
    }
    /// The same, for extensions whose text depends on the session (its role, workspace, files).
    /// Called once, when a session starts.
    fn session_context<'a>(&'a self, _cx: &'a SessionCx<'a>) -> LocalBoxFuture<'a, Vec<Part>> {
        Box::pin(async move { self.context() })
    }
    /// Text for `<env>` cued by the session's first utterance `said` (long-term memory's recall,
    /// extensions §6.2), and the labels it carries. Called once, before that utterance is
    /// logged, for the extensions with a unit shown in the session; the Host logs it as a
    /// System Said carrying those labels. Nothing by default.
    fn first_said<'a>(
        &'a self,
        _cx: &'a Cx<'a>,
        _said: &'a log10_proto::Entry,
    ) -> LocalBoxFuture<'a, (Vec<Part>, Labels)> {
        Box::pin(async { (Vec::new(), Labels::default()) })
    }
    /// A tightening vote on one touch of a call: `Ask` or `Deny` (an `Allow` is ignored).
    fn vote(&self, _touch: &Touch, _call: &Call) -> Option<Permit> {
        None
    }
    /// It casts votes ([`Extension::vote`]): its units are marked `votes`, so only a person
    /// turns them off. An extension that overrides `vote` says so here.
    fn votes(&self) -> bool {
        false
    }
    /// Sees every entry appended to any session (notices, checks, counts). It cannot change it.
    fn on_entry(&self, _session: &SessionId, _entry: &log10_proto::Entry) {}
    /// The built-in units it brings (extensions.md §2.1); by default one, named by its id.
    /// Tools of another unit say so with the group `unit:<id>`.
    fn units(&self) -> Vec<crate::ext::Manifest> {
        vec![crate::ext::Manifest::builtin(self.id())]
    }
    /// What it skipped while loading (a broken unit, a name taken): shown to the person once.
    fn notices(&self) -> Vec<String> {
        Vec::new()
    }
    /// Its session text also carries installed units' text (their `AGENTS.md`), which belongs to
    /// those units: it is asked whenever an installed unit is shown in the session, even with
    /// its own units off, and keeps to `SessionCx::shown` itself.
    fn carries_units(&self) -> bool {
        false
    }
}

fn valid_name(n: &str) -> bool {
    (1..=64).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The tools of the registered extensions, by name.
#[derive(Default, Clone)]
pub struct Registry {
    extensions: Vec<Rc<dyn Extension>>,
    tools: BTreeMap<String, (Rc<dyn Tool>, String)>,
}

impl Registry {
    /// Two tools of one name are refused: a call must reach exactly the tool it names. A name
    /// every wire format accepts is `^[a-zA-Z0-9_-]{1,64}$` (Anthropic's rule, the strictest).
    pub fn new(extensions: Vec<Rc<dyn Extension>>) -> Result<Self, Error> {
        let mut tools = BTreeMap::new();
        for x in &extensions {
            for t in x.tools() {
                let name = t.spec().name.clone();
                if !valid_name(&name) {
                    return Err(Error::Config(format!(
                        "the tool name `{name}` (from `{}`) must match ^[a-zA-Z0-9_-]{{1,64}}$",
                        x.id()
                    )));
                }
                if tools.contains_key(&name) {
                    return Err(Error::Config(format!("two tools are named `{name}`")));
                }
                tools.insert(name, (t, x.id().to_owned()));
            }
        }
        Ok(Self { extensions, tools })
    }

    pub fn get(&self, name: &str) -> Option<&Rc<dyn Tool>> {
        self.tools.get(name).map(|(t, _)| t)
    }

    /// The tool `name` with the id of the extension it came from.
    pub fn entry(&self, name: &str) -> Option<(&Rc<dyn Tool>, &str)> {
        self.tools.get(name).map(|(t, g)| (t, g.as_str()))
    }

    /// (tool, the id of the extension it came from), by name.
    pub fn tools(&self) -> impl Iterator<Item = (&Rc<dyn Tool>, &str)> {
        self.tools.values().map(|(t, g)| (t, g.as_str()))
    }

    pub fn extensions(&self) -> &[Rc<dyn Extension>] {
        &self.extensions
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod bom_tests {
    use super::*;

    /// Notepad saves UTF-8 with a byte-order mark: every home file still reads as written.
    #[test]
    fn home_files_saved_with_a_bom_read_as_written() {
        let home = crate::testutil::tmp("bom");
        let bom = |rel: &str, text: &str| {
            let p = home.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("\u{feff}{text}")).unwrap();
        };
        bom("skills/a/SKILL.md", "---\r\nname: a\r\n---\r\n");
        let read = FsHome(home.clone()).read("skills/a/SKILL.md").unwrap();
        assert!(read.starts_with("---"), "{read:?}");
        bom(crate::settings::HOME_FILE, "{}");
        assert!(crate::settings::load_home(&home).is_ok());
        bom("config.json", "{}");
        assert!(crate::config::load(&home).is_ok());
        bom("models.toml", "[models.m]\nwindow = 1000\n");
        let t = crate::model::Table::load(&home).unwrap();
        assert_eq!(t.info("m").window, 1000);
        // Not UTF-8 at all is an error, not a lossy guess.
        std::fs::write(home.join("bad"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(read_text(&home.join("bad")).is_err());
    }
}
