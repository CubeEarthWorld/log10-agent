use super::*;
use crate::local_cell::LocalCell;
use crate::store::FsStore;
use crate::testutil::*;
use log10_kernel::entry::{Call, Usage};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::task::LocalSet;

type Rig<C> = Session<FsStore, Scripted, C>;

fn store(dir: &std::path::Path) -> Rc<FsStore> {
    Rc::new(FsStore::open(dir.join("store")).unwrap())
}

async fn open<C: Cell>(
    store: Rc<FsStore>,
    model: Rc<Scripted>,
    cell: Rc<C>,
    builder: Builder,
    window: u64,
) -> Rig<C> {
    // An unconfined cell's commands (the stop-check) stand for a human who consented.
    let gate = crate::tools::consent(store.clone(), SessionId("host".into()));
    let tools = Rc::new(Toolbox {
        gate: Some(gate),
        ..Toolbox::default()
    });
    let ports = Ports {
        store,
        model,
        cell,
        sleep: crate::model::tokio_sleep(),
    };
    let env = || "<env>cwd=/w</env>".to_owned();
    Session::open_with(
        SessionId("s".into()),
        ports,
        tools,
        builder,
        params(window),
        "/w".into(),
        env,
        None,
    )
    .await
    .unwrap()
}

fn result_ids(s: &[Entry]) -> Vec<String> {
    s.iter()
        .filter_map(|e| match e {
            Entry::Result { call, .. } => Some(call.clone()),
            _ => None,
        })
        .collect()
}

