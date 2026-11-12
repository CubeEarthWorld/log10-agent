use super::*;
use crate::local_cell::LocalCell;
use crate::store::FsStore;
use crate::testutil::*;
use crate::transport::serve_jsonl;
use log10_kernel::entry::{Blob, Entry as LogEntry};
use serde_json::json;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::task::LocalSet;

/// `FsStore` that counts reads and can make them wait forever.
struct GateStore {
    inner: FsStore,
    reads: Rc<Count<usize>>,
    block: Rc<Count<bool>>,
}

impl Store for GateStore {
    async fn append(&self, s: &SessionId, e: &LogEntry) -> Result<Seq, Error> {
        self.inner.append(s, e).await
    }
    async fn read(&self, s: &SessionId, from: Seq) -> Result<Vec<LogEntry>, Error> {
        self.reads.set(self.reads.get() + 1);
        if self.block.get() {
            std::future::pending::<()>().await;
        }
        self.inner.read(s, from).await
    }
    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error> {
        self.inner.put_blob(bytes).await
    }
    async fn get_blob(&self, b: &Blob) -> Result<Vec<u8>, Error> {
        self.inner.get_blob(b).await
    }
    async fn sessions(&self) -> Result<Vec<SessionId>, Error> {
        self.inner.sessions().await
    }
}

struct Rig {
    host: Handle,
    client: Client,
    model: Rc<Scripted>,
    ws: String,
    reads: Rc<Count<usize>>,
    block: Rc<Count<bool>>,
    /// The workspace of every cell made.
    made: Rc<RefCell<Vec<PathBuf>>>,
}

fn rig(rounds: Vec<Round>, name: &str) -> Rig {
    rig_in(rounds, name, "ws")
}

fn rig_in(rounds: Vec<Round>, name: &str, ws_name: &str) -> Rig {
    let dir = tmp(name);
    let ws = dir.join(ws_name);
    std::fs::create_dir_all(&ws).unwrap();
    let model = Scripted::new(rounds);
    let (reads, block) = (Rc::new(Count::new(0)), Rc::new(Count::new(false)));
    let made = Rc::new(RefCell::new(Vec::new()));
    let log = made.clone();
    let store = GateStore {
        inner: FsStore::open(dir.join("store")).unwrap(),
        reads: reads.clone(),
        block: block.clone(),
    };
    let store = Rc::new(store);
    // The cell is unconfined: these tests stand for a human who consented up front.
    let tooling = Tooling {
        toolbox: Toolbox {
            gate: Some(crate::tools::consent(
                store.clone(),
                SessionId("host".into()),
            )),
            ..Toolbox::default()
        },
        mcp: Vec::new(),
        dir: dir.join("mcp"),
        limit: Duration::from_secs(5),
    };
    let cfg = HostCfg {
        store,
        model: model.clone(),
        make_cell: Box::new(move |p: &Path| {
            log.borrow_mut().push(p.to_path_buf());
            LocalCell::new(p)
        }),
        builder: Builder::coding(None),
        params: crate::testutil::params(0),
        net: "none".into(),
        sandbox: "none".into(),
        home: None,
        mode: Mode::ReadOnly,
    };
    let host = start_tools(cfg, None, tooling);
    let client = host.connect(256);
    Rig {
        host: client.handle.clone(),
        client,
        model,
        ws: ws.to_string_lossy().into_owned(),
        reads,
        block,
        made,
    }
}

async fn ask(r: &mut Rig, id: u64, cmd: Command) -> Result<Value, String> {
    send(&r.host, id, cmd);
    let ev = wait_for(
        &mut r.client.events,
        |e| matches!(e, Event::Reply { id: n, .. } if *n == id),
    )
    .await;
    let Event::Reply { result, .. } = ev else {
        panic!("not a reply")
    };
    result
}

fn turn_done(ev: &Event) -> bool {
    matches!(ev, Event::TurnDone { .. })
}

