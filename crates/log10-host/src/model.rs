//! Model port (design §3.4) and its three wire formats: Anthropic Messages, OpenAI Chat
//! Completions (DeepSeek and compatibles) and OpenAI Responses.
//!
//! `encode` is the only request builder (compaction goes through it too); `Decoder` turns an SSE
//! byte stream into `Event`s; `HttpModel` ties them to one HTTP/1.1 connection per request.

#[cfg(test)]
mod edge_tests;
mod encode;
mod http;
mod retry;
mod sse;
mod table;
#[cfg(test)]
mod tests;

use crate::error::{Error, ModelError};
use log10_kernel::project::Request;
use log10_proto::{Blob, Call, Usage};
use std::fmt;
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc::Receiver};

pub use encode::{encode, missing};
pub use http::{Conn, client_config, redact, session_header};
pub use retry::tokio_sleep;
pub use retry::{Sleep, backoff, classify, parse_retry_after, with_retry, within};
pub use sse::{Decoder, api_error};
pub use table::{Embedding, Info, Table};

/// Bytes of a request that holds only the fixed part (`system` and `tools`), as each wire format
/// encodes it: what a role's prefix costs before the conversation starts. Deferred tools
/// (`defer_loading`) are left out: they enter the context only when loaded, so installing skills
/// or MCP tools must not push a role over its limit.
pub fn fixed_bytes(system: &str, tools: &[serde_json::Value]) -> [(Format, usize); 3] {
    let deferred = |t: &serde_json::Value| t.get("defer_loading") == Some(&serde_json::json!(true));
    let req = Request {
        system: system.to_owned(),
        tools: tools.iter().filter(|t| !deferred(t)).cloned().collect(),
        messages: Vec::new(),
    };
    let settings = Settings {
        model: "m".into(),
        effort: None,
        max_output: None,
        provider: None,
        session: None,
    };
    [Format::Anthropic, Format::Chat, Format::Responses].map(|f| {
        let p = Provider::new(f, "https://x.invalid", "", "m");
        (f, encode(&req, &settings, &p, &|_| None).len())
    })
}

/// Per-request knobs. Not part of the cached prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub model: String,
    /// Reasoning strength as the provider names it; `None` = provider default; `"off"` asks to
    /// disable thinking (downgraded to `"low"` on models that cannot disable it).
    pub effort: Option<String>,
    /// The most the answer may take, when the caller has less left than the provider allows (a
    /// child that is about to use up its reservation). The provider's own cap still applies.
    pub max_output: Option<u32>,
    /// The connection the session names (`providers.toml`); `None` is the default one.
    pub provider: Option<String>,
    /// The conversation this request belongs to, stable across its requests. Sent where the
    /// provider routes by it (OpenCode's `x-opencode-session`, which OpenCode Go requires).
    pub session: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    EndTurn,
    ToolUse,
    MaxTokens,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Text(String),
    /// One complete provider reasoning item as JSON (Anthropic `thinking`/`redacted_thinking`
    /// block, Chat `{"reasoning_content"}`, Responses `reasoning` item). The loop stores it as a
    /// blob; `encode` replays it. Emitted once per block, not per delta.
    Reasoning(String),
    /// A complete call (arguments already assembled).
    Call(Call),
    /// `reasoning` is already included in `output`; 0 when the provider does not report it.
    Usage(Usage),
    /// Always the last item of a successful stream.
    Stop(Stop),
}

/// What a stream yields: events, or one terminal classified error.
pub type Item = Result<Event, ModelError>;

/// Sends one request and streams the answer.
///
/// Contract:
/// - The wire bytes of request N are a prefix of request N+1 whenever `project` extends the log
///   (the adapter adds no per-request variation to the prefix).
/// - `resolve` returns the body of a blob the request refers to (tool results, reasoning items);
///   the caller backs it with the `Store` and the model keeps no copy. A reference it cannot
///   resolve makes `send` fail with `Error::NotFound` before anything is sent.
/// - `send` returns `Err` if nothing was accepted (connect, auth, 4xx/5xx before the first
///   event); retry policy is the caller's, driven by the `ModelError` class.
/// - Once it returns `Ok`, the receiver yields events in order, then `Event::Stop`; a mid-stream
///   failure is one `Err` item, after which the stream ends. Dropping the receiver cancels.
#[allow(
    async_fn_in_trait,
    reason = "generic use only; hosts run on one current_thread runtime"
)]
pub trait Model {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error>;

