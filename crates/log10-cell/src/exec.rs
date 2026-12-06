//! The cell executor protocol (spec/design.md §3.4): the only thing that runs inside a cell is
//! `log10 --role cell-exec`, which serves [`Tools`] over JSONL on its stdin/stdout.
//!
//! Request  `{"id":N,"tool":"read","args":{...}}`, cancel `{"id":N,"cancel":true}`.
//! Response `{"id":N,"model":"...","display":"..."|null,"exit":N|null}`.
//! Event (no id) `{"event":"job_exit"}`: a background job ended.
//! Call (no id) `{"call":K,"tool":"...","args":{...}}`: a command called a tool of the session
//! (`tool`, [`crate::nested`]); the host answers `{"answer":K,"model":"...","error":bool}`.
//!
//! Everything the executor sends is model-controlled (code in the cell can talk to it or replace
//! it), so [`Client`] bounds every line and accepts only ids it is waiting for.

use crate::nested::{self, Answers, Bound};
use crate::{Output, Tools};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{Duration, Instant, sleep};

/// Longest accepted line in either direction. Tool output is already capped well below this
/// (read 50 KB, bash 16 KB inline); edit diffs for the screen are the largest case.
pub const MAX_LINE: usize = 4 << 20;

/// The executor's one unsolicited line: a background job ended.
const JOB_EXIT: &str = r#"{"event":"job_exit"}"#;

/// Calls one executor runs at the same time; more are refused with an error reply.
const MAX_INFLIGHT: usize = 64;

/// How long a cancelled call may take to answer before the executor is declared broken.
const CANCEL_GRACE: Duration = Duration::from_secs(10);

/// Reads one `\n`-terminated line of at most `max` bytes. `Ok(None)` at a clean end of input;
/// an over-long or non-UTF-8 line is an error, since the stream can no longer be trusted.
pub(crate) async fn read_line<R: AsyncBufRead + Unpin>(
    r: &mut R,
    max: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let chunk = r.fill_buf().await?;
        if chunk.is_empty() {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "line without newline",
                ))
            };
        }
        let (take, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        buf.extend_from_slice(chunk.get(..take).unwrap_or_default());
        r.consume(take);
        if buf.len() > max + 1 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "line too long",
            ));
        }
        if done {
            buf.pop();
            return String::from_utf8(buf).map(Some).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "line is not UTF-8")
            });
        }
    }
}

pub(crate) fn reply(id: u64, o: &Output) -> String {
    let files: Vec<Value> = o
        .attachments
        .iter()
        .map(|(m, b)| json!([m, crate::b64::encode(b)]))
        .collect();
    let line = json!({"id": id, "model": o.model, "display": o.display, "exit": o.exit,
        "attachments": files})
    .to_string();
    if line.len() <= MAX_LINE {
        return line;
    }
    // The client drops the whole stream on a longer line: drop the files and the screen part
    // and cut the model part (JSON escaping grows text at most 6x).
    let model = crate::files::clip(&o.model, MAX_LINE / 8);
    json!({"id": id, "model": model, "display": null, "exit": o.exit}).to_string()
}

type Cancels = Arc<Mutex<HashMap<u64, watch::Sender<bool>>>>;

/// Serves requests until the input ends. Calls run concurrently; each reply is written whole.
/// A malformed request with a readable id is answered with an error; one without an id is skipped.
/// A request reusing the id of a call still running, or arriving while `MAX_INFLIGHT` calls run,
/// is answered with an error and not run.
pub async fn serve<R, W>(input: R, output: W, tools: Tools) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_with(input, output, tools, MAX_INFLIGHT, None).await
}

