//! Explicit, foreground-only recording. No keyboard hooks, polling, temporary
//! registrations, or changes to the active pair. The two Edit controls remain
//! available when Windows reserves a chord before it reaches this process.
use super::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount;

#[derive(Clone, Copy)]
struct Armed {
    panel: HWND,
    button: HWND,
    host: HWND,
    since: u32,
}
pub(crate) const RECORDER_DRAIN: u32 = WM_APP + 39;
#[derive(Clone, Copy)]
struct Closed {
    host: HWND,
    since: u32,
    until: u32,
    token: usize,
}
thread_local! {
    // WM_HOTKEY is posted with priority. Keep only recently closed intervals
    // until a later queued marker has passed, not a history of key presses.
    static CLOSED: RefCell<VecDeque<Closed>> = const { RefCell::new(VecDeque::new()) };
    static SERIAL: Cell<usize> = const { Cell::new(0) };
    static ARMED: Cell<Option<Armed>> = const { Cell::new(None) };
    static SENDER: Cell<HWND> = const { Cell::new(null_mut()) };
}
pub(super) fn label(i: usize) -> &'static str {
    if i == 0 {
        "录入主页热键"
    } else {
        "录入面板热键"
    }
}
fn finish(a: Armed) {
    ARMED.set(None);
    let token = SERIAL.get().wrapping_add(1);
    SERIAL.set(token);
    CLOSED.with(|closed| {
        closed.borrow_mut().push_back(Closed {
            host: a.host,
            since: a.since,
            until: unsafe { GetTickCount() },
            token,
        })
    });
    unsafe {
        PostMessageW(a.host, RECORDER_DRAIN, token, 0);
    }
    put(
        a.button,
        label(usize::from(
            unsafe { GetDlgCtrlID(a.button) } == i32::from(RECORD_PANEL),
        )),
    );
}
pub(crate) fn recorder_drain(host: HWND, token: usize) {
    CLOSED.with(|closed| {
        let mut closed = closed.borrow_mut();
        if let Some(n) = closed
            .iter()
            .position(|c| c.host == host && c.token == token)
        {
            closed.drain(..=n);
        }
    });
}
fn closed_at(host: HWND, time: u32) -> bool {
    CLOSED.with(|closed| {
        closed
            .borrow()
            .iter()
            .any(|c| c.host == host && time.wrapping_sub(c.since) <= c.until.wrapping_sub(c.since))
    })
}
pub(crate) fn suppress_unrouted_hotkey(host: HWND, time: u32) -> bool {
    // A modal or SendMessage may reach WndProc outside App's normal pump.
    // These cannot attest a current draft. Never turn them into draft input.
    ARMED
        .get()
        .is_some_and(|a| a.host == host && foreground(a.panel, a.button, host))
        || closed_at(host, time)
}
pub(crate) fn expired_hotkey(
    host: HWND,
    message: &MSG,
    bindings: &crate::hotkeys::Hotkeys,
) -> bool {
    message.message == WM_HOTKEY
        && message.hwnd == host
        && bindings.matches_any(message.wParam, message.lParam)
        && closed_at(host, message.time)
}
fn stop_if(test: impl FnOnce(Armed) -> bool) {
    if let Some(a) = ARMED.get().filter(|a| test(*a)) {
        finish(a);
        put(
            unsafe { GetDlgItem(a.panel, i32::from(RECORD_STATUS)) },
            "已取消录入；快捷键未改动。",
        );
    }
}
pub(crate) fn leave_host(host: HWND) {
    stop_if(|a| a.host == host);
}
pub(super) fn leave_panel(panel: HWND) {
    stop_if(|a| a.panel == panel);
}

fn foreground(panel: HWND, button: HWND, host: HWND) -> bool {
    unsafe {
        !button.is_null()
            && GetParent(button) == panel
            && GetParent(panel) == host
            && GetForegroundWindow() == host
            && GetFocus() == button
            && IsWindowVisible(button) != 0
            && IsWindowEnabled(button) != 0
            && IsWindowEnabled(panel) != 0
            && IsWindowEnabled(host) != 0
    }
}
pub(super) unsafe fn attach(button: HWND) -> bool {
    !button.is_null() && SetWindowSubclass(button, Some(button_proc), 1, 0) != 0
}
unsafe extern "system" fn button_proc(
    button: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if m == WM_KILLFOCUS
        || m == WM_CANCELMODE
        || (matches!(m, WM_ENABLE | WM_SHOWWINDOW) && w == 0)
        || m == WM_NCDESTROY
    {
        stop_if(|a| a.button == button);
    }
    if m == WM_NCDESTROY {
        RemoveWindowSubclass(button, Some(button_proc), id);
    }
    if matches!(m, BM_CLICK | WM_LBUTTONUP) {
        let previous = SENDER.replace(button);
        let result = DefSubclassProc(button, m, w, l);
        SENDER.set(previous);
        return result;
    }
    DefSubclassProc(button, m, w, l)
}
pub(super) fn clicked(panel: HWND, button: HWND) {
    let host = unsafe { GetParent(panel) };
    if SENDER.get() != button || !foreground(panel, button, host) {
        return;
    }
    if ARMED.get().is_some_and(|a| a.button == button) {
        leave_panel(panel);
        return;
    }
    // A saturated native queue cannot grow state without bound. Manual entry
    // still works; a delivered marker makes recording available again.
    if CLOSED.with(|closed| closed.borrow().len() >= 8) {
        put(
            unsafe { GetDlgItem(panel, i32::from(RECORD_STATUS)) },
            "系统消息繁忙，请稍后再录入或手动填写。",
        );
        let token = SERIAL.get();
        unsafe {
            PostMessageW(host, RECORDER_DRAIN, token, 0);
        }
        return;
    }
    ARMED.set(Some(Armed {
        panel,
        button,
        host,
        since: unsafe { GetTickCount() },
    }));
    put(button, "按组合键…");
    put(
        unsafe { GetDlgItem(panel, i32::from(RECORD_STATUS)) },
        "按组合键，Esc 取消。若被系统占用，可手填；保存时检查冲突。",
    );
}

