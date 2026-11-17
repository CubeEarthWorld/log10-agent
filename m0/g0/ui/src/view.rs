//! The screen: list, approval card, composer. It renders what it is given and reports what the
//! person does; it computes no Host state.
use crate::{COMMANDS, ROWS, Row, Up, last_token, spans};
use dioxus::prelude::*;

const ROW_H: f64 = 28.0;
const OVERSCAN: usize = 6;

#[component]
pub fn Screen(rows: Signal<Vec<Row>>, on_up: EventHandler<Up>) -> Element {
    let mut loaded = use_signal(|| false);
    use_effect(move || {
        if rows.read().len() >= ROWS && !*loaded.peek() {
            loaded.set(true);
            on_up.call(Up::Loaded);
        }
    });
    rsx! {
        div { class: "shell g0", "data-theme": "light",
            List { rows }
            Card { on_up }
            Composer { on_up }
        }
    }
}

#[component]
fn List(rows: Signal<Vec<Row>>) -> Element {
    let mut top = use_signal(|| 0.0_f64);
    let mut view_h = use_signal(|| 1200.0_f64);
    let all = rows.read();
    let n = all.len();
    let first = ((top() / ROW_H) as usize).saturating_sub(OVERSCAN).min(n);
    let last = (((top() + view_h()) / ROW_H) as usize + OVERSCAN).min(n);
    rsx! {
        div {
            class: "g0-list",
            role: "list",
            onscroll: move |e| {
                top.set(e.data().scroll_top());
                view_h.set(f64::from(e.data().client_height()));
            },
            // Style properties, not a style attribute: they go through CSSOM, which a CSP without
            // 'unsafe-inline' allows.
            div { class: "g0-rows", height: "{n as f64 * ROW_H}px",
                for r in all[first..last].iter() {
                    div { key: "{r.id}", class: "g0-row", role: "listitem", top: "{f64::from(r.id) * ROW_H}px", "{r.text}" }
                }
            }
        }
    }
}

#[component]
fn Card(on_up: EventHandler<Up>) -> Element {
    let mut chosen = use_signal(|| None::<&'static str>);
    let choices = [
        ("once", "今回だけ許可", "approval-allow"),
        ("always", "常に許可", "btn"),
        ("deny", "拒否", "approval-deny"),
        ("explain", "説明を求める", "btn"),
    ];
    rsx! {
        div { class: "approval-card", role: "group", aria_label: "承認",
            p { class: "meta", "外部の内容を読んだ後です" }
            p { class: "approval-sentence", "cargo test -p log10-host を実行しますか" }
            div { class: "approval-actions",
                for (key, label, class) in choices {
                    button { class, aria_pressed: chosen() == Some(key),
                        onclick: move |_| {
                            chosen.set(Some(key));
                            on_up.call(Up::Decide { choice: key.into() });
                        },
                        "{label}"
                    }
                }
            }
            if let Some(k) = chosen() {
                p { class: "hint", "選んだ: {k}" }
            }
        }
    }
}

#[component]
fn Composer(on_up: EventHandler<Up>) -> Element {
    let mut text = use_signal(String::new);
    let mut pick = use_signal(|| 0_usize);
    let t = text.read().clone();
    let matches: Vec<&'static str> = match last_token(&t).strip_prefix('/') {
        Some(p) => COMMANDS.iter().copied().filter(|c| c.starts_with(p)).collect(),
        None => Vec::new(),
    };
    let open = !matches.is_empty();
    let sel = pick().min(matches.len().saturating_sub(1));
    let mut complete = move |name: &str| {
        text.with_mut(|t| {
            let cut = t.len() - last_token(t).len();
            t.truncate(cut);
            t.push('/');
            t.push_str(name);
            t.push(' ');
        });
        pick.set(0);
    };
    let keys = matches.clone();
    rsx! {
        div { class: "composer",
            if open {
                div { class: "composer-picker", role: "listbox",
                    for (i, c) in matches.into_iter().enumerate() {
                        div { key: "{c}", class: "tool-item", role: "option", aria_selected: i == sel,
                            "aria-current": i == sel,
                            onmousedown: move |e| e.prevent_default(),
                            onclick: move |_| complete(c),
                            code { "/{c}" }
                        }
                    }
                }
            }
            div { class: "g0-field",
                div { class: "mirror", aria_hidden: "true",
                    for (cmd, s) in spans(&t) {
                        span { class: if cmd { "cmd" }, "{s}" }
                    }
                }
                textarea {
                    rows: 3,
                    aria_label: "メッセージ",
                    placeholder: "メッセージ（/ で操作）",
                    value: "{t}",
                    oninput: move |e| {
                        text.set(e.value());
                        pick.set(0);
                    },
                    onkeydown: move |e| {
                        // The IME owns Enter and the arrows while it composes.
                        if e.is_composing() {
                            return;
                        }
                        let n = keys.len();
                        match e.key() {
                            Key::ArrowDown if open => {
                                e.prevent_default();
                                pick.set((sel + 1) % n);
                            }
                            Key::ArrowUp if open => {
                                e.prevent_default();
                                pick.set((sel + n - 1) % n);
                            }
                            Key::Tab if open => {
                                e.prevent_default();
                                complete(keys[sel]);
                            }
                            Key::Enter if !e.modifiers().shift() => {
                                e.prevent_default();
                                if open {
                                    complete(keys[sel]);
                                } else {
                                    let s = text.replace(String::new());
                                    if !s.trim().is_empty() {
                                        on_up.call(Up::Send { text: s });
                                    }
                                }
                            }
                            _ => {}
                        }
                    },
                }
            }
        }
    }
}
