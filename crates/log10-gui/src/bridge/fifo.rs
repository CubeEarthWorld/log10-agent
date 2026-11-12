//! Page events on the Rust side (design R2 M1): the bounded `Inbox` between the transport and the
//! renderer, and the exactly-once batch rule that turns an accepted batch into ordered deliveries.
use super::protocol::{Event, FieldValue, Message};
use crate::app::action::{Pointer, Rejection, Ui};
use crate::limits::INPUT_QUEUE_BYTES;
use std::{collections::VecDeque, rc::Rc};

/// Messages retained between two drains (control slot excluded); overflow is a fault.
const INBOX_MESSAGES: usize = 32;

/// What an accepted batch asks the driver to do, in page order.
#[derive(Debug)]
pub(crate) enum Delivery {
    /// A typed action for the reducer (`Field`, `Key`, `Pointer`, `Resize`, ...).
    Ui(Ui),
    /// A DOM event to fire at the Dioxus element `el`; the view's closure maps it to an action.
    Fire {
        name: &'static str,
        el: usize,
        value: Option<String>,
        nonce: Option<String>,
    },
    Key {
        chord: crate::app::control::Chord,
        nonce: Option<String>,
    },
}

/// Field values first, then events in order (R2 M1).
pub(crate) fn deliver(fields: Vec<FieldValue>, events: Vec<Event>) -> Vec<Delivery> {
    let mut out = Vec::with_capacity(fields.len() + events.len());
    for FieldValue { field, value, edit } in fields {
        out.push(Delivery::Ui(Ui::Field {
            field: field.0,
            value: Rc::new(value),
            edit,
        }));
    }
    for event in events {
        out.push(match event {
            Event::Click { el, nonce } => Delivery::Fire {
                name: "click",
                el: el as usize,
                value: None,
                nonce,
            },
            Event::Change { el, value } => Delivery::Fire {
                name: "change",
                el: el as usize,
                value: Some(value),
                nonce: None,
            },
            Event::Focus { el } => Delivery::Fire {
                name: "focusin",
                el: el as usize,
                value: None,
                nonce: None,
            },
            Event::Key { chord, nonce } => Delivery::Key {
                chord: chord.0,
                nonce,
            },
            Event::Secret { form, value, .. } => Delivery::Ui(Ui::Secret { form, value }),
            Event::Pointer {
                phase,
                handle,
                x,
                y,
                over,
            } => Delivery::Ui(Ui::Pointer(Pointer {
                phase: phase.into(),
                handle: handle.0,
                x,
                y,
                over: over.map(|h| h.0),
            })),
        });
    }
    out
}
impl From<super::protocol::Reason> for Rejection {
    fn from(reason: super::protocol::Reason) -> Self {
        match reason {
            super::protocol::Reason::Limit => Self::Limit,
            super::protocol::Reason::Queue => Self::Queue,
        }
    }
}

/// Highest batch number applied. A batch is accepted once, and only if it is newer.
#[derive(Default, Debug)]
pub(crate) struct Consumed(u64);
impl Consumed {
    pub fn get(&self) -> u64 {
        self.0
    }
    pub fn accept(&mut self, batch: u64) -> bool {
        if batch > self.0 {
            self.0 = batch;
            true
        } else {
            false
        }
    }
}

