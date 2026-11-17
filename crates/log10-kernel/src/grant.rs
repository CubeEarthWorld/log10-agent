//! Single-use permission that carries the effect it permits (§3.3).

use crate::decide::{Decision, Rules, Verdict, decide};
use crate::key::Subject;
use log10_proto::{Labels, Mandate, Touch};

/// Invariant: a `Grant` exists only because `decide` allowed its subject ([`authorize`]) or an
/// approver allowed a pending request for the same instance (`Attention::answer`). It is not
/// Clone, Copy, Default or Serialize, has no public constructor, and [`Grant::redeem`] consumes
/// it. Every port of the Host that touches the outside of the cell takes one by value.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Grant {
    tool: String,
    touch: Touch,
    args: [u8; 32],
    /// Digests of the rules the decision used (`Verdict::used`).
    rules: Vec<String>,
}

/// The grant was spent on a different call than the one it was made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch;

impl Grant {
    pub(crate) fn mint(s: &Subject, v: &Verdict) -> Self {
        Self {
            tool: s.tool().to_owned(),
            touch: s.touch().clone(),
            args: s.args_hash(),
            rules: v.used().to_vec(),
        }
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn touch(&self) -> &Touch {
        &self.touch
    }

    pub fn args_hash(&self) -> [u8; 32] {
        self.args
    }

    /// Digests of the rules that decided this grant (`Verdict::used`), readable before it is
    /// spent; `redeem` returns the same list.
    pub fn rules(&self) -> &[String] {
        &self.rules
    }

    /// Spends the grant on the call about to run; any difference in tool, Touch or arguments is
    /// refused. `Ok` is the digests of the rules that decided it, for the call's `Result` entry
    /// (design §3.5: which rules allowed each outside touch).
    pub fn redeem(self, s: &Subject) -> Result<Vec<String>, Mismatch> {
        if self.tool == s.tool() && self.touch == *s.touch() && self.args == s.args_hash() {
            Ok(self.rules)
        } else {
            Err(Mismatch)
        }
    }
}

/// `decide`, and a Grant when it allows. Anything else is the verdict to act on.
pub fn authorize(
    s: &Subject,
    rules: &Rules,
    labels: &Labels,
    mandate: &Mandate,
) -> Result<Grant, Verdict> {
    let v = decide(s, rules, labels, mandate);
    if v.decision() == Decision::Allow {
        Ok(Grant::mint(s, &v))
    } else {
        Err(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decide::tests::subject;
    use crate::mandate::tests::mandate;
    use log10_proto::{Class, Mode};

    #[test]
    fn a_grant_binds_tool_touch_and_arguments() {
        let s = subject("fetch", "net:a.org", Class::Read, r#"{"q":1}"#);
        let full = mandate(Mode::Full);
        let r = Rules::default();
        let l = Labels::default();
        assert_eq!(
            authorize(&s, &r, &l, &full).map(|g| g.redeem(&s)),
            Ok(Ok(vec![]))
        );
        // Spending a grant returns the digests of the rules that allowed it.
        let mut by_rule = Rules::default();
        let allow = log10_proto::Rule {
            tool: log10_proto::Pattern::Any,
            target: log10_proto::Pattern::Exact("net:a.org".into()),
            class: Class::Read,
            args: vec![],
            labels: Labels::default(),
            roles: vec![],
            value: log10_proto::Permit::Allow,
        };
        by_rule.operator.push(allow.clone());
        let g = authorize(&s, &by_rule, &l, &mandate(Mode::Normal)).unwrap();
        let want = vec![crate::decide::digest(&allow)];
        assert_eq!(g.rules(), want.as_slice());
        assert_eq!(g.redeem(&s), Ok(want));
        for other in [
            subject("fetch", "net:a.org", Class::Read, r#"{"q":2}"#),
            subject("fetch", "net:b.org", Class::Read, r#"{"q":1}"#),
            subject("fetch", "net:a.org", Class::Change, r#"{"q":1}"#),
            subject("get", "net:a.org", Class::Read, r#"{"q":1}"#),
        ] {
            let g = authorize(&s, &r, &l, &full).unwrap();
            assert_eq!(g.redeem(&other), Err(Mismatch));
        }
        let v = authorize(&s, &r, &l, &mandate(Mode::Normal)).unwrap_err();
        assert_eq!(v.decision(), Decision::Ask);
    }
}
