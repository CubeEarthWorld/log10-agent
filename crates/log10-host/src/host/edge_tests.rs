//! Turn-loop edge cases: streams that end oddly, budgets, compaction, cancellation, the round cap.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]

use crate::error::{Error, ModelError};
use crate::host::{Front, Host, Input, MAX_ROUNDS, Role, Start, root_mandate};
use crate::model::{Event as Ev, Item, Model, Resolve, Settings, Sleep, Stop};
use crate::store::FsStore;
use crate::testutil::{Scripted, call, calls, seal, text, tmp};
use log10_kernel::project::{Part as KPart, Request, Role as KRole};
use log10_kernel::recover::recover;
use log10_proto::{
    Admin, Approver, Entry, Mode, OperatorId, Part, RoleName, SessionId, Tier, TurnEnd, Usage,
};
use serde_json::json;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use tokio::sync::mpsc::{Receiver, Sender, channel};

fn no_wait() -> Sleep {
    Rc::new(|_| Box::pin(async {}))
}

fn new_host<M: Model>(root: &std::path::Path, model: Rc<M>) -> Host<FsStore, M> {
    std::fs::create_dir_all(root.join("home")).unwrap();
    let store = Rc::new(FsStore::open(root.join("store")).unwrap());
    let role = Role {
        name: RoleName("general".into()),
        system: "s".into(),
        extensions: vec![],
    };
    Host::new(store, model, seal(), root.join("home"), vec![], vec![role])
        .unwrap()
        .with_sleep(no_wait())
}

fn start(root: &std::path::Path) -> Start {
    Start {
        role: RoleName("general".into()),
        model: "m".into(),
        mode: Some(Mode::Full),
        approver: Some(Approver::Human),
        workspace: root.join("ws"),
        front: Front::Interactive,
        cell: Rc::new(crate::cell::NoCell),
        cell_kind: "none",
    }
}

fn op() -> log10_kernel::seal::Operator {
    seal().operator(OperatorId("me".into()), RoleName("admin".into()))
}

fn sid() -> SessionId {
    SessionId("s".into())
}

async fn open<M: Model>(tag: &str, model: Rc<M>) -> (Host<FsStore, M>, PathBuf) {
    let root = tmp(tag);
    let h = new_host(&root, model);
    h.start(&op(), sid(), start(&root)).await.unwrap();
    (h, root)
}

async fn say<M: Model>(h: &Host<FsStore, M>, t: &str) -> Result<TurnEnd, Error> {
    let o = op();
    h.run(
        &sid(),
        Some(Input::Operator(&o, vec![Part::Text(t.into())])),
    )
    .await
}

