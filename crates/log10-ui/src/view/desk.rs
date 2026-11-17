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
use crate::prefs::{t, tf};
use crate::text::cut;
use dioxus::prelude::*;
use log10_proto::{SessionId, State, Topic};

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
    let lay = layout::rects(&ctx.desk.read(), &view_decls());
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
                if let Ok(next) = layout::set_split(&ctx.desk.peek(), &reg, &path, px) {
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
                let target = layout::hit(&d, &reg, p.x, p.y, Some(pane)).and_then(|(to, zone)| {
                    layout::preview(&d, &reg, to, zone).map(|r| (to, zone, r))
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
        }) => match layout::dock(&ctx.desk.peek(), &view_decls(), &view, to, zone) {
            Ok(next) => ctx.set_desk(next),
            Err(e) => ctx.say(format!("{}: {e:?}", t("ここには置けません"))),
        },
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
        div {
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
                if let Ok(next) = layout::step_split(&ctx.desk.peek(), &view_decls(), &path2, key) {
                    ctx.set_desk(next);
                }
            },
        }
    }
}

fn tab_title(v: &ViewRef, viewers: &std::collections::BTreeMap<String, super::Viewer>) -> String {
    match (&v.key, v.contrib) {
        (Some(k), SESSION) => format!(
            "{} {}",
            t(title(SESSION)),
            cut(k.trim_start_matches('g'), 6)
        ),
        (Some(k), VIEWER) => match viewers.get(&**k) {
            Some(super::Viewer::File { path, .. }) => {
                cut(path.rsplit('/').next().unwrap_or(path), 24)
            }
            Some(super::Viewer::Diff { .. }) => t("変更"),
            Some(super::Viewer::Result { .. }) => t("結果"),
            Some(super::Viewer::Browser { .. }) => t("ブラウザ"),
            Some(super::Viewer::Desktop) => t("デスクトップ"),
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
    rsx! {
        div {
            class: "window",
            "data-kind": active.contrib.0,
            "data-fixed": (active.contrib == FIELD).then_some("true"),
            left: "{r.x}px",
            top: "{r.y}px",
            width: "{r.w}px",
            height: "{r.h}px",
            div { class: "window-header",
                div { class: "pane-tabs", role: "tablist",
                    for (i , tab) in pane.tabs.iter().cloned().enumerate() {
                        button {
                            key: "{i}",
                            class: "tab",
                            role: "tab",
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
                                if let Ok(next) = layout::activate(&ctx.desk.peek(), id, i) {
                                    ctx.set_desk(next);
                                }
                            },
                            "{tab_title(&tab, &viewers)}"
                        }
                    }
                }
                if closable {
                    div { class: "pane-actions",
                        button {
                            class: "icon-btn",
                            aria_label: t("閉じる"),
                            onclick: move |_| {
                                if let Ok(next) = layout::close(&ctx.desk.peek(), &view_decls(), &shut) {
                                    ctx.set_desk(next);
                                }
                            },
                            "×"
                        }
                    }
                }
            }
            div { class: "window-body",
                match (active.contrib, active.key) {
                    (FIELD, _) => rsx! { Field {} },
                    (COMMAND, _) => rsx! { CommandWindow {} },
                    (SESSION, Some(k)) => rsx! { SessionWindow { key: "{k}", id: k.to_string() } },
                    (SESSION, None) => rsx! {
                        div { class: "conversation",
                            button {
                                class: "btn new-conversation",
                                disabled: !ctx.up(),
                                onclick: move |_| ctx.new_session(),
                                {t("新しいセッション")}
                            }
                        }
                    },
                    (_, Some(k)) => rsx! { ViewerWindow { key: "{k}", id: k.to_string() } },
                    _ => rsx! {},
                }
            }
        }
    }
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
    let sessions: Vec<String> = ctx
        .desk
        .read()
        .views()
        .into_iter()
        .filter(|v| v.contrib == SESSION)
        .filter_map(|v| v.key.map(|k| k.to_string()))
        .collect();
    let ws = ctx.workspace.read().clone();
    let recent = ctx.prefs.read().workspaces.clone();
    rsx! {
        div { class: "project",
            button {
                class: "row-button",
                onclick: move |_| {
                    post(&FromPage::ListSessions);
                    overlay.set(Overlay::Search);
                },
                {t("検索")}
                span { class: "meta", " {ctx.prefs.read().key(\"search\")}" }
            }
            button {
                class: "row-button",
                onclick: move |_| ctx.open_command(),
                {t(title(COMMAND))}
                if waiting > 0 {
                    span { class: "fact waiting", {tf("あなた待ち {}", &[&waiting])} }
                }
            }
            div { class: "group",
                button {
                    class: "chip-choice workspace-name",
                    title: "{ws}",
                    aria_expanded: choosing(),
                    onclick: move |_| choosing.toggle(),
                    {if ws.is_empty() { t("場なし") } else { cut(ws.rsplit(['/', '\\']).next().unwrap_or(&ws), 24) }}
                }
                if choosing() {
                    WorkspaceChooser { recent, done: move |_| choosing.set(false) }
                }
            }
            div { class: "session-list", role: "list",
                for s in sessions {
                    SessionRow { key: "{s}", id: s.clone(), waiting: cards.iter().any(|c| c.root.0 == s) }
                }
            }
            button {
                class: "btn new-conversation",
                disabled: !ctx.up(),
                onclick: move |_| ctx.new_session(),
                {t("新しいセッション")}
            }
            button {
                class: "row-button settings-entry",
                onclick: move |_| overlay.set(Overlay::Settings),
                {t("設定")}
            }
        }
    }
}

/// A session in the field column: its state dot, its title, and the reason only while it waits.
#[component]
fn SessionRow(id: String, waiting: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let sid = SessionId(id.clone());
    let running = ctx
        .slot(&Topic::Session(sid.clone()))
        .is_some_and(|s| !s.read().partial.is_empty());
    let state = if waiting {
        "waiting"
    } else if running {
        "running"
    } else {
        "idle"
    };
    rsx! {
        button {
            class: "session-row",
            role: "listitem",
            onclick: move |_| ctx.open_session(&sid),
            span { class: "status-dot", "data-state": state, aria_hidden: "true" }
            span { class: "session-name", "{cut(&id, 18)}" }
            if waiting {
                span { class: "session-meta", {t("承認")} }
            }
        }
    }
}

/// Chooses the field new sessions start in: a recent one, or a typed folder (the shell keeps it
/// only if it exists).
#[component]
fn WorkspaceChooser(recent: Vec<String>, done: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut typed = use_signal(String::new);
    let pick = move |w: String| {
        let mut ws = ctx.workspace;
        ws.set(w);
        done.call(());
    };
    rsx! {
        div { class: "pane-menu", role: "menu",
            for w in recent {
                button {
                    key: "{w}",
                    class: "menu-item",
                    role: "menuitem",
                    onclick: {
                        let w = w.clone();
                        move |_| pick(w.clone())
                    },
                    "{w}"
                }
            }
            button { class: "menu-item", role: "menuitem", onclick: move |_| pick(String::new()), {t("場なし")} }
            input {
                class: "field-input",
                aria_label: t("フォルダのパス"),
                placeholder: t("フォルダのパスを入れて Enter"),
                value: "{typed}",
                oninput: move |e| typed.set(e.value()),
                onkeydown: move |e: KeyboardEvent| {
                    if e.key() == Key::Enter && !e.is_composing() && !typed().trim().is_empty() {
                        pick(typed().trim().to_owned());
                    }
                },
            }
        }
    }
}
