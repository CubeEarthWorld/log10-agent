//! The split tree on screen (ui.md §5 "窓の考え方"): windows at the rectangles the layout engine
//! computes; tabs that move to another pane or a desktop edge by dragging (with a preview);
//! splitters that move by pointer and keyboard; and the fixed field column.
use super::command::CommandWindow;
use super::session::SessionWindow;
use super::viewer::ViewerWindow;
use super::{Ctx, Overlay, post};
use crate::contrib::{COMMAND, FIELD, SESSION, VIEWER, title, view_decls};
use crate::layout::{
    self, Axis, PaneGeom, PaneId, Rect, SplitGeom, SplitKey, SplitPath, ViewRef, Zone,
};
use crate::msg::FromPage;
use crate::prefs::t;
use crate::text::cut;
use dioxus::prelude::*;
use log10_proto::{Entry, Part, SessionId, Speaker, State, Topic};

#[derive(Clone, PartialEq)]
enum Drag {
    Split {
        path: SplitPath,
        axis: Axis,
        /// Pointer position and splitter value when the drag began.
        from: f64,
        value: f64,
    },
    Tab {
        view: ViewRef,
        pane: PaneId,
        at: (f64, f64),
        /// Where it would land now, and the preview of it.
        target: Option<(PaneId, Zone, Rect)>,
    },
}

fn along(axis: Axis, x: f64, y: f64) -> f64 {
    match axis {
        Axis::X => x,
        Axis::Y => y,
    }
}

#[component]
pub(super) fn Desk() -> Element {
    let ctx = use_context::<Ctx>();
    let mut drag = use_signal(|| None::<Drag>);
    let mut lay = layout::rects(&ctx.desk.read(), view_decls());
    let collapsed = *ctx.sidebar_collapsed.read() && drag.read().is_none();
    if collapsed
        && lay.panes.len() > 1
        && let Some(field) = lay
            .panes
            .iter()
            .find(|p| p.tabs.iter().any(|t| t.contrib == FIELD))
            .cloned()
    {
        let full_w = ctx.desk.read().bounds.w;
        if field.rect.x <= 2.0 {
            let x0 = field.rect.x + field.rect.w + 1.0;
            let scale = full_w / (full_w - x0).max(1.0);
            lay.panes.retain(|p| p.id != field.id);
            for p in &mut lay.panes {
                p.rect.x = ((p.rect.x - x0) * scale).max(0.0);
                p.rect.w *= scale;
            }
            lay.splits.retain(|s| {
                !(s.axis == Axis::X && (s.rect.x - (field.rect.x + field.rect.w)).abs() <= 2.0)
            });
            for s in &mut lay.splits {
                s.rect.x = ((s.rect.x - x0) * scale).max(0.0);
                if s.axis == Axis::Y {
                    s.rect.w *= scale;
                }
            }
        } else if (field.rect.x + field.rect.w - full_w).abs() <= 2.0 {
            let scale = full_w / (field.rect.x - 1.0).max(1.0);
            lay.panes.retain(|p| p.id != field.id);
            for p in &mut lay.panes {
                p.rect.x *= scale;
                p.rect.w *= scale;
            }
            lay.splits.retain(|s| {
                !(s.axis == Axis::X && (s.rect.x + s.rect.w - field.rect.x).abs() <= 2.0)
            });
            for s in &mut lay.splits {
                s.rect.x *= scale;
                if s.axis == Axis::Y {
                    s.rect.w *= scale;
                }
            }
        }
    }
    let moved = move |e: PointerEvent| {
        let p = e.client_coordinates();
        let reg = view_decls();
        match drag() {
            Some(Drag::Split {
                path,
                axis,
                from,
                value,
            }) => {
                let px = value + along(axis, p.x, p.y) - from;
                let res = layout::set_split(&ctx.desk.peek(), reg, &path, px);
                if let Ok(next) = res {
                    let mut desk = ctx.desk;
                    desk.set(next);
                }
            }
            Some(Drag::Tab { view, pane, at, .. }) => {
                // A drag starts after a few pixels; a click stays a click.
                if (p.x - at.0).abs() + (p.y - at.1).abs() < 6. {
                    return;
                }
                let d = ctx.desk.peek();
                let target = layout::hit(&d, reg, p.x, p.y, Some(pane)).and_then(|(to, zone)| {
                    layout::preview(&d, reg, to, zone).map(|r| (to, zone, r))
                });
                drop(d);
                drag.set(Some(Drag::Tab {
                    view,
                    pane,
                    at,
                    target,
                }));
            }
            None => {}
        }
    };
    let end = move |_: PointerEvent| match drag.take() {
        Some(Drag::Tab {
            view,
            target: Some((to, zone, _)),
            ..
        }) => {
            let res = layout::dock(&ctx.desk.peek(), view_decls(), &view, to, zone);
            match res {
                Ok(next) => ctx.set_desk(next),
                Err(e) => ctx.say(format!("{}: {e:?}", t("ここには置けません"))),
            }
        }
        Some(Drag::Split { .. }) => ctx.save(),
        _ => {}
    };
    let preview = match drag() {
        Some(Drag::Tab {
            target: Some((_, _, r)),
            ..
        }) => Some(r),
        _ => None,
    };
    rsx! {
        main {
            class: "desktop",
            "data-dragging": drag.read().is_some().then_some("true"),
            onpointermove: moved,
            onpointerup: end,
            onpointerleave: move |_| drag.set(None),
            for p in lay.panes {
                Window { key: "{p.id.0}", pane: p, drag }
            }
            for s in lay.splits {
                Splitter { key: "{s.path.to_attr()}", split: s, drag }
            }
            if let Some(r) = preview {
                div {
                    class: "snap-preview",
                    left: "{r.x}px",
                    top: "{r.y}px",
                    width: "{r.w}px",
                    height: "{r.h}px",
                    span { class: "snap-label", {t("ここに置く")} }
                }
            }
        }
    }
}

