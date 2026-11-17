// An Operator is made by the Seal's holder only.
use log10_kernel::seal::Operator;
use log10_proto::{OperatorId, RoleName};

fn main() {
    let _op = Operator { id: OperatorId("o".into()), role: RoleName("admin".into()) };
}
