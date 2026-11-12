//! Settings catalog: the groups, pages and the Core config keys the GUI shows, as data, so the
//! navigation, the search and the "which keys can the GUI set" report come from one table. A key
//! is either shown (`ENTRIES`: a closed list of values a normal user may change) or hidden
//! (`HIDDEN`: expert, internal or set on another page, with the reason); a key added to Core
//! without a row in one of them fails `every_core_key_is_shown_once_or_hidden_with_a_reason`.
//! Hiding changes no Core semantics: every key stays reachable through the CLI `/config`.
//! Display strings are `Msg` catalog entries.
use super::settings_text as st;
use crate::text::Msg;
use crate::compat::KeyId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Navigation groups: genres of base settings, then the extension groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Group {
    General,
    Ai,
    Safety,
    ExtGeneral,
    Extensions,
}
impl Group {
    pub const BASE: [Group; 3] = [Self::General, Self::Ai, Self::Safety];
    pub fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Ai => "ai",
            Self::Safety => "safety",
            Self::ExtGeneral => "ext-general",
            Self::Extensions => "extensions",
        }
    }
    pub fn title(self) -> Msg {
        match self {
            Self::General => st::SETTINGS_GROUP_GENERAL,
            Self::Ai => st::SETTINGS_GROUP_AI,
            Self::Safety => st::SETTINGS_GROUP_SAFETY,
            Self::ExtGeneral => st::SETTINGS_GROUP_EXT_GENERAL,
            Self::Extensions => st::SETTINGS_GROUP_EXTENSIONS,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(crate) enum Page {
    #[default]
    Models,
    Appearance,
    Licenses,
    Gate,
    Permissions,
    Extensions,
    Plugins,
    ExtensionEntry,
}
/// Every page once: (page, group, element id, title key). The order is the navigation order.
pub(crate) const PAGES: &[(Page, Group, &str, Msg)] = &[
    (
        Page::Appearance,
        Group::General,
        "appearance",
        st::SETTINGS_PAGE_APPEARANCE,
    ),
    (
        Page::Licenses,
        Group::General,
        "licenses",
        st::SETTINGS_PAGE_LICENSES,
    ),
    (Page::Models, Group::Ai, "models", st::SETTINGS_PAGE_MODELS),
    (Page::Gate, Group::Safety, "gate", st::SETTINGS_PAGE_GATE),
    (
        Page::Permissions,
        Group::Safety,
        "permissions",
        st::SETTINGS_PAGE_PERMISSIONS,
    ),
    (
        Page::Extensions,
        Group::ExtGeneral,
        "extensions",
        st::SETTINGS_PAGE_EXTENSIONS,
    ),
    (
        Page::Plugins,
        Group::ExtGeneral,
        "plugins",
        st::SETTINGS_PAGE_PLUGINS,
    ),
    (
        Page::ExtensionEntry,
        Group::Extensions,
        "extension",
        st::SETTINGS_PAGE_EXTENSION,
    ),
];
/// What the Host must supply for a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Data {
    Registry,
    Config,
    Permissions,
    Local,
}
impl Page {
    fn row(self) -> &'static (Page, Group, &'static str, Msg) {
        PAGES
            .iter()
            .find(|row| row.0 == self)
            .expect("every page is listed in PAGES")
    }
    pub fn title(self) -> Msg {
        self.row().3
    }
    pub fn data(self) -> Data {
        match self {
            Self::Models => Data::Registry,
            Self::Gate => Data::Config,
            Self::Permissions => Data::Permissions,
            Self::Appearance
            | Self::Licenses
            | Self::Extensions
            | Self::Plugins
            | Self::ExtensionEntry => Data::Local,
        }
    }
    /// The config keys shown on this page.
    pub fn entries(self) -> impl Iterator<Item = &'static Entry> {
        ENTRIES.iter().filter(move |entry| entry.page == self)
    }
}

