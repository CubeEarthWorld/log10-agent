//! `a2a` (design §3.9, E6), on the official A2A v1 crates (a2aproject/a2a-rs).
//!
//! Inbound ([`serve`]): JSON-RPC and SSE on loopback by default, every request with the launch's
//! bearer token; the AgentCard lists the endpoints (the roles a person offered) as skills. A
//! request enters a session of its endpoint as an Agent-speaker Said labelled `external`, and
//! runs under the mode, approver and role the person set for that endpoint; nothing in it can
//! speak as the Operator, so it cannot change mode, rules or approver.
//!
//! Outbound ([`Peers`]): a configured peer is a `spawn`/`send` destination of the `agents`
//! extension. The call touches `net:<peer host>`, so it goes through the gate, and its reply is
//! `external`.
//!
//! TLS: the A2A crates' own TLS features would pull rustls with aws-lc, so they are built
//! without them; the HTTP client is reqwest with `rustls-no-provider` and the Host's
//! rustls-rustcrypto config.

use crate::agents::Remote;
use a2a::{
    A2AError, AgentCard, Message, Part as APart, PartContent, Role as ARole, SendMessageRequest,
    SendMessageResponse, StreamResponse,
};
use a2a_client::A2AClient;
use a2a_client::auth::AuthInterceptor;
use a2a_client::jsonrpc::JsonRpcTransport;
use a2a_server::{
    AgentExecutor, DefaultRequestHandler, ExecutorContext, InMemoryTaskStore, ServiceParams,
    StaticAgentCard,
};
use futures_util::future::LocalBoxFuture;
use futures_util::stream::BoxStream;
use log10_host::cell::Cell;
use log10_host::error::Error;
use log10_host::host::{Front, Start};
use log10_host::model::Model;
use log10_host::store::Store;
use log10_host::{Host, Input};
use log10_kernel::seal::Operator;
use log10_proto::{Approver, EXTERNAL, Entry, Labels, Mode, Part, RoleName, SessionId, TurnEnd};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

/// The file a person writes to offer endpoints (`home/a2a.toml`).
pub const CONFIG: &str = "a2a.toml";
/// Outbound peers (`home/peers.toml`).
pub const PEERS: &str = "peers.toml";

/// One offered role and the mandate it runs under, as the person set it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    /// The skill id on the AgentCard; a request names it in its metadata (`skill`), or gets
    /// the first endpoint.
    pub skill: String,
    #[serde(default)]
    pub description: String,
    pub role: String,
    #[serde(default = "normal")]
    pub mode: Mode,
    /// `none` refuses every confirmation (nobody watches an inbound request).
    #[serde(default = "nobody")]
    pub approver: Approver,
    pub workspace: PathBuf,
    pub model: String,
}

fn normal() -> Mode {
    Mode::Normal
}

fn nobody() -> Approver {
    Approver::None
}

fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 4141))
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "loopback")]
    pub addr: SocketAddr,
    /// Listen beyond loopback; off unless the person turns it on.
    #[serde(default)]
    pub public: bool,
    #[serde(default, rename = "endpoint")]
    pub endpoints: Vec<Endpoint>,
}

impl Config {
    pub fn load(home: &Path) -> Result<Self, String> {
        let path = home.join(CONFIG);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {} (endpoints to offer)", path.display(), e.kind()))?;
        toml::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e.message()))
    }
}

/// A cell rooted at an endpoint's workspace.
pub type Cells = Rc<dyn Fn(&Path) -> Result<Rc<dyn Cell>, String>>;

struct Job {
    skill: Option<String>,
    context: String,
    text: String,
    reply: oneshot::Sender<Result<String, String>>,
}

/// The server side of a request: hands it to the Host's thread and waits for the answer.
struct Exec(mpsc::UnboundedSender<Job>);

