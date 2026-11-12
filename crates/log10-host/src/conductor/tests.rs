use super::child::estimate;
use super::resume::{Fate, fate};
use super::*;
use crate::cell::Output;
use crate::error::ModelError;
use crate::model::{Item, Resolve, Settings};
use crate::testutil::{MemStore, Round, call, calls, text, tmp};
use log10_kernel::entry::{Blob, Call, Source, Usage};
use log10_kernel::mandate::{Budget, Workspace};
use log10_kernel::policy::Policy;
use log10_kernel::project::{Part, Request, Role};
use log10_kernel::taint::taint;
use log10_proto::{Choice, Mode, Scope};
use serde_json::json;
use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::task::{LocalSet, yield_now};

type LeaderFn = Box<dyn FnMut(&Request, usize) -> Round>;
type Cond = Conductor<MemStore, Conduct, Rec>;

/// One request the model received.
struct Seen {
    leader: bool,
    task: String,
    text: String,
    tokens: u64,
    model: String,
    max_output: Option<u32>,
}

/// Leader requests are answered by `leader(request, n)`; a child answers `done <task>` (or its
/// scripted answer), after one scripted call and a gate if it has them. Usage is the request's
/// own size, so budgets are exercised by what is really sent.
struct Conduct {
    leader: RefCell<LeaderFn>,
    seen: RefCell<Vec<Seen>>,
    gates: RefCell<HashMap<String, Rc<Notify>>>,
    first_call: RefCell<HashMap<String, Call>>,
    answers: RefCell<HashMap<String, String>>,
    /// Requests of a task that fail before an answer comes.
    failures: RefCell<HashMap<String, u32>>,
    /// Requests of a task that get a 429 first.
    limited: RefCell<HashMap<String, u32>>,
}

impl Conduct {
    fn new(leader: impl FnMut(&Request, usize) -> Round + 'static) -> Rc<Self> {
        Rc::new(Self {
            leader: RefCell::new(Box::new(leader)),
            seen: RefCell::default(),
            gates: RefCell::default(),
            first_call: RefCell::default(),
            answers: RefCell::default(),
            failures: RefCell::default(),
            limited: RefCell::default(),
        })
    }

    fn gate(&self, task: &str) -> Rc<Notify> {
        let g = Rc::new(Notify::new());
        self.gates.borrow_mut().insert(task.into(), g.clone());
        g
    }

    fn of_task(&self, task: &str) -> Vec<String> {
        let seen = self.seen.borrow();
        seen.iter()
            .filter(|s| s.task == task)
            .map(|s| s.text.clone())
            .collect()
    }

    fn leaders(&self) -> Vec<String> {
        let seen = self.seen.borrow();
        seen.iter()
            .filter(|s| s.leader)
            .map(|s| s.text.clone())
            .collect()
    }
}

fn task_of(req: &Request) -> String {
    let mut texts = req.messages.iter().skip(1).flat_map(|m| &m.parts);
    texts
        .find_map(|p| match p {
            Part::Text(t) if t.starts_with("do ") => t.split_whitespace().nth(1).map(str::to_owned),
            _ => None,
        })
        .unwrap_or_default()
}

impl Model for Conduct {
    async fn send(
        &self,
        req: &Request,
        s: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        let mut flat = req.system.clone();
        for p in req.messages.iter().flat_map(|m| &m.parts) {
            match p {
                Part::Text(t) => flat += t,
                Part::Result { body, .. } => {
                    flat += &String::from_utf8_lossy(&resolve(body).unwrap_or_default());
                }
                Part::Call(c) => flat += &c.input.to_string(),
                Part::Reasoning(_) => {}
            }
        }
        let tokens = estimate(req, resolve);
        let leader = req.system.contains("You are the conductor");
        let task = if leader { String::new() } else { task_of(req) };
        let n = self.seen.borrow().iter().filter(|x| x.leader).count();
        self.seen.borrow_mut().push(Seen {
            leader,
            task: task.clone(),
            text: flat,
            tokens,
            model: s.model.clone(),
            max_output: s.max_output,
        });
        let broken = {
            let mut f = self.failures.borrow_mut();
            f.get_mut(&task)
                .filter(|n| **n > 0)
                .map(|n| *n -= 1)
                .is_some()
        };
        let throttled = {
            let mut f = self.limited.borrow_mut();
            f.get_mut(&task)
                .filter(|n| **n > 0)
                .map(|n| *n -= 1)
                .is_some()
        };
        if throttled {
            let retry_after = Some(Duration::ZERO);
            return Err(ModelError::RateLimited { retry_after }.into());
        }
        if broken {
            return Err(ModelError::Fatal("boom".into()).into());
        }
        let round = if leader {
            (self.leader.borrow_mut())(req, n)
        } else {
            let after_tool = req.messages.last().is_some_and(|m| m.role == Role::Tool);
            let first = self.first_call.borrow().get(&task).cloned();
            match first {
                Some(c) if !after_tool => calls(vec![c], tokens),
                _ => {
                    let a = self.answers.borrow().get(&task).cloned();
                    text(&a.unwrap_or_else(|| format!("done {task}")), tokens)
                }
            }
        };
        let gate = self.gates.borrow().get(&task).cloned();
        if let Some(g) = gate {
            g.notified().await;
        }
        let (tx, rx) = channel(64);
        if let Round::Events(evs) = round {
            for e in evs {
                tx.send(Ok(e)).await.unwrap();
            }
        }
        Ok(rx)
    }
}

/// Records every call; `read` returns text that must never reach a leader.
struct Rec {
    path: PathBuf,
    log: Rc<RefCell<Vec<(PathBuf, String)>>>,
}

impl Cell for Rec {
    async fn run(&self, name: &str, args: &Value) -> Result<Output, Error> {
        self.log
            .borrow_mut()
            .push((self.path.clone(), name.to_owned()));
        let model = if name == "read" {
            "RAW_CHILD_OUTPUT_XYZ".into()
        } else {
            format!("ok {name}")
        };
        // A stop-check whose command says FAILCHECK fails, any other command passes.
        let failing = name == "bash"
            && args["command"]
                .as_str()
                .is_some_and(|c| c.contains("FAILCHECK"));
        Ok(Output {
            model,
            display: None,
            exit: Some(i32::from(failing)),
        })
    }
    fn effect(&self, _: &str, _: &Value) -> Option<log10_kernel::policy::Effect> {
        None
    }
    async fn cancel(&self) -> Result<(), Error> {
        Ok(())
    }
}

fn mandate(tokens: u64, agents: u32, concurrency: u32) -> Mandate {
    Mandate {
        view: log10_kernel::mandate::View {
            workspace: Workspace::Rw,
            net: Default::default(),
            connectors: Default::default(),
        },
        policy: Policy {
            mode: Mode::Auto,
            rules: vec![],
        },
        budget: Budget {
            tokens,
            agents,
            concurrency,
        },
    }
}

fn params(model: &str) -> Params {
    Params {
        settings: Settings {
            model: model.into(),
            effort: None,
            max_output: None,
        },
        window: 0,
        tier_boundary: None,
    }
}

struct Rig {
    cond: Cond,
    model: Rc<Conduct>,
    store: Rc<MemStore>,
    ws: PathBuf,
    cells: Rc<RefCell<Vec<(PathBuf, String)>>>,
    notes: Rc<RefCell<Vec<Notice>>>,
}

/// A conductor on `store` and `ws`; building a second one on the same ones is a restart.
fn rig_on(
    store: Rc<MemStore>,
    ws: PathBuf,
    model: Rc<Conduct>,
    m: Mandate,
    task_tokens: u64,
) -> Rig {
    rig_full(store, ws, model, m, task_tokens, None)
}

/// `check`: the Builder's stop-check command.
fn rig_full(
    store: Rc<MemStore>,
    ws: PathBuf,
    model: Rc<Conduct>,
    m: Mandate,
    task_tokens: u64,
    check: Option<&str>,
) -> Rig {
    let builder = || Builder::coding(check.map(str::to_owned));
    let cells = Rc::new(RefCell::new(Vec::new()));
    let log = cells.clone();
    let host = HostCfg {
        store: store.clone(),
        model: model.clone(),
        make_cell: Box::new(move |p: &Path| Rec {
            path: p.to_path_buf(),
            log: log.clone(),
        }),
        builder: builder(),
        params: params("work-m"),
        net: "none".into(),
        sandbox: "none".into(),
        home: None,
        mode: Mode::ReadOnly,
    };
    let cfg = Config {
        dir: ws.join(".log10"),
        mandate: m,
        task_tokens,
        tiers: Tiers {
            lead: params("lead-m"),
            work: params("work-m"),
            scout: params("scout-m"),
        },
        builders: vec![builder()],
    };
    let notes = Rc::new(RefCell::new(Vec::new()));
    let n = notes.clone();
    let cond = Conductor::new(
        Rc::new(host),
        cfg,
        Box::new(move |x| n.borrow_mut().push(x)),
    );
    Rig {
        cond,
        model,
        store,
        ws,
        cells,
        notes,
    }
}

