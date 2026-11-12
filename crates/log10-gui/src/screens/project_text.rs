//! Text of the Project pane and the window titles.
crate::text::catalog! {
    WINDOW_PROJECT=("プロジェクト","Project");
    WINDOW_SESSION=("会話","Conversation");
    WINDOW_COMMAND=("指揮","Command");
    WINDOW_CLOSE=("閉じる","Close");
    WINDOW_DRAG=("ドラッグして移動","Drag to move");
    SPLITTER=("境界をドラッグして幅を変更","Drag to resize");
    PROJECT_OPEN_FOLDER=("フォルダーを開く","Open folder");
    PROJECT_CHANGE_FOLDER=("フォルダーを変更","Change folder");
    PROJECT_SESSIONS=("会話","Sessions");
    PROJECT_SESSION=("セッション","Session");
    PROJECT_NEW=("新規","New");
    PROJECT_NEW_SESSION=("新しい会話","New session");
    PROJECT_SETTINGS=("設定","Settings");
    PROJECT_UNTITLED=("名前なし #{n}","Untitled #{n}",["n"]);
    PROJECT_VIEW_ACTIVE=("会話に戻る","Back to conversations");
    PROJECT_VIEW_ARCHIVED=("アーカイブ","Archived");
    PROJECT_NO_SESSIONS=("会話はまだありません。","No sessions yet.");
    PROJECT_NO_ARCHIVED=("アーカイブした会話はありません。","No archived sessions.");
    PROJECT_MORE_HIDDEN=("古い会話は表示していません。","Older sessions are hidden.");
    PROJECT_RENAME=("名前を変更","Rename");
    PROJECT_RENAME_LABEL=("会話の名前","Session name");
    PROJECT_RENAME_SAVE=("保存","Save");
    PROJECT_ARCHIVE=("アーカイブ","Archive");
    PROJECT_UNARCHIVE=("アーカイブから戻す","Unarchive");
    PROJECT_DELETE=("削除","Delete");
    PROJECT_NO_WORKSPACE=("フォルダーを開いて始めます。","Open a folder to start.");
    PROJECT_WINDOWS=("ウィンドウ","Windows");
}
