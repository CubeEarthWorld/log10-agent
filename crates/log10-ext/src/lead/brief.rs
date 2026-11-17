//! The lead's context for one round (§3.10, invariant 9). Pure.
//!
//! `brief` reads only `Present`: what a person wrote, plus values the Host counted from the
//! present state. Finished runs, past rounds and raw child output have no field here, so they
//! cannot reach the lead, and the size is at most `BOUND` however long the Host has been up.
//! The brief carries the labels of every piece it was made from: a summary of an external page
//! keeps `external` into the round that reads it.
//!
//! Over `BOUND`, it is cut in a fixed order, each step only as far as needed: (1) runs from the
//! oldest become their numbers, (2) the requests of the others become their first 256 bytes and
//! a reference, (3) attention becomes a count per kind, (4) schedules become the next five; what
//! is still over is cut from the end. The trigger comes first, so no step can push it out. The
//! same state always gives the same brief.

use log10_proto::{Class, Labels, Status};

pub const BOUND: usize = 8 * 1024;
/// A task name in the brief (the one piece of model-written text a run shows).
pub const NAME_MAX: usize = 64;
/// A report summary in the brief.
pub const SUMMARY_MAX: usize = 1024;
/// What woke the lead.
pub const TRIGGER_MAX: usize = 2 * 1024;
/// Each side of the last exchange (2 KB for the pair).
pub const EXCHANGE_MAX: usize = 1024;
/// All standing instructions together.
pub const STANDING_MAX: usize = 4 * 1024;
/// A request after step (2).
pub const REQUEST_SHORT: usize = 256;
/// Schedules after step (4).
pub const SCHEDULES_FEW: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunView {
    pub id: String,
    /// The person's words, verbatim.
    pub request: String,
    pub phase: u32,
    /// Pending, running, done, failed, cancelled.
    pub counts: [u32; 5],
    pub budget_left: u64,
    pub task_names: Vec<String>,
    /// Of the round that planned it (its task names are model-written).
    pub labels: Labels,
}

/// An open approval card as the lead may know it: the run, the class of the touch and how many
/// agents ask. What the agents wrote about it (a command, a host name) is not in here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardView {
    pub run: String,
    pub kind: Class,
    pub count: u32,
}

/// Why the lead was woken (§3.9: a person, a plan, a message, a schedule).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    Human(String),
    Report {
        status: Status,
        passed: bool,
        summary: String,
    },
    Message(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Present {
    pub trigger: Trigger,
    pub trigger_labels: Labels,
    /// The last thing the person said and what the lead answered.
    pub last_exchange: Option<(String, String)>,
    pub exchange_labels: Labels,
    /// Written by the person only.
    pub standing: Vec<String>,
    /// Oldest first.
    pub runs: Vec<RunView>,
    pub cards: Vec<CardView>,
    /// Proposed standing instructions that wait for the person: how many, never what they say.
    pub proposals: u32,
    /// In the order they fire, each with the labels of the round that made it.
    pub schedules: Vec<(String, Labels)>,
}

/// The text and the labels it starts the round with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    pub text: String,
    pub labels: Labels,
}

const STANDING_LABEL: &str = "standing: ";

/// Bytes one standing instruction takes in the brief (its line).
pub fn standing_cost(s: &str) -> usize {
    STANDING_LABEL.len() + s.len() + 1
}

/// `s` cut to at most `n` bytes, on a character boundary.
pub fn cut(s: &str, n: usize) -> &str {
    let mut end = n.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default()
}

fn status(s: Status) -> &'static str {
    match s {
        Status::Submitted => "pending",
        Status::Working => "running",
        Status::Completed => "done",
        Status::Failed => "failed",
        Status::Canceled => "cancelled",
    }
}

fn kind(c: Class) -> &'static str {
    match c {
        Class::Read => "read",
        Class::Change => "change",
        Class::Commit => "commit",
    }
}

/// How far the cuts went: `numbers` oldest runs are numbers only, then the three flags.
#[derive(Debug, Clone, Copy, Default)]
struct Shape {
    numbers: usize,
    short: bool,
    by_kind: bool,
    few: bool,
}

