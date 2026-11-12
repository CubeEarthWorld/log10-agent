//! Argument parsing with std only. The first word must be a known subcommand; it is never read
//! as a prompt. Options end at `--` or at the first positional word, and everything after that
//! is the prompt, verbatim (so `exec fix --json` sends "fix --json").

use log10_kernel::catalog::Rule;
use log10_proto::{Exposure, Mode};
use std::path::PathBuf;

pub const HELP: &str = "log10: agent\n\n\
USAGE:\n  log10 [--model NAME] [--workspace DIR] [--home DIR] [--mode MODE] [--tools PAT=EXPOSURE]... [--mcp FILE]   (terminal UI)\n  log10 exec [--model NAME] [--workspace DIR] [--json] [--dump-request] [--home DIR] [--mode MODE] [--tools PAT=EXPOSURE]... [--mcp FILE] [--] PROMPT...\n  \
log10 host --stdio [--home DIR] [--mode MODE] [--tools PAT=EXPOSURE]... [--mcp FILE]\n  log10 --help | --version\n\n\
MODE: read-only (default) | auto | full-access. EXPOSURE: direct | deferred | hidden (PAT: * is any run\n  \
of characters; later rules win). --mcp FILE adds MCP servers for this process only.\n  \
--no-sandbox is a deprecated alias (exec: full-access; terminal UI and host: auto).\n\n\
With no command the terminal UI starts (Enter sends, Shift/Alt+Enter newline, /new /cancel /quit).\n\
exec runs one turn; exit 0 done, 1 failed, 130 cancelled (Ctrl-C once cancels, twice quits).\n\
host serves JSONL commands and events on stdin/stdout.\n\n\
SANDBOX: the OS sandbox is not wired in yet, so by default the model may only read files: it gets\n\
  no tool that writes or runs a command. --no-sandbox lets it write and run commands as your user,\n\
  with no OS boundary; use it only on a workspace you trust. The terminal UI and host then ask\n\
  before every write and command (an approval card, once). For exec the flag itself is your\n\
  consent for that run: every write and command runs without a question, and each is recorded\n\
  as an approval answered by --no-sandbox in the host log (session host-config).\n\n\
ENV: LOG10_PROVIDER (anthropic|openai-chat|openai-responses), LOG10_MODEL, LOG10_BASE_URL,\n  \
LOG10_API_KEY_ENV (name of the variable holding the key), LOG10_WINDOW (context tokens),\n  \
LOG10_EFFORT (reasoning effort sent to the model, e.g. low|medium|high; unset = provider default)\n\n\
HOME: --home DIR, else %LOCALAPPDATA%\\log10-agent (Windows) or $XDG_DATA_HOME/log10-agent. It holds\n  \
config.json (provider, base_url, model, api_key_env or key, effort; ENV above overrides it) and\n  \
keys/<id> (an API key file, owner-only; `key` names the id). Keys are never printed or logged.\n";

/// Options every command takes: `--mode`, `--tools PAT=EXPOSURE` (repeatable), `--mcp FILE`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Extra {
    pub mode: Option<Mode>,
    pub tools: Vec<Rule>,
    #[allow(dead_code, reason = "read by the MCP unit (U-D)")]
    pub mcp: Option<PathBuf>,
}

