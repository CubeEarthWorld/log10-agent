//! Text of the open-folder and new-session dialogs.
crate::text::catalog! {
    MODAL_CLOSE=("閉じる","Close");
    MODAL_CANCEL=("キャンセル","Cancel");
    MODAL_APPLY=("適用","Apply");
    FOLDER_TITLE=("プロジェクトのフォルダーを開く","Open project folder");
    FOLDER_PLACEHOLDER=("フォルダーのパス","Folder path");
    FOLDER_BROWSE=("参照…","Browse…");
    FOLDER_RECENT=("最近のフォルダー","Recent folders");
    FOLDER_NONE=("最近のフォルダーはありません。","No recent folders.");
    FOLDER_OPEN=("開く","Open");
    FOLDER_RESTART=("開くと今のプロジェクトは閉じます。下書きは残ります。","This closes the current project. Drafts are kept.");
    SESSION_NEW_TITLE=("新しい会話","New session");
    SESSION_NEW_BODY=("空の会話を始めます。今の会話は一覧に残ります。","Start an empty conversation. The current one stays in the list.");
    SESSION_DRAFT_HELD=("先に未送信のメッセージを送るか消してください。","Send or clear the unsent message first.");
    SESSION_RUNNING=("先に実行中の会話を止めてください。","Stop the running conversation first.");
    SESSION_START=("開始","Start");
}