fn run(r: &RunView, full: bool, short: bool) -> String {
    let [p, w, d, f, c] = r.counts;
    let mut o = if !full {
        format!("run {}:\n", r.id)
    } else if short && r.request.len() > REQUEST_SHORT {
        let head = cut(&r.request, REQUEST_SHORT);
        format!(
            "run {}: {head}… (whole request: recall range of {})\n",
            r.id, r.id
        )
    } else {
        format!("run {}: {}\n", r.id, r.request)
    };
    o += &format!(
        "  phase {}; pending {p} running {w} done {d} failed {f} cancelled {c}; budget left {}\n",
        r.phase, r.budget_left
    );
    if full && !r.task_names.is_empty() {
        let names: Vec<&str> = r.task_names.iter().map(|n| cut(n, NAME_MAX)).collect();
        o += &format!("  tasks: {}\n", names.join(", "));
    }
    o
}

fn render(p: &Present, s: Shape) -> String {
    let mut o = String::new();
    match &p.trigger {
        Trigger::Human(t) => o += &format!("woken by the person: {}\n", cut(t, TRIGGER_MAX)),
        Trigger::Report {
            status: st,
            passed,
            summary,
        } => {
            let sum = cut(summary, SUMMARY_MAX);
            o += &format!(
                "woken by a report: {} verified={passed}\n{sum}\n",
                status(*st)
            );
        }
        Trigger::Message(t) => o += &format!("woken by the host: {}\n", cut(t, TRIGGER_MAX)),
    }
    if let Some((human, lead)) = &p.last_exchange {
        let (h, l) = (cut(human, EXCHANGE_MAX), cut(lead, EXCHANGE_MAX));
        o += &format!("last exchange:\nperson: {h}\nlead: {l}\n");
    }
    let mut room = STANDING_MAX;
    for x in &p.standing {
        let Some(n) = room.checked_sub(standing_cost("")).filter(|n| *n > 0) else {
            break;
        };
        let x = cut(x, n);
        o += &format!("{STANDING_LABEL}{x}\n");
        room -= standing_cost(x);
    }
    for (i, r) in p.runs.iter().enumerate() {
        o += &run(r, i >= s.numbers, s.short);
    }
    if s.by_kind {
        let mut n = [0u64; 3];
        for c in &p.cards {
            let i = c.kind as usize;
            if let Some(x) = n.get_mut(i) {
                *x += u64::from(c.count);
            }
        }
        for (k, x) in [Class::Read, Class::Change, Class::Commit]
            .into_iter()
            .zip(n)
        {
            if x > 0 {
                o += &format!("attention: {} x{x}\n", kind(k));
            }
        }
    } else {
        for c in &p.cards {
            let (n, run) = (c.count, cut(&c.run, NAME_MAX));
            o += &format!("attention: {} x{n} (run {run})\n", kind(c.kind));
        }
    }
    if p.proposals > 0 {
        o += &format!(
            "proposals waiting for the person: {} (they have no effect until approved)\n",
            p.proposals
        );
    }
    let shown = if s.few { SCHEDULES_FEW } else { usize::MAX };
    for (t, _) in p.schedules.iter().take(shown) {
        o += &format!("schedule: {t}\n");
    }
    if p.schedules.len() > shown {
        o += &format!("schedules: {} more\n", p.schedules.len() - shown);
    }
    o
}

/// The labels of every piece: the trigger, the exchange, the runs, the schedules.
fn labels(p: &Present) -> Labels {
    let mut l = p.trigger_labels.join(&p.exchange_labels);
    for r in &p.runs {
        l = l.join(&r.labels);
    }
    for (_, x) in &p.schedules {
        l = l.join(x);
    }
    l
}

