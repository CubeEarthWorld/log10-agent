//! log10 desktop GUI: one Rust presentation model rendered by Dioxus inside a native WebView. The
//! Host is a separate process (`log10 host --stdio`) spoken to over log10-proto JSONL.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

#[cfg(any(windows, target_os = "linux"))]
mod app;
#[cfg(any(windows, target_os = "linux"))]
mod assets;
#[cfg(any(windows, target_os = "linux"))]
mod bridge;
#[cfg(any(windows, target_os = "linux"))]
mod compat;
#[cfg(any(windows, target_os = "linux"))]
mod contrib;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod i18n_tests;
#[cfg(any(windows, target_os = "linux"))]
mod layout;
#[cfg(any(windows, target_os = "linux"))]
mod licenses;
#[cfg(any(windows, target_os = "linux"))]
mod limits;
#[cfg(any(windows, target_os = "linux"))]
mod link;
#[cfg(any(windows, target_os = "linux"))]
mod native;
#[cfg(any(windows, target_os = "linux"))]
mod persist;
#[cfg(any(windows, target_os = "linux"))]
mod screens;
#[cfg(any(windows, target_os = "linux"))]
mod shell;
#[cfg(any(windows, target_os = "linux"))]
mod text;
#[cfg(any(windows, target_os = "linux"))]
mod theme;
#[cfg(any(windows, target_os = "linux"))]
mod ui;

#[cfg(any(windows, target_os = "linux"))]
fn main() -> std::process::ExitCode {
    match native::run(std::env::args().skip(1).collect()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            native::report(&error);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> Result<(), String> {
    Err("log10-gui supports Windows and Linux".into())
}
