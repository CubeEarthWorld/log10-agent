//! A session's state is its log (design §3.7): everything here is a fold over the entries.

use log10_proto::{Admin, Approver, Course, Entry, Labels, Mode, RoleName};
use std::collections::BTreeSet;

/// The last `Admin::Config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub mode: Mode,
    pub approver: Approver,
    pub role: RoleName,
    pub model: String,
    pub workspace: String,
    pub digest: String,
    pub course: Course,
    pub effort: Option<String>,
    pub provider: Option<String>,
    /// The blobs of the tools array and of the role data the session fixed at its start.
    pub tools: Option<String>,
    pub role_data: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    pub config: Option<Config>,
    pub labels: Labels,
    /// Deferred tools loaded since the last Fold.
    pub loaded: BTreeSet<String>,
}

pub fn config(entries: &[Entry]) -> Option<Config> {
    entries.iter().rev().find_map(|e| match e.admin() {
        Some(Admin::Config {
            mode,
            approver,
            role,
            model,
            workspace,
            digest,
            course,
            effort,
            provider,
            tools,
            role_data,
        }) => Some(Config {
            mode: *mode,
            approver: *approver,
            role: role.clone(),
            model: model.clone(),
            workspace: workspace.clone(),
            digest: digest.clone(),
            course: *course,
            effort: effort.clone(),
            provider: provider.clone(),
            tools: tools.clone(),
            role_data: role_data.clone(),
        }),
        _ => None,
    })
}

/// The goal of the last `Admin::Goal`; `None` when never set or cleared.
pub fn goal(entries: &[Entry]) -> Option<String> {
    entries.iter().rev().find_map(|e| match e.admin() {
        Some(Admin::Goal { text }) => Some(text.clone()),
        _ => None,
    })?
}

pub fn fold(entries: &[Entry]) -> View {
    View {
        config: config(entries),
        labels: log10_kernel::labels::labels(entries),
        loaded: crate::catalog::loaded(entries),
    }
}
