//! THE ADAPTER: runs one task through log10's own session (`Session::open_with` + `run`) with the
//! benchmark's tools in a `Toolbox`, then reads the result back out of the log: usage from
//! `Entry::Assistant`, loads from the `tool_search` results (and `Admin::Loaded`), rejections from
//! error `Result`s, wire bytes from `Measured`. Nothing here re-implements the bridge.

use crate::score::{Rejected, Req, Search, Trace};
use crate::world::World;
use log10_host::error::Error;
use log10_host::model::{Item, Model, Provider, Resolve, Settings, encode};
use log10_host::session::{Cancel, Params, Ports, Published, Session, Sink};
use log10_host::store::{FsStore, Store};
use log10_host::tools::{Measured, NoCell};
use log10_kernel::catalog;
use log10_kernel::entry::{Entry, Outcome};
use log10_kernel::project::Request;
use log10_proto::{SessionId, TurnEnd};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use tokio::sync::mpsc::Receiver;

/// What a run needs besides the world.
pub struct Rig<M> {
    pub model: Rc<M>,
    pub store: Rc<FsStore>,
    pub provider: Provider,
    pub settings: Settings,
}

/// Lets `Measured` (which owns its inner model) share one model between sessions.
struct Shared<M> {
    inner: Rc<M>,
    provider: Provider,
    /// Hash of the exact bytes of the tools array, per request.
    tools: Rc<RefCell<Vec<u64>>>,
}

fn tools_hash(body: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.get("tools")
        .map(Value::to_string)
        .unwrap_or_default()
        .hash(&mut h);
    h.finish()
}

impl<M: Model> Model for Shared<M> {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        let body = encode(req, settings, &self.provider, resolve);
        self.tools.borrow_mut().push(tools_hash(&body));
        self.inner.send(req, settings, resolve).await
    }
    fn search_schemas(&self) -> bool {
        self.inner.search_schemas()
    }
}

/// Runs `task` (the user's words) to completion; at most `max_rounds` model responses count (the
/// last one's calls are then not run). Never fails: errors go into the trace.
pub async fn drive<M: Model>(
    rig: &Rig<M>,
    w: &World,
    id: &str,
    task: &str,
    max_rounds: usize,
) -> Trace {
    w.log.borrow_mut().clear();
    let mut tr = Trace::default();
    let hashes = Rc::new(RefCell::new(Vec::new()));
    let shared = Shared {
        inner: rig.model.clone(),
        provider: rig.provider.clone(),
        tools: hashes.clone(),
    };
    let measured = Rc::new(Measured::new(shared, rig.provider.clone()));
    let ports = Ports {
        sleep: log10_host::model::tokio_sleep(),
        store: rig.store.clone(),
        model: measured.clone(),
        cell: Rc::new(NoCell),
    };
    let params = Params {
        settings: rig.settings.clone(),
        window: 1_000_000,
        tier_boundary: None,
    };
    let cancel = Cancel::new();
    let seen = Rc::new(Cell::new(0usize));
    let sink: Sink = {
        let (seen, cancel) = (seen.clone(), cancel.clone());
        Rc::new(move |_, p| {
            if let Published::Entry(_, Entry::Assistant { calls, .. }) = p {
                seen.set(seen.get() + 1);
                if seen.get() >= max_rounds && !calls.is_empty() {
                    cancel.fire();
                }
            }
        })
    };
    let sid = SessionId(id.into());
    let opened = Session::open_with(
        sid,
        ports,
        w.toolbox.clone(),
        w.builder.clone(),
        params,
        "bench".into(),
        || "<env>\nNo files or shell in this session.\n</env>".into(),
        Some(sink),
    )
    .await;
    let mut session = match opened {
        Ok(s) => s,
        Err(e) => {
            tr.error = Some(e.to_string());
            return tr;
        }
    };
    match session.run(Some(task.into()), &cancel).await {
        Ok(TurnEnd::Done) => {}
        Ok(TurnEnd::Cancelled) => tr.hit_round_limit = seen.get() >= max_rounds,
        Ok(TurnEnd::Failed { message }) => tr.error = Some(message),
        Err(e) => tr.error = Some(e.to_string()),
    }
    let entries = session.entries().to_vec();
    let sent = measured.sent.borrow().clone();
    let hashes = hashes.borrow().clone();
    read_log(&entries, &rig.store, (&sent, &hashes), &mut tr).await;
    tr.executed = w.log.borrow().clone();
    tr
}

async fn read_log(
    entries: &[Entry],
    store: &FsStore,
    (sent, hashes): (&[log10_host::tools::Sent], &[u64]),
    tr: &mut Trace,
) {
    let first_hash = hashes.first();
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut n = 0;
    for e in entries {
        match e {
            Entry::Assistant {
                text,
                calls: cs,
                usage,
                ..
            } => {
                let s = sent.get(n);
                n += 1;
                tr.requests.push(Req {
                    bytes: s.map_or(0, |s| s.bytes),
                    input: usage.input,
                    cache_read: usage.cache_read,
                    cache_write: usage.cache_write,
                    output: usage.output,
                    reasoning: usage.reasoning,
                    tools_same: hashes.get(n - 1) == first_hash,
                });
                for c in cs {
                    calls.insert(c.id.clone(), (c.name.clone(), c.input.clone()));
                }
                tr.final_text.clone_from(text);
            }
            Entry::Result {
                call, status, body, ..
            } => {
                let Some((name, input)) = calls.get(call) else {
                    continue;
                };
                let text = match store.get_blob(body).await {
                    Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                    Err(_) => String::new(),
                };
                record(tr, name, input, *status, &text);
            }
            _ => {}
        }
    }
}

fn record(tr: &mut Trace, name: &str, input: &Value, status: Outcome, text: &str) {
    let get = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_owned);
    if name == catalog::SEARCH {
        tr.searches.push(Search {
            query: get("query"),
            group: get("group"),
            hits: catalog::referenced(text),
        });
        if status == Outcome::Ok {
            return;
        }
    }
    // The round limit cancels the last response's calls; that is the harness, not the model.
    if status != Outcome::Ok && !text.contains("cancelled before it started") {
        let target = if name == catalog::CALL {
            get("name").unwrap_or_else(|| name.into())
        } else {
            name.into()
        };
        tr.rejected.push(Rejected {
            name: target,
            why: text.chars().take(300).collect(),
        });
    }
}
