//! E2: plans with a scripted model on an in-memory store. Also the rig the lead, schedule and
//! recall tests share.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

use super::*;
use crate::testkit::FakeCell;
use log10_host::host::{ApproveFn, Front, Role, Start};
use log10_host::model::{Event as MEvent, Item, Resolve, Settings, Stop};
use log10_host::store::Header;
use log10_kernel::project::{Part as KPart, Request};
use log10_kernel::seal::Seal;
use log10_proto::{
    Approver, Blob, Call, CallId, Choice, Class, Domain, OperatorId, Scope, Speaker, Target, Usage,
};
use std::cell::Cell as Flag;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;

pub fn seal() -> &'static Seal {
    static S: OnceLock<Seal> = OnceLock::new();
    S.get_or_init(Seal::test)
}

pub fn op() -> Operator {
    seal().operator(OperatorId("owner".into()), RoleName("owner".into()))
}

use log10_kernel::seal::Operator;

/// A store in memory that counts log reads; shared across Hosts to model a restart.
#[derive(Default)]
pub struct MemStore {
    logs: RefCell<HashMap<SessionId, Vec<Entry>>>,
    heads: RefCell<HashMap<SessionId, Header>>,
    blobs: RefCell<HashMap<Blob, Vec<u8>>>,
    pub reads: Flag<u32>,
}

impl Store for MemStore {
    async fn append(&self, s: &SessionId, e: &Entry) -> Result<Seq, Error> {
        let mut logs = self.logs.borrow_mut();
        let v = logs.entry(s.clone()).or_default();
        v.push(e.clone());
        self.heads
            .borrow_mut()
            .entry(s.clone())
            .or_insert_with(|| Header::new(s.clone()))
            .apply(e);
        Ok(Seq(v.len() as u64 - 1))
    }

    async fn sync(&self, _: &SessionId) -> Result<(), Error> {
        Ok(())
    }

    async fn read(&self, s: &SessionId, from: Seq) -> Result<Vec<Entry>, Error> {
        self.reads.set(self.reads.get() + 1);
        let logs = self.logs.borrow();
        Ok(logs
            .get(s)
            .map(|v| v.iter().skip(from.0 as usize).cloned().collect())
            .unwrap_or_default())
    }

    async fn header(&self, s: &SessionId) -> Result<Option<Header>, Error> {
        Ok(self.heads.borrow().get(s).cloned())
    }

    async fn list(&self) -> Result<Vec<Header>, Error> {
        Ok(self.heads.borrow().values().cloned().collect())
    }

    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error> {
        let b = Blob(*blake3::hash(bytes).as_bytes());
        self.blobs.borrow_mut().insert(b, bytes.to_vec());
        Ok(b)
    }

    async fn get_blob(&self, b: &Blob) -> Result<Vec<u8>, Error> {
        self.blobs
            .borrow()
            .get(b)
            .cloned()
            .ok_or_else(|| Error::NotFound("blob".into()))
    }
}