/// `bound`: the listener for the commands' `tool` calls, when the executor has one.
async fn serve_with<R, W>(
    input: R,
    output: W,
    tools: Tools,
    max: usize,
    bound: Option<Bound>,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writer = tokio::spawn(async move {
        let mut w = output;
        while let Some(line) = rx.recv().await {
            w.write_all(line.as_bytes()).await?;
            w.write_all(b"\n").await?;
            w.flush().await?;
        }
        Ok::<(), std::io::Error>(())
    });
    // Unsolicited event: a background job ended (the host compares `.git` then, design §3.4).
    let mut exits = tools.job_exits();
    let etx = tx.clone();
    let events = tokio::spawn(async move {
        while exits.changed().await.is_ok() {
            if etx.send(JOB_EXIT.to_owned()).await.is_err() {
                return;
            }
        }
    });
    let answers: Answers = Arc::default();
    let nested = bound.map(|b| b.serve(tools.clone(), tx.clone(), Arc::clone(&answers)));
    let cancels: Cancels = Arc::default();
    let slots = Arc::new(Semaphore::new(max));
    let mut r = BufReader::new(input);
    let mut calls = JoinSet::new();
    while let Some(line) = read_line(&mut r, MAX_LINE).await? {
        // Reap finished calls so the set does not grow with the session.
        while calls.try_join_next().is_some() {}
        let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(k) = v.get("answer").and_then(Value::as_u64) {
            let model = v.get("model").and_then(Value::as_str).unwrap_or_default();
            let error = v.get("error").and_then(Value::as_bool).unwrap_or(true);
            let waiter = answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&k);
            if let Some(w) = waiter {
                w.send((model.to_owned(), error)).ok();
            }
            continue;
        }
        let Some(id) = v.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if v.get("cancel").and_then(Value::as_bool) == Some(true) {
            if let Some(c) = cancels
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&id)
            {
                c.send(true).ok();
            }
            continue;
        }
        let Some(tool) = v.get("tool").and_then(Value::as_str).map(str::to_owned) else {
            tx.send(reply(id, &Output::text("error: request has no tool")))
                .await
                .ok();
            continue;
        };
        let args = v
            .get_mut("args")
            .map(Value::take)
            .unwrap_or_else(|| json!({}));
        let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
            let e = format!("error: too many calls in flight (max {max})");
            tx.send(reply(id, &Output::text(e))).await.ok();
            continue;
        };
        let (ctx, crx) = watch::channel(false);
        let fresh = {
            let mut m = cancels.lock().unwrap_or_else(PoisonError::into_inner);
            let fresh = !m.contains_key(&id);
            if fresh {
                m.insert(id, ctx);
            }
            fresh
        };
        if !fresh {
            let e = Output::text("error: duplicate call id in flight");
            tx.send(reply(id, &e)).await.ok();
            continue;
        }
        let (tools, tx, cancels) = (tools.clone(), tx.clone(), Arc::clone(&cancels));
        calls.spawn(async move {
            let o = tools.run(&tool, args, crx).await;
            cancels
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            drop(permit);
            tx.send(reply(id, &o)).await.ok();
        });
    }
    // Input closed: the host is gone or done; let running calls finish and flush their replies.
    while calls.join_next().await.is_some() {}
    events.abort();
    if let Some(n) = nested {
        n.abort();
    }
    drop(tx);
    writer
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
}

/// Serves on this process's stdin/stdout: the body of `log10 --role cell-exec`.
pub async fn serve_stdio(tools: Tools) -> std::io::Result<()> {
    #[cfg(windows)]
    let tools = start_relay(tools)?;
    // Without the `tool` command, a listener, or randomness for its token: no `tool` calls.
    let bound = crate::tool_command().then(Bound::bind).flatten();
    let tools = tools.with_env(bound.as_ref().and_then(Bound::env));
    serve_with(
        tokio::io::stdin(),
        tokio::io::stdout(),
        tools,
        MAX_INFLIGHT,
        bound,
    )
    .await
}

