//! Host link: the `log10 host --stdio` child and the proto JSONL stream. The page never sees a
//! Host sentence: errors are `ErrorCode`s mapped to text by `error_text`.
//!
//! Lifecycle: `start` spawns the child and subscribes to every topic the window shows; the first
//! reply makes the link up. When the child dies (EOF, a bad line, a failed write) the link goes
//! down, the window says so and a new child is started after a short backoff; every topic is
//! subscribed again from the last `Seq` it saw, so a Host that kept its log sends only the rest.
//! The window, its drafts and its layout are never touched by any of this.
pub(crate) mod child;
pub(crate) mod error_code;
pub(crate) mod error_text;
pub(crate) mod inline;

use crate::app::{
    action::{GuiOp, HostBody, HostError, HostMsg, HostReply, StatusFacts},
    control::{Epoch, RequestId},
};
use child::{Child, Wire};
use error_code::ErrorCode;
use log10_proto::{Command, Envelope, Event, Seq, Topic};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant},
};

/// Backoff between respawns: 250 ms doubling up to 4 s.
fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(250u64 << attempt.min(4))
}

/// What a proto request id was sent for.
#[derive(Debug, Clone, PartialEq)]
enum Sent {
    Subscribe(Topic),
}

pub(crate) struct HostLink {
    exe: Result<PathBuf, String>,
    home: Option<PathBuf>,
    child: Option<Child>,
    generation: u64,
    next_id: u64,
    sent: BTreeMap<u64, Sent>,
    /// Every subscribed topic and the last `Seq` seen on it.
    topics: Vec<(Topic, Option<Seq>)>,
    up: bool,
    attempt: u32,
    retry: Option<Instant>,
    /// `GuiOp::Ready` requests waiting for the first reply of a child.
    ready: Vec<(RequestId, Epoch)>,
    /// The epoch replies are stamped with (the reducer drops other epochs).
    epoch: Epoch,
}

impl HostLink {
    pub(crate) fn new(exe: Result<PathBuf, String>, home: Option<PathBuf>) -> Self {
        Self {
            exe,
            home,
            child: None,
            generation: 0,
            next_id: 1,
            sent: BTreeMap::new(),
            topics: [Topic::Fleet, Topic::Attention, Topic::Settings]
                .into_iter()
                .map(|topic| (topic, None))
                .collect(),
            up: false,
            attempt: 0,
            retry: None,
            ready: Vec::new(),
            epoch: Epoch::default(),
        }
    }

    /// Start (or restart) the child; `sink` receives its lines on the reader thread.
    pub(crate) fn start(
        &mut self,
        now: Instant,
        sink: impl Fn(Wire) + Send + 'static,
    ) -> Result<(), String> {
        self.retry = None;
        self.generation += 1;
        let exe = self.exe.clone()?;
        let child = match Child::spawn(&exe, self.home.as_deref(), self.generation, sink) {
            Ok(child) => child,
            Err(error) => {
                self.schedule(now);
                return Err(error);
            }
        };
        self.child = Some(child);
        self.sent.clear();
        for (topic, from) in self.topics.clone() {
            self.send(Command::Subscribe { topic: topic.clone(), from }, Sent::Subscribe(topic));
        }
        Ok(())
    }

    fn schedule(&mut self, now: Instant) {
        self.retry = Some(now + backoff(self.attempt));
        self.attempt = self.attempt.saturating_add(1);
    }

    fn send(&mut self, cmd: Command, why: Sent) -> bool {
        let id = self.next_id;
        self.next_id += 1;
        let sent = self
            .child
            .as_ref()
            .is_some_and(|child| child.send(&Envelope { id, cmd }));
        if sent {
            self.sent.insert(id, why);
        }
        sent
    }