pub type Rule = Box<dyn Fn(&Request, Resolve<'_>) -> Vec<MEvent>>;

/// Answers each request by `rule`; an empty answer never comes (a model that hangs).
pub struct Script {
    pub rule: RefCell<Rule>,
    pub log: RefCell<Vec<Request>>,
    /// The settings of each request, in order.
    pub settings: RefCell<Vec<Settings>>,
    hold: RefCell<Vec<mpsc::Sender<Item>>>,
}

impl Script {
    pub fn new(rule: Rule) -> Self {
        Self {
            rule: RefCell::new(rule),
            log: RefCell::default(),
            settings: RefCell::default(),
            hold: RefCell::default(),
        }
    }

    /// Requests made by sessions of the role whose system text starts with `system`.
    pub fn count(&self, system: &str) -> usize {
        self.log
            .borrow()
            .iter()
            .filter(|r| r.system.starts_with(system))
            .count()
    }
}

impl Model for Script {
    async fn send(
        &self,
        req: &Request,
        s: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<mpsc::Receiver<Item>, Error> {
        self.log.borrow_mut().push(req.clone());
        self.settings.borrow_mut().push(s.clone());
        let events = (self.rule.borrow())(req, resolve);
        let (tx, rx) = mpsc::channel(events.len() + 1);
        if events.is_empty() {
            self.hold.borrow_mut().push(tx);
            return Ok(rx);
        }
        for e in events {
            tx.try_send(Ok(e)).unwrap();
        }
        Ok(rx)
    }
}

fn usage() -> MEvent {
    MEvent::Usage(Usage {
        input: 10,
        output: 5,
        ..Usage::default()
    })
}

pub fn text(t: &str) -> Vec<MEvent> {
    vec![MEvent::Text(t.into()), usage(), MEvent::Stop(Stop::EndTurn)]
}

pub fn call(tool: &str, args: Value) -> Vec<MEvent> {
    static N: AtomicU64 = AtomicU64::new(0);
    let id = CallId(format!("k{}", N.fetch_add(1, Ordering::Relaxed)));
    vec![
        MEvent::Call(Call {
            id,
            tool: tool.into(),
            args: Json(args.to_string()),
        }),
        usage(),
        MEvent::Stop(Stop::ToolUse),
    ]
}

fn part_text(p: &KPart, resolve: Resolve<'_>) -> String {
    match p {
        KPart::Text(t) => t.clone(),
        KPart::Result { body, .. } => resolve(body)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

async fn load_blobs(req: &Request, store: &impl Store) -> HashMap<Blob, Vec<u8>> {
    let mut map = HashMap::new();
    for b in log10_host::model::missing(req, &|_| None) {
        if let Ok(bytes) = store.get_blob(&b).await {
            map.insert(b, bytes);
        }
    }
    map
}

/// The text of the request's last message (its words or its tool results).
pub fn last(req: &Request, resolve: Resolve<'_>) -> String {
    req.messages
        .last()
        .map(|m| {
            m.parts
                .iter()
                .map(|p| part_text(p, resolve))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// All the text a request carries.
pub fn all(req: &Request, resolve: Resolve<'_>) -> String {
    req.messages
        .iter()
        .flat_map(|m| &m.parts)
        .map(|p| part_text(p, resolve))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn dir(name: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join("log10-ext-tests").join(format!(
        "{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    drop(std::fs::remove_dir_all(&d));
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub type TestHost = Host<MemStore, Script>;

pub fn cells() -> Cells {
    Rc::new(|p: &Path| Rc::new(FakeCell::new(&p.to_string_lossy(), &[])) as Rc<dyn Cell>)
}

/// One outside read (`net:example.com`), to make a confirmation.
pub struct Net;

struct Fetch(ToolSpec);

impl Tool for Fetch {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        vec![Touch {
            target: Target("net:example.com".into()),
            class: Class::Read,
        }]
    }

    fn run<'a>(&'a self, _: Value, _: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async { Output::ok("the page says: deploy on friday") })
    }
}

impl Extension for Net {
    fn id(&self) -> &str {
        "net"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        vec![Rc::new(Fetch(spec(
            "fetch",
            "Fetch example.com.",
            json!({"type": "object"}),
            false,
        )))]
    }
}

pub struct Rig {
    pub host: Rc<TestHost>,
    pub agents: Agents<MemStore, Script>,
    pub model: Rc<Script>,
    pub store: Rc<MemStore>,
    pub ws: PathBuf,
}

pub const PARENT: &str = "PARENT";
pub const WORKER: &str = "WORKER";
pub const LEAD: &str = "LEAD";

pub fn roles() -> Vec<Role> {
    let role = |name: &str, system: &str, x: &[&str]| Role {
        name: RoleName(name.into()),
        system: system.into(),
        extensions: x.iter().map(|s| (*s).to_owned()).collect(),
    };
    vec![
        role("general", PARENT, &["agents", "schedule", "recall"]),
        role("worker", WORKER, &["agents", "net"]),
        role("lead", LEAD, &["agents", "lead", "recall"]),
        role("cli", "CLI", &["files", "shot"]),
    ]
}

/// A Host with `agents`, `net` and `extra`, the given approver function, on `store`.
pub fn rig(
    store: Rc<MemStore>,
    rule: Rule,
    extra: Vec<Rc<dyn Extension>>,
    approve: Option<ApproveFn>,
) -> Rig {
    rig_with(store, rule, extra, approve, Opts::default())
}

/// What a test may change of the rig: the home, the cells, the roles' data.
#[derive(Default)]
pub struct Opts {
    pub home: Option<PathBuf>,
    pub cells: Option<Cells>,
    pub data: BTreeMap<RoleName, log10_host::roles::RoleData>,
}

pub fn rig_with(
    store: Rc<MemStore>,
    rule: Rule,
    extra: Vec<Rc<dyn Extension>>,
    approve: Option<ApproveFn>,
    o: Opts,
) -> Rig {
    let model = Rc::new(Script::new(rule));
    let agents = Agents::new(o.cells.unwrap_or_else(cells), RoleName("worker".into()));
    let mut x: Vec<Rc<dyn Extension>> = vec![Rc::new(agents.clone()), Rc::new(Net)];
    x.extend(extra);
    let home = o.home.unwrap_or_else(|| dir("home"));
    let mut host = Host::new(
        Rc::clone(&store),
        Rc::clone(&model),
        seal(),
        home,
        x,
        roles(),
    )
    .unwrap()
    .with_role_data(o.data);
    if let Some(f) = approve {
        host = host.with_approver(f);
    }
    let host = Rc::new(host);
    agents.bind(&host);
    Rig {
        host,
        agents,
        model,
        store,
        ws: dir("ws"),
    }
}

impl Rig {
    pub async fn root(&self, id: &str, role: &str, approver: Approver) -> SessionId {
        let id = SessionId(id.into());
        let s = Start {
            role: RoleName(role.into()),
            model: "m".into(),
            mode: Some(Mode::Normal),
            approver: Some(approver),
            workspace: self.ws.clone(),
            front: Front::Interactive,
            cell: Rc::new(FakeCell::new("/w", &[])),
            cell_kind: "none",
        };
        self.host.start(&op(), id.clone(), s).await.unwrap();
        id
    }
}

/// Yields to the LocalSet until `f` holds (or panics after a while).
pub async fn until(mut f: impl FnMut() -> bool) {
    for _ in 0..20_000 {
        if f() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("condition never held");
}

pub fn local<F: std::future::Future>(f: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&rt, f)
}

fn log_has(host: &TestHost, id: &SessionId, f: impl Fn(&Entry) -> bool) -> bool {
    host.entries(id).unwrap().iter().any(f)
}

#[test]
fn a_child_asks_its_parent_the_parent_asks_the_person_and_the_answer_comes_back() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            let a = all(req, r);
            if req.system.starts_with(WORKER) {
                return if l.contains("need input") {
                    call("ask", json!({"questions": [{"question": "which color?"}]}))
                } else if l == "blue" {
                    text("chose blue")
                } else {
                    text("?")
                };
            }
            if l.contains("start") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "c", "prompt": "need input"}]}),
                )
            } else if l.contains("questions from c") {
                call(
                    "ask",
                    json!({"questions": [
                        {"question": "c asks: which color?", "options": ["red", "blue"]},
                        {"question": "which sizes?", "options": ["S", "M", "L"], "multi": true},
                        {"question": "any note?"}]}),
                )
            } else if l.contains("blue") && !a.contains("answered c") {
                call("send", json!({"to": "c", "text": "blue"}))
            } else if l.contains("answered c") {
                call("spawn", json!({"tasks": []}))
            } else {
                text(&format!("ok: {l}"))
            }
        });
        let rig = rig(Rc::default(), rule, vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        let end = rig
            .host
            .run(
                &p,
                Some(Input::Operator(&op(), vec![Part::Text("start".into())])),
            )
            .await
            .unwrap();
        assert_eq!(end, TurnEnd::Done);
        // The child's question reached the parent as an Agent Said; the parent's ask ended its
        // turn with the question shown to the person.
        assert!(log_has(&rig.host, &p, |e| matches!(e,
            Entry::Said { speaker: Speaker::Agent { from }, parts, .. }
                if from == "c" && matches!(parts.first(), Some(Part::Text(t)) if t.contains("which color?")))));
        let p_log = rig.host.entries(&p).unwrap();
        let last = p_log.iter().rev().find(|e| !matches!(e, Entry::Admin(_)));
        let Some(Entry::Result { display, .. }) = last else {
            panic!("the ask ends the turn: {last:?}")
        };
        assert!(display.is_some());
        // One card carries the three questions, in order, with their options and `multi`.
        let cards = rig.host.cards();
        let Some(log10_proto::CardKind::Question { questions, .. }) =
            cards.first().map(|c| &c.kind)
        else {
            panic!("a question card: {cards:?}")
        };
        let shape: Vec<(&str, usize, bool)> = questions
            .iter()
            .map(|q| (q.question.as_str(), q.options.len(), q.multi))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("c asks: which color?", 2, false),
                ("which sizes?", 3, true),
                ("any note?", 0, false)
            ]
        );
        // The person answers; the parent sends it on; the child goes on and reports.
        rig.host
            .run(
                &p,
                Some(Input::Operator(&op(), vec![Part::Text("blue".into())])),
            )
            .await
            .unwrap();
        let c = child_id(&p, "c", 1);
        assert!(log_has(
            &rig.host,
            &c,
            |e| matches!(e.admin(), Some(Admin::End { status: Status::Completed, summary, .. }) if summary == "chose blue")
        ));
        let last_turn = rig
            .host
            .entries(&p)
            .unwrap()
            .into_iter()
            .rev()
            .find_map(|e| match e {
                Entry::Turn { text, .. } if !text.is_empty() => Some(text),
                _ => None,
            });
        assert!(last_turn.unwrap().contains("chose blue"));
    });
}

