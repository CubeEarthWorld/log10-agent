//! The session window (ui.md §5 "セッション"): the conversation top to bottom, one tool line per
//! response, a change summary at the end of the agent's turn, the cards right above the
//! composer, and the composer (ui.md §2).
use super::markdown::Markdown;
use super::{Ctx, Queued, Viewer};
use crate::log::{CallView, FileChange, Row, rows, tools_line};
use crate::msg::Link;
use crate::prefs::{t, tf};
use crate::text::{complete, cut, last_token, spans};
use dioxus::html::HasFileData;
use dioxus::prelude::*;
use log10_proto::{
    Admin, Approver, CardKind, CardView, Choice, Command, EXTERNAL, Entry, InstanceKey,
    InstanceView, Item, Json, Mode, Outcome, Part, Scope, SessionId, Speaker, State, ToolInfo,
    Topic, TurnEnd,
};

struct SessionProj {
    rev: u64,
    active: bool,
    shown: std::rc::Rc<Vec<Row>>,
    config: Option<ComposerConfig>,
    goal: Option<String>,
}

#[component]
pub(super) fn SessionWindow(id: String) -> Element {
    let ctx = use_context::<Ctx>();
    let sid = SessionId(id.clone());
    let slot = ctx.slot(&Topic::Session(sid.clone()));
    let cache = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(None::<SessionProj>)));
    // Memoize the expensive log projection (`rows` parses JSON per tool call) by `(slot.rev, active)`.
    let (shown, failed, config, goal, active) = slot.map_or(
        (std::rc::Rc::new(Vec::new()), None, None, None, false),
        |s| {
            let s = s.read();
            let items = match &s.state {
                Some(State::Session(items)) => items,
                _ => return (std::rc::Rc::new(Vec::new()), None, None, None, false),
            };
            let failed = match &s.ended {
                Some(TurnEnd::Failed { message }) => Some(message.clone()),
                _ => None,
            };
            let active = ctx
                .turns
                .read()
                .get(&sid)
                .is_some_and(|st| st.active.is_some());
            if let Some(hit) = cache.borrow().as_ref()
                && hit.rev == s.rev
                && hit.active == active
            {
                return (
                    std::rc::Rc::clone(&hit.shown),
                    failed,
                    hit.config.clone(),
                    hit.goal.clone(),
                    active,
                );
            }
            let shown = std::rc::Rc::new(rows(items, !active));
            let config = items.iter().rev().find_map(|i| match i.entry.admin() {
                Some(Admin::Config {
                    mode,
                    approver,
                    model,
                    workspace,
                    effort,
                    provider,
                    ..
                }) => Some((
                    *mode,
                    *approver,
                    model.clone(),
                    workspace.clone(),
                    effort.clone(),
                    provider.clone(),
                )),
                _ => None,
            });
            let goal = items
                .iter()
                .rev()
                .find_map(|i| match i.entry.admin() {
                    Some(Admin::Goal { text }) => Some(text.clone()),
                    _ => None,
                })
                .flatten();
            *cache.borrow_mut() = Some(SessionProj {
                rev: s.rev,
                active,
                shown: std::rc::Rc::clone(&shown),
                config: config.clone(),
                goal: goal.clone(),
            });
            (shown, failed, config, goal, active)
        },
    );
    let cards: Vec<CardView> =
        ctx.slot(&Topic::Attention)
            .map_or(Vec::new(), |s| match &s.read().state {
                Some(State::Attention(c)) => c.iter().filter(|c| c.root == sid).cloned().collect(),
                _ => Vec::new(),
            });
    let tools: Vec<ToolInfo> =
        ctx.slot(&Topic::Tools(sid.clone()))
            .map_or(Vec::new(), |s| match &s.read().state {
                Some(State::Tools(t)) => t.clone(),
                _ => Vec::new(),
            });
    let open = use_signal(|| false);
    use_context_provider(|| super::stats_panel::StatsOpen(open));
    rsx! {
        div { class: "session-with-sidebar", "data-stats": open().then_some("open"),
        div { class: "conversation has-content",
            // Items keep their DOM nodes; `content-visibility` (app.css) skips layout and paint of
            // those out of view. shortcut: every row is in the DOM; window it by measured heights
            // if very long sessions get slow.
            div { class: "history selectable", role: "log",
                for r in shown.iter() {
                    match r {
                        Row::Item(it) => rsx! { ItemView { key: "i{it.seq.0}", item: (**it).clone() } },
                        Row::Tools { seq, calls } => rsx! { ToolLine { key: "t{seq.0}", session: id.clone(), calls: calls.clone() } },
                        Row::Changes { seq, files } => rsx! { Changes { key: "c{seq.0}", session: id.clone(), seq: seq.0, files: files.clone() } },
                    }
                }
                StreamingPartial { id: id.clone() }
                if !cards.iter().any(|c| matches!(c.kind, CardKind::Failure { .. }))
                    && let Some(m) = failed
                {
                    div { class: "g-item tool-error", {tf("失敗: {}", &[&m])} }
                }
            }
            for c in cards {
                CardBox { key: "{c.request.0}", card: c }
            }
            if let Some(g) = goal {
                GoalBar { id: id.clone(), goal: g }
            }
            Composer { id: id.clone(), tools, running: active, config }
        }
        if open() && ctx.part_on("stats") {
            super::stats_panel::StatsPanel { session: id }
        }
        }
    }
}

#[component]
fn StreamingPartial(id: String) -> Element {
    let ctx = use_context::<Ctx>();
    let text = ctx
        .partial(&SessionId(id))
        .map(|p| p.read().clone())
        .unwrap_or_default();
    if text.is_empty() {
        return rsx! {};
    }
    rsx! { div { class: "g-item", "data-kind": "partial", Markdown { text } } }
}

/// The session's active `/goal`, above the composer; the button clears it.
#[component]
fn GoalBar(id: String, goal: String) -> Element {
    let ctx = use_context::<Ctx>();
    rsx! {
        div { class: "goal-bar", role: "status", aria_label: t("目標"),
            span { class: "goal-label", {t("目標")} }
            span { class: "goal-text", title: "{goal}", "{goal}" }
            button {
                class: "icon-btn goal-clear",
                title: t("目標を解除"),
                aria_label: t("目標を解除"),
                onclick: move |_| ctx.front(&SessionId(id.clone()), "/goal clear".to_owned()),
                crate::ui::Icon { name: crate::ui::IconName::Close }
            }
        }
    }
}

fn who(speaker: &Speaker) -> String {
    match speaker {
        Speaker::Operator { .. } => t("あなた"),
        Speaker::Party { id } => id.0.clone(),
        Speaker::Agent { from } => from.clone(),
        Speaker::System { .. } => t("システム"),
    }
}

