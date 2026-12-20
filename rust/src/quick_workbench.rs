//! Dedicated native text input for the Quick Commands workbench.
use crate::{core::{Res, Shortcut}, native::wide, plugin_frame::{self, Identity}};
use std::{cell::{Cell, RefCell}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{GetStockObject, GetSysColorBrush, COLOR_WINDOW, DEFAULT_GUI_FONT},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{EM_LIMITTEXT, EM_SETSEL},
        Input::KeyboardAndMouse::{EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetFocus,
            VK_CONTROL, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const CLASS: &str = "QingDockQuickWorkbench";
const SEARCH: i32 = 201;
const RESULTS: i32 = 202;
const RUN: i32 = 203;
const DETAILS: i32 = 204;
const DETAIL_TEXT: i32 = 205;
const BACK: i32 = 206;
const EDIT: i32 = 207;
const CATEGORY: i32 = 208;
const EN_CHANGED: u16 = 0x0300;
const SELECTION_CHANGED: u16 = 1;
const CONTROL_SUBCLASS: usize = 1;
pub(crate) const QUERY_LIMIT: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action { Run, Details, Edit, Back }

#[derive(Clone, Copy)]
pub(crate) struct Request {
    pub(crate) action: Action,
    editor: u64,
    revision: u64,
    from: HWND,
    pub(crate) row: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PressSource { Enter, Pointer, Space }

struct Press {
    source: PressSource,
    request: Request,
    raw: Vec<u16>,
}

struct Slot {
    hwnd: HWND,
    frame: Identity,
    id: u64,
    revision: u64,
    dirty: bool,
    shown: bool,
    details: Option<usize>,
    category_popup: Option<(Option<usize>, bool)>,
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
    SLOTS.with(|slots| slots.borrow_mut().iter_mut().find(|slot| slot.hwnd == pane && !slot.destroyed).map(inspect))
}

unsafe fn read_query(search: HWND) -> Option<Vec<u16>> {
    if search.is_null() { return None; }
    let len = usize::try_from(GetWindowTextLengthW(search)).ok()?;
    if len > QUERY_LIMIT { return None; }
    let mut text = vec![0; len + 1];
    if GetWindowTextW(search, text.as_mut_ptr(), text.len() as i32) != len as i32 { return None; }
    text.truncate(len);
    Some(text)
}

unsafe fn selected_row(pane: HWND) -> Option<usize> {
    let list = GetDlgItem(pane, RESULTS);
    if list.is_null() { return None; }
    usize::try_from(SendMessageW(list, LB_GETCURSEL, 0, 0)).ok()
}

unsafe fn combo_index(combo: HWND) -> Option<usize> {
    usize::try_from(SendMessageW(combo, CB_GETCURSEL, 0, 0)).ok()
}

fn invalidate_rows(slot: &mut Slot, dirty: bool) {
    slot.revision = slot.revision.wrapping_add(1);
    slot.pending = None;
    slot.held = None;
    slot.button_release = None;
    slot.dirty |= dirty;
}

unsafe fn category_notification(pane: HWND, combo: HWND, code: u32) {
    let index = combo_index(combo);
    let Some((restore, notify)) = slot_for(pane, |slot| {
        if !slot.shown || slot.details.is_some() { return (None, false); }
        match code {
            CBN_DROPDOWN => {
                slot.category_popup = Some((index, false));
                invalidate_rows(slot, false);
                (None, true)
            }
            CBN_SELENDOK | CBN_SELENDCANCEL => {
                if let Some((_, accepted)) = &mut slot.category_popup { *accepted = code == CBN_SELENDOK; }
                (None, false)
            }
            CBN_CLOSEUP => match slot.category_popup.take() {
                Some((prior, true)) => { invalidate_rows(slot, prior != index); (None, true) }
                Some((prior, false)) => (Some(prior), true),
                None => (None, false),
            },
            // Arrow keys with the popup closed immediately change the category.
            CBN_SELCHANGE if slot.category_popup.is_none() => {
                invalidate_rows(slot, true);
                (None, true)
            }
            _ => (None, false),
        }
    }) else { return; };
    if let Some(prior) = restore { SendMessageW(combo, CB_SETCURSEL, prior.unwrap_or(usize::MAX), 0); }
    if notify {
        if let Some(frame) = slot_for(pane, |slot| slot.frame.hwnd) { PostMessageW(frame, WM_NULL, 0, 0); }
    }
}

unsafe fn plain_space() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().all(|key| GetKeyState(i32::from(key)) >= 0)
}

unsafe fn action_source(pane: HWND, from: HWND, action: Action) -> bool {
    match action {
        Action::Run => [RESULTS, RUN].into_iter().any(|id| GetDlgItem(pane, id) == from),
        Action::Details => GetDlgItem(pane, DETAILS) == from,
        Action::Back => GetDlgItem(pane, BACK) == from,
        Action::Edit => GetDlgItem(pane, EDIT) == from,
    }
}

fn in_scope(slot: &Slot, action: Action, row: usize) -> bool {
    match action {
        Action::Run | Action::Details => slot.details.is_none(),
        Action::Edit | Action::Back => slot.details == Some(row),
    }
}

unsafe fn press(pane: HWND, from: HWND, source: PressSource, action: Action) {
    let head = GetDlgItem(pane, SEARCH);
    let candidate = if action_source(pane, from, action) && GetParent(from) == pane
        && IsWindowVisible(from) != 0 && IsWindowEnabled(from) != 0
        && !crate::app::probe_ime(head).is_active() && (source == PressSource::Pointer || GetFocus() == from)
    {
        selected_row(pane).zip(read_query(head))
    } else { None };
    slot_for(pane, |slot| {
        slot.held = candidate.filter(|(row, _)| slot.shown && !slot.dirty && slot.category_popup.is_none() && slot.pending.is_none()
            && slot.frame.accepts_ui() && in_scope(slot, action, *row))
            .map(|(row, raw)| Press {
                source, request: Request { action, editor: slot.id, revision: slot.revision, from, row }, raw,
            });
    });
}

unsafe fn release(pane: HWND, from: HWND, source: PressSource) -> Option<Request> {
    let press = slot_for(pane, |slot| {
        if slot.held.as_ref().is_some_and(|press| press.source == source && press.request.from == from) {
            slot.held.take()
        } else { None }
    }).flatten()?;
    let head = GetDlgItem(pane, SEARCH);
    let request = press.request;
    let current = GetFocus() == from && IsWindowVisible(from) != 0 && IsWindowEnabled(from) != 0
        && !crate::app::probe_ime(head).is_active()
        && selected_row(pane) == Some(request.row) && read_query(head).as_ref() == Some(&press.raw);
    (current && slot_for(pane, |slot| slot.shown && !slot.dirty && slot.category_popup.is_none() && slot.pending.is_none()
        && in_scope(slot, request.action, request.row) && slot.id == request.editor && slot.revision == request.revision && slot.frame.accepts_ui()).unwrap_or(false))
        .then_some(request)
}

fn queue_action(pane: HWND, request: Request) {
    slot_for(pane, |slot| {
        if slot.shown && !slot.dirty && slot.category_popup.is_none() && slot.pending.is_none()
            && in_scope(slot, request.action, request.row) && slot.id == request.editor && slot.revision == request.revision && slot.frame.accepts_ui()
            && unsafe { GetFocus() } == request.from
        {
            slot.pending = Some(request);
            unsafe { PostMessageW(slot.frame.hwnd, WM_NULL, 0, 0); }
        }
    });
}

unsafe extern "system" fn control_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, id: usize, data: usize) -> LRESULT {
    let pane = data as HWND;
    let action = match GetDlgCtrlID(hwnd) {
        RUN => Some(Action::Run),
        DETAILS => Some(Action::Details),
        BACK => Some(Action::Back),
        EDIT => Some(Action::Edit),
        _ => None,
    };
    if matches!(message, WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION
        | WM_KILLFOCUS | WM_CANCELMODE | WM_CAPTURECHANGED | WM_NCDESTROY)
        || (message == WM_SYSKEYUP && [VK_RETURN as usize, VK_SPACE as usize].contains(&w))
    {
        let all = matches!(message, WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION);
        slot_for(pane, |slot| {
            if all || slot.held.as_ref().is_some_and(|press| press.request.from == hwnd) { slot.held = None; }
            if all || matches!(message, WM_KILLFOCUS | WM_CANCELMODE | WM_NCDESTROY) {
                if all || slot.pending.is_some_and(|request| request.from == hwnd) { slot.pending = None; }
                if all || slot.button_release.is_some_and(|request| request.from == hwnd) { slot.button_release = None; }
            }
        });
    }
    if let Some(value) = crate::app::track_ime_subclass(hwnd, message, w, l) { return value; }
    if message == WM_NCDESTROY { RemoveWindowSubclass(hwnd, Some(control_proc), id); }
    if let Some(action) = action {
        let source = match message {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => { press(pane, hwnd, PressSource::Pointer, action); None }
            WM_KEYDOWN if w == VK_SPACE as usize && l & (1 << 30) == 0 => {
                if plain_space() { press(pane, hwnd, PressSource::Space, action); }
                else { slot_for(pane, |slot| slot.held = None); }
                None
            }
            WM_LBUTTONUP => Some(PressSource::Pointer),
            WM_KEYUP if w == VK_SPACE as usize => Some(PressSource::Space),
            _ => None,
        };
        if let Some(source) = source {
            let mut request = release(pane, hwnd, source);
            if source == PressSource::Space && !plain_space() { request = None; }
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
            if from.is_null() || GetParent(from) != hwnd || GetDlgItem(hwnd, id) != from { return 0; }
            if id == CATEGORY {
                category_notification(hwnd, from, u32::from(code));
            } else if matches!((id, code), (SEARCH, EN_CHANGED) | (RESULTS, SELECTION_CHANGED)) {
                // Invalidate before the outer pump can consume a previously
                // displayed row or a confirmation returns from its own pump.
                SLOTS.with(|slots| {
                    if let Some(slot) = slots.borrow_mut().iter_mut().find(|s| s.hwnd == hwnd && !s.destroyed && s.shown) {
                        invalidate_rows(slot, id == SEARCH);
                        PostMessageW(slot.frame.hwnd, WM_NULL, 0, 0);
                    }
                });
            } else if code == 0 && [RUN, DETAILS, BACK, EDIT].contains(&id) && GetFocus() == from
                && IsWindowVisible(from) != 0 && IsWindowEnabled(from) != 0
            {
                if let Some(request) = slot_for(hwnd, |slot|
                    slot.button_release.take().filter(|request|
                        request.from == from && action_source(hwnd, from, request.action))).flatten()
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
    category_label: HWND,
    category: HWND,
    results: HWND,
    run: HWND,
    details: HWND,
    detail_text: HWND,
    back: HWND,
    edit: HWND,
    label: HWND,
    status: HWND,
}

impl Workbench {
    pub(crate) fn create(owner: HWND) -> Res<Self> {
        let frame = plugin_frame::identity(owner).ok_or("快捷指令窗口已关闭。")?;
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
            }) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err("无法创建快捷指令运行页。".into());
            }
            let hwnd = CreateWindowExW(
                WS_EX_CONTROLPARENT, class.as_ptr(), wide("运行快捷指令").as_ptr(),
                WS_CHILD | WS_CLIPCHILDREN, 0, 0, 1, 1, owner, null_mut(), module, null(),
            );
            if hwnd.is_null() { return Err("无法创建快捷指令运行页。".into()); }
            let child = |class: &str, title: &str, flags: u32, ex: u32, id: i32| CreateWindowExW(
                ex, wide(class).as_ptr(), wide(title).as_ptr(), WS_CHILD | WS_VISIBLE | flags,
                0, 0, 1, 1, hwnd, id as usize as _, module, null(),
            );
            let label = child("Static", "名称或关键字", 0, 0, 0);
            let search = child("Edit", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, SEARCH);
            let category_label = child("Static", "分类", 0, 0, 0);
            let category = child("ComboBox", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 0, CATEGORY);
            let results = child("ListBox", "", WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
                WS_EX_CLIENTEDGE, RESULTS);
            let run = child("Button", "运行所选指令", WS_TABSTOP, 0, RUN);
            let details = child("Button", "查看详情", WS_TABSTOP, 0, DETAILS);
            let status = child("Static", "", 0, 0, 0);
            let detail_text = child("Edit", "", WS_TABSTOP | WS_VSCROLL
                | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32, WS_EX_CLIENTEDGE, DETAIL_TEXT);
            let back = child("Button", "返回列表", WS_TABSTOP, 0, BACK);
            let edit = child("Button", "编辑此指令…", WS_TABSTOP, 0, EDIT);
            let fields = [label, search, category_label, category, results, run, details, status, detail_text, back, edit];
            if fields.iter().any(|field| field.is_null())
                || [search, results, run, details, detail_text, back, edit].into_iter().any(|field|
                    SetWindowSubclass(field, Some(control_proc), CONTROL_SUBCLASS, hwnd as usize) == 0)
            {
                DestroyWindow(hwnd);
                return Err("无法创建快捷指令运行控件。".into());
            }
            let font = GetStockObject(DEFAULT_GUI_FONT);
            for field in fields { SendMessageW(field, WM_SETFONT, font as usize, 0); }
            SendMessageW(search, EM_LIMITTEXT, QUERY_LIMIT, 0);
            EnableWindow(run, 0);
            EnableWindow(details, 0);
            ShowWindow(detail_text, SW_HIDE);
            ShowWindow(back, SW_HIDE);
            ShowWindow(edit, SW_HIDE);
            let generation = NEXT.with(|next| {
                let value = next.get().wrapping_add(1);
                next.set(value);
                value
            });
            SLOTS.with(|slots| slots.borrow_mut().push(Slot {
                hwnd, frame, id: generation, revision: 0, dirty: true, shown: false, details: None,
                category_popup: None, pending: None,
                held: None, button_release: None, destroyed: false,
            }));
            Ok(Self { hwnd, generation, search, category_label, category, results, run, details, detail_text, back, edit, label, status })
        }
    }

    fn slot<T>(&self, read: impl FnOnce(&mut Slot) -> T) -> Option<T> {
        SLOTS.with(|slots| slots.borrow_mut().iter_mut().find(|s|
            s.hwnd == self.hwnd && s.id == self.generation && !s.destroyed).map(read))
    }

    pub(crate) fn show(&self, bounds: RECT, dpi: u32) {
        let _ = self.slot(|s| s.shown = true);
        unsafe {
            let w = (bounds.right - bounds.left).max(1);
            let h = (bounds.bottom - bounds.top).max(1);
            let px = |n| n * dpi.max(96) as i32 / 96;
            let margin = px(16);
            let line = (h - px(44)).max(px(132));
            let width = (w - 2 * margin).max(1);
            MoveWindow(self.hwnd, bounds.left, bounds.top, w, h, 1);
            MoveWindow(self.label, margin, px(8), width, px(20), 1);
            MoveWindow(self.search, margin, px(32), width, px(28), 1);
            let category_label_width = px(48).min(width / 2);
            MoveWindow(self.category_label, margin, px(74), category_label_width, px(20), 1);
            MoveWindow(self.category, margin + category_label_width, px(68),
                (width - category_label_width).max(1), px(220), 1);
            MoveWindow(self.results, margin, px(104), width, (line - px(112)).max(1), 1);
            MoveWindow(self.run, margin, line, px(120).min(width), px(28), 1);
            MoveWindow(self.details, margin + px(128), line, px(96), px(28), 1);
            MoveWindow(self.status, margin + px(232), line, (width - px(232)).max(1), px(32), 1);
            MoveWindow(self.detail_text, margin, px(8), width, (line - px(16)).max(1), 1);
            let back_width = px(100).min((width / 2).max(1));
            MoveWindow(self.back, margin, line, back_width, px(28), 1);
            MoveWindow(self.edit, margin + back_width + px(8), line,
                px(116).min((width - back_width - px(8)).max(1)), px(28), 1);
            ShowWindow(self.hwnd, SW_SHOWNA);
        }
    }

    pub(crate) fn hide(&self) {
        let popup = self.slot(|slot| {
            slot.shown = false;
            invalidate_rows(slot, false);
            slot.category_popup.take()
        }).flatten();
        unsafe {
            if let Some((prior, _)) = popup {
                SendMessageW(self.category, CB_SHOWDROPDOWN, 0, 0);
                SendMessageW(self.category, CB_SETCURSEL, prior.unwrap_or(usize::MAX), 0);
            }
            ShowWindow(self.hwnd, SW_HIDE);
        }
        self.leave_details(true);
    }

    pub(crate) fn needs_rows(&self) -> bool {
        self.slot(|s| s.dirty).unwrap_or(true)
    }

    pub(crate) fn query(&self) -> Option<Vec<u16>> {
        unsafe { read_query(self.search) }
    }

    pub(crate) fn category_popup_open(&self) -> bool {
        self.slot(|slot| slot.category_popup.is_some()).unwrap_or(false)
    }

    pub(crate) fn category_index(&self) -> Option<usize> {
        (!self.category_popup_open()).then(|| unsafe { combo_index(self.category) }).flatten()
    }

    pub(crate) fn publish_categories(&self, labels: &[String], selected: usize) -> bool {
        if self.category_popup_open() { return false; }
        self.slot(|slot| invalidate_rows(slot, true));
        unsafe {
            SendMessageW(self.category, CB_RESETCONTENT, 0, 0);
            let ok = labels.iter().enumerate().all(|(idx, label)|
                SendMessageW(self.category, CB_ADDSTRING, 0, wide(label).as_ptr() as isize) == idx as isize);
            if !ok {
                SendMessageW(self.category, CB_RESETCONTENT, 0, 0);
                return false;
            }
            SendMessageW(self.category, CB_SETCURSEL, selected, 0) == selected as isize
        }
    }

    pub(crate) fn publish(&self, labels: &[String], selection: Option<usize>) -> bool {
        let Some(()) = self.slot(|s| {
            s.revision = s.revision.wrapping_add(1);
            s.pending = None;
            s.held = None;
            s.button_release = None;
            s.dirty = false;
        }) else { return false; };
        self.leave_details(false);
        let ok = unsafe {
            SendMessageW(self.results, LB_RESETCONTENT, 0, 0);
            let ok = labels.iter().enumerate().all(|(row, label)|
                SendMessageW(self.results, LB_ADDSTRING, 0, wide(label).as_ptr() as isize) == row as isize);
            if !ok { SendMessageW(self.results, LB_RESETCONTENT, 0, 0); }
            SendMessageW(self.results, LB_SETCURSEL, selection.filter(|_| ok).unwrap_or(usize::MAX), 0);
            ok
        };
        self.sync_run();
        ok
    }

    pub(crate) fn sync_run(&self) {
        let enabled = self.slot(|s| s.shown && !s.dirty && s.details.is_none() && s.category_popup.is_none()).unwrap_or(false)
            && self.selected().is_some();
        unsafe {
            EnableWindow(self.run, i32::from(enabled));
            EnableWindow(self.details, i32::from(enabled));
        }
    }

    fn show_details_controls(&self, details: bool) {
        unsafe {
            for control in [self.label, self.search, self.category_label, self.category, self.results, self.run, self.details, self.status] {
                ShowWindow(control, if details { SW_HIDE } else { SW_SHOWNA });
            }
            for control in [self.detail_text, self.back, self.edit] {
                ShowWindow(control, if details { SW_SHOWNA } else { SW_HIDE });
            }
        }
        self.sync_run();
    }

    pub(crate) fn open_details(&self, request: Request, text: &str) -> bool {
        if request.action != Action::Details || !self.accepts(request) { return false; }
        if self.slot(|slot| {
            slot.revision = slot.revision.wrapping_add(1);
            slot.details = Some(request.row);
            slot.pending = None;
            slot.held = None;
            slot.button_release = None;
        }).is_none() { return false; }
        unsafe {
            SetWindowTextW(self.detail_text, wide(text).as_ptr());
            SendMessageW(self.detail_text, EM_SETSEL, 0, 0);
        }
        self.show_details_controls(true);
        if self.slot(|s| s.frame.accepts_ui()).unwrap_or(false) {
            unsafe { SetFocus(self.back); }
        }
        true
    }

    pub(crate) fn leave_details(&self, keep_selection: bool) {
        if !self.slot(|slot| {
            if slot.details.take().is_none() { return false; }
            slot.revision = slot.revision.wrapping_add(1);
            slot.pending = None;
            slot.held = None;
            slot.button_release = None;
            true
        }).unwrap_or(false) { return; }
        unsafe { SetWindowTextW(self.detail_text, wide("").as_ptr()); }
        if !keep_selection { self.clear_selection(); }
        self.show_details_controls(false);
        if self.slot(|s| s.shown && s.frame.accepts_ui()).unwrap_or(false) {
            unsafe { SetFocus(if keep_selection { self.results } else { self.search }); }
        }
    }

    pub(crate) fn clear_selection(&self) {
        self.slot(|slot| {
            slot.revision = slot.revision.wrapping_add(1);
            slot.pending = None;
            slot.held = None;
            slot.button_release = None;
        });
        unsafe { SendMessageW(self.results, LB_SETCURSEL, usize::MAX, 0); }
        self.sync_run();
    }

    // Return bookmarks select for display only, never for an old action receipt.
    pub(crate) fn restore_selection(&self, selection: Option<usize>) -> bool {
        self.clear_selection();
        let Some(row) = selection else { return false; };
        if unsafe { SendMessageW(self.results, LB_SETCURSEL, row, 0) } != row as isize {
            return false;
        }
        self.sync_run();
        if self.slot(|s| s.shown && s.frame.accepts_ui()).unwrap_or(false) {
            unsafe { SetFocus(self.results); }
        }
        true
    }

    pub(crate) fn query_range(&self) -> (u32, u32) { crate::app::edit_selection(self.search) }

    pub(crate) fn restore_query_range(&self, range: (u32, u32)) {
        unsafe { SendMessageW(self.search, EM_SETSEL, range.0 as usize, range.1 as isize); }
    }

    pub(crate) fn selected(&self) -> Option<usize> {
        usize::try_from(unsafe { SendMessageW(self.results, LB_GETCURSEL, 0, 0) }).ok()
    }

    pub(crate) fn owns(&self, child: HWND) -> bool {
        !child.is_null() && (child == self.hwnd || unsafe { IsChild(self.hwnd, child) } != 0)
    }

    pub(crate) fn focus_query(&self) {
        if self.slot(|s| s.shown && s.frame.accepts_ui()).unwrap_or(false)
            && unsafe { IsWindowVisible(self.search) != 0 }
        {
            unsafe { SetFocus(self.search); }
        }
    }

    pub(crate) fn cancel_enter(&self) {
        self.slot(|slot| {
            if slot.held.as_ref().is_some_and(|press| press.source == PressSource::Enter) { slot.held = None; }
        });
    }

    pub(crate) fn handle_enter(&self, child: HWND, key_up: bool, repeated: bool) -> bool {
        if unsafe { GetFocus() != child || IsWindowVisible(child) == 0 }
            || ![self.search, self.results, self.run, self.details, self.detail_text, self.back, self.edit].contains(&child)
            || !self.slot(|s| s.shown && s.frame.accepts_ui()).unwrap_or(false)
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
                    unsafe { SetFocus(self.results); }
                }
            } else if child != self.detail_text {
                let action = if child == self.details { Action::Details }
                    else if child == self.back { Action::Back }
                    else if child == self.edit { Action::Edit } else { Action::Run };
                unsafe { press(self.hwnd, child, PressSource::Enter, action); }
            }
        }
        true
    }

    pub(crate) fn take_request(&self) -> Option<Request> {
        self.slot(|s| s.pending.take()).flatten()
    }

    fn owns_request(&self, request: Request) -> bool {
        self.slot(|s| s.shown && !s.dirty && s.category_popup.is_none() && s.pending.is_none() && s.frame.accepts_ui()
            && in_scope(s, request.action, request.row)
            && s.id == request.editor && s.revision == request.revision).unwrap_or(false)
            && unsafe { action_source(self.hwnd, request.from, request.action) }
            && self.selected() == Some(request.row)
            && unsafe { IsWindowVisible(request.from) != 0 && IsWindowEnabled(request.from) != 0 }
    }

    pub(crate) fn accepts(&self, request: Request) -> bool {
        self.owns_request(request) && unsafe { GetFocus() == request.from }
    }

    pub(crate) fn restore_dialog_focus(&self, request: Request, frame: HWND) {
        // A native modal can restore its root instead of the child that opened
        // it. Never take focus from another control or a different process.
        if request.action == Action::Run && self.owns_request(request)
            && unsafe { [frame, self.hwnd].contains(&GetFocus()) } {
            unsafe { SetFocus(request.from); }
        }
    }

    pub(crate) fn status(&self, message: &str) {
        unsafe { SetWindowTextW(self.status, wide(message).as_ptr()); }
    }

    pub(crate) fn fixture_controls(&self) -> (HWND, HWND, HWND) { (self.search, self.results, self.run) }
    pub(crate) fn fixture_category(&self) -> HWND { self.category }
    pub(crate) fn fixture_edit(&self) -> HWND { self.edit }
    pub(crate) fn fixture_details(&self) -> (HWND, HWND, HWND) { (self.details, self.detail_text, self.back) }
}

