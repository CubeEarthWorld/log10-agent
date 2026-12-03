//! The loop and the gate, end to end over a real store, a scripted model and probe tools.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "tests"
)]

use crate::cell::{Cell, ExecCell};
use crate::host::{ApproveFn, Front, Host, Input, Role, Start};
use crate::settings::{self, ExecCap, Home};
use crate::shape::LIMIT;
use crate::store::{FsStore, Store};
use crate::testutil::{MemCell, Scripted, call, calls, seal, text, tmp};
use crate::tool::{Cx, Extension, Output, Tool};
use futures_util::future::LocalBoxFuture;
use log10_kernel::grant::Grant;
use log10_proto::{
    Admin, Approver, By, Callers, Choice, Class, Entry, Json, Labels, Mode, OperatorId, Outcome,
    Part, Pattern, Permit, RoleName, Rule, Scope, Seq, SessionId, Target, ToolSpec, Touch, TurnEnd,
};
use serde_json::{Value, json};
use std::cell::Cell as Flag;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// How many probe calls are running now, and the most at once.
#[derive(Default)]
struct Gauge {
    now: Flag<usize>,
    max: Flag<usize>,
}

/// `read`/`write` touch `cell:<path>`; `fetch` reads `net:<host>`; `config` commits `config:x`.
struct Probe {
    spec: ToolSpec,
    gauge: Rc<Gauge>,
}

fn spec(name: &str, retryable: bool) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        summary: format!("probe {name}"),
        schema: Json(r#"{"type":"object"}"#.into()),
        callers: Callers::Both,
        retryable,
        paths: vec!["path".into()],
    }
}

impl Tool for Probe {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, args: &Value) -> Vec<Touch> {
        let arg = |k: &str| args[k].as_str().unwrap_or_default().to_owned();
        let (target, class) = match self.spec.name.as_str() {
            "read" => (format!("cell:{}", arg("path")), Class::Read),
            "write" => (format!("cell:{}", arg("path")), Class::Change),
            "fetch" => (format!("net:{}", arg("host")), Class::Read),
            _ => ("config:x".to_owned(), Class::Commit),
        };
        vec![Touch {
            target: Target(target),
            class,
        }]
    }

    fn run<'a>(&'a self, args: Value, grants: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            assert_eq!(grants.len(), 1, "one grant per touch");
            let g = &self.gauge;
            g.now.set(g.now.get() + 1);
            g.max.set(g.max.get().max(g.now.get()));
            let ms = args["ms"].as_u64().unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            g.now.set(g.now.get() - 1);
            match self.spec.name.as_str() {
                "fetch" => Output::ok("x".repeat(100_000)),
                n => Output::ok(format!("{n} {}", args["path"])),
            }
        })
    }
}

struct Probes(Rc<Gauge>);

impl Extension for Probes {
    fn id(&self) -> &str {
        "probe"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        ["read", "write", "fetch", "config"]
            .into_iter()
            .map(|n| {
                Rc::new(Probe {
                    spec: spec(n, n == "read"),
                    gauge: Rc::clone(&self.0),
                }) as Rc<dyn Tool>
            })
            .collect()
    }
}

struct World {
    root: PathBuf,
    gauge: Rc<Gauge>,
}

impl World {
    fn new(tag: &str) -> Self {
        Self {
            root: tmp(tag),
            gauge: Rc::default(),
        }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn host(&self, model: Scripted) -> Host<FsStore, Scripted> {
        self.host_rc(Rc::new(model))
    }

    fn host_rc(&self, model: Rc<Scripted>) -> Host<FsStore, Scripted> {
        let store = Rc::new(FsStore::open(self.root.join("store")).unwrap());
        let ext: Rc<dyn Extension> = Rc::new(Probes(Rc::clone(&self.gauge)));
        let role = Role {
            name: RoleName("general".into()),
            system: "You are a test.".into(),
            extensions: vec!["probe".into()],
        };
        Host::new(store, model, seal(), self.home(), vec![ext], vec![role]).unwrap()
    }

    fn start(&self, mode: Option<Mode>, approver: Option<Approver>, front: Front) -> Start {
        self.start_in(mode, approver, front, Rc::new(MemCell::default()))
    }

    fn start_in(
        &self,
        mode: Option<Mode>,
        approver: Option<Approver>,
        front: Front,
        cell: Rc<dyn Cell>,
    ) -> Start {
        Start {
            role: RoleName("general".into()),
            model: "m".into(),
            mode,
            approver,
            workspace: self.root.join("ws"),
            front,
            cell,
            cell_kind: "none",
        }
    }
}

fn op() -> log10_kernel::seal::Operator {
    seal().operator(OperatorId("me".into()), RoleName("admin".into()))
}

fn sid() -> SessionId {
    SessionId("s".into())
}

fn hi(o: &log10_kernel::seal::Operator) -> Option<Input<'_>> {
    Some(Input::Operator(o, vec![Part::Text("go".into())]))
}

/// Runs a turn, answering every approval card with `choice` and `scope` as it appears.
async fn answering_with(
    h: &Host<FsStore, Scripted>,
    o: &log10_kernel::seal::Operator,
    choice: Choice,
    scope: Scope,
) -> TurnEnd {
    let answer = async {
        loop {
            let card = h.cards().into_iter().find(|c| !c.instances.is_empty());
            if let Some(c) = card {
                let i = &c.instances[0];
                h.answer(o, c.request.clone(), i.key.clone(), choice, scope)
                    .await
                    .unwrap();
            }
            tokio::task::yield_now().await;
        }
    };
    let id = sid();
    tokio::select! {
        r = h.run(&id, hi(o)) => r.unwrap(),
        () = answer => unreachable!(),
    }
}

fn answers_by(h: &Host<FsStore, Scripted>) -> Vec<By> {
    h.entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.admin() {
            Some(Admin::Answer { by, .. }) => Some(by.clone()),
            _ => None,
        })
        .collect()
}

/// The reviewer's requests among everything the model was sent, as debug text.
fn reviews(model: &Scripted) -> Vec<String> {
    model
        .requests
        .borrow()
        .iter()
        .filter(|r| r.system.starts_with("You review"))
        .map(|r| format!("{r:?}"))
        .collect()
}

/// Runs a turn, answering every card "allow for this session" as it appears.
async fn answering(h: &Host<FsStore, Scripted>, o: &log10_kernel::seal::Operator) -> TurnEnd {
    let answer = async {
        loop {
            if let Some(c) = h
                .cards()
                .into_iter()
                .rev()
                .find(|c| !c.instances.is_empty())
            {
                let i = &c.instances[0];
                assert!(!i.human && i.scopes.contains(&Scope::Session));
                h.answer(
                    o,
                    c.request.clone(),
                    i.key.clone(),
                    Choice::Allow,
                    Scope::Session,
                )
                .await
                .unwrap();
            }
            tokio::task::yield_now().await;
        }
    };
    let id = sid();
    tokio::select! {
        r = h.run(&id, hi(o)) => r.unwrap(),
        () = answer => unreachable!(),
    }
}

/// (call id, status, labels) of every Result, in log order.
fn results(h: &Host<FsStore, Scripted>) -> Vec<(String, Outcome, Labels)> {
    h.entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Result {
                call,
                status,
                labels,
                ..
            } => Some((call.0, status, labels)),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn calls_run_together_as_declared_and_commit_in_order() {
    let w = World::new("parallel");
    let round = calls(vec![
        call("r1", "read", json!({"path": "a", "ms": 60})),
        call("r2", "read", json!({"path": "b", "ms": 10})),
        // Clashes with r1 (same file, a change): a new group.
        call("w1", "write", json!({"path": "a", "ms": 10})),
        call("r3", "read", json!({"path": "c", "ms": 30})),
    ]);
    let h = w.host(Scripted::new(vec![round, text("ok")]));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    assert_eq!(h.run(&sid(), hi(&o)).await.unwrap(), TurnEnd::Done);
    assert_eq!(w.gauge.max.get(), 2, "two groups of two");
    let ids: Vec<String> = results(&h).into_iter().map(|r| r.0).collect();
    assert_eq!(ids, ["r1", "r2", "w1", "r3"]);
    // The next request carries every result: the log is the only state.
    let bodies = h.entries(&sid()).unwrap().len();
    assert!(bodies > 6);
}

#[tokio::test(flavor = "current_thread")]
async fn every_result_is_shaped_and_outside_data_is_labelled() {
    let w = World::new("shape");
    std::fs::create_dir_all(w.home()).unwrap();
    let allow = Rule {
        tool: Pattern::Exact("fetch".into()),
        target: Pattern::Exact("net:a.org".into()),
        class: Class::Read,
        args: vec![],
        labels: Labels::of(&["external"]),
        roles: vec![],
        value: Permit::Allow,
    };
    let home = Home {
        rules: vec![allow],
        ..Home::default()
    };
    std::fs::write(
        w.home().join(settings::HOME_FILE),
        serde_json::to_vec(&home).unwrap(),
    )
    .unwrap();
    let model = Scripted::new(vec![
        calls(vec![call("f1", "fetch", json!({"host": "a.org"}))]),
        text("ok"),
    ]);
    let h = w.host(model);
    let o = op();
    let cell = Rc::new(MemCell::default());
    h.start(
        &o,
        sid(),
        w.start_in(None, None, Front::Interactive, cell.clone()),
    )
    .await
    .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let r = results(&h);
    assert_eq!(r[0].1, Outcome::Ok);
    assert!(r[0].2.0.iter().any(|l| l.0 == "external"));
    assert_eq!(
        cell.spilled.borrow().values().next().map(String::len),
        Some(100_000)
    );
    let body = h.entries(&sid()).unwrap();
    let blob = body
        .iter()
        .find_map(|e| match e {
            Entry::Result { body, .. } => Some(*body),
            _ => None,
        })
        .unwrap();
    let store = FsStore::open(w.root.join("store")).unwrap();
    let text = store.get_blob(&blob).await.unwrap();
    assert!(text.len() <= LIMIT && text.len() > 1000);
}

#[tokio::test(flavor = "current_thread")]
async fn headless_refuses_every_confirmation() {
    let w = World::new("headless");
    let model = Scripted::new(vec![
        calls(vec![call("f1", "fetch", json!({"host": "a.org"}))]),
        text("ok"),
    ]);
    let h = w.host(model);
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Exec))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    assert_eq!(results(&h)[0].1, Outcome::Denied);
    assert!(h.cards().is_empty());
    assert_eq!(w.gauge.max.get(), 0, "the tool never ran");
}

