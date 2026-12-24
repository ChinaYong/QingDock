//! Dedicated native text input for the Quick Commands workbench.
use crate::{
    core::Res,
    native::wide,
    plugin_frame::{self, Identity},
};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{GetStockObject, GetSysColorBrush, COLOR_WINDOW, DEFAULT_GUI_FONT},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::EM_LIMITTEXT,
        Input::KeyboardAndMouse::{
            EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetFocus, VK_CONTROL, VK_LWIN,
            VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE,
        },
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const CLASS: &str = "QingDockQuickWorkbench";
const SEARCH: i32 = 201;
const RESULTS: i32 = 202;
const RUN: i32 = 203;
const EN_CHANGED: u16 = 0x0300;
const SELECTION_CHANGED: u16 = 1;
const CONTROL_SUBCLASS: usize = 1;
pub(crate) const QUERY_LIMIT: usize = 2048;

#[derive(Clone, Copy)]
pub(crate) struct Request {
    editor: u64,
    revision: u64,
    from: HWND,
    pub(crate) row: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PressSource {
    Enter,
    Pointer,
    Space,
}

struct Press {
    source: PressSource,
    request: Request,
    raw: Vec<u16>,
}

#[derive(Clone, Copy)]
enum Host {
    Frame(Identity),
    Embedded(HWND),
}

impl Host {
    fn hwnd(self) -> HWND {
        match self {
            Self::Frame(frame) => frame.hwnd,
            Self::Embedded(hwnd) => hwnd,
        }
    }

    fn accepts_ui(self) -> bool {
        match self {
            Self::Frame(frame) => frame.accepts_ui(),
            Self::Embedded(hwnd) => unsafe {
                !hwnd.is_null()
                    && GetForegroundWindow() == hwnd
                    && IsWindowVisible(hwnd) != 0
                    && IsWindowEnabled(hwnd) != 0
                    && IsIconic(hwnd) == 0
            },
        }
    }
}

struct Slot {
    hwnd: HWND,
    host: Host,
    id: u64,
    revision: u64,
    dirty: bool,
    shown: bool,
    pending: Option<Request>,
    held: Option<Press>,
    button_release: Option<Request>,
    destroyed: bool,
}

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(0) };
    static SLOTS: RefCell<Vec<Slot>> = const { RefCell::new(Vec::new()) };
}

fn slot_for<T>(pane: HWND, inspect: impl FnOnce(&mut Slot) -> T) -> Option<T> {
    SLOTS.with(|slots| {
        slots
            .borrow_mut()
            .iter_mut()
            .find(|slot| slot.hwnd == pane && !slot.destroyed)
            .map(inspect)
    })
}

unsafe fn read_query(search: HWND) -> Option<Vec<u16>> {
    if search.is_null() {
        return None;
    }
    let len = usize::try_from(GetWindowTextLengthW(search)).ok()?;
    if len > QUERY_LIMIT {
        return None;
    }
    let mut text = vec![0; len + 1];
    if GetWindowTextW(search, text.as_mut_ptr(), text.len() as i32) != len as i32 {
        return None;
    }
    text.truncate(len);
    Some(text)
}

unsafe fn selected_row(pane: HWND) -> Option<usize> {
    let list = GetDlgItem(pane, RESULTS);
    if list.is_null() {
        return None;
    }
    usize::try_from(SendMessageW(list, LB_GETCURSEL, 0, 0)).ok()
}

unsafe fn plain_space() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .all(|key| GetKeyState(i32::from(key)) >= 0)
}

unsafe fn press(pane: HWND, from: HWND, source: PressSource) {
    let head = GetDlgItem(pane, SEARCH);
    let candidate = if GetParent(from) == pane
        && IsWindowVisible(from) != 0
        && IsWindowEnabled(from) != 0
        && !crate::app::probe_ime(head).is_active()
        && (source == PressSource::Pointer || GetFocus() == from)
    {
        selected_row(pane).zip(read_query(head))
    } else {
        None
    };
    slot_for(pane, |slot| {
        slot.held = candidate
            .filter(|_| {
                slot.shown && !slot.dirty && slot.pending.is_none() && slot.host.accepts_ui()
            })
            .map(|(row, raw)| Press {
                source,
                request: Request {
                    editor: slot.id,
                    revision: slot.revision,
                    from,
                    row,
                },
                raw,
            });
    });
}

