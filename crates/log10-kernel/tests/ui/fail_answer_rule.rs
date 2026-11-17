// The rule a scoped answer adds comes only from `Attention::answer` or `Seal::restore`.
use log10_kernel::seal::AnswerRule;
use log10_proto::{Choice, Class, Labels, ScopeKey, Target};

fn main() {
    let key = ScopeKey { tool: "t".into(), target: Target("net:a".into()), class: Class::Read };
    let _r = AnswerRule::new(&key, &Labels::default(), Choice::Allow);
}
