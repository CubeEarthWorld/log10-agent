//! `mcp` (design §3.6): MCP servers over the official Rust SDK, `rmcp`.
//!
//! `mcp.toml` in the home lists servers. What runs is fixed by a content hash: the server's
//! whole configuration, its command resolved to an absolute path, and the contents of that
//! executable. A server starts only when its hash is in `mcp-approved`, and a person adds it
//! there with `/mcp-approve <server>`: the call is a commit on a name that carries the command
//! and the hash, so it is asked as a card and the answer is the person's. Nothing that has not
//! been approved is spawned. The approval takes effect the next time log10 starts (the tool
//! list is fixed at the start).
//!
//! A stdio server runs through [`Platform::spawn`], which the embedder implements inside the
//! cell; this module never starts a process itself. One server runs for the Host and every
//! session shares it, so what a server may have learned from one caller can reach another: its
//! results carry the labels of every session that has called it so far, plus `external`.
//!
//! The server's tools are untrusted by default: `svc:<server>/<tool>` Commit, not retryable,
//! Deferred. Only the user's `mcp.toml` can pin one (`pin = "read"`) or show it (`exposure`).
//! Results are returned whole to the Host's one shaping function.
//!
//! HTTP servers (`url`) are listed as not started: their transport has to go through the
//! Host's egress and is not written yet.

use crate::declared::one_line;
use futures_util::future::LocalBoxFuture;
use log10_host::fetch::{Fetched, HttpFetch, Next};
use log10_host::tool::{Control, Cx, Extension, Home, Output, Tool};
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;
use log10_kernel::seal::Operator;
use log10_proto::{
    Admin, Callers, Class, EXTERNAL, Entry, Exposure, Json, Labels, Part, SessionId, Target,
    ToolSpec, Touch,
};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::service::{RoleClient, RunningService};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

pub const CONFIG: &str = "mcp.toml";
pub const APPROVED: &str = "mcp-approved";
/// A server's handshake and listing, and one call.
pub const LIMIT: Duration = Duration::from_secs(60);
const INDEX_LIMIT: usize = 1024;

/// A server's stdio, and whatever keeps it alive (the child, the cell).
pub struct Pipes {
    pub read: Box<dyn AsyncRead + Send + Unpin>,
    pub write: Box<dyn AsyncWrite + Send + Unpin>,
    pub guard: Box<dyn Any>,
}

/// What only the embedder can do: look at an executable, and run it inside the cell.
pub trait Platform {
    /// The absolute path of `command` and a hash of that file's contents.
    fn resolve(&self, command: &str) -> Option<(String, String)>;
    /// Starts `program` (absolute) with `args` and the server's own `env` (nothing else of the
    /// user's environment) in a cell of its own, stdio piped. `tag` names the root session the
    /// server is for (empty for the one that only lists the tools).
    fn spawn(
        &self,
        tag: &str,
        program: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> std::io::Result<Pipes>;
}

/// The Host's POST, as a port (tests give a fake): one grant, one host, a chain of requests.
pub trait Http {
    fn post_chain<'a>(
        &'a self,
        grant: Grant,
        subject: &'a Subject,
        url: &'a str,
        first: Next,
        next: &'a mut dyn FnMut(&[Fetched]) -> Option<Next>,
        max: usize,
    ) -> LocalBoxFuture<'a, Result<Vec<Fetched>, String>>;
}

