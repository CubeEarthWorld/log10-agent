//! Argument parsing with std only. The first word must be a known subcommand; it is never read
//! as a prompt. Options end at `--` or at the first positional word, and everything after that
//! is the prompt, verbatim (so `exec fix --json` sends "fix --json").

use log10_proto::{Approver, Mode};
use std::path::PathBuf;

pub const HELP: &str = "log10: agent\n\n\
USAGE:\n  log10 exec [--model ID] [--home DIR] [--workspace DIR] [--mode MODE] [--approver WHO]\n  \
           [--effort E] [--json] [--dump-request] [--session ID] [--cell os|host] [--attach FILE]...\n  \
           [--] PROMPT... | -\n  \\
log10 trust [--home DIR] [--toolchain DIR]... [--own | --external] [--revoke] FOLDER\n  \
log10 serve [--home DIR] [--model ID] [--a2a]\n  log10 doctor [--home DIR] [--revoke FOLDER] [--uninstall]\n  log10 ext\n  \
log10 --help | --version\n\n\
MODE: read-only | normal (default) | full. APPROVER: none (default) | human | reviewer.\n  \
The home settings cap what exec may ask for (settings.json, \"exec\").\n\
exec runs one turn: exit 0 done, 1 failed, 2 cancelled (Ctrl-C cancels). --json prints one\n  \
proto event per line (Delta per change, TurnDone at the end). --session ID resumes a session.\n  \
--attach FILE (repeatable, up to 4 MB each) sends the file with the prompt: a type the model reads\n  \
(models.toml) goes to it, anything else is kept in the cell and named by its path.\n  \
A lone `-` as the prompt reads it from stdin. exec runs the tools in the OS cell (Windows:\n  \
AppContainer) of a trusted folder and refuses otherwise. --cell host runs them unconfined, as you:\n  \
use it only inside an already-isolated environment (a container, a throwaway VM).\n\
trust lets the cell use FOLDER (once; the slow part) and lets it run log10's folder and each\n  \
--toolchain (e.g. %USERPROFILE%\\.rustup). It asks whether the files are your own or came from\n  \
outside (--own / --external); sessions in an outside folder start `external`. --revoke undoes it.\n\
doctor reports the home and the cell (trusted folders, their origin, the granted folders);\n  \
--revoke FOLDER undoes one trust, --uninstall undoes every trust and grant log10 made.\n\
serve runs the resident Host on a user-only socket and prints its discovery file; Ctrl-C ends it.\n  \
--a2a also serves A2A (JSON-RPC, SSE) for the endpoints of home/a2a.toml, on loopback, with the\n  \
token it writes to home/a2a.token.\n\
ext lists the built-in extensions.\n\
log10 alone opens the terminal UI (resident host if one runs, else its own); /help lists keys.\n\n\
ENV: LOG10_PROVIDER (anthropic|openai-chat|openai-responses), LOG10_MODEL, LOG10_BASE_URL,\n  \
LOG10_API_KEY_ENV (name of the variable holding the key), LOG10_EFFORT (reasoning effort,\n  \
e.g. low|medium|high; unset = provider default)\n\n\
HOME: --home DIR, else %LOCALAPPDATA%\\log10 (Windows) or $XDG_DATA_HOME/log10. It holds\n  \
config.json (provider, base_url, model, api_key_env or key, effort; ENV above overrides it),\n  \
settings.json (rules and the exec cap), store/ (the\n  \
session logs) and host.json (the resident host's discovery). API keys are kept in the OS secret store, never in\n  \
HOME, and are never printed or logged.\n";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exec {
    pub model: Option<String>,
    pub workspace: Option<PathBuf>,
    pub home: Option<PathBuf>,
    /// `None`: what the session's log last says; a new session starts `normal`.
    pub mode: Option<Mode>,
    /// `None`: what the log last says; a new session starts with `none` (headless).
    pub approver: Option<Approver>,
    pub effort: Option<String>,
    pub json: bool,
    pub dump: bool,
    pub session: Option<String>,
    pub cell: CellKind,
    /// Files sent with the prompt (`--attach`, repeatable).
    pub attach: Vec<PathBuf>,
    pub prompt: String,
}

/// Where exec's tools run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CellKind {
    /// The OS sandbox of a trusted folder; nothing else.
    #[default]
    Os,
    /// Unconfined, as the user: only inside an already-isolated environment.
    Host,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Serve {
    pub home: Option<PathBuf>,
    pub model: Option<String>,
    /// Also serve A2A, with the endpoints of `home/a2a.toml`.
    pub a2a: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cmd {
    Help,
    Version,
    Tui,
    Exec(Exec),
    Serve(Serve),
    Doctor {
        home: Option<PathBuf>,
        /// Undo one folder's trust.
        revoke: Option<PathBuf>,
        /// Undo every trust and install record.
        uninstall: bool,
    },
    Trust {
        home: Option<PathBuf>,
        folder: PathBuf,
        toolchains: Vec<PathBuf>,
        revoke: bool,
        /// `--external` / `--own`; `None` asks on the terminal.
        external: Option<bool>,
    },
    /// `ext [list|add|remove] ...`: the rest of the line, read by `ext_cmd`.
    Ext(Vec<String>),
    /// `--role cell-exec`: the executor inside a cell, not a user command.
    CellExec,
    /// `--role desktop`: the desktop control helper outside the cell, not a user command.
    Desktop,
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Cmd, String> {
    let mut it = args.into_iter().peekable();
    match it.peek().map(String::as_str) {
        None => return Ok(Cmd::Tui),
        Some("--role") => {
            it.next();
            return match value(&mut it, "--role")?.as_str() {
                "cell-exec" => Ok(Cmd::CellExec),
                "desktop" => Ok(Cmd::Desktop),
                "agent" => Err("the agent role is not yet available (unit E2)".into()),
                r => Err(format!(
                    "unknown role `{r}` (only cell-exec and desktop exist)"
                )),
            };
        }
        _ => {}
    }
    match it.next().as_deref() {
        Some("--help" | "-h") => Ok(Cmd::Help),
        Some("--version" | "-V") => Ok(Cmd::Version),
        Some("exec") => exec(it),
        Some("serve") => serve(it),
        Some("doctor") => doctor(it),
        Some("trust") => trust(it),
        Some("ext") => Ok(Cmd::Ext(it.collect())),
        Some("tui") => Ok(Cmd::Tui),
        Some(w) => Err(format!("unknown command `{w}` (try --help)")),
        None => Err("missing command (try --help)".into()),
    }
}

pub fn mode_word(w: &str) -> Result<Mode, String> {
    match w {
        "read-only" => Ok(Mode::ReadOnly),
        "normal" => Ok(Mode::Normal),
        "full" => Ok(Mode::Full),
        _ => Err(format!("unknown mode `{w}` (read-only, normal or full)")),
    }
}

fn approver_word(w: &str) -> Result<Approver, String> {
    match w {
        "none" => Ok(Approver::None),
        "human" => Ok(Approver::Human),
        "reviewer" => Ok(Approver::Reviewer),
        _ => Err(format!("unknown approver `{w}` (none, human or reviewer)")),
    }
}

fn value(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn exec(mut it: impl Iterator<Item = String>) -> Result<Cmd, String> {
    let mut o = Exec::default();
    let mut words = Vec::new();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--" => words.extend(it.by_ref()),
            "--model" => o.model = Some(value(&mut it, &a)?),
            "--workspace" => o.workspace = Some(value(&mut it, &a)?.into()),
            "--home" => o.home = Some(value(&mut it, &a)?.into()),
            "--mode" => o.mode = Some(mode_word(&value(&mut it, &a)?)?),
            "--approver" => o.approver = Some(approver_word(&value(&mut it, &a)?)?),
            "--effort" => o.effort = Some(value(&mut it, &a)?),
            "--session" => o.session = Some(value(&mut it, &a)?),
            "--attach" => o.attach.push(value(&mut it, &a)?.into()),
            "--cell" => {
                o.cell = match value(&mut it, &a)?.as_str() {
                    "os" => CellKind::Os,
                    "host" => CellKind::Host,
                    c => return Err(format!("unknown cell `{c}` (os or host)")),
                }
            }
            "--json" => o.json = true,
            "--dump-request" => o.dump = true,
            // A lone `-` as the first word: the prompt is read from stdin (see exec::run).
            "-" if words.is_empty() => words.push(a),
            f if f.starts_with('-') => {
                return Err(format!(
                    "unknown option `{f}` (use `--` before a prompt that starts with `-`)"
                ));
            }
            _ => {
                words.push(a);
                words.extend(it.by_ref());
            }
        }
    }
    o.prompt = words.join(" ");
    if o.prompt.trim().is_empty() {
        return Err("exec needs a prompt".into());
    }
    Ok(Cmd::Exec(o))
}

fn serve(mut it: impl Iterator<Item = String>) -> Result<Cmd, String> {
    let mut o = Serve::default();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--home" => o.home = Some(value(&mut it, &a)?.into()),
            "--model" => o.model = Some(value(&mut it, &a)?),
            "--a2a" => o.a2a = true,
            _ => return Err(format!("unknown argument `{a}` for serve")),
        }
    }
    Ok(Cmd::Serve(o))
}

