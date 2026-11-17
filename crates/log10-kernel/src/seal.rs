//! The sealed authority (§3.5): an authenticated Operator, an approver's answer, and the rule a
//! scoped answer adds. None of them can be built outside this module except through a [`Seal`],
//! and a process has at most one Seal: its entry point takes it and gives it to its transport.

use log10_proto::{
    Admin, By, Choice, InstanceKey, Labels, OperatorId, Pattern, Permit, RequestId, RoleName, Rule,
    Scope, ScopeKey,
};
use std::sync::atomic::{AtomicBool, Ordering};

static TAKEN: AtomicBool = AtomicBool::new(false);

/// The transport's capability. Not Clone, no public constructor but [`Seal::take`].
#[derive(Debug)]
pub struct Seal(());

impl Seal {
    /// Call once, at the process entry point, before anything else runs (in particular before
    /// any extension or tool code), and hand the Seal to the transport only. `Some` once per
    /// process; every later call gets `None`, so no other code can mint an Operator.
    pub fn take() -> Option<Seal> {
        (!TAKEN.swap(true, Ordering::SeqCst)).then_some(Seal(()))
    }

    /// TEST ONLY: a Seal without the once-per-process check, for test binaries that need
    /// several. Exists only under `cfg(test)` or the non-default `test-seal` feature, which
    /// refuses to build without debug assertions (so never in a release build).
    #[cfg(any(test, feature = "test-seal"))]
    pub fn test() -> Seal {
        Seal(())
    }

    /// An authenticated Operator: in-process front, or a socket peer that passed the token and
    /// process checks, or the identity an embedding developer's function assigned.
    pub fn operator(&self, id: OperatorId, role: RoleName) -> Operator {
        Operator { id, role }
    }

    pub fn reviewer(&self, model: String) -> Reviewer {
        Reviewer { model }
    }

    /// The rule a logged Operator answer added, for rebuilding a session on restart. `Once`
    /// answers and reviewer answers add none.
    ///
    /// Limit: this trusts the log. Any `Admin::Answer` passed here becomes a loosening rule, so
    /// the caller must pass only entries read from the session's own log in the home store,
    /// which the cell cannot see or write; the log's integrity is the store's job (the hash chain
    /// detects corruption, it authenticates nothing).
    pub fn restore(&self, a: &Admin) -> Option<AnswerRule> {
        match a {
            Admin::Answer {
                scope_key,
                labels,
                choice,
                scope,
                by: By::Operator { .. },
                ..
            } if *scope != Scope::Once => Some(AnswerRule::new(scope_key, labels, *choice)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operator {
    id: OperatorId,
    role: RoleName,
}

impl Operator {
    pub fn id(&self) -> &OperatorId {
        &self.id
    }

    pub fn role(&self) -> &RoleName {
        &self.role
    }

    pub fn answer(
        &self,
        request: RequestId,
        instance: InstanceKey,
        choice: Choice,
        scope: Scope,
    ) -> Answer {
        Answer {
            by: By::Operator {
                id: self.id.clone(),
                role: self.role.clone(),
            },
            request,
            instance,
            choice,
            scope,
        }
    }
}

/// The reviewer (automatic mode). Its answers are for one call only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewer {
    model: String,
}

impl Reviewer {
    pub fn answer(&self, request: RequestId, instance: InstanceKey, choice: Choice) -> Answer {
        Answer {
            by: By::Reviewer {
                model: self.model.clone(),
            },
            request,
            instance,
            choice,
            scope: Scope::Once,
        }
    }
}

/// An approver's answer to one instance of a card. Not Clone: it is spent by `Attention::answer`.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    by: By,
    request: RequestId,
    instance: InstanceKey,
    choice: Choice,
    scope: Scope,
}

impl Answer {
    pub fn by(&self) -> &By {
        &self.by
    }

    pub fn request(&self) -> &RequestId {
        &self.request
    }

    pub fn instance(&self) -> &InstanceKey {
        &self.instance
    }

    pub fn choice(&self) -> Choice {
        self.choice
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }
}

/// The rule a session/run/always Operator answer adds: exactly its scope key, valid under the
/// labels the card showed. Only `Rules::add_answer` takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerRule(Rule);

impl AnswerRule {
    pub(crate) fn new(key: &ScopeKey, labels: &Labels, choice: Choice) -> Self {
        Self(Rule {
            tool: Pattern::Exact(key.tool.clone()),
            target: Pattern::Exact(key.target.0.clone()),
            class: key.class,
            args: Vec::new(),
            labels: labels.clone(),
            roles: Vec::new(),
            value: match choice {
                Choice::Allow => Permit::Allow,
                Choice::Deny => Permit::Deny,
            },
        })
    }

    pub fn rule(&self) -> &Rule {
        &self.0
    }

    pub(crate) fn into_rule(self) -> Rule {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{Class, Target};

    #[test]
    fn restore_rebuilds_only_scoped_operator_answers() {
        let s = Seal::test();
        let key = ScopeKey {
            tool: "fetch".into(),
            target: Target("net:a.org".into()),
            class: Class::Read,
        };
        let rec = |scope, by| Admin::Answer {
            request: RequestId("r".into()),
            instance: InstanceKey("i".into()),
            scope_key: key.clone(),
            labels: Labels::of(&["external"]),
            choice: Choice::Allow,
            scope,
            by,
        };
        let op = By::Operator {
            id: OperatorId("o".into()),
            role: RoleName("r".into()),
        };
        let rule = s.restore(&rec(Scope::Session, op.clone())).unwrap();
        assert_eq!(
            rule,
            AnswerRule::new(&key, &Labels::of(&["external"]), Choice::Allow)
        );
        assert_eq!(s.restore(&rec(Scope::Once, op)), None);
        let rev = By::Reviewer { model: "m".into() };
        assert_eq!(s.restore(&rec(Scope::Always, rev)), None);
        let r = s.reviewer("m".into());
        assert_eq!(
            r.answer(
                RequestId("r".into()),
                InstanceKey("i".into()),
                Choice::Allow
            )
            .scope(),
            Scope::Once
        );
    }
}
