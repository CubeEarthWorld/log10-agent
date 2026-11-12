//! The closed page -> Rust protocol (design R2 M1/M3). Every message is a serde enum with
//! `deny_unknown_fields`; element, field, handle and chord texts are parsed here, so nothing
//! downstream sees an unvalidated string. Both transports share these size limits.
use crate::app::action::PointerPhase;
use crate::app::control::{Chord, DragHandle, FieldId};
use crate::app::secret::Secret;
use crate::limits::{
    CONTROL_BYTES, FIFO_EVENTS, INPUT_FRAME_BYTES, MESSAGE_BYTES as INPUT_BYTES, SECRET_BYTES,
};
use serde::Deserialize;

/// Field values one batch may carry (dirty fields at send time) and their summed decoded bytes.
pub(crate) const BATCH_FIELDS: usize = 4;
/// A `<select>` value.
pub(crate) const CHANGE_BYTES: usize = 1024;

macro_rules! parsed {
    ($name:ident,$ty:ty,$parse:path) => {
        #[derive(Debug, Clone, PartialEq)]
        pub(crate) struct $name(pub $ty);
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = String::deserialize(d)?;
                $parse(&text)
                    .map(Self)
                    .ok_or_else(|| serde::de::Error::custom(concat!("invalid ", stringify!($name))))
            }
        }
    };
}
parsed!(FieldIn, FieldId, FieldId::parse);
parsed!(HandleIn, DragHandle, DragHandle::parse);
parsed!(ChordIn, Chord, Chord::parse);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}
impl From<Phase> for PointerPhase {
    fn from(phase: Phase) -> Self {
        match phase {
            Phase::Down => Self::Down,
            Phase::Move => Self::Move,
            Phase::Up => Self::Up,
            Phase::Cancel => Self::Cancel,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Reason {
    Limit,
    Queue,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScriptError {
    Type,
    Range,
    Reference,
    Other,
}

/// One user event of the page FIFO. `el` is the `data-dioxus-id` resolved by the page right after
/// a frame was applied; Rust fires the matching Dioxus event so the view's closure maps it to a
/// typed action.
#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Event {
    Click {
        el: u32,
        #[serde(default)]
        nonce: Option<String>,
    },
    Change {
        el: u32,
        value: String,
    },
    Key {
        chord: ChordIn,
        #[serde(default)]
        nonce: Option<String>,
    },
    Pointer {
        phase: Phase,
        handle: HandleIn,
        x: f64,
        y: f64,
        #[serde(default)]
        over: Option<HandleIn>,
    },
    Focus {
        el: u32,
    },
    /// The key field submitted once: the form it was typed in and the value (D-G21). `el` is the field, so a form closed before delivery is dropped as stale.
    Secret {
        #[serde(rename = "el")]
        _el: u32,
        form: u64,
        value: Secret,
    },
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FieldValue {
    pub field: FieldIn,
    pub value: String,
    #[serde(default)]
    pub edit: u64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Message {
    BrowserLayout {
        views: Vec<BrowserBounds>,
    },
    Ready {},
    /// OS language tag (`navigator.language`), at most 35 bytes.
    Locale {
        tag: String,
    },
    /// The measured CSS size of the desktop element.
    Resize {
        width: f64,
        height: f64,
    },
    Visibility {
        hidden: bool,
    },
    /// The frame `sequence` was applied. `batch` (with its fields and events) rides along.
    Ack {
        sequence: u64,
        batch: Option<u64>,
        #[serde(default)]
        fields: Vec<FieldValue>,
        #[serde(default)]
        events: Vec<Event>,
    },
    /// Events while no frame is pending: same batch contract as `Ack`.
    Events {
        sequence: u64,
        batch: u64,
        #[serde(default)]
        fields: Vec<FieldValue>,
        events: Vec<Event>,
    },
    /// Typing: the latest value of one declared field (latest wins per field and sequence).
    Field {
        sequence: u64,
        field: FieldIn,
        value: String,
        #[serde(default)]
        edit: u64,
    },
    InputRejected {
        reason: Reason,
    },
    /// Queued events whose node left the DOM before delivery.
    StaleEvents {
        count: u32,
    },
    MutationFault {
        code: ScriptError,
        line: Option<u32>,
        column: Option<u32>,
    },
    Fault {},
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BrowserBounds {
    pub session: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub revision: u32,
}

/// A key frame is a text frame: its worst-case JSON escaping is larger than one control.
fn has_secret(events: &[Event]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, Event::Secret { .. }))
}
fn finite(value: f64) -> bool {
    value.is_finite() && value.abs() <= 1e7
}
fn check_batch(fields: &[FieldValue], events: &[Event]) -> Result<(), String> {
    if fields.len() > BATCH_FIELDS || events.len() > FIFO_EVENTS {
        return Err("display batch exceeds limit".into());
    }
    let mut bytes = 0usize;
    for (at, field) in fields.iter().enumerate() {
        if fields[..at].iter().any(|old| old.field == field.field) {
            return Err("duplicate display field".into());
        }
        bytes += field.value.len();
    }
    if bytes > INPUT_BYTES {
        return Err("display input exceeds limit".into());
    }
    for event in events {
        match event {
            Event::Click {
                nonce: Some(nonce), ..
            }
            | Event::Key {
                nonce: Some(nonce), ..
            } if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) => {
                return Err("invalid approval nonce".into());
            }
            Event::Change { value, .. } if value.len() > CHANGE_BYTES => {
                return Err("display value exceeds limit".into());
            }
            Event::Secret { value, .. } if value.len() == 0 || value.len() > SECRET_BYTES => {
                return Err("display secret exceeds limit".into());
            }
            Event::Pointer { x, y, .. } if !finite(*x) || !finite(*y) => {
                return Err("invalid pointer".into());
            }
            _ => {}
        }
    }
    Ok(())
}

/// Strict, bounded decode: duplicate keys, unknown kinds or fields, oversize input and invalid
/// element, field, handle or chord texts are all errors.
pub(crate) fn decode(bytes: &str) -> Result<Message, String> {
    if bytes.len() > INPUT_FRAME_BYTES {
        return Err("display event exceeds limit".into());
    }
    let value = crate::compat::parse_json_strict(bytes).map_err(|_| "invalid display event")?;
    let message: Message = serde_json::from_value(value).map_err(|_| "unknown display event")?;
    let mut text = false;
    match &message {
        Message::BrowserLayout { views }
            if views.len() > 16
                || views.iter().any(|v| {
                    super::super::app::control::SessionKey::new(&v.session).is_none()
                        || ![v.x, v.y, v.width, v.height].into_iter().all(finite)
                        || v.width < 0.
                        || v.height < 0.
                }) =>
        {
            return Err("invalid browser layout".into());
        }
        Message::Locale { tag } if tag.len() > 35 => {
            return Err("display locale exceeds limit".into());
        }
        Message::Resize { width, height }
            if !finite(*width) || !finite(*height) || *width < 0. || *height < 0. =>
        {
            return Err("invalid display size".into());
        }
        Message::Field { value, .. } => {
            if value.len() > INPUT_BYTES {
                return Err("display input exceeds limit".into());
            }
            text = true;
        }
        Message::Ack {
            batch,
            fields,
            events,
            ..
        } => {
            if batch.is_none() && (!fields.is_empty() || !events.is_empty()) {
                return Err("display batch without number".into());
            }
            check_batch(fields, events)?;
            text = !fields.is_empty() || has_secret(events);
        }
        Message::Events { fields, events, .. } => {
            check_batch(fields, events)?;
            text = !fields.is_empty() || has_secret(events);
        }
        Message::StaleEvents { count } if *count as usize > FIFO_EVENTS => {
            return Err("display stale count exceeds limit".into());
        }
        _ => {}
    }
    if !text && bytes.len() > CONTROL_BYTES {
        return Err("display control exceeds limit".into());
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn page_events_cannot_select_the_native_input_source() {
        let event = json!({"kind":"events","sequence":1,"batch":1,"events":[{"t":"click","el":7}]});
        assert!(decode(&event.to_string()).is_ok());
        let mut source = event.clone();
        source["source"] = json!("gui");
        assert!(decode(&source.to_string()).is_err());
        let mut nested = event.clone();
        nested["events"][0]["source"] = json!("gui");
        assert!(decode(&nested.to_string()).is_err());
        let mut proof = event;
        proof["events"][0]["human"] = json!(true);
        assert!(decode(&proof.to_string()).is_err());
    }
    #[test]
    fn closed_events_reject_duplicates_unknown_names_and_oversize_utf8() {
        for wire in [r#"{"kind":"ack","sequence":1,"sequence":2}"#.to_owned(),r#"{"kind":"allow"}"#.into(),
            r#"{"kind":"form","sequence":1,"element":3,"name":"input","value":"x"}"#.into(),
            r#"{"kind":"ack","sequence":1,"extra":1}"#.into(),
            r#"{"kind":"events","sequence":1,"batch":1,"events":[{"t":"hover","el":1}]}"#.into(),
            r#"{"kind":"events","sequence":1,"batch":1,"events":[{"t":"click","el":-1}]}"#.into(),
            r#"{"kind":"field","sequence":1,"field":"theme","value":"x"}"#.into(),
            r#"{"kind":"input_rejected","reason":"other"}"#.into(),
            json!({"kind":"field","sequence":1,"field":"command-chat","value":"界".repeat(INPUT_BYTES/3+1)}).to_string()]{
            assert!(decode(&wire).is_err(),"{wire}");
        }
    }
    #[test]
    fn events_are_parsed_into_typed_values() {
        let wire=json!({"kind":"events","sequence":3,"batch":7,"fields":[{"field":"draft:3f1a","value":"hi"}],"events":[
            {"t":"click","el":4},{"t":"change","el":5,"value":"dark"},{"t":"key","chord":"Ctrl+Enter"},
            {"t":"pointer","phase":"move","handle":"split:ab","x":1.5,"y":2.0},{"t":"focus","el":9}]}).to_string();
        let Message::Events {
            sequence: 3,
            batch: 7,
            fields,
            events,
        } = decode(&wire).unwrap()
        else {
            panic!("events")
        };
        assert_eq!(fields[0].field.0.to_attr(), "draft:3f1a");
        assert_eq!(events.len(), 5);
        assert!(matches!(&events[2],Event::Key{chord,..} if chord.0.ctrl&&&*chord.0.key=="Enter"));
        assert!(matches!(
            &events[3],
            Event::Pointer {
                phase: Phase::Move,
                ..
            }
        ));
    }
    #[test]
    fn invalid_texts_limits_and_numberless_batches_are_errors() {
        for wire in [
            json!({"kind":"events","sequence":1,"batch":1,"events":[{"t":"key","chord":"Foo+Enter"}]}),
            json!({"kind":"events","sequence":1,"batch":1,"events":[{"t":"pointer","phase":"down","handle":"tab:1","x":0,"y":0}]}),
            json!({"kind":"events","sequence":1,"batch":1,"events":[{"t":"change","el":1,"value":"x".repeat(CHANGE_BYTES+1)}]}),
            json!({"kind":"events","sequence":1,"batch":1,"events":(0..=FIFO_EVENTS).map(|el|json!({"t":"click","el":el})).collect::<Vec<_>>()}),
            json!({"kind":"events","sequence":1,"batch":1,"fields":[{"field":"folder-path","value":"a"},{"field":"folder-path","value":"b"}],"events":[]}),
            json!({"kind":"events","sequence":1,"batch":1,"fields":[{"field":"folder-path","value":"a".repeat(INPUT_BYTES)},{"field":"command-chat","value":"b"}],"events":[]}),
            json!({"kind":"ack","sequence":1,"events":[{"t":"click","el":1}]}),
            json!({"kind":"locale","tag":"x".repeat(36)}),
            json!({"kind":"resize","width":-1.0,"height":2.0}),
            json!({"kind":"stale_events","count":FIFO_EVENTS+1}),
        ] {
            assert!(decode(&wire.to_string()).is_err(), "{wire}");
        }
        assert!(decode(&json!({"kind":"ack","sequence":1}).to_string()).is_ok());
        assert!(decode(&json!({"kind":"events","sequence":1,"batch":2,"events":(0..FIFO_EVENTS).map(|el|json!({"t":"click","el":el})).collect::<Vec<_>>()}).to_string()).is_ok());
    }
    #[test]
    fn a_key_event_is_bounded_never_printed_and_never_a_declared_field() {
        let wire = |value: &str| {
            json!({"kind":"events","sequence":1,"batch":1,"events":[{"t":"secret","el":3,"form":7,"value":value}]}).to_string()
        };
        let Message::Events { events, .. } = decode(&wire("nonsecret fixture")).unwrap() else {
            panic!("events")
        };
        assert!(matches!(&events[0],Event::Secret{form:7,value,..} if value.len()==17));
        assert!(
            !format!("{events:?}").contains("fixture"),
            "the key is redacted in every debug print"
        );
        assert!(
            decode(&wire("")).is_err() && decode(&wire(&"x".repeat(SECRET_BYTES + 1))).is_err()
        );
        assert!(
            decode(&wire(&"\0".repeat(SECRET_BYTES))).is_ok(),
            "the worst-case escaped key is a text frame, not a control"
        );
        assert!(decode(r#"{"kind":"events","sequence":1,"batch":1,"events":[{"t":"secret","el":3,"form":7,"value":"x","extra":1}]}"#).is_err());
        assert!(decode(r#"{"kind":"events","sequence":1,"batch":1,"events":[{"t":"secret","el":3,"value":"x"}]}"#).is_err(),"a key names its form");
        assert!(
            decode(&json!({"kind":"field","sequence":1,"field":"key","value":"x"}).to_string())
                .is_err(),
            "no declared field carries a key"
        );
        assert!(
            include_str!("../../web/input-limits.mjs")
                .contains(&format!("SECRET_BYTES={SECRET_BYTES};"))
        );
    }
    #[test]
    fn maximum_escaped_input_and_shared_js_limit_agree() {
        assert!(
            include_str!("../../web/input-limits.mjs")
                .contains(&format!("INPUT_BYTES={INPUT_BYTES};"))
        );
        let wire =
            json!({"kind":"field","sequence":1,"field":"draft:a","value":"\0".repeat(INPUT_BYTES)})
                .to_string();
        assert!(wire.len() > 6 * INPUT_BYTES && decode(&wire).is_ok());
        let batch=json!({"kind":"ack","sequence":1,"batch":1,"fields":[{"field":"draft:a","value":"\0".repeat(INPUT_BYTES)}]}).to_string();
        assert!(decode(&batch).is_ok());
    }
    #[test]
    fn browser_bounds_are_bounded_session_owned_display_data() {
        let view = json!({"session":"1a","revision":1,"x":10,"y":20,"width":400,"height":600});
        assert!(
            decode(&json!({"kind":"browser_layout","views":[view.clone()]}).to_string()).is_ok()
        );
        for bad in [
            json!({"kind":"browser_layout","views":vec![view.clone();17]}),
            json!({"kind":"browser_layout","views":[{"session":"1a","revision":1,"x":0,"y":0,"width":-1,"height":10}]}),
            json!({"kind":"browser_layout","views":[{"session":"","revision":1,"x":0,"y":0,"width":10,"height":10}]}),
        ] {
            assert!(decode(&bad.to_string()).is_err());
        }
    }
}
