// A Grant cannot be read from data.
use log10_kernel::grant::Grant;

fn main() {
    let _g: Grant = serde_json::from_str("{}").unwrap();
}
