//! `schedule` (design §3.10): a trigger and the words it says. Triggers are a cron line (UTC,
//! minute resolution), a file in the workspace changing, or a session ending. When one fires its
//! words enter the owner's log as a System Said (from `schedule`) carrying the labels of the
//! context that made it; the owner is the root of the session that called `schedule`.
//!
//! A schedule is the `schedule` call and its Ok Result in the caller's log; the list here is a
//! fold of those calls ([`Schedules::restore`]). Only the resident Host ticks ([`Schedules::serve`]).

use futures_util::future::LocalBoxFuture;
use log10_host::error::Error;
use log10_host::model::Model;
use log10_host::store::Store;
use log10_host::tool::{Cx, Extension, Output, Tool};
use log10_host::{Host, Input};
use log10_kernel::grant::Grant;
use log10_proto::{
    Admin, Callers, Entry, Json, Labels, Outcome, Part, Seq, SessionId, ToolSpec, Touch,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime};

/// Takes a fired trigger (owner, words, labels); true when taken (the lead), otherwise the
/// owner runs with it.
pub type Fire = Rc<dyn Fn(&SessionId, &str, &Labels) -> bool>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum When {
    Cron(Cron),
    /// An absolute path under the caller's workspace.
    Watch(PathBuf),
    After(SessionId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub owner: SessionId,
    pub when: When,
    pub text: String,
    pub labels: Labels,
    /// The minute a cron item last fired; a watched file's last modification.
    last: Option<u64>,
    seen: Option<SystemTime>,
}

/// Five fields: minute, hour, day of month, month, day of week (0 = Sunday), each `*`, `a`,
/// `a-b`, a list of those, with an optional `/step`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    fields: [u64; 5],
    dom_any: bool,
    dow_any: bool,
}

/// Day of week takes 0-7: 7 is Sunday too, as in Vixie cron.
const RANGES: [(u64, u64); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];

/// How far [`Cron::next`] looks: past the longest gap of any line (29 February, eight years over 2100).
const HORIZON_DAYS: u64 = 9 * 366;

fn field(s: &str, lo: u64, hi: u64) -> Option<u64> {
    let mut bits = 0u64;
    for part in s.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, n)) => (r, n.parse::<u64>().ok().filter(|n| *n > 0)?),
            None => (part, 1),
        };
        let (a, b) = if range == "*" {
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            (a.parse().ok()?, b.parse().ok()?)
        } else {
            let a = range.parse().ok()?;
            (a, if step > 1 { hi } else { a })
        };
        if a < lo || b > hi || a > b {
            return None;
        }
        let mut v = a;
        while v <= b {
            bits |= 1 << v;
            v += step;
        }
    }
    Some(bits)
}

impl Cron {
    pub fn parse(s: &str) -> Option<Self> {
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.len() != 5 {
            return None;
        }
        let mut fields = [0u64; 5];
        for ((f, p), (lo, hi)) in fields.iter_mut().zip(&parts).zip(RANGES) {
            *f = field(p, lo, hi)?;
        }
        if let Some(dow) = fields.get_mut(4)
            && *dow >> 7 & 1 == 1
        {
            *dow = (*dow | 1) & 0x7f;
        }
        // As in Vixie cron, a day field starting with `*` (`*/2` too) does not restrict.
        let star = |i: usize| parts.get(i).is_some_and(|p| p.starts_with('*'));
        let c = Self {
            fields,
            dom_any: star(2),
            dow_any: star(4),
        };
        // A line no date can match (`0 0 30 2 *`) would never fire: refuse it.
        c.next(0).is_some().then_some(c)
    }

    /// Whether the minute `t` (minutes since the Unix epoch, UTC) matches. As in cron, when
    /// both days are restricted either one matching is enough.
    pub fn matches(&self, t: u64) -> bool {
        let [mi, h, dom, mon, dow, _] = civil(t);
        self.has(0, mi) && self.has(1, h) && self.date(dom, mon, dow)
    }