#[tokio::test(flavor = "current_thread")]
async fn a_human_answer_is_logged_and_a_session_answer_holds() {
    let w = World::new("human");
    let fetch = || calls(vec![call("f", "fetch", json!({"host": "a.org"}))]);
    let model = Scripted::new(vec![fetch(), text("ok"), fetch(), text("ok")]);
    let h = w.host(model);
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(None, Some(Approver::Human), Front::Interactive),
    )
    .await
    .unwrap();
    // The first answer was given without `external`; once the fetched page is in the context it
    // lapses and the second fetch asks again; that answer holds under `external` from then on.
    assert_eq!(answering(&h, &o).await, TurnEnd::Done);
    assert_eq!(answering(&h, &o).await, TurnEnd::Done);
    let r = results(&h);
    assert_eq!((r[0].1, r[1].1), (Outcome::Ok, Outcome::Ok));
    let answers = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.admin(), Some(Admin::Answer { .. })))
        .count();
    assert_eq!(answers, 2);
    // A new host rebuilds the session answers from the log alone: no card, no approver.
    drop(h);
    let model = Scripted::new(vec![fetch(), text("ok")]);
    let h = w.host(model);
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    assert_eq!(results(&h)[2].1, Outcome::Ok);
}

#[tokio::test(flavor = "current_thread")]
async fn the_first_message_states_the_calls_rule_even_without_files_or_a_real_cell() {
    let w = World::new("calls");
    let h = w.host(Scripted::new(vec![]));
    h.start(&op(), sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    let Some(Entry::Said { parts, .. }) = h.entries(&sid()).unwrap().into_iter().find(|e| {
        matches!(
            e,
            Entry::Said {
                speaker: log10_proto::Speaker::System { .. },
                ..
            }
        )
    }) else {
        panic!("no first message");
    };
    assert!(
        matches!(&parts[0], Part::Text(t) if t.starts_with("<env>")),
        "{parts:?}"
    );
    assert_eq!(parts[1], Part::Text(crate::env::CALLS.to_owned()));
}

#[tokio::test(flavor = "current_thread")]
async fn the_mode_lives_in_the_log_only() {
    let w = World::new("mode");
    let fetch = || calls(vec![call("f", "fetch", json!({"host": "a.org"}))]);
    let h = w.host(Scripted::new(vec![]));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(Some(Mode::Full), None, Front::Interactive),
    )
    .await
    .unwrap();
    drop(h);
    // A new host, no mode given: the log says Full, so an outside read needs no one.
    let h = w.host(Scripted::new(vec![fetch(), text("ok")]));
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    assert_eq!(h.view(&sid()).unwrap().config.unwrap().mode, Mode::Full);
    h.run(&sid(), hi(&o)).await.unwrap();
    assert_eq!(results(&h)[0].1, Outcome::Ok);
    // A mode change tells the model with a System Said at the end.
    h.set(&o, &sid(), Mode::ReadOnly, Approver::None)
        .await
        .unwrap();
    let last = h.entries(&sid()).unwrap().pop().unwrap();
    assert!(matches!(last, Entry::Said { .. }), "{last:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn the_rules_behind_a_decision_stay_readable_after_the_file_changes() {
    let w = World::new("digest");
    std::fs::create_dir_all(w.home()).unwrap();
    let allow = Rule {
        tool: Pattern::Exact("fetch".into()),
        target: Pattern::Prefix("net:a.org".into()),
        class: Class::Read,
        args: vec![],
        labels: Labels::of(&["external"]),
        roles: vec![],
        value: Permit::Allow,
    };
    let file = w.home().join(settings::HOME_FILE);
    let home = Home {
        rules: vec![allow.clone()],
        ..Home::default()
    };
    std::fs::write(&file, serde_json::to_vec(&home).unwrap()).unwrap();
    let fetch = || calls(vec![call("f", "fetch", json!({"host": "a.org"}))]);
    let h = w.host(Scripted::new(vec![
        fetch(),
        text("ok"),
        fetch(),
        text("ok"),
    ]));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let at = h.entries(&sid()).unwrap().len();
    std::fs::write(&file, b"{}").unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let r = results(&h);
    assert_eq!((r[0].1, r[1].1), (Outcome::Ok, Outcome::Denied));
    // The Result names the rule that allowed it; the config in force then still holds its text.
    let rules = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .find_map(|e| match e {
            Entry::Result { rules, .. } if !rules.is_empty() => Some(rules),
            _ => None,
        })
        .unwrap();
    let then = h.settings_at(&sid(), at).await.unwrap();
    assert_eq!(rules, [log10_kernel::decide::digest(&allow)]);
    assert!(
        then.home
            .rules
            .iter()
            .any(|x| log10_kernel::decide::digest(x) == rules[0])
    );
    let now = h.entries(&sid()).unwrap().len();
    assert!(
        h.settings_at(&sid(), now)
            .await
            .unwrap()
            .home
            .rules
            .is_empty()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn exec_cannot_ask_for_more_than_the_home_cap() {
    let w = World::new("cap");
    let h = w.host(Scripted::new(vec![]));
    let o = op();
    let full = || w.start(Some(Mode::Full), None, Front::Exec);
    assert!(matches!(
        h.start(&o, sid(), full()).await,
        Err(crate::Error::Refused(_))
    ));
    assert!(matches!(
        h.start(&o, sid(), w.start(None, Some(Approver::Human), Front::Exec))
            .await,
        Err(crate::Error::Refused(_))
    ));
    h.start(&o, sid(), w.start(Some(Mode::Normal), None, Front::Exec))
        .await
        .unwrap();
    std::fs::create_dir_all(w.home()).unwrap();
    let home = Home {
        exec: ExecCap {
            mode: Mode::Full,
            approver: Approver::None,
        },
        ..Home::default()
    };
    std::fs::write(
        w.home().join(settings::HOME_FILE),
        serde_json::to_vec(&home).unwrap(),
    )
    .unwrap();
    h.start(&o, sid(), full()).await.unwrap();
    // An interactive front is not capped.
    h.start(
        &o,
        SessionId("t".into()),
        w.start(Some(Mode::Full), None, Front::Interactive),
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn floor_items_stay_with_a_person_even_in_full() {
    let w = World::new("floor");
    let cfg = || calls(vec![call("c", "config", json!({}))]);
    let h = w.host(Scripted::new(vec![cfg(), text("ok"), cfg(), text("ok")]));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(Some(Mode::Full), None, Front::Interactive),
    )
    .await
    .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    assert_eq!(results(&h)[0].1, Outcome::Denied, "no approver: refused");
    h.set(&o, &sid(), Mode::Full, Approver::Human)
        .await
        .unwrap();
    let answer = async {
        loop {
            if let Some(c) = h.cards().pop() {
                let i = &c.instances[0];
                assert!(i.human && i.scopes == [Scope::Once], "{i:?}");
                assert!(
                    h.answer(
                        &o,
                        c.request.clone(),
                        i.key.clone(),
                        Choice::Allow,
                        Scope::Always
                    )
                    .await
                    .is_err()
                );
                h.answer(
                    &o,
                    c.request.clone(),
                    i.key.clone(),
                    Choice::Allow,
                    Scope::Once,
                )
                .await
                .unwrap();
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    let id = sid();
    let (r, ()) = tokio::join!(h.run(&id, hi(&o)), answer);
    r.unwrap();
    assert_eq!(results(&h)[1].1, Outcome::Ok);
}

#[tokio::test(flavor = "current_thread")]
async fn a_developer_function_answers_as_its_operator() {
    let w = World::new("devfn");
    let f: ApproveFn = Rc::new(|c, i| {
        let dev = seal().operator(OperatorId("app".into()), RoleName("admin".into()));
        Some(dev.answer(c.request.clone(), i.key.clone(), Choice::Deny, Scope::Once))
    });
    let model = Scripted::new(vec![
        calls(vec![call("f", "fetch", json!({"host": "a.org"}))]),
        text("ok"),
    ]);
    let h = w.host(model).with_approver(f);
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(None, Some(Approver::Developer), Front::Interactive),
    )
    .await
    .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    assert_eq!(results(&h)[0].1, Outcome::Denied);
    assert!(h.cards().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn a_restart_reruns_retryable_calls_and_closes_the_rest_as_unknown() {
    let w = World::new("recover");
    let h = w.host(Scripted::new(vec![]));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    drop(h);
    let store = FsStore::open(w.root.join("store")).unwrap();
    let turn = Entry::Turn {
        text: String::new(),
        reasoning: vec![],
        calls: vec![
            call("r", "read", json!({"path": "a"})),
            call("w", "write", json!({"path": "a"})),
        ],
        usage: Default::default(),
        model: "m".into(),
    };
    store.append(&sid(), &turn).await.unwrap();
    drop(store);
    let h = w.host(Scripted::new(vec![]));
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    let r = results(&h);
    assert_eq!(
        r.iter().map(|x| (x.0.as_str(), x.1)).collect::<Vec<_>>(),
        [("r", Outcome::Ok), ("w", Outcome::Unknown)]
    );
    assert_eq!(
        h.entries(&sid()).unwrap().len(),
        FsStore::open(w.root.join("store"))
            .unwrap()
            .read(&sid(), Seq(0))
            .await
            .unwrap()
            .len()
    );
}

/// A tool that forwards to the cell's `read`, over the real executor protocol.
struct CellRead(ToolSpec);

impl Tool for CellRead {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn touches(&self, args: &Value) -> Vec<Touch> {
        vec![Touch {
            target: Target(format!("cell:{}", args["path"].as_str().unwrap_or(""))),
            class: Class::Read,
        }]
    }

    fn run<'a>(&'a self, args: Value, _: Vec<Grant>, cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move { Output::from_cell(cx.cell.run("read", args, cx.cancel).await) })
    }
}

struct CellExt;

impl Extension for CellExt {
    fn id(&self) -> &str {
        "files"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        vec![Rc::new(CellRead(spec("cat", true)))]
    }
}

#[tokio::test(flavor = "current_thread")]
async fn tools_reach_the_cell_executor_over_its_protocol() {
    let w = World::new("exec");
    let ws = w.root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("a.txt"), "hello cell").unwrap();
    let (host_end, cell_end) = tokio::io::duplex(1 << 16);
    let (cr, cw) = tokio::io::split(cell_end);
    let tools = log10_cell::Tools::new(&ws, ".log10/spool", log10_cell::Shell::detect());
    let server = tokio::spawn(log10_cell::exec::serve(cr, cw, tools));
    let (hr, hw) = tokio::io::split(host_end);
    let cell = Rc::new(ExecCell::new(
        log10_cell::exec::Client::new(hr, hw),
        ws.clone(),
    ));
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let model = Scripted::new(vec![
        calls(vec![call("c", "cat", json!({"path": "a.txt"}))]),
        text("ok"),
    ]);
    let role = Role {
        name: RoleName("general".into()),
        system: "s".into(),
        extensions: vec!["files".into()],
    };
    let h = Host::new(
        store,
        Rc::new(model),
        seal(),
        w.home(),
        vec![Rc::new(CellExt)],
        vec![role],
    )
    .unwrap();
    let o = op();
    h.start(&o, sid(), w.start_in(None, None, Front::Interactive, cell))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let r = results(&h);
    assert_eq!(r[0].1, Outcome::Ok);
    drop(h);
    server.abort();
}

/// Unit H4: the Host's core names no tool. Every tool comes from an extension; the bridge's own
/// `tool_search`/`tool_call` are the only names the core knows.
#[test]
fn no_tool_names_in_host_production_code() {
    const NAMES: &[&str] = &[
        "read",
        "edit",
        "write",
        "bash",
        "grep",
        "glob",
        "spawn",
        "send",
        "ask",
        "fetch",
        "web_fetch",
        "web_search",
        "schedule",
        "recall",
        "note",
        "browser",
        "desktop",
        "use",
        "resume",
        "branch",
        "compact",
    ];
    fn files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                files(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut all = Vec::new();
    files(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut all,
    );
    let mut hits = Vec::new();
    for p in all {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with("tests.rs") || name == "testutil.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap();
        let prod = text.split("#[cfg(test)]").next().unwrap();
        for n in NAMES {
            let lit = format!("\"{n}\"");
            // A JSON key (`"note": ...`) is not a tool name.
            let as_value = prod.match_indices(&lit).any(|(i, _)| {
                let after = prod.get(i + lit.len()..).unwrap_or_default().trim_start();
                !after.starts_with(':')
            });
            if as_value {
                hits.push(format!("{name}: {lit}"));
            }
        }
    }
    assert!(hits.is_empty(), "tool names in the host core: {hits:?}");
}

fn bare_host(w: &World, model: Rc<Scripted>, roles: Vec<Role>) -> Host<FsStore, Scripted> {
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let ext: Rc<dyn Extension> = Rc::new(Probes(Rc::clone(&w.gauge)));
    Host::new(store, model, seal(), w.home(), vec![ext], roles).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn a_host_without_extensions_is_a_conversation() {
    let w = World::new("bare");
    let model = Rc::new(Scripted::new(vec![text("hello")]));
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let role = Role {
        name: RoleName("general".into()),
        system: "s".into(),
        extensions: vec![],
    };
    let h = Host::new(
        store,
        Rc::clone(&model),
        seal(),
        w.home(),
        vec![],
        vec![role],
    )
    .unwrap();
    let o = op();
    let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    h.start(&o, sid(), s).await.unwrap();
    assert_eq!(h.run(&sid(), hi(&o)).await.unwrap(), TurnEnd::Done);
    assert!(model.requests.borrow()[0].tools.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn one_host_runs_roles_with_different_tools() {
    let w = World::new("roles");
    let model = Rc::new(Scripted::new(vec![
        text("a"),
        calls(vec![call("r", "read", json!({"path": "a"}))]),
        text("b"),
    ]));
    let role = |n: &str, ext: &[&str]| Role {
        name: RoleName(n.into()),
        system: n.into(),
        extensions: ext.iter().map(|x| (*x).to_owned()).collect(),
    };
    let h = bare_host(
        &w,
        Rc::clone(&model),
        vec![role("chat", &[]), role("code", &["probe"])],
    );
    let o = op();
    let mut chat = w.start(None, None, Front::Interactive);
    chat.role = RoleName("chat".into());
    h.start(&o, SessionId("c".into()), chat).await.unwrap();
    let mut code = w.start(None, None, Front::Interactive);
    code.role = RoleName("code".into());
    h.start(&o, sid(), code).await.unwrap();
    let c = SessionId("c".into());
    h.run(&c, Some(Input::Operator(&o, vec![Part::Text("x".into())])))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let reqs = model.requests.borrow();
    assert!(reqs[0].tools.is_empty());
    assert_eq!(reqs[1].tools.len(), 4);
    assert_eq!(results(&h)[0].1, Outcome::Ok);
}

#[tokio::test(flavor = "current_thread")]
async fn reviewer_answers_an_outside_call_once_and_adds_no_rule() {
    let w = World::new("reviewer");
    let h = w.host(Scripted::new(vec![
        calls(vec![call("c1", "fetch", json!({"host": "a.org"}))]),
        text("allow"),
        calls(vec![call("c2", "fetch", json!({"host": "a.org"}))]),
        text("deny"),
        text("done"),
    ]));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(None, Some(Approver::Reviewer), Front::Interactive),
    )
    .await
    .unwrap();
    assert_eq!(h.run(&sid(), hi(&o)).await.unwrap(), TurnEnd::Done);
    let r = results(&h);
    assert_eq!(r[0].1, Outcome::Ok);
    // The same call asked again: a reviewer answer is spent on its one instance.
    assert_eq!(r[1].1, Outcome::Denied);
    let answers: Vec<(By, Scope)> = h
        .entries(&sid())
        .unwrap()
        .iter()
        .filter_map(|e| match e.admin() {
            Some(Admin::Answer { by, scope, .. }) => Some((by.clone(), *scope)),
            _ => None,
        })
        .collect();
    assert_eq!(answers.len(), 2);
    assert!(
        answers
            .iter()
            .all(|(by, scope)| matches!(by, By::Reviewer { .. }) && *scope == Scope::Once)
    );
    // No rule was added anywhere.
    assert!(settings::load_home(&w.home()).unwrap().rules.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn reviewer_does_not_answer_an_internal_write() {
    let w = World::new("reviewer-in");
    // An Ask rule makes the internal write ask; without it Normal mode allows it outright.
    std::fs::create_dir_all(w.home()).unwrap();
    let home = Home {
        rules: vec![Rule {
            tool: Pattern::Exact("write".into()),
            target: Pattern::Exact("cell:a".into()),
            class: Class::Change,
            args: Vec::new(),
            labels: Labels::default(),
            roles: Vec::new(),
            value: Permit::Ask,
        }],
        ..Home::default()
    };
    std::fs::write(
        w.home().join(settings::HOME_FILE),
        serde_json::to_vec(&home).unwrap(),
    )
    .unwrap();
    let h = w.host(Scripted::new(vec![
        calls(vec![call("c1", "write", json!({"path": "a"}))]),
        text("done"),
    ]));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(None, Some(Approver::Reviewer), Front::Interactive),
    )
    .await
    .unwrap();
    // The write goes to a person, who refuses it here; the reviewer never sees it.
    assert_eq!(
        answering_with(&h, &o, Choice::Deny, Scope::Once).await,
        TurnEnd::Done
    );
    assert_eq!(results(&h)[0].1, Outcome::Denied);
    assert!(matches!(answers_by(&h).as_slice(), [By::Operator { .. }]));
}

#[tokio::test(flavor = "current_thread")]
async fn the_reviewer_sees_what_the_person_said_and_the_call_never_results_or_model_text() {
    let w = World::new("reviewer-sees");
    let mut first = vec![crate::model::Event::Text("MODEL_SECRET_TEXT".into())];
    first.extend(calls(vec![call(
        "r1",
        "read",
        json!({"path": "RESULT_SECRET"}),
    )]));
    let model = Rc::new(Scripted::new(vec![
        first,
        calls(vec![call(
            "f1",
            "fetch",
            json!({"host": "a.org", "q": "ARG"}),
        )]),
        text("allow"),
        text("done"),
    ]));
    let h = w.host_rc(Rc::clone(&model));
    let o = op();
    let start = w.start(None, Some(Approver::Reviewer), Front::Interactive);
    h.start(&o, sid(), start).await.unwrap();
    assert_eq!(h.run(&sid(), hi(&o)).await.unwrap(), TurnEnd::Done);
    assert_eq!(
        results(&h)[1].1,
        Outcome::Ok,
        "the reviewer allowed the fetch"
    );
    let r = reviews(&model);
    assert_eq!(r.len(), 1);
    // The Result body of r1 is "read \"RESULT_SECRET\"": not one byte of it, nor of the text.
    assert!(
        !r[0].contains("MODEL_SECRET") && !r[0].contains("RESULT_SECRET"),
        "{}",
        r[0]
    );
    assert!(r[0].contains("go") && r[0].contains("net:a.org") && r[0].contains("ARG"));
    assert!(r[0].contains("tools: []"), "the reviewer has no tools");
    // Its round is charged to the session, so to the run.
    let charged =
        h.entries(&sid()).unwrap().iter().any(
            |e| matches!(e.admin(), Some(Admin::Charge { by, .. }) if by.starts_with("reviewer")),
        );
    assert!(charged);
    assert!(matches!(answers_by(&h).as_slice(), [By::Reviewer { .. }]));
}

#[tokio::test(flavor = "current_thread")]
async fn three_reviewer_denials_in_a_row_hand_the_rest_to_a_person() {
    let w = World::new("reviewer-tired");
    let f = |id: &str| calls(vec![call(id, "fetch", json!({"host": "a.org"}))]);
    let model = Rc::new(Scripted::new(vec![
        f("f1"),
        text("deny: not asked for"),
        f("f2"),
        text("deny"),
        f("f3"),
        text("nonsense"),
        f("f4"),
        text("done"),
    ]));
    let h = w.host_rc(Rc::clone(&model));
    let o = op();
    let start = w.start(None, Some(Approver::Reviewer), Front::Interactive);
    h.start(&o, sid(), start).await.unwrap();
    // The person answers only what is left to them once the reviewer has had its three.
    let person = async {
        loop {
            let card = h.cards().into_iter().find(|c| !c.instances.is_empty());
            if let (Some(c), 3) = (card, results(&h).len()) {
                let k = c.instances[0].key.clone();
                h.answer(&o, c.request, k, Choice::Allow, Scope::Once)
                    .await
                    .unwrap();
            }
            tokio::task::yield_now().await;
        }
    };
    let s = sid();
    let end = tokio::select! {
        r = h.run(&s, hi(&o)) => r.unwrap(),
        () = person => unreachable!(),
    };
    assert_eq!(end, TurnEnd::Done);
    assert_eq!(reviews(&model).len(), 3, "no fourth review");
    let st: Vec<Outcome> = results(&h).into_iter().map(|r| r.1).collect();
    assert_eq!(
        st,
        [
            Outcome::Denied,
            Outcome::Denied,
            Outcome::Denied,
            Outcome::Ok
        ]
    );
    let by = answers_by(&h);
    assert_eq!(by.len(), 4, "{by:?} {st:?}");
    assert!(
        by[..3].iter().all(|b| matches!(b, By::Reviewer { .. })),
        "{by:?}"
    );
    assert!(
        matches!(by[3], By::Operator { .. }),
        "the fourth went to a person"
    );
    // The denial's reason reaches the agent in the call's result.
    let bodies = model.bodies.borrow().concat().join("\n");
    assert!(
        bodies.contains("denied by the reviewer: not asked for"),
        "{bodies}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn floor_items_never_reach_the_reviewer() {
    let w = World::new("reviewer-floor");
    let model = Rc::new(Scripted::new(vec![
        calls(vec![call("c1", "config", json!({}))]),
        text("done"),
    ]));
    let h = w.host_rc(Rc::clone(&model));
    let o = op();
    let start = w.start(
        Some(Mode::Full),
        Some(Approver::Reviewer),
        Front::Interactive,
    );
    h.start(&o, sid(), start).await.unwrap();
    assert_eq!(
        answering_with(&h, &o, Choice::Allow, Scope::Once).await,
        TurnEnd::Done
    );
    assert!(reviews(&model).is_empty());
    assert!(matches!(answers_by(&h).as_slice(), [By::Operator { .. }]));
}

#[tokio::test(flavor = "current_thread")]
async fn a_failure_card_goes_when_the_person_speaks_or_dismisses_it() {
    let w = World::new("notices");
    let h = w.host(Scripted::new(vec![text("ok"), text("ok")]));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    let failed = Ok(TurnEnd::Failed {
        message: "model: 500".into(),
    });
    h.after_turn(&sid(), &failed).await;
    let cards = h.cards();
    assert!(
        matches!(&cards[..], [c] if matches!(&c.kind, log10_proto::CardKind::Failure { what, .. } if what == "model: 500"))
    );
    h.run(&sid(), hi(&o)).await.unwrap();
    assert!(h.cards().is_empty(), "speaking clears it");
    h.after_turn(&sid(), &failed).await;
    let r = h.cards()[0].request.clone();
    h.answer(
        &o,
        r,
        log10_proto::InstanceKey(String::new()),
        Choice::Deny,
        Scope::Once,
    )
    .await
    .unwrap();
    assert!(h.cards().is_empty(), "an answer dismisses it");
}

#[tokio::test(flavor = "current_thread")]
async fn the_settings_topic_lists_the_models() {
    let w = World::new("models");
    let h = w.host(Scripted::new(vec![]));
    let v = h.settings_view().unwrap();
    assert!(v.models.iter().any(|m| m == "claude-sonnet-5-5"));
}

fn role(system: &str, ext: &[&str]) -> Role {
    Role {
        name: RoleName("general".into()),
        system: system.into(),
        extensions: ext.iter().map(|x| (*x).to_owned()).collect(),
    }
}

/// H5: the fixed part of a role is measured per wire format when the Host is built, and a role
/// over the budget cannot be registered.
#[test]
fn a_role_over_the_fixed_prefix_budget_is_refused_in_every_format() {
    let w = World::new("prefix");
    let model = Rc::new(Scripted::new(vec![]));
    let ok = |sys: &str| {
        let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
        let ext: Rc<dyn Extension> = Rc::new(Probes(Rc::clone(&w.gauge)));
        Host::new(
            store,
            Rc::clone(&model),
            seal(),
            w.home(),
            vec![ext],
            vec![role(sys, &["probe"])],
        )
    };
    ok(&"x".repeat(4_000)).unwrap();
    let e = ok(&"x".repeat(6_100)).err().expect("over budget");
    assert!(
        matches!(&e, crate::Error::Config(m) if m.contains("6000")),
        "{e}"
    );
    // Every format counts the same fixed part, none of them over the limit for a small role.
    let tools = vec![json!({"name": "t", "description": "d", "input_schema": {"type": "object"}})];
    for (f, n) in crate::model::fixed_bytes("sys", &tools) {
        assert!(n > 0 && n < crate::host::PREFIX_LIMIT, "{f:?} {n}");
    }
}

/// A one-model table with a window small enough for the tests to cross.
fn small_window(w: &World, window: u64) {
    std::fs::create_dir_all(w.home()).unwrap();
    std::fs::write(
        w.home().join("models.toml"),
        format!("[models.m]\nwindow = {window}\n"),
    )
    .unwrap();
}

fn folds(h: &Host<FsStore, Scripted>) -> Vec<String> {
    h.entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Fold { summary } => Some(summary),
            _ => None,
        })
        .collect()
}

async fn say(h: &Host<FsStore, Scripted>, o: &log10_kernel::seal::Operator, t: &str) -> TurnEnd {
    let i = Some(Input::Operator(o, vec![Part::Text(t.into())]));
    h.run(&sid(), i).await.unwrap()
}

/// H5: compaction starts from the model's window (three quarters of it), is a normal request
/// plus one instruction, and happens before the new message enters the log.
#[tokio::test(flavor = "current_thread")]
async fn the_log_is_folded_when_the_request_reaches_the_models_window() {
    let w = World::new("fold");
    small_window(&w, 1_000); // folds at 750 tokens = 2,250 bytes
    let model = Rc::new(Scripted::new(vec![text("a"), text("SUMMARY"), text("b")]));
    let h = bare_host(&w, Rc::clone(&model), vec![role("s", &[])]);
    let o = op();
    let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    h.start(&o, sid(), s).await.unwrap();
    assert_eq!(say(&h, &o, &"x".repeat(600)).await, TurnEnd::Done);
    assert!(folds(&h).is_empty(), "a small request is not folded");
    assert_eq!(say(&h, &o, &"y".repeat(2_000)).await, TurnEnd::Done);
    assert_eq!(folds(&h), ["[summary of earlier work]\nSUMMARY"]);
    let reqs = model.requests.borrow();
    assert_eq!(reqs.len(), 3);
    // The summary request is the previous request's projection (plus the turn) and the ask.
    let (first, ask) = (&reqs[0], &reqs[1]);
    assert_eq!((&ask.system, &ask.tools), (&first.system, &first.tools));
    assert_eq!(ask.messages.len(), first.messages.len() + 2);
    assert!(matches!(
        ask.messages.last().and_then(|m| m.parts.first()),
        Some(log10_kernel::project::Part::Text(t)) if t.starts_with("Summarize this session")
    ));
    // After the fold the model reads the summary, then the new message verbatim.
    let last = &reqs[2].messages;
    assert_eq!(last.len(), 3, "env, summary, the new message");
    assert!(matches!(
        &last[2].parts[0],
        log10_kernel::project::Part::Text(t) if t.len() == 2_000
    ));
}

/// H5: a refusal for length folds once and the round is asked again.
#[tokio::test(flavor = "current_thread")]
async fn a_too_long_refusal_folds_once_and_the_round_is_asked_again() {
    let w = World::new("toolong");
    let model = Rc::new(Scripted::new(vec![text("SUM"), text("answer")]));
    model.too_long.set(1);
    let h = bare_host(&w, Rc::clone(&model), vec![role("s", &[])]);
    let o = op();
    let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    h.start(&o, sid(), s).await.unwrap();
    assert_eq!(say(&h, &o, "hello").await, TurnEnd::Done);
    // S5: marked, and a forced fold keeps the first request verbatim.
    assert_eq!(
        folds(&h),
        ["[summary of earlier work]\nSUM\n[the first request, verbatim]\nhello"]
    );
    let turns = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e, Entry::Turn { text, .. } if text == "answer"))
        .count();
    assert_eq!(turns, 1);
}

/// H6: the model's text reaches subscribers as `Partial` while it streams, and every change of
/// a topic carries the next number of that topic.
#[tokio::test(flavor = "current_thread")]
async fn partial_text_and_numbered_deltas_reach_subscribers() {
    use log10_proto::Event;
    let w = World::new("bus");
    let model = Rc::new(Scripted::new(vec![text("streamed")]));
    let h = bare_host(&w, model, vec![role("s", &[])]);
    let o = op();
    let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    let mut rx = h.subscribe();
    h.start(&o, sid(), s).await.unwrap();
    say(&h, &o, "go").await;
    let topic = log10_proto::Topic::Session(sid());
    let (mut seqs, mut partial) = (Vec::new(), false);
    while let Ok(ev) = rx.try_recv() {
        match ev {
            Event::Delta { topic: t, seq, .. } if t == topic => seqs.push(seq.0),
            Event::Partial { text, .. } => partial |= text == "streamed",
            _ => {}
        }
    }
    assert!(partial, "no Partial");
    let want: Vec<u64> = (1..=seqs.len() as u64).collect();
    assert!(seqs.len() >= 3 && seqs == want, "{seqs:?}");
    assert_eq!(h.topic_seq(&topic).0, *seqs.last().unwrap());
}

async fn go(
    h: &Host<FsStore, Scripted>,
    o: &log10_kernel::seal::Operator,
    id: &SessionId,
) -> Result<TurnEnd, crate::Error> {
    h.run(id, Some(Input::Operator(o, vec![Part::Text("go".into())])))
        .await
}

/// H6 / H1: two `exec`s side by side (each its own Host over the same home) run different
/// sessions at once; the same session has one writer.
#[tokio::test(flavor = "current_thread")]
async fn two_hosts_share_a_home_one_writer_per_session() {
    let w = World::new("twohosts");
    let mk = || bare_host(&w, Rc::new(Scripted::new(vec![])), vec![role("s", &[])]);
    let (a, b) = (mk(), mk());
    let o = op();
    let none = || Rc::new(crate::cell::NoCell);
    let (sa, sb) = (SessionId("a".into()), SessionId("b".into()));
    for (h, id) in [(&a, &sa), (&b, &sb)] {
        let s = w.start_in(None, None, Front::Exec, none());
        h.start(&o, id.clone(), s).await.unwrap();
    }
    let (ra, rb) = tokio::join!(go(&a, &o, &sa), go(&b, &o, &sb));
    assert_eq!((ra.unwrap(), rb.unwrap()), (TurnEnd::Done, TurnEnd::Done));
    // The other Host starts the same session (reading is allowed) but cannot write to it.
    let s = w.start_in(None, None, Front::Exec, none());
    b.start(&o, sa.clone(), s).await.ok();
    let e = go(&b, &o, &sa).await.expect_err("a second writer");
    assert!(matches!(e, crate::Error::Locked(_)), "{e}");
}

/// H6: only the resident Host runs schedules, and it lives while anything needs it.
#[tokio::test(flavor = "current_thread")]
async fn only_the_resident_host_runs_schedules_and_it_lives_while_needed() {
    let w = World::new("resident");
    let h = bare_host(&w, Rc::new(Scripted::new(vec![])), vec![role("s", &[])]);
    assert!(
        !h.runs_schedules() && !h.keeps_alive(true),
        "a Host of its own owns no schedules"
    );
    h.set_resident(true);
    assert!(h.runs_schedules());
    assert!(!h.keeps_alive(false), "idle: may exit");
    assert!(h.keeps_alive(true), "a schedule keeps it");
    h.front_joined(true);
    assert!(h.keeps_alive(false), "a connected front keeps it");
    h.front_joined(false);
    assert!(!h.keeps_alive(false));
}

/// §3.13 item 2: reasoning of earlier turns is not sent again; the switch turns that off.
#[tokio::test(flavor = "current_thread")]
async fn reasoning_is_resent_only_for_the_loop_in_progress() {
    use crate::model::{Event as ME, Stop};
    use log10_kernel::project::Part as KP;
    let with = |reasoning: ME| vec![reasoning, ME::Text("a".into()), ME::Stop(Stop::EndTurn)];
    let sent = |minimal: bool| async move {
        let w = World::new("reasoning");
        let model = Rc::new(Scripted::new(vec![
            with(ME::Reasoning(r#"{"r":1}"#.into())),
            text("b"),
        ]));
        let h = bare_host(&w, Rc::clone(&model), vec![role("s", &[])]).with_ablation(minimal, true);
        let o = op();
        let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
        h.start(&o, sid(), s).await.unwrap();
        say(&h, &o, "one").await;
        say(&h, &o, "two").await;
        let reqs = model.requests.borrow();
        reqs[1]
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter(|p| matches!(p, KP::Reasoning(_)))
            .count()
    };
    assert_eq!(sent(true).await, 0);
    assert_eq!(sent(false).await, 1);
}

/// The groups one response ran in are announced: independent calls form one group, a write
/// and a read of the same file two.
#[tokio::test(flavor = "current_thread")]
async fn each_response_announces_how_many_groups_its_calls_ran_in() {
    use log10_proto::Event;
    let w = World::new("groups");
    let model = Rc::new(Scripted::new(vec![
        calls(vec![
            call("a", "read", json!({"path": "x"})),
            call("b", "read", json!({"path": "y"})),
        ]),
        calls(vec![
            call("c", "write", json!({"path": "x"})),
            call("d", "read", json!({"path": "x"})),
        ]),
        text("done"),
    ]));
    let h = {
        let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
        let ext: Rc<dyn Extension> = Rc::new(Probes(Rc::clone(&w.gauge)));
        Host::new(
            store,
            model,
            seal(),
            w.home(),
            vec![ext],
            vec![role("t", &["probe"])],
        )
        .unwrap()
    };
    let o = op();
    let mut rx = h.subscribe();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    say(&h, &o, "go").await;
    let mut seen = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let Event::Groups { calls, groups, .. } = ev {
            seen.push((calls, groups));
        }
    }
    assert_eq!(seen, [(2, 1), (2, 2)]);
}

/// §3.13 item 7: at a compaction the summarizer sees a trace for an output whose call was made
/// again later; the switch turns that off. The log is untouched either way.
#[tokio::test(flavor = "current_thread")]
async fn stale_outputs_are_traces_in_the_summary_request() {
    let bodies = |prune: bool| async move {
        let w = World::new("prune");
        small_window(&w, 4_000); // folds at 9,000 bytes
        let path = "a".repeat(1_500);
        let model = Rc::new(Scripted::new(vec![
            calls(vec![call("c1", "read", json!({"path": path}))]),
            calls(vec![call("c2", "read", json!({"path": path}))]),
            text("ok"),
            text("SUM"),
            text("z"),
        ]));
        let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
        let ext: Rc<dyn Extension> = Rc::new(Probes(Rc::clone(&w.gauge)));
        let h = Host::new(
            store,
            Rc::clone(&model),
            seal(),
            w.home(),
            vec![ext],
            vec![role("t", &["probe"])],
        )
        .unwrap()
        .with_ablation(true, prune);
        let o = op();
        h.start(&o, sid(), w.start(None, None, Front::Interactive))
            .await
            .unwrap();
        say(&h, &o, "first").await;
        say(&h, &o, &"q".repeat(3_000)).await;
        assert_eq!(folds(&h), ["[summary of earlier work]\nSUM"]);
        let all = results(&h).len();
        assert_eq!(all, 2, "the log keeps both results");
        model.bodies.take().swap_remove(3)
    };
    let on = bodies(true).await;
    assert!(
        on[0].starts_with("[output omitted") && on[1].starts_with("read"),
        "{on:?}"
    );
    let off = bodies(false).await;
    assert!(off.iter().all(|b| b.starts_with("read")), "{off:?}");
}

/// The System notes of the session, in log order.
fn notes(h: &Host<FsStore, Scripted>) -> Vec<String> {
    h.entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Said {
                speaker: log10_proto::Speaker::System { from },
                parts,
                ..
            } if from == "host" => parts.into_iter().find_map(|p| match p {
                Part::Text(t) => Some(t),
                _ => None,
            }),
            _ => None,
        })
        .collect()
}

/// C7 on Windows: a changed `.git/config` found at turn start stops the cell (its executor
/// process is killed), is restored, and the session is told.
#[cfg(windows)]
#[tokio::test(flavor = "current_thread")]
async fn a_changed_git_config_stops_the_cell_and_is_restored() {
    let w = World::new("gitguard");
    let ws = w.root.join("ws");
    std::fs::create_dir_all(ws.join(".git").join("hooks")).unwrap();
    std::fs::write(ws.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(ws.join(".git").join("config"), "[core]\n").unwrap();
    // Any process stands in for the executor: `stop` must kill it before restoring.
    let mut child = tokio::process::Command::new("cmd")
        .args(["/c", "pause"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let stdin = child.stdin.take();
    let (host_end, cell_end) = tokio::io::duplex(1 << 16);
    let (cr, cw) = tokio::io::split(cell_end);
    let tools = log10_cell::Tools::new(&ws, ".log10/out", log10_cell::Shell::detect());
    tokio::spawn(log10_cell::exec::serve(cr, cw, tools));
    let (hr, hw) = tokio::io::split(host_end);
    let cell = ExecCell::new(log10_cell::exec::Client::new(hr, hw), ws.clone()).with_stop(
        Box::new(move || Box::pin(log10_cell::exec::stop_executor(child))),
    );
    let h = w.host(Scripted::default());
    let o = op();
    h.start(
        &o,
        sid(),
        w.start_in(None, None, Front::Interactive, Rc::new(cell)),
    )
    .await
    .unwrap();
    std::fs::write(ws.join(".git").join("config"), "[core]\nfsmonitor = evil\n").unwrap();
    std::fs::write(ws.join(".git").join("hooks").join("pre-commit"), "evil").unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(ws.join(".git").join("config")).unwrap(),
        "[core]\n"
    );
    assert!(!ws.join(".git").join("hooks").join("pre-commit").exists());
    let n = notes(&h);
    assert!(
        n.iter().any(|t| t.contains("stopped this session's cell")),
        "{n:?}"
    );
    let alive = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid.unwrap())])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&alive.stdout).contains("cmd.exe"));
    drop(stdin);
}

/// A cell that cannot prove it stopped is never restored behind: the change is reported.
#[tokio::test(flavor = "current_thread")]
async fn a_cell_that_cannot_stop_is_not_restored_and_the_session_is_warned() {
    let w = World::new("gitguard-nostop");
    let ws = w.root.join("ws");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::write(ws.join(".git").join("config"), "[core]\n").unwrap();
    let h = w.host(Scripted::default());
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    std::fs::write(ws.join(".git").join("config"), "[core]\nhooksPath = x\n").unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    assert!(
        std::fs::read_to_string(ws.join(".git").join("config"))
            .unwrap()
            .contains("hooksPath")
    );
    let n = notes(&h);
    assert!(
        n.iter().any(|t| t.contains("could not be restored")),
        "{n:?}"
    );
    // It keeps warning until someone fixes it.
    h.check_git(&sid()).await.unwrap();
    assert_eq!(notes(&h).len(), n.len() + 1);
}

/// Tools for the `/name` tests: two only a person may call (a read of `net:x`, and a commit),
/// and one deferred tool for the model.
struct Ops;

struct OpTool {
    spec: ToolSpec,
    class: Class,
    exposure: log10_proto::Exposure,
}

impl Tool for OpTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        vec![Touch {
            target: Target("net:x".into()),
            class: self.class,
        }]
    }

    fn run<'a>(&'a self, _: Value, _: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        let n = self.spec.name.clone();
        Box::pin(async move { Output::ok(format!("{n} ran")) })
    }

    fn exposure(&self) -> log10_proto::Exposure {
        self.exposure
    }

    /// `lazy` stands for a skill: its result is instructions for the model.
    fn prompts(&self) -> bool {
        self.spec.name == "lazy"
    }
}

