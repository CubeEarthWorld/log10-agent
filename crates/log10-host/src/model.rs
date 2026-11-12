//! Model port (design §3.4) and its three wire formats: Anthropic Messages, OpenAI Chat
//! Completions (DeepSeek and compatibles) and OpenAI Responses.
//!
//! `encode` is the only request builder (compaction goes through it too); `Decoder` turns an SSE
//! byte stream into `Event`s; `HttpModel` ties them to one HTTP/1.1 connection per request.

mod encode;
#[cfg(feature = "native")]
mod http;
mod retry;
mod sse;
#[cfg(test)]
#[cfg(feature = "native")]
mod tests;

use crate::error::{Error, ModelError};
use log10_kernel::entry::{Blob, Call, Usage};
use log10_kernel::project::Request;
use std::fmt;
use tokio::sync::mpsc::Receiver;

pub use encode::{encode, missing};
#[cfg(feature = "native")]
pub use http::client_config;
#[cfg(feature = "native")]
pub use retry::tokio_sleep;
pub use retry::{Sleep, backoff, classify, parse_retry_after, with_retry, within};
pub use sse::Decoder;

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

/// What a model accepts. `Caps::for_model` is the constraints table (design §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// `tool_choice` any/tool is accepted (400 on Sonnet 5.5, Opus 5.5, Fable 5.2).
    pub forced_choice: bool,
    /// "thinking disabled" is accepted (not on Opus 5.5, Fable 5.2).
    pub can_disable_thinking: bool,
    /// The API has a `parallel_tool_calls` parameter (Anthropic parallelises by default).
    pub parallel_param: bool,
    pub prompt_cache_key: bool,
    /// Past assistant turns must carry `reasoning_content` (DeepSeek with tools).
    pub reasoning_content: bool,
    pub max_output: Option<u32>,
}

impl Caps {
    pub fn for_model(format: Format, model: &str) -> Self {
        let m = model.to_ascii_lowercase().replace('.', "-");
        let has = |s: &str| m.contains(s);
        let deepseek = has("deepseek");
        Self {
            forced_choice: !(has("sonnet-5-5") || has("opus-5-5") || has("fable-5-2")),
            can_disable_thinking: !(has("opus-5-5") || has("fable-5-2")),
            parallel_param: format != Format::Anthropic,
            prompt_cache_key: format == Format::Responses || (format == Format::Chat && !deepseek),
            reasoning_content: format == Format::Chat && deepseek,
            max_output: match format {
                Format::Anthropic => Some(32_000),
                Format::Chat if deepseek => Some(32_768),
                _ => None,
            },
        }
    }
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
    pub caps: Caps,
    pub tool_choice: Option<ToolChoice>,
}

impl Provider {
    pub fn new(format: Format, base_url: &str, api_key: &str, model: &str) -> Self {
        Self {
            format,
            base_url: base_url.into(),
            api_key: api_key.into(),
            model: model.into(),
            caps: Caps::for_model(format, model),
            tool_choice: None,
        }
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
pub type Resolve<'a> = &'a dyn Fn(&Blob) -> Option<Vec<u8>>;

/// The real `Model`: encodes with `encode`, posts over HTTP/1.1 (TLS via rustls + RustCrypto) and
/// decodes the SSE answer. It holds no blob bodies.
#[cfg(feature = "native")]
pub struct HttpModel {
    provider: Provider,
    tls: std::sync::Arc<rustls::ClientConfig>,
}

#[cfg(feature = "native")]
impl HttpModel {
    pub fn new(provider: Provider) -> Result<Self, Error> {
        Ok(Self::with_tls(provider, client_config()?))
    }

    /// Shares a TLS config built once (see `client_config`).
    pub fn with_tls(provider: Provider, tls: std::sync::Arc<rustls::ClientConfig>) -> Self {
        Self { provider, tls }
    }
}

#[cfg(feature = "native")]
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
        http::open(&self.provider, &self.tls, body).await
    }

    fn search_schemas(&self) -> bool {
        self.provider.format != Format::Anthropic
    }
}
