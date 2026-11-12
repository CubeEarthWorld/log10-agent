//! What waits for a human: the approval cards of the attention queue (one per effect and run,
//! however many agents ask), the answers to them, and the human's standing instructions (the
//! only text that reaches every brief, and only a human writes it).

use super::child::child_policy;
use super::*;
use log10_kernel::brief::{STANDING_MAX as STANDING_TOTAL, standing_cost};
use log10_kernel::grant::authorize;
use log10_kernel::policy::{Decision, Policy};
use log10_proto::{Choice, EffectKey, Scope};
use serde_json::json;
use std::collections::HashSet;

/// One standing instruction, in bytes.
pub(super) const STANDING_MAX: usize = 512;
const STANDING_COUNT: usize = 16;

pub(super) fn describe(e: &Effect) -> String {
    match e {
        Effect::Net { host, send, .. } => {
            format!("{host} ({})", if *send { "send" } else { "read" })
        }
        Effect::ProtectedWrite { path } => format!("write to protected {path}"),
        // A write's command carries the whole file: the card shows its start.
        Effect::Escalate { command } => {
            let cut: String = command.chars().take(300).collect();
            let more = if cut.len() < command.len() {
                " ..."
            } else {
                ""
            };
            format!("run outside the sandbox: {cut}{more}")
        }
        Effect::Spawn { .. } => "start a child with a wider mandate".into(),
        Effect::Connector { name, .. } => format!("connector {name}"),
        Effect::Config { key } => format!("loosen setting {key}"),
    }
}