fn send(h: &Handle, id: u64, cmd: Command) {
    h.send(Envelope { id, cmd });
}

async fn wait_for(c: &mut Receiver<Event>, f: impl Fn(&Event) -> bool) -> Event {
    let t = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let Some(ev) = c.recv().await else {
                panic!("event stream closed");
            };
            if f(&ev) {
                return ev;
            }
        }
    });
    t.await.expect("timed out waiting for an event")
}

fn entry_kind(ev: &Event, kind: &str) -> bool {
    matches!(ev, Event::Delta { change: Change::Entry(v), .. } if v.get(kind).is_some())
}

async fn new_session(r: &mut Rig) -> SessionId {
    let cmd = Command::NewSession {
        builder: "coding".into(),
        workspace: r.ws.clone(),
    };
    send(&r.host, 1, cmd);
    let Event::Reply { result, .. } = wait_for(&mut r.client.events, |e| {
        matches!(e, Event::Reply { id: 1, .. })
    })
    .await
    else {
        panic!("not a reply")
    };
    SessionId(result.unwrap()["session"].as_str().unwrap().to_owned())
}

fn sub(h: &Handle, id: u64, s: &SessionId) {
    let topic = Topic::Session(s.clone());
    send(h, id, Command::Subscribe { topic, from: None });
}

fn submit(h: &Handle, id: u64, s: &SessionId, text: &str) {
    let (session, text) = (s.clone(), text.to_owned());
    send(h, id, Command::Submit { session, text });
}

