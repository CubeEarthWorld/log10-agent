//! `log10 ext`: the extension units (extensions.md §2, §3.2) and the user's MCP servers
//! (`mcp.toml` in the home). Adding places a unit's version waiting for approval, or writes the
//! user's own file, and nothing starts: a person still approves the unit's hash (`ext approve`,
//! at a terminal) or the server's (`/mcp-approve <name>` in a session). What raises trust (§2.4:
//! approving, turning on a unit that brings code, turning off one that votes) asks the person at
//! the terminal and is refused when standard input is not one (an agent, a cell).
//!
//! ```text
//! log10 ext [list] [--json]          log10 ext search WORDS... [--json]
//! log10 ext enable|disable ID        log10 ext model ID on|off
//! log10 ext set ID KEY VALUE         (a secret's value is read from standard input)
//! log10 ext approve ID HASH          log10 ext remove ID|SERVER
//! log10 ext add --bundle DIR [--name NAME]
//! log10 ext add NAME --command CMD [--arg A]... [--env K=V]... [--description D]
//! log10 ext add NAME --url https://HOST/PATH [--header K=V]... [--description D]
//! ```

use log10_host::ext::{self, Manifest, Who};
use log10_host::secrets::Secrets;
use log10_host::tool::{FsHome, Home};
use log10_ui::msg::{ExtList, ExtRow, ExtSetting, McpRow};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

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

/// A person's yes at the terminal; never when standard input is not one.
pub(crate) fn confirm(question: &str) -> bool {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return false;
    }
    write!(std::io::stderr(), "{question}").ok();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok()
        && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// What `log10 ext` works with: the build's units, the MCP approvals, the secrets store, and
/// the person's confirmation (a terminal's y/N; never yes without one).
pub(crate) struct Ctx<'a> {
    pub(crate) builtins: &'a [Manifest],
    pub(crate) approvals: &'a dyn Fn(&str) -> Option<bool>,
    pub(crate) secrets: &'a dyn Secrets,
    pub(crate) confirm: &'a dyn Fn(&str) -> bool,
    /// Refuses a version whose names clash (§2.2); returns its MCP commands to pin.
    pub(crate) check: &'a ext::Check<'a>,
    /// Where `add` and `update` get a zip (GitHub, the official index).
    pub(crate) get: &'a dyn log10_host::install::Get,
}

/// A [`Ctx::get`] for what needs no download (folders, settings).
pub(crate) struct Offline;

impl log10_host::install::Get for Offline {
    fn get<'a>(
        &'a self,
        _: &'a str,
    ) -> futures_util::future::LocalBoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async { Err("no download here".to_owned()) })
    }
}

