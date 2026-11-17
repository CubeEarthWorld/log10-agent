//! The one mapping between log10's tasks and the A2A v1 types (design §3.9). A child, an outside
//! agent and a command-line agent all report as an A2A `Task`: its state is a `TaskState`, its
//! summary the status `Message`, what it left behind `Artifact`s, its name and check `metadata`.
//! The labels of the context the report came from travel beside it (they are log10's, not
//! A2A's). An outside agent's reply (`SendMessageResponse`) is read here too.

use super::{SUMMARY_MAX, cut};
use a2a::{
    Artifact, Message, Part as APart, PartContent, Role as ARole, SendMessageResponse,
    Task as ATask, TaskState, TaskStatus,
};
use log10_proto::{Labels, Status};
use serde_json::Value;
use std::collections::HashMap;

/// log10's state as A2A's: the same five names.
pub fn state(s: Status) -> TaskState {
    match s {
        Status::Submitted => TaskState::Submitted,
        Status::Working => TaskState::Working,
        Status::Completed => TaskState::Completed,
        Status::Failed => TaskState::Failed,
        Status::Canceled => TaskState::Canceled,
    }
}

/// A2A's state as log10's. An outside agent that asks for input or credentials has not finished
/// (`Working`); a rejection is a failure; an unspecified state is taken as done.
pub fn status(s: &TaskState) -> Status {
    match s {
        TaskState::Submitted => Status::Submitted,
        TaskState::Working | TaskState::InputRequired | TaskState::AuthRequired => Status::Working,
        TaskState::Completed | TaskState::Unspecified => Status::Completed,
        TaskState::Failed | TaskState::Rejected => Status::Failed,
        TaskState::Canceled => Status::Canceled,
    }
}

fn texts(parts: &[APart]) -> String {
    parts
        .iter()
        .filter_map(|p| match &p.content {
            PartContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What an outside agent answered: its text, its context (to continue the conversation) and
/// its state (a bare message is a finished answer).
pub fn reply(r: SendMessageResponse) -> (String, Option<String>, Status) {
    match r {
        SendMessageResponse::Message(m) => (texts(&m.parts), m.context_id, Status::Completed),
        SendMessageResponse::Task(t) => {
            let mut s = t
                .status
                .message
                .map(|m| texts(&m.parts))
                .unwrap_or_default();
            for a in t.artifacts.unwrap_or_default() {
                if !s.is_empty() {
                    s.push('\n');
                }
                s.push_str(&texts(&a.parts));
            }
            (s, Some(t.context_id), status(&t.status.state))
        }
    }
}

/// A task's report: an A2A `Task` and the labels of the context it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub task: ATask,
    pub labels: Labels,
}

/// What a report is made of. `cost_unknown`: an outside agent or command did the work, so its
/// cost is not known (never reported as zero).
pub struct Facts<'a> {
    pub name: &'a str,
    pub session: &'a str,
    pub context: &'a str,
    pub status: Status,
    pub verified: bool,
    pub summary: &'a str,
    pub artifacts: Vec<String>,
    pub cost_unknown: bool,
}

impl Report {
    pub fn new(f: Facts<'_>, labels: Labels) -> Self {
        let mut m = Message::new(ARole::Agent, vec![APart::text(cut(f.summary, SUMMARY_MAX))]);
        // Deterministic ids: the same report reads the same (and caches the same).
        m.message_id = format!("{}-report", f.session);
        m.context_id = Some(f.context.to_owned());
        m.task_id = Some(f.session.to_owned());
        let artifacts: Vec<Artifact> = f
            .artifacts
            .into_iter()
            .enumerate()
            .map(|(i, a)| Artifact {
                artifact_id: format!("{}-{i}", f.session),
                name: None,
                description: None,
                parts: vec![APart::text(a)],
                metadata: None,
                extensions: None,
            })
            .collect();
        let mut meta = HashMap::from([
            ("name".to_owned(), Value::from(f.name)),
            ("verified".to_owned(), Value::from(f.verified)),
        ]);
        if f.cost_unknown {
            meta.insert("cost".into(), Value::from("unknown"));
        }
        let task = ATask {
            id: f.session.to_owned(),
            context_id: f.context.to_owned(),
            status: TaskStatus {
                state: state(f.status),
                message: Some(m),
                timestamp: None,
            },
            artifacts: (!artifacts.is_empty()).then_some(artifacts),
            history: None,
            metadata: Some(meta),
        };
        Self { task, labels }
    }

    pub fn status(&self) -> Status {
        status(&self.task.status.state)
    }

    pub fn summary(&self) -> String {
        self.task
            .status
            .message
            .as_ref()
            .map(|m| texts(&m.parts))
            .unwrap_or_default()
    }

    pub fn session(&self) -> &str {
        &self.task.id
    }

    pub fn verified(&self) -> bool {
        self.meta("verified").and_then(Value::as_bool) == Some(true)
    }

    fn meta(&self, k: &str) -> Option<&Value> {
        self.task.metadata.as_ref()?.get(k)
    }

    pub fn set_verified(&mut self, v: bool) {
        if let Some(m) = &mut self.task.metadata {
            m.insert("verified".into(), Value::from(v));
        }
    }

    pub fn set_summary(&mut self, s: &str) {
        if let Some(m) = &mut self.task.status.message {
            m.parts = vec![APart::text(cut(s, SUMMARY_MAX))];
        }
    }

    pub fn set_artifacts(&mut self, a: Vec<String>) {
        let id = self.task.id.clone();
        let list: Vec<Artifact> = a
            .into_iter()
            .enumerate()
            .map(|(i, a)| Artifact {
                artifact_id: format!("{id}-{i}"),
                name: None,
                description: None,
                parts: vec![APart::text(a)],
                metadata: None,
                extensions: None,
            })
            .collect();
        self.task.artifacts = (!list.is_empty()).then_some(list);
    }

    /// The report as the parent model reads it: the A2A Task's JSON.
    pub fn json(&self) -> String {
        serde_json::to_string(&self.task).unwrap_or_default()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn the_five_states_map_both_ways_and_a_report_is_an_a2a_task() {
        for s in [
            Status::Submitted,
            Status::Working,
            Status::Completed,
            Status::Failed,
            Status::Canceled,
        ] {
            assert_eq!(status(&state(s)), s);
            // The log's word for a state is A2A's.
            assert_eq!(
                serde_json::to_value(s).unwrap(),
                serde_json::to_value(state(s)).unwrap()
            );
        }
        let r = Report::new(
            Facts {
                name: "lint",
                session: "c1",
                context: "c1",
                status: Status::Failed,
                verified: false,
                summary: "stopped",
                artifacts: vec!["worktree /w".into()],
                cost_unknown: true,
            },
            Labels::of(&["external"]),
        );
        let back: ATask = serde_json::from_str(&r.json()).unwrap();
        assert_eq!(back.status.state, TaskState::Failed);
        assert_eq!(
            (r.summary().as_str(), r.status()),
            ("stopped", Status::Failed)
        );
        assert!(r.json().contains("\"cost\":\"unknown\""), "{}", r.json());
        let (text, ctx, st) = reply(SendMessageResponse::Task(back));
        assert_eq!((st, ctx.as_deref()), (Status::Failed, Some("c1")));
        assert!(
            text.contains("stopped") && text.contains("worktree /w"),
            "{text}"
        );
    }
}