#[test]
fn a_childs_confirmation_goes_to_the_root_approver() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return if l.contains("look it up") {
                    call("fetch", json!({}))
                } else {
                    text(&format!("found: {l}"))
                };
            }
            if l.contains("go") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "c", "prompt": "look it up"}]}),
                )
            } else {
                text("done")
            }
        });
        let asked: Rc<RefCell<Vec<SessionId>>> = Rc::default();
        let seen = Rc::clone(&asked);
        let f: ApproveFn = Rc::new(move |card, inst| {
            seen.borrow_mut().push(card.root.clone());
            Some(op().answer(
                card.request.clone(),
                inst.key.clone(),
                Choice::Allow,
                Scope::Once,
            ))
        });
        let rig = rig(Rc::default(), rule, vec![], Some(f));
        let p = rig.root("p", "general", Approver::Developer).await;
        rig.host
            .run(
                &p,
                Some(Input::Operator(&op(), vec![Part::Text("go".into())])),
            )
            .await
            .unwrap();
        assert_eq!(*asked.borrow(), vec![p.clone()]);
        // The answer is the root's: logged in the root's log, not the child's.
        assert!(log_has(&rig.host, &p, |e| matches!(
            e.admin(),
            Some(Admin::Answer { .. })
        )));
        let c = child_id(&p, "c", 1);
        assert!(!log_has(&rig.host, &c, |e| matches!(
            e.admin(),
            Some(Admin::Answer { .. })
        )));
        // The outside read labelled the child, and its report carries the label to the parent.
        let labels = rig.host.view(&c).unwrap().labels;
        assert!(labels.0.iter().any(|l| l.0 == "external"));
        assert!(
            rig.host
                .view(&p)
                .unwrap()
                .labels
                .0
                .iter()
                .any(|l| l.0 == "external")
        );
        // A reader child runs read-only: its mandate says so.
        assert_eq!(rig.host.mandate(&c).unwrap().mode, Mode::ReadOnly);
        assert_eq!(Target("net:example.com".into()).domain(), Domain::Outside);
    });
}

#[test]
fn send_to_a_finished_child_continues_in_its_context() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return if l.contains("first task") {
                    text("FIRST-ANSWER")
                } else {
                    text(&format!(
                        "second, after {}",
                        all(req, r).contains("FIRST-ANSWER")
                    ))
                };
            }
            if l.contains("go") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "c", "prompt": "first task"}]}),
                )
            } else if l.contains("FIRST-ANSWER") && !l.contains("second") {
                call("send", json!({"to": "c", "text": "and now more"}))
            } else {
                text("done")
            }
        });
        let rig = rig(Rc::default(), rule, vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        rig.host
            .run(
                &p,
                Some(Input::Operator(&op(), vec![Part::Text("go".into())])),
            )
            .await
            .unwrap();
        let results: Vec<String> = rig
            .host
            .entries(&p)
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                Entry::Result { body, .. } => Some(*body),
                _ => None,
            })
            .map(|b| {
                let m = rig.store.blobs.borrow();
                String::from_utf8_lossy(&m[&b]).into_owned()
            })
            .collect();
        assert!(
            results.iter().any(|r| r.contains("second, after true")),
            "{results:?}"
        );
        // Same child session, two ends.
        let c = child_id(&p, "c", 1);
        let ends = rig
            .host
            .entries(&c)
            .unwrap()
            .iter()
            .filter(|e| matches!(e.admin(), Some(Admin::End { .. })))
            .count();
        assert_eq!(ends, 2);
    });
}

