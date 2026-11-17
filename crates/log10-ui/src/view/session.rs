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
    Admin, CardKind, CardView, Choice, Command, EXTERNAL, Entry, InstanceKey, InstanceView, Item,
    Json, Mode, Outcome, Part, Scope, SessionId, Speaker, State, Topic, TurnEnd,
};

#[component]
pub(super) fn SessionWindow(id: String) -> Element {
    let ctx = use_context::<Ctx>();
    let sid = SessionId(id.clone());
    let slot = ctx.slot(&Topic::Session(sid.clone()));
    let (items, partial, failed) = slot.map_or((Vec::new(), String::new(), None), |s| {
        let s = s.read();
        let items = match &s.state {
            Some(State::Session(items)) => items.clone(),
            _ => Vec::new(),
        };
        let failed = match &s.ended {
            Some(TurnEnd::Failed { message }) => Some(message.clone()),
            _ => None,
        };
        (items, s.partial.clone(), failed)
    });
    // A turn this page sent, or one streaming from elsewhere (another window, before a reconnect).
    let running = !partial.is_empty()
        || ctx
            .turns
            .read()
            .get(&sid)
            .is_some_and(|s| s.active.is_some());
    let config = items.iter().rev().find_map(|i| match &i.entry {
        Entry::Admin(Admin::Config {
            mode,
            model,
            workspace,
            ..
        }) => Some((*mode, model.clone(), workspace.clone())),
        _ => None,
    });
    let cards: Vec<CardView> =
        ctx.slot(&Topic::Attention)
            .map_or(Vec::new(), |s| match &s.read().state {
                Some(State::Attention(c)) => c.iter().filter(|c| c.root == sid).cloned().collect(),
                _ => Vec::new(),
            });
    let tools: Vec<String> = ctx
        .slot(&Topic::Tools(sid.clone()))
        .map_or(Vec::new(), |s| match &s.read().state {
            Some(State::Tools(t)) => t.iter().map(|t| t.name.clone()).collect(),
            _ => Vec::new(),
        });
    let shown = rows(&items, !running);
    rsx! {
        div { class: "conversation has-content",
            // Items keep their DOM nodes; `content-visibility` (app.css) skips layout and paint of
            // those out of view. shortcut: every row is in the DOM; window it by measured heights
            // if very long sessions get slow.
            div { class: "history selectable", role: "log",
                for r in shown {
                    match r {
                        Row::Item(it) => rsx! { ItemView { key: "i{it.seq.0}", item: *it } },
                        Row::Tools { seq, calls } => rsx! { ToolLine { key: "t{seq.0}", session: id.clone(), calls } },
                        Row::Changes { seq, files } => rsx! { Changes { key: "c{seq.0}", session: id.clone(), seq: seq.0, files } },
                    }
                }
                if !partial.is_empty() {
                    div { class: "g-item", "data-kind": "partial", Markdown { text: partial } }
                }
                if let Some(m) = failed {
                    div { class: "g-item tool-error", {tf("失敗: {}", &[&m])} }
                }
            }
            for c in cards {
                CardBox { key: "{c.request.0}", card: c }
            }
            Composer { id, tools, running, config }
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
            let kind = if matches!(speaker, Speaker::Operator { .. }) {
                "you"
            } else {
                "said"
            };
            rsx! {
                div { class: "g-item", "data-kind": kind,
                    span { class: "meta", "{who(&speaker)}" }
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
        Entry::Admin(a) => {
            let line = match a {
                Admin::Answer {
                    choice,
                    scope,
                    scope_key,
                    ..
                } => tf(
                    "答え: {} {} · {}",
                    &[&scope_key.tool, &choice_label(choice), &scope_label(scope)],
                ),
                Admin::Config { mode, model, .. } => {
                    tf("設定: {} · {}", &[&mode_label(mode), &model])
                }
                other => cut(&format!("{other:?}"), 120),
            };
            rsx! { div { class: "g-item", "data-kind": "admin", "{line}" } }
        }
    }
}

fn status_label(s: Option<Outcome>) -> String {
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
                class: "row-button",
                aria_expanded: open(),
                "data-tone": failed.then_some("bad"),
                onclick: move |_| open.toggle(),
                "⋯ {tools_line(&calls)}  "
                span { class: "meta", {tf("{}回", &[&calls.len()])} }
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
    rsx! {
        div { class: "g-item", "data-kind": "changes",
            button {
                class: "row-button",
                "data-tone": autorun.then_some("bad"),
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

fn mode_label(m: Mode) -> String {
    match m {
        Mode::ReadOnly => t("読取"),
        Mode::Normal => t("確認"),
        Mode::Full => t("全権"),
    }
}

/// One card (ui.md §3): what (orange), the actual call in mono, what leaves, the context label,
/// how many wait, and the answers — the narrowest first and default; wider ones show how many
/// they reach; "always" asks once more. A card of several instances answers all at once or one
/// by one (ui.md §6). Every answer quotes the shell's nonce; the shell holds it 500 ms.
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
                    span { class: "badge", {tf("{} 体", &[&total])} }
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

/// What sending the composer's text does (ui.md §2): a tool's name alone runs that tool as the
/// person, `!command` runs it in the shell, anything else is said to the agent.
fn say(session: &SessionId, text: &str, tools: &[String]) -> Command {
    if let Some(name) = text
        .strip_prefix('/')
        .filter(|n| tools.iter().any(|t| t == n))
    {
        return Command::Run {
            session: session.clone(),
            tool: name.to_owned(),
            args: Json("{}".into()),
        };
    }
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
#[component]
fn Composer(
    id: String,
    tools: Vec<String>,
    running: bool,
    config: Option<(Mode, String, String)>,
) -> Element {
    let ctx = use_context::<Ctx>();
    let mut pick = use_signal(|| 0_usize);
    let mut closed = use_signal(|| false);
    let mut models = use_signal(|| false);
    let mut model_text = use_signal(String::new);
    let mut attached = use_signal(Vec::<(String, String, log10_proto::Blob)>::new);
    let mut drafts = ctx.drafts;
    let t_ = drafts.read().get(&id).cloned().unwrap_or_default();
    let matches: Vec<String> = match last_token(&t_).strip_prefix('/') {
        Some(p) if !closed() => tools
            .iter()
            .filter(|n| n.starts_with(p))
            .take(8)
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let open = !matches.is_empty();
    let sel = pick().min(matches.len().saturating_sub(1));
    let known = |n: &str| tools.iter().any(|t| t == n);
    let runs: Vec<(bool, String)> = spans(&t_, &known)
        .into_iter()
        .map(|(c, s)| (c, s.to_owned()))
        .collect();
    let sid = SessionId(id.clone());
    let key = id.clone();
    let set = use_callback(move |text: String| {
        drafts.write().insert(key.clone(), text);
        ctx.save();
    });
    let keys = matches.clone();
    let (stop_id, cur) = (sid.clone(), t_.clone());
    let (mode, model, ws) = config.unwrap_or((Mode::Normal, String::new(), String::new()));
    // The chip cycles 読取 → 確認; 全権 is chosen from the list and confirmed (ui.md §2).
    let next_mode = match mode {
        Mode::ReadOnly => "normal",
        _ => "read_only",
    };
    let (mode_id, model_id, stop2, queue_id) = (sid.clone(), sid.clone(), sid.clone(), sid.clone());
    let pending = ctx
        .turns
        .read()
        .get(&sid)
        .map(|s| s.pending.clone())
        .unwrap_or_default();
    let can_edit = t_.is_empty() && attached.read().is_empty();
    let complete_first = open && !known(t_.trim().trim_start_matches('/'));
    let ws_short = cut(ws.rsplit(['/', '\\']).next().unwrap_or(&ws), 20);
    let mut full_armed = use_signal(|| false);
    rsx! {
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
                div { class: "composer-picker", role: "listbox",
                    for (i , c) in matches.into_iter().enumerate() {
                        div {
                            key: "{c}",
                            class: "tool-item",
                            role: "option",
                            aria_selected: i == sel,
                            "aria-current": i == sel,
                            onmousedown: move |e| e.prevent_default(),
                            onclick: {
                                let (c, cur) = (c.clone(), cur.clone());
                                move |_| set.call(complete(&cur, &c))
                            },
                            code { "/{c}" }
                        }
                    }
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
                                } else if *ctx.link.peek() != Link::Up {
                                    ctx.say(t("再接続中です。下書きは残っています。"));
                                } else if !t_.trim().is_empty() || !attached.read().is_empty() {
                                    let files = std::mem::take(&mut *attached.write());
                            let text = t_.trim().to_owned();
                            let command = if files.is_empty() {
                                say(&sid, &text, &tools)
                            } else {
                                let mut parts = Vec::new();
                                if !text.is_empty() {
                                    parts.push(Part::Text(text.clone()));
                                }
                                for (name, media, blob) in &files {
                                    parts.push(Part::Attachment { name: name.clone(), media: media.clone(), blob: *blob });
                                }
                                Command::Submit { session: sid.clone(), parts }
                            };
                            ctx.enqueue(&sid, Queued { text, files, command }, ctrl);
                            set.call(String::new());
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
                label { class: "chip", title: t("ファイルを添付"),
                    {t("添付")}
                    input {
                        r#type: "file",
                        multiple: true,
                        style: "display:none",
                        onchange: move |e| attach_files(ctx, attached, e.files()),
                    }
                }
                button {
                    class: "chip-choice",
                    "data-tone": (mode == Mode::Full).then_some("bad"),
                    title: t("押すとモードを回す（読取 → 確認）"),
                    onclick: move |_| ctx.front(&mode_id, format!("/mode {next_mode}")),
                    "{mode_label(mode)}"
                }
                button {
                    class: "chip",
                    aria_expanded: models(),
                    onclick: move |_| models.toggle(),
                    {if model.is_empty() { t("モデル") } else { model.clone() }}
                }
                if !ws.is_empty() {
                    span { class: "chip", title: "{ws}", "{ws_short}" }
                }
                span { class: "spacer" }
                if running {
                    button {
                        class: "btn stop-button",
                        onclick: move |_| {
                            ctx.stop(&stop2);
                        },
                        {tf("止める（{}）", &[&ctx.prefs.read().key("stop")])}
                    }
                }
            }
            if models() {
                div { class: "composer-picker", role: "dialog",
                    input {
                        class: "field-input",
                        aria_label: t("モデルの名前"),
                        placeholder: t("モデルの名前を入れて Enter"),
                        value: "{model_text}",
                        oninput: move |e| model_text.set(e.value()),
                        onkeydown: move |e: KeyboardEvent| {
                            if e.key() == Key::Enter && !e.is_composing() && !model_text().trim().is_empty() {
                                ctx.front(&model_id, format!("/model {}", model_text().trim()));
                                models.set(false);
                            }
                        },
                    }
                    button {
                        class: "btn",
                        "data-tone": "bad",
                        onclick: {
                            let id = sid.clone();
                            move |_| {
                                if full_armed() {
                                    ctx.front(&id, "/mode full".into());
                                    models.set(false);
                                    full_armed.set(false);
                                } else {
                                    full_armed.set(true);
                                }
                            }
                        },
                        if full_armed() { {t("もう一度押すと全権になる")} } else { {t("全権にする")} }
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
    fn a_tool_name_alone_runs_it_and_bang_runs_the_shell() {
        let s = SessionId("s".into());
        let tools = vec!["review".to_owned()];
        assert!(
            matches!(say(&s, "/review", &tools), Command::Run { tool, .. } if tool == "review")
        );
        assert!(matches!(
            say(&s, "/review this file", &tools),
            Command::Submit { .. }
        ));
        assert!(matches!(say(&s, "/nope", &tools), Command::Submit { .. }));
        match say(&s, "!cargo test", &tools) {
            Command::Run { tool, args, .. } => {
                assert_eq!(tool, "bash");
                assert_eq!(args.0, r#"{"command":"cargo test"}"#);
            }
            other => panic!("{other:?}"),
        }
    }
}
