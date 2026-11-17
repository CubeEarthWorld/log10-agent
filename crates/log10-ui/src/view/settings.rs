//! Settings: five pages (ui.md §5 "設定は5ページ"). Each page edits the very files the Host reads,
//! as text or through a small form that rewrites the same text, so a change here equals the same
//! change made in an editor. Every write of a Host file is confirmed (shell gate: nonce, 500 ms,
//! once); the screen's own `gui.json` is written directly.
use super::{Ctx, Overlay, post};
use crate::msg::{FileRef, FromPage};
use crate::prefs::{self, Prefs, t, tf};
use dioxus::prelude::*;
use log10_proto::{Exposure, State, Topic};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Models,
    Permissions,
    Extensions,
    Instructions,
    Appearance,
}

const PAGES: [(Page, &str); 5] = [
    (Page::Models, "モデル"),
    (Page::Permissions, "権限"),
    (Page::Extensions, "拡張"),
    (Page::Instructions, "指示"),
    (Page::Appearance, "外観と操作"),
];

fn home(p: &str) -> FileRef {
    FileRef::Home(p.into())
}

#[component]
pub(super) fn Settings() -> Element {
    let ctx = use_context::<Ctx>();
    let mut overlay = ctx.overlay;
    let mut page = use_signal(|| Page::Models);
    rsx! {
        div { class: "approval-modal", onclick: move |_| overlay.set(Overlay::None),
            div { class: "approval-dock g-settings", role: "dialog", aria_label: t("設定"), onclick: move |e| e.stop_propagation(),
                div { class: "actions", role: "tablist",
                    for (p , name) in PAGES {
                        button { class: "tab", role: "tab", aria_selected: page() == p, onclick: move |_| page.set(p), {t(name)} }
                    }
                    span { class: "spacer" }
                    button { class: "icon-btn", aria_label: t("閉じる"), onclick: move |_| overlay.set(Overlay::None), "×" }
                }
                Pending {}
                match page() {
                    Page::Models => rsx! { Models {} },
                    Page::Permissions => rsx! { Permissions {} },
                    Page::Extensions => rsx! { Extensions {} },
                    Page::Instructions => rsx! { Instructions {} },
                    Page::Appearance => rsx! { Appearance {} },
                }
            }
        }
    }
}

/// Writes waiting for their confirmation, from any page.
#[component]
fn Pending() -> Element {
    let ctx = use_context::<Ctx>();
    let pending: Vec<(FileRef, String)> = ctx
        .files
        .read()
        .iter()
        .filter_map(|(f, v)| v.proposed.clone().map(|n| (f.clone(), n)))
        .collect();
    rsx! {
        for (f , nonce) in pending {
            div { class: "notice", role: "alert",
                {tf("{} を書き換えます。", &[&name(&f)])}
                button { class: "approval-allow", onclick: move |_| post(&FromPage::Commit { nonce: nonce.clone() }), {t("確定")} }
            }
        }
    }
}

fn name(f: &FileRef) -> String {
    match f {
        FileRef::Home(p) => p.clone(),
        FileRef::Place { workspace, path } => format!("{workspace}/{path}"),
    }
}

/// One file as text: what is on disk now, edited here, then proposed and confirmed.
#[component]
fn FileEditor(file: FileRef, #[props(default)] hint: String) -> Element {
    let ctx = use_context::<Ctx>();
    let f = file.clone();
    use_hook(move || ctx.read(f));
    let view = ctx.files.read().get(&file).cloned().unwrap_or_default();
    let mut draft = use_signal(|| None::<String>);
    let shown = draft().or(view.text.clone()).unwrap_or_default();
    let changed = draft().is_some_and(|d| Some(d) != view.text);
    let (f2, f3) = (file.clone(), file.clone());
    rsx! {
        section { class: "group",
            h3 { class: "group-title", "{name(&file)}" }
            if !hint.is_empty() {
                p { class: "hint", "{hint}" }
            }
            if let Some(e) = view.error {
                p { class: "hint", "{e}" }
            }
            textarea {
                class: "field-input",
                "data-mono": "true",
                rows: 10,
                aria_label: "{name(&file)}",
                value: "{shown}",
                oninput: move |e| draft.set(Some(e.value())),
            }
            div { class: "actions",
                button {
                    class: "btn",
                    disabled: !changed,
                    onclick: move |_| {
                        if let Some(d) = draft() {
                            ctx.propose(f2.clone(), d);
                        }
                    },
                    {t("変更を確かめる")}
                }
                button {
                    class: "btn",
                    "data-kind": "quiet",
                    onclick: move |_| {
                        draft.set(None);
                        ctx.read(f3.clone());
                    },
                    {t("ファイルから読み直す")}
                }
                if view.written {
                    span { class: "meta", {t("保存しました")} }
                }
            }
        }
    }
}

