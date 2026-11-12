//! The attention queue: one card per (run root, EffectKey), however many agents of that run ask
//! (§2 fact 6, §3.9). The root is part of the key so a Run-scope answer reaches only the run the
//! human saw.

use crate::grant::{Grant, from_answer};
use crate::policy::{Decision, Effect, Origin, Rule, Target};
use log10_proto::{Answer, AttentionItem, Choice, RequestId, Scope, SessionId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub request: RequestId,
    pub effect: Effect,
    /// The run's root session; a Run-scope rule belongs in its log.
    pub root: SessionId,
    pub summary: String,
    /// One entry per request: a session asking twice is listed twice and gets two grants.
    pub waiters: Vec<SessionId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attention {
    items: Vec<Item>,
}

/// `ask` was given the id of a card that is already open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateRequest;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerError {
    Unknown,
    /// The scope was not offered (Escalate and Config offer only Once).
    NotOffered,
}

/// The answered card. On Allow, `grants[i]` belongs to `item.waiters[i]`. For Run/Always,
/// `rule` is the Human-origin rule to record (in the root log for Run, in settings for Always).
#[derive(Debug)]
pub struct Resolved {
    pub item: Item,
    pub grants: Vec<Grant>,
    pub rule: Option<Rule>,
}

fn scopes(e: &Effect) -> Vec<Scope> {
    if e.human_only() {
        vec![Scope::Once]
    } else {
        vec![Scope::Once, Scope::Run, Scope::Always]
    }
}

