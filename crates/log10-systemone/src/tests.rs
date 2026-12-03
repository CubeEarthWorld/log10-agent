#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

use super::*;
use log10_kernel::decide::Rules;
use log10_proto::{Budget, Mode, Outcome, View, Workspace};

/// A mock of `POST /v1/systemone`: checks the request as the OpenAPI describes it and answers
/// each question with an answer of its type, built from the question (or a fixed reply).
struct Mock {
    reply: Option<Fetched>,
    seen: RefCell<Vec<Value>>,
}

fn fetched(status: u16, body: &str) -> Fetched {
    Fetched {
        status,
        content_type: "application/json".into(),
        location: None,
        body: body.as_bytes().to_vec(),
        truncated: false,
        headers: vec![],
    }
}

fn answer(q: &Value) -> Value {
    match q["type"].as_str().unwrap() {
        "noul" => json!({"type": "noul", "noul": 0.98}),
        "choice" => {
            let first = q["criteria"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .clone();
            let probs: serde_json::Map<String, Value> = q["criteria"]
                .as_object()
                .unwrap()
                .keys()
                .map(|k| (k.clone(), json!(if *k == first { 0.8 } else { 0.1 })))
                .collect();
            json!({"type": "choice", "choice": first, "confidence": 0.7, "probabilities": probs})
        }
        "score" => {
            let levels = q["criteria"].as_array().unwrap();
            let legend: serde_json::Map<String, Value> = levels
                .iter()
                .enumerate()
                .map(|(i, l)| (i.to_string(), l.clone()))
                .collect();
            json!({"type": "score", "score": 1.7, "confidence": 0.55, "legend": legend,
                   "probabilities": {"0": 0.1, "1": 0.1, "2": 0.8}})
        }
        "box" => json!({"type": "box", "confidence": null,
                        "box": {"top": 0.2, "bottom": 0.66, "left": 0.19, "right": 0.68}}),
        t => panic!("unexpected question type {t}"),
    }
}

impl Egress for Mock {
    fn post<'a>(
        &'a self,
        grant: Grant,
        subject: &'a Subject,
        url: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
    ) -> LocalBoxFuture<'a, Result<Fetched, String>> {
        Box::pin(async move {
            grant
                .redeem(subject)
                .map_err(|_| "grant for another call")?;
            assert_eq!(url, URL);
            assert_eq!(subject.touch().target.0, "net:api.typesafe.ai");
            assert!(headers.contains(&("authorization".into(), "Bearer k-test".into())));
            assert!(headers.contains(&("content-type".into(), "application/json".into())));
            let req: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(req["model"], MODEL);
            // The images header goes with images, and only with them.
            let flagged = headers.contains(&("typesafe-danger-zone-images".into(), "true".into()));
            assert_eq!(flagged, req.get("assets").is_some(), "{req}");
            if let Some(assets) = req.get("assets").and_then(Value::as_object) {
                for a in assets.values() {
                    assert_eq!(a["type"], "image");
                    assert!(matches!(a["format"].as_str(), Some("png" | "jpeg")));
                    let data = a["data_base64"].as_str().unwrap();
                    assert!(log10_host::b64::decode(data).is_some());
                }
            }
            self.seen.borrow_mut().push(req.clone());
            if let Some(r) = &self.reply {
                return Ok(r.clone());
            }
            let answers: serde_json::Map<String, Value> = req["questions"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, q)| (k.clone(), answer(q)))
                .collect();
            let out = json!({"model": "jev-1", "answers": answers,
                             "usage": {"input_tokens": 120, "output_tokens": 12}});
            Ok(fetched(200, &out.to_string()))
        })
    }
}

