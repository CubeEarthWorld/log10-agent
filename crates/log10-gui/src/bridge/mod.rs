//! Bridge (design R2 M1/M3/M6): the render protocol state machine between the Rust VirtualDom
//! driver and the page. It owns the frame sequence, the exact ACK and its 5 s deadline, the
//! exactly-once batch rule, and the `values` object of every frame (fields, `consumed`, focus
//! request, key interception). It holds no Dioxus state: the driver renders the edits and calls
//! `Link::script`. The driver is `shell.rs`.
pub(crate) mod fields;
pub(crate) mod fifo;
pub(crate) mod protocol;

use self::fifo::{Consumed, Delivery, deliver};
use self::protocol::{Event, FieldValue, Message};
use crate::app::action::Ui;
use crate::app::control::Chord;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    rc::Rc,
    time::{Duration, Instant},
};

/// Largest edit buffer of one frame.
const FRAME_BYTES: usize = 64 * 1024;
/// Bytes a transport may add around frame arguments; frame plus wrapper stays within 1 MiB.
pub(crate) const FRAME_WRAPPER: usize = 32;
pub(crate) const ACK_TIMEOUT: Duration = Duration::from_secs(5);
/// Chords the page intercepts at once.
pub(crate) const MAX_KEYS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Cold,
    Ready(u64),
    Flight(u64, Instant),
    Closed,
}

/// The object after the edits in `__log10Edits(sequence, edits, values)`.
#[derive(Serialize)]
struct Values<'a> {
    fields: BTreeMap<&'a str, Option<&'a str>>,
    rejected: BTreeMap<&'a str, u64>,
    /// Newest page edit per field that Rust took in; the page keeps its own text only past it.
    applied: BTreeMap<&'a str, u64>,
    /// Highest page batch applied; the page drops everything up to it and resends the rest.
    consumed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    focus: Option<Focus<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keys: Option<&'a [String]>,
}
#[derive(Serialize)]
struct Focus<'a> {
    key: &'a str,
    req: u32,
}

