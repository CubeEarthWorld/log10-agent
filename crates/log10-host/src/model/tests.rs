#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "tests"
)]

use super::*;
use crate::error::{Error, ModelError};
use log10_kernel::project::{Message, Part, Request, Role};
use log10_proto::{Blob, Call, CallId, Json, Outcome, Usage};
use serde_json::{Value, json};
use std::cell::Cell;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const FORMATS: [Format; 3] = [Format::Anthropic, Format::Chat, Format::Responses];

fn model_of(f: Format) -> &'static str {
    match f {
        Format::Anthropic => "claude-test",
        Format::Chat => "deepseek-v4-flash",
        Format::Responses => "gpt-test",
    }
}

fn provider(f: Format) -> Provider {
    Provider::new(f, "https://example.invalid/v1", "sekret", model_of(f))
}

fn settings(f: Format) -> Settings {
    Settings {
        model: model_of(f).into(),
        effort: Some("low".into()),
        max_output: None,
        provider: None,
        session: None,
    }
}

fn reasoning_json(f: Format) -> String {
    match f {
        Format::Anthropic => {
            json!({"type": "thinking", "thinking": "hm", "signature": "sig"}).to_string()
        }
        Format::Chat => json!({"reasoning_content": "think"}).to_string(),
        Format::Responses => {
            json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "ENC"})
                .to_string()
        }
    }
}

type Blobs = std::collections::HashMap<Blob, Vec<u8>>;

macro_rules! res {
    ($blobs:expr) => {
        |b: &Blob| $blobs.get(b).map(Vec::as_slice)
    };
}

fn put(blobs: &mut Blobs, s: &str) -> Blob {
    let b = log10_kernel::log::blob(s.as_bytes());
    blobs.insert(b, s.as_bytes().to_vec());
    b
}

fn msg(role: Role, parts: Vec<Part>) -> Message {
    Message {
        role,
        from: None,
        parts,
    }
}

/// A log of `turns` assistant/tool exchanges after one user message.
fn request(f: Format, turns: usize, blobs: &mut Blobs) -> Request {
    let mut messages = vec![msg(
        Role::User,
        vec![Part::Text("<env>x</env>".into()), Part::Text("go".into())],
    )];
    for i in 0..turns {
        let id = format!("c{i}");
        messages.push(msg(
            Role::Assistant,
            vec![
                Part::Reasoning(put(blobs, &reasoning_json(f))),
                Part::Text(format!("t{i}")),
                Part::Call(Call {
                    id: CallId((id.clone()).to_string()),
                    tool: "read".to_string(),
                    args: Json((json!({"p": i})).to_string()),
                }),
            ],
        ));
        messages.push(msg(
            Role::Tool,
            vec![Part::Result {
                call: CallId(id),
                status: Outcome::Ok,
                body: put(blobs, &format!("out{i}")),
            }],
        ));
    }
    Request {
        system: "sys".into(),
        tools: vec![json!({"name": "read", "description": "d",
            "input_schema": {"type": "object", "properties": {"p": {"type": "integer"}}}})],
        messages,
    }
}

fn marker(f: Format) -> &'static [u8] {
    if f == Format::Responses {
        br#""input":["#
    } else {
        br#""messages":["#
    }
}

fn find(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len())
        .position(|w| w == needle)
        .expect("marker present")
}

fn strip(v: &mut Value) {
    match v {
        Value::Object(o) => {
            // `retain` keeps the other keys in place (`remove` swaps one in under preserve_order).
            o.retain(|k, _| k != "cache_control");
            o.values_mut().for_each(strip);
        }
        Value::Array(a) => a.iter_mut().for_each(strip),
        _ => {}
    }
}

fn items(body: &[u8], f: Format) -> Vec<Vec<u8>> {
    let v: Value = serde_json::from_slice(body).unwrap();
    let key = if f == Format::Responses {
        "input"
    } else {
        "messages"
    };
    let mut v = v[key].clone();
    strip(&mut v);
    v.as_array()
        .unwrap()
        .iter()
        .map(|m| serde_json::to_vec(m).unwrap())
        .collect()
}

#[test]
fn request_n_is_a_byte_prefix_of_request_n_plus_1() {
    for f in FORMATS {
        let mut blobs = Blobs::new();
        let (r1, r2) = (request(f, 1, &mut blobs), request(f, 2, &mut blobs));
        let p = provider(f);
        let (a, b) = (
            encode(&r1, &settings(f), &p, &res!(&blobs)),
            encode(&r2, &settings(f), &p, &res!(&blobs)),
        );
        // system, tools and every parameter come before the message array: identical bytes.
        let pos = find(&a, marker(f));
        assert_eq!(a[..pos], b[..pos], "{f:?} head");
        let (ia, ib) = (items(&a, f), items(&b, f));
        assert!(ib.len() > ia.len() && ib.starts_with(&ia), "{f:?} messages");
        if f != Format::Anthropic {
            // Without cache markers the whole of N (minus the closing `]}`) is literally a prefix.
            assert!(b.starts_with(&a[..a.len() - 2]), "{f:?} raw prefix");
        }
    }
}

#[test]
fn anthropic_marks_system_and_last_two_message_boundaries() {
    let mut blobs = Blobs::new();
    let r = request(Format::Anthropic, 2, &mut blobs);
    let body = encode(
        &r,
        &settings(Format::Anthropic),
        &provider(Format::Anthropic),
        &res!(&blobs),
    );
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&body)
            .matches("cache_control")
            .count(),
        3
    );
    assert!(v["system"][0]["cache_control"].is_object());
    let m = v["messages"].as_array().unwrap();
    let n = m.len();
    assert!(m[n - 1]["content"][0]["cache_control"].is_object());
    assert!(m[n - 2]["content"].as_array().unwrap().last().unwrap()["cache_control"].is_object());
    assert!(
        m[n - 3]["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b.get("cache_control").is_none())
    );
}

