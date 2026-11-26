//! A command's `tool` calls (`Host::nested_call`): the same gate as the model's own calls, never
//! asked, audited in the command's Result. A fake cell plays the executor: it hands the Host
//! scripted requests while its `bash` runs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]

use crate::cell::Cell;
use crate::error::Error;
use crate::host::{Front, Host, Input, Role, Start};
use crate::settings::{self, Home};
use crate::store::{FsStore, Store};
use crate::testutil::{Scripted, call, calls, seal, text, tmp};
use crate::tool::{Cx, Extension, Output, Tool};
use futures_util::future::LocalBoxFuture;
use log10_kernel::grant::Grant;
use log10_proto::{
    Approver, Callers, Class, Entry, Json, Labels, Mode, OperatorId, Part, Pattern, Permit,
    RoleName, Rule, SessionId, Target, ToolSpec, Touch,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use tokio::sync::watch;

/// `bash` touches the whole cell; the others are what a command may call.
struct T(ToolSpec);

fn touch_of(name: &str) -> (&'static str, Class) {
    match name {
        "bash" => ("cell:", Class::Change),
        "rd" => ("cell:a", Class::Read),
        "ask" => ("net:b.org", Class::Read),
        "config" => ("config:x", Class::Commit),
        _ => ("net:a.org", Class::Read),
    }
}

impl Tool for T {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        let (target, class) = touch_of(&self.0.name);
        vec![Touch {
            target: Target(target.into()),
            class,
        }]
    }

    fn run<'a>(&'a self, args: Value, _: Vec<Grant>, cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            if self.0.name == "bash" {
                return Output::from_cell(cx.cell.run("bash", args, cx.cancel).await);
            }
            Output::ok(format!("{} {args}", self.0.name))
        })
    }

    /// `wait` stands for a tool that waits on a person.
    fn deadline(&self) -> Option<std::time::Duration> {
        (self.0.name != "wait").then_some(crate::tool::DEADLINE)
    }
}

struct Ext;

impl Extension for Ext {
    fn id(&self) -> &str {
        "nx"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        ["bash", "fetch", "ask", "config", "rd", "wait"]
            .into_iter()
            .map(|n| {
                Rc::new(T(ToolSpec {
                    name: n.into(),
                    summary: n.into(),
                    schema: Json(r#"{"type":"object"}"#.into()),
                    callers: Callers::Both,
                    retryable: false,
                    paths: Vec::new(),
                })) as Rc<dyn Tool>
            })
            .collect()
    }
}

/// Its `bash` ends once every scripted request has been answered.
struct Fake {
    todo: RefCell<VecDeque<(u64, String, Value)>>,
    got: RefCell<Vec<(u64, String, bool)>>,
    want: usize,
    sequential: bool,
    sent: std::cell::Cell<usize>,
}

impl Cell for Fake {
    fn root(&self) -> &str {
        "/w"
    }

    fn run<'a>(
        &'a self,
        _: &'a str,
        _: Value,
        _: watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        Box::pin(async move {
            while self.got.borrow().len() < self.want {
                tokio::task::yield_now().await;
            }
            log10_cell::Output {
                model: "[exit 0]\nout".into(),
                display: None,
                exit: Some(0),
                attachments: Vec::new(),
            }
        })
    }

    fn spill<'a>(&'a self, _: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async { Err(Error::Cell("no spill".into())) })
    }

    fn nested(&self) -> LocalBoxFuture<'_, (u64, String, Value)> {
        Box::pin(async move {
            if self.sequential {
                while self.got.borrow().len() < self.sent.get() {
                    tokio::task::yield_now().await;
                }
            }
            let next = self.todo.borrow_mut().pop_front();
            match next {
                Some(r) => {
                    self.sent.set(self.sent.get() + 1);
                    r
                }
                None => std::future::pending().await,
            }
        })
    }

    fn answer(&self, k: u64, model: String, error: bool) {
        self.got.borrow_mut().push((k, model, error));
    }
}