unsafe fn release(pane: HWND, from: HWND, source: PressSource) -> Option<Request> {
    let press = slot_for(pane, |slot| {
        if slot
            .held
            .as_ref()
            .is_some_and(|press| press.source == source && press.request.from == from)
        {
            slot.held.take()
        } else {
            None
        }
    })
    .flatten()?;
    let head = GetDlgItem(pane, SEARCH);
    let request = press.request;
    let current = GetFocus() == from
        && IsWindowVisible(from) != 0
        && IsWindowEnabled(from) != 0
        && !crate::app::probe_ime(head).is_active()
        && selected_row(pane) == Some(request.row)
        && read_query(head).as_ref() == Some(&press.raw);
    (current
        && slot_for(pane, |slot| {
            slot.shown
                && !slot.dirty
                && slot.pending.is_none()
                && slot.id == request.editor
                && slot.revision == request.revision
                && slot.host.accepts_ui()
        })
        .unwrap_or(false))
    .then_some(request)
}

fn queue_action(pane: HWND, request: Request) {
    slot_for(pane, |slot| {
        if slot.shown
            && !slot.dirty
            && slot.pending.is_none()
            && slot.id == request.editor
            && slot.revision == request.revision
            && slot.host.accepts_ui()
            && unsafe { GetFocus() } == request.from
        {
            slot.pending = Some(request);
            unsafe {
                PostMessageW(slot.host.hwnd(), WM_NULL, 0, 0);
            }
        }
    });
}

unsafe extern "system" fn control_proc(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let pane = data as HWND;
    let run = GetDlgItem(pane, RUN) == hwnd;
    if matches!(
        message,
        WM_IME_STARTCOMPOSITION
            | WM_IME_COMPOSITION
            | WM_IME_ENDCOMPOSITION
            | WM_KILLFOCUS
            | WM_CANCELMODE
            | WM_CAPTURECHANGED
            | WM_NCDESTROY
    ) || (message == WM_SYSKEYUP && [VK_RETURN as usize, VK_SPACE as usize].contains(&w))
    {
        let all = matches!(
            message,
            WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION
        );
        slot_for(pane, |slot| {
            if all
                || slot
                    .held
                    .as_ref()
                    .is_some_and(|press| press.request.from == hwnd)
            {
                slot.held = None;
            }
            if all || matches!(message, WM_KILLFOCUS | WM_CANCELMODE | WM_NCDESTROY) {
                if all || slot.pending.is_some_and(|request| request.from == hwnd) {
                    slot.pending = None;
                }
                if all
                    || slot
                        .button_release
                        .is_some_and(|request| request.from == hwnd)
                {
                    slot.button_release = None;
                }
            }
        });
    }
    if let Some(value) = crate::app::track_ime_subclass(hwnd, message, w, l) {
        return value;
    }
    if message == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(control_proc), id);
    }
    if run {
        let source = match message {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                press(pane, hwnd, PressSource::Pointer);
                None
            }
            WM_KEYDOWN if w == VK_SPACE as usize && l & (1 << 30) == 0 => {
                if plain_space() {
                    press(pane, hwnd, PressSource::Space);
                } else {
                    slot_for(pane, |slot| slot.held = None);
                }
                None
            }
            WM_LBUTTONUP => Some(PressSource::Pointer),
            WM_KEYUP if w == VK_SPACE as usize => Some(PressSource::Space),
            _ => None,
        };
        if let Some(source) = source {
            let mut request = release(pane, hwnd, source);
            if source == PressSource::Space && !plain_space() {
                request = None;
            }
            // The native Button owns focus/capture and determines whether its
            // actual release sends BN_CLICKED. Keep that notification scoped
            // even when DefSubclassProc first sends WM_CAPTURECHANGED.
            slot_for(pane, |slot| slot.button_release = request);
            let result = DefSubclassProc(hwnd, message, w, l);
            slot_for(pane, |slot| slot.button_release = None);
            return result;
        }
    }
    DefSubclassProc(hwnd, message, w, l)
}