fn rig(name: &str, model: Rc<Conduct>, m: Mandate, task_tokens: u64) -> Rig {
    let ws = tmp(name);
    rig_on(Rc::new(MemStore::default()), ws, model, m, task_tokens)
}

fn big() -> Mandate {
    mandate(10_000_000, 2000, 8)
}

/// Lets the local tasks run until `f` holds; it sleeps now and then so a waiting test does not
/// keep a core busy (the timing-based tests of other modules run beside it).
async fn until(mut f: impl FnMut() -> bool) {
    for i in 0..3_000_000u32 {
        if f() {
            return;
        }
        if i % 256 == 255 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        } else {
            yield_now().await;
        }
    }
    panic!("the condition never held");
}

async fn settle(c: &Cond) {
    until(|| c.quiet()).await;
}

async fn local<F: Future>(f: F) -> F::Output {
    LocalSet::new().run_until(f).await
}

fn ws_str(r: &Rig) -> String {
    r.ws.to_string_lossy().into_owned()
}

fn spawn_call(tasks: Value) -> Round {
    calls(vec![call("c1", "spawn", json!({ "tasks": tasks }))], 10)
}

fn t(name: &str, after: &[&str]) -> Value {
    json!({"name": name, "prompt": format!("do {name}"), "after": after})
}

fn brief_of(req: &Request) -> String {
    let m = req.messages.get(1);
    let parts = m.map(|m| m.parts.as_slice()).unwrap_or_default();
    parts
        .iter()
        .filter_map(|p| {
            if let Part::Text(t) = p {
                Some(t.clone())
            } else {
                None
            }
        })
        .collect()
}

/// Episode logs (`ep-*`), each as its entries.
async fn episodes(store: &MemStore) -> Vec<(SessionId, Vec<Entry>)> {
    let mut out = Vec::new();
    for id in store
        .sessions()
        .await
        .unwrap()
        .into_iter()
        .filter(|i| i.0.starts_with("ep-"))
    {
        let es = store.read(&id, Seq(0)).await.unwrap();
        out.push((id, es));
    }
    out
}

