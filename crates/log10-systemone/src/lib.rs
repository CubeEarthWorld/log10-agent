//! `system-one` (extensions.md §6.3): typed judgments with probabilities from System One
//! (TypeSafe AI, model `jev-latest`), `POST https://api.typesafe.ai/v1/systemone`.
//!
//! [`Judge`] is the port; [`SystemOne`] implements it over any [`Post`], so a developer who uses
//! only the core (cs-platform) can call it with their own transport. The `decide` tool calls the
//! same client through the Host's egress, under the call's grant for `net:api.typesafe.ai`:
//! sending the content is a disclosure, so the gate judges it like any other.
//!
//! Question and answer names follow the public OpenAPI (`https://api.typesafe.ai/openapi.json`,
//! 0.2.0, read 2026-12-02). Images (docs.typesafe.ai/images): PNG or JPEG, listed once in
//! `assets` under a reference that the state, instructions or criteria name; every asset must be
//! named; a request with an image (and so with a `box` question) sends
//! `TypeSafe-Danger-Zone-Images: true`; the whole body is at most 32 MiB.

use futures_util::future::LocalBoxFuture;
use log10_host::error::Error;
use log10_host::fetch::{Fetched, HttpFetch};
use log10_host::tool::{Cx, Extension, Output, Tool};
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;
use log10_proto::{Callers, Class, EXTERNAL, Exposure, Json, Labels, Target, ToolSpec, Touch};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// The unit's id; its key is the secret `ext/system-one/api_key` ([`KEY`]).
pub const ID: &str = "system-one";
pub const KEY: &str = "api_key";
pub const URL: &str = "https://api.typesafe.ai/v1/systemone";
pub const HOST: &str = "api.typesafe.ai";
pub const MODEL: &str = "jev-latest";
/// The most of an answer that is read.
const READ_MAX: usize = 1 << 20;

/// One question about the request's `state`. `instructions` and the criteria's descriptions may
/// be a string, an object or an array (the API's `x-accepts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Question {
    /// Yes or no: the probability of yes. `criteria` is an optional `{"true": .., "false": ..}`.
    Noul {
        #[serde(default, skip_serializing_if = "Value::is_null")]
        instructions: Value,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        criteria: Value,
    },
    /// One of the named choices (1 to 255), each with a description of when it applies.
    Choice {
        #[serde(default, skip_serializing_if = "Value::is_null")]
        instructions: Value,
        criteria: BTreeMap<String, Value>,
    },
    /// A rating on ordered levels (1 to 10); a level's position is its score, from 0.
    Score {
        #[serde(default, skip_serializing_if = "Value::is_null")]
        instructions: Value,
        criteria: Vec<Value>,
    },
    /// Where in an image (named in the state or instructions) what the instructions describe is.
    Box {
        #[serde(default, skip_serializing_if = "Value::is_null")]
        instructions: Value,
    },
}

/// A box's edges as fractions of the image's height (top, bottom) and width (left, right).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
}

/// An image sent with the request: `format` is `png` or `jpeg`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub format: &'static str,
    pub bytes: Vec<u8>,
}

/// The most of a request body; the API's limit is 32 MiB, JSON included.
const BODY_MAX: usize = 32 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Answer {
    Box {
        #[serde(rename = "box")]
        area: Area,
        confidence: Option<f64>,
    },
    Noul {
        noul: f64,
    },
    Choice {
        choice: String,
        confidence: f64,
        probabilities: BTreeMap<String, f64>,
    },
    Score {
        score: f64,
        confidence: f64,
        legend: BTreeMap<String, Value>,
        probabilities: BTreeMap<String, f64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// The answers by question name, the model that answered and what it used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub model: String,
    pub answers: BTreeMap<String, Answer>,
    pub usage: Usage,
}

fn kind(q: &Question) -> &'static str {
    match q {
        Question::Noul { .. } => "noul",
        Question::Choice { .. } => "choice",
        Question::Score { .. } => "score",
        Question::Box { .. } => "box",
    }
}