#[tokio::test(flavor = "current_thread")]
async fn cancel_is_accepted_while_the_model_stream_is_open() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![Round::Hang], "cs");
            let s = new_session(&mut r).await;
            sub(&r.host, 2, &s);
            submit(&r.host, 3, &s, "go");
            while r.model.requests.borrow().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            send(&r.host, 4, Command::Cancel { session: s });
            wait_for(&mut r.client.events, |e| {
                matches!(
                    e,
                    Event::Reply {
                        id: 4,
                        result: Ok(_)
                    }
                )
            })
            .await;
            let ev = wait_for(&mut r.client.events, |e| entry_kind(e, "observation")).await;
            assert!(format!("{ev:?}").contains("cancelled"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancel_stops_a_long_bash_promptly() {
    LocalSet::new()
        .run_until(async {
            let round = calls(vec![call("b", "bash", json!({"command": "sleep 30"}))], 1);
            let mut r = rig(vec![round], "cb");
            let s = new_session(&mut r).await;
            sub(&r.host, 2, &s);
            submit(&r.host, 3, &s, "go");
            wait_for(&mut r.client.events, |e| entry_kind(e, "assistant")).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let t0 = Instant::now();
            send(&r.host, 4, Command::Cancel { session: s });
            wait_for(&mut r.client.events, |e| {
                matches!(
                    e,
                    Event::Reply {
                        id: 4,
                        result: Ok(_)
                    }
                )
            })
            .await;
            let ev = wait_for(&mut r.client.events, |e| entry_kind(e, "result")).await;
            assert!(format!("{ev:?}").contains("cancelled"), "{ev:?}");
            assert!(t0.elapsed() < Duration::from_secs(10));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_subscriber_that_never_reads_gets_lagged_and_others_keep_going() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![text("hello", 1)], "lag");
            let s = new_session(&mut r).await;
            let mut stuck = r.host.connect(1);
            sub(&stuck.handle, 10, &s);
            sub(&r.host, 2, &s);
            wait_for(&mut r.client.events, |e| {
                matches!(e, Event::Reply { id: 2, .. })
            })
            .await;
            submit(&r.host, 3, &s, "go");
            // The reading client sees every delta, in order, with consecutive Seq.
            let user = wait_for(&mut r.client.events, |e| entry_kind(e, "user")).await;
            let asst = wait_for(&mut r.client.events, |e| entry_kind(e, "assistant")).await;
            let seqs = [user, asst].map(|e| match e {
                Event::Delta { seq, .. } => seq.0,
                _ => u64::MAX,
            });
            assert_eq!(seqs[1], seqs[0] + 1);
            // The actor still answers while the other client is stuck.
            let (session, from) = (s.clone(), Seq(0));
            send(
                &r.host,
                4,
                Command::ReadEntries {
                    session,
                    from,
                    limit: 10,
                },
            );
            wait_for(&mut r.client.events, |e| {
                matches!(
                    e,
                    Event::Reply {
                        id: 4,
                        result: Ok(_)
                    }
                )
            })
            .await;
            // The stuck client is told once it reads, and gets no later deltas.
            let lagged = wait_for(&mut stuck.events, |e| matches!(e, Event::Lagged { .. })).await;
            assert_eq!(
                lagged,
                Event::Lagged {
                    topic: Topic::Session(s)
                }
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn stdio_round_trips_a_submit_to_the_final_answer() {
    LocalSet::new()
        .run_until(async {
            let r = rig(vec![text("all done", 1)], "io");
            let (mut to_host, host_in) = tokio::io::duplex(1 << 16);
            let (host_out, from_host) = tokio::io::duplex(1 << 16);
            let h = r.host.clone();
            tokio::task::spawn_local(async move { serve_jsonl(&h, host_in, host_out, 64).await });
            let mut lines = BufReader::new(from_host).lines();
            let put = |id: u64, cmd: Command| {
                let mut l = serde_json::to_vec(&Envelope { id, cmd }).unwrap();
                l.push(b'\n');
                l
            };
            let cmd = Command::NewSession {
                builder: "coding".into(),
                workspace: r.ws.clone(),
            };
            to_host.write_all(&put(1, cmd)).await.unwrap();
            let sid = loop {
                let l = lines.next_line().await.unwrap().unwrap();
                if let Event::Reply { id: 1, result } = serde_json::from_str(&l).unwrap() {
                    break SessionId(result.unwrap()["session"].as_str().unwrap().to_owned());
                }
            };
            to_host.write_all(b"not json\n").await.unwrap();
            let topic = Topic::Session(sid.clone());
            to_host
                .write_all(&put(2, Command::Subscribe { topic, from: None }))
                .await
                .unwrap();
            let (session, text) = (sid, "go".to_owned());
            to_host
                .write_all(&put(3, Command::Submit { session, text }))
                .await
                .unwrap();
            let (mut bad, mut answer) = (false, false);
            while !(answer && bad) {
                let l = lines.next_line().await.unwrap().unwrap();
                match serde_json::from_str::<Event>(&l).unwrap() {
                    Event::Reply {
                        id: 0,
                        result: Err(_),
                    } => bad = true,
                    Event::Delta {
                        change: Change::Entry(v),
                        ..
                    } => {
                        answer = v.pointer("/assistant/text") == Some(&json!("all done"));
                    }
                    _ => {}
                }
            }
        })
        .await;
}

/// W6 decision: partial text is an event for screens, the turn's end is an event, and neither
/// is a log entry.
#[tokio::test(flavor = "current_thread")]
async fn partial_text_and_the_end_of_the_turn_are_events_not_entries() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![text("hello", 1)], "pt");
            let s = new_session(&mut r).await;
            sub(&r.host, 2, &s);
            submit(&r.host, 3, &s, "go");
            let mut seen = Vec::new();
            loop {
                let ev = wait_for(&mut r.client.events, |e| {
                    matches!(
                        e,
                        Event::Partial { .. } | Event::Delta { .. } | Event::TurnDone { .. }
                    )
                })
                .await;
                let end = turn_done(&ev);
                seen.push(ev);
                if end {
                    break;
                }
            }
            let at = |f: &dyn Fn(&Event) -> bool| seen.iter().position(f).unwrap();
            let partial = at(&|e| matches!(e, Event::Partial { text, .. } if text == "hello"));
            let answer = at(&|e| entry_kind(e, "assistant"));
            assert!(partial < answer && answer < seen.len() - 1, "{seen:?}");
            let done = Event::TurnDone {
                session: s.clone(),
                outcome: TurnEnd::Done,
            };
            assert_eq!(seen.last(), Some(&done));
            let entries = ask(
                &mut r,
                4,
                Command::ReadEntries {
                    session: s,
                    from: Seq(0),
                    limit: 99,
                },
            )
            .await;
            assert!(!format!("{entries:?}").contains("partial"));
        })
        .await;
}

/// W6 decision: a live session is kept and reused; it is opened on first use only.
/// Failed before: every Submit built a cell and reopened the log.
#[tokio::test(flavor = "current_thread")]
async fn a_live_session_is_reused_by_the_next_submit() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![text("one", 1), text("two", 1)], "reuse");
            let s = new_session(&mut r).await;
            sub(&r.host, 2, &s);
            submit(&r.host, 3, &s, "a");
            wait_for(&mut r.client.events, turn_done).await;
            let opened = r.made.borrow().len();
            submit(&r.host, 4, &s, "b");
            wait_for(&mut r.client.events, turn_done).await;
            assert_eq!(r.made.borrow().len(), opened);
            assert_eq!(r.model.requests.borrow().len(), 2);
        })
        .await;
}