#[component]
fn ItemView(item: Item) -> Element {
    match item.entry {
        Entry::Said { speaker, parts, .. } => {
            let mut text = String::new();
            for p in &parts {
                match p {
                    Part::Text(s) => text.push_str(s),
                    Part::Attachment { name, .. } => text.push_str(&tf("［添付: {}］", &[name])),
                }
            }
            // Hide the internal LLM system context (`<env>...<tools>...`) injected at session start.
            if matches!(&speaker, Speaker::System { from } if from == "host")
                && text.trim_start().starts_with("<env>")
            {
                return rsx! {};
            }
            let kind = if matches!(speaker, Speaker::Operator { .. }) {
                "you"
            } else {
                "said"
            };
            rsx! {
                div {
                    class: "g-item",
                    "data-kind": kind,
                    aria_label: (kind == "you").then_some(t("あなた")),
                    if kind != "you" {
                        span { class: "meta", "{who(&speaker)}" }
                    }
                    if kind == "you" {
                        div { class: "g-text", "{text}" }
                    } else {
                        Markdown { text }
                    }
                }
            }
        }
        Entry::Turn { text, .. } if text.trim().is_empty() => rsx! {},
        Entry::Turn { text, .. } => rsx! {
            div { class: "g-item", "data-kind": "turn", Markdown { text } }
        },
        // Results fold into their tool line; a stray one is not shown on its own.
        Entry::Result { .. } => rsx! {},
        Entry::Fold { summary } => rsx! {
            div { class: "g-item", "data-kind": "admin", {tf("要約: {}", &[&cut(&summary, 200)])} }
        },
        Entry::Admin(a) => match *a {
            Admin::Config { .. } | Admin::Goal { .. } => rsx! {},
            Admin::Answer {
                choice,
                scope,
                scope_key,
                ..
            } => {
                let line = tf(
                    "答え: {} {} · {}",
                    &[&scope_key.tool, &choice_label(choice), &scope_label(scope)],
                );
                rsx! { div { class: "g-item", "data-kind": "admin", "{line}" } }
            }
            other => {
                let line = cut(&format!("{other:?}"), 120);
                rsx! { div { class: "g-item", "data-kind": "admin", "{line}" } }
            }
        },
    }
}

pub(super) fn status_label(s: Option<Outcome>) -> String {
    match s {
        None => t("実行中"),
        Some(Outcome::Ok) => t("完了"),
        Some(Outcome::Error) => t("失敗"),
        Some(Outcome::Denied) => t("拒否"),
        Some(Outcome::Cancelled) => t("取り消し"),
        Some(Outcome::Unknown) => t("不明"),
    }
}

/// One response's calls as one line; open it for the list, press a call for its viewer (ui.md §1-8).
#[component]
fn ToolLine(session: String, calls: Vec<CallView>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut open = use_signal(|| false);
    let failed = calls
        .iter()
        .any(|c| matches!(c.status, Some(Outcome::Error | Outcome::Denied)));
    rsx! {
        div { class: "g-item", "data-kind": "tools",
            button {
                class: "row-button tool-summary",
                aria_expanded: open(),
                "data-tone": failed.then_some("bad"),
                onclick: move |_| open.toggle(),
                crate::ui::Icon { name: crate::ui::IconName::Terminal }
                span { class: "tool-summary-text", "{tools_line(&calls)}" }
                span { class: "meta tnum", {tf("{}回", &[&calls.len()])} }
                crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
            }
            // An artifact the response wrote opens in the viewer (extensions.md §6.6).
            for path in crate::artifact::written(&calls) {
                button {
                    key: "{path}",
                    class: "row-button tool-summary",
                    onclick: {
                        let v = Viewer::Artifact { session: session.clone(), path: path.clone() };
                        move |_| ctx.open_viewer(v.clone())
                    },
                    span { class: "tool-summary-text", {tf("アーティファクト {}", &[&crate::artifact::name(&path)])} }
                }
            }
            if open() {
                div { class: "tool-list",
                    for c in calls {
                        button {
                            key: "{c.id.0}",
                            class: "tool-item",
                            "data-tone": matches!(c.status, Some(Outcome::Error | Outcome::Denied)).then_some("bad"),
                            onclick: {
                                let v = Viewer::Result { session: session.clone(), call: c.id.0.clone() };
                                move |_| ctx.open_viewer(v.clone())
                            },
                            code { "{c.tool} {c.what}" }
                            span { class: "meta", "{status_label(c.status)}" }
                        }
                    }
                }
            }
        }
    }
}

/// The turn's change summary in one line; it opens the diff viewer (ui.md §5).
#[component]
fn Changes(session: String, seq: u64, files: Vec<FileChange>) -> Element {
    let ctx = use_context::<Ctx>();
    let added: usize = files.iter().map(|f| f.added).sum();
    let removed: usize = files.iter().map(|f| f.removed).sum();
    let autorun = files.iter().any(|f| f.autorun);
    // The `diff` unit off: the line stays (what changed is the log's), the viewer does not open.
    let diff = ctx.part_on("diff");
    rsx! {
        div { class: "g-item", "data-kind": "changes",
            button {
                class: "row-button tnum",
                "data-tone": autorun.then_some("bad"),
                disabled: !diff,
                onclick: move |_| ctx.open_viewer(Viewer::Diff { session: session.clone(), seq }),
                {tf("変更 {} ファイル（+{} −{}）", &[&files.len(), &added, &removed])}
                if autorun {
                    span { class: "meta", {t(" · 自動で動くファイルを含む")} }
                }
            }
        }
    }
}

pub(super) fn choice_label(c: Choice) -> String {
    match c {
        Choice::Allow => t("許可"),
        Choice::Deny => t("拒否"),
    }
}

pub(super) fn scope_label(s: Scope) -> String {
    match s {
        Scope::Once => t("1回だけ許可"),
        Scope::Session => t("このセッション"),
        Scope::Run => t("この作戦"),
        Scope::Always => t("常に"),
    }
}

fn perm_label(m: Mode, a: Approver) -> String {
    match (m, a) {
        (Mode::ReadOnly, _) => t("読取"),
        (Mode::Normal, Approver::Reviewer) => t("自動"),
        (Mode::Normal, _) => t("確認"),
        (Mode::Full, _) => t("フルアクセス"),
    }
}

pub(super) fn mode_label(m: Mode) -> String {
    match m {
        Mode::ReadOnly => t("読取"),
        Mode::Normal => t("確認"),
        Mode::Full => t("フルアクセス"),
    }
}

pub(super) fn approver_label(a: Approver) -> String {
    match a {
        Approver::Human => t("人"),
        Approver::Reviewer => t("審査役"),
        Approver::Developer => t("開発者"),
        Approver::None => t("なし"),
    }
}

/// One card (ui.md §3): what (orange), the actual call in mono, what leaves, the context label,
/// how many wait, and the answers — the narrowest first and default; wider ones show how many
/// they reach; "always" asks once more. A card of several instances answers all at once or one
/// by one (ui.md §6). Every answer quotes the shell's single-use nonce.
#[component]
pub(super) fn CardBox(card: CardView) -> Element {
    match card.kind.clone() {
        CardKind::Approval => rsx! { Approval { card } },
        CardKind::Question { session, questions } => rsx! {
            Question { card, session, questions }
        },
        CardKind::Failure { session, what } => rsx! { Failure { card, session, what } },
    }
}

/// The nonce that dismisses a question or failure card (it has no instances).
fn dismiss_nonce(ctx: &Ctx, card: &CardView) -> Option<String> {
    ctx.nonces
        .read()
        .get(&(card.request.clone(), InstanceKey(String::new())))
        .cloned()
}

/// The most one attachment may hold: the Host's `PUT_MAX` (log10_host::transport).
const PUT_MAX: u64 = 4 * 1024 * 1024;

