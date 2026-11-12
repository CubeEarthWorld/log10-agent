//! Single-use permission for one effect (§3.3).

use crate::policy::{Decision, Effect, Policy, decide};
use crate::taint::Taint;
use log10_proto::{Answer, Choice, EffectKey};

/// Invariant: a `Grant` exists only because `decide` returned Allow for its effect (`authorize`)
/// or a human answered Allow to a pending request with the same key (`from_answer`, reachable
/// only through `attention::Attention::answer`). It is not Clone/Copy/Serialize, has no public
/// constructor, and `redeem` consumes it, so each grant authorizes exactly one effect once.
#[derive(Debug, PartialEq, Eq)]
pub struct Grant {
    key: EffectKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch;

impl Grant {
    pub fn key(&self) -> &EffectKey {
        &self.key
    }

    pub fn redeem(self, e: &Effect) -> Result<(), Mismatch> {
        if e.key() == self.key {
            Ok(())
        } else {
            Err(Mismatch)
        }
    }
}

pub fn authorize(e: &Effect, p: &Policy, t: Taint) -> Result<Grant, Decision> {
    match decide(e, p, t) {
        Decision::Allow => Ok(Grant { key: e.key() }),
        d => Err(d),
    }
}

/// `key` is the key of the pending request the answer refers to.
pub(crate) fn from_answer(e: &Effect, key: &EffectKey, a: &Answer) -> Result<Grant, Mismatch> {
    if a.choice == Choice::Allow && e.key() == *key {
        Ok(Grant { key: e.key() })
    } else {
        Err(Mismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{Mode, RequestId, Scope};

    #[test]
    fn mint_and_redeem() {
        let e = Effect::Net {
            host: "a.org".into(),
            send: false,
            listed: true,
        };
        let other = Effect::Net {
            host: "b.org".into(),
            send: false,
            listed: true,
        };
        let p = Policy {
            mode: Mode::Auto,
            rules: vec![],
        };
        assert_eq!(
            authorize(&e, &p, Taint::default()).unwrap().redeem(&e),
            Ok(())
        );
        assert_eq!(
            authorize(&e, &p, Taint::default()).unwrap().redeem(&other),
            Err(Mismatch)
        );
        assert_eq!(
            authorize(
                &other,
                &p,
                Taint {
                    private: true,
                    external: false
                }
            )
            .map(|_| ()),
            Ok(())
        );
        let unlisted = Effect::Net {
            host: "c.org".into(),
            send: true,
            listed: false,
        };
        assert_eq!(
            authorize(&unlisted, &p, Taint::default()).map(|_| ()),
            Err(Decision::Ask)
        );
        let a = |choice| Answer {
            request: RequestId("r".into()),
            choice,
            scope: Scope::Once,
        };
        assert!(from_answer(&unlisted, &unlisted.key(), &a(Choice::Allow)).is_ok());
        assert_eq!(
            from_answer(&unlisted, &unlisted.key(), &a(Choice::Deny)),
            Err(Mismatch)
        );
        assert_eq!(
            from_answer(&unlisted, &e.key(), &a(Choice::Allow)),
            Err(Mismatch)
        );
    }
}
