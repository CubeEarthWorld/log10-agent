//! The `Stats` topic: what a session and the children it spawned spent, read from their logs
//! (every Turn's usage, every Charge) and priced truthfully: a cost the provider reported wins,
//! else the `models.toml` price, else the cost is unknown (`None`), never 0.

use super::agents::{DEPTH_MAX, spawns, spawns_in};
use super::{Host, Live};
use crate::error::Error;
use crate::model::Model;
use crate::store::Store;
use log10_proto::{Admin, Change, Entry, Seq, SessionId, Spent, Stats, Topic, Usage};

fn add(a: &mut Usage, b: &Usage) {
    a.input = a.input.saturating_add(b.input);
    a.output = a.output.saturating_add(b.output);
    a.cache_read = a.cache_read.saturating_add(b.cache_read);
    a.cache_write = a.cache_write.saturating_add(b.cache_write);
    a.reasoning = a.reasoning.saturating_add(b.reasoning);
    a.cost_micros = a.cost_micros.saturating_add(b.cost_micros);
}

/// Sums `b` into `a`; an unknown cost or time makes the sum's unknown.
fn join(a: &mut Spent, b: &Spent) {
    add(&mut a.usage, &b.usage);
    a.rounds = a.rounds.saturating_add(b.rounds);
    a.cost_micros = a
        .cost_micros
        .zip(b.cost_micros)
        .map(|(x, y)| x.saturating_add(y));
    a.model_ms = a.model_ms.zip(b.model_ms).map(|(x, y)| x.saturating_add(y));
}

/// A child this Host has not opened: what its own log says it spent, and the children it spawned
/// (named, to be looked up the same way).
pub(super) struct Cold {
    own: Spent,
    kids: Vec<(SessionId, String)>,
}

/// The most unopened descendants one `warm_stats` reads; a forged log cannot make it read more.
const COLD_MAX: usize = 256;

impl<S: Store, M: Model> Host<S, M> {
    /// The cost of one model use: the provider's report, else the table's price.
    fn priced(&self, model: &str, u: &Usage) -> Option<u64> {
        if u.cost_micros > 0 {
            return Some(u.cost_micros);
        }
        self.models.info(model).cost_micros(u)
    }

    /// What a log spent (its Turns and Charges), whether the session is open or not.
    fn spent_in(&self, session: SessionId, name: String, entries: &[Entry]) -> Spent {
        let mut s = Spent {
            name,
            ..Spent::new(session)
        };
        for e in entries {
            let (model, usage) = match e {
                // A Turn without a model is one a command-line agent did instead (`act`).
                Entry::Turn { model, usage, .. } if !model.is_empty() => {
                    s.rounds += 1;
                    s.model.clone_from(model);
                    (model.as_str(), usage)
                }
                Entry::Admin(a) => match a.as_ref() {
                    Admin::Charge { model, usage, .. } => (model.as_str(), usage),
                    _ => continue,
                },
                _ => continue,
            };
            add(&mut s.usage, usage);
            let cost = self.priced(model, usage);
            s.cost_micros = s.cost_micros.zip(cost).map(|(a, b)| a.saturating_add(b));
        }
        s
    }

