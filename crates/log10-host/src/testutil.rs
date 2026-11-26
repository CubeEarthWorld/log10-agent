//! Test doubles: a scripted model, an in-memory cell, scratch directories, the process's Seal.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support"
)]

use crate::cell::Cell;
use crate::error::{Error, ModelError};
use crate::model::{Event, Item, Model, Resolve, Settings, Stop};
use futures_util::future::LocalBoxFuture;
use log10_kernel::project::Request;
use log10_kernel::seal::Seal;
use log10_proto::{Call, CallId, Entry, Json, Labels, Part, Speaker, Usage};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc::channel;
use tokio::sync::watch;

/// A fresh, empty directory next to the test executable.
pub fn tmp(name: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("host-tests")))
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

/// The one Seal of the test process (no other code in it takes one).
pub fn seal() -> &'static Seal {
    static S: OnceLock<Seal> = OnceLock::new();
    S.get_or_init(Seal::test)
}

pub fn said(t: &str) -> Entry {
    Entry::Said {
        speaker: Speaker::System {
            from: "test".into(),
        },
        parts: vec![Part::Text(t.into())],
        labels: Labels::default(),
    }
}

pub fn call(id: &str, tool: &str, args: Value) -> Call {
    Call {
        id: CallId(id.into()),
        tool: tool.into(),
        args: Json(args.to_string()),
    }
}

/// Answers `send` from a script; past its end it answers "done". Records every request.
#[derive(Default)]
pub struct Scripted {
    pub rounds: RefCell<VecDeque<Vec<Event>>>,
    pub requests: RefCell<Vec<Request>>,
    /// Per request, every body it carried, as `resolve` returned it.
    pub bodies: RefCell<Vec<Vec<String>>>,
    /// The next this-many sends are refused as too long for the model's window.
    pub too_long: std::cell::Cell<u32>,
    /// The next this-many streams break midway (a retryable error after some text).
    pub broken: std::cell::Cell<u32>,
    /// The `effort` each request was sent with.
    pub efforts: RefCell<Vec<Option<String>>>,
}

impl Scripted {
    pub fn new(rounds: Vec<Vec<Event>>) -> Self {
        Self {
            rounds: RefCell::new(rounds.into()),
            ..Self::default()
        }
    }
}

pub fn calls(cs: Vec<Call>) -> Vec<Event> {
    let mut v: Vec<Event> = cs.into_iter().map(Event::Call).collect();
    v.push(Event::Usage(Usage {
        input: 10,
        output: 5,
        ..Usage::default()
    }));
    v.push(Event::Stop(Stop::ToolUse));
    v
}

pub fn text(t: &str) -> Vec<Event> {
    vec![Event::Text(t.into()), Event::Stop(Stop::EndTurn)]
}

impl Model for Scripted {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<tokio::sync::mpsc::Receiver<Item>, Error> {
        if self.too_long.get() > 0 {
            self.too_long.set(self.too_long.get() - 1);
            return Err(Error::Model(ModelError::ContextLength("too long".into())));
        }
        if self.broken.get() > 0 {
            self.broken.set(self.broken.get() - 1);
            let (tx, rx) = channel(2);
            tx.send(Ok(Event::Text("half".into()))).await.unwrap();
            tx.send(Err(ModelError::Retryable("stream idle timeout".into())))
                .await
                .unwrap();
            return Ok(rx);
        }
        let missing = crate::model::missing(req, resolve);
        if !missing.is_empty() {
            return Err(Error::NotFound("blob".into()));
        }
        let bodies = req
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|p| match p {
                log10_kernel::project::Part::Result { body, .. } => {
                    resolve(body).map(|b| String::from_utf8_lossy(b).into_owned())
                }
                _ => None,
            })
            .collect();
        self.bodies.borrow_mut().push(bodies);
        self.requests.borrow_mut().push(req.clone());
        self.efforts.borrow_mut().push(settings.effort.clone());
        let events = self
            .rounds
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| text("done"));
        let (tx, rx) = channel(events.len() + 1);
        for e in events {
            tx.send(Ok::<_, ModelError>(e)).await.unwrap();
        }
        Ok(rx)
    }
}

/// A cell that keeps spilled outputs in memory and answers `run` with an echo.
#[derive(Default)]
pub struct MemCell {
    pub spilled: RefCell<HashMap<String, String>>,
}

impl Cell for MemCell {
    fn root(&self) -> &str {
        "/w"
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
        _: watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        Box::pin(async move {
            log10_cell::Output {
                model: format!("{tool} {args}"),
                display: None,
                exit: Some(0),
                attachments: Vec::new(),
            }
        })
    }

    fn spill<'a>(
        &'a self,
        name: &'a str,
        body: &'a str,
    ) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async move {
            self.spilled
                .borrow_mut()
                .insert(name.to_owned(), body.to_owned());
            Ok(format!("{}/{name}", crate::cell::SPILL_DIR))
        })
    }
}
