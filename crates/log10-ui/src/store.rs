//! One slot per subscribed topic: the Host's snapshot with its deltas applied in order. This is a
//! copy of the Host's topic, not a model of its own: nothing here decides anything. A gap in the
//! delta numbers, or a Lagged notice, makes the slot wait for a fresh snapshot.
use log10_proto::{Change, Entry, Event, Item, Seq, SessionId, State, Topic, TurnEnd};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slot {
    /// The last applied delta (or the snapshot's number).
    pub seq: Option<Seq>,
    pub state: Option<State>,
    /// Monotonic revision incremented on every `state` mutation (Snapshot or applied Delta)
    /// so views can memoize derived projections in O(1).
    pub rev: u64,
    /// Waiting for a snapshot: deltas are dropped meanwhile.
    pub stale: bool,
    /// Session topics: the streamed text of the turn in progress (replaced by the finished Turn).
    pub partial: String,
    /// Session topics: how the last turn ended, until the next one starts.
    pub ended: Option<TurnEnd>,
}

/// What the screen must do after an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// The topic's slot changed: redraw what reads it.
    Changed(Topic),
    /// The topic missed deltas: subscribe again for a snapshot.
    Resubscribe(Topic),
    None,
}

impl Slot {
    /// Applies one event addressed to this slot's topic.
    pub fn apply(&mut self, topic: &Topic, ev: Event) -> Effect {
        match ev {
            Event::Snapshot { seq, state, .. } => {
                self.seq = Some(seq);
                self.state = Some(state);
                self.rev = self.rev.wrapping_add(1);
                self.stale = false;
                // A stream cut by a lost Host never ends; a live one resends its next pieces.
                self.partial.clear();
                Effect::Changed(topic.clone())
            }
            Event::Lagged { .. } => {
                self.stale = true;
                Effect::None
            }
            Event::Delta { seq, change, .. } => {
                if self.stale {
                    return Effect::None;
                }
                let next = self.seq.map(|s| Seq(s.0 + 1));
                if next != Some(seq) || !self.change(*change) {
                    self.stale = true;
                    return Effect::Resubscribe(topic.clone());
                }
                self.seq = Some(seq);
                self.rev = self.rev.wrapping_add(1);
                Effect::Changed(topic.clone())
            }
            Event::Partial { text, .. } => {
                self.partial.push_str(&text);
                self.ended = None;
                Effect::Changed(topic.clone())
            }
            // The streamed attempt broke off and is asked again: what it showed is void.
            Event::PartialReset { .. } => {
                self.partial.clear();
                Effect::Changed(topic.clone())
            }
            Event::TurnDone { outcome, .. } => {
                self.partial.clear();
                self.ended = Some(outcome);
                Effect::Changed(topic.clone())
            }
            Event::Reply { .. } | Event::Groups { .. } | Event::Models { .. } => Effect::None,
        }
    }

    /// Upserts one change; `false` when it does not fit the state (treated as a gap).
    fn change(&mut self, change: Change) -> bool {
        match (&mut self.state, change) {
            (Some(State::Session(items)), Change::Item(item)) => {
                if matches!(item.entry, Entry::Turn { .. }) {
                    self.partial.clear();
                }
                upsert_item(items, item);
            }
            (Some(State::Fleet(runs)), Change::Task { run, task }) => {
                match runs.iter_mut().find(|r| r.run == run) {
                    Some(r) => match r.tasks.iter_mut().find(|t| t.session == task.session) {
                        Some(t) => *t = task,
                        None => r.tasks.push(task),
                    },
                    None => runs.push(log10_proto::Run {
                        run,
                        tasks: vec![task],
                    }),
                }
            }
            (Some(State::Attention(cards)), Change::Card(card)) => {
                match cards.iter_mut().find(|c| c.request == card.request) {
                    Some(c) => *c = card,
                    None => cards.push(card),
                }
            }
            (Some(State::Attention(cards)), Change::Resolved(request)) => {
                cards.retain(|c| c.request != request);
            }
            (Some(State::Tools(tools)), Change::Tool(tool)) => {
                match tools.iter_mut().find(|t| t.name == tool.name) {
                    Some(t) => *t = tool,
                    None => tools.push(tool),
                }
            }
            (Some(State::Settings(s)), Change::Settings(v)) => *s = v,
            (Some(State::Stats(s)), Change::Stats(v)) => *s = v,
            _ => return false,
        }
        true
    }
}

