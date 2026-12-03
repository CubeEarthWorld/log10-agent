//! THE ADAPTER: runs one task through log10's own Host (`start` + `run`) with the benchmark's
//! tools in one extension, then reads the result back out of the log: usage from `Entry::Turn`,
//! loads from the `tool_search` results, rejections from error `Result`s, wire bytes from the
//! `Shared` model wrapper. Nothing here re-implements the bridge.

use crate::score::{Rejected, Req, Search, Trace};
use crate::world::World;
use log10_host::catalog;
use log10_host::cell::NoCell;
use log10_host::error::Error;
use log10_host::host::{Front, Host, Input, Role, Start};
use log10_host::model::{Event, Item, Model, Provider, Resolve, Settings, Stop, encode};
use log10_host::store::{FsStore, Store};
use log10_kernel::project::Request;
use log10_kernel::seal::Seal;
use log10_proto::{Approver, Entry, Mode, OperatorId, Outcome, Part, RoleName, SessionId, TurnEnd};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use tokio::sync::mpsc::{Receiver, channel};

/// What a run needs besides the world.
pub struct Rig<M> {
    pub model: Rc<M>,
    /// A scripted inner model's wire-length cell, when the rig has one.
    pub bytes: Option<Rc<Cell<u64>>>,
    pub store: Rc<FsStore>,
    pub provider: Provider,
    pub settings: Settings,
}

/// The process's one Seal, reused by every Host. Tests mint theirs with `Seal::test` (the
/// `test-seal` dev-feature); the binary takes the real one once.
fn seal() -> Result<&'static Seal, String> {
    #[cfg(test)]
    {
        static S: OnceLock<Seal> = OnceLock::new();
        Ok(S.get_or_init(Seal::test))
    }
    #[cfg(not(test))]
    {
        static S: OnceLock<Result<Seal, String>> = OnceLock::new();
        S.get_or_init(|| {
            Seal::take().ok_or_else(|| "the process Seal was already taken".to_owned())
        })
        .as_ref()
        .map_err(Clone::clone)
    }
}

/// Shares one model between the Hosts, records each request's wire bytes and tools-array hash,
/// and ends the run at `max_rounds` sends.
struct Shared<M> {
    inner: Rc<M>,
    provider: Provider,
    /// Per request: (wire bytes, hash of the exact bytes of the tools array).
    sent: Rc<RefCell<Vec<(usize, u64)>>>,
    rounds: Rc<Cell<usize>>,
    max_rounds: usize,
    /// The wire length of the last send, shared with a scripted inner model so its token
    /// estimate reuses this encode instead of running a second one.
    bytes: Rc<Cell<u64>>,
}

fn tools_hash(tools: &[Value]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // The array's JSON text is the same text the wire would carry.
    serde_json::to_string(tools)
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
        let n = self.rounds.get() + 1;
        self.rounds.set(n);
        if n >= self.max_rounds {
            // The round limit: a response with no calls ends the run (the harness, not the model).
            let (tx, rx) = channel(2);
            // An empty answer is told once and then fails the turn, so the stop carries text.
            drop(tx.try_send(Ok(Event::Text("[round limit]".into()))));
            drop(tx.try_send(Ok(Event::Stop(Stop::EndTurn))));
            return Ok(rx);
        }
        let body = encode(req, settings, &self.provider, resolve);
        self.bytes.set(body.len() as u64);
        self.sent
            .borrow_mut()
            .push((body.len(), tools_hash(&req.tools)));
        self.inner.send(req, settings, resolve).await
    }
    fn search_schemas(&self) -> bool {
        self.inner.search_schemas()
    }
}

