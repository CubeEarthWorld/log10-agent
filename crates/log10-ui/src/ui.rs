//! v1 UI primitives (shadcn/ui style, matching `components.css` and `screens/*.css`).
use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code, reason = "ported v1 icon set shared across views")]
pub(crate) enum IconName {
    Close,
    Send,
    Stop,
    Steer,
    Settings,
    Folder,
    Plus,
    Menu,
    Fit,
    ZoomIn,
    ZoomOut,
    Eye,
    Check,
    Question,
    Pencil,
    Archive,
    Restore,
    Trash,
    More,
    Lock,
    Slash,
    ChevronDown,
    PanelLeft,
    Search,
    Terminal,
    Sparkles,
    Paperclip,
}

fn shape(name: IconName) -> &'static str {
    match name {
        IconName::Close => "M6 6l12 12M18 6L6 18",
        IconName::Send => "M4 12l16-8-6 16-3-7-7-1z",
        IconName::Stop => "M7 7h10v10H7z",
        IconName::Steer => "M5 12h11M12 6l6 6-6 6",
        IconName::Settings => {
            "M12 9a3 3 0 100 6 3 3 0 000-6zM4 12h2M18 12h2M12 4v2M12 18v2M6.3 6.3l1.4 1.4M16.3 16.3l1.4 1.4M6.3 17.7l1.4-1.4M16.3 7.7l1.4-1.4"
        }
        IconName::Folder => "M3 7a2 2 0 012-2h4l2 2h8a2 2 0 012 2v8a2 2 0 01-2 2H5a2 2 0 01-2-2z",
        IconName::Plus => "M12 5v14M5 12h14",
        IconName::Menu => "M5 7h14M5 12h14M5 17h14",
        IconName::Fit => "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5",
        IconName::ZoomIn => {
            "M10.5 4a6.5 6.5 0 100 13 6.5 6.5 0 000-13zM15.5 15.5L20 20M8 10.5h5M10.5 8v5"
        }
        IconName::ZoomOut => "M10.5 4a6.5 6.5 0 100 13 6.5 6.5 0 000-13zM15.5 15.5L20 20M8 10.5h5",
        IconName::Eye => {
            "M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12zM12 9a3 3 0 100 6 3 3 0 000-6z"
        }
        IconName::Check => "M5 12.5l4.5 4.5L19 7",
        IconName::Question => {
            "M12 3a9 9 0 100 18 9 9 0 000-18zM9.5 9.5a2.5 2.5 0 115 0c0 1.5-2.5 2-2.5 3.5M12 17h.01"
        }
        IconName::Pencil => "M4 20l1-4L16 5l3 3L8 19zM14 7l3 3",
        IconName::Archive => "M4 5h16v4H4zM5 9v10h14V9M10 13h4",
        IconName::Restore => "M4 12a8 8 0 108-8M4 4v5h5",
        IconName::Trash => "M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13M10 11v6M14 11v6",
        IconName::More => "M6 12h.01M12 12h.01M18 12h.01",
        IconName::Lock => "M7 11V7a5 5 0 0110 0v4M5 11h14v10H5zM12 15v3",
        IconName::Slash => "M15.5 4L8.5 20",
        IconName::ChevronDown => "M6 9l6 6 6-6",
        IconName::PanelLeft => {
            "M4 5a2 2 0 012-2h12a2 2 0 012 2v14a2 2 0 01-2 2H6a2 2 0 01-2-2V5zM9 3v18"
        }
        IconName::Search => "M11 4a7 7 0 100 14 7 7 0 000-14zM20 20l-4.35-4.35",
        IconName::Terminal => "M4 17l6-5-6-5M12 19h8",
        IconName::Sparkles => {
            "M12 3l1.8 4.2L18 9l-4.2 1.8L12 15l-1.8-4.2L6 9l4.2-1.8L12 3zM19 15l.9 2.1L22 18l-2.1.9L19 21l-.9-2.1L16 18l2.1-.9L19 15z"
        }
        IconName::Paperclip => {
            "M21.44 11.05l-8.49 8.49a5.5 5.5 0 01-7.78-7.78l9.19-9.19a3.5 3.5 0 014.95 4.95l-8.49 8.48a1.5 1.5 0 01-2.12-2.12l7.78-7.78"
        }
    }
}

#[component]
pub(crate) fn Icon(name: IconName) -> Element {
    rsx! {
        svg { class: "icon", view_box: "0 0 24 24", "aria-hidden": "true",
            path { d: shape(name) }
        }
    }
}

#[component]
pub(crate) fn IconButton(
    icon: IconName,
    label: String,
    #[props(default)] primary: bool,
    #[props(default)] disabled: bool,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        button {
            class: "icon-btn",
            r#type: "button",
            "data-slot": "button",
            "data-size": "icon",
            "data-kind": if primary { "primary" } else { "quiet" },
            "data-variant": if primary { "default" } else { "ghost" },
            aria_label: "{label}",
            title: "{label}",
            disabled: disabled,
            onclick: move |e| onclick.call(e),
            Icon { name: icon }
        }
    }
}

#[component]
pub(crate) fn Modal(
    title: String,
    kind: &'static str,
    close_label: String,
    onclose: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        div { class: "modal-root", "data-slot": "dialog-overlay", "data-overlay-top": "true",
            button {
                class: "backdrop",
                r#type: "button",
                tabindex: -1,
                aria_label: "{close_label}",
                onclick: move |_| onclose.call(()),
            }
            div {
                class: "modal",
                "data-slot": "dialog-content",
                role: "dialog",
                aria_modal: "true",
                aria_label: "{title}",
                "data-kind": kind,
                header { class: "modal-header",
                    h2 { "{title}" }
                    IconButton {
                        icon: IconName::Close,
                        label: close_label.clone(),
                        onclick: move |_| onclose.call(()),
                    }
                }
                div { class: "modal-body", {children} }
            }
        }
    }
}
