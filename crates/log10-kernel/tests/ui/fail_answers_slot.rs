// The answers layer of the rules cannot be filled with arbitrary rules.
use log10_kernel::decide::Rules;
use log10_proto::{Class, Pattern, Permit, Rule};

fn main() {
    let mut rules = Rules::default();
    rules.answers.push(Rule {
        tool: Pattern::Any,
        target: Pattern::Any,
        class: Class::Commit,
        args: vec![],
        labels: Default::default(),
        roles: vec![],
        value: Permit::Allow,
    });
}
