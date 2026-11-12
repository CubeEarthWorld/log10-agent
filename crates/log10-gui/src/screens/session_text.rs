//! Text of the conversation pane (history rows and the composer).
crate::text::catalog! {
    COMPOSER_PLACEHOLDER=("メッセージ","Message");
    COMPOSER_LABEL=("メッセージ","Message");
    COMPOSER_MODEL_UNSET=("モデル未設定","No model");
    COMPOSER_MODEL_TITLE=("プロバイダ / モデルを選択","Choose provider / model");
    COMPOSER_STOP=("停止","Stop");
    COMPOSER_STEER=("割り込む","Interrupt");
    COMPOSER_SEND=("送信","Send");
    COMPOSER_RESTORED=("前回の下書きです。","Draft from last time.");
    HISTORY_LABEL=("会話・実行履歴","Conversation and run history");
    HISTORY_OLDER=("前の16件","Previous 16");
    HISTORY_LATEST=("最新","Latest");
    ATTACHED_FILE=("参照ファイル · {path}","Referenced file · {path}",["path"]);
    HISTORY_READING=("読取中…","Reading…");
    TOOL_COUNT=("{n} ツール","{n} tools",["n"]);
    TOOL_CALLING=("呼出中","Calling");
    TOOL_RESULT=("結果あり","Result");
    APPROVAL_JUMP=("確認待ちの操作を見る","Review the pending action");
    TOOL_ACTION=("操作","Action");
    RESULT_VIEW=("実行結果","Result");
    OTHER_ALLOW=("その他の許可","Other permissions");
    HISTORY_BODY_PREVIOUS=("前の本文","Previous part");
    HISTORY_BODY_NEXT=("次の本文","Next part");
    EMPTY=("やりたいことを書いてください。","What do you want to do?");
    EMPTY_PROJECT=("フォルダーを開いて始めます。","Open a folder to start.");
    APPROVAL_NOTE=("内容を確認して答えてください。","Review it, then answer.");
    // The inline approval card: one plain sentence, then the answers.
    ALLOW_ONCE=("許可","Allow");
    ANSWER_KEY=("{answer} ({key})","{answer} ({key})",["answer","key"]);
    ALLOW_SESSION=("このセッション中は許可","Allow for this session");
    ALLOW_PROJECT=("このプロジェクトでは常に許可","Always allow in this project");
    ALLOW_GLOBAL=("すべてのプロジェクトで常に許可","Always allow everywhere");
    ALLOW_SELECTED=("選んだものを許可","Allow selected");
    SAVE_ALLOW=("保存して許可","Save and allow");
    ALLOW_ALL_ONCE=("すべて今回だけ許可","Allow all once");
    DENY_ALL=("すべて拒否","Deny all");
    REMEMBER_SESSION=("このセッションの間、次のコマンドは確認なしで実行します：{patterns}","For this session, these run without asking: {patterns}",["patterns"]);
    REMEMBER_PROJECT=("このプロジェクトでは今後、次のコマンドを確認なしで実行します：{patterns}","In this project from now on, these run without asking: {patterns}",["patterns"]);
    REMEMBER_GLOBAL=("すべてのプロジェクトで今後、次のコマンドを確認なしで実行します：{patterns}","In every project from now on, these run without asking: {patterns}",["patterns"]);
    REMEMBER_STAR=("* は、続く文字が何でもよいという意味です。","* matches anything after it.");
    REMEMBER_UNDO=("設定の「保存した許可」で取り消せます。","Undo in Settings → Saved permissions.");
    PICK_PATTERNS=("許可する範囲を選んでください","Choose what to allow");
    DENY=("拒否","Deny");
    SHOW_DETAILS=("全文を見る","Read full text");
    HIDE_DETAILS=("詳細を隠す","Hide details");
    MORE_WAITING=("ほかに {n} 件待っています","{n} more waiting",["n"]);
    RESULT_FAILED=("実行結果 · 失敗","Result · failed");
    FLAG_EXTERNAL=("外部の内容です","From outside");
    MATCHES=("非公開と一致 {n}","Private matches: {n}",["n"]);
    ORIGINS=("非公開の元","Private source");
}

use crate::app::vm::Phase;
/// The status word and the `data-phase` key of a phase.
pub(crate) fn phase(lang: crate::text::Lang, phase: Phase) -> (&'static str, &'static str) {
    let key = match phase {
        Phase::Sending => "sending",
        Phase::Thinking => "thinking",
        Phase::Writing => "writing",
        Phase::Reading => "reading",
        Phase::Editing => "editing",
        Phase::Running => "running",
        Phase::Searching => "searching",
        Phase::Delegating => "delegating",
        Phase::Waiting => "waiting",
    };
    (phase.word(lang == crate::text::Lang::Ja), key)
}
/// `12s`, `1m 05s`.
pub(crate) fn elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn elapsed_reads_in_seconds_then_minutes() {
        assert_eq!(elapsed(7), "7s");
        assert_eq!(elapsed(65), "1m 05s");
        assert_eq!(
            phase(crate::text::Lang::Ja, Phase::Thinking),
            ("考え中…", "thinking")
        );
    }
}