/// Items stay ordered by their log position.
fn upsert_item(items: &mut Vec<Item>, item: Item) {
    match items.binary_search_by_key(&item.seq, |i| i.seq) {
        Ok(at) => {
            if let Some(slot) = items.get_mut(at) {
                *slot = item;
            }
        }
        Err(at) => items.insert(at, item),
    }
}

/// The topic an event belongs to; `None` for replies and the benchmark's `Groups`.
pub fn topic_of(ev: &Event) -> Option<Topic> {
    match ev {
        Event::Snapshot { topic, .. } | Event::Delta { topic, .. } | Event::Lagged { topic } => {
            Some(topic.clone())
        }
        Event::Partial { session, .. }
        | Event::PartialReset { session }
        | Event::TurnDone { session, .. } => Some(Topic::Session(session.clone())),
        Event::Reply { .. } | Event::Groups { .. } | Event::Models { .. } => None,
    }
}

/// The session a topic shows, if it is a per-session topic.
pub fn session_of(topic: &Topic) -> Option<&SessionId> {
    match topic {
        Topic::Session(s) | Topic::Tools(s) | Topic::Stats(s) => Some(s),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::panic, reason = "tests")]
mod tests {
    use super::*;
    use log10_proto::{
        CardView, Class, InstanceKey, InstanceView, Labels, RequestId, ScopeKey, Speaker, Target,
        Touch,
    };

    fn sid() -> SessionId {
        SessionId("s".into())
    }
    fn said(seq: u64, text: &str) -> Item {
        Item {
            seq: Seq(seq),
            entry: Entry::Said {
                speaker: Speaker::System { from: "t".into() },
                parts: vec![log10_proto::Part::Text(text.into())],
                labels: Labels::default(),
            },
        }
    }
    fn delta(seq: u64, change: Change, topic: &Topic) -> Event {
        Event::Delta {
            topic: topic.clone(),
            seq: Seq(seq),
            change: Box::new(change),
        }
    }
    fn card(r: &str) -> CardView {
        let target = Target("net:a".into());
        CardView {
            request: RequestId(r.into()),
            root: sid(),
            scope: ScopeKey {
                tool: "fetch".into(),
                target: target.clone(),
                class: Class::Read,
            },
            labels: Labels::default(),
            instances: vec![InstanceView {
                key: InstanceKey("k".into()),
                touch: Touch {
                    target,
                    class: Class::Read,
                },
                details: vec![],
                more: 0,
                count: 1,
                scopes: vec![],
                roles: vec![],
                human: true,
            }],
            kind: Default::default(),
        }
    }

