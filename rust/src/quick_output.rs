//! Read-only native projection for a single process receipt in the Quick Commands frame.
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
    System::{LibraryLoader::GetModuleHandleW, SystemServices::SS_ENDELLIPSIS},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, SetFocus},
        WindowsAndMessaging::*,
    },
};

/// Win32 Edit and Unicode clipboard text stop at the first NUL. Show a
/// control picture instead, without changing the canonical receipt used by Save.
pub(crate) fn windows_text(receipt: &str) -> String {
    let mut text = String::with_capacity(receipt.len());
    let mut after_cr = false;
    for ch in receipt.chars() {
        match ch {
            '\0' => text.push('␀'),
            '\n' if !after_cr => text.push_str("\r\n"),
            _ => text.push(ch),
        }
        after_cr = ch == '\r';
    }
    text
}

const CLASS: &str = "QingDockQuickOutput";
const COPY_OUTPUT: u16 = 101;
const SAVE_OUTPUT: u16 = 102;
const CANCEL_PROCESS: u16 = 103;
const TAB_OUTPUT: u16 = 104;
const TAB_SETTINGS: u16 = 105;
const HOME: u16 = 106;
const TAB_RUN: u16 = 107;
const TAB_TRIAL: u16 = 108;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Run,
    Output,
    TrialOutput,
    Settings,
}

impl Page {
    pub(crate) fn shows_output(self) -> bool {
        matches!(self, Self::Output | Self::TrialOutput)
    }
}

pub(crate) fn header_height(frame: HWND) -> i32 {
    unsafe { 42 * GetDpiForWindow(frame).max(96) as i32 / 96 }
}

pub(crate) fn confirm_trial(owner: HWND, details: &str) -> bool {
    // A multiline Edit keeps long paths, argument lists and input inspectable.
    #[repr(C, align(4))]
    struct Template {
        header: DLGTEMPLATE,
        menu_class_title: [u16; 3],
    }

    struct Confirmation<'a> {
        details: &'a [u16],
        active: Cell<bool>,
        closing: Cell<bool>,
    }

    unsafe extern "system" fn dialog_proc(h: HWND, message: u32, w: WPARAM, l: LPARAM) -> isize {
        if message == WM_INITDIALOG {
            SetWindowLongPtrW(h, GWLP_USERDATA, l);
        }
        let Some(confirmation) =
            (GetWindowLongPtrW(h, GWLP_USERDATA) as *const Confirmation<'_>).as_ref()
        else {
            return 0;
        };
        let close = |answer: i32| {
            if !confirmation.closing.replace(true) {
                EndDialog(h, answer as isize);
            }
            1
        };
        match message {
            WM_INITDIALOG => {
                let mut bounds = RECT::default();
                GetClientRect(h, &mut bounds);
                let instance = GetModuleHandleW(null());
                let dpi = GetDpiForWindow(h).max(96) as i32;
                let px = |dp| dp * dpi / 96;
                let margin = px(12);
                let footer = bounds.bottom - px(42);
                let body = CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    wide("Edit").as_ptr(),
                    confirmation.details.as_ptr(),
                    WS_VISIBLE
                        | WS_CHILD
                        | WS_TABSTOP
                        | WS_VSCROLL
                        | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | ES_WANTRETURN) as u32,
                    margin,
                    margin,
                    bounds.right - 2 * margin,
                    footer - 2 * margin,
                    h,
                    null_mut(),
                    instance,
                    null(),
                );
                let button = |text: &str, id: i32, offset, style| {
                    CreateWindowExW(
                        0,
                        wide("Button").as_ptr(),
                        wide(text).as_ptr(),
                        WS_VISIBLE | WS_CHILD | WS_TABSTOP | style,
                        bounds.right - px(offset),
                        footer,
                        px(80),
                        px(28),
                        h,
                        id as usize as _,
                        instance,
                        null(),
                    )
                };
                let run = button("确认试运行", IDOK, 180, BS_PUSHBUTTON as u32);
                let cancel = button("取消", IDCANCEL, 92, BS_DEFPUSHBUTTON as u32);
                if [body, run, cancel]
                    .into_iter()
                    .any(|control| control.is_null())
                    || GetWindowTextLengthW(body) as usize != confirmation.details.len() - 1
                {
                    return close(IDCANCEL);
                }
                let font = GetStockObject(DEFAULT_GUI_FONT);
                for control in [body, run, cancel] {
                    SendMessageW(control, WM_SETFONT, font as usize, 1);
                }
                SetWindowTextW(h, wide("确认快捷指令试运行").as_ptr());
                SendMessageW(h, DM_SETDEFID, IDCANCEL as usize, 0);
                SetFocus(body);
                0
            }
            WM_ACTIVATE if w as u16 != WA_INACTIVE as u16 => {
                confirmation.active.set(true);
                0
            }
            // WM_ACTIVATEAPP alone misses switches between same-thread frames.
            WM_ACTIVATE if confirmation.active.get() => close(IDCANCEL),
            WM_COMMAND if w == IDOK as usize && l as HWND == GetDlgItem(h, IDOK) && l != 0 => {
                close(if GetForegroundWindow() == h {
                    IDOK
                } else {
                    IDCANCEL
                })
            }
            WM_CLOSE | WM_COMMAND if message == WM_CLOSE || w as u16 == IDCANCEL as u16 => {
                close(IDCANCEL)
            }
            _ => 0,
        }
    }

    let template = Template {
        header: DLGTEMPLATE {
            style: WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME as u32 | DS_CENTER as u32,
            dwExtendedStyle: 0,
            cdit: 0,
            x: 0,
            y: 0,
            cx: 282,
            cy: 168,
        },
        menu_class_title: [0; 3],
    };
    let details = wide(details);
    let confirmation = Confirmation {
        details: &details,
        active: Cell::new(false),
        closing: Cell::new(false),
    };
    unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            &template.header,
            owner,
            Some(dialog_proc),
            &confirmation as *const Confirmation<'_> as LPARAM,
        ) == IDOK as isize
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Running,
    CancelPending,
    Terminal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Copy,
    Save,
    Cancel,
    Output,
    TrialOutput,
    Settings,
    RunPage,
    Home,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Presented {
    job: u64,
    phase: Phase,
    nonblank: bool,
}

