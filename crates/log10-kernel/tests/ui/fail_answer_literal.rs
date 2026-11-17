// An approver's answer cannot be assembled by hand.
use log10_kernel::seal::Answer;
use log10_proto::*;

fn main() {
    let _a = Answer {
        by: By::Operator { id: OperatorId("o".into()), role: RoleName("admin".into()) },
        request: RequestId("r".into()),
        instance: InstanceKey("i".into()),
        choice: Choice::Allow,
        scope: Scope::Always,
    };
}