fn brief_text(es: &[Entry]) -> String {
    es.iter()
        .find_map(|e| match e {
            Entry::User { text } if !text.starts_with("<env>") => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "current_thread")]
async fn two_hundred_tasks_cost_the_leader_two_requests() {
    let workers: Vec<String> = (0..198).map(|i| format!("w{i}")).collect();
    let w = workers.clone();
    let model = Conduct::new(move |_, n| match n {
        0 => {
            let mut tasks: Vec<Value> = w.iter().map(|n| t(n, &[])).collect();
            let all: Vec<&str> = w.iter().map(String::as_str).collect();
            tasks.push(t("synth", &all));
            tasks.push(t("verify", &["synth"]));
            spawn_call(Value::Array(tasks))
        }
        _ => text("all done", 5),
    });
    let r = rig("w12-200", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "audit the repo").unwrap();
        settle(&r.cond).await;
        {
            let seen = r.model.seen.borrow();
            let leader: Vec<&Seen> = seen.iter().filter(|s| s.leader).collect();
            let kids: Vec<&Seen> = seen.iter().filter(|s| !s.leader).collect();
            // The launch, and the read of the synthesis: nothing else.
            assert_eq!(leader.len(), 2);
            assert_eq!(kids.len(), 200);
            let pos = |n: &str| kids.iter().position(|s| s.task == n).unwrap();
            for n in &workers {
                assert!(pos(n) < pos("synth"), "{n} ran after synth");
            }
            assert!(pos("synth") < pos("verify"));
            // The synthesis follows 198 reports and still gets a bounded prompt: refs and heads only.
            assert!(
                kids[pos("synth")].text.len() < 20_000,
                "{}",
                kids[pos("synth")].text.len()
            );
            assert!(
                leader[1].text.contains("done verify"),
                "the read request carries the verify report"
            );
            assert!(
                !leader[1].text.contains("done w17"),
                "raw worker output reached the leader"
            );
            assert!(leader[1].tokens < 5_000);
        }
        // The limit is held in what the fleet was told: never more than 8 running.
        let (mut live, mut peak) = (HashSet::new(), 0);
        for n in r.notes.borrow().iter() {
            if let Notice::Task(_, task) = n {
                if task.status == Status::Running {
                    live.insert(task.name.clone());
                } else {
                    live.remove(&task.name);
                }
                peak = peak.max(live.len());
            }
        }
        assert!((1..=8).contains(&peak), "peak {peak}");
        // The leader has been told, so the run left memory; the fleet was told every task is Done.
        assert!(r.cond.fleet().is_empty());
        let states = last_states(&r);
        assert_eq!(states.len(), 200);
        assert!(states.values().all(|s| *s == Status::Done));
        let root = SessionId(format!("root-{}", run_of(&r).0));
        let log = r.store.read(&root, Seq(0)).await.unwrap();
        let reported = Entry::Admin(Admin::Control(Control::Reported));
        assert!(log.contains(&reported));
        // The leader's wake is an A2A status update in the run's log.
        let wake = log.iter().any(|e| {
            matches!(e, Entry::Observation { source: Source::Host, text }
                if serde_json::from_str::<a2a::TaskStatusUpdateEvent>(text)
                    .is_ok_and(|ev| ev.status.state == a2a::TaskState::Completed))
        });
        assert!(wake, "{log:?}");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_restart_does_not_redo_finished_tasks() {
    // Only the first host's leader launches the plan; after the restart it is only woken.
    let plan = |launch: bool| {
        move |_: &Request, n: usize| match (launch, n) {
            (true, 0) => spawn_call(json!([
                t("a", &[]),
                t("b", &[]),
                t("c", &["a", "b"]),
                t("d", &["c"])
            ])),
            _ => text("finished", 5),
        }
    };
    let store = Rc::new(MemStore::default());
    let ws = tmp("w12-restart");
    let first = Conduct::new(plan(true));
    let _never = first.gate("c");
    let r1 = rig_on(
        store.clone(),
        ws.clone(),
        first.clone(),
        mandate(1_000_000, 100, 2),
        50_000,
    );
    let ls = LocalSet::new();
    ls.run_until(async {
        r1.cond.start().await.unwrap();
        r1.cond.say(&ws_str(&r1), "build it").unwrap();
        until(|| first.seen.borrow().iter().any(|s| s.task == "c")).await;
    })
    .await;
    drop(r1);
    drop(ls); // the host dies with c waiting for its model
    let second = Conduct::new(plan(false));
    let r2 = rig_on(
        store,
        ws,
        second.clone(),
        mandate(1_000_000, 100, 2),
        50_000,
    );
    local(async {
        r2.cond.start().await.unwrap();
        settle(&r2.cond).await;
        let kids: Vec<String> = second
            .seen
            .borrow()
            .iter()
            .filter(|s| !s.leader)
            .map(|s| s.task.clone())
            .collect();
        assert_eq!(kids, ["c", "d"], "finished tasks must not run again");
        // The run was not reported before the crash, so it is reported now, once.
        assert_eq!(
            second.leaders().len(),
            1,
            "{:?}",
            second
                .leaders()
                .iter()
                .map(|l| l.split("<env>").last().unwrap_or("").to_owned())
                .collect::<Vec<_>>()
        );
        let states = last_states(&r2);
        assert!(
            states["c"] == Status::Done && states["d"] == Status::Done,
            "{states:?}"
        );
        // A third start has nothing left to do.
        let third = Conduct::new(plan(false));
        let r3 = rig_on(
            r2.store.clone(),
            r2.ws.clone(),
            third.clone(),
            big(),
            50_000,
        );
        r3.cond.start().await.unwrap();
        settle(&r3.cond).await;
        assert!(third.seen.borrow().is_empty());
    })
    .await;
}

fn net() -> Effect {
    Effect::Net {
        host: "pypi.org".into(),
        send: false,
        listed: false,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn identical_approvals_make_one_card_and_a_run_answer_reaches_every_descendant() {
    let model = Conduct::new(|_, n| match n {
        0 => spawn_call(json!([t("a", &[]), t("b", &[]), t("c", &[]), t("d", &[])])),
        1 => spawn_call(json!([t("z", &[])])),
        _ => text("ok", 5),
    });
    let gates: Vec<_> = ["a", "b", "c", "d", "z"].map(|n| model.gate(n)).into();
    let r = rig("w12-attn", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "fetch things").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 4)).await;
        let run = r.cond.fleet()[0].run.clone();
        let sid = |n: &str| SessionId(format!("{}-{n}", run.0));
        let got: Rc<RefCell<Vec<Result<Grant, Denied>>>> = Rc::default();
        for n in ["a", "b", "c"] {
            let (c, g, s) = (r.cond.clone(), got.clone(), sid(n));
            tokio::task::spawn_local(async move {
                let res = c.0.authorize(&s, net()).await;
                g.borrow_mut().push(res);
            });
        }
        until(|| r.cond.attention().first().is_some_and(|i| i.count == 3)).await;
        let cards = r.cond.attention();
        assert_eq!(cards.len(), 1, "twelve agents or three, one card");
        assert_eq!(
            cards[0].scopes,
            vec![Scope::Once, Scope::Run, Scope::Always]
        );
        let lives: Vec<Life> = {
            let st = r.cond.0.st.borrow();
            st.runs[0]
                .tasks
                .iter()
                .map(|t| st.runs[0].life(t))
                .collect()
        };
        let waiting = lives.iter().filter(|l| **l == Life::Approval).count();
        assert_eq!(waiting, 3, "{lives:?}");
        assert_eq!(lives.iter().filter(|l| **l == Life::Running).count(), 1);
        let ans = Answer {
            request: cards[0].request.clone(),
            choice: Choice::Allow,
            scope: Scope::Run,
        };
        r.cond.answer(ans).await.unwrap();
        until(|| got.borrow().len() == 3).await;
        assert!(
            got.borrow()
                .iter()
                .all(|g| g.as_ref().is_ok_and(|g| *g.key() == net().key()))
        );
        assert!(r.cond.attention().is_empty());
        // d never asked: the answer reaches it anyway, with no new card.
        assert!(r.cond.0.authorize(&sid("d"), net()).await.is_ok());
        assert!(r.cond.attention().is_empty());
        let root = r
            .store
            .read(&SessionId(format!("root-{}", run.0)), Seq(0))
            .await
            .unwrap();
        assert!(
            root.iter()
                .any(|e| matches!(e, Entry::Admin(Admin::Rule(_))))
        );
        // Another run does not inherit it.
        r.cond.say(&ws_str(&r), "second job").unwrap();
        until(|| r.cond.fleet().len() == 2).await;
        let z = SessionId(format!("{}-z", r.cond.fleet()[1].run.0));
        let c = r.cond.clone();
        tokio::task::spawn_local(async move { drop(c.0.authorize(&z, net()).await) });
        until(|| r.cond.attention().len() == 1).await;
        // "Once" gives a grant to that card's waiter and writes no rule.
        let ans = Answer {
            request: r.cond.attention()[0].request.clone(),
            choice: Choice::Deny,
            scope: Scope::Once,
        };
        r.cond.answer(ans).await.unwrap();
        assert!(r.cond.attention().is_empty());
        drop(gates);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn no_request_goes_out_past_a_childs_reservation() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[]), t("b", &[])]))
        } else {
            text("ok", 5)
        }
    });
    for n in ["a", "b"] {
        model
            .first_call
            .borrow_mut()
            .insert(n.into(), call("k", "read", json!({"path": "x"})));
    }
    let r = rig("w12-cap", model, big(), 1_100);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        for n in ["a", "b"] {
            let used: u64 = r
                .model
                .seen
                .borrow()
                .iter()
                .filter(|s| s.task == n)
                .map(|s| s.tokens)
                .sum();
            assert!(used <= 1_100, "{n} used {used}");
            let toks: Vec<u64> = r
                .model
                .seen
                .borrow()
                .iter()
                .filter(|s| s.task == n)
                .map(|s| s.tokens)
                .collect();
            assert_eq!(
                toks.len(),
                1,
                "the second request must not be sent: {toks:?}"
            );
        }
        assert!(last_states(&r).values().all(|s| *s == Status::Failed));
        // The leader is woken about the failure and reads why.
        assert!(
            r.model
                .leaders()
                .iter()
                .any(|l| l.contains("budget exhausted"))
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn the_runs_budget_decides_how_many_tasks_start() {
    let names: Vec<String> = (0..8).map(|i| format!("t{i}")).collect();
    let n2 = names.clone();
    let model = Conduct::new(move |_, n| {
        if n == 0 {
            spawn_call(Value::Array(n2.iter().map(|x| t(x, &[])).collect()))
        } else {
            text("ok", 5)
        }
    });
    // Each child costs about 700 tokens against a 1,500 reservation; the run holds 4,500.
    let r = rig("w12-run-budget", model, mandate(4_500, 100, 3), 1_500);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        let used: u64 = r
            .model
            .seen
            .borrow()
            .iter()
            .filter(|s| !s.leader)
            .map(|s| s.tokens)
            .sum();
        assert!(used <= 4_500, "used {used}");
        let tasks = r.cond.fleet()[0].tasks.clone();
        let started = tasks.iter().filter(|t| t.status != Status::Pending).count();
        assert!((3..8).contains(&started), "{started} started");
        assert!(tasks.iter().any(|t| t.status == Status::Pending));
        assert!(r.model.leaders().iter().any(|l| l.contains("token budget")));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_thousand_wakes_keep_the_leaders_request_small_and_free_of_the_past() {
    let model = Conduct::new(|req, n| {
        let brief = brief_of(req);
        let after_tool = req.messages.last().is_some_and(|m| m.role == Role::Tool);
        if n == 0 {
            spawn_call(json!([t("t", &[])]))
        } else if brief.contains("recall please") && !after_tool {
            calls(
                vec![call(
                    "r1",
                    "recall",
                    json!({"query": "UNIQUE_REQ_TEXT_ABC"}),
                )],
                5,
            )
        } else {
            text("noted", 5)
        }
    });
    model
        .first_call
        .borrow_mut()
        .insert("t".into(), call("k", "read", json!({"path": "x"})));
    let r = rig("w12-1000", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond
            .say(&ws_str(&r), "please do UNIQUE_REQ_TEXT_ABC")
            .unwrap();
        settle(&r.cond).await;
        for i in 0..1000 {
            r.cond.say(&ws_str(&r), &format!("msg-{i}-end")).unwrap();
            settle(&r.cond).await;
        }
        let leaders = r.model.leaders();
        assert_eq!(leaders.len(), 2 + 1000);
        // The report wake (2nd request) holds the typed summary and not the child's raw output.
        assert!(leaders[1].contains("done t"));
        assert!(!leaders[1].contains("RAW_CHILD_OUTPUT_XYZ"));
        let later = &leaders[2..];
        // The first of them still holds the last exchange: the human's request of the finished run.
        assert!(later[0].contains("UNIQUE_REQ_TEXT_ABC") && !later[0].contains("done t"));
        let later = &later[1..];
        let (min, max) = (
            later.iter().map(String::len).min().unwrap(),
            later.iter().map(String::len).max().unwrap(),
        );
        assert!(max < 16 * 1024, "request {max} bytes");
        assert!(max - min < 200, "the size grew with use: {min}..{max}");
        for (i, l) in later.iter().enumerate() {
            assert!(
                !l.contains("UNIQUE_REQ_TEXT_ABC")
                    && !l.contains("done t")
                    && !l.contains("RAW_CHILD_OUTPUT_XYZ"),
                "wake {i} carries a finished run"
            );
            // Only the last exchange survives: not the human's words from two wakes ago.
            if i >= 1 {
                assert!(
                    !l.contains(&format!("msg-{}-end", i - 1)),
                    "wake {i} carries an old episode"
                );
            }
        }
        // A wake that asks for the past gets it, in that episode only.
        r.cond.say(&ws_str(&r), "recall please").unwrap();
        settle(&r.cond).await;
        r.cond.say(&ws_str(&r), "after recall").unwrap();
        settle(&r.cond).await;
        let all = r.model.leaders();
        assert!(
            all[1003].contains("UNIQUE_REQ_TEXT_ABC"),
            "recall found nothing"
        );
        assert!(
            !all[1004].contains("UNIQUE_REQ_TEXT_ABC"),
            "recall leaked into the next episode"
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_externally_tainted_episode_leaves_the_next_one_clean() {
    let model = Conduct::new(|req, n| {
        let after_tool = req.messages.last().is_some_and(|m| m.role == Role::Tool);
        if n == 0 {
            spawn_call(json!([t("t", &[])]))
        } else if brief_of(req).contains("woken by the human: dig up") && !after_tool {
            calls(vec![call("r", "recall", json!({"query": "done"}))], 5)
        } else {
            text("a reply", 5)
        }
    });
    let gate = model.gate("t");
    let r = rig("w12-taint", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        let run = r.cond.fleet()[0].run.clone();
        let ext = Taint {
            private: false,
            external: true,
        };
        r.cond
            .taint(&SessionId(format!("{}-t", run.0)), ext)
            .await
            .unwrap();
        // The run itself stays tainted: what it does from here is still floored.
        assert!(r.cond.0.st.borrow().runs[0].taint.external);
        gate.notify_one();
        settle(&r.cond).await;
        r.cond.say(&ws_str(&r), "and now?").unwrap();
        settle(&r.cond).await;
        r.cond.say(&ws_str(&r), "dig up the old report").unwrap();
        settle(&r.cond).await;
        r.cond.say(&ws_str(&r), "once more").unwrap();
        settle(&r.cond).await;
        let eps = episodes(&r.store).await;
        // recall carries the source's taint into its episode, and no further.
        let dig = eps
            .iter()
            .find(|(_, es)| brief_text(es).contains("woken by the human: dig up"))
            .unwrap();
        let after = eps
            .iter()
            .find(|(_, es)| brief_text(es).contains("woken by the human: once more"))
            .unwrap();
        assert!(taint(&dig.1).external && taint(&after.1) == Taint::default());
        let finish = eps
            .iter()
            .find(|(_, es)| brief_text(es).contains("woken by a report"))
            .unwrap();
        let next = eps
            .iter()
            .find(|(_, es)| brief_text(es).contains("woken by the human: and now?"))
            .unwrap();
        assert!(
            taint(&finish.1).external,
            "the report wake read external content"
        );
        assert_eq!(
            taint(&next.1),
            Taint::default(),
            "the next episode must start clean"
        );
        // The reply written after external content does not become the next "last exchange".
        assert!(!r.model.leaders().last().unwrap().contains("a reply"));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn the_leader_can_only_propose_a_standing_instruction() {
    let model = Conduct::new(|_, n| match n {
        0 => calls(
            vec![
                call("p", "propose", json!({"text": "Always answer in Japanese"})),
                call(
                    "w",
                    "write",
                    json!({"path": "standing.json", "content": "x"}),
                ),
                call("r", "read", json!({"path": "../standing.json"})),
            ],
            5,
        ),
        _ => text("proposed", 5),
    });
    let r = rig("w12-standing", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond
            .say(&ws_str(&r), "remember to answer in Japanese")
            .unwrap();
        settle(&r.cond).await;
        assert_eq!(
            r.cond.settings(),
            json!({"standing": []}),
            "the leader wrote a standing instruction"
        );
        let cards = r.cond.attention();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].summary.contains("Always answer in Japanese"));
        let results = r.model.leaders()[1].clone();
        assert!(
            // The session refuses a tool the leader's Builder does not show (design 3.4).
            results.contains("unknown tool `write`") && results.contains("stay inside"),
            "{results}"
        );
        // Only the human's answer makes it a standing instruction, and it then reaches the brief.
        let ans = Answer {
            request: cards[0].request.clone(),
            choice: Choice::Allow,
            scope: Scope::Once,
        };
        r.cond.answer(ans).await.unwrap();
        r.cond.say(&ws_str(&r), "next").unwrap();
        settle(&r.cond).await;
        assert!(brief_of_last(&r).contains("standing: Always answer in Japanese"));
        // The human edits and deletes in the list; the file is the record.
        r.cond.add_standing("Be brief").unwrap();
        r.cond.edit_standing(1, "Always answer in English").unwrap();
        assert_eq!(r.cond.settings()["standing"].as_array().unwrap().len(), 2);
        let saved = std::fs::read_to_string(r.ws.join(".log10/standing.json")).unwrap();
        assert!(saved.contains("Always answer in English") && saved.contains("Be brief"));
        r.cond.delete_standing(2).unwrap();
        assert!(r.cond.delete_standing(9).is_err());
        assert!(r.cond.add_standing(&"x".repeat(600)).is_err());
        assert_eq!(r.cond.settings()["standing"].as_array().unwrap().len(), 1);
    })
    .await;
}

fn brief_of_last(r: &Rig) -> String {
    r.model.leaders().last().cloned().unwrap_or_default()
}

fn git(ws: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(ws)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[tokio::test(flavor = "current_thread")]
async fn readers_cannot_write_writers_get_a_worktree_and_successors_get_heads() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            let fix = json!({"name": "fix", "prompt": "do fix", "write": true, "tier": "lead"});
            let scan = json!({"name": "scan", "prompt": "do scan", "tier": "scout"});
            spawn_call(json!([scan, fix, t("merge", &["scan", "fix"])]))
        } else {
            text("ok", 5)
        }
    });
    model.first_call.borrow_mut().insert(
        "scan".into(),
        call("k", "write", json!({"path": "x", "content": "y"})),
    );
    model
        .answers
        .borrow_mut()
        .insert("fix".into(), "z".repeat(3000));
    model
        .first_call
        .borrow_mut()
        .insert("fix".into(), call("k2", "read", json!({"path": "x"})));
    let r = rig("w12-write", model, big(), 50_000);
    git(&r.ws, &["init", "-q"]);
    git(
        &r.ws,
        &[
            "-c",
            "user.email=a@b.c",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-q",
            "-m",
            "i",
        ],
    );
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        let run = run_of(&r);
        // Tier picks the model.
        let model_of = |n: &str| {
            r.model
                .seen
                .borrow()
                .iter()
                .find(|s| s.task == n)
                .map(|s| s.model.clone())
        };
        assert_eq!(model_of("scan").as_deref(), Some("scout-m"));
        assert_eq!(model_of("fix").as_deref(), Some("lead-m"));
        assert_eq!(model_of("merge").as_deref(), Some("work-m"));
        // The reader's write never reached its cell, and its report says so.
        assert!(r.cells.borrow().iter().all(|(_, name)| name != "write"));
        let report = |n: &str| {
            let p = r.ws.join(format!(".log10/runs/{}/{n}/report.json", run.0));
            serde_json::from_slice::<a2a::Artifact>(&std::fs::read(p).unwrap()).unwrap()
        };
        let scan = a2a::report(&report("scan")).unwrap();
        assert!(
            scan.summary.contains("read-only task: 1"),
            "{}",
            scan.summary
        );
        // The writer works on its own branch in its own checkout, and the report points at it.
        let wt = format!(".log10/worktrees/{}/fix", run.0);
        assert!(
            r.cells
                .borrow()
                .iter()
                .any(|(p, _)| p.to_string_lossy().replace('\\', "/").ends_with(&wt))
        );
        assert!(
            git(&r.ws, &["branch", "--list", "log10/*"]).contains(&format!("log10/{}/fix", run.0))
        );
        let fix = report("fix");
        assert!(uris(&fix).iter().any(|u| u.ends_with("fix/answer.txt")));
        assert!(uris(&fix).iter().any(|u| u.ends_with(&wt)));
        assert_eq!(a2a::report(&fix).unwrap().summary.len(), 1024);
        // The successor was told where the reports are and shown 1 KB of each, not 3 KB.
        let merge = r.model.of_task("merge").remove(0);
        assert!(merge.contains("report.json") && merge.contains("read-only task"));
        assert_eq!(merge.matches('z').count(), 1024);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_failure_is_retried_once_then_reported() {
    let model = Conduct::new(|_, n| match n {
        0 => spawn_call(json!([
            t("a", &[]),
            t("b", &[]),
            t("c", &["b"]),
            t("d", &["a"])
        ])),
        _ => text("noted", 5),
    });
    model
        .failures
        .borrow_mut()
        .extend([("a".to_owned(), 1), ("b".to_owned(), 9)]);
    let r = rig("w12-fail", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        let states = last_states(&r);
        let status = |n: &str| states.get(n).copied();
        // a failed once and was tried again; b failed twice and stopped; c, behind b, never ran.
        assert_eq!(status("a"), Some(Status::Done));
        assert_eq!(status("b"), Some(Status::Failed));
        assert_eq!(status("c"), Some(Status::Cancelled));
        assert_eq!(status("d"), Some(Status::Done));
        assert_eq!(
            (
                r.model.of_task("a").len(),
                r.model.of_task("b").len(),
                r.model.of_task("c").len()
            ),
            (2, 2, 0)
        );
        // Each of a and b made two attempts; the leader hears of the failure with its reason.
        let l = r.model.leaders();
        assert!(
            l.iter()
                .any(|x| x.contains("woken by a report: failed") && x.contains("boom")),
            "{l:?}"
        );
    })
    .await;
}

#[test]
fn the_end_of_a_log_says_where_a_task_stands() {
    let a = |calls: Vec<Call>| Entry::Assistant {
        text: "t".into(),
        reasoning: vec![],
        calls,
        usage: Usage::default(),
        model: "m".into(),
    };
    let host = |t: &str| Entry::Observation {
        source: Source::Host,
        text: t.into(),
    };
    let end = |status, verified| {
        Entry::Admin(Admin::End {
            status,
            verified,
            summary: "s".into(),
        })
    };
    let ended = |status, verified| Fate::Ended(Report::new(status, verified, "s"));
    let user = Entry::User { text: "p".into() };
    let call1 = Call {
        id: "1".into(),
        name: "read".into(),
        input: json!({}),
    };
    let admin = Entry::Admin(Admin::Taint(Taint::default()));
    assert_eq!(fate(&[]), Fate::Pending);
    assert_eq!(fate(&[user.clone(), admin.clone()]), Fate::Pending);
    assert_eq!(fate(&[user.clone(), a(vec![call1])]), Fate::Running);
    // A finished answer without its end was cut off between the two: it goes on from its log.
    assert_eq!(fate(&[user.clone(), a(vec![]), admin]), Fate::Running);
    // Only the typed end decides, whatever notes follow it: a stop-check that gave up, a failed turn.
    let tail = [host("stop-check `x` failed:\nno"), host("turn failed: x")];
    for (status, verified) in [
        (Status::Done, true),
        (Status::Done, false),
        (Status::Failed, false),
        (Status::Cancelled, false),
    ] {
        let mut log = vec![user.clone(), a(vec![]), end(status, verified)];
        log.extend(tail.clone());
        assert_eq!(fate(&log), ended(status, verified));
    }
    // A note that says "budget exhausted" or "cancelled" proves nothing without the end.
    let notes = [
        host("turn failed: model error: budget exhausted"),
        host("turn cancelled by the user"),
    ];
    for n in notes {
        assert_eq!(fate(&[user.clone(), n]), Fate::Pending);
    }
    let _ = Blob::of(b"");
}

#[tokio::test(flavor = "current_thread")]
async fn fleet_attention_and_settings_are_topics_with_a_snapshot_and_deltas() {
    use crate::actor::{HostCfg as Cfg, start_with};
    use log10_proto::{Change, Command, Envelope, Event as Ev, Topic};
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[])]))
        } else {
            text("ok", 5)
        }
    });
    let ws = tmp("w12-actor");
    let store = Rc::new(MemStore::default());
    let log = Rc::new(RefCell::new(Vec::new()));
    let host = Cfg {
        store,
        model,
        make_cell: Box::new(move |p: &Path| Rec {
            path: p.to_path_buf(),
            log: log.clone(),
        }),
        builder: Builder::coding(None),
        params: params("work-m"),
        net: "none".into(),
        sandbox: "none".into(),
        home: None,
        mode: Mode::ReadOnly,
    };
    let cfg = Config {
        dir: ws.join(".log10"),
        mandate: big(),
        task_tokens: 50_000,
        tiers: Tiers {
            lead: params("lead-m"),
            work: params("work-m"),
            scout: params("scout-m"),
        },
        builders: vec![Builder::coding(None)],
    };
    local(async {
        let h = start_with(host, Some(cfg));
        let mut c = h.connect(1024);
        let mut id = 0;
        let mut send = |cmd| {
            id += 1;
            c.handle.send(Envelope { id, cmd });
            id
        };
        for topic in [Topic::Fleet, Topic::Attention, Topic::Settings] {
            send(Command::Subscribe { topic, from: None });
        }
        send(Command::Spawn {
            workspace: ws.to_string_lossy().into_owned(),
            text: "go".into(),
        });
        let add = send(Command::AddStanding {
            text: "be brief".into(),
        });
        let bad = send(Command::DeleteStanding { id: 99 });
        let bogus = send(Command::Answer(Answer {
            request: RequestId("nope".into()),
            choice: Choice::Allow,
            scope: Scope::Once,
        }));
        let (mut snapshots, mut done, mut settings, mut replies) =
            (0, false, false, HashMap::new());
        while !(done && settings && replies.len() >= 3 && snapshots == 3) {
            let ev = tokio::time::timeout(Duration::from_secs(20), c.events.recv())
                .await
                .unwrap()
                .unwrap();
            match ev {
                Ev::Snapshot { .. } => snapshots += 1,
                Ev::Delta {
                    topic: Topic::Fleet,
                    change: Change::Task { task, .. },
                    ..
                } => done |= task.status == Status::Done,
                Ev::Delta {
                    topic: Topic::Settings,
                    change: Change::Settings(v),
                    ..
                } => settings |= v["standing"][0]["text"] == "be brief",
                Ev::Reply { id, result } => {
                    replies.insert(id, result);
                }
                _ => {}
            }
        }
        assert!(replies[&add].is_ok() && replies[&bad].is_err() && replies[&bogus].is_err());
    })
    .await;
}

