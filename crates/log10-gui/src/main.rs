//! log10 desktop shell (ui.md §5, workplan G1): a window, a webview running the screen
//! (`log10-ui`, Dioxus in WASM), the CSP, the pipe to the resident Host, the approval gate and
//! gui-state. The shell holds no screen state and computes nothing for the screen.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod assets;
#[path = "../../log10-host/src/db.rs"]
#[allow(dead_code, reason = "shared DB module with log10-host")]
mod db;
mod files;
mod gate;
mod link;
#[cfg_attr(
    not(any(windows, target_os = "linux")),
    allow(dead_code, reason = "used by window")
)]
mod models;
mod state;
#[cfg(any(windows, target_os = "linux"))]
mod window;

use std::path::PathBuf;

const USAGE: &str = "usage: log10-gui [--home DIR] | log10-gui --export DIR";

/// The one error line of a failed start (the window subsystem has no console; a terminal sees it).
pub(crate) fn report(error: &str) {
    use std::io::Write;
    writeln!(std::io::stderr(), "log10 GUI: {error}").ok();
}

enum Args {
    Run { home: Option<PathBuf> },
    Export(PathBuf),
}

fn args(a: &[String]) -> Result<Args, String> {
    match a {
        [] => Ok(Args::Run { home: None }),
        [f, d] if f == "--home" && !d.is_empty() => Ok(Args::Run {
            home: Some(d.into()),
        }),
        [f, d] if f == "--export" && !d.is_empty() => Ok(Args::Export(d.into())),
        _ => Err(USAGE.into()),
    }
}

/// `%LOCALAPPDATA%\log10-agent` / `$XDG_DATA_HOME/log10-agent`, the same home as `log10`.
fn default_home() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    base.map(|b| b.join("log10-agent"))
        .ok_or_else(|| "no data folder (LOCALAPPDATA / XDG_DATA_HOME / HOME)".into())
}

/// Writes the page's files to `dir`, to open the same screen in a plain browser.
fn export(dir: &std::path::Path) -> Result<(), String> {
    for (name, bytes) in assets::all() {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, bytes).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let result = args(&a).and_then(|a| match a {
        Args::Export(dir) => export(&dir),
        Args::Run { home } => run(home),
    });
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            report(&e);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn run(home: Option<PathBuf>) -> Result<(), String> {
    let explicit = home.is_some();
    let home = match home {
        Some(h) => h,
        None => default_home()?,
    };
    window::run(home, explicit)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run(_: Option<PathBuf>) -> Result<(), String> {
    Err("log10-gui supports Windows and Linux".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_home_or_export_only() {
        assert!(matches!(args(&[]), Ok(Args::Run { home: None })));
        assert!(matches!(
            args(&["--home".into(), "x".into()]),
            Ok(Args::Run { home: Some(_) })
        ));
        assert!(matches!(
            args(&["--export".into(), "d".into()]),
            Ok(Args::Export(_))
        ));
        assert!(args(&["--home".into()]).is_err());
        assert!(args(&["--workspace".into(), "x".into()]).is_err());
        if let Ok(dir) = default_home() {
            assert!(dir.ends_with("log10-agent"));
        }
    }
}
