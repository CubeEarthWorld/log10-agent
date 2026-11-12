//! Network egress port (design §3.2: the cell reaches the net only through this). W9 implements it.

use crate::error::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Decides, then sends.
///
/// Contract: `send` first judges the request (allow-list, taint, policy; asking the human if the
/// policy says Ask) and returns `Error::Egress` if refused. Only an allowed request resolves its
/// destination (once, pinned) and is sent; destinations on internal addresses are always refused.
#[allow(
    async_fn_in_trait,
    reason = "generic use only; hosts run on one current_thread runtime"
)]
pub trait Egress {
    async fn send(&self, req: Request) -> Result<Response, Error>;
}
