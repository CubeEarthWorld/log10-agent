//! Transport limits shared by the renderer and the Host actor.
/// One utterance or draft, in UTF-8 bytes.
pub(crate) const MESSAGE_BYTES: usize = 128 * 1024;
/// A display control event or settings page.
pub(crate) const CONTROL_BYTES: usize = 16 * 1024;
/// A display event carrying a draft: worst-case 6x JSON escaping plus one control.
pub(crate) const INPUT_FRAME_BYTES: usize = 6 * MESSAGE_BYTES + CONTROL_BYTES;
/// Retained display events awaiting the renderer.
pub(crate) const INPUT_QUEUE_BYTES: usize = 1024 * 1024;
/// A text field value above this size is sent alone in its frame (others wait one frame).
#[allow(dead_code)]
pub(crate) const FIELD_BIG_BYTES: usize = 16 * 1024;
/// Ordered page events retained until the next frame (all kinds).
#[allow(dead_code)]
pub(crate) const FIFO_EVENTS: usize = 32;
/// Actions queued between two pump rounds; overflow is a fault.
#[allow(dead_code)]
pub(crate) const ACTION_QUEUE: usize = 256;
/// Reduce/effect rounds per pump before it is a fault.
#[allow(dead_code)]
pub(crate) const PUMP_ROUNDS: usize = 64;
/// Per-session drafts held at once.
#[allow(dead_code)]
pub(crate) const DRAFTS: usize = 16;
/// All drafts together, in UTF-8 bytes.
#[allow(dead_code)]
pub(crate) const DRAFTS_TOTAL: usize = 256 * 1024;
/// An API key submitted from the key field, in UTF-8 bytes (its JSON frame stays a text frame).
pub(crate) const SECRET_BYTES: usize = 4096;
