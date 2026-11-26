//! Command tools (design §3.6): `tools/*.toml` in the home or in an extension bundle puts one
//! file, one tool.
//!
//! ```toml
//! name = "deploy"
//! description = "Deploy to an environment"
//! command = "make deploy ENV={env}"      # {arg} is the argument, shell-quoted
//! [args]                                 # the JSON Schema of the arguments
//! type = "object"
//! [args.properties.env]
//! type = "string"
//! ```
//!
//! The command runs in the cell. Nothing about it is trusted: by default it declares a `Commit`
//! on `svc:<name>` (so it is asked every time, outside read-only) and is not retryable (a
//! resume never runs it again). `pin = "read"` declares a `Read` and makes it retryable, but is
//! honoured only in the user's own `tools/`, never in a bundle's.

use crate::declared::{DESCRIPTION_MAX, bounded, dirs, name_ok};
use futures_util::future::LocalBoxFuture;
use log10_host::tool::{Cx, Extension, Home, Output, Tool};
use log10_kernel::grant::Grant;
use log10_proto::{Callers, Class, Exposure, Json, Target, ToolSpec, Touch};
use serde::Deserialize;
use serde_json::{Value, json};
use std::rc::Rc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Def {
    name: String,
    description: String,
    command: String,
    #[serde(default)]
    args: Option<toml::Value>,
    #[serde(default)]
    pin: Option<String>,
}

struct Command {
    spec: ToolSpec,
    command: String,
    pinned: bool,
    cmd_shell: bool,
}

pub struct Commands {
    list: Vec<Rc<Command>>,
}