fn text_of(parts: &[APart]) -> String {
    parts
        .iter()
        .filter_map(|p| match &p.content {
            PartContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl AgentExecutor for Exec {
    fn execute(
        &self,
        ctx: ExecutorContext,
    ) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
        let tx = self.0.clone();
        let skill = ctx
            .metadata
            .as_ref()
            .and_then(|m| m.get("skill"))
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let text = ctx
            .message
            .as_ref()
            .map(|m| text_of(&m.parts))
            .unwrap_or_default();
        let context = ctx.context_id.clone();
        Box::pin(futures_util::stream::once(async move {
            let (reply, rx) = oneshot::channel();
            let job = Job {
                skill,
                context: context.clone(),
                text,
                reply,
            };
            tx.send(job)
                .map_err(|_| A2AError::internal("the host is gone"))?;
            let answer = rx
                .await
                .map_err(|_| A2AError::internal("the host dropped the request"))?
                .map_err(A2AError::internal)?;
            let mut m = Message::new(ARole::Agent, vec![APart::text(answer)]);
            m.context_id = Some(context);
            Ok(StreamResponse::Message(m))
        }))
    }

    fn cancel(
        &self,
        _ctx: ExecutorContext,
    ) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
        Box::pin(futures_util::stream::once(async {
            Err(A2AError::unsupported_operation("cancel is not supported"))
        }))
    }
}

/// Equal-time comparison, so a wrong token learns nothing from the timing.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn card(cfg: &Config, addr: SocketAddr) -> Result<AgentCard, Error> {
    let skills: Vec<serde_json::Value> = cfg
        .endpoints
        .iter()
        .map(|e| {
            serde_json::json!({"id": e.skill, "name": e.skill, "description": e.description, "tags": [e.role]})
        })
        .collect();
    let v = serde_json::json!({
        "name": "log10",
        "description": "log10 agent host",
        "version": env!("CARGO_PKG_VERSION"),
        "supportedInterfaces": [{"url": format!("http://{addr}/"), "protocolBinding": "JSONRPC", "protocolVersion": a2a::VERSION}],
        "capabilities": {"streaming": true},
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": skills,
        "securitySchemes": {"bearer": {"httpAuthSecurityScheme": {"scheme": "Bearer"}}},
    });
    Ok(serde_json::from_value(v)?)
}

/// The session of one A2A context at one endpoint.
fn session_of(skill: &str, context: &str) -> SessionId {
    let h = blake3::hash(format!("{skill}\0{context}").as_bytes());
    let hex: String = h.to_hex().chars().take(20).collect();
    SessionId(format!("a2a-{hex}"))
}