/// Runs `task` (the user's words) to completion; at most `max_rounds` model sends count (the
/// last one is a forced stop with no calls). Never fails: errors go into the trace.
pub async fn drive<M: Model>(
    rig: &Rig<M>,
    w: &World,
    id: &str,
    task: &str,
    max_rounds: usize,
) -> Trace {
    w.log.borrow_mut().clear();
    let mut tr = Trace::default();
    let seal = match seal() {
        Ok(s) => s,
        Err(e) => {
            tr.error = Some(e);
            return tr;
        }
    };
    let sent = Rc::new(RefCell::new(Vec::new()));
    let rounds = Rc::new(Cell::new(0usize));
    // The scripted inner model (when the rig has one) reads this same cell, so its token
    // estimate reuses the harness's encode instead of running a second one.
    let bytes = rig.bytes.clone().unwrap_or_default();
    let shared = Rc::new(Shared {
        inner: rig.model.clone(),
        provider: rig.provider.clone(),
        sent: sent.clone(),
        rounds: rounds.clone(),
        max_rounds,
        bytes: bytes.clone(),
    });
    let op = seal.operator(OperatorId("bench".into()), RoleName("bench".into()));
    let role = Role {
        name: RoleName("bench".into()),
        system: w.system.clone(),
        extensions: vec!["bench".into()],
    };
    // Scratch paths: no settings files exist there, so the Host reads the defaults.
    let scratch = std::env::temp_dir().join(format!("log10-bench-{id}-{}", std::process::id()));
    // Removed when the run leaves this scope, error paths included: a full matrix otherwise
    // leaks one directory (with its session store) per task into the temp folder.
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    let _scratch = Scratch(scratch.clone());
    let host = match Host::new_unbounded(
        rig.store.clone(),
        shared,
        seal,
        scratch.clone(),
        vec![w.extension.clone()],
        vec![role],
    ) {
        Ok(h) => h.with_effort(rig.settings.effort.clone()),
        Err(e) => {
            tr.error = Some(e.to_string());
            return tr;
        }
    };
    let sid = SessionId(id.into());
    let start = Start {
        role: RoleName("bench".into()),
        model: rig.settings.model.clone(),
        // The benchmark measures finding and calling, not approval: every call runs.
        mode: Some(Mode::Full),
        approver: Some(Approver::None),
        workspace: scratch,
        front: Front::Interactive,
        cell: Rc::new(NoCell),
        cell_kind: "none",
    };
    if let Err(e) = host.start(&op, sid.clone(), start).await {
        tr.error = Some(e.to_string());
        return tr;
    }
    match host
        .run(
            &sid,
            Some(Input::Operator(&op, vec![Part::Text(task.into())])),
        )
        .await
    {
        Ok(TurnEnd::Done) | Ok(TurnEnd::Cancelled) => {}
        Ok(TurnEnd::Failed { message }) => tr.error = Some(message),
        Err(e) => tr.error = Some(e.to_string()),
    }
    tr.hit_round_limit = rounds.get() >= max_rounds;
    let entries = match host.entries(&sid) {
        Ok(e) => e,
        Err(e) => {
            tr.error = Some(e.to_string());
            return tr;
        }
    };
    let sent = sent.borrow().clone();
    tr.tools_stable = tools_stable(&sent);
    read_log(&entries, &rig.store, &sent, &mut tr).await;
    tr.executed = w.log.borrow().clone();
    tr
}

async fn read_log(entries: &[Entry], store: &FsStore, sent: &[(usize, u64)], tr: &mut Trace) {
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut n = 0;
    for e in entries {
        match e {
            Entry::Turn {
                text,
                calls: cs,
                usage,
                ..
            } => {
                let s = sent.get(n);
                n += 1;
                tr.requests.push(Req {
                    bytes: s.map_or(0, |(b, _)| *b),
                    input: usage.input,
                    cache_read: usage.cache_read,
                    cache_write: usage.cache_write,
                    output: usage.output,
                    reasoning: usage.reasoning,
                });
                for c in cs {
                    let args = serde_json::from_str(&c.args.0).unwrap_or_default();
                    calls.insert(c.id.0.clone(), (c.tool.clone(), args));
                }
                tr.final_text.clone_from(text);
            }
            Entry::Result {
                call, status, body, ..
            } => {
                let Some((name, input)) = calls.get(&call.0) else {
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
    // A cancelled call is the harness, not the model.
    if status != Outcome::Ok && !text.contains("cancelled before it ran") {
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

fn tools_stable(sent: &[(usize, u64)]) -> bool {
    sent.first()
        .is_none_or(|(_, first)| sent.iter().all(|(_, h)| h == first))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use log10_host::model::Format;

    struct Stub;
    impl Model for Stub {
        async fn send(
            &self,
            _req: &Request,
            _settings: &Settings,
            _resolve: Resolve<'_>,
        ) -> Result<Receiver<Item>, Error> {
            let (tx, rx) = channel(2);
            drop(tx.try_send(Ok(Event::Text("[stub]".into()))));
            drop(tx.try_send(Ok(Event::Stop(Stop::EndTurn))));
            Ok(rx)
        }
    }

    #[test]
    fn changed_tools_makes_tools_stable_false() {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let shared = Shared {
            inner: Rc::new(Stub),
            provider: Provider::new(Format::Chat, "http://localhost", "", "m"),
            sent: sent.clone(),
            rounds: Rc::new(Cell::new(0)),
            max_rounds: 8,
            bytes: Rc::new(Cell::new(0)),
        };
        let settings = Settings {
            model: "m".into(),
            effort: None,
            max_output: None,
            provider: None,
            session: None,
        };
        let spec = |name: &str| {
            serde_json::json!({
                "name": name,
                "description": "d",
                "parameters": {}
            })
        };
        let req1 = Request {
            system: "s".into(),
            tools: vec![spec("a")],
            messages: vec![],
        };
        let req2 = Request {
            system: "s".into(),
            tools: vec![spec("a"), spec("b")],
            messages: vec![],
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let _ = shared.send(&req1, &settings, &|_| None).await.unwrap();
            let _ = shared.send(&req2, &settings, &|_| None).await.unwrap();
        });
        assert!(!tools_stable(&sent.borrow()));
    }
}