fn position(log: &[String], what: &str) -> usize {
    log.iter().position(|l| l == what).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn parallel_reads_run_together_and_commit_in_call_order() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("par");
            // a is slower than b, so b finishes first; c waits behind the write barrier.
            let w = call("w", "write", json!({"id": "w", "path": "x"}));
            let model = Scripted::new(vec![calls(
                vec![read("a", 200), read("b", 50), w, read("c", 10)],
                1,
            )]);
            let cell = Rc::new(Probe::default());
            let mut s = open(store(&dir), model, cell.clone(), Builder::coding(None), 0).await;
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            let log = cell.log.borrow().clone();
            assert!(
                position(&log, "start b") < position(&log, "end a"),
                "{log:?}"
            );
            assert!(position(&log, "end b") < position(&log, "end a"), "{log:?}");
            assert_eq!(*cell.max_active.borrow(), 2, "{log:?}");
            assert!(
                position(&log, "end a") < position(&log, "start w"),
                "{log:?}"
            );
            assert!(
                position(&log, "end w") < position(&log, "start c"),
                "{log:?}"
            );
            assert_eq!(result_ids(s.entries()), ["a", "b", "w", "c"]);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn restart_retries_reads_and_never_reruns_writes_or_bash() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("rec");
            let ws = dir.join("ws");
            std::fs::create_dir_all(&ws).unwrap();
            std::fs::write(ws.join("a.txt"), "hello").unwrap();
            let st = store(&dir);
            let id = SessionId("s".into());
            let cs: Vec<Call> = vec![
                call("r", "read", json!({"path": "a.txt"})),
                call("w", "write", json!({"path": "w.txt", "content": "X"})),
                call("b", "bash", json!({"command": "echo hi > b.txt"})),
            ];
            let log = [
                Entry::User {
                    text: "<env>cwd=/w</env>".into(),
                },
                Entry::User { text: "go".into() },
                Entry::Assistant {
                    text: String::new(),
                    reasoning: vec![],
                    calls: cs,
                    usage: Usage::default(),
                    model: "m".into(),
                },
            ];
            for e in &log {
                st.append(&id, e).await.unwrap();
            }
            let cell = Rc::new(LocalCell::new(&ws));
            let s = open(
                st.clone(),
                Scripted::new(vec![]),
                cell,
                Builder::coding(None),
                0,
            )
            .await;
            let mut got = Vec::new();
            for e in s.entries() {
                if let Entry::Result {
                    call, status, body, ..
                } = e
                {
                    let text = st.get_blob(body).await.unwrap();
                    got.push((call.clone(), *status, String::from_utf8(text).unwrap()));
                }
            }
            assert_eq!(got.len(), 3, "{got:?}");
            // In call order, whatever each one needed.
            let order: Vec<_> = got.iter().map(|g| g.0.as_str()).collect();
            assert_eq!(order, ["r", "w", "b"]);
            assert!(
                got[1..]
                    .iter()
                    .all(|g| g.1 == Outcome::Error && g.2.contains("outcome unknown"))
            );
            assert_eq!(got[0].1, Outcome::Ok);
            assert!(got[0].2.contains("hello"));
            assert!(!ws.join("w.txt").exists() && !ws.join("b.txt").exists());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn compaction_appends_a_summary_and_env_stays_the_first_message() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("cmp");
            let ws = dir.join("ws");
            std::fs::create_dir_all(&ws).unwrap();
            std::fs::write(ws.join("a.txt"), "hello").unwrap();
            // Round 1 reports a 900-token prompt; the window is 1000, so 750 triggers compaction.
            let model = Scripted::new(vec![
                calls(vec![call("r", "read", json!({"path": "a.txt"}))], 900),
                text("SUMMARY", 5),
                text("after", 1),
            ]);
            let cell = Rc::new(LocalCell::new(&ws));
            let mut s = open(
                store(&dir),
                model.clone(),
                cell,
                Builder::coding(None),
                1000,
            )
            .await;
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            assert!(
                s.entries()
                    .iter()
                    .any(|e| matches!(e, Entry::Summary { text } if text == "SUMMARY"))
            );
            let reqs = model.requests.borrow();
            assert_eq!(reqs.len(), 3);
            let last_summary_req = reqs[1].messages.last().unwrap();
            assert_eq!(
                last_summary_req.parts,
                vec![Part::Text(SUMMARY_PROMPT.into())]
            );
            // The summary request is the normal projection plus one instruction.
            assert!(reqs[1].messages.starts_with(&reqs[0].messages));
            let env = Part::Text("<env>cwd=/w</env>".into());
            let after = &reqs[2].messages;
            assert_eq!(after[0].parts, vec![env]);
            assert_eq!(after[1].parts, vec![Part::Text("SUMMARY".into())]);
            assert_eq!(after.len(), 2);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_model_switch_compacts_and_drops_the_other_models_reasoning() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("sw");
            let st = store(&dir);
            let id = SessionId("s".into());
            let r = st.put_blob(b"{\"reasoning_content\":\"x\"}").await.unwrap();
            let entries = [
                Entry::User {
                    text: "<env>cwd=/w</env>".into(),
                },
                Entry::User { text: "go".into() },
                Entry::Assistant {
                    text: "hi".into(),
                    reasoning: vec![r],
                    calls: vec![],
                    usage: Usage::default(),
                    model: "other".into(),
                },
            ];
            for e in &entries {
                st.append(&id, e).await.unwrap();
            }
            let model = Scripted::new(vec![text("SUM", 1), text("ok", 1)]);
            let mut s = open(
                st,
                model.clone(),
                Rc::new(Probe::default()),
                Builder::coding(None),
                0,
            )
            .await;
            s.run(Some("again".into()), &Cancel::new()).await.unwrap();
            let reqs = model.requests.borrow();
            let has_reasoning = |i: usize| {
                reqs[i]
                    .messages
                    .iter()
                    .flat_map(|m| &m.parts)
                    .any(|p| matches!(p, Part::Reasoning(_)))
            };
            assert!(!has_reasoning(0) && !has_reasoning(1));
            assert!(
                s.entries()
                    .iter()
                    .any(|e| matches!(e, Entry::Summary { .. }))
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_failing_stop_check_continues_three_times_then_ends() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("chk");
            let ws = dir.join("ws");
            std::fs::create_dir_all(&ws).unwrap();
            for (cmd, rounds, notes) in [("exit 1", 4, 4), ("exit 0", 1, 0)] {
                let model = Scripted::new(vec![]);
                let b = Builder::coding(Some(cmd.into()));
                let cell = Rc::new(LocalCell::new(&ws));
                let d = tmp("chk-store");
                let mut s = open(store(&d), model.clone(), cell, b, 0).await;
                s.run(Some("go".into()), &Cancel::new()).await.unwrap();
                let n = s
                    .entries()
                    .iter()
                    .filter(|e| matches!(e, Entry::Observation { text, .. } if text.contains("stop-check")))
                    .count();
                assert_eq!((model.requests.borrow().len(), n), (rounds, notes), "{cmd}");
            }
        })
        .await;
}

