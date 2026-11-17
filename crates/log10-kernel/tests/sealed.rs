//! Compile-fail tests (K2): no boundary call without a Grant, and no Operator or approver answer
//! outside the sealed path.

#[test]
fn sealed_types_cannot_be_forged() {
    let t = trybuild::TestCases::new();
    t.pass("tests/ui/pass_sealed_path.rs");
    t.compile_fail("tests/ui/fail_*.rs");
}
