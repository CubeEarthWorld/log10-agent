//! The approval gate (ui.md §3, §5). The page never names a card in an answer: it quotes the nonce
//! the shell issued for one card instance. The shell turns it into `Answer` only if the instance is
//! still waiting with the content it has now, and was not answered before (one use per nonce). A
//! changed instance gets a new nonce. The Host checks the Operator and the scope again; this gate
//! stops a page script from answering by itself.
use log10_proto::{
    CardView, Change, Choice, Command, Event, InstanceKey, InstanceView, RequestId, Scope, State,
    Topic,
};
use log10_ui::msg::ToPage;
use std::collections::HashMap;
use std::time::Instant;

struct Pending {
    request: RequestId,
    instance: InstanceKey,
    scopes: Vec<Scope>,
    /// The card as the person saw it; another content is another question.
    content: String,
    /// What the instance approves for good (an MCP server's command, `svc:mcp-approve/…`): an
    /// allow needs the person's yes outside the page too (extensions.md §3.2).
    approves: Option<String>,
}

/// Approvals that raise trust for good, by the target their tool declares.
const TRUST_TARGETS: [&str; 1] = ["svc:mcp-approve/"];

#[derive(Default)]
pub(crate) struct Gate {
    by_nonce: HashMap<String, Pending>,
    by_key: HashMap<(RequestId, InstanceKey), String>,
}

