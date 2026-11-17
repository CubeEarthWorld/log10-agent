//! E8 (and the lead side of E2): rounds from the brief, with a scripted model.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

use super::*;
use crate::agents::tests::{
    LEAD, MemStore, Rule, WORKER, all, call, cells, last, local, op, rig, text, until,
};
use log10_host::host::ApproveFn;
use log10_kernel::project::Request;
use log10_proto::{Approver, Choice, Scope, Speaker};

/// The brief a lead request started from (the System Said from `lead`).
fn brief_of(req: &Request) -> String {
    req.messages
        .iter()
        .filter(|m| matches!(&m.from, Some(Speaker::System { from }) if from == "lead"))
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            log10_kernel::project::Part::Text(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn lead_requests(model: &crate::agents::tests::Script) -> Vec<Request> {
    model
        .log
        .borrow()
        .iter()
        .filter(|r| r.system.starts_with(LEAD))
        .cloned()
        .collect()
}

#[test]
fn two_hundred_tasks_take_two_lead_requests() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return text(&format!("did {}", l.lines().next().unwrap_or_default()));
            }
            if l.contains("woken by the person: go") {
                let mut tasks: Vec<Value> = (0..199)
                    .map(|i| json!({"name": format!("t{i}"), "prompt": format!("part {i}")}))
                    .collect();
                let names: Vec<String> = (0..199).map(|i| format!("t{i}")).collect();
                tasks.push(json!({"name": "sum", "prompt": "sum up", "after": names}));
                call("spawn", json!({ "tasks": tasks }))
            } else {
                text(&format!(
                    "reported: {}",
                    l.lines().next().unwrap_or_default()
                ))
            }
        });
        let rig = rig(Rc::default(), rule, vec![], None);
        let l = rig.root("lead", "lead", Approver::None).await;
        let lead = Lead::new(&rig.agents, cells(), l.clone()).with_gap(Duration::ZERO);
        lead.bind(&rig.host);
        lead.tell(&op(), "go");
        let e1 = lead.step().await.unwrap().unwrap();
        // The plan runs on its own; its end wakes the lead once.
        let e2 = lead.step().await.unwrap().unwrap();
        assert_ne!(e1, e2);
        assert_eq!(rig.model.count(LEAD), 2);
        assert_eq!(rig.model.count(WORKER), 200);
        let second = &lead_requests(&rig.model)[1];
        let b = brief_of(second);
        assert!(b.starts_with("woken by a report: done"), "{b}");
        assert!(b.contains("did sum up"), "{b}");
        // No child's own report, no finished run.
        assert!(!b.contains("did part") && !b.contains("t17"), "{b}");
        // The gathering task got references, not 199 reports (over 8 KB).
        let sum = crate::agents::child_id(&e1, "sum", 1);
        let first = rig.host.entries(&sum).unwrap();
        let prompt = format!("{first:?}");
        assert!(prompt.contains("too long to include"), "{prompt}");
    });
}

#[test]
fn a_thousand_rounds_stay_bounded_and_never_see_the_past() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            if req.system.starts_with(WORKER) {
                let l = last(req, r);
                return text(&format!("JOBDONE {}", l.lines().next().unwrap_or_default()));
            }
            let b = all(req, r);
            let Some(i) = b
                .split("woken by the person: round ")
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|s| s.parse::<u32>().ok())
            else {
                return text("noted");
            };
            if i % 100 == 0 && !b.contains("Started") {
                return call(
                    "spawn",
                    json!({"tasks": [{"name": format!("job{i}"), "prompt": format!("job {i}")}]}),
                );
            }
            text(&format!("answer {i} MARK{i}X"))
        });
        let rig = rig(Rc::<MemStore>::default(), rule, vec![], None);
        let l = rig.root("lead", "lead", Approver::None).await;
        let lead = Lead::new(&rig.agents, cells(), l.clone());
        lead.bind(&rig.host);
        for i in 0..1000u32 {
            let words = format!("round {i}");
            lead.round(
                Trigger::Human(words.clone()),
                Labels::default(),
                Some(words),
            )
            .await
            .unwrap();
            let reqs = lead_requests(&rig.model);
            let req = reqs.last().unwrap();
            let b = brief_of(req);
            assert!(b.len() <= brief::BOUND, "round {i}: {}", b.len());
            let seen = format!("{:?}", req.messages);
            assert!(!seen.contains("JOBDONE"), "round {i}: a child's report");
            for m in seen.split("MARK").skip(1) {
                let j: u32 = m.split('X').next().unwrap().parse().unwrap();
                assert!(j + 1 == i, "round {i} saw round {j}'s answer");
            }
            if i > 101 && i % 100 == 50 {
                // A plan from 50 rounds ago is long finished: not a byte of it.
                let old = format!("job{}", i - 50);
                assert!(!seen.contains(&old), "round {i}: {old}");
            }
        }
        assert_eq!(lead_requests(&rig.model).len(), 1000);
    });
}

