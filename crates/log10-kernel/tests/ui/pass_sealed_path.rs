// The sealed path works: the one Seal of the process makes an Operator, whose answer resolves a
// card into a Grant that a boundary port spends.
use log10_kernel::attention::{Attention, Pending};
use log10_kernel::decide::Rules;
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;
use log10_kernel::seal::Seal;
use log10_proto::*;

fn port(g: Grant, s: &Subject) -> bool {
    g.redeem(s).is_ok()
}

fn main() {
    let seal = Seal::take().expect("the first take gets the Seal");
    assert!(Seal::take().is_none());
    let op = seal.operator(OperatorId("o".into()), RoleName("r".into()));
    let touch = Touch { target: Target("net:a.org".into()), class: Class::Read };
    let s = Subject::new("fetch", &touch, &Json("{}".into()), &[], "/");
    let mandate = Mandate {
        view: View { workspace: Workspace::Rw, hidden: Default::default(), readonly: Default::default(), labelled: Default::default() },
        mode: Mode::Normal,
        rules: vec![],
        budget: Budget {
            tokens: 1, cost_micros: 1, deadline_ms: None, agents: 1, concurrency: 1, writers: 1, questions: 1,
        },
    };
    let pending = Pending::new(
        SessionId("r".into()),
        SessionId("w".into()),
        s.clone(),
        &Rules::default(),
        Labels::default(),
        &mandate,
        String::new(),
    )
    .expect("an outside read asks in normal mode");
    let mut q = Attention::default();
    let id = q.ask(RequestId("1".into()), pending).expect("a new card");
    let a = op.answer(id, s.instance().clone(), Choice::Allow, Scope::Once);
    let r = q.answer(a).expect("the Operator may answer");
    assert_eq!(r.grants.len(), 1);
    for g in r.grants {
        assert!(port(g, &s));
    }
}
