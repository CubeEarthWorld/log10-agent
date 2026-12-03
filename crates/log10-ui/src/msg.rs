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
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub title: String,
}

/// A built-in connection (log10-genai's list), for the settings page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltinProvider {
    pub name: String,
    pub label: String,
    /// genai's adapter: `openai`, `openai_resp` or `anthropic`.
    pub adapter: String,
    pub base_url: String,
    /// The variable its key is read from when none is stored; empty: it takes none.
    pub env: String,
}

/// One model discovered automatically from a provider's API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
}

/// One extension unit as every screen shows it (extensions.md §3.2): `log10 ext list --json`,
/// the TUI's `/ext` and the GUI's page have these columns.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtRow {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// Built in (only turned off) or installed (removable).
    pub builtin: bool,
    /// Where an installed unit came from (`dir:…`, `github:…`, `zip:…`).
    #[serde(default)]
    pub source: String,
    pub enabled: bool,
    /// The model is shown what it brings.
    pub model: bool,
    /// It works now: enabled, approved, unchanged, and every `needs` working.
    pub active: bool,
    /// The hash of a version waiting for a person's approval.
    #[serde(default)]
    pub pending: Option<String>,
    #[serde(default)]
    pub approved: Option<String>,
    /// The approved version's files changed on disk: it is not read.
    #[serde(default)]
    pub tampered: bool,
    /// A removal could not delete a secret yet: off, and tried again at the next start.
    #[serde(default)]
    pub removing: bool,
    /// The version in use (else the one waiting) is the one the build's index names.
    #[serde(default)]
    pub official: bool,
    /// Not installed: an entry of the official index (`log10 ext add official:<id>`).
    #[serde(default)]
    pub available: bool,
    /// What it brings: tools, skills, roles, mcp, bin, instructions.
    #[serde(default)]
    pub brings: Vec<String>,
    #[serde(default)]
    pub needs: Vec<String>,
    /// Turning it on needs a person (it brings code); turning it off too (it votes).
    #[serde(default)]
    pub code: bool,
    #[serde(default)]
    pub votes: bool,
    /// A part of the screens only (statistics, changes, files).
    #[serde(default)]
    pub front: bool,
    #[serde(default)]
    pub settings: Vec<ExtSetting>,
}

/// One item of a unit's settings page. A `secret` never carries its value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtSetting {
    pub key: String,
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
}

/// One MCP server of the home's `mcp.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRow {
    pub name: String,
    /// `stdio` or `https`.
    pub kind: String,
    /// `None`: it cannot be checked here.
    pub approved: Option<bool>,
}

/// What `log10 ext list --json` prints.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtList {
    pub units: Vec<ExtRow>,
    pub mcp: Vec<McpRow>,
}

/// An extension operation the page asks of the shell (extensions.md §3.2). The shell asks the
/// person through an OS dialog for what raises trust (§2.4), never the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ExtOp {
    List,
    Enable {
        id: String,
        on: bool,
    },
    Model {
        id: String,
        on: bool,
    },
    Set {
        id: String,
        key: String,
        value: serde_json::Value,
    },
    Approve {
        id: String,
        hash: String,
    },
    Remove {
        id: String,
    },
    /// Installs a folder, or a zip, the person picks in an OS dialog.
    AddFolder,
    AddZip,
    /// Installs `github:OWNER/NAME[@REF]` or `official:ID`, after the person's yes.
    Add {
        source: String,
    },
    /// Gets an installed unit again from its source (a version waiting for approval).
    Update {
        id: String,
    },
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
    /// The built-in connections.
    Builtins {
        list: Vec<BuiltinProvider>,
    },
    /// Models discovered for one provider (cached or live from its endpoint).
    ProviderModels {
        provider: String,
        models: Vec<DiscoveredModel>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Result of the native folder picker dialog (`None` if cancelled).
    PickedFolder {
        path: Option<String>,
    },
    /// Subdirectories of `path` for in-app project folder browsing.
    Dirs {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        dirs: Vec<String>,
    },
    /// An artifact to show: its text, and the frame `url` where this shell may run it (`None`:
    /// show the source; `note` says why). `kind` is html, jsx, svg, mermaid, tex, markdown, text
    /// or code.
    Artifact {
        workspace: String,
        path: String,
        kind: String,
        text: Option<String>,
        url: Option<String>,
        note: Option<String>,
        error: Option<String>,
    },
    /// The extension units and MCP servers, after a list or an operation (`error`: why the
    /// operation was refused or not done).
    Ext {
        list: ExtList,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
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
    /// A settings file's new text. The shell writes it, after the person's yes in an OS dialog
    /// when it can raise trust (rules, connections, keys, roles), and answers `Written` or
    /// `Refused`.
    Propose {
        file: FileRef,
        text: String,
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
    /// Fetch model lists from one provider (`Some(name)`) or all enabled/configured providers (`None`).
    FetchModels {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
    /// Open the OS native folder selection dialog.
    PickFolder {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial: Option<String>,
    },
    /// List child directories of `path` (or the default workspace/home when empty).
    ListDirs {
        path: String,
    },
    /// Show an artifact (extensions.md §6.6): a file under `<workspace>/.log10/artifacts/`.
    OpenArtifact {
        workspace: String,
        path: String,
    },
    Ext {
        op: ExtOp,
    },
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
            ToPage::Builtins {
                list: vec![BuiltinProvider {
                    name: "openrouter".into(),
                    label: "OpenRouter".into(),
                    adapter: "openai".into(),
                    base_url: "https://openrouter.ai/api/v1".into(),
                    env: "OPENROUTER_API_KEY".into(),
                }],
            },
            ToPage::State { state: None },
            ToPage::File {
                file: FileRef::Place {
                    workspace: "/w".into(),
                    path: "AGENTS.md".into(),
                },
                text: Some("x".into()),
                error: None,
            },
            ToPage::ProviderModels {
                provider: "openai".into(),
                models: vec![DiscoveredModel {
                    id: "gpt-4o".into(),
                    label: Some("GPT-4o".into()),
                    context_window: Some(128_000),
                    max_output: Some(16_384),
                    vision: true,
                    reasoning: false,
                }],
                error: None,
            },
            ToPage::PickedFolder {
                path: Some("C:/proj".into()),
            },
            ToPage::Dirs {
                path: "C:/proj".into(),
                parent: Some("C:/".into()),
                dirs: vec!["C:/proj/src".into()],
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
        let fetch: FromPage = serde_json::from_str(r#"{"t":"fetch_models","provider":"openai"}"#)?;
        assert_eq!(
            fetch,
            FromPage::FetchModels {
                provider: Some("openai".into())
            }
        );
        let pick: FromPage = serde_json::from_str(r#"{"t":"pick_folder","initial":"C:/proj"}"#)?;
        assert_eq!(
            pick,
            FromPage::PickFolder {
                initial: Some("C:/proj".into())
            }
        );
        let dirs: FromPage = serde_json::from_str(r#"{"t":"list_dirs","path":"C:/proj"}"#)?;
        assert_eq!(
            dirs,
            FromPage::ListDirs {
                path: "C:/proj".into()
            }
        );
        Ok(())
    }
}