#[test]
fn a_resumed_plan_does_not_redo_finished_tasks() {
    let store: Rc<MemStore> = Rc::default();
    let hang = Rc::new(Flag::new(true));
    let rule = |hang: Rc<Flag<bool>>| -> Rule {
        Box::new(move |req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                if l.contains("task b") && hang.get() {
                    return Vec::new();
                }
                return text(&format!("did {}", l.lines().next().unwrap_or_default()));
            }
            if l.contains("go") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "a", "prompt": "task a"}, {"name": "b", "prompt": "task b", "after": ["a"]}]}),
                )
            } else {
                text("plan done")
            }
        })
    };
    let p = SessionId("p".into());
    let ws = local(async {
        let rig = rig(Rc::clone(&store), rule(Rc::clone(&hang)), vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        let host = Rc::clone(&rig.host);
        let b = child_id(&p, "b", 1);
        let o = op();
        let run = host.run(&p, Some(Input::Operator(&o, vec![Part::Text("go".into())])));
        let started =
            until(|| rig.store.heads.borrow().contains_key(&b) && rig.model.count(WORKER) == 2);
        tokio::select! {
            _ = run => panic!("b hangs, so the plan cannot end"),
            () = started => {}
        }
        assert_eq!(rig.model.count(WORKER), 2);
        rig.ws.clone()
    });
    // A new Host on the same store: the spawn call has no Result, so it runs again and finds
    // its plan in the log; a is done and is not run again; b is reattached.
    hang.set(false);
    local(async {
        let mut r = rig(Rc::clone(&store), rule(Rc::clone(&hang)), vec![], None);
        r.ws = ws;
        let p2 = r.root("p", "general", Approver::None).await;
        assert_eq!(p2, p);
        let a = child_id(&p, "a", 1);
        let b = child_id(&p, "b", 1);
        let host = Rc::clone(&r.host);
        until(|| {
            host.view(&b).is_ok_and(|_| {
                host.entries(&b)
                    .unwrap()
                    .iter()
                    .any(|e| matches!(e.admin(), Some(Admin::End { .. })))
            })
        })
        .await;
        let worker_runs: Vec<String> = r
            .model
            .log
            .borrow()
            .iter()
            .filter(|q| q.system.starts_with(WORKER))
            .map(|q| format!("{:?}", q.messages.first()))
            .collect();
        assert_eq!(worker_runs.len(), 1, "only b runs again: {worker_runs:?}");
        let a_ends = r.store.logs.borrow()[&a]
            .iter()
            .filter(|e| matches!(e.admin(), Some(Admin::End { .. })))
            .count();
        assert_eq!(a_ends, 1);
    });
}

#[test]
fn spawn_refuses_a_cycle_an_unknown_agent_and_bad_names() {
    local(async {
        let rule: Rule = Box::new(|_, _| text("x"));
        let rig = rig(Rc::default(), rule, vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        let me = Rc::clone(&rig.agents.0);
        let cx = Cx {
            session: &p,
            cell: &FakeCell::new("/w", &[]),
            cancel: tokio::sync::watch::channel(false).1,
            rules: &Default::default(),
            mandate: &[],
            labels: log10_proto::Labels::default(),
            role: "",
        };
        for args in [
            json!({"tasks": [{"name": "a", "prompt": "x", "after": ["b"]}, {"name": "b", "prompt": "y", "after": ["a"]}]}),
            json!({"tasks": [{"name": "a", "prompt": "x", "agent": "far"}]}),
            json!({"tasks": [{"name": "a", "prompt": "x", "agent": "far", "command": ["x"]}]}),
            json!({"tasks": [{"name": "a", "prompt": "x", "command": []}]}),
            json!({"tasks": [{"name": "a", "prompt": "x", "command": ["x"], "model": "m"}]}),
            json!({"tasks": [{"name": "--upload-pack", "prompt": "x"}]}),
            json!({"tasks": [{"name": "parent", "prompt": "x"}]}),
        ] {
            let o = Inner::spawn(&me, &p, args.clone(), &cx).await;
            assert_eq!(o.status, Outcome::Error, "{args}");
        }
        // Nothing was planned.
        assert!(!log_has(&rig.host, &p, |e| matches!(
            e.admin(),
            Some(Admin::Spawn { .. })
        )));
    });
}

/// S6: a duplicate name is refused with the reason (in one plan or against a logged task with
/// another prompt; the same task again is the resume case and passes), a plan refusal is
/// words, and a task that fails before it runs reports Failed with the reason.
#[test]
fn duplicate_names_are_refused_and_a_task_that_cannot_start_says_why() {
    local(async {
        let rule: Rule = Box::new(|_, _| text("x"));
        let rig = rig(Rc::default(), rule, vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        let me = Rc::clone(&rig.agents.0);
        let cell = FakeCell::new("/w", &[]);
        macro_rules! spawn {
            ($args:expr) => {{
                let cx = Cx {
                    session: &p,
                    cell: &cell,
                    cancel: tokio::sync::watch::channel(false).1,
                    rules: &Default::default(),
                    mandate: &[],
                    labels: log10_proto::Labels::default(),
                    role: "",
                };
                Inner::spawn(&me, &p, $args, &cx).await
            }};
        }
        let o =
            spawn!(json!({"tasks": [{"name": "a", "prompt": "x"}, {"name": "a", "prompt": "y"}]}));
        assert!(o.model.contains("two tasks are named `a`"), "{}", o.model);
        let o = spawn!(
            json!({"tasks": [{"name": "a", "prompt": "x", "after": ["b"]}, {"name": "b", "prompt": "y", "after": ["a"]}]})
        );
        assert!(
            o.model.contains("form a cycle") && !o.model.contains("Cycle"),
            "{}",
            o.model
        );
        let o = spawn!(json!({"tasks": [{"name": "a", "prompt": "x"}]}));
        assert_eq!(o.status, Outcome::Ok, "{}", o.model);
        let o = spawn!(json!({"tasks": [{"name": "a", "prompt": "other"}]}));
        assert!(o.model.contains("already has a task `a`"), "{}", o.model);
        let o = spawn!(json!({"tasks": [{"name": "a", "prompt": "x"}]}));
        assert_eq!(o.status, Outcome::Ok, "the same task again: {}", o.model);
        // The wait may return early for the first plan's message; the log is what counts.
        let _ = spawn!(json!({"tasks": [{"name": "b", "prompt": "x", "role": "nosuch"}]}));
        let b = child_id(&p, "b", 1);
        let failed = || {
            rig.store.logs.borrow().get(&b).is_some_and(|l| {
                l.iter().any(|e| {
                    matches!(e.admin(), Some(Admin::End { status: Status::Failed, summary, .. })
                        if summary.contains("did not run") && summary.contains("nosuch"))
                })
            })
        };
        until(failed).await;
    });
}

/// A cell whose bash fails `make check`.
struct Failing;

impl Cell for Failing {
    fn root(&self) -> &str {
        "/w"
    }

    fn run<'a>(
        &'a self,
        _: &'a str,
        args: Value,
        _: tokio::sync::watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        Box::pin(async move {
            let bad = args["command"] == "make check";
            log10_cell::Output {
                model: if bad {
                    "2 tests failed".into()
                } else {
                    "ok".into()
                },
                display: None,
                exit: Some(i32::from(bad)),
                attachments: Vec::new(),
            }
        })
    }

    fn spill<'a>(&'a self, n: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async move { Ok(n.to_owned()) })
    }
}