impl Extension for Ops {
    fn id(&self) -> &str {
        "ops"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let mk = |name: &str, callers, class, exposure| {
            Rc::new(OpTool {
                spec: ToolSpec {
                    callers,
                    ..spec(name, false)
                },
                class,
                exposure,
            }) as Rc<dyn Tool>
        };
        use log10_proto::Exposure::{Deferred, Direct};
        vec![
            mk("netread", Callers::Operator, Class::Read, Direct),
            mk("seal", Callers::Operator, Class::Commit, Direct),
            mk("lazy", Callers::Both, Class::Read, Deferred),
        ]
    }
}

fn ops_host(w: &World, model: Rc<Scripted>) -> Host<FsStore, Scripted> {
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let ext: Rc<dyn Extension> = Rc::new(Ops);
    Host::new(
        store,
        model,
        seal(),
        w.home(),
        vec![ext],
        vec![role("t", &["ops"])],
    )
    .unwrap()
}

/// E3: a bare `/name` is the person's own call: their answer stands for the confirmation (so a
/// headless approver does not refuse it), a commit is still asked, the result is a Said the model
/// sees, and no model round happens. The model calling the same tool is refused.
#[tokio::test(flavor = "current_thread")]
async fn a_bare_slash_runs_as_the_operator_through_the_gate() {
    let w = World::new("slash");
    let model = Rc::new(Scripted::new(vec![calls(vec![call(
        "m1",
        "netread",
        json!({}),
    )])]));
    let h = ops_host(&w, Rc::clone(&model));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(None, Some(Approver::None), Front::Interactive),
    )
    .await
    .unwrap();
    assert_eq!(say(&h, &o, "/netread").await, TurnEnd::Done);
    assert_eq!(say(&h, &o, "/seal").await, TurnEnd::Done);
    assert!(
        model.requests.borrow().is_empty(),
        "no model round for a command"
    );
    let said: Vec<String> = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Said {
                speaker: log10_proto::Speaker::System { from },
                parts,
                labels,
            } if from == "front" => match &parts[0] {
                Part::Text(t) => Some(format!(
                    "{t} {}",
                    Labels::of(&[log10_proto::EXTERNAL]).is_subset(&labels)
                )),
                Part::Attachment { .. } => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        said[0], "netread ran true",
        "the same labels as a model's call"
    );
    assert!(
        said[1].starts_with("denied"),
        "a commit is asked, and headless refuses: {said:?}"
    );
    // The model may not call it.
    say(&h, &o, "hello").await;
    assert_eq!(results(&h)[0].1, Outcome::Denied);
    // A word that merely looks like a command is a message.
    assert_eq!(say(&h, &o, "/nosuch thing").await, TurnEnd::Done);
    assert_eq!(
        model.requests.borrow().len(),
        3,
        "hello took two rounds, the lookalike one"
    );
}

