//! Draws the fixed Markdown node tree (`md`). Only these elements exist; a link is a button that
//! asks first and then opens the default browser through the shell.
use super::post;
use crate::md::{Align, Kind, Node, parse};
use crate::msg::FromPage;
use crate::prefs::t;
use dioxus::prelude::*;

#[component]
pub(crate) fn Markdown(text: String) -> Element {
    let nodes = parse(&text);
    rsx! {
        div { class: "markdown selectable", {nodes.iter().map(node)} }
    }
}

fn kids(k: &[Node]) -> Element {
    rsx! { {k.iter().map(node)} }
}

fn node(n: &Node) -> Element {
    match n {
        Node::Text(s) => rsx! { "{s}" },
        Node::Code(s) => rsx! { code { "{s}" } },
        Node::Break => rsx! { br {} },
        Node::Rule => rsx! { hr {} },
        Node::Check(done) => rsx! {
            span { class: "markdown-check", {if *done { "☑ " } else { "☐ " }} }
        },
        Node::Link { url, kids: k } => rsx! { Link { url: url.clone(), label: kids(k) } },
        Node::El(kind, k) => {
            let c = kids(k);
            match kind {
                Kind::P => rsx! { p { {c} } },
                Kind::H(1) => rsx! { h1 { {c} } },
                Kind::H(2) => rsx! { h2 { {c} } },
                Kind::H(3) => rsx! { h3 { {c} } },
                Kind::H(_) => rsx! { h4 { {c} } },
                Kind::Quote => rsx! { blockquote { {c} } },
                Kind::Pre => rsx! { pre { code { {c} } } },
                Kind::Ol(start) => rsx! { ol { start: "{start}", {c} } },
                Kind::Ul => rsx! { ul { {c} } },
                Kind::Li => rsx! { li { {c} } },
                Kind::Em => rsx! { em { {c} } },
                Kind::Strong => rsx! { strong { {c} } },
                Kind::Del => rsx! { del { {c} } },
                Kind::Table => rsx! { div { class: "markdown-table", table { {c} } } },
                Kind::Head => rsx! { thead { tr { {c} } } },
                Kind::Row => rsx! { tr { {c} } },
                Kind::Cell { header, align } => {
                    let a = match align {
                        Align::Left => "left",
                        Align::Center => "center",
                        Align::Right => "right",
                        Align::Start => "start",
                    };
                    if *header {
                        rsx! { th { scope: "col", text_align: a, {c} } }
                    } else {
                        rsx! { td { text_align: a, {c} } }
                    }
                }
                Kind::Plain => c,
            }
        }
    }
}

/// A link: its text, and on press the URL with "開く" (ui.md §5: links ask before they open).
#[component]
fn Link(url: String, label: Element) -> Element {
    let mut asking = use_signal(|| false);
    let web = url.starts_with("https://") || url.starts_with("http://");
    rsx! {
        span { class: "g-link-item",
            button { class: "btn", "data-kind": "quiet", onclick: move |_| asking.toggle(), {label} }
            if asking() {
                span { class: "hint",
                    " {url} "
                    if web {
                        button {
                            class: "btn",
                            onclick: {
                                let url = url.clone();
                                move |_| {
                                    post(&FromPage::Open { url: url.clone() });
                                    asking.set(false);
                                }
                            },
                            {t("ブラウザで開く")}
                        }
                    } else {
                        {t("（開けない種類のリンクです）")}
                    }
                }
            }
        }
    }
}
