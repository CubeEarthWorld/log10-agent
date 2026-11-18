//! `tool NAME [ARGS]`: how a command the model runs calls the session's other tools. The command
//! talks to a loopback listener in the executor ([`Bound`]); the executor forwards each request to
//! the Host over its own stdout (design §3.4, [`crate::exec`]), and the Host gates and runs it
//! like a call the model made itself.
//!
//! Command to executor, one line each way: `{"token":T,"tool":NAME,"args":{...}}` then
//! `{"model":"...","error":bool}`. [`client_main`] is the command; it needs only `std`.

use crate::Tools;
use crate::exec::read_line;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};

/// The variable that tells a command where the executor listens: `127.0.0.1:PORT TOKEN`.
pub const ENV: &str = "LOG10_TOOL";

/// Most bytes of a request's arguments and of a result that cross this path.
pub const MAX: usize = 1 << 20;

/// Calls from commands the executor forwards at once; more are answered with an error.
const MAX_INFLIGHT: usize = 8;

const USAGE: &str = "usage: tool NAME [key=value | key:=json | '{json object}' | -]";

/// Calls forwarded to the Host and not yet answered.
pub(crate) type Answers = Arc<Mutex<HashMap<u64, oneshot::Sender<(String, bool)>>>>;

/// Counts the foreground commands running; [`Tools`] holds the counter, a call holds this.
pub(crate) struct Running<'a>(&'a AtomicUsize);

impl<'a> Running<'a> {
    pub(crate) fn enter(n: &'a AtomicUsize) -> Self {
        n.fetch_add(1, Ordering::Relaxed);
        Self(n)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The executor's listener and the token a caller must send.
pub(crate) struct Bound {
    listener: TcpListener,
    token: String,
}

struct Shared {
    tools: Tools,
    token: String,
    out: mpsc::Sender<String>,
    answers: Answers,
    slots: Semaphore,
    next: AtomicU64,
}

impl Bound {
    /// A loopback listener and a random 128-bit token; `None` when either is unavailable, and
    /// the executor then runs without the feature. Must run inside the tokio runtime.
    pub(crate) fn bind() -> Option<Self> {
        let l = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
        l.set_nonblocking(true).ok()?;
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).ok()?;
        Some(Self {
            listener: TcpListener::from_std(l).ok()?,
            token: b.iter().map(|x| format!("{x:02x}")).collect(),
        })
    }

    /// The [`ENV`] variable for the commands the executor starts.
    pub(crate) fn env(&self) -> Option<(String, String)> {
        let port = self.listener.local_addr().ok()?.port();
        Some((ENV.to_owned(), format!("127.0.0.1:{port} {}", self.token)))
    }

    /// Accepts connections until aborted (which also ends the ones still waiting).
    pub(crate) fn serve(
        self,
        tools: Tools,
        out: mpsc::Sender<String>,
        answers: Answers,
    ) -> JoinHandle<()> {
        let sh = Arc::new(Shared {
            tools,
            token: self.token,
            out,
            answers,
            slots: Semaphore::new(MAX_INFLIGHT),
            next: AtomicU64::new(1),
        });
        tokio::spawn(async move {
            let mut conns = JoinSet::new();
            while let Ok((s, _)) = self.listener.accept().await {
                while conns.try_join_next().is_some() {}
                conns.spawn(connection(s, Arc::clone(&sh)));
            }
        })
    }
}

async fn connection(s: tokio::net::TcpStream, sh: Arc<Shared>) {
    let (r, mut w) = s.into_split();
    let mut r = BufReader::new(r);
    let Ok(Some(line)) = read_line(&mut r, MAX).await else {
        return;
    };
    let v = serde_json::from_str::<Value>(&line).unwrap_or_default();
    if v.get("token").and_then(Value::as_str) != Some(sh.token.as_str()) {
        return;
    }
    let Some((model, error)) = ask(&sh, &v, &mut r).await else {
        return;
    };
    let reply = json!({"model": model, "error": error}).to_string() + "\n";
    w.write_all(reply.as_bytes()).await.ok();
}

/// Forwards one request and waits for the Host's answer; `None` when the caller hung up first.
async fn ask<R: AsyncBufRead + Unpin>(sh: &Shared, v: &Value, r: &mut R) -> Option<(String, bool)> {
    let err = |m: &str| Some((format!("error: {m}"), true));
    let tool = v.get("tool").and_then(Value::as_str);
    let args = v.get("args").filter(|a| a.is_object());
    let (Some(tool), Some(args)) = (tool.filter(|t| t.len() <= 64), args) else {
        return err("bad request");
    };
    if !sh.tools.in_foreground() {
        return err("tool works only inside a running foreground command");
    }
    let Ok(_slot) = sh.slots.try_acquire() else {
        return err("too many tool calls at once (max 8)");
    };
    let k = sh.next.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    sh.answers
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(k, tx);
    let line = json!({"call": k, "tool": tool, "args": args}).to_string();
    let sent = sh.out.send(line).await.is_ok();
    let got = if sent {
        // Nothing more is expected from the caller: any read result means it hung up.
        tokio::select! {
            a = rx => a.ok(),
            _ = r.fill_buf() => None,
        }
    } else {
        Some(("error: the session is gone".to_owned(), true))
    };
    // A late answer for a forgotten call finds no entry and is dropped.
    sh.answers
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&k);
    got
}