/// A bare `/skill` starts the work at once: its body enters the log and the model's turn runs,
/// with the rest of the line as the person's words (not a usage error for a no-argument tool).
#[tokio::test(flavor = "current_thread")]
async fn a_bare_slash_skill_runs_the_model_on_its_body() {
    let w = World::new("skill");
    let model = Rc::new(Scripted::new(vec![]));
    let h = ops_host(&w, Rc::clone(&model));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    assert_eq!(say(&h, &o, "/lazy crates/x").await, TurnEnd::Done);
    assert_eq!(
        model.requests.borrow().len(),
        1,
        "the skill went to the model"
    );
    let texts: Vec<String> = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Said { parts, .. } => match &parts[0] {
                Part::Text(t) => Some(t.clone()),
                Part::Attachment { .. } => None,
            },
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t == "/lazy crates/x"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "lazy ran"), "{texts:?}");
}

/// E3: `/name` inside a sentence loads that deferred tool (logged), and goes to the model.
#[tokio::test(flavor = "current_thread")]
async fn a_slash_name_in_a_sentence_loads_the_tool() {
    let w = World::new("inline");
    let model = Rc::new(Scripted::new(vec![]));
    let h = ops_host(&w, Rc::clone(&model));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    say(&h, &o, "please use /lazy, then stop").await;
    let loaded: Vec<Vec<String>> = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.admin() {
            Some(Admin::Loaded { tools }) => Some(tools.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(loaded, [["lazy".to_owned()]]);
    assert_eq!(model.requests.borrow().len(), 1);
}

/// `/goal`: the goal is logged, rides last in every request (not in the log's projection), and
/// clearing it takes it out.
#[tokio::test(flavor = "current_thread")]
async fn a_goal_is_shown_to_the_model_until_cleared() {
    use crate::tool::Control;
    let w = World::new("goal");
    let model = Rc::new(Scripted::new(vec![]));
    let h = ops_host(&w, Rc::clone(&model));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    let ctl = crate::host::front::Ctl(&h);
    ctl.set_goal(&o, &sid(), Some("ship v2")).await.unwrap();
    ctl.set_goal(&o, &sid(), Some("ship v2")).await.unwrap();
    assert_eq!(ctl.goal(&sid()).await.unwrap().as_deref(), Some("ship v2"));
    let goals = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.admin(), Some(Admin::Goal { .. })))
        .count();
    assert_eq!(goals, 1, "an unchanged goal is not logged again");
    say(&h, &o, "hello").await;
    let last_text = |n: usize| {
        let reqs = model.requests.borrow();
        let m = reqs[n].messages.last().unwrap().clone();
        match &m.parts[0] {
            log10_kernel::project::Part::Text(t) => t.clone(),
            _ => String::new(),
        }
    };
    assert!(
        last_text(0).starts_with("<goal>ship v2</goal>"),
        "{}",
        last_text(0)
    );
    ctl.set_goal(&o, &sid(), None).await.unwrap();
    assert_eq!(ctl.goal(&sid()).await.unwrap(), None);
    say(&h, &o, "again").await;
    assert_eq!(last_text(1), "again");
}