/// The in-cell egress relay (design §3.4): when the host named a pipe in `LOG10_PROXY_PIPE`,
/// listen on loopback and point the tools' children at it. Without the variable there is
/// no relay and no proxy. A relay that cannot start fails the executor: the host asked for
/// egress, and silently running without it would hide the failure.
#[cfg(windows)]
fn start_relay(tools: Tools) -> std::io::Result<Tools> {
    let pipe = match std::env::var(crate::windows::PROXY_ENV) {
        Ok(p) if !p.is_empty() => p,
        _ => return Ok(tools),
    };
    let port = crate::relay::start(pipe)?;
    let url = format!("http://127.0.0.1:{port}");
    let mut vars: Vec<(String, String)> = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "CARGO_HTTP_PROXY",
        "npm_config_proxy",
        "npm_config_https_proxy",
    ]
    .iter()
    .map(|k| ((*k).to_owned(), url.clone()))
    .collect();
    for k in ["NO_PROXY", "no_proxy"] {
        vars.push((k.to_owned(), "localhost,127.0.0.1,::1".to_owned()));
    }
    Ok(tools.with_env(vars))
}

/// Kills an executor started outside a cell and waits for it, returning the proof
/// [`crate::GitGuard::restore`] needs. On Windows every command the executor started runs in
/// its kill-on-close session job, so they end with it; elsewhere a command's process group can
/// outlive it, so there is no such proof (the Linux cell ends with its PID namespace).
#[cfg(windows)]
pub async fn stop_executor(mut child: tokio::process::Child) -> std::io::Result<crate::Stopped> {
    child.kill().await?;
    Ok(crate::Stopped::confirm())
}

/// Waiting calls; `None` is a call whose caller went away: its late reply is dropped, not a violation.
type Pending = Arc<Mutex<Option<HashMap<u64, Option<oneshot::Sender<Output>>>>>>;

/// A call a command made: (its number, tool, arguments).
type Nested = (u64, String, Value);

/// Calls from commands the host has not taken yet; past this the client answers with an error.
const NESTED_QUEUE: usize = 16;

/// Host side of the protocol, over the executor's stdout (`from`) and stdin (`to`).
pub struct Client {
    tx: mpsc::Sender<String>,
    /// Calls the commands of the cell made (see [`Client::nested`]).
    calls: tokio::sync::Mutex<mpsc::Receiver<Nested>>,
    /// `None` once the executor stream ended or broke; later calls fail at once.
    pending: Pending,
    next: AtomicU64,
    broken: Arc<AtomicBool>,
    exits: Arc<watch::Sender<u64>>,
    pub(crate) grace: Duration,
}

/// Cleans up after a `run` that ends early, including by being dropped: the pending entry goes
/// (or turns into a tombstone for the reply still coming) and the executor is told to cancel.
struct CallGuard<'a> {
    client: &'a Client,
    id: u64,
    sent: bool,
    done: bool,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut g = self
            .client
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(m) = g.as_mut() else { return };
        if !self.sent {
            m.remove(&self.id);
        } else if let Some(slot) = m.get_mut(&self.id) {
            *slot = None;
            self.client.cancel(self.id);
        }
    }
}