#[component]
fn Splitter(split: SplitGeom, drag: Signal<Option<Drag>>) -> Element {
    let ctx = use_context::<Ctx>();
    let r = split.rect;
    let (axis, orient) = match split.axis {
        Axis::X => ("x", "vertical"),
        Axis::Y => ("y", "horizontal"),
    };
    let (path, path2, sa, value) = (split.path.clone(), split.path, split.axis, split.value);
    rsx! {
        div {
            class: "splitter",
            role: "separator",
            tabindex: 0,
            aria_orientation: orient,
            aria_valuenow: "{value.round()}",
            aria_valuemin: "{split.min.round()}",
            aria_valuemax: "{split.max.round()}",
            "data-axis": axis,
            left: "{r.x}px",
            top: "{r.y}px",
            width: "{r.w}px",
            height: "{r.h}px",
            onpointerdown: move |e: PointerEvent| {
                let p = e.client_coordinates();
                drag.set(Some(Drag::Split { path: path.clone(), axis: sa, from: along(sa, p.x, p.y), value }));
            },
            onkeydown: move |e: KeyboardEvent| {
                let shift = e.modifiers().shift();
                let key = match (e.key(), sa) {
                    (Key::ArrowLeft, Axis::X) | (Key::ArrowUp, Axis::Y) if shift => SplitKey::SnapDec,
                    (Key::ArrowRight, Axis::X) | (Key::ArrowDown, Axis::Y) if shift => SplitKey::SnapInc,
                    (Key::ArrowLeft, Axis::X) | (Key::ArrowUp, Axis::Y) => SplitKey::Dec,
                    (Key::ArrowRight, Axis::X) | (Key::ArrowDown, Axis::Y) => SplitKey::Inc,
                    (Key::Home, _) => SplitKey::Min,
                    (Key::End, _) => SplitKey::Max,
                    _ => return,
                };
                e.prevent_default();
                let res = layout::step_split(&ctx.desk.peek(), view_decls(), &path2, key);
                if let Ok(next) = res {
                    ctx.set_desk(next);
                }
            },
        }
    }
}

pub(crate) fn session_title(ctx: &Ctx, id: &str) -> String {
    let slot_title = ctx
        .slot(&Topic::Session(SessionId(id.to_owned())))
        .and_then(|sl| match &sl.read().state {
            Some(State::Session(items)) => items.iter().find_map(|i| match &i.entry {
                Entry::Said {
                    speaker: Speaker::Operator { .. } | Speaker::Party { .. },
                    parts,
                    ..
                } => parts.iter().find_map(|p| match p {
                    Part::Text(s) if !s.trim().is_empty() && !s.trim_start().starts_with('/') => {
                        Some(s.split_whitespace().collect::<Vec<_>>().join(" "))
                    }
                    _ => None,
                }),
                _ => None,
            }),
            _ => None,
        });
    if let Some(t_) = slot_title
        && !t_.is_empty()
    {
        return t_;
    }
    if let Some(meta) = ctx.sessions.read().iter().find(|m| m.id == id)
        && !meta.title.trim().is_empty()
    {
        return meta.title.clone();
    }
    t("新しいチャット")
}