fn doctor(mut it: impl Iterator<Item = String>) -> Result<Cmd, String> {
    let (mut home, mut revoke, mut uninstall) = (None, None, false);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--home" => home = Some(value(&mut it, &a)?.into()),
            "--revoke" => revoke = Some(value(&mut it, &a)?.into()),
            "--uninstall" => uninstall = true,
            _ => return Err(format!("unknown argument `{a}` for doctor")),
        }
    }
    Ok(Cmd::Doctor {
        home,
        revoke,
        uninstall,
    })
}

fn trust(mut it: impl Iterator<Item = String>) -> Result<Cmd, String> {
    let (mut home, mut folder, mut toolchains, mut revoke) = (None, None, Vec::new(), false);
    let mut external = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--home" => home = Some(value(&mut it, &a)?.into()),
            "--toolchain" => toolchains.push(value(&mut it, &a)?.into()),
            "--revoke" => revoke = true,
            "--external" => external = Some(true),
            "--own" => external = Some(false),
            f if f.starts_with('-') => return Err(format!("unknown argument `{f}` for trust")),
            _ if folder.is_some() => return Err("trust takes one folder".into()),
            _ => folder = Some(PathBuf::from(a)),
        }
    }
    let folder = folder.ok_or("trust needs a folder")?;
    Ok(Cmd::Trust {
        home,
        folder,
        toolchains,
        revoke,
        external,
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Cmd, String> {
        parse(s.split_whitespace().map(String::from))
    }

    fn prompt(s: &str) -> String {
        match p(s) {
            Ok(Cmd::Exec(e)) => e.prompt,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn prompt_table() {
        let rows = [
            ("exec run the tests", "run the tests"),
            ("exec -- run the tests", "run the tests"),
            ("exec --json -- --json is text", "--json is text"),
            ("exec fix --json now", "fix --json now"),
            ("exec -- -x", "-x"),
            ("exec --model m --workspace w hello", "hello"),
            ("exec -- exec", "exec"),
            ("exec --json --mode full -", "-"),
        ];
        for (args, want) in rows {
            assert_eq!(prompt(args), want, "{args}");
        }
    }

    #[test]
    fn exec_flags_are_read_before_the_prompt() {
        let Ok(Cmd::Exec(e)) = p(
            "exec --model m --workspace w --home h --mode full --approver reviewer \
             --effort high --json --dump-request --session s1 --attach a.png --attach b.pdf hi",
        ) else {
            panic!("parse");
        };
        let want = Exec {
            model: Some("m".into()),
            workspace: Some("w".into()),
            home: Some("h".into()),
            mode: Some(Mode::Full),
            approver: Some(Approver::Reviewer),
            effort: Some("high".into()),
            json: true,
            dump: true,
            session: Some("s1".into()),
            cell: CellKind::Os,
            attach: vec!["a.png".into(), "b.pdf".into()],
            prompt: "hi".into(),
        };
        assert_eq!(e, want);
        // Defaults: the log (or the Host) decides mode and approver.
        let Ok(Cmd::Exec(e)) = p("exec hi") else {
            panic!("parse");
        };
        assert_eq!((e.mode, e.approver, e.session), (None, None, None));
        // Flags after the first prompt word are prompt text.
        assert_eq!(prompt("exec fix --json"), "fix --json");
    }

    #[test]
    fn mode_and_approver_words() {
        for (w, m) in [
            ("read-only", Mode::ReadOnly),
            ("normal", Mode::Normal),
            ("full", Mode::Full),
        ] {
            assert_eq!(mode_word(w), Ok(m));
        }
        for (w, a) in [
            ("none", Approver::None),
            ("human", Approver::Human),
            ("reviewer", Approver::Reviewer),
        ] {
            assert_eq!(approver_word(w), Ok(a));
        }
        for bad in [
            "exec --mode auto hi",
            "exec --mode Full hi",
            "exec --approver developer hi",
            "exec --cell none hi",
            "trust",
            "trust a b",
            "trust --bogus a",
        ] {
            assert!(p(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn errors() {
        let bad = [
            "run the tests",
            "exec",
            "exec --json",
            "exec --",
            "exec --bogus x",
            "exec --model",
            "exec --session",
            "serve --bogus",
            "doctor --bogus",
            "--bogus",
            "--role",
            "--role bogus",
            "help",
        ];
        for a in bad {
            assert!(p(a).is_err(), "{a:?} should fail");
        }
    }

    #[test]
    fn other_commands() {
        assert_eq!(p("--help"), Ok(Cmd::Help));
        assert_eq!(p("--version"), Ok(Cmd::Version));
        assert_eq!(p(""), Ok(Cmd::Tui));
        assert_eq!(p("tui"), Ok(Cmd::Tui));
        assert_eq!(p("ext"), Ok(Cmd::Ext(vec![])));
        assert_eq!(p("--role cell-exec"), Ok(Cmd::CellExec));
        assert_eq!(p("--role desktop"), Ok(Cmd::Desktop));
        assert!(p("--role agent").is_err_and(|e| e.contains("not yet available")));
        assert_eq!(
            p("serve --home h --model m --a2a"),
            Ok(Cmd::Serve(Serve {
                home: Some("h".into()),
                model: Some("m".into()),
                a2a: true,
            }))
        );
        assert_eq!(
            p("doctor --home h"),
            Ok(Cmd::Doctor {
                home: Some("h".into()),
                revoke: None,
                uninstall: false,
            })
        );
        assert_eq!(
            p("trust --home h --toolchain t1 --toolchain t2 --revoke --external f"),
            Ok(Cmd::Trust {
                home: Some("h".into()),
                folder: "f".into(),
                toolchains: vec!["t1".into(), "t2".into()],
                revoke: true,
                external: Some(true),
            })
        );
        assert_eq!(
            p("doctor --revoke f --uninstall"),
            Ok(Cmd::Doctor {
                home: None,
                revoke: Some("f".into()),
                uninstall: true,
            })
        );
        let Ok(Cmd::Exec(e)) = p("exec --cell host hi") else {
            panic!("parse");
        };
        assert_eq!(e.cell, CellKind::Host);
        let Ok(Cmd::Exec(e)) = p("exec hi") else {
            panic!("parse");
        };
        assert_eq!(e.cell, CellKind::Os, "the OS cell is the default");
    }
}
