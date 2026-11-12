//! The leader's context for one episode (§3.9 "常時稼働と文脈の汚染", invariant 9). Pure.
//!
//! `brief` reads only `Present`: what a human wrote, plus values the Host counted from the
//! present state. Finished runs, past episodes and raw child output have no field here, so they
//! cannot reach the leader, and the size is at most `BOUND` however long the Host has been up.
//! The sections come in the order of what the leader cannot do without, and each has its own cap:
//! the cut at `BOUND` takes from the end, so the trigger and the last exchange are never cut off
//! by a long list of standing instructions.

use crate::policy::Kind;
use log10_proto::Status;

pub const BOUND: usize = 8 * 1024;
/// A task name in the brief (the one piece of model-written text that is allowed through).
pub const NAME_MAX: usize = 64;
/// A report summary in the brief.
pub const SUMMARY_MAX: usize = 1024;
/// What woke the leader.
pub const TRIGGER_MAX: usize = 2 * 1024;
/// Each side of the last exchange.
pub const EXCHANGE_MAX: usize = 512;
/// All standing instructions together.
pub const STANDING_MAX: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunView {
    pub id: String,
    /// The human's words, verbatim.
    pub request: String,
    pub phase: u32,
    /// Pending, running, done, failed, cancelled.
    pub counts: [u32; 5],
    pub budget_left: u64,
    pub task_names: Vec<String>,
}

/// An open approval card as the leader may know it: the run, the kind of effect and how many
/// agents ask. What the agents wrote about it (a command, a host name) is not in here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardView {
    pub run: String,
    pub kind: Kind,
    pub count: u32,
}

/// Why the leader was woken (§3.9: a human utterance, or a typed report).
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
    /// Written by the human only.
    pub standing: Vec<String>,
    pub runs: Vec<RunView>,
    pub cards: Vec<CardView>,
    /// Proposed standing instructions that wait for the human: how many, never what they say.
    pub proposals: u32,
    pub trigger: Trigger,
    pub last_exchange: Option<(String, String)>,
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
        Status::Pending => "pending",
        Status::Running => "running",
        Status::Done => "done",
        Status::Failed => "failed",
        Status::Cancelled => "cancelled",
    }
}