/// E3: a branch is a copy of the log up to where it forked, so it carries the labels of that
/// point and none from later; a session answer does not come along.
#[tokio::test(flavor = "current_thread")]
async fn a_branch_inherits_the_labels_of_the_fork_point() {
    use crate::tool::Control;
    let w = World::new("branch");
    let h = ops_host(&w, Rc::new(Scripted::new(vec![])));
    let store = FsStore::open(w.root.join("store")).unwrap();
    let said = |t: &str, l: Labels| Entry::Said {
        speaker: log10_proto::Speaker::System { from: "t".into() },
        parts: vec![Part::Text(t.into())],
        labels: l,
    };
    let parent = sid();
    for e in [
        said("a", Labels::default()),
        said("b", Labels::default()),
        said("web", Labels::of(&["external"])),
        said("c", Labels::default()),
    ] {
        store.append(&parent, &e).await.unwrap();
    }
    let ctl = crate::host::front::Ctl(&h);
    let early = ctl.branch(&parent, Some(2)).await.unwrap();
    let late = ctl.branch(&parent, None).await.unwrap();
    assert_ne!(early, late);
    let labels_of = |id: SessionId| {
        let store = &store;
        async move { log10_kernel::labels::labels(&store.read(&id, Seq(0)).await.unwrap()) }
    };
    assert!(labels_of(early.clone()).await.is_empty());
    assert!(Labels::of(&["external"]).is_subset(&labels_of(late.clone()).await));
    let e = store.read(&early, Seq(0)).await.unwrap();
    assert!(matches!(
        e.last().and_then(Entry::admin),
        Some(Admin::Fork { parent: p, at }) if *p == parent && *at == Seq(2)
    ));
    assert_eq!(
        store.header(&early).await.unwrap().unwrap().parent,
        Some(parent)
    );
}

