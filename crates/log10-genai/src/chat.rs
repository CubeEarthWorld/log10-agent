//! The chat `Model` on genai (extensions §6.1, P10). The head of every body comes from the own
//! encoder (`extra_body`); the messages from `convert` on the OpenAI formats, and on Anthropic
//! the own encoder's blocks as they are (genai passes raw blocks through), so there genai only
//! sends and decodes. Which formats use it by default is decided by the gates; until then the
//! own wire (`HttpModel`) stays the default.

use crate::convert::{Wire, chat_request};
use futures_util::StreamExt;
use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatRole, ChatStreamEvent, ContentPart, ReasoningEffort,
    StopReason, StreamEnd,
};
use genai::resolver::{AuthData, Endpoint};
use genai::{ModelIden, ServiceTarget};
use log10_host::model::{
    Event, Format, Item, Model, Provider, Resolve, Settings, Stop, api_error, classify, encode,
    missing, session_header,
};
use log10_host::{Error, ModelError};
use log10_kernel::project::{Part, Request};
use log10_proto::{Call, CallId, Json, Usage};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc;

/// The own wire's limits: response headers, and silence between two chunks of a stream.
const HEADERS: Duration = Duration::from_secs(120);
const IDLE: Duration = Duration::from_secs(120);

pub struct GenaiModel {
    client: genai::Client,
    provider: Provider,
}

impl GenaiModel {
    pub fn new(provider: Provider) -> Result<Self, Error> {
        Ok(Self {
            client: crate::client()?,
            provider,
        })
    }
}

/// The own encoder's Anthropic messages, each block passed through as it is.
fn anthropic_request(messages: &Value) -> ChatRequest {
    let list = messages.as_array().into_iter().flatten();
    let out = list.map(|m| {
        let role = match m.get("role").and_then(Value::as_str) {
            Some("assistant") => ChatRole::Assistant,
            _ => ChatRole::User,
        };
        let blocks = m
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        let parts: Vec<ContentPart> = blocks
            .map(|b| ContentPart::from_custom(b.clone(), None))
            .collect();
        ChatMessage::new(role, parts)
    });
    ChatRequest::from_messages(out.collect())
}

fn adapter(f: Format) -> genai::adapter::AdapterKind {
    use genai::adapter::AdapterKind as K;
    match f {
        Format::Anthropic => K::Anthropic,
        Format::Chat => K::OpenAI,
        Format::Responses => K::OpenAIResp,
    }
}

fn retry(m: &str) -> ModelError {
    ModelError::Retryable(m.into())
}

/// A failure inside the stream: genai wraps an HTTP status in `WebStream`, which
/// `Error::status()` does not look into.
fn stream_error(e: &genai::Error, key: &str) -> ModelError {
    let msg = log10_host::model::redact(e.to_string().as_bytes(), key.as_bytes());
    match e {
        genai::Error::WebStream { error, .. } => match error.downcast_ref::<genai::Error>() {
            Some(genai::Error::HttpError {
                status,
                headers,
                body,
                ..
            }) => {
                let after = headers.get("retry-after").and_then(|v| v.to_str().ok());
                let body = log10_host::model::redact(body.as_bytes(), key.as_bytes());
                classify(status.as_u16(), after, std::time::SystemTime::now(), &body)
            }
            _ => ModelError::Retryable(msg),
        },
        genai::Error::ChatResponse { body, .. } => api_error(body.get("error").unwrap_or(body)),
        _ => match crate::model_error(e, key) {
            Error::Model(m) => m,
            other => ModelError::Fatal(other.to_string()),
        },
    }
}

/// genai counts cache reads and writes inside `prompt_tokens`; the Host keeps them apart.
fn usage(u: Option<&genai::chat::Usage>) -> Usage {
    let Some(u) = u else {
        return Usage::default();
    };
    let n = |x: Option<i32>| u64::try_from(x.unwrap_or(0)).unwrap_or(0);
    let d = u.prompt_tokens_details.as_ref();
    let (read, write) = (
        n(d.and_then(|d| d.cached_tokens)),
        n(d.and_then(|d| d.cache_creation_tokens)),
    );
    let reasoning = n(u
        .completion_tokens_details
        .as_ref()
        .and_then(|d| d.reasoning_tokens));
    Usage {
        input: n(u.prompt_tokens).saturating_sub(read + write),
        output: n(u.completion_tokens),
        cache_read: read,
        cache_write: write,
        reasoning,
        cost_micros: 0,
    }
}