/// Files picked, dropped or pasted: each one's bytes go to the Host (`Put`) and the message
/// names it by its hash; one over [`PUT_MAX`] is refused with a note.
fn attach_files(
    ctx: Ctx,
    mut attached: Signal<Vec<(String, String, log10_proto::Blob)>>,
    files: Vec<dioxus::html::FileData>,
) {
    spawn(async move {
        for f in files {
            let name = f.name();
            if f.size() > PUT_MAX {
                ctx.say(tf("{} は大きすぎて添付できません", &[&name]));
                continue;
            }
            let mime = f
                .content_type()
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| "application/octet-stream".into());
            if let Ok(bytes) = f.read_bytes().await {
                let data = bytes.to_vec();
                let hash = *blake3::hash(&data).as_bytes();
                ctx.send(Command::Put { data });
                attached.write().push((name, mime, log10_proto::Blob(hash)));
            }
        }
    });
}

/// The files of a paste (a copied image, a copied file), as the file picker gives them.
fn pasted_files(e: &ClipboardEvent) -> Vec<dioxus::html::FileData> {
    use wasm_bindgen::JsCast;
    let Some(list) = e
        .data()
        .downcast::<web_sys::Event>()
        .and_then(|ev| ev.dyn_ref::<web_sys::ClipboardEvent>())
        .and_then(web_sys::ClipboardEvent::clipboard_data)
        .and_then(|d| d.files())
    else {
        return Vec::new();
    };
    (0..list.length())
        .filter_map(|i| list.get(i))
        .filter_map(|f| {
            let reader = web_sys::FileReader::new().ok()?;
            Some(dioxus::html::FileData::new(dioxus::web::WebFileData::new(
                f, reader,
            )))
        })
        .collect()
}

/// A question card (ui.md §3): every question with its options (one, or several where `multi`)
/// and a field to write in; one button says all the answers, in order, as one message in the
/// asking session, and the card is then dismissed.
#[component]
fn Question(card: CardView, session: SessionId, questions: Vec<log10_proto::Question>) -> Element {
    let ctx = use_context::<Ctx>();
    let nonce = dismiss_nonce(&ctx, &card);
    let ready = ctx.up();
    let n = questions.len();
    let mut picked = use_signal(|| vec![Vec::<usize>::new(); n]);
    let mut written = use_signal(|| vec![String::new(); n]);
    let qs = questions.clone();
    let send = move |_| {
        let picked = picked.peek().clone();
        let written = written.peek().clone();
        let answers: Vec<String> = qs
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let mut parts: Vec<String> = picked
                    .get(i)
                    .into_iter()
                    .flatten()
                    .filter_map(|&o| q.options.get(o).cloned())
                    .collect();
                if let Some(w) = written.get(i).filter(|w| !w.trim().is_empty()) {
                    parts.push(w.trim().to_owned());
                }
                parts.join(", ")
            })
            .collect();
        ctx.front(&session, log10_proto::answers(&qs, &answers));
        if let Some(n) = nonce.clone() {
            ctx.answer(n, Choice::Allow, Scope::Once);
        }
    };
    rsx! {
        div { class: "approval-card", role: "group", aria_label: t("質問"),
            for (i , multi , q) in questions.into_iter().enumerate().map(|(i, q)| (i, q.multi, q)) {
                div { key: "{i}", class: "group",
                    p { class: "approval-sentence g-ask", "{i + 1}. {q.question}" }
                    if multi {
                        p { class: "hint", {t("複数選べます")} }
                    }
                    div { class: "approval-actions",
                        for (o , label) in q.options.iter().cloned().enumerate() {
                            button {
                                key: "{o}",
                                class: "chip-choice",
                                aria_pressed: picked.read().get(i).is_some_and(|p| p.contains(&o)),
                                disabled: !ready,
                                onclick: move |_| {
                                    let mut all = picked.write();
                                    if let Some(p) = all.get_mut(i) {
                                        if let Some(at) = p.iter().position(|x| *x == o) {
                                            p.remove(at);
                                        } else if multi {
                                            p.push(o);
                                        } else {
                                            *p = vec![o];
                                        }
                                    }
                                },
                                "{o + 1}. {label}"
                            }
                        }
                    }
                    input {
                        class: "field-input",
                        r#type: "text",
                        aria_label: t("自由に書く"),
                        placeholder: t("自由に書く"),
                        value: written.read().get(i).cloned().unwrap_or_default(),
                        oninput: move |e| {
                            if let Some(w) = written.write().get_mut(i) {
                                *w = e.value();
                            }
                        },
                    }
                }
            }
            div { class: "approval-actions",
                button { class: "approval-allow", disabled: !ready, onclick: send, {t("答える")} }
            }
        }
    }
}

/// A failure (ui.md §3): what fell, then open, stop or dismiss.
#[component]
fn Failure(card: CardView, session: SessionId, what: String) -> Element {
    let ctx = use_context::<Ctx>();
    let nonce = dismiss_nonce(&ctx, &card);
    let (open_id, stop_id) = (session.clone(), session);
    rsx! {
        div { class: "approval-card", role: "group", aria_label: t("失敗"),
            p { class: "approval-sentence", "data-tone": "bad", "{what}" }
            div { class: "approval-actions",
                button { class: "approval-allow", onclick: move |_| ctx.open_session(&open_id), {t("開く")} }
                // shortcut: restore-and-continue needs a Host command; enable it then.
                button { class: "btn", disabled: true, title: t("Host に戻す操作がまだありません"), {t("戻して続ける")} }
                button {
                    class: "btn",
                    onclick: move |_| {
                        ctx.stop(&stop_id);
                    },
                    {t("止める")}
                }
                button {
                    class: "btn",
                    "data-kind": "quiet",
                    disabled: nonce.is_none(),
                    onclick: move |_| {
                        if let Some(n) = nonce.clone() {
                            ctx.answer(n, Choice::Deny, Scope::Once);
                        }
                    },
                    {t("閉じる")}
                }
            }
        }
    }
}

#[component]
fn Approval(card: CardView) -> Element {
    let ctx = use_context::<Ctx>();
    let mut open = use_signal(|| false);
    let external = card.labels.0.iter().any(|l| l.0 == EXTERNAL);
    let total: u32 = card.instances.iter().map(|i| i.count).sum();
    let nonces = ctx.nonces.read().clone();
    let all: Vec<String> = card
        .instances
        .iter()
        .filter_map(|i| nonces.get(&(card.request.clone(), i.key.clone())).cloned())
        .collect();
    let ready = ctx.up() && all.len() == card.instances.len();
    let several = card.instances.len() > 1;
    let answer_all = move |choice: Choice, all: Vec<String>| {
        for n in all {
            ctx.answer(n, choice, Scope::Once);
        }
    };
    rsx! {
        div { class: "approval-card", role: "group", aria_label: t("承認"),
            if external {
                p { class: "meta", {t("外部の内容を読んだ後です")} }
            }
            p { class: "approval-sentence g-ask",
                "{card.scope.tool} → {card.scope.target.0}"
                if total > 1 {
                    crate::ui::Badge { {tf("{} 体", &[&total])} }
                }
            }
            if several {
                div { class: "approval-actions",
                    button {
                        class: "approval-allow",
                        disabled: !ready,
                        onclick: {
                            let all = all.clone();
                            move |_| answer_all(Choice::Allow, all.clone())
                        },
                        {tf("全部に 1回だけ許可（{}）", &[&total])}
                    }
                    button {
                        class: "approval-deny",
                        disabled: !ready,
                        onclick: {
                            let all = all.clone();
                            move |_| answer_all(Choice::Deny, all.clone())
                        },
                        {t("全部拒否")}
                    }
                    button { class: "btn", "data-kind": "quiet", aria_expanded: open(), onclick: move |_| open.toggle(),
                        {tf("中身 {} 件", &[&card.instances.len()])}
                    }
                }
            }
            if !several || open() {
                for inst in card.instances.iter().cloned() {
                    Instance {
                        key: "{inst.key.0}",
                        nonce: nonces.get(&(card.request.clone(), inst.key.clone())).cloned(),
                        inst,
                    }
                }
            }
        }
    }
}

