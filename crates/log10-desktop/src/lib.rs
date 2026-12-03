//! `desktop` (design §3.12, workplan X3): one tool,
//! `desktop {do: apps|see|click|type|key|scroll|shot, app, ...}`, and the helper process port
//! (`log10 --role desktop`, outside the cell).
//!
//! Two-tier policy:
//! - Read-only (`apps`, `see`, `shot`): `Target("ui:<app>")`, `Class::Read`.
//! - Control (`click`, `type`, `key`, `scroll`): `Target("host:desktop/<app>")`, `Class::Commit`.
//!
//! Browsers, terminals and password managers are forced read-only; OS-wide shortcuts and
//! log10's own window are refused. Every observation carries both `private` and `external`.

#![allow(
    unsafe_code,
    reason = "Win32 desktop control helper uses Win32 APIs in windows.rs"
)]

#[cfg(windows)]
pub mod windows;

use futures_util::future::LocalBoxFuture;
use log10_host::tool::{Cx, Extension, Output, Tool};
use log10_kernel::grant::Grant;
use log10_proto::{
    Callers, Class, EXTERNAL, Exposure, Json, Labels, PRIVATE, Target, ToolSpec, Touch,
};
use serde_json::{Value, json};
use std::rc::Rc;

pub const TOOL: &str = "desktop";

const DOES: [&str; 7] = ["apps", "see", "click", "type", "key", "scroll", "shot"];

/// Executables forced read-only (design §3.12: use `browser` or `bash` instead; never type
/// into password managers, terminals, browsers or log10 itself).
const READ_ONLY_EXES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "windowsterminal.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "mintty.exe",
    "1password.exe",
    "bitwarden.exe",
    "keepass.exe",
    "keepassxc.exe",
    "log10.exe",
    "log10-gui.exe",
    "consent.exe",
    "taskmgr.exe",
];

pub fn is_read_only_app(exe_or_name: &str) -> bool {
    let base = exe_or_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(exe_or_name)
        .to_ascii_lowercase();
    READ_ONLY_EXES.iter().any(|r| *r == base)
}

pub fn is_blocked_key(combo: &str) -> bool {
    let mut parts: Vec<String> = combo
        .split('+')
        .map(|p| match p.trim().to_ascii_lowercase().as_str() {
            "control" => "ctrl".to_owned(),
            "escape" => "esc".to_owned(),
            "delete" => "del".to_owned(),
            other => other.to_owned(),
        })
        .filter(|p| !p.is_empty())
        .collect();
    if parts
        .iter()
        .any(|p| matches!(p.as_str(), "win" | "meta" | "super" | "lwin" | "rwin"))
    {
        return true;
    }
    parts.sort_unstable();
    parts.dedup();
    let has = |k: &str| parts.iter().any(|p| p == k);
    (has("alt") && (has("tab") || has("f4")))
        || (has("ctrl") && has("alt") && has("del"))
        || (has("ctrl") && has("shift") && has("esc"))
}

pub fn is_control(op: &str) -> bool {
    matches!(op, "click" | "type" | "key" | "scroll")
}

/// Validates a `desktop` call against the static §3.12 policy before talking to the helper.
pub fn check_policy(args: &Value) -> Result<(), String> {
    let op = args
        .get("do")
        .and_then(Value::as_str)
        .ok_or("missing `do`")?;
    if !DOES.contains(&op) {
        return Err(format!("unknown `do`: `{op}`"));
    }
    if is_control(op) {
        let app = args
            .get("app")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or("control actions require `app` (executable name or path)")?;
        if is_read_only_app(app) {
            return Err(format!(
                "`{app}` is read-only under desktop control (use `browser` or `bash`, never terminals/browsers/password managers/log10)"
            ));
        }
        if op == "key" {
            let k = args
                .get("key")
                .and_then(Value::as_str)
                .ok_or("`key` action requires `key`")?;
            if is_blocked_key(k) {
                return Err(format!("OS-wide shortcut `{k}` is forbidden"));
            }
        }
    }
    Ok(())
}

/// Helper process runner (injected so tests can run without spawning Win32).
pub trait Helper {
    fn call<'a>(&'a self, args: &'a Value) -> LocalBoxFuture<'a, Result<Value, String>>;
}

pub struct Desktop {
    tool: Rc<DesktopTool>,
}

impl Desktop {
    pub fn new(helper: Rc<dyn Helper>) -> Self {
        Self {
            tool: Rc::new(DesktopTool {
                helper,
                spec: ToolSpec {
                    name: TOOL.into(),
                    summary: "Desktop control outside the cell (apps, see, click, type, key, scroll, shot).".into(),
                    schema: Json(
                        json!({
                            "type": "object",
                            "properties": {
                                "do": { "type": "string", "enum": DOES },
                                "app": { "type": "string" },
                                "x": { "type": "integer" },
                                "y": { "type": "integer" },
                                "text": { "type": "string" },
                                "key": { "type": "string" },
                                "dy": { "type": "integer" }
                            },
                            "required": ["do"]
                        })
                        .to_string(),
                    ),
                    callers: Callers::Both,
                    paths: Vec::new(),
                    retryable: false,
                },
            }),
        }
    }
}