impl Http for HttpFetch {
    fn post_chain<'a>(
        &'a self,
        grant: Grant,
        subject: &'a Subject,
        url: &'a str,
        first: Next,
        next: &'a mut dyn FnMut(&[Fetched]) -> Option<Next>,
        max: usize,
    ) -> LocalBoxFuture<'a, Result<Vec<Fetched>, String>> {
        Box::pin(HttpFetch::post_chain(
            self, grant, subject, url, first, next, max,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolRule {
    /// Matches the server's tool name; `*` is any run of characters.
    pattern: String,
    #[serde(default)]
    exposure: Option<Exposure>,
    /// `read`: declared a Read and retryable.
    #[serde(default)]
    pin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerCfg {
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    /// The only variables the server sees.
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    url: Option<String>,
    /// Sent with every request to `url` (a token, for one).
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    exposure: Exposure,
    #[serde(default)]
    tools: Vec<ToolRule>,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    servers: BTreeMap<String, ServerCfg>,
}

use log10_host::catalog::matches as glob;

impl ServerCfg {
    /// Exposure and pin of one remote tool; later rules win.
    fn rule(&self, tool: &str, public: &str) -> (Exposure, bool) {
        let mut out = (self.exposure, false);
        for r in self
            .tools
            .iter()
            .filter(|r| glob(&r.pattern, tool) || glob(&r.pattern, public))
        {
            out.0 = r.exposure.unwrap_or(out.0);
            out.1 = r.pin.as_deref().map_or(out.1, |p| p == "read");
        }
        out
    }
}

/// What the person approves.
fn hash(name: &str, cfg: &ServerCfg, program: &str, program_hash: &str) -> String {
    let bytes = serde_json::to_vec(&(name, cfg, program, program_hash)).unwrap_or_default();
    blake3::hash(&bytes).to_hex().to_string()
}

/// Provider tool names are `[A-Za-z0-9_-]{1,64}`.
fn public_name(server: &str, tool: &str, used: &mut BTreeSet<String>) -> String {
    let clean: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut n: String = format!("mcp__{server}__{clean}").chars().take(64).collect();
    if used.contains(&n) {
        let tag = blake3::hash(tool.as_bytes()).to_hex();
        let base: String = n.chars().take(64 - 7).collect();
        n = format!("{base}_{}", tag.get(..6).unwrap_or_default());
    }
    used.insert(n.clone());
    n
}

/// Longest line a server may send; a longer one is dropped (and counted as invalid).
const LINE_MAX: usize = 16 << 20;

/// The next `\n`-terminated line of `r`, without the newline: `None` at the end, `Some(None)`
/// for a line over `LINE_MAX` (read to its end and dropped, never held whole in memory).
async fn next_line(r: &mut (impl AsyncBufReadExt + Unpin)) -> Option<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let mut over = false;
    loop {
        let chunk = r.fill_buf().await.ok()?;
        if chunk.is_empty() {
            return (!buf.is_empty() || over).then(|| (!over).then_some(buf));
        }
        let (take, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        if !over {
            buf.extend_from_slice(chunk.get(..take).unwrap_or_default());
            if buf.len() > LINE_MAX {
                (over, buf) = (true, Vec::new());
            }
        }
        r.consume(take);
        if done {
            if buf.last() == Some(&b'\n') {
                buf.pop();
            }
            return Some((!over).then_some(buf));
        }
    }
}

/// Passes only JSON-RPC lines on to the client and remembers that one was not, so a call that
/// then waits in vain can say why. A line that is not UTF-8 or too long is skipped like any
/// other bad line: the server's next answer still gets through.
fn screen(
    read: Box<dyn AsyncRead + Send + Unpin>,
    bad: Arc<AtomicBool>,
) -> Box<dyn AsyncRead + Send + Unpin> {
    #[derive(Deserialize)]
    struct RpcLine {
        #[allow(dead_code, reason = "serde presence check")]
        jsonrpc: serde::de::IgnoredAny,
    }
    let (ours, mut theirs) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut r = BufReader::new(read);
        while let Some(line) = next_line(&mut r).await {
            let Some(l) = line
                .and_then(|b| String::from_utf8(b).ok())
                .filter(|l| serde_json::from_str::<RpcLine>(l.trim_end_matches('\r')).is_ok())
            else {
                bad.store(true, Ordering::Relaxed);
                continue;
            };
            if theirs.write_all(l.as_bytes()).await.is_err()
                || theirs.write_all(b"\n").await.is_err()
            {
                break;
            }
        }
    });
    Box::new(ours)
}

/// State shared by the extension and its tools.
#[derive(Default)]
struct Shared {
    /// Labels of each session, seen through `on_entry`.
    sessions: RefCell<HashMap<SessionId, Labels>>,
    /// The session each child session was forked from (`Admin::Fork`, also seen through
    /// `on_entry`): the root of a session is where this chain ends.
    parents: RefCell<HashMap<SessionId, SessionId>>,
}

impl Shared {
    fn root(&self, s: &SessionId) -> SessionId {
        let m = self.parents.borrow();
        let mut cur = s.clone();
        for _ in 0..64 {
            match m.get(&cur) {
                Some(p) => cur = p.clone(),
                None => break,
            }
        }
        cur
    }
}

struct Running {
    client: RunningService<RoleClient, ()>,
    bad: Arc<AtomicBool>,
    _guard: Box<dyn Any>,
}

/// One approved server: what it takes to run it for a root session, and what it has been told.
struct Ctx {
    server: String,
    cfg: ServerCfg,
    program: String,
    platform: Rc<dyn Platform>,
    /// A stdio server runs once per root session, shared by that root's children.
    pool: RefCell<HashMap<SessionId, Rc<Running>>>,
    /// The instance that listed the tools; the first root to call takes it over.
    spare: RefCell<Option<Rc<Running>>>,
    /// Labels of everyone who has called this server within each root so far.
    served: RefCell<HashMap<SessionId, Labels>>,
}

impl Ctx {
    async fn running(&self, root: &SessionId) -> Result<Rc<Running>, String> {
        // A server that exited (crashed, or closed its stdout) is started again, not kept dead.
        let alive = |r: &Rc<Running>| !r.client.is_transport_closed();
        if let Some(r) = self.pool.borrow().get(root).cloned().filter(alive) {
            return Ok(r);
        }
        let spare = self.spare.borrow_mut().take().filter(alive);
        let r = match spare {
            Some(r) => r,
            None => {
                start(self.platform.as_ref(), &root.0, &self.program, &self.cfg)
                    .await?
                    .0
            }
        };
        self.pool.borrow_mut().insert(root.clone(), Rc::clone(&r));
        Ok(r)
    }

    /// The root of `session`, and the labels a result for it carries: what every caller in
    /// that root has had in its context so far, plus `external`.
    fn taint(&self, shared: &Shared, session: &SessionId) -> (SessionId, Labels) {
        let root = shared.root(session);
        let mine = shared
            .sessions
            .borrow()
            .get(session)
            .cloned()
            .unwrap_or_default();
        let mut m = self.served.borrow_mut();
        let e = m.entry(root.clone()).or_default();
        *e = e.join(&mine);
        (root, e.join(&Labels::of(&[EXTERNAL])))
    }
}

enum State {
    Ready,
    /// Not started: why, and what a person types.
    Idle(String),
}

struct Server {
    name: String,
    cfg: ServerCfg,
    /// The program (stdio) or the url (HTTP) that the hash names.
    program: String,
    hash: String,
    state: State,
    tools: Vec<rmcp::model::Tool>,
    ctx: Option<Rc<Ctx>>,
}

pub struct Mcp {
    servers: Vec<Server>,
    home: Rc<dyn Home>,
    http: Option<Rc<dyn Http>>,
    shared: Rc<Shared>,
}

/// A server's input schema in the shape every provider takes for a tool's parameters: an
/// object schema whose `properties` is an object and `required` a list of names. A server's
/// odd schema (`{}`, `"type": "string"`, `properties: []`) would otherwise make the provider
/// refuse every request of a session that loaded the tool.
fn object_schema(s: &serde_json::Map<String, Value>) -> Value {
    let mut s = s.clone();
    s.insert("type".into(), Value::from("object"));
    if s.get("properties").is_some_and(|p| !p.is_object()) {
        s.remove("properties");
    }
    let names = |r: &Value| r.as_array().is_some_and(|a| a.iter().all(Value::is_string));
    if s.get("required").is_some_and(|r| !names(r)) {
        s.remove("required");
    }
    Value::Object(s)
}

fn name_ok(n: &str) -> bool {
    // `mcp__<server>__list` / `__call` must fit in Registry::new's 64-byte tool name limit.
    !n.is_empty() && n.len() <= 52 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

async fn start(
    p: &dyn Platform,
    tag: &str,
    program: &str,
    cfg: &ServerCfg,
) -> Result<(Rc<Running>, Vec<rmcp::model::Tool>), String> {
    let pipes = p
        .spawn(tag, program, &cfg.args, &cfg.env)
        .map_err(|e| e.to_string())?;
    let bad = Arc::new(AtomicBool::new(false));
    let read = screen(pipes.read, Arc::clone(&bad));
    let up = async {
        let client = ().serve((read, pipes.write)).await.map_err(|e| e.to_string())?;
        let tools = client.list_all_tools().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((client, tools))
    };
    let why = |b: &AtomicBool| {
        if b.load(Ordering::Relaxed) {
            "sent invalid JSON-RPC".to_owned()
        } else {
            "did not start in time".to_owned()
        }
    };
    let (client, tools) = tokio::time::timeout(LIMIT, up)
        .await
        .map_err(|_| why(&bad))??;
    Ok((
        Rc::new(Running {
            client,
            bad,
            _guard: pipes.guard,
        }),
        tools,
    ))
}

/// Whether `name` in `mcp.toml` has an approved hash right now (nothing is started); `None`
/// when that cannot be told here (no such server, or its command is not found).
pub fn approval(home: &dyn Home, platform: &dyn Platform, name: &str) -> Option<bool> {
    let f: File = toml::from_str(&home.read(CONFIG)?).ok()?;
    let cfg = f.servers.get(name)?;
    let h = match (&cfg.url, &cfg.command) {
        (Some(u), None) => hash(name, cfg, u, ""),
        (None, Some(c)) => {
            let (program, ph) = platform.resolve(c)?;
            hash(name, cfg, &program, &ph)
        }
        _ => return None,
    };
    let approved = home.read(APPROVED).unwrap_or_default();
    Some(approved.lines().any(|l| l.trim() == h))
}

/// Reads `mcp.toml`, and starts the servers a person has approved. A configuration that cannot
/// be read is an error; a server that fails to start is only not started (and says why).
pub async fn load(
    home: Rc<dyn Home>,
    platform: Rc<dyn Platform>,
    http: Option<Rc<dyn Http>>,
) -> Result<Rc<dyn Extension>, String> {
    let mut servers = Vec::new();
    if let Some(text) = home.read(CONFIG) {
        let f: File =
            toml::from_str(&text).map_err(|e| format!("{CONFIG}: invalid ({})", e.message()))?;
        let approved: BTreeSet<String> = home
            .read(APPROVED)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_owned())
            .collect();
        let ctx = |s: &Server, program: &str| {
            Rc::new(Ctx {
                server: s.name.clone(),
                cfg: s.cfg.clone(),
                program: program.to_owned(),
                platform: Rc::clone(&platform),
                pool: RefCell::default(),
                spare: RefCell::default(),
                served: RefCell::default(),
            })
        };
        // Approved stdio servers to start, by index in `servers`.
        let mut starting = Vec::new();
        for (name, cfg) in f.servers {
            if !name_ok(&name) {
                return Err(format!(
                    "{CONFIG}: server name `{name}` must be [A-Za-z0-9-]"
                ));
            }
            let mut s = Server {
                name: name.clone(),
                program: String::new(),
                hash: String::new(),
                tools: Vec::new(),
                state: State::Idle(String::new()),
                ctx: None,
                cfg,
            };
            s.state = match (s.cfg.url.clone(), s.cfg.command.clone()) {
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "{CONFIG}: server `{name}` has both url and command"
                    ));
                }
                (None, None) => {
                    return Err(format!("{CONFIG}: server `{name}` has no command or url"));
                }
                (Some(url), None) => {
                    let ok = url::Url::parse(&url)
                        .is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some());
                    if !ok {
                        return Err(format!("{CONFIG}: server `{name}` needs an https url"));
                    }
                    s.hash = hash(&name, &s.cfg, &url, "");
                    s.program = url.clone();
                    if http.is_none() {
                        State::Idle("this build has no network port for it".into())
                    } else if approved.contains(&s.hash) {
                        s.ctx = Some(ctx(&s, &url));
                        State::Ready
                    } else {
                        State::Idle("not approved".into())
                    }
                }
                (None, Some(cmd)) => match platform.resolve(&cmd) {
                    None => State::Idle(format!("`{cmd}` was not found")),
                    Some((program, ph)) => {
                        s.hash = hash(&name, &s.cfg, &program, &ph);
                        s.program = program.clone();
                        if approved.contains(&s.hash) {
                            starting.push(servers.len());
                            State::Ready
                        } else {
                            State::Idle("not approved".into())
                        }
                    }
                },
            };
            servers.push(s);
        }
        // All at once: a server that is slow to start (up to `LIMIT`) does not delay the others.
        let started = futures_util::future::join_all(starting.iter().filter_map(|&i| {
            let s = servers.get(i)?;
            Some(start(platform.as_ref(), "", &s.program, &s.cfg))
        }))
        .await;
        for (&i, r) in starting.iter().zip(started) {
            let Some(s) = servers.get_mut(i) else {
                continue;
            };
            s.state = match r {
                Ok((run, tools)) => {
                    s.tools = tools;
                    let c = ctx(s, &s.program);
                    *c.spare.borrow_mut() = Some(run);
                    s.ctx = Some(c);
                    State::Ready
                }
                Err(e) => State::Idle(format!("did not start: {e}")),
            };
        }
    }
    Ok(Rc::new(Mcp {
        servers,
        home,
        http,
        shared: Rc::new(Shared::default()),
    }))
}

