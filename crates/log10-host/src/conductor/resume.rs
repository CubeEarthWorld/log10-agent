//! Coming back (§3.3 "再開で完了を知る方法"): folding the logs into runs again, where a task stands
//! according to its log, and the leader's wake for a run, built from the run's present state.
//!
//! Only typed entries are read: the plan is the root log's `Admin::Spawn`s, a task's outcome is the
//! `Admin::End` of its session, a change of course is an `Admin::Control`. No note text is parsed.

use super::*;
use log10_kernel::brief::{SUMMARY_MAX, cut};
use log10_kernel::sched::Task as PlanTask;
use log10_kernel::taint::taint;
use std::collections::HashSet;

/// Where a task stands according to its log.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fate {
    /// Its session has not answered yet, so it starts from the beginning.
    Pending,
    /// It answered but has no end: the host stopped under it, and it goes on from its log.
    Running,
    Ended(Report),
}

pub(super) fn fate(entries: &[Entry]) -> Fate {
    let end = entries.iter().rev().find_map(|e| match e {
        Entry::Admin(Admin::End {
            status,
            verified,
            summary,
        }) => Some(Report {
            status: *status,
            verified: *verified,
            summary: summary.clone(),
        }),
        _ => None,
    });
    match end {
        Some(r) => Fate::Ended(r),
        None if entries.iter().any(|e| matches!(e, Entry::Assistant { .. })) => Fate::Running,
        None => Fate::Pending,
    }
}

/// The last human utterance and leader reply of the thread. A reply followed by a taint entry
/// was written after tainted content and is withheld, as it was when it was written.
pub(super) fn last_exchange(thread: &[Entry]) -> Option<(String, String)> {
    let i = thread
        .iter()
        .rposition(|e| matches!(e, Entry::Assistant { .. }))?;
    let Some(Entry::Assistant { text, .. }) = thread.get(i) else {
        return None;
    };
    let user = thread.get(..i)?.iter().rev().find_map(|e| match e {
        Entry::User { text } => Some(text.as_str()),
        _ => None,
    })?;
    let tainted = match thread.get(i + 1) {
        Some(Entry::Admin(Admin::Taint(t))) => *t,
        _ => Taint::default(),
    };
    let reply = leader::shown(Some(text), tainted);
    Some((cut(user, SUMMARY_MAX).to_owned(), reply))
}

/// Tasks without a successor: what the run delivers.
fn sinks(r: &Run) -> Vec<&TaskInfo> {
    let slots = r.sched.tasks();
    let used: HashSet<usize> = slots.iter().flat_map(|s| s.after.iter().copied()).collect();
    let sinks = slots.iter().enumerate().filter(|(i, _)| !used.contains(i));
    sinks.filter_map(|(_, s)| r.task(&s.name)).collect()
}

