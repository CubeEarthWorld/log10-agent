//! The attention queue (§3.3, §3.5): one card per (run root, scope key, labels); inside a card,
//! requests are coalesced by instance key only, so two different contents are never one approval.

use crate::decide::{Decision, Rules, Verdict, decide};
use crate::grant::Grant;
use crate::key::Subject;
use crate::seal::{Answer, AnswerRule};
use log10_proto::{
    Admin, By, CardView, Choice, InstanceView, Labels, Mandate, RequestId, Scope, ScopeKey,
    SessionId,
};

/// The details one instance shows are cut to this many bytes in all, on character boundaries.
pub const DETAIL_MAX: usize = 64 * 1024;

/// One request from one waiting session. Built only by [`Pending::new`], which decides the
/// subject itself, so nothing `decide` allows or denies can become a card.
#[derive(Debug, Clone)]
pub struct Pending {
    root: SessionId,
    waiter: SessionId,
    subject: Subject,
    labels: Labels,
    verdict: Verdict,
    detail: String,
}

impl Pending {
    /// `root` is the run's root (scoped answers belong to its log); `labels` the context's labels
    /// now (an answer is valid under them); `detail` the whole thing being approved. `Err` is the
    /// verdict when it does not ask.
    pub fn new(
        root: SessionId,
        waiter: SessionId,
        subject: Subject,
        rules: &Rules,
        labels: Labels,
        mandate: &Mandate,
        detail: String,
    ) -> Result<Self, Verdict> {
        let verdict = decide(&subject, rules, &labels, mandate);
        if !matches!(verdict.decision(), Decision::Ask | Decision::AskHuman) {
            return Err(verdict);
        }
        Ok(Self {
            root,
            waiter,
            subject,
            labels,
            verdict,
            detail,
        })
    }

    pub fn verdict(&self) -> &Verdict {
        &self.verdict
    }

    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

#[derive(Debug, Clone)]
struct Instance {
    subject: Subject,
    /// Distinct details within `DETAIL_MAX` bytes; `more` counts the distinct ones left out,
    /// `used` is their byte total (so adding one does not re-sum them all).
    details: Vec<String>,
    used: usize,
    more: u32,
    verdict: Verdict,
    waiters: Vec<SessionId>,
}

impl Instance {
    fn new(mut p: Pending) -> Self {
        let mut i = Self {
            details: Vec::new(),
            used: 0,
            more: 0,
            waiters: vec![p.waiter],
            subject: p.subject,
            verdict: p.verdict,
        };
        i.add_detail(std::mem::take(&mut p.detail));
        i
    }

    fn add_detail(&mut self, d: String) {
        // The owned string is taken by value: most details fit and need no copy at all.
        let d = if d.len() <= DETAIL_MAX { d } else { cut(&d) };
        if self.details.contains(&d) {
            return;
        }
        if self.details.is_empty() || self.used + d.len() <= DETAIL_MAX {
            self.used += d.len();
            self.details.push(d);
        } else {
            self.more = self.more.saturating_add(1);
        }
    }
}

#[derive(Debug, Clone)]
struct Card {
    request: RequestId,
    root: SessionId,
    scope: ScopeKey,
    labels: Labels,
    instances: Vec<Instance>,
}

#[derive(Debug, Clone, Default)]
pub struct Attention {
    cards: Vec<Card>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskError {
    /// A new card's id is already on the queue.
    DuplicateRequest,
    /// Two waiters for the same instance require disjoint operator roles, leaving nobody to answer.
    DisjointRoles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerError {
    Unknown,
    /// That scope is not offered for this instance.
    NotOffered,
    /// This approver may not answer it (a reviewer on a human-only request, or a role not listed).
    NotAllowed,
}

/// The answered instance. On Allow, `grants[i]` belongs to `waiters[i]`. `rule` is what a scoped
/// answer adds (to the session's or root's rules, or the home file for `Always`); `record` is the
/// `Admin::Answer` to log.
#[derive(Debug)]
pub struct Resolved {
    pub root: SessionId,
    pub waiters: Vec<SessionId>,
    pub grants: Vec<Grant>,
    pub rule: Option<(Scope, AnswerRule)>,
    pub record: Admin,
}

const SCOPES_ONCE: &[Scope] = &[Scope::Once];
const SCOPES_ALL: &[Scope] = &[Scope::Once, Scope::Session, Scope::Run, Scope::Always];

/// Floor items and role-restricted requests are answered for one call only (safe side: a scoped
/// rule has no argument conditions, so it would cover more than the role-restricted request).
fn scopes(v: &Verdict) -> &'static [Scope] {
    if v.floor() || v.roles().is_some() {
        SCOPES_ONCE
    } else {
        SCOPES_ALL
    }
}

fn cut(s: &str) -> String {
    if s.len() <= DETAIL_MAX {
        return s.to_owned();
    }
    let mut at = DETAIL_MAX;
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    let head = s.get(..at).unwrap_or_default();
    format!("{head}…({} bytes more)", s.len() - at)
}

impl Attention {
    /// Removes every request of `waiter` (a cancelled or stopped session). An instance left with
    /// no waiter goes, and so does a card left with no instance; returns the ids of the cards that
    /// went, so the Host can publish them as resolved. Nothing is granted.
    pub fn withdraw(&mut self, waiter: &SessionId) -> Vec<RequestId> {
        for c in &mut self.cards {
            for i in &mut c.instances {
                i.waiters.retain(|w| w != waiter);
            }
            c.instances.retain(|i| !i.waiters.is_empty());
        }
        let (gone, kept): (Vec<Card>, Vec<Card>) = std::mem::take(&mut self.cards)
            .into_iter()
            .partition(|c| c.instances.is_empty());
        self.cards = kept;
        gone.into_iter().map(|c| c.request).collect()
    }

