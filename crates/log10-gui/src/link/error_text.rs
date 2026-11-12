//! The person-visible message for each machine `ErrorCode` (design §7, R2 M9). Codes are frozen in
//! `error_code.rs` and produced by the Host actor; this catalog is the only place their text lives,
//! so a Host sentence never reaches the page and a new code stops compiling until it has a message.
use super::error_code::ErrorCode;
use crate::text::Msg;

crate::text::catalog! {
    NO_WORKSPACE=("先にプロジェクトのフォルダーを開いてください。","Open a project folder first.");
    NATIVE_BUSY=("別のネイティブ画面が開いています。先に閉じてください。","Another native window is open. Close it first.");
    NOT_REGISTERED=("このウィンドウの入力がホストに登録されていません。","This window's input is not registered with the host.");
    RUNNING=("実行中は会話を切り替えられません。","The conversation cannot be switched while a run is active.");
    QUEUE_FULL=("要求が混み合っています。少し待って再試行してください。","Too many requests are in flight. Wait and try again.");
    TOO_LARGE=("データが大きすぎて送信できません。","The data is too large to send.");
    INVALID=("要求が受け付けられませんでした。","The request was refused.");
    HOST_CLOSED=("ホストとの接続が閉じられました。","The connection to the host was closed.");
    IO=("入出力エラーが発生しました。","An input/output error occurred.");
    TIMED_OUT=("操作が時間内に完了しませんでした。","The operation timed out. Please try again.");
    ORCHESTRATOR_UNAVAILABLE=("指揮に接続できません。プロジェクトを開き直してください。","Command is unavailable. Reopen the project.");
    PROJECT_OPEN_FAILED=("プロジェクトを開けませんでした。フォルダーを確認してください。","Could not open the project. Check the folder.");
    COMMAND_UNKNOWN=("このコマンドはありません。パレットから選んでください。","Unknown command. Choose one from the palette.");
    COMMAND_NOT_HERE=("この操作はここでは使えません。","This command is not available here.");
    RUN_FAILED=("実行を完了できませんでした。詳細を確認してください。","The run could not finish. Check the details.");
    OTHER=("不明なエラーが発生しました。","An unknown error occurred.");
}

/// The message for `code`; exhaustive, so a new code cannot be forgotten.
pub(crate) fn error_msg(code: ErrorCode) -> Msg {
    match code {
        ErrorCode::NoWorkspace => NO_WORKSPACE,
        ErrorCode::NativeBusy => NATIVE_BUSY,
        ErrorCode::TimedOut => TIMED_OUT,
        ErrorCode::Denied => crate::screens::session_text::DENY,
        ErrorCode::NotRegistered => NOT_REGISTERED,
        ErrorCode::Running => RUNNING,
        ErrorCode::QueueFull => QUEUE_FULL,
        ErrorCode::TooLarge => TOO_LARGE,
        ErrorCode::Invalid => INVALID,
        ErrorCode::HostClosed => HOST_CLOSED,
        ErrorCode::Io => IO,
        ErrorCode::OrchestratorUnavailable => ORCHESTRATOR_UNAVAILABLE,
        ErrorCode::ProjectOpenFailed => PROJECT_OPEN_FAILED,
        ErrorCode::CommandUnknown => COMMAND_UNKNOWN,
        ErrorCode::CommandNotHere => COMMAND_NOT_HERE,
        ErrorCode::RunFailed => RUN_FAILED,
        ErrorCode::Other => OTHER,
    }
}
