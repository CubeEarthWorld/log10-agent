//! Adversarial wire cases: what real providers and proxies send that the happy fixtures do not.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

use super::*;
use crate::error::ModelError;
use log10_kernel::project::{Message, Part, Request, Role};
use log10_proto::{Blob, CallId, Json, Usage};
use serde_json::{Value, json};
use std::time::{Duration, UNIX_EPOCH};

fn run(f: Format, text: &str) -> Result<Vec<Event>, ModelError> {
    let mut d = Decoder::new(f);
    let mut out = d.feed(text.as_bytes())?;
    out.extend(d.finish()?);
    Ok(out)
}

fn ok(f: Format, text: &str) -> Vec<Event> {
    run(f, text).unwrap()
}

fn chat(chunks: &[Value]) -> String {
    let mut s: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    s.push_str("data: [DONE]\n\n");
    s
}

fn anth(frames: &[Value]) -> String {
    frames
        .iter()
        .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
        .collect()
}

fn calls(ev: &[Event]) -> Vec<(String, String, String)> {
    ev.iter()
        .filter_map(|e| match e {
            Event::Call(c) => Some((c.id.0.clone(), c.tool.clone(), c.args.0.clone())),
            _ => None,
        })
        .collect()
}

fn text(ev: &[Event]) -> String {
    ev.iter()
        .filter_map(|e| match e {
            Event::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn usage(ev: &[Event]) -> Usage {
    ev.iter()
        .find_map(|e| match e {
            Event::Usage(u) => Some(*u),
            _ => None,
        })
        .unwrap()
}

fn stop(ev: &[Event]) -> Stop {
    match ev.last() {
        Some(Event::Stop(s)) => *s,
        other => panic!("last event is not Stop: {other:?}"),
    }
}

fn reasoning(ev: &[Event]) -> Vec<String> {
    ev.iter()
        .filter_map(|e| match e {
            Event::Reasoning(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

fn delta(d: Value) -> Value {
    json!({"choices": [{"index": 0, "delta": d}]})
}

fn finish(r: &str) -> Value {
    json!({"choices": [{"index": 0, "delta": {}, "finish_reason": r}]})
}

fn tc(index: Option<u64>, id: &str, name: &str, args: &str) -> Value {
    let mut t =
        json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}});
    if let Some(i) = index {
        t["index"] = json!(i);
    }
    delta(json!({"tool_calls": [t]}))
}

// ---- framing ----

#[test]
fn a_last_frame_without_a_trailing_newline_still_counts() {
    // Proxies that close the connection right after the last byte.
    let a = anth(&[
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 3}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hi"}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
    ]) + "event: message_stop\ndata: {\"type\":\"message_stop\"}";
    let ev = ok(Format::Anthropic, &a);
    assert_eq!(text(&ev), "hi");
    assert_eq!(stop(&ev), Stop::EndTurn);
    let r = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{}}";
    assert_eq!(stop(&ok(Format::Responses, r)), Stop::EndTurn);
    let c = format!("data: {}\n\ndata: [DONE]", delta(json!({"content": "x"})));
    let ev = ok(Format::Chat, &c);
    assert_eq!((text(&ev), stop(&ev)), ("x".into(), Stop::EndTurn));
}

#[test]
fn utf8_split_inside_a_character_across_feeds_is_kept_whole() {
    let s = chat(&[delta(json!({"content": "日本語🙂"})), finish("stop")]);
    let b = s.as_bytes();
    let at = s.find('本').unwrap() + 1; // inside the 3-byte char
    let mut d = Decoder::new(Format::Chat);
    let mut ev = d.feed(&b[..at]).unwrap();
    ev.extend(d.feed(&b[at..]).unwrap());
    ev.extend(d.finish().unwrap());
    assert_eq!(text(&ev), "日本語🙂");
}

#[test]
fn comments_unknown_fields_and_done_variants_are_tolerated() {
    let s = format!(
        ": OPENROUTER PROCESSING\r\nid: 7\r\nretry: 100\r\ndata:{}\r\n\r\n: keepalive\n\ndata:  {}\n\ndata:[DONE] \n\n",
        delta(json!({"content": "a"})),
        finish("stop")
    );
    let ev = ok(Format::Chat, &s);
    assert_eq!(text(&ev), "a");
    assert_eq!(stop(&ev), Stop::EndTurn);
}

#[test]
fn anything_after_the_terminal_event_is_ignored() {
    let s = chat(&[delta(json!({"content": "a"})), finish("stop")]) + "data: {not json\n\n";
    let ev = ok(Format::Chat, &s);
    assert_eq!(text(&ev), "a");
    assert_eq!(ev.iter().filter(|e| matches!(e, Event::Stop(_))).count(), 1);
}

#[test]
fn a_large_single_event_under_the_cap_decodes() {
    let big = "z".repeat(6 << 20);
    let s = chat(&[delta(json!({"content": big})), finish("stop")]);
    let mut d = Decoder::new(Format::Chat);
    let mut ev = Vec::new();
    for c in s.as_bytes().chunks(16 << 10) {
        ev.extend(d.feed(c).unwrap());
    }
    ev.extend(d.finish().unwrap());
    assert_eq!(text(&ev).len(), 6 << 20);
}

#[test]
fn a_json_error_body_with_status_200_is_classified_not_a_cut_stream() {
    // Some gateways answer 200 with a plain JSON error instead of an SSE stream.
    let body = r#"{"error":{"message":"Invalid API key","type":"authentication_error"}}"#;
    for f in [Format::Chat, Format::Anthropic, Format::Responses] {
        let r = run(f, body);
        assert!(
            matches!(&r, Err(ModelError::Fatal(m)) if m.contains("Invalid API key")),
            "{f:?} {r:?}"
        );
    }
    let body = "{\"error\":{\"message\":\"Overloaded\",\"type\":\"overloaded_error\"}}\n";
    assert!(matches!(
        run(Format::Anthropic, body),
        Err(ModelError::Retryable(_))
    ));
}

// ---- Chat Completions ----

#[test]
fn chat_usage_in_a_separate_final_chunk_is_counted() {
    let s = chat(&[
        delta(json!({"content": "a"})),
        finish("stop"),
        json!({"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 7,
            "prompt_tokens_details": {"cached_tokens": 40}}}),
    ]);
    let ev = ok(Format::Chat, &s);
    let u = usage(&ev);
    assert_eq!((u.input, u.output, u.cache_read), (60, 7, 40));
    assert_eq!(stop(&ev), Stop::EndTurn);
}

#[test]
fn chat_interleaved_tool_call_indices_assemble_by_index() {
    let s = chat(&[
        tc(Some(0), "c0", "read", ""),
        tc(Some(1), "c1", "grep", "{\"p\":"),
        tc(Some(0), "", "", "{\"path\":"),
        tc(Some(1), "", "", "\"x\"}"),
        tc(Some(0), "", "", "\"a\"}"),
        finish("tool_calls"),
    ]);
    let ev = ok(Format::Chat, &s);
    assert_eq!(
        calls(&ev),
        vec![
            ("c0".into(), "read".into(), json!({"path": "a"}).to_string()),
            ("c1".into(), "grep".into(), json!({"p": "x"}).to_string()),
        ]
    );
    assert_eq!(stop(&ev), Stop::ToolUse);
}

#[test]
fn chat_arguments_split_mid_escape_are_joined() {
    let s = chat(&[
        tc(Some(0), "c0", "write", "{\"t\":\"a\\"),
        tc(Some(0), "", "", "u00e9\\"),
        tc(Some(0), "", "", "n\\\"q\"}"),
        finish("tool_calls"),
    ]);
    let ev = ok(Format::Chat, &s);
    let args: Value = serde_json::from_str(&calls(&ev)[0].2).unwrap();
    assert_eq!(args, json!({"t": "aé\n\"q"}));
}

#[test]
fn chat_calls_without_an_index_are_kept_apart_by_id() {
    // Gemini's OpenAI-compatible endpoint and some local servers send whole calls with no index.
    let s = chat(&[
        tc(None, "a", "read", "{\"p\":1}"),
        tc(None, "b", "read", "{\"p\":2}"),
        finish("tool_calls"),
    ]);
    let ev = ok(Format::Chat, &s);
    assert_eq!(
        calls(&ev),
        vec![
            ("a".into(), "read".into(), "{\"p\":1}".into()),
            ("b".into(), "read".into(), "{\"p\":2}".into()),
        ]
    );
}

#[test]
fn chat_two_whole_calls_on_the_same_index_stay_two_calls() {
    let s = chat(&[
        tc(Some(0), "a", "read", "{\"p\":1}"),
        tc(Some(0), "b", "grep", "{\"p\":2}"),
        finish("tool_calls"),
    ]);
    let got = calls(&ok(Format::Chat, &s));
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[1], ("b".into(), "grep".into(), "{\"p\":2}".into()));
}

