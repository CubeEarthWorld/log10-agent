//! MCP client over the official Rust SDK `rmcp` (design 3.4 「大量の道具と MCP」).
//!
//! A server starts only if its config hash is in the approved set (the human approval flow is
//! the caller's). Its tools become host tools named `mcp__<server>__<tool>` with the exposure and
//! connector class the config gives them; results are external text, shaped like `bash` output.
//! Phase 1 speaks stdio only: rmcp's HTTP transports pull reqwest, and HTTP must go through the
//! egress proxy anyway.

use crate::cell::Output;
use crate::error::Error;
use crate::tools::{HostTool, text};
use futures_util::future::LocalBoxFuture;
use log10_kernel::catalog::{Exposure, Tool, matches};
use log10_kernel::policy::Class;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::service::{RoleClient, RunningService};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};

/// Per-tool overrides; `pattern` matches the server's tool name, `*` is any run of characters.
/// Later rules win.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRule {
    pub pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<Exposure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<Class>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    /// `[A-Za-z0-9-]`, also the catalog group.
    pub name: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// The only variables beyond the base allowlist the server sees (its own credentials).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub url: Option<String>,
    /// One line for the index.
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub exposure: Exposure,
    #[serde(default)]
    pub tools: Vec<ToolRule>,
}

impl ServerConfig {
    /// What the human approves: everything that decides what runs and what it may do, including
    /// the contents of the local files the command line names by absolute path (a script edited
    /// after approval needs approval again).
    pub fn hash(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(&serde_json::to_vec(self).unwrap_or_default());
        for a in self.command.iter().chain(&self.args) {
            let p = Path::new(a);
            if p.is_absolute()
                && let Ok(bytes) = std::fs::read(p)
            {
                h.update(&[0])
                    .update(a.as_bytes())
                    .update(&[0])
                    .update(&bytes);
            }
        }
        h.finalize().to_hex().to_string()
    }

    /// Exposure and class of one remote tool; a rule matches its remote or its public name. An
    /// undeclared class is `Irreversible` (design 3.3).
    pub fn rule(&self, tool: &str, public: &str) -> (Exposure, Class) {
        let mut out = (self.exposure, Class::Irreversible);
        let hit = |r: &&ToolRule| matches(&r.pattern, tool) || matches(&r.pattern, public);
        for r in self.tools.iter().filter(hit) {
            out.0 = r.exposure.unwrap_or(out.0);
            out.1 = r.class.unwrap_or(out.1);
        }
        out
    }
}

/// A server's stdio, and the child to keep alive (none for in-process transports).
pub struct Pipes {
    pub read: Box<dyn AsyncRead + Send + Unpin>,
    pub write: Box<dyn AsyncWrite + Send + Unpin>,
    pub child: Option<Child>,
}

/// Starts a stdio server. Phase 2 puts this inside the cell.
pub trait Spawn {
    fn spawn(&self, cfg: &ServerConfig) -> std::io::Result<Pipes>;
}

/// Runs the server as a host process with the base environment allowlist plus its own `env`:
/// no other credentials reach it. Its working directory is an empty one of its own, never the
/// workspace, so a relative module or package name cannot resolve to a file the model wrote.
pub struct HostSpawn {
    pub cwd: PathBuf,
}

impl HostSpawn {
    /// `dir` must lie outside every workspace; it is created empty if missing.
    pub fn new(dir: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self { cwd: dir })
    }

    pub fn command(&self, cfg: &ServerConfig) -> std::io::Result<Command> {
        let program = cfg
            .command
            .as_deref()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no command"))?;
        let mut c = Command::new(program);
        c.args(&cfg.args).current_dir(&self.cwd).env_clear();
        let base = log10_cell::ENV_ALLOW.iter();
        c.envs(base.filter_map(|k| std::env::var_os(k).map(|v| (*k, v))));
        c.envs(&cfg.env);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        Ok(c)
    }
}

