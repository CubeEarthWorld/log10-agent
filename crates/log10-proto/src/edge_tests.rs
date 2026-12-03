//! Serialization edges: logs written before a field existed, hostile text, raw (cut) arguments.
#![allow(clippy::unwrap_used, reason = "tests")]

use crate::tests::round;
use crate::{
    Admin, Blob, Call, CallId, Course, Entry, Json, Label, Labels, Mode, Part, Speaker, Tier, Usage,
};

#[test]
fn entries_written_before_defaulted_fields_existed_still_decode() {
    let turn = r#"{"turn":{"text":"t","reasoning":[],"calls":[],"usage":{"input":1,"output":2,"cache_read":0,"cache_write":0},"model":"m"}}"#;
    let e: Entry = serde_json::from_str(turn).unwrap();
    assert!(
        matches!(e, Entry::Turn { usage, .. } if usage == Usage { input: 1, output: 2, ..Usage::default() })
    );
    let said = r#"{"said":{"speaker":{"system":{"from":"h"}},"parts":[{"text":"x"}]}}"#;
    assert!(matches!(
        serde_json::from_str::<Entry>(said).unwrap(),
        Entry::Said { labels, .. } if labels.is_empty()
    ));
    let config = r#"{"admin":{"config":{"mode":"normal","approver":"human","role":"r","model":"m","workspace":"/w","digest":"d"}}}"#;
    let Entry::Admin(a) = serde_json::from_str::<Entry>(config).unwrap() else {
        panic!()
    };
    assert!(matches!(
        *a,
        Admin::Config {
            course: Course::Running,
            mode: Mode::Normal,
            effort: None,
            provider: None,
            tools: None,
            role_data: None,
            ..
        }
    ));
    let result = r#"{"result":{"call":"c","status":"ok","body":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"#;
    assert!(matches!(
        serde_json::from_str::<Entry>(result).unwrap(),
        Entry::Result { display: None, rules, .. } if rules.is_empty()
    ));
}

#[test]
fn a_spawn_without_its_later_fields_decodes_with_defaults() {
    let m = r#"{"view":{"workspace":"rw","hidden":[],"readonly":[],"labelled":{}},"mode":"normal","budget":{"tokens":1,"cost_micros":1,"deadline_ms":null,"agents":1,"concurrency":1,"writers":1,"questions":1}}"#;
    let spawn =
        format!(r#"{{"admin":{{"spawn":{{"session":"c","name":"n","role":"r","mandate":{m}}}}}}}"#);
    let e: Result<Entry, _> = serde_json::from_str(&spawn);
    let Ok(Entry::Admin(a)) = e else {
        panic!("{e:?}")
    };
    let Admin::Spawn {
        after,
        prompt,
        write,
        tier,
        ..
    } = *a
    else {
        panic!()
    };
    assert!(after.is_empty() && prompt.is_empty() && !write);
    assert_eq!(tier, Tier::default());
}

#[test]
fn hostile_text_round_trips_in_every_string_field() {
    let nasty = "\u{0}\u{1}\u{1b}[2J\u{7f}\u{85}\u{2028}\u{2029}\u{feff}\u{fffd}\"\\\r\n\t🙂é";
    round(Entry::Said {
        speaker: Speaker::Agent { from: nasty.into() },
        parts: vec![
            Part::Text(nasty.into()),
            Part::Attachment {
                blob: Blob([255; 32]),
                media: nasty.into(),
                name: nasty.into(),
            },
        ],
        labels: Labels(
            [Label(nasty.into()), Label(String::new())]
                .into_iter()
                .collect(),
        ),
    });
    round(Entry::Turn {
        text: nasty.into(),
        reasoning: vec![Blob([0; 32])],
        calls: vec![Call {
            id: CallId(nasty.into()),
            tool: nasty.into(),
            // A call cut at the output limit keeps arguments that are not JSON (S2).
            args: Json("{\"path\":\"a\\u00".into()),
        }],
        usage: Usage {
            input: u64::MAX,
            output: u64::MAX,
            cache_read: u64::MAX,
            cache_write: u64::MAX,
            reasoning: u64::MAX,
            cost_micros: u64::MAX,
        },
        model: nasty.into(),
    });
    round(Entry::Fold {
        summary: nasty.into(),
    });
}

#[test]
fn raw_arguments_are_carried_as_text_not_embedded_json() {
    let c = Call {
        id: CallId("c".into()),
        tool: "t".into(),
        args: Json("not json at all {".into()),
    };
    let s = serde_json::to_string(&c).unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&s).is_ok(), "{s}");
    round(c);
}

#[test]
fn labels_encode_in_one_order_whatever_the_insertion_order() {
    let a = Labels::of(&["z", "a", "m"]);
    let b = Labels::of(&["m", "z", "a"]);
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
}