/// Serves A2A on `cfg.addr` (loopback unless `public`) with `token`, until the returned task
/// ends. Runs in the Host's `LocalSet`. `op` is the person who started it: it starts the
/// endpoint sessions with the settings they wrote, and is never reachable from a request.
pub async fn serve<S: Store + 'static, M: Model + 'static>(
    host: Rc<Host<S, M>>,
    op: Operator,
    cfg: Config,
    token: String,
    cells: Cells,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), Error> {
    if !cfg.addr.ip().is_loopback() && !cfg.public {
        return Err(Error::Refused(format!(
            "a2a: {} is not loopback; set `public = true` in {CONFIG} to listen there",
            cfg.addr
        )));
    }
    if cfg.endpoints.is_empty() {
        return Err(Error::Refused(format!("a2a: {CONFIG} offers no endpoint")));
    }
    let listener = tokio::net::TcpListener::bind(cfg.addr).await?;
    let addr = listener.local_addr()?;
    let (tx, mut rx) = mpsc::unbounded_channel::<Job>();
    let want = format!("Bearer {token}");
    let auth = move |p: &ServiceParams, _: Option<&str>| {
        let ok = p
            .get("authorization")
            .and_then(|v| v.first())
            .is_some_and(|v| same(v.as_bytes(), want.as_bytes()));
        if ok {
            Ok(())
        } else {
            Err(A2AError::invalid_request("unauthenticated"))
        }
    };
    let handler =
        DefaultRequestHandler::new(Exec(tx), InMemoryTaskStore::new()).with_authorizer(auth);
    let router = a2a_server::jsonrpc::jsonrpc_router(Arc::new(handler)).merge(
        a2a_server::agent_card::agent_card_router(Arc::new(StaticAgentCard::new(card(
            &cfg, addr,
        )?))),
    );
    let serve_task = tokio::task::spawn_local(async move {
        drop(axum::serve(listener, router).await);
    });
    struct AbortOnDrop(tokio::task::JoinHandle<()>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let endpoints = Rc::new(cfg.endpoints);
    let op = Rc::new(op);
    let jobs = tokio::task::spawn_local(async move {
        let _guard = AbortOnDrop(serve_task);
        while let Some(job) = rx.recv().await {
            let (host, endpoints, op, cells) = (
                Rc::clone(&host),
                Rc::clone(&endpoints),
                Rc::clone(&op),
                Rc::clone(&cells),
            );
            tokio::task::spawn_local(async move {
                let r = handle(&host, &endpoints, &op, &cells, &job).await;
                drop(job.reply.send(r.map_err(|e| e.to_string())));
            });
        }
    });
    Ok((addr, jobs))
}

async fn handle<S: Store + 'static, M: Model + 'static>(
    host: &Host<S, M>,
    endpoints: &[Endpoint],
    op: &Operator,
    cells: &Cells,
    job: &Job,
) -> Result<String, Error> {
    let e = match &job.skill {
        Some(s) => endpoints.iter().find(|e| e.skill == *s),
        None => endpoints.first(),
    }
    .ok_or_else(|| Error::NotFound(format!("no endpoint {:?}", job.skill)))?;
    let id = session_of(&e.skill, &job.context);
    if host.view(&id).is_err() {
        let cell = cells(&e.workspace).map_err(Error::Cell)?;
        let s = Start {
            role: RoleName(e.role.clone()),
            model: e.model.clone(),
            mode: Some(e.mode),
            approver: Some(e.approver),
            workspace: e.workspace.clone(),
            front: Front::Interactive,
            cell,
            cell_kind: "host",
        };
        if let Err(err) = host.start(op, id.clone(), s).await
            && host.view(&id).is_err()
        {
            return Err(err);
        }
    }
    let input = Input::Agent {
        from: "a2a".into(),
        parts: vec![Part::Text(job.text.clone())],
        labels: Labels::of(&[EXTERNAL]),
    };
    match host.run(&id, Some(input)).await? {
        TurnEnd::Done => {}
        TurnEnd::Cancelled => return Err(Error::Refused("cancelled".into())),
        TurnEnd::Failed { message } => return Err(Error::Refused(message)),
    }
    let entries = host.entries(&id)?;
    Ok(entries
        .iter()
        .rev()
        .find_map(|x| match x {
            Entry::Turn { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    /// The peer's JSON-RPC endpoint.
    pub url: String,
    #[serde(default)]
    pub token: Option<String>,
    /// One line for the target list a model sees (never the URL or the token).
    #[serde(default)]
    pub about: String,
}

/// The A2A peers a session may name in `spawn` and `send`.
pub struct Peers {
    map: BTreeMap<String, Peer>,
    client: reqwest::Client,
}

impl Peers {
    pub fn new(map: BTreeMap<String, Peer>) -> Result<Self, Error> {
        let tls = (*log10_host::model::client_config()?).clone();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .use_preconfigured_tls(tls)
            .build()
            .map_err(|e| Error::Config(format!("a2a client: {e}")))?;
        Ok(Self { map, client })
    }

    /// `home/peers.toml`: `[name] url = "...", token = "..."`; none when the file is absent.
    pub fn load(home: &Path) -> Result<Self, Error> {
        let path = home.join(PEERS);
        let map = match std::fs::read_to_string(&path) {
            Ok(t) => toml::from_str(&t)
                .map_err(|e| Error::Config(format!("{}: {}", path.display(), e.message())))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Self::new(map)
    }
}

impl Remote for Peers {
    fn host(&self, peer: &str) -> Option<String> {
        let url = reqwest::Url::parse(&self.map.get(peer)?.url).ok()?;
        url.host_str().map(str::to_owned)
    }

    fn ask(
        &self,
        peer: &str,
        text: String,
        context: Option<String>,
    ) -> LocalBoxFuture<'_, Result<SendMessageResponse, String>> {
        let p = self.map.get(peer).cloned();
        let peer = peer.to_owned();
        Box::pin(async move {
            let p = p.ok_or_else(|| format!("no A2A peer `{peer}`"))?;
            let mut c = A2AClient::new(JsonRpcTransport::new(self.client.clone(), p.url));
            if let Some(t) = p.token {
                c = c.with_interceptors(vec![Arc::new(AuthInterceptor::bearer(t))]);
            }
            let mut m = Message::new(ARole::User, vec![APart::text(text)]);
            // The same context continues the same conversation at the peer.
            m.context_id = context;
            let req = SendMessageRequest {
                message: m,
                configuration: None,
                metadata: None,
                tenant: None,
            };
            c.send_message(&req)
                .await
                .map_err(|e| format!("peer `{peer}`: {e}"))
        })
    }

    fn list(&self) -> Vec<(String, String)> {
        self.map
            .iter()
            .map(|(n, p)| (n.clone(), p.about.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests;