pub(crate) struct Link {
    state: State,
    dirty: bool,
    consumed: Consumed,
    /// Owner-held field values; the driver calls `fields.sync(..)` before each frame.
    pub(crate) fields: fields::Outbox,
    keys: Vec<String>,
    keys_sent: Option<Vec<String>>,
    focus: Option<(String, u32)>,
}
impl Link {
    pub(crate) fn new() -> Self {
        Self {
            state: State::Cold,
            dirty: true,
            consumed: Consumed::default(),
            fields: fields::Outbox::default(),
            keys: Vec::new(),
            keys_sent: None,
            focus: None,
        }
    }
    /// A frame is wanted: something changed since the last one (or the person's batch needs its echo).
    pub(crate) fn dirty(&self) -> bool {
        self.dirty
            || self.fields.unsent()
            || self.focus.is_some()
            || self.keys_sent.as_ref() != Some(&self.keys)
    }
    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }
    pub(crate) fn deadline(&self) -> Option<Instant> {
        match self.state {
            State::Flight(_, deadline) => Some(deadline),
            _ => None,
        }
    }
    pub(crate) fn acknowledged(&self) -> bool {
        matches!(self.state,State::Ready(sequence) if sequence>0)
    }
    #[cfg(test)]
    pub(crate) fn closed(&self) -> bool {
        self.state == State::Closed
    }
    #[cfg(test)]
    pub(crate) fn consumed(&self) -> u64 {
        self.consumed.get()
    }
    /// The chords the page `preventDefault`s and reports (only sent when they change).
    pub(crate) fn set_keys(&mut self, chords: &[Chord]) -> Result<(), String> {
        if chords.len() > MAX_KEYS {
            return Err("display keys exceed limit".into());
        }
        self.keys = chords.iter().map(Chord::to_attr).collect();
        Ok(())
    }
    /// Ask the page to focus `[data-focus=key]` after the next frame; the latest request wins.
    pub(crate) fn reject_field(&mut self, field: &crate::app::control::FieldId, edit: u64) {
        self.fields.reject(field, edit);
        self.dirty = true;
    }
    pub(crate) fn request_focus(&mut self, key: String, req: u32) {
        self.focus = Some((key, req));
    }

    pub(crate) fn check_deadline(&mut self, now: Instant) -> Result<(), String> {
        if matches!(self.state,State::Flight(_,deadline) if now>=deadline) {
            self.state = State::Closed;
            return Err("display acknowledgement timed out".into());
        }
        Ok(())
    }
    /// One decoded page message. Returns what to deliver, in order. Stale `Events`/`Field`
    /// (not for the current Ready sequence) are ignored: the page resends after the next frame.
    pub(crate) fn message(
        &mut self,
        message: Message,
        now: Instant,
    ) -> Result<Vec<Delivery>, String> {
        self.check_deadline(now)?;
        Ok(match message {
            Message::Ready {} if self.state == State::Cold => {
                self.state = State::Ready(0);
                Vec::new()
            }
            Message::Ack {
                sequence,
                batch,
                fields,
                events,
            } if matches!(self.state,State::Flight(expected,_) if expected==sequence) => {
                self.state = State::Ready(sequence);
                match batch {
                    Some(batch) => self.accept(batch, fields, events),
                    None => Vec::new(),
                }
            }
            Message::Events {
                sequence,
                batch,
                fields,
                events,
            } => {
                if self.state == State::Ready(sequence) {
                    self.accept(batch, fields, events)
                } else {
                    Vec::new()
                }
            }
            Message::Field {
                sequence,
                field,
                value,
                edit,
            } => {
                if self.state == State::Ready(sequence) {
                    self.dirty = true;
                    self.fields.applied(&field.0, edit);
                    vec![Delivery::Ui(Ui::Field {
                        field: field.0,
                        value: Rc::new(value),
                        edit,
                    })]
                } else {
                    Vec::new()
                }
            }
            Message::Resize { width, height } => vec![Delivery::Ui(Ui::Resize { width, height })],
            Message::Visibility { hidden } => vec![Delivery::Ui(Ui::Visibility { hidden })],
            Message::Locale { tag } => vec![Delivery::Ui(Ui::Locale { tag: tag.into() })],
            Message::StaleEvents { count } => vec![Delivery::Ui(Ui::StaleEvents(count))],
            Message::InputRejected { reason } => vec![Delivery::Ui(Ui::Rejected(reason.into()))],
            Message::MutationFault { code, line, column } => {
                self.state = State::Closed;
                return Err(format!(
                    "display mutation failed: {code:?} at bundled asset line {line:?} column {column:?}"
                ));
            }
            _ => {
                self.state = State::Closed;
                return Err("display protocol failed".into());
            }
        })
    }
    /// Exactly-once: a batch is applied only if newer than `consumed`. It always yields a frame
    /// (even without edits) so the page learns `consumed` and drops what it sent.
    fn accept(&mut self, batch: u64, fields: Vec<FieldValue>, events: Vec<Event>) -> Vec<Delivery> {
        if !self.consumed.accept(batch) {
            return Vec::new();
        }
        self.dirty = true;
        let out = deliver(fields, events);
        for delivery in &out {
            if let Delivery::Ui(Ui::Field { field, edit, .. }) = delivery {
                self.fields.applied(field, *edit);
            }
        }
        out
    }

    /// `Some(next sequence)` when a frame may be produced now (Ready and the page applied the last).
    pub(crate) fn ready(&mut self, now: Instant) -> Result<Option<u64>, String> {
        self.check_deadline(now)?;
        match self.state {
            State::Ready(sequence) => Ok(Some(
                sequence
                    .checked_add(1)
                    .ok_or("display sequence exhausted")?,
            )),
            _ => Ok(None),
        }
    }
    /// The frame arguments `sequence,edits,values` for `edits` rendered after `ready`: native wraps
    /// them in `window.__log10Edits(...)`, the browser stream in one `[...]` NDJSON line.
    pub(crate) fn script(&mut self, now: Instant, edits: &[u8]) -> Result<String, String> {
        let State::Ready(current) = self.state else {
            return Err("display frame without ready state".into());
        };
        if edits.len() > FRAME_BYTES {
            self.state = State::Closed;
            return Err("display edits exceed limit".into());
        }
        let sequence = current.checked_add(1).ok_or("display sequence exhausted")?;
        let owned = self.fields.take();
        let fields = owned
            .iter()
            .map(|(name, text, ..)| (name.as_str(), text.as_ref().map(|text| text.as_str())))
            .collect();
        let send_keys = self.keys_sent.as_ref() != Some(&self.keys);
        let focus = self.focus.take();
        let values = serde_json::to_string(&Values {
            rejected: owned
                .iter()
                .filter_map(|(name, _, edit, _)| edit.map(|edit| (name.as_str(), edit)))
                .collect(),
            applied: owned
                .iter()
                .filter_map(|(name, _, _, edit)| edit.map(|edit| (name.as_str(), edit)))
                .collect(),
            fields,
            consumed: self.consumed.get(),
            focus: focus.as_ref().map(|(key, req)| Focus { key, req: *req }),
            keys: send_keys.then_some(self.keys.as_slice()),
        })
        .map_err(|_| "display form serialization failed")?;
        if send_keys {
            self.keys_sent = Some(self.keys.clone());
        }
        let script = format!(
            "{sequence},\"{}\",{values}",
            base64::display::Base64Display::new(edits, &base64::engine::general_purpose::STANDARD)
        );
        if script.len() + FRAME_WRAPPER > crate::compat::RPC_QUEUE_BYTES {
            self.state = State::Closed;
            return Err("display script exceeds limit".into());
        }
        self.dirty = false;
        self.state = State::Flight(sequence, now + ACK_TIMEOUT);
        Ok(script)
    }
}