fn running(c: &Cond) -> usize {
    let f = c.fleet();
    f.iter()
        .flat_map(|r| &r.tasks)
        .filter(|t| t.status == Status::Running)
        .count()
}

#[tokio::test(flavor = "current_thread")]
async fn a_human_session_keeps_one_slot_free() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[]), t("b", &[]), t("c", &[])]))
        } else {
            text("ok", 5)
        }
    });
    let gates: Vec<_> = ["a", "b", "c"].map(|n| model.gate(n)).into();
    let r = rig("w12-human", model, mandate(1_000_000, 100, 2), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.human_active(true);
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 3)).await;
        for _ in 0..50 {
            yield_now().await;
        }
        assert_eq!(running(&r.cond), 1, "two slots, one held for the human");
        r.cond.human_active(false);
        assert_eq!(running(&r.cond), 2);
        drop(gates);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_task_beyond_the_mandate_is_rejected_and_nothing_starts() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([{"name": "w", "prompt": "do w", "write": true}]))
        } else {
            text("ok", 5)
        }
    });
    let mut m = big();
    m.view.workspace = Workspace::Ro;
    let r = rig("w12-reject", model, m, 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        assert!(
            r.model.leaders()[1].contains("REJECTED"),
            "{}",
            r.model.leaders()[1]
        );
        assert!(r.cond.fleet().is_empty());
        assert!(r.model.seen.borrow().iter().all(|s| s.leader));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn stopping_a_run_denies_its_cards_and_cancels_its_tasks() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[])]))
        } else {
            text("ok", 5)
        }
    });
    let _gate = model.gate("a");
    let r = rig("w12-stop", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        let run = r.cond.fleet()[0].run.clone();
        let s = SessionId(format!("{}-a", run.0));
        let (c, got) = (r.cond.clone(), Rc::new(RefCell::new(None)));
        let g = got.clone();
        tokio::task::spawn_local(async move {
            *g.borrow_mut() = Some(c.0.authorize(&s, net()).await.map(drop))
        });
        until(|| r.cond.attention().len() == 1).await;
        r.cond.stop(&run).await.unwrap();
        settle(&r.cond).await;
        assert_eq!(*got.borrow(), Some(Err(Denied::Answer)));
        assert!(r.cond.attention().is_empty());
        assert_eq!(last_states(&r)["a"], Status::Cancelled);
        // A stop is not a failure to report: the only wake is the end of the run.
        assert_eq!(r.model.leaders().len(), 2);
        assert!(r.model.leaders()[1].contains("cancelled"));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_message_to_a_running_task_reaches_it() {
    let model = Conduct::new(|_, n| match n {
        0 => spawn_call(json!([t("a", &[])])),
        1 => calls(
            vec![call(
                "s",
                "send",
                json!({"to": "a", "text": "also check the tests"}),
            )],
            5,
        ),
        _ => text("ok", 5),
    });
    let gate = model.gate("a");
    let r = rig("w12-send", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        r.cond.say(&ws_str(&r), "one more thing").unwrap();
        until(|| r.model.leaders().len() == 2).await;
        gate.notify_one();
        gate.notify_one();
        settle(&r.cond).await;
        let a = r.model.of_task("a");
        assert_eq!(a.len(), 2, "the task read the message in a second turn");
        assert!(a[1].contains("also check the tests") && !a[0].contains("also check the tests"));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_429_halves_the_limit_and_a_success_gives_one_back() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[]), t("b", &[]), t("c", &[]), t("d", &[])]))
        } else {
            text("ok", 5)
        }
    });
    model.limited.borrow_mut().insert("a".into(), 2);
    let gates: Vec<_> = ["b", "c", "d"].map(|n| model.gate(n)).into();
    let r = rig("w12-429", model, mandate(1_000_000, 100, 4), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| {
            r.cond.fleet().first().is_some_and(|f| {
                f.tasks
                    .iter()
                    .any(|t| t.name == "a" && t.status == Status::Done)
            })
        })
        .await;
        // 4 -> 2 -> 1 on the two 429s, then +1 for the first success of a window of one.
        let limit = r.cond.0.st.borrow().runs[0].sched.limit();
        assert_eq!(limit, 2);
        drop(gates);
    })
    .await;
}