/// Review finding 5. Failed before: `ensure` awaited the store inside the actor loop.
#[tokio::test(flavor = "current_thread")]
async fn cancel_does_not_wait_for_a_store_read_in_flight() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![], "blk");
            r.block.set(true);
            sub(&r.host, 2, &SessionId("sx".into()));
            while r.reads.get() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            send(
                &r.host,
                3,
                Command::Cancel {
                    session: SessionId("sx".into()),
                },
            );
            let got = tokio::time::timeout(
                Duration::from_secs(2),
                wait_for(&mut r.client.events, |e| {
                    matches!(e, Event::Reply { id: 3, .. })
                }),
            )
            .await;
            assert!(got.is_ok(), "Cancel waited for the store");
        })
        .await;
}

/// Review finding 6. Failed before: slots (and their entry JSON) were never dropped.
#[tokio::test(flavor = "current_thread")]
async fn an_idle_session_nobody_watches_is_dropped_and_a_watched_one_is_kept() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![], "idle");
            let s = new_session(&mut r).await;
            sub(&r.host, 2, &s);
            wait_for(&mut r.client.events, |e| {
                matches!(e, Event::Snapshot { .. })
            })
            .await;
            let read = |session: &SessionId| Command::ReadEntries {
                session: session.clone(),
                from: Seq(0),
                limit: 9,
            };
            let loaded = r.reads.get();
            ask(&mut r, 3, read(&s)).await.unwrap();
            assert_eq!(
                r.reads.get(),
                loaded,
                "a watched session is served from memory"
            );
            let topic = Topic::Session(s.clone());
            ask(&mut r, 4, Command::Unsubscribe { topic })
                .await
                .unwrap();
            ask(&mut r, 5, read(&s)).await.unwrap();
            assert_eq!(r.reads.get(), loaded + 1, "dropped, then loaded again");
            ask(&mut r, 6, read(&s)).await.unwrap();
            assert_eq!(r.reads.get(), loaded + 2, "and dropped again");
        })
        .await;
}

/// Review finding 6. Failed before: one waiting task per reply, without a bound.
#[tokio::test(flavor = "current_thread")]
async fn a_client_that_never_reads_is_told_lagged_and_cut_after_a_small_bound() {
    LocalSet::new()
        .run_until(async {
            let r = rig(vec![], "cut");
            let mut stuck = r.host.connect(1);
            for id in 100..150 {
                let session = SessionId("x".into());
                send(&stuck.handle, id, Command::Cancel { session });
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let mut got = Vec::new();
            while let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_secs(5), stuck.events.recv()).await
            {
                got.push(ev);
            }
            assert!(got.len() <= 1 + PENDING_MAX + 1, "{} events", got.len());
            assert!(
                matches!(got.last(), Some(Event::Lagged { .. })),
                "{:?}",
                got.last()
            );
        })
        .await;
}