/// E3: a role is data: its default mode applies when the session names none.
#[tokio::test(flavor = "current_thread")]
async fn a_roles_default_mode_applies_to_its_sessions() {
    let w = World::new("roledata");
    let mut data = std::collections::BTreeMap::new();
    data.insert(
        RoleName("general".into()),
        crate::roles::RoleData {
            mode: Some(Mode::ReadOnly),
            ..Default::default()
        },
    );
    let h =
        bare_host(&w, Rc::new(Scripted::new(vec![])), vec![role("s", &[])]).with_role_data(data);
    let o = op();
    let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    h.start(&o, sid(), s).await.unwrap();
    assert_eq!(h.view(&sid()).unwrap().config.unwrap().mode, Mode::ReadOnly);
}

/// E9: an attachment the model reads goes as it is; one it cannot read is a note, never a part
/// a wire format would refuse. Attachments are message parts, so the fixed prefix is the same.
#[tokio::test(flavor = "current_thread")]
async fn an_attachment_the_model_cannot_read_never_reaches_the_wire() {
    let w = World::new("attach");
    std::fs::create_dir_all(w.home()).unwrap();
    std::fs::write(
        w.home().join("models.toml"),
        "[models.m]\nattachments = [\"image/*\"]\n",
    )
    .unwrap();
    let model = Rc::new(Scripted::new(vec![]));
    let h = bare_host(&w, Rc::clone(&model), vec![role("s", &[])]);
    let o = op();
    let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    h.start(&o, sid(), s).await.unwrap();
    // The readable one is sent, so its bytes must be in the store.
    let blob = h.put_blob(b"png").await.unwrap();
    let att = |media: &str, name: &str| Part::Attachment {
        blob,
        media: media.into(),
        name: name.into(),
    };
    let parts = vec![
        Part::Text("look".into()),
        att("image/png", "a.png"),
        att("application/zip", "b.zip"),
    ];
    h.run(&sid(), Some(Input::Operator(&o, parts)))
        .await
        .unwrap();
    let said = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Said {
                speaker: log10_proto::Speaker::Operator { .. },
                parts,
                ..
            } => Some(parts),
            _ => None,
        })
        .next()
        .unwrap();
    assert!(matches!(&said[1], Part::Attachment { media, .. } if media == "image/png"));
    assert!(
        matches!(&said[2], Part::Text(t) if t.contains("b.zip") && t.contains("cannot read")),
        "{said:?}"
    );
}

/// R4: a tool name some wire format would refuse is refused when the tools are registered.
#[test]
fn registry_refuses_a_name_outside_the_wire_alphabet() {
    struct Named(&'static str);
    impl Extension for Named {
        fn id(&self) -> &str {
            "named"
        }
        fn tools(&self) -> Vec<Rc<dyn Tool>> {
            vec![Rc::new(Probe {
                spec: spec(self.0, false),
                gauge: Rc::default(),
            })]
        }
    }
    let reg = |n| crate::tool::Registry::new(vec![Rc::new(Named(n)) as Rc<dyn Extension>]);
    let long: &'static str = Box::leak("x".repeat(65).into_boxed_str());
    for bad in ["web.fetch", "", "a b", long] {
        let e = reg(bad).err().expect(bad).to_string();
        assert!(e.contains("must match"), "{e}");
    }
    for good in ["web_fetch", "mcp__a-b__c", "x"] {
        assert!(reg(good).is_ok(), "{good}");
    }
}

/// The Host's own first message (`<env>`, `<calls>`, `<tools>` ...).
fn first_parts(h: &Host<FsStore, Scripted>) -> Vec<Part> {
    h.entries(&sid())
        .unwrap()
        .into_iter()
        .find_map(|e| match e {
            Entry::Said {
                speaker: log10_proto::Speaker::System { from },
                parts,
                ..
            } if from == "host" => Some(parts),
            _ => None,
        })
        .expect("no first message")
}

/// R1: a role with deferred tools gets their index, by group, right after `<calls>`; a role
/// without any gets none.
#[tokio::test(flavor = "current_thread")]
async fn the_first_message_lists_the_deferred_tools_by_group() {
    let w = World::new("index");
    let h = ops_host(&w, Rc::new(Scripted::new(vec![])));
    h.start(&op(), sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    let parts = first_parts(&h);
    let Part::Text(t) = &parts[2] else {
        panic!("{parts:?}")
    };
    assert!(
        t.starts_with("<tools>\n")
            && t.contains("ops:\n lazy - probe lazy")
            && t.contains("tool_call"),
        "{t}"
    );
    let w = World::new("noindex");
    let h = w.host(Scripted::new(vec![]));
    h.start(&op(), sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    assert!(
        !first_parts(&h)
            .iter()
            .any(|p| matches!(p, Part::Text(t) if t.starts_with("<tools>")))
    );
}

/// S1: a read-only session sees its mode in the first request, and a refused change names the
/// limit and what still runs; a confirmation refused for want of an approver says so.
#[tokio::test(flavor = "current_thread")]
async fn a_read_only_session_is_told_its_mode_and_why_a_call_is_refused() {
    let w = World::new("ro");
    let model = Rc::new(Scripted::new(vec![
        calls(vec![
            call("w", "write", json!({"path": "a"})),
            call("f", "fetch", json!({"host": "a.org"})),
        ]),
        text("ok"),
    ]));
    let h = w.host_rc(Rc::clone(&model));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(
            Some(Mode::ReadOnly),
            Some(Approver::None),
            Front::Interactive,
        ),
    )
    .await
    .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let first = format!("{:?}", model.requests.borrow()[0].messages[0]);
    assert!(
        first.contains("mode=read_only (changes are refused); approver=none"),
        "{first}"
    );
    let bodies = model.bodies.borrow()[1].clone();
    assert!(
        bodies[0].contains("read-only (mode read_only)") && bodies[0].contains("only read"),
        "{bodies:?}"
    );
    assert!(
        bodies[1].contains("needs a confirmation in mode read_only")
            && bodies[1].contains("approver is none"),
        "{bodies:?}"
    );
}

/// S2: a `write` cut at the output limit does not fail the turn: its result tells the model to
/// send it in smaller parts, the next request carries it, and the loop goes on. A text answer
/// cut at the limit is told once and continued.
#[tokio::test(flavor = "current_thread")]
async fn a_call_cut_at_the_output_limit_gets_a_result_and_the_turn_goes_on() {
    use crate::model::{Event as Ev, Stop};
    let w = World::new("cut");
    let cut = log10_proto::Call {
        id: log10_proto::CallId("w".into()),
        tool: "write".into(),
        args: Json("{\"path\":\"a".into()),
    };
    let model = Rc::new(Scripted::new(vec![
        vec![Ev::Call(cut), Ev::Stop(Stop::MaxTokens)],
        vec![Ev::Text("half".into()), Ev::Stop(Stop::MaxTokens)],
        text("rest"),
    ]));
    let h = w.host_rc(Rc::clone(&model));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(Some(Mode::Full), None, Front::Interactive),
    )
    .await
    .unwrap();
    assert_eq!(h.run(&sid(), hi(&o)).await.unwrap(), TurnEnd::Done);
    assert_eq!(model.requests.borrow().len(), 3);
    let bodies = model.bodies.borrow()[1].clone();
    assert!(
        bodies[0].contains("output cut at the output limit; send it in smaller parts"),
        "{bodies:?}"
    );
    assert_eq!(w.gauge.max.get(), 0, "nothing ran");
    let last = format!("{:?}", model.requests.borrow()[2].messages.last());
    assert!(last.contains("cut at the output limit"), "{last}");
}

/// A stream that breaks midway (idle timeout) is retried as a whole; the broken half is never
/// logged and the turn ends with the retried answer.
#[tokio::test(flavor = "current_thread")]
async fn a_stream_broken_midway_is_retried_whole() {
    let w = World::new("broken-stream");
    let model = Rc::new(Scripted::new(vec![text("whole")]));
    model.broken.set(1);
    let no_wait: crate::model::Sleep = Rc::new(|_| Box::pin(async {}));
    let h = w.host_rc(Rc::clone(&model)).with_sleep(no_wait);
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(Some(Mode::Full), None, Front::Interactive),
    )
    .await
    .unwrap();
    assert_eq!(h.run(&sid(), hi(&o)).await.unwrap(), TurnEnd::Done);
    let log = format!("{:?}", h.entries(&sid()).unwrap());
    assert!(log.contains("whole") && !log.contains("half"), "{log}");
}