/// R4: a model whose row says `cache_control` gets Anthropic's breakpoints on the chat format
/// (system, and the last two messages with content, as text parts); one without gets none.
#[test]
fn chat_marks_the_same_breakpoints_for_a_cache_control_model() {
    let mut blobs = Blobs::new();
    let r = request(Format::Chat, 2, &mut blobs);
    let mut s = settings(Format::Chat);
    s.model = "anthropic/claude-haiku-5.5".into();
    let body = encode(&r, &s, &provider(Format::Chat), &res!(&blobs));
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&body)
            .matches("cache_control")
            .count(),
        3
    );
    let m = v["messages"].as_array().unwrap();
    assert_eq!(m[0]["content"][0]["text"], "sys");
    assert!(m[0]["content"][0]["cache_control"].is_object());
    let n = m.len();
    // The last tool result and the assistant text before it.
    assert_eq!(m[n - 1]["content"][0]["text"], "out1");
    assert!(m[n - 1]["content"][0]["cache_control"].is_object());
    assert_eq!(m[n - 2]["content"][0]["text"], "t1");
    assert!(m[n - 2]["content"][0]["cache_control"].is_object());
    assert!(m[n - 3]["content"].is_string());
    let plain = encode(
        &r,
        &settings(Format::Chat),
        &provider(Format::Chat),
        &res!(&blobs),
    );
    assert!(!String::from_utf8_lossy(&plain).contains("cache_control"));
}

#[test]
fn compaction_uses_the_same_encoder_and_prefix() {
    for f in [Format::Chat, Format::Responses] {
        let mut blobs = Blobs::new();
        let normal = request(f, 2, &mut blobs);
        let mut compact = normal.clone();
        compact
            .messages
            .push(msg(Role::User, vec![Part::Text("summarise".into())]));
        let p = provider(f);
        let (a, b) = (
            encode(&normal, &settings(f), &p, &res!(&blobs)),
            encode(&compact, &settings(f), &p, &res!(&blobs)),
        );
        assert!(b.starts_with(&a[..a.len() - 2]));
    }
}

#[test]
fn prompt_cache_key_follows_system_and_tools_only() {
    let f = Format::Responses;
    let mut blobs = Blobs::new();
    let (r1, r2) = (request(f, 1, &mut blobs), request(f, 2, &mut blobs));
    let key = |r: &Request| {
        let b = encode(r, &settings(f), &provider(f), &res!(&blobs));
        serde_json::from_slice::<Value>(&b).unwrap()["prompt_cache_key"].clone()
    };
    assert!(key(&r1).is_string());
    assert_eq!(key(&r1), key(&r2));
    let mut other = r1.clone();
    other.system = "different".into();
    assert_ne!(key(&r1), key(&other));
}

const ANTHROPIC_SSE: &str = r#"event: message_start
data: {"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":5,"cache_creation_input_tokens":2,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"héllo"}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: content_block_start
data: {"type":"content_block_start","index":2,"content_block":{"type":"redacted_thinking","data":"xyz"}}

event: content_block_stop
data: {"type":"content_block_stop","index":2}

event: content_block_start
data: {"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"t1","name":"read","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}

event: content_block_delta
data: {"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"1}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":3}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}

event: message_stop
data: {"type":"message_stop"}

"#;

const CHAT_SSE: &str = r#"data: {"choices":[{"delta":{"reasoning_content":"think"}}]}

data: {"choices":[{"delta":{"content":"hel"}}]}

data: {"choices":[{"delta":{"content":"lo"}}]}

data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{\"a\""}}]}}]}

data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]}}]}

data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}

data: {"choices":[],"usage":{"prompt_tokens":20,"completion_tokens":9,"prompt_cache_hit_tokens":12,"completion_tokens_details":{"reasoning_tokens":4}}}

data: [DONE]

"#;

const RESPONSES_SSE: &str = r#"event: response.output_item.done
data: {"type":"response.output_item.done","item":{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"ENC"}}

event: response.output_text.delta
data: {"type":"response.output_text.delta","delta":"ok"}

event: response.output_item.done
data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"c1","name":"read","arguments":"{\"a\":1}"}}

event: response.completed
data: {"type":"response.completed","response":{"usage":{"input_tokens":30,"output_tokens":11,"input_tokens_details":{"cached_tokens":10},"output_tokens_details":{"reasoning_tokens":6}}}}

"#;

fn call() -> Event {
    Event::Call(Call {
        id: CallId("c1".to_string()),
        tool: "read".to_string(),
        args: Json((json!({"a": 1})).to_string()),
    })
}

fn expected(f: Format) -> Vec<Event> {
    let u = |input, output, cache_read, cache_write, reasoning| {
        Event::Usage(Usage {
            input,
            output,
            cache_read,
            cache_write,
            reasoning,
            cost_micros: 0,
        })
    };
    match f {
        Format::Anthropic => vec![
            Event::Reasoning(reasoning_json(f)),
            Event::Text("h\u{e9}llo".into()),
            Event::Reasoning(json!({"type": "redacted_thinking", "data": "xyz"}).to_string()),
            Event::Call(Call {
                id: CallId("t1".to_string()),
                tool: "read".to_string(),
                args: Json((json!({"a": 1})).to_string()),
            }),
            u(10, 7, 5, 2, 0),
            Event::Stop(Stop::ToolUse),
        ],
        Format::Chat => vec![
            Event::Reasoning(reasoning_json(f)),
            Event::Text("hel".into()),
            Event::Text("lo".into()),
            call(),
            u(8, 9, 12, 0, 4),
            Event::Stop(Stop::ToolUse),
        ],
        Format::Responses => vec![
            Event::Reasoning(reasoning_json(f)),
            Event::Text("ok".into()),
            call(),
            u(20, 11, 10, 0, 6),
            Event::Stop(Stop::ToolUse),
        ],
    }
}