    fn has(&self, i: usize, v: u64) -> bool {
        self.fields.get(i).is_some_and(|f| f >> v & 1 == 1)
    }

    fn date(&self, dom: u64, mon: u64, dow: u64) -> bool {
        let day = match (self.dom_any, self.dow_any) {
            (false, false) => self.has(2, dom) || self.has(4, dow),
            _ => self.has(2, dom) && self.has(4, dow),
        };
        self.has(3, mon) && day
    }

    /// The first matching minute at or after `t`, within [`HORIZON_DAYS`]; skips whole days and
    /// hours that cannot match.
    pub fn next(&self, t: u64) -> Option<u64> {
        let end = t.saturating_add(HORIZON_DAYS * 1440);
        let mut m = t;
        while m < end {
            let [mi, h, dom, mon, dow, _] = civil(m);
            if !self.date(dom, mon, dow) {
                m = (m / 1440 + 1) * 1440;
            } else if !self.has(1, h) {
                m = (m / 60 + 1) * 60;
            } else if self.has(0, mi) {
                return Some(m);
            } else {
                m += 1;
            }
        }
        None
    }
}

/// [minute, hour, day of month, month, day of week, year] of minute `t` since the epoch (UTC).
fn civil(t: u64) -> [u64; 6] {
    let days = t / 1440;
    let (mi, h) = (t % 60, t / 60 % 24);
    // Howard Hinnant's days-to-civil, for days since 1970-01-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = era * 400 + yoe + u64::from(m <= 2);
    [mi, h, d, m, (days + 4) % 7, y]
}

fn stamp(t: u64) -> String {
    let [mi, h, d, m, _, y] = civil(t);
    format!("{y}-{m:02}-{d:02} {h:02}:{mi:02} UTC")
}

/// When a new schedule fires, for the caller: the next time of a cron line (`now` in minutes).
fn fires(when: &When, now: u64) -> String {
    match when {
        When::Cron(c) => c.next(now).map_or_else(
            || "never (no date matches)".into(),
            |t| format!("next at {}, then at every match", stamp(t)),
        ),
        When::Watch(p) => format!("each time {} changes", p.display()),
        When::After(s) => format!("once, when {} ends", s.0),
    }
}

struct Inner<S: Store + 'static, M: Model + 'static> {
    host: RefCell<Weak<Host<S, M>>>,
    items: RefCell<BTreeMap<String, Item>>,
    fire: RefCell<Option<Fire>>,
}

pub struct Schedules<S: Store + 'static, M: Model + 'static>(Rc<Inner<S, M>>);

impl<S: Store + 'static, M: Model + 'static> Clone for Schedules<S, M> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<S: Store + 'static, M: Model + 'static> Default for Schedules<S, M> {
    fn default() -> Self {
        Self(Rc::new(Inner {
            host: RefCell::new(Weak::new()),
            items: RefCell::default(),
            fire: RefCell::default(),
        }))
    }
}

/// The definition a `schedule` call's arguments give, relative to `workspace`.
fn parse(args: &Value, workspace: &Path) -> Result<(Option<When>, String), String> {
    let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
    if let Some(id) = args.get("cancel").and_then(Value::as_str) {
        return Ok((None, id.to_owned()));
    }
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    let when = match (s("cron"), s("watch"), s("after")) {
        (Some(c), None, None) => {
            When::Cron(Cron::parse(c).ok_or_else(|| format!("not a cron line: {c}"))?)
        }
        (None, Some(p), None) => {
            let rel = Path::new(p);
            if rel.as_os_str().is_empty()
                || !rel.components().all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(format!("watch: `{p}` must be a path inside the workspace"));
            }
            When::Watch(workspace.join(rel))
        }
        (None, None, Some(id)) => When::After(SessionId(id.to_owned())),
        _ => return Err("give exactly one of cron, watch, after".into()),
    };
    if text.trim().is_empty() {
        return Err("text: what to say when it fires".into());
    }
    Ok((Some(when), text.to_owned()))
}