fn big_file(dir: &std::path::Path, lines: usize) -> std::path::PathBuf {
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("a.txt"), "xxxxxxxxx\n".repeat(lines)).unwrap();
    ws
}

fn mentions(r: &Request, what: &str) -> bool {
    let mut parts = r.messages.iter().flat_map(|m| &m.parts);
    parts.any(|p| matches!(p, Part::Text(t) if t.contains(what)))
}

fn cancel_after(c: &Cancel, ms: u64) {
    let c = c.clone();
    tokio::task::spawn_local(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        c.fire();
    });
}

/// Cancels once a call of `gate` is hanging (not after a delay: see `Gate::hung`).
fn cancel_when_hung(gate: &Rc<Gate>, c: &Cancel) {
    let (gate, c) = (gate.clone(), c.clone());
    tokio::task::spawn_local(async move {
        gate.hung.notified().await;
        c.fire();
    });
}

fn ids_of(s: &[Entry]) -> Vec<String> {
    let calls = s.iter().filter_map(|e| match e {
        Entry::Assistant { calls, .. } => Some(calls),
        _ => None,
    });
    calls.flatten().map(|c| c.id.clone()).collect()
}

fn has_summary(s: &[Entry]) -> bool {
    s.iter().any(|e| matches!(e, Entry::Summary { .. }))
}

/// Review finding 1 (High). Failed before the fix: the summary request carried the new message
/// and the request after it did not.
#[tokio::test(flavor = "current_thread")]
async fn compaction_happens_before_the_new_message_so_the_model_reads_it_verbatim() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("c1");
            let model = Scripted::new(vec![text("a", 900), text("SUM", 5), text("ok", 1)]);
            let cell = Rc::new(Probe::default());
            let b = Builder::coding(None);
            let mut s = open(store(&dir), model.clone(), cell, b, 1000).await;
            s.run(Some("first".into()), &Cancel::new()).await.unwrap();
            let new = "NEWMESSAGE".to_owned();
            s.run(Some(new.clone()), &Cancel::new()).await.unwrap();
            let reqs = model.requests.borrow();
            assert_eq!(reqs.len(), 3);
            assert!(!mentions(&reqs[1], &new), "the summary saw it");
            let msgs = &reqs[2].messages;
            assert_eq!(msgs[1].parts, vec![Part::Text("SUM".into())]);
            assert_eq!(msgs.last().unwrap().parts, vec![Part::Text(new)]);
        })
        .await;
}

/// Review finding 2 (High). Failed before the fix: the trigger read only the last prompt (100).
#[tokio::test(flavor = "current_thread")]
async fn tool_output_appended_since_the_last_round_counts_toward_the_threshold() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("c2");
            let ws = big_file(&dir, 400);
            let model = Scripted::new(vec![
                calls(vec![call("r", "read", json!({"path": "a.txt"}))], 100),
                text("SUM", 5),
                text("after", 1),
            ]);
            let cell = Rc::new(LocalCell::new(&ws));
            let b = Builder::coding(None);
            let mut s = open(store(&dir), model.clone(), cell, b, 1000).await;
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            let reqs = model.requests.borrow();
            assert_eq!(reqs.len(), 3);
            let ask = reqs[1].messages.last().unwrap();
            assert_eq!(ask.parts, vec![Part::Text(SUMMARY_PROMPT.into())]);
        })
        .await;
}

