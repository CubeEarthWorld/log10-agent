//! `log10 ext [list]`, `ext add`, `ext remove`: the user's MCP servers (`mcp.toml` in the home)
//! and extension bundles (`bundles/<name>/`). Adding writes the user's own file and nothing
//! starts: a person still approves the server's hash (`/mcp-approve <name>` in a session), so
//! `add` is not an approval.
//!
//! ```text
//! log10 ext add NAME --command CMD [--arg A]... [--env K=V]... [--description D]
//! log10 ext add NAME --url https://HOST/PATH [--header K=V]... [--description D]
//! log10 ext add --bundle DIR [--name NAME]
//! log10 ext remove NAME
//! ```

use log10_host::tool::{FsHome, Home};
use std::io::Write;
use std::path::{Path, PathBuf};

const BUILTIN: [&str; 8] = [
    "files",
    "instructions",
    "front",
    "skills",
    "commands",
    "web",
    "mcp",
    "agents",
];

fn fail(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// A TOML basic string (JSON's escapes are TOML's).
fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn pair(s: &str) -> Result<(String, String), String> {
    let (k, v) = s
        .split_once('=')
        .ok_or_else(|| format!("`{s}` is not K=V"))?;
    let ok = !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    ok.then(|| (k.to_owned(), v.to_owned()))
        .ok_or_else(|| format!("bad name `{k}` in `{s}`"))
}

fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// What `ext add` was asked for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Add {
    name: String,
    command: Option<String>,
    args: Vec<String>,
    env: Vec<(String, String)>,
    url: Option<String>,
    headers: Vec<(String, String)>,
    description: String,
    bundle: Option<PathBuf>,
}

fn parse_add(a: &[String]) -> Result<Add, String> {
    let mut o = Add::default();
    let mut it = a.iter();
    let val = |it: &mut std::slice::Iter<'_, String>, f: &str| {
        it.next()
            .cloned()
            .ok_or_else(|| format!("{f} needs a value"))
    };
    while let Some(x) = it.next() {
        match x.as_str() {
            "--command" => o.command = Some(val(&mut it, x)?),
            "--arg" => o.args.push(val(&mut it, x)?),
            "--env" => o.env.push(pair(&val(&mut it, x)?)?),
            "--url" => o.url = Some(val(&mut it, x)?),
            "--header" => {
                let (k, v) = val(&mut it, x)?
                    .split_once('=')
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .ok_or("--header needs K=V")?;
                o.headers.push((k, v));
            }
            "--description" => o.description = val(&mut it, x)?,
            "--bundle" => o.bundle = Some(PathBuf::from(val(&mut it, x)?)),
            "--name" => o.name = val(&mut it, x)?,
            n if !n.starts_with('-') && o.name.is_empty() => o.name = n.to_owned(),
            other => return Err(format!("unexpected `{other}`")),
        }
    }
    Ok(o)
}

/// The `[servers.NAME]` block of `a`.
fn block(a: &Add) -> Result<String, String> {
    let n = &a.name;
    if !name_ok(n) {
        return Err("the name must be [A-Za-z0-9-]".into());
    }
    let mut t = format!("\n[servers.{n}]\n");
    match (&a.command, &a.url) {
        (Some(_), Some(_)) | (None, None) => {
            return Err("give either --command or --url".into());
        }
        (Some(c), None) => {
            t.push_str(&format!("command = {}\n", quote(c)));
            if !a.args.is_empty() {
                let v: Vec<String> = a.args.iter().map(|x| quote(x)).collect();
                t.push_str(&format!("args = [{}]\n", v.join(", ")));
            }
        }
        (None, Some(u)) => {
            if !u.starts_with("https://") {
                return Err("an MCP url must be https://".into());
            }
            t.push_str(&format!("url = {}\n", quote(u)));
        }
    }
    if !a.description.is_empty() {
        t.push_str(&format!("description = {}\n", quote(&a.description)));
    }
    for (title, kv) in [("env", &a.env), ("headers", &a.headers)] {
        if !kv.is_empty() {
            t.push_str(&format!("[servers.{n}.{title}]\n"));
            for (k, v) in kv {
                t.push_str(&format!("{} = {}\n", quote(k), quote(v)));
            }
        }
    }
    Ok(t)
}

