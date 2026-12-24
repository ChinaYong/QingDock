use crate::gesture::{stationary, Effect, Hold};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_XDOWN,
            MOUSEEVENTF_XUP, MOUSEINPUT, VK_LBUTTON, VK_RBUTTON,
        },
        WindowsAndMessaging::*,
    },
};

pub const CAPTURE: u32 = WM_APP + 12;
pub const RESTORE: u32 = WM_APP + 13;
pub const PANEL_PRESS: u32 = WM_APP + 14;

// Only armed while a visible panel is outside the foreground. Reuse
// the existing side-button listener; don't install another global hook.
static PANEL_WATCH: AtomicUsize = AtomicUsize::new(0);
static PANEL_OUTSIDE_PRESS: AtomicUsize = AtomicUsize::new(0);

pub fn watch_panel_press(ticket: usize) {
    PANEL_WATCH.store(ticket, Ordering::Release);
}

fn post_panel_press(owner: HWND, ticket: usize, point: (i32, i32)) -> bool {
    if ticket != 0 && is_panel_outside_press(owner, point) {
        PANEL_OUTSIDE_PRESS.store(ticket, Ordering::Release);
    }
    ticket != 0 && unsafe { PostMessageW(owner, PANEL_PRESS, ticket, encode_point(point)) != 0 }
}

pub(crate) fn is_panel_outside_press(owner: HWND, (x, y): (i32, i32)) -> bool {
    unsafe {
        let mut bounds = std::mem::zeroed();
        IsWindowVisible(owner) != 0
            && GetForegroundWindow() != owner
            && GetWindowRect(owner, &mut bounds) != 0
            && (x < bounds.left || x >= bounds.right || y < bounds.top || y >= bounds.bottom)
    }
}

pub(crate) fn panel_outside_press_pending(ticket: usize) -> bool {
    ticket != 0 && PANEL_OUTSIDE_PRESS.load(Ordering::Acquire) == ticket
}

pub(crate) fn watched_panel_outside_press() -> bool {
    panel_outside_press_pending(PANEL_WATCH.load(Ordering::Acquire))
}

pub fn smoke_panel_press(owner: HWND, point: (i32, i32)) -> bool {
    post_panel_press(owner, PANEL_WATCH.load(Ordering::Acquire), point)
}
const DRAG_GRACE_MS: u64 = 350;
const DRAG_POLL_MS: u32 = 20;

struct State {
    owner: HWND,
    stop: Arc<AtomicBool>,
    button: u32,
    ms: u64,
    start: Instant,
    hold: Hold,
    timer: usize,
    tap_target: usize,
    tap_hover: usize,
    tap_point: (i32, i32),
    fixture_point: Option<(i32, i32)>,
    pending_until: Option<u64>,
}
struct Listener {
    id: u32,
    owner: usize,
    spec: HookSpec,
    thread: thread::JoinHandle<()>,
    stop: Arc<AtomicBool>,
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The listener creates its message queue before publishing the thread ID.
        // Do not wait on a foreign hook during shutdown or settings changes.
        unsafe { PostThreadMessageW(self.id, WM_QUIT, 0, 0) };
    }
}
thread_local! {
    static MOUSE: RefCell<Option<State>> = const { RefCell::new(None) };
    static LISTENER: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HookSpec {
    button: u32,
    ms: u32,
}

impl HookSpec {
    fn parse(button: &str, ms: u32) -> Result<Option<Self>, &'static str> {
        let button = match button.to_ascii_lowercase().as_str() {
            "off" => return Ok(None),
            "back" => XBUTTON1 as u32,
            "forward" => XBUTTON2 as u32,
            _ => return Err("侧键只能是 Back、Forward 或 Off。"),
        };
        Ok(Some(Self {
            button,
            ms: ms.clamp(230, 1600),
        }))
    }
}

pub fn configure(h: HWND, button: &str, ms: u32, retry: bool) -> Result<(), &'static str> {
    let Some(spec) = HookSpec::parse(button, ms)? else {
        uninstall();
        return Ok(());
    };
    let live = LISTENER.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|listener| !listener.thread.is_finished())
            .map(|listener| (listener.owner, listener.spec))
    });
    if !retry && live == Some((h as usize, spec)) {
        // A theme/provider/etc. update must not drop an in-flight side-key hold.
        return Ok(());
    }
    let next = start_listener(h, spec.button, spec.ms, None).map_err(|error| {
        if live.is_some() {
            "侧键设置未能应用，保留原监听。可通过「重新读取配置文件」重试。"
        } else {
            error
        }
    })?;
    LISTENER.with(|slot| {
        *slot.borrow_mut() = Some(next);
    });
    Ok(())
}
pub fn uninstall() {
    LISTENER.with(|slot| {
        slot.borrow_mut().take();
    });
}