fn answered(a: &Answer) -> &'static str {
    match a {
        Answer::Noul { .. } => "noul",
        Answer::Choice { .. } => "choice",
        Answer::Score { .. } => "score",
        Answer::Box { .. } => "box",
    }
}

pub trait Judge {
    /// `images` by reference: each reference must appear in `state` or a question, where the
    /// API puts the image in its place.
    fn decide<'a>(
        &'a self,
        state: &'a Value,
        questions: &'a BTreeMap<String, Question>,
        images: &'a BTreeMap<String, Image>,
    ) -> LocalBoxFuture<'a, Result<Decision, Error>>;
}

/// A string in `v` contains `r` (the API replaces references in strings, not in object keys).
fn names(v: &Value, r: &str) -> bool {
    match v {
        Value::String(s) => s.contains(r),
        Value::Array(a) => a.iter().any(|x| names(x, r)),
        Value::Object(o) => o.values().any(|x| names(x, r)),
        _ => false,
    }
}

/// The request body, or why it is not sent.
fn request(
    state: &Value,
    questions: &BTreeMap<String, Question>,
    images: &BTreeMap<String, Image>,
) -> Result<Vec<u8>, String> {
    if questions.is_empty() {
        return Err("System One needs at least one question".into());
    }
    if images.is_empty()
        && questions
            .values()
            .any(|q| matches!(q, Question::Box { .. }))
    {
        return Err("a box question needs an image to look in".into());
    }
    let named = json!([state, questions]);
    let mut assets = serde_json::Map::new();
    for (r, i) in images {
        // The API refuses an asset nothing names (400); say so before sending.
        if r.is_empty() || !names(&named, r) {
            return Err(format!(
                "the image `{r}` is not named in the state or a question"
            ));
        }
        let data = log10_host::b64::encode(&i.bytes);
        assets.insert(
            r.clone(),
            json!({"type": "image", "format": i.format, "data_base64": data}),
        );
    }
    let mut body = serde_json::Map::new();
    body.insert("model".into(), MODEL.into());
    body.insert("state".into(), state.clone());
    body.insert("questions".into(), json!(questions));
    if !assets.is_empty() {
        body.insert("assets".into(), Value::Object(assets));
    }
    let body = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    if body.len() > BODY_MAX {
        return Err(format!(
            "the request is {} bytes, over System One's {BODY_MAX}",
            body.len()
        ));
    }
    Ok(body)
}

/// One POST of a JSON body. The transport owns retries: the Host's egress sends a rate limit
/// (429, 529) again after its backoff.
pub trait Post {
    fn post<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
    ) -> LocalBoxFuture<'a, Result<Fetched, String>>;
}

/// The System One client: the key and a transport.
pub struct SystemOne<P> {
    pub key: String,
    pub post: P,
}

impl<P: Post> Judge for SystemOne<P> {
    fn decide<'a>(
        &'a self,
        state: &'a Value,
        questions: &'a BTreeMap<String, Question>,
        images: &'a BTreeMap<String, Image>,
    ) -> LocalBoxFuture<'a, Result<Decision, Error>> {
        Box::pin(async move {
            let body = request(state, questions, images).map_err(Error::Refused)?;
            let mut headers = vec![
                ("authorization".to_owned(), format!("Bearer {}", self.key)),
                ("content-type".to_owned(), "application/json".to_owned()),
                ("accept".to_owned(), "application/json".to_owned()),
            ];
            // Every request with an image (a box question has one) must say so, else 400.
            if !images.is_empty() {
                headers.push(("typesafe-danger-zone-images".to_owned(), "true".to_owned()));
            }
            let r = self
                .post
                .post(URL, &headers, body)
                .await
                .map_err(Error::Egress)?;
            read(questions, &r)
        })
    }
}