/// The `tool` command. `args` are what follows its name; the result is the exit code.
pub fn client_main(args: &[String]) -> i32 {
    let env = std::env::var(ENV).ok();
    let (code, text) = run(args, env.as_deref(), &mut std::io::stdin());
    // Not `print!`: a closed pipe (`| head -1`) must end quietly, not panic.
    let text = if text.ends_with('\n') || text.is_empty() {
        text
    } else {
        text + "\n"
    };
    if code == 0 {
        std::io::stdout().write_all(text.as_bytes()).ok();
    } else {
        std::io::stderr().write_all(text.as_bytes()).ok();
    }
    code
}

/// [`client_main`] with its inputs given: (exit code, text for stdout when 0, else stderr).
pub(crate) fn run(args: &[String], env: Option<&str>, stdin: &mut dyn Read) -> (i32, String) {
    let Some((name, rest)) = args.split_first() else {
        return (2, USAGE.to_owned());
    };
    if name == "--help" || name == "-h" {
        return (2, USAGE.to_owned());
    }
    let Some((addr, token)) = env.and_then(|e| e.split_once(' ')) else {
        return (
            2,
            "tool: not available here (no session is listening)".to_owned(),
        );
    };
    let args = match parse_args(rest, stdin) {
        Ok(a) => a,
        Err(e) => return (2, format!("tool: {e}")),
    };
    match exchange(addr, &json!({"token": token, "tool": name, "args": args})) {
        Ok((model, false)) => (0, model),
        Ok((model, true)) => (1, model),
        Err(e) => (1, format!("tool: {e}")),
    }
}

fn exchange(addr: &str, req: &Value) -> Result<(String, bool), String> {
    // Only the executor's own loopback listener: the token goes nowhere else.
    let addr = addr
        .parse::<SocketAddr>()
        .ok()
        .filter(|a| a.ip().is_loopback())
        .ok_or("bad address in LOG10_TOOL")?;
    let mut s = TcpStream::connect(addr).map_err(|e| format!("cannot reach the session: {e}"))?;
    s.write_all(format!("{req}\n").as_bytes())
        .map_err(|e| format!("cannot reach the session: {e}"))?;
    let mut line = String::new();
    // Answers are bounded by the Host at `MAX`; the limit leaves room for the JSON escapes.
    std::io::BufReader::new(s.take(8 * MAX as u64))
        .read_line(&mut line)
        .map_err(|e| format!("no answer: {e}"))?;
    let v: Value = serde_json::from_str(&line).map_err(|_| "no answer from the session")?;
    let model = v.get("model").and_then(Value::as_str);
    let error = v.get("error").and_then(Value::as_bool);
    match (model, error) {
        (Some(m), Some(e)) => Ok((m.to_owned(), e)),
        _ => Err("no answer from the session".to_owned()),
    }
}