impl Gate {
    /// Follows the Attention topic the shell relays; returns the nonces the page needs now.
    pub(crate) fn observe(
        &mut self,
        ev: &Event,
        _now: Instant,
        nonce: &mut dyn FnMut() -> String,
    ) -> Vec<ToPage> {
        let mut out = Vec::new();
        match ev {
            Event::Snapshot {
                topic: Topic::Attention,
                state: State::Attention(cards),
                ..
            } => {
                let live: Vec<(RequestId, InstanceKey)> = cards
                    .iter()
                    .flat_map(|c| {
                        answerable(c)
                            .into_iter()
                            .map(|(k, ..)| (c.request.clone(), k))
                    })
                    .collect();
                let gone: Vec<_> = self
                    .by_key
                    .keys()
                    .filter(|k| !live.contains(k))
                    .cloned()
                    .collect();
                for k in gone {
                    self.forget(&k);
                }
                for c in cards {
                    self.offer_card(c, nonce, &mut out);
                }
            }
            Event::Delta {
                topic: Topic::Attention,
                change,
                ..
            } => match change.as_ref() {
                Change::Card(c) => {
                    let ans = answerable(c);
                    let gone: Vec<_> = self
                        .by_key
                        .keys()
                        .filter(|(r, i)| *r == c.request && !ans.iter().any(|(k, ..)| k == i))
                        .cloned()
                        .collect();
                    for k in gone {
                        self.forget(&k);
                    }
                    self.offer_card(c, nonce, &mut out);
                }
                Change::Resolved(r) => {
                    let gone: Vec<_> = self
                        .by_key
                        .keys()
                        .filter(|(q, _)| q == r)
                        .cloned()
                        .collect();
                    for k in gone {
                        self.forget(&k);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        out
    }

    fn offer_card(
        &mut self,
        c: &CardView,
        nonce: &mut dyn FnMut() -> String,
        out: &mut Vec<ToPage>,
    ) {
        for (instance, scopes, content) in answerable(c) {
            let key = (c.request.clone(), instance.clone());
            let same = self
                .by_key
                .get(&key)
                .and_then(|n| self.by_nonce.get(n))
                .is_some_and(|p| p.content == content);
            if same {
                continue;
            }
            self.forget(&key);
            let n = nonce();
            self.by_nonce.insert(
                n.clone(),
                Pending {
                    request: c.request.clone(),
                    instance: instance.clone(),
                    scopes,
                    content,
                    approves: c
                        .instances
                        .iter()
                        .find(|i| i.key == instance)
                        .map(|i| i.touch.target.0.clone())
                        .filter(|t| TRUST_TARGETS.iter().any(|p| t.starts_with(p))),
                },
            );
            self.by_key.insert(key, n.clone());
            out.push(ToPage::Card {
                request: c.request.clone(),
                instance,
                nonce: n,
            });
        }
    }

    fn forget(&mut self, key: &(RequestId, InstanceKey)) {
        if let Some(n) = self.by_key.remove(key) {
            self.by_nonce.remove(&n);
        }
    }

    /// What allowing this nonce's instance approves for good, if anything.
    pub(crate) fn approves(&self, nonce: &str) -> Option<String> {
        self.by_nonce.get(nonce).and_then(|p| p.approves.clone())
    }

    /// Every nonce still valid, for a page that reloaded.
    pub(crate) fn all(&self) -> Vec<ToPage> {
        self.by_nonce
            .iter()
            .map(|(n, p)| ToPage::Card {
                request: p.request.clone(),
                instance: p.instance.clone(),
                nonce: n.clone(),
            })
            .collect()
    }

    /// The connection is gone: its cards are re-announced by the next snapshot.
    pub(crate) fn clear(&mut self) {
        self.by_nonce.clear();
        self.by_key.clear();
    }

    /// The `Answer` for a page's answer, or why it is refused. An accepted answer uses the nonce
    /// up: a page script cannot answer twice, and the Host checks the rest again.
    pub(crate) fn answer(
        &mut self,
        nonce: &str,
        choice: Choice,
        scope: Scope,
    ) -> Result<Command, String> {
        let p = self
            .by_nonce
            .get(nonce)
            .ok_or("この札には、もう答えられません")?;
        let allowed = match choice {
            Choice::Deny => scope == Scope::Once,
            Choice::Allow if p.scopes.is_empty() => scope == Scope::Once,
            Choice::Allow => p.scopes.contains(&scope),
        };
        if !allowed {
            return Err("この札には、その範囲で答えられません".into());
        }
        let p = self
            .by_nonce
            .remove(nonce)
            .ok_or("この札には、もう答えられません")?;
        self.by_key.remove(&(p.request.clone(), p.instance.clone()));
        Ok(Command::Answer {
            request: p.request,
            instance: p.instance,
            choice,
            scope,
        })
    }
}

/// What can be answered on a card: each instance of an approval; a question or failure card
/// (no instances) as one answer under the empty key, which dismisses it.
fn answerable(c: &CardView) -> Vec<(InstanceKey, Vec<Scope>, String)> {
    let content = |i: Option<&InstanceView>| {
        serde_json::to_string(&(&c.scope, &c.labels, &c.kind, i)).unwrap_or_default()
    };
    if c.instances.is_empty() {
        return vec![(InstanceKey(String::new()), Vec::new(), content(None))];
    }
    c.instances
        .iter()
        .map(|i| (i.key.clone(), i.scopes.clone(), content(Some(i))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{CardKind, Class, Labels, ScopeKey, Seq, SessionId, Target, Touch};
    use std::time::Duration;

    fn card(details: &str) -> CardView {
        let target = Target("net:a".into());
        CardView {
            request: RequestId("r".into()),
            root: SessionId("s".into()),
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
                details: vec![details.into()],
                more: 0,
                count: 1,
                scopes: vec![Scope::Once, Scope::Session],
                roles: vec![],
                human: true,
            }],
            kind: Default::default(),
        }
    }
    fn snap(cards: Vec<CardView>) -> Event {
        Event::Snapshot {
            topic: Topic::Attention,
            seq: Seq(0),
            state: State::Attention(cards),
        }
    }
    fn delta(change: Change) -> Event {
        Event::Delta {
            topic: Topic::Attention,
            seq: Seq(1),
            change: Box::new(change),
        }
    }
    fn counter() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("n{n}")
        }
    }
    fn nonce_of(out: &[ToPage]) -> String {
        match out {
            [ToPage::Card { nonce, .. }] => nonce.clone(),
            other => panic!("one card expected: {other:?}"),
        }
    }

    #[test]
    fn an_answer_is_used_once() {
        let (mut g, mut n, t0) = (Gate::default(), counter(), Instant::now());
        let nonce = nonce_of(&g.observe(&snap(vec![card("GET /")]), t0, &mut n));
        assert!(
            g.answer(&nonce, Choice::Allow, Scope::Run).is_err(),
            "scope not offered"
        );
        assert!(
            g.answer(&nonce, Choice::Deny, Scope::Always).is_err(),
            "deny is once"
        );
        let cmd = g.answer(&nonce, Choice::Allow, Scope::Session);
        assert!(matches!(
            cmd,
            Ok(Command::Answer {
                scope: Scope::Session,
                ..
            })
        ));
        assert!(
            g.answer(&nonce, Choice::Allow, Scope::Once).is_err(),
            "once only"
        );
        assert!(g.answer("forged", Choice::Allow, Scope::Once).is_err());
    }

    #[test]
    fn a_changed_card_gets_a_new_nonce_and_a_resolved_one_none() {
        let (mut g, mut n, t0) = (Gate::default(), counter(), Instant::now());
        let first = nonce_of(&g.observe(&snap(vec![card("GET /")]), t0, &mut n));
        // The same content again (a resync) keeps the nonce.
        assert!(g.observe(&snap(vec![card("GET /")]), t0, &mut n).is_empty());
        let t1 = t0 + Duration::from_secs(2);
        let second = nonce_of(&g.observe(&delta(Change::Card(card("GET /x"))), t1, &mut n));
        assert_ne!(first, second);
        assert!(
            g.answer(&first, Choice::Allow, Scope::Once).is_err(),
            "old content"
        );
        assert_eq!(g.all().len(), 1);
        g.observe(&delta(Change::Resolved(RequestId("r".into()))), t1, &mut n);
        assert!(g.all().is_empty());
        g.observe(&snap(vec![card("GET /")]), t1, &mut n);
        g.observe(&snap(vec![]), t1, &mut n);
        assert!(g.all().is_empty(), "a card missing from a snapshot is gone");
        // A question card has no instances: one nonce under the empty key dismisses it.
        let mut q = card("-");
        q.instances.clear();
        q.kind = CardKind::Question {
            session: SessionId("s".into()),
            questions: vec![log10_proto::Question {
                question: "which?".into(),
                options: vec!["a".into()],
                multi: false,
            }],
        };
        let n = nonce_of(&g.observe(&snap(vec![q]), t1, &mut n));
        let cmd = g.answer(&n, Choice::Allow, Scope::Once);
        assert!(matches!(cmd, Ok(Command::Answer { instance, .. }) if instance.0.is_empty()));
    }
}