fn run(r: &RunView, full: bool) -> String {
    let [p, w, d, f, c] = r.counts;
    let mut o = String::new();
    if full {
        o += &format!("run {}: {}\n", r.id, r.request);
    } else {
        o += &format!("run {}:\n", r.id);
    }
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

fn render(p: &Present, full: bool) -> String {
    let mut o = String::new();
    match &p.trigger {
        Trigger::Human(t) => o += &format!("woken by the human: {}\n", cut(t, TRIGGER_MAX)),
        Trigger::Report {
            status: s,
            passed,
            summary,
        } => {
            let sum = cut(summary, SUMMARY_MAX);
            o += &format!(
                "woken by a report: {} verified={passed}\n{sum}\n",
                status(*s)
            );
        }
        Trigger::Message(t) => o += &format!("woken by the host: {}\n", cut(t, TRIGGER_MAX)),
    }
    if let Some((human, leader)) = &p.last_exchange {
        let (h, l) = (cut(human, EXCHANGE_MAX), cut(leader, EXCHANGE_MAX));
        o += &format!("last exchange:\nhuman: {h}\nleader: {l}\n");
    }
    let mut room = STANDING_MAX;
    for s in &p.standing {
        let Some(n) = room.checked_sub(standing_cost("")).filter(|n| *n > 0) else {
            break;
        };
        let s = cut(s, n);
        o += &format!("{STANDING_LABEL}{s}\n");
        room -= standing_cost(s);
    }
    for r in &p.runs {
        o += &run(r, full);
    }
    for c in &p.cards {
        let (kind, n, run) = (c.kind.name(), c.count, cut(&c.run, NAME_MAX));
        o += &format!("attention: {kind} x{n} (run {run})\n");
    }
    if p.proposals > 0 {
        o += &format!(
            "proposals waiting for the human: {} (they have no effect until approved)\n",
            p.proposals
        );
    }
    o
}

/// At most `BOUND` bytes. When the full text does not fit, each run shrinks to its numbers; if
/// that still does not fit, the text is cut.
pub fn brief(p: &Present) -> String {
    let full = render(p, true);
    if full.len() <= BOUND {
        return full;
    }
    let numbers = render(p, false);
    cut(&numbers, BOUND).to_owned()
}

#[cfg(test)]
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

    fn arb_run() -> impl Strategy<Value = RunView> {
        (
            text(),
            text(),
            0..9u32,
            any::<[u32; 5]>(),
            any::<u64>(),
            prop::collection::vec(text(), 0..20),
        )
            .prop_map(
                |(id, request, phase, counts, budget_left, task_names)| RunView {
                    id,
                    request,
                    phase,
                    counts,
                    budget_left,
                    task_names,
                },
            )
    }

    fn arb_trigger() -> impl Strategy<Value = Trigger> {
        prop_oneof![
            text().prop_map(Trigger::Human),
            (any::<bool>(), text()).prop_map(|(passed, summary)| Trigger::Report {
                status: Status::Done,
                passed,
                summary
            }),
            text().prop_map(Trigger::Message),
        ]
    }

    fn arb_card() -> impl Strategy<Value = CardView> {
        (text(), any::<u32>()).prop_map(|(run, count)| CardView {
            run,
            kind: Kind::Net,
            count,
        })
    }

    fn arb_present() -> impl Strategy<Value = Present> {
        (
            prop::collection::vec(text(), 0..20),
            prop::collection::vec(arb_run(), 0..40),
            prop::collection::vec(arb_card(), 0..8),
            any::<u32>(),
            arb_trigger(),
            prop::option::of((text(), text())),
        )
            .prop_map(
                |(standing, runs, cards, proposals, trigger, last_exchange)| Present {
                    standing,
                    runs,
                    cards,
                    proposals,
                    trigger,
                    last_exchange,
                },
            )
    }

    fn plain(trigger: Trigger) -> Present {
        Present {
            standing: vec![],
            runs: vec![],
            cards: vec![],
            proposals: 0,
            trigger,
            last_exchange: None,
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
            prop_assert!(brief(&p).len() <= BOUND);
        }

        #[test]
        fn is_the_full_text_when_it_fits(p in arb_present()) {
            let full = render(&p, true);
            if full.len() <= BOUND {
                prop_assert_eq!(brief(&p), full);
            }
        }

        /// The trigger comes first, so no other section can push it out.
        #[test]
        fn the_trigger_survives_the_rest(p in arb_present()) {
            let Trigger::Human(t) = &p.trigger else { return Ok(()) };
            let want = format!("woken by the human: {}\n", cut(t, TRIGGER_MAX));
            prop_assert!(brief(&p).starts_with(&want));
        }

        /// Standing instructions count line by line against their own share.
        #[test]
        fn standing_instructions_take_at_most_their_share(p in arb_present()) {
            let standing: usize = brief(&p)
                .lines()
                .skip_while(|l| !l.starts_with("standing: "))
                .take_while(|l| l.starts_with("standing: "))
                .map(|l| l.len() + 1)
                .sum();
            prop_assert!(standing <= STANDING_MAX);
        }
    }

    #[test]
    fn many_runs_shrink_to_numbers_and_stay_bounded() {
        let run = |i: usize| RunView {
            id: format!("r{i}"),
            request: "x".repeat(500),
            phase: 1,
            counts: [1, 2, 3, 0, 0],
            budget_left: 9,
            task_names: vec!["t".into(); 10],
        };
        let p = Present {
            runs: (0..500).map(run).collect(),
            ..plain(Trigger::Human("go".into()))
        };
        let b = brief(&p);
        assert!(b.len() <= BOUND && b.contains("run r0:") && !b.contains("xxx"));
        let few = Present {
            runs: vec![run(0)],
            ..p
        };
        assert!(brief(&few).contains(&"x".repeat(500)));
    }

    #[test]
    fn a_card_is_a_kind_a_count_and_a_run_and_a_proposal_is_a_number() {
        let p = Present {
            cards: vec![CardView {
                run: "r1".into(),
                kind: Kind::Escalate,
                count: 3,
            }],
            proposals: 2,
            ..plain(Trigger::Message("m".into()))
        };
        let b = brief(&p);
        assert!(b.contains("attention: escalate x3 (run r1)\n"), "{b}");
        assert!(b.contains("proposals waiting for the human: 2"), "{b}");
        assert!(!brief(&plain(Trigger::Message("m".into()))).contains("proposals"));
    }

    #[test]
    fn sixteen_long_instructions_leave_room_for_the_trigger_and_the_exchange() {
        let p = Present {
            standing: (0..16)
                .map(|i| format!("{i:02}{}", "s".repeat(510)))
                .collect(),
            last_exchange: Some(("Q".repeat(900), "A".repeat(900))),
            ..plain(Trigger::Human("TRIGGER".into()))
        };
        let b = brief(&p);
        assert!(b.starts_with("woken by the human: TRIGGER\n"));
        let (q, a) = ("Q".repeat(EXCHANGE_MAX), "A".repeat(EXCHANGE_MAX));
        assert!(b.contains(&format!("human: {q}\nleader: {a}\n")));
        let standing = b.lines().filter(|l| l.starts_with("standing: ")).count();
        assert!((7..16).contains(&standing), "{standing}");
        assert!(b.len() <= BOUND);
    }
}
