//! `exec`: one headless turn over the in-process transport, and `--dump-request`.

use crate::args::Exec;
use log10_host::actor::{HostCfg, Tooling, start_tools};
use log10_host::conductor::{Config as ConductorCfg, HOST_LOG, Tiers};
use log10_host::local_cell::LocalCell;
use log10_host::model::{Format, Model, Provider, Settings, encode};
use log10_host::prompt::Builder;
use log10_host::session::{Params, env_text};
use log10_host::store::FsStore;
use log10_host::tools::{Toolbox, consent};
use log10_kernel::catalog::Rule;
use log10_kernel::entry::Entry;
use log10_kernel::mandate::{Budget, Mandate, View, Workspace};
use log10_kernel::policy::Policy;
use log10_kernel::project::project;
use log10_proto::Mode;
use log10_proto::{Change, Command, Envelope, Event, SessionId, Topic, TurnEnd};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// `<env>` facts: LocalCell has no OS sandbox yet and no egress policy.
pub const NET: &str = "open";
/// `<env>` sandbox without `--no-sandbox`: the model has `read` only.
pub const SANDBOX_OFF: &str =
    "none; exec disabled (pass --no-sandbox to allow unconfined execution)";
/// `<env>` sandbox with `--no-sandbox` where a human confirms each write and command.
pub const SANDBOX_ASK: &str =
    "none; unconfined (--no-sandbox): each write and command is confirmed";
/// `<env>` sandbox of `exec --no-sandbox`: the flag was the consent.
pub const SANDBOX_FLAG: &str =
    "none; unconfined (--no-sandbox): writes and commands run as the user";

/// One line on stderr at start when a human chose `--no-sandbox`.
pub const WARNING: &str = "log10: unconfined: tools run as your user without an OS sandbox";

/// The coding Builder. Without `unconfined` it keeps only `read`: with no cell to confine them,
/// tools that write or run code are not offered at all (design 3.2).
pub fn builder(unconfined: bool) -> Builder {
    let mut b = Builder::coding(None);
    if !unconfined {
        b.tools
            .retain(|t| t.get("name").and_then(Value::as_str) == Some("read"));
    }
    b
}

/// `--tools` rules go after the config's: later rules win.
pub fn with_tools(mut b: Builder, rules: &[Rule]) -> Builder {
    b.tooling.user.extend_from_slice(rules);
    b
}

/// The conductor of a front that has a human to answer cards (the TUI, `host --stdio`). It runs
/// no plan of its own here; it holds the attention queue every `--no-sandbox` exec waits on.
pub fn approver(home: &Path, params: &Params) -> ConductorCfg {
    let view = View {
        workspace: Workspace::Rw,
        net: Default::default(),
        connectors: Default::default(),
    };
    let policy = Policy {
        mode: Mode::Auto,
        rules: Vec::new(),
    };
    let budget = Budget {
        tokens: 0,
        agents: 0,
        concurrency: 0,
    };
    ConductorCfg {
        dir: home.to_path_buf(),
        mandate: Mandate {
            view,
            policy,
            budget,
        },
        task_tokens: 0,
        tiers: Tiers {
            lead: params.clone(),
            work: params.clone(),
            scout: params.clone(),
        },
        builders: vec![builder(true)],
    }
}

/// Host tools of a front: none, and the gate (`None` here means the conductor's, if any).
pub fn tooling(gate: Option<log10_host::tools::Gate>) -> Tooling {
    Tooling {
        toolbox: Toolbox {
            gate,
            ..Toolbox::default()
        },
        mcp: Vec::new(),
        dir: std::env::temp_dir().join("log10-mcp"),
        limit: Duration::from_secs(30),
    }
}

pub fn params(model: &str, window: u64) -> Params {
    let settings = Settings {
        model: model.into(),
        // Unset leaves the provider's default reasoning effort.
        effort: std::env::var("LOG10_EFFORT").ok().filter(|v| !v.is_empty()),
        max_output: None,
    };
    Params {
        settings,
        window,
        tier_boundary: None,
    }
}

