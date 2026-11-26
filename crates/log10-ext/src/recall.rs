//! `recall` (design §3.10): one tool over the past of the caller's root — the conversations,
//! tasks and tool calls of every session under it. `query` searches an index and returns short
//! excerpts with their places; `range` reads a stretch of one log (a place, the last n entries
//! of a session, a task's session) up to a size bound. Every answer carries the labels its
//! sources had, and enters only the round that asked.
//!
//! The index is built from the store once per session and kept current from the entries the
//! Host appends ([`Extension::on_entry`]), so a search reads no log again.

use futures_util::future::LocalBoxFuture;
use log10_host::Host;
use log10_host::error::Error;
use log10_host::model::Model;
use log10_host::store::Store;
use log10_host::tool::{Cx, Extension, Output, Tool};
use log10_kernel::grant::Grant;
use log10_proto::{
    Admin, Callers, Entry, Json, Labels, Part, Seq, SessionId, Speaker, ToolSpec, Touch,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::{Rc, Weak};

/// Hits a search returns.
pub const HITS: usize = 10;
/// One excerpt.
pub const EXCERPT: usize = 200;
/// What a range returns in all.
pub const RANGE_MAX: usize = 8 * 1024;
/// One result body in a range.
const BODY_MAX: usize = 1024;
const RANGE_DEFAULT: usize = 20;

struct Hit {
    seq: u64,
    kind: String,
    text: String,
    /// The context's labels at that entry: what the text could have come from.
    labels: Labels,
}

#[derive(Default)]
struct Doc {
    hits: Vec<Hit>,
    labels: Labels,
    /// Entries indexed; meaningful only when `complete`.
    seen: u64,
    /// Indexed from the first entry on (a session first met mid-way is read from the store).
    complete: bool,
}

#[derive(Default)]
struct Index {
    docs: HashMap<SessionId, Doc>,
    words: HashMap<String, Vec<(SessionId, usize)>>,
}

/// `s` cut to at most `n` bytes, on a character boundary.
fn cut(s: &str, n: usize) -> &str {
    let mut end = n.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default()
}

/// Scripts written without spaces between words (Han, kana, Hangul).
fn unspaced(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x2FA1F)
}

/// The search terms of `text`: lowercase words of two or more bytes, and for runs of
/// [`unspaced`] script, which have no word breaks, each pair of neighbouring characters (a lone
/// character stands for itself), so `ビルド` finds `ビルドが失敗した`.
fn words(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for run in text.split(|c: char| !c.is_alphanumeric()) {
        let mut rest = run;
        while let Some(c) = rest.chars().next() {
            let cjk = unspaced(c);
            let end = rest
                .char_indices()
                .find(|(_, x)| unspaced(*x) != cjk)
                .map_or(rest.len(), |(i, _)| i);
            let (seg, tail) = rest.split_at(end);
            rest = tail;
            if !cjk {
                if seg.len() >= 2 {
                    out.insert(seg.to_lowercase());
                }
                continue;
            }
            let cs: Vec<char> = seg.chars().collect();
            if let [one] = cs.as_slice() {
                out.insert(one.to_string());
            }
            out.extend(cs.windows(2).map(|w| w.iter().collect::<String>()));
        }
    }
    out
}

fn speaker(s: &Speaker) -> &str {
    match s {
        Speaker::Operator { .. } => "person",
        Speaker::Party { .. } => "party",
        Speaker::Agent { from } | Speaker::System { from } => from,
    }
}