pub(crate) unsafe fn fixture_choose_category(combo: HWND, index: usize) -> bool {
    if GetDlgCtrlID(combo) != CATEGORY || SendMessageW(combo, CB_SETCURSEL, index, 0) != index as isize {
        return false;
    }
    SendMessageW(GetParent(combo), WM_COMMAND, CATEGORY as usize | ((CBN_SELCHANGE as usize) << 16), combo as isize);
    true
}

impl Drop for Workbench {
    fn drop(&mut self) {
        let live = SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            slots.iter().position(|s| s.hwnd == self.hwnd && s.id == self.generation)
                .is_some_and(|index| !slots.remove(index).destroyed)
        });
        if live { unsafe { DestroyWindow(self.hwnd); } }
    }
}

// These are the saved fields, not a file check or an execution preview.
// Neither the argument values nor the actual matched text are displayed.
pub(crate) fn details_text(saved: &Shortcut, matched_text_bytes: usize) -> String {
    use crate::app::consent_identity;

    let category = saved.category.as_deref().filter(|category| !category.trim().is_empty()).unwrap_or("未分类");
    let approval = if saved.confirm { "需要" } else { "按此指令设置，不再弹出确认" };
    let text = if !saved.use_input {
        "不传入搜索文字".to_owned()
    } else if matched_text_bytes == 0 {
        "会接收文字，本次匹配未提取到文字".to_owned()
    } else {
        format!("会接收文字，本次匹配提取了 {matched_text_bytes} 个 UTF-8 字节")
    };
    format!(
        "指令详情（只读）\r\n\r\n名称：{}\r\n关键字：{}\r\n分类：{}\r\n配置路径（未检查文件）：{}\r\n固定参数：{} 项（不显示内容）\r\n执行前确认：{approval}\r\n输入：{text}\r\n\r\n查看详情不会运行指令。",
        consent_identity(&saved.name, 96), consent_identity(&saved.keyword, 80),
        consent_identity(category, 80), consent_identity(&saved.path, 768), saved.args.len(),
    )
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_project_saved_fields_and_count_without_static_arguments() {
        let mut saved: Shortcut = serde_json::from_value(serde_json::json!({
            "Name": "同名指令", "Keyword": "different", "Path": "not-present.ps1",
            "Args": ["synthetic-fixed-value", "second-fixed-value"], "UseInput": true,
        })).unwrap();
        let text = details_text(&saved, "字🦊".len());
        assert!(text.contains("关键字：different\r\n分类：未分类\r\n配置路径（未检查文件）：not-present.ps1"));
        assert!(text.contains("固定参数：2 项（不显示内容）\r\n执行前确认：需要"));
        assert!(text.contains("本次匹配提取了 7 个 UTF-8 字节"));
        assert!(!text.contains("fixed-value") && !text.contains("字🦊"));
        saved.use_input = false;
        assert!(details_text(&saved, 7).contains("不传入搜索文字"));
    }
}