fn turns(h: &Host<FsStore, impl Model>, id: &SessionId) -> Vec<String> {
    h.entries(id)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Turn { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn open_calls(h: &Host<FsStore, impl Model>, id: &SessionId) -> usize {
    recover(&h.entries(id).unwrap(), |_| false).len()
}

fn last_user_text(req: &Request) -> String {
    req.messages
        .iter()
        .rev()
        .find(|m| m.role == KRole::User)
        .and_then(|m| {
            m.parts.iter().rev().find_map(|p| match p {
                KPart::Text(t) => Some(t.clone()),
                _ => None,
            })
        })
        .unwrap_or_default()
}

fn used(u: Usage) -> Vec<Ev> {
    vec![Ev::Usage(u)]
}

/// A stream that closes without its `Stop` is an incomplete answer: retried, never logged as a
/// finished one.
#[tokio::test(flavor = "current_thread")]
async fn a_stream_closed_without_its_stop_is_retried_not_done() {
    let model = Rc::new(Scripted::new(vec![
        vec![Ev::Text("half".into())],
        text("whole"),
    ]));
    let (h, _r) = open("no-stop", Rc::clone(&model)).await;
    assert_eq!(say(&h, "go").await.unwrap(), TurnEnd::Done);
    assert_eq!(turns(&h, &sid()), ["whole"]);
}

/// A stream that keeps closing early fails the turn after the retries, with nothing logged.
#[tokio::test(flavor = "current_thread")]
async fn a_stream_that_never_finishes_fails_without_a_turn() {
    let model = Rc::new(Scripted::new(vec![
        vec![Ev::Text("a".into())],
        vec![Ev::Text("b".into())],
        vec![Ev::Text("c".into())],
    ]));
    let (h, _r) = open("never-stop", Rc::clone(&model)).await;
    let r = say(&h, "go").await;
    assert!(
        matches!(r, Err(Error::Model(ModelError::Retryable(_)))),
        "{r:?}"
    );
    assert!(turns(&h, &sid()).is_empty());
    assert_eq!(model.requests.borrow().len(), 3);
}

/// A child over its token budget stops; the calls of its last answer still get Results, so the
/// next message reaches the model instead of disappearing behind an open group.
#[tokio::test(flavor = "current_thread")]
async fn a_budget_stop_closes_the_calls_it_did_not_run() {
    let first = vec![
        Ev::Call(call("x", "nope", json!({}))),
        Ev::Usage(Usage {
            input: 500,
            output: 500,
            ..Usage::default()
        }),
        Ev::Stop(Stop::ToolUse),
    ];
    let model = Rc::new(Scripted::new(vec![first]));
    let (h, root) = open("budget", Rc::clone(&model)).await;
    let mut m = root_mandate(Mode::Full);
    m.budget.tokens = 100;
    let child = SessionId("c".into());
    let spawn = Admin::Spawn {
        session: child.clone(),
        name: "t".into(),
        after: vec![],
        prompt: "do".into(),
        write: false,
        tier: Tier::default(),
        role: RoleName("general".into()),
        mandate: Box::new(m),
        model: Some("m".into()),
        effort: None,
        provider: None,
        agent: None,
        command: None,
    };
    let parent = h.get(&sid()).unwrap();
    h.push(&parent, Entry::Admin(Box::new(spawn)))
        .await
        .unwrap();
    h.start_child(
        &sid(),
        child.clone(),
        RoleName("general".into()),
        root.join("ws"),
        Rc::new(crate::cell::NoCell),
        "none",
    )
    .await
    .unwrap();
    let o = op();
    let go = |t: &str| Some(Input::Operator(&o, vec![Part::Text(t.into())]));
    let end = h.run(&child, go("work")).await.unwrap();
    assert!(matches!(end, TurnEnd::Failed { .. }), "{end:?}");
    assert_eq!(open_calls(&h, &child), 0, "every call has a Result");
    let log = format!("{:?}", h.entries(&child).unwrap());
    assert!(log.contains("Cancelled"), "{log}");
    // The next message is projected (the group before it is complete).
    h.run(&child, go("again")).await.unwrap();
    let reqs = model.requests.borrow();
    assert_eq!(last_user_text(reqs.last().unwrap()), "again");
}

/// A summary's tokens are spent like any round's: they are charged to the session.
#[tokio::test(flavor = "current_thread")]
async fn a_summary_round_is_charged() {
    let root = tmp("fold-charge");
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::write(
        root.join("home").join("models.toml"),
        "[models.m]\nwindow = 1000\n",
    )
    .unwrap();
    let sum = Usage {
        input: 700,
        output: 30,
        ..Usage::default()
    };
    let mut summary = vec![Ev::Text("SUMMARY".into())];
    summary.extend(used(sum));
    summary.push(Ev::Stop(Stop::EndTurn));
    let model = Rc::new(Scripted::new(vec![text("a"), summary, text("b")]));
    let h = new_host(&root, Rc::clone(&model));
    h.start(&op(), sid(), start(&root)).await.unwrap();
    say(&h, &"x".repeat(600)).await.unwrap();
    say(&h, &"y".repeat(2_000)).await.unwrap();
    let charged: Vec<Usage> = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.admin() {
            Some(Admin::Charge { usage, .. }) => Some(*usage),
            _ => None,
        })
        .collect();
    assert_eq!(charged, [sum]);
    let total = h.get(&sid()).unwrap().header.borrow().usage;
    assert_eq!((total.input, total.output), (700, 30));
}

/// A provider that keeps refusing the size: the forced fold shrinks twice, then the error
/// reaches the caller; nothing half-done is logged.
#[tokio::test(flavor = "current_thread")]
async fn a_size_refusal_that_never_ends_is_an_error_and_logs_nothing() {
    let model = Rc::new(Scripted::new(vec![]));
    model.too_long.set(100);
    let (h, _r) = open("toolong-forever", Rc::clone(&model)).await;
    let r = say(&h, "hi").await;
    assert!(
        matches!(r, Err(Error::Model(ModelError::ContextLength(_)))),
        "{r:?}"
    );
    let log = h.entries(&sid()).unwrap();
    assert!(
        !log.iter()
            .any(|e| matches!(e, Entry::Fold { .. } | Entry::Turn { .. }))
    );
    // The next turn starts clean once the provider accepts again.
    model.too_long.set(0);
    assert_eq!(say(&h, "again").await.unwrap(), TurnEnd::Done);
}

/// The forced fold's own request is refused once: it drops its older half and succeeds.
#[tokio::test(flavor = "current_thread")]
async fn a_refused_summary_request_is_shrunk_and_sent_again() {
    let model = Rc::new(Scripted::new(vec![text("SUM"), text("answer")]));
    model.too_long.set(2);
    let (h, _r) = open("toolong-shrink", Rc::clone(&model)).await;
    assert_eq!(say(&h, "hello").await.unwrap(), TurnEnd::Done);
    assert_eq!(turns(&h, &sid()), ["answer"]);
}

/// An empty answer (or one that only reasoned) is not a finished one: the model is told once
/// and asked again, within the same turn.
#[tokio::test(flavor = "current_thread")]
async fn an_empty_answer_is_told_once_and_continued() {
    let model = Rc::new(Scripted::new(vec![
        vec![Ev::Reasoning("{}".into()), Ev::Stop(Stop::EndTurn)],
        text("ok"),
    ]));
    let (h, _r) = open("empty", Rc::clone(&model)).await;
    assert_eq!(say(&h, "a").await.unwrap(), TurnEnd::Done);
    let reqs = model.requests.borrow();
    assert_eq!(reqs.len(), 2);
    assert!(last_user_text(&reqs[1]).contains("answer was empty"));
    assert_eq!(turns(&h, &sid()), ["", "ok"]);
}

/// A third empty answer in one turn fails it with a clear message; the next turn may again.
#[tokio::test(flavor = "current_thread")]
async fn an_empty_answer_three_times_fails_the_turn() {
    let empty = || vec![Ev::Stop(Stop::EndTurn)];
    let model = Rc::new(Scripted::new(vec![empty(), empty(), empty(), text("ok")]));
    let (h, _r) = open("empty-twice", Rc::clone(&model)).await;
    let end = say(&h, "a").await.unwrap();
    assert!(
        matches!(&end, TurnEnd::Failed { message } if message.contains("three times")),
        "{end:?}"
    );
    assert_eq!(model.requests.borrow().len(), 3);
    assert_eq!(say(&h, "b").await.unwrap(), TurnEnd::Done);
}

/// Calls the provider sent without ids get ids unique in the session's log, across turns.
#[tokio::test(flavor = "current_thread")]
async fn calls_without_ids_get_ids_unique_in_the_session() {
    let nameless = || {
        calls(vec![
            call("", "nope", json!({})),
            call("", "nope", json!({})),
        ])
    };
    let model = Rc::new(Scripted::new(vec![nameless(), nameless()]));
    let (h, _r) = open("ids", Rc::clone(&model)).await;
    say(&h, "a").await.unwrap();
    let ids: Vec<String> = h
        .entries(&sid())
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Entry::Turn { calls, .. } => Some(calls),
            _ => None,
        })
        .flatten()
        .map(|c| c.id.0)
        .collect();
    assert_eq!(ids.len(), 4);
    assert!(ids.iter().all(|i| !i.is_empty()));
    let unique: std::collections::BTreeSet<&String> = ids.iter().collect();
    assert_eq!(unique.len(), 4, "{ids:?}");
    assert_eq!(open_calls(&h, &sid()), 0);
}

