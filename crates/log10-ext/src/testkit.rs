//! Test doubles for the declared extensions: a cell that serves files from a map and records what
//! it was asked, and a home in memory.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support"
)]

use futures_util::future::LocalBoxFuture;
use log10_host::cell::Cell;
use log10_host::error::Error;
use log10_host::tool::Home;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use tokio::sync::watch;

#[derive(Default)]
pub struct FakeCell {
    pub files: HashMap<String, String>,
    pub reads: RefCell<Vec<String>>,
    pub commands: RefCell<Vec<String>>,
    /// Files written with `write`: (path, content).
    pub written: RefCell<Vec<(String, String)>>,
    /// Files kept with `put`: (name, bytes).
    pub kept: RefCell<Vec<(String, Vec<u8>)>>,
    /// `put` fails, as in a session with no cell.
    pub no_put: bool,
    pub root: String,
}

impl FakeCell {
    pub fn new(root: &str, files: &[(&str, &str)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            root: root.to_owned(),
            ..Self::default()
        }
    }
}

impl Cell for FakeCell {
    fn root(&self) -> &str {
        &self.root
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
        _: watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        Box::pin(async move {
            let out = |model: String, exit| log10_cell::Output {
                model,
                display: None,
                exit: Some(exit),
                attachments: Vec::new(),
            };
            match tool {
                "read" => {
                    let p = args["path"].as_str().unwrap_or_default().to_owned();
                    self.reads.borrow_mut().push(p.clone());
                    match self.files.get(&p) {
                        Some(t) => out(t.clone(), 0),
                        None => out(format!("error: {p}: no such file"), 1),
                    }
                }
                "list" => match self.files.get("<list>") {
                    Some(t) => out(t.clone(), 0),
                    None => out("error: no list".into(), 1),
                },
                "bash" => match args["command"].as_str() {
                    Some(c) => {
                        self.commands.borrow_mut().push(c.to_owned());
                        out("ran".into(), 0)
                    }
                    // A program and its arguments (a command-line agent): echoed back.
                    None => {
                        let a = args.to_string();
                        self.commands.borrow_mut().push(a.clone());
                        out(format!("argv ran: {a}"), 0)
                    }
                },
                "write" => {
                    let p = args["path"].as_str().unwrap_or_default().to_owned();
                    let c = args["content"].as_str().unwrap_or_default().to_owned();
                    self.written.borrow_mut().push((p.clone(), c));
                    out(format!("wrote {p}"), 0)
                }
                other => out(format!("error: unknown tool {other}"), 1),
            }
        })
    }

    fn put<'a>(
        &'a self,
        name: &'a str,
        bytes: &'a [u8],
    ) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async move {
            if self.no_put {
                return Err(Error::Cell("no cell".into()));
            }
            self.kept
                .borrow_mut()
                .push((name.to_owned(), bytes.to_vec()));
            Ok(format!("attachments/{name}"))
        })
    }

    fn spill<'a>(&'a self, n: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async move { Ok(n.to_owned()) })
    }
}

/// A home as a map from relative path to text.
#[derive(Default)]
pub struct FakeHome(pub HashMap<String, String>);

impl FakeHome {
    pub fn new(files: &[(&str, &str)]) -> Self {
        Self(
            files
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        )
    }
}

impl Home for FakeHome {
    fn read(&self, rel: &str) -> Option<String> {
        self.0.get(rel).cloned()
    }

    fn list(&self, rel: &str) -> Vec<String> {
        let prefix = format!("{rel}/");
        let names: BTreeSet<String> = self
            .0
            .keys()
            .filter_map(|k| k.strip_prefix(&prefix))
            .filter_map(|r| r.split('/').next())
            .map(str::to_owned)
            .collect();
        names.into_iter().collect()
    }
}

/// A home that keeps what is written to it.
#[derive(Default)]
pub struct MemHome(pub RefCell<HashMap<String, String>>);

impl Home for MemHome {
    fn read(&self, rel: &str) -> Option<String> {
        self.0.borrow().get(rel).cloned()
    }

    fn list(&self, _: &str) -> Vec<String> {
        Vec::new()
    }

    fn write(&self, rel: &str, text: &str) -> Result<(), String> {
        self.0.borrow_mut().insert(rel.to_owned(), text.to_owned());
        Ok(())
    }
}