/// Fire a delivered DOM event into the VirtualDom (the view's closure turns it into an action).
pub(crate) fn fire(
    runtime: &Rc<dioxus::core::Runtime>,
    name: &str,
    el: usize,
    value: Option<String>,
) {
    use dioxus_html::{EventData, SerializedFocusData, SerializedFormData, SerializedMouseData};
    let data = match name {
        "click" => EventData::Mouse(SerializedMouseData::default()),
        "focusin" => EventData::Focus(SerializedFocusData::default()),
        _ => EventData::Form(SerializedFormData::new(
            value.unwrap_or_default(),
            Vec::new(),
        )),
    };
    runtime.handle_event(
        name,
        dioxus::core::Event::new(data.into_any(), true),
        dioxus::core::ElementId(el),
    );
}

#[cfg(test)]
mod tests {
    use super::protocol::decode;
    use super::*;
    use serde_json::json;
    fn msg(value: serde_json::Value) -> Message {
        decode(&value.to_string()).unwrap()
    }
    fn started(now: Instant) -> Link {
        let mut link = Link::new();
        link.message(Message::Ready {}, now).unwrap();
        link
    }
    fn frame(link: &mut Link, now: Instant) -> u64 {
        link.ready(now).unwrap().unwrap();
        link.script(now, &[]).unwrap();
        match link.state {
            State::Flight(n, _) => n,
            _ => panic!("flight"),
        }
    }
    #[test]
    fn only_exact_ack_advances_and_absent_ack_times_out() {
        let now = Instant::now();
        let mut link = Link::new();
        assert!(link.ready(now).unwrap().is_none());
        link.message(Message::Ready {}, now).unwrap();
        assert_eq!(frame(&mut link, now), 1);
        assert!(link.ready(now).unwrap().is_none(), "one frame in flight");
        assert!(
            link.message(msg(json!({"kind":"ack","sequence":2})), now)
                .is_err()
        );
        let mut link = started(now);
        frame(&mut link, now);
        assert!(link.check_deadline(now + ACK_TIMEOUT).is_err() && link.closed());
        let mut link = started(now);
        frame(&mut link, now);
        link.message(msg(json!({"kind":"ack","sequence":1})), now)
            .unwrap();
        assert!(
            link.message(msg(json!({"kind":"ack","sequence":1})), now)
                .is_err(),
            "duplicate ack closes the display"
        );
        assert!(
            Link::new()
                .message(msg(json!({"kind":"ack","sequence":1})), now)
                .is_err(),
            "ack before ready"
        );
    }
    #[test]
    fn a_batch_is_delivered_once_ordered_and_always_asks_for_a_frame() {
        let now = Instant::now();
        let mut link = started(now);
        frame(&mut link, now);
        let ack = json!({"kind":"ack","sequence":1,"batch":1,"fields":[{"field":"draft:a","value":"v"}],"events":[{"t":"click","el":3},{"t":"key","chord":"Escape"}]});
        let out = link.message(msg(ack), now).unwrap();
        assert_eq!(out.len(), 3);
        assert!(
            matches!(&out[0], Delivery::Ui(Ui::Field { .. }))
                && matches!(
                    &out[1],
                    Delivery::Fire {
                        name: "click",
                        el: 3,
                        ..
                    }
                )
                && matches!(&out[2], Delivery::Key { .. })
        );
        assert_eq!(link.consumed(), 1);
        let script = link.script(now, &[]).unwrap();
        assert!(script.contains("\"consumed\":1"), "{script}");
        link.message(msg(json!({"kind":"ack","sequence":2})), now)
            .unwrap();
        // The same batch again (or an older one) is never delivered twice.
        assert!(
            link.message(
                msg(
                    json!({"kind":"events","sequence":2,"batch":1,"events":[{"t":"click","el":3}]})
                ),
                now
            )
            .unwrap()
            .is_empty()
        );
        let again = link
            .message(
                msg(json!({"kind":"events","sequence":2,"batch":2,"events":[]})),
                now,
            )
            .unwrap();
        assert!(
            again.is_empty() && link.dirty(),
            "an empty batch still yields a frame"
        );
    }
    #[test]
    fn events_for_a_frame_in_flight_or_an_old_sequence_are_ignored_and_not_consumed() {
        let now = Instant::now();
        let mut link = started(now);
        frame(&mut link, now);
        let ignored = link
            .message(
                msg(
                    json!({"kind":"events","sequence":0,"batch":5,"events":[{"t":"click","el":1}]}),
                ),
                now,
            )
            .unwrap();
        assert!(
            ignored.is_empty() && link.consumed() == 0,
            "Flight: the page resends after applying the frame"
        );
        let out = link
            .message(
                msg(json!({"kind":"ack","sequence":1,"batch":6,"events":[{"t":"click","el":1}]})),
                now,
            )
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(link.consumed(), 6);
        assert!(
            link.message(
                msg(json!({"kind":"field","sequence":0,"field":"draft:a","value":"old"})),
                now
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            link.message(
                msg(json!({"kind":"field","sequence":1,"field":"draft:a","value":"new"})),
                now
            )
            .unwrap()
            .len(),
            1
        );
    }
    #[test]
    fn stop_clicked_while_frames_stream_every_16ms_is_delivered_100_of_100() {
        // The page resolves ids after each applied frame and sends them with that ACK; Rust frames
        // every round. A click is never dropped and never delivered twice.
        let now = Instant::now();
        let mut link = started(now);
        let mut delivered = 0;
        let mut batch = 0;
        for round in 0..100u64 {
            let sequence = frame(&mut link, now + Duration::from_millis(16 * round));
            batch += 1;
            let out=link.message(msg(json!({"kind":"ack","sequence":sequence,"batch":batch,"events":[{"t":"click","el":9}]})),now+Duration::from_millis(16*round)).unwrap();
            delivered += out
                .iter()
                .filter(|d| matches!(d, Delivery::Fire { el: 9, .. }))
                .count();
        }
        assert_eq!(delivered, 100);
    }
    #[test]
    fn values_carry_changed_fields_consumed_focus_and_keys_only_when_they_change() {
        let now = Instant::now();
        let mut link = started(now);
        link.set_keys(&[
            Chord::parse("Escape").unwrap(),
            Chord::parse("Ctrl+K").unwrap(),
        ])
        .unwrap();
        link.request_focus("Send(SessionKey(\"a\"))".into(), 3);
        let owner = Rc::new("hello".to_owned());
        link.fields
            .sync([(crate::app::control::FieldId::FolderPath, owner.clone())])
            .unwrap();
        let first = link.script(now, &[1, 2, 3]).unwrap();
        assert!(first.starts_with("1,\"AQID\",{"), "{first}");
        let values: serde_json::Value =
            serde_json::from_str(&first[first.find('{').unwrap()..]).unwrap();
        assert_eq!(values["fields"]["folder-path"], "hello");
        assert_eq!(values["consumed"], 0);
        assert_eq!(
            values["focus"],
            json!({"key":"Send(SessionKey(\"a\"))","req":3})
        );
        assert_eq!(values["keys"], json!(["Escape", "Ctrl+K"]));
        link.message(msg(json!({"kind":"ack","sequence":1})), now)
            .unwrap();
        link.fields
            .sync([(crate::app::control::FieldId::FolderPath, owner)])
            .unwrap();
        let second = link.script(now, &[]).unwrap();
        let values: serde_json::Value =
            serde_json::from_str(&second[second.find('{').unwrap()..]).unwrap();
        assert!(
            values["fields"].as_object().unwrap().is_empty()
                && values.get("focus").is_none()
                && values.get("keys").is_none()
        );
        assert!(
            link.set_keys(&vec![Chord::parse("a").unwrap(); MAX_KEYS + 1])
                .is_err()
        );
    }
    #[test]
    fn frames_are_bounded_and_script_needs_a_ready_state() {
        let now = Instant::now();
        let mut link = Link::new();
        assert!(link.script(now, &[]).is_err());
        let mut link = started(now);
        assert!(link.script(now, &vec![0; FRAME_BYTES + 1]).is_err() && link.closed());
        let mut link = started(now);
        let owner = Rc::new("\0".repeat(crate::limits::MESSAGE_BYTES));
        link.fields
            .sync([(crate::app::control::FieldId::CommandChat, owner)])
            .unwrap();
        let script = link.script(now, &vec![0; FRAME_BYTES]).unwrap();
        assert!(script.len() + FRAME_WRAPPER <= crate::compat::RPC_QUEUE_BYTES);
    }
    #[test]
    fn status_messages_become_typed_actions_and_faults_close() {
        let now = Instant::now();
        let mut link = started(now);
        let out = link
            .message(msg(json!({"kind":"resize","width":3.0,"height":4.0})), now)
            .unwrap();
        assert!(matches!(&out[0], Delivery::Ui(Ui::Resize { .. })));
        let out = link
            .message(msg(json!({"kind":"input_rejected","reason":"queue"})), now)
            .unwrap();
        assert!(matches!(
            &out[0],
            Delivery::Ui(Ui::Rejected(crate::app::action::Rejection::Queue))
        ));
        assert!(
            link.message(
                msg(json!({"kind":"mutation_fault","code":"type","line":1,"column":2})),
                now
            )
            .is_err()
                && link.closed()
        );
        let mut link = started(now);
        assert!(link.message(Message::Fault {}, now).is_err());
    }
}