#[test]
fn chat_arguments_sent_as_an_object_are_not_lost() {
    let s = chat(&[
        delta(
            json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "read", "arguments": {"p": 1}}}]}),
        ),
        finish("tool_calls"),
    ]);
    assert_eq!(calls(&ok(Format::Chat, &s))[0].2, "{\"p\":1}");
}

#[test]
fn chat_calls_without_ids_stay_two_calls_for_the_host_to_name() {
    let s = chat(&[
        tc(Some(0), "", "read", "{}"),
        tc(Some(1), "", "read", "{}"),
        finish("tool_calls"),
    ]);
    let got = calls(&ok(Format::Chat, &s));
    assert_eq!(got.len(), 2);
    assert!(
        got.iter().all(|c| c.0.is_empty()),
        "named by the Host, not here"
    );
}

#[test]
fn chat_reasoning_sent_in_both_fields_is_not_doubled() {
    // vLLM and some routers send the same text as `reasoning_content` and `reasoning`.
    let s = chat(&[
        delta(json!({"reasoning_content": "think", "reasoning": "think"})),
        delta(json!({"content": "ok"})),
        finish("stop"),
    ]);
    let r = reasoning(&ok(Format::Chat, &s));
    assert_eq!(r, vec![json!({"reasoning_content": "think"}).to_string()]);
}