/// Review finding 2 (High). Failed before the fix: the 400 was fatal and the turn failed.
#[tokio::test(flavor = "current_thread")]
async fn a_context_length_error_forces_a_compaction_and_one_retry() {
    LocalSet::new()
        .run_until(async {
            let too_long = || Round::Fail(ModelError::ContextLength("too long".into()));
            let model = Scripted::new(vec![too_long(), text("SUM", 5), text("ok", 1)]);
            let cell = Rc::new(Probe::default());
            let b = Builder::coding(None);
            let mut s = open(store(&tmp("c3")), model.clone(), cell, b, 0).await;
            let end = s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            assert_eq!(end, TurnEnd::Done);
            assert!(has_summary(s.entries()));
            assert_eq!(model.requests.borrow().len(), 3);

            // Only one retry per request: the second refusal is the turn's error.
            let model = Scripted::new(vec![too_long(), text("SUM", 5), too_long()]);
            let cell = Rc::new(Probe::default());
            let b = Builder::coding(None);
            let mut s = open(store(&tmp("c3b")), model, cell, b, 0).await;
            let r = s.run(Some("go".into()), &Cancel::new()).await;
            assert!(matches!(r, Err(Error::Model(ModelError::ContextLength(_)))));
        })
        .await;
}

/// Review finding 2 (High): a summary request larger than the window is cut down.
#[tokio::test(flavor = "current_thread")]
async fn a_summary_request_that_would_not_fit_the_window_is_cut_down() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("c4");
            let ws = big_file(&dir, 3000);
            let model = Scripted::new(vec![
                calls(vec![call("r", "read", json!({"path": "a.txt"}))], 10),
                text("SUM", 5),
                text("after", 1),
            ]);
            let cell = Rc::new(LocalCell::new(&ws));
            let b = Builder::coding(None);
            let mut s = open(store(&dir), model.clone(), cell, b, 2000).await;
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            let bodies = model.bodies.borrow();
            let traced = bodies.get(1).unwrap();
            assert_eq!(traced.len(), 1);
            assert!(traced[0].starts_with("[output omitted: "), "{traced:?}");
            assert!(has_summary(s.entries()));
        })
        .await;
}

/// Review finding 12 (Low). Failed before the fix: "empty summary" ended the turn.
#[tokio::test(flavor = "current_thread")]
async fn a_summary_without_text_is_asked_again_then_the_turn_goes_on() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("c5");
            let ws = big_file(&dir, 4);
            let read = || calls(vec![call("r", "read", json!({"path": "a.txt"}))], 900);
            let tools_only = || calls(vec![call("t", "read", json!({"path": "a.txt"}))], 5);
            let model = Scripted::new(vec![read(), tools_only(), tools_only(), text("final", 1)]);
            let cell = Rc::new(LocalCell::new(&ws));
            let b = Builder::coding(None);
            let mut s = open(store(&dir), model.clone(), cell, b, 1000).await;
            let end = s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            assert_eq!(end, TurnEnd::Done);
            let reqs = model.requests.borrow();
            assert_eq!(reqs.len(), 4);
            let retry = reqs[2].messages.last().unwrap();
            assert_eq!(retry.parts, vec![Part::Text(SUMMARY_RETRY.into())]);
            assert!(!has_summary(s.entries()));
        })
        .await;
}