pub fn extension(helper: Rc<dyn Helper>) -> Rc<dyn Extension> {
    Rc::new(Desktop::new(helper))
}

impl Extension for Desktop {
    fn id(&self) -> &'static str {
        "desktop"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        vec![Rc::clone(&self.tool) as Rc<dyn Tool>]
    }

    fn units(&self) -> Vec<log10_host::ext::Manifest> {
        vec![manifest()]
    }
}

/// The unit's manifest (extensions.md §4.1, §6.5).
fn manifest() -> log10_host::ext::Manifest {
    log10_host::ext::Manifest::parse(include_str!("../../../extensions/desktop/extension.toml"))
        .unwrap_or_else(|_| log10_host::ext::Manifest::builtin(TOOL))
}

struct DesktopTool {
    helper: Rc<dyn Helper>,
    spec: ToolSpec,
}

impl Tool for DesktopTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, args: &Value) -> Vec<Touch> {
        if check_policy(args).is_err() {
            return Vec::new();
        }
        let op = args.get("do").and_then(Value::as_str).unwrap_or("apps");
        let app = args
            .get("app")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("desktop");
        if is_control(op) {
            return vec![Touch {
                target: Target(format!("host:desktop/{app}")),
                class: Class::Commit,
            }];
        }
        vec![Touch {
            target: Target(format!("ui:{app}")),
            class: Class::Read,
        }]
    }

    fn run<'a>(
        &'a self,
        args: Value,
        _grants: Vec<Grant>,
        _cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            if let Err(e) = check_policy(&args) {
                return Output {
                    labels: Labels::of(&[PRIVATE, EXTERNAL]),
                    ..Output::error(e)
                };
            }
            match self.helper.call(&args).await {
                Ok(res) => {
                    let text = res
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| res.to_string());
                    Output {
                        labels: Labels::of(&[PRIVATE, EXTERNAL]),
                        ..Output::ok(text)
                    }
                }
                Err(e) => Output {
                    labels: Labels::of(&[PRIVATE, EXTERNAL]),
                    ..Output::error(e)
                },
            }
        })
    }

    fn exposure(&self) -> Exposure {
        Exposure::Deferred
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeHelper;
    impl Helper for FakeHelper {
        fn call<'a>(&'a self, args: &'a Value) -> LocalBoxFuture<'a, Result<Value, String>> {
            Box::pin(async move { Ok(json!({ "text": format!("ok: {}", args["do"]) })) })
        }
    }

    #[test]
    fn the_unit_brings_its_manifest() {
        let m = manifest();
        assert_eq!(m.id, TOOL);
        assert_ne!(m.name, TOOL, "the manifest was read, not the bare id");
        assert!(m.settings.is_empty());
    }

    #[test]
    fn browsers_terminals_and_password_managers_are_read_only() {
        for app in ["chrome.exe", "powershell.exe", "1password.exe", "log10.exe"] {
            assert!(is_read_only_app(app));
            let err =
                check_policy(&json!({"do": "click", "app": app, "x": 10, "y": 10})).unwrap_err();
            assert!(err.contains("read-only"), "{err}");
            assert!(check_policy(&json!({"do": "see", "app": app})).is_ok());
        }
    }

    #[test]
    fn os_wide_shortcuts_are_blocked() {
        for k in [
            "Alt+Tab",
            "Tab+Alt",
            "Alt+F4",
            "F4+Alt",
            "Ctrl+Alt+Del",
            "Delete+Alt+Control",
            "Escape+Shift+Control",
            "Win+R",
            "Ctrl+Win+R",
            "Super+L",
            "lwin",
            "rwin",
        ] {
            let err =
                check_policy(&json!({"do": "key", "app": "notepad.exe", "key": k})).unwrap_err();
            assert!(err.contains("forbidden"), "{k}: {err}");
        }
        assert!(check_policy(&json!({"do": "key", "app": "notepad.exe", "key": "Ctrl+S"})).is_ok());
    }

    #[test]
    fn declarations_and_labels_match_design() {
        let d = Desktop::new(Rc::new(FakeHelper));
        let t = &d.tools()[0];
        let read_t = t.touches(&json!({"do": "see", "app": "notepad.exe"}));
        assert_eq!(
            read_t,
            vec![Touch {
                target: Target("ui:notepad.exe".into()),
                class: Class::Read
            }]
        );
        let ctrl_t = t.touches(&json!({"do": "click", "app": "notepad.exe", "x": 1, "y": 2}));
        assert_eq!(
            ctrl_t,
            vec![Touch {
                target: Target("host:desktop/notepad.exe".into()),
                class: Class::Commit
            }]
        );
    }
}
