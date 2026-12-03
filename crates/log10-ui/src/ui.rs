//! Shared UI primitives (Lumen Blocks API/ARIA structure, styled via `tokens.css` & `components.css`).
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

impl IconName {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Close => "close",
            Self::Send => "send",
            Self::Stop => "stop",
            Self::Steer => "steer",
            Self::Settings => "settings",
            Self::Folder => "folder",
            Self::Plus => "plus",
            Self::Menu => "menu",
            Self::Fit => "fit",
            Self::ZoomIn => "zoom-in",
            Self::ZoomOut => "zoom-out",
            Self::Eye => "eye",
            Self::Check => "check",
            Self::Question => "question",
            Self::Pencil => "pencil",
            Self::Archive => "archive",
            Self::Restore => "restore",
            Self::Trash => "trash",
            Self::More => "more",
            Self::Lock => "lock",
            Self::Slash => "slash",
            Self::ChevronDown => "chevron-down",
            Self::PanelLeft => "panel-left",
            Self::Search => "search",
            Self::Terminal => "terminal",
            Self::Sparkles => "sparkles",
            Self::Paperclip => "paperclip",
        }
    }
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
        svg {
            class: "icon",
            "data-name": name.as_str(),
            view_box: "0 0 24 24",
            "aria-hidden": "true",
            path { d: shape(name) }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[allow(dead_code, reason = "Lumen Blocks button variants")]
pub(crate) enum ButtonVariant {
    #[default]
    Secondary,
    Primary,
    Ghost,
    Destructive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[allow(dead_code, reason = "Lumen Blocks button sizes")]
pub(crate) enum ButtonSize {
    #[default]
    Md,
    Sm,
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks Button component")]
pub(crate) fn Button(
    #[props(default)] variant: ButtonVariant,
    #[props(default)] size: ButtonSize,
    #[props(default)] disabled: bool,
    #[props(default)] busy: bool,
    #[props(default)] title: Option<String>,
    #[props(default)] class: &'static str,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    let kind = match variant {
        ButtonVariant::Primary => Some("primary"),
        ButtonVariant::Ghost => Some("quiet"),
        ButtonVariant::Destructive => Some("destructive"),
        ButtonVariant::Secondary => None,
    };
    let variant_attr = match variant {
        ButtonVariant::Primary => "default",
        ButtonVariant::Secondary => "outline",
        ButtonVariant::Ghost => "ghost",
        ButtonVariant::Destructive => "destructive",
    };
    let size_attr = match size {
        ButtonSize::Md => "md",
        ButtonSize::Sm => "sm",
    };
    let cls = if class.is_empty() {
        "btn".to_owned()
    } else {
        format!("btn {class}")
    };
    rsx! {
        button {
            class: "{cls}",
            r#type: "button",
            "data-slot": "button",
            "data-variant": variant_attr,
            "data-kind": kind,
            "data-size": size_attr,
            aria_busy: busy.then_some("true"),
            title: title.as_deref(),
            disabled: disabled || busy,
            onclick: move |e| onclick.call(e),
            if busy {
                span { class: "spinner", aria_hidden: "true" }
            }
            {children}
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
#[allow(dead_code, reason = "shared Lumen Blocks Input component")]
pub(crate) fn Input(
    value: String,
    aria_label: String,
    #[props(default)] placeholder: String,
    #[props(default = "text")] input_type: &'static str,
    #[props(default)] mono: bool,
    #[props(default)] disabled: bool,
    #[props(default)] autofocus: bool,
    #[props(default = "field-input")] class: &'static str,
    #[props(default)] oninput: Option<EventHandler<FormEvent>>,
    #[props(default)] onchange: Option<EventHandler<FormEvent>>,
    #[props(default)] onfocus: Option<EventHandler<FocusEvent>>,
    #[props(default)] onblur: Option<EventHandler<FocusEvent>>,
    #[props(default)] onkeydown: Option<EventHandler<KeyboardEvent>>,
) -> Element {
    rsx! {
        input {
            class: "{class}",
            "data-slot": "input",
            r#type: "{input_type}",
            "data-mono": mono.then_some("true"),
            aria_label: "{aria_label}",
            placeholder: "{placeholder}",
            value: "{value}",
            disabled: disabled,
            autofocus: autofocus,
            oninput: move |e| {
                if let Some(h) = &oninput {
                    h.call(e);
                }
            },
            onchange: move |e| {
                if let Some(h) = &onchange {
                    h.call(e);
                }
            },
            onfocus: move |e| {
                if let Some(h) = &onfocus {
                    h.call(e);
                }
            },
            onblur: move |e| {
                if let Some(h) = &onblur {
                    h.call(e);
                }
            },
            onkeydown: move |e| {
                if let Some(h) = &onkeydown {
                    h.call(e);
                }
            },
        }
    }
}

#[component]
#[allow(
    dead_code,
    reason = "shared custom Select component (reliable in WebView2 and browsers)"
)]
pub(crate) fn Select(
    aria_label: String,
    value: String,
    options: Vec<(String, String)>,
    #[props(default)] disabled: bool,
    onchange: EventHandler<String>,
) -> Element {
    let mut open = use_signal(|| false);
    let current_label = options
        .iter()
        .find(|(v, _)| *v == value)
        .map_or_else(|| value.clone(), |(_, l)| l.clone());
    rsx! {
        div { class: "select-wrap", "data-slot": "select",
            button {
                class: "select-trigger",
                r#type: "button",
                role: "combobox",
                aria_label: "{aria_label}",
                aria_expanded: open(),
                disabled: disabled,
                onclick: move |_| open.toggle(),
                span { class: "select-value", "{current_label}" }
                Icon { name: IconName::ChevronDown }
            }
            if open() {
                Popover {
                    panel_class: "composer-picker select-menu",
                    role: "listbox",
                    onclose: move |_| open.set(false),
                    for (opt_val, opt_label) in options {
                        {
                            let is_sel = opt_val == value;
                            let pick_val = opt_val.clone();
                            rsx! {
                                button {
                                    key: "{opt_val}",
                                    class: "choice",
                                    r#type: "button",
                                    role: "option",
                                    aria_selected: is_sel,
                                    "aria-current": is_sel.then_some("true"),
                                    onclick: move |_| {
                                        open.set(false);
                                        onchange.call(pick_val.clone());
                                    },
                                    span { class: "select-opt-label", "{opt_label}" }
                                    if is_sel {
                                        Icon { name: IconName::Check }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks Switch component")]
pub(crate) fn Switch(
    checked: bool,
    aria_label: String,
    #[props(default)] disabled: bool,
    onchange: EventHandler<bool>,
) -> Element {
    rsx! {
        button {
            class: "switch",
            r#type: "button",
            role: "switch",
            "data-slot": "switch",
            aria_checked: checked,
            aria_label: "{aria_label}",
            disabled: disabled,
            onclick: move |_| onchange.call(!checked),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[allow(dead_code, reason = "Lumen Blocks badge tones")]
pub(crate) enum BadgeTone {
    #[default]
    Neutral,
    Accent,
    Warn,
    Ok,
    Done,
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks Badge component")]
pub(crate) fn Badge(
    #[props(default)] tone: BadgeTone,
    #[props(default)] class: &'static str,
    children: Element,
) -> Element {
    let tone_attr = match tone {
        BadgeTone::Neutral => None,
        BadgeTone::Accent => Some("accent"),
        BadgeTone::Warn => Some("warn"),
        BadgeTone::Ok => Some("ok"),
        BadgeTone::Done => Some("done"),
    };
    let cls = if class.is_empty() {
        "badge".to_owned()
    } else {
        format!("badge {class}")
    };
    rsx! {
        span {
            class: "{cls}",
            "data-slot": "badge",
            "data-tone": tone_attr,
            {children}
        }
    }
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks Tabs container")]
pub(crate) fn Tabs(
    #[props(default = "segmented-tabs")] class: &'static str,
    #[props(default)] vertical: bool,
    children: Element,
) -> Element {
    rsx! {
        div {
            class: "{class}",
            role: "tablist",
            "data-slot": "tabs-list",
            "aria-orientation": vertical.then_some("vertical"),
            {children}
        }
    }
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks TabTrigger")]
pub(crate) fn TabTrigger(
    selected: bool,
    #[props(default = "segmented-tab")] class: &'static str,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    rsx! {
        button {
            class: "{class}",
            r#type: "button",
            role: "tab",
            "data-slot": "tabs-trigger",
            aria_selected: selected,
            onclick: move |e| onclick.call(e),
            {children}
        }
    }
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks Popover overlay")]
pub(crate) fn Popover(
    #[props(default = "composer-picker")] panel_class: &'static str,
    #[props(default = "dialog")] role: &'static str,
    onclose: EventHandler<()>,
    children: Element,
) -> Element {
    if let Some(ctx) = try_use_context::<crate::view::Ctx>() {
        let initial_gen = use_hook(|| *ctx.dismiss_popovers.peek());
        let initial_overlay = use_hook(|| *ctx.overlay.peek());
        use_effect(move || {
            let cur_gen = (ctx.dismiss_popovers)();
            let ov = (ctx.overlay)();
            if cur_gen != initial_gen || (ov != crate::view::Overlay::None && ov != initial_overlay)
            {
                onclose.call(());
            }
        });
    }
    rsx! {
        div {
            class: "menu-backdrop",
            "data-slot": "popover-backdrop",
            onclick: move |_| onclose.call(()),
        }
        div {
            class: "{panel_class}",
            role: "{role}",
            "data-slot": "popover-content",
            tabindex: -1,
            onmounted: move |e| {
                spawn(async move {
                    drop(e.set_focus(true).await);
                });
            },
            onkeydown: move |e: KeyboardEvent| {
                if e.key() == Key::Escape {
                    e.stop_propagation();
                    onclose.call(());
                }
            },
            {children}
        }
    }
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks Card container")]
pub(crate) fn Card(#[props(default = "card")] class: &'static str, children: Element) -> Element {
    rsx! {
        div { class: "{class}", "data-slot": "card", {children} }
    }
}

#[component]
#[allow(dead_code, reason = "shared Lumen Blocks Collapsible")]
pub(crate) fn Collapsible(
    title: String,
    #[props(default = "more")] class: &'static str,
    #[props(default)] open: bool,
    children: Element,
) -> Element {
    rsx! {
        details { class: "{class}", "data-slot": "collapsible", open: open,
            summary { "{title}" }
            {children}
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
