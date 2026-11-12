//! Shell- and desktop-common text (design §11 + R2 M10/M12). Every key is a `Msg` pair via
//! `catalog!`, so a missing or duplicate key is a compile error and nothing reaches the page as a
//! hard-coded literal. Screen-specific text lives in the `*_text` catalog of that screen.
//!
//! Wording follows the old `i18n.rs` tables where a key existed; brand-free (no "log10").
crate::text::catalog! {
    TABS=("会話のタブ","Conversation tabs");
    TAB_NEW=("新しい会話","New conversation");
    TAB_HINT=("Ctrl+T 新しい会話 · Ctrl+W 閉じる · ドラッグで並べ替え","Ctrl+T new · Ctrl+W close · drag to reorder");
    TAB_BLOCKED=("実行中か未送信の下書きがあるため、会話を切り替えられません。","Stop the run or send the draft before switching conversations.");
    TAB_CLOSE_CONFIRM=("実行中か承認待ちの会話です。もう一度 Ctrl+W を押すと停止して閉じます。","This conversation is running or waiting. Press Ctrl+W again to stop it and close the tab.");
    FOOTER_MODE=("権限モード","Permission mode");
    FOOTER_FOLDER=("作業フォルダー","Working folder");
    FOOTER_FOLDER_LOCKED=("会話の開始後はフォルダーを変えられません","The folder is fixed once the conversation has started");
    FOOTER_NO_FOLDER=("フォルダーを選ぶ","Choose a folder");
    STATE_RESET=("以前の画面設定を読み込めなかったため、初期状態から始めました。","Saved window settings could not be read; starting fresh.");
    // ---------------------------------------------------------------- top bar facts
    // The native Approver child is connected.
    APPROVER_ON=("Approver 接続","Approver connected");
    APPROVER_OFF=("Approver 未接続","Approver offline");
    INPUT_HUMAN=("入力: 人間","Input: human");
    INPUT_OBSERVED=("入力: 観測","Input: observed");
    // Count of approvals waiting for a human answer (top-bar fact, never covered).
    PENDING_APPROVALS=("未回答の承認 {n}","Unanswered approvals {n}",["n"]);
    PENDING_LANDS=("着地待ち {n}","Pending landings {n}",["n"]);

    // ---------------------------------------------------------------- status words
    STATUS_NO_PROJECT=("プロジェクト未選択","No project");
    STATUS_READY=("待機","Ready");
    STATUS_RUNNING=("実行中","Running");
    STATUS_STOPPED=("停止","Stopped");

    // ---------------------------------------------------------------- toasts
    TOAST_INFO=("通知","Notice");
    TOAST_WARN=("警告","Warning");
    TOAST_ERROR=("エラー","Error");

    // ---------------------------------------------------------------- buttons
    CLOSE=("閉じる","Close");
    CANCEL=("キャンセル","Cancel");
    APPLY=("適用","Apply");
    OPEN=("開く","Open");
    START=("開始","Start");
    DISMISS=("消去","Dismiss");

    // ---------------------------------------------------------------- desktop chrome
    DRAG_TO_MOVE=("ドラッグして移動","Drag to move");
    DRAG_TO_RESIZE=("ドラッグして幅を変更","Drag to resize");
    DOCK_LEFT=("左にドッキング","Dock left");
    DOCK_RIGHT=("右にドッキング","Dock right");
    DOCK_ABOVE=("上にドッキング","Dock above");
    DOCK_BELOW=("下にドッキング","Dock below");
    DOCK_AS_TAB=("タブとして追加","Add as tab");

    // ---------------------------------------------------------------- pane-header menu (R2 M12)
    MOVE_LEFT_OF=("「{pane}」の左へ","Move left of {pane}",["pane"]);
    MOVE_RIGHT_OF=("「{pane}」の右へ","Move right of {pane}",["pane"]);
    MOVE_ABOVE=("「{pane}」の上へ","Move above {pane}",["pane"]);
    MOVE_BELOW=("「{pane}」の下へ","Move below {pane}",["pane"]);
    PANE_MENU=("ウィンドウの操作","Window actions");
    MOVE_TO_LEFT=("左端へ移動","Move to the left edge");
    MOVE_TO_RIGHT=("右端へ移動","Move to the right edge");
    MOVE_TO_TOP=("上端へ移動","Move to the top edge");
    MOVE_TO_BOTTOM=("下端へ移動","Move to the bottom edge");

    // ---------------------------------------------------------------- keyboard commands (§6)
    CMD_SEND=("送信","Send");
    CMD_STEER=("実行へ割り込み","Interrupt the run");
    CMD_STOP=("停止","Stop");
    CMD_NEWLINE=("改行","New line");
    CMD_CLOSE_OVERLAY=("閉じる","Close");
    CMD_OPEN_SETTINGS=("設定","Settings");
    CMD_OPEN_FOLDER=("フォルダーを開く","Open folder");
    CMD_NEW_SESSION=("新しい会話","New session");
    CMD_PALETTE=("コマンドパレット","Command palette");
    CMD_NEXT_REGION=("次の領域へ","Next region");
    CMD_PREV_REGION=("前の領域へ","Previous region");
    CMD_CLOSE_TAB=("タブを閉じる","Close tab");
    CMD_FOCUS_PANE=("ペイン間でフォーカスを移動","Move focus between panes");
    CMD_DRAG_CANCEL=("ドラッグを中止","Cancel drag");
    CMD_FOCUS_APPROVER=("承認画面を前面に出す","Raise the approval window");
    CMD_SPLIT_DEC=("境界を狭める","Shrink the split");
    CMD_SPLIT_INC=("境界を広げる","Grow the split");
    CMD_SPLIT_SNAP_DEC=("境界を前の区分点へ","Snap the split to the previous stop");
    CMD_SPLIT_SNAP_INC=("境界を次の区分点へ","Snap the split to the next stop");
    CMD_SPLIT_MIN=("境界を最小まで","Shrink the split to the minimum");
    CMD_SPLIT_MAX=("境界を最大まで","Grow the split to the maximum");

    // ---------------------------------------------------------------- log rows and the composer
    ROW_USER=("あなた","You");
    ROW_ASSISTANT=("アシスタント","Assistant");
    ROW_TOOL=("ツール","Tool");
    ROW_PEER=("{from}","{from}",["from"]);
    QUEUED=("{n} 件待ち","{n} queued",["n"]);

    // ---------------------------------------------------------------- display preferences (R2 M12)
    TEXT_SIZE=("文字サイズ","Text size");
    TEXT_SIZE_PERCENT=("{value} %","{value} %",["value"]);
    MOTION=("動き","Motion");
    MOTION_SYSTEM=("システム設定に従う","Follow the system");
    MOTION_REDUCE=("動きを減らす","Reduce motion");

    // ---------------------------------------------------------------- refusals
    INPUT_LIMIT=("入力が上限を超えているため受け付けませんでした。","The input exceeds its limit and was refused.");
    INPUT_QUEUE=("入力が混み合っています。少し待ってください。","Input is backed up. Wait a moment.");
    LAYOUT_REFUSED=("その配置にはできません。","That layout is not allowed.");
}