/// The answer, checked against the questions asked: each has an answer of its own type.
fn read(questions: &BTreeMap<String, Question>, r: &Fetched) -> Result<Decision, Error> {
    let text = String::from_utf8_lossy(&r.body);
    let bad = |m: String| Err(Error::Egress(format!("System One: {m}")));
    match r.status {
        200 if !r.truncated => {}
        200 => return bad("the answer is too large".into()),
        401 | 403 => return bad(format!("the key was refused ({})", r.status)),
        s => {
            let cut: String = text.chars().take(300).collect();
            return bad(format!("http {s}: {cut}"));
        }
    }
    let d: Decision = match serde_json::from_str(&text) {
        Ok(d) => d,
        Err(e) => return bad(format!("an answer this client cannot read ({e})")),
    };
    for (name, q) in questions {
        if d.answers.get(name).map(answered) != Some(kind(q)) {
            return bad(format!("no {} answer for `{name}`", kind(q)));
        }
    }
    Ok(d)
}

/// The Host's egress for one granted POST (tests give a mock endpoint).
pub trait Egress {
    fn post<'a>(
        &'a self,
        grant: Grant,
        subject: &'a Subject,
        url: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
    ) -> LocalBoxFuture<'a, Result<Fetched, String>>;
}

impl Egress for HttpFetch {
    fn post<'a>(
        &'a self,
        grant: Grant,
        subject: &'a Subject,
        url: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
    ) -> LocalBoxFuture<'a, Result<Fetched, String>> {
        Box::pin(async move {
            let sleep = log10_host::model::tokio_sleep();
            self.post_retry(grant, subject, url, headers, body, READ_MAX, &sleep)
                .await
        })
    }
}

/// One call's transport: the egress, spending the call's one grant.
struct Granted<'a> {
    egress: &'a dyn Egress,
    grant: RefCell<Option<Grant>>,
    subject: &'a Subject,
}

impl Post for Granted<'_> {
    fn post<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
    ) -> LocalBoxFuture<'a, Result<Fetched, String>> {
        let grant = self.grant.borrow_mut().take();
        Box::pin(async move {
            let grant = grant.ok_or("the call's grant is spent")?;
            self.egress
                .post(grant, self.subject, url, headers, body)
                .await
        })
    }
}

struct SystemOneUnit {
    tools: Vec<Rc<dyn Tool>>,
}

impl Extension for SystemOneUnit {
    fn id(&self) -> &str {
        ID
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        self.tools.clone()
    }

    fn groups(&self) -> Vec<(String, String)> {
        vec![(
            ID.into(),
            "Typed judgments with probabilities from System One (typesafe.ai)".into(),
        )]
    }
}

/// The unit. Without a key it registers nothing: a tool that can only fail is not offered.
pub fn extension(key: Option<String>, egress: Rc<dyn Egress>) -> Rc<dyn Extension> {
    let tools = key
        .filter(|k| !k.trim().is_empty())
        .map(|key| {
            Rc::new(Decide {
                spec: spec(),
                key,
                egress,
            }) as Rc<dyn Tool>
        })
        .into_iter()
        .collect();
    Rc::new(SystemOneUnit { tools })
}