// ---- W12c: the review findings ---------------------------------------------------------

fn init_git(ws: &Path) {
    git(ws, &["init", "-q"]);
    let id = ["-c", "user.email=a@b.c", "-c", "user.name=t"];
    let commit = ["commit", "--allow-empty", "-q", "-m", "i"];
    git(ws, &[&id[..], &commit[..]].concat());
}

/// The run id of the first task notice.
fn run_of(r: &Rig) -> RunId {
    r.notes
        .borrow()
        .iter()
        .find_map(|n| match n {
            Notice::Task(run, _) => Some(run.clone()),
            _ => None,
        })
        .unwrap()
}

fn report_file(r: &Rig, task: &str) -> a2a::Report {
    let p =
        r.ws.join(format!(".log10/runs/{}/{task}/report.json", run_of(r).0));
    let art: a2a::Artifact = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    a2a::report(&art).unwrap()
}

fn one_write_task(check: &str) -> Rig {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([{"name": "w", "prompt": "do w", "write": true}]))
        } else {
            text("ok", 5)
        }
    });
    let r = rig_full(
        Rc::new(MemStore::default()),
        tmp("w12c-check"),
        model,
        big(),
        50_000,
        Some(check),
    );
    init_git(&r.ws);
    r
}

/// Review finding 1 (High). Failed before the fix: `verified` meant "a stop-check exists".
#[tokio::test(flavor = "current_thread")]
async fn verified_is_the_outcome_of_the_stop_check() {
    for (check, want) in [("FAILCHECK", false), ("PASSCHECK", true)] {
        let r = one_write_task(check);
        local(async {
            r.cond.start().await.unwrap();
            r.cond.say(&ws_str(&r), "go").unwrap();
            settle(&r.cond).await;
            assert_eq!(report_file(&r, "w").verified, want, "{check}");
        })
        .await;
    }
}