/// The card of a proposed standing instruction.
pub(super) fn proposal_item(id: &RequestId, text: &str) -> AttentionItem {
    AttentionItem {
        request: id.clone(),
        effect_key: EffectKey(format!(
            "standing:{}",
            blake3::hash(text.as_bytes()).to_hex()
        )),
        summary: format!("standing instruction proposed: {text}"),
        count: 1,
        scopes: vec![Scope::Once],
        detail: String::new(),
    }
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Core<S, M, C> {
    pub(super) fn attention_view(&self) -> Vec<AttentionItem> {
        let st = self.st.borrow();
        let mut v = st.attention.view();
        v.extend(st.proposals.iter().map(|(id, t)| proposal_item(id, t)));
        v
    }

    /// Decides by the mandate of the child that asks (a read-only child is in `ReadOnly` mode),
    /// with the rules of its run and the human's "always" rules, and the taint of the run.
    pub(super) async fn authorize(
        self: &Rc<Self>,
        session: &SessionId,
        effect: Effect,
    ) -> Result<Grant, Denied> {
        let (rx, item) = {
            let mut st = self.st.borrow_mut();
            let always = st.always.clone();
            let St {
                runs,
                attention,
                pending,
                ids,
                ..
            } = &mut *st;
            let at = runs.iter().enumerate().find_map(|(ri, r)| {
                Some((ri, r.tasks.iter().position(|t| t.session == *session)?))
            });
            let (ri, i) = at.ok_or(Denied::Unknown)?;
            let run = runs.get_mut(ri).ok_or(Denied::Unknown)?;
            let task = run.tasks.get(i).ok_or(Denied::Unknown)?;
            // The run's rules bind every descendant: they are joined at decide time.
            let mut policy: Policy = child_policy(&run.mandate, task.spec.write);
            policy.rules.extend(run.rules.iter().cloned());
            policy.rules.extend(always);
            match authorize(&effect, &policy, task.taint.join(run.taint)) {
                Ok(g) => return Ok(g),
                Err(Decision::Deny | Decision::Allow) => return Err(Denied::Policy),
                Err(Decision::Ask) => {}
            }
            let summary = describe(&effect);
            *ids += 1;
            let fresh = RequestId(format!("q{ids}"));
            let id = attention
                .ask(fresh, effect, run.root.clone(), summary, session.clone())
                .map_err(|_| Denied::Policy)?;
            let (tx, rx) = oneshot::channel();
            pending.entry(id.clone()).or_default().push(tx);
            if let Some(t) = run.tasks.get_mut(i) {
                t.approval = true;
            }
            (rx, attention.view().into_iter().find(|v| v.request == id))
        };
        if let Some(item) = item {
            (self.notice)(Notice::Attention(item));
        }
        match rx.await {
            Ok(Some(g)) => Ok(g),
            _ => Err(Denied::Answer),
        }
    }

    /// A card for a host effect: its root and waiter are [`HOST_LOG`], so the answer is logged
    /// there and no run is paused for it.
    pub(super) async fn ask_host(
        self: &Rc<Self>,
        effect: Effect,
        summary: String,
    ) -> Result<Grant, Denied> {
        let host = SessionId(HOST_LOG.into());
        let (rx, item) = {
            let mut st = self.st.borrow_mut();
            let St {
                attention,
                pending,
                ids,
                ..
            } = &mut *st;
            *ids += 1;
            let fresh = RequestId(format!("q{ids}"));
            let id = attention
                .ask(fresh, effect, host.clone(), summary, host)
                .map_err(|_| Denied::Policy)?;
            let (tx, rx) = oneshot::channel();
            pending.entry(id.clone()).or_default().push(tx);
            (rx, attention.view().into_iter().find(|v| v.request == id))
        };
        if let Some(item) = item {
            (self.notice)(Notice::Attention(item));
        }
        match rx.await {
            Ok(Some(g)) => Ok(g),
            _ => Err(Denied::Answer),
        }
    }

    /// Denies the open cards of a run (it was stopped), so nothing waits for an answer.
    pub(super) async fn deny_cards(self: &Rc<Self>, run: &RunId) {
        let cards: Vec<RequestId> = {
            let st = self.st.borrow();
            let root = st.runs.iter().find(|r| r.id == *run).map(|r| &r.root);
            let mine = st
                .attention
                .items()
                .iter()
                .filter(|i| Some(&i.root) == root);
            mine.map(|i| i.request.clone()).collect()
        };
        for request in cards {
            let a = Answer {
                request,
                choice: Choice::Deny,
                scope: Scope::Once,
            };
            drop(self.answer(a).await);
        }
    }

    pub(super) async fn answer(self: &Rc<Self>, a: Answer) -> Result<(), String> {
        let proposal = {
            let mut st = self.st.borrow_mut();
            let i = st.proposals.iter().position(|(id, _)| *id == a.request);
            i.map(|i| st.proposals.remove(i))
        };
        if let Some((id, text)) = proposal {
            let added = match a.choice {
                Choice::Allow => self.edit_standing(None, Some(&text)),
                Choice::Deny => Ok(()),
            };
            (self.notice)(Notice::Resolved(id));
            return added;
        }
        let (resolved, waiting, root) = {
            let mut st = self.st.borrow_mut();
            let res = st.attention.answer(&a).map_err(|e| format!("{e:?}"))?;
            let waiting = st.pending.remove(&a.request).unwrap_or_default();
            if let Some(rule) = &res.rule {
                match a.scope {
                    Scope::Always => st.always.push(rule.clone()),
                    _ => {
                        if let Some(r) = st.run_by_root(&res.item.root) {
                            r.rules.push(rule.clone());
                        }
                    }
                }
            }
            let root = res.item.root.clone();
            (res, waiting, root)
        };
        let key: EffectKey = resolved.item.effect.key();
        // The answer is on disk before any grant leaves: a crash never leaves an effect that ran
        // on an answer the log does not have. If it cannot be logged, the waiters get no grant.
        let answer = Admin::Answer {
            answer: a.clone(),
            key,
        };
        let logged = self.log(&root, Entry::Admin(answer)).await;
        let mut grants = resolved.grants.into_iter();
        for tx in waiting {
            tx.send(logged.as_ref().ok().and(grants.next())).ok();
        }
        // Every waiter of the card is a task of this run: they are running again.
        let waiters: HashSet<SessionId> = resolved.item.waiters.iter().cloned().collect();
        {
            let mut st = self.st.borrow_mut();
            let asking = |t: &&mut TaskInfo| t.approval && waiters.contains(&t.session);
            for r in st.runs.iter_mut().filter(|r| r.root == root) {
                r.tasks
                    .iter_mut()
                    .filter(asking)
                    .for_each(|t| t.approval = false);
            }
        }
        (self.notice)(Notice::Resolved(a.request.clone()));
        logged.map_err(|e| e.to_string())?;
        if let (Some(rule), Scope::Run) = (&resolved.rule, a.scope) {
            self.log(&root, Entry::Admin(Admin::Rule(rule.clone())))
                .await
                .map_err(|e| e.to_string())?;
        }
        if let (Some(_), Scope::Always) = (&resolved.rule, a.scope) {
            self.save_standing();
        }
        Ok(())
    }

    // ---- standing instructions (the human's only) ---------------------------------------

    fn standing_file(&self) -> PathBuf {
        self.cfg.dir.join("standing.json")
    }

    pub(super) fn load_standing(&self) {
        let Ok(bytes) = std::fs::read(self.standing_file()) else {
            return;
        };
        let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
            return;
        };
        let mut st = self.st.borrow_mut();
        let field = |k: &str| v.get(k).cloned().unwrap_or_default();
        st.next_standing = field("next").as_u64().unwrap_or(0);
        st.standing = serde_json::from_value(field("items")).unwrap_or_default();
        st.always = serde_json::from_value(field("always")).unwrap_or_default();
    }

    fn save_standing(&self) {
        let st = self.st.borrow();
        let v = json!({"next": st.next_standing, "items": st.standing, "always": st.always});
        drop(std::fs::create_dir_all(&self.cfg.dir));
        drop(std::fs::write(self.standing_file(), v.to_string()));
    }

    pub(super) fn settings_view(&self) -> Value {
        let st = self.st.borrow();
        let items: Vec<Value> = st
            .standing
            .iter()
            .map(|(id, t)| json!({"id": id, "text": t}))
            .collect();
        json!({"standing": items})
    }

    /// `(None, Some)` adds, `(Some, Some)` edits, `(Some, None)` deletes. Together the
    /// instructions must fit the brief's share for them.
    pub(super) fn edit_standing(&self, id: Option<u64>, text: Option<&str>) -> Result<(), String> {
        let text = text.map(str::trim);
        if text.is_some_and(|t| t.is_empty() || t.len() > STANDING_MAX) {
            return Err(format!("a standing instruction is 1-{STANDING_MAX} bytes"));
        }
        {
            let mut st = self.st.borrow_mut();
            let mut next = st.standing.clone();
            let mut counter = st.next_standing;
            match (id, text) {
                (None, Some(t)) => {
                    if next.len() >= STANDING_COUNT {
                        return Err(format!("at most {STANDING_COUNT} standing instructions"));
                    }
                    counter += 1;
                    next.push((counter, t.to_owned()));
                }
                (Some(i), Some(t)) => {
                    let e = next
                        .iter_mut()
                        .find(|(n, _)| *n == i)
                        .ok_or("no such instruction")?;
                    e.1 = t.to_owned();
                }
                (Some(i), None) => {
                    let n = next.len();
                    next.retain(|(x, _)| *x != i);
                    if next.len() == n {
                        return Err("no such instruction".into());
                    }
                }
                (None, None) => return Err("nothing to do".into()),
            }
            let total: usize = next.iter().map(|(_, t)| standing_cost(t)).sum();
            if total > STANDING_TOTAL {
                return Err(format!(
                    "the standing instructions together are at most {STANDING_TOTAL} bytes"
                ));
            }
            st.standing = next;
            st.next_standing = counter;
        }
        self.save_standing();
        (self.notice)(Notice::Settings(self.settings_view()));
        Ok(())
    }
}