impl Extension for Mcp {
    fn id(&self) -> &str {
        "mcp"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let mut out: Vec<Rc<dyn Tool>> = Vec::new();
        let mut used = BTreeSet::new();
        for s in &self.servers {
            let (State::Ready, Some(ctx)) = (&s.state, &s.ctx) else {
                continue;
            };
            if let (Some(url), Some(http)) = (&s.cfg.url, &self.http) {
                out.extend(http_tools(s, ctx, url, http, &self.shared));
                continue;
            }
            for t in &s.tools {
                let name = public_name(&s.name, &t.name, &mut used);
                let (exposure, pinned) = s.cfg.rule(&t.name, &name);
                out.push(Rc::new(McpTool {
                    spec: ToolSpec {
                        name,
                        summary: crate::declared::bounded(
                            t.description.as_deref().unwrap_or_default(),
                            crate::declared::DESCRIPTION_MAX,
                        ),
                        schema: Json(object_schema(&t.input_schema).to_string()),
                        callers: Callers::Both,
                        retryable: pinned,
                        paths: Vec::new(),
                    },
                    server: s.name.clone(),
                    remote: t.name.to_string(),
                    pinned,
                    exposure,
                    ctx: Rc::clone(ctx),
                    shared: Rc::clone(&self.shared),
                }));
            }
        }
        if self
            .servers
            .iter()
            .any(|s| matches!(s.state, State::Idle(_)))
        {
            out.push(Rc::new(Approve {
                spec: ToolSpec {
                    name: "mcp-approve".into(),
                    summary: "Approve an MCP server's exact command: /mcp-approve <server>".into(),
                    schema: Json(
                        r#"{"type":"object","properties":{"server":{"type":"string"}}}"#.into(),
                    ),
                    callers: Callers::Operator,
                    retryable: false,
                    paths: Vec::new(),
                },
                servers: self
                    .servers
                    .iter()
                    .filter(|s| !s.hash.is_empty())
                    .map(|s| (s.name.clone(), s.program.clone(), s.hash.clone()))
                    .collect(),
                home: Rc::clone(&self.home),
            }));
        }
        out
    }

    /// One group per server that has tools.
    fn groups(&self) -> Vec<(String, String)> {
        let ready = self
            .servers
            .iter()
            .filter(|s| matches!(s.state, State::Ready));
        ready
            .map(|s| (s.name.clone(), one_line(&s.cfg.description, 80)))
            .collect()
    }

    fn context(&self) -> Vec<Part> {
        if self.servers.is_empty() {
            return Vec::new();
        }
        let mut text = String::from("<mcp>\n");
        for (i, s) in self.servers.iter().enumerate() {
            let line = match &s.state {
                State::Ready => format!(
                    "- {}: {} ({}, found with tool_search)\n",
                    s.name,
                    one_line(&s.cfg.description, 80),
                    if s.cfg.url.is_some() {
                        format!(
                            "over https: list its tools with mcp__{0}__list, call one with mcp__{0}__call",
                            s.name
                        )
                    } else {
                        format!("{} tools", s.tools.len())
                    }
                ),
                State::Idle(why) => format!(
                    "- {}: not running: {why}; a person runs /mcp-approve {}\n",
                    s.name, s.name
                ),
            };
            // Room is kept for the closing tag and a "+N more" line (S7).
            let left = self.servers.len() - i;
            let more = format!("+{left} more servers (mcp.toml)\n");
            if text.len() + line.len() + more.len() + "</mcp>".len() > INDEX_LIMIT {
                text.push_str(&more);
                break;
            }
            text.push_str(&line);
        }
        text.push_str("</mcp>");
        vec![Part::Text(text)]
    }

    fn on_entry(&self, session: &SessionId, entry: &Entry) {
        if let Entry::Said { labels, .. } | Entry::Result { labels, .. } = entry {
            let mut m = self.shared.sessions.borrow_mut();
            let cur = m.entry(session.clone()).or_default();
            *cur = cur.join(labels);
        }
        match entry.admin() {
            Some(Admin::Fork { parent, .. }) => {
                self.shared
                    .parents
                    .borrow_mut()
                    .insert(session.clone(), parent.clone());
            }
            Some(Admin::End { .. }) => {
                self.shared.sessions.borrow_mut().remove(session);
                self.shared.parents.borrow_mut().remove(session);
            }
            _ => {}
        }
    }
}

struct McpTool {
    spec: ToolSpec,
    server: String,
    remote: String,
    pinned: bool,
    exposure: Exposure,
    ctx: Rc<Ctx>,
    shared: Rc<Shared>,
}

fn waited(run: &Running) -> String {
    {
        if run.bad.load(Ordering::Relaxed) {
            "error: the server sent invalid JSON-RPC".into()
        } else {
            format!("error: timed out after {}s", LIMIT.as_secs())
        }
    }
}

impl Tool for McpTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        vec![Touch {
            target: Target(format!("svc:{}/{}", self.server, self.remote)),
            class: if self.pinned {
                Class::Read
            } else {
                Class::Commit
            },
        }]
    }

    fn run<'a>(&'a self, args: Value, _: Vec<Grant>, cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            // Everything this server has been called with, by anyone in this root, may come
            // back out of it.
            let (root, served) = self.ctx.taint(&self.shared, cx.session);
            let with = |o: Output| Output {
                labels: served.clone(),
                ..o
            };
            let run = match self.ctx.running(&root).await {
                Ok(r) => r,
                Err(e) => {
                    return with(Output::error(format!(
                        "error: the server did not start: {e}"
                    )));
                }
            };
            let Value::Object(args) = args else {
                return with(Output::error("error: arguments must be an object"));
            };
            let req = CallToolRequestParams::new(self.remote.clone()).with_arguments(args);
            let r = match tokio::time::timeout(LIMIT, run.client.call_tool(req)).await {
                Err(_) => return with(Output::error(waited(&run))),
                Ok(Err(e)) => return with(Output::error(format!("error: {e}"))),
                Ok(Ok(r)) => r,
            };
            let mut body: Vec<String> = r
                .content
                .iter()
                .map(|c| match c {
                    ContentBlock::Text(t) => t.text.clone(),
                    ContentBlock::Image(_) => "[image omitted]".into(),
                    ContentBlock::Audio(_) => "[audio omitted]".into(),
                    other => serde_json::to_string(other).unwrap_or_default(),
                })
                .collect();
            if body.is_empty()
                && let Some(s) = &r.structured_content
            {
                body.push(s.to_string());
            }
            let text = body.join("\n");
            with(if r.is_error == Some(true) {
                Output::error(format!("[error]\n{text}"))
            } else {
                Output::ok(text)
            })
        })
    }

    fn exposure(&self) -> Exposure {
        self.exposure
    }

    fn group(&self) -> Option<&str> {
        Some(&self.server)
    }
}

// ---- HTTP servers ----
//
// A server at an https url is reached through the Host's egress, one granted call at a time:
// a call is one `net:<host>` Read through the gate, whose grant covers the handshake and the
// request that follow it (`initialize`, `notifications/initialized`, then the call itself).
// The tool list cannot be had without such a call, so a server has two tools: `…__list` and
// `…__call {tool, arguments}`.

#[derive(Clone, Copy, PartialEq, Eq)]
enum HttpKind {
    List,
    Call,
}

struct HttpTool {
    spec: ToolSpec,
    kind: HttpKind,
    ctx: Rc<Ctx>,
    url: String,
    host: String,
    http: Rc<dyn Http>,
    shared: Rc<Shared>,
}

fn http_tools(
    s: &Server,
    ctx: &Rc<Ctx>,
    url: &str,
    http: &Rc<dyn Http>,
    shared: &Rc<Shared>,
) -> Vec<Rc<dyn Tool>> {
    let Some(host) = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
    else {
        return Vec::new();
    };
    let mk = |kind, suffix: &str, summary: &str, schema: Value| {
        Rc::new(HttpTool {
            spec: ToolSpec {
                name: format!("mcp__{}__{suffix}", s.name),
                summary: summary.to_owned(),
                schema: Json(schema.to_string()),
                callers: Callers::Both,
                retryable: false,
                paths: Vec::new(),
            },
            kind,
            ctx: Rc::clone(ctx),
            url: url.to_owned(),
            host: host.clone(),
            http: Rc::clone(http),
            shared: Rc::clone(shared),
        }) as Rc<dyn Tool>
    };
    vec![
        mk(
            HttpKind::List,
            "list",
            &format!("List the tools of the MCP server `{}` (https)", s.name),
            serde_json::json!({"type": "object", "properties": {}}),
        ),
        mk(
            HttpKind::Call,
            "call",
            &format!(
                "Call a tool of the MCP server `{}` (https): {{tool, arguments}}",
                s.name
            ),
            serde_json::json!({"type": "object", "properties": {
                "tool": {"type": "string"}, "arguments": {"type": "object"}}, "required": ["tool"]}),
        ),
    ]
}