unsafe extern "system" fn wnd(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COMMAND => {
            let id = i32::from(w as u16);
            let code = (w >> 16) as u16;
            let from = l as HWND;
            if from.is_null() || GetParent(from) != hwnd || GetDlgItem(hwnd, id) != from {
                return 0;
            }
            if matches!(
                (id, code),
                (SEARCH, EN_CHANGED) | (RESULTS, SELECTION_CHANGED)
            ) {
                // Invalidate before the outer pump can consume a previously
                // displayed row or a confirmation returns from its own pump.
                SLOTS.with(|slots| {
                    if let Some(slot) = slots
                        .borrow_mut()
                        .iter_mut()
                        .find(|s| s.hwnd == hwnd && !s.destroyed && s.shown)
                    {
                        slot.revision = slot.revision.wrapping_add(1);
                        slot.pending = None;
                        slot.held = None;
                        slot.button_release = None;
                        if id == SEARCH {
                            slot.dirty = true;
                        }
                        PostMessageW(slot.host.hwnd(), WM_NULL, 0, 0);
                    }
                });
            } else if (id, code) == (RUN, 0)
                && GetFocus() == from
                && IsWindowVisible(from) != 0
                && IsWindowEnabled(from) != 0
            {
                if let Some(request) = slot_for(hwnd, |slot| {
                    slot.button_release
                        .take()
                        .filter(|request| request.from == from)
                })
                .flatten()
                {
                    queue_action(hwnd, request);
                }
            }
            return 0;
        }
        WM_NCDESTROY => {
            SLOTS.with(|slots| {
                if let Some(slot) = slots.borrow_mut().iter_mut().find(|s| s.hwnd == hwnd) {
                    slot.destroyed = true;
                    slot.pending = None;
                    slot.held = None;
                    slot.button_release = None;
                }
            });
        }
        _ => {}
    }
    DefWindowProcW(hwnd, message, w, l)
}

pub(crate) struct Workbench {
    hwnd: HWND,
    generation: u64,
    search: HWND,
    results: HWND,
    run: HWND,
    label: HWND,
    status: HWND,
}

impl Workbench {
    pub(crate) fn create(owner: HWND) -> Res<Self> {
        let frame = plugin_frame::identity(owner).ok_or("快捷指令窗口已关闭。")?;
        Self::create_with_host(owner, Host::Frame(frame))
    }

    pub(crate) fn create_embedded(host: HWND) -> Res<Self> {
        if host.is_null() {
            return Err("主窗口不可用。".into());
        }
        Self::create_with_host(host, Host::Embedded(host))
    }

