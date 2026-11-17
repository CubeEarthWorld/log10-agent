//! Variant B: the same screen on stock dioxus-desktop. The fake Host runs as a task in this process.
use dioxus::desktop::{Config, WindowBuilder, tao::dpi::LogicalSize};
use dioxus::prelude::*;
use g0_ui::{Fake, Row, Screen, Up, apply};
use std::io::Write;

fn main() {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    let cfg = Config::new()
        .with_window(
            WindowBuilder::new()
                .with_title("g0 B: dioxus-desktop")
                .with_inner_size(LogicalSize::new(1100.0, 800.0)),
        )
        .with_menu(None)
        .with_data_directory(exe_dir.join("wv-b"))
        .with_custom_head(format!("<style>{}</style>", g0_ui::CSS))
        .with_disable_context_menu(true)
        // Same flags as the current log10-gui and variant A.
        .with_windows_browser_args(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
             --in-process-gpu --js-flags=--max-lazy --disable-background-networking \
             --disable-component-update",
        );
    dioxus::LaunchBuilder::desktop().with_cfg(cfg).launch(App);
}

fn record(json: &str) {
    if let Some(path) = std::env::var_os("G0_OUT") {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path);
        if let Err(e) = file.and_then(|mut f| writeln!(f, "{json}")) {
            eprintln!("g0-b: {e}");
        }
    }
}

#[component]
fn App() -> Element {
    let mut rows = use_signal(Vec::<Row>::new);
    use_hook(move || {
        spawn(async move {
            let mut fake = Fake::default();
            rows.set(fake.snapshot());
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(Fake::TICK_MS)).await;
                rows.with_mut(|v| apply(v, fake.tick()));
            }
        })
    });
    rsx! {
        Screen {
            rows,
            on_up: move |u: Up| {
                if matches!(u, Up::Loaded) {
                    spawn(async move {
                        let mut e = document::eval(&format!("{}\ng0paint(t => dioxus.send(t))", g0_ui::HARNESS));
                        if let Ok(at) = e.recv::<f64>().await {
                            record(&format!(r#"{{"t":"Painted","at":{at}}}"#));
                        }
                        if std::env::var_os("G0_OUT").is_some() {
                            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                            let mut e = document::eval("g0bench(r => dioxus.send(r))");
                            if let Ok(r) = e.recv::<serde_json::Value>().await {
                                record(&format!(r#"{{"t":"Bench","dom":{},"vis":{}}}"#, r["dom"], r["vis"]));
                            }
                            let mut e = document::eval("g0probe(r => dioxus.send(r))");
                            if let Ok(r) = e.recv::<serde_json::Value>().await {
                                record(&format!(r#"{{"t":"Probe","lost":{}}}"#, r["lost"]));
                            }
                        }
                    });
                } else {
                    eprintln!("g0-b up: {u:?}");
                }
            },
        }
    }
}
