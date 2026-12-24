//! Window ownership is kept separate from page state.

use windows_sys::Win32::Foundation::HWND;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WindowRegistry {
    owner: usize,
}

impl WindowRegistry {
    pub(crate) fn new(owner: HWND) -> Self {
        Self {
            owner: owner as usize,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn owner(self) -> HWND {
        self.owner as HWND
    }
}