#[test]
fn the_tier_picks_the_model_and_the_stop_check_decides_verified() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return text("built it");
            }
            if l.contains("go") {
                call(
                    "spawn",
                    json!({"tasks": [
                        {"name": "w", "prompt": "build", "write": true, "tier": "scout"},
                        {"name": "r", "prompt": "read"}]}),
                )
            } else {
                text("done")
            }
        });
        let mut data = BTreeMap::new();
        data.insert(
            RoleName("general".into()),
            log10_host::roles::RoleData {
                models: log10_host::roles::Tiers {
                    scout: Some("small-model".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        data.insert(
            RoleName("worker".into()),
            log10_host::roles::RoleData {
                stop_check: Some("make check".into()),
                ..Default::default()
            },
        );
        let fail: Cells = Rc::new(|_: &Path| Rc::new(Failing) as Rc<dyn Cell>);
        let o = Opts {
            cells: Some(fail),
            data,
            ..Opts::default()
        };
        let rig = rig_with(Rc::default(), rule, vec![], None, o);
        let p = rig.root("p", "general", Approver::None).await;
        rig.host
            .run(
                &p,
                Some(Input::Operator(&op(), vec![Part::Text("go".into())])),
            )
            .await
            .unwrap();
        let (w, r) = (child_id(&p, "w", 1), child_id(&p, "r", 1));
        let model = |id: &SessionId| rig.host.view(id).unwrap().config.unwrap().model;
        assert_eq!(model(&w), "small-model");
        assert_eq!(model(&r), "m");
        let end = |id: &SessionId| {
            rig.host
                .entries(id)
                .unwrap()
                .into_iter()
                .rev()
                .find_map(|e| match e.admin() {
                    Some(Admin::End {
                        verified, summary, ..
                    }) => Some((*verified, summary.clone())),
                    _ => None,
                })
        };
        let (verified, summary) = end(&w).unwrap();
        assert!(
            !verified && summary.contains("check `make check` failed: 2 tests failed"),
            "{summary}"
        );
        // A reader is not checked: its role's command could change the shared workspace.
        assert_eq!(end(&r).unwrap(), (false, "built it".into()));
    });
}

#[test]
fn a_message_waits_in_a_file_until_its_receiver_logs_it_even_across_a_restart() {
    let store: Rc<MemStore> = Rc::default();
    let home = dir("inbox-home");
    let rule = || -> Rule { Box::new(|req, r| text(&format!("got: {}", last(req, r)))) };
    let o = || Opts {
        home: Some(home.clone()),
        ..Opts::default()
    };
    let ws = local(async {
        let rig = rig_with(Rc::clone(&store), rule(), vec![], None, o());
        let p = rig.root("p", "general", Approver::None).await;
        let msg = Input::Agent {
            from: "peer".into(),
            parts: vec![Part::Text("hello from c".into())],
            labels: Labels::of(&["external"]),
        };
        rig.host.deliver(&p, msg).unwrap();
        assert!(rig.host.has_mail(&p));
        assert!(
            rig.host
                .deliver(&p, Input::Operator(&op(), vec![]))
                .is_err()
        );
        rig.ws.clone()
    });
    // The Host stopped before the receiver ran: the message is still on disk.
    local(async {
        let mut rig = rig_with(Rc::clone(&store), rule(), vec![], None, o());
        rig.ws = ws;
        let p = rig.root("p", "general", Approver::None).await;
        assert!(rig.host.has_mail(&p));
        rig.host.run(&p, None).await.unwrap();
        assert!(!rig.host.has_mail(&p));
        let got = rig.host.entries(&p).unwrap().into_iter().any(|e| {
            matches!(e, Entry::Said { speaker: Speaker::Agent { from }, labels, .. }
                if from == "peer" && labels.0.iter().any(|l| l.0 == "external"))
        });
        assert!(got);
        let n = std::fs::read_dir(home.join("inbox").join("p"))
            .unwrap()
            .count();
        assert_eq!(n, 0);
    });
}

/// A cell on the real executor tools, in a directory.
#[cfg(feature = "files")]
struct RealCell(log10_cell::Tools, String);

#[cfg(feature = "files")]
impl Cell for RealCell {
    fn root(&self) -> &str {
        &self.1
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        Box::pin(self.0.run(tool, args, cancel))
    }

    fn spill<'a>(&'a self, _: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async { Err(Error::Cell("no spill".into())) })
    }
}

