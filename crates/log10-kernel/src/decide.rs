//! The single decision function (§3.5): six steps over the mode table and the rule layers of §3.3.
//! Total and monotone: more labels, tightening rules or a stricter mode never loosen a verdict.

use crate::key::{Subject, canonical_pattern, covers, host_forms};
use crate::log::canonical;
use crate::seal::AnswerRule;
use log10_proto::{
    Class, Cond, Domain, JsonType, Labels, Mandate, Mode, Op, PRIVATE, Pattern, Permit, Restricted,
    RoleName, Rule, Scalar, Target, Touch,
};
use serde_json::Value;
use std::collections::BTreeSet;

/// Ordered by strictness; the join is `max`. `AskHuman` is never sent to the reviewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Decision {
    Allow,
    Ask,
    AskHuman,
    Deny,
}

impl From<Permit> for Decision {
    fn from(p: Permit) -> Self {
        match p {
            Permit::Allow => Decision::Allow,
            Permit::Ask => Decision::Ask,
            Permit::Deny => Decision::Deny,
        }
    }
}

/// Made only by [`decide`] (and joins of its results), so a caller cannot file a confirmation
/// for a subject `decide` denied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    decision: Decision,
    roles: Option<BTreeSet<RoleName>>,
    floor: bool,
    used: Vec<String>,
}

impl Verdict {
    pub fn decision(&self) -> Decision {
        self.decision
    }

    /// Operator roles that may answer; `None` = any. Always `None` unless the decision asks.
    pub fn roles(&self) -> Option<&BTreeSet<RoleName>> {
        self.roles.as_ref()
    }

    /// A floor item (step 1): only the Operator, only for this one call.
    pub fn floor(&self) -> bool {
        self.floor
    }

    /// Digests of the rules that decided it; the Host stores their text as blobs (§3.5).
    pub fn used(&self) -> &[String] {
        &self.used
    }

    /// Both restrictions hold.
    pub fn join(mut self, o: Verdict) -> Verdict {
        self.join_with(o);
        self
    }

    pub(crate) fn join_with(&mut self, o: Verdict) {
        self.used.extend(o.used);
        self.used.sort();
        self.used.dedup();
        let next = finish(
            self.decision.max(o.decision),
            meet(self.roles.take(), o.roles),
            self.floor || o.floor,
            std::mem::take(&mut self.used),
        );
        *self = next;
    }
}

/// The rule layers. A rule's source is the slot it is in (§3.3): only `developer`, `operator` and
/// the sealed `answers` can loosen; the rest are joined and only tighten.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    /// Code.
    pub developer: Vec<Rule>,
    /// The home configuration files ("always" answers are appended there by the Host).
    pub operator: Vec<Rule>,
    answers: Vec<Rule>,
    /// The workspace configuration.
    pub project: Vec<Rule>,
    /// Extension votes.
    pub votes: Vec<Rule>,
    /// Rules of labels: they apply once their labels are present.
    pub labels: Vec<Rule>,
    /// Restricted labels and their allow tables (developer and Operator only). `private` is
    /// restricted even when not listed.
    pub restricted: Vec<Restricted>,
}

impl Rules {
    pub fn answers(&self) -> &[Rule] {
        &self.answers
    }

    /// Session and run answers (and "always" ones until the Host reloads the file).
    pub fn add_answer(&mut self, a: AnswerRule) {
        self.answers.push(a.into_rule());
    }
}

/// Floor items (settings, credentials, approver, trust): they live under `config:`.
pub fn floor(t: &Target) -> bool {
    t.0.starts_with("config:")
}

/// Step 2: the mode table.
pub fn base(mode: Mode, t: &Touch) -> Permit {
    match (t.target.domain(), t.class, mode) {
        (Domain::Inside, ..) | (_, _, Mode::Full) => Permit::Allow,
        (_, Class::Read, _) | (_, _, Mode::Normal) => Permit::Ask,
        (_, _, Mode::ReadOnly) => Permit::Deny,
    }
}

/// 0 = loosest.
pub fn strictness(m: Mode) -> u8 {
    match m {
        Mode::Full => 0,
        Mode::Normal => 1,
        Mode::ReadOnly => 2,
    }
}

pub fn digest(r: &Rule) -> String {
    let mut h = blake3::Hasher::new();
    if serde_json::to_value(r).is_ok_and(|v| canonical(&v, &mut h).is_ok()) {
        h.finalize().to_hex().to_string()
    } else {
        blake3::hash(format!("{r:?}").as_bytes())
            .to_hex()
            .to_string()
    }
}

fn name_matches(p: &Pattern, s: &str) -> bool {
    match p {
        Pattern::Any => true,
        Pattern::Prefix(x) => covers(&canonical_pattern(x), s),
        Pattern::Exact(x) => canonical_pattern(x).as_ref() == s,
    }
}

/// An allow names exactly what it allows. A deny or ask also reaches the same host on any port
/// and a web origin's host by its `net:` name; its class is a lower bound (a deny of reads denies
/// changes and commits too), an allow's class is a ceiling. `forms` are the target's
/// [`host_forms`], computed once per `decide` (empty for `cell:`/`svc:` targets).
fn covers_touch(r: &Rule, s: &Subject, forms: &[String]) -> bool {
    let t = &s.touch().target.0;
    if r.value == Permit::Allow {
        s.touch().class <= r.class && name_matches(&r.target, t)
    } else {
        if s.touch().class < r.class {
            return false;
        }
        match &r.target {
            Pattern::Any => true,
            Pattern::Prefix(x) => {
                let c = canonical_pattern(x);
                covers(&c, t) || forms.iter().any(|h| covers(&c, h))
            }
            Pattern::Exact(x) => {
                let c = canonical_pattern(x);
                c.as_ref() == *t || forms.iter().any(|h| h == c.as_ref())
            }
        }
    }
}

fn tool_matches(p: &Pattern, s: &str) -> bool {
    match p {
        Pattern::Any => true,
        Pattern::Prefix(x) => s.starts_with(x.as_str()),
        Pattern::Exact(x) => x == s,
    }
}

