//! `dispatch` only enqueues (at most `limits::ACTION_QUEUE`); the driver's pump pops, reduces,
//! runs the effects when the queue is empty and repeats (at most `limits::PUMP_ROUNDS` rounds),
//! all outside any signal borrow (R2 M2).
use super::action::Action;
use crate::limits::ACTION_QUEUE;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

/// The shared action queue handed to every control.
#[derive(Clone, Default)]
pub(crate) struct Queue(pub Rc<RefCell<VecDeque<Action>>>);
impl Queue {
    /// Enqueue; `false` when the queue is full (the caller reports a fault).
    pub fn dispatch(&self, action: Action) -> bool {
        let mut queue = self.0.borrow_mut();
        if queue.len() >= ACTION_QUEUE {
            return false;
        }
        queue.push_back(action);
        true
    }
    pub fn pop(&self) -> Option<Action> {
        self.0.borrow_mut().pop_front()
    }
    pub fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }
}
