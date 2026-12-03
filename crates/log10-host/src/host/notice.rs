//! Question and failure cards (ui.md §3): the attention topic's two kinds that are not
//! approvals. A call whose result ends the turn with a [`QUESTION`] display is a question for
//! the person (the agents extension's `ask` of a root); a failed turn leaves a failure. Both go
//! when the person speaks in that session or answers the card.

use super::{Host, Live};
use crate::error::Error;
use crate::model::Model;
use crate::store::Store;
use crate::tool::Output;
use log10_proto::{
    Call, CardKind, CardView, Change, Class, Labels, Outcome, Question, RequestId, ScopeKey,
    SessionId, Target, Topic, TurnEnd,
};

/// The display prefix that makes a turn-ending result a question card; its `questions`
/// argument is the card's list.
pub const QUESTION: &str = "question: ";

fn session_of(k: &CardKind) -> Option<&SessionId> {
    match k {
        CardKind::Question { session, .. } | CardKind::Failure { session, .. } => Some(session),
        CardKind::Approval => None,
    }
}

/// The questions `out` puts to the person.
pub(super) fn question(call: &Call, out: &Output) -> Option<Vec<Question>> {
    if !out.end_turn || out.status != Outcome::Ok {
        return None;
    }
    out.display.as_deref()?.strip_prefix(QUESTION)?;
    let mut args: serde_json::Value = serde_json::from_str(&call.args.0).ok()?;
    let qs: Vec<Question> = serde_json::from_value(args.get_mut("questions")?.take()).ok()?;
    (!qs.is_empty()).then_some(qs)
}

impl<S: Store, M: Model> Host<S, M> {
    /// Makes the entries of `id` (and its root's, where answers land) durable: one flush and
    /// fsync for the whole turn (the group commit; design §3.5's "answers before grants" keeps
    /// the answer buffered in the same journal).
    pub(crate) async fn sync_session(&self, id: &SessionId) {
        self.store.sync(id).await.ok();
        if let Ok(live) = self.get(id)
            && let Ok(root) = self.root_live(&live)
            && root.id != *id
        {
            self.store.sync(&root.id).await.ok();
        }
    }

    fn raise(&self, root: SessionId, kind: CardKind) {
        let n = self.next.get() + 1;
        self.next.set(n);
        let session = session_of(&kind).cloned().unwrap_or_else(|| root.clone());
        let card = CardView {
            request: RequestId(format!("n{n}")),
            root,
            scope: ScopeKey {
                tool: String::new(),
                target: Target(format!("agent:{}", session.0)),
                class: Class::Read,
            },
            labels: Labels::default(),
            instances: Vec::new(),
            kind,
        };
        self.notices.borrow_mut().push(card.clone());
        self.publish(Topic::Attention, Change::Card(card));
    }

    /// A notice of the Host's own (a unit skipped while loading), as a failure card of `host`.
    pub(super) fn notify(&self, what: String) {
        let host = SessionId("host".into());
        self.raise(
            host.clone(),
            CardKind::Failure {
                session: host,
                what,
            },
        );
    }

    /// A turn-ending question from `live`'s call becomes a card for its root's person.
    pub(super) fn note_question(&self, live: &Live, call: &Call, out: &Output) {
        let Some(questions) = question(call, out) else {
            return;
        };
        let Ok(root) = self.root_live(live) else {
            return;
        };
        self.raise(
            root.id.clone(),
            CardKind::Question {
                session: live.id.clone(),
                questions,
            },
        );
    }

    /// The session's question and failure cards go (the person is speaking there).
    pub(super) fn clear_notices(&self, session: &SessionId) {
        let mut gone = Vec::new();
        self.notices.borrow_mut().retain(|c| {
            let mine = session_of(&c.kind) == Some(session);
            if mine {
                gone.push(c.request.clone());
            }
            !mine
        });
        for r in gone {
            self.publish(Topic::Attention, Change::Resolved(r));
        }
    }

    /// Removes a question or failure card; `false` when `request` is not one.
    pub(super) fn dismiss(&self, request: &RequestId) -> bool {
        let before = self.notices.borrow().len();
        self.notices.borrow_mut().retain(|c| c.request != *request);
        let hit = self.notices.borrow().len() != before;
        if hit {
            self.publish(Topic::Attention, Change::Resolved(request.clone()));
        }
        hit
    }

    /// After a run of `id`: make the turn's entries durable (a group commit — `append` only
    /// buffers), then a failure card when it failed.
    pub(crate) async fn after_turn(&self, id: &SessionId, end: &Result<TurnEnd, Error>) {
        self.sync_session(id).await;
        let failed = match end {
            Err(e) => e.to_string(),
            Ok(TurnEnd::Failed { message }) => message.clone(),
            Ok(_) => return,
        };
        let Ok(live) = self.get(id) else {
            return;
        };
        let Ok(root) = self.root_live(&live) else {
            return;
        };
        self.raise(
            root.id.clone(),
            CardKind::Failure {
                session: id.clone(),
                what: failed.chars().take(200).collect(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{CallId, Json};

    #[test]
    fn a_turn_ending_question_display_is_a_question() {
        let call = Call {
            id: CallId("q".into()),
            tool: "anything".into(),
            args: Json(
                r#"{"questions":[{"question":"which colour?","options":["red","blue"]},{"question":"sizes?","options":["S","M"],"multi":true},{"question":"note?"}]}"#
                    .into(),
            ),
        };
        let mut out = Output::ok("shown to the person");
        out.display = Some(format!("{QUESTION}which colour?"));
        assert_eq!(question(&call, &out), None, "only a turn-ending result");
        out.end_turn = true;
        let qs = question(&call, &out).unwrap_or_default();
        let shape: Vec<(usize, bool)> = qs.iter().map(|q| (q.options.len(), q.multi)).collect();
        assert_eq!(shape, vec![(2, false), (2, true), (0, false)]);
        out.display = Some("something else".into());
        assert_eq!(question(&call, &out), None);
    }
}
