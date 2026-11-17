// A port spends the Grant it is given; the same Grant cannot pay for a second call.
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;

fn port(g: Grant, s: &Subject) {
    let _ = g.redeem(s);
}

fn twice(g: Grant, s: &Subject) {
    port(g, s);
    port(g, s);
}

fn main() {}