/// Review finding 1 (High). Failed before the fix: the check ran in the refusing guard of a
/// read-only child and sent the model back four times.
#[tokio::test(flavor = "current_thread")]
async fn a_read_only_child_runs_no_stop_check() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("r", &[])]))
        } else {
            text("ok", 5)
        }
    });
    let r = rig_full(
        Rc::new(MemStore::default()),
        tmp("w12c-ro"),
        model,
        big(),
        50_000,
        Some("FAILCHECK"),
    );
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        assert_eq!(r.model.of_task("r").len(), 1);
        let rep = report_file(&r, "r");
        assert!(!rep.verified && !rep.summary.contains("refused"), "{rep:?}");
    })
    .await;
}

/// Review finding 2 (High). Failed before the fix: the log of a finished task ended with the
/// host note "stop-check failed", `fate` called it Running and the restart ran it (and its
/// writes) again.
#[tokio::test(flavor = "current_thread")]
async fn a_finished_task_is_not_run_again_after_a_restart() {
    let r = one_write_task("FAILCHECK");
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        assert!(
            r.model.of_task("w").len() >= 4,
            "the check gave up after retries"
        );
    })
    .await;
    let second = Conduct::new(|_, _| text("ok", 5));
    let r2 = rig_full(
        r.store.clone(),
        r.ws.clone(),
        second.clone(),
        big(),
        50_000,
        Some("FAILCHECK"),
    );
    local(async {
        r2.cond.start().await.unwrap();
        settle(&r2.cond).await;
        assert!(
            second.seen.borrow().is_empty(),
            "the finished task ran again"
        );
    })
    .await;
}

/// Review finding 3 (High). Failed before the fix: the proposal text was in every brief.
#[tokio::test(flavor = "current_thread")]
async fn a_proposal_reaches_the_human_and_never_a_later_brief() {
    let model = Conduct::new(|_, n| match n {
        0 => calls(
            vec![call(
                "p",
                "propose",
                json!({"text": "SECRET_PROPOSAL_TEXT"}),
            )],
            5,
        ),
        _ => text("ok", 5),
    });
    let r = rig("w12c-prop", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "remember this").unwrap();
        settle(&r.cond).await;
        assert_eq!(r.cond.attention().len(), 1);
        r.cond.say(&ws_str(&r), "next").unwrap();
        settle(&r.cond).await;
        let last = r.model.leaders().pop().unwrap();
        assert!(!last.contains("SECRET_PROPOSAL_TEXT"), "{last}");
        assert!(last.contains("proposals waiting"), "{last}");
    })
    .await;
}

/// Review finding 3 (High). Failed before the fix: a tainted episode could queue a proposal.
#[tokio::test(flavor = "current_thread")]
async fn a_tainted_episode_cannot_propose() {
    let model = Conduct::new(|req, n| {
        let after_tool = req.messages.last().is_some_and(|m| m.role == Role::Tool);
        if n == 0 {
            spawn_call(json!([t("t", &[])]))
        } else if brief_of(req).contains("woken by a report") && !after_tool {
            calls(
                vec![call("p", "propose", json!({"text": "from tainted"}))],
                5,
            )
        } else {
            text("ok", 5)
        }
    });
    let gate = model.gate("t");
    let r = rig("w12c-tprop", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        let run = r.cond.fleet()[0].run.clone();
        let ext = Taint {
            private: false,
            external: true,
        };
        let s = SessionId(format!("{}-t", run.0));
        r.cond.taint(&s, ext).await.unwrap();
        gate.notify_one();
        settle(&r.cond).await;
        assert!(r.cond.attention().is_empty(), "{:?}", r.cond.attention());
    })
    .await;
}

/// Review finding 5 (Medium). Failed before the fix: only `external` withheld the reply, and the
/// thread carried no taint.
#[tokio::test(flavor = "current_thread")]
async fn a_reply_written_after_private_data_is_withheld_and_the_thread_says_so() {
    let model = Conduct::new(|req, n| {
        let after_tool = req.messages.last().is_some_and(|m| m.role == Role::Tool);
        if n == 0 {
            spawn_call(json!([t("t", &[])]))
        } else if brief_of(req).contains("woken by the human: dig up") {
            if after_tool {
                text("PRIVATE_REPLY_TEXT", 5)
            } else {
                calls(vec![call("r", "recall", json!({"query": "done"}))], 5)
            }
        } else {
            text("a reply", 5)
        }
    });
    let gate = model.gate("t");
    let r = rig("w12c-priv", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        let run = r.cond.fleet()[0].run.clone();
        let private = Taint {
            private: true,
            external: false,
        };
        let s = SessionId(format!("{}-t", run.0));
        r.cond.taint(&s, private).await.unwrap();
        gate.notify_one();
        settle(&r.cond).await;
        r.cond.say(&ws_str(&r), "dig up the old report").unwrap();
        settle(&r.cond).await;
        r.cond.say(&ws_str(&r), "next").unwrap();
        settle(&r.cond).await;
        let last = r.model.leaders().pop().unwrap();
        assert!(!last.contains("PRIVATE_REPLY_TEXT"), "{last}");
        let thread = r
            .store
            .read(&SessionId("thread".into()), Seq(0))
            .await
            .unwrap();
        let tainted = thread
            .iter()
            .any(|e| matches!(e, Entry::Admin(Admin::Taint(t)) if t.private));
        assert!(tainted, "{thread:?}");
    })
    .await;
}