/// The current JSON of a file (an empty object when it does not exist yet).
fn json_of(ctx: &Ctx, f: &FileRef) -> Value {
    ctx.files
        .read()
        .get(f)
        .and_then(|v| v.text.as_deref())
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or_else(|| json!({}))
}

fn propose_json(ctx: Ctx, f: FileRef, v: &Value) {
    if let Ok(text) = serde_json::to_string_pretty(v) {
        ctx.propose(f, text + "\n");
    }
}

/// A pasted key's provider, from its shape (ui.md §5: paste the key, then Enter).
pub(crate) fn guess(key: &str) -> Option<(&'static str, Option<&'static str>)> {
    if key.starts_with("sk-ant-") {
        Some(("anthropic", None))
    } else if key.starts_with("sk-or-") {
        Some(("openai-chat", Some("https://openrouter.ai/api/v1")))
    } else if key.starts_with("sk-") {
        Some(("openai-responses", None))
    } else {
        None
    }
}

#[component]
fn Models() -> Element {
    let ctx = use_context::<Ctx>();
    let cfg = home("config.json");
    let c = cfg.clone();
    use_hook(move || ctx.read(c));
    let v = json_of(&ctx, &cfg);
    let field = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let mut key = use_signal(String::new);
    let set = move |k: &'static str, val: String| {
        let mut v = json_of(&ctx, &home("config.json"));
        if let Some(o) = v.as_object_mut() {
            if val.is_empty() {
                o.remove(k);
            } else {
                o.insert(k.into(), Value::String(val));
            }
        }
        propose_json(ctx, home("config.json"), &v);
    };
    rsx! {
        p { class: "hint", {t("鍵を貼ると、形から接続先を当てます（貼る → Enter）。鍵は keys/main に書かれ、画面には戻りません。")} }
        input {
            class: "field-input",
            r#type: "password",
            aria_label: t("鍵"),
            placeholder: t("API の鍵を貼る"),
            value: "{key}",
            oninput: move |e| key.set(e.value()),
            onkeydown: move |e: KeyboardEvent| {
                if e.key() != Key::Enter || e.is_composing() {
                    return;
                }
                let k = key().trim().to_owned();
                match guess(&k) {
                    Some((provider, base)) => {
                        ctx.propose(home("keys/main"), k);
                        let mut v = json_of(&ctx, &home("config.json"));
                        if let Some(o) = v.as_object_mut() {
                            o.insert("provider".into(), json!(provider));
                            o.insert("key".into(), json!("main"));
                            match base {
                                Some(b) => o.insert("base_url".into(), json!(b)),
                                None => o.remove("base_url"),
                            };
                        }
                        propose_json(ctx, home("config.json"), &v);
                        key.set(String::new());
                    }
                    None => ctx.say(t("この形の鍵の接続先は分かりません。config.json を直してください。")),
                }
            },
        }
        div { class: "actions",
            label { class: "meta", {t("接続先")} }
            select {
                aria_label: t("接続先"),
                value: "{field(\"provider\")}",
                onchange: move |e| set("provider", e.value()),
                for p in ["", "anthropic", "openai-chat", "openai-responses"] {
                    option { value: "{p}", selected: field("provider") == p, "{p}" }
                }
            }
            label { class: "meta", {t("モデル")} }
            input {
                class: "field-input",
                aria_label: t("モデル"),
                value: "{field(\"model\")}",
                onchange: move |e| set("model", e.value()),
            }
            label { class: "meta", {t("考える量")} }
            select {
                aria_label: t("考える量"),
                onchange: move |e| set("effort", e.value()),
                for p in ["", "low", "medium", "high"] {
                    option { value: "{p}", selected: field("effort") == p, "{p}" }
                }
            }
        }
        p { class: "hint", {t("段（lead・work・scout・審査役）への割り当ては、役のファイル（roles/*.toml）の models です。")} }
        FileEditor { file: home("config.json") }
        FileEditor { file: home("models.toml"), hint: t("モデルごとの制約の表") }
        for r in ["general", "code", "lead"] {
            FileEditor { key: "{r}", file: home(&format!("roles/{r}.toml")) }
        }
    }
}

