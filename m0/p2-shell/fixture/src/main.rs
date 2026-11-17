fn main() { println!("{}", itoa::Buffer::new().format(42)); }

#[test]
fn formats() {
    assert_eq!(itoa::Buffer::new().format(7), "7");
}
