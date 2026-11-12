//! Test doubles: a scripted `Model`, a probing `Cell`, scratch directories.

use crate::cell::{Cell, Output};
use crate::error::{Error, ModelError};
use crate::model::{Event, Item, Model, Resolve, Settings, Stop};
use crate::session::Params;
use crate::store::Store;
use log10_kernel::entry::{Blob, Entry};
use log10_kernel::entry::{Call, Usage};
use log10_kernel::project::{Part, Request};
use log10_proto::{Seq, SessionId};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::{Sender, channel};
use tokio::sync::{Notify, watch};

/// A fresh, empty directory next to the test executable (not `%TEMP%`, which may be unwritable).
/// The name carries the process id and a counter, and the OS reuses process ids: a directory of
/// that name left by an earlier process holds its logs, and a test that opened it read them as its
/// own. Whatever is there belongs to a dead process (ours is the only live one with this id).
pub fn tmp(name: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("w6-tests")))
        .unwrap_or_default();
    let d = base.join(format!(
        "{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    match std::fs::remove_dir_all(&d) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("cannot clear {}: {e}", d.display()),
    }
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub enum Round {
    Events(Vec<Event>),
    /// The stream opens and never yields.
    Hang,
    /// `send` itself fails.
    Fail(ModelError),
}

/// Answers `send` from a script; past its end it answers "done". Records every request.
#[derive(Default)]
pub struct Scripted {
    pub rounds: RefCell<VecDeque<Round>>,
    pub requests: RefCell<Vec<Request>>,
    /// Per request: the text of every tool output it carried, as `resolve` returned it.
    pub bodies: RefCell<Vec<Vec<String>>>,
    parked: RefCell<Vec<Sender<Item>>>,
}

impl Scripted {
    pub fn new(rounds: Vec<Round>) -> Rc<Self> {
        Rc::new(Self {
            rounds: RefCell::new(rounds.into()),
            ..Self::default()
        })
    }
}

pub fn text(t: &str, input: u64) -> Round {
    Round::Events(vec![
        Event::Text(t.into()),
        Event::Usage(Usage {
            input,
            ..Usage::default()
        }),
        Event::Stop(Stop::EndTurn),
    ])
}

pub fn calls(cs: Vec<Call>, input: u64) -> Round {
    let mut ev: Vec<Event> = cs.into_iter().map(Event::Call).collect();
    ev.push(Event::Usage(Usage {
        input,
        ..Usage::default()
    }));
    ev.push(Event::Stop(Stop::ToolUse));
    Round::Events(ev)
}

pub fn call(id: &str, name: &str, input: Value) -> Call {
    Call {
        id: id.into(),
        name: name.into(),
        input,
    }
}

impl Model for Scripted {
    async fn send(
        &self,
        req: &Request,
        _: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<tokio::sync::mpsc::Receiver<Item>, Error> {
        self.requests.borrow_mut().push(req.clone());
        let mut seen = Vec::new();
        for p in req.messages.iter().flat_map(|m| &m.parts) {
            if let Part::Result { body, .. } = p {
                let text = resolve(body).unwrap_or_default();
                seen.push(String::from_utf8_lossy(&text).into_owned());
            }
        }
        self.bodies.borrow_mut().push(seen);
        let round = self
            .rounds
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| text("done", 1));
        let (tx, rx) = channel(64);
        match round {
            Round::Events(evs) => {
                for e in evs {
                    tx.send(Ok(e)).await.unwrap();
                }
            }
            Round::Hang => self.parked.borrow_mut().push(tx),
            Round::Fail(e) => return Err(e.into()),
        }
        Ok(rx)
    }
}

pub fn params(window: u64) -> Params {
    Params {
        settings: Settings {
            model: "m".into(),
            effort: None,
            max_output: None,
        },
        window,
        tier_boundary: None,
    }
}

/// Reads sleep (`args.ms`), writes and everything else return at once. `log` records
/// "start x" / "end x" with x = `args.id`.
#[derive(Default)]
pub struct Probe {
    pub log: RefCell<Vec<String>>,
    active: RefCell<u32>,
    pub max_active: RefCell<u32>,
}

impl Cell for Probe {
    async fn run(&self, name: &str, args: &Value) -> Result<Output, Error> {
        let id = args["id"].as_str().unwrap_or("?").to_owned();
        self.log.borrow_mut().push(format!("start {id}"));
        *self.active.borrow_mut() += 1;
        let a = *self.active.borrow();
        self.max_active.replace_with(|m| (*m).max(a));
        tokio::time::sleep(Duration::from_millis(args["ms"].as_u64().unwrap_or(0))).await;
        *self.active.borrow_mut() -= 1;
        self.log.borrow_mut().push(format!("end {id}"));
        Ok(Output {
            model: format!("{name} {id}"),
            display: None,
            exit: None,
        })
    }
    fn effect(&self, _: &str, _: &Value) -> Option<log10_kernel::policy::Effect> {
        None
    }
    async fn cancel(&self) -> Result<(), Error> {
        Ok(())
    }
}

pub fn read(id: &str, ms: u64) -> Call {
    call(id, "read", json!({"id": id, "ms": ms, "path": id}))
}

/// Calls with `hang: true` wait. If `obey`, `cancel` releases them (they return "stopped");
/// otherwise they never return. Every other call returns at once with a display body.
pub struct Gate {
    obey: bool,
    stop: watch::Sender<bool>,
    /// Signalled when a call starts to hang, so a test cancels after that and not after a delay
    /// (the store's fsyncs before the call take as long as the machine is busy).
    pub hung: Notify,
}

impl Gate {
    pub fn new(obey: bool) -> Self {
        Self {
            obey,
            stop: watch::channel(false).0,
            hung: Notify::new(),
        }
    }
}

impl Cell for Gate {
    async fn run(&self, name: &str, args: &Value) -> Result<Output, Error> {
        if args["hang"].as_bool() == Some(true) {
            self.hung.notify_one();
            let mut rx = self.stop.subscribe();
            if self.obey {
                drop(rx.wait_for(|v| *v).await);
                return Ok(Output {
                    model: "stopped".into(),
                    display: None,
                    exit: None,
                });
            }
            std::future::pending::<()>().await;
        }
        Ok(Output {
            model: format!("{name} done"),
            display: Some("DISPLAY".into()),
            exit: Some(0),
        })
    }
    fn effect(&self, _: &str, _: &Value) -> Option<log10_kernel::policy::Effect> {
        None
    }
    async fn cancel(&self) -> Result<(), Error> {
        if self.obey {
            self.stop.send_replace(true);
        }
        Ok(())
    }
}

/// An in-memory `Store`; share it through an `Rc` to "restart" a host on the same logs.
#[derive(Default)]
pub struct MemStore {
    logs: RefCell<BTreeMap<SessionId, Vec<Entry>>>,
    blobs: RefCell<HashMap<Blob, Vec<u8>>>,
    /// Every session `read` was asked for, in order.
    pub reads: RefCell<Vec<SessionId>>,
    /// This many next appends are written and then reported failed (a sync that failed).
    pub torn: std::cell::Cell<u32>,
}

impl Store for MemStore {
    async fn append(&self, s: &SessionId, e: &Entry) -> Result<Seq, Error> {
        let mut logs = self.logs.borrow_mut();
        let v = logs.entry(s.clone()).or_default();
        v.push(e.clone());
        if self.torn.get() > 0 {
            self.torn.set(self.torn.get() - 1);
            return Err(Error::Io(std::io::Error::other("sync failed")));
        }
        Ok(Seq(v.len() as u64 - 1))
    }
    async fn read(&self, s: &SessionId, from: Seq) -> Result<Vec<Entry>, Error> {
        self.reads.borrow_mut().push(s.clone());
        let logs = self.logs.borrow();
        let v = logs.get(s).map(Vec::as_slice).unwrap_or_default();
        Ok(v.iter().skip(from.0 as usize).cloned().collect())
    }
    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error> {
        let b = Blob::of(bytes);
        self.blobs.borrow_mut().insert(b, bytes.to_vec());
        Ok(b)
    }
    async fn get_blob(&self, b: &Blob) -> Result<Vec<u8>, Error> {
        let blobs = self.blobs.borrow();
        blobs
            .get(b)
            .cloned()
            .ok_or_else(|| Error::NotFound("blob".into()))
    }
    async fn sessions(&self) -> Result<Vec<SessionId>, Error> {
        Ok(self.logs.borrow().keys().cloned().collect())
    }
}
