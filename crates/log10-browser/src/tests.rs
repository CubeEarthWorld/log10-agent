#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::print_stdout,
    reason = "tests"
)]

use super::*;
use log10_host::cell::NoCell;
use log10_kernel::decide::Rules;
use log10_proto::{Budget, Mandate, Mode, View, Workspace};
use std::cell::Cell as Counter;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(crate) fn mandate(mode: Mode) -> Mandate {
    Mandate {
        view: View {
            workspace: Workspace::Rw,
            hidden: Default::default(),
            readonly: Default::default(),
            labelled: Default::default(),
        },
        mode,
        rules: vec![],
        budget: Budget {
            tokens: u64::MAX,
            deadline_ms: None,
            agents: u32::MAX,
            concurrency: u32::MAX,
            writers: u32::MAX,
            questions: u32::MAX,
        },
    }
}

/// A grant as the Host's gate would give it when it allows.
pub(crate) fn grant(tool: &str, touch: &Touch, args: &Value) -> Grant {
    let s = Subject::new(tool, touch, &Json(args.to_string()), &[], "");
    log10_kernel::grant::authorize(
        &s,
        &Rules::default(),
        &Labels::default(),
        &mandate(Mode::Full),
    )
    .ok()
    .unwrap()
}

/// Allows the targets it lists, refuses the rest, and records every ask.
#[derive(Default)]
pub(crate) struct FakeGate {
    pub allow: Vec<String>,
    pub asks: RefCell<Vec<String>>,
}

impl Gate for FakeGate {
    fn ask<'a>(
        &'a self,
        _: &'a SessionId,
        tool: &'a str,
        touch: &'a Touch,
        args: &'a Value,
    ) -> LocalBoxFuture<'a, Result<Grant, String>> {
        Box::pin(async move {
            let t = format!("{:?} {}", touch.class, touch.target.0);
            self.asks.borrow_mut().push(t);
            if self
                .allow
                .iter()
                .any(|a| touch.target.0.starts_with(a.as_str()))
            {
                Ok(grant(tool, touch, args))
            } else {
                Err("refused by the person".into())
            }
        })
    }
}

type Script = RefCell<Option<Box<dyn FnOnce(Pipes)>>>;

/// An engine played by a task: answers each request with the next scripted step.
struct Scripted {
    starts: Counter<u32>,
    script: Script,
}

impl Launch for Scripted {
    fn start(&self, _: &SessionId) -> std::io::Result<Pipes> {
        self.starts.set(self.starts.get() + 1);
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        if let Some(f) = self.script.borrow_mut().take() {
            f(Pipes {
                read: Box::new(br),
                write: Box::new(bw),
                guard: Box::new(()),
            });
        }
        Ok(Pipes {
            read: Box::new(ar),
            write: Box::new(aw),
            guard: Box::new(()),
        })
    }
}

async fn run(b: &Browser, args: Value, grants: Vec<Grant>) -> Output {
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let id = SessionId("s1".into());
    b.tool
        .run(
            args,
            grants,
            Cx {
                session: &id,
                cell: &NoCell,
                cancel,
                rules: &Default::default(),
                mandate: &[],
                labels: log10_proto::Labels::default(),
                role: "",
            },
        )
        .await
}

