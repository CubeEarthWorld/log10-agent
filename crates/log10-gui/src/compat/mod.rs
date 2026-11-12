//! The data shapes the old GUI took from the legacy CLI/Core crates, vendored so the view layer is
//! carried over unchanged. They are display models only: nothing here talks to a Host. G2 fills
//! them from `log10_proto` (Snapshot/Delta/AttentionItem) or replaces them screen by screen.
pub(crate) mod approver;
pub(crate) mod labels;
pub(crate) mod phase;
pub(crate) mod transcript;

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

// ---------------------------------------------------------------- limits

/// One display frame (and one page message) may not exceed this.
pub(crate) const RPC_QUEUE_BYTES: usize = 1024 * 1024;
pub(crate) const STATE_RECORD_BYTES: usize = 4 * 1024;
pub(crate) const SESSION_NAME_BYTES: usize = 256;
pub(crate) const QUOTE_CHARS: usize = 120;

// ---------------------------------------------------------------- text helpers

fn is_hidden(c: char) -> bool {
    if c.is_control() {
        return true;
    }
    let u = u32::from(c);
    matches!(u,
        0x00A0 | 0x00AD | 0x034F | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2
        | 0x115F | 0x1160 | 0x1680 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
        | 0x2000..=0x200F | 0x2028..=0x202F | 0x205F..=0x206F | 0x2800
        | 0x3000 | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFFB
        | 0xE000..=0xF8FF | 0xFDD0..=0xFDEF
        | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A
        | 0xE0000..=0xE0FFF | 0xF0000..=0x10FFFF)
        || (u & 0xFFFE) == 0xFFFE
}