#[component]
fn Permissions() -> Element {
    let ctx = use_context::<Ctx>();
    let file = home("settings.json");
    let f = file.clone();
    use_hook(move || ctx.read(f));
    let v = json_of(&ctx, &file);
    let rules: Vec<Value> = v
        .get("rules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let exec = v
        .get("exec")
        .cloned()
        .unwrap_or_else(|| json!({"mode": "normal", "approver": "none"}));
    let cur = |k: &str| exec.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let settings = ctx
        .slot(&Topic::Settings)
        .and_then(|s| match &s.read().state {
            Some(State::Settings(v)) => Some(v.clone()),
            _ => None,
        });
    let set_exec = move |k: &'static str, val: String| {
        let mut v = json_of(&ctx, &home("settings.json"));
        if let Some(o) = v.as_object_mut() {
            let e = o
                .entry("exec")
                .or_insert_with(|| json!({"mode": "normal", "approver": "none"}));
            if let Some(e) = e.as_object_mut() {
                e.insert(k.into(), Value::String(val));
            }
        }
        propose_json(ctx, home("settings.json"), &v);
    };
    let ws = ctx.workspace.read().clone();
    rsx! {
        if let Some(s) = settings {
            p { class: "meta", {tf("いまの既定: モード {} · 承認者 {}", &[&format!("{:?}", s.mode), &format!("{:?}", s.approver)])} }
        }
        h3 { class: "group-title", {tf("規則 {}", &[&rules.len()])} }
        table { class: "g-rules",
            thead { tr {
                th { scope: "col", {t("道具")} }
                th { scope: "col", {t("対象")} }
                th { scope: "col", {t("種類")} }
                th { scope: "col", {t("許可／確認／禁止")} }
            } }
            tbody {
                for (i , r) in rules.iter().enumerate() {
                    tr { key: "{i}",
                        td { code { "{r.get(\"tool\").map(Value::to_string).unwrap_or_default()}" } }
                        td { code { "{r.get(\"target\").map(Value::to_string).unwrap_or_default()}" } }
                        td { "{r.get(\"class\").and_then(Value::as_str).unwrap_or(\"\")}" }
                        td { "{r.get(\"value\").and_then(Value::as_str).unwrap_or(\"\")}" }
                    }
                }
            }
        }
        div { class: "actions",
            label { class: "meta", {t("exec が頼めるモードの上限")} }
            select {
                aria_label: t("exec のモード"),
                onchange: move |e| set_exec("mode", e.value()),
                for m in ["read_only", "normal", "full"] {
                    option { value: "{m}", selected: cur("mode") == m, "{m}" }
                }
            }
            label { class: "meta", {t("exec の承認者")} }
            select {
                aria_label: t("exec の承認者"),
                onchange: move |e| set_exec("approver", e.value()),
                for a in ["none", "human", "reviewer", "developer"] {
                    option { value: "{a}", selected: cur("approver") == a, "{a}" }
                }
            }
        }
        FileEditor { file: home("settings.json"), hint: t("規則・制限ラベル・見せ方・exec の上限。この場のファイルは締めることしかできません。") }
        if !ws.is_empty() {
            FileEditor { file: FileRef::Place { workspace: ws, path: ".log10/settings.json".into() } }
        }
    }
}