/// The exact body the first model call of `exec` would send (same projection, same encoder,
/// no key, no network).
pub fn dump(o: &Exec, format: Format, base_url: &str, model: &str, workspace: &Path) -> String {
    let sandbox = if o.no_sandbox {
        SANDBOX_FLAG
    } else {
        SANDBOX_OFF
    };
    let env = env_text(workspace, NET, sandbox);
    let entries = [
        Entry::User { text: env },
        Entry::User {
            text: o.prompt.clone(),
        },
    ];
    let req = project(
        &entries,
        &with_tools(builder(o.no_sandbox), &o.extra.tools).cfg(),
    );
    let settings = params(model, 0).settings;
    let provider = Provider::new(format, base_url, "", model);
    String::from_utf8_lossy(&encode(&req, &settings, &provider, &|_| None)).into_owned()
}

/// Drops terminal control characters (ESC, C1, ...) except newline and tab.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// The final answer was not (fully) streamed, e.g. `Partial` events were dropped under load.
fn unseen(streamed: &str, last: &str) -> bool {
    !last.trim().is_empty() && !streamed.contains(last.trim())
}

fn send(h: &log10_host::actor::Handle, id: u64, cmd: Command) {
    h.send(Envelope { id, cmd });
}

pub struct Job<'a, M> {
    pub o: &'a Exec,
    pub store: Rc<FsStore>,
    pub model: Rc<M>,
    pub params: Params,
    pub workspace: &'a Path,
    /// stdout is a terminal: strip control sequences from model text.
    pub tty: bool,
}

/// Runs the turn and returns the exit code: 0 done, 1 failed, 130 cancelled. `interrupts` is
/// one message per Ctrl-C: the first cancels the turn, the second quits at once.
pub async fn run<M: Model + 'static>(
    job: Job<'_, M>,
    out: &mut impl Write,
    mut interrupts: UnboundedReceiver<()>,
) -> i32 {
    let Job {
        o,
        store,
        model,
        params,
        workspace,
        tty,
    } = job;
    let make_cell = Box::new(|p: &Path| LocalCell::new(p));
    let sandbox = if o.no_sandbox {
        SANDBOX_FLAG
    } else {
        SANDBOX_OFF
    };
    // `--no-sandbox` on exec is the human's answer for the run: each exec is granted, and the
    // answer logged, by `consent`. Without it nothing can ask, so nothing escalates.
    let gate = o
        .no_sandbox
        .then(|| consent(store.clone(), SessionId(HOST_LOG.into())));
    let tools = tooling(gate);
    let cfg = HostCfg {
        store,
        model,
        make_cell,
        builder: with_tools(builder(o.no_sandbox), &o.extra.tools),
        params,
        net: NET.into(),
        sandbox: sandbox.into(),
        // exec serves no config commands and has no conductor.
        home: None,
        mode: o.extra.resolve(o.no_sandbox, true),
    };
    let mut client = start_tools(cfg, None, tools).connect(256);
    let h = client.handle.clone();
    let workspace = workspace.display().to_string();
    send(
        &h,
        1,
        Command::NewSession {
            builder: "coding".into(),
            workspace,
        },
    );
    let (mut session, mut asked, mut wrote) = (None::<SessionId>, false, false);
    let (mut streamed, mut last_text) = (String::new(), String::new());
    loop {
        tokio::select! {
            ev = client.events.recv() => {
                let Some(ev) = ev else { return 1 };
                if o.json && let Ok(line) = serde_json::to_string(&ev) {
                    writeln!(out, "{line}").ok();
                }
                match ev {
                    Event::Reply { id: 1, result } => match result {
                        Ok(v) => {
                            let s = SessionId(v.get("session").and_then(|s| s.as_str()).unwrap_or_default().into());
                            send(&h, 2, Command::Subscribe { topic: Topic::Session(s.clone()), from: None });
                            send(&h, 3, Command::Submit { session: s.clone(), text: o.prompt.clone() });
                            session = Some(s);
                        }
                        Err(m) => return fail(out, &m),
                    },
                    Event::Reply { result: Err(m), .. } => return fail(out, &m),
                    Event::Partial { text, .. } if !o.json => {
                        let t = if tty { clean(&text) } else { text };
                        wrote |= !t.is_empty();
                        streamed.push_str(&t);
                        write!(out, "{t}").ok();
                        out.flush().ok();
                    }
                    // Partials may be dropped under load; the logged entry is the truth.
                    Event::Delta { change: Change::Entry(e), .. } => {
                        if let Some(a) = e.get("assistant") {
                            let t = a.get("text").and_then(|t| t.as_str()).unwrap_or_default();
                            last_text = if tty { clean(t) } else { t.to_owned() };
                        }
                    }
                    Event::TurnDone { outcome, .. } => {
                        if !o.json && unseen(&streamed, &last_text) {
                            if wrote {
                                writeln!(out).ok();
                            }
                            write!(out, "{last_text}").ok();
                            wrote = true;
                        }
                        if wrote && !o.json {
                            writeln!(out).ok();
                        }
                        return match outcome {
                            TurnEnd::Done => finish(out, o, "done", 0),
                            TurnEnd::Cancelled => finish(out, o, "cancelled", 130),
                            TurnEnd::Failed { message } => fail(out, &message),
                        };
                    }
                    _ => {}
                }
            }
            Some(()) = interrupts.recv() => {
                let Some(s) = session.clone().filter(|_| !asked) else { return 130 };
                asked = true;
                send(&h, 4, Command::Cancel { session: s });
            }
        }
    }
}

