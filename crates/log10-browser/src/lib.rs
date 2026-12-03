//! `browser` (design §3.12): one tool, `browser {do: open|read|click|type|key|scroll|shot|back|tabs}`,
//! and the engine port that engines plug into. An engine is a process-type extension: its own
//! executable, started by a [`Launch`] (the CDP one: [`cell::CdpLaunch`], in a cell of its own),
//! speaking JSONL on its stdio. The core and the `log10` executable know no engine.
//!
//! The port, one JSON object per line:
//!
//! - engine → tool, once at start: `{"ready": true, "browser": "..."}`.
//! - tool → engine: the call's arguments plus `"id"`.
//! - engine → tool while a call runs: `{"ask": q, "id": .., "target": "web:<origin>",
//!   "class": "read"|"commit", "why": "navigation"|"submit"|"download", "url": ..}`; the tool
//!   puts it through the Host's gate and answers `{"answer": q, "allow": bool, "why": ..}`.
//! - engine → tool, the end of a call: `{"id": .., "ok": bool, "text": .., "origin": ..,
//!   "image": <base64 png>|null}`.
//!
//! The target is the page's origin (`web:<origin>`). Opening a URL is its origin's Read
//! (declared, so the Host gates it before the call); a click, typing or a key is a Read of the
//! current page's origin, asked when the call runs (the origin is the session's engine state);
//! what the page does by itself (another origin's document, a form post, a download) the engine
//! asks while the call runs and refuses otherwise. Every result is `external`.

#![forbid(unsafe_code)]

#[cfg(windows)]
pub mod cell;

use futures_util::future::LocalBoxFuture;
use log10_host::tool::{Cx, Extension, Output, Tool};
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;
use log10_proto::{
    Callers, Class, EXTERNAL, Entry, Exposure, Json, Labels, SessionId, Target, ToolSpec, Touch,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};

pub const TOOL: &str = "browser";
/// The unit's manifest (extensions.md §4.1, §6.5).
const MANIFEST: &str = include_str!("../../../extensions/browser/extension.toml");
/// The setting that names the browser the CDP engine drives.
pub const SETTING: &str = "browser";
const DOES: [&str; 9] = [
    "open", "read", "click", "type", "key", "scroll", "shot", "back", "tabs",
];
/// An engine that says nothing for this long is taken as stuck (its own command limit is 30 s;
/// the time a person takes to answer an ask is not counted).
const SILENCE: Duration = Duration::from_secs(90);

/// An engine process: its JSONL pipes and what ends it when dropped.
pub struct Pipes {
    pub read: Box<dyn AsyncRead + Unpin>,
    pub write: Box<dyn AsyncWrite + Unpin>,
    pub guard: Box<dyn std::any::Any>,
}

/// Starts an engine for a session (one per session, so sessions share no cookies).
pub trait Launch {
    fn start(&self, session: &SessionId) -> std::io::Result<Pipes>;
    /// The browsers it can drive that are installed here: the setting's choices.
    fn browsers(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The Host's gate for a touch a call finds only while it runs (`Host::authorize_touch`).
pub trait Gate {
    fn ask<'a>(
        &'a self,
        session: &'a SessionId,
        tool: &'a str,
        touch: &'a Touch,
        args: &'a Value,
    ) -> LocalBoxFuture<'a, Result<Grant, String>>;
}

/// [`Gate`] on a Host.
pub struct HostGate<S: log10_host::store::Store, M: log10_host::model::Model>(
    pub std::rc::Weak<log10_host::host::Host<S, M>>,
);

impl<S: log10_host::store::Store, M: log10_host::model::Model> Gate for HostGate<S, M> {
    fn ask<'a>(
        &'a self,
        session: &'a SessionId,
        tool: &'a str,
        touch: &'a Touch,
        args: &'a Value,
    ) -> LocalBoxFuture<'a, Result<Grant, String>> {
        Box::pin(async move {
            let h = self.0.upgrade().ok_or("the Host is gone")?;
            h.authorize_touch(session, tool, touch, args).await
        })
    }
}

struct Conn {
    lines: Lines<BufReader<Box<dyn AsyncRead + Unpin>>>,
    write: Box<dyn AsyncWrite + Unpin>,
    next: u64,
    _guard: Box<dyn std::any::Any>,
}

struct Engine {
    conn: tokio::sync::Mutex<Conn>,
    origin: RefCell<Option<String>>,
}

pub struct BrowserTool {
    spec: ToolSpec,
    launch: Rc<dyn Launch>,
    gate: RefCell<Option<Rc<dyn Gate>>>,
    engines: RefCell<HashMap<SessionId, Rc<Engine>>>,
}

pub struct Browser {
    tool: Rc<BrowserTool>,
}