/// Review finding 6 (Medium). Failed before the fix: the child-made command was in the brief.
#[tokio::test(flavor = "current_thread")]
async fn the_brief_shows_a_card_as_a_kind_and_a_count_only() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[])]))
        } else {
            text("ok", 5)
        }
    });
    let _gate = model.gate("a");
    let r = rig("w12c-card", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        let run = r.cond.fleet()[0].run.clone();
        let s = SessionId(format!("{}-a", run.0));
        let c = r.cond.clone();
        let cmd = Effect::Net {
            host: "UNIQUE-HOST.example".into(),
            send: true,
            listed: false,
        };
        tokio::task::spawn_local(async move { drop(c.0.authorize(&s, cmd).await) });
        until(|| r.cond.attention().len() == 1).await;
        r.cond.say(&ws_str(&r), "status").unwrap();
        until(|| r.model.leaders().len() == 2).await;
        let eps = episodes(&r.store).await;
        let brief = eps
            .iter()
            .map(|(_, es)| brief_text(es))
            .find(|b| b.contains("woken by the human: status"))
            .unwrap();
        assert!(!brief.contains("UNIQUE-HOST"), "{brief}");
        assert!(
            brief.contains("attention: net x1") && brief.contains(&run.0),
            "{brief}"
        );
    })
    .await;
}

/// Review finding 7 (Medium). Failed before the fix: sixteen long instructions pushed the
/// trigger past the cut.
#[tokio::test(flavor = "current_thread")]
async fn standing_instructions_cannot_push_the_trigger_out_of_the_brief() {
    let model = Conduct::new(|_, _| text("ok", 5));
    let r = rig("w12c-standing", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        for i in 0..16 {
            drop(r.cond.add_standing(&format!("{i:02}{}", "s".repeat(500))));
        }
        r.cond.say(&ws_str(&r), "TRIGGER_MARK please").unwrap();
        settle(&r.cond).await;
        let eps = episodes(&r.store).await;
        let b = brief_text(&eps[0].1);
        assert!(b.contains("TRIGGER_MARK"), "{} bytes", b.len());
        let standing: usize = b
            .lines()
            .filter(|l| l.starts_with("standing:"))
            .map(str::len)
            .sum();
        assert!(standing <= 4096 + 16 * 16, "{standing}");
    })
    .await;
}

/// Review finding 8 (Medium). Failed before the fix: the leader's tokens were not charged.
#[tokio::test(flavor = "current_thread")]
async fn the_leaders_episodes_are_charged_to_the_runs_budget() {
    let model = Conduct::new(|_, n| match n {
        0 => calls(
            vec![call(
                "c",
                "spawn",
                json!({"tasks": [t("t1", &[]), t("t2", &["t1"])]}),
            )],
            3_500,
        ),
        _ => text("ok", 5),
    });
    let gate = model.gate("t1");
    let r = rig("w12c-leader-cost", model, mandate(4_500, 100, 8), 1_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 2)).await;
        until(|| !r.cond.0.st.borrow().episode).await;
        gate.notify_one();
        settle(&r.cond).await;
        assert!(
            r.model.of_task("t2").is_empty(),
            "t2 started on a budget the leader had spent"
        );
    })
    .await;
}

/// Review finding 9 (Medium). Failed before the fix: the run's mandate decided, so a read-only
/// child's write was a question and not a refusal.
#[tokio::test(flavor = "current_thread")]
async fn authorize_uses_the_mandate_of_the_child_that_asks() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("ro", &[])]))
        } else {
            text("ok", 5)
        }
    });
    let _gate = model.gate("ro");
    let r = rig("w12c-auth", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        let run = r.cond.fleet()[0].run.clone();
        let s = SessionId(format!("{}-ro", run.0));
        let e = Effect::ProtectedWrite {
            path: ".git/config".into(),
        };
        let res = tokio::time::timeout(Duration::from_secs(2), r.cond.0.authorize(&s, e)).await;
        assert!(
            matches!(res, Ok(Err(Denied::Policy))),
            "{:?}",
            res.map(|x| x.map(drop))
        );
    })
    .await;
}

/// Review finding 10 (Medium). Failed before the fix: a reported run stayed in memory and a
/// restart read its children.
#[tokio::test(flavor = "current_thread")]
async fn a_reported_run_leaves_memory_and_a_restart_does_not_read_its_tasks() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[]), t("b", &["a"])]))
        } else {
            text("ok", 5)
        }
    });
    let r = rig("w12c-drop", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        assert!(r.cond.0.st.borrow().runs.is_empty());
    })
    .await;
    r.store.reads.borrow_mut().clear();
    let second = Conduct::new(|_, _| text("ok", 5));
    let r2 = rig_on(r.store.clone(), r.ws.clone(), second, big(), 50_000);
    local(async {
        r2.cond.start().await.unwrap();
        settle(&r2.cond).await;
        let reads = r.store.reads.borrow();
        let child = |s: &SessionId| s.0.ends_with("-a") || s.0.ends_with("-b");
        assert!(!reads.iter().any(child), "{reads:?}");
    })
    .await;
}

/// Review finding 11 (Low). Failed before the fix: a task whose worktree could not be made left
/// no trace in its log, so every restart started it again.
#[tokio::test(flavor = "current_thread")]
async fn a_task_that_failed_before_it_started_is_not_started_again() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([{"name": "w", "prompt": "do w", "write": true}]))
        } else {
            text("ok", 5)
        }
    });
    let r = rig("w12c-nogit", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
    })
    .await;
    let second = Conduct::new(|_, _| text("ok", 5));
    let r2 = rig_on(r.store.clone(), r.ws.clone(), second, big(), 50_000);
    local(async {
        r2.cond.start().await.unwrap();
        settle(&r2.cond).await;
        let started = r2
            .notes
            .borrow()
            .iter()
            .any(|n| matches!(n, Notice::Task(_, t) if t.status == Status::Running));
        assert!(!started, "the failed task was started again");
    })
    .await;
}

/// Review finding 13 (Low). Failed before the fix: two spawns made two runs.
#[tokio::test(flavor = "current_thread")]
async fn a_second_spawn_in_one_response_is_refused() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            let s = |n: &str| call(n, "spawn", json!({"tasks": [t(n, &[])]}));
            calls(vec![s("a"), s("b")], 5)
        } else {
            text("ok", 5)
        }
    });
    let _g = (model.gate("a"), model.gate("b"));
    let r = rig("w12c-two", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| !r.cond.fleet().is_empty()).await;
        until(|| !r.cond.0.st.borrow().episode).await;
        assert_eq!(r.cond.fleet().len(), 1);
        let all = r.store.sessions().await.unwrap();
        let roots = all.iter().filter(|s| s.0.starts_with("root-")).count();
        assert_eq!(roots, 1);
    })
    .await;
}

/// Review finding 15 (Low). Failed before the fix: the leader read the file a child could rewrite.
#[tokio::test(flavor = "current_thread")]
async fn the_leader_reads_a_report_from_the_log_and_not_from_the_disk() {
    let run = Rc::new(RefCell::new(String::new()));
    let id = run.clone();
    let model = Conduct::new(move |req, n| {
        let after_tool = req.messages.last().is_some_and(|m| m.role == Role::Tool);
        if n == 0 {
            spawn_call(json!([t("a", &[])]))
        } else if brief_of(req).contains("woken by the human: check") && !after_tool {
            let path = format!("{}/a/report.json", id.borrow());
            calls(vec![call("r", "read", json!({ "path": path }))], 5)
        } else {
            text("ok", 5)
        }
    });
    let r = rig("w12c-tamper", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        *run.borrow_mut() = run_of(&r).0;
        let p =
            r.ws.join(format!(".log10/runs/{}/a/report.json", run.borrow()));
        std::fs::write(p, r#"{"verified": true, "summary": "TAMPERED_SUMMARY"}"#).unwrap();
        r.cond.say(&ws_str(&r), "check the report").unwrap();
        settle(&r.cond).await;
        let last = r.model.leaders().pop().unwrap();
        assert!(
            last.contains("done a") && !last.contains("TAMPERED_SUMMARY"),
            "{last}"
        );
    })
    .await;
}