fn text_of(parts: &[Part]) -> String {
    parts
        .iter()
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.as_str()),
            Part::Attachment { .. } => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Index {
    fn add(&mut self, id: &SessionId, e: &Entry) {
        let Some(doc) = self.docs.get_mut(id) else {
            return;
        };
        let seq = doc.seen;
        doc.seen += 1;
        if let Entry::Said { labels, .. } | Entry::Result { labels, .. } = e {
            doc.labels = doc.labels.join(labels);
        }
        let mut found: Vec<(String, String)> = Vec::new();
        match e {
            Entry::Said {
                speaker: s, parts, ..
            } => {
                found.push((format!("said by {}", speaker(s)), text_of(parts)));
            }
            Entry::Turn { text, calls, .. } => {
                if !text.trim().is_empty() {
                    found.push(("reply".into(), text.clone()));
                }
                for c in calls {
                    found.push((format!("call {}", c.tool), c.args.0.clone()));
                }
            }
            Entry::Fold { summary } => found.push(("summary".into(), summary.clone())),
            Entry::Admin(a) => match a.as_ref() {
                Admin::Spawn { name, prompt, .. } => {
                    found.push((format!("task {name}"), prompt.clone()));
                }
                Admin::End {
                    status, summary, ..
                } => {
                    found.push((format!("end {status:?}"), summary.clone()));
                }
                _ => {}
            },
            _ => {}
        }
        for (kind, text) in found {
            let i = doc.hits.len();
            for w in words(&format!("{kind} {text}")) {
                self.words.entry(w).or_default().push((id.clone(), i));
            }
            doc.hits.push(Hit {
                seq,
                kind,
                text,
                labels: doc.labels.clone(),
            });
        }
    }

    fn load(&mut self, id: &SessionId, entries: &[Entry]) {
        // A doc met mid-way was never indexed, so it has no postings to drop.
        self.docs.insert(
            id.clone(),
            Doc {
                complete: true,
                ..Doc::default()
            },
        );
        for e in entries {
            self.add(id, e);
        }
    }
}

struct Inner<S: Store + 'static, M: Model + 'static> {
    host: RefCell<Weak<Host<S, M>>>,
    index: RefCell<Index>,
}

pub struct Recall<S: Store + 'static, M: Model + 'static>(Rc<Inner<S, M>>);

impl<S: Store + 'static, M: Model + 'static> Clone for Recall<S, M> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<S: Store + 'static, M: Model + 'static> Default for Recall<S, M> {
    fn default() -> Self {
        Self(Rc::new(Inner {
            host: RefCell::new(Weak::new()),
            index: RefCell::default(),
        }))
    }
}

impl<S: Store + 'static, M: Model + 'static> Recall<S, M> {
    pub fn bind(&self, host: &Rc<Host<S, M>>) {
        *self.0.host.borrow_mut() = Rc::downgrade(host);
    }

    fn host(&self) -> Result<Rc<Host<S, M>>, Error> {
        self.0
            .host
            .borrow()
            .upgrade()
            .ok_or_else(|| Error::Refused("recall is not bound to a host".into()))
    }

    /// The sessions under `root` (from the headers), each indexed whole once.
    async fn tree(
        &self,
        host: &Host<S, M>,
        root: &SessionId,
    ) -> Result<BTreeSet<SessionId>, Error> {
        let headers = host.store().list().await?;
        let parent: HashMap<SessionId, SessionId> = headers
            .iter()
            .filter_map(|h| h.parent.clone().map(|p| (h.session.clone(), p)))
            .collect();
        let top = |s: &SessionId| {
            let mut s = s.clone();
            for _ in 0..64 {
                match parent.get(&s) {
                    Some(p) => s = p.clone(),
                    None => break,
                }
            }
            s
        };
        let tree: BTreeSet<SessionId> = headers
            .iter()
            .filter(|h| top(&h.session) == *root)
            .map(|h| h.session.clone())
            .collect();
        for id in &tree {
            let complete = self
                .0
                .index
                .borrow()
                .docs
                .get(id)
                .is_some_and(|d| d.complete);
            if !complete {
                let entries = host.store().read(id, Seq(0)).await?;
                self.0.index.borrow_mut().load(id, &entries);
            }
        }
        Ok(tree)
    }

    async fn call(&self, args: &Value, me: &SessionId) -> Result<Output, Error> {
        let host = self.host()?;
        let root = host.root(me)?;
        if let Some(q) = args.get("query").and_then(Value::as_str) {
            let tree = self.tree(&host, &root).await?;
            return Ok(self.search(q, &tree));
        }
        let r = args.get("range").cloned().unwrap_or_else(|| json!({}));
        let id = r
            .get("session")
            .and_then(Value::as_str)
            .map_or_else(|| me.clone(), |s| SessionId(s.to_owned()));
        let tree = self.tree(&host, &root).await?;
        if !tree.contains(&id) {
            return Err(Error::Refused(format!(
                "session {} is not under this one's root",
                id.0
            )));
        }
        let n = |k: &str| r.get(k).and_then(Value::as_u64).map(|v| v as usize);
        self.range(&host, &id, n("from"), n("last")).await
    }