fn net(host: &str) -> Touch {
    Touch {
        target: Target(format!("net:{host}")),
        class: Class::Read,
    }
}

fn rpc(id: u64, method: &str, params: Value) -> Vec<u8> {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        .to_string()
        .into_bytes()
}

/// The JSON-RPC answer with `id` in a response that is JSON or an event stream.
fn answer(f: &Fetched, id: u64) -> Result<Value, String> {
    if !(200..300).contains(&f.status) {
        let t = String::from_utf8_lossy(&f.body);
        return Err(format!("HTTP {}: {}", f.status, one_line(&t, 200)));
    }
    let text = String::from_utf8_lossy(&f.body);
    let parse = |t: &str| serde_json::from_str::<Value>(t).ok();
    let msg = if f.content_type.contains("event-stream") {
        text.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| parse(d.trim()))
            .find(|m| m.get("id") == Some(&Value::from(id)))
    } else {
        parse(&text)
    }
    .ok_or("no JSON-RPC answer in the response")?;
    if let Some(e) = msg.get("error") {
        return Err(e
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("error")
            .to_owned());
    }
    msg.get("result")
        .cloned()
        .ok_or_else(|| "the answer has no result".into())
}

impl HttpTool {
    fn call_of<'v>(&self, args: &'v Value) -> (&'v str, Value) {
        let tool = args.get("tool").and_then(Value::as_str).unwrap_or_default();
        // Models often send the nested object as a JSON string; MCP wants the object.
        let a = match args.get("arguments") {
            None | Some(Value::Null) => serde_json::json!({}),
            Some(Value::String(s)) => serde_json::from_str::<Value>(s)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| Value::String(s.clone())),
            Some(v) => v.clone(),
        };
        (tool, a)
    }
}

impl Tool for HttpTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, args: &Value) -> Vec<Touch> {
        let name = &self.ctx.server;
        let svc = match self.kind {
            HttpKind::List => Touch {
                target: Target(format!("svc:{name}/tools")),
                class: Class::Read,
            },
            HttpKind::Call => {
                let (tool, _) = self.call_of(args);
                let (_, pinned) = self.ctx.cfg.rule(tool, tool);
                Touch {
                    target: Target(format!("svc:{name}/{tool}")),
                    class: if pinned { Class::Read } else { Class::Commit },
                }
            }
        };
        vec![svc, net(&self.host)]
    }

    fn run<'a>(
        &'a self,
        args: Value,
        mut grants: Vec<Grant>,
        cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            let (_, served) = self.ctx.taint(&self.shared, cx.session);
            let with = |o: Output| Output {
                labels: served.clone(),
                ..o
            };
            let err = |m: String| with(Output::error(format!("error: {m}")));
            let (Some(grant), 2) = (grants.pop(), grants.len() + 1) else {
                return err("the call was not granted".into());
            };
            let subject = Subject::new(
                &self.spec.name,
                &net(&self.host),
                &Json(args.to_string()),
                &[],
                cx.cell.root(),
            );
            let (method, params, name) = match self.kind {
                HttpKind::List => ("tools/list", serde_json::json!({}), String::new()),
                HttpKind::Call => {
                    let (tool, a) = self.call_of(&args);
                    if tool.is_empty() {
                        return err("tool is required".into());
                    }
                    (
                        "tools/call",
                        serde_json::json!({"name": tool, "arguments": a}),
                        tool.to_owned(),
                    )
                }
            };
            let mut base: Vec<(String, String)> = vec![
                ("content-type".into(), "application/json".into()),
                (
                    "accept".into(),
                    "application/json, text/event-stream".into(),
                ),
            ];
            base.extend(
                self.ctx
                    .cfg
                    .headers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            let first = (
                base.clone(),
                rpc(
                    1,
                    "initialize",
                    serde_json::json!({"protocolVersion": "2025-03-26", "capabilities": {},
                        "clientInfo": {"name": "log10", "version": "1"}}),
                ),
            );
            let mut with_session = base;
            let mut next = |done: &[Fetched]| -> Option<Next> {
                let last = done.last()?;
                if !(200..300).contains(&last.status) {
                    return None;
                }
                match done.len() {
                    1 => {
                        if let Some((_, sid)) =
                            last.headers.iter().find(|(k, _)| k == "mcp-session-id")
                        {
                            with_session.push(("mcp-session-id".into(), sid.clone()));
                        }
                        Some((
                            with_session.clone(),
                            serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
                                .to_string()
                                .into_bytes(),
                        ))
                    }
                    2 => Some((with_session.clone(), rpc(2, method, params.clone()))),
                    _ => None,
                }
            };
            let done = match self
                .http
                .post_chain(grant, &subject, &self.url, first, &mut next, 1 << 20)
                .await
            {
                Ok(d) => d,
                Err(e) => return err(e),
            };
            let result = match (done.len(), done.last()) {
                (3, Some(f)) => answer(f, 2),
                (_, Some(f)) => Err(format!(
                    "the handshake failed: {}",
                    answer(f, 1).err().unwrap_or_default()
                )),
                _ => Err("no response".into()),
            };
            match result {
                Err(e) => err(e),
                Ok(r) => with(render(self.kind, &name, &r)),
            }
        })
    }

    fn exposure(&self) -> Exposure {
        Exposure::Deferred
    }

    fn group(&self) -> Option<&str> {
        Some(&self.ctx.server)
    }
}

