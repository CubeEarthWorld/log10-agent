//! log10 command line (redesign). See spec/design.md §3.8 and spec/workplan.md W7.
#![forbid(unsafe_code)]

mod args;
mod exec;
mod tui;

use args::{Cmd, Exec};
use log10_host::actor::{HostCfg, start_tools};
use log10_host::config::{self, ConfiguredModel, ProviderConfig};
use log10_host::local_cell::LocalCell;
use log10_host::model::Format;
use log10_host::store::FsStore;
use log10_host::transport::serve_stdio;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use tokio::sync::mpsc::unbounded_channel;

/// Provider settings: environment variables over `home/config.json`. The key itself is read at
/// send time (from `cfg.api_key_env`, or the key file `key` names) and is never stored or printed.
struct Provider {
    format: Format,
    cfg: ProviderConfig,
    effort: Option<String>,
    home: Option<PathBuf>,
    key: Option<String>,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

impl Provider {
    fn model(self) -> Result<ConfiguredModel, String> {
        let m = ConfiguredModel::new(self.cfg);
        match (self.home, self.key) {
            (Some(h), Some(id)) => m.with_key_file(&h, &id),
            _ => Ok(m),
        }
    }

    fn params(&self) -> log10_host::session::Params {
        let mut p = exec::params(&self.cfg.model, window());
        p.settings.effort.clone_from(&self.effort);
        p
    }
}

/// `home` is where `config.json` and `keys/` live; `None` reads no file.
fn provider(model: Option<&str>, home: Option<&Path>) -> Result<Provider, String> {
    provider_in(model, home, &var)
}

fn provider_in(
    model: Option<&str>,
    home: Option<&Path>,
    var: &dyn Fn(&str) -> Option<String>,
) -> Result<Provider, String> {
    let file = home.map(config::load).transpose()?.unwrap_or_default();
    let kind = var("LOG10_PROVIDER").or(file.provider).ok_or(
        "set LOG10_PROVIDER (or \"provider\" in config.json) to anthropic, openai-chat or openai-responses",
    )?;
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
        k => return Err(format!("unknown provider `{k}`")),
    };
    let model = model
        .map(String::from)
        .or_else(|| var("LOG10_MODEL"))
        .or(file.model)
        .ok_or("set LOG10_MODEL or pass --model")?;
    // An env key name beats a key file; with neither set, the provider's usual variable is used.
    let env_key = var("LOG10_API_KEY_ENV");
    let key_file = file.key.filter(|_| env_key.is_none());
    let cfg = ProviderConfig {
        format: name.into(),
        base_url: var("LOG10_BASE_URL")
            .or(file.base_url)
            .unwrap_or_else(|| base.into()),
        model,
        api_key_env: env_key.or(file.api_key_env).unwrap_or_else(|| key.into()),
    };
    Ok(Provider {
        format,
        cfg,
        effort: var("LOG10_EFFORT").or(file.effort),
        home: home.map(Path::to_path_buf),
        key: key_file,
    })
}

/// `--home`, else `%LOCALAPPDATA%\log10-agent` / `$XDG_DATA_HOME/log10-agent`; never the old
/// app's `log10` folder. One process holds a home's writer lock, so concurrent runs (e.g. an
/// embedded host) need different homes.
fn home(flag: Option<&Path>) -> Result<PathBuf, String> {
    match flag {
        Some(h) => Ok(h.into()),
        None => default_home(cfg!(windows), &var)
            .ok_or_else(|| "no data directory found; pass --home DIR".into()),
    }
}