#[component]
fn Instance(inst: InstanceView, nonce: Option<String>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut armed = use_signal(|| false);
    let mut scopes = if inst.scopes.is_empty() {
        vec![Scope::Once]
    } else {
        inst.scopes.clone()
    };
    scopes.sort();
    let ready = nonce.is_some() && ctx.up();
    let answer = move |choice: Choice, scope: Scope| {
        if let Some(n) = nonce.clone() {
            ctx.answer(n, choice, scope);
        }
    };
    rsx! {
        div { class: "approval-review",
            if let Some(d) = inst.details.first() {
                pre { class: "approval-body", "{d}" }
            }
            for d in inst.details.iter().skip(1) {
                pre { class: "approval-body", "{d}" }
            }
            p { class: "approval-destination meta", {tf("外に出るもの: {}", &[&inst.touch.target.0])} }
            if inst.more > 0 {
                p { class: "hint", {tf("ほか {} 件", &[&inst.more])} }
            }
            div { class: "approval-actions",
                for (i , s) in scopes.into_iter().enumerate() {
                    button {
                        key: "{i}",
                        class: if i == 0 { "approval-allow" } else { "btn" },
                        disabled: !ready,
                        autofocus: i == 0,
                        onclick: {
                            let answer = answer.clone();
                            move |_| {
                                if s == Scope::Always && !armed() {
                                    armed.set(true);
                                } else {
                                    answer(Choice::Allow, s);
                                }
                            }
                        },
                        if s == Scope::Always && armed() {
                            {t("もう一度押すと常に許可")}
                        } else if i > 0 && inst.count > 1 {
                            {tf("{}（{}）", &[&scope_label(s), &inst.count])}
                        } else {
                            {scope_label(s)}
                        }
                    }
                }
                button {
                    class: "approval-deny",
                    disabled: !ready,
                    onclick: {
                        let answer = answer.clone();
                        move |_| answer(Choice::Deny, Scope::Once)
                    },
                    {t("拒否")}
                }
            }
        }
    }
}

/// What sending the composer's text does (ui.md §2): `!command` runs it in the shell, anything
/// else is said to the agent. A `/name` line goes as said too: the Host runs it as the person, and
/// a skill's turn goes on to the model (`try_slash`).
fn say(session: &SessionId, text: &str) -> Command {
    if let Some(cmd) = text
        .strip_prefix('!')
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        return Command::Run {
            session: session.clone(),
            tool: "bash".into(),
            args: Json(serde_json::json!({ "command": cmd }).to_string()),
        };
    }
    Command::Submit {
        session: session.clone(),
        parts: vec![Part::Text(text.to_owned())],
    }
}

/// The composer (ui.md §2): Enter sends, Shift+Enter breaks the line, `/` lists the session's
/// tools filtered as you type (↑↓, Tab or Enter, Esc closes), a recognised `/name` is blue, the
/// left chip switches the mode, the model chip switches the model, Ctrl+. stops the turn. The IME
/// owns every key while it composes.
type ComposerConfig = (
    Mode,
    Approver,
    String,
    String,
    Option<String>,
    Option<String>,
);