fn mandate() -> log10_proto::Mandate {
    log10_proto::Mandate {
        view: View {
            workspace: Workspace::Rw,
            hidden: Default::default(),
            readonly: Default::default(),
            labelled: Default::default(),
        },
        mode: Mode::Full,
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

fn decide(reply: Option<Fetched>) -> (Decide, Rc<Mock>) {
    let mock = Rc::new(Mock {
        reply,
        seen: RefCell::default(),
    });
    let d = Decide {
        spec: spec(),
        key: "k-test".into(),
        egress: Rc::clone(&mock) as Rc<dyn Egress>,
    };
    (d, mock)
}

/// Runs the call as the Host would: one grant per touch, from the gate.
async fn run(d: &Decide, args: Value) -> Output {
    let grants = d
        .touches(&args)
        .iter()
        .map(|touch| {
            let s = Subject::new(&d.spec.name, touch, &Json(args.to_string()), &[], "/w");
            log10_kernel::grant::authorize(&s, &Rules::default(), &Labels::default(), &mandate())
                .ok()
                .unwrap()
        })
        .collect();
    call(d, args, grants).await
}

/// A cell whose `read` returns its files as attachments, as `log10_cell` does for images.
struct Pics(Vec<(&'static str, &'static str, Vec<u8>)>);

impl log10_host::cell::Cell for Pics {
    fn root(&self) -> &str {
        "/w"
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
        _: tokio::sync::watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        assert_eq!(tool, "read");
        let hit = self
            .0
            .iter()
            .find(|(p, ..)| Some(*p) == args["path"].as_str());
        let out = match hit {
            Some((_, media, bytes)) => log10_cell::Output {
                model: "an image".into(),
                attachments: vec![((*media).to_owned(), bytes.clone())],
                ..Default::default()
            },
            None => log10_cell::Output {
                model: "error: no such file".into(),
                ..Default::default()
            },
        };
        Box::pin(async move { out })
    }

    fn spill<'a>(&'a self, _: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async { Err(Error::Cell("no spill".into())) })
    }
}

async fn call(d: &Decide, args: Value, grants: Vec<Grant>) -> Output {
    let cell = Pics(vec![
        ("shots/a.png", "image/png", b"\x89PNG fake".to_vec()),
        ("anim.gif", "image/gif", b"GIF89a".to_vec()),
    ]);
    let id = log10_proto::SessionId("s".into());
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let cx = Cx {
        session: &id,
        cell: &cell,
        cancel,
        rules: &Default::default(),
        mandate: &[],
        labels: log10_proto::Labels::default(),
        role: "",
    };
    d.call(args, grants, cx).await
}

/// A box question about a workspace image: the file read and the disclosure are both touches,
/// the image goes as an asset with the header, and the box comes back.
#[tokio::test(flavor = "current_thread")]
async fn a_box_question_sends_its_image_and_round_trips() {
    let (d, mock) = decide(None);
    let args = json!({
        "state": "shots/a.png",
        "questions": {"button": {"type": "box", "instructions": "Locate the OK button."}},
        "images": ["shots/a.png"]
    });
    let targets: Vec<String> = d.touches(&args).into_iter().map(|t| t.target.0).collect();
    assert_eq!(targets, ["net:api.typesafe.ai", "cell:shots/a.png"]);
    let out = run(&d, args).await;
    assert_eq!(out.status, Outcome::Ok, "{}", out.model);
    let sent = mock.seen.borrow()[0].clone();
    assert_eq!(sent["assets"]["shots/a.png"]["format"], "png");
    let bytes = log10_host::b64::decode(
        sent["assets"]["shots/a.png"]["data_base64"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(bytes.as_deref(), Some(&b"\x89PNG fake"[..]));
    let got: Value = serde_json::from_str(&out.model).unwrap();
    let a: Answer = serde_json::from_value(got["answers"]["button"].clone()).unwrap();
    assert_eq!(
        a,
        Answer::Box {
            area: Area {
                top: 0.2,
                bottom: 0.66,
                left: 0.19,
                right: 0.68
            },
            confidence: None
        }
    );
}

/// Refused before anything is sent: a box with no image, an image nothing names, an image
/// type the API does not read, a file that is not there.
#[tokio::test(flavor = "current_thread")]
async fn images_that_cannot_work_are_refused_before_sending() {
    let (d, mock) = decide(None);
    let boxq = json!({"b": {"type": "box", "instructions": "find it"}});
    for (args, want) in [
        (json!({"state": "x", "questions": boxq}), "needs an image"),
        (
            json!({"state": "x", "questions": boxq, "images": ["shots/a.png"]}),
            "not named",
        ),
        (
            json!({"state": "anim.gif", "questions": boxq, "images": ["anim.gif"]}),
            "PNG or JPEG",
        ),
        (
            json!({"state": "no.png", "questions": boxq, "images": ["no.png"]}),
            "not an image",
        ),
    ] {
        let out = run(&d, args).await;
        assert_eq!(out.status, Outcome::Error);
        assert!(out.model.contains(want), "{} / {want}", out.model);
    }
    assert!(mock.seen.borrow().is_empty());
}

fn three_questions() -> Value {
    json!({
        "state": {"subject": "Duplicate charge", "message": "I was charged twice."},
        "questions": {
            "billing": {"type": "noul", "instructions": "Is this message about billing?",
                        "criteria": {"true": "about money", "false": "anything else"}},
            "tone": {"type": "choice", "instructions": "What is the tone?",
                     "criteria": {"angry": "upset", "calm": "neutral"}},
            "urgency": {"type": "score", "instructions": "How urgent?",
                        "criteria": ["Can wait", "This week", "Today"]}
        }
    })
}

#[tokio::test(flavor = "current_thread")]
async fn each_question_type_round_trips_through_the_endpoint() {
    let (d, mock) = decide(None);
    let out = run(&d, three_questions()).await;
    assert_eq!(out.status, Outcome::Ok, "{}", out.model);
    assert_eq!(out.labels, Labels::of(&[EXTERNAL]));
    // The request carries the questions as the API names them, unchanged.
    let sent = mock.seen.borrow()[0].clone();
    assert_eq!(sent["questions"], three_questions()["questions"]);
    assert_eq!(sent["state"], three_questions()["state"]);
    let got: Value = serde_json::from_str(&out.model).unwrap();
    let answers: BTreeMap<String, Answer> = serde_json::from_value(got["answers"].clone()).unwrap();
    assert_eq!(answers["billing"], Answer::Noul { noul: 0.98 });
    match &answers["tone"] {
        Answer::Choice {
            choice,
            probabilities,
            ..
        } => {
            assert_eq!(choice, "angry");
            assert_eq!(probabilities.len(), 2);
        }
        a => panic!("{a:?}"),
    }
    match &answers["urgency"] {
        Answer::Score { score, legend, .. } => {
            assert!((score - 1.7).abs() < 1e-9);
            assert_eq!(legend["2"], json!("Today"));
        }
        a => panic!("{a:?}"),
    }
    assert_eq!(
        out.display.as_deref(),
        Some("System One jev-1: 120 input tokens")
    );
}

#[test]
fn without_a_key_the_tool_does_not_appear() {
    let egress = || {
        Rc::new(Mock {
            reply: None,
            seen: RefCell::default(),
        }) as Rc<dyn Egress>
    };
    assert!(extension(None, egress()).tools().is_empty());
    assert!(extension(Some(" ".into()), egress()).tools().is_empty());
    let t = extension(Some("k".into()), egress()).tools();
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].spec().name, "decide");
    assert_eq!(t[0].exposure(), Exposure::Deferred);
    assert!(t[0].spec().summary.contains("sent to typesafe.ai"));
}