fn start_listener(
    owner: HWND,
    button: u32,
    ms: u32,
    fixture: Option<(usize, Option<(i32, i32)>)>,
) -> Result<Listener, &'static str> {
    let owner = owner as usize;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let (ready, startup) = mpsc::sync_channel(1);
    let spawned = thread::Builder::new()
        .name("qingdock-mouse".into())
        .spawn(move || {
            unsafe {
                let mut message: MSG = std::mem::zeroed();
                // A low-level hook is delivered to the thread that installed it.
                // Keep that thread pumping even when our launcher is busy or modal.
                PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                let hook = if fixture.is_none() {
                    SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0)
                } else {
                    // The native smoke fixture runs the actual hold timer and event
                    // route without installing a global hook or injecting mouse input.
                    null_mut()
                };
                if hook.is_null() && fixture.is_none() {
                    let _ = ready.send(None);
                    return;
                }
                let mut state = State {
                    owner: owner as HWND,
                    stop: stopped.clone(),
                    button,
                    ms: ms as u64,
                    start: Instant::now(),
                    hold: Hold::default(),
                    timer: 0,
                    tap_target: 0,
                    tap_hover: 0,
                    tap_point: (0, 0),
                    fixture_point: fixture.and_then(|(_, point)| point),
                    pending_until: None,
                };
                if let Some((target, _)) = fixture {
                    state.hold.down(0);
                    state.tap_target = target;
                    if !arm_timer(&mut state, ms) {
                        let _ = ready.send(None);
                        return;
                    }
                }
                MOUSE.with(|slot| *slot.borrow_mut() = Some(state));
                if ready.send(Some(GetCurrentThreadId())).is_ok() {
                    while !stopped.load(Ordering::Acquire)
                        && GetMessageW(&mut message, null_mut(), 0, 0) > 0
                    {
                        if message.message == WM_TIMER && message.hwnd.is_null() {
                            on_timer(message.wParam);
                        } else {
                            DispatchMessageW(&message);
                        }
                    }
                }
                MOUSE.with(|slot| {
                    if let Some(mut previous) = slot.borrow_mut().take() {
                        stop_timer(&mut previous);
                    }
                });
                if !hook.is_null() {
                    UnhookWindowsHookEx(hook);
                }
            }
        });
    if let Ok(thread) = spawned {
        if let Ok(Some(id)) = startup.recv_timeout(Duration::from_millis(800)) {
            return Ok(Listener {
                id,
                owner,
                spec: HookSpec { button, ms },
                thread,
                stop,
            });
        }
    }
    stop.store(true, Ordering::Release);
    Err("侧键监听未注册。可用划词快捷键单独测试。")
}

pub struct SmokeHold {
    _listener: Listener,
}
pub fn smoke_hold(owner: HWND, source: HWND) -> Result<SmokeHold, &'static str> {
    smoke_hold_at(owner, source, None)
}
pub fn smoke_hold_at(
    owner: HWND,
    source: HWND,
    point: Option<(i32, i32)>,
) -> Result<SmokeHold, &'static str> {
    start_listener(owner, XBUTTON1 as u32, 230, Some((source as usize, point))).map(|listener| {
        SmokeHold {
            _listener: listener,
        }
    })
}

fn elapsed(s: &State) -> u64 {
    s.start.elapsed().as_millis() as u64
}

fn stop_timer(s: &mut State) {
    if s.timer != 0 {
        unsafe {
            KillTimer(null_mut(), std::mem::take(&mut s.timer));
        }
    }
}

fn arm_timer(s: &mut State, ms: u32) -> bool {
    stop_timer(s);
    s.timer = unsafe { SetTimer(null_mut(), 0, ms, None) };
    s.timer != 0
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
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        GetAsyncKeyState(primary as i32) < 0
    }
}
fn matching_foreground(target: usize) -> bool {
    target != 0 && unsafe { GetForegroundWindow() as usize == target }
}
// Pass coordinates by value. LPARAM is wide enough for two signed screen
// coordinates on the packaged x64 build; 32-bit builds use the dispatch point.
fn encode_point((x, y): (i32, i32)) -> LPARAM {
    (((y as u32 as u64) << 32) | x as u32 as u64) as LPARAM
}

pub fn decode_capture_point(payload: LPARAM) -> Option<(i32, i32)> {
    if usize::BITS != 64 {
        return None;
    }
    let bits = payload as u64;
    Some((bits as u32 as i32, (bits >> 32) as u32 as i32))
}

