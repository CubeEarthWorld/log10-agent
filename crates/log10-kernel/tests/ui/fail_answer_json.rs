// An answer cannot be read from data.
use log10_kernel::seal::Answer;

fn main() {
    let _a: Answer = serde_json::from_str("{}").unwrap();
}
