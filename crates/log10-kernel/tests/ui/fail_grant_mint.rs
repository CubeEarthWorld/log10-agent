// Only `decide` (through `authorize`) and an approver's answer mint a Grant.
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;
use log10_proto::{Class, Json, Target, Touch};

fn main() {
    let touch = Touch { target: Target("net:a.org".into()), class: Class::Read };
    let s = Subject::new("fetch", &touch, &Json("{}".into()), &[], "/");
    let _g = Grant::mint(&s);
}