#[derive(Debug)]
pub(crate) struct Choice {
    pub label: Msg,
    pub json: &'static str,
}
/// A shown key: a closed list of values (the page sends only the index).
#[derive(Debug)]
pub(crate) struct Entry {
    pub key: KeyId,
    pub page: Page,
    pub title: Msg,
    pub note: Msg,
    pub choices: &'static [Choice],
}
const ON_OFF: &[Choice] = &[
    Choice {
        label: st::SETTINGS_OFF,
        json: "false",
    },
    Choice {
        label: st::SETTINGS_ON,
        json: "true",
    },
];
const MODES: &[Choice] = &[
    Choice {
        label: st::SETTINGS_MODE_READ_ONLY,
        json: "\"read-only\"",
    },
    Choice {
        label: st::SETTINGS_MODE_AUTO,
        json: "\"auto\"",
    },
    Choice {
        label: st::SETTINGS_MODE_FULL_ACCESS,
        json: "\"full-access\"",
    },
];
pub(crate) const ENTRIES: &[Entry] = &[
    Entry {
        key: KeyId::Mode,
        page: Page::Gate,
        title: st::SETTINGS_KEY_MODE,
        note: st::SETTINGS_KEY_MODE_NOTE,
        choices: MODES,
    },
    Entry {
        key: KeyId::SandboxMode,
        page: Page::Gate,
        title: st::SETTINGS_KEY_SANDBOX_MODE,
        note: st::SETTINGS_KEY_SANDBOX_MODE_NOTE,
        choices: ON_OFF,
    },
];
/// Core keys the GUI does not show, each with why. All stay settable with the CLI `/config`.
#[cfg(test)]
const HIDDEN: &[(KeyId, &str)] = &[
    (KeyId::ToolScope, "expert: per-tool scope table"),
    (KeyId::Selector, "expert: builder genres and blacklist"),
    (
        KeyId::EgressRecords,
        "internal: records written by the egress approvals",
    ),
    (
        KeyId::Secrets,
        "internal: secret bindings; secrets are never shown",
    ),
    (KeyId::PrivatePaths, "expert: set of path patterns"),
    (
        KeyId::NonPrivateResults,
        "expert: declared-non-private records",
    ),
    (KeyId::Approvers, "internal: approver key material"),
    (
        KeyId::InputSources,
        "expert: human input source registrations",
    ),
    (KeyId::Ports, "set on the Models page"),
    (
        KeyId::PrivateOkDestinations,
        "expert: role destinations for private data",
    ),
    (KeyId::JudgePolicy, "expert: free-text judge policy"),
    (KeyId::Thresholds, "expert: numeric resource limits"),
    (KeyId::Extensions, "set on the Extensions page"),
    (
        KeyId::OrchestratorBuilders,
        "expert: builders the orchestrator may start",
    ),
    (
        KeyId::McpApprovals,
        "internal: approved MCP servers and tool-list hashes",
    ),
    (
        KeyId::ContentPins,
        "internal: pinned context files and Skills",
    ),
    (
        KeyId::AutoExecCommands,
        "expert: verification commands run without asking",
    ),
    (KeyId::VisibleReadOnly, "expert: read-only path allowlist"),
    (
        KeyId::Drop,
        "expert: loosening Log retention, off by default",
    ),
    (KeyId::NormalExts, "expert: extensions normal for auto-exec"),
    (KeyId::Permission, "expert: permission rule table"),
    (
        KeyId::SavedPermissions,
        "set on the Permissions page: the saved records, one Remove each",
    ),
    (
        KeyId::AutoApproveSafe,
        "set on the Permissions page as the session switch",
    ),
];
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn entry(key: KeyId) -> Option<&'static Entry> {
    ENTRIES.iter().find(|entry| entry.key == key)
}
/// The JSON value of choice `index`: built here, never taken from the page. A hidden key has no choices.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn choice_value(key: KeyId, index: usize) -> Option<Value> {
    serde_json::from_str(entry(key)?.choices.get(index)?.json).ok()
}