#[component]
fn Composer(
    id: String,
    tools: Vec<ToolInfo>,
    running: bool,
    config: Option<ComposerConfig>,
) -> Element {
    let infos = tools;
    let summary_of = |n: &str| {
        infos
            .iter()
            .find(|t| t.name == n)
            .map(|t| t.summary.clone())
            .unwrap_or_default()
    };
    let tools: Vec<String> = infos.iter().map(|t| t.name.clone()).collect();
    let ctx = use_context::<Ctx>();
    let mut pick = use_signal(|| 0_usize);
    let mut closed = use_signal(|| false);
    let mut models = use_signal(|| false);
    let mut perms = use_signal(|| false);
    let mut choosing_ws = use_signal(|| false);
    let model_text = use_signal(String::new);
    let mut attached = use_signal(Vec::<(String, String, log10_proto::Blob)>::new);
    use_hook(move || ctx.read(crate::msg::FileRef::Home("providers.toml".into())));
    let mut drafts = ctx.drafts;
    let t_ = drafts.read().get(&id).cloned().unwrap_or_default();
    // The `/` list: the tool search's own ranking, at most 8 rows, each with its kind (ui.md §2).
    let picked: Vec<crate::slash::Row> = match last_token(&t_).strip_prefix('/') {
        Some(p) if !closed() => crate::slash::rows(&infos, p),
        _ => Vec::new(),
    };
    let matches: Vec<String> = picked.iter().map(|r| r.name.clone()).collect();
    let open = !matches.is_empty();
    let sel = pick().min(matches.len().saturating_sub(1));
    let known = |n: &str| tools.iter().any(|t| t == n);
    // Once a command is chosen, what it takes stays in view while the rest is typed.
    let hint = t_
        .trim_start()
        .strip_prefix('/')
        .and_then(|r| r.split_whitespace().next())
        .filter(|n| !open && known(n))
        .map(|n| (n.to_owned(), summary_of(n)))
        .filter(|(_, s)| !s.is_empty());
    let runs: Vec<(bool, String)> = spans(&t_, &known)
        .into_iter()
        .map(|(c, s)| (c, s.to_owned()))
        .collect();
    let sid = SessionId(id.clone());
    let key = id.clone();
    let set = use_callback(move |text: String| {
        drafts.write().insert(key.clone(), text);
    });
    let keys = matches.clone();
    let (stop_id, cur) = (sid.clone(), t_.clone());
    let (mode, approver, model, ws, effort, provider) = config.unwrap_or((
        Mode::Normal,
        Approver::Human,
        String::new(),
        String::new(),
        None,
        None,
    ));
    let (model_id, stop2, queue_id) = (sid.clone(), sid.clone(), sid.clone());
    let pending = ctx
        .turns
        .read()
        .get(&sid)
        .map(|s| s.pending.clone())
        .unwrap_or_default();
    let can_edit = t_.is_empty() && attached.read().is_empty();
    let complete_first = open && !known(t_.trim().trim_start_matches('/'));
    let mut full_armed = use_signal(|| false);
    let stopping = ctx.is_stopping(&sid);
    let can_send = !t_.trim().is_empty() || !attached.read().is_empty();
    let send_now = {
        let sid = sid.clone();
        let value = t_.clone();
        move |interrupt: bool| {
            if *ctx.link.peek() != Link::Up {
                return;
            }
            let files = std::mem::take(&mut *attached.write());
            let text = value.trim().to_owned();
            if text.is_empty() && files.is_empty() {
                return;
            }
            let command = if files.is_empty() {
                say(&sid, &text)
            } else {
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(Part::Text(text.clone()));
                }
                for (name, media, blob) in &files {
                    parts.push(Part::Attachment {
                        name: name.clone(),
                        media: media.clone(),
                        blob: *blob,
                    });
                }
                Command::Submit {
                    session: sid.clone(),
                    parts,
                }
            };
            ctx.enqueue(
                &sid,
                Queued {
                    text,
                    files,
                    command,
                },
                interrupt,
            );
            set.call(String::new());
            ctx.save();
        }
    };
    let mut send_enter = send_now.clone();
    let mut send_click = send_now;
    rsx! {
        if running {
            div {
                class: "status-line",
                "data-phase": if stopping { "stopping" } else { "thinking" },
                role: "status",
                "aria-live": "polite",
                span { class: "spinner", aria_hidden: "true" }
                span { class: "status-text",
                    {if stopping { t("停止中…（もう一度「止める」で画面を解放）") } else { t("応答中") }}
                }
            }
        }
        div {
            class: "composer",
            title: t("ここに落とすと添付"),
            // Dropped files are attached (ui.md §2); the page itself never opens them.
            ondragover: move |e| e.prevent_default(),
            ondrop: move |e| {
                e.prevent_default();
                attach_files(ctx, attached, e.files());
            },
            // Pasted files are attached; pasted text goes into the field as usual.
            onpaste: move |e| {
                let files = pasted_files(&e);
                if !files.is_empty() {
                    e.prevent_default();
                    attach_files(ctx, attached, files);
                }
            },
            if open {
                div { class: "composer-picker slash-list", role: "listbox",
                    for (i , r) in picked.into_iter().enumerate() {
                        div {
                            key: "{r.name}",
                            title: "{r.summary}",
                            class: "tool-item",
                            role: "option",
                            aria_selected: i == sel,
                            "aria-current": i == sel,
                            onmousedown: move |e| e.prevent_default(),
                            onclick: {
                                let (c, cur) = (r.name.clone(), cur.clone());
                                move |_| set.call(complete(&cur, &c))
                            },
                            code { "/{r.name}" }
                            span { class: "slash-kind", {t(r.kind)} }
                            if r.asks {
                                span { class: "slash-asks", {t("確認あり")} }
                            }
                            span { class: "tool-hint", "{r.summary}" }
                        }
                    }
                }
            }
            if let Some((name, summary)) = hint {
                div { class: "composer-hint", role: "note",
                    code { "/{name}" }
                    span { "{summary}" }
                }
            }
            div { class: "g-field",
                div { class: "mirror", aria_hidden: "true",
                    for (cmd , s) in runs {
                        span { class: if cmd { "cmd" }, "{s}" }
                    }
                }
                textarea {
                    rows: 3,
                    aria_label: t("メッセージ"),
                    placeholder: t("メッセージ（/ で道具）"),
                    value: "{t_}",
                    oninput: move |e| {
                        set.call(e.value());
                        pick.set(0);
                        closed.set(false);
                    },
                    onblur: move |_| ctx.save(),
                    onkeydown: move |e| {
                        if e.is_composing() {
                            return;
                        }
                        let n = keys.len();
                        let ctrl = e.modifiers().ctrl() || e.modifiers().meta();
                        let stop = ctx.prefs.peek().key("stop");
                        if crate::prefs::matches(&stop, &e.key().to_string(), ctrl, e.modifiers().shift(), e.modifiers().alt()) {
                            e.prevent_default();
                            ctx.stop(&stop_id);
                            return;
                        }
                        match e.key() {
                            Key::Escape if open => closed.set(true),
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
                                if let Some(c) = keys.get(sel) {
                                    set.call(complete(&t_, c));
                                }
                            }
                            Key::Enter if !e.modifiers().shift() => {
                                e.prevent_default();
                                if complete_first && !ctrl {
                                    if let Some(c) = keys.get(sel) {
                                        set.call(complete(&t_, c));
                                    }
                                } else {
                                    send_enter(ctrl);
                                }
                            }
                            _ => {}
                        }
                    },
                }
            }
            for (i, queued) in pending.into_iter().enumerate() {
            div { class: "composer-bottom",
                span { {cut(&queued.text, 70)} }
                for (name, _, _) in queued.files {
                    span { "{name}" }
                }
                button { class: "btn", onclick: {
                    let sid = queue_id.clone();
                    move |_| {
                        if let Some(message) = ctx.remove_queued(&sid, i) {
                            ctx.enqueue(&sid, message, true);
                        }
                    }
                }, {t("割り込み")} }
                button { class: "btn", disabled: !can_edit, onclick: {
                    let sid = queue_id.clone();
                    move |_| {
                        if let Some(message) = ctx.remove_queued(&sid, i) {
                            set.call(message.text);
                            attached.set(message.files);
                        }
                    }
                }, {t("編集")} }
                button { class: "btn", onclick: {
                    let sid = queue_id.clone();
                    move |_| { ctx.remove_queued(&sid, i); }
                }, {t("取り消す")} }
            }
        }
        if !attached.read().is_empty() {
                div { class: "composer-bottom",
                    for (i , (name , _ , _)) in attached.read().iter().enumerate() {
                        button {
                            key: "{i}-{name}",
                            class: "chip",
                            title: t("クリックで添付を外す"),
                            onclick: move |_| { attached.write().remove(i); },
                            "{name} ×"
                        }
                    }
                }
            }
            div { class: "composer-bottom",
                label { class: "icon-btn composer-attach", title: t("ファイルを添付"), aria_label: t("ファイルを添付"),
                    crate::ui::Icon { name: crate::ui::IconName::Plus }
                    input {
                        r#type: "file",
                        multiple: true,
                        onchange: move |e| attach_files(ctx, attached, e.files()),
                    }
                }
                button {
                    class: "chip chip-select",
                    aria_expanded: models(),
                    onclick: move |_| {
                        perms.set(false);
                        choosing_ws.set(false);
                        models.toggle();
                    },
                    {
                        let m_label = match (&provider, model.is_empty()) {
                            (_, true) => t("モデル"),
                            (Some(p), false) => format!("{p} / {model}"),
                            (None, false) => model.clone(),
                        };
                        let e_label = effort.clone().unwrap_or_else(|| t("既定"));
                        rsx! {
                            span { "{m_label} · {e_label}" }
                            crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
                        }
                    }
                }
                {
                    let eff_ws = if ws.is_empty() {
                        ctx.workspace.read().clone()
                    } else {
                        ws.clone()
                    };
                    let show_ws_chip = *ctx.sidebar_collapsed.read()
                        || (!eff_ws.is_empty() && !super::desk::same_ws(&eff_ws, &ctx.workspace.read()));
                    let eff_ws_label = if eff_ws.is_empty() {
                        t("プロジェクトを選択")
                    } else {
                        cut(
                            eff_ws
                                .rsplit(['/', '\\'])
                                .find(|s| !s.is_empty())
                                .unwrap_or(&eff_ws),
                            20,
                        )
                    };
                    show_ws_chip.then(|| rsx! {
                        button {
                            class: "chip chip-select",
                            title: "{eff_ws}",
                            aria_expanded: choosing_ws(),
                            onclick: move |_| {
                                models.set(false);
                                perms.set(false);
                                full_armed.set(false);
                                choosing_ws.toggle();
                            },
                            crate::ui::Icon { name: crate::ui::IconName::Folder }
                            span { "{eff_ws_label}" }
                            crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
                        }
                    })
                }
                span { class: "spacer" }
                super::stats_panel::StatsChip { session: id.clone() }
                button {
                    class: "chip-choice chip-select",
                    "data-tone": (mode == Mode::Full).then_some("bad"),
                    aria_expanded: perms(),
                    onclick: move |_| {
                        models.set(false);
                        choosing_ws.set(false);
                        full_armed.set(false);
                        perms.toggle();
                    },
                    crate::ui::Icon { name: crate::ui::IconName::Lock }
                    "{perm_label(mode, approver)}"
                    crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
                }
                if running {
                    button {
                        class: "row-button stop-button",
                        r#type: "button",
                        title: tf("止める（{}）", &[&ctx.prefs.read().key("stop")]),
                        onclick: move |_| {
                            ctx.stop(&stop2);
                        },
                        crate::ui::Icon { name: crate::ui::IconName::Stop }
                        {if stopping { t("強制終了") } else { t("止める") }}
                    }
                }
                if !running || can_send {
                    crate::ui::IconButton {
                        icon: crate::ui::IconName::Send,
                        label: t("送信"),
                        primary: true,
                        disabled: !can_send || !ctx.up(),
                        onclick: move |_| send_click(false),
                    }
                }
            }
            if perms() {
                PermPickerPopover {
                    mode: mode,
                    approver: approver,
                    full_armed: full_armed,
                    on_close: move |()| {
                        perms.set(false);
                        full_armed.set(false);
                    },
                    on_pick: {
                        let id = sid.clone();
                        move |(next_mode, next_approver): (Mode, Approver)| {
                            match (next_mode, next_approver) {
                                (Mode::ReadOnly, _) => ctx.front(&id, "/mode read_only".into()),
                                (Mode::Full, _) => ctx.front(&id, "/mode full".into()),
                                (Mode::Normal, Approver::Reviewer) => {
                                    ctx.front(&id, "/approver reviewer".into());
                                    ctx.front(&id, "/mode normal".into());
                                }
                                (Mode::Normal, _) => {
                                    ctx.front(&id, "/approver human".into());
                                    ctx.front(&id, "/mode normal".into());
                                }
                            }
                            perms.set(false);
                            full_armed.set(false);
                        }
                    },
                }
            }
            if models() {
                crate::ui::Popover {
                    onclose: move |()| {
                        models.set(false);
                        full_armed.set(false);
                    },
                    {
                        let pick_id = sid.clone();
                        let enter_id = model_id.clone();
                        let effort_id = sid.clone();
                        let enter_prov = provider.clone();
                        rsx! {
                            ModelPickerBody {
                                model_text,
                                effort: effort.clone(),
                                on_close: move |()| {
                                    models.set(false);
                                    full_armed.set(false);
                                },
                                on_pick: move |(mid, prov): (String, Option<String>)| {
                                    let p_cmd = prov.as_deref().unwrap_or("default");
                                    ctx.front(&pick_id, format!("/provider {p_cmd}"));
                                    ctx.front(&pick_id, format!("/model {mid}"));
                                    let mut p = ctx.prefs.peek().clone();
                                    p.remember_model(&mid, prov.as_deref());
                                    ctx.set_prefs(p);
                                    models.set(false);
                                    full_armed.set(false);
                                },
                                on_enter_raw: move |mid: String| {
                                    ctx.front(&enter_id, format!("/model {mid}"));
                                    let mut p = ctx.prefs.peek().clone();
                                    p.remember_model(&mid, enter_prov.as_deref());
                                    ctx.set_prefs(p);
                                    models.set(false);
                                    full_armed.set(false);
                                },
                                on_effort: move |lvl: &'static str| {
                                    ctx.front(&effort_id, format!("/effort {lvl}"));
                                },
                            }
                        }
                    }
                }
            }
            if choosing_ws() {
                super::desk::WorkspaceChooser {
                    recent: ctx.prefs.read().workspaces.clone(),
                    upward: true,
                    switch_session: true,
                    done: move |_| choosing_ws.set(false),
                }
            }
        }
    }
}

