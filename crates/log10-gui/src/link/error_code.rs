//! Machine-readable Host error codes (design §7, R2 M11): owned and frozen by U0, produced by
//! the actor (U5), mapped to text by `error_text::error_msg` (U7). The page never sees a Host
//! sentence; `HostError.detail` is a bounded, selectable extra line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ErrorCode {
    /// No project folder is open yet.
    NoWorkspace,
    /// A native dialog or editor is already open (one native child at a time).
    NativeBusy,
    /// A pending effect reached its hard deadline.
    TimedOut,
    /// The person chose Deny; the operation ends without an error notification.
    Denied,
    /// The window's input source is not registered with the Host.
    NotRegistered,
    /// A run is active, so the conversation cannot be switched.
    Running,
    QueueFull,
    TooLarge,
    /// The request was malformed or refused by Core.
    Invalid,
    /// The Host closed or the epoch changed.
    HostClosed,
    #[allow(dead_code)]
    Io,
    OrchestratorUnavailable,
    ProjectOpenFailed,
    CommandUnknown,
    CommandNotHere,
    RunFailed,
    Other,
}