fn default_home(windows: bool, env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = if windows {
        env("LOCALAPPDATA").map(PathBuf::from)
    } else {
        env("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.map(|b| b.join("log10-agent"))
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

/// The lines a human who chose `--no-sandbox` sees at start.
fn warn(unconfined: bool, exec: bool) {
    if unconfined {
        writeln!(std::io::stderr(), "{}", exec::WARNING).ok();
        writeln!(std::io::stderr(), "{}", args::deprecation(exec)).ok();
    }
}

fn exec(o: &Exec, out: &mut impl Write) -> Result<i32, String> {
    let home = home(o.home.as_deref());
    let p = provider(o.model.as_deref(), home.as_deref().ok())?;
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
    let store = FsStore::open(home?).map_err(|e| e.to_string())?;
    warn(o.no_sandbox, true);
    let rt = runtime()?;
    let (tx, rx) = unbounded_channel();
    let job = exec::Job {
        o,
        store: Rc::new(store),
        params: p.params(),
        model: Rc::new(p.model()?),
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
    let home = home(o.home.as_deref())?;
    let p = provider(o.model.as_deref(), Some(&home))?;
    let dir = o.workspace.as_deref().unwrap_or(Path::new("."));
    let ws = std::path::absolute(dir).map_err(|e| e.to_string())?;
    if !ws.is_dir() {
        return Err(format!("not a directory: {}", ws.display()));
    }
    let store = FsStore::open(&home).map_err(|e| e.to_string())?;
    warn(o.no_sandbox, false);
    let rt = runtime()?;
    let job = tui::Job {
        store: Rc::new(store),
        params: p.params(),
        model_name: p.cfg.model.clone(),
        model: Rc::new(p.model()?),
        workspace: ws,
        home,
        no_sandbox: o.no_sandbox,
        mode: o.extra.resolve(o.no_sandbox, false),
        tools: o.extra.tools.clone(),
    };
    tokio::task::LocalSet::new().block_on(&rt, tui::run(job))
}

/// `host --stdio`. A conductor always holds the approval cards, which the client answers over the
/// protocol (with `--no-sandbox` every write and command waits for one).
fn host(flag: Option<&Path>, unconfined: bool, extra: &args::Extra) -> Result<i32, String> {
    let home = home(flag)?;
    let p = provider(None, Some(&home))?;
    let store = FsStore::open(&home).map_err(|e| e.to_string())?;
    warn(unconfined, false);
    let rt = runtime()?;
    let params = p.params();
    let model = Rc::new(p.model()?);
    tokio::task::LocalSet::new().block_on(&rt, async {
        let approver = Some(exec::approver(&home, &params));
        let sandbox = if unconfined {
            exec::SANDBOX_ASK
        } else {
            exec::SANDBOX_OFF
        };
        let cfg = HostCfg {
            store: Rc::new(store),
            model,
            make_cell: Box::new(|w: &Path| LocalCell::new(w)),
            builder: exec::with_tools(exec::builder(unconfined), &extra.tools),
            params,
            net: exec::NET.into(),
            sandbox: sandbox.into(),
            home: Some(home.clone()),
            mode: extra.resolve(unconfined, false),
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
        Ok(Cmd::Host {
            home,
            no_sandbox,
            extra,
        }) => host(home.as_deref(), no_sandbox, &extra),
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let d = exe
            .parent()
            .unwrap()
            .join(format!("home-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn default_home_is_not_the_old_apps_folder() {
        let w = default_home(true, &env(&[("LOCALAPPDATA", "/L")])).unwrap();
        assert_eq!(w, Path::new("/L").join("log10-agent"));
        let x = default_home(false, &env(&[("XDG_DATA_HOME", "/X"), ("HOME", "/h")])).unwrap();
        assert_eq!(x, Path::new("/X").join("log10-agent"));
        let h = default_home(false, &env(&[("HOME", "/h")])).unwrap();
        assert_eq!(h, Path::new("/h/.local/share/log10-agent"));
        assert!(default_home(true, &env(&[])).is_none());
    }

    #[test]
    fn writing_a_home_and_key_never_touches_the_old_folder() {
        let base = scratch("old");
        let b = base.display().to_string();
        let h = default_home(true, &env(&[("LOCALAPPDATA", &b)])).unwrap();
        FsStore::open(&h).unwrap();
        config::write_key(&h, "main", "sk-test").unwrap();
        std::fs::write(h.join("config.json"), "{}").unwrap();
        assert!(!base.join("log10").exists(), "old app folder was created");
        let names: Vec<_> = std::fs::read_dir(&base)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["log10-agent"]);
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn environment_beats_the_file_and_the_file_beats_defaults() {
        let home = scratch("prec");
        std::fs::write(
            home.join("config.json"),
            r#"{"provider":"openai-chat","base_url":"http://x/v1","model":"fm","key":"main","effort":"low"}"#,
        )
        .unwrap();
        let none = env(&[]);
        let p = provider_in(None, Some(&home), &none).unwrap();
        let got = (
            p.cfg.format.as_str(),
            p.cfg.base_url.as_str(),
            p.cfg.model.as_str(),
        );
        assert_eq!(got, ("chat", "http://x/v1", "fm"));
        assert_eq!(
            (p.key.as_deref(), p.effort.as_deref()),
            (Some("main"), Some("low"))
        );
        assert_eq!(p.params().settings.effort.as_deref(), Some("low"));
        // Environment beats the file, field by field; a key env name beats the key file.
        let e = env(&[
            ("LOG10_PROVIDER", "anthropic"),
            ("LOG10_MODEL", "em"),
            ("LOG10_BASE_URL", "http://e"),
            ("LOG10_API_KEY_ENV", "MY_KEY"),
            ("LOG10_EFFORT", "high"),
        ]);
        let p = provider_in(None, Some(&home), &e).unwrap();
        let got = (
            p.cfg.format.as_str(),
            p.cfg.base_url.as_str(),
            p.cfg.model.as_str(),
        );
        assert_eq!(got, ("anthropic", "http://e", "em"));
        assert_eq!(p.cfg.api_key_env, "MY_KEY");
        assert_eq!(
            (p.key.as_deref(), p.effort.as_deref()),
            (None, Some("high"))
        );
        // --model beats both.
        assert_eq!(
            provider_in(Some("cli"), Some(&home), &e).unwrap().cfg.model,
            "cli"
        );
        // No home: no file is read, and the missing provider is an error naming the setting.
        assert!(provider_in(Some("m"), None, &none).is_err());
        std::fs::remove_dir_all(&home).ok();
    }
}