impl Spawn for HostSpawn {
    fn spawn(&self, cfg: &ServerConfig) -> std::io::Result<Pipes> {
        let mut child = self.command(cfg)?.spawn()?;
        let closed = || std::io::Error::other("no stdio");
        let read = child.stdout.take().ok_or_else(closed)?;
        let write = child.stdin.take().ok_or_else(closed)?;
        Ok(Pipes {
            read: Box::new(read),
            write: Box::new(write),
            child: Some(child),
        })
    }
}

fn fail(server: &str, e: impl std::fmt::Display) -> Error {
    Error::Cell(format!("mcp server `{server}`: {e}"))
}

/// Provider tool names are `[A-Za-z0-9_-]{1,64}`.
fn tool_name(server: &str, tool: &str) -> String {
    let t: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("mcp__{server}__{t}").chars().take(64).collect()
}

/// `tool_name`, or on a collision (`a.b` vs `a_b`, two names cut at 64) the name with a short
/// hash of the remote name, so no tool is dropped.
fn unique_name(server: &str, tool: &str, used: &mut BTreeSet<String>) -> String {
    let mut n = tool_name(server, tool);
    if used.contains(&n) {
        let tag = blake3::hash(tool.as_bytes()).to_hex();
        let base: String = n.chars().take(64 - 7).collect();
        n = format!("{base}_{}", tag.get(..6).unwrap_or_default());
    }
    used.insert(n.clone());
    n
}

/// Passes only JSON-RPC lines on to the client and remembers that a line was not one, so a call
/// that then waits in vain can say why.
fn screen(
    read: Box<dyn AsyncRead + Send + Unpin>,
    bad: Arc<AtomicBool>,
) -> Box<dyn AsyncRead + Send + Unpin> {
    let (ours, mut theirs) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let ok = serde_json::from_str::<Value>(&l).is_ok_and(|v| v.get("jsonrpc").is_some());
            if !ok {
                bad.store(true, Ordering::Relaxed);
                continue;
            }
            if theirs.write_all(format!("{l}\n").as_bytes()).await.is_err() {
                break;
            }
        }
    });
    Box::new(ours)
}

pub struct McpServer {
    cfg: ServerConfig,
    client: RunningService<RoleClient, ()>,
    tools: Vec<rmcp::model::Tool>,
    /// The server sent a line that is not JSON-RPC.
    bad: Arc<AtomicBool>,
    _child: Option<Child>,
}

impl McpServer {
    fn waited(&self, limit: Duration) -> String {
        if self.bad.load(Ordering::Relaxed) {
            "error: the server sent invalid JSON-RPC".into()
        } else {
            format!("error: timed out after {}s", limit.as_secs())
        }
    }
}

impl McpServer {
    /// Refuses before spawning anything unless `cfg.hash()` is in `approved`. `limit` bounds the
    /// handshake and the tool listing.
    pub async fn start(
        cfg: ServerConfig,
        approved: &BTreeSet<String>,
        spawn: &impl Spawn,
        limit: Duration,
    ) -> Result<Rc<Self>, Error> {
        let n = cfg.name.clone();
        if n.is_empty() || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(fail(&n, "name must be [A-Za-z0-9-]"));
        }
        if !approved.contains(&cfg.hash()) {
            return Err(fail(&n, format!("not approved (config {})", cfg.hash())));
        }
        if cfg.url.is_some() {
            return Err(fail(&n, "HTTP servers are not supported yet"));
        }
        let p = spawn.spawn(&cfg).map_err(|e| fail(&n, e))?;
        let bad = Arc::new(AtomicBool::new(false));
        let read = screen(p.read, bad.clone());
        let up = async {
            let client = ().serve((read, p.write)).await.map_err(|e| fail(&n, e))?;
            let tools = client.list_all_tools().await.map_err(|e| fail(&n, e))?;
            Ok::<_, Error>((client, tools))
        };
        let why = |b: &AtomicBool| match b.load(Ordering::Relaxed) {
            true => "sent invalid JSON-RPC",
            false => "did not start in time",
        };
        let (client, tools) = tokio::time::timeout(limit, up)
            .await
            .map_err(|_| fail(&n, why(&bad)))??;
        Ok(Rc::new(Self {
            cfg,
            client,
            tools,
            bad,
            _child: p.child,
        }))
    }

    /// Host tools for the registry. Long results are spooled under the calling session's
    /// workspace (`.log10/out`, links refused); `spool` is the fallback without one.
    pub fn host_tools(
        self: &Rc<Self>,
        spool: &Rc<log10_cell::Tools>,
        limit: Duration,
    ) -> Vec<Rc<dyn HostTool>> {
        let s = &self.cfg.name;
        let mut used = BTreeSet::new();
        self.tools
            .iter()
            .map(|t| {
                let name = unique_name(s, &t.name, &mut used);
                let (exposure, class) = self.cfg.rule(&t.name, &name);
                let spec = Tool {
                    name,
                    group: s.clone(),
                    description: t.description.as_deref().unwrap_or_default().to_owned(),
                    schema: Value::Object((*t.input_schema).clone()),
                    exposure,
                    class,
                };
                Rc::new(McpTool {
                    server: self.clone(),
                    remote: t.name.to_string(),
                    spec,
                    spool: spool.clone(),
                    limit,
                }) as Rc<dyn HostTool>
            })
            .collect()
    }
}

