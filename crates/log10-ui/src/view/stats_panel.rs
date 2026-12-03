//! The session's statistics (ui.md §5): a panel at the right of the conversation, opened and
//! closed by the cost chip in the composer's status row. The numbers are the Host's `Stats`
//! topic; `crate::stats` words them.
use super::Ctx;
use crate::prefs::t;
use crate::stats::rows;
use dioxus::prelude::*;
use log10_proto::{Spent, State, Topic};

/// Whether this session's panel is open: provided by the session window, toggled by the chip.
#[derive(Clone, Copy)]
pub(super) struct StatsOpen(pub Signal<bool>);

/// The session's `Stats` topic, as the Host computed it from the logs.
/// `None` too when the `stats` unit is off (extensions.md §6.7): the chip and the panel go.
pub(super) fn stats_of(ctx: &Ctx, session: &str) -> Option<log10_proto::Stats> {
    if !ctx.part_on("stats") {
        return None;
    }
    let slot = ctx.slot(&Topic::Stats(log10_proto::SessionId(session.to_owned())))?;
    let s = slot.read();
    match &s.state {
        Some(State::Stats(st)) => Some(st.as_ref().clone()),
        _ => None,
    }
}

/// The session's spend (ui.md: the cost in the status row); shows or hides the panel.
#[component]
pub(super) fn StatsChip(session: String) -> Element {
    let ctx = use_context::<Ctx>();
    let Some(open) = try_use_context::<StatsOpen>() else {
        return rsx! {};
    };
    let Some(st) = stats_of(&ctx, &session) else {
        return rsx! {};
    };
    let cost = crate::stats::money(st.total.cost_micros);
    let mut open = open.0;
    rsx! {
        button {
            class: "chip tnum",
            title: t("統計を開く"),
            aria_pressed: open(),
            onclick: move |_| open.toggle(),
            "{cost}"
        }
    }
}

/// The right-hand panel with the close button around [`StatsBody`].
#[component]
pub(super) fn StatsPanel(session: String) -> Element {
    let Some(open) = try_use_context::<StatsOpen>() else {
        return rsx! {};
    };
    let mut open = open.0;
    rsx! {
        aside { class: "stats-panel", aria_label: t("統計"),
            div { class: "stats-head",
                span { class: "viewer-kind meta", {t("統計")} }
                button {
                    class: "icon-btn",
                    title: t("統計を閉じる"),
                    aria_label: t("統計を閉じる"),
                    onclick: move |_| open.set(false),
                    crate::ui::Icon { name: crate::ui::IconName::Close }
                }
            }
            StatsBody { session }
        }
    }
}

fn list(s: &Spent) -> Element {
    rsx! {
        dl { class: "stats-list tnum",
            for (k , v) in rows(s) {
                dt { {t(k)} }
                dd { "{v}" }
            }
        }
    }
}

/// The numbers: this session, each subagent (name, model, tokens, cost), the total with them.
#[component]
pub(super) fn StatsBody(session: String) -> Element {
    use crate::stats::{money, tokens};
    let ctx = use_context::<Ctx>();
    let Some(st) = stats_of(&ctx, &session) else {
        return rsx! { p { class: "hint", {t("このセッションを開くと表示されます。")} } };
    };
    rsx! {
        div { class: "stats-body",
            {list(&st.own)}
            if !st.children.is_empty() {
                h3 { class: "stats-sub", {t("サブエージェント")} }
                ul { class: "stats-children",
                    for c in st.children.iter() {
                        li { key: "{c.session.0}",
                            div { class: "stats-child-head",
                                span { class: "stats-child-name", {if c.name.is_empty() { c.session.0.clone() } else { c.name.clone() }} }
                                span { class: "meta", "{c.model}" }
                            }
                            div { class: "meta tnum",
                                {format!("{} · {} · {}", tokens(c.usage.input), tokens(c.usage.output), money(c.cost_micros))}
                            }
                        }
                    }
                }
                h3 { class: "stats-sub", {t("合計（子を含む）")} }
                {list(&st.total)}
            }
            if st.total.cost_micros.is_none() {
                p { class: "hint", {t("価格の分からないモデルがあるため、費用は「—」です（models.toml に価格を書けます）。")} }
            }
        }
    }
}

/// An old saved layout may still hold a statistics tab; it shows the same body.
#[component]
pub(super) fn StatsTab(session: String) -> Element {
    use crate::stats::money;
    let ctx = use_context::<Ctx>();
    let cost = stats_of(&ctx, &session).map(|s| money(s.total.cost_micros));
    rsx! {
        div { class: "viewer-head",
            div {
                span { class: "viewer-kind meta", {t("統計")} }
                span { class: "viewer-title tnum", {cost.unwrap_or_default()} }
            }
        }
        div { class: "viewer-document", StatsBody { session } }
    }
}