/// Reasoning seen in the stream but not yet emitted: emitted whole, before what follows it, so
/// the log keeps the provider's order (Anthropic refuses thinking blocks after text).
#[derive(Default)]
struct Pending {
    text: String,
    sig: String,
}

impl Pending {
    fn flush(&mut self, f: Format) -> Option<Event> {
        let (text, sig) = (
            std::mem::take(&mut self.text),
            std::mem::take(&mut self.sig),
        );
        match f {
            _ if text.is_empty() && sig.is_empty() => None,
            Format::Anthropic => Some(Event::Reasoning(
                json!({"type": "thinking", "thinking": text, "signature": sig}).to_string(),
            )),
            Format::Chat => Some(Event::Reasoning(
                json!({"reasoning_content": text}).to_string(),
            )),
            // Summaries only; the item to replay arrives whole at the end.
            Format::Responses => None,
        }
    }
}

/// What the end of a stream adds: the items genai only hands over at the end, the calls, the
/// usage and the stop. No stop reason means the stream was cut (genai #349).
fn end(f: Format, e: &StreamEnd) -> Result<Vec<Event>, ModelError> {
    let stop = match &e.captured_stop_reason {
        Some(StopReason::ToolCall(_)) => Stop::ToolUse,
        Some(StopReason::MaxTokens(_)) => Stop::MaxTokens,
        Some(_) => Stop::EndTurn,
        None => return Err(retry("stream ended before the final event")),
    };
    let mut out = Vec::new();
    let mut cut = false;
    for p in e.captured_content.iter().flat_map(|c| c.parts()) {
        match (f, p) {
            (Format::Anthropic, ContentPart::Custom(c))
                if c.data.get("type").and_then(Value::as_str) == Some("redacted_thinking") =>
            {
                out.push(Event::Reasoning(c.data.to_string()));
            }
            (Format::Responses, ContentPart::ThoughtSignature(enc)) => out.push(Event::Reasoning(
                json!({"type": "reasoning", "summary": [], "encrypted_content": enc}).to_string(),
            )),
            (_, ContentPart::ToolCall(c)) => {
                let args = match &c.fn_arguments {
                    // Arguments that did not parse: kept as they came when cut at the limit.
                    Value::String(raw) => {
                        cut = true;
                        raw.clone()
                    }
                    v => v.to_string(),
                };
                out.push(Event::Call(Call {
                    id: CallId(c.call_id.clone()),
                    tool: c.fn_name.clone(),
                    args: Json(args),
                }));
            }
            _ => {}
        }
    }
    if cut && stop != Stop::MaxTokens {
        return Err(retry("tool call arguments are not valid JSON"));
    }
    out.push(Event::Usage(usage(e.captured_usage.as_ref())));
    out.push(Event::Stop(stop));
    Ok(out)
}