    fn create_with_host(owner: HWND, host: Host) -> Res<Self> {
        unsafe {
            let module = GetModuleHandleW(null());
            let class = wide(CLASS);
            if RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wnd),
                hInstance: module,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            }) == 0
                && GetLastError() != ERROR_CLASS_ALREADY_EXISTS
            {
                return Err("无法创建快捷指令运行页。".into());
            }
            let hwnd = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                class.as_ptr(),
                wide("运行快捷指令").as_ptr(),
                WS_CHILD | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                owner,
                null_mut(),
                module,
                null(),
            );
            if hwnd.is_null() {
                return Err("无法创建快捷指令运行页。".into());
            }
            let child = |class: &str, title: &str, flags: u32, ex: u32, id: i32| {
                CreateWindowExW(
                    ex,
                    wide(class).as_ptr(),
                    wide(title).as_ptr(),
                    WS_CHILD | WS_VISIBLE | flags,
                    0,
                    0,
                    1,
                    1,
                    hwnd,
                    id as usize as _,
                    module,
                    null(),
                )
            };
            let label = child("Static", "名称或关键字", 0, 0, 0);
            let search = child(
                "Edit",
                "",
                WS_TABSTOP | ES_AUTOHSCROLL as u32,
                WS_EX_CLIENTEDGE,
                SEARCH,
            );
            let results = child(
                "ListBox",
                "",
                WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
                WS_EX_CLIENTEDGE,
                RESULTS,
            );
            let run = child("Button", "运行所选指令", WS_TABSTOP, 0, RUN);
            let status = child("Static", "", 0, 0, 0);
            let fields = [label, search, results, run, status];
            if fields.iter().any(|field| field.is_null())
                || [search, results, run].into_iter().any(|field| {
                    SetWindowSubclass(field, Some(control_proc), CONTROL_SUBCLASS, hwnd as usize)
                        == 0
                })
            {
                DestroyWindow(hwnd);
                return Err("无法创建快捷指令运行控件。".into());
            }
            let font = GetStockObject(DEFAULT_GUI_FONT);
            for field in fields {
                SendMessageW(field, WM_SETFONT, font as usize, 0);
            }
            SendMessageW(search, EM_LIMITTEXT, QUERY_LIMIT, 0);
            EnableWindow(run, 0);
            let generation = NEXT.with(|next| {
                let value = next.get().wrapping_add(1);
                next.set(value);
                value
            });
            SLOTS.with(|slots| {
                slots.borrow_mut().push(Slot {
                    hwnd,
                    host,
                    id: generation,
                    revision: 0,
                    dirty: true,
                    shown: false,
                    pending: None,
                    held: None,
                    button_release: None,
                    destroyed: false,
                })
            });
            Ok(Self {
                hwnd,
                generation,
                search,
                results,
                run,
                label,
                status,
            })
        }
    }

    pub(crate) fn set_font(&self, font: *mut std::ffi::c_void) {
        if font.is_null() {
            return;
        }
        unsafe {
            for field in [self.label, self.search, self.results, self.run, self.status] {
                SendMessageW(field, WM_SETFONT, font as usize, 1);
            }
        }
    }

    fn slot<T>(&self, read: impl FnOnce(&mut Slot) -> T) -> Option<T> {
        SLOTS.with(|slots| {
            slots
                .borrow_mut()
                .iter_mut()
                .find(|s| s.hwnd == self.hwnd && s.id == self.generation && !s.destroyed)
                .map(read)
        })
    }

    pub(crate) fn show(&self, bounds: RECT, dpi: u32) {
        let _ = self.slot(|s| s.shown = true);
        unsafe {
            let w = (bounds.right - bounds.left).max(1);
            let h = (bounds.bottom - bounds.top).max(1);
            let px = |n| n * dpi.max(96) as i32 / 96;
            let margin = px(16);
            let line = (h - px(44)).max(px(92));
            let width = (w - 2 * margin).max(1);
            MoveWindow(self.hwnd, bounds.left, bounds.top, w, h, 1);
            MoveWindow(self.label, margin, px(8), width, px(20), 1);
            MoveWindow(self.search, margin, px(32), width, px(28), 1);
            MoveWindow(
                self.results,
                margin,
                px(68),
                width,
                (line - px(76)).max(1),
                1,
            );
            MoveWindow(self.run, margin, line, px(120).min(width), px(28), 1);
            MoveWindow(
                self.status,
                margin + px(128),
                line + px(4),
                (width - px(128)).max(1),
                px(28),
                1,
            );
            ShowWindow(self.hwnd, SW_SHOWNA);
        }
    }

    pub(crate) fn hide(&self) {
        self.slot(|s| {
            s.shown = false;
            s.revision = s.revision.wrapping_add(1);
            s.pending = None;
            s.held = None;
            s.button_release = None;
        });
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub(crate) fn needs_rows(&self) -> bool {
        self.slot(|s| s.dirty).unwrap_or(true)
    }

    pub(crate) fn query(&self) -> Option<Vec<u16>> {
        unsafe { read_query(self.search) }
    }

    pub(crate) fn publish(&self, labels: &[String], selection: Option<usize>) -> bool {
        let Some(()) = self.slot(|s| {
            s.revision = s.revision.wrapping_add(1);
            s.pending = None;
            s.held = None;
            s.button_release = None;
            s.dirty = false;
        }) else {
            return false;
        };
        let ok = unsafe {
            SendMessageW(self.results, LB_RESETCONTENT, 0, 0);
            let ok = labels.iter().enumerate().all(|(row, label)| {
                SendMessageW(self.results, LB_ADDSTRING, 0, wide(label).as_ptr() as isize)
                    == row as isize
            });
            if !ok {
                SendMessageW(self.results, LB_RESETCONTENT, 0, 0);
            }
            SendMessageW(
                self.results,
                LB_SETCURSEL,
                selection.filter(|_| ok).unwrap_or(usize::MAX),
                0,
            );
            ok
        };
        self.sync_run();
        ok
    }

    pub(crate) fn sync_run(&self) {
        let enabled =
            self.slot(|s| s.shown && !s.dirty).unwrap_or(false) && self.selected().is_some();
        unsafe {
            EnableWindow(self.run, i32::from(enabled));
        }
    }

    pub(crate) fn selected(&self) -> Option<usize> {
        usize::try_from(unsafe { SendMessageW(self.results, LB_GETCURSEL, 0, 0) }).ok()
    }

    pub(crate) fn owns(&self, child: HWND) -> bool {
        !child.is_null() && (child == self.hwnd || unsafe { IsChild(self.hwnd, child) } != 0)
    }

    pub(crate) fn focus_query(&self) {
        if self
            .slot(|s| s.shown && s.host.accepts_ui())
            .unwrap_or(false)
            && unsafe { IsWindowVisible(self.search) != 0 }
        {
            unsafe {
                SetFocus(self.search);
            }
        }
    }

    pub(crate) fn cancel_enter(&self) {
        self.slot(|slot| {
            if slot
                .held
                .as_ref()
                .is_some_and(|press| press.source == PressSource::Enter)
            {
                slot.held = None;
            }
        });
    }

    pub(crate) fn handle_enter(&self, child: HWND, key_up: bool, repeated: bool) -> bool {
        if unsafe { GetFocus() != child }
            || ![self.search, self.results, self.run].contains(&child)
            || !self
                .slot(|s| s.shown && s.host.accepts_ui())
                .unwrap_or(false)
        {
            self.cancel_enter();
            return false;
        }
        if key_up {
            if let Some(request) = unsafe { release(self.hwnd, child, PressSource::Enter) } {
                queue_action(self.hwnd, request);
            }
            self.cancel_enter();
        } else if !repeated {
            if child == self.search {
                self.cancel_enter();
                if unsafe { SendMessageW(self.results, LB_GETCOUNT, 0, 0) } > 0 {
                    unsafe {
                        SetFocus(self.results);
                    }
                }
            } else {
                unsafe {
                    press(self.hwnd, child, PressSource::Enter);
                }
            }
        }
        true
    }

    pub(crate) fn take_request(&self) -> Option<Request> {
        self.slot(|s| s.pending.take()).flatten()
    }

    fn owns_request(&self, request: Request) -> bool {
        self.slot(|s| {
            s.shown
                && !s.dirty
                && s.pending.is_none()
                && s.host.accepts_ui()
                && s.id == request.editor
                && s.revision == request.revision
        })
        .unwrap_or(false)
            && [self.results, self.run].contains(&request.from)
            && self.selected() == Some(request.row)
            && unsafe { IsWindowVisible(request.from) != 0 && IsWindowEnabled(request.from) != 0 }
    }

    pub(crate) fn accepts(&self, request: Request) -> bool {
        self.owns_request(request) && unsafe { GetFocus() == request.from }
    }

    pub(crate) fn restore_dialog_focus(&self, request: Request, frame: HWND) {
        // A native modal can restore its root instead of the child that opened
        // it. Never take focus from another control or a different process.
        if self.owns_request(request) && unsafe { [frame, self.hwnd].contains(&GetFocus()) } {
            unsafe {
                SetFocus(request.from);
            }
        }
    }

    pub(crate) fn status(&self, message: &str) {
        unsafe {
            SetWindowTextW(self.status, wide(message).as_ptr());
        }
    }

    pub(crate) fn fixture_controls(&self) -> (HWND, HWND, HWND) {
        (self.search, self.results, self.run)
    }
}

impl Drop for Workbench {
    fn drop(&mut self) {
        let live = SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            slots
                .iter()
                .position(|s| s.hwnd == self.hwnd && s.id == self.generation)
                .is_some_and(|index| !slots.remove(index).destroyed)
        });
        if live {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }
}