fn waiting_count(ctx: &Ctx) -> u32 {
    ctx.slot(&Topic::Attention)
        .map_or(0, |s| match &s.read().state {
            Some(State::Attention(c)) => c
                .iter()
                .flat_map(|c| c.instances.iter())
                .map(|i| i.count)
                .sum(),
            _ => 0,
        })
}

fn tab_title(
    ctx: &Ctx,
    v: &ViewRef,
    viewers: &std::collections::BTreeMap<String, super::Viewer>,
) -> String {
    match (&v.key, v.contrib) {
        (Some(k), SESSION) => cut(&session_title(ctx, k), 22),
        (None, SESSION) => t("新しいチャット"),
        (Some(k), VIEWER) => match viewers.get(&**k) {
            Some(super::Viewer::File { path, .. }) => {
                cut(path.rsplit('/').next().unwrap_or(path), 24)
            }
            Some(super::Viewer::Diff { .. }) => t("変更"),
            Some(super::Viewer::Result { .. }) => t("結果"),
            Some(super::Viewer::Browser { .. }) => t("ブラウザ"),
            Some(super::Viewer::Desktop) => t("デスクトップ"),
            Some(super::Viewer::Stats { .. }) => t("統計"),
            Some(super::Viewer::Artifact { path, .. }) => cut(crate::artifact::name(path), 24),
            None => t(title(VIEWER)),
        },
        _ => t(title(v.contrib)),
    }
}