    fn search(&self, query: &str, tree: &BTreeSet<SessionId>) -> Output {
        let q: Vec<String> = words(query).into_iter().collect();
        let index = self.0.index.borrow();
        let Some(rarest) = q
            .iter()
            .map(|w| index.words.get(w).map_or(&[][..], Vec::as_slice))
            .min_by_key(|p| p.len())
        else {
            return Output::error("error: the query has no words");
        };
        let mut hits: Vec<(&SessionId, &Hit)> = rarest
            .iter()
            .filter(|(s, _)| tree.contains(s))
            .filter_map(|(s, i)| Some((s, index.docs.get(s)?.hits.get(*i)?)))
            .filter(|(_, h)| {
                let w = words(&format!("{} {}", h.kind, h.text));
                q.iter().all(|x| w.contains(x))
            })
            .collect();
        hits.sort_by(|a, b| (b.0, b.1.seq).cmp(&(a.0, a.1.seq)));
        hits.dedup_by(|a, b| a.0 == b.0 && a.1.seq == b.1.seq && a.1.kind == b.1.kind);
        let total = hits.len();
        let mut labels = Labels::default();
        let lines: Vec<String> = hits
            .into_iter()
            .take(HITS)
            .map(|(s, h)| {
                labels = labels.join(&h.labels);
                let one = h.text.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("{}#{} {}: {}", s.0, h.seq, h.kind, cut(&one, EXCERPT))
            })
            .collect();
        let mut o = Output::ok(if lines.is_empty() {
            "no match".to_owned()
        } else {
            format!(
                "{} of {total} matches (session#entry):\n{}",
                lines.len(),
                lines.join("\n")
            )
        });
        o.labels = labels;
        o
    }

    async fn range(
        &self,
        host: &Host<S, M>,
        id: &SessionId,
        from: Option<usize>,
        last: Option<usize>,
    ) -> Result<Output, Error> {
        let entries = host.store().read(id, Seq(0)).await?;
        let len = entries.len();
        let (start, end) = match (from, last) {
            (Some(f), _) => (
                f.min(len),
                f.saturating_add(last.unwrap_or(RANGE_DEFAULT)).min(len),
            ),
            (None, n) => (len.saturating_sub(n.unwrap_or(RANGE_DEFAULT)), len),
        };
        let mut out = String::new();
        let mut shown = start;
        for (i, e) in entries.iter().enumerate().take(end).skip(start) {
            let line = match e {
                Entry::Said {
                    speaker: s, parts, ..
                } => {
                    format!("#{i} {}: {}\n", speaker(s), text_of(parts))
                }
                Entry::Turn { text, calls, .. } => {
                    let mut l = format!("#{i} reply: {text}\n");
                    for c in calls {
                        l += &format!("#{i} call {} {}\n", c.tool, c.args.0);
                    }
                    l
                }
                Entry::Result { status, body, .. } => {
                    let b = host.store().get_blob(body).await.unwrap_or_default();
                    let b = String::from_utf8_lossy(&b);
                    format!("#{i} result {status:?}: {}\n", cut(&b, BODY_MAX))
                }
                Entry::Fold { summary } => format!("#{i} summary: {summary}\n"),
                Entry::Admin(a) => match a.as_ref() {
                    Admin::Spawn { name, prompt, .. } => format!("#{i} task {name}: {prompt}\n"),
                    Admin::End {
                        status, summary, ..
                    } => format!("#{i} end {status:?}: {summary}\n"),
                    _ => continue,
                },
            };
            if out.len() + line.len() > RANGE_MAX {
                if !out.is_empty() {
                    break;
                }
                // One entry over the bound: its head, or `from` would never move past it.
                out += cut(&line, RANGE_MAX - 64);
                out += &format!(
                    "… [entry #{i} cut at {} of {} bytes]\n",
                    RANGE_MAX - 64,
                    line.len()
                );
                shown = i + 1;
                continue;
            }
            out += &line;
            shown = i + 1;
        }
        if shown < end {
            out += &format!("(cut at #{shown}; read on with range.from = {shown})\n");
        }
        let mut o = Output::ok(format!(
            "{} entries {start}..{shown} of {len}:\n{out}",
            id.0
        ));
        // What was shown came from the context up to its last entry.
        o.labels = log10_kernel::labels::labels(entries.get(..shown).unwrap_or_default());
        Ok(o)
    }
}

