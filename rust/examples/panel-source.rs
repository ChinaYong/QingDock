// A separate native source window for the hosted outside-click smoke test.
#[cfg(windows)]
fn main() {
    use std::{cell::Cell, ptr::{null, null_mut}};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{EM_GETSEL, EM_SETSEL},
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    };

    const EDIT: i32 = 1;
    const BUTTON: i32 = 2;
    thread_local! {
        static CLICKS: Cell<u16> = const { Cell::new(0) };
        static DEACTIVATIONS: Cell<u16> = const { Cell::new(0) };
        static FOCUS_GRANTED: Cell<bool> = const { Cell::new(false) };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            WM_ACTIVATE if w as u16 == WA_INACTIVE as u16 => {
                DEACTIVATIONS.with(|count| count.set(count.get().saturating_add(1)));
            }
            WM_COMMAND if w == BUTTON as usize && l == GetDlgItem(h, BUTTON) as LPARAM => {
                CLICKS.with(|count| count.set(count.get().saturating_add(1)));
                return 0;
            }
            n if n == WM_APP + 1 => {
                SetForegroundWindow(h);
                let edit = GetDlgItem(h, EDIT);
                SetFocus(edit);
                SendMessageW(edit, EM_SETSEL, 0, if l == 0 { 0 } else { -1 });
                FOCUS_GRANTED.set(GetForegroundWindow() == h && AllowSetForegroundWindow(w as u32) != 0);
                return 0;
            }
            n if n == WM_APP + 2 => {
                return CLICKS.get() as LRESULT | ((DEACTIVATIONS.get() as LRESULT) << 16);
            }
            n if n == WM_APP + 3 => {
                let edit = GetDlgItem(h, EDIT);
                if !FOCUS_GRANTED.get() || GetForegroundWindow() != h || GetFocus() != edit {
                    return 0;
                }
                return if SendMessageW(edit, EM_GETSEL, 0, 0) == 0 { 1 } else { 2 };
            }
            // Delayed-reply fixture: foreground activation is asynchronous
            // across input queues. Prepare the Edit and hand off permission only
            // in a separate message, after the host has observed our activation.
            n if n == WM_APP + 4 => {
                SetForegroundWindow(h);
                return 0;
            }
            n if n == WM_APP + 5 => {
                if GetForegroundWindow() != h { return 0; }
                let edit = GetDlgItem(h, EDIT);
                SetFocus(edit);
                SendMessageW(edit, EM_SETSEL, 0, -1);
                let (mut start, mut end) = (0u32, 0u32);
                SendMessageW(edit, EM_GETSEL, (&mut start as *mut u32) as WPARAM, (&mut end as *mut u32) as LPARAM);
                let length = GetWindowTextLengthW(edit);
                let selected = !edit.is_null() && GetFocus() == edit && length > 0
                    && start == 0 && end == length as u32;
                return 1 | (if selected { 2 } else { 0 })
                    | (if selected && AllowSetForegroundWindow(w as u32) != 0 { 4 } else { 0 });
            }
            WM_TIMER => {
                DestroyWindow(h);
                return 0;
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(h, msg, w, l)
    }

    if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
        || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return;
    }
    let Some(title) = std::env::args().nth(1) else { return; };
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = wide("QingDockOutsideClickFixture");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.hInstance = instance;
        wc.lpfnWndProc = Some(window);
        wc.lpszClassName = class.as_ptr();
        if RegisterClassW(&wc) == 0 { return; }
        let h = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), wide(&title).as_ptr(),
            WS_OVERLAPPEDWINDOW, 40, 40, 315, 170,
            null_mut(), null_mut(), instance, null());
        if h.is_null() { return; }
        let edit = CreateWindowExW(WS_EX_CLIENTEDGE, wide("Edit").as_ptr(),
            wide("QingDock fixture selection 42").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            12, 12, 245, 26, h, EDIT as usize as HMENU, instance, null());
        let button = CreateWindowExW(0, wide("Button").as_ptr(), wide("Count clicks").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            12, 52, 126, 36, h, BUTTON as usize as HMENU, instance, null());
        if edit.is_null() || button.is_null() || SetTimer(h, 1, 15_000, None) == 0 {
            DestroyWindow(h);
            return;
        }
        ShowWindow(h, SW_SHOWNOACTIVATE);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
fn main() {}