fn exposure_name(e: Exposure) -> &'static str {
    match e {
        Exposure::Direct => "direct",
        Exposure::Deferred => "deferred",
        Exposure::Hidden => "hidden",
    }
}

#[component]
fn Extensions() -> Element {
    let ctx = use_context::<Ctx>();
    let file = home("settings.json");
    let f = file.clone();
    use_hook(move || ctx.read(f));
    // The tool list as an open session sees it (the Tools topic is per session).
    let tools = ctx
        .slots
        .read()
        .iter()
        .find_map(|(topic, s)| match (topic, &s.read().state) {
            (Topic::Tools(_), Some(State::Tools(t))) => Some(t.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let set = move |name: String, exposure: String| {
        let mut v = json_of(&ctx, &home("settings.json"));
        if let Some(o) = v.as_object_mut() {
            let rows = o.entry("exposure").or_insert_with(|| json!([]));
            if let Some(a) = rows.as_array_mut() {
                // A later row wins: replace this tool's own row.
                a.retain(|r| r.get("pattern").and_then(Value::as_str) != Some(name.as_str()));
                a.push(json!({"pattern": name, "exposure": exposure}));
            }
        }
        propose_json(ctx, home("settings.json"), &v);
    };
    rsx! {
        p { class: "hint", {t("道具・技能・MCP・エージェントを1つの一覧で。行ごとに見せ方を選ぶと settings.json の exposure に書かれます。")} }
        if tools.is_empty() {
            p { class: "hint", {t("セッションを1つ開くと一覧が出ます。")} }
        }
        div { class: "rows",
            for tool in tools {
                div { key: "{tool.name}", class: "row",
                    div { class: "row-text",
                        span { class: "row-title", code { "{tool.name}" } }
                        span { class: "row-meta", "{tool.summary}" }
                    }
                    select {
                        aria_label: "{tool.name}",
                        onchange: {
                            let n = tool.name.clone();
                            move |e: FormEvent| set(n.clone(), e.value())
                        },
                        for (val , label) in [("direct", "常に"), ("deferred", "探せば"), ("hidden", "隠す")] {
                            option { value: val, selected: exposure_name(tool.exposure) == val, {t(label)} }
                        }
                    }
                }
            }
        }
        p { class: "hint", {t("拡張の追加と削除は home/bundles のフォルダです（この画面からはまだできません）。")} }
    }
}

#[component]
fn Instructions() -> Element {
    let ctx = use_context::<Ctx>();
    let mut tab = use_signal(|| 0_usize);
    let ws = ctx.workspace.read().clone();
    rsx! {
        div { class: "actions", role: "tablist",
            for (i , name) in ["共通", "指揮", "この場"].into_iter().enumerate() {
                button { class: "tab", role: "tab", aria_selected: tab() == i, onclick: move |_| tab.set(i), {t(name)} }
            }
        }
        match tab() {
            0 => rsx! { FileEditor { key: "{tab()}", file: home("AGENTS.md"), hint: t("すべての役が読む指示") } },
            1 => rsx! { FileEditor { key: "{tab()}", file: home("roles/lead/AGENTS.md"), hint: t("リーダー（指揮）だけが読む指示") } },
            _ if ws.is_empty() => rsx! { p { class: "hint", {t("場を選ぶと、その場の AGENTS.md を直せます。")} } },
            _ => rsx! { FileEditor { key: "{tab()}", file: FileRef::Place { workspace: ws.clone(), path: "AGENTS.md".into() } } },
        }
        // shortcut: the Host has no topic for the lead's proposed additions yet; they appear here
        // for approval when it does.
        p { class: "hint", {t("指揮からの追加の提案は、Host が出せるようになってからここに並びます。")} }
    }
}

#[component]
fn Appearance() -> Element {
    let ctx = use_context::<Ctx>();
    let p = ctx.prefs.read().clone();
    let mut layout_name = use_signal(String::new);
    let set = move |f: &dyn Fn(&mut Prefs)| {
        let mut p = ctx.prefs.peek().clone();
        f(&mut p);
        ctx.set_prefs(p);
    };
    let keys = prefs::default_keys();
    rsx! {
        div { class: "actions",
            label { class: "meta", {t("テーマ")} }
            select { aria_label: t("テーマ"), onchange: move |e| set(&|p| p.theme = e.value()),
                for (v , l) in [("system", "システム"), ("light", "明"), ("dark", "暗")] {
                    option { value: v, selected: p.theme == v, {t(l)} }
                }
            }
            label { class: "meta", {t("文字の大きさ")} }
            select { aria_label: t("文字の大きさ"), onchange: move |e| set(&|p| p.text_size = e.value()),
                for v in ["900", "1000", "1150", "1300"] {
                    option { value: v, selected: p.text_size == v, "{v}" }
                }
            }
            label { class: "meta", {t("言語")} }
            input {
                class: "field-input",
                aria_label: t("言語"),
                value: "{p.lang}",
                onchange: move |e| set(&|p| p.lang = e.value().trim().to_owned()),
            }
            label { class: "meta", {t("動きを減らす")} }
            select { aria_label: t("動きを減らす"), onchange: move |e| set(&|p| p.motion = e.value()),
                for (v , l) in [("system", "システムに合わせる"), ("reduce", "減らす")] {
                    option { value: v, selected: p.motion == v, {t(l)} }
                }
            }
        }
        p { class: "hint", {t("ja と en は組み込み。ほかの言語は home/lang/<コード>.json（日本語の文 → 訳）を置きます。")} }
        h3 { class: "group-title", {t("キー割り当て")} }
        div { class: "rows",
            for (action , def) in keys {
                div { key: "{action}", class: "row",
                    span { class: "row-title", "{action}" }
                    input {
                        class: "field-input",
                        aria_label: "{action}",
                        value: "{p.keys.get(&action).cloned().unwrap_or(def.clone())}",
                        onchange: {
                            let a = action.clone();
                            move |e: FormEvent| {
                                let (a, v) = (a.clone(), e.value());
                                set(&move |p| {
                                    p.keys.insert(a.clone(), v.clone());
                                });
                            }
                        },
                    }
                }
            }
        }
        h3 { class: "group-title", {t("レイアウト")} }
        div { class: "actions",
            input {
                class: "field-input",
                aria_label: t("レイアウトの名前"),
                placeholder: t("名前"),
                value: "{layout_name}",
                oninput: move |e| layout_name.set(e.value()),
            }
            button {
                class: "btn",
                disabled: layout_name().trim().is_empty(),
                onclick: move |_| {
                    let (root, _) = crate::layout::encode(&ctx.desk.peek());
                    let n = layout_name().trim().to_owned();
                    set(&move |p| {
                        p.layouts.insert(n.clone(), root.clone());
                    });
                },
                {t("いまの配置を保存")}
            }
        }
        for (n , l) in p.layouts.clone() {
            div { key: "{n}", class: "row",
                span { class: "row-title", "{n}" }
                button {
                    class: "btn",
                    onclick: move |_| {
                        let d = ctx.desk.peek().clone();
                        if let Ok(next) = crate::layout::decode(&crate::contrib::view_decls(), &l, None, d.bounds, d.scale) {
                            ctx.set_desk(next);
                        }
                    },
                    {t("呼び出す")}
                }
                button {
                    class: "btn",
                    "data-kind": "quiet",
                    onclick: {
                        let n = n.clone();
                        move |_| set(&|p| {
                            p.layouts.remove(&n);
                        })
                    },
                    {t("消す")}
                }
            }
        }
        p { class: "hint", {t("ここの設定は home/gui.json にあり、直接直しても同じです。色は home/theme.css（トークンの上書き）で足せます。")} }
        FileEditor { file: home("theme.css") }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pasted_key_names_its_provider() {
        assert_eq!(super::guess("sk-ant-api03-x"), Some(("anthropic", None)));
        assert_eq!(super::guess("sk-or-v1-x").map(|g| g.0), Some("openai-chat"));
        assert_eq!(
            super::guess("sk-proj-x").map(|g| g.0),
            Some("openai-responses")
        );
        assert_eq!(super::guess("AIza"), None);
    }
}
