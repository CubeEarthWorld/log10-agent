//! The single request builder. Body = fixed head fields, then the message array LAST, so the
//! bytes of request N (minus the closing `]}`) are a prefix of request N+1.

use super::{Caps, Format, Provider, Resolve, Settings, ToolChoice};
use log10_kernel::catalog;
use log10_kernel::entry::{Blob, Outcome};
use log10_kernel::project::{Message, Part, Request, Role};
use serde::Serialize;
use serde_json::{Value, json};

fn js<T: Serialize + ?Sized>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

fn text_of(resolve: Resolve<'_>, b: &Blob) -> String {
    resolve(b)
        .map(|v| String::from_utf8_lossy(&v).into_owned())
        .unwrap_or_default()
}

fn item_of(resolve: Resolve<'_>, b: &Blob) -> Option<Value> {
    serde_json::from_slice(&resolve(b)?).ok()
}

fn kind(v: &Value) -> &str {
    v.get("type").and_then(Value::as_str).unwrap_or("")
}

/// Blobs the request refers to that `resolve` cannot resolve (`&|_| None` lists every reference).
pub fn missing(req: &Request, resolve: Resolve<'_>) -> Vec<Blob> {
    let refs = req.messages.iter().flat_map(|m| &m.parts);
    refs.filter_map(|p| match p {
        Part::Reasoning(b) | Part::Result { body: b, .. } => Some(*b),
        _ => None,
    })
    .filter(|b| resolve(b).is_none())
    .collect()
}

pub fn encode(
    req: &Request,
    settings: &Settings,
    provider: &Provider,
    resolve: Resolve<'_>,
) -> Vec<u8> {
    let caps = if settings.model == provider.model {
        provider.caps
    } else {
        Caps::for_model(provider.format, &settings.model)
    };
    let (head, key, items) = match provider.format {
        Format::Anthropic => anthropic(req, settings, provider, &caps, resolve),
        Format::Chat => chat(req, settings, provider, &caps, resolve),
        Format::Responses => responses(req, settings, provider, &caps, resolve),
    };
    let mut out = vec![b'{'];
    for (k, v) in head {
        out.extend(js(k));
        out.push(b':');
        out.extend(js(&v));
        out.push(b',');
    }
    out.extend(js(key));
    out.extend(b":[");
    for (i, m) in items.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend(js(m));
    }
    out.extend(b"]}");
    out
}

type Parts = (Vec<(&'static str, Value)>, &'static str, Vec<Value>);

enum Think {
    Default,
    Off,
    Effort(String),
}

fn think(settings: &Settings, caps: &Caps) -> Think {
    match settings.effort.as_deref() {
        None => Think::Default,
        Some("off" | "none") if caps.can_disable_thinking => Think::Off,
        Some("off" | "none") => Think::Effort("low".into()),
        Some(e) => Think::Effort(e.into()),
    }
}

/// `any`/`tool` are dropped on models that reject them.
fn choice<'a>(p: &'a Provider, caps: &Caps) -> Option<&'a ToolChoice> {
    match &p.tool_choice {
        Some(ToolChoice::Any | ToolChoice::Tool(_)) if !caps.forced_choice => None,
        c => c.as_ref(),
    }
}

fn schema(t: &Value) -> Value {
    t.get("input_schema")
        .or_else(|| t.get("parameters"))
        .cloned()
        .unwrap_or_else(|| json!({"type": "object"}))
}

fn field(t: &Value, k: &str) -> Value {
    t.get(k).cloned().unwrap_or(Value::Null)
}

fn deferred(t: &Value) -> bool {
    t.get("defer_loading") == Some(&Value::Bool(true))
}