#[component]
fn PermPickerPopover(
    mode: Mode,
    approver: Approver,
    full_armed: Signal<bool>,
    on_close: EventHandler<()>,
    on_pick: EventHandler<(Mode, Approver)>,
) -> Element {
    rsx! {
        crate::ui::Popover {
            onclose: move |()| on_close.call(()),
            div { class: "actions",
                button {
                    class: "chip-choice",
                    "aria-pressed": mode == Mode::ReadOnly,
                    onclick: move |_| on_pick.call((Mode::ReadOnly, Approver::Human)),
                    {t("読取")}
                }
                button {
                    class: "chip-choice",
                    "aria-pressed": mode == Mode::Normal && approver != Approver::Reviewer,
                    onclick: move |_| on_pick.call((Mode::Normal, Approver::Human)),
                    {t("確認")}
                }
                button {
                    class: "chip-choice",
                    "aria-pressed": mode == Mode::Normal && approver == Approver::Reviewer,
                    onclick: move |_| on_pick.call((Mode::Normal, Approver::Reviewer)),
                    {t("自動")}
                }
                button {
                    class: "btn",
                    "data-tone": "bad",
                    onclick: move |_| {
                        if full_armed() {
                            on_pick.call((Mode::Full, Approver::Human));
                        } else {
                            full_armed.set(true);
                        }
                    },
                    if full_armed() { {t("もう一度押すとフルアクセスになる")} } else { {t("フルアクセス")} }
                }
            }
        }
    }
}