/// A stream that broke after showing text tells subscribers to drop it before the retry
/// streams again, so the broken half is not shown twice.
#[tokio::test(flavor = "current_thread")]
async fn a_retried_stream_resets_what_subscribers_were_shown() {
    use log10_proto::Event as Bus;
    let model = Rc::new(Scripted::new(vec![text("whole")]));
    model.broken.set(1);
    let (h, _r) = open("reset", Rc::clone(&model)).await;
    let mut rx = h.subscribe();
    say(&h, "a").await.unwrap();
    let mut seen = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        match ev {
            Bus::Partial { text, .. } => seen.push(text),
            Bus::PartialReset { .. } => seen.push("<reset>".into()),
            _ => {}
        }
    }
    assert_eq!(seen, ["half", "<reset>", "whole"]);
}

/// Two cut answers in two separate turns are each continued once: the "continue" allowance is
/// per turn, not per session.
#[tokio::test(flavor = "current_thread")]
async fn the_cut_allowance_is_per_turn() {
    let cut = || vec![Ev::Text("part".into()), Ev::Stop(Stop::MaxTokens)];
    let model = Rc::new(Scripted::new(vec![
        cut(),
        text("rest"),
        cut(),
        text("rest2"),
    ]));
    let (h, _r) = open("cut-per-turn", Rc::clone(&model)).await;
    assert_eq!(say(&h, "a").await.unwrap(), TurnEnd::Done);
    assert_eq!(say(&h, "b").await.unwrap(), TurnEnd::Done);
    assert_eq!(model.requests.borrow().len(), 4);
}