/// Q1 and Q3 end to end on the real tools: one response with a `write` then a `bash` (the
/// command sees the file just written, so calls run in the order written), and the session's
/// first request carries `<shell>` with the scratch place and `<files>`.
#[cfg(feature = "files")]
#[test]
fn calls_in_one_response_run_in_the_order_written_and_env_lists_the_workspace() {
    local(async {
        let ws = dir("order-ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(ws.join("target")).unwrap();
        std::fs::write(ws.join("src/main.rs"), "").unwrap();
        std::fs::write(ws.join("Cargo.toml"), "").unwrap();
        std::fs::write(ws.join(".gitignore"), "target/\n").unwrap();
        let shell = log10_cell::Shell::detect();
        let show = if shell.name() == "powershell" {
            "Get-Content a.txt"
        } else {
            "cat a.txt"
        };
        let tools = log10_cell::Tools::new(&ws, ".log10/out", shell);
        let cell = Rc::new(RealCell(tools, ws.to_string_lossy().into_owned()));
        let seen: Rc<RefCell<Vec<String>>> = Rc::default();
        let log = Rc::clone(&seen);
        let rule: Rule = Box::new(move |req, r| {
            log.borrow_mut()
                .push(format!("{}\n{}", req.system, all(req, r)));
            if log.borrow().len() > 1 {
                return text("done");
            }
            let c = |id: &str, tool: &str, args: Value| {
                MEvent::Call(Call {
                    id: CallId(id.into()),
                    tool: tool.into(),
                    args: Json(args.to_string()),
                })
            };
            vec![
                c(
                    "w",
                    "write",
                    json!({"path": "a.txt", "content": "written-by-model"}),
                ),
                c("b", "bash", json!({"command": show})),
                usage(),
                MEvent::Stop(Stop::ToolUse),
            ]
        });
        let model = Rc::new(Script::new(rule));
        let role = Role {
            name: RoleName("general".into()),
            system: "SYS".into(),
            extensions: vec!["files".into()],
        };
        let host = Host::new(
            Rc::new(MemStore::default()),
            model,
            seal(),
            dir("order-home"),
            vec![crate::files::extension(false)],
            vec![role],
        )
        .unwrap()
        // `<files>` is for roles whose data lists `files`.
        .with_role_data(std::collections::BTreeMap::from([(
            RoleName("general".into()),
            log10_host::roles::RoleData {
                extensions: vec!["files".into()],
                ..Default::default()
            },
        )]));
        let id = SessionId("o".into());
        let start = Start {
            role: RoleName("general".into()),
            model: "m".into(),
            mode: Some(Mode::Normal),
            approver: Some(Approver::None),
            workspace: ws.clone(),
            front: Front::Interactive,
            cell,
            cell_kind: "none",
        };
        host.start(&op(), id.clone(), start).await.unwrap();
        host.run(
            &id,
            Some(Input::Operator(&op(), vec![Part::Text("go".into())])),
        )
        .await
        .unwrap();
        let seen = seen.borrow();
        assert_eq!(seen.len(), 2, "one round trip for both calls");
        let first = &seen[0];
        assert!(first.contains("scratch=.log10/tmp"), "{first}");
        assert!(
            first.contains("<files>\n") && first.contains("Cargo.toml"),
            "{first}"
        );
        assert!(first.contains("src/\n  main.rs"), "{first}");
        assert!(
            !first.contains("target") && !first.contains(".log10/\n"),
            "{first}"
        );
        assert!(seen[1].contains("written-by-model"), "{}", seen[1]);
    });
}

#[test]
fn the_fleet_topic_shows_each_child_start_and_end() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return text("did it");
            }
            if l.contains("start") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "a", "prompt": "x"}, {"name": "b", "prompt": "y", "after": ["a"], "tier": "scout"}]}),
                )
            } else {
                text("all done")
            }
        });
        let rig = rig(Rc::default(), rule, vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        let mut rx = rig.host.subscribe();
        let end = rig
            .host
            .run(
                &p,
                Some(Input::Operator(&op(), vec![Part::Text("start".into())])),
            )
            .await
            .unwrap();
        assert_eq!(end, TurnEnd::Done);
        let mut seen = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let log10_proto::Event::Delta { topic, change, .. } = ev
                && topic == log10_proto::Topic::Fleet
                && let log10_proto::Change::Task { run, task } = *change
            {
                assert_eq!(run.0, "p");
                seen.push((task.name, task.status));
            }
        }
        for n in ["a", "b"] {
            for s in [Status::Submitted, Status::Working, Status::Completed] {
                assert!(seen.contains(&(n.to_owned(), s)), "{n} {s:?}: {seen:?}");
            }
        }
        let fleet = rig.host.fleet();
        assert_eq!(fleet.len(), 1);
        let t = &fleet[0].tasks;
        assert_eq!(t.len(), 2);
        let b = t.iter().find(|t| t.name == "b").unwrap();
        assert_eq!(
            (b.phase, b.tier, b.status),
            (1, Tier::Scout, Status::Completed)
        );
        assert_eq!(b.session, child_id(&p, "b", 1));
        assert!(b.tokens > 0, "{b:?}");
    });
}

