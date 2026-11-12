//! Rust -> page field values (design R2 M3). A field is declared by the rendered element
//! (`data-field`); this module only decides which owner-held values go into the next frame:
//! those whose owner allocation changed since they were last sent, at most one above
//! `FIELD_BIG_BYTES` per frame. A field its owner no longer holds is sent once as `null`.
use crate::app::control::FieldId;
use crate::limits::FIELD_BIG_BYTES;
use std::{
    collections::BTreeMap,
    rc::{Rc, Weak},
};

/// Declared fields at once: 16 drafts, 16 steer fields, folder path and chat, with room to spare.
pub(crate) const MAX_FIELDS: usize = 64;

struct Slot {
    owner: Option<Rc<String>>,
    /// The allocation the page last received; weak, so it cannot be reused while remembered.
    sent: Option<Weak<String>>,
    rejected: Option<u64>,
    /// The newest page edit of this field Rust has taken in: the page's own text is older than the
    /// owner's value unless it typed past it (a send in the same batch clears what was typed).
    applied: Option<u64>,
}
#[derive(Default)]
pub(crate) struct Outbox {
    slots: BTreeMap<String, Slot>,
}
impl Outbox {
    /// Replace the set of owner-held values. Fields missing from `owned` are released.
    pub(crate) fn sync(
        &mut self,
        owned: impl IntoIterator<Item = (FieldId, Rc<String>)>,
    ) -> Result<(), String> {
        for slot in self.slots.values_mut() {
            slot.owner = None;
        }
        for (field, text) in owned {
            let slot = self.slots.entry(field.to_attr()).or_insert(Slot {
                owner: None,
                sent: None,
                rejected: None,
                applied: None,
            });
            slot.owner = Some(text);
        }
        if self.slots.len() > MAX_FIELDS {
            self.slots.clear();
            return Err("display fields exceed limit".into());
        }
        Ok(())
    }
    fn slot(&mut self, field: &FieldId) -> &mut Slot {
        self.slots.entry(field.to_attr()).or_insert(Slot {
            owner: None,
            sent: None,
            rejected: None,
            applied: None,
        })
    }
    pub(crate) fn reject(&mut self, field: &FieldId, edit: u64) {
        self.slot(field).rejected = Some(edit);
    }
    /// The page's edit `edit` of `field` was delivered; the next frame says so with the owner's value.
    pub(crate) fn applied(&mut self, field: &FieldId, edit: u64) {
        self.slot(field).applied = Some(edit);
    }
    fn changed(slot: &Slot) -> bool {
        if slot.rejected.is_some() || slot.applied.is_some() {
            return true;
        }
        match (&slot.owner, &slot.sent) {
            (Some(text), Some(sent)) => !Weak::ptr_eq(sent, &Rc::downgrade(text)),
            (Some(_), None) | (None, Some(_)) => true,
            (None, None) => false,
        }
    }
    /// A value waits for a later frame (a second big field, or a field changed since the last take).
    pub(crate) fn unsent(&self) -> bool {
        self.slots.values().any(Self::changed)
    }
    /// The values the next frame carries; `None` releases the field on the page.
    #[allow(clippy::type_complexity)]
    pub(crate) fn take(&mut self) -> Vec<(String, Option<Rc<String>>, Option<u64>, Option<u64>)> {
        let mut out = Vec::new();
        let mut big = false;
        for (attr, slot) in &mut self.slots {
            if !Self::changed(slot) {
                continue;
            }
            match &slot.owner {
                Some(text) => {
                    if text.len() > FIELD_BIG_BYTES {
                        if big {
                            continue;
                        }
                        big = true;
                    }
                    slot.sent = Some(Rc::downgrade(text));
                    out.push((
                        attr.clone(),
                        Some(text.clone()),
                        slot.rejected.take(),
                        slot.applied.take(),
                    ));
                }
                None => {
                    slot.sent = None;
                    out.push((
                        attr.clone(),
                        None,
                        slot.rejected.take(),
                        slot.applied.take(),
                    ));
                }
            }
        }
        self.slots
            .retain(|_, slot| slot.owner.is_some() || slot.sent.is_some());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::control::SessionKey;
    fn draft(name: &str) -> FieldId {
        FieldId::Draft(SessionKey::new(name).unwrap())
    }
    #[test]
    fn a_delivered_edit_is_echoed_once_with_the_owners_value() {
        let mut out = Outbox::default();
        out.sync([(draft("a"), Rc::new("hello".to_owned()))])
            .unwrap();
        out.take();
        assert!(!out.unsent());
        // the page's edit 5 was delivered and the owner then cleared the text (Enter sent it)
        out.applied(&draft("a"), 5);
        out.sync([(draft("a"), Rc::new(String::new()))]).unwrap();
        let frame = out.take();
        assert_eq!(frame[0].1.as_deref().map(String::as_str), Some(""));
        assert_eq!(frame[0].3, Some(5));
        assert!(out.take().is_empty(), "said once");
    }
    #[test]
    fn rejection_and_accepted_value_share_the_field_slot_and_frame() {
        let mut out = Outbox::default();
        let a = Rc::new("a".repeat(FIELD_BIG_BYTES + 1));
        let b = Rc::new("b".repeat(FIELD_BIG_BYTES + 1));
        out.sync([(draft("a"), a.clone()), (draft("b"), b.clone())])
            .unwrap();
        out.reject(&draft("b"), 7);
        let first = out.take();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, "draft:a");
        assert!(first[0].2.is_none());
        let second = out.take();
        assert_eq!(second[0].0, "draft:b");
        assert_eq!(second[0].2, Some(7));
        assert_eq!(second[0].1.as_deref(), Some(&*b));
        out.reject(&draft("a"), 8);
        out.sync([]).unwrap();
        out.take();
        assert!(!out.unsent() && out.slots.is_empty());
    }
    #[test]
    fn a_value_is_sent_once_per_owner_allocation() {
        let mut out = Outbox::default();
        let text = Rc::new("hello".to_owned());
        out.sync([(draft("a"), text.clone())]).unwrap();
        let sent = out.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "draft:a");
        assert_eq!(sent[0].1.as_deref().map(String::as_str), Some("hello"));
        out.sync([(draft("a"), text.clone())]).unwrap();
        assert!(out.take().is_empty() && !out.unsent());
        out.sync([(draft("a"), Rc::new("hello".to_owned()))])
            .unwrap();
        assert_eq!(
            out.take().len(),
            1,
            "a new allocation is an owner change even with equal text"
        );
    }
    #[test]
    fn a_released_field_is_sent_as_null_once_and_forgotten() {
        let mut out = Outbox::default();
        out.sync([
            (draft("a"), Rc::new("x".into())),
            (FieldId::FolderPath, Rc::new("p".into())),
        ])
        .unwrap();
        assert_eq!(out.take().len(), 2);
        out.sync([(
            FieldId::FolderPath,
            out.slots["folder-path"].owner.clone().unwrap(),
        )])
        .unwrap();
        let sent = out.take();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].0 == "draft:a" && sent[0].1.is_none());
        assert!(out.take().is_empty() && out.slots.len() == 1);
    }
    #[test]
    fn at_most_one_big_field_per_frame_and_the_rest_wait() {
        let mut out = Outbox::default();
        let big = || Rc::new("x".repeat(FIELD_BIG_BYTES + 1));
        out.sync([
            (draft("a"), big()),
            (draft("b"), big()),
            (FieldId::FolderPath, Rc::new("small".into())),
        ])
        .unwrap();
        let first = out.take();
        assert_eq!(first.len(), 2, "one big and the small one");
        assert!(out.unsent());
        let second = out.take();
        assert_eq!(second.len(), 1);
        assert!(!out.unsent());
        let mut names = first
            .iter()
            .chain(&second)
            .map(|(n, ..)| n.as_str())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["draft:a", "draft:b", "folder-path"]);
    }
    #[test]
    fn the_field_count_is_bounded() {
        let mut out = Outbox::default();
        let many = (0..=MAX_FIELDS).map(|n| (draft(&n.to_string()), Rc::new(String::new())));
        assert!(out.sync(many).is_err() && out.slots.is_empty());
    }
}