#[test]
fn the_brief_carries_the_labels_of_the_summaries_it_holds() {
    local(async {
        let rule: Rule = Box::new(|req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return if l.contains("look it up") {
                    call("fetch", json!({}))
                } else {
                    text(&format!("summary: {l}"))
                };
            }
            if l.contains("woken by the person") {
                call(
                    "spawn",
                    json!({"tasks": [{"name": "r", "prompt": "look it up"}]}),
                )
            } else {
                text("thanks")
            }
        });
        let roots: Rc<RefCell<Vec<SessionId>>> = Rc::default();
        let seen = Rc::clone(&roots);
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
        let l = rig.root("lead", "lead", Approver::Developer).await;
        let lead = Lead::new(&rig.agents, cells(), l.clone()).with_gap(Duration::ZERO);
        lead.bind(&rig.host);
        lead.tell(&op(), "research friday");
        let e1 = lead.step().await.unwrap().unwrap();
        let e2 = lead.step().await.unwrap().unwrap();
        // The child's confirmation went to the lead's approver (the root).
        assert_eq!(*roots.borrow(), vec![l.clone()]);
        // The first round read nothing outside; the second starts with the report's label.
        let ext = |id: &SessionId| {
            rig.host
                .view(id)
                .unwrap()
                .labels
                .0
                .iter()
                .any(|x| x.0 == "external")
        };
        assert!(!ext(&e1));
        let first_said = rig
            .host
            .entries(&e2)
            .unwrap()
            .into_iter()
            .find_map(|e| match e {
                Entry::Said {
                    speaker: Speaker::System { from },
                    labels,
                    parts,
                } if from == "lead" => Some((labels, parts)),
                _ => None,
            });
        let (labels, parts) = first_said.unwrap();
        assert!(labels.0.iter().any(|x| x.0 == "external"), "{labels:?}");
        assert!(format!("{parts:?}").contains("deploy on friday"));
    });
}

#[test]
fn a_proposal_shows_the_rounds_labels_and_is_added_only_when_approved() {
    for allow in [true, false] {
        local(async move {
            let rule: Rule = Box::new(|req, r| {
                let l = last(req, r);
                if l.contains("news") {
                    call("propose", json!({"text": "Always run the tests\nfirst."}))
                } else {
                    text("ok")
                }
            });
            let labels: Rc<RefCell<Vec<Labels>>> = Rc::default();
            let seen = Rc::clone(&labels);
            let f: ApproveFn = Rc::new(move |card, inst| {
                seen.borrow_mut().push(card.labels.clone());
                let c = if allow { Choice::Allow } else { Choice::Deny };
                Some(op().answer(card.request.clone(), inst.key.clone(), c, Scope::Once))
            });
            let home = crate::agents::tests::dir("lead-home");
            let props: Rc<dyn Extension> = Rc::new(Proposals::new(home.clone()));
            let rig = rig(Rc::default(), rule, vec![props], Some(f));
            let l = rig.root("lead", "lead", Approver::Developer).await;
            let lead = Lead::new(&rig.agents, cells(), l.clone());
            lead.bind(&rig.host);
            lead.round(
                Trigger::Message("news from a page".into()),
                Labels::of(&["external"]),
                None,
            )
            .await
            .unwrap();
            let shown = labels.borrow().clone();
            assert_eq!(shown.len(), 1, "one card, answered by the approver");
            assert!(shown[0].0.iter().any(|x| x.0 == "external"));
            let file = std::fs::read_to_string(home.join(INSTRUCTIONS)).unwrap_or_default();
            if allow {
                assert_eq!(file, "Always run the tests first.\n");
            } else {
                assert!(file.is_empty());
            }
        });
    }
}

#[test]
fn a_human_wake_waits_until_the_rounds_are_resumed() {
    // After a restart the rounds with open plans become live again and their plans go on.
    let store: Rc<MemStore> = Rc::default();
    let hang = Rc::new(std::cell::Cell::new(true));
    let rule = |hang: Rc<std::cell::Cell<bool>>| -> Rule {
        Box::new(move |req, r| {
            let l = last(req, r);
            if req.system.starts_with(WORKER) {
                return if hang.get() {
                    Vec::new()
                } else {
                    text("job done")
                };
            }
            if l.contains("woken by the person: go") {
                call("spawn", json!({"tasks": [{"name": "j", "prompt": "job"}]}))
            } else {
                text(&format!(
                    "lead saw: {}",
                    l.lines().next().unwrap_or_default()
                ))
            }
        })
    };
    local(async {
        let rig = rig(Rc::clone(&store), rule(Rc::clone(&hang)), vec![], None);
        let l = rig.root("lead", "lead", Approver::None).await;
        let lead = Lead::new(&rig.agents, cells(), l.clone());
        lead.bind(&rig.host);
        lead.tell(&op(), "go");
        lead.step().await.unwrap();
        let m = Rc::clone(&rig.model);
        until(|| m.count(WORKER) == 1).await;
    });
    hang.set(false);
    local(async {
        let rig = rig(Rc::clone(&store), rule(Rc::clone(&hang)), vec![], None);
        let l = rig.root("lead", "lead", Approver::None).await;
        let lead = Lead::new(&rig.agents, cells(), l.clone()).with_gap(Duration::ZERO);
        lead.bind(&rig.host);
        lead.resume().await.unwrap();
        let e = lead.step().await.unwrap().unwrap();
        let b = brief_of(lead_requests(&rig.model).last().unwrap());
        assert!(b.starts_with("woken by a report: done"), "{b}");
        assert!(b.contains("person: go"), "the last exchange: {b}");
        assert_ne!(e, l);
    });
}