fn spec() -> ToolSpec {
    ToolSpec {
        name: "decide".into(),
        summary: "Typed judgments with probabilities from System One: {state, questions, images}. \
                  The state, the questions and the images are sent to typesafe.ai."
            .into(),
        schema: Json(
            json!({
                "type": "object",
                "properties": {
                    "state": {"description": "The content every question is about: a string, an object or an array"},
                    "questions": {
                        "type": "object",
                        "description": "Questions by a name you choose; answers come back under the same names. \
                            noul: the probability of yes (optional criteria {\"true\": .., \"false\": ..}). \
                            choice: criteria {name: when it applies}, 1-255 of them; answers choice, confidence, probabilities. \
                            score: criteria [level 0, level 1, ..], 1-10 ordered levels; answers score (expected level), confidence, probabilities. \
                            box: where in an image what the instructions describe is; answers box {top, bottom, left, right} as fractions of the image, confidence.",
                        "minProperties": 1,
                        "additionalProperties": {
                            "type": "object",
                            "properties": {
                                "type": {"enum": ["noul", "choice", "score", "box"]},
                                "instructions": {"description": "a string, an object or an array"},
                                "criteria": {}
                            },
                            "required": ["type"]
                        }
                    },
                    "images": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Workspace paths of PNG or JPEG images (280-1568 px a side). Write a path in the state or a question where its image belongs (e.g. \"state\": \"shots/a.png\"); a box question needs one."
                    }
                },
                "required": ["state", "questions"]
            })
            .to_string(),
        ),
        callers: Callers::Both,
        // Billed per call.
        retryable: false,
        paths: Vec::new(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    state: Value,
    questions: BTreeMap<String, Question>,
    #[serde(default)]
    images: BTreeSet<String>,
}

fn args(v: &Value) -> Result<Args, String> {
    let a: Args = serde_json::from_value(v.clone()).map_err(|e| format!("bad arguments: {e}"))?;
    if !(a.state.is_string() || a.state.is_object() || a.state.is_array()) {
        return Err("state is a string, an object or an array".into());
    }
    if a.questions.is_empty() {
        return Err("questions needs at least one question".into());
    }
    Ok(a)
}

/// Sending the content to typesafe.ai: a disclosure, judged by the gate.
fn net() -> Touch {
    Touch {
        target: Target(format!("net:{HOST}")),
        class: Class::Read,
    }
}

/// Reading an image from the workspace, judged like the `read` tool's.
fn file(path: &str) -> Touch {
    Touch {
        target: Target(format!("cell:{path}")),
        class: Class::Read,
    }
}

/// The API's name for the image's type, or `None` for one it does not read.
fn format_of(media: &str) -> Option<&'static str> {
    match media {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpeg"),
        _ => None,
    }
}

struct Decide {
    spec: ToolSpec,
    key: String,
    egress: Rc<dyn Egress>,
}

impl Decide {
    /// `grants[0]` is for the disclosure, the rest for the image reads, as [`Tool::touches`].
    async fn call(&self, args_v: Value, grants: Vec<Grant>, cx: Cx<'_>) -> Output {
        let external = Labels::of(&[EXTERNAL]);
        let fail = |m: String| Output {
            labels: external.clone(),
            ..Output::error(format!("error: {m}"))
        };
        let a = match args(&args_v) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let mut grants = grants.into_iter();
        let (Some(grant), n) = (grants.next(), grants.len()) else {
            return fail(format!("the call has no grant for {HOST}"));
        };
        if n != a.images.len() {
            return fail("the call has no grant for each image".into());
        }
        // The cell reads each image within the session's view, as the `read` tool would.
        let mut images = BTreeMap::new();
        for p in &a.images {
            let o = cx
                .cell
                .run("read", json!({"path": p}), cx.cancel.clone())
                .await;
            let Some((media, bytes)) = o.attachments.into_iter().next() else {
                return fail(format!("{p}: not an image that can be sent ({})", o.model));
            };
            let Some(format) = format_of(&media) else {
                return fail(format!("{p}: {media}; System One reads PNG or JPEG"));
            };
            images.insert(p.clone(), Image { format, bytes });
        }
        let subject = Subject::new(
            &self.spec.name,
            &net(),
            &Json(args_v.to_string()),
            &[],
            cx.cell.root(),
        );
        let judge = SystemOne {
            key: self.key.clone(),
            post: Granted {
                egress: self.egress.as_ref(),
                grant: RefCell::new(Some(grant)),
                subject: &subject,
            },
        };
        match judge.decide(&a.state, &a.questions, &images).await {
            Err(e) => fail(e.to_string()),
            Ok(d) => Output {
                labels: external,
                // shortcut: usage is shown, not yet charged to Stats; needs a Host seam (P2).
                display: Some(format!(
                    "System One {}: {} input tokens",
                    d.model, d.usage.input_tokens
                )),
                ..Output::ok(json!({"answers": d.answers}).to_string())
            },
        }
    }
}

impl Tool for Decide {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// The disclosure first, then one read per image.
    fn touches(&self, a: &Value) -> Vec<Touch> {
        args(a)
            .map(|a| {
                std::iter::once(net())
                    .chain(a.images.iter().map(|p| file(p)))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn run<'a>(
        &'a self,
        args: Value,
        grants: Vec<Grant>,
        cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(self.call(args, grants, cx))
    }

    fn exposure(&self) -> Exposure {
        Exposure::Deferred
    }
}

#[cfg(test)]
mod tests;
