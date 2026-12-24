//! Normalization of a small first slice of Win32 messages.

use crate::host::contracts::PlatformEvent;

pub(crate) fn command(id: u16, code: u16) -> PlatformEvent {
    PlatformEvent::Command { id, code }
}