/// Integers compare exactly; only a fractional argument is compared as a float.
fn int(v: &Value) -> Option<i128> {
    v.as_i64()
        .map(i128::from)
        .or_else(|| v.as_u64().map(i128::from))
}

/// Exact comparison of a finite `f64` against an `i64` (avoids `n as f64` rounding above 2^53).
fn cmp_f64_i64(x: f64, n: i64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if x.is_nan() {
        return None;
    }
    const MIN_I64: f64 = -9_223_372_036_854_775_808.0; // -2^63 (exact)
    const MAX_I64_PLUS1: f64 = 9_223_372_036_854_775_808.0; // +2^63 (exact)
    if x < MIN_I64 {
        return Some(Ordering::Less);
    }
    if x >= MAX_I64_PLUS1 {
        return Some(Ordering::Greater);
    }
    let t = x.trunc();
    match (t as i64).cmp(&n) {
        Ordering::Equal => x.partial_cmp(&t),
        ord => Some(ord),
    }
}

fn cmp(v: &Value, n: i64, le: bool) -> Option<bool> {
    let ord = match int(v) {
        Some(x) => Some(x.cmp(&i128::from(n))),
        None => cmp_f64_i64(v.as_f64()?, n),
    }?;
    Some(if le { ord.is_le() } else { ord.is_ge() })
}

/// `None`: the argument is of another type.
fn scalar_eq(s: &Scalar, v: &Value) -> Option<bool> {
    match (s, v) {
        (Scalar::Null, Value::Null) => Some(true),
        (Scalar::Bool(a), Value::Bool(b)) => Some(a == b),
        (Scalar::Int(a), Value::Number(_)) => match int(v) {
            Some(x) => Some(x == i128::from(*a)),
            None => v
                .as_f64()
                .and_then(|x| cmp_f64_i64(x, *a))
                .map(|o| o.is_eq()),
        },
        (Scalar::Str(a), Value::String(b)) => Some(a == b),
        _ => None,
    }
}

fn type_of(v: &Value) -> JsonType {
    match v {
        Value::Null => JsonType::Null,
        Value::Bool(_) => JsonType::Bool,
        Value::Number(_) => JsonType::Number,
        Value::String(_) => JsonType::String,
        Value::Array(_) => JsonType::Array,
        Value::Object(_) => JsonType::Object,
    }
}

/// `None`: the condition cannot be judged (arguments not JSON or with a repeated key, a missing
/// field, a field of another type).
fn holds(c: &Cond, args: Option<&Value>) -> Option<bool> {
    let v = args?.pointer(&c.field)?;
    match &c.op {
        Op::Eq(s) => scalar_eq(s, v),
        Op::Le(n) => cmp(v, *n, true),
        Op::Ge(n) => cmp(v, *n, false),
        Op::In(xs) => {
            let mut judged = false;
            let hit = xs.iter().any(|s| match scalar_eq(s, v) {
                Some(true) => true,
                x => {
                    judged |= x.is_some();
                    false
                }
            });
            if hit {
                Some(true)
            } else {
                judged.then_some(false)
            }
        }
        Op::Type(t) => Some(type_of(v) == *t),
    }
}

fn matches(r: &Rule, s: &Subject, forms: &[String]) -> bool {
    tool_matches(&r.tool, s.tool())
        && covers_touch(r, s, forms)
        && r.args.iter().all(|c| holds(c, s.args()) == Some(true))
}

/// A rule for this call whose conditions cannot be judged on these arguments.
fn unjudged(r: &Rule, s: &Subject, forms: &[String]) -> bool {
    !r.args.is_empty()
        && tool_matches(&r.tool, s.tool())
        && covers_touch(r, s, forms)
        && r.args.iter().any(|c| holds(c, s.args()).is_none())
}

type Spec = ((u8, usize), (u8, usize), usize);

/// What a layer says: the value, the roles that may answer it, and the rules that won.
type Won<'a> = (Permit, Option<BTreeSet<RoleName>>, Vec<&'a Rule>);

fn spec(r: &Rule) -> Spec {
    let p = |p: &Pattern| match p {
        Pattern::Any => (0, 0),
        Pattern::Prefix(x) => (1, x.len()),
        Pattern::Exact(x) => (2, x.len()),
    };
    (p(&r.target), p(&r.tool), r.args.len())
}

/// A loosening source's say: its most specific matching rules, joined. An `allow` counts only
/// while every context label is one it was given under; `ask` and `deny` never lapse, so a new
/// label can only tighten. When `digests` is false, `win` stays empty and `roles` are folded
/// in the same pass (`lemmas_opt.mlw: mfold_singleton, mfold_snoc`).
fn layer<'a>(
    rules: &'a [Rule],
    s: &Subject,
    labels: &Labels,
    forms: &[String],
    digests: bool,
) -> Option<Won<'a>> {
    let mut best: Option<(Spec, Won<'a>)> = None;
    for r in rules {
        let sp = spec(r);
        if let Some((top, (v, _, _))) = &best
            && (sp, r.value) < (*top, *v)
        {
            continue;
        }
        if !(matches(r, s, forms) && (r.value != Permit::Allow || labels.is_subset(&r.labels))) {
            continue;
        }
        match &mut best {
            None => {
                best = Some((
                    sp,
                    (
                        r.value,
                        roles_of(r),
                        if digests { vec![r] } else { Vec::new() },
                    ),
                ))
            }
            Some((top, (v, roles, win))) => {
                if sp > *top || (sp == *top && r.value > *v) {
                    *top = sp;
                    *v = r.value;
                    *roles = roles_of(r);
                    if digests {
                        win.clear();
                        win.push(r);
                    }
                } else if sp == *top && r.value == *v {
                    meet_rule(roles, r);
                    if digests {
                        win.push(r);
                    }
                }
            }
        }
    }
    best.map(|(_, won)| won)
}