impl Extra {
    /// Reads `a` if it is one of the shared options; false if it is not.
    fn flag(&mut self, a: &str, it: &mut impl Iterator<Item = String>) -> Result<bool, String> {
        match a {
            "--mode" => self.mode = Some(mode_word(&value(it, a)?)?),
            "--tools" => self.tools.push(tool_rule(&value(it, a)?)?),
            "--mcp" => self.mcp = Some(value(it, a)?.into()),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// `--mode`, else what the deprecated `--no-sandbox` stood for, else read-only.
    pub fn resolve(&self, no_sandbox: bool, exec: bool) -> Mode {
        match (self.mode, no_sandbox, exec) {
            (Some(m), ..) => m,
            (None, true, true) => Mode::FullAccess,
            (None, true, false) => Mode::Auto,
            (None, false, _) => Mode::ReadOnly,
        }
    }
}

pub fn mode_word(w: &str) -> Result<Mode, String> {
    match w {
        "read-only" => Ok(Mode::ReadOnly),
        "auto" => Ok(Mode::Auto),
        "full-access" => Ok(Mode::FullAccess),
        _ => Err(format!(
            "unknown mode `{w}` (read-only, auto or full-access)"
        )),
    }
}

fn tool_rule(s: &str) -> Result<Rule, String> {
    let bad = || format!("--tools needs PATTERN=direct|deferred|hidden, got `{s}`");
    let (pattern, e) = s.rsplit_once('=').ok_or_else(bad)?;
    let exposure = match e {
        "direct" => Exposure::Direct,
        "deferred" => Exposure::Deferred,
        "hidden" => Exposure::Hidden,
        _ => return Err(bad()),
    };
    if pattern.is_empty() {
        return Err(bad());
    }
    Ok(Rule {
        pattern: pattern.into(),
        exposure,
    })
}

/// The notice for the deprecated `--no-sandbox`, naming the mode it now means.
pub fn deprecation(exec: bool) -> String {
    let m = if exec { "full-access" } else { "auto" };
    format!("log10: --no-sandbox is deprecated; use --mode {m}")
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Exec {
    pub model: Option<String>,
    pub workspace: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub json: bool,
    pub dump: bool,
    /// The human chose to run without an OS sandbox (`--no-sandbox`).
    pub no_sandbox: bool,
    pub extra: Extra,
    pub prompt: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tui {
    pub model: Option<String>,
    pub workspace: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub no_sandbox: bool,
    pub extra: Extra,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cmd {
    Help,
    Version,
    Tui(Tui),
    Exec(Exec),
    Host {
        home: Option<PathBuf>,
        no_sandbox: bool,
        extra: Extra,
    },
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Cmd, String> {
    let mut it = args.into_iter().peekable();
    match it.peek().map(String::as_str) {
        None => return Ok(Cmd::Tui(Tui::default())),
        Some(
            "--model" | "--workspace" | "--home" | "--no-sandbox" | "--mode" | "--tools" | "--mcp",
        ) => return tui(it),
        _ => {}
    }
    match it.next().as_deref() {
        Some("--help" | "-h") => Ok(Cmd::Help),
        Some("--version" | "-V") => Ok(Cmd::Version),
        Some("exec") => exec(it),
        Some("host") => host(it),
        Some(w) => Err(format!("unknown command `{w}` (try --help)")),
        None => Err("missing command (try --help)".into()),
    }
}

/// Options only: the first word is never a prompt, so anything else is an error.
fn tui(mut it: impl Iterator<Item = String>) -> Result<Cmd, String> {
    let mut o = Tui::default();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--model" => o.model = Some(value(&mut it, &a)?),
            "--workspace" => o.workspace = Some(value(&mut it, &a)?.into()),
            "--home" => o.home = Some(value(&mut it, &a)?.into()),
            "--no-sandbox" => o.no_sandbox = true,
            _ if o.extra.flag(&a, &mut it)? => {}
            _ => return Err(format!("unknown argument `{a}` (prompts go to `exec`)")),
        }
    }
    Ok(Cmd::Tui(o))
}

fn value(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn exec(mut it: impl Iterator<Item = String>) -> Result<Cmd, String> {
    let mut o = Exec::default();
    let mut words = Vec::new();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--" => {
                words.extend(it.by_ref());
            }
            "--model" => o.model = Some(value(&mut it, &a)?),
            "--workspace" => o.workspace = Some(value(&mut it, &a)?.into()),
            "--home" => o.home = Some(value(&mut it, &a)?.into()),
            "--json" => o.json = true,
            "--dump-request" => o.dump = true,
            "--no-sandbox" => o.no_sandbox = true,
            _ if o.extra.flag(&a, &mut it)? => {}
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

fn host(mut it: impl Iterator<Item = String>) -> Result<Cmd, String> {
    let (mut stdio, mut home, mut no_sandbox) = (false, None, false);
    let mut extra = Extra::default();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--stdio" => stdio = true,
            "--no-sandbox" => no_sandbox = true,
            "--home" => home = Some(value(&mut it, &a)?.into()),
            _ if extra.flag(&a, &mut it)? => {}
            _ => return Err(format!("unknown argument `{a}` for host")),
        }
    }
    if stdio {
        Ok(Cmd::Host {
            home,
            no_sandbox,
            extra,
        })
    } else {
        Err("host needs --stdio (no other transport yet)".into())
    }
}

#[cfg(test)]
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
        ];
        for (args, want) in rows {
            assert_eq!(prompt(args), want, "{args}");
        }
    }

