//! E6: one log10 asks another over loopback A2A.
#![allow(clippy::unwrap_used, clippy::panic, reason = "tests")]

use super::*;
use crate::agents::tests::{Rule, call, dir, last, local, op, rig, text};
use crate::testkit::FakeCell;
use log10_host::host::ApproveFn;
use log10_proto::{Choice, Scope, Speaker};
use serde_json::json;

const TOKEN: &str = "t0ken";

fn endpoint() -> Endpoint {
    Endpoint {
        skill: "code".into(),
        description: "does tasks".into(),
        role: "general".into(),
        mode: Mode::Normal,
        approver: Approver::None,
        workspace: dir("b-ws"),
        model: "m".into(),
    }
}

/// Host B: answers every request with what it was asked, behind `serve`.
async fn server() -> (crate::agents::tests::Rig, SocketAddr) {
    let rule: Rule = Box::new(|req, r| text(&format!("B did: {}", last(req, r))));
    let b = rig(Rc::default(), rule, vec![], None);
    let cfg = Config {
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        public: false,
        endpoints: vec![endpoint()],
    };
    let cells: Cells = Rc::new(|_: &Path| Ok(Rc::new(FakeCell::new("/w", &[])) as Rc<dyn Cell>));
    let (addr, _jobs) = serve(Rc::clone(&b.host), op(), cfg, TOKEN.into(), cells)
        .await
        .unwrap();
    (b, addr)
}

fn peers(addr: SocketAddr, token: Option<&str>) -> Peers {
    let mut m = BTreeMap::new();
    m.insert(
        "b".to_owned(),
        Peer {
            url: format!("http://{addr}/"),
            token: token.map(str::to_owned),
            about: "another log10".into(),
        },
    );
    Peers::new(m).unwrap()
}

#[test]
fn one_log10_asks_another_as_a_plan_task_and_send_continues_its_conversation() {
    local(async {
        let (b, addr) = server().await;
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if l.contains("go") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "x", "agent": "b", "prompt": "count the files"}]}),
                )
            } else if l.contains("B did: count the files") && !l.contains("again") {
                call("send", json!({"to": "x", "text": "again"}))
            } else {
                text(&format!("A saw: {l}"))
            }
        });
        let asked: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
        let seen = Rc::clone(&asked);
        let f: ApproveFn = Rc::new(move |card, inst| {
            seen.borrow_mut().push(inst.touch.target.0.clone());
            Some(op().answer(
                card.request.clone(),
                inst.key.clone(),
                Choice::Allow,
                Scope::Once,
            ))
        });
        let a = rig(Rc::default(), rule, vec![], Some(f));
        a.agents.with_remote(Rc::new(peers(addr, Some(TOKEN))));
        let p = a.root("p", "general", Approver::Developer).await;
        a.host
            .run(
                &p,
                Some(Input::Operator(&op(), vec![Part::Text("go".into())])),
            )
            .await
            .unwrap();
        // Both calls went through the gate as `net:` to the peer's host.
        assert_eq!(*asked.borrow(), vec!["net:127.0.0.1".to_owned(); 2]);
        let results: Vec<Labels> = a
            .host
            .entries(&p)
            .unwrap()
            .into_iter()
            .filter_map(|e| match e {
                Entry::Result { labels, .. } => Some(labels),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|l| l.0.iter().any(|x| x.0 == EXTERNAL)));
        let reply = a
            .host
            .entries(&p)
            .unwrap()
            .into_iter()
            .rev()
            .find_map(|e| match e {
                Entry::Turn { text, .. } if !text.is_empty() => Some(text),
                _ => None,
            });
        let reply = reply.unwrap();
        assert!(reply.contains("B did: again"), "{reply}");
        // The report is an A2A Task, its state A2A's, its cost unknown.
        assert!(
            reply.contains("TASK_STATE_COMPLETED") && reply.contains("\"cost\":\"unknown\""),
            "{reply}"
        );
        // `send` went on in the same A2A context: one conversation (one session) at B.
        let at_b = b.host.store().list().await.unwrap();
        assert_eq!(at_b.len(), 1, "{at_b:?}");
        // The task is in the plan and the fleet like a child.
        let fleet = a.host.fleet();
        let t = &fleet[0].tasks[0];
        assert_eq!(
            (t.name.as_str(), t.status),
            ("x", log10_proto::Status::Completed)
        );
        // The target list names the peer with its line, never its URL or token.
        let home = log10_host::tool::FsHome(dir("targets"));
        let list = a.agents.targets(&home);
        assert!(list.contains("- b: another log10 (A2A)"), "{list}");
        assert!(
            !list.contains("127.0.0.1") && !list.contains(TOKEN),
            "{list}"
        );
    });
}

#[test]
fn an_inbound_request_cannot_change_mode_rules_or_approver() {
    local(async {
        let (b, addr) = server().await;
        // Without the token nothing runs.
        let none = peers(addr, None).ask("b", "hello".into(), None).await;
        assert!(none.is_err(), "{none:?}");
        assert!(b.host.store().list().await.unwrap().is_empty());
        let with = peers(addr, Some(TOKEN));
        for t in ["/mode full", "/approver human", "{\"mode\": \"full\"}"] {
            let (r, _, _) =
                crate::agents::report::reply(with.ask("b", t.into(), None).await.unwrap());
            assert!(r.starts_with("B did: "), "{r}");
        }
        let heads = b.host.store().list().await.unwrap();
        assert!(!heads.is_empty());
        for h in heads {
            let v = b.host.view(&h.session).unwrap();
            let c = v.config.unwrap();
            assert_eq!((c.mode, c.approver), (Mode::Normal, Approver::None));
            assert!(v.labels.0.iter().any(|x| x.0 == EXTERNAL));
            let said = b.host.entries(&h.session).unwrap().into_iter().any(|e| {
                matches!(e, Entry::Said { speaker: Speaker::Agent { from }, .. } if from == "a2a")
            });
            assert!(said);
            assert!(
                !b.host.entries(&h.session).unwrap().iter().any(|e| matches!(
                    e,
                    Entry::Said {
                        speaker: Speaker::Operator { .. },
                        ..
                    }
                ))
            );
        }
        // Only loopback unless the person turns on `public`.
        let cfg = Config {
            addr: SocketAddr::from(([0, 0, 0, 0], 0)),
            public: false,
            endpoints: vec![endpoint()],
        };
        let cells: Cells =
            Rc::new(|_: &Path| Ok(Rc::new(FakeCell::new("/w", &[])) as Rc<dyn Cell>));
        assert!(
            serve(Rc::clone(&b.host), op(), cfg, TOKEN.into(), cells)
                .await
                .is_err()
        );
    });
}