struct RecallTool<S: Store + 'static, M: Model + 'static> {
    spec: ToolSpec,
    me: Recall<S, M>,
}

impl<S: Store + 'static, M: Model + 'static> Tool for RecallTool<S, M> {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, _args: &Value) -> Vec<Touch> {
        Vec::new()
    }

    fn run<'a>(&'a self, args: Value, _: Vec<Grant>, cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            match self.me.call(&args, cx.session).await {
                Ok(o) => o,
                Err(e) => Output::error(format!("error: {e}")),
            }
        })
    }

    fn exposure(&self) -> log10_proto::Exposure {
        log10_proto::Exposure::Deferred
    }
}

impl<S: Store + 'static, M: Model + 'static> Extension for Recall<S, M> {
    fn id(&self) -> &str {
        "recall"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let spec = ToolSpec {
            name: "recall".into(),
            // Shown whole when the catalog is small: every byte counts against the fixed prefix.
            summary: format!(
                "Search this work's past (conversations, tasks, tool calls; not tool results). \
                 query: all words must match; up to {HITS} hits, {EXCERPT} B excerpts, places session#entry. \
                 range: {{session, from, last}} reads entries (default last {RANGE_DEFAULT}, {} KB). query wins over range.",
                RANGE_MAX / 1024
            ),
            schema: Json(
                json!({"type": "object", "properties": {"query": {"type": "string"}, "range": {"type": "object", "properties": {"session": {"type": "string"}, "from": {"type": "integer"}, "last": {"type": "integer"}}}}})
                    .to_string(),
            ),
            callers: Callers::Both,
            retryable: true,
            paths: Vec::new(),
        };
        vec![Rc::new(RecallTool {
            spec,
            me: self.clone(),
        })]
    }

    fn on_entry(&self, session: &SessionId, entry: &Entry) {
        let mut index = self.0.index.borrow_mut();
        if index.docs.get(session).is_some_and(|d| d.complete) {
            index.add(session, entry);
        } else {
            index.docs.entry(session.clone()).or_default();
        }
    }
}

