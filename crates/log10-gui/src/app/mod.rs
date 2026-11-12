//! The application core: one store, typed actions, a pure reducer and derived view models
//! (design §4, R2 M2). `control`, `state`, `action`, `vm` are frozen contracts (U0); `reduce`,
//! `select`, `keymap`, `dispatch`, `history` are U2's; `snapshots` is U9a's. Nothing here depends
//! on Dioxus or the Host's I/O; the old UI keeps running until U6.5 switches over.
pub(crate) mod action;
pub(crate) mod card;
pub(crate) mod control;
pub(crate) mod dispatch;
pub(crate) mod history;
pub(crate) mod keymap;
#[cfg(test)]
mod redesign_tests;
pub(crate) mod reduce;
pub(crate) mod secret;
pub(crate) mod select;
pub(crate) mod sidebar;
pub(crate) mod state;
pub(crate) mod tabs;
pub(crate) mod vm;
pub(crate) mod work;
