// A Grant cannot be copied.
use log10_kernel::grant::Grant;

fn copy(g: &Grant) -> Grant {
    g.clone()
}

fn main() {}
