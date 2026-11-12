//! `Fork`: a new session that starts as a copy of another (design C). Unit U-C fills this in.

use super::*;

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Host<S, M, C> {
    pub(super) fn fork(&mut self, _session: &SessionId, _at: Option<Seq>) -> Result<Value, String> {
        Err("not available: forking is not implemented yet".into())
    }
}