fn meet(
    a: Option<BTreeSet<RoleName>>,
    b: Option<BTreeSet<RoleName>>,
) -> Option<BTreeSet<RoleName>> {
    match (a, b) {
        (Some(mut a), Some(b)) => {
            a.retain(|x| b.contains(x));
            Some(a)
        }
        (a, None) => a,
        (None, b) => b,
    }
}

fn meet_rule(roles: &mut Option<BTreeSet<RoleName>>, r: &Rule) {
    if r.value != Permit::Ask || r.roles.is_empty() {
        return;
    }
    match roles {
        Some(a) => a.retain(|x| r.roles.contains(x)),
        None => *roles = Some(r.roles.iter().cloned().collect()),
    }
}

fn roles_of(r: &Rule) -> Option<BTreeSet<RoleName>> {
    (r.value == Permit::Ask && !r.roles.is_empty()).then(|| r.roles.iter().cloned().collect())
}

/// A role restriction keeps the reviewer out; an empty one leaves nobody to answer.
fn finish(
    mut decision: Decision,
    roles: Option<BTreeSet<RoleName>>,
    floor: bool,
    used: Vec<String>,
) -> Verdict {
    let asks = matches!(decision, Decision::Ask | Decision::AskHuman);
    let roles = roles.filter(|_| asks);
    if let Some(r) = &roles {
        decision = if r.is_empty() {
            Decision::Deny
        } else {
            decision.max(Decision::AskHuman)
        };
    }
    let roles = roles.filter(|r| !r.is_empty());
    Verdict {
        decision,
        roles,
        floor,
        used,
    }
}

/// Step 5: a restricted label in the context whose allow table does not list the target.
fn restricted_hit(rules: &Rules, labels: &Labels, target: &str) -> bool {
    labels.0.iter().any(|l| {
        let mut decl = rules.restricted.iter().filter(|r| r.label == *l).peekable();
        (l.0 == PRIVATE || decl.peek().is_some())
            && !decl.any(|r| r.allow.iter().any(|p| name_matches(p, target)))
    })
}

/// `decide(Touch, args, rules, labels, mandate)` (§3.5); the subject carries the tool, the Touch
/// and the arguments. `labels` are the context's labels now.
pub fn decide(s: &Subject, rules: &Rules, labels: &Labels, mandate: &Mandate) -> Verdict {
    run(s, rules, labels, mandate, true)
}

/// Only the decision of [`decide`]: the digests of the rules used (a hash of each rule's text)
/// are not computed, since a decision never depends on them.
pub fn decide_decision(s: &Subject, rules: &Rules, labels: &Labels, mandate: &Mandate) -> Decision {
    run(s, rules, labels, mandate, false).decision
}

