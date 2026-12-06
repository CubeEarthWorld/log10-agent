//! The command window's stage view (ui.md §6 "点の格子"): one row per stage (DAG depth), one dot
//! per agent. Waiting and failed agents come first in each row, so nobody searches 1,000 dots;
//! when a row does not fit, finished agents fold into one count. Display only.
use log10_proto::{Run, SessionId, Status, Task};
use std::collections::BTreeMap;

/// The five dot states (§6), in the order a row shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Dot {
    Waiting,
    Failed,
    Running,
    Idle,
    Done,
}

impl Dot {
    pub fn of(t: &Task, waiting: &[SessionId]) -> Self {
        if waiting.contains(&t.session) {
            return Dot::Waiting;
        }
        match t.status {
            Status::Failed => Dot::Failed,
            Status::Working => Dot::Running,
            Status::Submitted => Dot::Idle,
            Status::Completed | Status::Canceled => Dot::Done,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Stage {
    pub phase: u32,
    pub dots: Vec<(Dot, Task)>,
    /// Finished agents folded into a count because the row is full.
    pub folded: usize,
    pub waiting: usize,
    pub failed: usize,
    pub running: usize,
    pub done: usize,
}

/// The stages of one run; `per_row` is how many dots fit in a row.
pub(crate) fn stages(run: &Run, waiting: &[SessionId], per_row: usize) -> Vec<Stage> {
    let mut by: BTreeMap<u32, Vec<(Dot, Task)>> = BTreeMap::new();
    for t in &run.tasks {
        by.entry(t.phase)
            .or_default()
            .push((Dot::of(t, waiting), t.clone()));
    }
    by.into_iter()
        .map(|(phase, mut dots)| {
            dots.sort_by(|(d1, t1), (d2, t2)| d1.cmp(d2).then_with(|| t1.name.cmp(&t2.name)));
            let count = |k: Dot| dots.iter().filter(|(d, _)| *d == k).count();
            let mut s = Stage {
                phase,
                waiting: count(Dot::Waiting),
                failed: count(Dot::Failed),
                running: count(Dot::Running),
                done: count(Dot::Done),
                ..Stage::default()
            };
            if dots.len() > per_row {
                s.folded = s.done;
                dots.retain(|(d, _)| *d != Dot::Done);
            }
            s.dots = dots;
            s
        })
        .collect()
}

/// A run's totals for its operations row.
pub(crate) fn totals(run: &Run) -> (usize, u64, u64) {
    let cost = run.tasks.iter().map(|t| t.cost_micros).sum();
    let elapsed = run.tasks.iter().map(|t| t.elapsed_ms).max().unwrap_or(0);
    (run.tasks.len(), cost, elapsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::RunId;

    fn task(n: usize, phase: u32, status: Status) -> Task {
        Task {
            session: SessionId(format!("s{n}")),
            name: format!("t{n:04}"),
            phase,
            tier: log10_proto::Tier::Work,
            model: String::new(),
            status,
            tokens: 1,
            cost_micros: 10,
            elapsed_ms: n as u64,
        }
    }

    #[test]
    fn waits_and_failures_lead_each_row_and_done_folds_when_full() {
        let mut tasks: Vec<Task> = (0..1000)
            .map(|n| task(n, (n % 3) as u32, Status::Completed))
            .collect();
        tasks[999] = task(999, 0, Status::Failed);
        tasks[3] = task(3, 0, Status::Working);
        let run = Run {
            run: RunId("r".into()),
            tasks,
        };
        let s = stages(&run, &[SessionId("s600".into())], 100);
        assert_eq!(s.len(), 3);
        let first = &s[0];
        assert_eq!(first.dots[0].0, Dot::Waiting, "s600 is phase 0 and waits");
        assert_eq!(first.dots[1].0, Dot::Failed);
        assert_eq!(first.dots[2].0, Dot::Running);
        assert_eq!(first.dots.len(), 3);
        assert_eq!(first.folded, first.done);
        assert_eq!(
            first.waiting + first.failed + first.running + first.done,
            334
        );
        let small = stages(
            &Run {
                run: RunId("r".into()),
                tasks: vec![task(1, 0, Status::Completed)],
            },
            &[],
            100,
        );
        assert_eq!((small[0].dots.len(), small[0].folded), (1, 0));
        assert_eq!(totals(&run).0, 1000);
    }
}