struct McpTool {
    server: Rc<McpServer>,
    remote: String,
    spec: Tool,
    spool: Rc<log10_cell::Tools>,
    limit: Duration,
}

impl HostTool for McpTool {
    fn spec(&self) -> &Tool {
        &self.spec
    }
    fn external(&self) -> bool {
        true
    }
    fn call<'a>(&'a self, args: Value) -> LocalBoxFuture<'a, Result<Output, Error>> {
        Box::pin(self.run(args, None))
    }
    fn call_in<'a>(
        &'a self,
        args: Value,
        workspace: &'a std::path::Path,
    ) -> LocalBoxFuture<'a, Result<Output, Error>> {
        Box::pin(self.run(args, Some(workspace)))
    }
}

impl McpTool {
    async fn run(&self, args: Value, workspace: Option<&std::path::Path>) -> Result<Output, Error> {
        let Value::Object(args) = args else {
            return Ok(text("error: arguments must be an object".into()));
        };
        let req = CallToolRequestParams::new(self.remote.clone()).with_arguments(args);
        let r = tokio::time::timeout(self.limit, self.server.client.call_tool(req)).await;
        let r = match r {
            Err(_) => return Ok(text(self.server.waited(self.limit))),
            Ok(Err(e)) => return Ok(text(format!("error: {e}"))),
            Ok(Ok(r)) => r,
        };
        let mut body: Vec<String> = r
            .content
            .iter()
            .map(|c| match c {
                ContentBlock::Text(t) => t.text.clone(),
                ContentBlock::Image(_) => "[image omitted]".into(),
                ContentBlock::Audio(_) => "[audio omitted]".into(),
                _ => serde_json::to_string(c).unwrap_or_default(),
            })
            .collect();
        if body.is_empty()
            && let Some(s) = &r.structured_content
        {
            body.push(s.to_string());
        }
        let head = if r.is_error == Some(true) {
            "[error]"
        } else {
            "[ok]"
        };
        let body = body.join("\n");
        // The cell's writer: the spool dir and its parents must be real dirs inside the root.
        let model = match workspace.filter(|w| w.is_dir()) {
            Some(w) => {
                let ws = log10_cell::Tools::new(w, ".log10/out", log10_cell::Shell::detect());
                ws.shape("mcp", head.into(), body).await
            }
            None => self.spool.shape("mcp", head.into(), body).await,
        };
        Ok(text(model))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_kernel::catalog::{Exposure, search};
    use serde_json::json;
    use std::cell::Cell;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn cfg() -> ServerConfig {
        ServerConfig {
            name: "fake".into(),
            command: Some("fake-mcp".into()),
            args: vec![],
            env: BTreeMap::from([("FAKE_TOKEN".into(), "t".into())]),
            url: None,
            description: "A fake server".into(),
            exposure: Exposure::Deferred,
            tools: vec![
                ToolRule {
                    pattern: "get_*".into(),
                    exposure: None,
                    class: Some(Class::Read),
                },
                ToolRule {
                    pattern: "*_secret".into(),
                    exposure: Some(Exposure::Hidden),
                    class: None,
                },
            ],
        }
    }

    /// A minimal MCP server over an in-memory pipe: initialize, tools/list, tools/call.
    struct Fake(Cell<usize>);

    impl Spawn for Fake {
        fn spawn(&self, _: &ServerConfig) -> std::io::Result<Pipes> {
            self.0.set(self.0.get() + 1);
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
                    if m["params"]["name"] == "sleep" {
                        continue; // never answers
                    }
                    if m["params"]["name"] == "garbage" {
                        drop(sw.write_all(b"this is not json-rpc\n").await);
                        continue;
                    }
                    let result = match m["method"].as_str().unwrap_or_default() {
                        "initialize" => json!({"protocolVersion": m["params"]["protocolVersion"],
                            "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "1"}}),
                        "tools/list" => json!({"tools": [
                            {"name": "get_item", "description": "Get an item.", "inputSchema": {"type": "object"}},
                            {"name": "big.dump", "description": "Dump a lot.", "inputSchema": {"type": "object"}},
                            {"name": "big_dump", "description": "Same public name.", "inputSchema": {"type": "object"}},
                            {"name": "garbage", "inputSchema": {"type": "object"}},
                            {"name": "sleep", "inputSchema": {"type": "object"}},
                            {"name": "the_secret", "inputSchema": {"type": "object"}}]}),
                        _ => match m["params"]["name"].as_str().unwrap_or_default() {
                            "sleep" => {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                                json!({"content": []})
                            }
                            "big.dump" => {
                                json!({"content": [{"type": "text", "text": "x".repeat(40_000)}]})
                            }
                            _ => {
                                json!({"content": [{"type": "text", "text": m["params"]["arguments"].to_string()}],
                                "isError": false})
                            }
                        },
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
                child: None,
            })
        }
    }

    #[test]
    fn patterns_hash_and_env() {
        assert!(matches("get_*", "get_item") && !matches("get_*", "list_get"));
        assert!(matches("*_secret", "the_secret") && matches("*", "") && matches("a*b*c", "aXbYc"));
        assert!(
            !matches("a*b*c", "aXcYb") && matches("exact", "exact") && !matches("exact", "exact2")
        );
        let c = cfg();
        assert_eq!(
            c.rule("get_item", "mcp__fake__get_item"),
            (Exposure::Deferred, Class::Read)
        );
        assert_eq!(
            c.rule("the_secret", "mcp__fake__the_secret"),
            (Exposure::Hidden, Class::Irreversible)
        );
        // A hide rule also matches the public name: `x.secret` is not exposed as `x_secret`.
        assert_eq!(
            c.rule("x.secret", "mcp__fake__x_secret").0,
            Exposure::Hidden
        );
        let mut d = c.clone();
        d.args.push("--x".into());
        assert_ne!(c.hash(), d.hash());
        assert_eq!(c.hash(), cfg().hash());
        // A script named by absolute path is part of what was approved.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/mcp-tests");
        let script = tempfile_dir(&dir).join("srv.py");
        std::fs::write(&script, "print(1)").unwrap();
        let mut s = c.clone();
        s.args = vec![script.to_string_lossy().into_owned()];
        let before = s.hash();
        std::fs::write(&script, "print(2)").unwrap();
        assert_ne!(before, s.hash());
        assert_eq!(tool_name("fake", "big.dump"), "mcp__fake__big_dump");
        let mut used = BTreeSet::new();
        let a = unique_name("fake", "big.dump", &mut used);
        let b = unique_name("fake", "big_dump", &mut used);
        let long = "x".repeat(70);
        let (l1, l2) = (
            unique_name("fake", &format!("{long}1"), &mut used),
            unique_name("fake", &format!("{long}2"), &mut used),
        );
        assert!(
            a != b && l1 != l2 && b.len() <= 64 && l2.len() <= 64,
            "{b} {l2}"
        );
        let empty = dir.join("mcp-cwd");
        let spawn = HostSpawn::new(empty.clone()).unwrap();
        assert!(empty.is_dir());
        let cmd = spawn.command(&c).unwrap();
        assert_eq!(cmd.as_std().get_current_dir(), Some(empty.as_path()));
        let envs: Vec<String> = cmd
            .as_std()
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert!(envs.contains(&"FAKE_TOKEN".to_owned()));
        assert!(
            envs.iter()
                .all(|k| k == "FAKE_TOKEN" || log10_cell::ENV_ALLOW.contains(&k.as_str()))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unapproved_servers_never_spawn() {
        let f = Fake(Cell::new(0));
        let e = McpServer::start(cfg(), &BTreeSet::new(), &f, Duration::from_secs(5)).await;
        assert!(e.err().unwrap().to_string().contains("not approved"));
        assert_eq!(f.0.get(), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn tools_list_call_shape_and_time_out() {
        let f = Fake(Cell::new(0));
        let approved = BTreeSet::from([cfg().hash()]);
        let s = McpServer::start(cfg(), &approved, &f, Duration::from_secs(5))
            .await
            .unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/mcp-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let d = tempfile_dir(&dir);
        let spool = Rc::new(log10_cell::Tools::new(
            &d,
            ".log10/out",
            log10_cell::Shell::detect(),
        ));
        let mut reg = crate::tools::Registry::default();
        reg.group("fake", "A fake server");
        for t in s.host_tools(&spool, Duration::from_millis(300)) {
            assert!(t.external());
            reg.add(t).unwrap();
        }
        let c = reg.catalog(&Default::default());
        // 5 small tools fit DIRECT_BUDGET: treated as direct; the hidden one stays hidden. The two
        // `big` tools collide after mangling and both survive.
        assert_eq!(c.names(Exposure::Direct).len(), 5);
        assert_eq!(
            c.get("mcp__fake__the_secret").map(|t| t.exposure),
            Some(Exposure::Hidden)
        );
        assert_eq!(
            c.get("mcp__fake__get_item").map(|t| t.class),
            Some(Class::Read)
        );
        assert!(
            search(&c, "get item", 1).tools.is_empty(),
            "direct tools need no search"
        );
        let o = reg
            .call("mcp__fake__get_item", json!({"id": 7}))
            .await
            .unwrap();
        assert_eq!(o.model, "[ok]\n{\"id\":7}");
        let big = reg.call("mcp__fake__big_dump", json!({})).await.unwrap();
        assert!(
            big.model.len() < 14_000 && big.model.contains("full output: .log10/out/mcp-"),
            "{}",
            big.model.len()
        );
        let slow = reg.call("mcp__fake__sleep", json!({})).await.unwrap();
        assert!(slow.model.starts_with("error: timed out"), "{}", slow.model);
        // From a session: the full text lands in its workspace, where `read` reaches it.
        let ws = d.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let dump = reg.get("mcp__fake__big_dump").unwrap();
        let o = dump.call_in(json!({}), &ws).await.unwrap();
        let at = o.model.split("full output: ").nth(1).unwrap();
        let rel = at.split(';').next().unwrap();
        assert!(rel.starts_with(".log10/out/mcp-"), "{rel}");
        assert!(ws.join(rel).is_file(), "{rel}");
        let bad = reg.call("mcp__fake__garbage", json!({})).await.unwrap();
        assert_eq!(bad.model, "error: the server sent invalid JSON-RPC");
        std::fs::remove_dir_all(&d).ok();
    }

    fn tempfile_dir(base: &std::path::Path) -> PathBuf {
        let d = base.join(format!("t{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}