#[component]
fn Window(pane: PaneGeom, drag: Signal<Option<Drag>>) -> Element {
    let ctx = use_context::<Ctx>();
    let Some(active) = pane.tabs.get(pane.active).cloned() else {
        return rsx! {};
    };
    let r = pane.rect;
    let closable = view_decls()
        .iter()
        .any(|d| d.id == active.contrib && d.closable);
    let id = pane.id;
    let shut = active.clone();
    let viewers = ctx.viewers.read().clone();
    let fixed = active.contrib == FIELD;
    let variant = if active.contrib == SESSION {
        "raised"
    } else {
        "quiet"
    };
    let collapsed = *ctx.sidebar_collapsed.read();
    let cmd_open = ctx.desk.read().views().iter().any(|v| v.contrib == COMMAND);
    let waiting = waiting_count(&ctx);
    rsx! {
        section {
            class: "window",
            "data-kind": active.contrib.0,
            "data-fixed": fixed.then_some("true"),
            "data-variant": variant,
            left: "{r.x}px",
            top: "{r.y}px",
            width: "{r.w}px",
            height: "{r.h}px",
            if !fixed {
            header { class: "window-header",
                if collapsed && r.x <= 2.0 {
                    crate::ui::IconButton {
                        icon: crate::ui::IconName::PanelLeft,
                        label: t("サイドバーを開閉"),
                        onclick: move |_| {
                            let mut c = ctx.sidebar_collapsed;
                            c.toggle();
                        },
                    }
                }
                div { class: "pane-tabs", role: "tablist",
                    for (i , tab) in pane.tabs.iter().cloned().enumerate() {
                        {
                            let tab_closable = view_decls()
                                .iter()
                                .any(|d| d.id == tab.contrib && d.closable);
                            let tab_shut = tab.clone();
                            let tab_name = tab_title(&ctx, &tab, &viewers);
                            rsx! {
                                button {
                                    key: "{i}",
                                    class: "tab",
                                    role: "tab",
                                    title: "{tab_name}",
                                    aria_selected: i == pane.active,
                                    onpointerdown: {
                                        let tab = tab.clone();
                                        move |e: PointerEvent| {
                                            // The field column stays fixed at its edge.
                                            if tab.contrib != FIELD {
                                                let p = e.client_coordinates();
                                                drag.set(Some(Drag::Tab { view: tab.clone(), pane: id, at: (p.x, p.y), target: None }));
                                            }
                                        }
                                    },
                                    onclick: move |_| {
                                        let res = layout::activate(&ctx.desk.peek(), id, i);
                                        if let Ok(next) = res {
                                            ctx.set_desk(next);
                                        }
                                    },
                                    span { class: "tab-label", "{tab_name}" }
                                    if tab_closable {
                                        span {
                                            class: "tab-close",
                                            role: "button",
                                            aria_label: t("閉じる"),
                                            title: t("閉じる"),
                                            onpointerdown: move |e| e.stop_propagation(),
                                            onclick: move |e| {
                                                e.stop_propagation();
                                                let res = layout::close(&ctx.desk.peek(), view_decls(), &tab_shut);
                                                if let Ok(next) = res {
                                                    ctx.set_desk(next);
                                                }
                                            },
                                            crate::ui::Icon { name: crate::ui::IconName::Close }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if active.contrib == SESSION {
                    crate::ui::IconButton {
                        icon: crate::ui::IconName::Plus,
                        label: t("新しいチャット"),
                        disabled: !ctx.up(),
                        onclick: move |_| ctx.new_session(),
                    }
                }
                div { class: "pane-actions",
                    if collapsed && active.contrib == SESSION {
                        button {
                            class: "chip-choice pane-toggle",
                            r#type: "button",
                            "aria-pressed": cmd_open,
                            onclick: move |_| ctx.toggle_command(),
                            crate::ui::Icon { name: crate::ui::IconName::Terminal }
                            {t("指揮")}
                            if waiting > 0 {
                                crate::ui::Badge { tone: crate::ui::BadgeTone::Warn, "{waiting}" }
                            }
                        }
                        button {
                            class: "chip-choice",
                            r#type: "button",
                            onclick: move |_| {
                                let mut ov = ctx.overlay;
                                ov.set(Overlay::Settings);
                            },
                            crate::ui::Icon { name: crate::ui::IconName::Settings }
                            {t("設定")}
                        }
                    }
                    if closable {
                        crate::ui::IconButton {
                            icon: crate::ui::IconName::Close,
                            label: t("閉じる"),
                            onclick: move |_| {
                                let res = layout::close(&ctx.desk.peek(), view_decls(), &shut);
                                if let Ok(next) = res {
                                    ctx.set_desk(next);
                                }
                            },
                        }
                    }
                }
            }
            }
            div { class: "window-body",
                match (active.contrib, active.key) {
                    (FIELD, _) => rsx! { Field {} },
                    (COMMAND, _) => rsx! { CommandWindow {} },
                    (SESSION, Some(k)) => rsx! { SessionWindow { key: "{k}", id: k.to_string() } },
                    (SESSION, None) => rsx! { super::session::NewSessionComposer {} },
                    (_, Some(k)) => rsx! { ViewerWindow { key: "{k}", id: k.to_string() } },
                    _ => rsx! {},
                }
            }
        }
    }
}

fn norm_ws_bytes(s: &str) -> impl Iterator<Item = u8> + '_ {
    s.trim_end_matches(['/', '\\']).bytes().map(|c| {
        if c == b'\\' {
            b'/'
        } else {
            c.to_ascii_lowercase()
        }
    })
}

pub(crate) fn same_ws(a: &str, b: &str) -> bool {
    norm_ws_bytes(a).eq(norm_ws_bytes(b))
}

/// The fixed left column (ui.md §5 "場"): search, the command window with what waits for the
/// person, the field and its sessions, a new session, settings.
#[component]
fn Field() -> Element {
    let ctx = use_context::<Ctx>();
    let mut overlay = ctx.overlay;
    let mut choosing = use_signal(|| false);
    let cards = ctx
        .slot(&Topic::Attention)
        .map_or(Vec::new(), |s| match &s.read().state {
            Some(State::Attention(c)) => c.clone(),
            _ => Vec::new(),
        });
    let waiting: u32 = cards
        .iter()
        .flat_map(|c| c.instances.iter())
        .map(|i| i.count)
        .sum();
    let ws = ctx.workspace.read().clone();
    let recent = ctx.prefs.read().workspaces.clone();
    let open_sessions: Vec<String> = ctx
        .desk
        .read()
        .views()
        .into_iter()
        .filter(|v| v.contrib == SESSION)
        .filter_map(|v| v.key.map(|k| k.to_string()))
        .collect();
    let mut sessions: Vec<String> = Vec::new();
    for s in open_sessions {
        let s_ws = ctx
            .slot(&Topic::Session(SessionId(s.clone())))
            .and_then(|sl| match &sl.read().state {
                Some(State::Session(items)) => {
                    items.iter().rev().find_map(|i| match i.entry.admin() {
                        Some(log10_proto::Admin::Config { workspace, .. }) => {
                            Some(workspace.clone())
                        }
                        _ => None,
                    })
                }
                _ => None,
            });
        if ws.is_empty() || s_ws.as_deref().is_some_and(|w| same_ws(w, &ws)) || s_ws.is_none() {
            sessions.push(s);
        }
    }
    for meta in ctx.sessions.read().iter() {
        if (ws.is_empty() || same_ws(&meta.workspace, &ws))
            && !sessions.iter().any(|x| x == &meta.id)
        {
            sessions.push(meta.id.clone());
        }
    }
    let cmd_open = ctx.desk.read().views().iter().any(|v| v.contrib == COMMAND);
    let has_sessions = !sessions.is_empty();
    rsx! {
        div { class: "project",
            div { class: "sidebar-head",
                div { class: "workspace",
                    button {
                        class: "row-button workspace-trigger",
                        title: "{ws}",
                        aria_expanded: choosing(),
                        onclick: move |_| choosing.toggle(),
                        crate::ui::Icon { name: crate::ui::IconName::Folder }
                        span { class: "workspace-name",
                            {if ws.is_empty() { t("プロジェクトを選択") } else { cut(ws.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(&ws), 20) }}
                        }
                        crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
                    }
                    if choosing() {
                        WorkspaceChooser { recent, done: move |_| choosing.set(false) }
                    }
                }
                crate::ui::IconButton {
                    icon: crate::ui::IconName::PanelLeft,
                    label: t("サイドバーを開閉"),
                    onclick: move |_| {
                        let mut c = ctx.sidebar_collapsed;
                        c.toggle();
                    },
                }
            }
            div { class: "sidebar-actions",
                button {
                    class: "row-button new-conversation",
                    disabled: !ctx.up(),
                    onclick: move |_| ctx.new_session(),
                    crate::ui::Icon { name: crate::ui::IconName::Plus }
                    {t("新しいチャット")}
                }
                button {
                    class: "row-button sidebar-search",
                    onclick: move |_| {
                        post(&FromPage::ListSessions);
                        overlay.set(Overlay::Search);
                    },
                    crate::ui::Icon { name: crate::ui::IconName::Search }
                    span { {t("検索")} }
                    span { class: "spacer" }
                    kbd { class: "kbd", "{ctx.prefs.read().key(\"search\")}" }
                }
            }
            div { class: "sessions",
                div { class: "sidebar-section-label", {t("チャット履歴")} }
                if !has_sessions {
                    p { class: "sidebar-empty", {t("まだ会話がありません")} }
                } else {
                    div { class: "session-list", role: "list",
                        for s in sessions {
                            SessionRow { key: "{s}", id: s.clone(), waiting: cards.iter().any(|c| c.root.0 == s) }
                        }
                    }
                }
            }
            div { class: "sidebar-footer",
                button {
                    class: "row-button",
                    "aria-pressed": cmd_open,
                    onclick: move |_| ctx.toggle_command(),
                    crate::ui::Icon { name: crate::ui::IconName::Terminal }
                    span { {t(title(COMMAND))} }
                    if waiting > 0 {
                        span { class: "spacer" }
                        crate::ui::Badge { tone: crate::ui::BadgeTone::Warn, "{waiting}" }
                    }
                }
                button {
                    class: "row-button",
                    onclick: move |_| overlay.set(Overlay::Settings),
                    crate::ui::Icon { name: crate::ui::IconName::Settings }
                    {t("設定")}
                }
            }
        }
    }
}

/// A session in the field column: its status indicator (when active/waiting), human title, and badge.
#[component]
fn SessionRow(id: String, waiting: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let sid = SessionId(id.clone());
    let is_current = layout::is_active(
        &ctx.desk.read(),
        &ViewRef {
            contrib: SESSION,
            key: Some(id.as_str().into()),
        },
    );
    let title_text = session_title(&ctx, &id);
    rsx! {
        button {
            class: "session-row",
            role: "listitem",
            title: "{title_text}",
            "aria-current": is_current.then_some("true"),
            onclick: move |_| ctx.open_session(&sid),
            SessionRowStatus { id: id.clone(), waiting }
            span { class: "session-name", "{cut(&title_text, 26)}" }
            if waiting {
                crate::ui::Badge { tone: crate::ui::BadgeTone::Warn, {t("承認")} }
            }
        }
    }
}

#[component]
fn SessionRowStatus(id: String, waiting: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let running = ctx
        .partial(&SessionId(id))
        .is_some_and(|p| !p.read().is_empty());
    if running {
        rsx! { span { class: "spinner", aria_hidden: "true" } }
    } else if waiting {
        rsx! { span { class: "status-dot", "data-state": "waiting", aria_hidden: "true" } }
    } else {
        rsx! {}
    }
}

/// Chooses the project workspace: OS native folder dialog, recent workspaces, in-app folder browser, or typed path.
#[component]
pub(super) fn WorkspaceChooser(
    recent: Vec<String>,
    #[props(default)] upward: bool,
    #[props(default)] switch_session: bool,
    done: EventHandler<()>,
) -> Element {
    let ctx = use_context::<Ctx>();
    let mut typed = use_signal(String::new);
    use_hook(move || ctx.browse_dir(ctx.workspace.peek().clone()));
    let cur_ws = ctx.workspace.read().clone();
    let listing = ctx.dir_listing.read().clone();
    let panel_class = if upward {
        "composer-picker"
    } else {
        "pane-menu"
    };
    rsx! {
        crate::ui::Popover {
            panel_class: panel_class,
            role: "menu",
            onclose: move |_| done.call(()),
            div { class: "composer-search",
                crate::ui::Button {
                    variant: crate::ui::ButtonVariant::Primary,
                    onclick: move |_| {
                        ctx.pick_folder(switch_session);
                        done.call(());
                    },
                    crate::ui::Icon { name: crate::ui::IconName::Folder }
                    {t("フォルダを選択…")}
                }
                crate::ui::Input {
                    value: typed(),
                    aria_label: t("フォルダのパス"),
                    placeholder: t("フォルダのパスを入れて Enter"),
                    oninput: move |e: FormEvent| typed.set(e.value()),
                    onkeydown: move |e: KeyboardEvent| {
                        if e.key() == Key::Escape {
                            e.stop_propagation();
                            done.call(());
                        } else if e.key() == Key::Enter && !e.is_composing() && !typed().trim().is_empty() {
                            ctx.select_workspace(typed().trim().to_owned(), switch_session);
                            done.call(());
                        }
                    },
                }
            }
            if !recent.is_empty() {
                p { class: "meta", {t("最近のプロジェクト")} }
                div { class: "tool-list", role: "listbox",
                    for w in recent {
                        {
                            let base = w.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(&w).to_owned();
                            let is_sel = same_ws(&w, &cur_ws);
                            let w2 = w.clone();
                            rsx! {
                                button {
                                    key: "{w}",
                                    class: "tool-item",
                                    role: "option",
                                    "aria-current": is_sel.then_some("true"),
                                    title: "{w}",
                                    onclick: move |_| {
                                        ctx.select_workspace(w2.clone(), switch_session);
                                        done.call(());
                                    },
                                    code { "{base}" }
                                    span { class: "meta path", "{w}" }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(l) = listing {
                p { class: "meta", {t("サブフォルダ")} }
                div { class: "actions",
                    code { class: "meta path", "{l.path}" }
                    button {
                        class: "chip-choice",
                        onclick: {
                            let cur_dir = l.path.clone();
                            move |_| {
                                ctx.select_workspace(cur_dir.clone(), switch_session);
                                done.call(());
                            }
                        },
                        {t("このフォルダを選択")}
                    }
                    if let Some(parent) = l.parent {
                        button {
                            class: "chip-choice",
                            onclick: move |_| ctx.browse_dir(parent.clone()),
                            {t("親フォルダへ")}
                        }
                    }
                }
                if !l.dirs.is_empty() {
                    div { class: "tool-list", role: "listbox",
                        for d in l.dirs.into_iter().take(80) {
                            {
                                let name = d.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(&d).to_owned();
                                let browse_d = d.clone();
                                let pick_d = d.clone();
                                rsx! {
                                    div { key: "{d}", class: "dir-row",
                                        button {
                                            class: "tool-item",
                                            title: "{d}",
                                            onclick: move |_| ctx.browse_dir(browse_d.clone()),
                                            crate::ui::Icon { name: crate::ui::IconName::Folder }
                                            code { "{name}" }
                                        }
                                        button {
                                            class: "chip-choice",
                                            onclick: move |_| {
                                                ctx.select_workspace(pick_d.clone(), switch_session);
                                                done.call(());
                                            },
                                            {t("選択")}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            button {
                class: "menu-item",
                role: "menuitem",
                onclick: move |_| {
                    ctx.select_workspace(String::new(), switch_session);
                    done.call(());
                },
                {t("場なし")}
            }
        }
    }
}
