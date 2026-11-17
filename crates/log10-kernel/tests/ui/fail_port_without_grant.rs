// A boundary port takes a Grant by value: nothing else of the right arity stands in for one,
// not the subject, its instance key, or its argument hash.
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;

fn port(g: Grant, s: &Subject) {
    let _ = g.redeem(s);
}

fn without(s: &Subject) {
    port(s.args_hash(), s);
}

fn main() {}
