//! Search (ui.md §5, Ctrl+K): stored sessions by name and the text of the sessions open on screen.
//! shortcut: the Host has no history search command yet (recall); searching every session's text
//! needs it — until then only open sessions are searched by content.
use super::{Ctx, Overlay};
use crate::prefs::{t, tf};
use crate::text::cut;
use dioxus::prelude::*;
use log10_proto::{Entry, Part, SessionId, State, Topic};

fn text_of(e: &Entry) -> String {
    match e {
        Entry::Said { parts, .. } => parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                Part::Attachment { .. } => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
        Entry::Turn { text, .. } => text.clone(),
        Entry::Fold { summary } => summary.clone(),
        _ => String::new(),
    }
}

#[component]
pub(super) fn Search() -> Element {
    let ctx = use_context::<Ctx>();
    let mut overlay = ctx.overlay;
    let mut q = use_signal(String::new);
    let mut sel = use_signal(|| 0_usize);
    let needle = q().to_lowercase();
    // (session, what matched)
    let mut hits: Vec<(String, String)> = Vec::new();
    if !needle.is_empty() {
        for (topic, slot) in ctx.slots.read().iter() {
            let Topic::Session(id) = topic else { continue };
            if let Some(State::Session(items)) = &slot.read().state {
                for it in items.iter().rev() {
                    let text = text_of(&it.entry);
                    if let Some(at) = text.to_lowercase().find(&needle) {
                        let start = text
                            .char_indices()
                            .map(|(i, _)| i)
                            .filter(|i| *i <= at)
                            .nth_back(20)
                            .unwrap_or(0);
                        hits.push((id.0.clone(), cut(text.get(start..).unwrap_or(""), 90)));
                        break;
                    }
                }
            }
        }
    }
    for s in ctx.sessions.read().iter() {
        if (needle.is_empty()
            || s.title.to_lowercase().contains(&needle)
            || s.id.to_lowercase().contains(&needle))
            && !hits.iter().any(|(h, _)| *h == s.id)
        {
            let sub = if s.workspace.is_empty() {
                t("保存されたセッション")
            } else {
                s.workspace
                    .rsplit(['/', '\\'])
                    .find(|p| !p.is_empty())
                    .unwrap_or(&s.workspace)
                    .to_owned()
            };
            hits.push((s.id.clone(), sub));
        }
    }
    hits.truncate(50);
    let chosen = hits
        .get(sel().min(hits.len().saturating_sub(1)))
        .map(|(id, _)| id.clone());
    let mut go = move |id: String| {
        ctx.open_session(&SessionId(id));
        overlay.set(Overlay::None);
    };
    rsx! {
        crate::ui::Modal {
            title: t("検索"),
            kind: "palette",
            close_label: t("閉じる"),
            onclose: move |_| overlay.set(Overlay::None),
            div { class: "palette",
                input {
                    class: "field-input",
                    autofocus: true,
                    aria_label: t("検索"),
                    placeholder: t("全セッションの名前と、開いているセッションの中身を探す"),
                    value: "{q}",
                    oninput: move |e| {
                        q.set(e.value());
                        sel.set(0);
                    },
                    onkeydown: move |e: KeyboardEvent| {
                        if e.is_composing() {
                            return;
                        }
                        match e.key() {
                            Key::ArrowDown => sel.set(sel() + 1),
                            Key::ArrowUp => sel.set(sel().saturating_sub(1)),
                            Key::Enter => {
                                if let Some(id) = chosen.clone() {
                                    go(id);
                                }
                            }
                            Key::Escape => overlay.set(Overlay::None),
                            _ => {}
                        }
                    },
                }
                p { class: "meta", {tf("{} 件", &[&hits.len()])} }
                div { class: "palette-list", role: "listbox",
                    for (i , (id , what)) in hits.into_iter().enumerate() {
                        {
                            let title_text = super::desk::session_title(&ctx, &id);
                            rsx! {
                                button {
                                    key: "{id}",
                                    class: "palette-item",
                                    role: "option",
                                    aria_selected: i == sel(),
                                    "aria-current": i == sel(),
                                    onclick: {
                                        let id = id.clone();
                                        move |_| go(id.clone())
                                    },
                                    span { class: "palette-title", "{cut(&title_text, 36)}" }
                                    span { class: "meta", "{what}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