/// Mailboxes: ACK/ready/fault in a separate slot, everything else in a bounded FIFO. `Field` is
/// latest-wins per (sequence, field); the status kinds are latest-wins; batches are never merged.
#[derive(Default)]
pub(crate) struct Inbox {
    forms: VecDeque<Message>,
    control: Option<Message>,
    notified: bool,
}
fn retained(message: &Message) -> usize {
    std::mem::size_of::<Message>()
        + match message {
            Message::Field { value, .. } => value.capacity(),
            Message::Ack { fields, events, .. } | Message::Events { fields, events, .. } => {
                fields.iter().map(|f| f.value.capacity()).sum::<usize>()
                    + events
                        .iter()
                        .map(|e| {
                            std::mem::size_of::<Event>()
                                + match e {
                                    Event::Change { value, .. } => value.capacity(),
                                    Event::Click {
                                        nonce: Some(nonce), ..
                                    }
                                    | Event::Key {
                                        nonce: Some(nonce), ..
                                    } => nonce.capacity(),
                                    Event::Secret { value, .. } => value.len(),
                                    _ => 0,
                                }
                        })
                        .sum::<usize>()
            }
            _ => 0,
        }
}
impl Inbox {
    /// Returns true when the consumer must be woken (first message since the last drain).
    pub(crate) fn push(&mut self, message: Message) -> bool {
        match &message {
            Message::Field {
                sequence, field, ..
            } => self.forms.retain(
                |old| !matches!(old,Message::Field{sequence:s,field:f,..} if s==sequence&&f==field),
            ),
            Message::InputRejected { reason } => self
                .forms
                .retain(|old| !matches!(old,Message::InputRejected{reason:r} if r==reason)),
            Message::Visibility { .. } => self
                .forms
                .retain(|old| !matches!(old, Message::Visibility { .. })),
            Message::Resize { .. } => self
                .forms
                .retain(|old| !matches!(old, Message::Resize { .. })),
            Message::Locale { .. } => self
                .forms
                .retain(|old| !matches!(old, Message::Locale { .. })),
            Message::StaleEvents { .. } => self
                .forms
                .retain(|old| !matches!(old, Message::StaleEvents { .. })),
            _ => {}
        }
        let queued = matches!(
            message,
            Message::Field { .. }
                | Message::Events { .. }
                | Message::Visibility { .. }
                | Message::Resize { .. }
                | Message::Locale { .. }
                | Message::InputRejected { .. }
                | Message::StaleEvents { .. }
        );
        if queued {
            let fits = self.forms.len() < INBOX_MESSAGES
                && self
                    .forms
                    .iter()
                    .map(retained)
                    .sum::<usize>()
                    .checked_add(retained(&message))
                    .is_some_and(|bytes| bytes <= INPUT_QUEUE_BYTES);
            if fits {
                self.forms.push_back(message);
            } else {
                self.control = Some(Message::Fault {});
            }
        } else if self.control.is_none() {
            self.control = Some(message);
        } else {
            self.control = Some(Message::Fault {});
        }
        !std::mem::replace(&mut self.notified, true)
    }
    pub(crate) fn drain(&mut self) -> impl Iterator<Item = Message> + '_ {
        self.notified = false;
        self.control.take().into_iter().chain(self.forms.drain(..))
    }
}