/// Review finding 8. Failed before: the workspace was cut at the first `;` of the `<env>` text.
#[tokio::test(flavor = "current_thread")]
async fn a_workspace_path_with_a_semicolon_survives_a_reopen() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig_in(vec![text("ok", 1)], "semi", "ws;x");
            let s = new_session(&mut r).await;
            sub(&r.host, 2, &s);
            submit(&r.host, 3, &s, "go");
            wait_for(&mut r.client.events, turn_done).await;
            let want = PathBuf::from(&r.ws);
            let made = r.made.borrow();
            assert!(
                made.len() >= 2 && made.iter().all(|p| *p == want),
                "{made:?}"
            );
        })
        .await;
}

/// Review finding 9. Failed before: stdin EOF ended the connection before the turn finished.
#[tokio::test(flavor = "current_thread")]
async fn stdio_keeps_writing_after_eof_until_the_turn_is_done() {
    LocalSet::new()
        .run_until(async {
            let slow = calls(vec![call("b", "bash", json!({"command": "sleep 0.3"}))], 1);
            let r = rig(vec![slow, text("finished", 1)], "eof");
            let (mut to_host, host_in) = tokio::io::duplex(1 << 16);
            let (host_out, from_host) = tokio::io::duplex(1 << 16);
            let h = r.host.clone();
            tokio::task::spawn_local(async move { serve_jsonl(&h, host_in, host_out, 64).await });
            let mut lines = BufReader::new(from_host).lines();
            let put = |id: u64, cmd: Command| {
                let mut l = serde_json::to_vec(&Envelope { id, cmd }).unwrap();
                l.push(b'\n');
                l
            };
            let cmd = Command::NewSession {
                builder: "coding".into(),
                workspace: r.ws.clone(),
            };
            to_host.write_all(&put(1, cmd)).await.unwrap();
            let sid = loop {
                let l = lines.next_line().await.unwrap().unwrap();
                if let Event::Reply { id: 1, result } = serde_json::from_str(&l).unwrap() {
                    break SessionId(result.unwrap()["session"].as_str().unwrap().to_owned());
                }
            };
            let topic = Topic::Session(sid.clone());
            to_host
                .write_all(&put(2, Command::Subscribe { topic, from: None }))
                .await
                .unwrap();
            let cmd = Command::Submit {
                session: sid,
                text: "go".into(),
            };
            to_host.write_all(&put(3, cmd)).await.unwrap();
            drop(to_host);
            let mut ended = false;
            let read_all = async {
                while let Some(l) = lines.next_line().await.unwrap() {
                    ended |= matches!(serde_json::from_str(&l), Ok(Event::TurnDone { .. }));
                }
            };
            tokio::time::timeout(Duration::from_secs(20), read_all)
                .await
                .unwrap();
            assert!(ended, "the output stopped before the turn ended");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn use_tool_is_a_human_command_that_refuses_unknown_tools() {
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![], "w16-use");
            let s = new_session(&mut r).await;
            let cmd = Command::UseTool {
                session: s.clone(),
                tool: "nope".into(),
            };
            let e = ask(&mut r, 7, cmd).await.unwrap_err();
            assert!(e.contains("unknown tool `nope`"), "{e}");
            // The session is usable afterwards.
            let ok = ask(
                &mut r,
                8,
                Command::ReadEntries {
                    session: s,
                    from: Seq(0),
                    limit: 10,
                },
            )
            .await;
            assert!(ok.is_ok());
        })
        .await;
}