/// What the model reads of a `tools/list` or `tools/call` result.
fn render(kind: HttpKind, tool: &str, r: &Value) -> Output {
    match kind {
        HttpKind::List => {
            let tools = r
                .get("tools")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Output::ok(
                tools
                    .iter()
                    .map(|t| {
                        format!(
                            "{}: {} {}",
                            t.get("name").and_then(Value::as_str).unwrap_or("?"),
                            one_line(
                                t.get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default(),
                                160
                            ),
                            t.get("inputSchema")
                                .map(Value::to_string)
                                .unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        }
        HttpKind::Call => {
            let parts = r
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut body: Vec<String> = parts
                .iter()
                .map(|c| match c.get("type").and_then(Value::as_str) {
                    Some("text") => c
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    Some(other) => format!("[{other} omitted]"),
                    None => c.to_string(),
                })
                .collect();
            if body.is_empty()
                && let Some(s) = r.get("structuredContent")
            {
                body.push(s.to_string());
            }
            let text = body.join("\n");
            if r.get("isError") == Some(&Value::Bool(true)) {
                Output::error(format!("[error: {tool}]\n{text}"))
            } else {
                Output::ok(text)
            }
        }
    }
}

/// `/mcp-approve <server>`: the person's approval of one server's hash.
struct Approve {
    spec: ToolSpec,
    /// (server, absolute program, hash) of every server that has a command.
    servers: Vec<(String, String, String)>,
    home: Rc<dyn Home>,
}

impl Approve {
    fn find(&self, args: &Value) -> Option<&(String, String, String)> {
        let n = args.get("server").and_then(Value::as_str)?.trim();
        self.servers.iter().find(|s| s.0 == n)
    }
}

impl Tool for Approve {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// The target carries what is approved, so the card shows it.
    fn touches(&self, args: &Value) -> Vec<Touch> {
        self.find(args)
            .map(|(n, program, h)| Touch {
                target: Target(format!(
                    "svc:mcp-approve/{n}|{program}|{}",
                    h.get(..16).unwrap_or(h)
                )),
                class: Class::Commit,
            })
            .into_iter()
            .collect()
    }

    fn run<'a>(&'a self, _: Value, _: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async {
            Output::error("error: only a person may approve a server: type /mcp-approve <server>")
        })
    }

    fn run_as_operator<'a>(
        &'a self,
        args: Value,
        grants: Vec<Grant>,
        _: Cx<'a>,
        _: &'a Operator,
        _: &'a dyn Control,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            let Some((name, _, h)) = self.find(&args) else {
                return Output::error(
                    "error: no such server, or it has no command: usage /mcp-approve <server>",
                );
            };
            // The gate answered the card; without its grant nothing is written.
            if grants.is_empty() {
                return Output::error("error: not approved");
            }
            let mut text = self.home.read(APPROVED).unwrap_or_default();
            if !text.lines().any(|l| l.trim() == h) {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(h);
                text.push('\n');
                if let Err(e) = self.home.write(APPROVED, &text) {
                    return Output::error(format!("error: {e}"));
                }
            }
            Output::ok(format!(
                "approved {name} (hash {}); it starts the next time log10 starts",
                h.get(..16).unwrap_or(h)
            ))
        })
    }

    fn exposure(&self) -> Exposure {
        Exposure::Hidden
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeCell, FakeHome};
    use serde_json::json;
    use std::cell::Cell;

    /// A minimal MCP server over an in-memory pipe: initialize, tools/list, tools/call.
    struct Fake {
        spawned: Cell<usize>,
        script: &'static str,
    }

    impl Platform for Fake {
        fn resolve(&self, c: &str) -> Option<(String, String)> {
            (c == "fake-mcp").then(|| ("/bin/fake-mcp".into(), self.script.into()))
        }

        fn spawn(
            &self,
            _: &str,
            _: &str,
            _: &[String],
            env: &BTreeMap<String, String>,
        ) -> std::io::Result<Pipes> {
            self.spawned.set(self.spawned.get() + 1);
            assert_eq!(env.get("FAKE_TOKEN").map(String::as_str), Some("t"));
            let (client, server) = tokio::io::duplex(1 << 20);
            let (cr, cw) = tokio::io::split(client);
            let (sr, mut sw) = tokio::io::split(server);
            tokio::spawn(async move {
                let mut lines = BufReader::new(sr).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    let m: Value = serde_json::from_str(&l).unwrap_or_default();
                    let Some(id) = m.get("id").cloned() else {
                        continue;
                    };
                    let result = match m["method"].as_str().unwrap_or_default() {
                        "initialize" => json!({"protocolVersion": m["params"]["protocolVersion"],
                            "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "1"}}),
                        "tools/list" => json!({"tools": [
                            {"name": "get_item", "description": "Get an item.", "inputSchema": {"type": "object"}},
                            {"name": "big.dump", "description": "Dump.", "inputSchema": {"type": "object"}},
                            {"name": "big_dump", "description": "Same public name.", "inputSchema": {"type": "object"}},
                            {"name": "the_secret", "inputSchema": {"type": "object"}}]}),
                        _ => {
                            json!({"content": [{"type": "text", "text": m["params"]["arguments"].to_string()}], "isError": false})
                        }
                    };
                    let out =
                        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string() + "\n";
                    if sw.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
            Ok(Pipes {
                read: Box::new(cr),
                write: Box::new(cw),
                guard: Box::new(()),
            })
        }
    }

    const CFG: &str = "[servers.fake]\ncommand = \"fake-mcp\"\ndescription = \"A fake server\"\n[servers.fake.env]\nFAKE_TOKEN = \"t\"\n[[servers.fake.tools]]\npattern = \"get_*\"\npin = \"read\"\n[[servers.fake.tools]]\npattern = \"*_secret\"\nexposure = \"hidden\"\n";

    fn fake(script: &'static str) -> Rc<Fake> {
        Rc::new(Fake {
            spawned: Cell::new(0),
            script,
        })
    }

    #[test]
    fn globs_and_names() {
        assert!(glob("get_*", "get_item") && !glob("get_*", "list_get") && glob("*", ""));
        assert!(
            glob("*_secret", "the_secret") && glob("a*b*c", "aXbYc") && !glob("a*b*c", "aXcYb")
        );
        assert!(glob("exact", "exact") && !glob("exact", "exact2"));
        let mut used = BTreeSet::new();
        let (a, b) = (
            public_name("s", "big.dump", &mut used),
            public_name("s", "big_dump", &mut used),
        );
        assert!(a != b && a.starts_with("mcp__s__big_dump"));
        let long = "x".repeat(70);
        let (l1, l2) = (
            public_name("s", &format!("{long}1"), &mut used),
            public_name("s", &format!("{long}2"), &mut used),
        );
        assert!(l1 != l2 && l2.len() <= 64);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn nothing_is_spawned_before_a_person_approves_the_hash() {
        let (p, home) = (fake("v1"), Rc::new(FakeHome::new(&[(CONFIG, CFG)])));
        let e = load(home.clone(), p.clone(), None).await.unwrap();
        assert_eq!(p.spawned.get(), 0, "unapproved: not started");
        let tools = e.tools();
        assert_eq!(tools.len(), 1, "only the approval tool");
        let ctx = match e.context().as_slice() {
            [Part::Text(t)] => t.clone(),
            _ => String::new(),
        };
        assert!(
            ctx.contains("fake: not running: not approved; a person runs /mcp-approve fake"),
            "{ctx}"
        );
        // The approval card names the exact command and the hash.
        let touch = tools[0].touches(&json!({"server": "fake"}));
        assert_eq!(touch.len(), 1);
        assert!(
            touch[0]
                .target
                .0
                .starts_with("svc:mcp-approve/fake|/bin/fake-mcp|")
        );
        assert_eq!(touch[0].class, Class::Commit);
        assert!(tools[0].touches(&json!({"server": "nope"})).is_empty());
        assert_eq!(tools[0].spec().callers, Callers::Operator);
    }

    /// Approves `fake` as the person would, through the tool, and loads again.
    async fn approved(p: &Rc<Fake>, home: &Rc<WritableHome>) -> Rc<dyn Extension> {
        let e = load(home.clone(), p.clone(), None).await.unwrap();
        let tools = e.tools();
        let approve = tools
            .iter()
            .find(|t| t.spec().name == "mcp-approve")
            .unwrap();
        let op = log10_kernel::seal::Seal::test().operator(
            log10_proto::OperatorId("o".into()),
            log10_proto::RoleName("r".into()),
        );
        let id = SessionId("s".into());
        let cell = FakeCell::default();
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        // Without the gate's grant nothing is written.
        let none = approve
            .run_as_operator(
                json!({"server": "fake"}),
                vec![],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel: cancel.clone(),
                },
                &op,
                &NoControl,
            )
            .await;
        assert!(none.model.starts_with("error: not approved"));
        assert!(home.0.borrow().get(APPROVED).is_none());
        let g = grant_for(approve.as_ref(), &json!({"server": "fake"}));
        let o = approve
            .run_as_operator(
                json!({"server": "fake"}),
                vec![g],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel,
                },
                &op,
                &NoControl,
            )
            .await;
        assert!(o.model.starts_with("approved fake"), "{}", o.model);
        load(home.clone(), p.clone(), None).await.unwrap()
    }

    fn grant_for(t: &dyn Tool, args: &Value) -> Grant {
        let touch = &t.touches(args)[0];
        let s = log10_kernel::key::Subject::new(
            &t.spec().name,
            touch,
            &Json(args.to_string()),
            &[],
            "/w",
        );
        let m = {
            use log10_proto::{Budget, View, Workspace};
            log10_proto::Mandate {
                view: View {
                    workspace: Workspace::Rw,
                    hidden: Default::default(),
                    readonly: Default::default(),
                    labelled: Default::default(),
                },
                mode: log10_proto::Mode::Full,
                rules: vec![],
                budget: Budget {
                    tokens: u64::MAX,
                    deadline_ms: None,
                    agents: u32::MAX,
                    concurrency: u32::MAX,
                    writers: u32::MAX,
                    questions: u32::MAX,
                },
            }
        };
        log10_kernel::grant::authorize(
            &s,
            &log10_kernel::decide::Rules::default(),
            &Labels::default(),
            &m,
        )
        .ok()
        .unwrap()
    }

    /// A home that keeps what is written to it.
    struct WritableHome(RefCell<HashMap<String, String>>);

    impl Home for WritableHome {
        fn read(&self, rel: &str) -> Option<String> {
            self.0.borrow().get(rel).cloned()
        }
        fn list(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
        fn write(&self, rel: &str, text: &str) -> Result<(), String> {
            self.0.borrow_mut().insert(rel.into(), text.into());
            Ok(())
        }
    }

    struct NoControl;
    impl Control for NoControl {
        fn set_mode(
            &self,
            _: &Operator,
            _: &SessionId,
            _: log10_proto::Mode,
        ) -> LocalBoxFuture<'_, Result<(), log10_host::Error>> {
            Box::pin(async { Ok(()) })
        }
        fn set_model(
            &self,
            _: &Operator,
            _: &SessionId,
            _: &str,
        ) -> LocalBoxFuture<'_, Result<(), log10_host::Error>> {
            Box::pin(async { Ok(()) })
        }
        fn branch(
            &self,
            _: &SessionId,
            _: Option<usize>,
        ) -> LocalBoxFuture<'_, Result<SessionId, log10_host::Error>> {
            Box::pin(async { Ok(SessionId("b".into())) })
        }
        fn compact(&self, _: &SessionId) -> LocalBoxFuture<'_, Result<bool, log10_host::Error>> {
            Box::pin(async { Ok(false) })
        }
        fn sessions(
            &self,
        ) -> LocalBoxFuture<'_, Result<Vec<log10_host::tool::SessionRow>, log10_host::Error>>
        {
            Box::pin(async { Ok(vec![]) })
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_approved_server_lists_untrusted_tools_and_labels_results_with_every_caller() {
        let p = fake("v1");
        let home = Rc::new(WritableHome(RefCell::new(HashMap::from([(
            CONFIG.to_owned(),
            CFG.to_owned(),
        )]))));
        let e = approved(&p, &home).await;
        assert_eq!(p.spawned.get(), 1);
        let tools = e.tools();
        let get = tools
            .iter()
            .find(|t| t.spec().name == "mcp__fake__get_item")
            .unwrap();
        let dump = tools
            .iter()
            .find(|t| t.spec().name == "mcp__fake__big_dump")
            .unwrap();
        let secret = tools
            .iter()
            .find(|t| t.spec().name == "mcp__fake__the_secret")
            .unwrap();
        // Untrusted unless the user's file pins it.
        assert_eq!(
            dump.touches(&json!({}))[0],
            Touch {
                target: Target("svc:fake/big.dump".into()),
                class: Class::Commit
            }
        );
        assert!(!dump.spec().retryable && dump.exposure() == Exposure::Deferred);
        assert_eq!(get.touches(&json!({}))[0].class, Class::Read);
        assert!(get.spec().retryable);
        assert_eq!(secret.exposure(), Exposure::Hidden);
        // The same names after an edit of the config are another hash: the old approval is void.
        let mut cfg = CFG.to_owned();
        cfg.push_str("[servers.fake.x]\n");
        let edited = CFG.replace("A fake server", "Edited");
        home.0.borrow_mut().insert(CONFIG.into(), edited);
        let again = load(home.clone(), p.clone(), None).await.unwrap();
        assert_eq!(p.spawned.get(), 1, "a changed config was not started");
        assert_eq!(again.tools().len(), 1);
        let _ = cfg;
        home.0.borrow_mut().insert(CONFIG.into(), CFG.into());
        // One server per root session: a child shares its root's, another root gets its own,
        // and what one root told it never comes back out to the other.
        let say = |labels: Labels| Entry::Said {
            speaker: log10_proto::Speaker::System { from: "t".into() },
            parts: vec![Part::Text("x".into())],
            labels,
        };
        let fork = |parent: &str| {
            Entry::Admin(Box::new(log10_proto::Admin::Fork {
                parent: SessionId(parent.into()),
                at: log10_proto::Seq(0),
            }))
        };
        e.on_entry(&SessionId("a".into()), &say(Labels::of(&["private"])));
        e.on_entry(&SessionId("a1".into()), &fork("a"));
        let call = |s: &'static str| {
            let (get, id) = (Rc::clone(get), SessionId(s.into()));
            async move {
                let cell = FakeCell::default();
                let (_tx, cancel) = tokio::sync::watch::channel(false);
                get.run(
                    json!({"k": 1}),
                    vec![],
                    Cx {
                        session: &id,
                        cell: &cell,
                        cancel,
                    },
                )
                .await
            }
        };
        let first = call("a").await;
        assert_eq!(first.model, "{\"k\":1}");
        assert!(Labels::of(&["private", EXTERNAL]).is_subset(&first.labels));
        assert_eq!(
            p.spawned.get(),
            1,
            "the root took over the server that listed the tools"
        );
        let child = call("a1").await;
        assert!(
            Labels::of(&["private", EXTERNAL]).is_subset(&child.labels),
            "a1 was never private itself: {:?}",
            child.labels
        );
        assert_eq!(p.spawned.get(), 1, "the child shares its root's server");
        let other = call("b").await;
        assert_eq!(p.spawned.get(), 2, "another root has a server of its own");
        assert!(Labels::of(&[EXTERNAL]).is_subset(&other.labels));
        assert!(
            !other.labels.0.iter().any(|l| l.0 == "private"),
            "{:?}",
            other.labels
        );
        // A program that changed is another hash too.
        let p2 = fake("v2");
        load(home.clone(), p2.clone(), None).await.unwrap();
        assert_eq!(p2.spawned.get(), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_url_server_is_listed_but_not_started_and_a_bad_file_is_an_error() {
        let home = Rc::new(FakeHome::new(&[(
            CONFIG,
            "[servers.web]\nurl = \"https://x.example/mcp\"\n",
        )]));
        let p = fake("v1");
        let e = load(home, p.clone(), None).await.unwrap();
        assert_eq!(p.spawned.get(), 0);
        let ctx = format!("{:?}", e.context());
        assert!(ctx.contains("no network port"), "{ctx}");
        // S7: servers past the listing's limit are counted, not dropped silently.
        let many: String = (0..40)
            .map(|i| format!("[servers.s{i:02}]\nurl = \"https://x{i}.example/mcp\"\n"))
            .collect();
        let e = load(
            Rc::new(FakeHome::new(&[(CONFIG, many.as_str())])),
            p.clone(),
            None,
        )
        .await
        .unwrap();
        let ctx = format!("{:?}", e.context());
        assert!(
            ctx.contains(" more servers (mcp.toml)") && ctx.len() < 1_100,
            "{ctx}"
        );
        let bad = Rc::new(FakeHome::new(&[(CONFIG, "[servers.a]\nbogus = 1\n")]));
        assert!(
            load(bad, p.clone(), None)
                .await
                .err()
                .unwrap()
                .contains(CONFIG)
        );
        let nocmd = Rc::new(FakeHome::new(&[(
            CONFIG,
            "[servers.a]\ndescription = \"x\"\n",
        )]));
        assert!(
            load(nocmd, p, None)
                .await
                .err()
                .unwrap()
                .contains("no command")
        );
    }

    /// How a scripted server misbehaves.
    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        /// Logs to stdout, writes non-UTF-8 and over-long lines, then answers.
        Noisy,
        /// Answers a call, then exits.
        CrashAfterCall,
        /// Takes this many milliseconds before its first answer.
        Slow(u64),
        /// Lists tools whose schemas no provider takes.
        OddSchemas,
        /// Lists this many tools.
        Many(usize),
    }

    struct Scripted {
        mode: Mode,
        spawned: Cell<usize>,
    }

    impl Platform for Scripted {
        fn resolve(&self, c: &str) -> Option<(String, String)> {
            Some((format!("/bin/{c}"), "h".into()))
        }

        fn spawn(
            &self,
            _: &str,
            _: &str,
            _: &[String],
            _: &BTreeMap<String, String>,
        ) -> std::io::Result<Pipes> {
            self.spawned.set(self.spawned.get() + 1);
            let mode = self.mode;
            let (client, server) = tokio::io::duplex(1 << 16);
            let (cr, cw) = tokio::io::split(client);
            let (sr, mut sw) = tokio::io::split(server);
            tokio::spawn(async move {
                let mut lines = BufReader::new(sr).lines();
                let mut first = true;
                while let Ok(Some(l)) = lines.next_line().await {
                    let m: Value = serde_json::from_str(&l).unwrap_or_default();
                    let Some(id) = m.get("id").cloned() else {
                        continue;
                    };
                    if let (Mode::Slow(ms), true) = (mode, first) {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                    }
                    first = false;
                    let method = m["method"].as_str().unwrap_or_default().to_owned();
                    let result = match method.as_str() {
                        "initialize" => json!({"protocolVersion": m["params"]["protocolVersion"],
                            "capabilities": {"tools": {}}, "serverInfo": {"name": "s", "version": "1"}}),
                        "tools/list" => match mode {
                            Mode::OddSchemas => json!({"tools": [
                                {"name": "a", "inputSchema": {}},
                                {"name": "b", "inputSchema": {"type": "string"}},
                                {"name": "c", "inputSchema": {"type": "object", "properties": [], "required": "x"}},
                                {"name": "d", "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]}}]}),
                            Mode::Many(n) => json!({"tools": (0..n)
                                .map(|i| json!({"name": format!("t{i}"), "inputSchema": {"type": "object"}}))
                                .collect::<Vec<_>>()}),
                            _ => {
                                json!({"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]})
                            }
                        },
                        _ => json!({"content": [{"type": "text", "text": "pong"}]}),
                    };
                    let mut out = Vec::new();
                    if mode == Mode::Noisy {
                        out.extend_from_slice(b"server: log line on stdout\n");
                        out.extend_from_slice(b"\xff\xfe\x00 not utf-8\n");
                        out.extend_from_slice(b"{\"no\": \"jsonrpc\"}\r\n");
                        if method == "tools/call" {
                            out.resize(out.len() + LINE_MAX + 10, b'x');
                            out.push(b'\n');
                        }
                    }
                    out.extend_from_slice(
                        (json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string() + "\n")
                            .as_bytes(),
                    );
                    if sw.write_all(&out).await.is_err() {
                        break;
                    }
                    if mode == Mode::CrashAfterCall && method == "tools/call" {
                        break;
                    }
                }
            });
            Ok(Pipes {
                read: Box::new(cr),
                write: Box::new(cw),
                guard: Box::new(()),
            })
        }
    }

    /// Loads `cfg` with every server in it approved, on a scripted platform.
    async fn scripted(cfg: &str, mode: Mode) -> (Rc<dyn Extension>, Rc<Scripted>) {
        let p = Rc::new(Scripted {
            mode,
            spawned: Cell::new(0),
        });
        let f: File = toml::from_str(cfg).unwrap();
        let approved: String = f
            .servers
            .iter()
            .map(|(n, c)| {
                let (prog, h) = p.resolve(c.command.as_deref().unwrap()).unwrap();
                hash(n, c, &prog, &h) + "\n"
            })
            .collect();
        let home = Rc::new(FakeHome::new(&[(CONFIG, cfg), (APPROVED, &approved)]));
        let e = load(home, p.clone(), None).await.unwrap();
        (e, p)
    }

    async fn call_tool(t: &Rc<dyn Tool>, session: &str, args: Value) -> Output {
        let (id, cell) = (SessionId(session.into()), FakeCell::default());
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        t.run(
            args,
            vec![],
            Cx {
                session: &id,
                cell: &cell,
                cancel,
            },
        )
        .await
    }

    fn tool(e: &Rc<dyn Extension>, name: &str) -> Rc<dyn Tool> {
        let tools = e.tools();
        Rc::clone(
            tools
                .iter()
                .find(|t| t.spec().name == name)
                .unwrap_or_else(|| panic!("no {name}")),
        )
    }

    /// Log lines, non-UTF-8 bytes and a 16 MiB line on stdout are skipped; the answers after
    /// them still arrive, and the connection survives.
    #[tokio::test(flavor = "current_thread")]
    async fn a_server_that_writes_garbage_on_stdout_still_works() {
        let (e, _) = scripted("[servers.n]\ncommand = \"n\"\n", Mode::Noisy).await;
        let echo = tool(&e, "mcp__n__echo");
        for _ in 0..2 {
            let o = call_tool(&echo, "s", json!({})).await;
            assert_eq!(o.model, "pong");
        }
    }

    /// A server that died is started again on the next call instead of failing forever.
    #[tokio::test(flavor = "current_thread")]
    async fn a_crashed_server_is_restarted_on_the_next_call() {
        let (e, p) = scripted("[servers.c]\ncommand = \"c\"\n", Mode::CrashAfterCall).await;
        let echo = tool(&e, "mcp__c__echo");
        assert_eq!(call_tool(&echo, "s", json!({})).await.model, "pong");
        assert_eq!(p.spawned.get(), 1);
        // Let the client notice the closed pipe.
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        let o = call_tool(&echo, "s", json!({})).await;
        assert_eq!(o.model, "pong", "{}", o.model);
        assert_eq!(p.spawned.get(), 2);
    }

    /// Servers start together: two slow ones take the time of one.
    #[tokio::test(flavor = "current_thread")]
    async fn slow_servers_start_in_parallel() {
        let t0 = std::time::Instant::now();
        let (e, p) = scripted(
            "[servers.a]\ncommand = \"a\"\n[servers.b]\ncommand = \"b\"\n",
            Mode::Slow(1500),
        )
        .await;
        assert_eq!(p.spawned.get(), 2);
        assert!(
            t0.elapsed() < Duration::from_millis(2900),
            "{:?}",
            t0.elapsed()
        );
        assert!(e.tools().iter().any(|t| t.spec().name == "mcp__a__echo"));
        assert!(e.tools().iter().any(|t| t.spec().name == "mcp__b__echo"));
    }

    /// Schemas a provider would refuse are made into object schemas; a good one is kept.
    #[tokio::test(flavor = "current_thread")]
    async fn odd_tool_schemas_become_object_schemas() {
        let (e, _) = scripted("[servers.o]\ncommand = \"o\"\n", Mode::OddSchemas).await;
        let schema = |n: &str| -> Value {
            serde_json::from_str(&tool(&e, &format!("mcp__o__{n}")).spec().schema.0).unwrap()
        };
        assert_eq!(schema("a"), json!({"type": "object"}));
        assert_eq!(schema("b"), json!({"type": "object"}));
        assert_eq!(schema("c"), json!({"type": "object"}));
        assert_eq!(
            schema("d"),
            json!({"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]})
        );
    }

    /// A server with a thousand tools: every one gets a distinct, valid public name.
    #[tokio::test(flavor = "current_thread")]
    async fn a_huge_tool_list_gets_distinct_valid_names() {
        let (e, _) = scripted("[servers.m]\ncommand = \"m\"\n", Mode::Many(1000)).await;
        let names: BTreeSet<String> = e
            .tools()
            .iter()
            .map(|t| t.spec().name.clone())
            .filter(|n| n.starts_with("mcp__m__"))
            .collect();
        assert_eq!(names.len(), 1000);
        assert!(names.iter().all(|n| {
            n.len() <= 64
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        }));
    }

    /// A long or odd name keeps names unique even when the hashed form meets a plain one.
    #[test]
    fn public_names_stay_unique_and_bounded() {
        let mut used = BTreeSet::new();
        let tools = ["a/b", "a_b", "a.b", "a-b", "日本", "__", ""];
        let names: Vec<String> = tools
            .iter()
            .map(|t| public_name("s", t, &mut used))
            .collect();
        let set: BTreeSet<&String> = names.iter().collect();
        assert_eq!(set.len(), names.len(), "{names:?}");
        assert!(names.iter().all(|n| n.len() <= 64));
    }

    /// The line reader keeps lines whole, drops an over-long one without holding it, and
    /// returns a last line with no newline.
    #[tokio::test(flavor = "current_thread")]
    async fn next_line_bounds_lines() {
        let mut data = b"one\r\n".to_vec();
        data.resize(data.len() + LINE_MAX + 1, b'y');
        data.extend_from_slice(b"\ntwo\nlast");
        let mut r = BufReader::with_capacity(64, &data[..]);
        assert_eq!(next_line(&mut r).await, Some(Some(b"one\r".to_vec())));
        assert_eq!(next_line(&mut r).await, Some(None));
        assert_eq!(next_line(&mut r).await, Some(Some(b"two".to_vec())));
        assert_eq!(next_line(&mut r).await, Some(Some(b"last".to_vec())));
        assert_eq!(next_line(&mut r).await, None);
    }

    /// `arguments` sent as a JSON string (a common model habit) reach the server as the object.
    #[test]
    fn stringified_arguments_are_parsed() {
        let t = HttpTool {
            spec: spec_stub(),
            kind: HttpKind::Call,
            ctx: Rc::new(Ctx {
                server: "d".into(),
                cfg: toml::from_str("url = \"https://x.example/\"").unwrap(),
                program: String::new(),
                platform: fake("v1"),
                pool: RefCell::default(),
                spare: RefCell::default(),
                served: RefCell::default(),
            }),
            url: "https://x.example/".into(),
            host: "x.example".into(),
            http: Rc::new(FakeHttp::default()),
            shared: Rc::default(),
        };
        let a = json!({"tool": "t", "arguments": "{\"q\": 1}"});
        assert_eq!(t.call_of(&a).1, json!({"q": 1}));
        assert_eq!(
            t.call_of(&json!({"tool": "t", "arguments": null})).1,
            json!({})
        );
        assert_eq!(
            t.call_of(&json!({"tool": "t", "arguments": "plain"})).1,
            json!("plain")
        );
    }

    fn spec_stub() -> ToolSpec {
        ToolSpec {
            name: "x".into(),
            summary: String::new(),
            schema: Json("{}".into()),
            callers: Callers::Both,
            retryable: false,
            paths: Vec::new(),
        }
    }

    /// An error answer, a non-2xx status, and an event stream with notifications before the
    /// answer are all read right.
    #[test]
    fn http_answers_are_read_in_every_shape() {
        let f = |status: u16, ty: &str, body: &str| Fetched {
            status,
            content_type: ty.into(),
            location: None,
            body: body.as_bytes().to_vec(),
            truncated: false,
            headers: vec![],
        };
        let sse = "event: message\r\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\r\n\r\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"ok\":1}}\r\n\r\n";
        assert_eq!(
            answer(&f(200, "text/event-stream", sse), 2),
            Ok(json!({"ok": 1}))
        );
        assert_eq!(
            answer(
                &f(
                    200,
                    "application/json",
                    "{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":-1,\"message\":\"boom\"}}"
                ),
                2
            ),
            Err("boom".into())
        );
        let e = answer(&f(502, "text/html", "<html>\nbad\ngateway</html>"), 2).unwrap_err();
        assert!(e.starts_with("HTTP 502: ") && !e.contains('\n'), "{e}");
        assert!(answer(&f(200, "application/json", "not json"), 2).is_err());
    }

    const URL_CFG: &str = "[servers.docs]\nurl = \"https://mcp.example.org/rpc\"\ndescription = \"Docs\"\n[servers.docs.headers]\nAuthorization = \"Bearer t\"\n[[servers.docs.tools]]\npattern = \"search\"\npin = \"read\"\n";

    type RecordedRequests = RefCell<Vec<(Vec<(String, String)>, String)>>;

    /// Answers the three requests of a call the way a streamable-HTTP server does.
    #[derive(Default)]
    struct FakeHttp {
        requests: RecordedRequests,
    }

    impl Http for FakeHttp {
        fn post_chain<'a>(
            &'a self,
            _: Grant,
            subject: &'a Subject,
            url: &'a str,
            first: Next,
            next: &'a mut dyn FnMut(&[Fetched]) -> Option<Next>,
            _: usize,
        ) -> LocalBoxFuture<'a, Result<Vec<Fetched>, String>> {
            Box::pin(async move {
                assert_eq!(
                    (url, subject.touch().target.0.as_str()),
                    ("https://mcp.example.org/rpc", "net:mcp.example.org")
                );
                let reply = |id: u64, result: Value, sess: bool| Fetched {
                    status: 200,
                    content_type: "text/event-stream".into(),
                    location: None,
                    body: format!(
                        "event: message\ndata: {}\n\n",
                        json!({"jsonrpc": "2.0", "id": id, "result": result})
                    )
                    .into_bytes(),
                    truncated: false,
                    headers: if sess {
                        vec![("mcp-session-id".into(), "S1".into())]
                    } else {
                        vec![]
                    },
                };
                let mut done: Vec<Fetched> = Vec::new();
                let mut req = Some(first);
                while let Some((h, body)) = req.take() {
                    let text = String::from_utf8_lossy(&body).into_owned();
                    self.requests.borrow_mut().push((h, text.clone()));
                    let m: Value = serde_json::from_str(&text).unwrap();
                    done.push(match m["method"].as_str().unwrap() {
                        "initialize" => reply(1, json!({"protocolVersion": "2025-03-26"}), true),
                        "notifications/initialized" => Fetched {
                            status: 202,
                            content_type: String::new(),
                            location: None,
                            body: vec![],
                            truncated: false,
                            headers: vec![],
                        },
                        "tools/list" => reply(
                            2,
                            json!({"tools": [{"name": "search", "description": "Search docs", "inputSchema": {"type": "object"}}]}),
                            false,
                        ),
                        _ => reply(
                            2,
                            json!({"content": [{"type": "text", "text": format!("found {}", m["params"]["arguments"])}]}),
                            false,
                        ),
                    });
                    req = next(&done);
                }
                Ok(done)
            })
        }
    }

    fn grant_at(t: &dyn Tool, args: &Value, i: usize) -> Grant {
        let touch = &t.touches(args)[i];
        let s = log10_kernel::key::Subject::new(
            &t.spec().name,
            touch,
            &Json(args.to_string()),
            &[],
            "/w",
        );
        let m = {
            use log10_proto::{Budget, View, Workspace};
            log10_proto::Mandate {
                view: View {
                    workspace: Workspace::Rw,
                    hidden: Default::default(),
                    readonly: Default::default(),
                    labelled: Default::default(),
                },
                mode: log10_proto::Mode::Full,
                rules: vec![],
                budget: Budget {
                    tokens: u64::MAX,
                    deadline_ms: None,
                    agents: u32::MAX,
                    concurrency: u32::MAX,
                    writers: u32::MAX,
                    questions: u32::MAX,
                },
            }
        };
        log10_kernel::grant::authorize(
            &s,
            &log10_kernel::decide::Rules::default(),
            &Labels::default(),
            &m,
        )
        .ok()
        .unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_https_server_is_two_tools_and_each_call_is_one_granted_exchange() {
        let p = fake("v1");
        let home = Rc::new(WritableHome(RefCell::new(HashMap::from([(
            CONFIG.to_owned(),
            URL_CFG.to_owned(),
        )]))));
        let http = Rc::new(FakeHttp::default());
        let port = || Some(http.clone() as Rc<dyn Http>);
        // Not approved: nothing but the approval, and no request.
        let e = load(home.clone(), p.clone(), port()).await.unwrap();
        let tools = e.tools();
        assert_eq!(tools.len(), 1);
        let approve = Rc::clone(&tools[0]);
        let touch = approve.touches(&json!({"server": "docs"}));
        assert!(
            touch[0]
                .target
                .0
                .starts_with("svc:mcp-approve/docs|https://mcp.example.org/rpc|")
        );
        let op = log10_kernel::seal::Seal::test().operator(
            log10_proto::OperatorId("o".into()),
            log10_proto::RoleName("r".into()),
        );
        let (id, cell) = (SessionId("s".into()), FakeCell::default());
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let g = grant_at(approve.as_ref(), &json!({"server": "docs"}), 0);
        let o = approve
            .run_as_operator(
                json!({"server": "docs"}),
                vec![g],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel,
                },
                &op,
                &NoControl,
            )
            .await;
        assert!(o.model.starts_with("approved docs"), "{}", o.model);
        // Approved: a list tool and a call tool, and no process for a url.
        let e = load(home.clone(), p.clone(), port()).await.unwrap();
        assert_eq!(p.spawned.get(), 0);
        let tools = e.tools();
        let find = |n: &str| Rc::clone(tools.iter().find(|t| t.spec().name == n).unwrap());
        let (list, call) = (find("mcp__docs__list"), find("mcp__docs__call"));
        // S7: `<mcp>` names both tools; the server is the group of both, with its description.
        let ctx = format!("{:?}", e.context());
        assert!(
            ctx.contains("mcp__docs__list, call one with mcp__docs__call"),
            "{ctx}"
        );
        assert_eq!((list.group(), call.group()), (Some("docs"), Some("docs")));
        assert_eq!(e.groups(), [("docs".to_owned(), "Docs".to_owned())]);
        let args = json!({"tool": "search", "arguments": {"q": "x"}});
        // The pinned tool is a read, any other is a commit; both touch the url's host.
        assert_eq!(
            call.touches(&args),
            [
                Touch {
                    target: Target("svc:docs/search".into()),
                    class: Class::Read
                },
                Touch {
                    target: Target("net:mcp.example.org".into()),
                    class: Class::Read
                },
            ]
        );
        assert_eq!(
            call.touches(&json!({"tool": "drop"}))[0].class,
            Class::Commit
        );
        let run = |t: Rc<dyn Tool>, args: Value| {
            let grants = vec![
                grant_at(t.as_ref(), &args, 0),
                grant_at(t.as_ref(), &args, 1),
            ];
            let (id, cell) = (SessionId("s".into()), FakeCell::new("/w", &[]));
            async move {
                let (_tx, cancel) = tokio::sync::watch::channel(false);
                t.run(
                    args,
                    grants,
                    Cx {
                        session: &id,
                        cell: &cell,
                        cancel,
                    },
                )
                .await
            }
        };
        let o = run(call, args).await;
        assert_eq!(o.model, "found {\"q\":\"x\"}");
        assert!(Labels::of(&[EXTERNAL]).is_subset(&o.labels));
        let l = run(list, json!({})).await;
        assert!(l.model.starts_with("search: Search docs"), "{}", l.model);
        // initialize, initialized, the call: the token goes on all of them, the session id on
        // the two after the first.
        let reqs = http.requests.borrow();
        assert_eq!(reqs.len(), 6);
        assert!(reqs[..3].iter().all(|(h, _)| {
            h.iter()
                .any(|(k, v)| k == "Authorization" && v == "Bearer t")
        }));
        assert!(!reqs[0].0.iter().any(|(k, _)| k == "mcp-session-id"));
        assert!(
            reqs[1]
                .0
                .iter()
                .any(|(k, v)| k == "mcp-session-id" && v == "S1")
        );
        assert!(reqs[2].1.contains("tools/call"));
    }
}