impl Attention {
    /// Adds `waiter` to the card for the same effect key in the same run, or opens a card with
    /// `request` as its id. Returns the id of the card the waiter is on. A new card whose id is
    /// already on the queue is refused (`answer` finds a card by id, so ids must be unique).
    pub fn ask(
        &mut self,
        request: RequestId,
        effect: Effect,
        root: SessionId,
        summary: String,
        waiter: SessionId,
    ) -> Result<RequestId, DuplicateRequest> {
        let key = effect.key();
        if let Some(it) = self
            .items
            .iter_mut()
            .find(|it| it.root == root && it.effect.key() == key)
        {
            it.waiters.push(waiter);
            return Ok(it.request.clone());
        }
        if self.items.iter().any(|it| it.request == request) {
            return Err(DuplicateRequest);
        }
        self.items.push(Item {
            request: request.clone(),
            effect,
            root,
            summary,
            waiters: vec![waiter],
        });
        Ok(request)
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn view(&self) -> Vec<AttentionItem> {
        self.items
            .iter()
            .map(|it| AttentionItem {
                request: it.request.clone(),
                effect_key: it.effect.key(),
                summary: it.summary.clone(),
                count: it.waiters.len() as u32,
                scopes: scopes(&it.effect),
                detail: String::new(),
            })
            .collect()
    }

    pub fn answer(&mut self, a: &Answer) -> Result<Resolved, AnswerError> {
        let i = self
            .items
            .iter()
            .position(|it| it.request == a.request)
            .ok_or(AnswerError::Unknown)?;
        let offered = self
            .items
            .get(i)
            .is_some_and(|it| scopes(&it.effect).contains(&a.scope));
        if !offered {
            return Err(AnswerError::NotOffered);
        }
        let item = self.items.remove(i);
        let key = item.effect.key();
        let grants = item
            .waiters
            .iter()
            .filter_map(|_| from_answer(&item.effect, &key, a).ok())
            .collect();
        let decision = if a.choice == Choice::Allow {
            Decision::Allow
        } else {
            Decision::Deny
        };
        let rule = (a.scope != Scope::Once).then_some(Rule {
            origin: Origin::Human,
            target: Target::Key(key),
            decision,
        });
        Ok(Resolved { item, grants, rule })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::tests::arb_effect;
    use proptest::prelude::*;

    fn arb_answer() -> impl Strategy<Value = (Choice, Scope)> {
        (
            prop_oneof![Just(Choice::Allow), Just(Choice::Deny)],
            prop_oneof![Just(Scope::Once), Just(Scope::Run), Just(Scope::Always)],
        )
    }

    proptest! {
        #[test]
        fn answer_never_affects_another_key(
            asks in prop::collection::vec((arb_effect(), 0..3u8, 0..2u8), 1..12),
            pick in any::<prop::sample::Index>(),
            (choice, scope) in arb_answer(),
        ) {
            let mut q = Attention::default();
            for (n, (e, w, root)) in asks.into_iter().enumerate() {
                let asked = q.ask(RequestId(format!("r{n}")), e, SessionId(format!("root{root}")), String::new(), SessionId(format!("s{w}")));
                prop_assert!(asked.is_ok());
            }
            let before = q.clone();
            let target = before.items()[pick.index(before.items().len())].clone();
            let res = q.answer(&Answer { request: target.request.clone(), choice, scope });
            let others: Vec<_> = before.items().iter().filter(|it| it.request != target.request).cloned().collect();
            match res {
                Ok(r) => {
                    prop_assert_eq!(q.items(), &others[..]);
                    prop_assert_eq!(&r.item, &target);
                    let n = if choice == Choice::Allow { target.waiters.len() } else { 0 };
                    prop_assert_eq!(r.grants.len(), n);
                    for g in r.grants {
                        prop_assert_eq!(g.key(), &target.effect.key());
                    }
                    if let Some(rule) = r.rule {
                        prop_assert_eq!(rule.target, Target::Key(target.effect.key()));
                        prop_assert_eq!(rule.origin, Origin::Human);
                    }
                }
                Err(e) => {
                    prop_assert_eq!(e, AnswerError::NotOffered);
                    prop_assert!(target.effect.human_only());
                    prop_assert_eq!(q, before);
                }
            }
        }
    }

    #[test]
    fn coalesces_by_key() {
        let mut q = Attention::default();
        let e = Effect::Net {
            host: "pypi.org".into(),
            send: false,
            listed: false,
        };
        for s in ["a", "b", "a"] {
            let id = q
                .ask(
                    RequestId(format!("r-{s}")),
                    e.clone(),
                    SessionId("root".into()),
                    "pypi.org read".into(),
                    SessionId(s.into()),
                )
                .unwrap();
            assert_eq!(id, RequestId("r-a".into()));
        }
        // The same session asking twice is two waiters, so an Allow gives it two grants.
        assert_eq!(q.view()[0].count, 3);
        let res = q
            .answer(&Answer {
                request: RequestId("r-a".into()),
                choice: Choice::Allow,
                scope: Scope::Once,
            })
            .unwrap();
        assert_eq!(res.grants.len(), 3);
        let esc = Effect::Escalate {
            command: "make".into(),
        };
        q.ask(
            RequestId("x".into()),
            esc,
            SessionId("root".into()),
            "make".into(),
            SessionId("a".into()),
        )
        .unwrap();
        assert_eq!(q.view()[0].scopes, vec![Scope::Once]);
    }

    #[test]
    fn runs_never_share_a_card() {
        let mut q = Attention::default();
        let e = Effect::Net {
            host: "pypi.org".into(),
            send: false,
            listed: false,
        };
        for root in ["r1", "r2"] {
            q.ask(
                RequestId(format!("q-{root}")),
                e.clone(),
                SessionId(root.into()),
                String::new(),
                SessionId(format!("{root}/child")),
            )
            .unwrap();
        }
        assert_eq!(q.items().len(), 2);
        let res = q
            .answer(&Answer {
                request: RequestId("q-r1".into()),
                choice: Choice::Allow,
                scope: Scope::Run,
            })
            .unwrap();
        assert_eq!(res.item.root, SessionId("r1".into()));
        assert_eq!(q.items().len(), 1);
    }

    #[test]
    fn duplicate_request_ids_are_refused() {
        let net = |h: &str| Effect::Net {
            host: h.into(),
            send: false,
            listed: false,
        };
        let mut q = Attention::default();
        let id = RequestId("r".into());
        let root = SessionId("root".into());
        let ask = |q: &mut Attention, e: Effect, w: &str| {
            q.ask(
                id.clone(),
                e,
                root.clone(),
                String::new(),
                SessionId(w.into()),
            )
        };
        assert_eq!(ask(&mut q, net("a.org"), "w1"), Ok(id.clone()));
        let before = q.clone();
        assert_eq!(ask(&mut q, net("b.org"), "w2"), Err(DuplicateRequest));
        assert_eq!(q, before);
        // Joining the card with that key is not a new card, so the id is not in question.
        assert_eq!(ask(&mut q, net("a.org"), "w3"), Ok(id));
        assert_eq!(q.view()[0].count, 2);
    }
}