/// Usage is counted once per logged answer: a retried stream adds only the answer kept.
#[tokio::test(flavor = "current_thread")]
async fn usage_is_counted_once_per_kept_answer() {
    let u = Usage {
        input: 10,
        output: 3,
        ..Usage::default()
    };
    let answer = || {
        let mut v = vec![Ev::Text("x".into())];
        v.extend(used(u));
        v.push(Ev::Stop(Stop::EndTurn));
        v
    };
    let model = Rc::new(Scripted::new(vec![answer(), answer()]));
    model.broken.set(1);
    let (h, _r) = open("usage-once", Rc::clone(&model)).await;
    say(&h, "a").await.unwrap();
    say(&h, "b").await.unwrap();
    let total = h.get(&sid()).unwrap().header.borrow().usage;
    assert_eq!((total.input, total.output), (20, 6));
}

/// The round cap ends the turn as failed, and every call it logged has its Result.
#[tokio::test(flavor = "current_thread")]
async fn the_round_cap_fails_the_turn_with_every_call_closed() {
    let rounds = (0..MAX_ROUNDS)
        .map(|i| calls(vec![call(&format!("c{i}"), "nope", json!({}))]))
        .collect();
    let model = Rc::new(Scripted::new(rounds));
    let (h, _r) = open("round-cap", Rc::clone(&model)).await;
    let end = say(&h, "loop").await.unwrap();
    assert!(
        matches!(&end, TurnEnd::Failed { message } if message.contains("rounds")),
        "{end:?}"
    );
    assert_eq!(open_calls(&h, &sid()), 0);
}

/// A model whose stream never ends until the turn is cancelled.
#[derive(Default)]
struct Hang {
    held: RefCell<Vec<Sender<Item>>>,
    sent: std::cell::Cell<u32>,
}

impl Model for Hang {
    async fn send(
        &self,
        _: &Request,
        _: &Settings,
        _: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        self.sent.set(self.sent.get() + 1);
        let (tx, rx) = channel(4);
        if self.sent.get() > 1 {
            // After the cancelled one, answer normally.
            tx.send(Ok(Ev::Text("fine".into()))).await.ok();
            tx.send(Ok(Ev::Stop(Stop::EndTurn))).await.ok();
        } else {
            tx.send(Ok(Ev::Text("partial".into()))).await.ok();
            self.held.borrow_mut().push(tx);
        }
        Ok(rx)
    }
}

