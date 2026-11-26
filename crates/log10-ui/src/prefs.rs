//! The screen's own settings, as data (ui.md §5 "外観と操作", "カスタマイズ"): `home/gui.json`
//! holds the theme, text size, language, motion, key overrides, named layouts and recent fields.
//! Default keys and the translations are data files too (`web/data`), not tables in the code.
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Prefs {
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// `900`, `1000`, `1150` or `1300` (tokens.css `data-text-size`).
    pub text_size: String,
    /// `ja` (the source language), `en`, or a code with a `home/lang/<code>.json`.
    pub lang: String,
    /// `system` or `reduce`.
    pub motion: String,
    /// Action → key overrides of `web/data/keys.json`.
    pub keys: BTreeMap<String, String>,
    /// Named layouts (the layout engine's JSON).
    pub layouts: BTreeMap<String, serde_json::Value>,
    /// Recently used fields (workspaces), newest first.
    pub workspaces: Vec<String>,
    /// The command window's thread with the lead (a session of role `lead`).
    pub lead: Option<String>,
    /// User-registered models (unlimited), shown and filtered in the composer.
    pub models: Vec<SavedModel>,
    /// Last 10 chosen models (newest first), shown with their provider in the model picker.
    pub recent_models: Vec<SavedModel>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            text_size: "1000".into(),
            lang: "ja".into(),
            motion: "system".into(),
            keys: BTreeMap::new(),
            layouts: BTreeMap::new(),
            workspaces: Vec::new(),
            lead: None,
            models: Vec::new(),
            recent_models: Vec::new(),
        }
    }
}

const KEYS: &str = include_str!("../web/data/keys.json");
const EN: &str = include_str!("../web/data/lang/en.json");

/// The default key of every action, parsed once.
pub(crate) fn default_keys() -> &'static BTreeMap<String, String> {
    static KEYS_MAP: std::sync::OnceLock<BTreeMap<String, String>> = std::sync::OnceLock::new();
    KEYS_MAP.get_or_init(|| serde_json::from_str(KEYS).unwrap_or_default())
}

impl Prefs {
    pub fn key(&self, action: &str) -> String {
        self.keys
            .get(action)
            .cloned()
            .or_else(|| default_keys().get(action).cloned())
            .unwrap_or_default()
    }

    /// Remembers a field as the most recent (ten are kept).
    pub fn remember(&mut self, workspace: &str) {
        self.workspaces.retain(|w| w != workspace);
        self.workspaces.insert(0, workspace.to_owned());
        self.workspaces.truncate(10);
    }

    /// Remembers a chosen model + provider as the most recent (ten are kept).
    pub fn remember_model(&mut self, id: &str, provider: Option<&str>) {
        self.recent_models
            .retain(|m| !(m.id == id && m.provider.as_deref() == provider));
        self.recent_models.insert(
            0,
            SavedModel {
                id: id.to_owned(),
                provider: provider.map(str::to_owned),
                enabled: true,
            },
        );
        self.recent_models.truncate(10);
    }
}

/// Whether a key event matches a combination such as `Ctrl+Shift+K` (`Ctrl` also means ⌘).
pub(crate) fn matches(combo: &str, key: &str, ctrl: bool, shift: bool, alt: bool) -> bool {
    let mut want = (false, false, false);
    let mut main = "";
    for part in combo.split('+') {
        match part.trim() {
            "Ctrl" | "Cmd" => want.0 = true,
            "Shift" => want.1 = true,
            "Alt" => want.2 = true,
            // `Ctrl++` splits into an empty last part.
            "" => main = "+",
            k => main = k,
        }
    }
    !main.is_empty() && want == (ctrl, shift, alt) && main.eq_ignore_ascii_case(key)
}

thread_local! {
    static TABLE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// Chooses the language: `ja` is the source text; `en` is built in; any language's table can be
/// given (or overridden) by the person's `home/lang/<code>.json`.
pub(crate) fn set_lang(code: &str, user: Option<&str>) {
    let mut table: HashMap<String, String> = match code {
        "en" => serde_json::from_str(EN).unwrap_or_default(),
        _ => HashMap::new(),
    };
    if let Some(u) = user.and_then(|u| serde_json::from_str::<HashMap<String, String>>(u).ok()) {
        table.extend(u);
    }
    TABLE.with_borrow_mut(|t| *t = table);
}

/// The text in the chosen language (the Japanese source when there is no translation).
pub(crate) fn t(s: &str) -> String {
    TABLE
        .with_borrow(|t| t.get(s).cloned())
        .unwrap_or_else(|| s.to_owned())
}

/// `t`, then each `{}` replaced by the next argument.
pub(crate) fn tf(s: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    let mut rest = t(s);
    for a in args {
        match rest.split_once("{}") {
            Some((head, tail)) => {
                out.push_str(head);
                out.push_str(&a.to_string());
                rest = tail.to_owned();
            }
            None => break,
        }
    }
    out.push_str(&rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_data_and_combinations_match_exactly() {
        let d = default_keys();
        assert_eq!(d.get("search").map(String::as_str), Some("Ctrl+K"));
        assert!(matches("Ctrl+K", "k", true, false, false));
        assert!(!matches("Ctrl+K", "k", true, true, false));
        assert!(matches("Ctrl+.", ".", true, false, false));
        assert!(!matches("", "k", false, false, false));
        let mut p = Prefs::default();
        p.keys.insert("search".into(), "Ctrl+P".into());
        assert_eq!(p.key("search"), "Ctrl+P");
        for w in ["a", "b", "a"] {
            p.remember(w);
        }
        assert_eq!(p.workspaces, ["a", "b"]);
        let back: Prefs = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!((back.theme.as_str(), back.lang.as_str()), ("dark", "ja"));
    }

    #[test]
    fn translations_are_data_and_every_screen_text_has_an_english_one() {
        set_lang("en", Some(r#"{"拒否":"No"}"#));
        assert_eq!(t("拒否"), "No", "the person's file wins");
        assert_eq!(tf("あなた待ち {}", &[&3]), "Waiting for you 3");
        set_lang("ja", None);
        assert_eq!(tf("あなた待ち {}", &[&3]), "あなた待ち 3");
        // Every literal passed to t()/tf() in the screen has an English entry.
        let en: HashMap<String, String> = serde_json::from_str(EN).unwrap();
        let mut missing = Vec::new();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let src = std::fs::read_to_string(&p).unwrap();
                for call in ["t(\"", "tf(\""] {
                    for (at, _) in src.match_indices(call) {
                        // `t(` itself, not the end of another name such as `cut(`.
                        let named = src
                            .get(..at)
                            .and_then(|h| h.chars().last())
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                        let lit = src
                            .get(at + call.len()..)
                            .and_then(|r| r.split('"').next())
                            .unwrap_or("");
                        if !named && !lit.is_empty() && !lit.is_ascii() && !en.contains_key(lit) {
                            missing.push(lit.to_owned());
                        }
                    }
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "no English for: {missing:#?}");
    }
}
