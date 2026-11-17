//! `notify` (design §3.6): a card that waits for a person, and a turn that ended, become OS
//! notifications. The extension is the translation and the loop; where the notification goes
//! is a [`Sink`] the embedder gives (a Windows toast in the CLI, nothing elsewhere yet).
//! It reads only what any front reads, the Host's event bus: it has no say in anything.

use log10_proto::{CardKind, Change, Event, RequestId, Topic, TurnEnd};
use std::collections::HashSet;
use std::rc::Rc;
use tokio::sync::broadcast::{Receiver, error::RecvError};

pub trait Sink {
    fn notify(&self, title: &str, body: &str);
}

fn clip(s: &str) -> String {
    s.chars().take(120).collect()
}

/// The notification an event stands for, if any. `waiting` remembers the cards already told,
/// so a card that gains an instance is not announced twice.
pub fn describe(ev: &Event, waiting: &mut HashSet<RequestId>) -> Option<(String, String)> {
    match ev {
        Event::Delta { topic, change, .. } if *topic == Topic::Attention => match &**change {
            Change::Card(c) if waiting.insert(c.request.clone()) => Some(match &c.kind {
                CardKind::Question { questions, .. } => {
                    let first = questions.first().map_or("", |q| q.question.as_str());
                    ("log10: a question for you".into(), clip(first))
                }
                CardKind::Failure { what, .. } => ("log10: something failed".into(), clip(what)),
                CardKind::Approval => (
                    "log10: waiting for you".into(),
                    c.instances.first().map_or_else(
                        || c.scope.tool.clone(),
                        |i| clip(&format!("{} {}", c.scope.tool, i.touch.target.0)),
                    ),
                ),
            }),
            Change::Resolved(r) => {
                waiting.remove(r);
                None
            }
            _ => None,
        },
        Event::TurnDone { session, outcome } => Some(match outcome {
            TurnEnd::Done => ("log10: done".into(), clip(&session.0)),
            TurnEnd::Cancelled => ("log10: stopped".into(), clip(&session.0)),
            TurnEnd::Failed { message } => ("log10: failed".into(), clip(message)),
        }),
        _ => None,
    }
}

/// Notifies until the bus closes. A receiver that fell behind only misses some.
pub async fn watch(mut rx: Receiver<Event>, sink: Rc<dyn Sink>) {
    let mut waiting = HashSet::new();
    loop {
        match rx.recv().await {
            Ok(ev) => {
                if let Some((title, body)) = describe(&ev, &mut waiting) {
                    sink.notify(&title, &body);
                }
            }
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{
        CardView, Class, InstanceKey, InstanceView, Labels, Scope, ScopeKey, SessionId, Target,
        Touch,
    };
    use std::cell::RefCell;

    fn card(r: &str, instances: usize) -> CardView {
        CardView {
            request: RequestId(r.into()),
            root: SessionId("s".into()),
            scope: ScopeKey {
                tool: "fetch".into(),
                target: Target("net:a.org".into()),
                class: Class::Read,
            },
            labels: Labels::default(),
            instances: (0..instances)
                .map(|i| InstanceView {
                    key: InstanceKey(format!("k{i}")),
                    touch: Touch {
                        target: Target("net:a.org".into()),
                        class: Class::Read,
                    },
                    details: vec![],
                    more: 0,
                    count: 1,
                    scopes: vec![Scope::Once],
                    roles: vec![],
                    human: true,
                })
                .collect(),
            kind: CardKind::Approval,
        }
    }

    fn delta(c: Change) -> Event {
        Event::Delta {
            topic: Topic::Attention,
            seq: log10_proto::Seq(1),
            change: Box::new(c),
        }
    }

    #[test]
    fn a_card_is_announced_once_and_a_finished_turn_is() {
        let mut w = HashSet::new();
        let (t, b) = describe(&delta(Change::Card(card("r1", 1))), &mut w).unwrap();
        assert_eq!(
            (t.as_str(), b.as_str()),
            ("log10: waiting for you", "fetch net:a.org")
        );
        assert!(
            describe(&delta(Change::Card(card("r1", 2))), &mut w).is_none(),
            "a second instance is not news"
        );
        assert!(describe(&delta(Change::Resolved(RequestId("r1".into()))), &mut w).is_none());
        assert!(
            describe(&delta(Change::Card(card("r1", 1))), &mut w).is_some(),
            "a new card after it was resolved"
        );
        let done = Event::TurnDone {
            session: SessionId("s1".into()),
            outcome: TurnEnd::Done,
        };
        assert_eq!(describe(&done, &mut w).unwrap().0, "log10: done");
        let bad = Event::TurnDone {
            session: SessionId("s1".into()),
            outcome: TurnEnd::Failed {
                message: "x".repeat(500),
            },
        };
        assert!(describe(&bad, &mut w).unwrap().1.len() <= 120);
        let mut q = card("q1", 0);
        q.kind = CardKind::Question {
            session: SessionId("s".into()),
            questions: vec![log10_proto::Question {
                question: "Which one?".into(),
                options: vec![],
                multi: false,
            }],
        };
        assert_eq!(
            describe(&delta(Change::Card(q)), &mut w).unwrap().1,
            "Which one?"
        );
        assert!(
            describe(
                &Event::Lagged {
                    topic: Topic::Fleet
                },
                &mut w
            )
            .is_none()
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_watcher_feeds_the_sink_until_the_bus_closes() {
        struct Log(RefCell<Vec<String>>);
        impl Sink for Log {
            fn notify(&self, t: &str, b: &str) {
                self.0.borrow_mut().push(format!("{t}|{b}"));
            }
        }
        let (tx, rx) = tokio::sync::broadcast::channel(8);
        let log = Rc::new(Log(RefCell::default()));
        tx.send(delta(Change::Card(card("r", 1)))).unwrap();
        tx.send(Event::TurnDone {
            session: SessionId("s".into()),
            outcome: TurnEnd::Cancelled,
        })
        .unwrap();
        drop(tx);
        watch(rx, log.clone()).await;
        assert_eq!(
            *log.0.borrow(),
            ["log10: waiting for you|fetch net:a.org", "log10: stopped|s"]
        );
    }
}