fn modifiers() -> u32 {
    let down = |vk: u16| unsafe { GetKeyState(i32::from(vk)) < 0 };
    u32::from(down(VK_MENU))
        | u32::from(down(VK_CONTROL)) << 1
        | u32::from(down(VK_SHIFT)) << 2
        | u32::from(down(VK_LWIN) || down(VK_RWIN)) << 3
}

pub(super) fn armed_in(editor: &Editor, host: HWND) -> bool {
    ARMED.get().is_some_and(|a| {
        a.panel == editor.h
            && a.host == host
            && editor.record_keys.contains(&a.button)
            && foreground(a.panel, a.button, host)
    })
}

pub(super) fn input(
    editor: &Editor,
    host: HWND,
    m: &MSG,
    bindings: &crate::hotkeys::Hotkeys,
) -> bool {
    let kind = m.message;
    if !matches!(
        kind,
        WM_HOTKEY
            | WM_KEYDOWN
            | WM_KEYUP
            | WM_SYSKEYDOWN
            | WM_SYSKEYUP
            | WM_CHAR
            | WM_SYSCHAR
            | WM_DEADCHAR
            | WM_SYSDEADCHAR
            | WM_IME_CHAR
            | WM_UNICHAR
    ) {
        return false;
    }
    let button = unsafe { GetFocus() };
    let Some(index) = editor
        .record_keys
        .iter()
        .position(|&b| b == button && !b.is_null())
    else {
        return false;
    };
    if !foreground(editor.h, button, host) {
        return false;
    }
    let a = ARMED
        .get()
        .filter(|a| a.panel == editor.h && a.button == button && a.host == host);
    let down = matches!(kind, WM_KEYDOWN | WM_SYSKEYDOWN);
    let repeat = m.lParam & (1 << 30) != 0;
    let (mods, key) = if kind == WM_HOTKEY {
        // action() normally masks bits. Here require the exact registered receipt,
        // never reinterpret a malformed ID/payload as a typed shortcut.
        if a.is_none()
            || m.hwnd != host
            || m.lParam < 0
            || (m.lParam as usize) & !0xffff000f != 0
            || !bindings.matches_any(m.wParam, m.lParam)
        {
            return false;
        }
        ((m.lParam as u32) & 15, (m.lParam as u32) >> 16)
    } else {
        if m.hwnd != button {
            return false;
        }
        let key = m.wParam as u32;
        if !down {
            // No key-up on its own can click or re-arm the recorder.
            return a.is_some()
                || matches!(kind, WM_KEYUP | WM_SYSKEYUP)
                    && matches!(key as u16, VK_SPACE | VK_RETURN | VK_MENU);
        }
        let mods = modifiers();
        if a.is_none() {
            if matches!(key as u16, VK_RETURN | VK_SPACE) {
                if mods == 0 && !repeat {
                    msg(button, BM_CLICK, 0, 0);
                }
                return true;
            }
            return false;
        }
        if repeat || matches!(key, 0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5) {
            return true;
        }
        if key == u32::from(VK_ESCAPE) {
            leave_panel(editor.h);
            return true;
        }
        if key == 9 && (mods == 0 || mods == 4) {
            leave_panel(editor.h);
            return false;
        }
        // If Windows also delivers a local keydown for our registered chord, let
        // only its WM_HOTKEY receipt settle the draft. Order does not matter.
        if bindings.holds(mods, key) {
            return true;
        }
        (mods, key)
    };
    let Some(a) = a else {
        return false;
    };
    // A queued message can outlive the old field/draft. Same-tick presses
    // cannot be distinguished from those before activation; ask for a fresh one.
    if (m.time.wrapping_sub(a.since) as i32) <= 0 {
        put(editor.err, "这次按键早于录入或时间无法区分；请再按一次。");
        return true;
    }
    if let Some(text) = core::recorded_hotkey(mods, key, false) {
        finish(a);
        put(editor.texts[index], &text);
        if unsafe { GetWindowLongPtrW(editor.h, GWLP_USERDATA) == 1 } {
            EVENTS.with(|events| {
                let mut events = events.borrow_mut();
                let queue = events.entry(editor.h as usize).or_default();
                queue.extend([Event::HostTextChanged, Event::CommitHostEdit]);
            });
        } else {
            put(editor.err, "已填入草稿，保存后才会更换快捷键。");
        }
    } else {
        put(
            editor.err,
            "请按 Ctrl、Alt、Shift 或 Win 加字母、数字、F1–F24 或空格；Esc 取消。",
        );
    }
    true
}