/// Anthropic: every tool with `input_schema`; deferred ones keep `defer_loading` and add the
/// search tool, whose results load them by `tool_reference`. The array depends only on
/// `req.tools`, so it is the same on every request of a session.
fn anthropic_tools(tools: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = tools
        .iter()
        .map(|t| {
            let mut d = json!({"name": field(t, "name"), "description": field(t, "description"),
                "input_schema": schema(t)});
            if deferred(t)
                && let Some(o) = d.as_object_mut()
            {
                o.insert("defer_loading".into(), json!(true));
            }
            d
        })
        .collect();
    if tools.iter().any(deferred) {
        out.push(catalog::search_tool());
    }
    out
}

/// Formats without `defer_loading`: the direct tools plus the bridge (`tool_search`, `tool_call`).
fn bridged(tools: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = tools.iter().filter(|t| !deferred(t)).cloned().collect();
    if tools.iter().any(deferred) {
        out.extend([catalog::search_tool(), catalog::call_tool()]);
    }
    out
}

/// A `tool_search` result on Anthropic: the deferred tools it found as `tool_reference` blocks,
/// or `None` to send the text as is (no hit, suggestions, an error).
fn references(req: &Request, body: &str) -> Option<Value> {
    let known = |n: &String| {
        req.tools
            .iter()
            .any(|t| deferred(t) && t.get("name").and_then(Value::as_str) == Some(n.as_str()))
    };
    let refs: Vec<Value> = catalog::referenced(body)
        .into_iter()
        .filter(known)
        .map(|n| json!({"type": "tool_reference", "tool_name": n}))
        .collect();
    (!refs.is_empty()).then_some(Value::Array(refs))
}

fn cache_key(req: &Request) -> String {
    let mut h = blake3::Hasher::new();
    h.update(req.system.as_bytes()).update(&[0]);
    h.update(&js(&req.tools));
    h.finalize().to_hex().chars().take(32).collect()
}

fn args(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn texts(m: &Message) -> String {
    let t = m.parts.iter().filter_map(|p| match p {
        Part::Text(t) => Some(t.as_str()),
        _ => None,
    });
    t.collect::<Vec<_>>().join("\n")
}

fn choice_json(c: &ToolChoice, format: Format) -> Value {
    match (format, c) {
        (Format::Anthropic, ToolChoice::Auto) => json!({"type": "auto"}),
        (Format::Anthropic, ToolChoice::None) => json!({"type": "none"}),
        (Format::Anthropic, ToolChoice::Any) => json!({"type": "any"}),
        (Format::Anthropic, ToolChoice::Tool(n)) => json!({"type": "tool", "name": n}),
        (_, ToolChoice::Auto) => json!("auto"),
        (_, ToolChoice::None) => json!("none"),
        (_, ToolChoice::Any) => json!("required"),
        (Format::Chat, ToolChoice::Tool(n)) => json!({"type": "function", "function": {"name": n}}),
        (Format::Responses, ToolChoice::Tool(n)) => json!({"type": "function", "name": n}),
    }
}

/// The answer's token cap: the provider's and the request's, whichever is lower.
fn output_cap(settings: &Settings, caps: &Caps) -> Option<u32> {
    match (settings.max_output, caps.max_output) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn anthropic(
    req: &Request,
    settings: &Settings,
    p: &Provider,
    caps: &Caps,
    resolve: Resolve<'_>,
) -> Parts {
    let mut head = vec![
        ("model", json!(settings.model)),
        (
            "max_tokens",
            json!(output_cap(settings, caps).unwrap_or(32_000)),
        ),
        ("stream", json!(true)),
        ("tools", Value::Array(anthropic_tools(&req.tools))),
        (
            "system",
            json!([{"type": "text", "text": req.system, "cache_control": {"type": "ephemeral"}}]),
        ),
    ];
    match think(settings, caps) {
        Think::Default => {}
        Think::Off => head.push(("thinking", json!({"type": "disabled"}))),
        Think::Effort(e) => {
            head.push(("thinking", json!({"type": "adaptive"})));
            head.push(("output_config", json!({"effort": e})));
        }
    }
    if !req.tools.is_empty()
        && let Some(c) = choice(p, caps)
    {
        head.push(("tool_choice", choice_json(c, Format::Anthropic)));
    }
    let searches: Vec<&str> = req
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            Part::Call(c) if c.name == catalog::SEARCH => Some(c.id.as_str()),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for m in &req.messages {
        let mut blocks = Vec::new();
        for part in &m.parts {
            match part {
                Part::Text(t) if !t.is_empty() => blocks.push(json!({"type": "text", "text": t})),
                Part::Text(_) => {}
                Part::Reasoning(b) => {
                    if let Some(v) = item_of(resolve, b)
                        && matches!(kind(&v), "thinking" | "redacted_thinking")
                    {
                        blocks.push(v);
                    }
                }
                Part::Call(c) => blocks.push(
                    json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.input}),
                ),
                Part::Result { call, status, body } => {
                    let text = text_of(resolve, body);
                    let loaded = (*status == Outcome::Ok && searches.contains(&call.as_str()))
                        .then(|| references(req, &text))
                        .flatten();
                    let content = loaded.unwrap_or(Value::String(text));
                    let mut r = json!({"type": "tool_result", "tool_use_id": call,
                        "content": content});
                    if *status != Outcome::Ok
                        && let Some(o) = r.as_object_mut()
                    {
                        o.insert("is_error".into(), json!(true));
                    }
                    blocks.push(r);
                }
            }
        }
        if !blocks.is_empty() {
            let role = if m.role == Role::Assistant {
                "assistant"
            } else {
                "user"
            };
            out.push(json!({"role": role, "content": blocks}));
        }
    }
    // Breakpoints: system (above) + the last two message boundaries = 3 of the allowed 4.
    for m in out.iter_mut().rev().take(2) {
        let last = m
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|a| a.last_mut());
        if let Some(b) = last
            && !kind(b).ends_with("thinking")
            && let Some(o) = b.as_object_mut()
        {
            o.insert("cache_control".into(), json!({"type": "ephemeral"}));
        }
    }
    (head, "messages", out)
}

