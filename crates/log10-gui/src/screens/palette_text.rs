//! Text of the command palette and its list of suggested commands (`app::work::classify` routes
//! every CLI command; the list is only suggestions).
use crate::app::work::Entry;
crate::text::catalog! {
    BROWSER=("ブラウザを開く","Open browser");
    TITLE=("コマンド","Commands");
    LABEL=("コマンド（/ から入力）","Command (start with /)");
    RUN=("実行","Run");
    CANDIDATES=("コマンドの候補","Command suggestions");
    OUTPUT=("結果","Result");
    NOT_COMMAND=("/ から始まるコマンドを入力してください。","Enter a command that starts with /.");
    TERMINAL=("このコマンドは端末用です。ウィンドウを閉じるか、設定画面を使ってください。","This command is for the terminal; close the window or use Settings.");
    OPEN=("コマンドパレットを開く","Open the command palette");
    RESULT=("完了しました","Done");
    RESULT_DETAILS=("詳細","Details");
    RESULT_NONE=("ありません","None");
    RESULT_ON=("有効","on");
    RESULT_OFF=("無効","off");
    RESULT_INSTALLED=("{name} をインストールしました · Skill {skills} · 未対応 {unsupported}","Installed {name} · {skills} Skills · {unsupported} unsupported",["name","skills","unsupported"]);
    RESULT_ENABLE_HINT=(" — 設定 › プラグイン で有効化"," — enable it in Settings › Plugins");
    RESULT_ENABLED=("{name} を有効にしました","Enabled {name}",["name"]);
    RESULT_DISABLED=("{name} を無効にしました","Disabled {name}",["name"]);
    RESULT_UNAVAILABLE=(" · 使えない MCP {n}"," · {n} MCP servers unavailable",["n"]);
    RESULT_REMOVED=("{name} を削除しました","Removed {name}",["name"]);
    RESULT_PROVIDER=("プロバイダー {name} を追加しました","Added provider {name}",["name"]);
    RESULT_NEEDS_KEY=(" — API キーは 設定 › モデル で入力"," — enter its API key in Settings › Models");
    RESULT_PROVIDERS=("プロバイダー: {list}","Providers: {list}",["list"]);
    RESULT_CHANGED=("{name} を変更しました","Changed {name}",["name"]);
    RESULT_WRITTEN=("{path} に書き出しました（{bytes} バイト）","Wrote {path} ({bytes} bytes)",["path","bytes"]);
    RESULT_SANDBOX=("サンドボックスを準備しました。再起動してください。","Sandbox set up; restart to use it.");
    RESULT_REVOKED=("承認鍵の登録を取り消しました","Approval key registration revoked");
    RESULT_DELETED=("会話 {head} を削除しました","Deleted conversation {head}",["head"]);
    ABOUT_NEW=("新しい会話を始める","Start a new conversation");
    ABOUT_RESUME=("会話の一覧を見る、または番号の会話を再開する","List conversations, or resume the one with that id");
    ABOUT_ARCHIVE=("会話をアーカイブする","Archive a conversation");
    ABOUT_UNARCHIVE=("アーカイブを戻す","Restore an archived conversation");
    ABOUT_DELETE=("会話を削除する（ネイティブの承認画面で確認）","Delete a conversation (confirmed in the native Approver)");
    ABOUT_RENAME=("現在の会話の名前を変える","Rename the current conversation");
    ABOUT_REWIND=("履歴をその位置まで戻す","Rewind the history to that entry");
    ABOUT_FORK=("その位置から分岐する","Fork from that entry");
    ABOUT_TREE=("Log の森を表示する","Show the Log forest");
    ABOUT_DIFF=("作業の層の差分を表示する","Show the layer diff");
    ABOUT_COMPACT=("履歴を圧縮する","Compact the history");
    ABOUT_COLD=("古い本文をコールド保管へ移す","Move old bodies to cold storage");
    ABOUT_TASKS=("動いているタスクと保留中の着地","Running tasks and pending landings");
    ABOUT_TODO=("todo を表示、または項目を設定する","Show todo, or set a record");
    ABOUT_NOTES=("notes を表示、または節を設定する","Show notes, or set a section");
    ABOUT_STATUS=("状態を表示する","Show the status");
    ABOUT_LAND=("作業の層の着地を依頼する（ネイティブの承認画面で確認）","Request landing of the layer (confirmed in the native Approver)");
    ABOUT_CONFIG=("設定の値を表示、または変更する（承認カードで確認）","Show the configuration, or change it (confirmed on the approval card)");
    ABOUT_MODE=("実行モードを変える（承認カードで確認）","Change the execution mode (confirmed on the approval card)");
    ABOUT_MODEL=("有効なモデルを見る、またはモデルを選ぶ","List enabled models, or choose a model");
    ABOUT_MODELS=("プロバイダーのモデルを見る・更新・有効化・試験する","List, refresh, enable or test a provider's models");
    ABOUT_PROVIDER=("プロバイダーの一覧、または追加（API キーは設定画面のパスワード欄）","List or add providers (enter API keys in the Settings password field)");
    ABOUT_TOOL=("ツールの範囲を変える","Change the tool scope");
    ABOUT_PERMISSIONS=("保存した許可を見る、または外す","List or remove saved permissions");
    ABOUT_PLUGIN=("プラグインを管理する","Manage plugins");
    ABOUT_MCP=("MCPサーバーを管理する","Manage MCP servers");
    ABOUT_SKILL=("スキルを管理する","Manage skills");
    ABOUT_EXT=("拡張を管理する","Manage extensions");
    ABOUT_RUN_TOOL=("ツールを人間の入力として実行する","Run a tool as human input");
    ABOUT_EXPORT=("会話を書き出す","Export the conversation");
    ABOUT_OPEN_PAGE=("サンドボックスのページを開く","Open a sandbox page");
    ABOUT_SANDBOX=("サンドボックスを準備する","Set up the sandbox");
    ABOUT_APPROVER=("承認鍵の登録を取り消す","Revoke the approval key registration");
}
pub(crate) static ENTRIES: [Entry; 33] = [
    Entry {
        name: "new",
        usage: "/new [builder]",
        about: ABOUT_NEW,
    },
    Entry {
        name: "resume",
        usage: "/resume [id]",
        about: ABOUT_RESUME,
    },
    Entry {
        name: "archive",
        usage: "/archive <id>",
        about: ABOUT_ARCHIVE,
    },
    Entry {
        name: "unarchive",
        usage: "/unarchive <id>",
        about: ABOUT_UNARCHIVE,
    },
    Entry {
        name: "delete",
        usage: "/delete <id>",
        about: ABOUT_DELETE,
    },
    Entry {
        name: "rename",
        usage: "/rename <name>",
        about: ABOUT_RENAME,
    },
    Entry {
        name: "rewind",
        usage: "/rewind <id>",
        about: ABOUT_REWIND,
    },
    Entry {
        name: "fork",
        usage: "/fork <id>",
        about: ABOUT_FORK,
    },
    Entry {
        name: "tree",
        usage: "/tree",
        about: ABOUT_TREE,
    },
    Entry {
        name: "diff",
        usage: "/diff",
        about: ABOUT_DIFF,
    },
    Entry {
        name: "compact",
        usage: "/compact",
        about: ABOUT_COMPACT,
    },
    Entry {
        name: "cold",
        usage: "/cold",
        about: ABOUT_COLD,
    },
    Entry {
        name: "tasks",
        usage: "/tasks",
        about: ABOUT_TASKS,
    },
    Entry {
        name: "todo",
        usage: "/todo [id value]",
        about: ABOUT_TODO,
    },
    Entry {
        name: "notes",
        usage: "/notes [id value]",
        about: ABOUT_NOTES,
    },
    Entry {
        name: "status",
        usage: "/status",
        about: ABOUT_STATUS,
    },
    Entry {
        name: "land",
        usage: "/land",
        about: ABOUT_LAND,
    },
    Entry {
        name: "config",
        usage: "/config [key value]",
        about: ABOUT_CONFIG,
    },
    Entry {
        name: "mode",
        usage: "/mode <mode>",
        about: ABOUT_MODE,
    },
    Entry {
        name: "model",
        usage: "/model [id]",
        about: ABOUT_MODEL,
    },
    Entry {
        name: "models",
        usage: "/models [provider | refresh provider | enable/disable/test provider model]",
        about: ABOUT_MODELS,
    },
    Entry {
        name: "provider",
        usage: "/provider [id [env:NAME]]",
        about: ABOUT_PROVIDER,
    },
    Entry {
        name: "tool",
        usage: "/tool <json>",
        about: ABOUT_TOOL,
    },
    Entry {
        name: "permissions",
        usage: "/permissions [remove <json>]",
        about: ABOUT_PERMISSIONS,
    },
    Entry {
        name: "plugin",
        usage: "/plugin list | install <source> [name] | enable/disable/remove <name>",
        about: ABOUT_PLUGIN,
    },
    Entry {
        name: "mcp",
        usage: "/mcp list | add <name> [--env K=V]... <command> [args...] | enable/disable/remove <plugin>",
        about: ABOUT_MCP,
    },
    Entry {
        name: "skill",
        usage: "/skill list | add <dir> [name] | enable/disable/remove <plugin>",
        about: ABOUT_SKILL,
    },
    Entry {
        name: "ext",
        usage: "/ext new | install <path> | enable/disable <name>",
        about: ABOUT_EXT,
    },
    Entry {
        name: "run",
        usage: "/run <tool> <json>",
        about: ABOUT_RUN_TOOL,
    },
    Entry {
        name: "export",
        usage: "/export <path>",
        about: ABOUT_EXPORT,
    },
    Entry {
        name: "open",
        usage: "/open <port>",
        about: ABOUT_OPEN_PAGE,
    },
    Entry {
        name: "sandbox",
        usage: "/sandbox setup",
        about: ABOUT_SANDBOX,
    },
    Entry {
        name: "approver",
        usage: "/approver revoke",
        about: ABOUT_APPROVER,
    },
];