/// One display field: every invisible or control character becomes `\u{..}`.
pub(crate) fn sanitize_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_hidden(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` cut to at most `cols` display columns, ending with `…` when something was dropped.
pub(crate) fn fit_cols(text: &str, cols: usize) -> String {
    if UnicodeWidthStr::width(text) <= cols {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for g in text.graphemes(true) {
        let w = UnicodeWidthStr::width(g);
        if used + w + 1 > cols {
            break;
        }
        out.push_str(g);
        used += w;
    }
    if cols > 0 {
        out.push('…');
    }
    out
}

/// A model or provider id the person may type: ASCII, bounded, and no web-search variant.
pub(crate) fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._:-".contains(&b))
        && !id
            .to_ascii_lowercase()
            .split(['/', ':', '-'])
            .any(|s| matches!(s, "online" | "search" | "web" | "browse"))
}

/// Parse JSON, rejecting duplicate object keys at any depth.
pub(crate) fn parse_json_strict(text: &str) -> Result<serde_json::Value, String> {
    use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
    use serde_json::{Map, Value};
    struct Strict;
    impl<'de> DeserializeSeed<'de> for Strict {
        type Value = Value;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Strict {
        type Value = Value;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("JSON value")
        }
        fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
            Ok(Value::Bool(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
            Ok(Value::from(v))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
            Ok(Value::from(v))
        }
        fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
            Ok(Value::from(v))
        }
        fn visit_str<E>(self, v: &str) -> Result<Value, E> {
            Ok(Value::String(v.to_owned()))
        }
        fn visit_string<E>(self, v: String) -> Result<Value, E> {
            Ok(Value::String(v))
        }
        fn visit_unit<E>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_none<E>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
            let mut out = Vec::new();
            while let Some(v) = seq.next_element_seed(Strict)? {
                out.push(v);
            }
            Ok(Value::Array(out))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
            let mut out = Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if out.contains_key(&key) {
                    return Err(serde::de::Error::custom("duplicate key"));
                }
                let value = map.next_value_seed(Strict)?;
                out.insert(key, value);
            }
            Ok(Value::Object(out))
        }
    }
    let mut de = serde_json::Deserializer::from_str(text);
    let value = Strict.deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(value)
}

// ---------------------------------------------------------------- private files

/// Owner-only directories and files for the GUI state. On Windows the per-user
/// `%LOCALAPPDATA%` ACL already keeps them private.
pub(crate) trait PrivateFiles {
    fn protect_directory(&self, path: &std::path::Path) -> std::io::Result<()>;
    fn check_file(&self, path: &std::path::Path) -> std::io::Result<()>;
}
pub(crate) struct SystemPrivateFiles;
impl PrivateFiles for SystemPrivateFiles {
    fn protect_directory(&self, path: &std::path::Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(not(unix))]
        let _ = path;
        Ok(())
    }
    fn check_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if std::fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
                return Err(std::io::Error::other("readable by other users"));
            }
        }
        #[cfg(not(unix))]
        let _ = path;
        Ok(())
    }
}
/// Write a new file next to `path` and rename it over: a crash leaves the old or the new bytes.
pub(crate) fn atomic_write(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing parent directory"))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temporary = parent.join(format!(".log10-{}-{nanos:x}.tmp", std::process::id()));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _removed = std::fs::remove_file(&temporary);
    }
    result
}

// ---------------------------------------------------------------- settings shapes

/// Which registration list a Settings page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SettingsKind {
    Provider,
    Extension,
    Plugin,
}

/// A model reachability check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProbeResult {
    Ok,
    AuthFailed,
    Unreachable,
    ModelNotFound,
    RateLimited,
}

/// One saved command permission: `project` is the workspace root, `None` for every project.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedPermission {
    pub project: Option<String>,
    pub pattern: String,
}

macro_rules! keys {
    ($($var:ident $field:ident;)*) => {
        /// The settings keys the Settings pages name (legacy `log10_core::config::KeyId`).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub(crate) enum KeyId { $($var),* }
        /// Every key, in declaration order.
        pub(crate) const ALL_KEYS: &[KeyId] = &[$(KeyId::$var),*];
        impl KeyId {
            pub(crate) fn name(self) -> &'static str {
                match self { $(KeyId::$var => stringify!($field)),* }
            }
            /// Parse a key name (ASCII case and `-`/`_` folded).
            pub(crate) fn from_name(name: &str) -> Option<KeyId> {
                let n = name.to_ascii_lowercase().replace('-', "_");
                ALL_KEYS.iter().copied().find(|k| k.name() == n)
            }
        }
    };
}
keys! {
    Mode mode;
    ToolScope tool_scope;
    Selector selector;
    EgressRecords egress_records;
    Secrets secrets;
    PrivatePaths private_paths;
    NonPrivateResults non_private_results;
    Approvers approvers;
    InputSources input_sources;
    Ports ports;
    PrivateOkDestinations private_ok_destinations;
    JudgePolicy judge_policy;
    Thresholds thresholds;
    Extensions extensions;
    OrchestratorBuilders orchestrator_builders;
    McpApprovals mcp_approvals;
    ContentPins content_pins;
    AutoExecCommands auto_exec_commands;
    VisibleReadOnly visible_read_only;
    Drop drop;
    NormalExts normal_exts;
    Permission permission;
    SavedPermissions saved_permissions;
    AutoApproveSafe auto_approve_safe;
    SandboxMode sandbox_mode;
}

// ---------------------------------------------------------------- Command window shapes

/// Whether the commander's floor carries private data (the legacy label lattice, display only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub(crate) struct Label {
    #[serde(default)]
    pub private: bool,
}
impl Label {
    pub(crate) const PUBLIC: Label = Label { private: false };
    pub(crate) fn is_private(self) -> bool {
        self.private
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Role {
    User,
    Orchestrator,
    Observation,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub role: Role,
    pub text: String,
    #[serde(default)]
    pub label: Label,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Child {
    pub id: u64,
    pub state: String,
    pub used: u64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SessionView {
    pub id: String,
    #[serde(default)]
    pub label: Label,
    pub status: String,
    pub builder: String,
    pub model: String,
    pub mode: String,
    pub used: u64,
    pub queue: usize,
    pub pending_approvals: usize,
    pub pending_lands: usize,
    pub children: Vec<Child>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}
/// The Command window's model: the sessions, the startable builders and the commander chat.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    #[serde(default)]
    pub sessions: Vec<SessionView>,
    #[serde(default)]
    pub builders: Vec<String>,
    #[serde(default)]
    pub chat: Vec<Record>,
    #[serde(default)]
    pub floor: Label,
    #[serde(default)]
    pub busy: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_json_rejects_duplicates_and_keeps_values() {
        assert!(parse_json_strict(r#"{"a":1,"a":2}"#).is_err());
        assert!(parse_json_strict(r#"{"a":{"b":1,"b":1}}"#).is_err());
        assert_eq!(
            parse_json_strict(r#"{"a":[1,"x",null,true]}"#).unwrap(),
            serde_json::json!({"a":[1,"x",null,true]})
        );
        assert!(parse_json_strict("{} x").is_err());
    }

    #[test]
    fn fit_cols_counts_wide_characters() {
        assert_eq!(fit_cols("abc", 3), "abc");
        assert_eq!(fit_cols("日本語テキスト", 7), "日本語…");
        assert_eq!(sanitize_field("a\u{200b}b"), "a\\u{200b}b");
        assert!(KeyId::from_name("sandbox-mode") == Some(KeyId::SandboxMode));
    }
}
