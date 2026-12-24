//! The view owns its native identity. Logical Home state remains HWND-free.

use std::cell::Cell;

#[cfg(windows)]
use windows_sys::Win32::Foundation::HWND;

#[cfg(windows)]
pub(crate) type NativeHandle = HWND;
#[cfg(not(windows))]
pub(crate) type NativeHandle = usize;

pub(crate) struct HomeView {
    pub(crate) owner: NativeHandle,
    pub(crate) home_help: NativeHandle,
    pub(crate) home_help_tip: NativeHandle,
    pub(crate) home_recent_toggle: NativeHandle,
    pub(crate) home_empty: NativeHandle,
    pub(crate) home_object_chip: NativeHandle,
    pub(crate) home_object_clear: NativeHandle,
    pub(crate) home_search_clear: NativeHandle,
    pub(crate) home_help_visible: Cell<bool>,
}

impl HomeView {
    #[cfg(windows)]
    pub(crate) fn new(
        owner: HWND,
        home_help: HWND,
        home_help_tip: HWND,
        home_recent_toggle: HWND,
        home_empty: HWND,
        home_object_chip: HWND,
        home_object_clear: HWND,
        home_search_clear: HWND,
    ) -> Self {
        Self {
            owner,
            home_help,
            home_help_tip,
            home_recent_toggle,
            home_empty,
            home_object_chip,
            home_object_clear,
            home_search_clear,
            home_help_visible: Cell::new(false),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn owner(&self) -> NativeHandle {
        self.owner
    }
}