#[test]
fn open_touches_the_origin_and_only_http_has_one() {
    let b = extension(Rc::new(Scripted {
        starts: Counter::new(0),
        script: RefCell::new(None),
    }));
    let t = &b.tool;
    assert_eq!(
        t.touches(&json!({"do": "open", "url": "https://Docs.Example.org:8443/a?b=1#c"})),
        [web("https://docs.example.org:8443", Class::Read)]
    );
    for bad in [
        "file:///C:/Users",
        "edge://settings",
        "devtools://devtools/x",
        "about:blank",
        "javascript:alert(1)",
    ] {
        assert!(
            t.touches(&json!({"do": "open", "url": bad})).is_empty(),
            "{bad}"
        );
    }
    // Reading, scrolling, a screenshot and the tab list touch nothing outside.
    for d in ["read", "scroll", "shot", "tabs", "back", "click"] {
        assert!(t.touches(&json!({"do": d})).is_empty(), "{d}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn file_and_internal_pages_are_refused_before_any_engine_starts() {
    let launch = Rc::new(Scripted {
        starts: Counter::new(0),
        script: RefCell::new(None),
    });
    let b = extension(Rc::clone(&launch) as Rc<dyn Launch>);
    for bad in [
        "file:///C:/Windows/win.ini",
        "edge://settings",
        "chrome://version",
    ] {
        let o = run(&b, json!({"do": "open", "url": bad}), vec![]).await;
        assert_eq!(o.status, log10_proto::Outcome::Error, "{bad}");
        assert!(o.model.contains("only http and https"), "{}", o.model);
    }
    // Opening without the gate's grant does not start an engine either.
    let o = run(
        &b,
        json!({"do": "open", "url": "https://a.example/"}),
        vec![],
    )
    .await;
    assert!(o.model.contains("no grant"), "{}", o.model);
    assert_eq!(launch.starts.get(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn the_pages_own_navigation_and_input_go_through_the_gate() {
    // The engine: ready; `open` asks to follow a redirect to b.example and reports the answer;
    // `click` reports a.example as the page's origin.
    let script = |p: Pipes| {
        tokio::task::spawn_local(async move {
            let mut lines = BufReader::new(p.read).lines();
            let mut w = p.write;
            let mut say = async |v: Value| w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
            say(json!({"ready": true})).await;
            let req: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(req["do"], "open");
            let id = req["id"].clone();
            say(json!({"ask": 1, "id": id, "target": "web:https://b.example", "class": "read", "why": "navigation", "url": "https://b.example/x"})).await;
            let a: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            // An engine naming something other than a web origin is refused.
            say(json!({"ask": 2, "id": id, "target": "config:settings", "class": "commit"})).await;
            let a2: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(a2["allow"], false);
            say(json!({"id": id, "ok": true, "text": format!("redirect allowed: {}", a["allow"]), "origin": "https://a.example"})).await;
            let req: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(req["do"], "click");
            say(json!({"id": req["id"], "ok": true, "text": "clicked", "origin": "https://a.example", "image": null})).await;
        });
    };
    let launch = Rc::new(Scripted {
        starts: Counter::new(0),
        script: RefCell::new(Some(Box::new(script))),
    });
    let b = extension(Rc::clone(&launch) as Rc<dyn Launch>);
    let gate = Rc::new(FakeGate {
        allow: vec!["web:https://a.example".into()],
        ..FakeGate::default()
    });
    b.bind(Rc::clone(&gate) as Rc<dyn Gate>);
    tokio::task::LocalSet::new()
        .run_until(async {
            let args = json!({"do": "open", "url": "https://a.example/"});
            let g = grant(TOOL, &web("https://a.example", Class::Read), &args);
            let o = run(&b, args, vec![g]).await;
            assert_eq!(o.model, "redirect allowed: false");
            assert!(Labels::of(&[EXTERNAL]).is_subset(&o.labels));
            let o = run(&b, json!({"do": "click", "ref": 3}), vec![]).await;
            assert_eq!(
                (o.status, o.model.as_str()),
                (log10_proto::Outcome::Ok, "clicked")
            );
        })
        .await;
    assert_eq!(
        *gate.asks.borrow(),
        ["Read web:https://b.example", "Read web:https://a.example"]
    );
    assert_eq!(launch.starts.get(), 1);
}

/// A launch that only reports which browsers are installed.
struct Installed(Vec<String>);

impl Launch for Installed {
    fn start(&self, _: &SessionId) -> std::io::Result<Pipes> {
        Err(std::io::Error::other("not started in this test"))
    }
    fn browsers(&self) -> Vec<String> {
        self.0.clone()
    }
}

#[test]
fn the_browser_setting_offers_only_installed_browsers() {
    let unit = |have: &[&str]| {
        let b = extension(Rc::new(Installed(
            have.iter().map(|s| (*s).to_owned()).collect(),
        )));
        let mut u = b.units();
        assert_eq!(u.len(), 1);
        u.remove(0)
    };
    let m = unit(&["Edge", "Firefox"]);
    assert_eq!(m.id, TOOL);
    assert_ne!(m.name, TOOL, "the manifest was read, not the bare id");
    assert_eq!(m.settings.len(), 1);
    assert_eq!(m.settings[0].key, SETTING);
    assert_eq!(m.settings[0].choices, ["Edge"]);
    assert!(unit(&[]).settings.is_empty(), "nothing to pick: no setting");
}

#[cfg(windows)]
#[test]
fn the_manifest_choices_are_the_browser_table() {
    let all: Vec<String> = cell::BROWSERS
        .iter()
        .map(|(n, _)| (*n).to_owned())
        .collect();
    let b = extension(Rc::new(Installed(all.clone())));
    assert_eq!(b.units()[0].settings[0].choices, all);
}

#[cfg(windows)]
#[test]
fn the_chosen_browser_is_used_and_a_missing_one_is_an_error() {
    use std::path::PathBuf;
    let have = || {
        vec![
            ("Edge", PathBuf::from("e.exe")),
            ("Brave", PathBuf::from("b.exe")),
        ]
    };
    assert_eq!(cell::pick(have(), None).unwrap(), PathBuf::from("e.exe"));
    assert_eq!(
        cell::pick(have(), Some("Brave")).unwrap(),
        PathBuf::from("b.exe")
    );
    assert!(
        cell::pick(have(), Some("Chrome"))
            .unwrap_err()
            .contains("Chrome")
    );
    assert!(cell::pick(Vec::new(), None).is_err());
}

#[cfg(windows)]
#[test]
fn a_page_load_grant_is_what_the_egress_accepts() {
    let g = cell::page_load("cdn.example.org", 443).unwrap();
    assert_eq!(g.tool(), log10_host::egress::RELAY);
    assert_eq!(g.touch().target.0, "net:cdn.example.org");
    assert_eq!(g.touch().class, Class::Read);
}

#[cfg(windows)]
mod it;