#[test]
fn a_server_is_approved_by_the_latest_human_answer_for_its_hash() {
    use log10_kernel::entry::Admin;
    use log10_proto::{Answer, RequestId, Scope};
    let e = mcp_effect("gh", "abc");
    let answer = |choice, scope| {
        LogEntry::Admin(Admin::Answer {
            answer: Answer {
                request: RequestId("q1".into()),
                choice,
                scope,
            },
            key: e.key(),
        })
    };
    let (allow, deny) = (Choice::Allow, Choice::Deny);
    assert!(!approved(&[], &e));
    // A Once answer was spent on the start it was given for.
    assert!(!approved(&[answer(allow, Scope::Once)], &e));
    assert!(approved(&[answer(allow, Scope::Always)], &e));
    assert!(approved(&[answer(allow, Scope::Run)], &e));
    assert!(!approved(
        &[answer(allow, Scope::Always), answer(deny, Scope::Once)],
        &e
    ));
    // Another config (another hash) is another effect.
    assert!(!approved(
        &[answer(allow, Scope::Always)],
        &mcp_effect("gh", "def")
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn new_commands_reply_not_available_until_their_unit_lands() {
    use log10_proto::{Exposure, Secret};
    LocalSet::new()
        .run_until(async {
            let mut r = rig(vec![], "stubs");
            let s = SessionId("s".into());
            let cmds = vec![
                Command::ListSessions,
                Command::GetConfig,
                Command::SetProvider {
                    provider: "anthropic".into(),
                    base_url: None,
                    model: "m".into(),
                    effort: None,
                    key: None,
                },
                Command::SetKey {
                    id: "main".into(),
                    key: Secret("sk-SECRET".into()),
                },
                Command::Fork {
                    session: s.clone(),
                    at: None,
                },
                Command::ListTools { session: None },
                Command::SetToolExposure {
                    pattern: "*".into(),
                    exposure: Exposure::Hidden,
                },
                Command::AddMcp {
                    config: json!({"name": "m", "env": {"K": "sk-SECRET"}}),
                },
                Command::RemoveMcp { name: "m".into() },
            ];
            for (i, cmd) in cmds.into_iter().enumerate() {
                let e = ask(&mut r, i as u64 + 1, cmd).await.unwrap_err();
                assert!(e.starts_with("not available"), "{e}");
                assert!(!e.contains("sk-SECRET"), "{e}");
            }
            // A conductor-only command on a host without one names no command text.
            let e = ask(
                &mut r,
                99,
                Command::AddStanding {
                    text: "sk-SECRET".into(),
                },
            )
            .await
            .unwrap_err();
            assert!(
                e.starts_with("not available") && !e.contains("sk-SECRET"),
                "{e}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_malformed_envelope_reply_never_quotes_the_input() {
    LocalSet::new()
        .run_until(async {
            let r = rig(vec![], "badenv");
            let (mut to_host, host_in) = tokio::io::duplex(1 << 16);
            let (host_out, from_host) = tokio::io::duplex(1 << 16);
            let h = r.host.clone();
            tokio::task::spawn_local(async move { serve_jsonl(&h, host_in, host_out, 64).await });
            let mut lines = BufReader::new(from_host).lines();
            // Unknown variant, wrong type and truncated JSON: serde would quote some of these.
            let bad = [
                r#"{"id":1,"cmd":{"set_mode":{"session":"s","mode":"sk-SECRET"}}}"#,
                r#"{"id":1,"cmd":{"sk-SECRET":{}}}"#,
                r#"{"id":1,"cmd":{"set_key":{"id":"main","key":7,"x":"sk-SECRET"}}"#,
            ];
            for l in bad {
                to_host
                    .write_all(format!("{l}\n").as_bytes())
                    .await
                    .unwrap();
                let line = lines.next_line().await.unwrap().unwrap();
                assert!(!line.contains("sk-SECRET"), "{line}");
                let Event::Reply {
                    id: 0,
                    result: Err(m),
                } = serde_json::from_str(&line).unwrap()
                else {
                    panic!("{line}")
                };
                assert!(m.starts_with("bad envelope"), "{m}");
            }
        })
        .await;
}
