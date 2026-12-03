//! The §6.1 gates 1-4 for `GenaiModel`, as differential tests: the own wire (`HttpModel`) and
//! genai get the same request and the same stream from a local server, and must agree. Where a
//! format does not agree today, the test pins down how, so a genai release that fixes it shows.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "tests"
)]

use crate::GenaiModel;
use crate::tests::serve;
use log10_host::ModelError;
use log10_host::model::{Event, Format, HttpModel, Item, Model, Provider, Settings};
use log10_kernel::project::{Message, Part, Request, Role};
use log10_proto::{Blob, Call, CallId, Json, Outcome, PartyId, Speaker};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

type Blobs = HashMap<Blob, Vec<u8>>;

fn put(b: &mut Blobs, s: &str) -> Blob {
    let k = log10_kernel::log::blob(s.as_bytes());
    b.insert(k, s.into());
    k
}

fn reasoning(f: Format) -> Value {
    match f {
        Format::Anthropic => json!({"type": "thinking", "thinking": "hm", "signature": "sig"}),
        Format::Chat => json!({"reasoning_content": "think"}),
        Format::Responses => {
            json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "ENC"})
        }
    }
}

/// A user message from a party (escaped header), a call-only turn whose arguments were cut, then
/// `turns` exchanges: reasoning, text and two parallel calls, one failed result.
fn request(f: Format, turns: usize, b: &mut Blobs) -> Request {
    let msg = |role, from, parts| Message { role, from, parts };
    let party = Some(Speaker::Party {
        id: PartyId("p<1".into()),
    });
    let mut messages = vec![msg(
        Role::User,
        party,
        vec![
            Part::Text("<env>x</env>".into()),
            Part::Text("go <from".into()),
        ],
    )];
    let cut = Call {
        id: CallId("c".into()),
        tool: "read".into(),
        args: Json("{\"p\":".into()),
    };
    messages.push(msg(Role::Assistant, None, vec![Part::Call(cut)]));
    let r = Part::Result {
        call: CallId("c".into()),
        status: Outcome::Ok,
        body: put(b, "cut"),
    };
    messages.push(msg(Role::Tool, None, vec![r]));
    for i in 0..turns {
        let call = |id: &str| {
            Part::Call(Call {
                id: CallId(id.into()),
                tool: "read".into(),
                args: Json(json!({"p": i}).to_string()),
            })
        };
        let parts = vec![
            Part::Reasoning(put(b, &reasoning(f).to_string())),
            Part::Text(format!("t{i}")),
            call(&format!("a{i}")),
            call(&format!("b{i}")),
        ];
        messages.push(msg(Role::Assistant, None, parts));
        let results = vec![
            Part::Result {
                call: CallId(format!("a{i}")),
                status: Outcome::Ok,
                body: put(b, "out"),
            },
            Part::Result {
                call: CallId(format!("b{i}")),
                status: Outcome::Error,
                body: put(b, "boom"),
            },
        ];
        messages.push(msg(Role::Tool, None, results));
    }
    Request {
        system: "sys".into(),
        tools: vec![
            json!({"name": "read", "description": "d",
                "input_schema": {"type": "object", "properties": {"p": {"type": "integer"}}}}),
            json!({"name": "far", "description": "loaded by search", "defer_loading": true,
                "input_schema": {"type": "object"}}),
        ],
        messages,
    }
}

fn model_of(f: Format) -> &'static str {
    match f {
        Format::Anthropic => "claude-sonnet-5-5",
        Format::Chat => "deepseek-v4-flash",
        Format::Responses => "gpt-test",
    }
}

fn settings(f: Format, effort: &str) -> Settings {
    Settings {
        model: model_of(f).into(),
        effort: Some(effort.into()),
        max_output: None,
        provider: None,
        session: Some("s1".into()),
    }
}

fn provider(f: Format, url: &str) -> Provider {
    Provider::new(f, url, "sekret", model_of(f))
}

async fn collect(rx: Result<tokio::sync::mpsc::Receiver<Item>, log10_host::Error>) -> Vec<Item> {
    let mut rx = match rx {
        Ok(rx) => rx,
        Err(log10_host::Error::Model(m)) => return vec![Err(m)],
        Err(e) => panic!("{e}"),
    };
    let mut out = Vec::new();
    while let Some(i) = rx.recv().await {
        out.push(i);
    }
    out
}

