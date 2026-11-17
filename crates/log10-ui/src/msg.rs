//! The pipe between the shell (log10-gui) and the screen: JSON both ways (ui.md §5). The shell
//! relays Host events unchanged and owns what the page must not: the Host token, the files it may
//! touch, and the gates (an answer or a settings write names a shell-issued nonce).
use log10_proto::{Choice, Command, Event, InstanceKey, RequestId, Scope};
use serde::{Deserialize, Serialize};

/// The largest message either side accepts (a Snapshot of a long session is the largest).
pub const MESSAGE_LIMIT: usize = 16 * 1024 * 1024;
/// The largest saved screen state the shell writes.
pub const STATE_LIMIT: usize = 1024 * 1024;
/// The largest file the shell reads or writes for the page.
pub const FILE_LIMIT: usize = 2 * 1024 * 1024;

/// A file the page reads or edits. Settings pages edit exactly the files the Host reads, so a
/// change made here equals the same change made in an editor (ui.md §5 "設定").
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRef {
    /// Relative to the home folder (`config.json`, `settings.json`, `AGENTS.md`, ...).
    Home(String),
    /// Relative to a workspace (its `AGENTS.md`, `.log10/settings.json`, or any file to view).
    Place { workspace: String, path: String },
}

/// One stored session, as the store lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    /// Seconds since the Unix epoch of the last write.
    pub modified: u64,
}

/// Shell → page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToPage {
    /// A Host event, as the Host sent it.
    Event {
        ev: Event,
    },
    Link {
        link: Link,
    },
    /// The gate's nonce for one card instance; an answer must quote it. Re-issued (new nonce,
    /// new delay) whenever the instance's content changes.
    Card {
        request: RequestId,
        instance: InstanceKey,
        nonce: String,
    },
    /// An answer or a write the gate refused (too early, already used, gone).
    Refused {
        reason: String,
    },
    /// Deltas were dropped because the page fell behind: resubscribe every topic.
    Resync,
    /// The screen state saved last time (layout, drafts, viewers), as the page wrote it.
    State {
        state: Option<String>,
    },
    /// A file's text (`None`: it does not exist), or why it could not be read.
    File {
        file: FileRef,
        text: Option<String>,
        error: Option<String>,
    },
    /// A proposed write waits for its confirmation (`Commit` with this nonce, after 500 ms).
    Proposed {
        file: FileRef,
        nonce: String,
    },
    Written {
        file: FileRef,
    },
    /// The stored sessions, newest first.
    Sessions {
        list: Vec<SessionMeta>,
    },
    /// The folder new sessions start in when the page names none.
    Workspace {
        path: String,
    },
}

/// The connection to the resident Host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "s", rename_all = "snake_case")]
pub enum Link {
    Connecting,
    Up,
    /// Lost or refused; the shell keeps retrying.
    Down {
        reason: String,
    },
}

/// Page → shell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromPage {
    Ready,
    /// A command for the Host. The shell refuses `Hello` and `Answer`, keeps `Start`'s workspace
    /// only if it is an existing folder, and sets its environment and cell itself.
    Command {
        id: u64,
        cmd: Command,
    },
    Answer {
        nonce: String,
        choice: Choice,
        scope: Scope,
    },
    Save {
        state: String,
    },
    /// The page processed one batch of messages.
    Ack,
    Read {
        file: FileRef,
    },
    /// A settings file's new text; the shell answers `Proposed` and writes it on `Commit`.
    Propose {
        file: FileRef,
        text: String,
    },
    Commit {
        nonce: String,
    },
    /// The screen's own data file (`gui.json`: theme, keys, language, layouts) needs no gate.
    WriteGui {
        text: String,
    },
    /// Open an http(s) link in the default browser (the page asked the person first).
    Open {
        url: String,
    },
    ListSessions,
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::{Seq, State, Topic};

    #[test]
    fn messages_round_trip_as_tagged_json() -> Result<(), serde_json::Error> {
        let to = [
            ToPage::Event {
                ev: Event::Snapshot {
                    topic: Topic::Attention,
                    seq: Seq(3),
                    state: State::Attention(vec![]),
                },
            },
            ToPage::Link {
                link: Link::Down { reason: "x".into() },
            },
            ToPage::Card {
                request: RequestId("r".into()),
                instance: InstanceKey("k".into()),
                nonce: "n".into(),
            },
            ToPage::Resync,
            ToPage::State { state: None },
            ToPage::File {
                file: FileRef::Place {
                    workspace: "/w".into(),
                    path: "AGENTS.md".into(),
                },
                text: Some("x".into()),
                error: None,
            },
        ];
        for m in to {
            let back: ToPage = serde_json::from_str(&serde_json::to_string(&m)?)?;
            assert_eq!(back, m);
        }
        let from: FromPage =
            serde_json::from_str(r#"{"t":"answer","nonce":"n","choice":"allow","scope":"once"}"#)?;
        assert_eq!(
            from,
            FromPage::Answer {
                nonce: "n".into(),
                choice: Choice::Allow,
                scope: Scope::Once
            }
        );
        let read: FromPage =
            serde_json::from_str(r#"{"t":"read","file":{"home":"settings.json"}}"#)?;
        assert_eq!(
            read,
            FromPage::Read {
                file: FileRef::Home("settings.json".into())
            }
        );
        Ok(())
    }
}
