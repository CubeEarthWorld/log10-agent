//! The command window (ui.md §6): the thread with the lead on the left; on the right what waits
//! for the person (cards, most blocked first, answerable here, J/K/Enter), the operations with
//! their stage grid, and the recent completions.
use super::Ctx;
use super::list::VirtualList;
use super::session::{CardBox, SessionWindow};
use crate::fleet::{Dot, Stage, stages, totals};
use crate::prefs::{t, tf};
use crate::text::cut;
use dioxus::prelude::*;
use log10_proto::{CardView, Run, SessionId, State, Status, Tier, Topic};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CmdTab {
    Overview,
    Lead,
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::Lead => "lead",
        Tier::Work => "work",
        Tier::Scout => "scout",
    }
}

fn task_status_label(status: Status) -> String {
    match status {
        Status::Submitted => t("待機"),
        Status::Working => t("実行中"),
        Status::Completed => t("完了"),
        Status::Failed => t("失敗"),
        Status::Canceled => t("取消"),
    }
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

fn yen(micros: u64) -> String {
    format!("${:.2}", micros as f64 / 1_000_000.0)
}

#[component]
pub(super) fn CommandWindow() -> Element {
    let ctx = use_context::<Ctx>();
    let mut tab = use_signal(|| CmdTab::Overview);
    let mut cards: Vec<CardView> =
        ctx.slot(&Topic::Attention)
            .map_or(Vec::new(), |s| match &s.read().state {
                Some(State::Attention(c)) => c.clone(),
                _ => Vec::new(),
            });
    // The most blocked first (§6).
    cards.sort_by_key(|c| std::cmp::Reverse(c.instances.iter().map(|i| i.count).sum::<u32>()));
    let runs: Vec<Run> = ctx
        .slot(&Topic::Fleet)
        .map_or(Vec::new(), |s| match &s.read().state {
            Some(State::Fleet(r)) => r.clone(),
            _ => Vec::new(),
        });
    let running: usize = runs
        .iter()
        .flat_map(|r| r.tasks.iter())
        .filter(|t| t.status == Status::Working)
        .count();
    let cost: u64 = runs.iter().map(|r| totals(r).1).sum();
    let lead = ctx.prefs.read().lead.clone();
    let waiting_roots: Vec<SessionId> = cards.iter().map(|c| c.root.clone()).collect();
    let mut recent: Vec<(String, u64)> = runs
        .iter()
        .flat_map(|r| r.tasks.iter())
        .filter(|t| t.status == Status::Completed)
        .map(|t| (t.name.clone(), t.elapsed_ms))
        .collect();
    recent.sort_by_key(|(_, e)| std::cmp::Reverse(*e));
    recent.truncate(8);
    let waiting_cards = cards.len();
    let is_empty = waiting_cards == 0 && runs.is_empty() && recent.is_empty();
    rsx! {
        div { class: "g-command",
            div { class: "command-head",
                div { class: "command-stats",
                    span { class: "fact", {tf("稼働 {}", &[&running])} }
                    span { class: "fact", {tf("費用 {}", &[&yen(cost)])} }
                    span {
                        class: "fact",
                        "data-tone": (waiting_cards > 0).then_some("warn"),
                        {tf("承認待ち {}", &[&waiting_cards])}
                    }
                }
                crate::ui::Tabs {
                    crate::ui::TabTrigger {
                        selected: tab() == CmdTab::Overview,
                        onclick: move |_| tab.set(CmdTab::Overview),
                        {t("概要")}
                    }
                    crate::ui::TabTrigger {
                        selected: tab() == CmdTab::Lead,
                        onclick: move |_| tab.set(CmdTab::Lead),
                        {t("リーダー")}
                    }
                }
            }
            match tab() {
                CmdTab::Overview => rsx! {
                    div { class: "g-side",
                        if is_empty {
                            crate::ui::Card { class: "command-empty-card",
                                p { class: "empty-hint", {t("承認待ちや進行中の作戦はありません。")} }
                            }
                        } else {
                            if !cards.is_empty() {
                                Waiting { cards }
                            }
                            if !runs.is_empty() {
                                h3 { class: "group-title tnum", {tf("作戦 {}", &[&runs.len()])} }
                                for r in runs {
                                    RunRow { key: "{r.run.0}", run: r, waiting: waiting_roots.clone() }
                                }
                            }
                            if !recent.is_empty() {
                                h3 { class: "group-title", {t("最近の完了")} }
                                div { class: "rows",
                                    for (name , ms) in recent {
                                        div { class: "row",
                                            span { class: "row-title", "{cut(&name, 40)}" }
                                            span { class: "meta tnum", "{clock(ms)}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                CmdTab::Lead => rsx! {
                    div { class: "g-thread",
                        match lead {
                            Some(id) => rsx! { SessionWindow { key: "{id}", id } },
                            None => rsx! {
                                crate::ui::Card { class: "command-empty-card",
                                    p { class: "hint", {t("リーダーとの会話はまだありません。")} }
                                    crate::ui::Button {
                                        variant: crate::ui::ButtonVariant::Primary,
                                        disabled: !ctx.up(),
                                        onclick: move |_| ctx.new_lead(),
                                        {t("リーダーと話し始める")}
                                    }
                                }
                            },
                        }
                    }
                },
            }
        }
    }
}

/// What waits for the person, one card per scope key; J/K move, Enter gives the default answer
/// (the narrowest). Keys work only while this list has the focus, never while typing.
#[component]
fn Waiting(cards: Vec<CardView>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut at = use_signal(|| 0_usize);
    let n = cards.len();
    let cur = at().min(n.saturating_sub(1));
    let current = cards.get(cur).cloned();
    rsx! {
        h3 { class: "group-title", {tf("あなた待ち {}", &[&n])} }
        div {
            class: "g-waiting",
            tabindex: 0,
            role: "list",
            aria_label: t("あなた待ち"),
            onkeydown: move |e: KeyboardEvent| {
                if e.modifiers().ctrl() || e.modifiers().alt() || e.modifiers().meta() {
                    return;
                }
                match e.key() {
                    Key::Character(c) if c.eq_ignore_ascii_case("j") => at.set((cur + 1).min(n.saturating_sub(1))),
                    Key::Character(c) if c.eq_ignore_ascii_case("k") => at.set(cur.saturating_sub(1)),
                    Key::Enter => {
                        if let Some(c) = &current {
                            let nonces = ctx.nonces.peek().clone();
                            for i in &c.instances {
                                if let Some(nonce) = nonces.get(&(c.request.clone(), i.key.clone())) {
                                    ctx.answer(nonce.clone(), log10_proto::Choice::Allow, log10_proto::Scope::Once);
                                }
                            }
                        }
                    }
                    _ => return,
                }
                e.prevent_default();
            },
            for (i , c) in cards.into_iter().enumerate() {
                div { key: "{c.request.0}", role: "listitem", "aria-current": i == cur,
                    CardBox { card: c }
                }
            }
        }
    }
}

/// One operation: its numbers, a budget meter when a limit is known, and its stage grid.
#[component]
fn RunRow(run: Run, waiting: Vec<SessionId>) -> Element {
    let mut open = use_signal(|| false);
    let mut graph = use_signal(|| false);
    let (n, cost, elapsed) = totals(&run);
    let s = stages(&run, &waiting, 40);
    let (w, r, d): (usize, usize, usize) = s.iter().fold((0, 0, 0), |a, x| {
        (a.0 + x.waiting, a.1 + x.running, a.2 + x.done)
    });
    rsx! {
        div { class: "row",
            div { class: "row-text",
                button { class: "row-button", aria_expanded: open(), onclick: move |_| open.toggle(),
                    span { class: "row-title", "{cut(&run.run.0, 40)}" }
                }
                span { class: "row-meta", {tf("{} 体 · 待 {} · 走 {} · 済 {} · {} · {}", &[&n, &w, &r, &d, &clock(elapsed), &yen(cost)])} }
            }
            div { class: "row-actions",
                crate::ui::Button { disabled: true, title: t("Host に一時停止の操作がまだありません"), onclick: move |_| {}, {t("一時停止")} }
                crate::ui::Button { disabled: true, title: t("Host に停止の操作がまだありません"), onclick: move |_| {}, {t("止める")} }
            }
        }
        if open() {
            div { class: "actions",
                button { class: "chip-choice", aria_pressed: !graph(), onclick: move |_| graph.set(false), {t("段")} }
                button { class: "chip-choice", aria_pressed: graph(), onclick: move |_| graph.set(true), {t("図")} }
            }
            if graph() {
                Graph { run: run.clone(), waiting: waiting.clone() }
            } else {
                for st in s {
                    StageRow { key: "{st.phase}", run: run.run.0.clone(), stage: st }
                }
                // Every agent as a row (virtual: 1,000 agents cost the rows in view).
                AgentList { run: run.clone() }
            }
        }
    }
}

#[component]
fn AgentList(run: Run) -> Element {
    let ctx = use_context::<Ctx>();
    let tasks = run.tasks.clone();
    rsx! {
        VirtualList {
            count: tasks.len(),
            row: move |i: usize| {
                let Some(task) = tasks.get(i).cloned() else { return rsx! {} };
                rsx! {
                    button {
                        class: "row-button tnum",
                        onclick: move |_| ctx.open_session(&task.session),
                        "{cut(&task.name, 40)} · 段 {task.phase} · {tier_label(task.tier)} {cut(&task.model, 30)} · {task_status_label(task.status)} · {task.tokens} tok · {clock(task.elapsed_ms)}"
                    }
                }
            },
        }
    }
}

/// One stage: its counts (the main information), the dots on a canvas, and the same waiting and
/// failed agents as real buttons (keyboard and screen readers, §6).
#[component]
fn StageRow(run: String, stage: Stage) -> Element {
    let ctx = use_context::<Ctx>();
    let id = format!(
        "dots-{}-{}",
        run.replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
        stage.phase
    );
    let per_row = 40_usize;
    let rows = stage.dots.len().div_ceil(per_row).max(1) + usize::from(stage.folded > 0);
    let height = rows * 14 + 4;
    let dots: Vec<Dot> = stage.dots.iter().map(|(d, _)| *d).collect();
    let has_running = dots.contains(&Dot::Running);
    let mut pulse = use_signal(|| false);
    let interval_handle = use_hook(|| {
        use std::cell::RefCell;
        use std::rc::Rc;
        use wasm_bindgen::JsCast;
        use wasm_bindgen::closure::Closure;
        type IntervalHandle = Rc<RefCell<Option<(i32, Closure<dyn FnMut()>)>>>;
        let holder: IntervalHandle = Rc::new(RefCell::new(None));
        if let Some(win) = web_sys::window() {
            let cb = Closure::<dyn FnMut()>::new(move || {
                pulse.toggle();
            });
            if let Ok(timer_id) = win.set_interval_with_callback_and_timeout_and_arguments_0(
                cb.as_ref().unchecked_ref(),
                650,
            ) {
                *holder.borrow_mut() = Some((timer_id, cb));
            }
        }
        holder
    });
    use_drop(move || {
        if let Some((timer_id, _cb)) = interval_handle.borrow_mut().take()
            && let Some(win) = web_sys::window()
        {
            win.clear_interval_with_handle(timer_id);
        }
    });
    let folded = stage.folded;
    let (canvas_id, dots2) = (id.clone(), dots.clone());
    let dim_running = has_running && pulse();
    use_effect(move || draw(&canvas_id, &dots2, folded, per_row, dim_running));
    let sessions: Vec<SessionId> = stage.dots.iter().map(|(_, t)| t.session.clone()).collect();
    let attention: Vec<(String, Dot, SessionId)> = stage
        .dots
        .iter()
        .filter(|(d, _)| matches!(d, Dot::Waiting | Dot::Failed))
        .map(|(d, t)| (t.name.clone(), *d, t.session.clone()))
        .collect();
    rsx! {
        div { class: "group",
            p { class: "meta tnum",
                {tf("段 {} · 待 {} · 失 {} · 走 {} · 済 {}", &[&stage.phase, &stage.waiting, &stage.failed, &stage.running, &stage.done])}
            }
            // The legend also gives the canvas its colours: they are read from these elements, so
            // the tokens (light-dark) resolve for the current theme.
            div { id: "{id}-k", class: "g-legend meta", aria_hidden: "true",
                span { "data-state": "waiting", "● " {t("待")} }
                span { "data-state": "failed", "● " {t("失")} }
                span { "data-state": "running", "● " {t("走")} }
                span { "data-state": "done", "● " {t("済")} }
                span { "data-state": "idle", "○ " {t("未")} }
            }
            canvas {
                id: "{id}",
                width: "{per_row * 14}",
                height: "{height}",
                aria_hidden: "true",
                onclick: move |e: MouseEvent| {
                    let p = e.element_coordinates();
                    let i = (p.y / 14.) as usize * per_row + (p.x / 14.) as usize;
                    if let Some(s) = sessions.get(i) {
                        ctx.open_session(s);
                    }
                },
            }
            for (name , d , s) in attention {
                button {
                    class: "row-button",
                    "data-tone": if d == Dot::Failed { "bad" } else { "warn" },
                    onclick: move |_| ctx.open_session(&s),
                    {if d == Dot::Failed { tf("失敗: {}", &[&name]) } else { tf("待ち: {}", &[&name]) }}
                }
            }
        }
    }
}

/// Draws the dots: waiting orange, failed red, running light grey, done dark grey, idle an outline;
/// fill, outline and lightness differ, not hue alone (§6). Colours come from tokens.css.
fn draw(id: &str, dots: &[Dot], folded: usize, per_row: usize, dim_running: bool) {
    use wasm_bindgen::JsCast;
    let Some(win) = web_sys::window() else { return };
    let Some(canvas) = win
        .document()
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    else {
        return;
    };
    let Some(g) = canvas
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok())
    else {
        return;
    };
    let doc = win.document();
    let color = |state: &str| {
        doc.as_ref()
            .and_then(|d| {
                d.query_selector(&format!("#{id}-k [data-state={state}]"))
                    .ok()
                    .flatten()
            })
            .and_then(|e| win.get_computed_style(&e).ok().flatten())
            .and_then(|s| s.get_property_value("color").ok())
            .unwrap_or_default()
    };
    let (warn, bad, muted, done, line) = (
        color("waiting"),
        color("failed"),
        color("running"),
        color("done"),
        color("idle"),
    );
    let text = line.clone();
    g.clear_rect(
        0.,
        0.,
        f64::from(canvas.width()),
        f64::from(canvas.height()),
    );
    for (i, d) in dots.iter().enumerate() {
        let (x, y) = (
            (i % per_row) as f64 * 14. + 7.,
            (i / per_row) as f64 * 14. + 7.,
        );
        g.begin_path();
        g.arc(x, y, 5., 0., std::f64::consts::TAU).ok();
        let fill = match d {
            Dot::Waiting => Some(&warn),
            Dot::Failed => Some(&bad),
            Dot::Running => Some(&muted),
            Dot::Done => Some(&done),
            Dot::Idle => None,
        };
        match fill {
            Some(c) => {
                g.set_global_alpha(if *d == Dot::Running && dim_running {
                    0.35
                } else {
                    1.0
                });
                g.set_fill_style_str(c);
                g.fill();
                g.set_global_alpha(1.0);
            }
            None => {
                g.set_stroke_style_str(&line);
                g.stroke();
            }
        }
    }
    if folded > 0 {
        let y = dots.len().div_ceil(per_row) as f64 * 14. + 11.;
        g.set_fill_style_str(&text);
        g.fill_text(&tf("済 {}", &[&folded]), 2., y).ok();
    }
}

/// The bubble view, for small operations only: every agent up to 100, else one bubble per stage.
#[component]
fn Graph(run: Run, waiting: Vec<SessionId>) -> Element {
    let ctx = use_context::<Ctx>();
    let all = stages(&run, &waiting, usize::MAX);
    let few = run.tasks.len() <= 100;
    let width = (all.len() * 120).max(240);
    rsx! {
        svg { width: "{width}", height: "240", view_box: "0 0 {width} 240", role: "img", "aria-label": t("作戦の図"),
            for (col , st) in all.into_iter().enumerate() {
                if few {
                    for (i , (d , task)) in st.dots.into_iter().enumerate() {
                        circle {
                            key: "{task.session.0}",
                            cx: "{col * 120 + 20 + (i % 5) * 20}",
                            cy: "{20 + (i / 5) * 20}",
                            r: "7",
                            class: "g-bubble",
                            "data-state": format!("{d:?}").to_lowercase(),
                            onclick: move |_| ctx.open_session(&task.session),
                        }
                    }
                } else {
                    circle {
                        key: "{st.phase}",
                        cx: "{col * 120 + 60}",
                        cy: "120",
                        r: "{((st.dots.len() + st.folded) as f64).sqrt().min(55.)}",
                        class: "g-bubble",
                        "data-state": if st.waiting > 0 { "waiting" } else if st.failed > 0 { "failed" } else { "running" },
                    }
                    text { x: "{col * 120 + 60}", y: "200", text_anchor: "middle", class: "meta",
                        {tf("段 {} · {} 体", &[&st.phase, &(st.dots.len() + st.folded)])}
                    }
                }
            }
        }
    }
}