#[test]
fn chat_reasoning_only_answer_ends_with_its_reasoning() {
    let s = chat(&[delta(json!({"reasoning_content": "hmm"})), finish("stop")]);
    let ev = ok(Format::Chat, &s);
    assert_eq!(reasoning(&ev).len(), 1);
    assert_eq!(text(&ev), "");
    assert_eq!(stop(&ev), Stop::EndTurn);
}

#[test]
fn chat_zero_length_answer_is_a_clean_stop() {
    let ev = ok(Format::Chat, &chat(&[finish("stop")]));
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert_eq!(stop(&ev), Stop::EndTurn);
}

#[test]
fn chat_empty_finish_reason_is_no_finish_reason() {
    // `"finish_reason": ""` on every chunk must not flush the calls half-way.
    let mut a = tc(Some(0), "c", "read", "{\"p\":");
    a["choices"][0]["finish_reason"] = json!("");
    let mut b = tc(Some(0), "", "", "1}");
    b["choices"][0]["finish_reason"] = json!("");
    let s = chat(&[a, b, finish("tool_calls")]);
    let ev = ok(Format::Chat, &s);
    assert_eq!(
        calls(&ev),
        vec![("c".into(), "read".into(), "{\"p\":1}".into())]
    );
}

#[test]
fn chat_unknown_finish_reason_ends_the_turn_and_content_filter_too() {
    for r in ["content_filter", "weird_new_reason", "eos"] {
        let ev = ok(
            Format::Chat,
            &chat(&[delta(json!({"content": "a"})), finish(r)]),
        );
        assert_eq!(stop(&ev), Stop::EndTurn, "{r}");
    }
    let ev = ok(
        Format::Chat,
        &chat(&[delta(json!({"content": "a"})), finish("length")]),
    );
    assert_eq!(stop(&ev), Stop::MaxTokens);
}

#[test]
fn chat_stream_cut_before_any_finish_reason_is_retryable() {
    let s = format!("data: {}\n\n", delta(json!({"content": "half"})));
    assert!(matches!(
        run(Format::Chat, &s),
        Err(ModelError::Retryable(_))
    ));
}

#[test]
fn chat_finish_reason_without_done_still_ends_cleanly() {
    let s = format!(
        "data: {}\n\ndata: {}\n\n",
        delta(json!({"content": "a"})),
        finish("stop")
    );
    let ev = ok(Format::Chat, &s);
    assert_eq!(stop(&ev), Stop::EndTurn);
}

