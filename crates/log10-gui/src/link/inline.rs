//! The approval-card choice types the screens and the reducer share (spec/gui.md「承認は会話の中」).
//! The page relays a choice; the Host decides whether it is still admissible. G2 maps `Decision`
//! onto `log10_proto::Answer`.
use std::time::Duration;

/// Nothing the page sends answers earlier than this after the card was first shown.
pub(crate) const MIN_SHOWN: Duration = Duration::from_millis(500);

/// How long an allowed command pattern lasts: this session, this project (saved) or every project (saved).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Remember {
    Session,
    Project,
    Global,
}
/// What the person chose. `Remember` carries the bit set of the offered numbered candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Once,
    Deny,
    Remember(Remember, u32),
}