fn chat(
    req: &Request,
    settings: &Settings,
    p: &Provider,
    caps: &Caps,
    resolve: Resolve<'_>,
) -> Parts {
    let tools: Vec<Value> = bridged(&req.tools)
        .iter()
        .map(|t| {
            json!({"type": "function", "function": {"name": field(t, "name"),
                "description": field(t, "description"), "parameters": schema(t)}})
        })
        .collect();
    let has_tools = !tools.is_empty();
    let mut head = vec![
        ("model", json!(settings.model)),
        ("stream", json!(true)),
        ("stream_options", json!({"include_usage": true})),
    ];
    if let Some(n) = output_cap(settings, caps) {
        head.push(("max_tokens", json!(n)));
    }
    match think(settings, caps) {
        Think::Default => {}
        Think::Off => head.push(("thinking", json!({"type": "disabled"}))),
        Think::Effort(e) => head.push(("reasoning_effort", json!(e))),
    }
    if caps.prompt_cache_key {
        head.push(("prompt_cache_key", json!(cache_key(req))));
    }
    if has_tools {
        head.push(("tools", Value::Array(tools)));
        if caps.parallel_param {
            head.push(("parallel_tool_calls", json!(true)));
        }
        if let Some(c) = choice(p, caps) {
            head.push(("tool_choice", choice_json(c, Format::Chat)));
        }
    }
    let mut out = vec![json!({"role": "system", "content": req.system})];
    for m in &req.messages {
        match m.role {
            Role::User => out.push(json!({"role": "user", "content": texts(m)})),
            Role::Assistant => {
                let calls: Vec<Value> = m
                    .parts
                    .iter()
                    .filter_map(|x| match x {
                        Part::Call(c) => Some(json!({"id": c.id, "type": "function",
                            "function": {"name": c.name, "arguments": args(&c.input)}})),
                        _ => None,
                    })
                    .collect();
                let rc: String = m
                    .parts
                    .iter()
                    .filter_map(|x| match x {
                        Part::Reasoning(b) => item_of(resolve, b),
                        _ => None,
                    })
                    .filter_map(|v| v.get("reasoning_content")?.as_str().map(str::to_owned))
                    .collect();
                let text = texts(m);
                let mut o = serde_json::Map::new();
                o.insert("role".into(), json!("assistant"));
                o.insert(
                    "content".into(),
                    if text.is_empty() {
                        Value::Null
                    } else {
                        json!(text)
                    },
                );
                if caps.reasoning_content && has_tools {
                    o.insert("reasoning_content".into(), json!(rc));
                }
                if !calls.is_empty() {
                    o.insert("tool_calls".into(), Value::Array(calls));
                }
                out.push(Value::Object(o));
            }
            Role::Tool => {
                for x in &m.parts {
                    if let Part::Result { call, body, .. } = x {
                        out.push(json!({"role": "tool", "tool_call_id": call,
                            "content": text_of(resolve, body)}));
                    }
                }
            }
        }
    }
    (head, "messages", out)
}