/// Review finding 3 (Medium). Failed before the fix: ids stayed empty / repeated.
#[tokio::test(flavor = "current_thread")]
async fn empty_and_repeated_call_ids_are_made_unique() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("ids");
            let model = Scripted::new(vec![
                calls(vec![read("", 0), read("", 0), read("x", 0)], 1),
                calls(vec![read("x", 0)], 1),
            ]);
            let cell = Rc::new(Probe::default());
            let b = Builder::coding(None);
            let mut s = open(store(&dir), model.clone(), cell, b, 0).await;
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            let ids = ids_of(s.entries());
            let distinct: std::collections::HashSet<_> = ids.iter().collect();
            assert_eq!(ids.len(), 4);
            assert!(
                distinct.len() == 4 && ids.iter().all(|i| !i.is_empty()),
                "{ids:?}"
            );
            assert_eq!(result_ids(s.entries()), ids);
            // The last request pairs every call with its own result.
            let last = model.requests.borrow().last().unwrap().clone();
            let tool = last
                .messages
                .iter()
                .filter(|m| m.role == Role::Tool)
                .count();
            assert_eq!(tool, 2);
        })
        .await;
}

/// Review finding 4 (Medium): Builder and model are logged at start and at each switch.
#[tokio::test(flavor = "current_thread")]
async fn builder_model_and_workspace_are_recorded_at_start_and_on_a_switch() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("adm");
            let st = store(&dir);
            let rec = |model: &str| {
                Entry::Admin(Admin::Session {
                    builder: "coding".into(),
                    model: model.into(),
                    workspace: "/w".into(),
                })
            };
            let new = || (Scripted::new(vec![]), Rc::new(Probe::default()));
            let (m, c) = new();
            let s = open(st.clone(), m, c, Builder::coding(None), 0).await;
            assert_eq!(s.entries().len(), 2);
            assert_eq!(s.entries()[1], rec("m"));
            drop(s);
            // Reopening with the same facts adds nothing.
            let (m, c) = new();
            let mut s = open(st.clone(), m, c, Builder::coding(None), 0).await;
            assert_eq!(s.entries().len(), 2);
            let mut p = params(0);
            p.settings.model = "m2".into();
            s.switch(Builder::coding(None), p.clone()).await.unwrap();
            s.switch(Builder::coding(None), p).await.unwrap();
            assert_eq!(s.entries().len(), 3);
            assert_eq!(s.entries()[2], rec("m2"));
            // The store has it too: a restart reads the latest.
            let kept = st.read(&SessionId("s".into()), Seq(0)).await.unwrap();
            assert_eq!(kept.last(), Some(&rec("m2")));
        })
        .await;
}

/// Review finding 7 (Medium). Failed before the fix: `all.await` never returned.
#[tokio::test(flavor = "current_thread")]
async fn a_cell_that_does_not_stop_is_given_up_on_after_the_grace_period() {
    LocalSet::new()
        .run_until(async {
            let st = store(&tmp("grace"));
            let hang = call("h", "read", json!({"hang": true}));
            let model = Scripted::new(vec![calls(vec![hang], 1)]);
            let cell = Rc::new(Gate::new(false));
            let mut s = open(st.clone(), model, cell.clone(), Builder::coding(None), 0).await;
            s.grace = Duration::from_millis(100);
            let cancel = Cancel::new();
            cancel_when_hung(&cell, &cancel);
            let t0 = Instant::now();
            let end = s.run(Some("go".into()), &cancel).await.unwrap();
            assert_eq!(end, TurnEnd::Cancelled);
            assert!(t0.elapsed() < Duration::from_secs(3));
            let found = s.entries().iter().find_map(|e| match e {
                Entry::Result { status, body, .. } => Some((*status, *body)),
                _ => None,
            });
            let (status, body) = found.unwrap();
            let text = String::from_utf8(st.get_blob(&body).await.unwrap()).unwrap();
            assert_eq!(status, Outcome::Error);
            assert!(text.contains("outcome unknown"), "{text}");
        })
        .await;
}