/// Cancelling while the answer streams ends the turn as cancelled, logs nothing of the answer,
/// and the session runs again afterwards.
#[tokio::test(flavor = "current_thread")]
async fn cancel_mid_stream_logs_nothing_and_the_session_goes_on() {
    let model = Rc::new(Hang::default());
    let (h, _r) = open("cancel-stream", Rc::clone(&model)).await;
    let o = op();
    let id = sid();
    let run = h.run(
        &id,
        Some(Input::Operator(&o, vec![Part::Text("go".into())])),
    );
    let cancel = async {
        while model.sent.get() == 0 {
            tokio::task::yield_now().await;
        }
        h.cancel(&sid()).unwrap();
    };
    let (end, ()) = tokio::join!(run, cancel);
    assert_eq!(end.unwrap(), TurnEnd::Cancelled);
    assert!(turns(&h, &sid()).is_empty());
    assert_eq!(say(&h, "again").await.unwrap(), TurnEnd::Done);
    assert_eq!(turns(&h, &sid()), ["fine"]);
}

// ---- the Stats topic ----

fn priced_home(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::write(
        root.join("home").join("models.toml"),
        "[models.m]\nwindow = 1000\nprice_input = 1.0\nprice_output = 2.0\nprice_cache_read = 0.5\n\n[models.free]\n",
    )
    .unwrap();
}

fn answer(t: &str, u: Usage) -> Vec<Ev> {
    vec![Ev::Text(t.into()), Ev::Usage(u), Ev::Stop(Stop::EndTurn)]
}

fn u(input: u64, output: u64, cache_read: u64) -> Usage {
    Usage {
        input,
        output,
        cache_read,
        ..Usage::default()
    }
}

/// Spawns child `c` of the test session with `model` and starts it.
async fn spawn_child(
    h: &Host<FsStore, Scripted>,
    root: &std::path::Path,
    model: &str,
) -> SessionId {
    let child = SessionId("c".into());
    let spawn = Admin::Spawn {
        session: child.clone(),
        name: "task".into(),
        after: vec![],
        prompt: "do".into(),
        write: false,
        tier: Tier::default(),
        role: RoleName("general".into()),
        mandate: Box::new(root_mandate(Mode::Full)),
        model: Some(model.into()),
        effort: None,
        provider: None,
        agent: None,
        command: None,
    };
    let parent = h.get(&sid()).unwrap();
    h.push(&parent, Entry::Admin(Box::new(spawn)))
        .await
        .unwrap();
    h.start_child(
        &sid(),
        child.clone(),
        RoleName("general".into()),
        root.join("ws"),
        Rc::new(crate::cell::NoCell),
        "none",
    )
    .await
    .unwrap();
    child
}

/// Tokens, rounds and the price from `models.toml` (input 1, output 2, cache 0.5 USD per 1M),
/// a compaction's Charge included; the cache hit rate is the screen's (cache_read / input).
#[tokio::test(flavor = "current_thread")]
async fn stats_sum_rounds_and_charges_at_the_table_price() {
    let root = tmp("stats");
    priced_home(&root);
    let model = Rc::new(Scripted::new(vec![
        answer("a", u(100, 10, 1_000)),
        answer("SUMMARY", u(400, 20, 0)),
        answer("b", u(50, 5, 0)),
    ]));
    let h = new_host(&root, Rc::clone(&model));
    h.start(&op(), sid(), start(&root)).await.unwrap();
    say(&h, &"x".repeat(600)).await.unwrap();
    say(&h, &"y".repeat(2_000)).await.unwrap();
    let s = h.stats(&sid()).unwrap();
    assert_eq!(s.own.rounds, 2, "the summary is a charge, not a round");
    assert_eq!(
        (
            s.own.usage.input,
            s.own.usage.output,
            s.own.usage.cache_read
        ),
        (550, 35, 1_000)
    );
    // 550*1 + 35*2 + 1000*0.5 micro-USD.
    assert_eq!(s.own.cost_micros, Some(1_120));
    assert_eq!(s.total, s.own);
    assert!(s.own.model_ms.is_some());
}