impl Model for GenaiModel {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<mpsc::Receiver<Item>, Error> {
        if let Some(b) = missing(req, resolve).first() {
            let hex: String = b.0.iter().take(4).map(|x| format!("{x:02x}")).collect();
            return Err(Error::NotFound(format!("blob {hex}.. not found")));
        }
        let p = &self.provider;
        let w = p.format;
        let attached = req.messages.iter().flat_map(|m| &m.parts);
        if w != Format::Anthropic
            && attached
                .into_iter()
                .any(|x| matches!(x, Part::Attachment { .. }))
        {
            return Err(Error::Model(ModelError::Fatal(
                "attachments are not sent through genai".into(),
            )));
        }
        let caps = p.table.info(&settings.model).caps(w);
        // The own encoder's body: its head (tools, caps, reasoning, cache keys) goes in as
        // `extra_body`; its Anthropic messages as raw blocks.
        let mut body: Value = serde_json::from_slice(&encode(req, settings, p, resolve))?;
        let creq = match w {
            Format::Anthropic => anthropic_request(body.get("messages").unwrap_or(&Value::Null)),
            Format::Chat => chat_request(Wire::Chat, req, resolve, caps.reasoning_content),
            Format::Responses => chat_request(Wire::Responses, req, resolve, false),
        };
        if let Value::Object(m) = &mut body {
            for k in ["messages", "input", "stream"] {
                m.remove(k);
            }
        }
        let head = body;
        let mut o = ChatOptions::default()
            .with_capture_content(true)
            .with_capture_tool_calls(true)
            .with_capture_reasoning_content(true)
            .with_capture_usage(true)
            .with_stream_header_timeout(HEADERS)
            .with_stream_read_timeout(IDLE)
            .with_extra_body(head);
        if w == Format::Chat {
            // Sends nothing on Chat, and stops genai reading an effort off the model's name.
            o = o.with_reasoning_effort(ReasoningEffort::Budget(0));
        }
        let host = url::Url::parse(&p.base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned));
        if let (Some(name), Some(s)) = (host.as_deref().and_then(session_header), &settings.session)
        {
            o = o.with_extra_headers([(name, s.as_str())]);
        }
        let target = ServiceTarget {
            endpoint: Endpoint::from_owned(crate::endpoint(&p.base_url)),
            auth: AuthData::from_single(p.api_key.clone()),
            model: ModelIden::new(adapter(p.format), settings.model.clone()),
        };
        let key = p.api_key.clone();
        let res = self.client.exec_chat_stream(target, creq, Some(&o)).await;
        let mut stream = res.map_err(|e| crate::model_error(&e, &key))?.stream;
        // genai sends on the first poll: read until the first event so `send` fails, as the own
        // wire does, when nothing was accepted.
        let mut first = Vec::new();
        let mut pending = Pending::default();
        loop {
            match stream.next().await {
                Some(Ok(ChatStreamEvent::Start | ChatStreamEvent::Heartbeat)) => {}
                Some(Ok(ev)) => {
                    first.push(ev);
                    break;
                }
                Some(Err(e)) => return Err(Error::Model(stream_error(&e, &key))),
                None => return Err(Error::Model(retry("stream closed before the first event"))),
            }
        }
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut events = futures_util::stream::iter(first.into_iter().map(Ok)).chain(stream);
            while let Some(ev) = events.next().await {
                let items: Vec<Item> = match ev {
                    Ok(ChatStreamEvent::ReasoningChunk(c)) => {
                        pending.text.push_str(&c.content);
                        continue;
                    }
                    Ok(ChatStreamEvent::ThoughtSignatureChunk(c)) => {
                        pending.sig.push_str(&c.content);
                        continue;
                    }
                    Ok(ChatStreamEvent::Chunk(c)) => {
                        let r = pending.flush(w).into_iter();
                        r.chain([Event::Text(c.content)]).map(Ok).collect()
                    }
                    Ok(ChatStreamEvent::ToolCallChunk(_)) => {
                        pending.flush(w).into_iter().map(Ok).collect()
                    }
                    Ok(ChatStreamEvent::Start | ChatStreamEvent::Heartbeat) => continue,
                    Ok(ChatStreamEvent::End(e)) => {
                        let r = pending.flush(w).into_iter().map(Ok);
                        let tail = match end(w, &e) {
                            Ok(v) => v.into_iter().map(Ok).collect(),
                            Err(m) => vec![Err(m)],
                        };
                        let items: Vec<Item> = r.chain(tail).collect();
                        for i in items {
                            if tx.send(i).await.is_err() {
                                return;
                            }
                        }
                        return;
                    }
                    Err(e) => vec![Err(stream_error(&e, &key))],
                };
                for i in items {
                    let stop = i.is_err();
                    // A dropped receiver cancels: the stream (and its connection) is dropped.
                    if tx.send(i).await.is_err() || stop {
                        return;
                    }
                }
            }
            drop(
                tx.send(Err(retry("stream ended before the final event")))
                    .await,
            );
        });
        Ok(rx)
    }

    fn search_schemas(&self) -> bool {
        self.provider.format != Format::Anthropic
    }
}