fn ident(n: &str) -> bool {
    !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The `{name}` placeholders of a command (a `${name}` is the shell's, not ours).
fn placeholders(cmd: &str) -> Vec<&str> {
    let mut v = Vec::new();
    let mut rest = cmd;
    while let Some(i) = rest.find('{') {
        let dollar = rest.get(..i).is_some_and(|b| b.ends_with('$'));
        let tail = rest.get(i + 1..).unwrap_or_default();
        match tail.split_once('}') {
            Some((n, after)) if ident(n) => {
                if !dollar {
                    v.push(n);
                }
                rest = after;
            }
            _ => rest = tail,
        }
    }
    v
}

fn parse(text: &str, what: &str, trusted: bool) -> Result<Command, String> {
    let d: Def =
        toml::from_str(text).map_err(|e| format!("{what}: invalid tool ({})", e.message()))?;
    if !name_ok(&d.name) {
        return Err(format!("{what}: bad tool name"));
    }
    let schema = match d.args {
        None => json!({"type": "object", "properties": {}}),
        Some(v) => serde_json::to_value(v).map_err(|_| format!("{what}: bad args"))?,
    };
    let known = schema.get("properties").and_then(Value::as_object);
    for p in placeholders(&d.command) {
        if !known.is_some_and(|k| k.contains_key(p)) {
            return Err(format!("{what}: {{{p}}} is not a declared argument"));
        }
    }
    let pinned = trusted && d.pin.as_deref() == Some("read");
    Ok(Command {
        spec: ToolSpec {
            name: d.name,
            summary: bounded(&d.description, DESCRIPTION_MAX),
            schema: Json(schema.to_string()),
            callers: Callers::Both,
            retryable: pinned,
            paths: Vec::new(),
        },
        command: d.command,
        pinned,
        cmd_shell: false,
    })
}

/// The tools found in `home` now. A broken file is an error that names it: a tool that silently
/// did not load is worse than a Host that says so.
pub fn extension(home: &dyn Home) -> Result<Rc<dyn Extension>, String> {
    extension_for_cell(home, false)
}

/// Like [`extension`], refusing command execution when the cell shell is `cmd.exe` (since `{arg}`
/// uses POSIX single-quoting).
pub fn extension_for_cell(home: &dyn Home, cmd_shell: bool) -> Result<Rc<dyn Extension>, String> {
    let mut list: Vec<Rc<Command>> = Vec::new();
    for (dir, trusted) in dirs(home, "tools") {
        for file in home.list(&dir) {
            if !file.ends_with(".toml") {
                continue;
            }
            let path = format!("{dir}/{file}");
            let Some(text) = home.read(&path) else {
                continue;
            };
            let mut c = parse(&text, &path, trusted)?;
            c.cmd_shell = cmd_shell;
            if list.iter().any(|x| x.spec.name == c.spec.name) {
                return Err(format!(
                    "{path}: another file already declares `{}`",
                    c.spec.name
                ));
            }
            list.push(Rc::new(c));
        }
    }
    Ok(Rc::new(Commands { list }))
}

/// `value` as one shell word.
fn quote(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The command with every `{name}` replaced by its quoted argument.
fn fill(cmd: &str, args: &Value) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = cmd;
    while let Some(i) = rest.find('{') {
        let before = rest.get(..i).unwrap_or_default();
        let tail = rest.get(i + 1..).unwrap_or_default();
        out.push_str(before);
        match tail.split_once('}') {
            Some((n, after)) if ident(n) && !before.ends_with('$') => {
                let v = args
                    .get(n)
                    .ok_or_else(|| format!("missing argument `{n}`"))?;
                out.push_str(&quote(v));
                rest = after;
            }
            _ => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}

impl Extension for Commands {
    fn id(&self) -> &str {
        "commands"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        self.list
            .iter()
            .map(|c| Rc::clone(c) as Rc<dyn Tool>)
            .collect()
    }
}

impl Tool for Command {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        vec![Touch {
            target: Target(format!("svc:{}", self.spec.name)),
            class: if self.pinned {
                Class::Read
            } else {
                Class::Commit
            },
        }]
    }

    fn run<'a>(&'a self, args: Value, _: Vec<Grant>, cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            if self.cmd_shell {
                return Output::error(
                    "custom commands require a POSIX shell (copy tools\\brush.exe next to log10)",
                );
            }
            let cmd = match fill(&self.command, &args) {
                Ok(c) => c,
                Err(e) => return Output::error(format!("error: {e}")),
            };
            Output::from_cell(
                cx.cell
                    .run("bash", json!({ "command": cmd }), cx.cancel)
                    .await,
            )
        })
    }

    fn exposure(&self) -> Exposure {
        Exposure::Deferred
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeCell, FakeHome};
    use log10_proto::SessionId;

    const DEPLOY: &str = "name = \"deploy\"\ndescription = \"Deploy to an environment\"\ncommand = \"make deploy ENV={env} HOME=${HOME}\"\n[args]\ntype = \"object\"\n[args.properties.env]\ntype = \"string\"\n";

    fn tools(files: &[(&str, &str)]) -> Vec<Rc<dyn Tool>> {
        extension(&FakeHome::new(files)).unwrap().tools()
    }

    #[test]
    fn one_file_one_tool_untrusted_by_default() {
        let t = tools(&[("tools/deploy.toml", DEPLOY)]);
        assert_eq!(t.len(), 1);
        let s = t[0].spec();
        assert_eq!(
            (s.name.as_str(), s.summary.as_str()),
            ("deploy", "Deploy to an environment")
        );
        assert!(!s.retryable, "a resume never runs it again");
        assert_eq!(t[0].exposure(), Exposure::Deferred);
        let touch = t[0].touches(&json!({"env": "x"}));
        assert_eq!(
            touch,
            [Touch {
                target: Target("svc:deploy".into()),
                class: Class::Commit
            }]
        );
    }

    #[test]
    fn a_multi_line_description_is_kept_whole_up_to_its_bound() {
        let multi = DEPLOY.replace(
            "\"Deploy to an environment\"",
            "\"\"\"\nDeploy to an environment.\nAsks before production.\n\"\"\"",
        );
        let t = tools(&[("tools/deploy.toml", &multi)]);
        assert_eq!(
            t[0].spec().summary,
            "Deploy to an environment.\nAsks before production."
        );
        let long = DEPLOY.replace("Deploy to an environment", &"d".repeat(3000));
        let t = tools(&[("tools/deploy.toml", &long)]);
        assert_eq!(t[0].spec().summary.len(), DESCRIPTION_MAX);
    }

    #[test]
    fn only_the_users_own_file_can_pin_a_tool_to_read() {
        let pinned = DEPLOY.replace("[args]", "pin = \"read\"\n[args]");
        let own = tools(&[("tools/deploy.toml", &pinned)]);
        assert!(own[0].spec().retryable);
        assert_eq!(own[0].touches(&Value::Null)[0].class, Class::Read);
        let bundled = tools(&[("bundles/b/tools/deploy.toml", &pinned)]);
        assert!(!bundled[0].spec().retryable);
        assert_eq!(bundled[0].touches(&Value::Null)[0].class, Class::Commit);
        let plugged = tools(&[("plugins/p/tools/deploy.toml", &pinned)]);
        assert!(!plugged[0].spec().retryable);
        assert_eq!(plugged[0].touches(&Value::Null)[0].class, Class::Commit);
    }

    #[test]
    fn a_broken_file_names_itself_and_a_stray_placeholder_is_refused() {
        let e = |files: &[(&str, &str)]| extension(&FakeHome::new(files)).err().unwrap();
        assert!(e(&[("tools/a.toml", "name = [")]).contains("tools/a.toml"));
        let stray = DEPLOY.replace("{env}", "{nope}");
        assert!(e(&[("tools/a.toml", &stray)]).contains("{nope}"));
        assert!(
            e(&[("tools/a.toml", DEPLOY), ("tools/b.toml", DEPLOY)]).contains("already declares")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn it_runs_in_the_cell_with_the_argument_quoted() {
        let t = tools(&[("tools/deploy.toml", DEPLOY)]);
        let (id, cell) = (SessionId("s".into()), FakeCell::default());
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let o = t[0]
            .run(
                json!({"env": "p'; rm -rf /; echo '"}),
                vec![],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel,
                },
            )
            .await;
        assert_eq!(o.model, "ran");
        assert_eq!(
            *cell.commands.borrow(),
            ["make deploy ENV='p'\\''; rm -rf /; echo '\\''' HOME=${HOME}"]
        );
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let o = t[0]
            .run(
                json!({}),
                vec![],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel,
                },
            )
            .await;
        assert!(
            o.model.starts_with("error: missing argument"),
            "{}",
            o.model
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cmd_shell_refuses_posix_quoted_command() {
        let home = FakeHome::new(&[("tools/deploy.toml", DEPLOY)]);
        let ext = extension_for_cell(&home, true).unwrap();
        let t = ext.tools();
        let cell = FakeCell::default();
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let id = SessionId("s".into());
        let o = t[0]
            .run(
                json!({"env": "x & calc"}),
                vec![],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel,
                },
            )
            .await;
        assert!(o.model.contains("POSIX shell"), "{}", o.model);
        assert!(cell.commands.borrow().is_empty());
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;
    use crate::testkit::FakeHome;

    const T: &str = "name = \"t\"\ndescription = \"d\"\ncommand = \"echo {x}\"\n[args]\ntype = \"object\"\n[args.properties.x]\ntype = \"string\"\n";

    /// A tool file saved by Notepad (BOM, CRLF) loads like any other.
    #[test]
    fn a_bom_and_crlf_file_loads() {
        let text = format!("\u{feff}{}", T.replace('\n', "\r\n"));
        let e = extension(&FakeHome::new(&[("tools/t.toml", &text)]));
        assert!(e.is_ok(), "{:?}", e.err());
        assert_eq!(e.ok().map(|e| e.tools().len()), Some(1));
    }

    #[test]
    fn values_of_every_type_become_one_shell_word() {
        let f = |v: Value| fill("echo {x}", &json!({ "x": v })).unwrap_or_default();
        assert_eq!(f(json!("a b")), "echo 'a b'");
        assert_eq!(f(json!(3)), "echo '3'");
        assert_eq!(f(json!(["a", "b'c"])), "echo '[\"a\",\"b'\\''c\"]'");
        assert_eq!(f(json!("line1\nline2")), "echo 'line1\nline2'");
        assert_eq!(f(json!("")), "echo ''");
        // A value holding a placeholder is not filled again.
        assert_eq!(
            fill("{x} {y}", &json!({"x": "{y}", "y": "1"})).unwrap_or_default(),
            "'{y}' '1'"
        );
    }

    #[test]
    fn shell_braces_are_not_placeholders() {
        assert!(placeholders("find . -exec rm {} \\;").is_empty());
        assert!(placeholders("echo ${HOME} {a-b} {1,2}").is_empty());
        assert_eq!(placeholders("jq '{a: .b}' {f}"), ["f"]);
    }
}
