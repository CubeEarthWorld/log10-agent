//! Session tabs of the session window (design R8). The Host has one current conversation; a tab is
//! a conversation the person keeps at hand in this window, identified by the selection key the Host
//! reported while it was current and by its latest saved head (what `Resume` needs). Tabs are a view:
//! closing one never archives or deletes the conversation, and switching goes through the same idle
//! Host checks as the history list.
use super::control::SessionKey;

/// At most this many tabs; the oldest inactive one gives way.
pub(crate) const MAX: usize = 16;
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tab {
    pub key: Option<SessionKey>,
    pub head: Option<u64>,
}
/// Where the Host says a saved tab head leads now (D-TABID31): the same conversation moves its
/// leaf whenever a rename, archive or cancel appends below the saved head.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Resolved {
    Leaf {
        head: u64,
        archived: bool,
    },
    /// The conversation forked there; no single current leaf (the tab is kept as it is).
    Branch,
    /// Unknown or deleted.
    Gone,
}
/// At most this many other workspaces keep their tabs (the oldest gives way).
pub(crate) const PARKED: usize = 8;
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Tabs {
    pub list: Vec<Tab>,
    /// The saved heads of the workspaces that are not open now, so a project switch or a `-C`
    /// launch never discards the tabs of another project.
    pub parked: Vec<(String, Vec<u64>)>,
    /// Ctrl+W was pressed once on a running or waiting conversation; a second press within the
    /// confirmation window stops it and closes the tab.
    pub confirm: Option<std::time::Instant>,
    /// The tab to close once the stopped run has ended.
    pub closing: Option<SessionKey>,
    /// The conversation the tabs last showed. The tabs own it: a switch reply clears the Host facts
    /// before the next facts arrive, so the facts cannot say where a new tab came from (Lean
    /// `Desk.a_new_tab_follows_the_tab_it_was_opened_from`).
    pub shown: Option<SessionKey>,
}
impl Tabs {
    /// Saved heads from the last launch, in their order (native only; browser never restores).
    pub fn restore(heads: &[u64]) -> Self {
        Self {
            list: heads
                .iter()
                .take(MAX)
                .map(|&head| Tab {
                    key: None,
                    head: Some(head),
                })
                .collect(),
            ..Self::default()
        }
    }
    /// The tabs of the other workspaces from the last launch (native only).
    pub fn with_parked(mut self, parked: Vec<(String, Vec<u64>)>) -> Self {
        self.parked = parked;
        self
    }
    /// The open workspace changes (`from` is the one left, if any): its tabs are parked and the
    /// tabs parked for `to` come back. With nothing parked for `to` and no `from` (the first
    /// report of a launch) the tabs restored so far stay.
    pub fn enter(&mut self, from: Option<&str>, to: &str) {
        if from == Some(to) {
            return;
        }
        let heads = self.heads();
        let back = self.parked_take(to);
        self.parked.retain(|(w, _)| Some(w.as_str()) != from);
        if let Some(from) = from
            && !heads.is_empty()
        {
            self.parked.push((from.to_owned(), heads));
        }
        if let Some(back) = back {
            *self = Self::restore(&back).with_parked(std::mem::take(&mut self.parked));
        } else if from.is_some() {
            *self = Self::default().with_parked(std::mem::take(&mut self.parked));
        }
        let excess = self.parked.len().saturating_sub(PARKED);
        self.parked.drain(..excess);
    }
    fn parked_take(&mut self, workspace: &str) -> Option<Vec<u64>> {
        let at = self.parked.iter().position(|(w, _)| w == workspace)?;
        Some(self.parked.remove(at).1)
    }
    /// The heads of the tabs the Host does not show: the current tab's head follows the facts.
    pub fn stale_heads(&self, active: Option<&SessionKey>) -> Vec<u64> {
        self.list
            .iter()
            .filter(|tab| tab.key.is_none() || tab.key.as_ref() != active)
            .filter_map(|tab| tab.head)
            .collect()
    }
    /// Apply the Host's answer for `stale_heads`: a head follows its conversation's leaf, an
    /// archived or deleted conversation loses its tab, a fork point keeps it. Returns whether
    /// anything changed. Two tabs that now name one leaf become one (keeping a session key).
    pub fn resolve(&mut self, found: &[(u64, Resolved)], active: Option<&SessionKey>) -> bool {
        let before = self.list.clone();
        self.list.retain_mut(|tab| {
            let Some(old) = tab.head else { return true };
            if tab.key.is_some() && tab.key.as_ref() == active {
                return true;
            }
            match found.iter().find(|(head, _)| *head == old) {
                Some((_, Resolved::Gone | Resolved::Leaf { archived: true, .. })) => false,
                Some((_, Resolved::Leaf { head, .. })) => {
                    tab.head = Some(*head);
                    true
                }
                _ => true,
            }
        });
        let mut at = 0;
        while at < self.list.len() {
            let head = self.list[at].head;
            if head.is_some()
                && let Some(dup) = self.list[..at].iter().position(|tab| tab.head == head)
            {
                let tab = self.list.remove(at);
                self.list[dup].key = self.list[dup].key.take().or(tab.key);
            } else {
                at += 1;
            }
        }
        self.list != before
    }
    pub fn index(&self, key: Option<&SessionKey>) -> Option<usize> {
        let key = key?;
        self.list
            .iter()
            .position(|tab| tab.key.as_ref() == Some(key))
    }
    /// The Host reported its current conversation. The tab already showing it follows its head; a
    /// resumed saved head takes over its tab; anything else opens a tab after the shown one
    /// (replacing it when that conversation never got a message). A saved head belongs to one tab
    /// (Lean `Desk.a_head_belongs_to_one_tab`), so the saved list never repeats a conversation.
    pub fn observe(&mut self, key: Option<&SessionKey>, head: Option<u64>) {
        let Some(key) = key else { return };
        let shown = self.shown.replace(key.clone());
        if let Some(tab) = self
            .list
            .iter_mut()
            .find(|tab| tab.key.as_ref() == Some(key))
        {
            if head.is_some() {
                tab.head = head;
                self.list
                    .retain(|tab| tab.key.as_ref() == Some(key) || tab.head != head);
            }
            return;
        }
        if let Some(head) = head
            && let Some(tab) = self.list.iter_mut().find(|tab| tab.head == Some(head))
        {
            tab.key = Some(key.clone());
            return;
        }
        // The blank conversation a launch opens on is not a tab while restored tabs exist (it
        // would be an extra empty tab after them); its first message makes it one.
        if head.is_none() && shown.is_none() && !self.list.is_empty() {
            return;
        }
        let tab = Tab {
            key: Some(key.clone()),
            head,
        };
        match self.index(shown.as_ref()) {
            Some(at) if self.list[at].head.is_none() => self.list[at] = tab,
            Some(at) => self.list.insert(at + 1, tab),
            None => self.list.push(tab),
        }
        while self.list.len() > MAX {
            let Some(drop) = self
                .list
                .iter()
                .position(|tab| tab.key.as_ref() != Some(key))
            else {
                break;
            };
            self.list.remove(drop);
        }
    }
    /// Removes tab `at`; returns the tab to show next (its neighbour on the left, else the right).
    pub fn close(&mut self, at: usize) -> Option<Tab> {
        if at >= self.list.len() {
            return None;
        }
        self.list.remove(at);
        self.confirm = None;
        self.list
            .get(at.saturating_sub(1))
            .or_else(|| self.list.first())
            .cloned()
    }
    /// Drag and drop: the tab at `from` takes the place of the tab at `to`.
    pub fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from == to || from >= self.list.len() || to >= self.list.len() {
            return false;
        }
        let tab = self.list.remove(from);
        self.list.insert(to, tab);
        true
    }
    /// The heads saved for the next launch (tabs without a message are not kept).
    pub fn heads(&self) -> Vec<u64> {
        self.list.iter().filter_map(|tab| tab.head).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(text: &str) -> SessionKey {
        SessionKey::new(text).unwrap()
    }
    #[test]
    fn tabs_follow_the_current_conversation_and_keep_their_order() {
        let mut tabs = Tabs::default();
        tabs.observe(Some(&key("a")), Some(1));
        tabs.observe(Some(&key("a")), Some(4));
        assert_eq!(
            tabs.list,
            vec![Tab {
                key: Some(key("a")),
                head: Some(4)
            }],
            "the current tab follows its head"
        );
        tabs.observe(Some(&key("b")), None);
        tabs.observe(Some(&key("c")), None);
        assert_eq!(
            tabs.list.len(),
            2,
            "a new conversation that never got a message gives its tab to the next"
        );
        tabs.observe(Some(&key("c")), Some(9));
        tabs.observe(Some(&key("a2")), Some(4));
        assert_eq!(
            tabs.list[0].key,
            Some(key("a2")),
            "resuming a saved head reuses its tab"
        );
        assert!(tabs.reorder(1, 0));
        assert_eq!(tabs.heads(), vec![9, 4]);
        assert!(!tabs.reorder(0, 5) && !tabs.reorder(1, 1));
        assert_eq!(tabs.close(0).map(|t| t.head), Some(Some(4)));
        assert_eq!(tabs.heads(), vec![4]);
        assert_eq!(Tabs::restore(&[3, 5]).heads(), vec![3, 5]);
        for n in 0..40 {
            tabs.observe(Some(&key(&format!("k{n}"))), Some(100 + n));
        }
        assert_eq!(tabs.list.len(), MAX);
        assert!(tabs.index(Some(&key("k39"))).is_some());
        // A tab that takes a saved head another tab holds replaces it: one tab per conversation.
        let mut tabs = Tabs::restore(&[3, 5]);
        tabs.observe(Some(&key("x")), Some(3));
        tabs.observe(Some(&key("x")), Some(5));
        assert_eq!(
            tabs.list,
            vec![Tab {
                key: Some(key("x")),
                head: Some(5)
            }]
        );
    }
    #[test]
    fn the_blank_launch_conversation_is_no_tab_until_it_has_a_message() {
        let mut tabs = Tabs::restore(&[3, 5]);
        tabs.observe(Some(&key("blank")), None);
        assert_eq!(tabs.heads(), vec![3, 5]);
        assert_eq!(tabs.list.len(), 2, "no empty tab after the restored ones");
        tabs.observe(Some(&key("blank")), Some(9));
        assert_eq!(tabs.heads(), vec![3, 5, 9]);
        // With nothing restored the blank conversation still gets its tab.
        let mut tabs = Tabs::default();
        tabs.observe(Some(&key("blank")), None);
        assert_eq!(tabs.list.len(), 1);
    }
}