#[test]
fn chat_mid_stream_error_object_is_classified() {
    let s = format!(
        "data: {}\n\ndata: {}\n\n",
        delta(json!({"content": "a"})),
        json!({"error": {"message": "This model's maximum context length is 10 tokens", "code": 400}})
    );
    assert!(matches!(
        run(Format::Chat, &s),
        Err(ModelError::ContextLength(_))
    ));
}

// ---- Anthropic ----

#[test]
fn anthropic_output_cut_at_the_context_window_is_a_cut() {
    let a = anth(&[
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 3}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "half"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "model_context_window_exceeded"}}),
        json!({"type": "message_stop"}),
    ]);
    assert_eq!(stop(&ok(Format::Anthropic, &a)), Stop::MaxTokens);
}

#[test]
fn anthropic_usage_reported_only_in_message_delta_is_kept() {
    let a = anth(&[
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 0, "output_tokens": 1}}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
            "usage": {"input_tokens": 50, "output_tokens": 9, "cache_read_input_tokens": 20,
                "cache_creation_input_tokens": 5}}),
        json!({"type": "message_stop"}),
    ]);
    let u = usage(&ok(Format::Anthropic, &a));
    assert_eq!(
        (u.input, u.output, u.cache_read, u.cache_write),
        (50, 9, 20, 5)
    );
}