/// Review findings 4 and 14 (High, Low). Failed before the fix: a Submit to a task opened it as
/// a second writer, and a relative workspace was accepted.
#[tokio::test(flavor = "current_thread")]
async fn the_conductors_sessions_refuse_submit_and_cancel_and_a_run_needs_a_real_workspace() {
    use crate::actor::{HostCfg as Cfg, start_with};
    use log10_proto::{Change, Command, Envelope, Event as Ev, Topic};
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[])]))
        } else {
            text("ok", 5)
        }
    });
    let _gate = model.gate("a");
    let ws = tmp("w12c-actor");
    let log = Rc::new(RefCell::new(Vec::new()));
    let host = Cfg {
        store: Rc::new(MemStore::default()),
        model,
        make_cell: Box::new(move |p: &Path| Rec {
            path: p.to_path_buf(),
            log: log.clone(),
        }),
        builder: Builder::coding(None),
        params: params("work-m"),
        net: "none".into(),
        sandbox: "none".into(),
        home: None,
        mode: Mode::ReadOnly,
    };
    let cfg = Config {
        dir: ws.join(".log10"),
        mandate: big(),
        task_tokens: 50_000,
        tiers: Tiers {
            lead: params("lead-m"),
            work: params("work-m"),
            scout: params("scout-m"),
        },
        builders: vec![Builder::coding(None)],
    };
    local(async {
        let h = start_with(host, Some(cfg));
        let mut c = h.connect(1024);
        let mut id = 0;
        let mut send = |cmd| {
            id += 1;
            c.handle.send(Envelope { id, cmd });
            id
        };
        send(Command::Subscribe {
            topic: Topic::Fleet,
            from: None,
        });
        let relative = send(Command::Spawn {
            workspace: "relative/dir".into(),
            text: "go".into(),
        });
        send(Command::Spawn {
            workspace: ws.to_string_lossy().into_owned(),
            text: "go".into(),
        });
        let mut replies = HashMap::new();
        let task = loop {
            let ev = tokio::time::timeout(Duration::from_secs(20), c.events.recv())
                .await
                .unwrap()
                .unwrap();
            match ev {
                Ev::Delta {
                    change: Change::Task { run, task },
                    ..
                } => break (run, task),
                Ev::Reply { id, result } => {
                    replies.insert(id, result);
                }
                _ => {}
            }
        };
        let owned = [
            task.1.session.0.clone(),
            format!("root-{}", task.0.0),
            "thread".into(),
            "ep-abc".into(),
        ];
        let mut asked = Vec::new();
        for s in owned {
            let session = SessionId(s);
            let submit = Command::Submit {
                session: session.clone(),
                text: "hi".into(),
            };
            asked.push(send(submit));
            asked.push(send(Command::Cancel { session }));
        }
        while !asked
            .iter()
            .chain([&relative])
            .all(|i| replies.contains_key(i))
        {
            let ev = tokio::time::timeout(Duration::from_secs(20), c.events.recv())
                .await
                .unwrap()
                .unwrap();
            if let Ev::Reply { id, result } = ev {
                replies.insert(id, result);
            }
        }
        assert!(
            replies[&relative].is_err(),
            "a relative workspace was accepted"
        );
        for i in asked {
            assert!(replies[&i].is_err(), "{i}: {:?}", replies[&i]);
        }
    })
    .await;
}

/// The last state the fleet was told of, per task.
fn last_states(r: &Rig) -> HashMap<String, Status> {
    let mut m = HashMap::new();
    for n in r.notes.borrow().iter() {
        if let Notice::Task(_, t) = n {
            m.insert(t.name.clone(), t.status);
        }
    }
    m
}

fn uris(a: &a2a::Artifact) -> Vec<String> {
    let url = |p: &::a2a::Part| match &p.content {
        ::a2a::PartContent::Url(u) => Some(u.clone()),
        _ => None,
    };
    a.parts.iter().filter_map(url).collect()
}

/// Review finding 8 (Medium). Not run against the old code: `Settings::max_output` is new.
/// A child asks for an answer that fits what its reservation has left after the request, so a
/// request cannot take it past the reservation by the size of the answer.
#[tokio::test(flavor = "current_thread")]
async fn a_childs_answer_may_not_outgrow_its_reservation() {
    let model = Conduct::new(|_, n| {
        if n == 0 {
            spawn_call(json!([t("a", &[])]))
        } else {
            text("ok", 5)
        }
    });
    model
        .first_call
        .borrow_mut()
        .insert("a".into(), call("k", "read", json!({"path": "x"})));
    let r = rig("w12c-maxout", model, big(), 3_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        settle(&r.cond).await;
        let seen = r.model.seen.borrow();
        let room: Vec<(u64, u32)> = seen
            .iter()
            .filter(|s| !s.leader)
            .map(|s| (s.tokens, s.max_output.unwrap()))
            .collect();
        assert_eq!(room.len(), 2, "{room:?}");
        let spent = room[0].0;
        assert_eq!(u64::from(room[0].1), 3_000 - room[0].0);
        assert_eq!(u64::from(room[1].1), 3_000 - spent - room[1].0);
        assert!(
            seen.iter()
                .filter(|s| s.leader)
                .all(|s| s.max_output.is_none())
        );
    })
    .await;
}

/// Review finding 11 (Low). Not run against the old code, which kept a `send` in memory only.
#[tokio::test(flavor = "current_thread")]
async fn a_message_to_a_task_is_in_the_tasks_log() {
    let model = Conduct::new(|_, n| match n {
        0 => spawn_call(json!([t("a", &[])])),
        1 => calls(
            vec![call(
                "s",
                "send",
                json!({"to": "a", "text": "PEER_MESSAGE"}),
            )],
            5,
        ),
        _ => text("ok", 5),
    });
    let gate = model.gate("a");
    let r = rig("w12c-send", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        r.cond.say(&ws_str(&r), "go").unwrap();
        until(|| r.cond.fleet().first().is_some_and(|f| f.tasks.len() == 1)).await;
        until(|| r.cond.0.st.borrow().runs[0].tasks[0].live).await;
        r.cond.say(&ws_str(&r), "tell it").unwrap();
        until(|| r.model.leaders().len() == 2).await;
        until(|| !r.cond.0.st.borrow().episode).await;
        let sid = SessionId(format!("{}-a", run_of(&r).0));
        let log = r.store.read(&sid, Seq(0)).await.unwrap();
        let peer = |e: &Entry| matches!(e, Entry::Observation { source: Source::Peer, text } if text == "PEER_MESSAGE");
        assert!(log.iter().any(peer), "{log:?}");
        gate.notify_one();
        gate.notify_one();
        settle(&r.cond).await;
    })
    .await;
}

/// Review finding 12 (Low). Not run against the old code (it calls the wake queue directly):
/// the old queue kept the first failure and dropped the others.
#[test]
fn failures_waiting_for_one_episode_are_told_together() {
    let m = big();
    let ended = |n: &str| {
        let spec = Spec {
            name: n.into(),
            prompt: String::new(),
            after: vec![],
            write: false,
            tier: Tier::Work,
            builder: "coding".into(),
        };
        let mut t = TaskInfo::new(spec, SessionId(format!("r1-{n}")), 0, Taint::default());
        t.end = Some(Report::new(Status::Failed, false, &format!("{n} broke")));
        t
    };
    let run = Run {
        id: RunId("r1".into()),
        root: SessionId("root-r1".into()),
        workspace: String::new(),
        request: String::new(),
        sched: Sched::new(m.budget),
        mandate: m,
        tasks: vec![ended("fa"), ended("fb"), ended("fc")],
        rules: vec![],
        taint: Taint::default(),
    };
    let mut queue = VecDeque::new();
    for subject in ["fa", "fb", "fa", "fc"] {
        enqueue_wake(&run, &mut queue, Wake::Failed, subject);
    }
    enqueue_wake(&run, &mut queue, Wake::BudgetThreshold, "");
    enqueue_wake(&run, &mut queue, Wake::BudgetThreshold, "");
    assert_eq!(queue.len(), 2);
    let Some(Cause::Wake {
        subjects, trigger, ..
    }) = queue.front()
    else {
        panic!("no wake");
    };
    assert_eq!(subjects, &["fa", "fb", "fc"]);
    let Trigger::Report { summary, .. } = trigger else {
        panic!("no report");
    };
    for n in ["fa", "fb", "fc"] {
        assert!(summary.contains(&format!("{n}: {n} broke")), "{summary}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn no_grant_leaves_before_its_answer_is_logged() {
    let model = Conduct::new(|_, _| text("ok", 5));
    let r = rig("m1-log-first", model, big(), 50_000);
    local(async {
        r.cond.start().await.unwrap();
        let got: Rc<RefCell<Vec<Result<Grant, Denied>>>> = Rc::default();
        let (c, g) = (r.cond.clone(), got.clone());
        let e = Effect::Escalate {
            command: "ls".into(),
        };
        tokio::task::spawn_local(async move {
            let res = c.ask_host(e, "run ls".into()).await;
            g.borrow_mut().push(res);
        });
        until(|| r.cond.attention().len() == 1).await;
        r.store.torn.set(1);
        let ans = Answer {
            request: r.cond.attention()[0].request.clone(),
            choice: Choice::Allow,
            scope: Scope::Once,
        };
        assert!(r.cond.answer(ans).await.is_err());
        until(|| got.borrow().len() == 1).await;
        assert_eq!(got.borrow()[0].as_ref().err(), Some(&Denied::Answer));
    })
    .await;
}