/// No price and no provider report: the cost is unknown, never 0. A reported cost wins over
/// the table.
#[tokio::test(flavor = "current_thread")]
async fn an_unpriced_model_has_an_unknown_cost_and_a_reported_cost_wins() {
    let root = tmp("stats-price");
    priced_home(&root);
    let reported = Usage {
        cost_micros: 777,
        ..u(100, 10, 0)
    };
    let model = Rc::new(Scripted::new(vec![
        answer("a", reported),
        answer("b", u(1, 1, 0)),
    ]));
    let h = new_host(&root, Rc::clone(&model));
    h.start(&op(), sid(), start(&root)).await.unwrap();
    say(&h, "a").await.unwrap();
    assert_eq!(h.stats(&sid()).unwrap().own.cost_micros, Some(777));
    h.switch_model(&sid(), "free").await.unwrap();
    say(&h, "b").await.unwrap();
    assert_eq!(h.stats(&sid()).unwrap().own.cost_micros, None);
}

/// A parent's stats list each child (its model, tokens, cost) and total them with its own; a
/// change in the child is announced on the parent's topic too.
#[tokio::test(flavor = "current_thread")]
async fn stats_include_children_and_their_changes_reach_the_parent() {
    use log10_proto::{Change, Event as Bus, Topic};
    let root = tmp("stats-child");
    priced_home(&root);
    let model = Rc::new(Scripted::new(vec![
        answer("parent", u(10, 1, 0)),
        answer("child", u(20, 2, 0)),
    ]));
    let h = new_host(&root, Rc::clone(&model));
    h.start(&op(), sid(), start(&root)).await.unwrap();
    say(&h, "a").await.unwrap();
    let child = spawn_child(&h, &root, "m").await;
    let mut rx = h.subscribe();
    let o = op();
    h.run(
        &child,
        Some(Input::Operator(&o, vec![Part::Text("go".into())])),
    )
    .await
    .unwrap();
    let s = h.stats(&sid()).unwrap();
    assert_eq!(s.children.len(), 1);
    let c = &s.children[0];
    assert_eq!(
        (c.name.as_str(), c.model.as_str(), c.rounds),
        ("task", "m", 1)
    );
    assert_eq!((c.usage.input, c.cost_micros), (20, Some(24)));
    assert_eq!((s.total.usage.input, s.total.rounds), (30, 2));
    assert_eq!(s.total.cost_micros, Some(12 + 24));
    let mut parent_heard = false;
    while let Ok(ev) = rx.try_recv() {
        if let Bus::Delta {
            topic: Topic::Stats(id),
            change,
            ..
        } = ev
            && id == sid()
            && let Change::Stats(st) = *change
        {
            parent_heard |= st.total.rounds == 2;
        }
    }
    assert!(
        parent_heard,
        "the parent's Stats topic heard of the child's round"
    );
}

/// A child this Host has not opened (a resumed parent) is unknown until `warm_stats` reads its
/// log; then its tokens and cost count. A root has a wall time too.
#[tokio::test(flavor = "current_thread")]
async fn an_unopened_child_is_read_from_the_store_and_a_root_has_a_wall_time() {
    let root = tmp("stats-cold");
    priced_home(&root);
    let model = Rc::new(Scripted::new(vec![
        answer("parent", u(10, 1, 0)),
        answer("child", u(20, 2, 0)),
    ]));
    let h = new_host(&root, Rc::clone(&model));
    h.start(&op(), sid(), start(&root)).await.unwrap();
    say(&h, "a").await.unwrap();
    let child = spawn_child(&h, &root, "m").await;
    let o = op();
    h.run(
        &child,
        Some(Input::Operator(&o, vec![Part::Text("go".into())])),
    )
    .await
    .unwrap();
    h.live.borrow_mut().remove(&child);
    let s = h.stats(&sid()).unwrap();
    assert_eq!(s.children[0].cost_micros, None, "not read yet: unknown");
    assert_eq!(s.total.cost_micros, None);
    assert!(s.own.elapsed_ms.is_some(), "a root's wall time");
    h.warm_stats(&sid()).await;
    let s = h.stats(&sid()).unwrap();
    let c = &s.children[0];
    assert_eq!(
        (c.name.as_str(), c.usage.input, c.cost_micros),
        ("task", 20, Some(24))
    );
    assert_eq!((s.total.usage.input, s.total.rounds), (30, 2));
    assert_eq!(s.total.cost_micros, Some(12 + 24));
}

