//! Host orchestration contracts and the incremental application shell.

pub(crate) mod context;
pub(crate) mod contracts;
#[cfg(any(windows, test))]
pub(crate) mod shell;