#[tokio::test(flavor = "current_thread")]
async fn refusals_and_wrong_answers_are_errors() {
    // A refused key, a missing answer, an answer of another type, an unreadable body.
    for (reply, want) in [
        (fetched(401, "{}"), "key was refused"),
        (
            fetched(
                200,
                r#"{"model":"m","answers":{},"usage":{"input_tokens":1,"output_tokens":0}}"#,
            ),
            "no noul answer for `billing`",
        ),
        (
            fetched(
                200,
                r#"{"model":"m","answers":{"billing":{"type":"score","score":1,"confidence":1,"legend":{},"probabilities":{}}},"usage":{"input_tokens":1,"output_tokens":0}}"#,
            ),
            "no noul answer",
        ),
        (fetched(429, "slow down"), "http 429: slow down"),
        (fetched(200, "not json"), "cannot read"),
    ] {
        let (d, _) = decide(Some(reply));
        let args = json!({"state": "x", "questions": {"billing": {"type": "noul"}}});
        let out = run(&d, args).await;
        assert_eq!(out.status, Outcome::Error);
        assert!(out.model.contains(want), "{} / {want}", out.model);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn bad_arguments_touch_nothing_and_send_nothing() {
    let (d, mock) = decide(None);
    for args in [
        json!({"state": "x", "questions": {}}),
        json!({"state": 3, "questions": {"q": {"type": "noul"}}}),
        json!({"state": "x", "questions": {"q": {"type": "box"}}, "images": "a.png"}),
        json!({"state": "x", "questions": {"q": {"type": "choice"}}}),
        json!({"state": "x", "questions": {"q": {"type": "noul", "extra": 1}}}),
    ] {
        assert!(d.touches(&args).is_empty(), "{args}");
        let out = call(&d, args, vec![]).await;
        assert_eq!(out.status, Outcome::Error);
    }
    assert!(mock.seen.borrow().is_empty());
    // Good arguments without the grant are not sent either.
    let out = call(&d, three_questions(), vec![]).await;
    assert!(out.model.contains("no grant"), "{}", out.model);
    assert!(mock.seen.borrow().is_empty());
}