fn rule(tool: &str, target: &str, class: Class, value: Permit) -> Rule {
    Rule {
        tool: Pattern::Exact(tool.into()),
        target: Pattern::Exact(target.into()),
        class,
        args: vec![],
        labels: Labels::default(),
        roles: vec![],
        value,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_command_calls_tools_through_the_gate_and_is_audited() {
    let root = tmp("nested");
    std::fs::create_dir_all(root.join("home")).unwrap();
    let home = Home {
        rules: vec![
            rule("fetch", "net:a.org", Class::Read, Permit::Allow),
            rule("config", "config:x", Class::Commit, Permit::Deny),
        ],
        ..Home::default()
    };
    std::fs::write(
        root.join("home").join(settings::HOME_FILE),
        serde_json::to_vec(&home).unwrap(),
    )
    .unwrap();
    let asked = ["fetch", "config", "ask", "rd", "wait", "nope"];
    let cell = Rc::new(Fake {
        todo: RefCell::new(
            asked
                .iter()
                .zip(1u64..)
                .map(|(n, k)| (k, (*n).to_owned(), json!({})))
                .collect(),
        ),
        got: RefCell::default(),
        want: asked.len(),
        sequential: false,
        sent: std::cell::Cell::new(0),
    });
    let model = Scripted::new(vec![
        calls(vec![call("b1", "bash", json!({"command": "x"}))]),
        text("ok"),
    ]);
    let store = Rc::new(FsStore::open(root.join("store")).unwrap());
    let role = Role {
        name: RoleName("general".into()),
        system: "test".into(),
        extensions: vec!["nx".into()],
    };
    let h = Host::new(
        Rc::clone(&store),
        Rc::new(model),
        seal(),
        root.join("home"),
        vec![Rc::new(Ext)],
        vec![role],
    )
    .unwrap();
    let op = seal().operator(OperatorId("me".into()), RoleName("admin".into()));
    let start = Start {
        role: RoleName("general".into()),
        model: "m".into(),
        mode: Some(Mode::Normal),
        // A person is there to ask: a nested call must still not make a card.
        approver: Some(Approver::Human),
        workspace: root.join("ws"),
        front: Front::Interactive,
        cell: cell.clone(),
        cell_kind: "none",
    };
    let id = SessionId("s".into());
    h.start(&op, id.clone(), start).await.unwrap();
    h.run(
        &id,
        Some(Input::Operator(&op, vec![Part::Text("go".into())])),
    )
    .await
    .unwrap();

    let mut got = cell.got.borrow().clone();
    got.sort();
    let say = |k: usize| (got[k].1.as_str(), got[k].2);
    // (a) an allowed tool ran and its answer reached the cell
    assert_eq!(say(0), ("fetch {}", false));
    // (b) a tool the rules deny is denied
    assert!(say(1).0.starts_with("denied:") && say(1).1, "{got:?}");
    // (c) a touch that would ask is refused, and no card exists
    assert!(
        say(2).0.contains("needs a confirmation") && say(2).1,
        "{got:?}"
    );
    assert!(h.cards().is_empty());
    // (d) a tool in the cell, and one that waits on a person, are refused
    assert!(say(3).0.contains("do it in the command itself"), "{got:?}");
    assert!(say(4).0.contains("waits on a person"), "{got:?}");
    assert!(say(5).0.contains("unknown tool"), "{got:?}");
    let (labels, rules, body) = h
        .entries(&id)
        .unwrap()
        .into_iter()
        .find_map(|e| match e {
            Entry::Result {
                call,
                labels,
                rules,
                body,
                ..
            } if call.0 == "b1" => Some((labels, rules, body)),
            _ => None,
        })
        .unwrap();
    // (e) the outside contact marks the command's Result and names the rule that allowed it
    assert!(labels.0.iter().any(|l| l.0 == "external"), "{labels:?}");
    assert_eq!(rules.len(), 1, "{rules:?}");
    // (f) the footer is the audit trail
    let text = String::from_utf8(store.get_blob(&body).await.unwrap()).unwrap();
    assert!(text.starts_with("[exit 0]\nout\n[tools called from the command: ask ×1 (1 failed), config ×1 (1 failed), fetch ×1, nope ×1 (1 failed), rd ×1 (1 failed), wait ×1 (1 failed)]"), "{text}");
}

#[tokio::test(flavor = "current_thread")]
async fn external_label_from_first_nested_call_stops_next_unlabelled_allow() {
    let root = tmp("nested-taint");
    std::fs::create_dir_all(root.join("home")).unwrap();
    let home = Home {
        rules: vec![
            rule("fetch", "net:a.org", Class::Read, Permit::Allow),
            rule("ask", "net:b.org", Class::Read, Permit::Allow),
        ],
        ..Home::default()
    };
    std::fs::write(
        root.join("home").join(settings::HOME_FILE),
        serde_json::to_vec(&home).unwrap(),
    )
    .unwrap();
    let asked = ["fetch", "ask"];
    let cell = Rc::new(Fake {
        todo: RefCell::new(
            asked
                .iter()
                .zip(1u64..)
                .map(|(n, k)| (k, (*n).to_owned(), json!({})))
                .collect(),
        ),
        got: RefCell::default(),
        want: asked.len(),
        sequential: true,
        sent: std::cell::Cell::new(0),
    });
    let model = Scripted::new(vec![
        calls(vec![call("b1", "bash", json!({"command": "x"}))]),
        text("ok"),
    ]);
    let store = Rc::new(FsStore::open(root.join("store")).unwrap());
    let role = Role {
        name: RoleName("general".into()),
        system: "test".into(),
        extensions: vec!["nx".into()],
    };
    let h = Host::new(
        Rc::clone(&store),
        Rc::new(model),
        seal(),
        root.join("home"),
        vec![Rc::new(Ext)],
        vec![role],
    )
    .unwrap();
    let op = seal().operator(OperatorId("me".into()), RoleName("admin".into()));
    let start = Start {
        role: RoleName("general".into()),
        model: "m".into(),
        mode: Some(Mode::Normal),
        approver: Some(Approver::Human),
        workspace: root.join("ws"),
        front: Front::Interactive,
        cell: cell.clone(),
        cell_kind: "none",
    };
    let id = SessionId("s".into());
    h.start(&op, id.clone(), start).await.unwrap();
    h.run(
        &id,
        Some(Input::Operator(&op, vec![Part::Text("go".into())])),
    )
    .await
    .unwrap();

    let got = cell.got.borrow().clone();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!((got[0].1.as_str(), got[0].2), ("fetch {}", false));
    assert!(
        got[1].1.contains("needs a confirmation") && got[1].2,
        "{got:?}"
    );
    assert!(h.cards().is_empty());
}