/// The extension; [`Browser::bind`] gives it the Host's gate once the Host exists.
pub fn extension(launch: Rc<dyn Launch>) -> Rc<Browser> {
    let schema = json!({
        "type": "object",
        "properties": {
            "do": {"enum": DOES},
            "url": {"type": "string", "description": "open: an http or https URL"},
            "ref": {"type": "integer", "description": "click, type: an element's [n] from read"},
            "text": {"type": "string", "description": "type: the text"},
            "key": {"type": "string", "description": "key: Enter, Tab, Escape, ArrowDown, Ctrl+a…"},
            "dy": {"type": "integer", "description": "scroll: pixels down (negative: up)"},
            "tab": {"type": "integer", "description": "tabs: switch to this tab"}
        },
        "required": ["do"]
    });
    Rc::new(Browser {
        tool: Rc::new(BrowserTool {
            spec: ToolSpec {
                name: TOOL.into(),
                summary: "Use a web browser: open a page, read it as text with element refs, click, type, key, scroll, shot (screenshot), back, tabs".into(),
                schema: Json(schema.to_string()),
                callers: Callers::Both,
                retryable: false,
                paths: Vec::new(),
            },
            launch,
            gate: RefCell::new(None),
            engines: RefCell::new(HashMap::new()),
        }),
    })
}

impl Browser {
    pub fn bind(&self, gate: Rc<dyn Gate>) {
        *self.tool.gate.borrow_mut() = Some(gate);
    }
}

impl Extension for Browser {
    fn id(&self) -> &str {
        TOOL
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        vec![Rc::clone(&self.tool) as Rc<dyn Tool>]
    }

    /// The manifest, its browser choices narrowed to the installed ones (none: no setting).
    fn units(&self) -> Vec<log10_host::ext::Manifest> {
        let Ok(mut m) = log10_host::ext::Manifest::parse(MANIFEST) else {
            return vec![log10_host::ext::Manifest::builtin(TOOL)];
        };
        let have = self.tool.launch.browsers();
        for s in &mut m.settings {
            s.choices.retain(|c| have.contains(c));
        }
        m.settings.retain(|s| !s.choices.is_empty());
        vec![m]
    }

    fn on_entry(&self, session: &SessionId, entry: &Entry) {
        // A session that ended takes its engine (and its throwaway profile) with it.
        if matches!(entry.admin(), Some(log10_proto::Admin::End { .. })) {
            self.tool.engines.borrow_mut().remove(session);
        }
    }
}

/// `web:<origin>` of an http(s) URL; anything else has no origin a page may have.
pub fn origin(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.origin().ascii_serialization())
}

fn web(origin: &str, class: Class) -> Touch {
    Touch {
        target: Target(format!("web:{origin}")),
        class,
    }
}