fn finish(out: &mut impl Write, o: &Exec, word: &str, code: i32) -> i32 {
    if !o.json {
        writeln!(out, "[{word}]").ok();
    }
    code
}

fn fail(out: &mut impl Write, message: &str) -> i32 {
    writeln!(out, "[failed: {}]", clean(message)).ok();
    1
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]
mod tests {
    use super::*;
    use log10_host::error::{Error, ModelError};
    use log10_host::model::{Event as ME, Item, Resolve, Stop};
    use log10_kernel::project::Request;
    use tokio::sync::mpsc::{channel, unbounded_channel};

    struct Fake(Result<(), ModelError>);

    impl Model for Fake {
        async fn send(
            &self,
            _: &Request,
            _: &Settings,
            _: Resolve<'_>,
        ) -> Result<tokio::sync::mpsc::Receiver<Item>, Error> {
            self.0.clone().map_err(Error::Model)?;
            let (tx, rx) = channel(4);
            tx.send(Ok(ME::Text("hi \u{1b}[31mthere".into())))
                .await
                .ok();
            tx.send(Ok(ME::Stop(Stop::EndTurn))).await.ok();
            Ok(rx)
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let exe = std::env::current_exe().unwrap();
        let d = exe
            .parent()
            .unwrap()
            .join(format!("next-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Returns (exit code, stdout, journal entries as JSON).
    fn go(name: &str, m: Fake, json: bool, tty: bool) -> (i32, String, String) {
        let dir = scratch(name);
        let (home, ws) = (dir.join("home"), dir.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        let store = Rc::new(FsStore::open(&home).unwrap());
        let o = Exec {
            prompt: "run the tests".into(),
            json,
            ..Exec::default()
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_keep, rx) = unbounded_channel();
        let mut out = Vec::new();
        let st = store.clone();
        let code = tokio::task::LocalSet::new().block_on(&rt, async {
            let job = Job {
                o: &o,
                store: st,
                model: Rc::new(m),
                params: params("m", 0),
                workspace: &ws,
                tty,
            };
            run(job, &mut out, rx).await
        });
        let journal = rt.block_on(async {
            let ids = log10_host::store::Store::sessions(&*store).await.unwrap();
            let es = log10_host::store::Store::read(&*store, &ids[0], log10_proto::Seq(0))
                .await
                .unwrap();
            serde_json::to_string(&es).unwrap()
        });
        (code, String::from_utf8(out).unwrap(), journal)
    }

    /// Asks for one `bash` that writes `made.txt`, then answers "ok".
    #[derive(Default)]
    struct Bash(std::cell::Cell<u32>);

    impl Model for Bash {
        async fn send(
            &self,
            _: &Request,
            _: &Settings,
            _: Resolve<'_>,
        ) -> Result<tokio::sync::mpsc::Receiver<Item>, Error> {
            let n = self.0.get();
            self.0.set(n + 1);
            let (tx, rx) = channel(4);
            if n == 0 {
                let call = log10_kernel::entry::Call {
                    id: "b".into(),
                    name: "bash".into(),
                    input: serde_json::json!({"command": "echo hi > made.txt"}),
                };
                tx.send(Ok(ME::Call(call))).await.ok();
                tx.send(Ok(ME::Stop(Stop::ToolUse))).await.ok();
            } else {
                tx.send(Ok(ME::Text("ok".into()))).await.ok();
                tx.send(Ok(ME::Stop(Stop::EndTurn))).await.ok();
            }
            Ok(rx)
        }
    }

    /// `exec` of the `Bash` model; returns (code, journal JSON, host log JSON, made.txt exists).
    fn bash_exec(name: &str, no_sandbox: bool) -> (i32, String, String, bool) {
        let dir = scratch(name);
        let (home, ws) = (dir.join("home"), dir.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        let store = Rc::new(FsStore::open(&home).unwrap());
        let o = Exec {
            prompt: "make it".into(),
            no_sandbox,
            ..Exec::default()
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_keep, rx) = unbounded_channel();
        let mut out = Vec::new();
        let st = store.clone();
        let code = tokio::task::LocalSet::new().block_on(&rt, async {
            let job = Job {
                o: &o,
                store: st,
                model: Rc::new(Bash::default()),
                params: params("m", 0),
                workspace: &ws,
                tty: false,
            };
            run(job, &mut out, rx).await
        });
        let read = |id: &SessionId| {
            rt.block_on(async {
                let es = log10_host::store::Store::read(&*store, id, log10_proto::Seq(0))
                    .await
                    .unwrap();
                serde_json::to_string(&es).unwrap()
            })
        };
        let ids = rt
            .block_on(log10_host::store::Store::sessions(&*store))
            .unwrap();
        let session = ids.iter().find(|i| i.0 != HOST_LOG).unwrap();
        let journal = read(session);
        let host = read(&SessionId(HOST_LOG.into()));
        (code, journal, host, ws.join("made.txt").exists())
    }

    #[test]
    fn without_no_sandbox_the_model_can_only_read() {
        let names = |b: &Builder| -> Vec<String> {
            b.tools
                .iter()
                .filter_map(|t| t["name"].as_str().map(String::from))
                .collect()
        };
        assert_eq!(names(&builder(false)), ["read"]);
        assert_eq!(names(&builder(true)), ["read", "edit", "write", "bash"]);
        let (code, journal, host, made) = bash_exec("refuse", false);
        assert_eq!(code, 0, "{journal}");
        assert!(!made, "bash ran without --no-sandbox");
        // Refused as a tool it was never shown (the body is a blob: "unknown tool `bash`").
        assert!(
            journal.contains(r#""call":"b","status":"error""#),
            "{journal}"
        );
        assert!(
            journal.contains("exec disabled (pass --no-sandbox"),
            "{journal}"
        );
        assert_eq!(host, "[]");
    }

    #[test]
    fn exec_no_sandbox_is_the_consent_and_is_logged() {
        let (code, journal, host, made) = bash_exec("consent", true);
        assert_eq!(code, 0, "{journal}");
        assert!(made, "{journal}");
        assert!(journal.contains("unconfined (--no-sandbox)"), "{journal}");
        assert!(host.contains(log10_host::tools::FLAG_ANSWER), "{host}");
        assert!(host.contains(r#""scope":"once""#), "{host}");
    }

    /// The TUI and `host --stdio` path: each write and command waits for a card, Once only.
    #[test]
    fn an_approver_front_asks_before_every_exec() {
        use log10_proto::{Answer, Choice, Scope};
        let dir = scratch("ask");
        let (home, ws) = (dir.join("home"), dir.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&rt, async {
            let p = params("m", 0);
            let cfg = HostCfg {
                store: Rc::new(FsStore::open(&home).unwrap()),
                model: Rc::new(Bash::default()),
                make_cell: Box::new(|p: &Path| LocalCell::new(p)),
                builder: builder(true),
                params: p.clone(),
                net: NET.into(),
                sandbox: SANDBOX_ASK.into(),
                home: None,
                mode: Mode::Auto,
            };
            let host = start_tools(cfg, Some(approver(&home, &p)), tooling(None));
            let mut c = host.connect(256);
            let topic = Topic::Attention;
            send(&c.handle, 1, Command::Subscribe { topic, from: None });
            let workspace = ws.display().to_string();
            let builder = "coding".into();
            send(&c.handle, 2, Command::NewSession { builder, workspace });
            let mut card = None;
            while let Some(ev) = c.events.recv().await {
                match ev {
                    Event::Reply { id: 2, result } => {
                        let v = result.unwrap();
                        let session = SessionId(v["session"].as_str().unwrap().into());
                        let text = "make it".into();
                        send(&c.handle, 3, Command::Submit { session, text });
                    }
                    Event::Delta {
                        change: Change::Attention(item),
                        ..
                    } => {
                        assert!(!ws.join("made.txt").exists(), "ran before the answer");
                        assert_eq!(item.scopes, [Scope::Once]);
                        assert!(item.summary.contains("echo hi"), "{}", item.summary);
                        card = Some(item.request.clone());
                        let a = Answer {
                            request: item.request,
                            choice: Choice::Allow,
                            scope: Scope::Once,
                        };
                        send(&c.handle, 4, Command::Answer(a));
                    }
                    Event::TurnDone { .. } => break,
                    _ => {}
                }
            }
            assert!(card.is_some(), "no card was shown");
            assert!(ws.join("made.txt").exists());
        });
    }

    #[test]
    fn exec_done_exits_0_and_the_prompt_is_a_user_entry() {
        let (code, out, journal) = go("done", Fake(Ok(())), false, false);
        assert_eq!(code, 0, "{out}");
        assert!(out.ends_with("[done]\n") && out.contains("hi "), "{out}");
        let want = r#"{"user":{"text":"run the tests"}}"#;
        assert!(journal.contains(want), "{journal}");
        assert!(!journal.contains(r#""observation":{"source":"external","text":"run the tests""#));
    }

    #[test]
    fn final_text_is_printed_when_partials_were_dropped() {
        assert!(unseen("", "answer\n"));
        assert!(unseen("ans", "answer"));
        assert!(!unseen("answer", "answer\n"));
        assert!(!unseen("", "  "));
    }

    #[test]
    fn streamed_text_is_not_printed_twice() {
        let (_, out, _) = go("once", Fake(Ok(())), false, false);
        assert_eq!(out.matches("hi ").count(), 1, "{out}");
    }

    #[test]
    fn json_mode_prints_proto_events_with_turn_done() {
        let (code, out, _) = go("json", Fake(Ok(())), true, false);
        assert_eq!(code, 0);
        let events: Vec<Event> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let done = events.iter().any(|e| {
            matches!(
                e,
                Event::TurnDone {
                    outcome: TurnEnd::Done,
                    ..
                }
            )
        });
        assert!(done, "{out}");
    }

    #[test]
    fn tty_output_loses_control_sequences() {
        let (_, out, _) = go("tty", Fake(Ok(())), false, true);
        assert!(
            !out.contains('\u{1b}') && out.contains("[31mthere"),
            "{out:?}"
        );
        let (_, raw, _) = go("notty", Fake(Ok(())), false, false);
        assert!(raw.contains('\u{1b}'));
    }

    #[test]
    fn model_failure_exits_1() {
        let (code, out, _) = go(
            "fail",
            Fake(Err(ModelError::Fatal("nope".into()))),
            false,
            false,
        );
        assert_eq!(code, 1);
        assert!(out.contains("[failed:"), "{out}");
    }

    #[test]
    fn dump_has_env_and_prompt_and_is_json() {
        let o = Exec {
            prompt: "run the tests".into(),
            ..Exec::default()
        };
        let ws = scratch("dump");
        let body = dump(&o, Format::Chat, "http://127.0.0.1:1", "m", &ws);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(
            body.contains("<env>") && body.contains("run the tests"),
            "{body}"
        );
        assert_eq!(v["model"], "m");
    }
}
