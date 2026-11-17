//! Variant A shell: a window, a webview, embedded assets under a CSP, and JSON messages both ways.
//! `g0-a --export DIR` writes the same assets to DIR, for opening the page in a plain browser.
use g0_ui::{Down, Fake};
use std::borrow::Cow;
use std::io::Write;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{WebContext, WebViewBuilder, http::Response};

const ASSETS: &[(&str, &str, &[u8])] = &[
    ("index.html", "text/html; charset=utf-8", include_bytes!("../../a-web/static/index.html")),
    // boot.js + wasm-bindgen glue + snippets, bundled by build-a.ps1.
    ("boot.js", "text/javascript", include_bytes!("../../a-web/dist/boot.js")),
    ("harness.js", "text/javascript", g0_ui::HARNESS.as_bytes()),
    ("app.css", "text/css; charset=utf-8", g0_ui::CSS.as_bytes()),
    ("g0-web_bg.wasm", "application/wasm", include_bytes!("../../a-web/dist/g0-web_bg.wasm")),
];

enum Ev {
    Up(String),
    Tick,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, dir] = args.as_slice()
        && flag == "--export"
    {
        std::fs::create_dir_all(dir)?;
        for (name, _, bytes) in ASSETS {
            std::fs::write(std::path::Path::new(dir).join(name), bytes)?;
        }
        return Ok(());
    }
    let out = std::env::var_os("G0_OUT");
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("g0 A: Dioxus in WASM")
        .with_inner_size(tao::dpi::LogicalSize::new(1100.0, 800.0))
        .build(&event_loop)?;
    let exe_dir = std::env::current_exe()?.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let mut context = WebContext::new(Some(exe_dir.join("wv-a")));
    let proxy = event_loop.create_proxy();
    let ipc = proxy.clone();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("g0://localhost/index.html")
        .with_custom_protocol("g0".into(), |_, req| {
            let path = req.uri().path().trim_start_matches('/');
            let hit = ASSETS.iter().find(|(name, _, _)| *name == path);
            let mut res = Response::builder()
                .status(if hit.is_some() { 200 } else { 404 })
                .header("X-Content-Type-Options", "nosniff");
            if let Some((_, mime, _)) = hit {
                res = res.header("Content-Type", *mime);
            }
            let body = Cow::Borrowed(hit.map_or(&b""[..], |(_, _, b)| *b));
            res.body(body.clone()).unwrap_or_else(|_| Response::new(body))
        })
        .with_ipc_handler(move |req| {
            let _ = ipc.send_event(Ev::Up(req.body().clone()));
        });
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        // Same flags as the current log10-gui, so both variants start the same way.
        builder
            .with_additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                 --in-process-gpu --js-flags=--max-lazy --disable-background-networking \
                 --disable-component-update",
            )
            .with_default_context_menus(false)
    };
    let webview = builder.build(&window)?;
    let mut fake = Fake::default();
    let mut ticking = false;
    let send = |webview: &wry::WebView, down: &Down| {
        let json = serde_json::to_string(down).unwrap_or_default();
        let js = format!("g0recv({})", serde_json::to_string(&json).unwrap_or_default());
        if let Err(e) = webview.evaluate_script(&js) {
            eprintln!("g0-a: evaluate_script: {e}");
        }
    };
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let _keep = &context;
        match event {
            Event::UserEvent(Ev::Up(json)) => {
                let t = serde_json::from_str::<serde_json::Value>(&json)
                    .ok()
                    .and_then(|v| v.get("t").and_then(|t| t.as_str()).map(str::to_owned));
                match t.as_deref() {
                    Some("Ready") => {
                        send(&webview, &Down::Init { bench: out.is_some() });
                        send(&webview, &Down::Rows { rows: fake.snapshot() });
                        if !std::mem::replace(&mut ticking, true) {
                            let proxy = proxy.clone();
                            std::thread::spawn(move || {
                                while proxy.send_event(Ev::Tick).is_ok() {
                                    std::thread::sleep(std::time::Duration::from_millis(Fake::TICK_MS));
                                }
                            });
                        }
                    }
                    Some("Painted" | "Bench" | "Probe") => {
                        if let Some(path) = &out {
                            let file = std::fs::OpenOptions::new().create(true).append(true).open(path);
                            if let Err(e) = file.and_then(|mut f| writeln!(f, "{json}")) {
                                eprintln!("g0-a: {e}");
                            }
                        }
                    }
                    _ => eprintln!("g0-a up: {json}"),
                }
            }
            Event::UserEvent(Ev::Tick) => send(&webview, &Down::Rows { rows: fake.tick() }),
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
}