#[test]
fn anthropic_interleaved_blocks_keep_their_own_arguments() {
    let a = anth(&[
        json!({"type": "message_start", "message": {"usage": {}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t0", "name": "read"}}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "t1", "name": "grep"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"q\":"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"p\":"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "1}"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "2}"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
        json!({"type": "message_stop"}),
    ]);
    let ev = ok(Format::Anthropic, &a);
    assert_eq!(
        calls(&ev),
        vec![
            ("t0".into(), "read".into(), "{\"p\":1}".into()),
            ("t1".into(), "grep".into(), "{\"q\":2}".into()),
        ]
    );
}

#[test]
fn anthropic_tool_use_with_no_input_is_an_empty_object() {
    let a = anth(&[
        json!({"type": "message_start", "message": {"usage": {}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t0", "name": "ls", "input": {}}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
        json!({"type": "message_stop"}),
    ]);
    assert_eq!(calls(&ok(Format::Anthropic, &a))[0].2, "{}");
}

#[test]
fn anthropic_ping_and_unknown_events_are_ignored_and_a_late_error_is_raised() {
    let a = anth(&[
        json!({"type": "message_start", "message": {"usage": {}}}),
        json!({"type": "ping"}),
        json!({"type": "brand_new_event", "x": 1}),
        json!({"type": "error", "error": {"type": "api_error", "message": "boom"}}),
    ]);
    assert!(matches!(
        run(Format::Anthropic, &a),
        Err(ModelError::Fatal(_))
    ));
}

// ---- Responses ----

#[test]
fn responses_reasoning_only_and_incomplete_answers() {
    let r = "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[]}}\n\n\
             data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n";
    let ev = ok(Format::Responses, r);
    assert_eq!(reasoning(&ev).len(), 1);
    assert_eq!(stop(&ev), Stop::EndTurn);
    let r = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"cut\"}\n\n\
             data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n";
    assert_eq!(stop(&ok(Format::Responses, r)), Stop::MaxTokens);
}

#[test]
fn responses_failed_event_carries_the_provider_error() {
    let r = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"server_error\",\"message\":\"x\"}}}\n\n";
    assert!(matches!(
        run(Format::Responses, r),
        Err(ModelError::Retryable(_))
    ));
}

// ---- HTTP status classification ----

#[test]
fn transient_gateway_statuses_are_retried() {
    // Cloudflare-fronted providers answer 520-524 on a transient origin failure; 408 is a
    // request timeout.
    for c in [408, 520, 521, 522, 523, 524, 598] {
        assert!(
            matches!(
                classify(c, None, UNIX_EPOCH, "<html>cf</html>"),
                ModelError::Retryable(_)
            ),
            "{c}"
        );
    }
    assert!(matches!(
        classify(501, None, UNIX_EPOCH, ""),
        ModelError::Fatal(_)
    ));
}

#[test]
fn a_non_json_5xx_body_is_kept_short_in_the_error() {
    let body = format!("<html>{}</html>", "x".repeat(5000));
    let ModelError::Retryable(m) = classify(502, None, UNIX_EPOCH, &body) else {
        panic!()
    };
    assert!(m.len() < 400, "{}", m.len());
}

#[test]
fn retry_after_with_an_http_date_waits_until_then() {
    let now = UNIX_EPOCH + Duration::from_secs(1_784_160_000);
    // 2026-07-16 00:00:10 GMT is 10 s after `now`.
    let e = classify(429, Some("Thu, 16 Jul 2026 00:00:10 GMT"), now, "");
    assert_eq!(
        e,
        ModelError::RateLimited {
            retry_after: Some(Duration::from_secs(10))
        }
    );
    // A garbage or negative hint falls back to the default backoff.
    for v in ["-5", "1.5", "Thu, 99 Foo 2026 00:00:10 GMT", ""] {
        assert_eq!(
            classify(429, Some(v), now, ""),
            ModelError::RateLimited { retry_after: None },
            "{v}"
        );
    }
}

// ---- encoder: what a logged answer becomes on the next request ----

fn settings() -> Settings {
    Settings {
        model: "m".into(),
        effort: None,
        max_output: None,
        provider: None,
        session: None,
    }
}

fn wire(f: Format, req: &Request, blobs: &[(Blob, &[u8])]) -> Value {
    let p = Provider::new(f, "https://x.invalid", "", "m");
    let body = encode(req, &settings(), &p, &|b| {
        blobs.iter().find(|(k, _)| k == b).map(|(_, v)| *v)
    });
    serde_json::from_slice(&body).unwrap()
}

fn user(t: &str) -> Message {
    Message {
        role: Role::User,
        from: None,
        parts: vec![Part::Text(t.into())],
    }
}

#[test]
fn an_empty_answer_never_becomes_an_invalid_assistant_message() {
    // A zero-length answer (or one that only reasoned) was logged; the next request must still
    // be valid: no Chat assistant message without content and calls, no Responses reasoning
    // item that is not followed by its message or call.
    let rs = Blob([1; 32]);
    let rs_json =
        json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "e"})
            .to_string();
    let req = Request {
        system: "s".into(),
        tools: vec![],
        messages: vec![
            user("hi"),
            Message {
                role: Role::Assistant,
                from: None,
                parts: vec![Part::Reasoning(rs)],
            },
            user("again"),
        ],
    };
    let c = wire(Format::Chat, &req, &[(rs, br#"{"reasoning_content":"x"}"#)]);
    for m in c["messages"].as_array().unwrap() {
        if m["role"] == "assistant" {
            let has_text = m["content"].as_str().is_some_and(|t| !t.is_empty())
                || m["content"].as_array().is_some_and(|a| !a.is_empty());
            assert!(has_text || m.get("tool_calls").is_some(), "{m}");
        }
    }
    let r = wire(Format::Responses, &req, &[(rs, rs_json.as_bytes())]);
    let items = r["input"].as_array().unwrap();
    for (i, it) in items.iter().enumerate() {
        if it["type"] == "reasoning" {
            let next = &items[i + 1];
            assert!(
                next["type"] == "function_call"
                    || (next["type"] == "message" && next["role"] == "assistant"),
                "{items:?}"
            );
        }
    }
}

#[test]
fn call_ids_and_unicode_survive_encoding_in_every_format() {
    let call = log10_proto::Call {
        id: CallId("call_\u{2028}\"x".into()),
        tool: "write".into(),
        args: Json(json!({"t": "\u{0}\u{1f}\u{2028}é🙂"}).to_string()),
    };
    let body = Blob([2; 32]);
    let req = Request {
        system: "s".into(),
        tools: vec![],
        messages: vec![
            user("go"),
            Message {
                role: Role::Assistant,
                from: None,
                parts: vec![Part::Call(call.clone())],
            },
            Message {
                role: Role::Tool,
                from: None,
                parts: vec![Part::Result {
                    call: call.id.clone(),
                    status: log10_proto::Outcome::Ok,
                    body,
                }],
            },
        ],
    };
    for f in [Format::Anthropic, Format::Chat, Format::Responses] {
        let v = wire(f, &req, &[(body, "out\u{0}é".as_bytes())]);
        let s = v.to_string();
        let id = serde_json::to_string(&call.id.0).unwrap();
        assert_eq!(s.matches(id.as_str()).count(), 2, "{f:?} {s}");
        assert!(s.contains(r"out\u0000é"), "{f:?} {s}");
    }
}