/// Review finding 11 (Low). Failed before the fix: the finished call was recorded as Cancelled.
#[tokio::test(flavor = "current_thread")]
async fn only_interrupted_calls_are_cancelled_finished_ones_keep_their_result() {
    LocalSet::new()
        .run_until(async {
            let done = call("a", "read", json!({}));
            let hang = call("h", "read", json!({"hang": true}));
            let model = Scripted::new(vec![calls(vec![done, hang], 1)]);
            let cell = Rc::new(Gate::new(true));
            let mut s = open(
                store(&tmp("part")),
                model,
                cell.clone(),
                Builder::coding(None),
                0,
            )
            .await;
            let cancel = Cancel::new();
            cancel_when_hung(&cell, &cancel);
            s.run(Some("go".into()), &cancel).await.unwrap();
            let status = |id: &str| {
                s.entries().iter().find_map(|e| match e {
                    Entry::Result { call, status, .. } if call == id => Some(*status),
                    _ => None,
                })
            };
            assert_eq!(status("a"), Some(Outcome::Ok));
            assert_eq!(status("h"), Some(Outcome::Cancelled));
        })
        .await;
}

/// Review finding 7 (Medium): the stop check sees a cancel. Failed before the fix: it ran 30 s.
#[tokio::test(flavor = "current_thread")]
async fn a_cancel_interrupts_the_stop_check() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("stopc");
            let ws = big_file(&dir, 1);
            let cell = Rc::new(LocalCell::new(&ws));
            let b = Builder::coding(Some("sleep 30".into()));
            let mut s = open(store(&dir), Scripted::new(vec![]), cell, b, 0).await;
            let cancel = Cancel::new();
            cancel_after(&cancel, 500);
            let t0 = Instant::now();
            let end = s.run(Some("go".into()), &cancel).await.unwrap();
            assert_eq!(end, TurnEnd::Cancelled);
            assert!(t0.elapsed() < Duration::from_secs(15));
        })
        .await;
}

/// Review finding 13 (Low): display bodies go to the store, not into memory.
#[tokio::test(flavor = "current_thread")]
async fn display_bodies_are_stored_but_not_kept_in_memory() {
    LocalSet::new()
        .run_until(async {
            let st = store(&tmp("disp"));
            let model = Scripted::new(vec![calls(vec![call("a", "read", json!({}))], 1)]);
            let cell = Rc::new(Gate::new(true));
            let mut s = open(st.clone(), model, cell, Builder::coding(None), 0).await;
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            let shown = Blob::of(b"DISPLAY");
            assert!(!s.blobs.contains_key(&shown));
            assert!(s.blobs.contains_key(&Blob::of(b"read done")));
            assert_eq!(st.get_blob(&shown).await.unwrap(), b"DISPLAY");
        })
        .await;
}

/// Review finding 1 (High). Not run against the old code: `Session::check` is new. The turn
/// ends `Done` whatever the check said; the check's own answer is separate.
#[tokio::test(flavor = "current_thread")]
async fn the_session_says_what_the_stop_check_answered() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("check");
            let ws = big_file(&dir, 1);
            for (check, want) in [
                (None, Check::NotRun),
                (Some("exit 0"), Check::Passed),
                (Some("exit 1"), Check::GaveUp),
            ] {
                let cell = Rc::new(LocalCell::new(&ws));
                let b = Builder::coding(check.map(str::to_owned));
                let st = store(&tmp("check-store"));
                let mut s = open(st, Scripted::new(vec![]), cell, b, 0).await;
                let end = s.run(Some("go".into()), &Cancel::new()).await.unwrap();
                assert_eq!((end, s.check()), (TurnEnd::Done, want), "{check:?}");
            }
        })
        .await;
}

/// The results the model got, by call id.
async fn bodies<S: Store>(st: &S, es: &[Entry]) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for e in es {
        if let Entry::Result { call, body, .. } = e {
            let t = st.get_blob(body).await.unwrap();
            v.push((call.clone(), String::from_utf8(t).unwrap()));
        }
    }
    v
}

fn unconfined_round() -> Round {
    calls(
        vec![
            call("r", "read", json!({"path": "a.txt"})),
            call("w", "write", json!({"path": "w.txt", "content": "X"})),
            call("b", "bash", json!({"command": "echo hi > b.txt"})),
        ],
        1,
    )
}