impl Client {
    pub fn new<R, W>(from: R, to: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<String>(64);
        let broken = Arc::new(AtomicBool::new(false));
        let b = Arc::clone(&broken);
        tokio::spawn(async move {
            let mut w = to;
            while let Some(line) = rx.recv().await {
                if w.write_all(line.as_bytes()).await.is_err()
                    || w.write_all(b"\n").await.is_err()
                    || w.flush().await.is_err()
                {
                    b.store(true, Ordering::Relaxed);
                    break;
                }
            }
        });
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (p, b) = (Arc::clone(&pending), Arc::clone(&broken));
        let exits = Arc::new(watch::Sender::new(0u64));
        let ex = Arc::clone(&exits);
        let (ctx, calls) = mpsc::channel::<Nested>(NESTED_QUEUE);
        let atx = tx.clone();
        tokio::spawn(async move {
            let mut r = BufReader::new(from);
            while let Ok(Some(line)) = read_line(&mut r, MAX_LINE).await {
                if line == JOB_EXIT {
                    ex.send_modify(|n| *n += 1);
                    continue;
                }
                let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
                    break;
                };
                if v.get("call").is_some() {
                    // Anything but a well-formed call is a lying executor.
                    let Some(c) = parse_call_val(&mut v, line.len()) else {
                        break;
                    };
                    let k = c.0;
                    if ctx.try_send(c).is_err() {
                        let e = "error: too many tool calls waiting for the session";
                        atx.try_send(answer_line(k, e, true)).ok();
                    }
                    continue;
                }
                let Some((id, o)) = parse_reply_val(&mut v) else {
                    break;
                };
                let waiter = p
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_mut()
                    .and_then(|m| m.remove(&id));
                match waiter {
                    Some(Some(w)) => {
                        w.send(o).ok();
                    }
                    // The caller gave up on this call: drop its late reply.
                    Some(None) => {}
                    // A reply nobody waits for is a protocol violation: stop trusting the stream.
                    None => break,
                }
            }
            // The stream ended or broke: dropping the senders wakes every waiter with
            // "executor stopped", and the host should kill the executor.
            b.store(true, Ordering::Relaxed);
            p.lock().unwrap_or_else(PoisonError::into_inner).take();
        });
        Self {
            tx,
            calls: tokio::sync::Mutex::new(calls),
            pending,
            next: AtomicU64::new(1),
            broken,
            exits,
            grace: CANCEL_GRACE,
        }
    }

    /// Changes each time the executor reports that a background job ended. Model-controlled
    /// like every line: a reason to check, never a fact.
    pub fn job_exits(&self) -> watch::Receiver<u64> {
        self.exits.subscribe()
    }

    /// The next call a command of the cell made with `tool`. Everything in it is model-controlled
    /// (the name is at most 64 bytes, the arguments an object). Pending for good once the stream is
    /// gone; dropping the future loses nothing.
    pub async fn nested(&self) -> (u64, String, Value) {
        let next = self.calls.lock().await.recv().await;
        match next {
            Some(c) => c,
            None => std::future::pending().await,
        }
    }

    /// Answers call `k` (a late answer for a command that hung up is ignored by the executor).
    /// Best effort like [`Client::cancel`]: a command waits at most for its own timeout.
    pub fn answer(&self, k: u64, model: &str, error: bool) {
        self.tx.try_send(answer_line(k, model, error)).ok();
    }

    /// True once the executor violated the protocol, stopped answering a cancel, or its stream
    /// ended. The host should kill the executor and build a new cell.
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    /// Best-effort cancel; a full queue means the writer is stuck, which the grace timeout catches.
    fn cancel(&self, id: u64) {
        self.tx
            .try_send(json!({"id": id, "cancel": true}).to_string())
            .ok();
    }

    /// Runs one tool in the cell. Cancelling asks the executor to stop and still waits for its
    /// reply (the output written before the kill), at most the grace period; then the call fails
    /// and the client is broken. Dropping the future cancels the call in the executor.
    pub async fn run(&self, tool: &str, args: Value, mut cancel: watch::Receiver<bool>) -> Output {
        let stopped = || Output::text("error: the cell executor stopped");
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (otx, mut orx) = oneshot::channel();
        match self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            Some(m) => m.insert(id, Some(otx)),
            None => return stopped(),
        };
        let mut guard = CallGuard {
            client: self,
            id,
            sent: false,
            done: false,
        };
        let req = json!({"id": id, "tool": tool, "args": args}).to_string();
        if req.len() > MAX_LINE {
            return Output::text("error: request too large");
        }
        let send = self.tx.send(req);
        tokio::pin!(send);
        let grace = sleep(Duration::from_secs(365 * 24 * 3600));
        tokio::pin!(grace);
        let mut asked = false;
        loop {
            tokio::select! {
                r = &mut orx => {
                    guard.done = true;
                    return r.unwrap_or_else(|_| stopped());
                }
                s = &mut send, if !guard.sent => {
                    if s.is_err() {
                        return Output::text("error: executor stopped");
                    }
                    guard.sent = true;
                }
                () = &mut grace => {
                    self.broken.store(true, Ordering::Relaxed);
                    return Output::text(
                        "error: the executor did not answer the cancel in time; it is broken",
                    );
                }
                c = cancel.changed(), if !asked => match c {
                    // The canceller went away: no cancel can come any more.
                    Err(_) => asked = true,
                    Ok(()) if *cancel.borrow() => {
                        asked = true;
                        if !guard.sent {
                            return Output::text("error: cancelled before it started");
                        }
                        self.cancel(id);
                        grace.as_mut().reset(Instant::now() + self.grace);
                    }
                    Ok(()) => {}
                }
            }
        }
    }
}

