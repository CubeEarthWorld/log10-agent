//! Display text: the language choice, the `Msg` pair and the `catalog!` macro (design R2 M9). Every
//! visible string is a `pub const` of a catalog module, so an unknown key is a compile error and a
//! duplicate key in a module is a compile error. `tf` substitutes named `{placeholders}`.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize)]
pub enum Lang {
    #[default]
    Ja,
    En,
}
/// What the person chose in Settings: follow the OS, or force one language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize)]
pub enum Choice {
    #[default]
    System,
    Ja,
    En,
}
impl Choice {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Ja => "ja",
            Self::En => "en",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "system" => Self::System,
            "ja" => Self::Ja,
            "en" => Self::En,
            _ => return None,
        })
    }
    pub fn resolve(self, system: Lang) -> Lang {
        match self {
            Self::System => system,
            Self::Ja => Lang::Ja,
            Self::En => Lang::En,
        }
    }
}
/// BCP 47 tag from the WebView (`navigator.language`): the primary language subtag `ja` stays
/// Japanese, all else English. A longer primary subtag that merely begins with "ja" (`jam`, `jaa`)
/// is another language.
pub fn from_tag(tag: &str) -> Lang {
    let primary = tag.split(['-', '_']).next().unwrap_or("");
    if tag.len() <= 35 && primary.eq_ignore_ascii_case("ja") {
        Lang::Ja
    } else {
        Lang::En
    }
}

/// One message in both languages; `args` lists the `{name}` placeholders both texts use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msg {
    pub ja: &'static str,
    pub en: &'static str,
    pub args: &'static [&'static str],
}