/// A short, secret-free summary of one shown key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Flag(bool),
    Text(String),
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeyState {
    pub key: String,
    pub state: State,
}
/// Only the shown keys leave the Host: a hidden key's value is never sent to the page.
pub(crate) fn summarize(config: &Config) -> Vec<KeyState> {
    ENTRIES
        .iter()
        .map(|entry| KeyState {
            key: entry.key.name().into(),
            state: match config.get_json(entry.key) {
                Value::Bool(flag) => State::Flag(flag),
                other => State::Text(other.as_str().unwrap_or_default().to_owned()),
            },
        })
        .collect()
}
/// Which choice of `entry` the summarized state shows, if any.
pub(crate) fn current(entry: &Entry, state: &State) -> Option<usize> {
    entry.choices.iter().position(|choice| {
        match (state, serde_json::from_str::<Value>(choice.json)) {
            (State::Flag(flag), Ok(Value::Bool(value))) => *flag == value,
            (State::Text(text), Ok(Value::String(value))) => *text == value,
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{Lang, t};
    use crate::compat::ALL_KEYS;
    #[test]
    fn every_core_key_is_shown_once_or_hidden_with_a_reason() {
        for key in ALL_KEYS {
            let shown = ENTRIES.iter().filter(|entry| entry.key == *key).count();
            let hidden = HIDDEN.iter().filter(|(hidden, _)| hidden == key).count();
            assert_eq!(
                shown + hidden,
                1,
                "{} must be in exactly one of ENTRIES and HIDDEN",
                key.name()
            );
        }
        assert_eq!(ENTRIES.len() + HIDDEN.len(), ALL_KEYS.len());
        assert!(HIDDEN.iter().all(|(_, reason)| !reason.is_empty()));
    }
    #[test]
    fn pages_and_groups_are_listed_once_and_every_text_exists() {
        for (index, row) in PAGES.iter().enumerate() {
            assert!(
                PAGES[..index]
                    .iter()
                    .all(|prior| prior.0 != row.0 && prior.2 != row.2),
                "{}",
                row.2
            );
        }
        let mut keys: Vec<Msg> = PAGES.iter().map(|row| row.3).collect();
        for group in Group::BASE
            .into_iter()
            .chain([Group::ExtGeneral, Group::Extensions])
        {
            keys.push(group.title());
        }
        for entry in ENTRIES {
            keys.push(entry.title);
            keys.push(entry.note);
            assert!(
                PAGES.iter().any(|row| row.0 == entry.page),
                "{} is on an unlisted page",
                entry.key.name()
            );
            keys.extend(entry.choices.iter().map(|choice| choice.label));
        }
        for key in keys {
            for lang in [Lang::Ja, Lang::En] {
                assert!(!t(lang, key).is_empty());
            }
        }
    }
    #[test]
    fn every_shown_key_has_choices_core_accepts_and_a_page_sends_only_the_index() {
        for entry in ENTRIES {
            assert!(!entry.choices.is_empty(), "{}", entry.key.name());
            for (index, _) in entry.choices.iter().enumerate() {
                let value = choice_value(entry.key, index).expect("choice value");
                Config::default()
                    .set_json(entry.key, &value)
                    .unwrap_or_else(|error| {
                        panic!("{} choice {index}: {error:?}", entry.key.name())
                    });
            }
            assert!(choice_value(entry.key, entry.choices.len()).is_none());
        }
        for (key, _) in HIDDEN {
            assert!(
                choice_value(*key, 0).is_none(),
                "a hidden key must not be settable by index: {}",
                key.name()
            );
        }
    }
    #[test]
    fn summary_has_only_the_shown_keys_and_never_carries_hidden_contents() {
        let mut config = Config::default();
        config.approvers.0.insert("approver-key-material".into());
        config.secrets.0.insert("secret-reference".into());
        config.ports.0.insert(
            "provider:p".into(),
            "{\"auth\":\"provider-secret:ref\"}".into(),
        );
        let summary = summarize(&config);
        assert_eq!(
            summary
                .iter()
                .map(|row| row.key.as_str())
                .collect::<Vec<_>>(),
            ENTRIES
                .iter()
                .map(|entry| entry.key.name())
                .collect::<Vec<_>>()
        );
        let wire = serde_json::to_string(&summary).unwrap();
        assert!(
            !wire.contains("approver-key-material")
                && !wire.contains("secret-reference")
                && !wire.contains("provider-secret"),
            "{wire}"
        );
        assert_eq!(
            summary.iter().find(|row| row.key == "mode").unwrap().state,
            State::Text("auto".into())
        );
        assert_eq!(
            summary
                .iter()
                .find(|row| row.key == "sandbox_mode")
                .unwrap()
                .state,
            State::Flag(false)
        );
        let mode = entry(KeyId::Mode).unwrap();
        assert_eq!(current(mode, &State::Text("auto".into())), Some(1));
        assert_eq!(current(mode, &State::Flag(true)), None);
        let sandbox = entry(KeyId::SandboxMode).unwrap();
        assert_eq!(current(sandbox, &State::Flag(true)), Some(1));
    }
}