#[tokio::test(flavor = "current_thread")]
async fn an_unconfined_cell_writes_and_runs_nothing_without_a_grant() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("h1-refuse");
            let ws = dir.join("ws");
            std::fs::create_dir_all(&ws).unwrap();
            std::fs::write(ws.join("a.txt"), "hello").unwrap();
            let st = store(&dir);
            let cell = Rc::new(LocalCell::new(&ws));
            let model = Scripted::new(vec![unconfined_round()]);
            let ports = Ports {
                sleep: crate::model::tokio_sleep(),
                store: st.clone(),
                model,
                cell,
            };
            let env = || "<env/>".to_owned();
            let (b, p) = (Builder::coding(None), params(0));
            let id = SessionId("s".into());
            let mut s = Session::open(id, ports, b, p, "/w".into(), env, None)
                .await
                .unwrap();
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            let got = bodies(&*st, s.entries()).await;
            assert!(got[0].1.contains("hello"), "{got:?}");
            assert_eq!(got[1].1, "error: `write` was not allowed");
            assert_eq!(got[2].1, "error: `bash` was not allowed");
            assert!(!ws.join("w.txt").exists() && !ws.join("b.txt").exists());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn consent_runs_each_exec_after_logging_its_answer() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("h1-consent");
            let ws = dir.join("ws");
            std::fs::create_dir_all(&ws).unwrap();
            std::fs::write(ws.join("a.txt"), "hello").unwrap();
            let st = store(&dir);
            let host = SessionId("host".into());
            let tools = Rc::new(Toolbox {
                gate: Some(crate::tools::consent(st.clone(), host.clone())),
                ..Toolbox::default()
            });
            let ports = Ports {
                sleep: crate::model::tokio_sleep(),
                store: st.clone(),
                model: Scripted::new(vec![unconfined_round()]),
                cell: Rc::new(LocalCell::new(&ws)),
            };
            let env = || "<env/>".to_owned();
            let (b, p) = (Builder::coding(None), params(0));
            let id = SessionId("s".into());
            let mut s = Session::open_with(id, ports, tools, b, p, "/w".into(), env, None)
                .await
                .unwrap();
            s.run(Some("go".into()), &Cancel::new()).await.unwrap();
            assert_eq!(std::fs::read_to_string(ws.join("w.txt")).unwrap(), "X");
            assert!(ws.join("b.txt").exists());
            // One answer per exec, none for the read, each bound to its command.
            let log = st.read(&host, Seq(0)).await.unwrap();
            let keys: Vec<_> = log
                .iter()
                .map(|e| match e {
                    Entry::Admin(Admin::Answer { answer, key }) => {
                        assert_eq!(answer.request.0, crate::tools::FLAG_ANSWER);
                        assert_eq!(answer.scope, log10_proto::Scope::Once);
                        key.clone()
                    }
                    other => panic!("{other:?}"),
                })
                .collect();
            let bash = Effect::Escalate {
                command: "echo hi > b.txt".into(),
            };
            assert_eq!(keys.len(), 2);
            assert!(keys.contains(&bash.key()));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_append_that_failed_after_writing_does_not_split_memory_from_the_log() {
    LocalSet::new()
        .run_until(async {
            let st = Rc::new(MemStore::default());
            let ports = Ports {
                sleep: crate::model::tokio_sleep(),
                store: st.clone(),
                model: Scripted::new(vec![]),
                cell: Rc::new(Probe::default()),
            };
            let id = SessionId("s".into());
            let env = || "<env/>".to_owned();
            let (b, p) = (Builder::coding(None), params(0));
            let mut s = Session::open(id.clone(), ports, b, p, "/w".into(), env, None)
                .await
                .unwrap();
            st.torn.set(1);
            assert!(s.run(Some("go".into()), &Cancel::new()).await.is_err());
            assert_eq!(s.entries(), st.read(&id, Seq(0)).await.unwrap());
            s.run(Some("again".into()), &Cancel::new()).await.unwrap();
            assert_eq!(s.entries(), st.read(&id, Seq(0)).await.unwrap());
        })
        .await;
}
