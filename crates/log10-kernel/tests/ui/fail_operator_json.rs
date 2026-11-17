// Data read from a file or the network cannot become an Operator.
use log10_kernel::seal::Operator;

fn main() {
    let _op: Operator = serde_json::from_str(r#"{"id":"o","role":"admin"}"#).unwrap();
}