fn run(s: &Subject, rules: &Rules, labels: &Labels, mandate: &Mandate, digests: bool) -> Verdict {
    let fl = floor(&s.touch().target);
    if s.refused() {
        // 0. A target that has no canonical form (userinfo, query, fragment, bad host).
        return finish(Decision::Deny, None, fl, Vec::new());
    }
    if !digests && !fl && mandate.mode == Mode::ReadOnly && s.touch().class > Class::Read {
        // Step 4 forces Deny regardless of steps 2-3, and step 6 / finish keep Deny.
        return finish(Decision::Deny, None, fl, Vec::new());
    }
    // The deny/ask name forms of this call's target: one derivation, every rule scan reuses it.
    let forms = host_forms(&s.touch().target.0);
    let mut used: Vec<&Rule> = Vec::new();
    let mut roles = None;
    let dev = layer(&rules.developer, s, labels, &forms, digests);
    let mut d = if fl {
        // 1. Only the Operator, for this call. A developer deny stays final (safe side).
        match dev {
            Some((Permit::Deny, _, w)) => {
                if !digests {
                    return finish(Decision::Deny, None, fl, Vec::new());
                }
                used.extend(w);
                Decision::Deny
            }
            _ => Decision::AskHuman,
        }
    } else {
        // 2. The mode's default.
        let mut p = base(mandate.mode, s.touch());
        let mut winners = Vec::new();
        // 3. Developer, Operator rules, Operator answers replace it in this order.
        let dev_deny = matches!(dev, Some((Permit::Deny, ..)));
        if let Some((v, r, w)) = dev {
            (p, roles, winners) = (v, r, w);
        }
        // `answers` overwrites `operator` when it matches (lemmas_opt: step3_answers_overwrites_operator).
        if !dev_deny
            && let Some((v, r, w)) = layer(&rules.answers, s, labels, &forms, digests)
                .or_else(|| layer(&rules.operator, s, labels, &forms, digests))
        {
            (p, roles, winners) = (v, r, w);
        }
        used.extend(winners);
        // 4. Read-only forbids changes and commits whatever step 3 said.
        if mandate.mode == Mode::ReadOnly && s.touch().class > Class::Read {
            p = Permit::Deny;
        }
        let mut d = Decision::from(p);
        if !digests && d == Decision::Deny {
            // `step6_deny_stays_deny` + `finish_deny_ignores_roles` in lemmas_opt.mlw.
            return finish(Decision::Deny, None, fl, Vec::new());
        }
        // 5. Restricted labels, in every mode.
        if d < Decision::AskHuman && restricted_hit(rules, labels, &s.touch().target.0) {
            d = Decision::AskHuman;
        }
        d
    };
    // 6. Tightening sources are joined.
    let tight = rules
        .project
        .iter()
        .chain(&rules.votes)
        .chain(&rules.labels)
        .chain(&mandate.rules);
    for r in tight {
        if !digests && r.value == Permit::Allow {
            continue;
        }
        if !(r.labels.is_subset(labels) && matches(r, s, &forms)) {
            continue;
        }
        d = d.max(r.value.into());
        meet_rule(&mut roles, r);
        if digests {
            used.push(r);
        } else if d == Decision::Deny || roles.as_ref().is_some_and(BTreeSet::is_empty) {
            break;
        }
    }
    // A rule whose argument conditions cannot be judged here never lets the call through unasked.
    if d == Decision::Allow {
        let all = [
            &rules.developer,
            &rules.operator,
            &rules.answers,
            &rules.project,
            &rules.votes,
            &rules.labels,
            &mandate.rules,
        ];
        if all
            .iter()
            .any(|src| src.iter().any(|r| unjudged(r, s, &forms)))
        {
            d = Decision::Ask;
        }
    }
    let mut digests: Vec<String> = if digests {
        used.into_iter().map(digest).collect()
    } else {
        Vec::new()
    };
    digests.sort();
    digests.dedup();
    finish(d, roles, fl, digests)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::labels::labels as fold_labels;
    use crate::mandate::tests::mandate;
    use log10_proto::{Entry, Json, Label, Part, Speaker};
    use proptest::prelude::*;

    pub fn subject(tool: &str, target: &str, class: Class, args: &str) -> Subject {
        Subject::new(
            tool,
            &Touch {
                target: Target(target.into()),
                class,
            },
            &Json(args.into()),
            &[],
            "/w",
        )
    }

    pub fn rule(tool: Pattern, target: Pattern, class: Class, value: Permit) -> Rule {
        Rule {
            tool,
            target,
            class,
            args: vec![],
            labels: Labels::default(),
            roles: vec![],
            value,
        }
    }

    /// Every class: the ceiling for an allow, the floor for an ask or deny.
    fn every(value: Permit) -> Class {
        if value == Permit::Allow {
            Class::Commit
        } else {
            Class::Read
        }
    }

    fn exact(tool: &str, target: &str, value: Permit) -> Rule {
        rule(
            Pattern::Exact(tool.into()),
            Pattern::Exact(target.into()),
            every(value),
            value,
        )
    }

    fn all(value: Permit) -> Rule {
        rule(Pattern::Any, Pattern::Any, every(value), value)
    }

    fn d(s: &Subject, rules: &Rules, labels: &Labels, mode: Mode) -> Decision {
        decide(s, rules, labels, &mandate(mode)).decision
    }

    fn none() -> Labels {
        Labels::default()
    }

    fn ext() -> Labels {
        Labels::of(&["external"])
    }

    use Decision::{Allow, Ask, AskHuman, Deny};

    /// The canonical-name memo is keyed by pattern text, so editing a rule set between two
    /// decisions is always seen.
    #[test]
    fn a_changed_rule_set_is_never_judged_by_an_old_pattern() {
        let s = subject("fetch", "net:a.org", Class::Read, "{}");
        let mut r = Rules::default();
        r.operator.push(exact("fetch", "net:A.ORG", Permit::Allow));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
        r.operator[0].target = Pattern::Exact("net:b.org".into());
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Ask);
        r.project.push(exact("fetch", "net:a.org", Permit::Deny));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Deny);
    }

    /// Step 2: every cell of the mode table, with no rules.
    #[test]
    fn mode_table() {
        let r = Rules::default();
        let cases = [
            ("cell:", Class::Read, [Allow, Allow, Allow]),
            ("cell:", Class::Change, [Deny, Allow, Allow]), // read-only cell (step 4)
            ("cell:", Class::Commit, [Deny, Allow, Allow]),
            ("net:a.org", Class::Read, [Ask, Ask, Allow]),
            ("net:a.org", Class::Change, [Deny, Ask, Allow]),
            ("svc:mail/send", Class::Commit, [Deny, Ask, Allow]),
        ];
        for (target, class, want) in cases {
            let s = subject("t", target, class, "{}");
            for (mode, w) in [Mode::ReadOnly, Mode::Normal, Mode::Full]
                .into_iter()
                .zip(want)
            {
                assert_eq!(d(&s, &r, &none(), mode), w, "{target} {class:?} {mode:?}");
            }
        }
    }

    /// An outside read is a disclosure: without an allow rule it is never allowed, except that
    /// full access is itself the Operator's choice of an allow-all base.
    #[test]
    fn outside_read_needs_a_rule() {
        let s = subject("fetch", "web:https://a.org", Class::Read, r#"{"url":"/"}"#);
        let mut r = Rules::default();
        for mode in [Mode::ReadOnly, Mode::Normal] {
            assert_eq!(d(&s, &r, &none(), mode), Ask);
        }
        assert_eq!(d(&s, &r, &ext(), Mode::Full), Allow);
        r.operator
            .push(exact("fetch", "web:https://a.org", Permit::Allow));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
    }

    /// Step 1: a floor item asks the Operator in every mode; no rule or answer can allow it.
    #[test]
    fn floor_asks_the_operator_only() {
        let s = subject("settings", "config:mode", Class::Change, "{}");
        let mut r = Rules::default();
        r.operator.push(all(Permit::Allow));
        r.developer
            .push(exact("settings", "config:mode", Permit::Allow));
        for mode in [Mode::ReadOnly, Mode::Normal, Mode::Full] {
            let v = decide(&s, &r, &none(), &mandate(mode));
            assert_eq!(v.decision, AskHuman);
            assert!(v.floor);
        }
        r.developer.push(all(Permit::Deny));
        r.developer
            .push(exact("settings", "config:mode", Permit::Deny));
        assert_eq!(d(&s, &r, &none(), Mode::Full), Deny);
    }

    /// Step 3: developer, then Operator rules, then Operator answers replace the base; within a
    /// source the more specific rule wins; a developer deny is final.
    #[test]
    fn loosening_layers_in_order() {
        let s = subject("fetch", "net:a.org", Class::Read, "{}");
        let mut r = Rules::default();
        r.developer.push(all(Permit::Allow));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
        r.operator.push(all(Permit::Ask));
        assert_eq!(d(&s, &r, &none(), Mode::Full), Ask);
        r.add_answer(crate::seal::AnswerRule::new(
            &s.scope(),
            &none(),
            log10_proto::Choice::Allow,
        ));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
        // Specificity inside one source.
        let mut q = Rules::default();
        q.operator.push(all(Permit::Deny));
        q.operator.push(exact("fetch", "net:a.org", Permit::Allow));
        assert_eq!(d(&s, &q, &none(), Mode::Normal), Allow);
        q.operator.push(exact("fetch", "net:a.org", Permit::Ask));
        assert_eq!(d(&s, &q, &none(), Mode::Normal), Ask, "ties join");
        // A developer deny is never replaced.
        q.developer.push(all(Permit::Deny));
        q.add_answer(crate::seal::AnswerRule::new(
            &s.scope(),
            &none(),
            log10_proto::Choice::Allow,
        ));
        assert_eq!(d(&s, &q, &none(), Mode::Full), Deny);
    }

    /// §3.3: rules and answers count only under the labels present when they were given.
    #[test]
    fn labels_stop_earlier_allows_and_keep_later_ones() {
        let s = subject("fetch", "net:a.org", Class::Read, "{}");
        let mut r = Rules::default();
        r.operator.push(exact("fetch", "net:a.org", Permit::Allow));
        r.add_answer(crate::seal::AnswerRule::new(
            &s.scope(),
            &none(),
            log10_proto::Choice::Allow,
        ));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
        assert_eq!(d(&s, &r, &ext(), Mode::Normal), Ask, "stopped by external");
        r.add_answer(crate::seal::AnswerRule::new(
            &s.scope(),
            &ext(),
            log10_proto::Choice::Allow,
        ));
        assert_eq!(
            d(&s, &r, &ext(), Mode::Normal),
            Allow,
            "answered under external"
        );
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
        let both = ext().join(&Labels::of(&["phi"]));
        assert_eq!(
            d(&s, &r, &both, Mode::Normal),
            Ask,
            "a newer label stops it again"
        );
        // A rule written as valid under external keeps working.
        let mut w = Rules::default();
        let mut pkg = exact("fetch", "net:a.org", Permit::Allow);
        pkg.labels = ext();
        w.developer.push(pkg);
        assert_eq!(d(&s, &w, &ext(), Mode::Normal), Allow);
    }

    /// Step 4: read-only forbids change and commit even against allow rules and answers.
    #[test]
    fn read_only_forbids_changes() {
        let mut r = Rules::default();
        r.developer.push(all(Permit::Allow));
        r.operator.push(all(Permit::Allow));
        for class in [Class::Change, Class::Commit] {
            for target in ["cell:", "net:a.org"] {
                let s = subject("w", target, class, "{}");
                r.add_answer(crate::seal::AnswerRule::new(
                    &s.scope(),
                    &none(),
                    log10_proto::Choice::Allow,
                ));
                assert_eq!(d(&s, &r, &none(), Mode::ReadOnly), Deny);
                assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
            }
        }
        let read = subject("r", "net:a.org", Class::Read, "{}");
        assert_eq!(d(&read, &r, &none(), Mode::ReadOnly), Allow);
    }

    /// Step 5: a restricted label asks a human even in full access, unless its allow table lists
    /// the target; a reviewer may not answer.
    #[test]
    fn restricted_labels_ask_a_human() {
        let s = subject("fetch", "net:a.org", Class::Read, "{}");
        let mut r = Rules::default();
        let private = Labels::of(&["private"]);
        assert_eq!(d(&s, &r, &private, Mode::Full), AskHuman);
        let mut allow = all(Permit::Allow);
        allow.labels = private.clone();
        r.operator.push(allow);
        assert_eq!(
            d(&s, &r, &private, Mode::Full),
            AskHuman,
            "rules do not lift it"
        );
        let phi = Labels::of(&["phi"]);
        assert_eq!(
            d(&s, &r, &phi, Mode::Full),
            Allow,
            "phi undeclared: a plain label"
        );
        r.restricted.push(Restricted {
            label: Label("phi".into()),
            allow: vec![Pattern::Exact("net:a.org".into())],
        });
        r.operator.push({
            let mut a = all(Permit::Allow);
            a.labels = phi.clone();
            a
        });
        assert_eq!(d(&s, &r, &phi, Mode::Full), Allow, "listed target");
        let other = subject("fetch", "net:b.org", Class::Read, "{}");
        assert_eq!(d(&other, &r, &phi, Mode::Full), AskHuman);
    }

    /// Step 6: project rules, votes and label rules only tighten.
    #[test]
    fn tightening_sources_never_loosen() {
        let s = subject("fetch", "net:a.org", Class::Read, "{}");
        let mut r = Rules::default();
        r.project.push(exact("fetch", "net:a.org", Permit::Allow));
        r.votes.push(all(Permit::Allow));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Ask);
        r.operator.push(all(Permit::Allow));
        assert_eq!(d(&s, &r, &none(), Mode::Normal), Allow);
        r.votes.push(all(Permit::Ask));
        assert_eq!(d(&s, &r, &none(), Mode::Full), Ask);
        let mut when_ext = all(Permit::Deny);
        when_ext.labels = ext();
        r.labels.push(when_ext);
        assert_eq!(d(&s, &r, &none(), Mode::Full), Ask);
        let mut ok = all(Permit::Allow);
        ok.labels = ext();
        r.operator.push(ok);
        assert_eq!(d(&s, &r, &ext(), Mode::Full), Deny, "label rule applies");
    }

    /// Argument conditions and answering roles: "refunds up to 5,000 are allowed, above that
    /// only an admin answers".
    #[test]
    fn argument_conditions_and_roles() {
        let refund = |amount: &str| subject("refund", "svc:pay/refund", Class::Commit, amount);
        let mut r = Rules::default();
        let mut small = exact("refund", "svc:pay/refund", Permit::Allow);
        small.args = vec![Cond {
            field: "/amount".into(),
            op: Op::Le(5000),
        }];
        let mut big = exact("refund", "svc:pay/refund", Permit::Ask);
        big.roles = vec![RoleName("admin".into())];
        r.operator.extend([small, big]);
        let v = decide(
            &refund(r#"{"amount":4000}"#),
            &r,
            &none(),
            &mandate(Mode::Normal),
        );
        assert_eq!(v.decision, Allow);
        assert_eq!(v.roles, None);
        for amount in [
            r#"{"amount":9000}"#,
            r#"{"amount":"4000"}"#,
            "{}",
            "not json",
        ] {
            let v = decide(&refund(amount), &r, &none(), &mandate(Mode::Normal));
            assert_eq!(v.decision, AskHuman, "{amount}");
            assert_eq!(v.roles, Some([RoleName("admin".into())].into()));
        }
        // A project rule naming another role leaves nobody: deny.
        let mut other = exact("refund", "svc:pay/refund", Permit::Ask);
        other.roles = vec![RoleName("lead".into())];
        r.project.push(other);
        let v = decide(
            &refund(r#"{"amount":9000}"#),
            &r,
            &none(),
            &mandate(Mode::Normal),
        );
        assert_eq!(v.decision, Deny);
        assert_eq!(v.used.len(), 2);
        let eq = Cond {
            field: "/to".into(),
            op: Op::In(vec![Scalar::Str("a".into()), Scalar::Int(3)]),
        };
        let a = |j: &str| subject("t", "svc:x", Class::Read, j);
        let h = |c: &Cond, j: &str| holds(c, a(j).args());
        assert_eq!(h(&eq, r#"{"to":"a"}"#), Some(true));
        assert_eq!(h(&eq, r#"{"to":3.0}"#), Some(true));
        assert_eq!(h(&eq, r#"{"to":"b"}"#), Some(false));
        assert_eq!(h(&eq, r#"{"to":true}"#), None, "another type");
        let ty = Cond {
            field: "/n".into(),
            op: Op::Type(JsonType::Number),
        };
        assert_eq!(
            (h(&ty, r#"{"n":1}"#), h(&ty, r#"{"n":"1"}"#)),
            (Some(true), Some(false))
        );
        let ge = Cond {
            field: "/n".into(),
            op: Op::Ge(2),
        };
        assert_eq!(
            (h(&ge, r#"{"n":2}"#), h(&ge, r#"{"n":1.5}"#)),
            (Some(true), Some(false))
        );
        assert_eq!((h(&ge, r#"{"n":"2"}"#), h(&ge, r#"{}"#)), (None, None));
    }

    /// The class in a rule is a ceiling; names are matched normalised.
    #[test]
    fn a_host_deny_covers_every_form_of_the_host() {
        let mut r = Rules::default();
        r.developer.push(exact("f", "net:evil.org", Permit::Deny));
        r.operator.push(all(Permit::Allow));
        for t in [
            "net:evil.org",
            "NET:Evil.ORG.",
            "net:evil.org:443",
            "web:https://evil.org.:443/",
            "web:https://EVIL.org:8443/x/../y",
            "web:https://user@evil.org/",
            "web:https://evil.org/?q=1",
            "web:https://evil.org/#f",
            "net:user@evil.org",
            "net:evíl.org:80",
        ] {
            let want = if t.contains('í') { Allow } else { Deny };
            assert_eq!(
                d(&subject("f", t, Class::Read, "{}"), &r, &none(), Mode::Full),
                want,
                "{t}"
            );
        }
        // The punycode twin of a Unicode host is the same host.
        let puny = crate::key::canonical_target("net:evíl.org").unwrap();
        assert!(puny.starts_with("net:xn--"), "{puny}");
        let mut idn = Rules::default();
        idn.developer.push(exact("f", "net:evíl.org", Permit::Deny));
        idn.operator.push(all(Permit::Allow));
        let web = format!("web:https://{}/", puny.trim_start_matches("net:"));
        for t in [puny.as_str(), "net:EVÍL.org", web.as_str()] {
            assert_eq!(
                d(
                    &subject("f", t, Class::Read, "{}"),
                    &idn,
                    &none(),
                    Mode::Full
                ),
                Deny,
                "{t}"
            );
        }
        // An allow names exactly what it allows: another port is not covered.
        let mut ok = Rules::default();
        ok.operator.push(exact("f", "net:pypi.org", Permit::Allow));
        let at = |t: &str| {
            d(
                &subject("f", t, Class::Read, "{}"),
                &ok,
                &none(),
                Mode::Normal,
            )
        };
        assert_eq!((at("net:PyPI.org."), at("net:pypi.org:8080")), (Allow, Ask));
    }

    /// A deny or ask of a class also covers the stronger classes; an allow's class is a ceiling.
    #[test]
    fn a_deny_class_is_a_lower_bound() {
        let mut r = Rules::default();
        r.developer.push(rule(
            Pattern::Any,
            Pattern::Exact("svc:x".into()),
            Class::Read,
            Permit::Deny,
        ));
        for c in [Class::Read, Class::Change, Class::Commit] {
            assert_eq!(
                d(&subject("t", "svc:x", c, "{}"), &r, &none(), Mode::Full),
                Deny
            );
        }
        let mut q = Rules::default();
        q.developer.push(rule(
            Pattern::Any,
            Pattern::Exact("svc:x".into()),
            Class::Commit,
            Permit::Deny,
        ));
        assert_eq!(
            d(
                &subject("t", "svc:x", Class::Read, "{}"),
                &q,
                &none(),
                Mode::Full
            ),
            Allow
        );
    }

    /// Arguments a condition cannot judge (a repeated key, another type, a missing field) ask.
    #[test]
    fn unjudged_conditions_ask() {
        let mut r = Rules::default();
        let mut small = exact("refund", "svc:pay", Permit::Allow);
        small.args = vec![Cond {
            field: "/amount".into(),
            op: Op::Le(5000),
        }];
        r.operator.push(small);
        r.developer.push(all(Permit::Allow));
        let at = |a: &str| {
            d(
                &subject("refund", "svc:pay", Class::Commit, a),
                &r,
                &none(),
                Mode::Normal,
            )
        };
        assert_eq!(at(r#"{"amount":4000}"#), Allow);
        assert_eq!(
            at(r#"{"amount":9000}"#),
            Allow,
            "the developer's broader allow"
        );
        for a in [
            r#"{"amount":4000,"amount":9000}"#,
            r#"{"amount":"4000"}"#,
            r#"{"other":1}"#,
            "not json",
        ] {
            assert_eq!(at(a), Ask, "{a}");
        }
        // Integers compare exactly beyond f64 precision.
        let mut big = exact("t", "svc:x", Permit::Allow);
        big.args = vec![Cond {
            field: "/n".into(),
            op: Op::Le(9_007_199_254_740_995),
        }];
        let mut b = Rules::default();
        b.operator.push(big);
        let n = |j: &str| {
            d(
                &subject("t", "svc:x", Class::Read, j),
                &b,
                &none(),
                Mode::Normal,
            )
        };
        assert_eq!(n(r#"{"n":9007199254740996.0}"#), Ask);
        assert_eq!(n(r#"{"n":9223372036854775808.0}"#), Ask);
        assert_eq!(n(r#"{"n":9007199254740994.0}"#), Allow);

        let mut big = exact("t", "svc:x", Permit::Allow);
        big.args = vec![Cond {
            field: "/n".into(),
            op: Op::Le(9_007_199_254_740_992),
        }];
        let mut b = Rules::default();
        b.operator.push(big);
        let n = |j: &str| {
            d(
                &subject("t", "svc:x", Class::Read, j),
                &b,
                &none(),
                Mode::Normal,
            )
        };
        assert_eq!(n(r#"{"n":9007199254740992}"#), Allow);
        assert_eq!(n(r#"{"n":9007199254740993}"#), Ask);
        assert_eq!(n(r#"{"n":18446744073709551615}"#), Ask);
    }

    #[test]
    fn class_ceiling_and_name_normalisation() {
        let mut r = Rules::default();
        r.operator.push(rule(
            Pattern::Any,
            Pattern::Exact("NET:A.org.".into()),
            Class::Read,
            Permit::Allow,
        ));
        let read = subject("f", "net:a.org", Class::Read, "{}");
        let write = subject("f", "net:a.org", Class::Change, "{}");
        assert_eq!(d(&read, &r, &none(), Mode::Normal), Allow);
        assert_eq!(d(&write, &r, &none(), Mode::Normal), Ask);
        r.developer.push(rule(
            Pattern::Any,
            Pattern::Prefix("NET:A.org".into()),
            Class::Read,
            Permit::Deny,
        ));
        // A host prefix allows no look-alike host.
        let mut pkg = Rules::default();
        pkg.operator.push(rule(
            Pattern::Any,
            Pattern::Prefix("net:pypi.org".into()),
            Class::Read,
            Permit::Allow,
        ));
        pkg.operator.push(rule(
            Pattern::Any,
            Pattern::Prefix("net:*.pythonhosted.org".into()),
            Class::Read,
            Permit::Allow,
        ));
        let at = |t: &str| {
            d(
                &subject("f", t, Class::Read, "{}"),
                &pkg,
                &none(),
                Mode::Normal,
            )
        };
        assert_eq!(at("net:pypi.org"), Allow);
        assert_eq!(at("net:files.pythonhosted.org"), Allow);
        assert_eq!(at("net:pypi.org.evil.com"), Ask);
        assert_eq!(at("net:pythonhosted.org"), Ask);
        assert_eq!(at("net:evilpythonhosted.org"), Ask);
        assert_eq!(
            d(
                &subject("f", "NET:A.ORG", Class::Read, "{}"),
                &r,
                &none(),
                Mode::Full
            ),
            Deny
        );
        let star = rule(
            Pattern::Any,
            Pattern::Exact("net:*".into()),
            Class::Commit,
            Permit::Allow,
        );
        assert!(
            !matches(&star, &read, &host_forms(&read.touch().target.0)),
            "a star in a name is literal"
        );
    }

    /// A child's report carries the child's labels into the parent's context.
    #[test]
    fn child_labels_reach_the_parent() {
        let child = vec![Entry::Result {
            call: log10_proto::CallId("c".into()),
            status: log10_proto::Outcome::Ok,
            body: log10_proto::Blob([0; 32]),
            display: None,
            labels: ext(),
            rules: vec![],
        }];
        let report = Entry::Said {
            speaker: Speaker::Agent {
                from: "child".into(),
            },
            parts: vec![Part::Text("done".into())],
            labels: fold_labels(&child),
        };
        let parent = vec![report];
        let s = subject("fetch", "net:a.org", Class::Read, "{}");
        let mut r = Rules::default();
        r.operator.push(exact("fetch", "net:a.org", Permit::Allow));
        assert_eq!(d(&s, &r, &fold_labels(&parent), Mode::Normal), Ask);
    }

    fn arb_permit() -> impl Strategy<Value = Permit> {
        prop_oneof![Just(Permit::Allow), Just(Permit::Ask), Just(Permit::Deny)]
    }

    fn arb_class() -> impl Strategy<Value = Class> {
        prop_oneof![Just(Class::Read), Just(Class::Change), Just(Class::Commit)]
    }

    pub fn arb_mode() -> impl Strategy<Value = Mode> {
        prop_oneof![Just(Mode::ReadOnly), Just(Mode::Normal), Just(Mode::Full)]
    }

    const TARGETS: [&str; 5] = [
        "cell:",
        "net:a.org",
        "net:b.org",
        "svc:mail/send",
        "config:k",
    ];

    pub fn arb_labels() -> impl Strategy<Value = Labels> {
        prop::collection::btree_set(
            prop_oneof![Just("external"), Just("private"), Just("phi")],
            0..3,
        )
        .prop_map(|s| Labels(s.into_iter().map(|l| Label(l.into())).collect()))
    }

    pub fn arb_rule() -> impl Strategy<Value = Rule> {
        let tool = prop_oneof![
            Just(Pattern::Any),
            Just(Pattern::Exact("fetch".into())),
            Just(Pattern::Prefix("fe".into())),
        ];
        let target = prop_oneof![
            Just(Pattern::Any),
            Just(Pattern::Prefix("net:".into())),
            prop::sample::select(TARGETS.to_vec()).prop_map(|t| Pattern::Exact(t.into())),
        ];
        let cond = prop::option::of(Just(Cond {
            field: "/n".into(),
            op: Op::Le(2),
        }));
        let roles = prop::collection::vec(
            prop_oneof![
                Just(RoleName("admin".into())),
                Just(RoleName("lead".into()))
            ],
            0..2,
        );
        (
            tool,
            target,
            arb_class(),
            cond,
            arb_labels(),
            roles,
            arb_permit(),
        )
            .prop_map(|(tool, target, class, cond, labels, roles, value)| Rule {
                tool,
                target,
                class,
                args: cond.into_iter().collect(),
                labels,
                roles,
                value,
            })
    }

    pub fn arb_subject() -> impl Strategy<Value = Subject> {
        (
            prop_oneof![Just("fetch"), Just("bash")],
            prop::sample::select(TARGETS.to_vec()),
            arb_class(),
            prop_oneof![Just("{}"), Just(r#"{"n":1}"#), Just(r#"{"n":3}"#)],
        )
            .prop_map(|(tool, target, class, args)| subject(tool, target, class, args))
    }

    fn rules_vec() -> impl Strategy<Value = Vec<Rule>> {
        prop::collection::vec(arb_rule(), 0..4)
    }

    pub fn arb_rules() -> impl Strategy<Value = Rules> {
        (
            rules_vec(),
            rules_vec(),
            rules_vec(),
            rules_vec(),
            rules_vec(),
            any::<bool>(),
        )
            .prop_map(
                |(developer, operator, answers, project, votes, phi)| Rules {
                    developer,
                    operator,
                    answers,
                    project,
                    votes,
                    labels: vec![],
                    restricted: if phi {
                        vec![Restricted {
                            label: Label("phi".into()),
                            allow: vec![Pattern::Exact("net:a.org".into())],
                        }]
                    } else {
                        vec![]
                    },
                },
            )
    }

    /// `a` is at least as strict as `b`.
    pub fn stricter(a: &Verdict, b: &Verdict) -> bool {
        a.decision > b.decision
            || (a.decision == b.decision
                && match (&a.roles, &b.roles) {
                    (_, None) => true,
                    (None, Some(_)) => false,
                    (Some(x), Some(y)) => x.is_subset(y),
                })
    }

    proptest! {
        #[test]
        fn decide_is_total_and_consistent(s in arb_subject(), r in arb_rules(), l in arb_labels(), m in arb_mode()) {
            let v = decide(&s, &r, &l, &mandate(m));
            prop_assert!(v.roles.is_none() || matches!(v.decision, Ask | AskHuman));
            prop_assert!(v.roles.as_ref().is_none_or(|r| !r.is_empty()));
            prop_assert!(v.roles.is_none() || v.decision == AskHuman);
            prop_assert_eq!(v.floor, floor(&s.touch().target));
            prop_assert!(!v.floor || v.decision >= AskHuman);
        }

        #[test]
        fn project_votes_and_label_rules_never_loosen(
            s in arb_subject(), r in arb_rules(), l in arb_labels(), m in arb_mode(),
            extra in prop::collection::vec((0..3u8, arb_rule()), 1..6),
        ) {
            let before = decide(&s, &r, &l, &mandate(m));
            let mut q = r.clone();
            for (slot, rule) in extra {
                match slot {
                    0 => q.project.push(rule),
                    1 => q.votes.push(rule),
                    _ => q.labels.push(rule),
                }
            }
            prop_assert!(stricter(&decide(&s, &q, &l, &mandate(m)), &before));
        }

        #[test]
        fn a_developer_deny_is_never_replaced(
            s in arb_subject(), r in arb_rules(), l in arb_labels(), m in arb_mode(),
            op in rules_vec(), answers in rules_vec(),
        ) {
            let mut q = r.clone();
            q.developer.push(rule(
                Pattern::Exact(s.tool().into()),
                Pattern::Exact(s.touch().target.0.clone()),
                Class::Read,
                Permit::Deny,
            ));
            prop_assume!(
                layer(&q.developer, &s, &l, &host_forms(&s.touch().target.0), false)
                    .is_some_and(|(v, ..)| v == Permit::Deny)
            );
            q.operator.extend(op);
            q.answers.extend(answers);
            prop_assert_eq!(decide(&s, &q, &l, &mandate(m)).decision, Deny);
        }

        #[test]
        fn more_labels_never_loosen(s in arb_subject(), r in arb_rules(), a in arb_labels(), b in arb_labels(), m in arb_mode()) {
            let joined = a.join(&b);
            prop_assert!(stricter(&decide(&s, &r, &joined, &mandate(m)), &decide(&s, &r, &a, &mandate(m))));
        }

        #[test]
        fn a_stricter_mode_never_loosens(s in arb_subject(), r in arb_rules(), l in arb_labels(), a in arb_mode(), b in arb_mode()) {
            prop_assume!(strictness(a) >= strictness(b));
            prop_assert!(stricter(&decide(&s, &r, &l, &mandate(a)), &decide(&s, &r, &l, &mandate(b))));
        }

        #[test]
        fn verdict_join_is_a_monotone_join(
            s in arb_subject(), r in arb_rules(), l in arb_labels(), m in arb_mode(), q in arb_rules(),
        ) {
            let a = decide(&s, &r, &l, &mandate(m));
            let b = decide(&s, &q, &l, &mandate(m));
            let j = a.clone().join(b.clone());
            prop_assert!(stricter(&j, &a) && stricter(&j, &b));
            prop_assert_eq!(j.clone(), b.clone().join(a.clone()));
            prop_assert_eq!(j.clone().join(j.clone()).decision, j.decision);
        }

        /// Skipped digests change no decision.
        #[test]
        fn decision_only_path_equals_decide(
            s in arb_subject(), r in arb_rules(), l in arb_labels(), m in arb_mode(),
        ) {
            let m = mandate(m);
            prop_assert_eq!(decide_decision(&s, &r, &l, &m), decide(&s, &r, &l, &m).decision());
        }
    }
}