    /// Adds the waiter to the matching instance, or a new instance to the matching card, or opens
    /// a card with `request` as its id. Returns the id of the card the waiter is on.
    pub fn ask(&mut self, request: RequestId, p: Pending) -> Result<RequestId, AskError> {
        let scope = p.subject.scope();
        let found = self
            .cards
            .iter_mut()
            .find(|c| c.root == p.root && c.scope == scope && c.labels == p.labels);
        if let Some(card) = found {
            match card
                .instances
                .iter_mut()
                .find(|i| i.subject.instance() == p.subject.instance())
            {
                Some(i) => {
                    if let (Some(a), Some(b)) = (i.verdict.roles(), p.verdict.roles())
                        && a.is_disjoint(b)
                    {
                        return Err(AskError::DisjointRoles);
                    }
                    i.waiters.push(p.waiter);
                    i.add_detail(p.detail);
                    i.verdict.join_with(p.verdict);
                }
                None => card.instances.push(Instance::new(p)),
            }
            return Ok(card.request.clone());
        }
        if self.cards.iter().any(|c| c.request == request) {
            return Err(AskError::DuplicateRequest);
        }
        self.cards.push(Card {
            request: request.clone(),
            root: p.root.clone(),
            scope,
            labels: p.labels.clone(),
            instances: vec![Instance::new(p)],
        });
        Ok(request)
    }

    pub fn view(&self) -> Vec<CardView> {
        self.cards
            .iter()
            .map(|c| CardView {
                request: c.request.clone(),
                root: c.root.clone(),
                scope: c.scope.clone(),
                labels: c.labels.clone(),
                instances: c
                    .instances
                    .iter()
                    .map(|i| InstanceView {
                        key: i.subject.instance().clone(),
                        touch: i.subject.touch().clone(),
                        details: i.details.clone(),
                        more: i.more,
                        count: u32::try_from(i.waiters.len()).unwrap_or(u32::MAX),
                        scopes: scopes(&i.verdict).to_vec(),
                        roles: i.verdict.roles().into_iter().flatten().cloned().collect(),
                        human: i.verdict.decision() >= Decision::AskHuman,
                    })
                    .collect(),
                kind: log10_proto::CardKind::Approval,
            })
            .collect()
    }

