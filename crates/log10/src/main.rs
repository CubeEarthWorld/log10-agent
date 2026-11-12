//! log10 command line (redesign). See spec/design.md §3.8 and spec/workplan.md W7.
#![forbid(unsafe_code)]

mod args;
mod exec;
mod tui;

use args::{Cmd, Exec};
use log10_host::actor::{HostCfg, start_tools};
use log10_host::config::{ConfiguredModel, ProviderConfig};
use log10_host::local_cell::LocalCell;
use log10_host::model::Format;
use log10_host::store::FsStore;
use log10_host::transport::serve_stdio;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use tokio::sync::mpsc::unbounded_channel;

/// Provider settings from the environment. The key itself is read at send time from the
/// variable named in `cfg.api_key_env` and is never stored or printed.
struct Provider {
    format: Format,
    cfg: ProviderConfig,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn provider(model: Option<&str>) -> Result<Provider, String> {
    let kind = var("LOG10_PROVIDER")
        .ok_or("set LOG10_PROVIDER to anthropic, openai-chat or openai-responses")?;
    let openai = "https://api.openai.com/v1";
    let (format, name, base, key) = match kind.as_str() {
        "anthropic" => (
            Format::Anthropic,
            "anthropic",
            "https://api.anthropic.com/v1",
            "ANTHROPIC_API_KEY",
        ),
        "openai-chat" => (Format::Chat, "chat", openai, "OPENAI_API_KEY"),
        "openai-responses" => (Format::Responses, "responses", openai, "OPENAI_API_KEY"),
        k => return Err(format!("unknown LOG10_PROVIDER `{k}`")),
    };
    let model = model
        .map(String::from)
        .or_else(|| var("LOG10_MODEL"))
        .ok_or("set LOG10_MODEL or pass --model")?;
    let cfg = ProviderConfig {
        format: name.into(),
        base_url: var("LOG10_BASE_URL").unwrap_or_else(|| base.into()),
        model,
        api_key_env: var("LOG10_API_KEY_ENV").unwrap_or_else(|| key.into()),
    };
    Ok(Provider { format, cfg })
}

/// `--home`, else `%LOCALAPPDATA%\log10` / `$XDG_DATA_HOME/log10`. One process holds a
/// home's writer lock, so concurrent runs (e.g. an embedded host) need different homes.
fn home(flag: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(h) = flag {
        return Ok(h.into());
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA").map(PathBuf::from)
    } else {
        let share = |h: String| PathBuf::from(h).join(".local/share");
        var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| var("HOME").map(share))
    };
    base.map(|b| b.join("log10"))
        .ok_or_else(|| "no data directory found; pass --home DIR".into())
}

fn window() -> u64 {
    var("LOG10_WINDOW")
        .and_then(|w| w.parse().ok())
        .unwrap_or(200_000)
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    let mut b = tokio::runtime::Builder::new_current_thread();
    b.enable_all().build().map_err(|e| e.to_string())
}

/// The one line a human who chose `--no-sandbox` sees at start.
fn warn(unconfined: bool) {
    if unconfined {
        writeln!(std::io::stderr(), "{}", exec::WARNING).ok();
    }
}

fn exec(o: &Exec, out: &mut impl Write) -> Result<i32, String> {
    let p = provider(o.model.as_deref())?;
    let dir = o.workspace.as_deref().unwrap_or(Path::new("."));
    let ws = std::path::absolute(dir).map_err(|e| e.to_string())?;
    if !ws.is_dir() {
        return Err(format!("not a directory: {}", ws.display()));
    }
    if o.dump {
        let body = exec::dump(o, p.format, &p.cfg.base_url, &p.cfg.model, &ws);
        writeln!(out, "{body}").map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let store = FsStore::open(home(o.home.as_deref())?).map_err(|e| e.to_string())?;
    warn(o.no_sandbox);
    let rt = runtime()?;
    let (tx, rx) = unbounded_channel();
    let job = exec::Job {
        o,
        store: Rc::new(store),
        params: exec::params(&p.cfg.model, window()),
        model: Rc::new(ConfiguredModel::new(p.cfg)),
        workspace: &ws,
        tty: std::io::stdout().is_terminal(),
    };
    Ok(tokio::task::LocalSet::new().block_on(&rt, async {
        tokio::task::spawn_local(async move {
            while tokio::signal::ctrl_c().await.is_ok() && tx.send(()).is_ok() {}
        });
        exec::run(job, out, rx).await
    }))
}

fn tui(o: &args::Tui) -> Result<i32, String> {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err("the terminal UI needs a terminal (use `exec` in scripts)".into());
    }
    let p = provider(o.model.as_deref())?;
    let dir = o.workspace.as_deref().unwrap_or(Path::new("."));
    let ws = std::path::absolute(dir).map_err(|e| e.to_string())?;
    if !ws.is_dir() {
        return Err(format!("not a directory: {}", ws.display()));
    }
    let home = home(o.home.as_deref())?;
    let store = FsStore::open(&home).map_err(|e| e.to_string())?;
    warn(o.no_sandbox);
    let rt = runtime()?;
    let job = tui::Job {
        store: Rc::new(store),
        params: exec::params(&p.cfg.model, window()),
        model_name: p.cfg.model.clone(),
        model: Rc::new(ConfiguredModel::new(p.cfg)),
        workspace: ws,
        home,
        no_sandbox: o.no_sandbox,
    };
    tokio::task::LocalSet::new().block_on(&rt, tui::run(job))
}

/// `host --stdio`. With `--no-sandbox` a conductor holds the approval cards, which the client
/// answers over the protocol (every write and command waits for one).
fn host(flag: Option<&Path>, unconfined: bool) -> Result<i32, String> {
    let p = provider(None)?;
    let home = home(flag)?;
    let store = FsStore::open(&home).map_err(|e| e.to_string())?;
    warn(unconfined);
    let rt = runtime()?;
    tokio::task::LocalSet::new().block_on(&rt, async {
        let params = exec::params(&p.cfg.model, window());
        let approver = unconfined.then(|| exec::approver(&home, &params));
        let sandbox = if unconfined {
            exec::SANDBOX_ASK
        } else {
            exec::SANDBOX_OFF
        };
        let cfg = HostCfg {
            store: Rc::new(store),
            model: Rc::new(ConfiguredModel::new(p.cfg.clone())),
            make_cell: Box::new(|w: &Path| LocalCell::new(w)),
            builder: exec::builder(unconfined),
            params,
            net: exec::NET.into(),
            sandbox: sandbox.into(),
        };
        serve_stdio(&start_tools(cfg, approver, exec::tooling(None)), 256).await;
    });
    Ok(0)
}

fn say(out: &mut impl Write, s: String) -> Result<i32, String> {
    writeln!(out, "{s}").map(|()| 0).map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let mut out = std::io::stdout().lock();
    let ran = match args::parse(std::env::args().skip(1)) {
        Ok(Cmd::Help) => say(&mut out, args::HELP.into()),
        Ok(Cmd::Version) => say(&mut out, format!("log10 {}", env!("CARGO_PKG_VERSION"))),
        Ok(Cmd::Tui(o)) => tui(&o),
        Ok(Cmd::Exec(o)) => exec(&o, &mut out),
        Ok(Cmd::Host { home, no_sandbox }) => host(home.as_deref(), no_sandbox),
        Err(e) => {
            writeln!(std::io::stderr(), "log10: {e}").ok();
            return ExitCode::from(2);
        }
    };
    match ran {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(e) => {
            writeln!(std::io::stderr(), "log10: {e}").ok();
            ExitCode::from(1)
        }
    }
}