    #[test]
    fn flags_are_read_before_the_prompt() {
        let Ok(Cmd::Exec(e)) =
            p("exec --model m --workspace w --home h --json --dump-request --no-sandbox hi")
        else {
            panic!("parse");
        };
        let want = Exec {
            model: Some("m".into()),
            workspace: Some("w".into()),
            home: Some("h".into()),
            json: true,
            dump: true,
            no_sandbox: true,
            extra: Extra::default(),
            prompt: "hi".into(),
        };
        assert_eq!(e, want);
    }

    #[test]
    fn errors() {
        let bad = [
            "run the tests",
            "--model m extra words",
            "--model",
            "exec",
            "exec --json",
            "exec --",
            "exec --bogus x",
            "exec --model",
            "host",
            "host --stdio extra",
            "host --bogus",
            "--bogus",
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
        assert_eq!(p(""), Ok(Cmd::Tui(Tui::default())));
        let want = Tui {
            model: Some("m".into()),
            workspace: Some("w".into()),
            home: None,
            no_sandbox: false,
            extra: Extra::default(),
        };
        assert_eq!(p("--model m --workspace w"), Ok(Cmd::Tui(want)));
        let unconfined = Tui {
            no_sandbox: true,
            ..Tui::default()
        };
        assert_eq!(p("--no-sandbox"), Ok(Cmd::Tui(unconfined)));
        assert_eq!(
            p("host --stdio --home h"),
            Ok(Cmd::Host {
                home: Some("h".into()),
                no_sandbox: false,
                extra: Extra::default(),
            })
        );
        assert_eq!(
            p("host --no-sandbox --stdio"),
            Ok(Cmd::Host {
                home: None,
                no_sandbox: true,
                extra: Extra::default(),
            })
        );
        // The flag is read only before the prompt; after it, it is prompt text.
        assert_eq!(prompt("exec fix --no-sandbox"), "fix --no-sandbox");
    }

    fn rule(pattern: &str, exposure: Exposure) -> Rule {
        Rule {
            pattern: pattern.into(),
            exposure,
        }
    }

    #[test]
    fn mode_tools_and_mcp_flags_on_every_command() {
        let want = Extra {
            mode: Some(Mode::Auto),
            tools: vec![
                rule("mcp__*", Exposure::Hidden),
                rule("grep", Exposure::Direct),
            ],
            mcp: Some("m.json".into()),
        };
        let flags = "--mode auto --tools mcp__*=hidden --tools grep=direct --mcp m.json";
        assert_eq!(
            p(flags),
            Ok(Cmd::Tui(Tui {
                extra: want,
                ..Tui::default()
            }))
        );
        let Ok(Cmd::Exec(e)) = p(&format!("exec {flags} hi")) else {
            panic!("exec");
        };
        assert_eq!(
            (e.extra.mode, e.extra.tools.len(), e.prompt.as_str()),
            (Some(Mode::Auto), 2, "hi")
        );
        let Ok(Cmd::Host { extra, .. }) = p(&format!("host --stdio {flags}")) else {
            panic!("host");
        };
        assert_eq!(extra.mcp, Some("m.json".into()));
        for (w, m) in [
            ("read-only", Mode::ReadOnly),
            ("auto", Mode::Auto),
            ("full-access", Mode::FullAccess),
        ] {
            assert_eq!(mode_word(w), Ok(m));
        }
        for bad in [
            "--mode",
            "--mode full",
            "--mode Auto",
            "--tools x",
            "--tools =hidden",
            "--tools x=shown",
            "--mcp",
            "exec --mode x hi",
            "host --stdio --tools x",
        ] {
            assert!(p(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn no_sandbox_is_an_alias_and_an_explicit_mode_wins() {
        let none = Extra::default();
        assert_eq!(none.resolve(false, true), Mode::ReadOnly);
        assert_eq!(none.resolve(false, false), Mode::ReadOnly);
        assert_eq!(none.resolve(true, true), Mode::FullAccess);
        assert_eq!(none.resolve(true, false), Mode::Auto);
        let ro = Extra {
            mode: Some(Mode::ReadOnly),
            ..Extra::default()
        };
        assert_eq!(ro.resolve(true, true), Mode::ReadOnly);
        assert!(deprecation(true).contains("--mode full-access"));
        assert!(deprecation(false).contains("--mode auto"));
    }
}