    #[test]
    fn deltas_apply_in_order_and_a_gap_asks_for_a_snapshot() {
        let t = Topic::Session(sid());
        let mut s = Slot::default();
        let snap = Event::Snapshot {
            topic: t.clone(),
            seq: Seq(5),
            state: State::Session(vec![said(0, "a")]),
        };
        assert_eq!(s.apply(&t, snap.clone()), Effect::Changed(t.clone()));
        assert_eq!(
            s.apply(&t, delta(6, Change::Item(said(1, "b")), &t)),
            Effect::Changed(t.clone())
        );
        // A replaced item keeps its place; a new one goes after it.
        s.apply(&t, delta(7, Change::Item(said(0, "a2")), &t));
        let Some(State::Session(items)) = &s.state else {
            panic!("session state")
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], said(0, "a2"));
        // 9 after 7: one delta was missed.
        assert_eq!(
            s.apply(&t, delta(9, Change::Item(said(2, "c")), &t)),
            Effect::Resubscribe(t.clone())
        );
        assert!(s.stale);
        assert_eq!(
            s.apply(&t, delta(10, Change::Item(said(3, "d")), &t)),
            Effect::None
        );
        s.apply(&t, snap);
        assert!(!s.stale);
        assert_eq!(s.seq, Some(Seq(5)));
    }

    #[test]
    fn lagged_waits_for_the_snapshot_and_a_misfit_change_is_a_gap() {
        let t = Topic::Attention;
        let mut s = Slot::default();
        s.apply(
            &t,
            Event::Snapshot {
                topic: t.clone(),
                seq: Seq(0),
                state: State::Attention(vec![card("r1")]),
            },
        );
        s.apply(&t, delta(1, Change::Card(card("r2")), &t));
        s.apply(&t, delta(2, Change::Resolved(RequestId("r1".into())), &t));
        let Some(State::Attention(cards)) = &s.state else {
            panic!("attention state")
        };
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].request, RequestId("r2".into()));
        assert_eq!(
            s.apply(&t, delta(3, Change::Item(said(0, "x")), &t)),
            Effect::Resubscribe(t.clone())
        );
        let mut l = Slot::default();
        l.apply(&t, Event::Lagged { topic: t.clone() });
        assert_eq!(
            l.apply(&t, delta(1, Change::Card(card("r")), &t)),
            Effect::None
        );
    }

    #[test]
    fn partial_text_grows_and_the_finished_turn_replaces_it() {
        let t = Topic::Session(sid());
        let mut s = Slot::default();
        s.apply(
            &t,
            Event::Snapshot {
                topic: t.clone(),
                seq: Seq(0),
                state: State::Session(vec![]),
            },
        );
        for p in ["he", "llo"] {
            s.apply(
                &t,
                Event::Partial {
                    session: sid(),
                    text: p.into(),
                },
            );
        }
        assert_eq!(s.partial, "hello");
        s.apply(
            &t,
            Event::TurnDone {
                session: sid(),
                outcome: TurnEnd::Done,
            },
        );
        assert!(s.partial.is_empty());
        assert_eq!(s.ended, Some(TurnEnd::Done));
        assert_eq!(
            topic_of(&Event::Lagged { topic: t.clone() }),
            Some(t.clone())
        );
        // A Host lost mid-stream sends no TurnDone; the snapshot after reconnecting clears it.
        s.apply(
            &t,
            Event::Partial {
                session: sid(),
                text: "cut".into(),
            },
        );
        s.apply(
            &t,
            Event::Snapshot {
                topic: t.clone(),
                seq: Seq(0),
                state: State::Session(vec![]),
            },
        );
        assert!(s.partial.is_empty());
    }

    /// A stream that broke and is asked again: what it showed goes, the retry starts afresh.
    #[test]
    fn a_partial_reset_drops_the_broken_attempt() {
        let t = Topic::Session(sid());
        let mut s = Slot::default();
        let part = |text: &str| Event::Partial {
            session: sid(),
            text: text.into(),
        };
        s.apply(&t, part("half"));
        let e = s.apply(&t, Event::PartialReset { session: sid() });
        assert_eq!(e, Effect::Changed(t.clone()));
        s.apply(&t, part("whole"));
        assert_eq!(s.partial, "whole");
        assert_eq!(topic_of(&Event::PartialReset { session: sid() }), Some(t));
    }

    #[test]
    fn slot_rev_tracks_state_mutations_only() {
        let t = Topic::Session(sid());
        let mut s = Slot::default();
        assert_eq!(s.rev, 0);
        s.apply(
            &t,
            Event::Snapshot {
                topic: t.clone(),
                seq: Seq(0),
                state: State::Session(vec![]),
            },
        );
        assert_eq!(s.rev, 1);
        s.apply(
            &t,
            Event::Partial {
                session: sid(),
                text: "stream".into(),
            },
        );
        s.apply(&t, Event::PartialReset { session: sid() });
        assert_eq!(s.rev, 1);
        s.apply(&t, delta(1, Change::Item(said(1, "hi")), &t));
        assert_eq!(s.rev, 2);
    }
}