/// Both wires, the same request, the same reply: (own body, genai body, own items, genai items).
async fn both(
    f: Format,
    req: &Request,
    b: &Blobs,
    set: &Settings,
    status: &str,
    reply: &str,
) -> (Value, Value, Vec<Item>, Vec<Item>) {
    let res = |k: &Blob| b.get(k).map(Vec::as_slice);
    let sse = "content-type: text/event-stream\r\n";
    let (url, own_seen) = serve(status, sse, reply.to_owned());
    let own = collect(
        HttpModel::new(provider(f, &url))
            .unwrap()
            .send(req, set, &res)
            .await,
    )
    .await;
    let (url, genai_seen) = serve(status, sse, reply.to_owned());
    let theirs = collect(
        GenaiModel::new(provider(f, &url))
            .unwrap()
            .send(req, set, &res)
            .await,
    )
    .await;
    let body = |s: String| serde_json::from_str(s.split_once("\r\n\r\n").unwrap().1).unwrap();
    (
        body(own_seen.join().unwrap()),
        body(genai_seen.join().unwrap()),
        own,
        theirs,
    )
}

/// The JSON paths where two bodies differ, key order ignored.
fn diff(p: String, a: &Value, b: &Value, out: &mut BTreeSet<String>) {
    match (a, b) {
        (a, b) if a == b => {}
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                match (x.get(k), y.get(k)) {
                    (Some(a), Some(b)) => diff(format!("{p}/{k}"), a, b, out),
                    _ => drop(out.insert(format!("{p}/{k}"))),
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (a, b)) in x.iter().zip(y).enumerate() {
                diff(format!("{p}/{i}"), a, b, out);
            }
        }
        _ => drop(out.insert(p)),
    }
}

const ANTHROPIC: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":2,\"output_tokens\":1}}}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hm\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"h\u{e9}llo\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"xyz\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":3,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"read\",\"input\":{}}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":3,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"a\\\":1}\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":3}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":4,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t2\",\"name\":\"read\",\"input\":{}}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":4,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"a\\\":2}\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":4}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":7}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);

fn chat_stream(usage: &str, done: bool) -> String {
    let mut s = String::new();
    for d in [
        r#"{"choices":[{"delta":{"reasoning_content":"think"}}]}"#,
        r#"{"choices":[{"delta":{"content":"hel"}}]}"#,
        r#"{"choices":[{"delta":{"content":"lo"}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read","arguments":""}},{"index":1,"id":"c2","type":"function","function":{"name":"read","arguments":""}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"a\":1}"}},{"index":1,"function":{"arguments":"{\"a\":2}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        usage,
    ] {
        s.push_str(&format!("data: {d}\n\n"));
    }
    if done {
        s.push_str("data: [DONE]\n\n");
    }
    s
}

const OPENAI_USAGE: &str = r#"{"choices":[],"usage":{"prompt_tokens":20,"completion_tokens":9,"prompt_tokens_details":{"cached_tokens":12},"completion_tokens_details":{"reasoning_tokens":4}}}"#;
const DEEPSEEK_USAGE: &str = r#"{"choices":[],"usage":{"prompt_tokens":20,"completion_tokens":9,"prompt_cache_hit_tokens":12}}"#;

