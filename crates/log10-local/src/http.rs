//! HTTP/1.1 over connections the engine opens to the Host: the OpenAI-compatible subset genai
//! uses (`/v1/chat/completions` streamed, `/v1/embeddings`), plus `/health`.

use crate::engine::{Job, Piece};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::{mpsc as tmpsc, oneshot};

pub struct State {
    pub token: String,
    pub jobs: std::sync::mpsc::Sender<Job>,
}

type Body = UnsyncBoxBody<Bytes, Infallible>;

/// The largest request body read (a request carries a whole conversation).
const MAX_BODY: usize = 16 << 20;

/// Keeps one connection to the Host open and serves it; reconnects when it closes. Gives up
/// when the Host's pipe is gone for good (the Host stopped).
pub async fn serve(state: Rc<State>) {
    let mut misses = 0;
    while misses < 300 {
        let Some(io) = connect().await else {
            misses += 1;
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        };
        misses = 0;
        let st = state.clone();
        let svc = hyper::service::service_fn(move |req| handle(st.clone(), req));
        // One request per connection: a client's pooled idle connection would otherwise look
        // like an open request to the Host's relay and keep the engine from its idle stop.
        let conn = hyper::server::conn::http1::Builder::new()
            .keep_alive(false)
            .serve_connection(hyper_util::rt::TokioIo::new(io), svc);
        drop(conn.await);
    }
}

#[cfg(windows)]
async fn connect() -> Option<tokio::net::windows::named_pipe::NamedPipeClient> {
    let name = std::env::var("LOG10_PROXY_PIPE").ok()?;
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(name)
        .ok()
}

#[cfg(unix)]
async fn connect() -> Option<tokio::net::UnixStream> {
    let path = std::env::var("LOG10_PROXY_SOCKET").ok()?;
    tokio::net::UnixStream::connect(path).await.ok()
}

fn full(status: StatusCode, v: Value) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(v.to_string())).boxed_unsync());
    *r.status_mut() = status;
    r.headers_mut().insert(
        "content-type",
        hyper::header::HeaderValue::from_static("application/json"),
    );
    r
}

fn error(status: StatusCode, msg: &str) -> Response<Body> {
    full(
        status,
        json!({"error": {"type": "invalid_request_error", "message": msg}}),
    )
}

async fn handle(state: Rc<State>, req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let auth = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok());
    if auth != Some(format!("Bearer {}", state.token).as_str()) {
        return Ok(error(StatusCode::UNAUTHORIZED, "bad token"));
    }
    let path = req.uri().path().to_owned();
    if path == "/health" {
        return Ok(full(StatusCode::OK, json!({"ok": true})));
    }
    let limited = http_body_util::Limited::new(req.into_body(), MAX_BODY);
    let Ok(body) = limited.collect().await.map(|b| b.to_bytes()) else {
        return Ok(error(StatusCode::PAYLOAD_TOO_LARGE, "request too large"));
    };
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return Ok(error(StatusCode::BAD_REQUEST, "body is not JSON"));
    };
    Ok(match path.as_str() {
        "/v1/embeddings" => embeddings(&state, &v).await,
        "/v1/chat/completions" => chat(&state, &v),
        _ => error(StatusCode::NOT_FOUND, "no such route"),
    })
}

async fn embeddings(state: &State, v: &Value) -> Response<Body> {
    let model = v
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let texts: Vec<String> = match v.get("input") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    if texts.is_empty() || v.get("dimensions").is_some() {
        return error(
            StatusCode::BAD_REQUEST,
            "input must be text; dimensions are cut by the Host",
        );
    }
    let (reply, rx) = oneshot::channel();
    if state
        .jobs
        .send(Job::Embed {
            model: model.clone(),
            texts,
            reply,
        })
        .is_err()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, "engine stopped");
    }
    match rx.await {
        Ok(Ok((vectors, tokens))) => {
            let data: Vec<Value> = vectors
                .into_iter()
                .enumerate()
                .map(|(i, e)| json!({"object": "embedding", "index": i, "embedding": e}))
                .collect();
            full(
                StatusCode::OK,
                json!({"object": "list", "model": model, "data": data,
                "usage": {"prompt_tokens": tokens, "total_tokens": tokens}}),
            )
        }
        Ok(Err(e)) => error(StatusCode::BAD_REQUEST, &e),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "engine stopped"),
    }
}

/// A message's text: a string, or the text parts of a part list.
fn text_of(c: Option<&Value>) -> String {
    match c {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn chat(state: &State, v: &Value) -> Response<Body> {
    if v.get("stream") != Some(&json!(true)) {
        return error(StatusCode::BAD_REQUEST, "only streamed answers");
    }
    // shortcut: text only; tool definitions and calls are not offered to the local model yet.
    let messages: Vec<(String, String)> = v
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            let role = if role == "tool" { "user" } else { role };
            (role.to_owned(), text_of(m.get("content")))
        })
        .collect();
    let max_tokens = v
        .get("max_tokens")
        .or(v.get("max_completion_tokens"))
        .and_then(Value::as_u64)
        .map_or(1024, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let temperature = v.get("temperature").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let model = v
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let (out, rx) = tmpsc::channel(64);
    let job = Job::Chat {
        model,
        messages,
        max_tokens,
        temperature,
        out,
    };
    if state.jobs.send(job).is_err() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "engine stopped");
    }
    let frames = futures_util::stream::unfold(Some(rx), |rx| async move {
        let mut rx = rx?;
        let data = match rx.recv().await? {
            Piece::Text(t) => {
                json!({"choices": [{"index": 0, "delta": {"content": t}}]}).to_string()
            }
            Piece::Done {
                finish,
                prompt,
                completion,
            } => format!(
                "{}\n\ndata: {}\n\ndata: [DONE]",
                json!({"choices": [{"index": 0, "delta": {}, "finish_reason": finish}]}),
                json!({"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": completion}})
            ),
            Piece::Failed(e) => {
                json!({"error": {"type": "server_error", "message": e}}).to_string()
            }
        };
        let frame = Ok::<_, Infallible>(Frame::data(Bytes::from(format!("data: {data}\n\n"))));
        Some((frame, Some(rx)))
    });
    let mut r = Response::new(StreamBody::new(frames).boxed_unsync());
    r.headers_mut().insert(
        "content-type",
        hyper::header::HeaderValue::from_static("text/event-stream"),
    );
    r
}