/// The projection `maybe_compact` leaves for the round is the one a fresh projection gives, and
/// is never served once the log (mail, a Fold, any push) or the length it was made at changed.
#[tokio::test(flavor = "current_thread")]
async fn a_stashed_request_equals_a_fresh_projection_and_never_outlives_a_change() {
    let model = Rc::new(Scripted::new(vec![text("a")]));
    let (h, _r) = open("req-cache", Rc::clone(&model)).await;
    say(&h, "hello").await.unwrap();
    let live = h.get(&sid()).unwrap();
    let c = live.config().unwrap();
    let fresh = h.request(&live, &c);
    let len = live.entries.borrow().len();
    // A hit: the same request, taken once.
    *live.request.borrow_mut() = Some((len, fresh.clone()));
    assert_eq!(h.request(&live, &c), fresh);
    assert!(live.request.borrow().is_none());
    // Mail arrives between `maybe_compact` and the round.
    *live.request.borrow_mut() = Some((len, fresh.clone()));
    h.say_host(&live, "mail").await.unwrap();
    assert!(live.request.borrow().is_none(), "a push drops the stash");
    let after_mail = h.request(&live, &c);
    assert_ne!(after_mail, fresh);
    // A Fold.
    *live.request.borrow_mut() = Some((live.entries.borrow().len(), after_mail.clone()));
    h.push(
        &live,
        Entry::Fold {
            summary: "s".into(),
        },
    )
    .await
    .unwrap();
    let after_fold = h.request(&live, &c);
    assert_ne!(after_fold, after_mail);
    // A stash made at another length is refused even if nothing cleared it.
    *live.request.borrow_mut() = Some((0, fresh));
    let again = h.request(&live, &c);
    assert_eq!(again, after_fold);
}

/// A host whose model `m` has the given window, so `maybe_compact` really projects.
async fn open_window<M: Model>(tag: &str, model: Rc<M>, window: u64) -> Host<FsStore, M> {
    let root = tmp(tag);
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::write(
        root.join("home").join("models.toml"),
        format!("[models.m]\nwindow = {window}\n"),
    )
    .unwrap();
    let h = new_host(&root, model);
    h.start(&op(), sid(), start(&root)).await.unwrap();
    h
}

