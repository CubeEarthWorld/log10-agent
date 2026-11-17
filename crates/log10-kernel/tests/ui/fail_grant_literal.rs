// A Grant cannot be written as a literal.
use log10_kernel::grant::Grant;
use log10_proto::{Class, Target, Touch};

fn main() {
    let touch = Touch { target: Target("net:a.org".into()), class: Class::Read };
    let _g = Grant { tool: "fetch".into(), touch, args: [0; 32] };
}