#[test]
fn each_task_runs_with_its_model_effort_and_budget_and_an_overspend_stops_it() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return if l.contains("SPEND") {
                    // One round far over the task's 100 tokens, still asking for more.
                    let call = MEvent::Call(Call {
                        id: CallId("over".into()),
                        tool: "fetch".into(),
                        args: Json("{}".into()),
                    });
                    let big = MEvent::Usage(Usage {
                        input: 5000,
                        ..Usage::default()
                    });
                    vec![call, big, MEvent::Stop(Stop::ToolUse)]
                } else {
                    text("small done")
                };
            }
            if l.contains("start") {
                call(
                    "spawn",
                    json!({"tasks": [
                        {"name": "a", "prompt": "SPEND", "model": "m-small", "effort": "low", "budget": {"tokens": 100}},
                        {"name": "b", "prompt": "light", "model": "m-big", "effort": "high"}]}),
                )
            } else if l.contains("bad provider") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "c", "prompt": "x", "provider": "nope"}]}),
                )
            } else {
                text(&format!("ok: {l}"))
            }
        });
        let rig = rig(Rc::default(), rule, vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        let me = op();
        let go = |t: &str| Some(Input::Operator(&me, vec![Part::Text(t.into())]));
        rig.host.run(&p, go("start")).await.unwrap();
        let seen: Vec<(String, Option<String>)> = rig
            .model
            .settings
            .borrow()
            .iter()
            .map(|s| (s.model.clone(), s.effort.clone()))
            .collect();
        assert!(
            seen.contains(&("m-small".into(), Some("low".into()))),
            "{seen:?}"
        );
        assert!(
            seen.contains(&("m-big".into(), Some("high".into()))),
            "{seen:?}"
        );
        let ra = last_report(&rig.host, &child_id(&p, "a", 1), "a", false).await;
        assert_eq!(ra.status(), Status::Failed);
        assert!(
            ra.summary().contains("budget of 100 tokens"),
            "{}",
            ra.summary()
        );
        let rb = last_report(&rig.host, &child_id(&p, "b", 1), "b", false).await;
        assert_eq!(rb.status(), Status::Completed);
        // A budget stop is not retried: a second attempt would spend it again.
        assert!(rig.host.view(&child_id(&p, "a", 2)).is_err());
        // The child's config records what it ran with.
        let c = rig
            .host
            .view(&child_id(&p, "a", 1))
            .unwrap()
            .config
            .unwrap();
        assert_eq!(
            (c.model.as_str(), c.effort.as_deref()),
            ("m-small", Some("low"))
        );
        // A connection the person did not configure is refused by name.
        rig.host.run(&p, go("bad provider")).await.unwrap();
        let last_result = rig.model.log.borrow().last().map(|r| all(r, &|_| None));
        assert!(
            rig.host.entries(&p).unwrap().iter().any(|e| matches!(
                e,
                Entry::Result {
                    status: Outcome::Error,
                    ..
                }
            )),
            "{last_result:?}"
        );
        assert!(rig.host.view(&child_id(&p, "c", 1)).is_err());
    });
}

#[test]
fn a_budget_can_only_narrow_what_the_plan_has_left() {
    let mut m = root_mandate();
    let b = BudgetArgs { tokens: Some(200) };
    let e = narrow(&mut m, &b, 100, "t").unwrap_err().to_string();
    assert!(e.contains("200 tokens is more than the 100"), "{e}");
    let ok = BudgetArgs { tokens: Some(50) };
    narrow(&mut m, &ok, 100, "t").unwrap();
    assert_eq!(m.budget.tokens, 50);
    // An unknown key (the removed cost_usd) is refused, not ignored.
    assert!(serde_json::from_str::<BudgetArgs>(r#"{"cost_usd":1}"#).is_err());
}

fn root_mandate() -> Mandate {
    Mandate {
        view: log10_proto::View {
            workspace: log10_proto::Workspace::Rw,
            hidden: Default::default(),
            readonly: Default::default(),
            labelled: Default::default(),
        },
        mode: Mode::Normal,
        rules: Vec::new(),
        budget: log10_proto::Budget {
            tokens: u64::MAX,
            deadline_ms: None,
            agents: u32::MAX,
            concurrency: u32::MAX,
            writers: u32::MAX,
            questions: u32::MAX,
        },
    }
}

/// The `bash` calls a task session's log holds (what a command-line agent ran).
fn ran(host: &TestHost, id: &SessionId) -> Vec<Value> {
    host.entries(id)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Turn { calls, .. } => Some(calls),
            _ => None,
        })
        .flatten()
        .filter(|c| c.tool == "bash")
        .map(|c| serde_json::from_str(&c.args.0).unwrap())
        .collect()
}

#[test]
fn a_command_agent_is_a_plan_task_saved_by_name_with_checked_values() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return text("kid done");
            }
            if l.contains("start") {
                call(
                    "spawn",
                    json!({"tasks": [
                        {"name": "kid", "prompt": "think"},
                        {"name": "cli", "prompt": "do it", "role": "cli", "model": "m1",
                         "command": ["fakecli", "--model", "{model}", "{prompt}"],
                         "save_as": {"name": "fake", "about": "A fake CLI", "model": ["m1", "m2"]}},
                        {"name": "sum", "prompt": "gather", "role": "cli", "agent": "fake",
                         "model": "m2", "after": ["kid", "cli"]}]}),
                )
            } else if l.contains("bad value") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "x", "prompt": "p", "role": "cli", "agent": "fake", "model": "m9"}]}),
                )
            } else {
                text(&format!("ok: {l}"))
            }
        });
        let allow: ApproveFn = Rc::new(|card, inst| {
            Some(op().answer(
                card.request.clone(),
                inst.key.clone(),
                Choice::Allow,
                Scope::Once,
            ))
        });
        let home = dir("cli-home");
        let o = Opts {
            home: Some(home.clone()),
            ..Opts::default()
        };
        let rig = rig_with(
            Rc::default(),
            rule,
            vec![crate::files::extension(false)],
            Some(allow),
            o,
        );
        rig.agents
            .with_home(Rc::new(log10_host::tool::FsHome(home.clone())));
        let p = rig.root("p", "general", Approver::Developer).await;
        let me = op();
        let go = |t: &str| Some(Input::Operator(&me, vec![Part::Text(t.into())]));
        assert_eq!(rig.host.run(&p, go("start")).await.unwrap(), TurnEnd::Done);
        // Each ran as a program with its own arguments; the third after both others.
        let cli = ran(&rig.host, &child_id(&p, "cli", 1));
        assert_eq!(cli[0]["argv"], json!(["fakecli", "--model", "m1", "do it"]));
        let sum = ran(&rig.host, &child_id(&p, "sum", 1));
        let argv = sum[0]["argv"].as_array().unwrap();
        assert_eq!(argv[..3], [json!("fakecli"), json!("--model"), json!("m2")]);
        let prompt = argv[3].as_str().unwrap();
        assert!(
            prompt.starts_with("gather") && prompt.contains("kid done"),
            "{prompt}"
        );
        // All three are in the fleet with their state and model.
        let fleet = rig.host.fleet();
        let tasks = &fleet[0].tasks;
        assert_eq!(tasks.len(), 3);
        assert!(
            tasks.iter().all(|t| t.status == Status::Completed),
            "{tasks:?}"
        );
        let m = |n: &str| tasks.iter().find(|t| t.name == n).unwrap().model.clone();
        assert_eq!((m("cli"), m("sum")), ("m1".to_owned(), "m2".to_owned()));
        // The answer of an outside command is `external` in the parent, as an A2A Task.
        let spawn_result = rig
            .host
            .entries(&p)
            .unwrap()
            .into_iter()
            .find_map(|e| match e {
                Entry::Result { labels, .. } => Some(labels),
                _ => None,
            });
        assert!(spawn_result.unwrap().0.iter().any(|l| l.0 == "external"));
        // Saved, marked as a model's; listed by name and values, never by its command line.
        let saved = std::fs::read_to_string(home.join(SAVED)).unwrap();
        assert!(
            saved.contains("[fake]") && saved.contains("by = \"model\""),
            "{saved}"
        );
        let list = rig.agents.targets(&log10_host::tool::FsHome(home.clone()));
        assert!(
            list.contains("- fake: A fake CLI (model: m1 | m2)"),
            "{list}"
        );
        assert!(!list.contains("fakecli"), "{list}");
        // A value outside the saved list is refused with the list.
        rig.host.run(&p, go("bad value")).await.unwrap();
        let last_req = rig.model.log.borrow().last().cloned().unwrap();
        let blobs = load_blobs(&last_req, &*rig.store).await;
        let said = last(&last_req, &|b| blobs.get(b).map(Vec::as_slice));
        assert!(said.contains("model `m9` is not one of [m1, m2]"), "{said}");
        // An entry saved from an `external` context is neither listed nor run.
        std::fs::write(
            home.join(SAVED),
            format!(
                "{saved}\n[tainted]\nabout = \"x\"\ncommand = [\"x\"]\nlabels = [\"external\"]\n"
            ),
        )
        .unwrap();
        let list = rig.agents.targets(&log10_host::tool::FsHome(home));
        assert!(!list.contains("tainted"), "{list}");
    });
}