/// `catalog!{ NAME = ("ja","en"); WITH_ARG = ("{n}件","{n} items",["n"]); }` defines
/// `pub const NAME: Msg` for each entry and `pub const ALL: &[Msg]`; one catalog per module.
macro_rules! catalog {
    ($($name:ident=($ja:literal,$en:literal$(,[$($arg:literal),*])?));*$(;)?)=>{
        $(#[allow(dead_code)]pub const $name:$crate::compat::labels::Msg=$crate::compat::labels::Msg{ja:$ja,en:$en,args:&[$($($arg),*)?]};)*
        #[allow(dead_code)]pub const ALL:&[$crate::compat::labels::Msg]=&[$($name),*];
    };
}
pub(crate) use catalog;

pub fn t(lang: Lang, msg: Msg) -> &'static str {
    match lang {
        Lang::Ja => msg.ja,
        Lang::En => msg.en,
    }
}
/// `msg` with each `{name}` replaced by its value in one pass; an unknown placeholder stays as written.
pub fn tf(lang: Lang, msg: Msg, args: &[(&str, &str)]) -> String {
    let text = t(lang, msg);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        match rest[open..].find('}') {
            Some(close) => {
                let name = &rest[open + 1..open + close];
                match args.iter().find(|arg| arg.0 == name) {
                    Some(arg) => out.push_str(arg.1),
                    None => out.push_str(&rest[open..=open + close]),
                }
                rest = &rest[open + close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}
/// Byte counts in binary units with at most one decimal ("0 B", "1.5 KiB", "128 KiB").
pub fn fmt_bytes(_lang: Lang, n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut unit = 0usize;
    while unit < 4 && n >> (10 * (unit + 1)) > 0 {
        unit += 1;
    }
    if unit == 0 {
        return format!("{n} B");
    }
    let tenths = (n as u128 * 10) >> (10 * unit);
    if tenths.is_multiple_of(10) {
        format!("{} {}", tenths / 10, UNITS[unit])
    } else {
        format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
    }
}

catalog! {
    DETAILS=("詳細","Details"); OUTGOING=("送信内容","Outgoing content"); ASK_CONNECTION=("この通信を許可しますか？","Allow this connection?");
    ASK_ADMIN=("この設定を変更しますか？","Change these settings?"); ASK_REGISTER=("この端末に承認の鍵を登録しますか？","Register the approval key on this computer?");
    SESSION=("セッション: {name}","Session: {name}",["name"]); ASK_LAND=("変更を反映しますか？ {subject}","Apply these changes? {subject}",["subject"]); ASK_PATH=("この対象を開きますか？ {subject}","Open this target? {subject}",["subject"]); ASK_GROUP=("この {n} 件の操作を許可しますか？","Allow these {n} actions?",["n"]);
    ASK_EXEC=("このコマンドを実行しますか？ {subject}","Run this command? {subject}",["subject"]);
    ASK_NET=("{subject} へ送信しますか？","Send data to {subject}?",["subject"]);
    IDLE=("待機","Idle"); RUNNING=("実行中","Running"); WAITING=("確認待ち","Waiting"); DONE=("完了","Done"); FAILED=("失敗","Failed"); STOPPED=("停止","Stopped");
    READ=("読み取り","Read"); SEARCH=("検索","Search"); EDIT=("編集","Edit"); RUN=("実行","Run"); FETCH=("取得","Fetch"); DELEGATE=("委任","Delegate"); SKILL=("スキル","Skill"); TODO_TOOL=("todo","Todo"); NOTES_TOOL=("ノート","Notes"); RESULTS=("実行結果","Results");
    TOOL_COUNT=("ツールを{n}回使用","Used {n} tools",["n"]); USING=("ツールを使用中","Using tools"); COUNT=("→ {n}件","→ {n} items",["n"]);
    PROVIDER_CATALOG=("モデルカタログ","Model catalog"); AUTO_REVIEW=("自動レビュー","Automatic review"); RSS=("RSS の取り込み","RSS import");
    HUMAN=("あなた","You"); MODEL=("モデル","Model"); EXTENSION=("拡張機能「{name}」","Extension “{name}”",["name"]); CHILD=("サブ作業","Subtask");
    GET=("読み取り（GET）","Read (GET)"); POST=("送信（POST）","Send (POST)"); DESTINATION=("送信先","Destination"); METHOD=("方法","Method"); TARGET=("対象","Target"); PRINCIPAL=("依頼元","Requested by");
    FULL=("全文","Full text"); REVIEWED=("✓ 全文を確認しました","✓ Full text reviewed"); FULL_BUTTON=("全文を見る · {n} 行","Read full text · {n} lines",["n"]); READ_FIRST=("全文を確認すると許可できます","Review the full text to enable allow");
    SUSPENDED=("設定は一時的に閉じています。答えると戻ります。","Settings is temporarily closed and will return after your answer.");
    GATE_UNREAD=("r 全文を開く · d 拒否","r Read full text · d Deny"); GATE_READING=("Space 続き · d 拒否","Space Continue · d Deny"); GATE_READ=("a 許可 · d 拒否","a Allow · d Deny");
    READ_MORE=("読み終えると許可できます","Read to the end to enable allow"); REVIEW_TITLE=("確認","Review"); ASK_ACTION=("この操作を許可しますか？","Allow this action?"); CONTENT_REVIEW=("全文を確認してください。","Review the full text.");
    SCOPE_SESSION=("このセッション","This session"); SCOPE_PROJECT=("このプロジェクト","This project"); SCOPE_ALL=("全プロジェクト","All projects"); SCOPE_CHOOSE=("S セッション · P プロジェクト · G 全プロジェクト","S Session · P Project · G All projects");
    OTHER_OPEN=("その他の許可 ▾","Other permissions ▾"); OTHER_CLOSED=("その他の許可 ▸","Other permissions ▸"); SESSIONS=("セッション","Sessions"); ARCHIVED_SESSIONS=("保管済みセッション","Archived sessions"); CURRENT=(" · 選択中"," · Current"); SANDBOX=(" · 作業の層（開発中）"," · Sandbox (in development)");
    PRIVATE=("● 非公開データを含みます","● Includes private data"); REGISTER_DESCRIPTION=("この端末に承認の鍵を登録します。以後の承認はこの鍵で署名され、すべてのプロジェクトで共有してOSの鍵保管庫に保存します。","Register the approval key on this computer. It signs later approvals, is shared by all projects, and stays in the OS key store.");
    BUSY_ERROR=("別の実行が進行中です。","Another run is active."); INPUT_ERROR=("先にメッセージを入力してください。","Enter a message first."); PRIVATE_ERROR=("選択中のモデルには非公開データを送れません。F6で変更してください。","The selected model cannot receive private data. Use F6 to change it."); SAME_ERROR=("同じツールの失敗が繰り返されました。","The same tool failure repeated."); QUEUE_ERROR=("確認待ちの上限に達しました。","The confirmation queue is full."); RETRIES_ERROR=("検証の再試行回数の上限に達しました。","The verification retry limit was reached.");
    TOO_SMALL=("確認するには端末が小さすぎます。","The terminal is too small to review content."); CANCELLED=("確認を取り消しました。","Approval cancelled.");
    NOW=("たった今","Just now"); MINUTES=("{n}分前","{n} min ago",["n"]); HOURS=("{n}時間前","{n} hours ago",["n"]); EARLIER=("以前","Earlier");
    SEND=("送信","Send");
    LAND=("変更を反映","Land");
    SETTINGS=("設定","Settings");
    NEW=("新しい会話","New");
    RESUME=("再開","Resume");
    QUIT=("終了","Quit");
    MESSAGE_SHORT=("メッセージ","Message");
    RETRY_HINT=("r もう一度","r Retry");
    STOP_HINT=("Esc 停止","Esc Stop");
    PEER_QUEUED=("受信メッセージを待ち行列に追加しました。外部の内容として扱います。","peer message queued; this lineage is now External");
    RENAME_HINT=("名前を入力してEnterで変更します。","Type a name and press Enter to rename the session.");
    CLIPBOARD_READ=("クリップボードの画像を読み取り中…","reading clipboard image…");
    CLIPBOARD_WINDOWS=("画像の貼り付けはWindowsで利用できます。","image paste is available only on Windows");
    FINISH_PASTE=("現在の操作を終えてから画像を貼り付けてください。","finish the current action before pasting an image");
    FINISH_SEND=("現在の操作を終えると画像を送れます。","finish the current action to send the pasted image");
    MESSAGE_FIRST=("先にメッセージを入力してください。","Type a message first.");
    PASTE_CANCEL=("貼り付けを取り消しました。","paste cancelled");
    MODEL_WAIT=("実行を停止してからモデルを選択してください。","Wait for the session to stop before selecting a model.");
    ENTRY_HINT=("履歴の番号を入力してEnterで再開します。/treeで一覧を表示します。","Type an entry id and press Enter. /tree lists them.");
    CLEAR_FIRST=("先にメッセージを送るか消してください。","Send or clear the message first.");
    INPUT_FULL=("入力が上限に達しました。送信するか消してください。","input is full; send or clear the editor");
    PASTE_CUT=("入力の上限で貼り付けを切り詰めました。","pasted text was truncated at the input limit");
    RESULT_UNAVAILABLE=("結果を表示できません。","result is unavailable");
    RESULT_READ_ERROR=("結果を読み取れませんでした。","result could not be read");
    MODEL_LIST=("モデル一覧","Model list");
    SAVE_ALLOW=("保存して許可","Save and allow");
    ALLOW=("許可","Allow"); DENY=("拒否","Deny"); EMPTY_START=("新しい会話を始めます","Start a new conversation"); PURPOSE=("複数のセッションに一度に指示し、進み具合をここで見ます。","Direct several sessions at once and follow their progress here.");
    MESSAGE=("メッセージ（/ でコマンド）","Message (/ for commands)"); OPEN_RESULT=("Enter 結果を開く","Enter Open result"); COMMANDS=("/ コマンド","/ Commands"); CHOOSE=("Enter 選択","Enter Choose"); CLOSE=("q / Esc 閉じる","q / Esc Close");
    COMMAND_FAILED=("コマンドが失敗しました","The command failed"); BUDGET=("予算が足りません","The budget is insufficient"); REMAINING=("残り {n}","{n} remaining",["n"]); NOT_LAUNCHABLE=("この環境では作業者を起動できません","Workers cannot start in this environment"); NO_WORK_LAYER=("ホストモードでは作業の層がありません","Host mode has no work layer"); ERROR=("操作に失敗しました","The action failed");
    RETRY=("内容を確認して、もう一度実行してください。","Check the details and try again."); HISTORY=("履歴","History"); SESSION_OPS=("セッションの操作","Session actions");
}

pub fn locale(ja: bool) -> Lang {
    if ja { Lang::Ja } else { Lang::En }
}
/// Internal names are presentation inputs, never authority. Unknown names use readable words.
pub fn name(lang: Lang, id: &str) -> String {
    let msg = match id.trim_matches('"') {
        "idle" | "pending" => IDLE,
        "running" | "in_progress" => RUNNING,
        "waiting" | "confirm" => WAITING,
        "done" | "completed" | "closed" => DONE,
        "failed" | "error" => FAILED,
        "stopped" | "cancelled" => STOPPED,
        "read" => READ,
        "glob" | "grep" | "search" | "tool_search" => SEARCH,
        "edit" | "write" => EDIT,
        "bash" | "run" => RUN,
        "web_fetch" | "fetch" => FETCH,
        "agent" => DELEGATE,
        "skill" | "Skill" => SKILL,
        "todo" => TODO_TOOL,
        "notes" => NOTES_TOOL,
        "provider_catalog" => PROVIDER_CATALOG,
        "auto_review" => AUTO_REVIEW,
        "rss-wire" => RSS,
        "human" => HUMAN,
        "model" => MODEL,
        "GET" => GET,
        "POST" => POST,
        "host" | "destination" => DESTINATION,
        "method" => METHOD,
        "target" | "path" => TARGET,
        "principal" => PRINCIPAL,
        "coding" => Msg {
            ja: "コーディング",
            en: "Coding",
            args: &[],
        },
        "native" => Msg {
            ja: "組み込み",
            en: "Built-in",
            args: &[],
        },
        "url" => Msg {
            ja: "URL",
            en: "URL",
            args: &[],
        },
        "recipient" => Msg {
            ja: "受け手",
            en: "Recipient",
            args: &[],
        },
        "record" => Msg {
            ja: "通信の記録",
            en: "Record",
            args: &[],
        },
        "private origin" => Msg {
            ja: "非公開データの出所",
            en: "Private source",
            args: &[],
        },
        "private match" => Msg {
            ja: "非公開部分の範囲",
            en: "Private range",
            args: &[],
        },
        "content" => Msg {
            ja: "内容",
            en: "Content",
            args: &[],
        },
        "argv" | "script" => Msg {
            ja: "コマンド",
            en: "Command",
            args: &[],
        },
        "cwd" => Msg {
            ja: "作業フォルダー",
            en: "Working folder",
            args: &[],
        },
        "origin" => PRINCIPAL,
        "shell" => Msg {
            ja: "シェル",
            en: "Shell",
            args: &[],
        },
        "launch" => Msg {
            ja: "起動方法",
            en: "Launch",
            args: &[],
        },
        "environment" => Msg {
            ja: "環境の識別値",
            en: "Environment digest",
            args: &[],
        },
        "binds" => Msg {
            ja: "実行ファイルの束縛",
            en: "Bound file",
            args: &[],
        },
        "permission project" => Msg {
            ja: "許可するプロジェクト",
            en: "Permission project",
            args: &[],
        },
        "permission before" => Msg {
            ja: "変更前の許可の識別値",
            en: "Previous permission digest",
            args: &[],
        },
        "part" => Msg {
            ja: "操作の内訳",
            en: "Action part",
            args: &[],
        },
        "remember" => Msg {
            ja: "保存する許可",
            en: "Remember permission",
            args: &[],
        },
        "allow for session" => Msg {
            ja: "許可の候補",
            en: "Permission candidate",
            args: &[],
        },
        "excluded changes" => Msg {
            ja: "除外された変更",
            en: "Excluded changes",
            args: &[],
        },
        "access" => Msg {
            ja: "アクセス方法",
            en: "Access",
            args: &[],
        },
        "caller" => PRINCIPAL,
        "consent" => Msg {
            ja: "許可の範囲",
            en: "Consent",
            args: &[],
        },
        "operation" => Msg {
            ja: "操作",
            en: "Operation",
            args: &[],
        },
        "change" => Msg {
            ja: "変更内容",
            en: "Change",
            args: &[],
        },
        "direction" => Msg {
            ja: "変更の方向",
            en: "Direction",
            args: &[],
        },
        "class" => Msg {
            ja: "分類",
            en: "Class",
            args: &[],
        },
        "kind" => Msg {
            ja: "種類",
            en: "Kind",
            args: &[],
        },
        "diff" => Msg {
            ja: "差分の識別値",
            en: "Diff digest",
            args: &[],
        },
        "file" => Msg {
            ja: "ファイル",
            en: "File",
            args: &[],
        },
        _ => return super::sanitize_field(id).replace(['_', '-'], " "),
    };
    t(lang, msg).into()
}
pub fn principal(lang: Lang, value: &str) -> String {
    if let Some(id) = value.strip_prefix("extension ") {
        tf(lang, EXTENSION, &[("name", &name(lang, id))])
    } else {
        name(lang, value)
    }
}
pub fn fact(lang: Lang, key: &str, value: &str) -> String {
    let plain = serde_json::from_str::<String>(value).unwrap_or_else(|_| value.to_owned());
    let text = match key {
        "private origin"
            if plain == "Private source (no file path)"
                || plain == "private source (no file path)" =>
        {
            if lang == Lang::Ja {
                "非公開データ（ファイルの指定なし）".into()
            } else {
                plain
            }
        }
        "content" if lang == Lang::Ja => plain
            .replace(" bytes", " バイト")
            .replace(" private match(es)", " 箇所の一致範囲")
            .replace("encoded or binary", "符号化またはバイナリ"),
        "record" if plain == "none" => {
            if lang == Lang::Ja {
                "なし".into()
            } else {
                plain
            }
        }
        "consent" if plain == "one-time only (no session)" => t(
            lang,
            Msg {
                ja: "今回だけ（セッションなし）",
                en: "One-time only (no session)",
                args: &[],
            },
        )
        .into(),
        "argv" => serde_json::from_str::<Vec<String>>(&plain)
            .map(|v| v.join(" "))
            .unwrap_or(plain),
        "principal" => principal(lang, &plain),
        "method" => name(lang, &plain),
        "access" => match plain.as_str() {
            "read" => t(
                lang,
                Msg {
                    ja: "読取り",
                    en: "Read",
                    args: &[],
                },
            )
            .into(),
            "write" => t(
                lang,
                Msg {
                    ja: "書込み",
                    en: "Write",
                    args: &[],
                },
            )
            .into(),
            _ => plain,
        },
        "caller" => match serde_json::from_str::<serde_json::Value>(value) {
            Ok(serde_json::Value::String(caller)) if caller == "model" => name(lang, "model"),
            Ok(serde_json::Value::String(caller)) if caller == "host" => t(
                lang,
                Msg {
                    ja: "ホスト",
                    en: "Host",
                    args: &[],
                },
            )
            .into(),
            Ok(serde_json::Value::Object(map)) if map.contains_key("extension") => {
                let id = map.get("extension").and_then(serde_json::Value::as_str).unwrap_or("");
                tf(lang, EXTENSION, &[("name", &name(lang, id))])
            }
            _ => plain,
        },
        "host" => plain.split(" [domain:").next().unwrap_or(&plain).into(),
        _ => plain,
    };
    super::sanitize_field(&text)
}
pub fn notice_text(lang: Lang, text: &str) -> String {
    let msg = match text.trim_start_matches("! ") {
        "full_view_required" | "Scroll through the whole content before answering." => READ_FIRST,
        "exec_bypasses_egress"
        | "This command runs with your permissions; its traffic does not pass through egress." => {
            Msg {
                ja: "あなたの権限で実行します。このコマンドの通信は log10 の通信確認を通りません。",
                en: "This command runs with your permissions; its traffic does not pass through egress.",
                args: &[],
            }
        }
        "exec_runs_workspace_code"
        | "Allowing this pattern lets code written by the model run without asking for the rest of the session." => {
            Msg {
                ja: "この候補を許可すると、モデルが書いたコードをこの会話の間、確認なしで実行できます。",
                en: "Allowing this pattern lets code written by the model run without asking for the rest of the session.",
                args: &[],
            }
        }
        "open_bypasses_egress"
        | "The opened page can communicate from your browser without passing through egress." => {
            Msg {
                ja: "開いたページはブラウザから通信の制御を通らずに通信できます。",
                en: "The opened page can communicate from your browser without passing through egress.",
                args: &[],
            }
        }
        "land_excluded" | "Excluded changes are omitted from this landing." => Msg {
            ja: "対象外の変更を除いて反映します。",
            en: "Excluded changes are omitted from this landing.",
            args: &[],
        },
        _ => return super::sanitize_field(text),
    };
    t(lang, msg).into()
}
pub fn error(lang: Lang, text: &str) -> String {
    for msg in [
        BUSY_ERROR,
        INPUT_ERROR,
        PRIVATE_ERROR,
        SAME_ERROR,
        QUEUE_ERROR,
        RETRIES_ERROR,
        COMMAND_FAILED,
    ] {
        if text == msg.en {
            return t(lang, msg).into();
        }
    }
    if text == "Done" {
        return t(lang, DONE).into();
    }
    if text == "Stopped" {
        return t(lang, STOPPED).into();
    }
    if text.contains("Budget(")
        && let Some((_, rest)) = text.split_once("available:")
    {
        let digits: String = rest
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if !digits.is_empty() {
            let n = digits
                .chars()
                .enumerate()
                .fold(String::new(), |mut out, (i, c)| {
                    if i > 0 && (digits.len() - i).is_multiple_of(3) {
                        out.push(',');
                    }
                    out.push(c);
                    out
                });
            return format!(
                "{}（{}）",
                t(lang, BUDGET),
                tf(lang, REMAINING, &[("n", &n)])
            );
        }
    }
    let msg = if text.contains("Budget(") {
        BUDGET
    } else if text.contains("NotLaunchable") {
        NOT_LAUNCHABLE
    } else if text.contains("host mode has no work layer") {
        NO_WORK_LAYER
    } else if text.contains("command failed") {
        COMMAND_FAILED
    } else if text.contains('(') && text.ends_with(')') {
        ERROR
    } else {
        return super::sanitize_field(text.lines().next().unwrap_or(""));
    };
    t(lang, msg).into()
}
pub fn model(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}
pub fn short_title(text: &str) -> String {
    super::fit_cols(text.lines().next().unwrap_or("").trim(), 48)
}
/// Empty arrays and zero-byte bodies cannot open a document viewer.
pub fn has_content(result: &str) -> bool {
    !matches!(result.trim(), "" | "[]" | "null" | "\"\"")
}

pub fn relative(lang: Lang, age: Option<u64>) -> String {
    match age {
        None => t(lang, EARLIER).into(),
        Some(ms) if ms < 60_000 => t(lang, NOW).into(),
        Some(ms) if ms < 3_600_000 => tf(lang, MINUTES, &[("n", &(ms / 60_000).to_string())]),
        Some(ms) => tf(lang, HOURS, &[("n", &(ms / 3_600_000).to_string())]),
    }
}

