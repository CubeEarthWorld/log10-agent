//! Variant A page. The VirtualDom lives here, in the webview; the Host only sees JSON text.
use dioxus::prelude::*;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use g0_ui::{Down, Fake, Row, Screen, Up, apply};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// boot.js: to the Host pipe (wry IPC) or, in a plain browser, the console.
    fn g0post(json: &str);
    /// boot.js: records the first paint and, if asked, runs the keystroke harness.
    fn g0loaded(bench: bool);
}

thread_local! {
    static INBOX: RefCell<(Option<UnboundedSender<String>>, Option<UnboundedReceiver<String>>)> = {
        let (tx, rx) = unbounded();
        RefCell::new((Some(tx), Some(rx)))
    };
    static FAKE: RefCell<Fake> = RefCell::new(Fake::default());
}

/// The Host calls this (through `evaluate_script`) with one JSON message.
#[wasm_bindgen]
pub fn g0_recv(json: String) {
    INBOX.with_borrow(|(tx, _)| tx.as_ref().map(|tx| tx.unbounded_send(json)));
}

/// A plain browser has no Host: boot.js starts this stand-in, which feeds the same inbox.
#[wasm_bindgen]
pub fn g0_fake_start() {
    let rows = FAKE.with_borrow_mut(Fake::snapshot);
    g0_recv(to_json(&Down::Init { bench: false }));
    g0_recv(to_json(&Down::Rows { rows }));
}

#[wasm_bindgen]
pub fn g0_fake_tick() {
    let rows = FAKE.with_borrow_mut(Fake::tick);
    g0_recv(to_json(&Down::Rows { rows }));
}

fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn main() {
    dioxus::launch(App);
}

#[component]
fn App() -> Element {
    let mut rows = use_signal(Vec::<Row>::new);
    let mut bench = use_signal(|| false);
    use_hook(move || {
        let rx = INBOX.with_borrow_mut(|(_, rx)| rx.take());
        spawn(async move {
            use futures_util::StreamExt;
            let Some(mut rx) = rx else { return };
            while let Some(json) = rx.next().await {
                // Untrusted text at the pipe boundary: a bad message is dropped, not fatal.
                match serde_json::from_str::<Down>(&json) {
                    Ok(Down::Init { bench: b }) => bench.set(b),
                    Ok(Down::Rows { rows: r }) => rows.with_mut(|v| apply(v, r)),
                    Err(e) => g0post(&format!(r#"{{"t":"Fault","error":{:?}}}"#, e.to_string())),
                }
            }
        });
        g0post(&to_json(&Up::Ready));
    });
    rsx! {
        Screen {
            rows,
            on_up: move |u: Up| {
                if matches!(u, Up::Loaded) {
                    g0loaded(bench());
                }
                g0post(&to_json(&u));
            },
        }
    }
}