fn post_capture(s: &State) {
    if !s.stop.load(Ordering::Acquire) && matching_foreground(s.tap_target) {
        let anchor = s.fixture_point.unwrap_or_else(|| unsafe {
            let mut point = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut point) != 0 {
                (point.x, point.y)
            } else {
                s.tap_point
            }
        });
        unsafe {
            PostMessageW(s.owner, CAPTURE, s.tap_target, encode_point(anchor));
        }
    }
}
fn on_timer(timer: usize) {
    MOUSE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(s) = slot.as_mut() else { return };
        if s.timer != timer || s.stop.load(Ordering::Acquire) {
            return;
        }
        let now = elapsed(s);
        let dragging = primary_button_pressed();
        let target_is_current = matching_foreground(s.tap_target);
        if let Some(deadline) = s.pending_until {
            let ready = deferred_release(now, deadline, dragging, target_is_current);
            if ready == Deferred::KeepWaiting {
                return;
            }
            s.pending_until = None;
            stop_timer(s);
            if ready == Deferred::Capture {
                post_capture(s);
            }
            return;
        }
        if !target_is_current {
            // Leave the gesture armed to consume its eventual release, but do
            // not bring a stale source to the panel.
            s.hold.tick(now.saturating_add(s.ms), s.ms);
            stop_timer(s);
        } else if dragging {
            if s.hold.waiting() {
                arm_timer(s, DRAG_POLL_MS);
            }
        } else if s.hold.tick(now, s.ms) == Effect::Capture {
            stop_timer(s);
            post_capture(s);
        } else if !s.hold.waiting() {
            stop_timer(s);
        } else {
            arm_timer(s, DRAG_POLL_MS);
        }
    });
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
    if code >= 0 && l != 0 && matches!(w as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
        let ticket = PANEL_WATCH.load(Ordering::Acquire);
        if ticket != 0 {
            // The original app must get the first click. Observe no movement
            // or key input here, and leave the press itself untouched.
            let point = (*(l as *const MSLLHOOKSTRUCT)).pt;
            MOUSE.with(|slot| {
                if let Some(s) = slot
                    .borrow()
                    .as_ref()
                    .filter(|s| !s.stop.load(Ordering::Acquire))
                {
                    post_panel_press(s.owner, ticket, (point.x, point.y));
                }
            });
        }
    }

    if code >= 0 && l != 0 && matches!(w as u32, WM_XBUTTONDOWN | WM_XBUTTONUP) {
        let e = &*(l as *const MSLLHOOKSTRUCT);
        if e.flags & LLMHF_INJECTED == 0 {
            let eaten = MOUSE.with(|slot| {
                let mut slot = slot.borrow_mut();
                let Some(s) = slot.as_mut() else { return false };
                if s.stop.load(Ordering::Acquire) || (e.mouseData >> 16) != s.button {
                    return false;
                }
                let now = elapsed(s);
                if w as u32 == WM_XBUTTONDOWN {
                    match s.hold.down(now) {
                        Effect::Arm => {
                            s.pending_until = None;
                            s.tap_target = GetForegroundWindow() as usize;
                            s.tap_hover = WindowFromPoint(e.pt) as usize;
                            s.tap_point = (e.pt.x, e.pt.y);
                            let hold_ms = s.ms as u32;
                            if !arm_timer(s, hold_ms) {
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
                        stop_timer(s);
                    }
                    match effect {
                        Effect::Replay => {
                            if stationary(s.tap_point, (e.pt.x, e.pt.y))
                                && s.tap_hover != 0
                                && matching_foreground(s.tap_target)
                                && WindowFromPoint(e.pt) as usize == s.tap_hover
                            {
                                PostMessageW(
                                    s.owner,
                                    RESTORE,
                                    s.button as usize,
                                    s.tap_hover as isize,
                                );
                            }
                            true
                        }
                        Effect::Capture => {
                            if matching_foreground(s.tap_target) {
                                if primary_button_pressed() {
                                    s.pending_until = Some(now.saturating_add(DRAG_GRACE_MS));
                                    if !arm_timer(s, DRAG_POLL_MS) {
                                        s.pending_until = None;
                                    }
                                } else {
                                    post_capture(s);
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
    use super::{decode_capture_point, deferred_release, encode_point, Deferred, HookSpec};

    #[test]
    fn capture_message_preserves_signed_virtual_desktop_coordinates() {
        for point in [(0, 0), (-1920, -40), (40000, -45000)] {
            assert_eq!(
                decode_capture_point(encode_point(point)),
                (usize::BITS == 64).then_some(point)
            );
        }
    }

    #[test]
    fn equivalent_side_key_settings_share_the_same_listener_spec() {
        assert_eq!(HookSpec::parse("BACK", 10), HookSpec::parse("back", 230));
        assert_eq!(
            HookSpec::parse("Forward", 9999),
            HookSpec::parse("forward", 1600)
        );
        assert_ne!(
            HookSpec::parse("Back", 420),
            HookSpec::parse("Forward", 420)
        );
        assert_ne!(HookSpec::parse("Back", 420), HookSpec::parse("Back", 421));
        assert_eq!(HookSpec::parse("Off", 420), Ok(None));
        assert!(HookSpec::parse("bad", 420).is_err());
    }

    #[test]
    fn long_side_release_waits_for_selection_but_not_an_old_window() {
        assert_eq!(deferred_release(10, 30, true, true), Deferred::KeepWaiting);
        assert_eq!(deferred_release(20, 30, false, true), Deferred::Capture);
        assert_eq!(deferred_release(20, 30, false, false), Deferred::Cancel);
        assert_eq!(deferred_release(30, 30, false, true), Deferred::Cancel);
    }
}