impl Presented {
    fn permits(self, action: Action) -> bool {
        match action {
            Action::Copy | Action::Save => self.phase == Phase::Terminal && self.nonblank,
            Action::Cancel => self.phase == Phase::Running,
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Request {
    pub(crate) action: Action,
    pub(crate) job: Option<u64>,
    pane: u64,
    presentation: u64,
}

struct Slot {
    hwnd: HWND,
    parent: Identity,
    instance: u64,
    presentation: u64,
    displayed: Option<Presented>,
    page: Option<Page>,
    pending: Option<Request>,
    destroyed: bool,
}

impl Slot {
    fn permits(&self, action: Action) -> bool {
        let Some(page) = self.page else {
            return false;
        };
        match action {
            Action::Output
            | Action::TrialOutput
            | Action::Settings
            | Action::RunPage
            | Action::Home => true,
            _ => {
                page.shows_output()
                    && self
                        .displayed
                        .is_some_and(|display| display.permits(action))
            }
        }
    }
}

thread_local! {
    static NEXT_PANE: Cell<u64> = const { Cell::new(0) };
    static SLOTS: RefCell<Vec<Slot>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn wnd(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COMMAND if (w >> 16) as u16 == 0 => {
            let action = match w as u16 {
                COPY_OUTPUT => Action::Copy,
                SAVE_OUTPUT => Action::Save,
                CANCEL_PROCESS => Action::Cancel,
                TAB_OUTPUT => Action::Output,
                TAB_TRIAL => Action::TrialOutput,
                TAB_SETTINGS => Action::Settings,
                TAB_RUN => Action::RunPage,
                HOME => Action::Home,
                _ => return 0,
            };
            let control = l as HWND;
            if control.is_null()
                || GetDlgItem(hwnd, i32::from(w as u16)) != control
                || GetParent(control) != hwnd
                || IsWindowVisible(control) == 0
                || IsWindowEnabled(control) == 0
            {
                return 0;
            }
            SLOTS.with(|slots| {
                let mut slots = slots.borrow_mut();
                let Some(slot) = slots
                    .iter_mut()
                    .find(|slot| slot.hwnd == hwnd && !slot.destroyed)
                else {
                    return;
                };
                if slot.permits(action) && slot.pending.is_none() && slot.parent.accepts_ui() {
                    slot.pending = Some(Request {
                        action,
                        job: slot.displayed.map(|display| display.job),
                        pane: slot.instance,
                        presentation: slot.presentation,
                    });
                    // A native button can notify via a synchronous send while
                    // the outer pump is waiting without an ordinary message.
                    PostMessageW(slot.parent.hwnd, WM_NULL, 0, 0);
                }
            });
            return 0;
        }
        WM_NCDESTROY => {
            SLOTS.with(|slots| {
                if let Some(slot) = slots
                    .borrow_mut()
                    .iter_mut()
                    .find(|slot| slot.hwnd == hwnd && !slot.destroyed)
                {
                    slot.destroyed = true;
                    slot.pending = None;
                }
            });
        }
        _ => {}
    }
    DefWindowProcW(hwnd, message, w, l)
}

pub(crate) struct Pane {
    hwnd: HWND,
    instance: u64,
    run_tab: HWND,
    output_tab: HWND,
    trial_tab: HWND,
    settings_tab: HWND,
    home: HWND,
    label: HWND,
    text: HWND,
    state: HWND,
    copy: HWND,
    save: HWND,
    cancel: HWND,
    projected: Option<(u64, bool)>,
    trial_available: bool,
}

impl Pane {
    pub(crate) fn create(frame: HWND) -> Res<Self> {
        let parent = plugin_frame::identity(frame).ok_or("快捷指令窗口已关闭。")?;
        unsafe {
            let module = GetModuleHandleW(null());
            let class = wide(CLASS);
            let atom = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wnd),
                hInstance: module,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            });
            if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err("无法注册快捷指令输出。".into());
            }
            let hwnd = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                class.as_ptr(),
                wide("指令输出").as_ptr(),
                WS_CHILD | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                frame,
                null_mut(),
                module,
                null(),
            );
            if hwnd.is_null() {
                return Err("无法打开快捷指令输出。".into());
            }
            let child = |class: &str, title: &str, flags, ex, id| {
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
            let run_tab = child("Button", "运行", WS_TABSTOP, 0, TAB_RUN);
            let output_tab = child("Button", "输出", WS_TABSTOP, 0, TAB_OUTPUT);
            let trial_tab = child("Button", "试运行输出", WS_TABSTOP, 0, TAB_TRIAL);
            let settings_tab = child("Button", "设置", WS_TABSTOP, 0, TAB_SETTINGS);
            let home = child("Button", "返回轻坞", WS_TABSTOP, 0, HOME);
            let label = child("Static", "指令输出", SS_ENDELLIPSIS, 0, 0);
            let text = child(
                "Edit",
                "",
                WS_TABSTOP
                    | WS_VSCROLL
                    | WS_HSCROLL
                    | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL | ES_WANTRETURN)
                        as u32,
                WS_EX_CLIENTEDGE,
                0,
            );
            let state = child("Static", "", 0, 0, 0);
            let copy = child("Button", "复制输出", WS_TABSTOP, 0, COPY_OUTPUT);
            let save = child("Button", "保存输出", WS_TABSTOP, 0, SAVE_OUTPUT);
            let cancel = child("Button", "取消运行", WS_TABSTOP, 0, CANCEL_PROCESS);
            let children = [
                run_tab,
                output_tab,
                trial_tab,
                settings_tab,
                home,
                label,
                text,
                state,
                copy,
                save,
                cancel,
            ];
            if children.iter().any(|child| child.is_null()) {
                DestroyWindow(hwnd);
                return Err("无法创建快捷指令输出控件。".into());
            }
            let font = GetStockObject(DEFAULT_GUI_FONT);
            for field in children {
                SendMessageW(field, WM_SETFONT, font as usize, 0);
            }
            // Keep user edits blocked but allow the existing bounded output
            // to be selected/read in the standard Unicode multiline Edit.
            EnableWindow(copy, 0);
            EnableWindow(save, 0);
            EnableWindow(cancel, 0);
            ShowWindow(trial_tab, SW_HIDE);
            let instance = NEXT_PANE.with(|next| {
                let instance = next.get().wrapping_add(1);
                next.set(instance);
                instance
            });
            SLOTS.with(|slots| {
                slots.borrow_mut().push(Slot {
                    hwnd,
                    parent,
                    instance,
                    presentation: 0,
                    displayed: None,
                    page: None,
                    pending: None,
                    destroyed: false,
                })
            });
            Ok(Self {
                hwnd,
                instance,
                run_tab,
                output_tab,
                trial_tab,
                settings_tab,
                home,
                label,
                text,
                state,
                copy,
                save,
                cancel,
                projected: None,
                trial_available: false,
            })
        }
    }

    fn update_slot<T>(&self, update: impl FnOnce(&mut Slot) -> T) -> Option<T> {
        SLOTS.with(|slots| {
            slots
                .borrow_mut()
                .iter_mut()
                .find(|slot| {
                    slot.hwnd == self.hwnd && slot.instance == self.instance && !slot.destroyed
                })
                .map(update)
        })
    }

    pub(crate) fn layout(&self, bounds: RECT, page: Page) {
        unsafe {
            let width = (bounds.right - bounds.left).max(1);
            let height = if page.shows_output() {
                (bounds.bottom - bounds.top).max(1)
            } else {
                header_height(self.hwnd)
            };
            let dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
            let px = |dp| dp * dpi / 96;
            let margin = px(12);
            let footer = (height - px(40)).max(px(57));
            let button_width = ((width - px(40)) / 3).clamp(1, px(112));
            let body_width = (width - margin * 2).max(1);
            MoveWindow(self.hwnd, bounds.left, bounds.top, width, height, 1);
            let columns = if self.trial_available { 5 } else { 4 };
            let top_button = ((width - px(16 + 8 * columns)) / columns).clamp(1, px(98));
            for (i, field) in [
                self.run_tab,
                self.output_tab,
                self.trial_tab,
                self.settings_tab,
                self.home,
            ]
            .into_iter()
            .filter(|field| *field != self.trial_tab || self.trial_available)
            .enumerate()
            {
                MoveWindow(
                    field,
                    margin + i as i32 * (top_button + px(8)),
                    px(7),
                    top_button,
                    px(27),
                    1,
                );
            }
            MoveWindow(self.label, margin, px(39), body_width, px(18), 1);
            MoveWindow(
                self.text,
                margin,
                px(59),
                body_width,
                (footer - px(89)).max(1),
                1,
            );
            MoveWindow(self.state, margin, footer - px(26), body_width, px(22), 1);
            for (i, field) in [self.copy, self.save, self.cancel].into_iter().enumerate() {
                MoveWindow(
                    field,
                    margin + i as i32 * (button_width + px(8)),
                    footer,
                    button_width,
                    px(27),
                    1,
                );
            }
        }
    }

    pub(crate) fn show(&self, page: Page) {
        if !self
            .update_slot(|slot| {
                if slot.page == Some(page) {
                    return false;
                }
                slot.page = Some(page);
                slot.presentation = slot.presentation.wrapping_add(1);
                slot.pending = None;
                true
            })
            .unwrap_or(false)
        {
            return;
        }
        unsafe {
            SetWindowTextW(
                self.run_tab,
                wide(if page == Page::Run {
                    "运行（当前）"
                } else {
                    "运行"
                })
                .as_ptr(),
            );
            SetWindowTextW(
                self.output_tab,
                wide(if page == Page::Output {
                    "输出（当前）"
                } else {
                    "输出"
                })
                .as_ptr(),
            );
            SetWindowTextW(
                self.trial_tab,
                wide(if page == Page::TrialOutput {
                    "试运行（当前）"
                } else {
                    "试运行输出"
                })
                .as_ptr(),
            );
            let settings = match page {
                Page::Settings => "设置（当前）",
                Page::TrialOutput => "返回编辑",
                _ => "设置",
            };
            SetWindowTextW(self.settings_tab, wide(settings).as_ptr());
            for field in [
                self.label,
                self.text,
                self.state,
                self.copy,
                self.save,
                self.cancel,
            ] {
                ShowWindow(
                    field,
                    if page.shows_output() {
                        SW_SHOWNA
                    } else {
                        SW_HIDE
                    },
                );
            }
            ShowWindow(self.hwnd, SW_SHOWNA);
        }
    }

    pub(crate) fn set_trial_available(&mut self, available: bool) {
        if self.trial_available == available {
            return;
        }
        self.trial_available = available;
        unsafe {
            ShowWindow(self.trial_tab, if available { SW_SHOWNA } else { SW_HIDE });
        }
    }

    pub(crate) fn hide(&self) {
        self.update_slot(|slot| {
            slot.presentation = slot.presentation.wrapping_add(1);
            slot.page = None;
            slot.pending = None;
        });
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub(crate) fn present(
        &mut self,
        job: Option<u64>,
        phase: Phase,
        title: &str,
        text: &str,
        status: &str,
    ) {
        let displayed = job.map(|job| Presented {
            job,
            phase,
            nonblank: !text.trim().is_empty(),
        });
        if self
            .update_slot(|slot| {
                if slot.displayed != displayed {
                    slot.presentation = slot.presentation.wrapping_add(1);
                    slot.displayed = displayed;
                    slot.pending = None;
                }
            })
            .is_none()
        {
            return;
        }
        // Local script output is an initial notice + one exact terminal
        // receipt, never stream fragments. Keep native selection on relayout.
        let projection = job.map(|job| (job, phase == Phase::Terminal));
        unsafe {
            if self.projected != projection {
                let display = windows_text(text);
                SetWindowTextW(self.text, wide(&display).as_ptr());
                SetWindowTextW(self.label, wide(title).as_ptr());
                self.projected = projection;
            }
            SetWindowTextW(self.state, wide(status).as_ptr());
            for (control, action) in [
                (self.copy, Action::Copy),
                (self.save, Action::Save),
                (self.cancel, Action::Cancel),
            ] {
                EnableWindow(
                    control,
                    displayed.is_some_and(|value| value.permits(action)) as i32,
                );
            }
        }
    }

    pub(crate) fn focus(&self) {
        if self
            .update_slot(|slot| slot.parent.accepts_ui())
            .unwrap_or(false)
            && unsafe { IsWindowVisible(self.text) } != 0
        {
            unsafe {
                SetFocus(self.text);
            }
        }
    }

    pub(crate) fn feedback(&self, request: Request, status: &str) {
        if self.accepts(request) {
            unsafe {
                SetWindowTextW(self.state, wide(status).as_ptr());
            }
        }
    }

    pub(crate) fn accepts(&self, request: Request) -> bool {
        self.update_slot(|slot| {
            slot.instance == request.pane
                && slot.presentation == request.presentation
                && slot.parent.accepts_ui()
                && slot.pending.is_none()
                && slot.permits(request.action)
                && slot.displayed.map(|display| display.job) == request.job
        })
        .unwrap_or(false)
            && unsafe { IsWindowVisible(self.hwnd) } != 0
    }

    pub(crate) fn take_request(&self) -> Option<Request> {
        self.update_slot(|slot| slot.pending.take())
            .flatten()
            .filter(|&request| self.accepts(request))
    }

    pub(crate) fn is_action_button(&self, button: HWND) -> bool {
        [
            self.run_tab,
            self.output_tab,
            self.trial_tab,
            self.settings_tab,
            self.home,
            self.copy,
            self.save,
            self.cancel,
        ]
        .contains(&button)
            && unsafe {
                GetParent(button) == self.hwnd
                    && IsWindowVisible(button) != 0
                    && IsWindowEnabled(button) != 0
            }
    }

    pub(crate) fn has_pending_navigation(&self) -> bool {
        self.update_slot(|slot| {
            slot.pending.is_some_and(|request| {
                matches!(
                    request.action,
                    Action::RunPage
                        | Action::Output
                        | Action::TrialOutput
                        | Action::Settings
                        | Action::Home
                )
            })
        })
        .unwrap_or(true)
    }

    pub(crate) fn fixture_pending_action(&self) -> Option<(Action, Option<u64>)> {
        self.update_slot(|slot| {
            slot.pending
                .filter(|request| {
                    request.pane == slot.instance && request.presentation == slot.presentation
                })
                .map(|request| (request.action, request.job))
        })
        .flatten()
    }

    pub(crate) fn fixture_fields(&self) -> (HWND, HWND) {
        (self.text, self.state)
    }

    pub(crate) fn fixture_button(&self, action: Action) -> HWND {
        match action {
            Action::Copy => self.copy,
            Action::Save => self.save,
            Action::Cancel => self.cancel,
            Action::Output => self.output_tab,
            Action::TrialOutput => self.trial_tab,
            Action::RunPage => self.run_tab,
            Action::Settings => self.settings_tab,
            Action::Home => self.home,
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let live = SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            slots
                .iter()
                .position(|slot| slot.hwnd == self.hwnd && slot.instance == self.instance)
                .is_some_and(|index| !slots.remove(index).destroyed)
        });
        if live {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_nul_does_not_hide_rest_of_quick_output() {
        let receipt = "退出码：7\n\n输出\0尾部🦊\r\n后续\n[stderr]\n错误\0后缀\n";
        let projected = windows_text(receipt);
        assert_eq!(
            projected,
            "退出码：7\r\n\r\n输出␀尾部🦊\r\n后续\r\n[stderr]\r\n错误␀后缀\r\n"
        );
        let native = wide(&projected);
        assert_eq!(
            native.iter().position(|&unit| unit == 0),
            Some(native.len() - 1)
        );
        assert_eq!(receipt.bytes().filter(|&b| b == 0).count(), 2);
        assert_eq!(windows_text("甲\r乙\r\r\n丙"), "甲\r乙\r\r\n丙");
    }
}
