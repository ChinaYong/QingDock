//! Platform adapters. The host depends on their typed ports, not raw messages.

#[cfg(windows)]
pub(crate) mod win32;