fn responses(
    req: &Request,
    settings: &Settings,
    p: &Provider,
    caps: &Caps,
    resolve: Resolve<'_>,
) -> Parts {
    let tools: Vec<Value> = bridged(&req.tools)
        .iter()
        .map(|t| {
            json!({"type": "function", "name": field(t, "name"),
                "description": field(t, "description"), "parameters": schema(t)})
        })
        .collect();
    let has_tools = !tools.is_empty();
    let mut head = vec![
        ("model", json!(settings.model)),
        ("stream", json!(true)),
        ("store", json!(false)),
        ("include", json!(["reasoning.encrypted_content"])),
        ("instructions", json!(req.system)),
    ];
    if let Some(n) = output_cap(settings, caps) {
        head.push(("max_output_tokens", json!(n)));
    }
    match think(settings, caps) {
        Think::Default => {}
        Think::Off => head.push(("reasoning", json!({"effort": "none"}))),
        Think::Effort(e) => head.push(("reasoning", json!({"effort": e}))),
    }
    if caps.prompt_cache_key {
        head.push(("prompt_cache_key", json!(cache_key(req))));
    }
    if has_tools {
        head.push(("tools", Value::Array(tools)));
        if caps.parallel_param {
            head.push(("parallel_tool_calls", json!(true)));
        }
        if let Some(c) = choice(p, caps) {
            head.push(("tool_choice", choice_json(c, Format::Responses)));
        }
    }
    let mut out = Vec::new();
    for m in &req.messages {
        match m.role {
            Role::User => {
                let c: Vec<Value> = m
                    .parts
                    .iter()
                    .filter_map(|x| match x {
                        Part::Text(t) if !t.is_empty() => {
                            Some(json!({"type": "input_text", "text": t}))
                        }
                        _ => None,
                    })
                    .collect();
                out.push(json!({"type": "message", "role": "user", "content": c}));
            }
            Role::Assistant => {
                for x in &m.parts {
                    if let Part::Reasoning(b) = x
                        && let Some(v) = item_of(resolve, b)
                        && kind(&v) == "reasoning"
                    {
                        out.push(v);
                    }
                }
                let text = texts(m);
                if !text.is_empty() {
                    out.push(json!({"type": "message", "role": "assistant",
                        "content": [{"type": "output_text", "text": text}]}));
                }
                for x in &m.parts {
                    if let Part::Call(c) = x {
                        out.push(json!({"type": "function_call", "call_id": c.id,
                            "name": c.name, "arguments": args(&c.input)}));
                    }
                }
            }
            Role::Tool => {
                for x in &m.parts {
                    if let Part::Result { call, body, .. } = x {
                        out.push(json!({"type": "function_call_output", "call_id": call,
                            "output": text_of(resolve, body)}));
                    }
                }
            }
        }
    }
    (head, "input", out)
}