fn fixture(f: Format) -> &'static str {
    match f {
        Format::Anthropic => ANTHROPIC_SSE,
        Format::Chat => CHAT_SSE,
        Format::Responses => RESPONSES_SSE,
    }
}

fn decode(f: Format, chunks: &[&[u8]]) -> Vec<Event> {
    let mut d = Decoder::new(f);
    let mut out = Vec::new();
    for c in chunks {
        out.extend(d.feed(c).unwrap());
    }
    out.extend(d.finish().unwrap());
    out
}

#[test]
fn sse_decodes_identically_at_every_byte_boundary() {
    for f in FORMATS {
        for text in [fixture(f).to_string(), fixture(f).replace('\n', "\r\n")] {
            let bytes = text.as_bytes();
            let whole = decode(f, &[bytes]);
            assert_eq!(whole, expected(f), "{f:?}");
            for i in 0..=bytes.len() {
                assert_eq!(
                    decode(f, &[&bytes[..i], &bytes[i..]]),
                    whole,
                    "{f:?} split at {i}"
                );
            }
            let ones: Vec<&[u8]> = bytes.chunks(1).collect();
            assert_eq!(decode(f, &ones), whole, "{f:?} byte by byte");
        }
    }
}

#[test]
fn truncated_stream_is_a_retryable_error() {
    for f in FORMATS {
        let cut = &fixture(f).as_bytes()[..fixture(f).len() / 2];
        let mut d = Decoder::new(f);
        d.feed(cut).unwrap();
        assert!(matches!(d.finish(), Err(ModelError::Retryable(_))), "{f:?}");
    }
}

#[test]
fn an_endless_line_or_event_is_cut_and_retried() {
    // One line with no newline, fed in pieces: refused once it passes 8 MiB.
    let mut d = Decoder::new(Format::Anthropic);
    let piece = vec![b'x'; 1 << 20];
    let mut cut = None;
    for i in 0..10 {
        if let Err(e) = d.feed(&piece) {
            cut = Some((i, e));
            break;
        }
    }
    assert!(
        matches!(cut, Some((8, ModelError::Retryable(_)))),
        "{cut:?}"
    );
    // Many short `data:` lines that never end the event.
    let mut d = Decoder::new(Format::Chat);
    let line = format!("data: {}\n", "y".repeat(1 << 16));
    let mut cut = None;
    for i in 0..200 {
        if let Err(e) = d.feed(line.as_bytes()) {
            cut = Some((i, e));
            break;
        }
    }
    assert!(
        matches!(cut, Some((127, ModelError::Retryable(_)))),
        "{cut:?}"
    );
}

#[test]
fn stream_errors_are_classified() {
    let mut d = Decoder::new(Format::Anthropic);
    let e = d.feed(b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"x\"}}\n\n");
    assert!(matches!(e, Err(ModelError::Retryable(_))));
    let mut d = Decoder::new(Format::Chat);
    let e = d.feed(b"data: {\"error\":{\"type\":\"rate_limit_error\",\"message\":\"x\"}}\n\n");
    assert!(matches!(e, Err(ModelError::RateLimited { .. })));
}

/// S2: a call cut at the output limit comes through with its broken arguments and the
/// `MaxTokens` stop (the Host answers it); the same broken arguments without that stop are
/// still a retryable error.
#[test]
fn a_call_cut_at_the_output_limit_is_passed_on_not_retried() {
    let anth = |stop: &str| {
        format!(
            "event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"write\"}}}}\n\n\
             event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\\\"path\\\":\\\"a\"}}}}\n\n\
             event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n\
             event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{stop}\"}}}}\n\n\
             event: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"
        )
    };
    let chat = |stop: &str| {
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"c1\",\"function\":{{\"name\":\"write\",\"arguments\":\"{{\\\"path\\\":\\\"a\"}}}}]}}}}]}}\n\n\
             data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{stop}\"}}]}}\n\ndata: [DONE]\n\n"
        )
    };
    for (f, cut, ok) in [
        (Format::Anthropic, anth("max_tokens"), anth("tool_use")),
        (Format::Chat, chat("length"), chat("tool_calls")),
    ] {
        let ev = decode(f, &[cut.as_bytes()]);
        let args = ev.iter().find_map(|e| match e {
            Event::Call(c) => Some(c.args.0.clone()),
            _ => None,
        });
        assert_eq!(args.as_deref(), Some("{\"path\":\"a"), "{f:?} {ev:?}");
        assert_eq!(ev.last(), Some(&Event::Stop(Stop::MaxTokens)), "{f:?}");
        let mut d = Decoder::new(f);
        let r = d.feed(ok.as_bytes()).and_then(|_| d.finish());
        assert!(matches!(r, Err(ModelError::Retryable(_))), "{f:?} {r:?}");
    }
}