/// S2: an answer cut again after the one "continue" note fails the turn; it never ends as done.
#[tokio::test(flavor = "current_thread")]
async fn an_answer_cut_twice_fails_the_turn() {
    use crate::model::{Event as Ev, Stop};
    let w = World::new("cut-twice");
    let model = Rc::new(Scripted::new(vec![
        vec![Ev::Text("half".into()), Ev::Stop(Stop::MaxTokens)],
        vec![Ev::Text("more".into()), Ev::Stop(Stop::MaxTokens)],
    ]));
    let h = w.host_rc(Rc::clone(&model));
    let o = op();
    h.start(
        &o,
        sid(),
        w.start(Some(Mode::Full), None, Front::Interactive),
    )
    .await
    .unwrap();
    assert!(matches!(
        h.run(&sid(), hi(&o)).await.unwrap(),
        TurnEnd::Failed { .. }
    ));
    assert_eq!(model.requests.borrow().len(), 2);
}

/// §3.3: a session carrying a restricted label (`private`) can only talk to or switch to a model
/// whose `models.toml` entry explicitly lists that label in `labels`.
#[tokio::test(flavor = "current_thread")]
async fn restricted_label_requires_model_declaration_in_models_toml() {
    let w = World::new("model-labels");
    let model = Rc::new(Scripted::new(vec![text("ok")]));
    let h = bare_host(&w, Rc::clone(&model), vec![role("s", &[])]);
    let o = op();
    let s = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    h.start(&o, sid(), s).await.unwrap();

    // Inject a `private`-labelled message into the session log.
    let err = h
        .run(
            &sid(),
            Some(Input::System {
                from: "test".into(),
                parts: vec![Part::Text("secret".into())],
                labels: Labels::of(&[log10_proto::PRIVATE]),
            }),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, crate::Error::Refused(ref m) if m.contains("models.toml labels")),
        "{err:?}"
    );
    assert!(
        model.requests.borrow().is_empty(),
        "must refuse before calling model"
    );

    // Switching to another unapproved model on this labelled context is also refused.
    let sw = h.switch_model(&sid(), "other").await.unwrap_err();
    assert!(
        matches!(sw, crate::Error::Refused(ref m) if m.contains("models.toml labels")),
        "{sw:?}"
    );

    // Declaring `labels = ["private"]` for `safe` in home/models.toml allows switching & running on private context.
    std::fs::create_dir_all(w.home()).unwrap();
    std::fs::write(
        w.home().join("models.toml"),
        "[models.safe]\nlabels = [\"private\"]\n",
    )
    .unwrap();
    let h2 = bare_host(&w, Rc::clone(&model), vec![role("s", &[])]);
    let s2 = w.start_in(None, None, Front::Interactive, Rc::new(crate::cell::NoCell));
    h2.start(&o, SessionId("safe-sess".into()), s2)
        .await
        .unwrap();
    h2.switch_model(&SessionId("safe-sess".into()), "safe")
        .await
        .unwrap();
    assert_eq!(
        h2.run(
            &SessionId("safe-sess".into()),
            Some(Input::System {
                from: "test".into(),
                parts: vec![Part::Text("secret".into())],
                labels: Labels::of(&[log10_proto::PRIVATE]),
            }),
        )
        .await
        .unwrap(),
        TurnEnd::Done
    );
}

/// A Probes extension whose `read` now has another description (an MCP server's new list).
struct Changed(Rc<Gauge>);

impl Extension for Changed {
    fn id(&self) -> &str {
        "probe"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let mut out = Probes(Rc::clone(&self.0)).tools();
        out.retain(|t| t.spec().name != "read");
        out.push(Rc::new(Probe {
            spec: ToolSpec {
                summary: "read, new version".into(),
                ..spec("read", true)
            },
            gauge: Rc::clone(&self.0),
        }));
        out
    }
}

/// The tools array is fixed per session (design §3.6, extensions P1): settings.json written
/// between two turns, a registry whose tool changed, and a resume all send the same bytes; the
/// changed tool is refused, not run under its new definition. A new session gets the new array.
#[tokio::test(flavor = "current_thread")]
async fn the_tools_array_is_fixed_for_the_session() {
    let w = World::new("pin");
    let model = Rc::new(Scripted::new(vec![text("a"), text("b")]));
    let h = w.host_rc(Rc::clone(&model));
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    std::fs::create_dir_all(w.home()).unwrap();
    let home = Home {
        exposure: vec![log10_proto::ExposureRule {
            pattern: "read".into(),
            exposure: log10_proto::Exposure::Hidden,
        }],
        ..Home::default()
    };
    let file = w.home().join(settings::HOME_FILE);
    std::fs::write(&file, serde_json::to_vec(&home).unwrap()).unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    drop(h);
    let model2 = Rc::new(Scripted::new(vec![
        calls(vec![call("r", "read", json!({"path": "p"}))]),
        text("c"),
        text("d"),
    ]));
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let ext: Rc<dyn Extension> = Rc::new(Changed(Rc::clone(&w.gauge)));
    let general = Role {
        name: RoleName("general".into()),
        system: "You are a test.".into(),
        extensions: vec!["probe".into()],
    };
    let h = Host::new(
        store,
        Rc::clone(&model2),
        seal(),
        w.home(),
        vec![ext],
        vec![general],
    )
    .unwrap();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let bytes = |m: &Scripted| -> Vec<String> {
        let r = m.requests.borrow();
        r.iter()
            .map(|q| serde_json::to_string(&q.tools).unwrap())
            .collect()
    };
    let all: Vec<String> = bytes(&model).into_iter().chain(bytes(&model2)).collect();
    assert_eq!(all.len(), 4);
    assert!(all.iter().all(|t| *t == all[0]), "{all:?}");
    assert!(all[0].contains("probe read") && !all[0].contains("new version"));
    assert_eq!(w.gauge.max.get(), 0, "the changed tool did not run");
    assert_ne!(results(&h)[0].1, Outcome::Ok);
    // A new session uses today's settings and registry: `read` is hidden.
    let other = SessionId("t".into());
    h.start(&o, other.clone(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    h.run(&other, hi(&o)).await.unwrap();
    let last = serde_json::to_string(&model2.requests.borrow().last().unwrap().tools).unwrap();
    assert!(!last.contains("\"read\""), "{last}");
}

/// A tool brought by the installed unit `pony` (its group says so).
struct PonyTool(ToolSpec);

impl Tool for PonyTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        Vec::new()
    }

    fn run<'a>(&'a self, _: Value, _: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async { Output::ok("pony") })
    }

    fn exposure(&self) -> log10_proto::Exposure {
        log10_proto::Exposure::Direct
    }

    fn group(&self) -> Option<&str> {
        Some("unit:pony")
    }
}

struct Ponies;

impl Extension for Ponies {
    fn id(&self) -> &str {
        "ponies"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        vec![Rc::new(PonyTool(ToolSpec {
            summary: "a pony".into(),
            ..spec("gallop", false)
        }))]
    }
}

/// extensions.md P2: an unapproved unit brings nothing; an approved one comes in through the
/// role's `"*"` deferred, even though it declares itself direct; turned off, the next session
/// has none of it while the running one keeps its array; a role without `"*"` never has it.
#[tokio::test(flavor = "current_thread")]
async fn units_enter_sessions_only_approved_working_and_through_the_role() {
    let w = World::new("units");
    let model = Rc::new(Scripted::new(vec![]));
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let star = Role {
        name: RoleName("general".into()),
        system: "s".into(),
        extensions: vec!["probe".into(), "*".into()],
    };
    let plain = Role {
        name: RoleName("plain".into()),
        system: "s".into(),
        extensions: vec!["probe".into()],
    };
    let exts: Vec<Rc<dyn Extension>> = vec![Rc::new(Probes(Rc::clone(&w.gauge))), Rc::new(Ponies)];
    let h = Host::new(
        store,
        Rc::clone(&model),
        seal(),
        w.home(),
        exts,
        vec![star, plain],
    )
    .unwrap();
    let o = op();
    let tools_of =
        |id: &str| -> Vec<log10_proto::ToolInfo> { h.tool_infos(&SessionId(id.into())).unwrap() };
    let start = |id: &str, role: &str| {
        let mut s = w.start(None, None, Front::Interactive);
        s.role = RoleName(role.into());
        h.start(&o, SessionId(id.into()), s)
    };
    // Installed, not approved.
    let files = std::collections::BTreeMap::from([(
        "extension.toml".to_owned(),
        b"id = \"pony\"\n".to_vec(),
    )]);
    let (_, hash) = crate::ext::install_files(&w.home(), &[], "test", &files, false).unwrap();
    start("a", "general").await.unwrap();
    assert!(tools_of("a").iter().all(|t| t.name != "gallop"));
    // Approved: in, and deferred.
    crate::ext::approve(&w.home(), &h.builtin_units(), "pony", &hash, &|_| {
        Ok(Default::default())
    })
    .unwrap();
    start("b", "general").await.unwrap();
    let g = tools_of("b");
    let gallop = g.iter().find(|t| t.name == "gallop").unwrap();
    assert_eq!(gallop.exposure, log10_proto::Exposure::Deferred);
    start("c", "plain").await.unwrap();
    assert!(tools_of("c").iter().all(|t| t.name != "gallop"));
    // Off: the next session has none; the running one keeps its list.
    crate::ext::set_enabled(
        &w.home(),
        &h.builtin_units(),
        crate::ext::Who::Front,
        "pony",
        false,
    )
    .unwrap();
    start("d", "general").await.unwrap();
    assert!(tools_of("d").iter().all(|t| t.name != "gallop"));
    assert!(tools_of("b").iter().any(|t| t.name == "gallop"));
    // Removed: the running session's call says so.
    crate::ext::remove(&w.home(), &h.builtin_units(), "pony").unwrap();
    let end = h
        .operator_call(&o, &SessionId("b".into()), "gallop", json!({}))
        .await;
    assert!(
        matches!(&end, Err(crate::Error::Refused(m)) if m.contains("was removed")),
        "{end:?}"
    );
}