    /// A `tool_search` result carries the full schemas of its top hits. False where the wire
    /// loads deferred tools by `tool_reference` instead (Anthropic).
    fn search_schemas(&self) -> bool {
        true
    }

    /// The names of the connections besides the default one that `Settings::provider` may name.
    fn providers(&self) -> Vec<String> {
        Vec::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Anthropic,
    Chat,
    Responses,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    None,
    Any,
    Tool(String),
}

/// How the Anthropic wire format disables thinking for a model (`models.toml`: `thinking_off`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingOff {
    #[default]
    Disabled,
    BetweenTools,
}

impl ThinkingOff {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::BetweenTools => "between_tools",
        }
    }
}

/// What a model accepts. The constraints table ([`Table`], `models.toml`) is the source; the
/// wire format supplies the format-dependent facts. No guessing from the model's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// `tool_choice` any/tool is accepted (400 on Sonnet 5.5, Opus 5.5, Fable 5.2).
    pub forced_choice: bool,
    /// "thinking disabled" is accepted (not on Opus 5.5, Fable 5.2).
    pub can_disable_thinking: bool,
    /// Anthropic `thinking.type` when disabling thinking (`between_tools` on Sonnet 5.5).
    pub thinking_off: ThinkingOff,
    /// The API has a `parallel_tool_calls` parameter (Anthropic parallelises by default).
    pub parallel_param: bool,
    pub prompt_cache_key: bool,
    /// Cache breakpoints are marked with `cache_control` (always on Anthropic).
    pub cache_control: bool,
    /// Past assistant turns must carry `reasoning_content` (DeepSeek with tools).
    pub reasoning_content: bool,
    pub max_output: Option<u32>,
}

/// Endpoint and credentials. The key lives only in memory, is injected as a header at send time
/// and is never printed (custom `Debug`) or copied into errors.
#[derive(Clone)]
pub struct Provider {
    pub format: Format,
    /// e.g. `https://api.anthropic.com/v1`, `https://api.deepseek.com`; the endpoint is appended.
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// The constraints table the encoders read (builtin, or the home file's additions).
    pub table: Table,
    pub tool_choice: Option<ToolChoice>,
}

impl Provider {
    pub fn new(format: Format, base_url: &str, api_key: &str, model: &str) -> Self {
        Self {
            format,
            base_url: base_url.into(),
            api_key: api_key.into(),
            model: model.into(),
            table: Table::builtin(),
            tool_choice: None,
        }
    }

    pub fn with_table(mut self, table: Table) -> Self {
        self.table = table;
        self
    }
}

impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Provider")
            .field("format", &self.format)
            .field("base_url", &self.base_url)
            .field("api_key", &"[redacted]")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// Looks up the body of a blob a `Request` refers to. Synchronous: the caller loads the bodies
/// from the `Store` first (`missing(req, &|_| None)` lists the references).
pub type Resolve<'a> = &'a (dyn Fn(&Blob) -> Option<&'a [u8]> + 'a);

/// The real `Model`: encodes with `encode`, posts over HTTP/1.1 (TLS via rustls + RustCrypto) and
/// decodes the SSE answer. It holds no blob bodies. One connection is kept and reused for the
/// next request once its answer has been read to the end.
pub struct HttpModel {
    provider: Provider,
    tls: std::sync::Arc<rustls::ClientConfig>,
    conn: Arc<Mutex<Option<Conn>>>,
}

impl HttpModel {
    pub fn new(provider: Provider) -> Result<Self, Error> {
        Ok(Self::with_tls(provider, client_config()?))
    }

    /// Shares a TLS config built once (see `client_config`).
    pub fn with_tls(provider: Provider, tls: std::sync::Arc<rustls::ClientConfig>) -> Self {
        Self {
            provider,
            tls,
            conn: Arc::new(Mutex::new(None)),
        }
    }

    /// Shares a connection cache across sends (the key is read per send, the connection is not).
    pub fn with_conn(mut self, conn: Arc<Mutex<Option<Conn>>>) -> Self {
        self.conn = conn;
        self
    }
}

impl Model for HttpModel {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        if let Some(b) = missing(req, resolve).first() {
            let hex: String = b.0.iter().take(4).map(|x| format!("{x:02x}")).collect();
            return Err(Error::NotFound(format!("blob {hex}.. not found")));
        }
        let body = encode(req, settings, &self.provider, resolve);
        let session = settings.session.as_deref();
        http::open(&self.provider, &self.tls, body, session, &self.conn).await
    }

    fn search_schemas(&self) -> bool {
        self.provider.format != Format::Anthropic
    }
}