/// `{"k":"v"}` as one argument, `k=v` (string), `k:=json` (raw JSON), `-` (an object on stdin).
fn parse_args(args: &[String], stdin: &mut dyn Read) -> Result<Value, String> {
    let object = |text: &str| match serde_json::from_str::<Value>(text) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(_) => Err("the arguments must be one JSON object".to_owned()),
        Err(e) => Err(format!("the arguments are not JSON: {e}")),
    };
    match args {
        [] => Ok(json!({})),
        [one] if one == "-" => {
            let mut text = String::new();
            stdin
                .take(MAX as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|e| format!("cannot read stdin: {e}"))?;
            if text.len() > MAX {
                return Err("stdin is over 1 MiB".to_owned());
            }
            object(&text)
        }
        [one] if one.starts_with('{') => object(one),
        _ => {
            let mut m = Map::new();
            for a in args {
                let (k, v) = a
                    .split_once('=')
                    .filter(|(k, _)| !k.is_empty() && *k != ":")
                    .ok_or_else(|| format!("`{a}` is not key=value or key:=json"))?;
                match k.strip_suffix(':') {
                    Some(raw) => {
                        let v = serde_json::from_str(v)
                            .map_err(|e| format!("the value of `{raw}` is not JSON: {e}"))?;
                        m.insert(raw.to_owned(), v);
                    }
                    None => {
                        m.insert(k.to_owned(), Value::String(v.to_owned()));
                    }
                }
            }
            Ok(Value::Object(m))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::tools;

    fn s(a: &[&str]) -> Vec<String> {
        a.iter().map(|x| (*x).to_owned()).collect()
    }

    fn parsed(a: &[&str], stdin: &str) -> Result<Value, String> {
        parse_args(&s(a), &mut stdin.as_bytes())
    }

    #[test]
    fn arguments_are_pairs_json_or_stdin() {
        assert_eq!(parsed(&[], ""), Ok(json!({})));
        assert_eq!(
            parsed(&["url=https://a/?x=1", "n:=3", "o:={\"a\":[1]}", "s="], ""),
            Ok(json!({"url": "https://a/?x=1", "n": 3, "o": {"a": [1]}, "s": ""}))
        );
        assert_eq!(parsed(&[r#"{"a":1}"#], ""), Ok(json!({"a": 1})));
        assert_eq!(parsed(&["-"], r#"{"b":"x"}"#), Ok(json!({"b": "x"})));
        for bad in [
            &["x"][..],
            &["=v"],
            &["k:=nope"],
            &["-"],
            &["{1}"],
            &["[1]"],
        ] {
            assert!(parsed(bad, "[]").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_command_explains_itself_without_a_session() {
        let go = |a: &[&str], env| run(&s(a), env, &mut std::io::empty());
        assert_eq!(go(&[], None).0, 2);
        assert_eq!(go(&["--help"], Some("127.0.0.1:1 t")).0, 2);
        let (code, text) = go(&["web_fetch"], None);
        assert_eq!(code, 2);
        assert!(text.contains("not available here"), "{text}");
        // The token never goes to a non-loopback address.
        let (code, text) = go(&["x"], Some("10.0.0.1:1 t"));
        assert_eq!(code, 1);
        assert!(text.contains("bad address"), "{text}");
    }

    /// The command, the executor's listener and a fake Host, over real loopback.
    #[tokio::test]
    async fn a_command_reaches_the_host_and_gets_its_answer() {
        let (_d, t) = tools();
        let bound = Bound::bind().expect("bind");
        let (_, env) = bound.env().expect("env");
        let (tx, mut host_in) = mpsc::channel::<String>(8);
        let answers: Answers = Arc::default();
        let task = bound.serve(t.clone(), tx, Arc::clone(&answers));
        let call = |env: String, extra: &'static str| {
            tokio::task::spawn_blocking(move || {
                run(&s(&["web_fetch", extra]), Some(&env), &mut std::io::empty())
            })
        };
        // No foreground command is running.
        let (code, text) = call(env.clone(), "url=a").await.expect("join");
        assert_eq!(
            (code, text.as_str()),
            (
                1,
                "error: tool works only inside a running foreground command"
            )
        );
        // A wrong token is closed without an answer.
        let bad = env
            .rsplit_once(' ')
            .map(|(a, _)| format!("{a} nope"))
            .expect("env");
        let (code, text) = call(bad, "url=a").await.expect("join");
        assert_eq!(code, 1, "{text}");
        assert!(text.contains("no answer"), "{text}");
        // Inside a foreground command the request reaches the Host, and its answer returns.
        let _fg = Running::enter(&t.procs.foreground);
        let h = call(env, "url=a");
        let line = host_in.recv().await.expect("forwarded");
        let v: Value = serde_json::from_str(&line).expect("json");
        assert_eq!(
            (v["tool"].as_str(), v["args"].clone()),
            (Some("web_fetch"), json!({"url": "a"}))
        );
        let k = v["call"].as_u64().expect("k");
        let waiter = answers.lock().expect("lock").remove(&k).expect("waiting");
        waiter.send(("page".to_owned(), false)).ok();
        assert_eq!(h.await.expect("join"), (0, "page".to_owned()));
        task.abort();
    }
}