/// The declared extension of a generation: `gallop` while `pony` is among the approved units.
struct Declared(bool);

impl Extension for Declared {
    fn id(&self) -> &str {
        "skills"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        if !self.0 {
            return Vec::new();
        }
        vec![Rc::new(PonyTool(ToolSpec {
            summary: "a pony".into(),
            ..spec("gallop", false)
        }))]
    }
}

/// extensions.md P3: a unit approved while the Host runs reaches the sessions opened after it,
/// with no restart; a session opened before keeps its generation.
#[tokio::test(flavor = "current_thread")]
async fn an_approved_unit_reaches_new_sessions_only_without_a_restart() {
    let w = World::new("generations");
    let model = Rc::new(Scripted::new(vec![]));
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let h = Host::new(store, model, seal(), w.home(), Vec::new(), Vec::new()).unwrap();
    h.set_declared(Rc::new(|units: &[crate::ext::Approved]| {
        let pony = units.iter().any(|u| u.id == "pony");
        Ok(vec![Rc::new(Declared(pony)) as Rc<dyn Extension>])
    }));
    let o = op();
    let has = |id: &str| {
        h.tool_infos(&SessionId(id.into()))
            .unwrap()
            .iter()
            .any(|t| t.name == "gallop")
    };
    let start = |id: &str| {
        h.start(
            &o,
            SessionId(id.into()),
            w.start(None, None, Front::Interactive),
        )
    };
    start("before").await.unwrap();
    let files = std::collections::BTreeMap::from([(
        "extension.toml".to_owned(),
        b"id = \"pony\"\n".to_vec(),
    )]);
    let (_, hash) = crate::ext::install_files(&w.home(), &[], "test", &files, false).unwrap();
    start("installed").await.unwrap();
    assert!(!has("installed"), "waiting for approval: nothing of it");
    crate::ext::approve(&w.home(), &h.builtin_units(), "pony", &hash, &|_| {
        Ok(Default::default())
    })
    .unwrap();
    start("after").await.unwrap();
    assert!(has("after"), "a new session has the approved unit's tool");
    assert!(
        !has("before") && !has("installed"),
        "running sessions keep theirs"
    );
    // A new version approved: the old folder stays while a live session's generation reads it.
    let v2 = std::collections::BTreeMap::from([(
        "extension.toml".to_owned(),
        b"id = \"pony\"\nversion = \"2\"\n".to_vec(),
    )]);
    let (_, h2) = crate::ext::install_files(&w.home(), &[], "test", &v2, true).unwrap();
    crate::ext::approve(&w.home(), &h.builtin_units(), "pony", &h2, &|_| {
        Ok(Default::default())
    })
    .unwrap();
    start("later").await.unwrap();
    let old = w.home().join(crate::ext::version_dir("pony", &hash));
    assert!(old.exists(), "session `after` still reads it");
    // The next start has no session on it: gone; the approved version stays.
    let store2 = Rc::new(FsStore::open(w.root.join("store2")).unwrap());
    let h2_host = Host::new(
        store2,
        Rc::new(Scripted::new(vec![])),
        seal(),
        w.home(),
        Vec::new(),
        Vec::new(),
    )
    .unwrap();
    h2_host.set_declared(Rc::new(|_: &[crate::ext::Approved]| Ok(Vec::new())));
    assert!(!old.exists());
    assert!(w.home().join(crate::ext::version_dir("pony", &h2)).exists());
}

/// A store that cannot keep keys; it would list models for a stored one.
struct NoStore;

impl crate::providers::Providers for NoStore {
    fn set_key<'a>(&'a self, _: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("the credential store is locked".into()) })
    }
    fn models<'a>(
        &'a self,
        _: &'a str,
    ) -> LocalBoxFuture<'a, Result<Vec<log10_proto::ModelEntry>, String>> {
        Box::pin(async { Err("no key is set".into()) })
    }
}

/// The store's own error reaches the front: as the answer to `SetSecret`, and as the error of
/// the model list asked right after it (not a "no key is set" that only follows from it).
#[tokio::test(flavor = "current_thread")]
async fn a_key_that_was_not_stored_says_why_in_the_next_model_list() {
    let w = World::new("keyerr");
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let h = Host::new(
        store,
        Rc::new(Scripted::new(vec![])),
        seal(),
        w.home(),
        Vec::new(),
        Vec::new(),
    )
    .unwrap()
    .with_providers(Rc::new(NoStore));
    let e = h.set_key("openai", "sk-x").await.unwrap_err().to_string();
    assert!(e.contains("locked") && !e.contains("sk-x"), "{e}");
    let e = h.models_of("openai").await.unwrap_err();
    assert!(e.contains("locked"), "{e}");
    // Once told, the list is asked again.
    assert_eq!(h.models_of("openai").await.unwrap_err(), "no key is set");
}

/// An extension that casts votes.
struct Guard;

impl Extension for Guard {
    fn id(&self) -> &str {
        "guard"
    }
    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        Vec::new()
    }
    fn vote(&self, _: &Touch, _: &log10_proto::Call) -> Option<Permit> {
        Some(Permit::Deny)
    }
    fn votes(&self) -> bool {
        true
    }
}

/// A built-in unit whose extension votes is marked so by the build: a front cannot turn it off,
/// a person can (extensions.md §2.4).
#[test]
fn a_voting_unit_is_turned_off_by_a_person_only() {
    let units = crate::host::builtin_units(&[Rc::new(Guard) as Rc<dyn Extension>, Rc::new(Ponies)]);
    assert!(units.iter().any(|u| u.id == "guard" && u.votes));
    assert!(units.iter().any(|u| u.id == "ponies" && !u.votes));
    let home = crate::testutil::tmp("votes");
    let off = |who| crate::ext::set_enabled(&home, &units, who, "guard", false);
    assert!(off(crate::ext::Who::Front).unwrap_err().contains("person"));
    off(crate::ext::Who::Person).unwrap();
    // A unit a tool belongs to is turned on by a person only (it brings code that runs); a
    // tool of group `unit:pony` belongs to `pony`, not to the extension `ponies`.
    let units = crate::host::builtin_units(&[
        Rc::new(Probes(Rc::default())) as Rc<dyn Extension>,
        Rc::new(Ponies),
    ]);
    assert!(units.iter().any(|u| u.id == "probe" && u.tools));
    assert!(units.iter().any(|u| u.id == "ponies" && !u.tools));
    let on = |who| crate::ext::set_enabled(&home, &units, who, "probe", true);
    assert!(on(crate::ext::Who::Front).unwrap_err().contains("person"));
    on(crate::ext::Who::Person).unwrap();
    crate::ext::set_enabled(&home, &units, crate::ext::Who::Front, "ponies", true).unwrap();
}

/// Recalls on the first utterance: its text, with a label (extensions §6.2).
struct Recaller;

impl Extension for Recaller {
    fn id(&self) -> &str {
        "recaller"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        Vec::new()
    }

    fn first_said<'a>(
        &'a self,
        cx: &'a Cx<'a>,
        said: &'a Entry,
    ) -> futures_util::future::LocalBoxFuture<'a, (Vec<Part>, Labels)> {
        Box::pin(async move {
            let Entry::Said { parts, .. } = said else {
                return (Vec::new(), Labels::default());
            };
            let text = format!("<memory>{parts:?} {}</memory>", cx.session.0);
            (vec![Part::Text(text)], Labels::of(&["mem-x"]))
        })
    }
}

/// The first utterance cues one System Said before it, carrying the extension's labels; later
/// ones do not, and a role without the unit never asks it.
#[tokio::test(flavor = "current_thread")]
async fn the_first_utterance_cues_a_recall_logged_before_it_with_its_labels() {
    use log10_proto::Speaker;
    let w = World::new("first-said");
    let store = Rc::new(FsStore::open(w.root.join("store")).unwrap());
    let role = |name: &str, ext: &[&str]| Role {
        name: RoleName(name.into()),
        system: "s".into(),
        extensions: ext.iter().map(|e| (*e).to_owned()).collect(),
    };
    let exts: Vec<Rc<dyn Extension>> =
        vec![Rc::new(Probes(Rc::clone(&w.gauge))), Rc::new(Recaller)];
    let h = Host::new(
        store,
        Rc::new(Scripted::new(vec![text("ok"), text("ok"), text("ok")])),
        seal(),
        w.home(),
        exts,
        vec![
            role("general", &["probe", "recaller"]),
            role("plain", &["probe"]),
        ],
    )
    .unwrap();
    let o = op();
    h.start(&o, sid(), w.start(None, None, Front::Interactive))
        .await
        .unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    h.run(&sid(), hi(&o)).await.unwrap();
    let log = h.entries(&sid()).unwrap();
    let memory = |e: &Entry| {
        matches!(e, Entry::Said { speaker: Speaker::System { .. }, parts, .. }
            if matches!(parts.as_slice(), [Part::Text(t)] if t.starts_with("<memory>")))
    };
    assert_eq!(log.iter().filter(|e| memory(e)).count(), 1);
    let first = log
        .iter()
        .position(|e| {
            matches!(
                e,
                Entry::Said {
                    speaker: Speaker::Operator { .. },
                    ..
                }
            )
        })
        .unwrap();
    assert!(memory(&log[first - 1]), "{:?}", log[first - 1]);
    let Entry::Said { labels, .. } = &log[first - 1] else {
        panic!("not a Said")
    };
    assert_eq!(labels, &Labels::of(&["mem-x"]));
    let mut s = w.start(None, None, Front::Interactive);
    s.role = RoleName("plain".into());
    h.start(&o, SessionId("p".into()), s).await.unwrap();
    h.run(&SessionId("p".into()), hi(&o)).await.unwrap();
    assert!(
        !h.entries(&SessionId("p".into()))
            .unwrap()
            .iter()
            .any(memory)
    );
}
