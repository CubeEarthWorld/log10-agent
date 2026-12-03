//! The viewer window (ui.md §5): a file, a turn's changes, a call's result, a browser or a
//! desktop, always as a tab beside where it was opened.
use super::{Ctx, Viewer};
use crate::log::{Row, changes_at, rows};
use crate::msg::FileRef;
use crate::prefs::{t, tf};
use dioxus::prelude::*;
use log10_proto::{Admin, Item, Seq, SessionId, State, Topic};

/// The session's items, read inside the slot guard: `f` returns the owned result so the
/// whole log is never cloned out just to be scanned.
fn with_items<T>(ctx: &Ctx, session: &str, f: impl FnOnce(&[Item]) -> T) -> Option<T> {
    let slot = ctx.slot(&Topic::Session(SessionId(session.to_owned())))?;
    let s = slot.read();
    match &s.state {
        Some(State::Session(items)) => Some(f(items)),
        _ => None,
    }
}

/// The result viewer's one pretty-printed args body (the session view keeps the raw text).
fn pretty_args(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .map(|v| serde_json::to_string_pretty(&v).unwrap_or_else(|_| raw.to_owned()))
        .unwrap_or_else(|_| raw.to_owned())
}

fn workspace(items: &[Item]) -> String {
    items
        .iter()
        .rev()
        .find_map(|i| match i.entry.admin() {
            Some(Admin::Config { workspace, .. }) => Some(workspace.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

#[component]
pub(super) fn ViewerWindow(id: String) -> Element {
    let ctx = use_context::<Ctx>();
    let v = ctx.viewers.read().get(&id).cloned();
    match v {
        Some(Viewer::File { workspace, path }) => rsx! { FileView { workspace, path } },
        Some(Viewer::Diff { session, seq }) => rsx! { DiffView { session, seq } },
        Some(Viewer::Result { session, call }) => rsx! { ResultView { session, call } },
        Some(Viewer::Browser { url }) => rsx! {
            div { class: "viewer-head", span { class: "viewer-title", "{url}" } }
            p { class: "hint", {t("ブラウザの画面は X1 で入ります。")} }
        },
        Some(Viewer::Desktop) => {
            rsx! { p { class: "hint", {t("デスクトップの画面は X3 で入ります。")} } }
        }
        Some(Viewer::Stats { session }) => rsx! { super::stats_panel::StatsTab { session } },
        Some(Viewer::Artifact { session, path }) => rsx! { ArtifactView { session, path } },
        None => rsx! { p { class: "hint", {t("この窓の中身は、もうありません。")} } },
    }
}

/// Sessions not open in a window have no subscribed log here.
fn not_open(ctx: Ctx, session: String) -> Element {
    rsx! {
        p { class: "hint", {t("このセッションを開くと表示されます。")} }
        crate::ui::Button { onclick: move |_| ctx.open_session(&SessionId(session.clone())), {t("セッションを開く")} }
    }
}

#[component]
fn FileView(workspace: String, path: String) -> Element {
    let ctx = use_context::<Ctx>();
    let file = FileRef::Place {
        workspace,
        path: path.clone(),
    };
    let f = file.clone();
    use_hook(move || ctx.read(f));
    let view = ctx.files.read().get(&file).cloned().unwrap_or_default();
    if !ctx.part_on("files-view") {
        return rsx! { p { class: "hint", {t("ファイルビューは無効です（設定 › 拡張）。")} } };
    }
    rsx! {
        div { class: "viewer-head",
            div { span { class: "viewer-kind meta", {t("ファイル")} } span { class: "viewer-title", "{path}" } }
        }
        div { class: "viewer-document",
            if let Some(e) = view.error {
                p { class: "hint", "{e}" }
            } else if let Some(src) = view.text.clone().filter(|s| s.starts_with("data:image/")) {
                img { class: "viewer-image", src: "{src}", alt: "{path}" }
            } else if let Some(src) = view.text.clone().filter(|s| s.starts_with("data:audio/")) {
                audio { controls: true, src: "{src}", aria_label: "{path}" }
            } else if let Some(text) = view.text {
                pre { class: "viewer-page selectable",
                    for (n , line) in text.lines().enumerate() {
                        span { class: "meta tnum", "{n + 1:>5}  " }
                        "{line}\n"
                    }
                }
            } else {
                p { class: "hint", {t("読み込み中、またはファイルがありません。")} }
            }
        }
    }
}

/// An artifact (extensions.md §6.6). What runs, runs in a sandboxed frame on its own origin, and
/// only where the shell gave it a frame; Markdown is drawn here, everything else is its source.
#[component]
fn ArtifactView(session: String, path: String) -> Element {
    let ctx = use_context::<Ctx>();
    let mut source = use_signal(|| false);
    let ws = with_items(&ctx, &session, workspace);
    let asked = (ws.clone().unwrap_or_default(), path.clone());
    let first = asked.clone();
    use_hook(move || {
        if !first.0.is_empty() {
            ctx.open_artifact(first.0, first.1);
        }
    });
    if ws.is_none() {
        return not_open(ctx, session);
    }
    let shown = ctx.artifacts.read().get(&asked).cloned();
    let name = crate::artifact::name(&path).to_owned();
    let reload = asked.clone();
    let runs = shown.as_ref().is_some_and(|s| s.url.is_some());
    rsx! {
        div { class: "viewer-head",
            div { span { class: "viewer-kind meta", {t("アーティファクト")} } span { class: "viewer-title", "{name}" } }
            div { class: "actions",
                crate::ui::Button { onclick: move |_| ctx.open_artifact(reload.0.clone(), reload.1.clone()), {t("読み直す")} }
                if runs {
                    crate::ui::Button { onclick: move |_| source.toggle(), if source() { {t("動かす")} } else { {t("ソース")} } }
                }
            }
        }
        div { class: "viewer-document",
            match shown {
                None => rsx! { p { class: "hint", {t("読み込み中…")} } },
                Some(s) => rsx! {
                    if let Some(e) = s.error {
                        p { class: "hint", "{e}" }
                    }
                    if let Some(n) = s.note {
                        p { class: "hint", "{n}" }
                    }
                    if let (Some(url), false) = (s.url.clone(), source()) {
                        iframe {
                            class: "artifact-frame",
                            src: "{url}",
                            title: "{name}",
                            "sandbox": "allow-scripts",
                            "referrerpolicy": "no-referrer",
                        }
                    } else if let Some(text) = s.text {
                        if s.kind == "markdown" {
                            super::markdown::Markdown { text }
                        } else {
                            pre { class: "viewer-page selectable",
                                for (n , line) in text.lines().enumerate() {
                                    span { class: "meta tnum", "{n + 1:>5}  " }
                                    "{line}\n"
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

/// The turn's changes, file by file, as removed and added lines. Files that run by themselves
/// (CI, hooks, build scripts) are red: a hint, not a guard (ui.md §5).
#[component]
fn DiffView(session: String, seq: u64) -> Element {
    let ctx = use_context::<Ctx>();
    if !ctx.part_on("diff") {
        return rsx! { p { class: "hint", {t("変更の表示は無効です（設定 › 拡張）。")} } };
    }
    let Some((ws, files)) = with_items(&ctx, &session, |items| {
        (workspace(items), changes_at(items, Seq(seq)))
    }) else {
        return not_open(ctx, session);
    };
    rsx! {
        div { class: "viewer-head",
            div { span { class: "viewer-kind meta", {t("変更")} } span { class: "viewer-title", {tf("{} ファイル", &[&files.len()])} } }
        }
        div { class: "viewer-document",
            for f in files {
                section { key: "{f.path}", class: "group",
                    div { class: "actions",
                        h3 { class: "group-title tnum", "data-tone": f.autorun.then_some("bad"), "{f.path}  +{f.added} −{f.removed}" }
                        if f.autorun {
                            crate::ui::Badge { tone: crate::ui::BadgeTone::Warn, {t("自動で動くファイル")} }
                        }
                        crate::ui::Button {
                            onclick: {
                                let v = Viewer::File { workspace: ws.clone(), path: f.path.clone() };
                                move |_| ctx.open_viewer(v.clone())
                            },
                            {t("ファイルを開く")}
                        }
                        // shortcut: the Host has no command to restore one file yet (gitguard, C7);
                        // enable this when it does.
                        crate::ui::Button { disabled: true, title: t("Host に戻す操作がまだありません"), onclick: move |_| {}, {t("戻す")} }
                    }
                    for (i , (old , new)) in f.hunks.iter().enumerate() {
                        pre { key: "{i}", class: "viewer-page",
                            for l in old.lines() {
                                span { class: "diff-delete", "− {l}\n" }
                            }
                            for l in new.lines() {
                                span { class: "diff-add", "+ {l}\n" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ResultView(session: String, call: String) -> Element {
    let ctx = use_context::<Ctx>();
    let Some(c) = with_items(&ctx, &session, |items| {
        rows(items, true).into_iter().find_map(|r| match r {
            Row::Tools { calls, .. } => calls.into_iter().find(|c| c.id.0 == call),
            _ => None,
        })
    }) else {
        return not_open(ctx, session);
    };
    let Some(c) = c else {
        return rsx! { p { class: "hint", {t("この呼び出しは見つかりません。")} } };
    };
    rsx! {
        div { class: "viewer-head",
            div { span { class: "viewer-kind meta", {t("結果")} } span { class: "viewer-title", "{c.tool} {c.what}" } }
        }
        div { class: "viewer-document",
            p { class: "meta", {tf("状態: {}", &[&super::session::status_label(c.status)])} }
            pre { class: "viewer-page selectable", "{pretty_args(&c.args)}" }
            // shortcut: result bodies are blobs and the protocol has no command to fetch one yet;
            // show the body when it does.
            p { class: "hint", {t("結果の本文は、Host から取る操作ができてから出ます。")} }
        }
    }
}
