//! Shared host services will move here one boundary at a time.

use super::contracts::{RequestId, SessionId};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct HostContext {
    session: SessionId,
    next_request: u64,
}

impl Default for HostContext {
    fn default() -> Self {
        Self {
            session: SessionId(NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed)),
            next_request: 0,
        }
    }
}

impl HostContext {
    pub(crate) fn next_request(&mut self) -> RequestId {
        self.next_request = self.next_request.wrapping_add(1);
        RequestId(self.next_request)
    }

    pub(crate) fn session(&self) -> SessionId {
        self.session
    }
}