#[cfg(test)]
mod tests {
    use super::super::protocol::{Reason, decode};
    use super::*;
    use crate::limits::MESSAGE_BYTES as INPUT_BYTES;
    fn field(sequence: u64, name: &str, value: &str) -> Message {
        decode(
            &serde_json::json!({"kind":"field","sequence":sequence,"field":name,"value":value})
                .to_string(),
        )
        .unwrap()
    }
    fn events(sequence: u64, batch: u64) -> Message {
        decode(&serde_json::json!({"kind":"events","sequence":sequence,"batch":batch,"events":[{"t":"click","el":1}]}).to_string()).unwrap()
    }
    fn ack(sequence: u64) -> Message {
        decode(&serde_json::json!({"kind":"ack","sequence":sequence}).to_string()).unwrap()
    }
    #[test]
    fn a_batch_is_accepted_once_and_only_if_newer() {
        let mut consumed = Consumed::default();
        assert!(
            consumed.accept(1)
                && !consumed.accept(1)
                && !consumed.accept(0)
                && consumed.accept(5)
                && consumed.get() == 5
        );
    }
    #[test]
    fn deliveries_put_fields_before_events_in_page_order() {
        let Message::Events{fields,events,..}=decode(&serde_json::json!({"kind":"events","sequence":1,"batch":1,
            "fields":[{"field":"draft:a","value":"hi"}],"events":[{"t":"click","el":4},{"t":"key","chord":"Escape"},{"t":"focus","el":6},{"t":"change","el":7,"value":"v"}]}).to_string()).unwrap()else{panic!()};
        let out = deliver(fields, events);
        assert!(matches!(&out[0],Delivery::Ui(Ui::Field{value,..}) if value.as_str()=="hi"));
        assert!(matches!(
            &out[1],
            Delivery::Fire {
                name: "click",
                el: 4,
                value: None,
                nonce: None
            }
        ));
        assert!(matches!(&out[2], Delivery::Key { nonce: None, .. }));
        assert!(matches!(
            &out[3],
            Delivery::Fire {
                name: "focusin",
                el: 6,
                ..
            }
        ));
        assert!(matches!(&out[4],Delivery::Fire{name:"change",el:7,value:Some(v),..} if v=="v"));
    }
    #[test]
    fn a_key_is_delivered_as_one_typed_action_in_page_order_and_counted_in_the_retained_bytes() {
        let Message::Events{fields,events,..}=decode(&serde_json::json!({"kind":"events","sequence":1,"batch":1,"events":[{"t":"click","el":4},{"t":"secret","el":5,"form":9,"value":"nonsecret fixture"}]}).to_string()).unwrap()else{panic!()};
        let message = Message::Events {
            sequence: 1,
            batch: 1,
            fields: Vec::new(),
            events,
        };
        let held = retained(&message);
        assert!(held >= 17 + 2 * std::mem::size_of::<Event>());
        let Message::Events { events, .. } = message else {
            panic!()
        };
        let out = deliver(fields, events);
        assert!(
            matches!(&out[0], Delivery::Fire { name: "click", .. })
                && matches!(&out[1],Delivery::Ui(Ui::Secret{form:9,value}) if value.len()==17)
        );
        assert!(!format!("{out:?}").contains("fixture"));
    }
    #[test]
    fn ack_has_a_separate_mailbox_and_overflow_fails_closed() {
        let mut inbox = Inbox::default();
        for n in 0..32 {
            inbox.push(field(1, &format!("draft:{n}"), "x"));
        }
        inbox.push(ack(1));
        let mut messages = inbox.drain();
        assert!(matches!(
            messages.next(),
            Some(Message::Ack { sequence: 1, .. })
        ));
        assert_eq!(messages.count(), 32);
        for n in 0..33 {
            inbox.push(field(1, &format!("draft:{n}"), "x"));
        }
        assert!(matches!(inbox.drain().next(), Some(Message::Fault {})));
        let mut inbox = Inbox::default();
        inbox.push(ack(1));
        inbox.push(ack(2));
        assert!(
            matches!(inbox.drain().next(), Some(Message::Fault {})),
            "two control messages fail closed"
        );
    }
    #[test]
    fn typing_is_latest_wins_per_field_and_batches_are_never_merged() {
        let mut inbox = Inbox::default();
        for sequence in 1..=2 {
            for _ in 0..100 {
                inbox.push(field(sequence, "draft:a", "x"));
            }
        }
        inbox.push(events(2, 1));
        inbox.push(field(2, "draft:a", "latest"));
        inbox.push(events(2, 2));
        inbox.push(field(2, "command-chat", "c"));
        let messages = inbox.drain().collect::<Vec<_>>();
        // The coalesced field keeps its true position: the older value is gone, the latest follows
        // the batch it was typed after (a batch carries its own field snapshot).
        assert_eq!(messages.len(), 5);
        assert!(
            matches!(&messages[0], Message::Field { sequence: 1, .. })
                && matches!(&messages[1], Message::Events { batch: 1, .. })
        );
        assert!(matches!(&messages[2],Message::Field{sequence:2,value,..} if value=="latest"));
        assert!(
            matches!(&messages[3], Message::Events { batch: 2, .. })
                && matches!(&messages[4], Message::Field { sequence: 2, .. })
        );
    }
    #[test]
    fn status_kinds_are_latest_wins_and_aggregate_bytes_reject_before_the_count() {
        let mut inbox = Inbox::default();
        for width in 0..100 {
            inbox.push(
                decode(&serde_json::json!({"kind":"resize","width":width,"height":1}).to_string())
                    .unwrap(),
            );
        }
        inbox.push(Message::InputRejected {
            reason: Reason::Limit,
        });
        inbox.push(Message::InputRejected {
            reason: Reason::Limit,
        });
        inbox.push(Message::InputRejected {
            reason: Reason::Queue,
        });
        assert_eq!(inbox.drain().count(), 3);
        for n in 0..8 {
            inbox.push(field(1, &format!("draft:{n}"), &"x".repeat(INPUT_BYTES)));
        }
        assert!(matches!(inbox.drain().next(), Some(Message::Fault {})));
    }
}