#[cfg(all(test, feature = "agents"))]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::agents::tests::{MemStore, Rule, call, last, local, op, rig, text};
    use log10_host::Input;
    use log10_proto::{Approver, Outcome, PartyId};

    #[test]
    fn the_description_states_the_limits() {
        let recall: Recall<MemStore, crate::agents::tests::Script> = Recall::default();
        let s = recall.tools()[0].spec().summary.clone();
        for want in [
            "up to 10 hits",
            "200 B excerpts",
            "not tool results",
            "8 KB",
            "query wins",
        ] {
            assert!(s.contains(want), "{want}: {s}");
        }
    }

    #[test]
    fn recall_answers_from_its_index_with_the_sources_labels() {
        local(async {
            let rule: Rule = Box::new(|req, r| {
                let l = last(req, r);
                if l.starts_with("the secret word") || l == "again" {
                    call("recall", json!({"query": "secret ZEBRA"}))
                } else if l == "range" {
                    call("recall", json!({"range": {"last": 3}}))
                } else {
                    text(&format!("seen: {l}"))
                }
            });
            let recall: Recall<MemStore, _> = Recall::default();
            let rig = rig(Rc::default(), rule, vec![Rc::new(recall.clone())], None);
            recall.bind(&rig.host);
            let p = rig.root("p", "general", Approver::None).await;
            let party = Input::Party(
                PartyId("visitor".into()),
                vec![Part::Text("the secret word is zebra /recall".into())],
            );
            rig.host.run(&p, Some(party)).await.unwrap();
            let result = |n: usize| {
                let e = rig.host.entries(&p).unwrap();
                let rs: Vec<_> = e
                    .iter()
                    .filter_map(|e| match e {
                        Entry::Result {
                            status,
                            body,
                            labels,
                            ..
                        } => Some((*status, *body, labels.clone())),
                        _ => None,
                    })
                    .collect();
                rs[n].clone()
            };
            let (status, _, labels) = result(0);
            assert_eq!(status, Outcome::Ok);
            assert!(labels.0.iter().any(|l| l.0 == "external"), "{labels:?}");
            // The second search reads no log: the index is current from the appended entries.
            let before = rig.store.reads.get();
            let again = Input::Operator(&op(), vec![Part::Text("again".into())]);
            rig.host.run(&p, Some(again)).await.unwrap();
            assert_eq!(rig.store.reads.get(), before);
            let (_, body, labels) = result(1);
            let text = String::from_utf8(
                futures_util::FutureExt::now_or_never(rig.store.get_blob(&body))
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            assert!(
                text.contains("said by party: the secret word is zebra"),
                "{text}"
            );
            // The person's words and the earlier calls match too, newest first.
            assert!(
                text.contains(" matches") && text.contains("call recall"),
                "{text}"
            );
            assert!(labels.0.iter().any(|l| l.0 == "external"));
            // A range reads one log, its labels too.
            let range = Input::Operator(&op(), vec![Part::Text("range".into())]);
            rig.host.run(&p, Some(range)).await.unwrap();
            let (_, body, labels) = result(2);
            let text = String::from_utf8(
                futures_util::FutureExt::now_or_never(rig.store.get_blob(&body))
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            assert!(text.contains("entries"), "{text}");
            assert!(labels.0.iter().any(|l| l.0 == "external"));
            // Another root's sessions are out of reach.
            let q = rig.root("q", "general", Approver::None).await;
            let out = recall.call(&json!({"range": {"session": "p"}}), &q).await;
            assert!(out.is_err());
        });
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn japanese_without_spaces_is_found_by_a_part() {
        let doc = words("ビルドが失敗した。原因はcargoのlock");
        for q in ["ビルド", "失敗", "原因", "cargo", "lock"] {
            assert!(words(q).is_subset(&doc), "{q}");
        }
        assert!(!words("成功").is_subset(&doc));
        // A lone character is a term of its own; ASCII keeps its two-byte floor.
        assert!(words("雨").contains("雨"));
        assert!(words("a b").is_empty());
        assert_eq!(words("Rust rust RUST").len(), 1);
    }
}

#[cfg(all(test, feature = "agents"))]
#[allow(clippy::unwrap_used, reason = "tests")]
mod range_tests {
    use super::*;
    use crate::agents::tests::{MemStore, Rule, local, rig, text};
    use log10_host::Input;
    use log10_proto::{Approver, PartyId};

    /// An entry larger than the whole range bound is shown cut, and `from` moves past it.
    #[test]
    fn an_entry_over_the_bound_is_cut_not_repeated_forever() {
        local(async {
            let rule: Rule = Box::new(|_, _| text("ok"));
            let recall: Recall<MemStore, _> = Recall::default();
            let rig = rig(Rc::default(), rule, vec![Rc::new(recall.clone())], None);
            recall.bind(&rig.host);
            let p = rig.root("p", "general", Approver::None).await;
            let big = Input::Party(
                PartyId("v".into()),
                vec![Part::Text(format!(
                    "start {} end",
                    "z".repeat(3 * RANGE_MAX)
                ))],
            );
            rig.host.run(&p, Some(big)).await.unwrap();
            let entries = rig.host.entries(&p).unwrap();
            let at = entries
                .iter()
                .position(|e| matches!(e, Entry::Said { parts, .. } if text_of(parts).starts_with("start")))
                .unwrap();
            let o = recall
                .call(&json!({"range": {"from": at, "last": 3}}), &p)
                .await
                .unwrap();
            assert!(o.model.len() <= RANGE_MAX + 200, "{}", o.model.len());
            assert!(
                o.model.contains("start zzz"),
                "{}",
                o.model.get(..200).unwrap_or("")
            );
            assert!(o.model.contains(&format!("[entry #{at} cut at")));
            let moved = format!("range.from = {}", at + 1);
            assert!(
                o.model.contains(&moved) || o.model.contains(&format!("#{} ", at + 1)),
                "{}",
                o.model
                    .get(o.model.len().saturating_sub(300)..)
                    .unwrap_or("")
            );
            // A CJK search finds a part of a sentence.
            let ja = Input::Party(
                PartyId("v".into()),
                vec![Part::Text("デプロイが失敗した".into())],
            );
            rig.host.run(&p, Some(ja)).await.unwrap();
            let o = recall.call(&json!({"query": "失敗"}), &p).await.unwrap();
            assert!(o.model.contains("デプロイが失敗した"), "{}", o.model);
        });
    }
}
