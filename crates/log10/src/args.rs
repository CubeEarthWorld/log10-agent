//! Argument parsing with std only. The first word must be a known subcommand; it is never read
//! as a prompt. Options end at `--` or at the first positional word, and everything after that
//! is the prompt, verbatim (so `exec fix --json` sends "fix --json").

use std::path::PathBuf;

pub const HELP: &str = "log10: agent\n\n\
USAGE:\n  log10 [--model NAME] [--workspace DIR] [--home DIR] [--no-sandbox]   (terminal UI)\n  log10 exec [--model NAME] [--workspace DIR] [--json] [--dump-request] [--home DIR] [--no-sandbox] [--] PROMPT...\n  \
log10 host --stdio [--home DIR] [--no-sandbox]\n  log10 --help | --version\n\n\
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

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Exec {
    pub model: Option<String>,
    pub workspace: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub json: bool,
    pub dump: bool,
    /// The human chose to run without an OS sandbox (`--no-sandbox`).
    pub no_sandbox: bool,
    pub prompt: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tui {
    pub model: Option<String>,
    pub workspace: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub no_sandbox: bool,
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
    },
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Cmd, String> {
    let mut it = args.into_iter().peekable();
    match it.peek().map(String::as_str) {
        None => return Ok(Cmd::Tui(Tui::default())),
        Some("--model" | "--workspace" | "--home" | "--no-sandbox") => return tui(it),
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
    while let Some(a) = it.next() {
        match a.as_str() {
            "--stdio" => stdio = true,
            "--no-sandbox" => no_sandbox = true,
            "--home" => home = Some(value(&mut it, &a)?.into()),
            _ => return Err(format!("unknown argument `{a}` for host")),
        }
    }
    if stdio {
        Ok(Cmd::Host { home, no_sandbox })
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
            })
        );
        assert_eq!(
            p("host --no-sandbox --stdio"),
            Ok(Cmd::Host {
                home: None,
                no_sandbox: true,
            })
        );
        // The flag is read only before the prompt; after it, it is prompt text.
        assert_eq!(prompt("exec fix --no-sandbox"), "fix --no-sandbox");
    }
}