/// With a window and a threshold not reached, `maybe_compact` stashes its projection and the
/// round sends exactly that request; a `refresh` that swaps the settings in between drops it.
#[tokio::test(flavor = "current_thread")]
async fn the_round_sends_the_stashed_projection_and_a_refresh_discards_it() {
    let model = Rc::new(Scripted::new(vec![text("a"), text("b"), text("c")]));
    let h = open_window("req-stash", Rc::clone(&model), 1_000_000).await;
    say(&h, "hello").await.unwrap();
    let live = h.get(&sid()).unwrap();
    // (a) The stash is made, and the round sends it unchanged.
    assert!(h.maybe_compact(&live, 0).await.unwrap());
    let stashed = live
        .request
        .borrow()
        .as_ref()
        .map(|(_, r)| r.clone())
        .unwrap();
    assert_eq!(stashed, h.request(&live, &live.config().unwrap()));
    assert!(live.request.borrow().is_none(), "request() takes it");
    assert!(h.maybe_compact(&live, 0).await.unwrap());
    h.round(&live, false).await.unwrap();
    assert_eq!(model.requests.borrow().last().unwrap(), &stashed);
    assert!(live.request.borrow().is_none());
    // (b) New settings between `maybe_compact` and the round: the stash is gone.
    assert!(h.maybe_compact(&live, 0).await.unwrap());
    assert!(live.request.borrow().is_some());
    let file = live
        .workspace
        .parent()
        .unwrap()
        .join("home")
        .join("settings.json");
    std::fs::write(&file, br#"{"cell_memory":"off"}"#).unwrap();
    h.refresh(&live).await.unwrap();
    assert!(live.request.borrow().is_none(), "refresh drops the stash");
}

/// A compaction that fires pushes a Fold; whatever was stashed before is gone, and nothing
/// stale is left behind.
#[tokio::test(flavor = "current_thread")]
async fn a_compaction_that_fires_leaves_no_stale_stash() {
    let model = Rc::new(Scripted::new(vec![text("a"), text("SUMMARY"), text("b")]));
    let h = open_window("req-fold", Rc::clone(&model), 1_000).await;
    say(&h, "hello").await.unwrap();
    let live = h.get(&sid()).unwrap();
    assert!(h.maybe_compact(&live, 0).await.unwrap());
    assert!(
        live.request.borrow().is_some(),
        "below the threshold: stashed"
    );
    // The same call with a big extra crosses the threshold: a Fold is written.
    assert!(h.maybe_compact(&live, 10_000).await.unwrap());
    assert!(
        h.entries(&sid())
            .unwrap()
            .iter()
            .any(|e| matches!(e, Entry::Fold { .. })),
        "compaction fired"
    );
    assert!(live.request.borrow().is_none());
    // The next round projects the folded log, not the old one.
    h.round(&live, false).await.unwrap();
    let sent = model.requests.borrow().last().cloned().unwrap();
    assert!(format!("{sent:?}").contains("SUMMARY"));
}

/// A reasoning-only cut is not continued by replaying its thinking: the retry carries none of it,
/// asks for the next step, and is sent with thinking lowered for that one round. The third
/// answer in a row with no text and no call fails the turn.
#[tokio::test(flavor = "current_thread")]
async fn a_reasoning_only_cut_is_retried_lowered_without_its_thinking() {
    let cut = || {
        vec![
            Ev::Reasoning("long thoughts".into()),
            Ev::Stop(Stop::MaxTokens),
        ]
    };
    let model = Rc::new(Scripted::new(vec![cut(), cut(), text("ok")]));
    let (h, _r) = open("cut-ladder", Rc::clone(&model)).await;
    assert_eq!(say(&h, "a").await.unwrap(), TurnEnd::Done);
    {
        let reqs = model.requests.borrow();
        assert_eq!(reqs.len(), 3);
        assert!(last_user_text(&reqs[1]).contains("concrete step"));
        assert!(
            !format!("{:?}", reqs[2]).contains("Reasoning"),
            "no thinking is replayed"
        );
        assert_eq!(
            *model.efforts.borrow(),
            [None, Some("off".into()), Some("off".into())]
        );
    }
    // The lowering lasts one round only.
    model.rounds.borrow_mut().push_back(text("again"));
    say(&h, "b").await.unwrap();
    assert_eq!(model.efforts.borrow().last().unwrap(), &None);
}

#[tokio::test(flavor = "current_thread")]
async fn three_answers_without_text_or_call_fail_the_turn() {
    let cut = || vec![Ev::Reasoning("t".into()), Ev::Stop(Stop::MaxTokens)];
    let model = Rc::new(Scripted::new(vec![cut(), cut(), cut(), text("never")]));
    let (h, _r) = open("cut-three", Rc::clone(&model)).await;
    let end = say(&h, "a").await.unwrap();
    assert!(
        matches!(&end, TurnEnd::Failed { message } if message.contains("three times")),
        "{end:?}"
    );
    assert_eq!(model.requests.borrow().len(), 3);
}