/// Every unit as the screens show it (§3.2): the same columns in `--json`, the TUI and the GUI.
pub(crate) fn rows(home: &Path, builtins: &[Manifest]) -> Vec<ExtRow> {
    let units = ext::units(home, builtins);
    let on = ext::active(&units);
    units
        .iter()
        .map(|u| {
            let (m, r) = (&u.manifest, &u.row);
            let pending = r.hash.clone().filter(|h| r.approved.as_ref() != Some(h));
            // The approved version's files; a unit not yet approved shows what it would bring.
            let files: Vec<String> = if r.files.is_empty() {
                pending
                    .as_ref()
                    .and_then(|h| ext::files(&home.join(ext::version_dir(&m.id, h))).ok())
                    .map(|f| f.into_keys().collect())
                    .unwrap_or_default()
            } else {
                r.files.keys().cloned().collect()
            };
            let brings = ext::brings(&files);
            let code = if u.builtin {
                ext::brings_code(u)
            } else {
                ext::runs(&brings)
            };
            ExtRow {
                id: m.id.clone(),
                name: m.name.clone(),
                version: r.version.clone().unwrap_or_else(|| m.version.clone()),
                description: m.description.clone(),
                builtin: u.builtin,
                source: r.source.clone().unwrap_or_default(),
                enabled: u.enabled(),
                model: r.model,
                active: on.contains(&m.id),
                pending,
                approved: r.approved.clone(),
                tampered: r.tampered.is_some() && r.tampered == r.approved,
                removing: r.removing,
                official: r
                    .approved
                    .as_ref()
                    .or(r.hash.as_ref())
                    .is_some_and(|h| log10_host::install::official(&m.id, h)),
                available: false,
                brings,
                needs: m.needs.clone(),
                code,
                votes: m.votes,
                front: m.front,
                settings: m
                    .settings
                    .iter()
                    .map(|s| ExtSetting {
                        key: s.key.clone(),
                        kind: s.kind.clone(),
                        label: s.label.clone(),
                        choices: s.choices.clone(),
                        value: (s.kind != "secret")
                            .then(|| r.settings.get(&s.key).cloned())
                            .flatten(),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The home's MCP servers and whether each is approved.
pub(crate) fn mcp_rows(
    home: &Path,
    approvals: &dyn Fn(&str) -> Option<bool>,
) -> Result<Vec<McpRow>, String> {
    let cfg = FsHome(home.to_path_buf())
        .read("mcp.toml")
        .unwrap_or_default();
    let t: toml::Table = toml::from_str(&cfg).map_err(|e| format!("mcp.toml: {}", e.message()))?;
    Ok(t.get("servers")
        .and_then(|s| s.as_table())
        .into_iter()
        .flatten()
        .map(|(n, s)| McpRow {
            name: n.clone(),
            kind: if s.get("url").is_some() {
                "https"
            } else {
                "stdio"
            }
            .into(),
            approved: approvals(n),
        })
        .collect())
}

/// The line `ext list` prints for a unit.
fn line(r: &ExtRow) -> String {
    if r.available {
        return format!(
            "official {}: not installed — {} (log10 ext add official:{})",
            r.id, r.description, r.id
        );
    }
    let state = if r.active { "on" } else { "off" };
    let mut s = if r.builtin {
        format!("{} (built in): {state}", r.id)
    } else {
        format!("unit {}: {state}", r.id)
    };
    if r.enabled && !r.active && !r.builtin && r.approved.is_some() {
        s.push_str(if r.tampered {
            "; changed on disk after approval"
        } else {
            "; stopped (a unit it needs is off)"
        });
    }
    if r.removing {
        s.push_str(&format!(
            "; being removed (a secret is left): log10 ext remove {}",
            r.id
        ));
    }
    if !r.model {
        s.push_str("; hidden from the model");
    }
    if let Some(h) = &r.pending {
        s.push_str(&format!(
            "; waiting for approval: log10 ext approve {} {h}",
            r.id
        ));
    }
    s
}

/// Turns a unit on or off: as a front, or, when that needs a person (§2.4), after the person
/// at the terminal says yes.
pub(crate) fn enable(home: &Path, cx: &Ctx<'_>, id: &str, on: bool) -> Result<(), String> {
    let row = rows(home, cx.builtins)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| format!("no extension `{id}`"))?;
    let person = if on { row.code } else { row.votes };
    let who = if !person {
        Who::Front
    } else if (cx.confirm)(&format!(
        "turn {} {id}? It {} [y/N] ",
        if on { "on" } else { "off" },
        if on {
            format!("brings {} that run", row.brings.join(", "))
        } else {
            "casts votes that tighten what runs".into()
        }
    )) {
        Who::Person
    } else {
        return Err(format!(
            "turning {} `{id}` needs the person at a terminal",
            if on { "on" } else { "off" }
        ));
    };
    ext::set_enabled(home, cx.builtins, who, id, on)
}

/// Sets one value of a unit's settings; a `secret` goes to the secrets store.
pub(crate) async fn set(
    home: &Path,
    cx: &Ctx<'_>,
    id: &str,
    key: &str,
    text: &str,
) -> Result<(), String> {
    let units = ext::units(home, cx.builtins);
    let u = units
        .iter()
        .find(|u| u.manifest.id == id)
        .ok_or_else(|| format!("no extension `{id}`"))?;
    let s = u
        .manifest
        .settings
        .iter()
        .find(|s| s.key == key)
        .ok_or_else(|| format!("`{id}` has no setting `{key}`"))?;
    let value = match s.kind.as_str() {
        "secret" => {
            let name = u.secret(home, key)?;
            return if text.is_empty() {
                cx.secrets.delete(&name).await
            } else {
                // Recorded first: a removal deletes it even from a store that cannot list.
                ext::record_secret(home, id, &name)?;
                cx.secrets.set(&name, text).await
            };
        }
        "bool" => Value::Bool(
            text.parse()
                .map_err(|_| format!("`{key}` takes true or false"))?,
        ),
        "int" => Value::from(
            text.parse::<i64>()
                .map_err(|_| format!("`{key}` takes a number"))?,
        ),
        _ => Value::String(text.to_owned()),
    };
    ext::set_setting(home, cx.builtins, id, key, value)
}

/// The card a person reads before approving (§2.2), made from the version `hash` itself (its
/// manifest, its files, its MCP commands), never from the approved one: hash, source, what it
/// brings and runs.
pub(crate) fn card(home: &Path, r: &ExtRow, hash: &str) -> Result<String, String> {
    let (m, files) = ext::version(home, &r.id, hash)?;
    let brings = ext::brings(&files);
    let mut s = format!(
        "approve {} {} at {hash}{}\nfrom: {}\nbrings: {}",
        r.id,
        m.version,
        if log10_host::install::official(&r.id, hash) {
            " (official)"
        } else {
            ""
        },
        if r.source.is_empty() {
            "?".to_owned()
        } else {
            ext::clean(&r.source, 300)
        },
        if brings.is_empty() {
            "nothing".to_owned()
        } else {
            brings.join(", ")
        }
    );
    for (name, program) in servers(home, &r.id, hash)? {
        s.push_str(&format!("\nruns: MCP server {name}: {program}"));
    }
    s.push_str("\nIts text, tools and roles will be used");
    Ok(s)
}

/// The MCP servers of version `hash` of unit `id` (name, program or URL, cleaned for a card);
/// a command fetched anew at each run (`npx`, `uvx`) says its content is not pinned.
fn servers(home: &Path, id: &str, hash: &str) -> Result<Vec<(String, String)>, String> {
    let dir = FsHome(home.join(ext::version_dir(id, hash)));
    Ok(
        log10_ext::mcp::unit_servers(&dir, Some(&dir.0), None, &Default::default())?
            .into_iter()
            .map(|(n, program, _)| {
                let shown = ext::clean(&program, 300);
                (
                    ext::clean(&n, 60),
                    if ext::unpinned(&program) {
                        format!("{shown} (its content is not pinned: fetched at each run)")
                    } else {
                        shown
                    },
                )
            })
            .collect(),
    )
}

/// Runs `log10 ext ...`: `args` is what follows `ext`.
pub(crate) async fn run(
    args: &[String],
    home: &Path,
    out: &mut impl Write,
    cx: &Ctx<'_>,
) -> Result<i32, String> {
    let fs = FsHome(home.to_path_buf());
    let say = |out: &mut dyn Write, s: String| writeln!(out, "{s}").map_err(fail);
    // `--json` is a flag of the lists only: elsewhere it is a value (a setting's text).
    let listing = matches!(
        args.first().map(String::as_str),
        None | Some("list" | "search" | "--json")
    );
    let json = listing && args.iter().any(|a| a == "--json");
    let args: Vec<String> = args
        .iter()
        .filter(|a| !listing || *a != "--json")
        .cloned()
        .collect();
    let arg = |i: usize, usage: &str| {
        args.get(i)
            .cloned()
            .ok_or_else(|| format!("usage: log10 ext {usage}"))
    };
    match args.first().map(String::as_str) {
        None | Some("list") | Some("search") => {
            let mut units = rows(home, cx.builtins);
            // What the build's index offers and is not here yet (`add official:ID`).
            for e in log10_host::install::index() {
                if !units.iter().any(|r| r.id == e.id) {
                    units.push(ExtRow {
                        source: format!("official:{}", e.id),
                        name: e.id.clone(),
                        id: e.id,
                        version: e.version,
                        description: e.description,
                        official: true,
                        available: true,
                        ..ExtRow::default()
                    });
                }
            }
            if args.first().map(String::as_str) == Some("search") {
                // The units here and the official index, ranked as the tool search ranks.
                let q = args.get(1..).unwrap_or_default().join(" ");
                let hits = log10_host::install::search(home, cx.builtins, &q, 50);
                units = hits
                    .into_iter()
                    .map(|h| {
                        units
                            .iter()
                            .find(|r| r.id == h.id)
                            .cloned()
                            .unwrap_or_else(|| ExtRow {
                                source: format!("official:{}", h.id),
                                id: h.id,
                                name: h.name,
                                description: h.description,
                                official: h.official,
                                available: true,
                                ..ExtRow::default()
                            })
                    })
                    .collect();
            }
            let mcp = mcp_rows(home, cx.approvals)?;
            if json {
                let list = ExtList { units, mcp };
                say(out, serde_json::to_string(&list).map_err(fail)?)?;
                return Ok(0);
            }
            for r in &units {
                say(out, line(r))?;
            }
            for m in &mcp {
                let st = match m.approved {
                    Some(true) => "approved",
                    Some(false) => "not approved: run /mcp-approve in a session",
                    None => "cannot be checked here",
                };
                say(out, format!("mcp {} ({}): {st}", m.name, m.kind))?;
            }
            Ok(0)
        }
        Some("enable" | "disable") => {
            let id = arg(1, "enable|disable ID")?;
            let on = args.first().map(String::as_str) == Some("enable");
            enable(home, cx, &id, on)?;
            say(
                out,
                format!(
                    "{id} is {}; new sessions see it",
                    if on { "on" } else { "off" }
                ),
            )?;
            Ok(0)
        }
        Some("model") => {
            let id = arg(1, "model ID on|off")?;
            let on = match arg(2, "model ID on|off")?.as_str() {
                "on" => true,
                "off" => false,
                x => return Err(format!("`{x}`: say on or off")),
            };
            ext::set_model(home, cx.builtins, &id, on)?;
            say(
                out,
                format!(
                    "{id} is {} the model in new sessions",
                    if on { "shown to" } else { "hidden from" }
                ),
            )?;
            Ok(0)
        }
        Some("set") => {
            let (id, key) = (arg(1, "set ID KEY VALUE")?, arg(2, "set ID KEY VALUE")?);
            let secret = rows(home, cx.builtins)
                .iter()
                .find(|r| r.id == id)
                .and_then(|r| r.settings.iter().find(|s| s.key == key))
                .is_some_and(|s| s.kind == "secret");
            let text = if secret {
                // Never from the command line: it would stay in the shell's history.
                if args.len() > 3 {
                    return Err(format!(
                        "`{key}` is a secret: give it on standard input, not as an argument"
                    ));
                }
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).map_err(fail)?;
                line.trim_end_matches(['\r', '\n']).to_owned()
            } else {
                arg(3, "set ID KEY VALUE")?
            };
            set(home, cx, &id, &key, &text).await?;
            say(out, format!("set {id} {key}"))?;
            Ok(0)
        }
        Some("add") => {
            let a = parse_add(args.get(1..).unwrap_or_default())?;
            // A unit: a folder, a zip, `github:OWNER/NAME[@REF]` or `official:ID`.
            let source = a
                .bundle
                .as_ref()
                .map(|dir| format!("dir:{}", dir.display()))
                .or_else(|| {
                    (a.command.is_none() && a.url.is_none() && !a.name.is_empty())
                        .then(|| a.name.clone())
                });
            if let Some(source) = source {
                if !(cx.confirm)(&format!(
                    "install {source} as an extension (nothing of it is read until approved)? [y/N] "
                )) {
                    return Err("not installed (installing needs a person at a terminal)".into());
                }
                let added =
                    log10_host::install::add(home, cx.builtins, &source, cx.get, cx.check).await?;
                for n in &added.notes {
                    say(out, format!("note: {n}"))?;
                }
                let (id, hash) = (added.id, added.hash);
                say(
                    out,
                    format!(
                        "installed {id}{}; nothing of it is read until a person approves it: log10 ext approve {id} {hash}",
                        if added.official { " (official)" } else { "" }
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
            let name = arg(1, "remove ID|SERVER")?;
            let text = fs.read("mcp.toml").unwrap_or_default();
            let (rest, found) = without(&text, &name);
            if found {
                fs.write("mcp.toml", &rest)?;
                say(out, format!("removed server {name}"))?;
                return Ok(0);
            }
            if rows(home, cx.builtins)
                .iter()
                .any(|r| !r.builtin && r.id == name)
            {
                ext::remove_unit(home, cx.builtins, &name, cx.secrets).await?;
                say(out, format!("removed unit {name}"))?;
                return Ok(0);
            }
            Err(format!("no server or unit named `{name}`"))
        }
        Some("approve") => {
            let (id, hash) = (arg(1, "approve ID HASH")?, arg(2, "approve ID HASH")?);
            let row = rows(home, cx.builtins)
                .into_iter()
                .find(|r| r.id == id)
                .ok_or_else(|| format!("no extension `{id}`"))?;
            // A person at a terminal approves; a caller without one (an agent, a cell) cannot.
            if !(cx.confirm)(&format!("{}? [y/N] ", card(home, &row, &hash)?)) {
                return Err("not approved (approval needs a person at a terminal)".into());
            }
            ext::approve(home, cx.builtins, &id, &hash, cx.check)?;
            say(out, format!("approved {id}; new sessions use it"))?;
            Ok(0)
        }
        Some("update") => {
            let ids: Vec<String> = match args.get(1) {
                Some(id) => vec![id.clone()],
                None => rows(home, cx.builtins)
                    .into_iter()
                    .filter(|r| !r.builtin)
                    .map(|r| r.id)
                    .collect(),
            };
            for id in ids {
                if !(cx.confirm)(&format!(
                    "get {id} again from its source (the new version waits for approval)? [y/N] "
                )) {
                    return Err("not updated (updating needs a person at a terminal)".into());
                }
                match log10_host::install::update(home, cx.builtins, &id, cx.get, cx.check).await? {
                    Some(a) => say(
                        out,
                        format!(
                            "{id}: a new version waits for approval: log10 ext approve {id} {}",
                            a.hash
                        ),
                    )?,
                    None => say(out, format!("{id}: up to date"))?,
                }
            }
            Ok(0)
        }
        Some(x) => Err(format!(
            "unknown ext command `{x}` (list, search, enable, disable, model, set, add, approve, update, remove)"
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
pub(crate) mod tests {
    use super::*;
    use log10_host::secrets::SecretName;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    fn tmp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("log10-ext-{n}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A secrets store in memory, by name.
    #[derive(Default)]
    pub(crate) struct Mem(std::cell::RefCell<std::collections::BTreeMap<String, String>>);

    impl Secrets for Mem {
        fn get<'a>(
            &'a self,
            n: &'a SecretName,
        ) -> futures_util::future::LocalBoxFuture<'a, Result<Option<String>, String>> {
            let v = self.0.borrow().get(n.as_str()).cloned();
            Box::pin(async move { Ok(v) })
        }
        fn set<'a>(
            &'a self,
            n: &'a SecretName,
            v: &'a str,
        ) -> futures_util::future::LocalBoxFuture<'a, Result<(), String>> {
            self.0.borrow_mut().insert(n.as_str().into(), v.into());
            Box::pin(async { Ok(()) })
        }
        fn delete<'a>(
            &'a self,
            n: &'a SecretName,
        ) -> futures_util::future::LocalBoxFuture<'a, Result<(), String>> {
            self.0.borrow_mut().remove(n.as_str());
            Box::pin(async { Ok(()) })
        }
        fn store(&self) -> &'static str {
            "mem"
        }
    }

    fn builtins() -> Vec<Manifest> {
        let mut voter = Manifest::builtin("guard");
        voter.votes = true;
        vec![Manifest::builtin("files"), voter]
    }

    /// Runs one command with the person's answer `yes` (a terminal) and the store `mem`.
    fn with(a: &[&str], home: &Path, yes: bool, mem: &Mem) -> Result<String, String> {
        let b = builtins();
        let cx = Ctx {
            builtins: &b,
            approvals: &|_| Some(false),
            secrets: mem,
            confirm: &|_| yes,
            check: &|_| Ok(Default::default()),
            get: &Offline,
        };
        let mut out = Vec::new();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(run(&s(a), home, &mut out, &cx))
            .map(|_| String::from_utf8(out).unwrap())
    }

    /// No terminal: what needs a person is refused.
    fn go(a: &[&str], home: &Path) -> Result<String, String> {
        with(a, home, false, &Mem::default())
    }

    /// A unit with a tool, a skill and a setting of each kind, installed and approved.
    fn approved_unit(h: &Path, mem: &Mem) -> String {
        let src = h.join("src-acme");
        std::fs::create_dir_all(src.join("skills/x")).unwrap();
        std::fs::create_dir_all(src.join("tools")).unwrap();
        std::fs::write(src.join("skills/x/SKILL.md"), "hi").unwrap();
        std::fs::write(src.join("tools/t.toml"), "name = \"t\"").unwrap();
        std::fs::write(
            src.join("extension.toml"),
            "id = \"acme\"\nversion = \"1.0.0\"\ndescription = \"Rockets\"\n\
             [[settings]]\nkey = \"depth\"\ntype = \"int\"\n\
             [[settings]]\nkey = \"token\"\ntype = \"secret\"\n",
        )
        .unwrap();
        let said = with(&["add", "--bundle", src.to_str().unwrap()], h, true, mem).unwrap();
        let hash = said.rsplit(' ').next().unwrap().trim().to_owned();
        with(&["approve", "acme", &hash], h, true, mem).unwrap();
        hash
    }

    fn row(h: &Path, id: &str) -> ExtRow {
        rows(h, &builtins())
            .into_iter()
            .find(|r| r.id == id)
            .unwrap()
    }

    #[test]
    fn the_json_list_has_the_screens_columns() {
        let h = tmp("json");
        let mem = Mem::default();
        let hash = approved_unit(&h, &mem);
        let l: ExtList = serde_json::from_str(&go(&["list", "--json"], &h).unwrap()).unwrap();
        let a = l.units.iter().find(|r| r.id == "acme").unwrap();
        assert!(a.active && a.enabled && a.model && !a.builtin, "{a:?}");
        assert_eq!(a.approved.as_deref(), Some(hash.as_str()));
        assert_eq!(a.brings, ["tools", "skills"]);
        assert!(a.code && a.source.starts_with("dir:"));
        assert_eq!(a.settings.len(), 2);
        assert!(l.units.iter().any(|r| r.id == "files" && r.builtin));
        // search ranks by id, name and description.
        let found: ExtList =
            serde_json::from_str(&go(&["search", "rockets", "--json"], &h).unwrap()).unwrap();
        assert_eq!(found.units.first().map(|r| r.id.as_str()), Some("acme"));
    }

    #[test]
    fn lowering_trust_needs_no_person_and_raising_it_does() {
        let h = tmp("trust");
        let mem = Mem::default();
        approved_unit(&h, &mem);
        // Off and hidden from the model: a front may.
        go(&["disable", "acme"], &h).unwrap();
        assert!(!row(&h, "acme").enabled);
        go(&["model", "acme", "off"], &h).unwrap();
        assert!(!row(&h, "acme").model);
        assert!(go(&["model", "acme", "maybe"], &h).is_err());
        // On again (it brings a tool): the person at a terminal only.
        assert!(go(&["enable", "acme"], &h).unwrap_err().contains("person"));
        with(&["enable", "acme"], &h, true, &mem).unwrap();
        assert!(row(&h, "acme").active);
        // A voting built-in unit is turned off by a person only; a plain one by anyone.
        assert!(go(&["disable", "guard"], &h).is_err());
        with(&["disable", "guard"], &h, true, &mem).unwrap();
        go(&["disable", "files"], &h).unwrap();
        assert!(!row(&h, "files").active);
        assert!(go(&["remove", "files"], &h).is_err(), "built in");
    }

    #[test]
    fn settings_are_checked_and_secrets_go_to_the_store_and_leave_with_the_unit() {
        let h = tmp("set");
        let mem = Mem::default();
        approved_unit(&h, &mem);
        with(&["set", "acme", "depth", "3"], &h, false, &mem).unwrap();
        assert_eq!(
            row(&h, "acme").settings[0].value,
            Some(serde_json::json!(3))
        );
        assert!(with(&["set", "acme", "depth", "deep"], &h, false, &mem).is_err());
        assert!(with(&["set", "acme", "nope", "1"], &h, false, &mem).is_err());
        // Never as an argument.
        assert!(
            with(&["set", "acme", "token", "sk-x"], &h, false, &mem)
                .unwrap_err()
                .contains("standard input")
        );
        let b = builtins();
        let cx = Ctx {
            builtins: &b,
            approvals: &|_| None,
            secrets: &mem,
            confirm: &|_| false,
            check: &|_| Ok(Default::default()),
            get: &Offline,
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(set(&h, &cx, "acme", "token", "sk-secret"))
            .unwrap();
        assert_eq!(mem.0.borrow().len(), 1);
        assert!(row(&h, "acme").settings[1].value.is_none(), "never shown");
        assert!(
            !std::fs::read_to_string(h.join("extensions.json"))
                .unwrap()
                .contains("sk-secret")
        );
        with(&["remove", "acme"], &h, false, &mem).unwrap();
        assert!(mem.0.borrow().is_empty(), "the unit's secret left with it");
    }

    /// The card shows the version being approved, not the one approved before it.
    #[test]
    fn the_approval_card_is_made_from_the_version_it_approves() {
        let h = tmp("card");
        let mem = Mem::default();
        approved_unit(&h, &mem);
        let mut v2 = std::collections::BTreeMap::new();
        v2.insert(
            "extension.toml".to_owned(),
            b"id = \"acme\"\nversion = \"2.0.0\"\n".to_vec(),
        );
        v2.insert(
            "mcp.toml".to_owned(),
            b"[servers.rockets]\ncommand = \"npx\"\n".to_vec(),
        );
        let (_, h2) = ext::install_files(&h, &builtins(), "t", &v2, true).unwrap();
        let c = card(&h, &row(&h, "acme"), &h2).unwrap();
        assert!(c.contains("acme 2.0.0") && c.contains("brings: mcp"), "{c}");
        assert!(c.contains("rockets: npx (its content is not pinned"), "{c}");
        // A page's value that looks like a flag is still the value.
        let e = go(&["set", "acme", "depth", "--json"], &h).unwrap_err();
        assert!(e.contains("number"), "{e}");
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

    /// A Claude plugin shaped like ponytail (P17): approved, its skills show; its hooks are
    /// said not to run and are not counted as something it brings.
    #[test]
    fn a_claude_plugin_brings_its_skills_and_not_its_hooks() {
        let h = tmp("plugin");
        let src = tmp("plugin-src").join("ponytail");
        std::fs::create_dir_all(src.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(src.join("skills/ponytail")).unwrap();
        std::fs::create_dir_all(src.join("hooks")).unwrap();
        std::fs::write(
            src.join(".claude-plugin/plugin.json"),
            r#"{"name":"ponytail","version":"1.2.0","description":"Lazy senior dev"}"#,
        )
        .unwrap();
        std::fs::write(
            src.join("skills/ponytail/SKILL.md"),
            "---\nname: ponytail\n---\nx",
        )
        .unwrap();
        std::fs::write(src.join("hooks/hooks.json"), r#"{"hooks":{}}"#).unwrap();
        let mem = Mem::default();
        let said = with(&["add", src.to_str().unwrap()], &h, true, &mem).unwrap();
        assert!(said.contains("hooks are not used"), "{said}");
        let hash = said.rsplit(' ').next().unwrap().trim().to_owned();
        with(&["approve", "ponytail", &hash], &h, true, &mem).unwrap();
        let r = row(&h, "ponytail");
        assert!(r.active, "{r:?}");
        assert_eq!(r.brings, ["skills"], "hooks bring nothing that runs");
        assert!(!r.code);
    }

    #[test]
    fn a_folder_is_installed_waiting_for_approval_and_removed_by_id() {
        let h = tmp("bundle");
        let src = tmp("bundle-src").join("acme");
        std::fs::create_dir_all(src.join("skills/x")).unwrap();
        std::fs::write(src.join("skills/x/SKILL.md"), "hi").unwrap();
        let add = ["add", "--bundle", src.to_str().unwrap()];
        // Installing is a person's (§2.4): refused without a terminal.
        assert!(go(&add, &h).unwrap_err().contains("person"));
        let mem = Mem::default();
        let said = with(&add, &h, true, &mem).unwrap();
        assert!(said.contains("log10 ext approve acme b3:"), "{said}");
        let l = go(&["list"], &h).unwrap();
        assert!(l.contains("unit acme: off; waiting for approval"), "{l}");
        assert!(
            with(&add, &h, true, &mem)
                .unwrap_err()
                .contains("installed already")
        );
        // No terminal in a test: approval is refused.
        let hash = said.rsplit(' ').next().unwrap().trim().to_owned();
        assert!(go(&["approve", "acme", &hash], &h).is_err());
        go(&["remove", "acme"], &h).unwrap();
        assert!(!h.join("extensions/acme").exists());
    }

    /// A folder goes through the same check as loading: a clash refuses it and keeps nothing.
    #[test]
    fn a_folder_that_would_not_load_is_not_installed() {
        let h = tmp("clash");
        let src = tmp("clash-src").join("acme");
        std::fs::create_dir_all(src.join("skills/x")).unwrap();
        std::fs::write(src.join("skills/x/SKILL.md"), "hi").unwrap();
        let (b, mem) = (builtins(), Mem::default());
        let cx = Ctx {
            builtins: &b,
            approvals: &|_| None,
            secrets: &mem,
            confirm: &|_| true,
            check: &|_| Err("tool `t` is taken".into()),
            get: &Offline,
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let add = s(&["add", "--bundle", src.to_str().unwrap()]);
        let e = rt
            .block_on(run(&add, &h, &mut Vec::new(), &cx))
            .unwrap_err();
        assert!(e.contains("is taken"), "{e}");
        assert!(!h.join("extensions/acme").exists());
        assert!(!go(&["list"], &h).unwrap().contains("acme"));
    }
}
