use crate::gesture::{stationary, Effect, Hold};
use std::{cell::RefCell, ptr::null_mut, time::Instant};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_XDOWN,
            MOUSEEVENTF_XUP, MOUSEINPUT, VK_LBUTTON, VK_RBUTTON,
        },
        WindowsAndMessaging::*,
    },
};

pub const TIMER: usize = 403;
pub const CAPTURE: u32 = WM_APP + 12;
pub const RESTORE: u32 = WM_APP + 13;
const DRAG_GRACE_MS: u64 = 350;
const DRAG_POLL_MS: u32 = 20;
struct State {
    h: HWND,
    hook: HHOOK,
    button: u32,
    ms: u64,
    start: Instant,
    hold: Hold,
    tap_target: usize,
    tap_hover: usize,
    tap_point: (i32, i32),
    pending_until: Option<u64>,
}
thread_local! {static MOUSE:RefCell<Option<State>>=const{RefCell::new(None)};}
fn time(s: &State) -> u64 {
    s.start.elapsed().as_millis() as u64
}
pub fn configure(h: HWND, button: &str, ms: u32) -> Result<(), &'static str> {
    uninstall();
    let button = match button.to_ascii_lowercase().as_str() {
        "off" => return Ok(()),
        "back" => XBUTTON1 as u32,
        "forward" => XBUTTON2 as u32,
        _ => return Err("侧键只能是 Back、Forward 或 Off。"),
    };
    let hook = unsafe {
        SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(mouse),
            GetModuleHandleW(std::ptr::null()),
            0,
        )
    };
    if hook.is_null() {
        return Err("侧键监听未注册，仍可使用键盘划词。");
    }
    MOUSE.with(|m| {
        *m.borrow_mut() = Some(State {
            h,
            hook,
            button,
            ms: ms.clamp(230, 1600) as u64,
            start: Instant::now(),
            hold: Hold::default(),
            tap_target: 0,
            tap_hover: 0,
            tap_point: (0, 0),
            pending_until: None,
        })
    });
    Ok(())
}
pub fn uninstall() {
    if let Some(s) = MOUSE.with(|m| m.borrow_mut().take()) {
        unsafe {
            KillTimer(s.h, TIMER);
            UnhookWindowsHookEx(s.hook);
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Deferred {
    KeepWaiting,
    Capture,
    Cancel,
}

fn deferred_release(now: u64, deadline: u64, dragging: bool, same_target: bool) -> Deferred {
    if !same_target || now >= deadline {
        Deferred::Cancel
    } else if dragging {
        Deferred::KeepWaiting
    } else {
        Deferred::Capture
    }
}

fn primary_button_pressed() -> bool {
    unsafe {
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(primary as i32) < 0
    }
}

fn matching_foreground(target: usize) -> bool {
    target != 0 && unsafe { GetForegroundWindow() as usize == target }
}

pub fn on_timer(h: HWND) {
    let (effect, target, waiting) = MOUSE.with(|m| {
        m.borrow_mut()
            .as_mut()
            .map_or((Effect::Ignore, 0, false), |s| {
                let now = time(s);
                if let Some(deadline) = s.pending_until {
                    let ready = deferred_release(
                        now, deadline, primary_button_pressed(), matching_foreground(s.tap_target),
                    );
                    if ready != Deferred::KeepWaiting {
                        s.pending_until = None;
                    }
                    return (
                        if ready == Deferred::Capture { Effect::Capture } else { Effect::Ignore },
                        s.tap_target,
                        ready == Deferred::KeepWaiting,
                    );
                }
                // Holding the side key during a text drag must not activate the
                // panel before the source finishes selecting on mouse-up.
                let effect = if primary_button_pressed() {
                    Effect::Ignore
                } else {
                    s.hold.tick(now, s.ms)
                };
                (effect, s.tap_target, s.hold.waiting())
            })
    });
    unsafe {
        if effect == Effect::Capture {
            KillTimer(h, TIMER);
            if matching_foreground(target) {
                PostMessageW(h, CAPTURE, target, 0);
            }
        } else if waiting {
            SetTimer(h, TIMER, DRAG_POLL_MS, None);
        } else {
            KillTimer(h, TIMER);
        }
    }
}
pub fn replay(button: u32, target: usize) {
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 || target == 0 {
            return;
        }
        let h = WindowFromPoint(point);
        if h as usize != target || GetAncestor(h, GA_ROOT) != GetForegroundWindow() {
            return;
        }
    }
    fn input(button: u32, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: button,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }
    let keys = [
        input(button, MOUSEEVENTF_XDOWN),
        input(button, MOUSEEVENTF_XUP),
    ];
    unsafe {
        let size = std::mem::size_of::<INPUT>() as i32;
        if SendInput(2, keys.as_ptr(), size) == 1 {
            SendInput(1, keys.as_ptr().add(1), size);
        }
    }
}
unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && l != 0 && matches!(w as u32, WM_XBUTTONDOWN | WM_XBUTTONUP) {
        let e = &*(l as *const MSLLHOOKSTRUCT);
        if e.flags & LLMHF_INJECTED == 0 {
            let eaten = MOUSE.with(|state| {
                let mut state = state.borrow_mut();
                let Some(s) = state.as_mut() else {
                    return false;
                };
                if (e.mouseData >> 16) != s.button {
                    return false;
                }
                let now = time(s);
                if w as u32 == WM_XBUTTONDOWN {
                    match s.hold.down(now) {
                        Effect::Arm => {
                            s.pending_until = None;
                            s.tap_target = GetForegroundWindow() as usize;
                            s.tap_hover = WindowFromPoint(e.pt) as usize;
                            s.tap_point = (e.pt.x, e.pt.y);
                            if SetTimer(s.h, TIMER, s.ms as u32, None) == 0 {
                                s.hold = Hold::default();
                                return false;
                            }
                            true
                        }
                        Effect::Swallow => true,
                        _ => false,
                    }
                } else {
                    let effect = s.hold.up(now, s.ms);
                    if effect != Effect::Ignore {
                        KillTimer(s.h, TIMER);
                    }
                    match effect {
                        Effect::Replay => {
                            if stationary(s.tap_point, (e.pt.x, e.pt.y))
                                && s.tap_hover != 0
                                && GetForegroundWindow() as usize == s.tap_target
                                && WindowFromPoint(e.pt) as usize == s.tap_hover
                            {
                                PostMessageW(s.h, RESTORE, s.button as usize, s.tap_hover as isize);
                            }
                            true
                        }
                        Effect::Capture => {
                            if matching_foreground(s.tap_target) {
                                if primary_button_pressed() {
                                    s.pending_until = Some(now.saturating_add(DRAG_GRACE_MS));
                                    if SetTimer(s.h, TIMER, DRAG_POLL_MS, None) == 0 {
                                        s.pending_until = None;
                                    }
                                } else {
                                    PostMessageW(s.h, CAPTURE, s.tap_target, 0);
                                }
                            }
                            true
                        }
                        Effect::Swallow => true,
                        _ => false,
                    }
                }
            });
            if eaten {
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

#[cfg(test)]
mod tests {
    use super::{deferred_release, Deferred};

    #[test]
    fn long_side_release_waits_for_selection_but_not_an_old_window() {
        assert_eq!(deferred_release(10, 30, true, true), Deferred::KeepWaiting);
        assert_eq!(deferred_release(20, 30, false, true), Deferred::Capture);
        assert_eq!(deferred_release(20, 30, false, false), Deferred::Cancel);
        assert_eq!(deferred_release(30, 30, false, true), Deferred::Cancel);
    }
}