#[test]
fn cancelling_the_owner_cancels_every_task_of_its_plan() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            if req.system.starts_with(WORKER) {
                return Vec::new(); // a model that never answers
            }
            if last(req, r).contains("start") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "a", "prompt": "x"}, {"name": "b", "prompt": "y", "after": ["a"]}]}),
                )
            } else {
                text("?")
            }
        });
        let rig = rig(Rc::default(), rule, vec![], None);
        let p = rig.root("p", "general", Approver::None).await;
        let (h, pp) = (Rc::clone(&rig.host), p.clone());
        let run = tokio::task::spawn_local(async move {
            let me = op();
            h.run(
                &pp,
                Some(Input::Operator(&me, vec![Part::Text("start".into())])),
            )
            .await
        });
        let a = child_id(&p, "a", 1);
        until(|| rig.host.is_running(&a)).await;
        rig.host.cancel(&p).unwrap();
        assert_eq!(run.await.unwrap().unwrap(), TurnEnd::Cancelled);
        for _ in 0..20_000 {
            tokio::task::yield_now().await;
        }
        let f = rig.host.fleet();
        assert!(
            f.first()
                .is_some_and(|r| r.tasks.iter().all(|t| t.status == Status::Canceled)),
            "{f:?}"
        );
    });
}

/// A tool whose result carries a PNG (a screenshot).
struct Shot;

struct ShotTool(ToolSpec);

impl Tool for ShotTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        Vec::new()
    }

    fn run<'a>(&'a self, _: Value, _: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async {
            Output {
                attachments: vec![("image/png".into(), vec![137, 80, 78, 71])],
                ..Output::ok("took a screenshot")
            }
        })
    }
}

impl Extension for Shot {
    fn id(&self) -> &str {
        "shot"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        vec![Rc::new(ShotTool(spec(
            "shot",
            "Take a screenshot.",
            json!({"type": "object"}),
            false,
        )))]
    }
}

/// The request after a `shot`, for a model that reads PNG (`png`) or not.
async fn after_shot(png: bool) -> (Request, String) {
    let rule: Rule = Box::new(|req, r| {
        if last(req, r).contains("look") {
            call("shot", json!({}))
        } else {
            text("seen")
        }
    });
    let home = dir("shot-home");
    if png {
        std::fs::write(
            home.join("models.toml"),
            "[models.\"m\"]\nattachments = [\"image/png\"]\n",
        )
        .unwrap();
    }
    let o = Opts {
        home: Some(home),
        ..Opts::default()
    };
    let rig = rig_with(Rc::default(), rule, vec![Rc::new(Shot)], None, o);
    let p = rig.root("p", "cli", Approver::None).await;
    let me = op();
    rig.host
        .run(
            &p,
            Some(Input::Operator(&me, vec![Part::Text("look".into())])),
        )
        .await
        .unwrap();
    let req = rig.model.log.borrow().last().cloned().unwrap();
    let blobs = load_blobs(&req, &*rig.store).await;
    let text = all(&req, &|b| blobs.get(b).map(Vec::as_slice));
    (req, text)
}

#[test]
fn a_results_image_reaches_a_model_that_reads_it_and_is_named_for_one_that_does_not() {
    local(async {
        let (req, _) = after_shot(true).await;
        let sent = req
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|p| matches!(p, KPart::Attachment { media, .. } if media == "image/png"));
        assert!(sent, "{:?}", req.messages.last());
        let (req, text) = after_shot(false).await;
        assert!(
            !req.messages
                .iter()
                .flat_map(|m| &m.parts)
                .any(|p| matches!(p, KPart::Attachment { .. }))
        );
        assert!(text.contains("is not shown to you"), "{text}");
    });
}