    /// What `live` itself spent, with the times only an open session has: the wait on the model
    /// and the wall time (a child's since its task started, a root's since this Host opened it).
    fn spent(&self, live: &Live, name: String) -> Spent {
        let mut s = self.spent_in(live.id.clone(), name, &live.entries.borrow());
        s.model_ms = Some(live.model_ms.get());
        s.elapsed_ms = Some(match self.clocks.borrow().get(&live.id) {
            Some((t, end)) => {
                end.unwrap_or_else(|| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX))
            }
            None => u64::try_from(live.opened.elapsed().as_millis()).unwrap_or(u64::MAX),
        });
        s
    }

    /// A child that is not open here: its own spend from the cache, plus its children's.
    /// `None` when `warm_stats` has not read it (its spend is unknown, not 0).
    fn cold_total(&self, id: &SessionId, name: String, depth: usize) -> Option<Spent> {
        let (own, kids) = {
            let cold = self.cold.borrow();
            let c = cold.get(id)?;
            (c.own.clone(), c.kids.clone())
        };
        let mut total = Spent { name, ..own };
        if depth < DEPTH_MAX {
            for (kid, kname) in kids {
                let c = match self.live.borrow().get(&kid).cloned() {
                    Some(l) => self.stats_of(&l, kname, depth + 1).total,
                    None => self
                        .cold_total(&kid, kname.clone(), depth + 1)
                        .unwrap_or_else(|| Spent {
                            name: kname,
                            cost_micros: None,
                            ..Spent::new(kid.clone())
                        }),
                };
                join(&mut total, &c);
            }
        }
        Some(total)
    }

    fn stats_of(&self, live: &Live, name: String, depth: usize) -> Stats {
        let own = self.spent(live, name);
        let mut total = own.clone();
        let mut children = Vec::new();
        if depth < DEPTH_MAX {
            for (session, name, ..) in spawns(live) {
                let child = self.live.borrow().get(&session).cloned();
                let c = match child {
                    Some(c) => self.stats_of(&c, name, depth + 1).total,
                    None => self
                        .cold_total(&session, name.clone(), depth + 1)
                        // Not read yet: what it spent is not known here.
                        .unwrap_or_else(|| Spent {
                            name,
                            cost_micros: None,
                            ..Spent::new(session)
                        }),
                };
                join(&mut total, &c);
                children.push(c);
            }
        }
        Stats {
            own,
            children,
            total,
        }
    }

    /// Reads from the store what the children of `id` (and theirs) that this Host has not opened
    /// spent, so `stats` can total them. Once per child: an unopened log does not change here.
    pub async fn warm_stats(&self, id: &SessionId) {
        let Ok(live) = self.get(id) else { return };
        let mut todo: Vec<(SessionId, usize)> =
            spawns(&live).into_iter().map(|(s, ..)| (s, 1)).collect();
        let mut read = 0;
        while let Some((sid, depth)) = todo.pop() {
            if depth > DEPTH_MAX {
                continue;
            }
            if let Some(l) = self.live.borrow().get(&sid).cloned() {
                todo.extend(spawns(&l).into_iter().map(|(s, ..)| (s, depth + 1)));
                continue;
            }
            if self.cold.borrow().contains_key(&sid) || read >= COLD_MAX {
                continue;
            }
            read += 1;
            let Ok(entries) = self.store.read(&sid, Seq(0)).await else {
                continue;
            };
            let kids: Vec<(SessionId, String)> = spawns_in(&entries)
                .into_iter()
                .map(|(s, n, ..)| (s, n))
                .collect();
            todo.extend(kids.iter().map(|(s, _)| (s.clone(), depth + 1)));
            let own = self.spent_in(sid.clone(), String::new(), &entries);
            self.cold.borrow_mut().insert(sid, Cold { own, kids });
        }
    }

    /// The `Stats` topic's state for `id`: the session, its children (each with theirs summed
    /// in), and the total.
    pub fn stats(&self, id: &SessionId) -> Result<Stats, Error> {
        let live = self.get(id)?;
        Ok(self.stats_of(&live, String::new(), 0))
    }

    /// After `live` spent something: its stats and every ancestor's (their totals include it).
    pub(super) fn publish_stats(&self, live: &Live) {
        if self.bus.receiver_count() == 0 {
            return;
        }
        let mut cur = self.get(&live.id).ok();
        for _ in 0..DEPTH_MAX {
            let Some(l) = cur else { break };
            let s = self.stats_of(&l, String::new(), 0);
            self.publish(Topic::Stats(l.id.clone()), Change::Stats(Box::new(s)));
            cur = self.parent_live(&l);
        }
    }
}