/// Resolves once the session cancels; never when its sender is gone.
async fn cancelled(cx: &mut Cx<'_>) {
    if cx.cancel.wait_for(|c| *c).await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn fail(m: impl std::fmt::Display) -> Output {
    Output {
        labels: Labels::of(&[EXTERNAL]),
        ..Output::error(format!("error: {m}"))
    }
}

impl BrowserTool {
    async fn engine(&self, session: &SessionId) -> Result<Rc<Engine>, String> {
        if let Some(e) = self.engines.borrow().get(session) {
            return Ok(Rc::clone(e));
        }
        let p = self
            .launch
            .start(session)
            .map_err(|e| format!("cannot start the browser engine: {e}"))?;
        let mut conn = Conn {
            lines: BufReader::new(p.read).lines(),
            write: p.write,
            next: 1,
            _guard: p.guard,
        };
        match tokio::time::timeout(SILENCE, conn.lines.next_line()).await {
            Ok(Ok(Some(l)))
                if serde_json::from_str::<Value>(&l)
                    .ok()
                    .and_then(|v| v.get("ready")?.as_bool())
                    == Some(true) => {}
            Ok(Ok(Some(l))) => return Err(format!("the browser engine did not start: {l}")),
            _ => return Err("the browser engine did not start".into()),
        }
        let e = Rc::new(Engine {
            conn: tokio::sync::Mutex::new(conn),
            origin: RefCell::new(None),
        });
        self.engines
            .borrow_mut()
            .insert(session.clone(), Rc::clone(&e));
        Ok(e)
    }

    /// Puts a touch found while the call runs through the Host's gate.
    async fn ask(&self, cx: &Cx<'_>, touch: &Touch, args: &Value) -> Result<(), String> {
        let gate = self
            .gate
            .borrow()
            .clone()
            .ok_or("the browser is not bound to a Host gate")?;
        let g = gate.ask(cx.session, TOOL, touch, args).await?;
        let s = Subject::new(TOOL, touch, &Json(args.to_string()), &[], cx.cell.root());
        g.redeem(&s)
            .map(drop)
            .map_err(|_| "the gate answered another request".into())
    }

    /// One engine ask: only `web:http(s)://…` Reads (navigation) and Commits (submit,
    /// download); the engine is not trusted to name anything else.
    async fn answer(&self, cx: &Cx<'_>, a: &Value) -> Value {
        let q = a.get("ask").cloned().unwrap_or(Value::Null);
        let str_of = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default();
        let class = match str_of("class") {
            "read" => Some(Class::Read),
            "commit" => Some(Class::Commit),
            _ => None,
        };
        let target = str_of("target");
        let o = target.strip_prefix("web:").and_then(origin);
        let r = match (class, o) {
            (Some(c), Some(o)) if format!("web:{o}") == target => {
                let args = json!({"do": str_of("why"), "url": str_of("url")});
                self.ask(cx, &web(&o, c), &args).await
            }
            _ => Err("not a web origin".into()),
        };
        match r {
            Ok(()) => json!({"answer": q, "allow": true}),
            Err(why) => json!({"answer": q, "allow": false, "why": why}),
        }
    }

    async fn call(&self, engine: &Engine, args: &Value, cx: &mut Cx<'_>) -> Result<Value, String> {
        let mut c = engine.conn.lock().await;
        let id = c.next;
        c.next += 1;
        let mut req = args.clone();
        if let Some(o) = req.as_object_mut() {
            o.insert("id".into(), json!(id));
        }
        let gone = |e: std::io::Error| format!("the browser engine stopped: {e}");
        c.write
            .write_all(format!("{req}\n").as_bytes())
            .await
            .map_err(gone)?;
        c.write.flush().await.map_err(gone)?;
        loop {
            let line = tokio::select! {
                l = tokio::time::timeout(SILENCE, c.lines.next_line()) => l,
                _ = cancelled(cx) => return Err("cancelled".into()),
            };
            let line = match line {
                Ok(Ok(Some(l))) => l,
                Ok(Ok(None)) => return Err("the browser engine stopped".into()),
                Ok(Err(e)) => return Err(gone(e)),
                Err(_) => return Err("the browser engine stopped answering".into()),
            };
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("ask").is_some() {
                // An ask of a call that was given up is refused.
                let a = if v.get("id").and_then(Value::as_u64) == Some(id) {
                    self.answer(cx, &v).await
                } else {
                    json!({"answer": v.get("ask"), "allow": false, "why": "the call ended"})
                };
                c.write
                    .write_all(format!("{a}\n").as_bytes())
                    .await
                    .map_err(gone)?;
                c.write.flush().await.map_err(gone)?;
            } else if v.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(v);
            }
        }
    }

    async fn go(
        &self,
        args: Value,
        mut grants: Vec<Grant>,
        mut cx: Cx<'_>,
    ) -> Result<Output, String> {
        let d = args.get("do").and_then(Value::as_str).unwrap_or_default();
        if !DOES.contains(&d) {
            return Err(format!("do must be one of {}", DOES.join(", ")));
        }
        if d == "open" {
            let url = args.get("url").and_then(Value::as_str).unwrap_or_default();
            let o = origin(url).ok_or("only http and https pages can be opened")?;
            let (Some(g), true) = (grants.pop(), grants.is_empty()) else {
                return Err("no grant for this page".into());
            };
            let s = Subject::new(
                TOOL,
                &web(&o, Class::Read),
                &Json(args.to_string()),
                &[],
                cx.cell.root(),
            );
            g.redeem(&s).map_err(|_| "the grant is for another page")?;
        }
        let engine = self.engine(cx.session).await?;
        if matches!(d, "click" | "type" | "key") {
            let o = engine.origin.borrow().clone().ok_or("open a page first")?;
            self.ask(&cx, &web(&o, Class::Read), &args).await?;
        }
        let r = match self.call(&engine, &args, &mut cx).await {
            Ok(r) => r,
            Err(e) => {
                if e != "cancelled" {
                    self.engines.borrow_mut().remove(cx.session);
                }
                return Err(e);
            }
        };
        *engine.origin.borrow_mut() = r.get("origin").and_then(Value::as_str).map(str::to_owned);
        let mut text = r
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let image = r.get("image").and_then(Value::as_str);
        // The screenshot goes to screens and, as the result's file, to a model that reads PNG.
        let png = image.and_then(log10_host::b64::decode);
        if image.is_some() && png.is_none() {
            text.push_str("\n[the screenshot could not be read]");
        }
        let out = if r.get("ok").and_then(Value::as_bool) == Some(true) {
            Output::ok(text)
        } else {
            Output::error(format!("error: {text}"))
        };
        Ok(Output {
            display: image.map(|i| format!("data:image/png;base64,{i}")),
            labels: Labels::of(&[EXTERNAL]),
            attachments: png
                .map(|b| ("image/png".to_owned(), b))
                .into_iter()
                .collect(),
            ..out
        })
    }
}

impl Tool for BrowserTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, args: &Value) -> Vec<Touch> {
        if args.get("do").and_then(Value::as_str) != Some("open") {
            return Vec::new();
        }
        args.get("url")
            .and_then(Value::as_str)
            .and_then(origin)
            .map(|o| web(&o, Class::Read))
            .into_iter()
            .collect()
    }

    fn run<'a>(
        &'a self,
        args: Value,
        grants: Vec<Grant>,
        cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move { self.go(args, grants, cx).await.unwrap_or_else(fail) })
    }

    fn exposure(&self) -> Exposure {
        Exposure::Deferred
    }
}

#[cfg(test)]
mod tests;