    /// Spends the answer on one instance: grants go to that instance's waiters only, and a scoped
    /// answer adds a rule for exactly the card's scope key under the card's labels (Lean 11).
    pub fn answer(&mut self, a: Answer) -> Result<Resolved, AnswerError> {
        let (ci, ii) = self
            .cards
            .iter()
            .enumerate()
            .find_map(|(ci, c)| {
                (c.request == *a.request()).then(|| {
                    c.instances
                        .iter()
                        .position(|i| i.subject.instance() == a.instance())
                        .map(|ii| (ci, ii))
                })?
            })
            .ok_or(AnswerError::Unknown)?;
        let card = self.cards.get_mut(ci).ok_or(AnswerError::Unknown)?;
        let inst = card.instances.get(ii).ok_or(AnswerError::Unknown)?;
        if !scopes(&inst.verdict).contains(&a.scope()) {
            return Err(AnswerError::NotOffered);
        }
        let allowed = match a.by() {
            By::Reviewer { .. } => inst.verdict.decision() == Decision::Ask,
            By::Operator { role, .. } => inst.verdict.roles().is_none_or(|r| r.contains(role)),
        };
        if !allowed {
            return Err(AnswerError::NotAllowed);
        }
        let inst = card.instances.remove(ii);
        let (root, labels, scope_key) =
            (card.root.clone(), card.labels.clone(), card.scope.clone());
        let request = card.request.clone();
        if card.instances.is_empty() {
            self.cards.remove(ci);
        }
        let grants = match a.choice() {
            Choice::Allow => inst
                .waiters
                .iter()
                .map(|_| Grant::mint(&inst.subject, &inst.verdict))
                .collect(),
            Choice::Deny => Vec::new(),
        };
        let rule = (a.scope() != Scope::Once)
            .then(|| (a.scope(), AnswerRule::new(&scope_key, &labels, a.choice())));
        let record = Admin::Answer {
            request,
            instance: inst.subject.instance().clone(),
            scope_key,
            labels,
            choice: a.choice(),
            scope: a.scope(),
            by: a.by().clone(),
        };
        Ok(Resolved {
            root,
            waiters: inst.waiters,
            grants,
            rule,
            record,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decide::tests::{arb_subject, subject};
    use crate::mandate::tests::mandate;
    use crate::seal::Seal;
    use log10_proto::{Class, InstanceKey, Mode, OperatorId, Pattern, Permit, RoleName, Rule};
    use proptest::prelude::*;

    fn with(s: Subject, waiter: &str, labels: Labels, rules: &Rules, detail: &str) -> Pending {
        let m = mandate(Mode::Normal);
        let root = SessionId("root".into());
        Pending::new(
            root,
            SessionId(waiter.into()),
            s,
            rules,
            labels,
            &m,
            detail.into(),
        )
        .unwrap()
    }

    fn pending(s: Subject, waiter: &str, labels: Labels) -> Pending {
        with(s, waiter, labels, &Rules::default(), "d")
    }

    #[test]
    fn only_asking_verdicts_become_requests() {
        let m = mandate(Mode::Normal);
        let r = Rules::default();
        let root = || SessionId("r".into());
        let cell = subject("w", "cell:a", Class::Change, "{}");
        let v = Pending::new(
            root(),
            root(),
            cell,
            &r,
            Labels::default(),
            &m,
            String::new(),
        );
        assert_eq!(v.unwrap_err().decision(), Decision::Allow);
        let mut deny = Rules::default();
        deny.developer.push(Rule {
            tool: Pattern::Any,
            target: Pattern::Any,
            class: Class::Read,
            args: vec![],
            labels: Labels::default(),
            roles: vec![],
            value: Permit::Deny,
        });
        let net = subject("f", "net:a.org", Class::Read, "{}");
        let v = Pending::new(
            root(),
            root(),
            net,
            &deny,
            Labels::default(),
            &m,
            String::new(),
        );
        assert_eq!(v.unwrap_err().decision(), Decision::Deny);
    }

    #[test]
    fn a_withdrawn_waiter_leaves_no_stale_card() {
        let mut q = Attention::default();
        let a = subject("bash", "host:cargo", Class::Commit, r#"{"c":1}"#);
        let b = subject("bash", "host:cargo", Class::Commit, r#"{"c":2}"#);
        let n = subject("fetch", "net:a.org", Class::Read, "{}");
        q.ask(rid("1"), pending(a.clone(), "x", Labels::default()))
            .unwrap();
        q.ask(rid("1"), pending(a, "y", Labels::default())).unwrap();
        q.ask(rid("1"), pending(b, "x", Labels::default())).unwrap();
        q.ask(rid("2"), pending(n, "x", Labels::default())).unwrap();
        assert_eq!(q.withdraw(&SessionId("x".into())), vec![rid("2")]);
        let v = q.view();
        assert_eq!(
            (v.len(), v[0].instances.len(), v[0].instances[0].count),
            (1, 1, 1)
        );
        assert_eq!(q.withdraw(&SessionId("y".into())), vec![rid("1")]);
        assert!(q.view().is_empty());
    }

    #[test]
    fn every_distinct_detail_is_shown() {
        let mut q = Attention::default();
        let s = subject("bash", "host:cargo", Class::Commit, "{}");
        let r = Rules::default();
        for (w, d) in [("a", "/wt/a"), ("b", "/wt/b"), ("c", "/wt/a")] {
            q.ask(rid("1"), with(s.clone(), w, Labels::default(), &r, d))
                .unwrap();
        }
        let i = &q.view()[0].instances[0];
        assert_eq!(
            (i.details.clone(), i.more, i.count),
            (vec!["/wt/a".to_owned(), "/wt/b".to_owned()], 0, 3)
        );
        let big = "x".repeat(DETAIL_MAX);
        q.ask(rid("1"), with(s, "d", Labels::default(), &r, &big))
            .unwrap();
        assert_eq!(q.view()[0].instances[0].more, 1);
    }

    fn op(role: &str) -> crate::seal::Operator {
        Seal::test().operator(OperatorId("o".into()), RoleName(role.into()))
    }

    fn rid(s: &str) -> RequestId {
        RequestId(s.into())
    }

    #[test]
    fn different_contents_are_never_one_approval() {
        let mut q = Attention::default();
        let a = subject(
            "bash",
            "host:cargo",
            Class::Commit,
            r#"{"command":"cargo test"}"#,
        );
        let b = subject(
            "bash",
            "host:cargo",
            Class::Commit,
            r#"{"command":"rm -rf /"}"#,
        );
        let none = Labels::default();
        assert_eq!(
            q.ask(rid("1"), pending(a.clone(), "s1", none.clone())),
            Ok(rid("1"))
        );
        assert_eq!(
            q.ask(rid("2"), pending(a.clone(), "s2", none.clone())),
            Ok(rid("1"))
        );
        assert_eq!(
            q.ask(rid("3"), pending(b.clone(), "s3", none.clone())),
            Ok(rid("1"))
        );
        let v = q.view();
        assert_eq!(v.len(), 1);
        let inst = &v[0].instances;
        assert_eq!((inst.len(), inst[0].count, inst[1].count), (2, 2, 1));
        let r = q
            .answer(op("any").answer(rid("1"), a.instance().clone(), Choice::Allow, Scope::Run))
            .unwrap();
        assert_eq!(r.grants.len(), 2);
        assert_eq!(
            r.waiters,
            vec![SessionId("s1".into()), SessionId("s2".into())]
        );
        for g in r.grants {
            assert_eq!(g.redeem(&b), Err(crate::grant::Mismatch));
        }
        assert_eq!(r.rule.as_ref().map(|(s, _)| *s), Some(Scope::Run));
        // The other content is still waiting on the card.
        assert_eq!(q.view()[0].instances.len(), 1);
        // Another set of labels is another card.
        let ext = Labels::of(&["external"]);
        assert_eq!(q.ask(rid("4"), pending(a.clone(), "s4", ext)), Ok(rid("4")));
        assert_eq!(
            q.ask(rid("4"), pending(b, "s5", Labels::of(&["phi"]))),
            Err(AskError::DuplicateRequest)
        );
    }

    #[test]
    fn who_may_answer() {
        let mut q = Attention::default();
        let s = subject("refund", "svc:pay/refund", Class::Commit, "{}");
        let mut admin = Rules::default();
        admin.operator.push(Rule {
            tool: Pattern::Any,
            target: Pattern::Any,
            class: Class::Read,
            args: vec![],
            labels: Labels::default(),
            roles: vec![RoleName("admin".into())],
            value: Permit::Ask,
        });
        let p = with(s.clone(), "w", Labels::default(), &admin, "d");
        assert_eq!(p.verdict().decision(), Decision::AskHuman);
        q.ask(rid("1"), p).unwrap();
        let key = || s.instance().clone();
        let reviewer = Seal::test().reviewer("m".into());
        assert_eq!(
            q.answer(reviewer.answer(rid("1"), key(), Choice::Allow))
                .unwrap_err(),
            AnswerError::NotAllowed
        );
        assert_eq!(
            q.answer(op("agent").answer(rid("1"), key(), Choice::Allow, Scope::Once))
                .unwrap_err(),
            AnswerError::NotAllowed
        );
        assert_eq!(
            q.answer(op("admin").answer(rid("1"), key(), Choice::Allow, Scope::Always))
                .unwrap_err(),
            AnswerError::NotOffered
        );
        assert_eq!(
            q.answer(op("admin").answer(
                rid("1"),
                InstanceKey("x".into()),
                Choice::Allow,
                Scope::Once
            ))
            .unwrap_err(),
            AnswerError::Unknown
        );
        let r = q
            .answer(op("admin").answer(rid("1"), key(), Choice::Allow, Scope::Once))
            .unwrap();
        assert!(r.rule.is_none() && r.grants.len() == 1);
        assert!(q.view().is_empty());
        // A reviewer answers plain confirmations, once.
        let n = subject("fetch", "net:a.org", Class::Read, "{}");
        q.ask(rid("2"), pending(n.clone(), "w", Labels::default()))
            .unwrap();
        let r = q
            .answer(reviewer.answer(rid("2"), n.instance().clone(), Choice::Deny))
            .unwrap();
        assert!(r.grants.is_empty() && r.rule.is_none());
        // A floor item offers once only, whatever case its namespace is written in.
        let f = subject("settings", "Config:mode", Class::Change, "{}");
        q.ask(rid("3"), pending(f.clone(), "w", Labels::default()))
            .unwrap();
        assert_eq!(q.view()[0].instances[0].scopes, vec![Scope::Once]);
        assert!(q.view()[0].instances[0].human);
    }

    #[test]
    fn a_long_detail_is_cut_on_a_char_boundary() {
        let long = "é".repeat(DETAIL_MAX);
        let c = cut(&long);
        assert!(c.len() < long.len() && c.ends_with("bytes more)"));
        assert_eq!(cut("short"), "short");
    }

    proptest! {
        /// Lean 11: an answer gives grants only for its own instance key and a rule only for its
        /// own scope key; every other request keeps waiting.
        #[test]
        fn an_answer_reaches_only_its_instance(
            asks in prop::collection::vec((arb_subject(), 0..3u8), 1..12),
            pick in any::<prop::sample::Index>(),
            allow in any::<bool>(),
        ) {
            let mut q = Attention::default();
            let mut n = 0;
            for (i, (s, w)) in asks.iter().enumerate() {
                let m = mandate(Mode::Normal);
                let root = SessionId("root".into());
                let p = Pending::new(root, SessionId(format!("s{w}")), s.clone(), &Rules::default(), Labels::default(), &m, String::new());
                if let Ok(p) = p && q.ask(rid(&i.to_string()), p).is_ok() { n += 1; }
            }
            let cards = q.view();
            prop_assume!(!cards.is_empty());
            let all: Vec<(RequestId, InstanceKey, u32, ScopeKey)> = cards.iter().flat_map(|c| {
                c.instances.iter().map(|i| (c.request.clone(), i.key.clone(), i.count, c.scope.clone()))
            }).collect();
            let (req, key, count, scope) = pick.get(&all).clone();
            let choice = if allow { Choice::Allow } else { Choice::Deny };
            let before: u32 = all.iter().map(|x| x.2).sum();
            prop_assert!(before as usize <= n);
            let r = q.answer(op("any").answer(req, key.clone(), choice, Scope::Once)).unwrap();
            prop_assert_eq!(r.waiters.len() as u32, count);
            prop_assert_eq!(r.grants.len(), if allow { count as usize } else { 0 });
            for g in &r.grants {
                let s = asks.iter().map(|(s, _)| s).find(|s| *s.instance() == key).unwrap();
                prop_assert_eq!(g.args_hash(), s.args_hash());
            }
            let Admin::Answer { scope_key, .. } = &r.record else { panic!() };
            prop_assert_eq!(scope_key, &scope);
            let after: u32 = q.view().iter().flat_map(|c| c.instances.iter().map(|i| i.count)).sum();
            prop_assert_eq!(after, before - count);
            prop_assert!(q.view().iter().all(|c| c.instances.iter().all(|i| i.key != key)));
        }
    }
}
