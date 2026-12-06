//! The window: tao + wry, the page from `log10://` under the CSP, page messages on IPC, Host
//! events from the link thread. Overload never closes the window: when the page falls behind,
//! queued deltas are dropped and the page resubscribes for snapshots (ui.md §5).
use crate::files::Writes;
use crate::gate::Gate;
use crate::link::{self, Out};
use crate::shell::Shell;
use crate::state::{self, Place};
use crate::{assets, report};
use log10_ui::msg::{Link, ToPage};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{WebContext, WebViewBuilder, http::Response};

enum Ev {
    Link(Out),
    Models(ToPage),
    Page(String),
}

fn app_page(url: &str) -> bool {
    matches!(
        url,
        "log10://localhost/index.html"
            | "http://log10.localhost/index.html"
            | "https://log10.localhost/index.html"
    )
}

/// `assets/logo.svg` as 64 x 64 RGBA: white lines, alpha = coverage. A light theme gets black lines.
fn icon(light: bool) -> Option<tao::window::Icon> {
    let mut rgba = include_bytes!("../assets/icon.rgba").to_vec();
    if light {
        for [r, g, b, _] in rgba.as_chunks_mut::<4>().0 {
            (*r, *g, *b) = (0, 0, 0);
        }
    }
    tao::window::Icon::from_rgba(rgba, 64, 64).ok()
}

fn place(window: &tao::window::Window) -> Place {
    let size = window.inner_size();
    let pos = window.outer_position().unwrap_or_default();
    Place {
        x: pos.x,
        y: pos.y,
        w: size.width,
        h: size.height,
        maximized: window.is_maximized(),
    }
}

fn restore(window: &tao::window::Window, p: Place) {
    if p.w < 320 || p.h < 240 {
        return;
    }
    window.set_inner_size(tao::dpi::PhysicalSize::new(p.w, p.h));
    // A place on a monitor that is gone would open the window off-screen.
    let on_screen = window.available_monitors().any(|m| {
        let (o, s) = (m.position(), m.size());
        let w = i32::try_from(s.width).unwrap_or(i32::MAX);
        let h = i32::try_from(s.height).unwrap_or(i32::MAX);
        (o.x..o.x.saturating_add(w)).contains(&p.x) && (o.y..o.y.saturating_add(h)).contains(&p.y)
    });
    if on_screen {
        window.set_outer_position(tao::dpi::PhysicalPosition::new(p.x, p.y));
    }
    window.set_maximized(p.maximized);
}

pub(crate) fn run(home: PathBuf, explicit_home: bool) -> Result<(), String> {
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let state_path = state::path(&home);
    let gui = state::load(&state_path);
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("log10")
        .with_inner_size(tao::dpi::LogicalSize::new(1280.0, 800.0))
        .build(&event_loop)
        .map_err(|e| e.to_string())?;
    window.set_window_icon(icon(window.theme() == tao::window::Theme::Light));
    if let Some(p) = gui.window {
        restore(&window, p);
    }
    let proxy = event_loop.create_proxy();
    let host = link::start(home.clone(), explicit_home, move |out| {
        proxy.send_event(Ev::Link(out)).ok();
    })?;
    let workspace = std::env::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let proxy_folder = event_loop.create_proxy();
    let async_tx: Option<Arc<dyn Fn(ToPage) + Send + Sync>> = Some(Arc::new(move |msg| {
        proxy_folder.send_event(Ev::Models(msg)).ok();
    }));
    let mut shell = Shell {
        queue: VecDeque::new(),
        in_flight: 0,
        ready: false,
        link: Link::Connecting,
        gate: Gate::default(),
        nonces: 0,
        answers: 0,
        host: host.clone(),
        quiet: Default::default(),
        async_tx,
        gui,
        state_path,
        workspace,
        home: home.clone(),
        writes: Writes::desktop(),
        alert: false,
        artifacts: crate::artifacts::Artifacts::desktop(home.clone(), host.clone()),
    };
    let artifacts = shell.artifacts.clone();
    let user_css = home.join("theme.css");
    let mut context = WebContext::new(Some(home.join("gui-webview")));
    let ipc = event_loop.create_proxy();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("log10://localhost/index.html")
        .with_navigation_handler(|url| app_page(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_custom_protocol("log10".into(), move |_, req| {
            let path = req.uri().path().trim_start_matches('/');
            // The person's theme file (ui.md §5 "カスタマイズ"): tokens only, under the same CSP.
            let user = (path == "user.css")
                .then(|| std::fs::read(&user_css).ok())
                .flatten()
                .filter(|b| b.len() <= 256 * 1024);
            let body: Option<Cow<'static, [u8]>> = match user {
                Some(b) => Some(Cow::Owned(b)),
                None if path == "user.css" => Some(Cow::Borrowed(b"")),
                None => (req.method() == "GET")
                    .then(|| assets::get(path))
                    .flatten()
                    .map(Cow::Borrowed),
            };
            let mut res = Response::builder()
                .status(if body.is_some() { 200 } else { 404 })
                .header("Content-Security-Policy", assets::CSP)
                .header("X-Content-Type-Options", "nosniff")
                .header("Cache-Control", "no-store");
            if body.is_some() {
                res = res.header("Content-Type", assets::mime(path));
            }
            let body = body.unwrap_or(Cow::Borrowed(b"Not found"));
            res.body(body)
                .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"Internal error".as_slice())))
        })
        .with_custom_protocol(crate::artifacts::SCHEME.into(), move |_, req| {
            artifacts.serve(&req)
        })
        .with_ipc_handler(move |req| {
            if !app_page(&req.uri().to_string()) {
                report("IPC refused: foreign frame origin");
                return;
            }
            ipc.send_event(Ev::Page(req.body().clone())).ok();
        });
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        // The first flag is wry's default, which setting any arguments replaces.
        builder
            .with_additional_browser_args(format!(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                 --in-process-gpu --js-flags=--max-lazy --disable-background-networking \
                 --disable-component-update {}",
                crate::artifacts::BROWSER_ARGS
            ))
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
    };
    let webview = builder.build(&window).map_err(|e| e.to_string())?;
    let mut minimized = false;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let _keep = &context;
        let now = Instant::now();
        match event {
            Event::UserEvent(Ev::Page(json)) => shell.page(&json, now),
            Event::UserEvent(Ev::Models(msg)) => shell.push(msg),
            Event::UserEvent(Ev::Link(out)) => {
                shell.host_event(out, now);
                if std::mem::take(&mut shell.alert) && !window.is_focused() {
                    window.request_user_attention(Some(
                        tao::window::UserAttentionType::Informational,
                    ));
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } if window.is_minimized() != minimized => {
                minimized = !minimized;
                #[cfg(windows)]
                {
                    use wry::WebViewExtWindows;
                    let level = if minimized {
                        wry::MemoryUsageLevel::Low
                    } else {
                        wry::MemoryUsageLevel::Normal
                    };
                    webview.set_memory_usage_level(level).ok();
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                shell.gui.window = Some(place(&window));
                shell.save();
                *flow = ControlFlow::Exit;
                return;
            }
            _ => {}
        }
        shell.flush_with(|json| {
            let Ok(arg) = serde_json::to_string(json) else {
                return false;
            };
            match webview.evaluate_script(&format!("log10_recv({arg})")) {
                Ok(()) => true,
                Err(e) => {
                    report(&format!("page: {e}"));
                    false
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::icon;

    #[test]
    fn the_window_icon_is_a_valid_64_px_image_in_both_themes() {
        assert!(icon(false).is_some());
        assert!(icon(true).is_some());
    }
}
