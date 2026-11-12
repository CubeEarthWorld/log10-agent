//! The result of a typed `/command` (palette and the conversation's human-operation rows): one
//! summary line chosen by the result's shape, with the full JSON behind "Details". A shape the
//! table does not know reads "Done"; text that is not JSON (an error) is shown as it is.
use super::palette_text as pt;
use super::settings_catalog::{self as catalog, KeyState, State};
use crate::text::{Lang, t, tf};
use dioxus::prelude::*;
use serde_json::Value;
use std::rc::Rc;

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn count(value: &Value) -> String {
    value.as_array().map_or(0, Vec::len).to_string()
}
/// `["a","b","c","d"]` as `a, b, c, …`; objects contribute their `name` or `kind`.
fn few(value: &Value) -> String {
    let all: Vec<&str> = value
        .as_array()
        .map(|list| {
            list.iter()
                .map(|v| {
                    v.as_str()
                        .or(v["name"].as_str())
                        .or(v["kind"].as_str())
                        .unwrap_or("?")
                })
                .collect()
        })
        .unwrap_or_default();
    let mut shown = all.iter().take(3).copied().collect::<Vec<_>>().join(", ");
    if all.len() > 3 {
        shown.push_str(", …");
    }
    shown
}
fn on(lang: Lang, flag: bool) -> &'static str {
    t(lang, if flag { pt::RESULT_ON } else { pt::RESULT_OFF })
}
/// A plugin row (`/plugin list`, install, enable): `name version`.
fn plugin(row: &Value) -> String {
    [text(&row["name"]), text(&row["version"])]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
/// The Settings line of one shown key: its title and the chosen value's label.
fn setting(lang: Lang, state: &KeyState) -> String {
    let Some(entry) = crate::compat::KeyId::from_name(&state.key).and_then(catalog::entry)
    else {
        return state.key.clone();
    };
    let value = match (catalog::current(entry, &state.state), &state.state) {
        (Some(index), _) => t(lang, entry.choices[index].label).to_owned(),
        (None, State::Flag(flag)) => on(lang, *flag).to_owned(),
        (None, State::Text(value)) => value.clone(),
    };
    format!("{}: {value}", t(lang, entry.title))
}

/// The one summary table, keyed by the field that names each command kind's result.
pub(crate) fn summary(lang: Lang, value: &Value) -> Option<String> {
    if let Some(rows) = value.as_array() {
        // `/mcp list`: `plugin · name · on`; `/skill list`: `plugin · path · on`.
        let all = |key: &str| {
            !rows.is_empty()
                && rows
                    .iter()
                    .all(|row| row["plugin"].is_string() && row[key].is_string())
        };
        let label = if all("path") {
            "path"
        } else if all("name") && rows.iter().all(|row| row["argv"].is_array()) {
            "name"
        } else {
            ""
        };
        if !label.is_empty() {
            return Some(
                rows.iter()
                    .map(|row| {
                        format!(
                            "{} · {} · {}",
                            text(&row["plugin"]),
                            text(&row[label]),
                            on(lang, row["enabled"] == true)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        // `/plugin list`: one compact line per plugin.
        if !rows.iter().all(|row| row["name"].is_string()) {
            return None;
        }
        if rows.is_empty() {
            return Some(t(lang, pt::RESULT_NONE).into());
        }
        return Some(
            rows.iter()
                .map(|row| format!("{} · {}", plugin(row), on(lang, row["enabled"] == true)))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    let o = value.as_object()?;
    let has = |key: &str| o.contains_key(key);
    Some(
        if let Some(installed) = o.get("installed").and_then(Value::as_array) {
            installed
                .iter()
                .map(|row| {
                    let mut unsupported = count(&row["unsupported"]);
                    if row["unsupported"]
                        .as_array()
                        .is_some_and(|list| !list.is_empty())
                    {
                        unsupported.push_str(&format!(" ({})", few(&row["unsupported"])));
                    }
                    let mut line = tf(
                        lang,
                        pt::RESULT_INSTALLED,
                        &[
                            ("name", &plugin(row)),
                            ("skills", &count(&row["skills"])),
                            ("unsupported", &unsupported),
                        ],
                    );
                    if row["enabled"] != true {
                        line.push_str(t(lang, pt::RESULT_ENABLE_HINT));
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if has("plugin") && has("unavailable") {
            let row = &o["plugin"];
            let done = if row["enabled"] == true {
                pt::RESULT_ENABLED
            } else {
                pt::RESULT_DISABLED
            };
            let mut line = tf(lang, done, &[("name", &plugin(row))]);
            if o["unavailable"]
                .as_array()
                .is_some_and(|list| !list.is_empty())
            {
                line.push_str(&tf(
                    lang,
                    pt::RESULT_UNAVAILABLE,
                    &[("n", &count(&o["unavailable"]))],
                ));
            }
            line
        } else if has("removed") {
            tf(lang, pt::RESULT_REMOVED, &[("name", text(&o["removed"]))])
        } else if has("provider") && has("needs_secret") {
            let mut line = tf(lang, pt::RESULT_PROVIDER, &[("name", text(&o["provider"]))]);
            if o["needs_secret"] == true {
                line.push_str(t(lang, pt::RESULT_NEEDS_KEY));
            }
            line
        } else if let Some(providers) = o.get("providers").filter(|v| v.is_array()) {
            tf(lang, pt::RESULT_PROVIDERS, &[("list", &few(providers))])
        } else if let Some(keys) = o.get("keys") {
            // The Settings projection (`/config`, `/mode`, `/model` …): the Settings summary lines.
            let keys: Vec<KeyState> = serde_json::from_value(keys.clone()).ok()?;
            keys.iter()
                .map(|state| setting(lang, state))
                .collect::<Vec<_>>()
                .join("\n")
        } else if has("key") && has("value") {
            let key = text(&o["key"]);
            let name = crate::compat::KeyId::from_name(key)
                .and_then(catalog::entry)
                .map_or(key, |entry| t(lang, entry.title));
            tf(lang, pt::RESULT_CHANGED, &[("name", name)])
        } else if has("written") {
            tf(
                lang,
                pt::RESULT_WRITTEN,
                &[
                    ("path", text(&o["written"])),
                    ("bytes", &o["bytes"].to_string()),
                ],
            )
        } else if has("sandbox_setup") {
            t(lang, pt::RESULT_SANDBOX).into()
        } else if has("approver_registration") {
            t(lang, pt::RESULT_REVOKED).into()
        } else if has("deleted") {
            tf(
                lang,
                pt::RESULT_DELETED,
                &[("head", &o["deleted"].to_string())],
            )
        } else {
            return None;
        },
    )
}

#[component]
pub(crate) fn CommandResult(lang: Lang, text: Rc<String>) -> Element {
    let value = serde_json::from_str::<Value>(&text)
        .ok()
        .filter(|v| v.is_object() || v.is_array());
    let Some(value) = value else {
        return rsx! {pre{class:"selectable","{text}"}};
    };
    let line = summary(lang, &value).unwrap_or_else(|| t(lang, pt::RESULT).into());
    let full = serde_json::to_string_pretty(&value).unwrap_or_default();
    rsx! {p{class:"command-summary selectable","{line}"}
    details{class:"more",summary{class:"row-meta",{t(lang,pt::RESULT_DETAILS)}}pre{class:"selectable","{full}"}}}
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn each_command_kind_reads_as_one_short_summary() {
        let ja = Lang::Ja;
        let row = json!({"name":"example","version":"1.2.3","skills":["a","b"],"unsupported":["hooks","commands","agents","lsp"],"enabled":false,"mcp":[]});
        assert_eq!(
            summary(ja, &json!({"installed":[row],"unsupported":[]})).unwrap(),
            "example 1.2.3 をインストールしました · Skill 2 · 未対応 4 (hooks, commands, agents, …) — 設定 › プラグイン で有効化"
        );
        let mut on_row = row.clone();
        on_row["enabled"] = json!(true);
        assert_eq!(
            summary(ja, &json!({"plugin":on_row,"unavailable":[]})).unwrap(),
            "example 1.2.3 を有効にしました"
        );
        assert_eq!(
            summary(
                ja,
                &json!({"plugin":row,"unavailable":[{"name":"s","reason":"x"}]})
            )
            .unwrap(),
            "example 1.2.3 を無効にしました · 使えない MCP 1"
        );
        assert_eq!(
            summary(ja, &json!([on_row, {"name":"other","enabled":false}])).unwrap(),
            "example 1.2.3 · 有効\nother · 無効"
        );
        assert_eq!(summary(ja, &json!([])).unwrap(), "ありません");
        assert_eq!(
            summary(Lang::En, &json!({"removed":"example"})).unwrap(),
            "Removed example"
        );
        assert_eq!(
            summary(
                ja,
                &json!({"api_version":1,"provider":"example","needs_secret":true})
            )
            .unwrap(),
            "プロバイダー example を追加しました — API キーは 設定 › モデル で入力"
        );
        let mut config = log10_core::config::Config::default();
        config.ports.0.insert(
            "provider:example".into(),
            "{\"auth\":\"provider-secret:synthetic\"}".into(),
        );
        let projected = summary(ja, &crate::link::ops::config(&config)).unwrap();
        assert!(
            !projected.is_empty() && !projected.contains("synthetic"),
            "{projected}"
        );
        assert!(
            summary(ja, &json!({"key":"mode","value":"auto"}))
                .unwrap()
                .ends_with("を変更しました")
        );
        assert_eq!(summary(ja, &json!({"unknown":1})), None);
        let mcp = json!([{"plugin":"p","name":"s","argv":["c"],"env":{},"enabled":true,"unavailable":null}]);
        assert_eq!(summary(Lang::En, &mcp).unwrap(), "p · s · on");
        assert_eq!(
            summary(
                ja,
                &json!([{"plugin":"p","path":"skills/a","enabled":false}])
            )
            .unwrap(),
            "p · skills/a · 無効"
        );
        assert_eq!(
            summary(ja, &json!([{"id":"x"}])),
            None,
            "an array of other rows is not a plugin list"
        );
    }
}
