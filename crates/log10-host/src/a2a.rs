//! The Host's side of agent-to-agent coordination: kernel scheduler objects ↔ official A2A v1
//! types (`a2a-lf`), exactly per design §3.13. In-process transport, so these are plain
//! functions; the kernel knows nothing of A2A.
//!
//! | log10                          | A2A                                                        |
//! | run                            | contextId                                                  |
//! | child session                  | Task, id = session id                                      |
//! | typed report                   | Artifact "report": data {status, verified, summary} + URIs |
//! | pending running approval       | SUBMITTED WORKING AUTH_REQUIRED                            |
//! | done failed cancelled          | COMPLETED FAILED CANCELED                                  |
//! | wake of the leader             | TaskStatusUpdateEvent                                      |

pub use a2a::{Artifact, TaskState, TaskStatusUpdateEvent};
use a2a::{Message, Part, PartContent, Role, TaskStatus, new_artifact_id};
use log10_kernel::brief::{SUMMARY_MAX, cut};
use log10_kernel::sched::Tier;
use log10_proto::{RunId, SessionId, Status};
use serde_json::json;

/// A task's life as A2A sees it. The Host derives it from the scheduler's state of the task, how
/// it ended, and whether it waits for an approval; nothing stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Pending,
    Running,
    /// The agent waits for an approval.
    Approval,
    Done,
    Failed,
    Cancelled,
}

impl Life {
    /// The kernel state: waiting for an approval is Running.
    pub fn status(self) -> Status {
        match self {
            Self::Pending => Status::Pending,
            Self::Running | Self::Approval => Status::Running,
            Self::Done => Status::Done,
            Self::Failed => Status::Failed,
            Self::Cancelled => Status::Cancelled,
        }
    }

    pub fn state(self) -> TaskState {
        match self {
            Self::Pending => TaskState::Submitted,
            Self::Running => TaskState::Working,
            Self::Approval => TaskState::AuthRequired,
            Self::Done => TaskState::Completed,
            Self::Failed => TaskState::Failed,
            Self::Cancelled => TaskState::Canceled,
        }
    }
}

pub fn parse_tier(s: &str) -> Option<Tier> {
    match s {
        "lead" => Some(Tier::Lead),
        "work" => Some(Tier::Work),
        "scout" => Some(Tier::Scout),
        _ => None,
    }
}

/// One task of a plan, as the leader wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    pub prompt: String,
    pub after: Vec<String>,
    pub write: bool,
    pub tier: Tier,
    pub builder: String,
}

/// What a child hands back (§3.9): never its raw output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub status: Status,
    /// The Builder's stop-check ran and passed.
    pub verified: bool,
    /// At most `SUMMARY_MAX` bytes.
    pub summary: String,
}

impl Report {
    pub fn new(status: Status, verified: bool, summary: &str) -> Self {
        Self {
            status,
            verified,
            summary: cut(summary, SUMMARY_MAX).to_owned(),
        }
    }
}

/// The artifact named `report`: a data part and a file part (a URI) per product.
pub fn artifact(r: &Report, files: &[(&str, &str)]) -> Artifact {
    let mut parts = vec![Part::data(
        json!({"status": r.status, "verified": r.verified, "summary": r.summary}),
    )];
    for (uri, name) in files {
        parts.push(Part::url(*uri).with_filename(*name));
    }
    Artifact {
        artifact_id: new_artifact_id(),
        name: Some("report".into()),
        description: None,
        parts,
        metadata: None,
        extensions: None,
    }
}

/// The report inside an artifact made by `artifact`.
pub fn report(a: &Artifact) -> Option<Report> {
    if a.name.as_deref() != Some("report") {
        return None;
    }
    let PartContent::Data(d) = &a.parts.first()?.content else {
        return None;
    };
    Some(Report {
        status: serde_json::from_value(d.get("status")?.clone()).ok()?,
        verified: d.get("verified")?.as_bool()?,
        summary: d.get("summary")?.as_str()?.to_owned(),
    })
}

/// How the Host wakes the leader: the task's new state, with a note.
pub fn update(session: &SessionId, run: &RunId, life: Life, note: &str) -> TaskStatusUpdateEvent {
    TaskStatusUpdateEvent {
        task_id: session.0.clone(),
        context_id: run.0.clone(),
        status: TaskStatus {
            state: life.state(),
            message: Some(Message::new(Role::Agent, vec![Part::text(note)])),
            timestamp: None,
        },
        metadata: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_life_has_a_kernel_state_and_an_a2a_state() {
        use Life::*;
        let all = [Pending, Running, Approval, Done, Failed, Cancelled];
        let want = [
            (Status::Pending, TaskState::Submitted),
            (Status::Running, TaskState::Working),
            (Status::Running, TaskState::AuthRequired),
            (Status::Done, TaskState::Completed),
            (Status::Failed, TaskState::Failed),
            (Status::Cancelled, TaskState::Canceled),
        ];
        for (l, w) in all.into_iter().zip(want) {
            assert_eq!((l.status(), l.state()), w);
        }
        assert!(Done.state().is_terminal() && !Approval.state().is_terminal());
    }

    #[test]
    fn report_is_an_artifact_with_a_data_part_and_uris() {
        let long = "é".repeat(2000);
        let r = Report::new(Status::Done, true, &long);
        assert!(r.summary.len() <= SUMMARY_MAX);
        let a = artifact(&r, &[("file:///w/answer.txt", "answer.txt")]);
        assert_eq!(a.name.as_deref(), Some("report"));
        assert_eq!(a.parts.len(), 2);
        assert_eq!(report(&a), Some(r));
        let ev = update(
            &SessionId("s".into()),
            &RunId("r".into()),
            Life::Failed,
            "x",
        );
        assert_eq!(ev.status.state, TaskState::Failed);
    }
}