#[test]
fn reasoning_round_trips_into_the_next_request() {
    for f in FORMATS {
        let mut blobs = Blobs::new();
        let reasoning = decode(f, &[fixture(f).as_bytes()])
            .into_iter()
            .find_map(|e| match e {
                Event::Reasoning(s) => Some(s),
                _ => None,
            })
            .unwrap();
        let r = Request {
            system: "s".into(),
            tools: vec![json!({"name": "read"})],
            messages: vec![
                msg(Role::User, vec![Part::Text("go".into())]),
                msg(
                    Role::Assistant,
                    vec![
                        Part::Reasoning(put(&mut blobs, &reasoning)),
                        Part::Call(Call {
                            id: CallId("c1".to_string()),
                            tool: "read".to_string(),
                            args: Json((json!({})).to_string()),
                        }),
                    ],
                ),
                msg(
                    Role::Tool,
                    vec![Part::Result {
                        call: CallId("c1".into()),
                        status: Outcome::Error,
                        body: put(&mut blobs, "bad"),
                    }],
                ),
            ],
        };
        let body =
            String::from_utf8(encode(&r, &settings(f), &provider(f), &res!(&blobs))).unwrap();
        let needle = match f {
            Format::Anthropic => r#""signature":"sig""#,
            Format::Chat => r#""reasoning_content":"think""#,
            Format::Responses => r#""encrypted_content":"ENC""#,
        };
        assert!(body.contains(needle), "{f:?}: {body}");
        // A reasoning blob from another wire format is dropped, not forwarded.
        for other in FORMATS.into_iter().filter(|o| *o != f) {
            let mut r2 = r.clone();
            r2.messages[1].parts[0] = Part::Reasoning(put(&mut blobs, &reasoning_json(other)));
            let b2 =
                String::from_utf8(encode(&r2, &settings(f), &provider(f), &res!(&blobs))).unwrap();
            assert!(!b2.contains(needle), "{f:?} kept {other:?} reasoning");
        }
    }
    // DeepSeek wants the field on every past assistant turn, even without a stored reasoning.
    let mut blobs = Blobs::new();
    let mut r = request(Format::Chat, 1, &mut blobs);
    r.messages[1].parts.remove(0);
    let b = String::from_utf8(encode(
        &r,
        &settings(Format::Chat),
        &provider(Format::Chat),
        &res!(&blobs),
    ))
    .unwrap();
    assert!(b.contains(r#""reasoning_content":"""#));
}

#[test]
fn caps_table_keeps_forbidden_fields_off_the_wire() {
    let body = |f: Format, model: &str, effort: &str, choice: ToolChoice| {
        let mut p = Provider::new(f, "https://x", "k", model);
        p.tool_choice = Some(choice);
        let mut blobs = Blobs::new();
        let r = request(f, 1, &mut blobs);
        let s = Settings {
            model: model.into(),
            effort: Some(effort.into()),
            max_output: None,
            provider: None,
            session: None,
        };
        String::from_utf8(encode(&r, &s, &p, &res!(&blobs))).unwrap()
    };
    for m in ["claude-opus-5-5", "claude-fable-5-2"] {
        let b = body(Format::Anthropic, m, "off", ToolChoice::Any);
        assert!(!b.contains("tool_choice") && !b.contains("disabled"), "{m}");
        assert!(b.contains(r#""effort":"low""#), "{m}");
    }
    let b = body(
        Format::Anthropic,
        "claude-sonnet-5-5",
        "off",
        ToolChoice::Tool("read".into()),
    );
    assert!(!b.contains("tool_choice"));
    assert!(b.contains(r#""thinking":{"type":"between_tools"}"#));
    assert!(b.contains(r#""max_tokens":64000"#));
    // Default effort from models.toml applies when effort is None, and explicit effort overrides it.
    let def_s = Settings {
        model: "claude-sonnet-5-5".into(),
        effort: None,
        max_output: None,
        provider: None,
        session: None,
    };
    let p_anth = Provider::new(
        Format::Anthropic,
        "https://api.anthropic.com/v1",
        "",
        "claude-sonnet-5-5",
    );
    let mut blobs = Blobs::new();
    let r = request(Format::Anthropic, 1, &mut blobs);
    let def_b = String::from_utf8(encode(&r, &def_s, &p_anth, &res!(&blobs))).unwrap();
    assert!(def_b.contains(r#""effort":"medium""#), "{def_b}");
    let hi_b = body(
        Format::Anthropic,
        "claude-sonnet-5-5",
        "high",
        ToolChoice::Auto,
    );
    assert!(hi_b.contains(r#""effort":"high""#), "{hi_b}");
    assert!(
        body(
            Format::Anthropic,
            "claude-haiku-5-5",
            "low",
            ToolChoice::Any
        )
        .contains(r#""tool_choice":{"type":"any"}"#)
    );
    assert!(
        body(
            Format::Anthropic,
            "claude-haiku-5-5",
            "low",
            ToolChoice::None
        )
        .contains(r#""tool_choice":{"type":"none"}"#)
    );
    assert!(
        !Table::builtin()
            .info("claude-fable-5-2")
            .caps(Format::Responses)
            .forced_choice
    );
    for f in [Format::Chat, Format::Responses] {
        let b = body(f, "m", "low", ToolChoice::Auto);
        assert!(b.contains(r#""parallel_tool_calls":true"#), "{f:?}");
    }
    assert!(!body(Format::Anthropic, "m", "low", ToolChoice::Auto).contains("parallel"));
    let r = body(Format::Responses, "m", "low", ToolChoice::Auto);
    assert!(r.contains(r#""store":false"#) && r.contains("reasoning.encrypted_content"));
}

#[test]
fn missing_blobs_are_reported() {
    let mut blobs = Blobs::new();
    let r = request(Format::Chat, 1, &mut blobs);
    assert!(missing(&r, &res!(&blobs)).is_empty());
    blobs.clear();
    assert_eq!(missing(&r, &res!(&blobs)).len(), 2);
}

#[test]
fn provider_debug_never_shows_the_key() {
    assert!(!format!("{:?}", provider(Format::Chat)).contains("sekret"));
}

#[test]
fn status_classification_table() {
    let now = UNIX_EPOCH;
    let s = Duration::from_secs;
    let rl = |d| ModelError::RateLimited { retry_after: d };
    assert_eq!(classify(429, Some("7"), now, ""), rl(Some(s(7))));
    assert_eq!(classify(429, None, now, ""), rl(None));
    assert_eq!(classify(503, Some("1"), now, ""), rl(Some(s(1))));
    assert_eq!(classify(529, Some("junk"), now, ""), rl(None));
    for c in [500, 502, 504] {
        assert!(
            matches!(classify(c, None, now, "b"), ModelError::Retryable(_)),
            "{c}"
        );
    }
    for c in [400, 401, 403, 404, 413, 422, 501] {
        assert!(
            matches!(classify(c, None, now, "b"), ModelError::Fatal(_)),
            "{c}"
        );
    }
}

#[test]
fn context_length_errors_are_their_own_class_and_never_retried() {
    let now = UNIX_EPOCH;
    for (c, b) in [
        (
            400,
            r#"{"error":{"message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
        ),
        (400, "This model's maximum context length is 8192 tokens"),
        (413, "context_length_exceeded"),
    ] {
        assert!(
            matches!(classify(c, None, now, b), ModelError::ContextLength(_)),
            "{b}"
        );
    }
    assert!(matches!(
        classify(400, None, now, "bad json"),
        ModelError::Fatal(_)
    ));
    let e = ModelError::ContextLength("x".into());
    assert_eq!(backoff(0, 1, &e, Duration::ZERO), None);
}

#[test]
fn retry_after_parses_seconds_and_http_dates() {
    let at = |t: u64| UNIX_EPOCH + Duration::from_secs(t);
    assert_eq!(
        parse_retry_after(" 12 ", at(0)),
        Some(Duration::from_secs(12))
    );
    let date = "Sun, 06 Nov 1994 08:49:37 GMT";
    assert_eq!(
        parse_retry_after(date, at(784_111_777 - 30)),
        Some(Duration::from_secs(30))
    );
    assert_eq!(
        parse_retry_after(date, at(784_111_777 + 5)),
        Some(Duration::ZERO)
    );
    assert_eq!(parse_retry_after("tomorrow", SystemTime::now()), None);
}

#[test]
fn backoff_is_bounded_deterministic_and_class_aware() {
    let r = ModelError::Retryable("x".into());
    let d0 = backoff(0, 9, &r, Duration::ZERO).unwrap();
    assert!(d0 >= Duration::from_secs(1) && d0 < Duration::from_millis(1500));
    assert_eq!(backoff(0, 9, &r, Duration::ZERO), Some(d0));
    let d1 = backoff(1, 9, &r, Duration::ZERO).unwrap();
    assert!(d1 >= Duration::from_secs(2) && d1 < Duration::from_millis(2500));
    assert_eq!(backoff(0, 1, &r, Duration::from_secs(119)), None);
    assert_eq!(
        backoff(0, 1, &ModelError::Fatal("x".into()), Duration::ZERO),
        None
    );
    let hint = |s| ModelError::RateLimited {
        retry_after: Some(Duration::from_secs(s)),
    };
    assert_eq!(
        backoff(0, 1, &hint(5), Duration::ZERO),
        Some(Duration::from_secs(5))
    );
    assert_eq!(backoff(0, 1, &hint(500), Duration::ZERO), None);
}

#[tokio::test(flavor = "current_thread")]
async fn with_retry_tries_three_times_and_not_for_fatal() {
    let n = Cell::new(0);
    let zero = ModelError::RateLimited {
        retry_after: Some(Duration::ZERO),
    };
    let r: Result<(), Error> = with_retry(1, &tokio_sleep(), || {
        n.set(n.get() + 1);
        let e = zero.clone();
        async move { Err(e.into()) }
    })
    .await;
    assert!(matches!(
        r,
        Err(Error::Model(ModelError::RateLimited { .. }))
    ));
    assert_eq!(n.get(), 3);
    n.set(0);
    let r: Result<(), Error> = with_retry(1, &tokio_sleep(), || {
        n.set(n.get() + 1);
        async { Err(ModelError::Fatal("no".into()).into()) }
    })
    .await;
    assert!(r.is_err());
    assert_eq!(n.get(), 1);
    n.set(0);
    let r = with_retry(1, &tokio_sleep(), || {
        n.set(n.get() + 1);
        let ok = n.get() == 2;
        let e = zero.clone();
        async move { if ok { Ok(7) } else { Err(e.into()) } }
    })
    .await;
    assert_eq!(r.unwrap(), 7);
}

/// One-shot loopback HTTP server: returns the raw request it saw.
async fn serve(reply: String) -> (u16, tokio::task::JoinHandle<String>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let h = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = s.read(&mut tmp).await.unwrap();
            buf.extend_from_slice(&tmp[..n]);
            let text = String::from_utf8_lossy(&buf).to_lowercase();
            let Some(end) = text.find("\r\n\r\n") else {
                continue;
            };
            let want = text
                .split("content-length: ")
                .nth(1)
                .and_then(|r| r.split("\r\n").next())
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(0);
            if n == 0 || buf.len() >= end + 4 + want {
                break;
            }
        }
        s.write_all(reply.as_bytes()).await.unwrap();
        s.shutdown().await.ok();
        String::from_utf8_lossy(&buf).into_owned()
    });
    (port, h)
}

fn http_model(f: Format, port: u16) -> HttpModel {
    let p = Provider::new(
        f,
        &format!("http://127.0.0.1:{port}/v1"),
        "sekret",
        model_of(f),
    );
    HttpModel::new(p).unwrap()
}

fn tiny() -> Request {
    Request {
        system: "s".into(),
        tools: vec![],
        messages: vec![msg(Role::User, vec![Part::Text("hi".into())])],
    }
}

#[tokio::test(flavor = "current_thread")]
async fn http_error_before_the_first_event_is_classified_and_hides_the_key() {
    let reply = "HTTP/1.1 429 Too Many Requests\r\nretry-after: 2\r\ncontent-length: 18\r\nconnection: close\r\n\r\nbad key sekret now";
    let (port, seen) = serve(reply.into()).await;
    let m = http_model(Format::Anthropic, port);
    let e = m
        .send(&tiny(), &settings(Format::Anthropic), &|_| None)
        .await
        .unwrap_err();
    assert!(
        matches!(e, Error::Model(ModelError::RateLimited { retry_after: Some(d) }) if d == Duration::from_secs(2))
    );
    assert!(!e.to_string().contains("sekret"));
    let raw = seen.await.unwrap().to_lowercase();
    assert!(raw.starts_with("post /v1/messages "));
    assert!(raw.contains("x-api-key: sekret") && raw.contains("anthropic-version"));

    let (port, _) = serve(
        "HTTP/1.1 401 Unauthorized\r\ncontent-length: 7\r\nconnection: close\r\n\r\nsekret!".into(),
    )
    .await;
    let e = http_model(Format::Chat, port)
        .send(&tiny(), &settings(Format::Chat), &|_| None)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Model(ModelError::Fatal(m)) if !m.contains("sekret")),
        "{e}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn http_streams_events_and_resets_are_retryable() {
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{CHAT_SSE}"
    );
    let (port, seen) = serve(reply).await;
    let mut rx = http_model(Format::Chat, port)
        .send(&tiny(), &settings(Format::Chat), &|_| None)
        .await
        .unwrap();
    let mut got = Vec::new();
    while let Some(i) = rx.recv().await {
        got.push(i.unwrap());
    }
    assert_eq!(got, expected(Format::Chat));
    let raw = seen.await.unwrap().to_lowercase();
    assert!(raw.starts_with("post /v1/chat/completions ") && raw.contains("bearer sekret"));

    let (port, _) = serve(String::new()).await; // accepts, sends nothing, closes
    let e = http_model(Format::Chat, port)
        .send(&tiny(), &settings(Format::Chat), &|_| None)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Model(ModelError::Retryable(_))), "{e}");
}

#[tokio::test(flavor = "current_thread")]
async fn unregistered_blob_is_an_error_not_a_hole() {
    let m = http_model(Format::Chat, 9);
    let mut blobs = Blobs::new();
    let r = request(Format::Chat, 1, &mut blobs);
    assert!(matches!(
        m.send(&r, &settings(Format::Chat), &|_| None).await,
        Err(Error::NotFound(_))
    ));
}

/// `LOG10_LIVE_ANTHROPIC_KEY=... cargo test -p log10-host live -- --ignored`
#[tokio::test(flavor = "current_thread")]
#[ignore = "needs network and a real key"]
async fn live_anthropic_round_trip() {
    let key = std::env::var("LOG10_LIVE_ANTHROPIC_KEY").unwrap();
    let model = std::env::var("LOG10_LIVE_ANTHROPIC_MODEL").unwrap_or("claude-haiku-4-5".into());
    let m = HttpModel::new(Provider::new(
        Format::Anthropic,
        "https://api.anthropic.com/v1",
        &key,
        &model,
    ))
    .unwrap();
    let s = Settings {
        model,
        effort: None,
        max_output: None,
        provider: None,
        session: None,
    };
    let req = tiny();
    let mut rx = with_retry(1, &tokio_sleep(), || m.send(&req, &s, &|_| None))
        .await
        .unwrap();
    let mut last = None;
    while let Some(i) = rx.recv().await {
        last = Some(i.unwrap());
    }
    assert!(matches!(last, Some(Event::Stop(_))));
}

mod deferred {
    use super::*;
    use crate::catalog::{self, Catalog, Exposure, Settings, Tool, index, search, search_body};

    fn mcp_tool(server: usize, i: usize, exposure: Exposure) -> Tool {
        let p = |d: &str| json!({"type": "string", "description": d});
        Tool {
            name: format!("mcp__srv{server}__op_{i}"),
            group: format!("srv{server}"),
            description: format!(
                "Performs operation {i} on the resources of server {server}; returns JSON with id, status and timestamps."
            ),
            schema: json!({"type": "object", "properties": {
                "id": p("Resource identifier."), "query": p("Filter expression, e.g. status:open."),
                "limit": {"type": "integer", "description": "Maximum number of items."},
                "format": {"type": "string", "enum": ["json", "text"]}}, "required": ["id"]}),
            exposure,
        }
    }

    fn catalog(n: usize, exposure: Exposure) -> Catalog {
        let tools = (0..n).map(|i| mcp_tool(i / 25, i, exposure)).collect();
        let groups = (0..n.div_ceil(25)).map(|k| (format!("srv{k}"), format!("Server {k} tools")));
        Catalog::new(
            groups,
            tools,
            &Settings {
                direct_budget: 0,
                ..Settings::default()
            },
        )
    }

    fn base(c: &Catalog, messages: Vec<Message>) -> Request {
        let mut tools = log10_cell::definitions().as_array().cloned().unwrap();
        tools.extend(c.declared().iter().cloned());
        Request {
            system: "sys".into(),
            tools,
            messages,
        }
    }

    fn wire_tools(body: &[u8]) -> Value {
        serde_json::from_slice::<Value>(body).unwrap()["tools"].clone()
    }

    /// S4: on Anthropic the "loaded the nearest name" note survives next to the references.
    #[test]
    fn anthropic_keeps_the_nearest_name_note_as_text() {
        let c = catalog(3, Exposure::Deferred);
        let found = crate::catalog::Found {
            tools: vec![&c.tools()[0]],
            suggested: false,
            corrected: true,
        };
        let mut blobs = Blobs::new();
        let sb = put(&mut blobs, &search_body(&found, 0));
        let r = base(
            &c,
            vec![
                msg(Role::User, vec![Part::Text("go".into())]),
                msg(
                    Role::Assistant,
                    vec![Part::Call(Call {
                        id: CallId("s1".into()),
                        tool: catalog::SEARCH.into(),
                        args: Json(json!({"query": "x"}).to_string()),
                    })],
                ),
                msg(
                    Role::Tool,
                    vec![Part::Result {
                        call: CallId("s1".into()),
                        status: Outcome::Ok,
                        body: sb,
                    }],
                ),
            ],
        );
        let f = Format::Anthropic;
        let v: Value =
            serde_json::from_slice(&encode(&r, &settings(f), &provider(f), &res!(&blobs))).unwrap();
        let content = &v["messages"][2]["content"][0]["content"];
        assert_eq!(content[0]["type"], "tool_reference", "{content}");
        assert!(
            content[1]["text"]
                .as_str()
                .unwrap()
                .contains("nearest name"),
            "{content}"
        );
    }

    #[test]
    fn tools_array_is_identical_whatever_was_loaded() {
        let c = catalog(12, Exposure::Deferred);
        let mut blobs = Blobs::new();
        let found = search(&c, "operation 3", 2);
        let user = msg(Role::User, vec![Part::Text("go".into())]);
        let call = |id: &str, name: &str, input: Value| {
            msg(
                Role::Assistant,
                vec![Part::Call(Call {
                    id: CallId(id.to_string()),
                    tool: name.to_string(),
                    args: Json(input.to_string()),
                })],
            )
        };
        let result = |id: &str, b: Blob| {
            msg(
                Role::Tool,
                vec![Part::Result {
                    call: CallId(id.into()),
                    status: Outcome::Ok,
                    body: b,
                }],
            )
        };
        for f in FORMATS {
            let schemas = if f == Format::Anthropic {
                0
            } else {
                catalog::SEARCH_LIMIT
            };
            let sb = put(&mut blobs, &search_body(&found, schemas));
            let ob = put(&mut blobs, "[ok]\n{}");
            let r1 = base(&c, vec![user.clone()]);
            let target = found.tools[0].name.clone();
            let r2 = base(
                &c,
                vec![
                    user.clone(),
                    call("s1", catalog::SEARCH, json!({"query": "operation 3"})),
                    result("s1", sb),
                    call("c1", &target, json!({"id": "x"})),
                    result("c1", ob),
                ],
            );
            let p = provider(f);
            let (a, b) = (
                encode(&r1, &settings(f), &p, &res!(&blobs)),
                encode(&r2, &settings(f), &p, &res!(&blobs)),
            );
            let (ta, tb) = (wire_tools(&a), wire_tools(&b));
            assert_eq!(
                serde_json::to_vec(&ta).unwrap(),
                serde_json::to_vec(&tb).unwrap(),
                "{f:?}"
            );
            let pos = find(&a, marker(f));
            assert_eq!(a[..pos], b[..pos], "{f:?} head");
            let names: Vec<&str> = ta
                .as_array()
                .unwrap()
                .iter()
                .map(|t| {
                    t["name"]
                        .as_str()
                        .or(t["function"]["name"].as_str())
                        .unwrap()
                })
                .collect();
            let v: Value = serde_json::from_slice(&b).unwrap();
            if f == Format::Anthropic {
                assert_eq!(names.len(), 4 + 12 + 1);
                assert!(
                    ta.as_array()
                        .unwrap()
                        .iter()
                        .all(|t| t.get("input_schema").is_some() && t.get("parameters").is_none())
                );
                assert_eq!(
                    ta.as_array()
                        .unwrap()
                        .iter()
                        .filter(|t| t["defer_loading"] == json!(true))
                        .count(),
                    12
                );
                let refs = &v["messages"][2]["content"][0]["content"];
                assert_eq!(
                    refs[0],
                    json!({"type": "tool_reference", "tool_name": target}),
                    "{refs}"
                );
                assert_eq!(refs.as_array().unwrap().len(), 2);
            } else {
                assert_eq!(
                    names,
                    [
                        "read",
                        "edit",
                        "write",
                        "bash",
                        catalog::SEARCH,
                        catalog::CALL
                    ]
                );
                assert!(
                    b.windows(12).any(|w| w == b"input_schema"),
                    "schema travels in the result"
                );
            }
        }
    }

    #[test]
    fn measure_deferred_bytes() {
        let p = provider(Format::Anthropic);
        let user = msg(Role::User, vec![Part::Text("go".into())]);
        let mut rows = Vec::new();
        for n in [0usize, 50, 500] {
            let off = Settings {
                direct_budget: 0,
                ..Settings::default()
            };
            let tools: Vec<Tool> = (0..n)
                .map(|i| mcp_tool(i / 25, i, Exposure::Deferred))
                .collect();
            let deferred = Catalog::new([], tools.clone(), &off);
            let direct = Catalog::new(
                [],
                tools
                    .into_iter()
                    .map(|mut t| {
                        t.exposure = Exposure::Direct;
                        t
                    })
                    .collect(),
                &off,
            );
            let d = encode(
                &base(&deferred, vec![user.clone()]),
                &settings(Format::Anthropic),
                &p,
                &|_| None,
            );
            let w = encode(
                &base(&direct, vec![user.clone()]),
                &settings(Format::Anthropic),
                &p,
                &|_| None,
            );
            let lazy: usize = wire_tools(&d)
                .as_array()
                .unwrap()
                .iter()
                .filter(|t| t["defer_loading"] == json!(true))
                .map(|t| t.to_string().len() + 1)
                .sum();
            let idx = index(&deferred, catalog::INDEX_BUDGET, true).len();
            rows.push(format!(
                "n={n}: direct {} B | deferred wire {} B, counted {} B (+index {idx} B)",
                w.len(),
                d.len(),
                d.len() - lazy
            ));
            let chat = provider(Format::Chat);
            let cd = encode(
                &base(&deferred, vec![user.clone()]),
                &settings(Format::Chat),
                &chat,
                &|_| None,
            );
            rows.push(format!("  chat n={n}: deferred {} B", cd.len()));
            if n == 500 {
                assert!(d.len() - lazy < w.len() / 10);
            }
        }
        let chat_bridge: usize = [catalog::search_tool(), catalog::call_tool()]
            .iter()
            .map(|t| t.to_string().len())
            .sum();
        let c = catalog(500, Exposure::Deferred);
        rows.push(format!(
            "bridge defs {chat_bridge} B; index 500 tools: full {} / names {} / counts {} B",
            index(&c, usize::MAX, true).len(),
            index(&c, 6_000, true).len(),
            index(&c, 1_000, true).len()
        ));
        eprintln!("{}", rows.join("\n"));
    }
}

#[test]
fn any_eight_bytes_of_the_key_are_redacted() {
    let key = b"sk-test-0123456789abcdef";
    let r = |b: &str| super::http::redact(b.as_bytes(), key);
    assert_eq!(
        r("bad key sk-test-0123456789abcdef!"),
        "bad key [redacted]!"
    );
    // A fragment of 8+ bytes, even cut on both sides.
    assert_eq!(r("got 3456789abc here"), "got [redacted] here");
    // Shorter than 8 bytes: not the key.
    assert_eq!(r("id 3456789"), "id 3456789");
    assert_eq!(super::http::redact(b"no key", b""), "no key");
}

#[tokio::test(flavor = "current_thread")]
async fn a_key_is_never_sent_in_clear_text_off_this_machine() {
    let p = Provider::new(Format::Chat, "http://api.example.com/v1", "sekret", "m");
    let e = HttpModel::new(p)
        .unwrap()
        .send(&tiny(), &settings(Format::Chat), &|_| None)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Model(ModelError::Fatal(m)) if m.contains("https://")),
        "{e}"
    );
}

/// The fixed part (system + the tools shown from the start) stays under 2,000 tokens per wire
/// format; offline, 3 bytes per token means 6,000 bytes (design §3.13). The system is the
/// general role's budgeted 1.1KB; the tools are the real files definitions plus the bridge.
#[test]
fn fixed_part_fits_the_token_budget_in_every_format() {
    let system = "You are log10, a careful agent. Use the tools; ask when unsure. "
        .repeat(20)
        .chars()
        .take(1100)
        .collect::<String>();
    let mut tools = log10_cell::definitions()
        .as_array()
        .expect("definitions are an array")
        .clone();
    tools.push(crate::catalog::search_tool());
    tools.push(crate::catalog::call_tool());
    for f in FORMATS {
        let req = Request {
            system: system.clone(),
            tools: tools.clone(),
            messages: vec![],
        };
        let b = encode(&req, &settings(f), &provider(f), &|_| None);
        assert!(b.len() <= 6_000, "{f:?}: fixed part is {} bytes", b.len());
    }
}

/// One connection serves two requests: the second send reuses the kept connection instead of
/// opening a new one (design §3.13 #9).
#[tokio::test(flavor = "current_thread")]
async fn a_finished_answer_leaves_the_connection_reusable() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let data = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{data}",
        data.len()
    );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let (a, r) = (accepts.clone(), requests.clone());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            a.fetch_add(1, Ordering::SeqCst);
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            while let Ok(n) = s.read(&mut tmp).await {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf).to_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    continue;
                };
                let want = text
                    .split("content-length: ")
                    .nth(1)
                    .and_then(|x| x.split("\r\n").next())
                    .and_then(|x| x.parse::<usize>().ok())
                    .unwrap_or(0);
                if buf.len() >= end + 4 + want {
                    r.fetch_add(1, Ordering::SeqCst);
                    buf.clear();
                    if s.write_all(reply.as_bytes()).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    let m = http_model(Format::Chat, port);
    let drain = |mut rx: tokio::sync::mpsc::Receiver<Item>| async move {
        while let Some(i) = rx.recv().await {
            i.unwrap();
        }
    };
    let run = async {
        for _ in 0..2 {
            let rx = m
                .send(&tiny(), &settings(Format::Chat), &|_| None)
                .await
                .unwrap();
            drain(rx).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .expect("two requests within 10s");
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "the connection was reused"
    );
}

#[test]
fn sse_error_includes_metadata_raw() {
    let mut dec = super::sse::Decoder::new(Format::Chat);
    let err = dec
        .feed(
            br#"data: {"error":{"message":"JSON error injected into SSE stream","metadata":{"raw":"upstream 502 bad gateway"}}}

"#,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("JSON error injected into SSE stream"), "{err}");
    assert!(err.contains("upstream 502 bad gateway"), "{err}");
}
