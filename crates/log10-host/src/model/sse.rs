//! SSE framing and the three stream decoders. Bytes may be split anywhere between `feed` calls.

use super::{Event, Format, Stop};
use crate::error::ModelError;
use log10_kernel::entry::{Call, Usage};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

fn num(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn retry(m: impl Into<String>) -> ModelError {
    ModelError::Retryable(m.into())
}

/// A provider error object (`type`/`code` + `message`) classified like an HTTP status.
fn api_error(e: &Value) -> ModelError {
    let code = format!("{}{}", str_of(e, "type"), str_of(e, "code"));
    let msg = str_of(e, "message").chars().take(200).collect::<String>();
    if super::retry::is_context_length(&format!("{code} {msg}")) {
        ModelError::ContextLength(msg)
    } else if code.contains("rate_limit") {
        ModelError::RateLimited { retry_after: None }
    } else if code.contains("overloaded") || code.contains("server_error") {
        retry(msg)
    } else {
        ModelError::Fatal(msg)
    }
}

fn arguments(raw: &str) -> Result<Value, ModelError> {
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(raw).map_err(|_| retry("tool call arguments are not valid JSON"))
}

fn done(usage: Usage, stop: Stop, out: &mut Vec<Event>) {
    out.push(Event::Usage(usage));
    out.push(Event::Stop(stop));
}

enum Blk {
    Text,
    Think {
        text: String,
        sig: String,
    },
    Redacted(Value),
    Tool {
        id: String,
        name: String,
        json: String,
    },
}

#[derive(Default)]
struct Anth {
    blocks: HashMap<u64, Blk>,
    usage: Usage,
    stop: Option<Stop>,
    finished: bool,
}

impl Anth {
    fn frame(&mut self, v: &Value, out: &mut Vec<Event>) -> Result<(), ModelError> {
        let idx = num(v, "index");
        match str_of(v, "type") {
            "message_start" => {
                let u = v.get("message").and_then(|m| m.get("usage")).unwrap_or(v);
                self.usage = Usage {
                    input: num(u, "input_tokens"),
                    output: num(u, "output_tokens"),
                    cache_read: num(u, "cache_read_input_tokens"),
                    cache_write: num(u, "cache_creation_input_tokens"),
                    reasoning: 0,
                };
            }
            "content_block_start" => {
                let cb = v.get("content_block").unwrap_or(v);
                let blk = match str_of(cb, "type") {
                    "thinking" => Blk::Think {
                        text: str_of(cb, "thinking").into(),
                        sig: str_of(cb, "signature").into(),
                    },
                    "redacted_thinking" => Blk::Redacted(cb.clone()),
                    "tool_use" => Blk::Tool {
                        id: str_of(cb, "id").into(),
                        name: str_of(cb, "name").into(),
                        json: String::new(),
                    },
                    _ => {
                        if !str_of(cb, "text").is_empty() {
                            out.push(Event::Text(str_of(cb, "text").into()));
                        }
                        Blk::Text
                    }
                };
                self.blocks.insert(idx, blk);
            }
            "content_block_delta" => {
                let d = v.get("delta").unwrap_or(v);
                match (str_of(d, "type"), self.blocks.get_mut(&idx)) {
                    ("text_delta", _) => out.push(Event::Text(str_of(d, "text").into())),
                    ("thinking_delta", Some(Blk::Think { text, .. })) => {
                        text.push_str(str_of(d, "thinking"));
                    }
                    ("signature_delta", Some(Blk::Think { sig, .. })) => {
                        sig.push_str(str_of(d, "signature"));
                    }
                    ("input_json_delta", Some(Blk::Tool { json, .. })) => {
                        json.push_str(str_of(d, "partial_json"));
                    }
                    _ => {}
                }
            }
            "content_block_stop" => match self.blocks.remove(&idx) {
                Some(Blk::Think { text, sig }) => out.push(Event::Reasoning(
                    json!({"type": "thinking", "thinking": text, "signature": sig}).to_string(),
                )),
                Some(Blk::Redacted(b)) => out.push(Event::Reasoning(b.to_string())),
                Some(Blk::Tool { id, name, json }) => out.push(Event::Call(Call {
                    id,
                    name,
                    input: arguments(&json)?,
                })),
                _ => {}
            },
            "message_delta" => {
                self.stop = Some(
                    match v.get("delta").map_or("", |d| str_of(d, "stop_reason")) {
                        "tool_use" => Stop::ToolUse,
                        "max_tokens" => Stop::MaxTokens,
                        _ => Stop::EndTurn,
                    },
                );
                if let Some(u) = v.get("usage") {
                    self.usage.output = num(u, "output_tokens").max(self.usage.output);
                }
            }
            "message_stop" => {
                self.finished = true;
                done(self.usage, self.stop.unwrap_or(Stop::EndTurn), out);
            }
            "error" => return Err(api_error(v.get("error").unwrap_or(v))),
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
struct Chat {
    reasoning: String,
    calls: BTreeMap<u64, (String, String, String)>,
    usage: Option<Usage>,
    stop: Option<Stop>,
    flushed: bool,
    finished: bool,
}

impl Chat {
    fn flush_reasoning(&mut self, out: &mut Vec<Event>) {
        if !self.reasoning.is_empty() {
            let rc = std::mem::take(&mut self.reasoning);
            out.push(Event::Reasoning(
                json!({"reasoning_content": rc}).to_string(),
            ));
        }
    }

    fn frame(&mut self, data: &str, out: &mut Vec<Event>) -> Result<(), ModelError> {
        if data.trim() == "[DONE]" {
            return self.close(out);
        }
        let v: Value = serde_json::from_str(data).map_err(|_| retry("malformed SSE chunk"))?;
        if let Some(e) = v.get("error") {
            return Err(api_error(e));
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            let hit = u
                .get("prompt_cache_hit_tokens")
                .and_then(Value::as_u64)
                .or_else(|| {
                    u.get("prompt_tokens_details")
                        .map(|d| num(d, "cached_tokens"))
                })
                .unwrap_or(0);
            let reasoned = u
                .get("completion_tokens_details")
                .map_or(0, |d| num(d, "reasoning_tokens"));
            let usage = Usage {
                input: num(u, "prompt_tokens").saturating_sub(hit),
                output: num(u, "completion_tokens"),
                cache_read: hit,
                cache_write: 0,
                reasoning: reasoned,
            };
            self.usage = Some(usage);
        }
        let Some(ch) = v.get("choices").and_then(|c| c.get(0)) else {
            return Ok(());
        };
        let d = ch.get("delta").unwrap_or(ch);
        let rc = [str_of(d, "reasoning_content"), str_of(d, "reasoning")];
        self.reasoning.extend(rc);
        if !str_of(d, "content").is_empty() {
            self.flush_reasoning(out);
            out.push(Event::Text(str_of(d, "content").into()));
        }
        for tc in d
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.flush_reasoning(out);
            let f = tc.get("function").unwrap_or(tc);
            let e = self.calls.entry(num(tc, "index")).or_default();
            if !str_of(tc, "id").is_empty() {
                e.0 = str_of(tc, "id").into();
            }
            e.1.push_str(str_of(f, "name"));
            e.2.push_str(str_of(f, "arguments"));
        }
        if let Some(r) = ch.get("finish_reason").and_then(Value::as_str) {
            self.stop = Some(match r {
                "tool_calls" | "function_call" => Stop::ToolUse,
                "length" => Stop::MaxTokens,
                _ => Stop::EndTurn,
            });
            self.flush_reasoning(out);
            self.flush_calls(out)?;
        }
        Ok(())
    }

    fn flush_calls(&mut self, out: &mut Vec<Event>) -> Result<(), ModelError> {
        for (id, name, raw) in std::mem::take(&mut self.calls).into_values() {
            out.push(Event::Call(Call {
                id,
                name,
                input: arguments(&raw)?,
            }));
        }
        Ok(())
    }

    fn close(&mut self, out: &mut Vec<Event>) -> Result<(), ModelError> {
        if self.flushed {
            return Ok(());
        }
        self.flushed = true;
        self.finished = true;
        self.flush_reasoning(out);
        self.flush_calls(out)?;
        done(
            self.usage.unwrap_or_default(),
            self.stop.unwrap_or(Stop::EndTurn),
            out,
        );
        Ok(())
    }
}

#[derive(Default)]
struct Resp {
    saw_call: bool,
    finished: bool,
}

impl Resp {
    fn frame(&mut self, v: &Value, out: &mut Vec<Event>) -> Result<(), ModelError> {
        match str_of(v, "type") {
            "response.output_text.delta" => out.push(Event::Text(str_of(v, "delta").into())),
            "response.output_item.done" => {
                let it = v.get("item").unwrap_or(v);
                match str_of(it, "type") {
                    "reasoning" => out.push(Event::Reasoning(it.to_string())),
                    "function_call" => {
                        self.saw_call = true;
                        out.push(Event::Call(Call {
                            id: str_of(it, "call_id").into(),
                            name: str_of(it, "name").into(),
                            input: arguments(str_of(it, "arguments"))?,
                        }));
                    }
                    _ => {}
                }
            }
            t @ ("response.completed" | "response.incomplete") => {
                self.finished = true;
                let r = v.get("response").unwrap_or(v);
                let u = r.get("usage").unwrap_or(&Value::Null);
                let cached = u
                    .get("input_tokens_details")
                    .map_or(0, |d| num(d, "cached_tokens"));
                let usage = Usage {
                    input: num(u, "input_tokens").saturating_sub(cached),
                    output: num(u, "output_tokens"),
                    cache_read: cached,
                    cache_write: 0,
                    reasoning: u
                        .get("output_tokens_details")
                        .map_or(0, |d| num(d, "reasoning_tokens")),
                };
                let stop = if t == "response.incomplete" {
                    Stop::MaxTokens
                } else if self.saw_call {
                    Stop::ToolUse
                } else {
                    Stop::EndTurn
                };
                done(usage, stop, out);
            }
            "response.failed" => {
                let e = v.get("response").and_then(|r| r.get("error")).unwrap_or(v);
                return Err(api_error(e));
            }
            "error" => return Err(api_error(v)),
            _ => {}
        }
        Ok(())
    }
}

enum Proto {
    Anth(Anth),
    Chat(Chat),
    Resp(Resp),
}

/// Cap of one line and of one event's data: a stream past it is cut and retried.
const EVENT_MAX: usize = 8 << 20;

pub struct Decoder {
    buf: Vec<u8>,
    /// Bytes of `buf` already searched for a newline.
    scan: usize,
    ev: String,
    data: String,
    proto: Proto,
}

impl Decoder {
    pub fn new(format: Format) -> Self {
        Self {
            buf: Vec::new(),
            scan: 0,
            ev: String::new(),
            data: String::new(),
            proto: match format {
                Format::Anthropic => Proto::Anth(Anth::default()),
                Format::Chat => Proto::Chat(Chat::default()),
                Format::Responses => Proto::Resp(Resp::default()),
            },
        }
    }

    /// True once the stream's final events (`Stop`) have been produced.
    pub fn is_done(&self) -> bool {
        match &self.proto {
            Proto::Anth(a) => a.finished,
            Proto::Chat(c) => c.finished,
            Proto::Resp(r) => r.finished,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Event>, ModelError> {
        self.buf.extend_from_slice(bytes);
        let buf = std::mem::take(&mut self.buf);
        let mut out = Vec::new();
        // Each byte is looked at once: the search resumes where the last one stopped.
        let mut start = 0;
        while let Some(i) = buf
            .get(self.scan..)
            .and_then(|b| b.iter().position(|b| *b == b'\n'))
        {
            let end = self.scan + i;
            self.scan = end + 1;
            let line = String::from_utf8_lossy(buf.get(start..end).unwrap_or_default());
            start = end + 1;
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                self.dispatch(&mut out)?;
            } else if let Some(v) = line.strip_prefix("data:") {
                let v = v.strip_prefix(' ').unwrap_or(v);
                if self.data.len() + v.len() + 1 > EVENT_MAX {
                    return Err(retry("SSE event over 8 MiB"));
                }
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(v);
            } else if let Some(v) = line.strip_prefix("event:") {
                self.ev = v.trim().into();
            }
        }
        self.buf = buf;
        self.buf.drain(..start);
        self.scan = self.buf.len();
        if self.buf.len() > EVENT_MAX {
            return Err(retry("SSE line over 8 MiB"));
        }
        Ok(out)
    }

    /// End of the byte stream: flushes a trailing frame, then errors if the stream was cut short.
    pub fn finish(&mut self) -> Result<Vec<Event>, ModelError> {
        let mut out = Vec::new();
        self.dispatch(&mut out)?;
        if let Proto::Chat(c) = &mut self.proto
            && c.stop.is_some()
        {
            c.close(&mut out)?;
        }
        if self.is_done() {
            Ok(out)
        } else {
            Err(retry("stream ended before the final event"))
        }
    }

    fn dispatch(&mut self, out: &mut Vec<Event>) -> Result<(), ModelError> {
        let (ev, data) = (std::mem::take(&mut self.ev), std::mem::take(&mut self.data));
        if data.is_empty() || self.is_done() {
            return Ok(());
        }
        if let Proto::Chat(c) = &mut self.proto {
            return c.frame(&data, out);
        }
        let mut v: Value = serde_json::from_str(&data).map_err(|_| retry("malformed SSE data"))?;
        if str_of(&v, "type").is_empty()
            && let Some(o) = v.as_object_mut()
        {
            o.insert("type".into(), json!(ev));
        }
        match &mut self.proto {
            Proto::Anth(a) => a.frame(&v, out),
            Proto::Resp(r) => r.frame(&v, out),
            Proto::Chat(_) => Ok(()),
        }
    }
}
