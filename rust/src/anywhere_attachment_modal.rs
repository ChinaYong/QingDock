//! Observes the same-thread lifecycle of one owned attachment confirmation.
//! This receipt can restore an already-foreground owner’s original child;
//! it does not by itself authorize Send or ever modify a native message.

use std::{cell::Cell, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Disabled,
    Reenabled,
}

#[derive(Clone, Copy)]
struct Watch {
    owner: HWND,
    source: HWND,
    caption: &'static str,
    phase: Phase,
    dialog: HWND,
    destroyed: bool,
    probing: bool,
    invalid: bool,
}

thread_local! {
    static WATCH: Cell<Option<Watch>> = const { Cell::new(None) };
    static POISONED: Cell<bool> = const { Cell::new(false) };
}

unsafe fn owned_message_box(watch: Watch, target: HWND) -> bool {
    if target.is_null()
        || GetWindow(target, GW_OWNER) != watch.owner
        || GetWindowThreadProcessId(target, null_mut()) != GetCurrentThreadId()
    {
        return false;
    }
    let mut class = [0u16; 16];
    if GetClassNameW(target, class.as_mut_ptr(), class.len() as i32) != 6
        || !class[..6].iter().copied().eq("#32770".encode_utf16())
    {
        return false;
    }
    let mut caption = [0u16; 96];
    let len = GetWindowTextW(target, caption.as_mut_ptr(), caption.len() as i32);
    len > 0
        && len < (caption.len() - 1) as i32
        && caption[..len as usize]
            .iter()
            .copied()
            .eq(watch.caption.encode_utf16())
}

unsafe extern "system" fn watch_modal(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l != 0 {
        let event = &*(l as *const CWPSTRUCT);
        if matches!(
            event.message,
            WM_ACTIVATE | WM_ACTIVATEAPP | WM_ENABLE | WM_NCDESTROY
        ) {
            WATCH.with(|slot| observe_message(slot, event));
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

unsafe fn observe_message(slot: &Cell<Option<Watch>>, event: &CWPSTRUCT) {
    let Some(mut watch) = slot.get() else {
        return;
    };
    let hwnd = event.hwnd;
    let activating = event.wParam as u16 != WA_INACTIVE as u16;
    let relevant = match event.message {
        WM_ACTIVATE => activating || hwnd == watch.dialog,
        WM_ACTIVATEAPP => event.wParam == 0 && (hwnd == watch.owner || hwnd == watch.dialog),
        WM_ENABLE => hwnd == watch.owner,
        WM_NCDESTROY => hwnd == watch.owner || hwnd == watch.source || hwnd == watch.dialog,
        _ => false,
    };
    if !relevant || watch.invalid {
        return;
    }
    // Same-process GetWindowTextW sends WM_GETTEXT synchronously. A genuine
    // reentrant transition cannot be overwritten by an older local copy.
    if watch.probing {
        watch.invalid = true;
        slot.set(Some(watch));
        return;
    }
    match event.message {
        WM_ENABLE => {
            let enabled = event.wParam != 0;
            match (
                watch.phase,
                (IsWindowEnabled(hwnd) != 0) == enabled,
                enabled,
            ) {
                (Phase::Ready, true, false) => watch.phase = Phase::Disabled,
                (Phase::Disabled, true, true) => watch.phase = Phase::Reenabled,
                _ => watch.invalid = true,
            }
        }
        WM_ACTIVATEAPP => watch.invalid = true,
        WM_NCDESTROY if hwnd == watch.owner || hwnd == watch.source => watch.invalid = true,
        WM_NCDESTROY => watch.destroyed = true,
        WM_ACTIVATE if !activating => {
            let next = event.lParam as HWND;
            if next != watch.owner && !(next.is_null() && watch.phase == Phase::Reenabled) {
                watch.invalid = true;
            }
        }
        WM_ACTIVATE if hwnd == watch.owner => {
            if watch.phase != Phase::Reenabled || watch.dialog.is_null() {
                watch.invalid = true;
            }
        }
        WM_ACTIVATE if hwnd == watch.dialog && !watch.destroyed => {}
        WM_ACTIVATE if watch.phase == Phase::Disabled && watch.dialog.is_null() => {
            watch.probing = true;
            slot.set(Some(watch));
            let exact = owned_message_box(watch, hwnd);
            let Some(mut latest) = slot.get() else {
                return;
            };
            if !latest.probing
                || latest.owner != watch.owner
                || latest.source != watch.source
                || latest.phase != Phase::Disabled
                || !latest.dialog.is_null()
                || !exact
            {
                latest.invalid = true;
            }
            latest.probing = false;
            if !latest.invalid {
                latest.dialog = hwnd;
            }
            slot.set(Some(latest));
            return;
        }
        // Same-thread sibling, reused dialog or unexpected ownership.
        _ => watch.invalid = true,
    }
    slot.set(Some(watch));
}

struct Active(HHOOK);
impl Active {
    fn unhook(&mut self) -> bool {
        if self.0.is_null() {
            return true;
        }
        if unsafe { UnhookWindowsHookEx(self.0) } == 0 {
            // Never let a possibly leftover callback join a future witness.
            POISONED.with(|poisoned| poisoned.set(true));
            return false;
        }
        self.0 = null_mut();
        true
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        let _ = self.unhook();
        let _ = WATCH.with(Cell::take);
    }
}

pub(super) fn observe(
    owner: HWND,
    source: HWND,
    caption: &'static str,
    dialog: impl FnOnce() -> bool,
) -> (bool, bool, &'static str) {
    if WATCH.with(|slot| slot.get().is_some()) {
        return (false, false, "nested_observer");
    }
    let hook = if POISONED.with(Cell::get) {
        null_mut()
    } else {
        unsafe {
            SetWindowsHookExW(
                WH_CALLWNDPROC,
                Some(watch_modal),
                null_mut(),
                GetCurrentThreadId(),
            )
        }
    };
    // Failure is not an error in the old exact-child path. The caller may
    // use this IDOK under the original focus check but cannot restore focus.
    if hook.is_null() {
        return (dialog(), false, "observer_unavailable");
    }
    let mut active = Active(hook);
    WATCH.with(|slot| {
        slot.set(Some(Watch {
            owner,
            source,
            caption,
            phase: Phase::Ready,
            dialog: null_mut(),
            destroyed: false,
            probing: false,
            invalid: false,
        }))
    });
    let approved = dialog();
    let removed = active.unhook();
    let Some(witness) = WATCH.with(Cell::get) else {
        return (approved, false, "missing_observer");
    };
    let stage = if !removed {
        "hook_cleanup_failed"
    } else if witness.invalid || witness.probing {
        "unexpected_activation"
    } else if witness.phase != Phase::Reenabled || unsafe { IsWindowEnabled(owner) } == 0 {
        "owner_not_reenabled"
    } else if witness.dialog.is_null()
        || !witness.destroyed
        || unsafe { IsWindow(witness.dialog) } != 0
    {
        "owned_dialog_not_closed"
    } else {
        "exact_roundtrip"
    };
    (approved, stage == "exact_roundtrip", stage)
}
