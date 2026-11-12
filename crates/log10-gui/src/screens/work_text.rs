//! Text of the work panes: todo checklists, the Log forest and the layer.
crate::text::catalog! {
    // ---------------------------------------------------------------- todo
    TODO_TITLE=("todo","Todo");
    TODO_EMPTY=("リストはありません。下の欄に題名を入れて「新しいリスト」を押してください。","No lists yet. Type a title below and press New list.");
    TODO_LISTS=("リスト","Lists");
    TODO_INPUT=("項目の文、または新しいリストの題名","Item text, or the title of a new list");
    TODO_ADD=("項目を追加","Add item");
    TODO_SAVE=("変更を保存","Save change");
    TODO_NEW_LIST=("新しいリスト","New list");
    TODO_CANCEL=("編集をやめる","Stop editing");
    TODO_EDIT=("項目を編集","Edit item");
    TODO_REMOVE=("項目を削除","Remove item");
    TODO_HOLD=("このリストを保留","Hold this list");
    TODO_UNHOLD=("保留を解除","Release the hold");
    TODO_DELETE_LIST=("このリストを削除","Delete this list");
    TODO_HELD=("保留中","On hold");
    TODO_NO_ITEMS=("このページに項目はありません。","No items on this page.");
    TODO_PREVIOUS=("前の4件","Previous 4");
    TODO_NEXT=("次の4件","Next 4");
    TODO_STATE=("状態: {state}。押すと次の状態へ","State: {state}; press for the next state",["state"]);
    TODO_PENDING=("未完了","pending");
    TODO_IN_PROGRESS=("取組中","in progress");
    TODO_DONE=("完了","done");
    TODO_BUSY=("実行中は変更できません。停止すると編集できます。","Edits wait until the run stops.");
    // ---------------------------------------------------------------- Log forest
    TREE_TITLE=("履歴","History");
    TREE_EMPTY=("履歴はまだありません。","The log is empty.");
    TREE_OLDER=("これより古い履歴は表示していません。","Older entries are not shown.");
    TREE_ROW=("#{n} {kind}","#{n} {kind}",["n","kind"]);
    TREE_HEAD=("現在位置","current");
    TREE_LEAF=("先端","tip");
    TREE_RESUME=("ここから再開","Resume here");
    TREE_FORK=("ここで分岐","Fork here");
    TREE_REWIND=("ここまで戻す","Rewind to here");
    TREE_REFRESH=("再読み込み","Refresh");
    TREE_PICK=("行を選ぶと、再開・分岐・巻き戻しができます。","Select a row to resume, fork or rewind.");
    TREE_USER=("あなた","You");
    TREE_ASSISTANT=("回答","Reply");
    TREE_TOOL=("ツール","tool");
    TREE_OTHER=("その他","other");
    // ---------------------------------------------------------------- layer
    LAYER_TITLE=("作業の層","Work layer");
    LAYER_HOST=("ホストモードでは作業の層はありません。サンドボックスモード（開発中）で使います。","There is no work layer in host mode. It is used in sandbox mode (in development).");
    LAYER_DIFF=("着地を待つ差分","Diff waiting to land");
    LAYER_NO_DIFF=("差分はありません。","No changes.");
    LAYER_PENDING=("保留中の着地","Pending landings");
    LAYER_NO_PENDING=("保留中の着地はありません。","No pending landings.");
    LAYER_LAND=("作業ツリーへ着地を依頼","Request landing in the working tree");
    LAYER_LAND_NOTE=("着地の承認が表示されたら、内容を確認して答えてください。","Review and answer the landing approval when it appears.");
    LAYER_REFRESH=("再読み込み","Refresh");
}