/// The leader's wake for `w`, built from the run's present state. `subjects` are the tasks a
/// failure is about.
pub(super) fn wake_cause(r: &Run, w: Wake, subjects: &[String]) -> Cause {
    let first = subjects.first().map_or("", String::as_str);
    let session = r
        .task(first)
        .map_or_else(|| r.root.clone(), |t| t.session.clone());
    let (life, trigger, taint, note) = match w {
        Wake::Finished => {
            let sinks = sinks(r);
            let ok = sinks.iter().all(|t| r.life(t) == Life::Done);
            let reps: Vec<(&str, &Report)> = sinks
                .iter()
                .filter_map(|t| Some((t.spec.name.as_str(), t.end.as_ref()?)))
                .collect();
            let summary = match reps.as_slice() {
                [(_, one)] => one.summary.clone(),
                many => many
                    .iter()
                    .map(|(n, rep)| format!("{n}: {}", cut(&rep.summary, 200)))
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            let status = if ok { Status::Done } else { Status::Failed };
            let passed = !reps.is_empty() && reps.iter().all(|(_, x)| x.verified);
            let taint = sinks.iter().fold(r.taint, |a, t| a.join(t.taint));
            let life = if ok { Life::Done } else { Life::Failed };
            let trigger = Trigger::Report {
                status,
                passed,
                summary,
            };
            (life, trigger, taint, format!("run {} finished", r.id.0))
        }
        Wake::Failed => {
            let share = SUMMARY_MAX / subjects.len().max(1);
            let line = |s: &String| {
                let why = r.task(s).and_then(|t| t.end.as_ref());
                let why = why.map_or("a dependency failed", |e| e.summary.as_str());
                let why = cut(why, share);
                if s.is_empty() {
                    why.to_owned()
                } else {
                    format!("{s}: {why}")
                }
            };
            let summary = subjects.iter().map(line).collect::<Vec<_>>().join("\n");
            let taint = subjects
                .iter()
                .filter_map(|s| r.task(s))
                .fold(None, |a: Option<Taint>, t| {
                    Some(a.unwrap_or_default().join(t.taint))
                })
                .unwrap_or(r.taint);
            let trigger = Trigger::Report {
                status: Status::Failed,
                passed: false,
                summary,
            };
            (Life::Failed, trigger, taint, format!("task {first} failed"))
        }
        Wake::BudgetThreshold => {
            let m = format!(
                "run {} has used most of its token budget ({} left); decide whether to continue",
                r.id.0,
                r.budget_left()
            );
            let note = "budget threshold".to_owned();
            (Life::Running, Trigger::Message(m), r.taint, note)
        }
        Wake::NoCapacity => {
            let m = format!(
                "run {} has runnable tasks but no capacity to start them",
                r.id.0
            );
            (
                Life::Running,
                Trigger::Message(m),
                r.taint,
                "no capacity".to_owned(),
            )
        }
    };
    Cause::Wake {
        run: r.id.clone(),
        wake: w,
        subjects: subjects.to_vec(),
        trigger,
        taint,
        event: Box::new(a2a::update(&session, &r.id, life, &note)),
    }
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Core<S, M, C> {
    /// Folds every run in the store that the leader has not reported back into a scheduler (§3.3):
    /// the plan from the root log, "started" and "ended" from each task's log. Finished tasks are
    /// not run again, and a run already reported costs one read of its root and nothing more.
    pub(super) async fn resume(self: &Rc<Self>) -> Result<(), Error> {
        let store = &self.host.store;
        let mut woken = Vec::new();
        let mut all = store.sessions().await?;
        all.sort();
        for id in all.iter().filter(|i| i.0.starts_with("root-")) {
            let entries = store.read(id, Seq(0)).await?;
            if let Some(run) = self.fold(id, &entries).await? {
                woken.push(run);
            }
        }
        let thread = store.read(&SessionId(THREAD.into()), Seq(0)).await?;
        self.st.borrow_mut().last = last_exchange(&thread);
        for (run, launch) in woken {
            for name in launch {
                self.launch(run.clone(), name);
            }
        }
        Ok(())
    }

    async fn fold(
        &self,
        root: &SessionId,
        entries: &[Entry],
    ) -> Result<Option<(RunId, Vec<String>)>, Error> {
        let run_id = RunId(root.0.trim_start_matches("root-").to_owned());
        let mut request = String::new();
        let (mut mandate, mut workspace) = (None, String::new());
        let (mut rules, mut t) = (Vec::new(), Taint::default());
        let (mut stopped, mut paused, mut charged) = (false, false, 0u64);
        let mut order: Vec<(SessionId, Spec)> = Vec::new();
        for e in entries {
            let Entry::Admin(a) = e else {
                if let (Entry::User { text }, true) = (e, request.is_empty()) {
                    request.clone_from(text);
                }
                continue;
            };
            match a {
                Admin::Mandate(m) => mandate = mandate.or(Some(m.clone())),
                Admin::Session { workspace: w, .. } => workspace.clone_from(w),
                Admin::Rule(r) => rules.push(r.clone()),
                Admin::Taint(x) => t = t.join(*x),
                Admin::Charge(n) => charged = charged.saturating_add(*n),
                Admin::Control(Control::Reported) => return Ok(None),
                Admin::Control(Control::Stopped) => stopped = true,
                Admin::Control(Control::Paused) => paused = true,
                Admin::Control(Control::Resumed) => paused = false,
                Admin::Spawn {
                    session,
                    name,
                    after,
                    prompt,
                    write,
                    tier,
                    builder,
                } => {
                    let builder = if builder.is_empty() {
                        "coding"
                    } else {
                        builder
                    };
                    let spec = Spec {
                        name: name.clone(),
                        prompt: prompt.clone(),
                        after: after.clone(),
                        write: *write,
                        tier: *tier,
                        builder: builder.to_owned(),
                    };
                    order.push((session.clone(), spec));
                }
                _ => {}
            }
        }
        let Some(mandate) = mandate else {
            return Ok(None);
        };
        let cap = self.cfg.task_tokens.min(mandate.budget.tokens);
        let (mut tasks, mut plan, mut fates) = (Vec::new(), Vec::new(), Vec::new());
        for (sid, spec) in order {
            let log = self.host.store.read(&sid, Seq(0)).await?;
            let used = tokens_of(&log);
            plan.push(PlanTask {
                name: spec.name.clone(),
                tier: spec.tier,
                after: spec.after.clone(),
                tokens: cap,
            });
            let mut task = TaskInfo::new(spec, sid, used, t.join(taint(&log)));
            let f = fate(&log);
            if let Fate::Ended(r) = &f {
                task.end = Some(r.clone());
            }
            fates.push((task.spec.name.clone(), f, used));
            tasks.push(task);
        }
        let mut run = Run {
            id: run_id.clone(),
            root: root.clone(),
            workspace,
            request,
            sched: Sched::resuming(mandate.budget),
            mandate,
            tasks,
            rules,
            taint: t,
        };
        // The fold discards what the scheduler decides: only `Resumed` below may start tasks.
        run.step(Event::PlanAdded(plan));
        for (name, f, tokens) in &fates {
            if *f != Fate::Pending {
                run.step(Event::Started(name.clone()));
            }
            if let Fate::Ended(r) = f {
                let (name, ok, tokens) = (name.clone(), r.status == Status::Done, *tokens);
                run.step(Event::Finished { name, ok, tokens });
            }
        }
        if charged > 0 {
            run.step(Event::Charged(charged));
        }
        if stopped {
            run.step(Event::Stopped);
        }
        let mut launch: Vec<String> = fates
            .iter()
            .filter(|(_, f, _)| *f == Fate::Running && !stopped)
            .map(|(n, ..)| n.clone())
            .collect();
        let mut queue = VecDeque::new();
        if !paused {
            let (acts, changed) = run.step(Event::Resumed);
            launch.extend(self.act(&mut run, &mut queue, acts, &changed, ""));
        }
        for n in &launch {
            if let Some(task) = run.task_mut(n) {
                task.started = Some(Instant::now());
            }
        }
        if !run.active() && !run.tasks.is_empty() {
            queue.push_back(wake_cause(&run, Wake::Finished, &[]));
        }
        let mut st = self.st.borrow_mut();
        st.queue.extend(queue);
        st.runs.push(run);
        drop(st);
        self.wake.notify_one();
        Ok(Some((run_id, launch)))
    }
}