#[component]
fn ModelPickerBody(
    model_text: Signal<String>,
    effort: Option<String>,
    on_close: EventHandler<()>,
    on_pick: EventHandler<(String, Option<String>)>,
    on_enter_raw: EventHandler<String>,
    on_effort: EventHandler<&'static str>,
) -> Element {
    let ctx = use_context::<Ctx>();
    use_hook(move || {
        let prov_ref = crate::msg::FileRef::Home("providers.toml".into());
        let prov_text = ctx.files.peek().get(&prov_ref).and_then(|f| f.text.clone());
        match prov_text {
            None => ctx.read(prov_ref),
            Some(text) => {
                let parsed = super::settings::parse_providers(&text);
                let missing: Vec<String> = {
                    let cat = ctx.catalog.peek();
                    let loading = ctx.catalog_loading.peek();
                    parsed
                        .into_iter()
                        .filter(|p| {
                            p.enabled && !cat.contains_key(&p.name) && !loading.contains(&p.name)
                        })
                        .map(|p| p.name)
                        .collect()
                };
                for p in missing {
                    ctx.refresh_models(Some(p));
                }
            }
        }
    });
    let needle = model_text().trim().to_lowercase();
    let empty_needle = needle.is_empty();
    let prefs = ctx.prefs.read();
    let prov_text = ctx
        .files
        .read()
        .get(&crate::msg::FileRef::Home("providers.toml".into()))
        .and_then(|f| f.text.clone())
        .unwrap_or_default();
    let parsed_providers = super::settings::parse_providers(&prov_text);
    let all_models = super::settings::effective_models_of(&ctx, &parsed_providers, None);
    let recent: Vec<_> = prefs
        .recent_models
        .iter()
        .take(10)
        .filter(|m| {
            all_models
                .iter()
                .any(|a| !a.manual && a.enabled && a.id == m.id && a.provider == m.provider)
        })
        .filter(|m| {
            empty_needle
                || m.id.to_lowercase().contains(&needle)
                || m.provider
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&needle)
        })
        .cloned()
        .collect();
    drop(prefs);
    let available: Vec<_> = all_models
        .iter()
        .filter(|m| !m.manual && m.enabled)
        .filter(|m| {
            empty_needle
                || m.id.to_lowercase().contains(&needle)
                || m.label
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&needle)
                || m.provider
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&needle)
        })
        .take(100)
        .cloned()
        .collect();
    let is_loading = !ctx.catalog_loading.read().is_empty();
    rsx! {
        div { class: "composer-search",
            input {
                class: "field-input",
                aria_label: t("モデルの絞り込み・名前入力"),
                placeholder: t("モデルを絞り込む、または手動追加して Enter"),
                value: "{model_text}",
                oninput: move |e| model_text.set(e.value()),
                onkeydown: move |e: KeyboardEvent| {
                    if e.key() == Key::Escape {
                        on_close.call(());
                    } else if e.key() == Key::Enter && !e.is_composing() && !model_text().trim().is_empty() {
                        on_enter_raw.call(model_text().trim().to_owned());
                    }
                },
            }
            button {
                class: "btn",
                disabled: is_loading,
                onclick: move |_| ctx.refresh_models(None),
                {t("再取得")}
            }
            button {
                class: "btn",
                "data-kind": "quiet",
                onclick: move |_| {
                    on_close.call(());
                    let mut ov = ctx.overlay;
                    ov.set(crate::view::Overlay::Settings);
                },
                {t("プロバイダ設定")}
            }
        }
        // Effort sits at the top of the same card so a long model list never hides it.
        div { class: "actions", role: "group", aria_label: t("推論レベル"),
            span { class: "meta", {t("推論レベル")} }
            for lvl in ["default", "low", "medium", "high", "off"] {
                button {
                    key: "{lvl}",
                    class: "chip-choice",
                    "aria-pressed": if lvl == "default" { effort.is_none() } else { effort.as_deref() == Some(lvl) },
                    onclick: move |_| on_effort.call(lvl),
                    {if lvl == "default" { t("既定") } else { lvl.to_owned() }}
                }
            }
        }
        if is_loading {
            p { class: "meta", {t("モデル一覧を取得中…")} }
        } else if available.is_empty() {
            p { class: "meta", {t("有効なプロバイダの取得済みモデルがありません")} }
        }
        if !recent.is_empty() {
            p { class: "meta", {t("最近使ったモデル（最大 10 件）")} }
            div { class: "tool-list", role: "listbox",
                for (idx, m) in recent.into_iter().enumerate() {
                    {
                        let meta_info = all_models
                            .iter()
                            .find(|x| x.id == m.id && x.provider == m.provider)
                            .map(|x| super::settings::model_badges(x.context_window, x.reasoning, x.vision))
                            .unwrap_or_default();
                        let mid = m.id.clone();
                        let prov = m.provider.clone();
                        rsx! {
                            button {
                                key: "r-{idx}-{m.id}",
                                class: "tool-item",
                                role: "option",
                                onclick: move |_| on_pick.call((mid.clone(), prov.clone())),
                                span { class: "meta", {m.provider.as_deref().map_or_else(|| t("既定"), super::settings::provider_label)} }
                                code { "{m.id}" }
                                if !meta_info.is_empty() {
                                    span { class: "meta", "{meta_info}" }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !available.is_empty() {
            p { class: "meta", {t("利用可能なモデル")} }
            div { class: "tool-list", role: "listbox",
                for (idx, m) in available.into_iter().enumerate() {
                    {
                        let badges = super::settings::model_badges(m.context_window, m.reasoning, m.vision);
                        let mid = m.id.clone();
                        let prov = m.provider.clone();
                        rsx! {
                            button {
                                key: "a-{idx}-{m.id}",
                                class: "tool-item",
                                role: "option",
                                onclick: move |_| on_pick.call((mid.clone(), prov.clone())),
                                span { class: "meta", {m.provider.as_deref().map_or_else(|| t("既定"), super::settings::provider_label)} }
                                code { "{m.id}" }
                                if !badges.is_empty() {
                                    span { class: "meta", "{badges}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Always-visible composer for a blank/new session (Claude/Gemini/ChatGPT style).
#[component]
pub(super) fn NewSessionComposer() -> Element {
    let ctx = use_context::<Ctx>();
    let mut text = use_signal(String::new);
    let mut models = use_signal(|| false);
    let model_text = use_signal(String::new);
    let mut chosen_provider = use_signal(|| None::<String>);
    let mut chosen_model = use_signal(String::new);
    let mut chosen_effort = use_signal(|| None::<String>);
    let mut chosen_mode = use_signal(|| Mode::Normal);
    let mut chosen_approver = use_signal(|| Approver::Human);
    let mut perms = use_signal(|| false);
    let mut choosing_ws = use_signal(|| false);
    let mut full_armed = use_signal(|| false);
    let mut attached = use_signal(Vec::<(String, String, log10_proto::Blob)>::new);
    use_hook(move || ctx.read(crate::msg::FileRef::Home("providers.toml".into())));
    let can_send = !text().trim().is_empty() || !attached.read().is_empty();
    let ws = ctx.workspace.read().clone();
    let ws_short = cut(
        ws.rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or(&ws),
        20,
    );
    let prefs = ctx.prefs.read().clone();
    let available = super::settings::effective_models(&ctx, None);
    let default_pick = prefs
        .recent_models
        .iter()
        .find(|r| {
            available
                .iter()
                .any(|m| !m.manual && m.enabled && m.id == r.id && m.provider == r.provider)
        })
        .map(|r| (r.id.clone(), r.provider.clone()))
        .or_else(|| {
            available
                .iter()
                .find(|m| !m.manual && m.enabled)
                .map(|m| (m.id.clone(), m.provider.clone()))
        });
    let default_for_send = default_pick.clone();
    let send_now = move || {
        if *ctx.link.peek() != Link::Up {
            return;
        }
        let body = text().trim().to_owned();
        let files = std::mem::take(&mut *attached.write());
        if body.is_empty() && files.is_empty() {
            return;
        }
        let eff_model = if !chosen_model().is_empty() {
            chosen_model()
        } else {
            default_for_send
                .as_ref()
                .map(|(m, _)| m.clone())
                .unwrap_or_default()
        };
        let eff_provider = if !chosen_model().is_empty() {
            chosen_provider()
        } else {
            chosen_provider().or_else(|| default_for_send.as_ref().and_then(|(_, p)| p.clone()))
        };
        let mut queue = Vec::new();
        if let Some(p) = eff_provider {
            let cmd = format!("/provider {p}");
            queue.push(Queued {
                text: cmd.clone(),
                files: Vec::new(),
                command: Command::Submit {
                    session: SessionId(String::new()),
                    parts: vec![Part::Text(cmd)],
                },
            });
        }
        if let Some(e) = chosen_effort() {
            let cmd = format!("/effort {e}");
            queue.push(Queued {
                text: cmd.clone(),
                files: Vec::new(),
                command: Command::Submit {
                    session: SessionId(String::new()),
                    parts: vec![Part::Text(cmd)],
                },
            });
        }
        let mut parts = Vec::new();
        if !body.is_empty() {
            parts.push(Part::Text(body.clone()));
        }
        for (name, media, blob) in &files {
            parts.push(Part::Attachment {
                name: name.clone(),
                media: media.clone(),
                blob: *blob,
            });
        }
        queue.push(Queued {
            text: body,
            files,
            command: Command::Submit {
                session: SessionId(String::new()),
                parts,
            },
        });
        ctx.new_session_with(
            eff_model,
            Some(chosen_mode()),
            Some(chosen_approver()),
            queue,
        );
        text.set(String::new());
    };
    let mut send_enter = send_now.clone();
    let mut send_click = send_now;
    let (disp_prov, disp_model) = if chosen_model().is_empty() {
        default_pick
            .as_ref()
            .map_or((chosen_provider(), String::new()), |(m, p)| {
                (p.clone(), m.clone())
            })
    } else {
        (chosen_provider(), chosen_model())
    };
    let m_label = match (disp_prov, disp_model.is_empty()) {
        (_, true) => t("モデル"),
        (Some(p), false) => format!("{p} / {disp_model}"),
        (None, false) => disp_model,
    };
    let e_label = chosen_effort().unwrap_or_else(|| t("既定"));
    let recent_ws = prefs.workspaces.clone();
    let ws_label = if ws.is_empty() {
        t("プロジェクトを選択")
    } else {
        ws_short.clone()
    };
    rsx! {
        div { class: "conversation new-session-empty",
            div { class: "welcome-hero",
                div { class: "welcome-icon",
                    crate::ui::Icon { name: crate::ui::IconName::Sparkles }
                }
                h1 { class: "welcome-title", {t("何をお手伝いしましょうか？")} }
                p { class: "welcome-sub", {t("コードの調査・編集・コマンド実行まで、プロジェクトを選んでそのまま話しかけられます。")} }
            }
            div {
                class: "composer",
                title: t("ここに落とすと添付"),
                ondragover: move |e| e.prevent_default(),
                ondrop: move |e| {
                    e.prevent_default();
                    attach_files(ctx, attached, e.files());
                },
                onpaste: move |e| {
                    let files = pasted_files(&e);
                    if !files.is_empty() {
                        e.prevent_default();
                        attach_files(ctx, attached, files);
                    }
                },
                div { class: "g-field",
                    textarea {
                        rows: 3,
                        aria_label: t("メッセージ"),
                        placeholder: t("メッセージを入力…"),
                        value: "{text}",
                        oninput: move |e| text.set(e.value()),
                        onkeydown: move |e: KeyboardEvent| {
                            if e.is_composing() {
                                return;
                            }
                            if e.key() == Key::Enter && !e.modifiers().shift() {
                                e.prevent_default();
                                send_enter();
                            }
                        },
                    }
                }
                if !attached.read().is_empty() {
                    div { class: "composer-bottom",
                        for (i, (name, _, _)) in attached.read().iter().enumerate() {
                            button {
                                key: "{i}-{name}",
                                class: "chip",
                                title: t("クリックで添付を外す"),
                                onclick: move |_| { attached.write().remove(i); },
                                "{name} ×"
                            }
                        }
                    }
                }
                div { class: "composer-bottom",
                    label { class: "icon-btn composer-attach", title: t("ファイルを添付"), aria_label: t("ファイルを添付"),
                        crate::ui::Icon { name: crate::ui::IconName::Plus }
                        input {
                            r#type: "file",
                            multiple: true,
                            onchange: move |e| attach_files(ctx, attached, e.files()),
                        }
                    }
                    button {
                        class: "chip chip-select",
                        aria_expanded: models(),
                        onclick: move |_| {
                            perms.set(false);
                            choosing_ws.set(false);
                            models.toggle();
                        },
                        span { "{m_label} · {e_label}" }
                        crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
                    }
                    if *ctx.sidebar_collapsed.read() {
                        button {
                            class: "chip chip-select",
                            title: "{ws}",
                            aria_expanded: choosing_ws(),
                            onclick: move |_| {
                                models.set(false);
                                perms.set(false);
                                full_armed.set(false);
                                choosing_ws.toggle();
                            },
                            crate::ui::Icon { name: crate::ui::IconName::Folder }
                            span { "{ws_label}" }
                            crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
                        }
                    }
                    span { class: "spacer" }
                    button {
                        class: "chip-choice chip-select",
                        "data-tone": (chosen_mode() == Mode::Full).then_some("bad"),
                        aria_expanded: perms(),
                        onclick: move |_| {
                            models.set(false);
                            choosing_ws.set(false);
                            perms.toggle();
                        },
                        crate::ui::Icon { name: crate::ui::IconName::Lock }
                        "{perm_label(chosen_mode(), chosen_approver())}"
                        crate::ui::Icon { name: crate::ui::IconName::ChevronDown }
                    }
                    crate::ui::IconButton {
                        icon: crate::ui::IconName::Send,
                        label: t("送信"),
                        primary: true,
                        disabled: !can_send || !ctx.up(),
                        onclick: move |_| send_click(),
                    }
                }
                if perms() {
                    PermPickerPopover {
                        mode: chosen_mode(),
                        approver: chosen_approver(),
                        full_armed: full_armed,
                        on_close: move |()| {
                            perms.set(false);
                            full_armed.set(false);
                        },
                        on_pick: move |(next_mode, next_approver): (Mode, Approver)| {
                            chosen_mode.set(next_mode);
                            chosen_approver.set(next_approver);
                            perms.set(false);
                            full_armed.set(false);
                        },
                    }
                }
            if models() {
                crate::ui::Popover {
                    onclose: move |()| {
                        models.set(false);
                        full_armed.set(false);
                    },
                    ModelPickerBody {
                        model_text,
                        effort: chosen_effort(),
                        on_close: move |()| {
                            models.set(false);
                            full_armed.set(false);
                        },
                        on_pick: move |(mid, prov): (String, Option<String>)| {
                            chosen_provider.set(prov.clone());
                            chosen_model.set(mid.clone());
                            let mut p = ctx.prefs.peek().clone();
                            p.remember_model(&mid, prov.as_deref());
                            ctx.set_prefs(p);
                            models.set(false);
                        },
                        on_enter_raw: move |mid: String| {
                            chosen_model.set(mid.clone());
                            let mut p = ctx.prefs.peek().clone();
                            p.remember_model(&mid, chosen_provider().as_deref());
                            ctx.set_prefs(p);
                            models.set(false);
                        },
                        on_effort: move |lvl: &'static str| {
                            chosen_effort.set((lvl != "default").then(|| lvl.to_owned()));
                        },
                    }
                }
            }
            if choosing_ws() {
                super::desk::WorkspaceChooser {
                    recent: recent_ws,
                    upward: true,
                    switch_session: false,
                    done: move |_| choosing_ws.set(false),
                }
            }
        }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_line_goes_to_the_host_and_bang_runs_the_shell() {
        let s = SessionId("s".into());
        // The Host decides what `/name` is (a skill goes on to the model), so the line is said.
        for text in ["/review", "/review this file", "/nope"] {
            assert!(matches!(say(&s, text), Command::Submit { .. }), "{text}");
        }
        match say(&s, "!cargo test") {
            Command::Run { tool, args, .. } => {
                assert_eq!(tool, "bash");
                assert_eq!(args.0, r#"{"command":"cargo test"}"#);
            }
            other => panic!("{other:?}"),
        }
    }
}