impl<S: Store + 'static, M: Model + 'static> Schedules<S, M> {
    pub fn bind(&self, host: &Rc<Host<S, M>>) {
        *self.0.host.borrow_mut() = Rc::downgrade(host);
    }

    /// Who takes a fired trigger before the owner is run with it (the lead).
    pub fn on_fire(&self, f: Fire) {
        *self.0.fire.borrow_mut() = Some(f);
    }

    fn add(&self, id: String, owner: SessionId, when: When, text: String, labels: Labels) {
        let seen = match &when {
            When::Watch(p) => std::fs::metadata(p).and_then(|m| m.modified()).ok(),
            _ => None,
        };
        let item = Item {
            id: id.clone(),
            owner,
            when,
            text,
            labels,
            last: None,
            seen,
        };
        self.0.items.borrow_mut().insert(id, item);
    }

    /// Removes schedule `id` when `owner` owns it; another root's schedule is not touched.
    fn cancel(&self, owner: &SessionId, id: &str) -> bool {
        let mut items = self.0.items.borrow_mut();
        let mine = items.get(id).is_some_and(|i| i.owner == *owner);
        mine && items.remove(id).is_some()
    }

    /// Folds the `schedule` calls with an Ok Result in `session`'s log into the list (after a
    /// restart). The labels are those of the context at the call.
    pub async fn restore(&self, session: &SessionId) -> Result<(), Error> {
        let host = self.host()?;
        let entries = host.store().read(session, Seq(0)).await?;
        let owner = host.root(session).unwrap_or_else(|_| session.clone());
        let ws = PathBuf::from(
            log10_host::session::config(&entries)
                .map(|c| c.workspace)
                .unwrap_or_default(),
        );
        let mut calls = BTreeMap::new();
        let mut acc_labels = Labels::default();
        for e in &entries {
            match e {
                Entry::Said { labels, .. } => {
                    for l in &labels.0 {
                        if !acc_labels.0.contains(l) {
                            acc_labels.0.insert(l.clone());
                        }
                    }
                }
                Entry::Turn { calls: cs, .. } => {
                    for c in cs.iter().filter(|c| c.tool == "schedule") {
                        calls.insert(c.id.clone(), (c.args.0.clone(), acc_labels.clone()));
                    }
                }
                Entry::Result {
                    call,
                    status,
                    labels,
                    ..
                } => {
                    if *status == Outcome::Ok
                        && let Some((args, call_labels)) = calls.remove(call)
                        && let Ok(args) = serde_json::from_str::<Value>(&args)
                    {
                        match parse(&args, &ws) {
                            Ok((None, id)) => {
                                self.cancel(&owner, &id);
                            }
                            Ok((Some(when), text)) => {
                                self.add(
                                    format!("{}-{}", session.0, call.0),
                                    owner.clone(),
                                    when,
                                    text,
                                    call_labels,
                                );
                            }
                            Err(_) => {}
                        }
                    }
                    for l in &labels.0 {
                        if !acc_labels.0.contains(l) {
                            acc_labels.0.insert(l.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn host(&self) -> Result<Rc<Host<S, M>>, Error> {
        self.0
            .host
            .borrow()
            .upgrade()
            .ok_or_else(|| Error::Refused("schedule is not bound to a host".into()))
    }

    /// `owner`'s schedules in the order they fire next (timed ones first), as brief lines.
    pub fn upcoming(&self, owner: &SessionId, now_ms: u64) -> Vec<(String, Labels)> {
        let now = now_ms / 60_000;
        let mut v: Vec<(u64, String, Labels)> = self
            .0
            .items
            .borrow()
            .values()
            .filter(|i| i.owner == *owner)
            .map(|i| {
                let (at, when) = match &i.when {
                    When::Cron(c) => c
                        .next(now)
                        .map_or((u64::MAX - 1, "later".into()), |t| (t, stamp(t))),
                    When::Watch(p) => (u64::MAX, format!("when {} changes", p.display())),
                    When::After(s) => (u64::MAX, format!("when {} ends", s.0)),
                };
                (
                    at,
                    format!("{when} [{}]: {}", i.id, i.text),
                    i.labels.clone(),
                )
            })
            .collect();
        v.sort();
        v.into_iter().map(|(_, t, l)| (t, l)).collect()
    }

    /// One look at the clock and the watched files: fires what is due.
    pub fn tick(&self, now_ms: u64) {
        let minute = now_ms / 60_000;
        let mut due = Vec::new();
        for i in self.0.items.borrow_mut().values_mut() {
            match &i.when {
                When::Cron(c) if c.matches(minute) && i.last != Some(minute) => {
                    i.last = Some(minute);
                    due.push((i.owner.clone(), i.text.clone(), i.labels.clone()));
                }
                When::Watch(p) => {
                    let m = std::fs::metadata(p).and_then(|m| m.modified()).ok();
                    if m != i.seen {
                        i.seen = m;
                        due.push((i.owner.clone(), i.text.clone(), i.labels.clone()));
                    }
                }
                _ => {}
            }
        }
        for (owner, text, labels) in due {
            self.fire(&owner, text, labels);
        }
    }

    /// Ticks every 15 seconds while this is the resident Host (§3.2: one schedule never fires
    /// twice). Runs in the Host's `LocalSet`.
    pub async fn serve(&self) {
        loop {
            if let Ok(h) = self.host()
                && h.runs_schedules()
            {
                let now = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                self.tick(now);
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }

    fn fire(&self, owner: &SessionId, text: String, labels: Labels) {
        let f = self.0.fire.borrow().clone();
        if f.is_some_and(|f| f(owner, &text, &labels)) {
            return;
        }
        let Ok(host) = self.host() else { return };
        let input = Input::System {
            from: "schedule".into(),
            parts: vec![Part::Text(text)],
            labels,
        };
        if host.is_running(owner) {
            drop(host.deliver(owner, input));
            return;
        }
        let owner = owner.clone();
        tokio::task::spawn_local(async move {
            drop(host.run(&owner, Some(input)).await);
        });
    }
}

struct ScheduleTool<S: Store + 'static, M: Model + 'static> {
    spec: ToolSpec,
    list: Schedules<S, M>,
}

impl<S: Store + 'static, M: Model + 'static> ScheduleTool<S, M> {
    fn call(&self, args: &Value, cx: &Cx<'_>) -> Result<String, Error> {
        let host = self.list.host()?;
        let view = host.view(cx.session)?;
        let ws = view
            .config
            .map(|c| PathBuf::from(c.workspace))
            .unwrap_or_default();
        match parse(args, &ws).map_err(Error::Refused)? {
            (None, id) => {
                let gone = self.list.cancel(&host.root(cx.session)?, &id);
                Ok(if gone {
                    format!("cancelled {id}")
                } else {
                    format!("no schedule {id}")
                })
            }
            (Some(when), text) => {
                let owner = host.root(cx.session)?;
                let labels = view.labels;
                // The call's own id names it, so a restore gives it the same name.
                let n = host.with_entries(cx.session, |entries| {
                    entries.iter().rev().find_map(|e| match e {
                        Entry::Turn { calls, .. } => calls
                            .iter()
                            .rev()
                            .find(|c| {
                                c.tool == "schedule"
                                    && serde_json::from_str::<Value>(&c.args.0).ok().as_ref()
                                        == Some(args)
                            })
                            .map(|c| c.id.0.clone()),
                        _ => None,
                    })
                })?;
                let id = format!("{}-{}", cx.session.0, n.unwrap_or_default());
                let now = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() / 60);
                let fires = fires(&when, now);
                let resident = if host.runs_schedules() {
                    ""
                } else {
                    "; this host is not the resident one: it fires only while `log10 serve` runs"
                };
                self.list.add(id.clone(), owner, when, text, labels);
                Ok(format!("scheduled {id}: {fires}{resident}"))
            }
        }
    }
}

impl<S: Store + 'static, M: Model + 'static> Tool for ScheduleTool<S, M> {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, _args: &Value) -> Vec<Touch> {
        Vec::new()
    }

    fn run<'a>(&'a self, args: Value, _: Vec<Grant>, cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            match self.call(&args, &cx) {
                Ok(t) => Output::ok(t),
                Err(e) => Output::error(format!("error: {e}")),
            }
        })
    }

    fn exposure(&self) -> log10_proto::Exposure {
        log10_proto::Exposure::Deferred
    }
}

impl<S: Store + 'static, M: Model + 'static> Extension for Schedules<S, M> {
    fn id(&self) -> &str {
        "schedule"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let spec = ToolSpec {
            name: "schedule".into(),
            summary: "Say `text` to your owner later: at a cron time (UTC, 5 fields; recurs), each time a workspace file changes (watch), or once when a session ends (after). Needs a resident host (`log10 serve`). cancel: a schedule's id.".into(),
            schema: Json(
                json!({"type": "object", "properties": {"text": {"type": "string"}, "cron": {"type": "string"}, "watch": {"type": "string"}, "after": {"type": "string"}, "cancel": {"type": "string"}}})
                    .to_string(),
            ),
            callers: Callers::Both,
            retryable: true,
            paths: Vec::new(),
        };
        vec![Rc::new(ScheduleTool {
            spec,
            list: self.clone(),
        })]
    }

    /// A session's end fires the triggers waiting for it, once.
    fn on_entry(&self, session: &SessionId, entry: &Entry) {
        if !matches!(entry.admin(), Some(Admin::End { .. })) {
            return;
        }
        let due: Vec<Item> = {
            let mut items = self.0.items.borrow_mut();
            let ids: Vec<String> = items
                .values()
                .filter(|i| i.when == When::After(session.clone()))
                .map(|i| i.id.clone())
                .collect();
            ids.iter().filter_map(|id| items.remove(id)).collect()
        };
        for i in due {
            self.fire(&i.owner, i.text, i.labels);
        }
    }
}

#[cfg(all(test, feature = "agents"))]
#[allow(clippy::unwrap_used, reason = "tests")]
mod rig_tests {
    use super::*;
    use crate::agents::tests::{Rule, call, last, local, rig, text, until};
    use log10_proto::{Approver, Speaker};

    #[test]
    fn a_fired_trigger_enters_the_owners_log_as_a_system_said_with_its_labels() {
        local(async {
            let rule: Rule = Box::new(|req, r| {
                let l = last(req, r);
                if l.contains("remind me") {
                    call(
                        "schedule",
                        json!({"cron": "* * * * *", "text": "check the build"}),
                    )
                } else if l.contains("scheduled") {
                    text("ok")
                } else {
                    text(&format!("did: {l}"))
                }
            });
            let sched: Schedules<_, _> = Schedules::default();
            let rig = rig(Rc::default(), rule, vec![Rc::new(sched.clone())], None);
            sched.bind(&rig.host);
            let p = rig.root("p", "general", Approver::None).await;
            // `/schedule` in the words loads the deferred tool.
            let first = Input::System {
                from: "test".into(),
                parts: vec![Part::Text("remind me /schedule".into())],
                labels: Labels::of(&["external"]),
            };
            rig.host.run(&p, Some(first)).await.unwrap();
            assert_eq!(sched.upcoming(&p, 0).len(), 1);
            sched.tick(60_000);
            // Once per minute.
            sched.tick(60_000 + 30_000);
            let host = std::rc::Rc::clone(&rig.host);
            let fired = |e: &Entry| {
                matches!(e, Entry::Said { speaker: Speaker::System { from }, labels, .. }
                    if from == "schedule" && labels.0.iter().any(|l| l.0 == "external"))
            };
            until(|| !host.is_running(&p) && host.entries(&p).unwrap().iter().any(fired)).await;
            let n = host
                .entries(&p)
                .unwrap()
                .iter()
                .filter(|e| fired(e))
                .count();
            assert_eq!(n, 1);
            // A restart folds the same schedule back from the log.
            let again: Schedules<_, _> = Schedules::default();
            again.bind(&rig.host);
            again.restore(&p).await.unwrap();
            assert_eq!(again.upcoming(&p, 0), sched.upcoming(&p, 0));
        });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    /// Minutes since the epoch of a UTC date and time.
    pub(super) fn at(y: u64, mo: u64, d: u64, h: u64, mi: u64) -> u64 {
        let is_leap =
            |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
        let days = (1970..y)
            .map(|y| if is_leap(y) { 366 } else { 365 })
            .sum::<u64>();
        let leap = is_leap(y);
        let lens = [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        let days = days + lens.iter().take((mo - 1) as usize).sum::<u64>() + d - 1;
        (days * 24 + h) * 60 + mi
    }

    #[test]
    fn cron_lines_match_their_minutes() {
        // 2026-11-16 is a Monday.
        let t = at(2026, 11, 16, 9, 30);
        assert_eq!(civil(t), [30, 9, 16, 11, 1, 2026]);
        assert!(Cron::parse("30 9 * * 1").unwrap().matches(t));
        assert!(!Cron::parse("30 9 * * 2").unwrap().matches(t));
        assert!(Cron::parse("*/15 8-10 * * *").unwrap().matches(t));
        assert!(!Cron::parse("*/7 * * * *").unwrap().matches(t));
        // Both days restricted: either one is enough.
        assert!(Cron::parse("30 9 1 * 1").unwrap().matches(t));
        assert!(
            Cron::parse("0 0 29 2 *")
                .unwrap()
                .matches(at(2028, 2, 29, 0, 0))
        );
        for bad in [
            "* * * *",
            "60 * * * *",
            "* * 0 * *",
            "*/0 * * * *",
            "5-1 * * * *",
        ] {
            assert!(Cron::parse(bad).is_none(), "{bad}");
        }
        let c = Cron::parse("0 12 * * *").unwrap();
        assert_eq!(c.next(t), Some(at(2026, 11, 16, 12, 0)));
    }

    #[test]
    fn a_new_schedule_says_when_it_fires_and_that_it_recurs() {
        let c = When::Cron(Cron::parse("30 9 * * *").unwrap());
        assert_eq!(
            fires(&c, at(2026, 11, 17, 10, 0)),
            "next at 2026-11-18 09:30 UTC, then at every match"
        );
        assert_eq!(
            fires(&When::After(SessionId("w".into())), 0),
            "once, when w ends"
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod edge_tests {
    use super::tests::at;
    use super::*;

    #[test]
    fn day_of_week_seven_is_sunday() {
        // 2026-11-22 is a Sunday.
        let sun = at(2026, 11, 22, 9, 0);
        assert_eq!(civil(sun)[4], 0);
        let c = Cron::parse("0 9 * * 7").unwrap();
        assert!(c.matches(sun));
        assert!(!c.matches(sun + 1440));
        assert!(Cron::parse("0 9 * * 1-7").unwrap().matches(sun));
        assert!(Cron::parse("0 9 * * 8").is_none());
    }

    #[test]
    fn a_starred_step_in_a_day_field_does_not_restrict() {
        // Vixie: `*/2` counts as `*`, so with a weekday both must hold (odd day AND Monday).
        let c = Cron::parse("0 9 */2 * 1").unwrap();
        let mon_even = at(2026, 11, 16, 9, 0); // Monday the 16th
        let mon_odd = at(2026, 11, 23, 9, 0); // Monday the 23rd
        let tue_odd = at(2026, 11, 17, 9, 0);
        assert!(!c.matches(mon_even));
        assert!(c.matches(mon_odd));
        assert!(!c.matches(tue_odd));
    }

    #[test]
    fn next_finds_monthly_yearly_and_leap_day_lines() {
        let now = at(2026, 11, 24, 12, 0);
        let c = Cron::parse("0 0 1 * *").unwrap();
        assert_eq!(c.next(now), Some(at(2026, 12, 1, 0, 0)));
        let c = Cron::parse("30 6 15 3 *").unwrap();
        assert_eq!(c.next(now), Some(at(2027, 3, 15, 6, 30)));
        let c = Cron::parse("0 0 29 2 *").unwrap();
        assert_eq!(c.next(now), Some(at(2028, 2, 29, 0, 0)));
        assert_eq!(stamp(at(2028, 2, 29, 0, 0)), "2028-02-29 00:00 UTC");
        assert_eq!(
            fires(&When::Cron(c), now),
            "next at 2028-02-29 00:00 UTC, then at every match"
        );
    }

    #[test]
    fn a_line_no_date_matches_is_refused() {
        for never in ["0 0 30 2 *", "0 0 31 4 *", "0 0 31 2,4,6,9,11 *"] {
            assert!(Cron::parse(never).is_none(), "{never}");
        }
        // Either day field may match when both are given, so this one does fire.
        assert!(Cron::parse("0 0 30 2 1").is_some());
    }

    #[test]
    fn steps_lists_and_ranges_combine() {
        let c = Cron::parse("5/20 */6 * * *").unwrap();
        let t = at(2026, 11, 24, 6, 45);
        assert!(c.matches(t));
        assert!(c.matches(t - 20)); // 06:25
        assert!(!c.matches(t - 21));
        assert!(c.matches(at(2026, 11, 24, 18, 5)));
        assert!(!c.matches(at(2026, 11, 24, 7, 5)));
        let c = Cron::parse("0,30 9-17/4 * * 1-5").unwrap();
        assert!(c.matches(at(2026, 11, 24, 13, 30)));
        assert!(!c.matches(at(2026, 11, 24, 11, 30)));
        assert!(!c.matches(at(2026, 11, 22, 13, 30))); // Sunday
        for bad in [
            "*/x * * * *",
            "1-2-3 * * * *",
            "-1 * * * *",
            "* * * 13 *",
            ",, * * * *",
            "MON * * * *",
        ] {
            assert!(Cron::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn next_is_quick_even_far_ahead() {
        let t0 = std::time::Instant::now();
        for _ in 0..50 {
            Cron::parse("0 0 29 2 *")
                .unwrap()
                .next(at(2029, 3, 1, 0, 0));
        }
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn watch_paths_must_stay_in_the_workspace() {
        let ws = Path::new("/w");
        for bad in ["../x", "/etc/passwd", "a/../../x", ""] {
            assert!(
                parse(&json!({"watch": bad, "text": "t"}), ws).is_err(),
                "{bad}"
            );
        }
        assert!(parse(&json!({"cron": "* * * * *", "text": "  "}), ws).is_err());
        assert!(parse(&json!({"cron": "* * * * *", "watch": "a", "text": "t"}), ws).is_err());
    }
}

#[cfg(all(test, feature = "agents"))]
mod cancel_tests {
    use super::*;
    use crate::agents::tests::{MemStore, Script};

    /// One root cannot cancel another root's schedule by its id, live or on a restore's fold.
    #[test]
    fn only_the_owner_cancels() {
        let s: Schedules<MemStore, Script> = Schedules::default();
        let (a, b) = (SessionId("a".into()), SessionId("b".into()));
        let cron = When::Cron(Cron::parse("* * * * *").expect("cron"));
        s.add(
            "a-1".into(),
            a.clone(),
            cron,
            "hi".into(),
            Labels::default(),
        );
        assert!(!s.cancel(&b, "a-1"));
        assert_eq!(s.upcoming(&a, 0).len(), 1);
        assert!(!s.cancel(&a, "nope"));
        assert!(s.cancel(&a, "a-1"));
        assert!(s.upcoming(&a, 0).is_empty());
    }
}