/// At most `BOUND` bytes, cut in the fixed order (module doc).
pub fn brief(p: &Present) -> Brief {
    let fits = |s: Shape| render(p, s).len() <= BOUND;
    let mut s = Shape::default();
    if !fits(s) {
        // (1) The fewest oldest runs as numbers that make it fit (the newest keeps its words
        // for step 2); the text only shrinks as more of them do, so this is a search.
        let old = p.runs.len().saturating_sub(1);
        let all = Shape { numbers: old, ..s };
        if fits(all) {
            let (mut lo, mut hi) = (0, old);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if fits(Shape { numbers: mid, ..s }) {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            s.numbers = lo;
        } else {
            s = all;
            let steps: [fn(&mut Shape); 3] =
                [|s| s.short = true, |s| s.by_kind = true, |s| s.few = true];
            for step in steps {
                if fits(s) {
                    break;
                }
                step(&mut s);
            }
        }
    }
    Brief {
        text: cut(&render(p, s), BOUND).to_owned(),
        labels: labels(p),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn text() -> impl Strategy<Value = String> {
        prop_oneof![
            "[a-z ]{0,40}",
            "\\PC{0,200}",
            prop::collection::vec("\\PC{0,300}", 0..4).prop_map(|v| v.concat())
        ]
    }

    fn arb_labels() -> impl Strategy<Value = Labels> {
        prop::sample::subsequence(vec!["external", "private", "x"], 0..3)
            .prop_map(|v| Labels::of(&v))
    }

    fn arb_run() -> impl Strategy<Value = RunView> {
        (
            text(),
            text(),
            0..9u32,
            any::<[u32; 5]>(),
            any::<u64>(),
            prop::collection::vec(text(), 0..20),
            arb_labels(),
        )
            .prop_map(
                |(id, request, phase, counts, budget_left, task_names, labels)| RunView {
                    id,
                    request,
                    phase,
                    counts,
                    budget_left,
                    task_names,
                    labels,
                },
            )
    }

    fn arb_trigger() -> impl Strategy<Value = Trigger> {
        prop_oneof![
            text().prop_map(Trigger::Human),
            (any::<bool>(), text()).prop_map(|(passed, summary)| Trigger::Report {
                status: Status::Completed,
                passed,
                summary
            }),
            text().prop_map(Trigger::Message),
        ]
    }

    fn arb_card() -> impl Strategy<Value = CardView> {
        (text(), any::<u16>()).prop_map(|(run, count)| CardView {
            run,
            kind: Class::Read,
            count: u32::from(count),
        })
    }

    fn arb_present() -> impl Strategy<Value = Present> {
        (
            (arb_trigger(), arb_labels()),
            (prop::option::of((text(), text())), arb_labels()),
            prop::collection::vec(text(), 0..20),
            prop::collection::vec(arb_run(), 0..40),
            prop::collection::vec(arb_card(), 0..8),
            any::<u32>(),
            prop::collection::vec((text(), arb_labels()), 0..12),
        )
            .prop_map(
                |(
                    (trigger, trigger_labels),
                    (last_exchange, exchange_labels),
                    standing,
                    runs,
                    cards,
                    proposals,
                    schedules,
                )| Present {
                    trigger,
                    trigger_labels,
                    last_exchange,
                    exchange_labels,
                    standing,
                    runs,
                    cards,
                    proposals,
                    schedules,
                },
            )
    }

    pub(crate) fn plain(trigger: Trigger) -> Present {
        Present {
            trigger,
            trigger_labels: Labels::default(),
            last_exchange: None,
            exchange_labels: Labels::default(),
            standing: vec![],
            runs: vec![],
            cards: vec![],
            proposals: 0,
            schedules: vec![],
        }
    }

    proptest! {
        /// Same present state, same brief: there is no other input to differ.
        #[test]
        fn depends_only_on_the_present(p in arb_present()) {
            prop_assert_eq!(brief(&p), brief(&p.clone()));
        }

        #[test]
        fn never_exceeds_the_bound(p in arb_present()) {
            prop_assert!(brief(&p).text.len() <= BOUND);
        }

        #[test]
        fn is_the_full_text_when_it_fits(p in arb_present()) {
            let full = render(&p, Shape::default());
            if full.len() <= BOUND {
                prop_assert_eq!(brief(&p).text, full);
            }
        }

        /// Every piece's labels are the brief's, whatever was cut.
        #[test]
        fn carries_every_label(p in arb_present()) {
            let b = brief(&p);
            prop_assert!(p.trigger_labels.is_subset(&b.labels));
            prop_assert!(p.exchange_labels.is_subset(&b.labels));
            for r in &p.runs {
                prop_assert!(r.labels.is_subset(&b.labels));
            }
            for (_, l) in &p.schedules {
                prop_assert!(l.is_subset(&b.labels));
            }
        }

        /// The trigger comes first, so no other section can push it out.
        #[test]
        fn the_trigger_survives_the_rest(p in arb_present()) {
            let Trigger::Human(t) = &p.trigger else { return Ok(()) };
            let want = format!("woken by the person: {}\n", cut(t, TRIGGER_MAX));
            prop_assert!(brief(&p).text.starts_with(&want));
        }

        /// Standing instructions count line by line against their own share.
        #[test]
        fn standing_instructions_take_at_most_their_share(p in arb_present()) {
            let standing: usize = brief(&p)
                .text
                .lines()
                .skip_while(|l| !l.starts_with("standing: "))
                .take_while(|l| l.starts_with("standing: "))
                .map(|l| l.len() + 1)
                .sum();
            prop_assert!(standing <= STANDING_MAX);
        }
    }

    fn run_n(i: usize, request: &str) -> RunView {
        RunView {
            id: format!("r{i}"),
            request: request.to_owned(),
            phase: 1,
            counts: [1, 2, 3, 0, 0],
            budget_left: 9,
            task_names: vec!["t".into(); 10],
            labels: Labels::default(),
        }
    }

    #[test]
    fn the_oldest_runs_shrink_to_numbers_first() {
        let p = Present {
            runs: (0..30).map(|i| run_n(i, &"x".repeat(400))).collect(),
            ..plain(Trigger::Human("go".into()))
        };
        let b = brief(&p).text;
        assert!(b.len() <= BOUND);
        // The newest keeps its words; the oldest is numbers only.
        assert!(b.contains("run r29: xxx"), "{b}");
        assert!(b.contains("run r0:\n"), "{b}");
        let full = |i: usize| b.contains(&format!("run r{i}: x"));
        let first_full = (0..30).find(|i| full(*i)).unwrap();
        assert!(
            (first_full..30).all(full),
            "a cut run is older than every full one"
        );
    }

    #[test]
    fn then_requests_then_attention_then_schedules() {
        // Too many runs for numbers alone: requests are shortened to 256 bytes and a reference.
        let many = Present {
            runs: (0..150).map(|i| run_n(i, &"y".repeat(5000))).collect(),
            ..plain(Trigger::Human("go".into()))
        };
        let b = brief(&many).text;
        assert!(b.len() <= BOUND && b.contains("run r0:\n") && !b.contains(&"y".repeat(257)));
        // One run with a long request and many cards and schedules: each step in turn.
        let p = Present {
            runs: vec![run_n(0, &"z".repeat(3000))],
            cards: (0..200)
                .map(|i| CardView {
                    run: format!("run-{i}"),
                    kind: if i % 2 == 0 {
                        Class::Read
                    } else {
                        Class::Commit
                    },
                    count: 1,
                })
                .collect(),
            schedules: (0..40)
                .map(|i| {
                    (
                        format!("{i:02} {}", "s".repeat(300)),
                        Labels::of(&["external"]),
                    )
                })
                .collect(),
            ..plain(Trigger::Human("go".into()))
        };
        let b = brief(&p);
        assert!(b.text.len() <= BOUND, "{}", b.text.len());
        assert!(
            b.text.contains("attention: read x100\n")
                && b.text.contains("attention: commit x100\n")
        );
        assert!(b.text.contains("schedules: 35 more\n"), "{}", b.text);
        assert!(b.labels.0.iter().any(|l| l.0 == "external"));
        assert_eq!(brief(&p), b);
    }

    #[test]
    fn a_card_is_a_kind_a_count_and_a_run_and_a_proposal_is_a_number() {
        let p = Present {
            cards: vec![CardView {
                run: "r1".into(),
                kind: Class::Commit,
                count: 3,
            }],
            proposals: 2,
            ..plain(Trigger::Message("m".into()))
        };
        let b = brief(&p).text;
        assert!(b.contains("attention: commit x3 (run r1)\n"), "{b}");
        assert!(b.contains("proposals waiting for the person: 2"), "{b}");
        assert!(
            !brief(&plain(Trigger::Message("m".into())))
                .text
                .contains("proposals")
        );
    }

    #[test]
    fn sixteen_long_instructions_leave_room_for_the_trigger_and_the_exchange() {
        let p = Present {
            standing: (0..16)
                .map(|i| format!("{i:02}{}", "s".repeat(510)))
                .collect(),
            last_exchange: Some(("Q".repeat(1500), "A".repeat(1500))),
            ..plain(Trigger::Human("TRIGGER".into()))
        };
        let b = brief(&p).text;
        assert!(b.starts_with("woken by the person: TRIGGER\n"));
        let (q, a) = ("Q".repeat(EXCHANGE_MAX), "A".repeat(EXCHANGE_MAX));
        assert!(b.contains(&format!("person: {q}\nlead: {a}\n")));
        let standing = b.lines().filter(|l| l.starts_with("standing: ")).count();
        assert!((7..16).contains(&standing), "{standing}");
        assert!(b.len() <= BOUND);
    }
}