fn responses_stream(cut: bool) -> String {
    let call =
        |a: &str| json!({"type": "function_call", "call_id": "c1", "name": "read", "arguments": a});
    let mut ev = vec![
        json!({"type": "response.output_item.done", "output_index": 0, "item": reasoning(Format::Responses)}),
        json!({"type": "response.output_text.delta", "output_index": 1, "delta": "ok"}),
        json!({"type": "response.output_item.added", "output_index": 2, "item": call("")}),
        json!({"type": "response.function_call_arguments.delta", "output_index": 2, "delta": "{\"a\":1}"}),
        json!({"type": "response.output_item.done", "output_index": 2, "item": call("{\"a\":1}")}),
        json!({"type": "response.completed", "response": {"id": "r", "model": "m", "status": "completed",
            "output": [], "usage": {"input_tokens": 30, "output_tokens": 11, "total_tokens": 41,
            "input_tokens_details": {"cached_tokens": 10}, "output_tokens_details": {"reasoning_tokens": 6}}}}),
    ];
    if cut {
        ev.truncate(5);
    }
    ev.iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

/// Gate 1 on Anthropic: the same body; and gate 3/4 on its stream: the same events and usage.
#[tokio::test(flavor = "current_thread")]
async fn anthropic_passes_gates_1_3_and_4_against_the_own_wire() {
    for effort in ["low", "off"] {
        let f = Format::Anthropic;
        let mut b = Blobs::new();
        let req = request(f, 2, &mut b);
        let (own, theirs, a, g) =
            both(f, &req, &b, &settings(f, effort), "200 OK", ANTHROPIC).await;
        let mut d = BTreeSet::new();
        diff(String::new(), &own, &theirs, &mut d);
        assert!(d.is_empty(), "{effort}: {d:?}\nown {own}\ngenai {theirs}");
        assert!(own["tools"].to_string().contains("defer_loading"), "{own}");
        assert_eq!(a, g, "{effort}");
        assert!(matches!(a.last(), Some(Ok(Event::Stop(_)))), "{a:?}");
    }
}

/// Gate 2: request N's system, tools and messages are a prefix of request N+1's, element by
/// element (cache marks aside), and the fields outside the list do not change.
#[tokio::test(flavor = "current_thread")]
async fn genai_bodies_keep_the_prefix_property() {
    for f in [Format::Anthropic, Format::Chat, Format::Responses] {
        let mut b = Blobs::new();
        let (r1, r2) = (request(f, 1, &mut b), request(f, 2, &mut b));
        let set = settings(f, "low");
        let reply = match f {
            Format::Anthropic => ANTHROPIC.to_owned(),
            Format::Chat => chat_stream(OPENAI_USAGE, true),
            Format::Responses => responses_stream(false),
        };
        let (_, x, _, _) = both(f, &r1, &b, &set, "200 OK", &reply).await;
        let (_, y, _, _) = both(f, &r2, &b, &set, "200 OK", &reply).await;
        let key = if f == Format::Responses {
            "input"
        } else {
            "messages"
        };
        let items = |v: &Value| {
            let mut v = v[key].clone();
            strip(&mut v);
            v.as_array()
                .unwrap()
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
        };
        let (ix, iy) = (items(&x), items(&y));
        assert!(iy.len() > ix.len() && iy.starts_with(&ix), "{f:?}");
        let rest = |v: &Value| {
            let mut v = v.clone();
            v.as_object_mut().unwrap().remove(key);
            v
        };
        assert_eq!(rest(&x), rest(&y), "{f:?}");
    }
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

/// Gate 1 on Chat and Responses: genai 0.7.6 cannot send the same body (P0a). These are the
/// differences that keep the own wire the default; a genai that removes one fails this test.
#[tokio::test(flavor = "current_thread")]
async fn chat_and_responses_still_differ_where_p0a_found() {
    let cases = [
        (
            Format::Chat,
            "deepseek-v4-flash",
            chat_stream(OPENAI_USAGE, true),
            vec![
                // The call-only turn: content `""` for `null`, the reasoning dropped, the cut
                // arguments encoded twice.
                "/messages/2/content",
                "/messages/2/reasoning_content",
                "/messages/2/tool_calls/0/function/arguments",
            ],
        ),
        (
            Format::Chat,
            "anthropic/claude-haiku-5.5",
            chat_stream(OPENAI_USAGE, true),
            vec![
                // No cache_control on the system and on the last two messages.
                "/messages/0/content",
                "/messages/5/content",
                "/messages/6/content",
            ],
        ),
        (
            Format::Responses,
            "gpt-test",
            responses_stream(false),
            vec![
                // The user text joined into a string, no `type`, the reasoning item's id dropped,
                // the cut arguments encoded twice.
                "/input/0/content",
                "/input/0/type",
                "/input/3/id",
                "/input/1/arguments",
            ],
        ),
    ];
    for (f, model, reply, want) in cases {
        let mut b = Blobs::new();
        let req = request(f, 1, &mut b);
        let set = Settings {
            model: model.into(),
            ..settings(f, "low")
        };
        let (own, theirs, _, _) = both(f, &req, &b, &set, "200 OK", &reply).await;
        let mut d = BTreeSet::new();
        diff(String::new(), &own, &theirs, &mut d);
        for w in want {
            assert!(d.contains(w), "{f:?} {model}: {w} not in {d:?}");
        }
    }
}

/// Gates 3 and 4 on the streams: where genai and the own decoder agree, and where not.
#[tokio::test(flavor = "current_thread")]
async fn stream_scenes_against_the_own_decoder() {
    let mut b = Blobs::new();
    let f = Format::Chat;
    let req = request(f, 0, &mut b);
    let set = settings(f, "low");
    // Parallel calls in shared chunks (#322), OpenAI usage: the same events.
    let (_, _, a, g) = both(
        f,
        &req,
        &b,
        &set,
        "200 OK",
        &chat_stream(OPENAI_USAGE, true),
    )
    .await;
    assert_eq!(a, g);
    // DeepSeek's cache hits are lost (gate 4 fails on Chat).
    let (_, _, a, g) = both(
        f,
        &req,
        &b,
        &set,
        "200 OK",
        &chat_stream(DEEPSEEK_USAGE, true),
    )
    .await;
    let cache = |v: &[Item]| {
        v.iter().find_map(|i| match i {
            Ok(Event::Usage(u)) => Some(u.cache_read),
            _ => None,
        })
    };
    assert_eq!((cache(&a), cache(&g)), (Some(12), Some(0)));
    // A finished answer without `[DONE]`: the own wire completes, genai never ends (gate 3 fails).
    let (_, _, a, g) = both(
        f,
        &req,
        &b,
        &set,
        "200 OK",
        &chat_stream(OPENAI_USAGE, false),
    )
    .await;
    assert!(matches!(a.last(), Some(Ok(Event::Stop(_)))), "{a:?}");
    assert!(
        matches!(g.last(), Some(Err(ModelError::Retryable(_)))),
        "{g:?}"
    );

    let f = Format::Responses;
    let req = request(f, 0, &mut b);
    let set = settings(f, "low");
    // The reasoning item comes back without its id (gate 3 differs on Responses).
    let (_, _, a, g) = both(f, &req, &b, &set, "200 OK", &responses_stream(false)).await;
    let rs = |v: &[Item]| {
        v.iter().find_map(|i| match i {
            Ok(Event::Reasoning(r)) => Some(r.clone()),
            _ => None,
        })
    };
    assert!(rs(&a).unwrap().contains("rs_1") && !rs(&g).unwrap().contains("rs_1"));
    // A cut stream (#349) is an error on both, never a finished answer.
    let (_, _, a, g) = both(f, &req, &b, &set, "200 OK", &responses_stream(true)).await;
    for v in [&a, &g] {
        assert!(
            matches!(v.last(), Some(Err(ModelError::Retryable(_)))),
            "{v:?}"
        );
    }

    // Anthropic: cut before message_stop, a 429 with retry-after, an error event: the same.
    let f = Format::Anthropic;
    let req = request(f, 0, &mut b);
    let set = settings(f, "low");
    let cut = ANTHROPIC.split_once("event: message_stop").unwrap().0;
    let (_, _, a, g) = both(f, &req, &b, &set, "200 OK", cut).await;
    assert!(
        matches!(a.last(), Some(Err(ModelError::Retryable(_)))),
        "{a:?}"
    );
    assert!(
        matches!(g.last(), Some(Err(ModelError::Retryable(_)))),
        "{g:?}"
    );
    let (_, _, a, g) = both(
        f,
        &req,
        &b,
        &set,
        "429 Too Many Requests\r\nretry-after: 7",
        "{}",
    )
    .await;
    assert_eq!(a, g);
    assert!(
        matches!(&g[..], [Err(ModelError::RateLimited { retry_after: Some(d) })] if d.as_secs() == 7),
        "{g:?}"
    );
    let overloaded = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n";
    let (_, _, a, g) = both(f, &req, &b, &set, "200 OK", overloaded).await;
    assert_eq!(a, g);
}

/// genai reads `-low`, `-max`... off a model name when no effort is set (P0a). On Chat the name
/// and the fields are sent as the own wire sends them, effort or not.
#[tokio::test(flavor = "current_thread")]
async fn a_model_name_ending_in_an_effort_is_sent_as_it_is() {
    let f = Format::Chat;
    let mut b = Blobs::new();
    let req = request(f, 1, &mut b);
    let reply = chat_stream(OPENAI_USAGE, true);
    for effort in [None, Some("low".to_string())] {
        let set = Settings {
            model: "my-model-low".into(),
            effort,
            ..settings(f, "low")
        };
        let (own, theirs, _, _) = both(f, &req, &b, &set, "200 OK", &reply).await;
        assert_eq!(theirs["model"], "my-model-low");
        assert_eq!(
            own.get("reasoning_effort"),
            theirs.get("reasoning_effort"),
            "{theirs}"
        );
    }
}
