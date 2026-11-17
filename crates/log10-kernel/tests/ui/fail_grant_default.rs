// A Grant has no default and cannot be read from data.
use log10_kernel::grant::Grant;

fn main() {
    let _a = Grant::default();
}