    /// When the event loop must wake for a respawn.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.retry
    }
    /// The respawn is due.
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.retry.is_some_and(|at| at <= now)
    }
    pub(crate) fn up(&self) -> bool {
        self.up
    }
    pub(crate) fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }
    #[cfg(test)]
    fn seq(&self, topic: &Topic) -> Option<Seq> {
        self.topics.iter().find(|(t, _)| t == topic).and_then(|(_, s)| *s)
    }

    /// One reducer request. Returns the messages to dispatch now (none while the answer waits).
    /// shortcut: G1 answers only `Ready`; every other operation is refused until G2 maps it onto
    /// `log10_proto::Command`.
    pub(crate) fn request(&mut self, id: RequestId, epoch: Epoch, op: GuiOp) -> Vec<HostMsg> {
        self.epoch = epoch;
        match op {
            GuiOp::Ready if self.up => vec![reply(epoch, id, Ok(HostReply::Ready))],
            GuiOp::Ready => {
                self.ready.push((id, epoch));
                Vec::new()
            }
            _ => vec![reply(
                epoch,
                id,
                Err(HostError::new(ErrorCode::Other, "not connected to the new Host yet (G2)")),
            )],
        }
    }

    /// One line from the reader thread. Lines of an older child are ignored.
    pub(crate) fn wire(&mut self, wire: Wire, now: Instant) -> Vec<HostMsg> {
        match wire {
            Wire::Event(generation, event) if generation == self.generation => {
                self.event(*event)
            }
            Wire::Down(generation, _why) if generation == self.generation => {
                self.child = None;
                self.schedule(now);
                if std::mem::take(&mut self.up) {
                    vec![HostMsg {
                        epoch: self.epoch,
                        body: HostBody::Link { up: false },
                    }]
                } else {
                    Vec::new()
                }
            }
            Wire::Event(..) | Wire::Down(..) => Vec::new(),
        }
    }

    fn event(&mut self, event: Event) -> Vec<HostMsg> {
        let mut out = Vec::new();
        match event {
            Event::Reply { id, result } => {
                let sent = self.sent.remove(&id);
                if !self.up && result.is_ok() {
                    self.up = true;
                    self.attempt = 0;
                    let epoch = self.epoch;
                    out.push(HostMsg {
                        epoch,
                        body: HostBody::Link { up: true },
                    });
                    out.push(HostMsg {
                        epoch,
                        body: HostBody::Facts(Box::new(StatusFacts {
                            approver: true,
                            input_registered: true,
                            ..StatusFacts::default()
                        })),
                    });
                    for (id, epoch) in std::mem::take(&mut self.ready) {
                        out.push(reply(epoch, id, Ok(HostReply::Ready)));
                    }
                }
                // A refused subscription from a resumed `Seq` starts that topic over.
                if let (Some(Sent::Subscribe(topic)), Err(_)) = (sent, &result)
                    && let Some(slot) = self.topics.iter_mut().find(|(t, _)| *t == topic)
                    && slot.1.take().is_some()
                {
                    self.send(Command::Subscribe { topic: topic.clone(), from: None }, Sent::Subscribe(topic));
                }
            }
            Event::Snapshot { topic, seq, .. } | Event::Delta { topic, seq, .. } => {
                // shortcut: G1 keeps only the position; G2 projects the state into the view models.
                if let Some(slot) = self.topics.iter_mut().find(|(t, _)| *t == topic) {
                    slot.1 = Some(seq);
                }
            }
            Event::Lagged { topic } => {
                let from = self.topics.iter().find(|(t, _)| *t == topic).and_then(|(_, s)| *s);
                self.send(Command::Subscribe { topic: topic.clone(), from }, Sent::Subscribe(topic));
            }
            Event::Partial { .. } | Event::TurnDone { .. } => {}
        }
        out
    }
}

fn reply(epoch: Epoch, id: RequestId, result: Result<HostReply, HostError>) -> HostMsg {
    HostMsg {
        epoch,
        body: HostBody::Reply { id, result },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{Change, State};

    fn link() -> HostLink {
        HostLink::new(Err("no exe in tests".into()), None)
    }

    #[test]
    fn ready_waits_for_the_first_reply_and_the_link_survives_a_restart() {
        let mut l = link();
        let now = Instant::now();
        assert!(l.request(RequestId(1), Epoch(0), GuiOp::Ready).is_empty());
        let out = l.wire(Wire::Event(0, Box::new(Event::Reply { id: 1, result: Ok(serde_json::Value::Null) })), now);
        assert!(matches!(out.first().map(|m| &m.body), Some(HostBody::Link { up: true })));
        assert!(out.iter().any(|m| matches!(&m.body, HostBody::Reply { id: RequestId(1), result: Ok(HostReply::Ready) })));
        assert!(l.up());
        l.wire(
            Wire::Event(0, Box::new(Event::Delta { topic: Topic::Fleet, seq: Seq(7), change: Change::Settings(serde_json::Value::Null) })),
            now,
        );
        l.wire(
            Wire::Event(0, Box::new(Event::Snapshot { topic: Topic::Attention, seq: Seq(3), state: State::Attention(Vec::new()) })),
            now,
        );
        assert_eq!(l.seq(&Topic::Fleet), Some(Seq(7)));
        // A line of another child generation is ignored.
        assert!(l.wire(Wire::Down(5, "old".into()), now).is_empty());
        let out = l.wire(Wire::Down(0, "killed".into()), now);
        assert!(matches!(out.first().map(|m| &m.body), Some(HostBody::Link { up: false })));
        assert!(!l.up() && l.deadline().is_some_and(|at| at > now));
        assert!(l.due(now + Duration::from_secs(5)));
        // The positions are kept for the resubscription.
        assert_eq!(l.seq(&Topic::Fleet), Some(Seq(7)));
        assert_eq!(l.seq(&Topic::Attention), Some(Seq(3)));
        // A missing exe schedules another try and says why.
        assert!(l.start(now, |_| {}).is_err() && l.deadline().is_some());
    }

    #[test]
    fn other_operations_are_refused_until_g2() {
        let mut l = link();
        let out = l.request(RequestId(2), Epoch(0), GuiOp::Catalog);
        assert!(matches!(&out[..], [HostMsg { body: HostBody::Reply { result: Err(_), .. }, .. }]));
        assert_eq!(backoff(0), Duration::from_millis(250));
        assert_eq!(backoff(9), Duration::from_secs(4));
    }
}