fn answer_line(k: u64, model: &str, error: bool) -> String {
    json!({"answer": k, "model": model, "error": error}).to_string()
}

/// `None` when malformed or too big.
fn parse_call_val(v: &mut Value, line_len: usize) -> Option<Nested> {
    let k = v.get("call")?.as_u64()?;
    let tool = v
        .get("tool")?
        .as_str()
        .filter(|t| t.len() <= 64)?
        .to_owned();
    let args = v.get_mut("args").filter(|a| a.is_object())?.take();
    // The executor caps a request at `nested::MAX`; the rest of the line is its framing.
    (line_len <= nested::MAX + 1024).then_some((k, tool, args))
}

pub(crate) fn parse_reply_val(v: &mut Value) -> Option<(u64, Output)> {
    let id = v.get("id")?.as_u64()?;
    let Value::String(model) = v.get_mut("model")?.take() else {
        return None;
    };
    let display = match v.get_mut("display") {
        None => None,
        Some(d) => match d.take() {
            Value::Null => None,
            Value::String(s) => Some(s),
            _ => return None,
        },
    };
    let exit = match v.get("exit") {
        None | Some(Value::Null) => None,
        Some(e) => Some(i32::try_from(e.as_i64()?).ok()?),
    };
    let mut attachments = Vec::new();
    for f in v
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (m, d) = (f.get(0)?.as_str()?, f.get(1)?.as_str()?);
        attachments.push((m.to_owned(), crate::b64::decode(d)?));
    }
    Some((
        id,
        Output {
            model,
            display,
            exit,
            attachments,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::tools;
    use std::time::{Duration, Instant};

    fn parse_call(line: &str) -> Option<Result<Nested, ()>> {
        let mut v: Value = serde_json::from_str(line).ok()?;
        v.get("call")?;
        Some(parse_call_val(&mut v, line.len()).ok_or(()))
    }

    fn parse_reply(line: &str) -> Option<(u64, Output)> {
        let mut v: Value = serde_json::from_str(line).ok()?;
        parse_reply_val(&mut v)
    }

    /// A client wired to a real executor over in-memory pipes.
    fn pair(t: Tools) -> Client {
        let (host_end, cell_end) = tokio::io::duplex(1 << 16);
        let (cr, cw) = tokio::io::split(cell_end);
        tokio::spawn(serve(cr, cw, t));
        let (hr, hw) = tokio::io::split(host_end);
        Client::new(hr, hw)
    }

    /// A canceller that is dropped at once: the call must still run to the end.
    fn never() -> watch::Receiver<bool> {
        watch::channel(false).1
    }

    #[tokio::test]
    async fn a_background_job_ending_reaches_the_client_as_an_event() {
        let (_d, t) = tools();
        let c = pair(t);
        let mut ex = c.job_exits();
        let o = c
            .run(
                "bash",
                json!({"command": "echo hi", "background": true}),
                never(),
            )
            .await;
        assert!(!o.model.starts_with("error"), "{}", o.model);
        let got = tokio::time::timeout(Duration::from_secs(30), ex.changed()).await;
        assert!(matches!(got, Ok(Ok(()))), "no job_exit event");
        // The event did not break the stream: calls still work.
        let o = c.run("read", json!({"path": "nope"}), never()).await;
        assert!(
            o.model.starts_with("error") && !c.is_broken(),
            "{}",
            o.model
        );
    }

    #[tokio::test]
    async fn tools_run_through_the_executor_concurrently() {
        let (_d, t) = tools();
        let c = Arc::new(pair(t));
        let w = c
            .run("write", json!({"path": "a.txt", "content": "hi"}), never())
            .await;
        assert!(!w.model.starts_with("error"), "{}", w.model);
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let c = Arc::clone(&c);
                tokio::spawn(async move { c.run("read", json!({"path": "a.txt"}), never()).await })
            })
            .collect();
        for h in calls {
            assert_eq!(h.await.expect("join").model, "hi");
        }
        let e = c.run("nope", json!({}), never()).await;
        assert!(e.model.contains("unknown tool"), "{}", e.model);
    }

    #[tokio::test]
    async fn cancel_reaches_the_executor_and_the_reply_still_arrives() {
        let (_d, t) = tools();
        let c = pair(t);
        let (tx, rx) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            tx.send(true).ok();
        });
        let start = Instant::now();
        let o = c.run("bash", json!({"command": "sleep 30"}), rx).await;
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{:?}",
            start.elapsed()
        );
        assert!(o.model.contains("cancelled"), "{}", o.model);
        assert!(!c.is_broken());
    }

    #[tokio::test]
    async fn a_lying_executor_is_cut_off() {
        // The "executor" answers an id nobody asked for: the client stops trusting it.
        let (host_end, cell_end) = tokio::io::duplex(1 << 12);
        let (mut cr, mut cw) = tokio::io::split(cell_end);
        tokio::spawn(async move {
            let mut r = BufReader::new(&mut cr);
            read_line(&mut r, MAX_LINE).await.ok();
            cw.write_all(b"{\"id\":999,\"model\":\"forged\"}\n")
                .await
                .ok();
        });
        let (hr, hw) = tokio::io::split(host_end);
        let c = Client::new(hr, hw);
        let o = c.run("read", json!({"path": "x"}), never()).await;
        assert_eq!(o.model, "error: the cell executor stopped");
        let o = c.run("read", json!({"path": "x"}), never()).await;
        assert_eq!(o.model, "error: the cell executor stopped");
        assert!(c.is_broken());
    }

    /// M7: an executor that swallows the cancel cannot hang the call: it fails and the client is broken.
    #[tokio::test]
    async fn a_silent_executor_cannot_hang_a_cancelled_call() {
        let (host_end, cell_end) = tokio::io::duplex(1 << 12);
        let (mut cr, _cw) = tokio::io::split(cell_end);
        tokio::spawn(async move {
            // Reads everything, answers nothing.
            let mut r = BufReader::new(&mut cr);
            while let Ok(Some(_)) = read_line(&mut r, MAX_LINE).await {}
        });
        let (hr, hw) = tokio::io::split(host_end);
        let mut c = Client::new(hr, hw);
        c.grace = Duration::from_millis(200);
        let (tx, rx) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.send(true).ok();
        });
        let o = c.run("read", json!({"path": "x"}), rx).await;
        assert!(o.model.contains("did not answer the cancel"), "{}", o.model);
        assert!(c.is_broken());
    }

    /// M8: a dropped `run` future cancels the call in the executor, leaves no waiter behind, and
    /// its late reply is not a protocol violation.
    #[tokio::test]
    async fn dropping_a_call_cancels_it_and_keeps_the_client_healthy() {
        let (d, t) = tools();
        let c = pair(t);
        let r = tokio::time::timeout(
            Duration::from_millis(500),
            c.run("bash", json!({"command": "sleep 30"}), never()),
        )
        .await;
        assert!(r.is_err(), "the call should still be running");
        // The executor cancelled it (the command is killed) and its reply was dropped quietly.
        std::fs::write(d.path().join("a.txt"), "ok").expect("w");
        let o = c.run("read", json!({"path": "a.txt"}), never()).await;
        assert_eq!(o.model, "ok");
        let waiting = || {
            c.pending
                .lock()
                .expect("lock")
                .as_ref()
                .map_or(0, HashMap::len)
        };
        let t0 = Instant::now();
        while waiting() > 0 && t0.elapsed() < Duration::from_secs(30) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            waiting(),
            0,
            "the tombstone must go once the late reply arrives"
        );
        assert!(!c.is_broken());
    }

    /// L7: a duplicate id in flight and too many calls are answered with errors, not run.
    #[tokio::test]
    async fn serve_rejects_duplicate_ids_and_bounds_in_flight_calls() {
        let (_d, t) = tools();
        let (host_end, cell_end) = tokio::io::duplex(1 << 16);
        let (cr, cw) = tokio::io::split(cell_end);
        let server = tokio::spawn(serve_with(cr, cw, t, 2, None));
        let (hr, mut hw) = tokio::io::split(host_end);
        let sleep = |id: u64| {
            format!(
                "{}\n",
                json!({"id": id, "tool": "bash", "args": {"command": "sleep 2"}})
            )
        };
        for id in [1, 1, 2, 3] {
            hw.write_all(sleep(id).as_bytes()).await.expect("w");
        }
        hw.shutdown().await.expect("shutdown");
        let mut r = BufReader::new(hr);
        let mut errs = Vec::new();
        let mut ok = 0;
        while let Some(l) = read_line(&mut r, MAX_LINE).await.expect("line") {
            let (id, o) = parse_reply(&l).expect("reply");
            if o.model.starts_with("error:") {
                errs.push((id, o.model));
            } else {
                ok += 1;
            }
        }
        server.await.expect("join").expect("serve");
        assert_eq!(ok, 2, "{errs:?}");
        assert!(errs.iter().any(|e| e.1.contains("duplicate")), "{errs:?}");
        assert!(
            errs.iter().any(|e| e.1.contains("too many calls")),
            "{errs:?}"
        );
    }

    #[tokio::test]
    async fn over_long_lines_end_the_stream() {
        let big = format!("{}\n", "x".repeat(64));
        let mut r = BufReader::new(big.as_bytes());
        assert!(read_line(&mut r, 16).await.is_err());
        let mut r = BufReader::new(&b"ok\n"[..]);
        assert_eq!(
            read_line(&mut r, 16).await.expect("ok").as_deref(),
            Some("ok")
        );
        assert_eq!(read_line(&mut r, 16).await.expect("eof"), None);
    }

    /// A command's `tool` call goes executor -> host -> executor -> command, over real loopback,
    /// and only while a foreground command runs.
    #[tokio::test]
    async fn a_command_calls_a_tool_and_the_host_answers() {
        let (_d, t) = tools();
        let bound = Bound::bind().expect("bind");
        let (_, env) = bound.env().expect("env");
        let (host_end, cell_end) = tokio::io::duplex(1 << 16);
        let (cr, cw) = tokio::io::split(cell_end);
        tokio::spawn(serve_with(cr, cw, t, 4, Some(bound)));
        let (hr, mut hw) = tokio::io::split(host_end);
        // The command is not running yet: the executor refuses and forwards nothing.
        let call = |env: String| {
            tokio::task::spawn_blocking(move || {
                let args = ["web_fetch".to_owned(), "url=a".to_owned()];
                nested::run(&args, Some(&env), &mut std::io::empty())
            })
        };
        let early = call(env.clone()).await.expect("join");
        assert!(
            early.1.contains("only inside a running foreground"),
            "{early:?}"
        );
        let sleep = json!({"id": 1, "tool": "bash", "args": {"command": "sleep 3"}});
        hw.write_all(format!("{sleep}\n").as_bytes())
            .await
            .expect("w");
        // The command is registered a moment after its request: retry until it counts.
        let caller = tokio::spawn(async move {
            loop {
                let got = call(env.clone()).await.expect("join");
                if !got.1.contains("only inside a running foreground") {
                    return got;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        let mut r = BufReader::new(hr);
        let line = tokio::time::timeout(Duration::from_secs(30), read_line(&mut r, MAX_LINE))
            .await
            .expect("a call line in time")
            .expect("line")
            .expect("not eof");
        let v: Value = serde_json::from_str(&line).expect("json");
        assert_eq!(v["tool"], "web_fetch");
        assert_eq!(v["args"], json!({"url": "a"}));
        // An answer for a call nobody waits for is ignored; the right one reaches the command.
        let forged = answer_line(9999, "x", false);
        let real = answer_line(v["call"].as_u64().expect("k"), "page", false);
        hw.write_all(format!("{forged}\n{real}\n").as_bytes())
            .await
            .expect("w");
        assert_eq!(caller.await.expect("join"), (0, "page".to_owned()));
    }

    /// The client takes a call line into a bounded queue, answers the overflow itself, and
    /// treats a malformed one as a lying executor.
    #[tokio::test]
    async fn host_side_calls_are_bounded_and_validated() {
        let (host_end, cell_end) = tokio::io::duplex(1 << 16);
        let (cr, mut cw) = tokio::io::split(cell_end);
        let (hr, hw) = tokio::io::split(host_end);
        let c = Client::new(hr, hw);
        let total = NESTED_QUEUE + 2;
        for k in 1..=total {
            let line = json!({"call": k, "tool": "t", "args": {}});
            cw.write_all(format!("{line}\n").as_bytes())
                .await
                .expect("w");
        }
        let mut r = BufReader::new(cr);
        for _ in 0..2 {
            let l = read_line(&mut r, MAX_LINE)
                .await
                .expect("line")
                .expect("answer");
            let v: Value = serde_json::from_str(&l).expect("json");
            assert!(
                v["answer"].as_u64().expect("k") > NESTED_QUEUE as u64,
                "{l}"
            );
            assert_eq!(v["error"], true, "{l}");
        }
        assert_eq!(c.nested().await, (1, "t".to_owned(), json!({})));
        assert!(!c.is_broken());
        for bad in [
            r#"{"call":"x","tool":"t","args":{}}"#,
            r#"{"call":1,"tool":"t","args":[]}"#,
        ] {
            let (host_end, cell_end) = tokio::io::duplex(1 << 12);
            let (_cr, mut cw) = tokio::io::split(cell_end);
            let (hr, hw) = tokio::io::split(host_end);
            let c = Client::new(hr, hw);
            cw.write_all(format!("{bad}\n").as_bytes())
                .await
                .expect("w");
            let o = c.run("read", json!({}), never()).await;
            assert_eq!(o.model, "error: the cell executor stopped", "{bad}");
            assert!(c.is_broken(), "{bad}");
        }
        let long = json!({"call": 1, "tool": "t".repeat(65), "args": {}}).to_string();
        assert_eq!(parse_call(&long), Some(Err(())));
        assert!(parse_call(r#"{"id":1,"model":"a \"call\" b"}"#).is_none());
    }

    #[test]
    fn replies_are_validated() {
        assert!(parse_reply(r#"{"id":1,"model":"m","display":null,"exit":0}"#).is_some());
        assert!(parse_reply(r#"{"id":1,"model":3}"#).is_none());
        assert!(parse_reply(r#"{"id":1,"model":"m","exit":99999999999}"#).is_none());
        assert!(parse_reply(r#"{"model":"m"}"#).is_none());
    }
}