fn header_of(line: &str) -> Option<&str> {
    let t = line.trim();
    t.strip_prefix("[[")
        .and_then(|r| r.strip_suffix("]]"))
        .or_else(|| t.strip_prefix('[').and_then(|r| r.strip_suffix(']')))
}

/// `text` without the tables of server `name` (`[servers.name]`, `[servers.name.x]`, `[[…]]`).
fn without(text: &str, name: &str) -> (String, bool) {
    let mine =
        |h: &str| h == format!("servers.{name}") || h.starts_with(&format!("servers.{name}."));
    let (mut out, mut skipping, mut found) = (String::new(), false, false);
    for line in text.lines() {
        if let Some(h) = header_of(line) {
            skipping = mine(h);
            found |= skipping;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    (out, found)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(fail)?;
    for e in std::fs::read_dir(from).map_err(fail)? {
        let e = e.map_err(fail)?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let t = e.file_type().map_err(fail)?;
        if t.is_symlink() {
            return Err(format!(
                "{} is a link; a bundle holds plain files",
                src.display()
            ));
        } else if t.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).map_err(fail)?;
        }
    }
    Ok(())
}

/// Runs `log10 ext ...`: `args` is what follows `ext`.
pub(crate) fn run(
    args: &[String],
    home: &Path,
    out: &mut impl Write,
    approvals: &dyn Fn(&str) -> Option<bool>,
) -> Result<i32, String> {
    let fs = FsHome(home.to_path_buf());
    let say = |out: &mut dyn Write, s: String| writeln!(out, "{s}").map_err(fail);
    match args.first().map(String::as_str) {
        None | Some("list") => {
            for b in BUILTIN {
                say(out, b.to_owned())?;
            }
            for b in fs.list("bundles") {
                say(out, format!("bundle {b}"))?;
            }
            for p in fs.list("plugins") {
                say(out, format!("plugin {p}"))?;
            }
            let cfg = fs.read("mcp.toml").unwrap_or_default();
            let t: toml::Table =
                toml::from_str(&cfg).map_err(|e| format!("mcp.toml: {}", e.message()))?;
            for (n, s) in t
                .get("servers")
                .and_then(|s| s.as_table())
                .into_iter()
                .flatten()
            {
                let kind = if s.get("url").is_some() {
                    "https"
                } else {
                    "stdio"
                };
                let st = match approvals(n) {
                    Some(true) => "approved",
                    Some(false) => "not approved: run /mcp-approve in a session",
                    None => "cannot be checked here",
                };
                say(out, format!("mcp {n} ({kind}): {st}"))?;
            }
            Ok(0)
        }
        Some("add") => {
            let a = parse_add(args.get(1..).unwrap_or_default())?;
            if let Some(dir) = &a.bundle {
                let name = if a.name.is_empty() {
                    dir.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_owned()
                } else {
                    a.name.clone()
                };
                if !name_ok(&name) {
                    return Err("give the bundle a name: --name NAME ([A-Za-z0-9-])".into());
                }
                let to = home.join("bundles").join(&name);
                if to.exists() {
                    return Err(format!("bundle `{name}` exists; remove it first"));
                }
                copy_dir(dir, &to)?;
                say(
                    out,
                    format!(
                        "added bundle {name}; its skills, tools and roles load at the next start"
                    ),
                )?;
                return Ok(0);
            }
            let text = fs.read("mcp.toml").unwrap_or_default();
            let (_, exists) = without(&text, &a.name);
            if exists {
                return Err(format!("server `{}` exists; remove it first", a.name));
            }
            let mut new = text;
            if !new.is_empty() && !new.ends_with('\n') {
                new.push('\n');
            }
            new.push_str(&block(&a)?);
            // The file must still be one the Host can read.
            toml::from_str::<toml::Table>(&new)
                .map_err(|e| format!("not written, the result is invalid: {}", e.message()))?;
            fs.write("mcp.toml", &new)?;
            say(
                out,
                format!(
                    "added {}; a person approves it with /mcp-approve {} (nothing runs before)",
                    a.name, a.name
                ),
            )?;
            Ok(0)
        }
        Some("remove") => {
            let name = args.get(1).ok_or("usage: ext remove NAME")?;
            let text = fs.read("mcp.toml").unwrap_or_default();
            let (rest, found) = without(&text, name);
            if found {
                fs.write("mcp.toml", &rest)?;
                say(out, format!("removed server {name}"))?;
                return Ok(0);
            }
            for root in ["bundles", "plugins"] {
                let b = home.join(root).join(name);
                if name_ok(name) && b.is_dir() {
                    std::fs::remove_dir_all(&b).map_err(fail)?;
                    say(out, format!("removed bundle {name}"))?;
                    return Ok(0);
                }
            }
            Err(format!("no server or bundle named `{name}`"))
        }
        Some(x) => Err(format!("unknown ext command `{x}` (list, add, remove)")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    fn tmp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("log10-ext-{n}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn go(a: &[&str], home: &Path) -> Result<String, String> {
        let mut out = Vec::new();
        run(&s(a), home, &mut out, &|_| Some(false)).map(|_| String::from_utf8(out).unwrap())
    }

    #[test]
    fn add_list_remove_write_the_users_config_and_start_nothing() {
        let h = tmp("mcp");
        go(
            &[
                "add",
                "fs",
                "--command",
                "npx",
                "--arg",
                "-y",
                "--arg",
                "srv \"q\"",
                "--env",
                "TOKEN=a b",
                "--description",
                "Files",
            ],
            &h,
        )
        .unwrap();
        go(
            &[
                "add",
                "docs",
                "--url",
                "https://mcp.example.org/rpc",
                "--header",
                "Authorization=Bearer t",
            ],
            &h,
        )
        .unwrap();
        let text = std::fs::read_to_string(h.join("mcp.toml")).unwrap();
        let t: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(t["servers"]["fs"]["args"][1].as_str(), Some("srv \"q\""));
        assert_eq!(t["servers"]["fs"]["env"]["TOKEN"].as_str(), Some("a b"));
        assert_eq!(
            t["servers"]["docs"]["headers"]["Authorization"].as_str(),
            Some("Bearer t")
        );
        // Never an approval: the list says so.
        let l = go(&["list"], &h).unwrap();
        assert!(
            l.contains("mcp fs (stdio): not approved")
                && l.contains("mcp docs (https): not approved"),
            "{l}"
        );
        assert!(
            go(&["add", "fs", "--command", "x"], &h)
                .unwrap_err()
                .contains("exists")
        );
        assert!(go(&["add", "bad", "--url", "http://x"], &h).is_err());
        assert!(go(&["add", "both", "--url", "https://x", "--command", "y"], &h).is_err());
        go(&["remove", "fs"], &h).unwrap();
        let l = go(&["list"], &h).unwrap();
        assert!(!l.contains("mcp fs") && l.contains("mcp docs"), "{l}");
        assert!(go(&["remove", "fs"], &h).is_err());
    }

    #[test]
    fn a_bundle_is_copied_whole_and_removed_by_name() {
        let h = tmp("bundle");
        let src = tmp("bundle-src").join("acme");
        std::fs::create_dir_all(src.join("skills/x")).unwrap();
        std::fs::write(src.join("skills/x/SKILL.md"), "hi").unwrap();
        go(&["add", "--bundle", src.to_str().unwrap()], &h).unwrap();
        assert_eq!(
            std::fs::read_to_string(h.join("bundles/acme/skills/x/SKILL.md")).unwrap(),
            "hi"
        );
        assert!(go(&["list"], &h).unwrap().contains("bundle acme"));
        assert!(
            go(&["add", "--bundle", src.to_str().unwrap()], &h)
                .unwrap_err()
                .contains("exists")
        );
        go(&["remove", "acme"], &h).unwrap();
        assert!(!h.join("bundles/acme").exists());
        // Plugins in `plugins/<name>` are listed and removable too.
        std::fs::create_dir_all(h.join("plugins/ponytail")).unwrap();
        assert!(go(&["list"], &h).unwrap().contains("plugin ponytail"));
        go(&["remove", "ponytail"], &h).unwrap();
        assert!(!h.join("plugins/ponytail").exists());
    }
}
