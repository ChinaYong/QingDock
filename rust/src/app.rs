use crate::{
    action_session::{ActionStamp, Consent, InputEpoch, TranslationPermit},
    conversation::{Conversation, Recent},
    core::{self, AppearanceChange, Provider, Res, Settings, SettingsArea, Turn},
    geometry::fit_axis,
    hotkeys::Hotkeys,
    host_clipboard::{self, LauncherClipboard},
    host_input::{HostInput, InputKind, ShellItemKind},
    image_thumbnail::Thumbnail,
    launcher_history::{self, AppHistory, RegisteredId},
    keyboard_menu::{
        self, BoxRect, ImeProbe, ImeUiState, MenuWatchdogBudget, MenuWatchdogStep, MenuWatchdogTimeout, PostMenuContext,
        SuppressedContextKeyup,
    },
    mouse,
    native::{self, wide},
    network,
    pick_click::{Gesture as PickClick, RowKey},
    plugin_import,
    plugins::{self, Pins, Registry, Run, Surface},
    selection_panel::{self, LayoutRect, PanelLayoutInput, PanelSnapshot, PanelView},
    app_icons, context, launcher_theme, result_layout::{ResultLayout, Results, TileDirection}, settings_ui, smoke,
    search::{SearchKey, SearchQuery, ShuangpinScheme},
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::OsStr,
    hash::RandomState,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
        RECT, WPARAM,
    },
    Globalization::{CompareStringOrdinal, CSTR_EQUAL},
    Graphics::Gdi::{
        ClientToScreen, CreateFontW, DeleteObject, GetMonitorInfoW, GetSysColorBrush,
        MonitorFromPoint, MonitorFromRect, MonitorFromWindow, ScreenToClient, COLOR_WINDOW,
        DEFAULT_CHARSET, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    },
    System::{
        LibraryLoader::GetModuleHandleW,
        SystemServices::SS_CENTER,
        Threading::{
            CreateMutexW, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
    UI::{
        Controls::{
            Dialogs::{
                GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
                OPENFILENAMEW,
            },
            DRAWITEMSTRUCT, EM_CANUNDO, EM_EMPTYUNDOBUFFER, EM_GETFIRSTVISIBLELINE, EM_GETSEL, EM_LIMITTEXT, EM_LINESCROLL,
            EM_SCROLLCARET, EM_SETSEL, EM_REPLACESEL, INITCOMMONCONTROLSEX, ICC_WIN95_CLASSES, InitCommonControlsEx,
            TTTOOLINFOW, TTF_IDISHWND, TTF_SUBCLASS, TTF_TRACK, TTF_TRANSPARENT, TTM_ACTIVATE,
            TTM_ADDTOOLW, TTM_GETTEXTW, TTM_POP, TTM_SETMAXTIPWIDTH, TTM_TRACKACTIVATE,
            TTM_TRACKPOSITION, TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP,
            NMHDR, NMITEMACTIVATE, NM_CUSTOMDRAW, NM_DBLCLK, NM_RCLICK, LVN_ENDSCROLL,
            LVN_GETINFOTIPW, LVN_ITEMCHANGED, NMLISTVIEW, NMLVCUSTOMDRAW, NMLVGETINFOTIPW,
            LVIF_STATE, LVIS_SELECTED, LVM_GETNEXTITEM, LVNI_SELECTED,
        },
        HiDpi::{
            GetDpiForWindow, SetProcessDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
        Input::{
            Ime::{ImmGetCandidateListCountW, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR},
            KeyboardAndMouse::{
                GetAsyncKeyState, GetDoubleClickTime, GetFocus, GetKeyState, GetKeyboardState,
                SetFocus, SetKeyboardState, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_APPS, VK_F10,
                VK_F2, VK_INSERT, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
                VK_SHIFT, VK_TAB, VK_UP,
            },
        },
        Shell::{
            DefSubclassProc, DragAcceptFiles, DragFinish, RemoveWindowSubclass, SetWindowSubclass, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
        },
        WindowsAndMessaging::*,
    },
};

const TRAY_MSG: u32 = WM_APP + 10;
const WORK_MSG: u32 = WM_APP + 11;
const TRAY_WAKE_MSG: u32 = WM_APP + 15;
const REOPEN_MSG: u32 = WM_APP + 24;
const URL_COMMIT_MSG: u32 = WM_APP + 25;
const MAIN_WINDOW_CLASS: &str = "QingDockRustMain";
const OUTPUT_TIMER: usize = 27;
const PICK_VISIBILITY_TIMER: usize = 28;
const SIDE_TEST_TIMER: usize = 29;
const SIDE_TEST_MS: u32 = 15_000;
const SIDE_TEST_READY: &str = "15 秒内切到记事本并长按侧键，本次不读选区。";
const SIDE_TEST_RECEIVED: &str = "已收到长按，未读选区或剪贴板。";
const SIDE_TEST_TIMEOUT: &str = "未收到长按。请检查侧键、长按时长和按键冲突。";
const SIDE_TEST_CANCELED: &str = "已取消侧键测试。";
const OUTPUT_FRAME_MS: u32 = 33;
const CLIPBOARD_READING: &str = "正在读取剪贴板…";
const SELECTION_START_FAILED: &str = "读取未启动，请重试。";
const SELECTION_RETRY_LATER: &str = "上次读取未完成，稍后重试。";
const EXPLORER_SELECTION_UNAVAILABLE: &str = "文件选区不明，重选后呼出。";
// Bound in-memory conversation growth without silently discarding a transcript.
const MAX_TRANSCRIPT_BEFORE_SEND: usize = 500_000;
const ANSWER_COPY_PENDING: &str = "回答还在生成，可先阅读或复制选中的文字。";
const REPLY_SAVE_PENDING: &str = "回答还在生成，暂不能保存。";
const SS_NOPREFIX_CODE: u32 = 0x0080;
const SS_CENTERIMAGE_CODE: u32 = 0x0200;
const SEARCH: u16 = 100;
const LIST: u16 = 101;
const RESULTS: u16 = 104;
const EDIT: u16 = 102;
const NAV_HOME: u16 = 110;
const NAV_ANSWER: u16 = 112;
const NAV_LOG: u16 = 113;
const NAV_SETTINGS: u16 = 114;
const NAV_RELOAD: u16 = 115;
const NAV_PLUGINS: u16 = 116;
const NAV_CONFIG_FILE: u16 = 117;
const NAV_MORE: u16 = 118;
const HOME_MORE_TOOLTIP: &str = "打开设置；右键打开轻坞菜单";
const PICK_MORE_TOOLTIP: &str = "打开面板菜单；点击窗外收起";
const NAV_OPEN_CURRENT: u16 = 119;
const NAV_INLINE_OPEN: u16 = 128;
const NAV_IMPORT: u16 = 129;
const NAV_CLEAR_INPUT: u16 = 130;
const NAV_THUMBNAIL: u16 = 131;
const NAV_SIDE_TEST: u16 = 132;
const NAV_TRANSLATION: u16 = 134;
const NAV_HOME_HELP: u16 = 135;
const NAV_PLUGIN_SETTINGS: u16 = 136;
const NAV_PICK_GRID: u16 = 137;
const NAV_CLEAR_SEARCH: u16 = 138;
const NAV_PLUGIN_HOME_VISIBILITY: u16 = 139;
const NAV_PLUGIN_PANEL_VISIBILITY: u16 = 140;
const NAV_PLUGIN_IMPORT: u16 = 141;
const NAV_HOME_LIST: u16 = 142;
const NAV_HOME_GROUPED: u16 = 143;
const HOME_LAYOUT_SAVE_FAILED: &str = "结果布局未更改：";
const HOME_LAYOUT_CHOICES: [(u16, ResultLayout, &str, &str); 2] = [
    (NAV_HOME_LIST, ResultLayout::List, "列表布局", "列表布局（当前）"),
    (NAV_HOME_GROUPED, ResultLayout::Grouped, "聚合布局", "聚合布局（当前）"),
];
const HOME_HELP_TITLE: &str = "快捷主页操作帮助";
const HOME_OBJECT_READY: &str = "已接收对象；按 Esc 或选择「清除对象」可恢复搜索。";
const HOME_SEARCH_CUE: &str = "输入名称、拼音或指令，也可粘贴图片 / 文件";
const HOME_HELP_TEXT: &str = "Tab 切换控件，方向键选择结果。\r\nEnter 打开，Ctrl+V 粘贴，右键更多操作。\r\n点击窗外收起。";
const DO: u16 = 120;
const COPY: u16 = 121;
const SAVE: u16 = 122;
const CANCEL: u16 = 123;
const EXIT: u16 = 124;
const SESSION: u16 = 125;
const PIN: u16 = 126;
const SESSION_NEW: usize = 700;
const SESSION_FIRST: usize = 710;
const TRAY_ID: u32 = 1;
const EN_CHANGE_CODE: u16 = 0x0300;
const LBN_DBLCLK_CODE: u16 = 2;
const IMN_CLOSECANDIDATE: usize = 0x0004;
const IMN_OPENCANDIDATE: usize = 0x0005;

fn box_rect(r: RECT) -> BoxRect {
    BoxRect::new(r.left, r.top, r.right, r.bottom)
}

enum Event {
    Layout,
    HomeHelpMoved,
    ForegroundLost,
    Theme,
    IconsReady,
    ResultsScrolled,
    PreviewChange,
    HomeResultInvoke { row: usize, input: u64, rows: u64 },
    PickVisibilityTick,
    PickLayoutRefresh,
    PickPress(usize, Option<(i32, i32)>),
    SideTestTick,
    Dropped(Option<HostInput>),
    LauncherPaste(u32),
    AppContext(usize, isize),
    HomePointerMenu { window: usize, row: usize, at: POINT, input: u64, rows: u64 },
    Tray(isize),
    Hot(usize, isize),
    TaskbarCreated,
    Reopen,
    MouseCapture(usize, Option<(i32, i32)>),
    MouseReplay(u32, usize),
    Command(u16, u16),
    Hide,
    Work,
    UrlCommit(usize),
    OutputFrame,
    Shutdown,
    Dpi(RECT),
}
thread_local! {static TASKBAR_CREATED:Cell<u32>=const{Cell::new(0)};}
thread_local! {static EVENTS:RefCell<VecDeque<Event>>=const{RefCell::new(VecDeque::new())};}
thread_local! {static INPUT_EPOCH: InputEpoch = InputEpoch::default();}
thread_local! {static HOME_RESULT_ROWS: Cell<u64> = const { Cell::new(0) };}

fn home_result_invoke(row: usize) -> Event {
    Event::HomeResultInvoke {
        row,
        input: INPUT_EPOCH.with(InputEpoch::current),
        rows: HOME_RESULT_ROWS.with(Cell::get),
    }
}
fn queue_home_pointer_menu(window: HWND, mut at: POINT) {
    let Some(row) = crate::result_layout::hit_item(window, at) else { return; };
    if unsafe { ClientToScreen(window, &mut at) } == 0 { return; }
    enqueue(Event::HomePointerMenu {
        window: window as usize, row, at,
        input: INPUT_EPOCH.with(InputEpoch::current),
        rows: HOME_RESULT_ROWS.with(Cell::get),
    });
}
thread_local! {static IME_STATES: RefCell<Vec<(usize, ImeUiState)>> = const { RefCell::new(Vec::new()) };}

fn ime_state_for(hwnd: HWND) -> ImeUiState {
    if hwnd.is_null() {
        return ImeUiState::default();
    }
    let key = hwnd as usize;
    IME_STATES.with(|states| {
        states
            .borrow()
            .iter()
            .find_map(|&(id, state)| (id == key).then_some(state))
            .unwrap_or_default()
    })
}

fn update_ime_state(hwnd: HWND, update: impl FnOnce(&mut ImeUiState)) {
    if hwnd.is_null() {
        return;
    }
    let key = hwnd as usize;
    IME_STATES.with(|states| {
        let mut states = states.borrow_mut();
        if let Some((_, state)) = states.iter_mut().find(|(id, _)| *id == key) {
            update(state);
        } else {
            let mut state = ImeUiState::default();
            update(&mut state);
            if state.is_active() {
                states.push((key, state));
            }
        }
    });
}

fn remove_ime_state(hwnd: HWND) {
    let key = hwnd as usize;
    IME_STATES.with(|states| states.borrow_mut().retain(|(id, _)| *id != key));
}

unsafe fn probe_ime(hwnd: HWND) -> ImeProbe {
    if hwnd.is_null() {
        return ImeProbe::default();
    }
    let tracked = ime_state_for(hwnd);
    let ctx = ImmGetContext(hwnd);
    if ctx.is_null() {
        return ImeProbe { tracked, ..ImeProbe::default() };
    }
    let comp_str_bytes = ImmGetCompositionStringW(ctx, GCS_COMPSTR, null_mut(), 0);
    let mut candidate_list_count = 0u32;
    let candidate_list_bytes = ImmGetCandidateListCountW(ctx, &mut candidate_list_count);
    ImmReleaseContext(hwnd, ctx);
    ImeProbe {
        comp_str_bytes,
        candidate_list_bytes,
        candidate_list_count,
        tracked,
    }
}

unsafe fn track_ime_subclass(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    match message {
        WM_IME_STARTCOMPOSITION => update_ime_state(hwnd, ImeUiState::on_start_composition),
        WM_IME_ENDCOMPOSITION => update_ime_state(hwnd, ImeUiState::on_end_composition),
        WM_IME_NOTIFY if w == IMN_OPENCANDIDATE => {
            update_ime_state(hwnd, |state| state.on_open_candidate(l as u32));
        }
        WM_IME_NOTIFY if w == IMN_CLOSECANDIDATE => {
            update_ime_state(hwnd, |state| state.on_close_candidate(l as u32));
        }
        WM_IME_SETCONTEXT if w == 0 => update_ime_state(hwnd, ImeUiState::reset),
        WM_KILLFOCUS => update_ime_state(hwnd, ImeUiState::reset),
        WM_NCDESTROY => remove_ime_state(hwnd),
        WM_CONTEXTMENU if l == -1 && probe_ime(hwnd).is_active() => return Some(0),
        _ => {}
    }
    None
}

fn has_pending_session_event_since(start: usize) -> bool {
    EVENTS.with(|v| {
        v.borrow().iter().skip(start).any(|e| {
            matches!(
                e,
                Event::ForegroundLost
                    | Event::Hide
                    | Event::Shutdown
                    | Event::Reopen
                    | Event::Hot(..)
                    | Event::MouseCapture(..)
                    | Event::Dropped(_)
                    | Event::LauncherPaste(_)
                    | Event::Command(SEARCH | EDIT, EN_CHANGE_CODE)
                    | Event::Command(
                        NAV_HOME
                            | NAV_ANSWER
                            | NAV_LOG
                            | NAV_TRANSLATION
                            | NAV_PLUGINS
                            | NAV_SETTINGS
                            | NAV_RELOAD
                            | NAV_MORE
                            | NAV_CLEAR_INPUT
                            | NAV_IMPORT
                            | EXIT,
                        0
                    )
            )
        })
    })
}

fn has_pending_pick_change(hotkeys: &Hotkeys) -> bool {
    EVENTS.with(|events| events.borrow().iter().any(|event| match event {
        Event::Hot(id, combo) => hotkeys.action(*id, *combo).is_some(),
        Event::ForegroundLost | Event::Hide | Event::Shutdown | Event::Reopen
        | Event::Tray(_) | Event::MouseCapture(..) | Event::PickPress(..)
        | Event::Command(NAV_HOME | NAV_ANSWER | NAV_LOG | NAV_TRANSLATION | NAV_SETTINGS | NAV_PLUGINS | NAV_RELOAD | EXIT, 0) => true,
        _ => false,
    }))
}

#[derive(Clone, Copy)]
struct UrlModalFocus {
    owner: usize,
    source_thread: u32,
    owner_enabled: bool,
}

thread_local! {
    static URL_MODAL_FOCUS: Cell<Option<UrlModalFocus>> = const { Cell::new(None) };
}

fn expected_url_focus_restore(owner: HWND, thread: u32) -> bool {
    URL_MODAL_FOCUS.with(|state| {
        let expected = state.get().is_some_and(|focus|
            focus.owner == owner as usize && focus.owner_enabled && focus.source_thread == thread);
        if expected {
            state.set(None);
        }
        expected
    })
}

fn enqueue(e: Event) {
    // A modal loop may dispatch these callbacks while App is still suspended in
    // the confirmation. Record invalidation now and apply UI events in the usual pump.
    if matches!(e, Event::ForegroundLost | Event::Hide | Event::Shutdown | Event::Reopen
        | Event::MouseCapture(..) | Event::Dropped(_) | Event::LauncherPaste(_)
        | Event::Command(SEARCH | EDIT, EN_CHANGE_CODE)
        | Event::Command(NAV_HOME | NAV_PLUGINS | NAV_SETTINGS | NAV_RELOAD
            | NAV_MORE | NAV_CLEAR_INPUT | NAV_IMPORT | EXIT, 0))
    {
        INPUT_EPOCH.with(InputEpoch::invalidate);
    }
    EVENTS.with(|v| {
        let mut pending = v.borrow_mut();
        // Native thumb tracking can deliver multiple end-scroll notices before
        // the launcher regains control. Only the latest viewport needs icons.
        if matches!(e, Event::ResultsScrolled)
            && pending.iter().any(|event| matches!(event, Event::ResultsScrolled))
        {
            return;
        }
        pending.push_back(e);
    });
}
thread_local! {
    static INLINE_THUMBNAIL: RefCell<Option<Thumbnail>> = const { RefCell::new(None) };
}
// Context-menu Paste and any programmatic WM_PASTE use the same async path
// as Ctrl+V and Shift+Insert. We do not send WM_PASTE again in the reply.
unsafe extern "system" fn launcher_edit_proc(
    hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, _id: usize, parent: usize,
) -> LRESULT {
    if let Some(handled) = track_ime_subclass(hwnd, message, w, l) {
        return handled;
    }
    if message == WM_PASTE {
        enqueue(Event::LauncherPaste(host_clipboard::launcher_clipboard_sequence()));
        PostMessageW(parent as HWND, WM_NULL, 0, 0);
        return 0;
    }
    DefSubclassProc(hwnd, message, w, l)
}
fn edit_selection(edit: HWND) -> (u32, u32) {
    let (mut first, mut last) = (0u32, 0u32);
    send(edit, EM_GETSEL, (&mut first as *mut u32) as usize, (&mut last as *mut u32) as isize);
    (first, last)
}

unsafe extern "system" fn edit_ime_proc(
    hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, _id: usize, _parent: usize,
) -> LRESULT {
    if message == WM_DROPFILES {
        if w != 0 { DragFinish(w as _); }
        return 0;
    }
    if message == WM_PASTE && IsWindowVisible(hwnd) == 0 { return 0; }
    if let Some(handled) = track_ime_subclass(hwnd, message, w, l) {
        return handled;
    }
    DefSubclassProc(hwnd, message, w, l)
}
unsafe fn paint_thumbnail(item: &DRAWITEMSTRUCT) {
    use windows_sys::Win32::Graphics::Gdi::{BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        FillRect, GetSysColorBrush, StretchDIBits, SRCCOPY};
    if let Some(p) = launcher_theme::palette() {
        launcher_theme::fill(item.hDC, &item.rcItem, p.surface);
    } else {
        FillRect(item.hDC, &item.rcItem, GetSysColorBrush(COLOR_WINDOW));
    }
    INLINE_THUMBNAIL.with(|stored| {
        let borrow = stored.borrow();
        let Some(thumb) = borrow.as_ref() else { return; };
        let available_w = (item.rcItem.right - item.rcItem.left - 6).max(1);
        let available_h = (item.rcItem.bottom - item.rcItem.top - 6).max(1);
        let source_w = thumb.width as i32;
        let source_h = thumb.height as i32;
        let scale = (f64::from(available_w) / f64::from(source_w)).min(f64::from(available_h) / f64::from(source_h));
        let (w, h) = (((f64::from(source_w) * scale) as i32).max(1),
                      ((f64::from(source_h) * scale) as i32).max(1));
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: source_w, biHeight: -source_h,
            biPlanes: 1, biBitCount: 32, biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let x = (item.rcItem.left + item.rcItem.right - w) / 2;
        let y = (item.rcItem.top + item.rcItem.bottom - h) / 2;
        StretchDIBits(item.hDC, x, y, w, h, 0, 0, source_w, source_h,
            thumb.pixels.as_ptr().cast(), &info, DIB_RGB_COLORS, SRCCOPY);
    });
}
unsafe fn monitor_work(monitor: windows_sys::Win32::Graphics::Gdi::HMONITOR) -> Option<RECT> {
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    (GetMonitorInfoW(monitor, &mut info) != 0).then_some(info.rcWork)
}
fn fit_rect(r: RECT, work: Option<RECT>) -> (i32, i32, i32, i32) {
    let width = r.right - r.left;
    let height = r.bottom - r.top;
    if let Some(w) = work {
        let (x, width) = fit_axis(r.left, width, w.left, w.right);
        let (y, height) = fit_axis(r.top, height, w.top, w.bottom);
        (x, y, width, height)
    } else {
        (r.left, r.top, width, height)
    }
}
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let e = match msg {
        WM_MOUSEACTIVATE if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0 => {
            return MA_NOACTIVATE as LRESULT;
        }
        WM_SIZE => Event::Layout,
        WM_MOVE if GetDlgCtrlID(GetFocus()) == i32::from(NAV_HOME_HELP) => Event::HomeHelpMoved,
        WM_DPICHANGED if l != 0 => Event::Dpi(*(l as *const RECT)),
        WM_GETMINMAXINFO if l != 0 => {
            let v = &mut *(l as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let compact = GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_POPUP != 0;
            v.ptMinTrackSize.x = (if compact { 216 } else { 650 }) * dpi / 96;
            v.ptMinTrackSize.y = (if compact { 110 } else { 460 }) * dpi / 96;
            if let Some(w) = monitor_work(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) {
                v.ptMinTrackSize.x = v.ptMinTrackSize.x.min((w.right - w.left).max(1));
                v.ptMinTrackSize.y = v.ptMinTrackSize.y.min((w.bottom - w.top).max(1));
            }
            return 0;
        }
        WM_NCHITTEST => {
            let hit = DefWindowProcW(hwnd, msg, w, l);
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            if hit == HTCLIENT as LRESULT && style & (WS_CAPTION | WS_POPUP) == 0 && style & WS_THICKFRAME != 0 {
                let mut point = POINT { x: (l as u16 as i16) as i32, y: ((l >> 16) as u16 as i16) as i32 };
                if ScreenToClient(hwnd, &mut point) != 0 && (0..(10 * GetDpiForWindow(hwnd).max(96) as i32 / 96)).contains(&point.y) {
                    return HTCAPTION as LRESULT;
                }
            }
            return hit;
        }
        WM_MEASUREITEM if (w == LIST as usize || w == NAV_MORE as usize) && l != 0 => {
            launcher_theme::measure(hwnd, l, w == LIST as usize);
            return 1;
        }
        WM_DRAWITEM if w == NAV_THUMBNAIL as usize && l != 0 => {
            paint_thumbnail(&*(l as *const DRAWITEMSTRUCT));
            return 1;
        }
        WM_DRAWITEM if (w == NAV_HOME_HELP as usize || w == NAV_CLEAR_SEARCH as usize) && l != 0 => {
            let glyph = if w == NAV_HOME_HELP as usize { '?' } else { '×' };
            launcher_theme::draw_glyph_button(hwnd, &*(l as *const DRAWITEMSTRUCT), glyph as u16);
            return 1;
        }
        WM_DRAWITEM if matches!(w as u16, NAV_HOME_LIST | NAV_HOME_GROUPED) && l != 0 => {
            let item = &*(l as *const DRAWITEMSTRUCT);
            if item.hwndItem == GetDlgItem(hwnd, w as i32) && !item.hwndItem.is_null() {
                launcher_theme::draw_layout_button(hwnd, item, w == NAV_HOME_GROUPED as usize,
                    GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) != 0);
                return 1;
            }
            return 0;
        }
        WM_DRAWITEM if l != 0 && (w == NAV_HOME as usize || w == NAV_INLINE_OPEN as usize
            || w == NAV_CLEAR_INPUT as usize
            || matches!(w as u16, NAV_PLUGIN_IMPORT | NAV_PLUGIN_HOME_VISIBILITY | NAV_PLUGIN_PANEL_VISIBILITY)
            || (DO as usize..=PIN as usize).contains(&w)) =>
        {
            launcher_theme::draw_settings_button(hwnd, &*(l as *const DRAWITEMSTRUCT),
                launcher_theme::palette(), w == DO as usize);
            return 1;
        }
        WM_DRAWITEM if (w == LIST as usize || w == NAV_MORE as usize) && l != 0 => {
            launcher_theme::draw(hwnd, &*(l as *const DRAWITEMSTRUCT), w == NAV_MORE as usize);
            return 1;
        }
        WM_ERASEBKGND | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
            return launcher_theme::color(hwnd, msg, w, l)
                .unwrap_or_else(|| DefWindowProcW(hwnd, msg, w, l));
        }
        WM_CONTEXTMENU if w != 0 && w as HWND == GetDlgItem(hwnd, RESULTS as i32) && l != -1 => {
            let mut point = POINT { x: i32::from(l as i16), y: i32::from((l >> 16) as i16) };
            if ScreenToClient(w as HWND, &mut point) != 0 {
                queue_home_pointer_menu(w as HWND, point);
            }
            return 0;
        }
        WM_CONTEXTMENU => Event::AppContext(w, l),
        WM_DROPFILES if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_ACCEPTFILES != 0 =>
            Event::Dropped(host_clipboard::take_shell_drop(w)),
        WM_DROPFILES => {
            if w != 0 { DragFinish(w as _); }
            return 0;
        }
        WM_NOTIFY if w == RESULTS as usize && l != 0 => {
            let notice = &*(l as *const NMHDR);
            if matches!(notice.code, NM_CUSTOMDRAW | LVN_GETINFOTIPW)
                && (notice.idFrom != RESULTS as usize || notice.hwndFrom.is_null())
            {
                return DefWindowProcW(hwnd, msg, w, l);
            }
            match notice.code {
                NM_CUSTOMDRAW => {
                    return crate::result_layout::draw_results(&*(l as *const NMLVCUSTOMDRAW))
                }
                LVN_GETINFOTIPW => {
                    crate::result_layout::label_tip(&*(l as *const NMLVGETINFOTIPW));
                    return 0;
                }
                NM_DBLCLK if notice.hwndFrom == GetDlgItem(hwnd, RESULTS as i32)
                    && (*(l as *const NMITEMACTIVATE)).iItem >= 0 =>
                {
                    home_result_invoke((*(l as *const NMITEMACTIVATE)).iItem as usize)
                }
                LVN_ENDSCROLL => Event::ResultsScrolled,
                LVN_ITEMCHANGED => {
                    let change = &*(l as *const NMLISTVIEW);
                    if change.uChanged & LVIF_STATE == 0
                        || (change.uOldState ^ change.uNewState) & LVIS_SELECTED == 0 {
                        return 0;
                    }
                    Event::PreviewChange
                },
                NM_RCLICK => {
                    if notice.idFrom == RESULTS as usize
                        && notice.hwndFrom == GetDlgItem(hwnd, RESULTS as i32)
                    {
                        queue_home_pointer_menu(notice.hwndFrom, (*(l as *const NMITEMACTIVATE)).ptAction);
                    }
                    return 1;
                }
                _ => return DefWindowProcW(hwnd, msg, w, l),
            }
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
            enqueue(Event::Theme);
            PostMessageW(hwnd, WM_NULL, 0, 0);
            return DefWindowProcW(hwnd, msg, w, l);
        }
        app_icons::ICONS_READY => Event::IconsReady,
        WM_COMMAND if w == NAV_INLINE_OPEN as usize => {
            if l == 0 || l as HWND != GetDlgItem(hwnd, NAV_INLINE_OPEN as i32)
                || IsWindowVisible(l as HWND) == 0
            {
                return 0;
            }
            let row = send(GetDlgItem(hwnd, RESULTS as i32), LVM_GETNEXTITEM, usize::MAX,
                LVNI_SELECTED as isize);
            let Ok(row) = usize::try_from(row) else { return 0; };
            home_result_invoke(row)
        }
        WM_COMMAND if w == NAV_CLEAR_SEARCH as usize && l as HWND != GetDlgItem(hwnd, NAV_CLEAR_SEARCH as i32) => return 0,
        WM_COMMAND if matches!(w as u16, NAV_HOME_LIST | NAV_HOME_GROUPED)
            && (l == 0 || l as HWND != GetDlgItem(hwnd, i32::from(w as u16))) => return 0,
        WM_COMMAND => Event::Command(w as u16, (w >> 16) as u16),
        WM_ENABLE => {
            URL_MODAL_FOCUS.with(|state| {
                if let Some(mut focus) = state.get().filter(|focus| focus.owner == hwnd as usize) {
                    focus.owner_enabled = w != 0;
                    state.set(Some(focus));
                }
            });
            return DefWindowProcW(hwnd, msg, w, l);
        }
        WM_ACTIVATEAPP if w == 0 => {
            // The original foreground thread is expected only as the owned
            // dialog re-enables its owner. Loss while the dialog is open
            // invalidates consent even if the user returns before clicking OK.
            if expected_url_focus_restore(hwnd, l as u32) {
                return DefWindowProcW(hwnd, msg, w, l);
            }
            enqueue(Event::ForegroundLost);
            // Activation is delivered synchronously; wake the private event queue.
            PostMessageW(hwnd, WM_NULL, 0, 0);
            return DefWindowProcW(hwnd, msg, w, l);
        }
        WM_HOTKEY => Event::Hot(w, l),
        registered if registered >= 0xc000 && TASKBAR_CREATED.with(|m| m.get() == registered) => {
            Event::TaskbarCreated
        }
        TRAY_MSG => {
            // Legacy NOTIFYICONDATAW callbacks use wParam for the icon ID and
            // lParam for the mouse event. Do not wake for mouse-move noise.
            if w == TRAY_ID as usize && matches!(l as u32, WM_RBUTTONUP | WM_LBUTTONDBLCLK) {
                enqueue(Event::Tray(l));
                // GetMessageW can dispatch a sent callback without returning.
                // Wake the outer loop so our private queue is drained now.
                PostMessageW(hwnd, TRAY_WAKE_MSG, 0, 0);
            }
            return 0;
        }
        TRAY_WAKE_MSG => return 0,
        // Receiving this cannot launch an action or opt in to reading a
        // selection. It reuses exactly the same surface as the tray's Open.
        REOPEN_MSG if w == 0 && l == 0 => Event::Reopen,
        WORK_MSG => Event::Work,
        URL_COMMIT_MSG => Event::UrlCommit(w),
        WM_TIMER if w == OUTPUT_TIMER => Event::OutputFrame,
        WM_TIMER if w == PICK_VISIBILITY_TIMER => Event::PickVisibilityTick,
        WM_TIMER if w == SIDE_TEST_TIMER => Event::SideTestTick,
        mouse::PANEL_PRESS => Event::PickPress(w, mouse::decode_capture_point(l)),
        mouse::CAPTURE => Event::MouseCapture(w, mouse::decode_capture_point(l)),
        mouse::RESTORE => Event::MouseReplay(w as u32, l as usize),
        WM_CLOSE => Event::Hide,
        WM_DESTROY => {
            INPUT_EPOCH.with(InputEpoch::invalidate);
            PostQuitMessage(0);
            return 0;
        }
        WM_ENDSESSION if w != 0 => Event::Shutdown,
        _ => return DefWindowProcW(hwnd, msg, w, l),
    };
    enqueue(e);
    if matches!(msg, mouse::CAPTURE | mouse::RESTORE | WORK_MSG) && InSendMessageEx(null_mut()) != 0 {
        // A sent callback can run inside GetMessageW without returning to our
        // outer pump. The ordinary hook/worker path posts these messages.
        PostMessageW(hwnd, WM_NULL, 0, 0);
    }
    0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Home,
    Pick,
    Answer,
    Quick,
    Log,
    Translation,
    Plugins,
    Settings,
}
impl View {
    fn dismiss_on_external_focus(self) -> bool {
        matches!(self, Self::Home | Self::Pick | Self::Quick)
    }
    fn title(self) -> &'static str {
        match self {
            Self::Home => "轻坞   /   应用启动器",
            Self::Pick => "超级面板",
            Self::Answer => "AI 对话",
            Self::Quick => "AI 快速结果",
            Self::Log => "快捷指令输出",
            Self::Translation => "翻译结果",
            Self::Plugins => "插件管理",
            Self::Settings => "设置",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Job {
    Translation,
    Assistant,
    Script,
}
#[derive(Default)]
struct TranslationOutput {
    text: String,
    status: String,
}

// Only the latest native process result is retained. Utility reports use
// App::log independently; neither is a history or written to settings.
struct ProcessOutput {
    id: u64,
    text: String,
    status: String,
}

#[derive(Clone)]
enum Action {
    App(PathBuf),
    Registered(Box<plugins::Match>),
    PluginToggle(String),
    PluginIssues,
}
impl Action {
    fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::App(a), Self::App(b)) => a == b,
            (Self::Registered(a), Self::Registered(b)) => {
                a.plugin == b.plugin && a.id == b.id && a.surface == b.surface
            }
            (Self::PluginToggle(a), Self::PluginToggle(b)) => a == b,
            (Self::PluginIssues, Self::PluginIssues) => true,
            _ => false,
        }
    }

    fn same_pick_candidate(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::App(a), Self::App(b)) => a == b,
            (Self::Registered(a), Self::Registered(b)) => {
                a.id == b.id && a.surface == b.surface && a.input_kind == b.input_kind && a.input == b.input
            }
            (Self::PluginToggle(a), Self::PluginToggle(b)) => a == b,
            (Self::PluginIssues, Self::PluginIssues) => true,
            _ => false,
        }
    }
}
enum RebuildSelection<'a> {
    First,
    Restore(Option<&'a Action>),
}

struct HomeLayoutSnapshot {
    search_range: (u32, u32),
    selected: Option<Action>,
    selected_visible: bool,
    viewport: Option<(Action, i32)>,
}
struct CommandHomeReturn {
    query: Vec<u16>,
    layout: HomeLayoutSnapshot,
}
type Item = (String, Action);
struct IndexedApp {
    label: String,
    path: PathBuf,
    search: SearchKey,
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct PickOrigin {
    window: usize,
    process: u32,
    thread: u32,
}
impl PickOrigin {
    fn read(window: HWND) -> Option<Self> {
        if window.is_null() || unsafe { IsWindow(window) } == 0 { return None; }
        let mut process = 0u32;
        let thread = unsafe { GetWindowThreadProcessId(window, &mut process) };
        (process != 0 && thread != 0).then_some(Self { window: window as usize, process, thread })
    }
    fn target(self) -> Option<HWND> {
        let window = self.window as HWND;
        (Self::read(window) == Some(self)
            && unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 })
            .then_some(window)
    }
}

#[derive(PartialEq, Eq)]
enum ConfigRevision {
    Missing,
    File(String),
}
impl ConfigRevision {
    const MAX_BYTES: u64 = 2 * 1024 * 1024;

    fn read(path: &std::path::Path) -> Res<Self> {
        use std::io::Read;
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::Missing),
            Err(e) => return Err(format!("无法读取配置：{e}")),
        };
        let mut text = String::new();
        file.take(Self::MAX_BYTES + 1).read_to_string(&mut text)
            .map_err(|e| format!("无法读取配置：{e}"))?;
        if text.len() as u64 > Self::MAX_BYTES { return Err("配置文件超过 2 MiB。".into()); }
        Ok(Self::File(text))
    }
    fn settings(&self) -> Res<Settings> {
        match self {
            Self::Missing => Ok(Settings::default()),
            Self::File(raw) => Settings::parse(raw),
        }
    }
}
const SETTINGS_FILE_CONFLICT: &str = "磁盘配置已改变。未覆盖文件；取消本页后可重新读取配置。";
const SETTINGS_RELOAD_DRAFT: &str = "宿主设置仍打开。若要放弃，请点「取消」后重新读取。磁盘已改变时无法保存。";
const PANEL_GRID_SAVE_FAILED: &str = "未保存超级面板布局：";

struct SelectionRead {
    request: u64,
    origin: PickOrigin,
    focused: usize,
    passive: bool,
    cancel: Arc<AtomicBool>,
}

struct LauncherDraft {
    text: Vec<u16>,
    selection: (u32, u32),
}

struct PasteTarget {
    selection: (u32, u32),
    editor: Option<String>,
}
enum Worker {
    LocalFileRevealed(Res<()>),
    ObjectCopied(Option<u64>, bool, Res<()>),
    ClipboardPaste(Option<LauncherClipboard>),
    Selected(u64, Option<(i32, i32)>, Res<Option<String>>),
    SelectedObject(u64, Option<(i32, i32)>, Box<HostInput>, Vec<ShellItemKind>),
    IndexReady(u64, Vec<IndexedApp>),
    Chunk(u64, String),
    Done(u64, Res<String>, bool), // final flag: qualifying assistant completion
    UrlFingerprint(u64, Res<u64>),
    PluginImportDone {
        id: u64,
        result: Res<plugin_import::ImportedPlugin>,
        import_us: u64,
    },
}
#[derive(Clone)]
struct Bridge {
    tx: Sender<Worker>,
    hwnd: usize,
}
impl Bridge {
    fn send(&self, w: Worker) {
        if self.tx.send(w).is_ok() {
            unsafe {
                PostMessageW(self.hwnd as HWND, WORK_MSG, 0, 0);
            }
        }
    }
}
struct Active {
    id: u64,
    kind: Job,
    automatic: Option<TranslationPermit>,
    cancel: Arc<AtomicBool>,
    input: String,
    stale: bool,
    launcher_use: Option<RegisteredId>,
}

impl Active {
    fn is_stale(&self) -> bool {
        self.stale || self.automatic.as_ref().is_some_and(|permit| !permit.is_current())
    }
}

const PLUGIN_IMPORT_BUSY: &str = "正在导入插件，请稍候…";

struct PluginImportJob {
    id: u64,
    user_dir: PathBuf,
    app_dir: PathBuf,
    cancel: Arc<AtomicBool>,
}

enum PendingPluginImportOutcome {
    Imported {
        id: String,
        name: String,
        folder_name: String,
    },
    Failed(String),
}

struct PendingPluginImport {
    user_dir: PathBuf,
    app_dir: PathBuf,
    outcome: PendingPluginImportOutcome,
}

struct PluginImportTestGate {
    entered: std::sync::Condvar,
    release: std::sync::Condvar,
    state: std::sync::Mutex<(bool, bool)>,
}

impl PluginImportTestGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: std::sync::Condvar::new(),
            release: std::sync::Condvar::new(),
            state: std::sync::Mutex::new((false, false)),
        })
    }

    fn worker_pause(&self) {
        let Ok(mut state) = self.state.lock() else { return; };
        state.0 = true;
        self.entered.notify_all();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !state.1 {
            let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            let Ok((next, timeout)) = self.release.wait_timeout(state, rem) else {
                return;
            };
            state = next;
            if timeout.timed_out() {
                break;
            }
        }
    }

    fn wait_entered(&self, timeout_ms: u64) -> bool {
        let Ok(mut state) = self.state.lock() else { return false; };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while !state.0 {
            let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return false;
            };
            let Ok((next, timeout)) = self.entered.wait_timeout(state, rem) else {
                return false;
            };
            state = next;
            if timeout.timed_out() {
                return state.0;
            }
        }
        true
    }

    fn release(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.1 = true;
            self.release.notify_all();
        }
    }
}
#[derive(PartialEq, Eq)]
struct UrlSampleEvidence {
    program: PathBuf,
    state: String,
    manifest: String,
    executable: native::ExecutableIdentity,
}

struct UrlLaunch {
    surface: Surface,
    input: String,
    title: String,
    root: PathBuf,
    evidence: UrlSampleEvidence,
    launcher_use: Option<RegisteredId>,
}

struct CheckedUrl {
    launch: UrlLaunch,
    seed: RandomState,
    digest: u64,
}

struct UrlCheck {
    id: u64,
    stamp: ActionStamp,
    launch: UrlLaunch,
    seed: RandomState,
    expected_digest: Option<u64>,
}

struct HomeMenuSnapshot {
    epoch: u64,
    pending_events: usize,
    text: String,
    selection: (u32, u32),
    selected_row: isize,
}

struct PickGrid {
    window: HWND,
    images: windows_sys::Win32::UI::Controls::HIMAGELIST,
    dpi: u32,
    plan: selection_panel::GridPlan,
    width: i32,
    height: i32,
}

impl Drop for PickGrid {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.window);
            if self.images != 0 {
                windows_sys::Win32::UI::Controls::ImageList_Destroy(self.images);
            }
        }
    }
}

impl PickGrid {
    fn bounds(&self, index: usize) -> Option<RECT> {
        use windows_sys::Win32::UI::Controls::{LVIR_BOUNDS, LVM_GETITEMRECT};
        let mut rect = RECT { left: LVIR_BOUNDS as i32, ..unsafe { std::mem::zeroed() } };
        (send(self.window, LVM_GETITEMRECT, index, &mut rect as *mut RECT as isize) != 0).then_some(rect)
    }

    fn select(&self, row: usize) {
        use windows_sys::Win32::UI::Controls::{LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVM_SETITEMSTATE};
        let flags = LVIS_FOCUSED | LVIS_SELECTED;
        let mut item = LVITEMW { stateMask: flags, ..unsafe { std::mem::zeroed() } };
        send(self.window, LVM_SETITEMSTATE, usize::MAX, &item as *const _ as isize);
        item.state = flags;
        send(self.window, LVM_SETITEMSTATE, row, &item as *const _ as isize);
    }

    fn selected(&self, row: usize) -> bool {
        use windows_sys::Win32::UI::Controls::{LVIS_FOCUSED, LVIS_SELECTED, LVM_GETITEMSTATE};
        let flags = LVIS_FOCUSED | LVIS_SELECTED;
        send(self.window, LVM_GETITEMSTATE, row, flags as isize) == flags as isize
    }
}

struct SystemPreviewFixture {
    memory: Option<(u64, u64)>,
    reads: usize,
}

struct App {
    h: HWND,
    font: *mut std::ffi::c_void,
    icon: *mut std::ffi::c_void,
    dpi: u32,
    title: HWND,
    hint: HWND,
    status: HWND,
    home_feedback: RefCell<String>,
    search: HWND,
    edit: HWND,
    list: HWND,
    results: Results,
    icons: app_icons::IconCache,
    scroll_fixture_icons: bool,
    items_view: Option<View>,
    items_pick_session: Option<u64>,
    grouped_arrow_navigation: bool,
    home_keyboard_choice: Option<(u64, u64, isize, String)>,
    suppress_context_keyup: Option<SuppressedContextKeyup>,
    pick_click: PickClick,
    pick_context_click: PickClick,
    pick_grid: Option<PickGrid>,
    pick_generation: u64,
    pick_session: u64,
    pick_origin: Option<PickOrigin>,
    pick_retry_focus: Option<usize>,
    text: HWND,
    nav: [HWND; 1],
    more: HWND,
    home_layout_buttons: [HWND; 2],
    home_help: HWND,
    home_empty: HWND,
    home_object_chip: HWND,
    home_object_clear: HWND,
    home_search_clear: HWND,
    home_help_tip: HWND,
    home_help_visible: Cell<bool>,
    preview_heading: HWND,
    preview_body: HWND,
    preview_open: HWND,
    preview_thumbnail: HWND,
    preview_shown: bool,
    system_preview: Option<String>,
    system_preview_fixture: Option<SystemPreviewFixture>,
    launcher_object: HostInput,
    launcher_draft: Option<LauncherDraft>,
    home_clear_undo: Option<(u64, LauncherDraft)>,
    paste_busy: bool,
    object_copy_busy: bool,
    local_reveal_busy: bool,
    paste_target: Option<PasteTarget>,
    selection_object: HostInput,
    tooltip: HWND,
    _tooltip_text: Vec<Vec<u16>>,
    more_tooltip_text: [Vec<u16>; 2],
    app_history: AppHistory,
    launcher_history_dirty: bool,
    buttons: [HWND; 6],
    view: View,
    settings_panel: Option<settings_ui::Panel>,
    settings_home_layout: Option<HomeLayoutSnapshot>,
    command_home_return: Option<CommandHomeReturn>,
    plugins_return_to_settings: bool,
    parked_host_settings: Option<settings_ui::Panel>,
    plugin_settings_drafts: [Option<settings_ui::Panel>; 2],
    plugin_import_button: HWND,
    plugin_import_open: bool,
    plugin_import_fixture: Option<Option<PathBuf>>,
    plugin_import_seq: u64,
    plugin_import_job: Option<PluginImportJob>,
    plugin_import_pending: Option<PendingPluginImport>,
    plugin_import_test_gate: Option<Arc<PluginImportTestGate>>,
    plugin_import_last_bench: Option<(u64, u64)>,
    plugin_settings_button: HWND,
    plugin_visibility_buttons: [HWND; 2],
    main_placement: Option<WINDOWPLACEMENT>,
    panel_reanchor: bool,
    panel_trigger_anchor: Option<(i32, i32)>,
    panel_anchor: Option<(i32, i32, bool)>,
    pick_refresh_pending: Cell<Option<u64>>,
    panel_fallback_source: usize,
    panel_press_ticket: usize,
    selection_input: String,
    selection_error: Option<String>,
    selection_item_kinds: Vec<ShellItemKind>,
    log: String,
    process_output: Option<ProcessOutput>,
    log_process: Option<u64>,
    translation_output: TranslationOutput,
    conv: Conversation,
    recent: Recent,
    items: Vec<Item>,
    settings: Settings,
    hotkeys: Hotkeys,
    mouse_registration_issue: Option<&'static str>,
    side_test_until: Option<std::time::Instant>,
    side_test_notice: Option<&'static str>,
    registry: Registry,
    catalog_revision: u64,
    url_consent: Option<(usize, Consent<CheckedUrl>)>,
    url_commit_ready: bool,
    url_check: Option<UrlCheck>,
    url_fingerprint: Option<(u64, Res<u64>)>,
    url_smoke_launches: u32,
    pins: Pins,
    config: PathBuf,
    config_revision: Option<ConfigRevision>,
    exe: PathBuf,
    apps: Vec<IndexedApp>,
    index_gen: u64,
    index_scan_at: Option<std::time::Instant>,
    rx: Receiver<Worker>,
    bridge: Bridge,
    busy: Option<Active>,
    next: u64,
    selection_read: Option<SelectionRead>,
    output_pending: bool,
    quit: bool,
    test: bool,
    result_reflow_opens: Option<Vec<(PathBuf, bool)>>,
}

unsafe fn ctl(parent: HWND, tag: &str, label: &str, style: u32, ex: u32, id: u16) -> HWND {
    CreateWindowExW(
        ex,
        wide(tag).as_ptr(),
        wide(label).as_ptr(),
        WS_CHILD | style,
        0,
        0,
        0,
        0,
        parent,
        id as usize as HMENU,
        GetModuleHandleW(null()),
        null_mut(),
    )
}
fn pick_grid_control_message(message: u32) -> bool {
    matches!(message, WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK
        | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK | WM_MOUSEMOVE
        | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_CONTEXTMENU | WM_CHAR)
}

unsafe extern "system" fn pick_grid_proc(
    window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize,
) -> LRESULT {
    // Suppress native selection, marquees and menu requests even in a nested pump.
    // The host owns the stamped press and release path.
    if pick_grid_control_message(message) || matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        0
    } else {
        DefSubclassProc(window, message, w, l)
    }
}

fn set(h: HWND, s: &str) {
    unsafe {
        SetWindowTextW(h, wide(s).as_ptr());
    }
}
fn get_units(h: HWND) -> Vec<u16> {
    unsafe {
        let n = GetWindowTextLengthW(h).clamp(0, 350_000);
        let mut b = vec![0u16; n as usize + 1];
        let read = GetWindowTextW(h, b.as_mut_ptr(), n + 1);
        b.truncate(read.max(0) as usize);
        b
    }
}
fn get(h: HWND) -> String {
    String::from_utf16_lossy(&get_units(h))
}
fn send(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, m, w, l) }
}
fn show(h: HWND, v: bool) {
    unsafe {
        ShowWindow(h, if v { SW_SHOW } else { SW_HIDE });
    }
}
fn lines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

// Win32's multiline edit renders LF as CRLF. Keep the frozen selection when
// its rendering is unchanged; never auto-send modified or truncated content.
fn ai_submission(draft: &mut String, editor: Option<String>, first_selection: bool) -> Res<String> {
    if let Some(current) = editor {
        if !first_selection {
            *draft = current;
        } else if current != lines(draft) {
            *draft = current;
            return Err("选区内容已改变，请确认后再发送。".into());
        }
    }
    let trimmed = draft.trim();
    if trimmed.is_empty() {
        return Err("请输入内容后再发送。".into());
    }
    Ok(if first_selection { draft.clone() } else { trimmed.to_owned() })
}

// Disclosure is visual only; keep the same borrowed absolute path strings for the wire.
fn external_file_paths(input: &HostInput) -> Res<Vec<&str>> {
    input.as_files().ok_or("原文件输入已改变。")?.iter()
        .map(|path| path.to_str().ok_or_else(|| "路径含无法无损传递的字符。".to_owned()))
        .collect()
}

const CONSENT_ACTION_UNITS: usize = 160;
const CONSENT_PROGRAM_UNITS: usize = 224;
const CONSENT_IDENTITY_MORE: &str = " ⟦后续省略⟧";

fn consent_display(value: &str, max_units: usize) -> (String, bool) {
    use std::fmt::Write as _;

    let mut visible = String::new();
    let mut units = 0;
    let last_non_space = value.trim_end_matches(' ').len();
    for (offset, ch) in value.char_indices() {
        let boundary = visible.len();
        if ch.is_control() || (ch != ' ' && ch.is_whitespace())
            || (ch == ' ' && offset >= last_non_space)
            || matches!(ch, '&' | '⟦' | '⟧' | '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180e}'
                | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
        {
            // Escape the marker delimiters themselves, so a literal spelling
            // can't be mistaken for a hidden character. Preserve path separators.
            let _ = write!(visible, "⟦U+{:04X}⟧", ch as u32);
            units += visible[boundary..].encode_utf16().count();
        } else {
            visible.push(ch);
            units += ch.len_utf16();
        }
        if units > max_units {
            visible.truncate(boundary);
            return (visible, true);
        }
    }
    (visible, false)
}

fn consent_identity(value: &str, max_units: usize) -> String {
    let (visible, incomplete) = consent_display(value, max_units);
    if !incomplete { return visible; }
    // Reserve the notice without splitting a Unicode scalar or an escape marker.
    let (mut prefix, _) = consent_display(value, max_units - CONSENT_IDENTITY_MORE.encode_utf16().count());
    prefix.push_str(CONSENT_IDENTITY_MORE);
    prefix
}

fn external_file_scope(paths: &[&str]) -> String {
    use std::fmt::Write as _;

    const MAX_ROWS: usize = 4;
    const MAX_PATH_UNITS: usize = 112;
    let mut scope = format!("将把选中的全部 {} 项路径传给插件（文件或文件夹）：", paths.len());
    let mut shown = 0;
    for (index, path) in paths.iter().enumerate() {
        if shown == MAX_ROWS { break; }
        let (visible, incomplete) = consent_display(path, MAX_PATH_UNITS);
        // Never turn a long path into what may look like a different complete path.
        if incomplete { continue; }
        let _ = write!(scope, "\n{}. {visible}", index + 1);
        shown += 1;
    }
    if shown < paths.len() {
        let _ = write!(scope, "\n另有 {} 项路径未显示，确认后也会传入。", paths.len() - shown);
    }
    scope
}

fn dialog(h: HWND, msg: &str, title: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(h, wide(msg).as_ptr(), wide(title).as_ptr(), flags) }
}

const URL_SMOKE_TIMER: usize = 927;

#[derive(Clone, Copy)]
struct UrlSmokeDialog {
    invalidate: bool,
    replied: bool,
    foreground: bool,
}

thread_local! {
    static URL_SMOKE_DIALOG: Cell<Option<UrlSmokeDialog>> = const { Cell::new(None) };
}

unsafe extern "system" fn answer_url_smoke_dialog(owner: HWND, _: u32, _: usize, _: u32) {
    URL_SMOKE_DIALOG.with(|state| {
        let Some(mut fixture) = state.get().filter(|fixture| !fixture.replied) else { return; };
        let dialog = GetWindow(owner, GW_ENABLEDPOPUP);
        if dialog.is_null() || dialog == owner || GetWindow(dialog, GW_OWNER) != owner {
            return;
        }
        let ok = GetDlgItem(dialog, IDOK);
        if ok.is_null() {
            return;
        }
        fixture.foreground = GetForegroundWindow() == dialog;
        if fixture.invalidate {
            // Deliver the real callback while App is blocked inside MessageBoxW.
            // The owner queues it before the dialog sees its OK command.
            SendMessageW(owner, WM_ACTIVATEAPP, 0, 0);
        }
        fixture.replied = PostMessageW(dialog, WM_COMMAND, IDOK as usize, ok as isize) != 0;
        if fixture.replied {
            KillTimer(owner, URL_SMOKE_TIMER);
        }
        state.set(Some(fixture));
    });
}

const OWNED_ACTION_SMOKE_TIMER: usize = 929;

#[derive(Clone, Copy)]
struct OwnedActionSmokeDialog {
    title: &'static str,
    choice: i32,
    invalidate: bool,
    replied: bool,
}

// One-shot rendezvous for the hosted object-copy smoke, just before commit.
struct ObjectCopySmokeGate {
    reached: Sender<()>,
    release: Receiver<()>,
    rejected_as_stale: Sender<bool>,
}

const FILE_SCOPE_SMOKE_TEXT: &str = concat!(
    "将把选中的全部 6 项路径传给插件（文件或文件夹）：\n",
    r"1. C:\QingDock-fixture\资料 一🦊.txt", "\n",
    r"3. C:\QingDock-fixture\带点目录.png", "\n",
    r"4. C:\QingDock-fixture\mix⟦U+202E⟧⟦U+0026⟧case.txt", "\n",
    r"5. C:\QingDock-fixture\another.txt", "\n",
    "另有 2 项路径未显示，确认后也会传入。\n",
    "程序以当前 Windows 用户权限运行，可自行访问当前用户有权访问的文件。",
);

unsafe fn inspect_file_scope_smoke(dialog: HWND) -> (bool, bool) {
    let default = send(dialog, DM_GETDEFID, 0, 0) as u32;
    let cancel = GetDlgItem(dialog, IDCANCEL);
    let default_cancel = default >> 16 == DC_HASDEFID
        && default & 0xffff == IDCANCEL as u32 && !cancel.is_null() && IsWindowVisible(cancel) != 0;
    let mut child = GetWindow(dialog, GW_CHILD);
    for _ in 0..16 {
        if child.is_null() || GetParent(child) != dialog
            || GetWindowThreadProcessId(child, null_mut()) != GetCurrentThreadId() { break; }
        let mut class = [0u16; 16];
        let n = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32) as usize;
        if IsWindowVisible(child) != 0
            && class.get(..n).is_some_and(|name| name.iter().copied().eq("Static".encode_utf16()))
            && get(child).replace("\r\n", "\n").ends_with(FILE_SCOPE_SMOKE_TEXT)
        {
            return (true, default_cancel);
        }
        child = GetWindow(child, GW_HWNDNEXT);
    }
    (false, default_cancel)
}

thread_local! {
    static OWNED_ACTION_SMOKE: Cell<Option<OwnedActionSmokeDialog>> = const { Cell::new(None) };
    static FILE_SCOPE_SMOKE: Cell<Option<(bool, bool)>> = const { Cell::new(None) };
    static SHORTCUT_HISTORY_SMOKE: Cell<bool> = const { Cell::new(false) };
    static OBJECT_COPY_SMOKE: RefCell<Option<ObjectCopySmokeGate>> = const { RefCell::new(None) };
    static REPLY_SAVE_SMOKE_PICKER: RefCell<Option<(HWND, usize, String)>> = const { RefCell::new(None) };
}

unsafe extern "system" fn answer_owned_smoke_dialog(owner: HWND, _: u32, _: usize, _: u32) {
    OWNED_ACTION_SMOKE.with(|state| {
        let Some(mut fixture) = state.get().filter(|f| !f.replied) else { return; };
        let dialog = GetWindow(owner, GW_ENABLEDPOPUP);
        if dialog.is_null() || dialog == owner || GetWindow(dialog, GW_OWNER) != owner
            || get(dialog) != fixture.title
        {
            return;
        }
        let button = GetDlgItem(dialog, fixture.choice);
        if button.is_null() { return; }
        if fixture.title == "example.panel-paste" && FILE_SCOPE_SMOKE.get().is_some() {
            FILE_SCOPE_SMOKE.set(Some(inspect_file_scope_smoke(dialog)));
        }
        if fixture.invalidate {
            SendMessageW(owner, WM_ACTIVATEAPP, 0, 0);
        }
        fixture.replied = PostMessageW(dialog, WM_COMMAND, fixture.choice as usize, button as isize) != 0;
        if fixture.replied { KillTimer(owner, OWNED_ACTION_SMOKE_TIMER); }
        state.set(Some(fixture));
    });
}

const MENU_SMOKE_TIMER: usize = 928;
const MENU_SMOKE_SUBCLASS: usize = 10;
const MENU_SMOKE_CANCEL: u32 = WM_APP + 26;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuSmokeMode {
    Escape,
    SwitchForeground(usize),
    SelectLauncherPin,
    SelectPanelPin { invalidate: bool },
    SelectPickGrid,
    SelectHomeLayout(u16),
    FailAction,
    WatchdogOnly,
}

impl MenuSmokeMode {
    fn budget(self) -> MenuWatchdogBudget {
        if self == Self::WatchdogOnly {
            return MenuWatchdogBudget { popup_ms: 150, after_popup_ms: 150, total_ms: 150 };
        }
        let popup_ms = 1000;
        let after_popup_ms = if self == Self::FailAction { 100 } else { 400 };
        MenuWatchdogBudget { popup_ms, after_popup_ms, total_ms: popup_ms + after_popup_ms }
    }
}

#[derive(Clone, Copy)]
struct MenuSmoke {
    mode: MenuSmokeMode,
    ticket: usize,
    started: std::time::Instant,
    menu_seen: bool,
    menu_rect: [i32; 4],
    stage: u8,
    acted: bool,
    watchdog: bool,
    trace: MenuSmokeTrace,
}

#[derive(Clone, Copy, Debug, Default)]
struct MenuSmokeTrace {
    // (elapsed ms, message, key, destination, expected owner, actual foreground, actual focus)
    key: Option<(u128, u32, usize, usize, usize, usize, usize)>,
    track_calls: usize,
    track_returns: usize,
    peak_popups: usize,
    escape_posts: usize,
    track_entered: Option<u128>,
    track_returned: Option<(u128, i32)>,
    menu_loop_entered: Option<u128>,
    menu_initialized: Option<u128>,
    layout_menu: Option<usize>,
    layout_entry: Option<u16>,
    layout_enter: Option<u16>,
    first_tick: Option<u128>,
    popup: Option<(u128, usize)>,
    timeout: Option<MenuWatchdogTimeout>,
    escape: Option<(u128, usize, bool)>,
    end_menu: Option<bool>,
    cancel_posted: bool,
    cancel_received: bool,
    cancel_dispatched: Option<u128>,
    cancel_drained: bool,
}

#[derive(Clone, Copy)]
struct RightClickReceipt {
    tag: usize,
    target: HWND,
    point: POINT,
    downs: usize,
    ups: usize,
    matched: bool,
}

thread_local! {
    static MENU_SMOKE: Cell<Option<MenuSmoke>> = const { Cell::new(None) };
    static MENU_SMOKE_TICKET: Cell<usize> = const { Cell::new(0) };
    static MENU_SMOKE_RIGHT: Cell<Option<RightClickReceipt>> = const { Cell::new(None) };
}

// Observe removal from this UI thread's queue, including native modal pumps.
unsafe extern "system" fn observe_menu_right_click(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && matches!(w as u32, WM_RBUTTONDOWN | WM_RBUTTONUP) && l != 0 {
        let mouse = &*(l as *const MOUSEHOOKSTRUCT);
        MENU_SMOKE_RIGHT.with(|slot| {
            let Some(mut receipt) = slot.get().filter(|r| r.tag == mouse.dwExtraInfo) else { return; };
            receipt.matched &= receipt.target == mouse.hwnd
                && (receipt.point.x, receipt.point.y) == (mouse.pt.x, mouse.pt.y);
            if w as u32 == WM_RBUTTONDOWN {
                receipt.matched &= receipt.ups == 0;
                receipt.downs += 1;
            } else {
                receipt.matched &= receipt.downs == 1;
                receipt.ups += 1;
            }
            slot.set(Some(receipt));
        });
    }
    CallNextHookEx(null_mut(), code, w, l)
}

fn observe_menu_track(result: Option<i32>) {
    MENU_SMOKE.with(|slot| {
        let Some(mut fixture) = slot.get() else { return; };
        let elapsed = fixture.started.elapsed().as_millis();
        if let Some(command) = result {
            fixture.trace.track_returns += 1;
            fixture.trace.track_returned = Some((elapsed, command));
        } else {
            fixture.trace.track_calls += 1;
            fixture.trace.track_entered = Some(elapsed);
            fixture.trace.track_returned = None;
        }
        slot.set(Some(fixture));
    });
}

// Installed only while smoke owns the host window. Tag the fallback before
// posting it so an ended scenario cannot cancel the next real menu.
unsafe extern "system" fn menu_smoke_owner_proc(
    hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize,
) -> LRESULT {
    if msg == MENU_SMOKE_CANCEL {
        let same_menu = MENU_SMOKE.with(|slot| {
            let Some(mut fixture) = slot.get().filter(|f| f.ticket == w) else { return false; };
            fixture.trace.cancel_received = true;
            slot.set(Some(fixture));
            fixture.trace.track_entered.is_some() && fixture.trace.track_returned.is_none()
        });
        if same_menu { SendMessageW(hwnd, WM_CANCELMODE, 0, 0); }
        return 0;
    }
    if matches!(msg, WM_ENTERMENULOOP | WM_INITMENUPOPUP | WM_MENUSELECT | WM_CANCELMODE) {
        MENU_SMOKE.with(|slot| {
            if let Some(mut fixture) = slot.get() {
                let elapsed = fixture.started.elapsed().as_millis();
                match msg {
                    WM_ENTERMENULOOP => { fixture.trace.menu_loop_entered.get_or_insert(elapsed); }
                    WM_INITMENUPOPUP => {
                        fixture.trace.menu_initialized.get_or_insert(elapsed);
                        if matches!(fixture.mode, MenuSmokeMode::SelectHomeLayout(_)) && w != 0
                            && fixture.trace.track_entered.is_some() && fixture.trace.track_returned.is_none()
                        {
                            fixture.trace.layout_menu.get_or_insert(w);
                        }
                    }
                    WM_MENUSELECT => {
                        if matches!(fixture.mode, MenuSmokeMode::SelectHomeLayout(_)) {
                            let flags = (w >> 16) as u32 & 0xffff;
                            fixture.trace.layout_entry = (fixture.trace.layout_menu == Some(l as usize)
                                && fixture.trace.track_returned.is_none() && flags & MF_HILITE != 0
                                && flags & (MF_POPUP | MF_DISABLED | MF_GRAYED | MF_SEPARATOR | MF_MOUSESELECT) == 0)
                                .then_some(w as u16);
                        }
                    }
                    _ => fixture.trace.cancel_dispatched = Some(elapsed),
                }
                slot.set(Some(fixture));
            }
        });
    }
    DefSubclassProc(hwnd, msg, w, l)
}

unsafe fn count_thread_popup_menus() -> (usize, HWND) {
    let class = wide("#32768");
    let tid = GetCurrentThreadId();
    let mut menu = null_mut();
    let mut first = null_mut();
    let mut count = 0usize;
    loop {
        menu = FindWindowExW(null_mut(), menu, class.as_ptr(), null());
        if menu.is_null() {
            return (count, first);
        }
        if GetWindowThreadProcessId(menu, null_mut()) == tid && IsWindowVisible(menu) != 0 {
            if first.is_null() {
                first = menu;
            }
            count += 1;
        }
    }
}

unsafe extern "system" fn answer_menu_smoke(owner: HWND, _: u32, _: usize, _: u32) {
    MENU_SMOKE.with(|state| {
        let Some(mut fixture) = state.get() else { return; };
        fixture.trace.first_tick.get_or_insert_with(|| fixture.started.elapsed().as_millis());
        let (menu_count, menu) = count_thread_popup_menus();
        fixture.trace.peak_popups = fixture.trace.peak_popups.max(menu_count);
        let menu_visible = menu_count > 0;
        if menu_visible && !fixture.menu_seen {
            fixture.menu_seen = true;
            fixture.trace.popup = Some((fixture.started.elapsed().as_millis(), menu as usize));
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(menu, &mut rect) != 0 {
                fixture.menu_rect = [rect.left, rect.top, rect.right, rect.bottom];
            }
        }
        // The hosted mouse probe has a separate input deadline. Do not spend
        // the popup budget while no popup is active, including after Escape.
        if MENU_SMOKE_RIGHT.with(|slot| slot.get().is_some()) && !menu_visible
            && fixture.trace.track_calls == fixture.trace.track_returns
        {
            state.set(Some(fixture));
            return;
        }
        let fail_on_menu = fixture.mode == MenuSmokeMode::WatchdogOnly;
        match keyboard_menu::menu_watchdog_step(
            fixture.started.elapsed().as_millis(), fixture.trace.popup.map(|(ms, _)| ms),
            menu_visible, fixture.acted, fail_on_menu, fixture.mode.budget(),
        ) {
            MenuWatchdogStep::Timeout(reason) => {
                fixture.watchdog = true;
                fixture.trace.timeout = Some(reason);
                fixture.trace.end_menu = Some(EndMenu() != 0);
                fixture.trace.cancel_posted = PostMessageW(owner, MENU_SMOKE_CANCEL, fixture.ticket, 0) != 0;
                KillTimer(owner, MENU_SMOKE_TIMER);
                if !fixture.trace.cancel_posted && fixture.trace.end_menu == Some(false) {
                    state.set(Some(fixture));
                    SendMessageW(owner, WM_CANCELMODE, 0, 0);
                    return;
                }
            }
            MenuWatchdogStep::Act => match fixture.mode {
                MenuSmokeMode::Escape => {
                    let target = GetFocus();
                    let target = if target.is_null() { owner } else { target };
                    fixture.acted = PostMessageW(target, WM_KEYDOWN, VK_ESCAPE as usize, 0) != 0;
                    fixture.trace.escape_posts += usize::from(fixture.acted);
                    fixture.trace.escape = Some((fixture.started.elapsed().as_millis(), target as usize, fixture.acted));
                }
                MenuSmokeMode::SwitchForeground(other) => {
                    fixture.acted = SetForegroundWindow(other as HWND) != 0;
                }
                MenuSmokeMode::SelectLauncherPin => {
                    let target = GetFocus();
                    let target = if target.is_null() { owner } else { target };
                    if fixture.stage == 0 {
                        // Non-recent app menu: item 0 = 打开, item 1 = 固定位置 -> submenu item 0 = 固定到搜索框.
                        let ok = PostMessageW(target, WM_KEYDOWN, VK_DOWN as usize, 0) != 0
                            && PostMessageW(target, WM_KEYDOWN, VK_DOWN as usize, 0) != 0
                            && PostMessageW(target, WM_KEYDOWN, VK_RIGHT as usize, 0) != 0;
                        if ok {
                            fixture.stage = 1;
                        }
                    } else if menu_count >= 2 {
                        fixture.acted =
                            PostMessageW(target, WM_KEYDOWN, VK_RETURN as usize, 0) != 0;
                    }
                }
                MenuSmokeMode::SelectPanelPin { invalidate } => {
                    let target = GetFocus();
                    let target = if target.is_null() { owner } else { target };
                    if invalidate { enqueue(Event::Hide); }
                    fixture.acted = PostMessageW(target, WM_KEYDOWN, VK_DOWN as usize, 0) != 0
                        && PostMessageW(target, WM_KEYDOWN, VK_DOWN as usize, 0) != 0
                        && PostMessageW(target, WM_KEYDOWN, VK_RETURN as usize, 0) != 0;
                }
                MenuSmokeMode::SelectPickGrid => {
                    let target = GetFocus();
                    let target = if target.is_null() { owner } else { target };
                    fixture.acted = PostMessageW(target, WM_KEYDOWN, VK_DOWN as usize, 0) != 0
                        && PostMessageW(target, WM_KEYDOWN, VK_RETURN as usize, 0) != 0;
                }
                MenuSmokeMode::SelectHomeLayout(command) => {
                    let focus = GetFocus();
                    let target = if focus.is_null() { owner } else { focus };
                    let foreground = GetForegroundWindow();
                    let owned = menu_count == 1 && (foreground == owner || foreground == menu)
                        && (target == menu || GetAncestor(target, GA_ROOT) == owner);
                    if owned && fixture.stage > 0 && fixture.trace.layout_entry == Some(command) {
                        // Never send Enter to a guessed row: unrelated commands
                        // such as Paste may be next in the currently open menu.
                        fixture.acted = PostMessageW(target, WM_KEYDOWN, VK_RETURN as usize, 0) != 0;
                        if fixture.acted { fixture.trace.layout_enter = Some(command); }
                    } else if owned && fixture.trace.layout_menu.is_some() && fixture.stage < 6
                        && PostMessageW(target, WM_KEYDOWN, VK_DOWN as usize, 0) != 0
                    {
                        fixture.stage += 1;
                    }
                }
                MenuSmokeMode::FailAction => {
                    // Simulate a failing dismissal (acted stays false) so the monotonic
                    // post-popup budget must still terminate TrackPopupMenu via EndMenu().
                    fixture.acted = false;
                }
                MenuSmokeMode::WatchdogOnly => {}
            },
            MenuWatchdogStep::Wait => {}
        }
        state.set(Some(fixture));
    });
}

fn hover_tool(owner: HWND, control: HWND, text: *mut u16) -> TTTOOLINFOW {
    TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd: owner,
        uId: control as usize,
        lpszText: text,
        ..unsafe { std::mem::zeroed() }
    }
}

fn home_help_tool(owner: HWND, button: HWND) -> TTTOOLINFOW {
    TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND | TTF_TRACK | TTF_TRANSPARENT,
        hwnd: owner,
        uId: button as usize,
        ..unsafe { std::mem::zeroed() }
    }
}

impl App {
    unsafe fn new(h: HWND, test: bool, icon: *mut std::ffi::c_void) -> Option<Self> {
        let init = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_WIN95_CLASSES,
        };
        InitCommonControlsEx(&init);
        let title = ctl(h, "Static", "轻坞  /  QingDock", WS_VISIBLE | SS_NOPREFIX_CODE | 0x4000, 0, 0);
        let hint = ctl(h, "Static", "", WS_VISIBLE | 0x4000, 0, 0);
        let status = ctl(h, "Static", "", WS_VISIBLE | 0x4000, 0, 0);
        // A non-visible native label gives the edit a stable accessibility
        // name when the cue banner has been replaced by the user's search.
        let search_label = ctl(h, "Static", "搜索应用和操作", 0, 0, 0);
        let search = ctl(
            h,
            "Edit",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            0,
            SEARCH,
        );
        let edit = ctl(
            h,
            "Edit",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_WANTRETURN as u32,
            WS_EX_CLIENTEDGE,
            EDIT,
        );
        let list = ctl(
            h,
            "ListBox",
            "",
            WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32,
            0,
            LIST,
        );
        let text = ctl(
            h,
            "Edit",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_READONLY as u32,
            WS_EX_CLIENTEDGE,
            103,
        );
        send(
            search,
            0x1501,
            1,
            wide(HOME_SEARCH_CUE).as_ptr() as isize,
        );
        send(search, EM_LIMITTEXT, core::MAX_TEXT, 0);
        SetWindowSubclass(search, Some(launcher_edit_proc), 1, h as usize);
        send(edit, EM_LIMITTEXT, core::MAX_TEXT, 0);
        SetWindowSubclass(edit, Some(edit_ime_proc), 1, h as usize);
        let nav = [ctl(h, "Button", "‹ 返回搜索", WS_TABSTOP | BS_OWNERDRAW as u32, 0, NAV_HOME)];
        let more = ctl(h, "Button", "更多  ⋯", WS_TABSTOP | BS_OWNERDRAW as u32, 0, NAV_MORE);
        let preview_heading = ctl(h, "Static", "", 0, 0, 0);
        let preview_body = ctl(h, "Static", "", SS_NOPREFIX_CODE, 0, 0);
        let preview_open = ctl(h, "Button", "进入应用", WS_TABSTOP | BS_OWNERDRAW as u32, 0, NAV_INLINE_OPEN);
        let preview_thumbnail = ctl(h, "Static", "本地图片缩略图", 0x000d, 0, NAV_THUMBNAIL);
        let buttons = [
            (DO, "执行"),
            (COPY, "复制"),
            (SAVE, "保存"),
            (CANCEL, "取消"),
            (SESSION, "会话"),
            (PIN, "固定 / 取消"),
        ]
        .map(|(id, name)| ctl(h, "Button", name, WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32, 0, id));
        let plugin_import_button = ctl(h, "Button", "导入插件", WS_TABSTOP | BS_OWNERDRAW as u32,
            0, NAV_PLUGIN_IMPORT);
        let plugin_settings_button = ctl(h, "Button", "插件设置", WS_TABSTOP | BS_OWNERDRAW as u32,
            0, NAV_PLUGIN_SETTINGS);
        let plugin_visibility_buttons = [NAV_PLUGIN_HOME_VISIBILITY, NAV_PLUGIN_PANEL_VISIBILITY]
            .map(|id| ctl(h, "Button", "", WS_TABSTOP | BS_OWNERDRAW as u32, 0, id));
        let results = Results::new(h, RESULTS);
        // Append to the native Tab order after all existing controls.
        let home_help_name = format!("{HOME_HELP_TITLE}。{}", HOME_HELP_TEXT.replace("\r\n", " "));
        let home_help = ctl(h, "Button", &home_help_name,
            WS_TABSTOP | (BS_OWNERDRAW | BS_NOTIFY) as u32, 0, NAV_HOME_HELP);
        let home_empty = ctl(h, "Static", "", SS_CENTER | SS_NOPREFIX_CODE, 0, 0);
        let home_object_chip = ctl(h, "Static", "", SS_NOPREFIX_CODE | SS_CENTERIMAGE_CODE
            | windows_sys::Win32::System::SystemServices::SS_ENDELLIPSIS, 0, 0);
        let home_object_clear = ctl(h, "Button", "清除对象", WS_TABSTOP | BS_OWNERDRAW as u32,
            0, NAV_CLEAR_INPUT);
        let home_search_clear = ctl(h, "Button", "清空搜索", WS_TABSTOP | BS_OWNERDRAW as u32,
            0, NAV_CLEAR_SEARCH);
        let home_layout_buttons = HOME_LAYOUT_CHOICES.map(|(id, _, label, _)| {
            ctl(h, "Button", label, WS_TABSTOP | BS_OWNERDRAW as u32, 0, id)
        });
        if [title, hint, status, search_label, search, edit, list, text, results.hwnd(), preview_heading, preview_body, preview_open, preview_thumbnail]
            .into_iter()
            .chain(nav)
            .chain([more, home_help, home_empty, home_object_chip, home_object_clear, home_search_clear, plugin_import_button, plugin_settings_button])
            .chain(home_layout_buttons)
            .chain(buttons)
            .chain(plugin_visibility_buttons)
            .any(|x| x.is_null())
        {
            return None;
        }
        // Native dialog navigation follows the sibling Z order. Put Home's
        // results right after its search edit without moving the other controls.
        SetWindowPos(results.hwnd(), search, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let tooltip = CreateWindowExW(
            WS_EX_TOPMOST, wide("tooltips_class32").as_ptr(), null(),
            WS_POPUP | TTS_ALWAYSTIP as u32, CW_USEDEFAULT, CW_USEDEFAULT,
            CW_USEDEFAULT, CW_USEDEFAULT, h, null_mut(), GetModuleHandleW(null()), null(),
        );
        let mut tooltip_text = Vec::new();
        let mut more_tooltip_text = [wide(HOME_MORE_TOOLTIP), wide(PICK_MORE_TOOLTIP)];
        if !tooltip.is_null() {
            let tool = hover_tool(h, more, more_tooltip_text[0].as_mut_ptr());
            send(tooltip, TTM_ADDTOOLW, 0, &tool as *const TTTOOLINFOW as isize);
            for (control, label) in [
                (search, "搜索名称、缩写、全拼或双拼；PageUp / PageDown 翻页，Enter 打开"),
                (home_layout_buttons[0], "切换到列表布局"),
                (home_layout_buttons[1], "切换到聚合布局"),
                (home_help, "方向键选择 · Enter 打开 · Ctrl+V 粘贴 · 右键更多 · 窗外收起"),
                (list, "Enter 执行；右键查看可用操作"),
                (buttons[5], "固定或取消固定到超级面板；F2 也可切换"),
            ] {
                let mut text = wide(label);
                let tool = hover_tool(h, control, text.as_mut_ptr());
                send(tooltip, TTM_ADDTOOLW, 0, &tool as *const TTTOOLINFOW as isize);
                tooltip_text.push(text);
            }
        }
        // Keep the keyboard tracking tool separate from the existing hover tools.
        let mut home_help_tip = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE, wide("tooltips_class32").as_ptr(), null(),
            WS_POPUP | TTS_ALWAYSTIP as u32, CW_USEDEFAULT, CW_USEDEFAULT,
            CW_USEDEFAULT, CW_USEDEFAULT, h, null_mut(), GetModuleHandleW(null()), null(),
        );
        if !home_help_tip.is_null() {
            let mut text = wide(HOME_HELP_TEXT);
            let mut tool = home_help_tool(h, home_help);
            tool.lpszText = text.as_mut_ptr();
            if send(home_help_tip, TTM_ADDTOOLW, 0, &tool as *const TTTOOLINFOW as isize) == 0 {
                DestroyWindow(home_help_tip);
                home_help_tip = null_mut();
            } else {
                tooltip_text.push(text);
            }
        }
        let exe = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let dir = if exe.join("portable.flag").is_file() {
            exe.clone()
        } else {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| exe.clone())
                .join("QingDock")
        };
        let app_history = if test {
            AppHistory::default()
        } else {
            std::fs::File::open(dir.join("app-history.json"))
                .ok()
                .and_then(AppHistory::read)
                .unwrap_or_default()
        };
        let (tx, rx) = mpsc::channel();
        let mut s = Self {
            h,
            font: null_mut(),
            icon,
            dpi: 0,
            title,
            hint,
            status,
            home_feedback: RefCell::new(String::new()),
            search,
            edit,
            list,
            results,
            icons: app_icons::IconCache::new(h),
            scroll_fixture_icons: false,
            items_view: None,
            items_pick_session: None,
            grouped_arrow_navigation: false,
            home_keyboard_choice: None,
            suppress_context_keyup: None,
            pick_click: PickClick::default(),
            pick_context_click: PickClick::default(),
            pick_grid: None,
            pick_generation: 0,
            pick_session: 0,
            pick_origin: None,
            pick_retry_focus: None,
            text,
            nav,
            more,
            home_layout_buttons,
            home_help,
            home_empty,
            home_object_chip,
            home_object_clear,
            home_search_clear,
            home_help_tip,
            home_help_visible: Cell::new(false),
            preview_heading,
            preview_body,
            preview_open,
            preview_thumbnail,
            preview_shown: false,
            system_preview: None,
            system_preview_fixture: None,
            launcher_object: HostInput::None,
            launcher_draft: None,
            home_clear_undo: None,
            paste_busy: false,
            object_copy_busy: false,
            local_reveal_busy: false,
            paste_target: None,
            selection_object: HostInput::None,
            tooltip,
            _tooltip_text: tooltip_text,
            more_tooltip_text,
            app_history,
            launcher_history_dirty: false,
            buttons,
            view: View::Home,
            settings_panel: None,
            settings_home_layout: None,
            command_home_return: None,
            plugins_return_to_settings: false,
            parked_host_settings: None,
            plugin_settings_drafts: [None, None],
            plugin_import_button,
            plugin_import_open: false,
            plugin_import_fixture: None,
            plugin_import_seq: 0,
            plugin_import_job: None,
            plugin_import_pending: None,
            plugin_import_test_gate: None,
            plugin_import_last_bench: None,
            plugin_settings_button,
            plugin_visibility_buttons,
            main_placement: None,
            panel_reanchor: false,
            panel_trigger_anchor: None,
            panel_anchor: None,
            pick_refresh_pending: Cell::new(None),
            panel_fallback_source: 0,
            panel_press_ticket: 0,
            selection_input: String::new(),
            selection_error: None,
            selection_item_kinds: Vec::new(),
            log: String::new(),
            process_output: None,
            log_process: None,
            translation_output: TranslationOutput::default(),
            conv: Conversation::default(),
            recent: Recent::default(),
            items: vec![],
            settings: Settings::default(),
            hotkeys: Hotkeys::default(),
            mouse_registration_issue: None,
            side_test_until: None,
            side_test_notice: None,
            registry: Registry::default(),
            catalog_revision: 0,
            url_consent: None,
            url_commit_ready: false,
            url_check: None,
            url_fingerprint: None,
            url_smoke_launches: 0,
            pins: Pins::default(),
            config: dir.join("config.json"),
            config_revision: None,
            exe,
            apps: vec![],
            index_gen: 0,
            index_scan_at: None,
            rx,
            bridge: Bridge {
                tx,
                hwnd: h as usize,
            },
            busy: None,
            next: 0,
            selection_read: None,
            output_pending: false,
            quit: false,
            test,
            result_reflow_opens: None,
        };
        if !test {
            s.reload(false);
            s.tray(true);
        } else {
            let root = std::env::temp_dir().join("QingDock-CI-Empty");
            s.registry = Registry::load(&s.settings, &root, &root);
        }
        s.switch(View::Home);
        Some(s)
    }

    fn status(&self, s: &str) {
        if self.view == View::Home {
            *self.home_feedback.borrow_mut() = s.into();
            self.update_home_status();
            return;
        }
        set(self.status, s);
        if self.view == View::Pick {
            let want = !s.trim().is_empty();
            let was = unsafe { IsWindowVisible(self.status) != 0 };
            if want != was {
                if self.pick_click.is_pressed() || self.pick_context_click.is_pressed() {
                    // Defer height changes while a row is held so WM_SIZE cannot
                    // shift coordinates or cancel the pending mouse release.
                    self.pick_refresh_pending.set(Some(self.pick_session));
                } else {
                    show(self.status, want);
                    if self.pick_grid.is_some() {
                        enqueue(Event::PickLayoutRefresh);
                    } else if self.main_placement.is_some() {
                        self.resize_pick_popup_inplace();
                    }
                }
            }
        }
    }

    fn update_home_status(&self) {
        let feedback = self.home_feedback.borrow();
        let warning = self.hotkey_registration_issue().or(self.mouse_registration_issue);
        let text = match warning {
            Some(warning) if feedback.trim().is_empty() || feedback.as_str() == warning => warning.into(),
            Some(warning) => format!("{warning}  ·  {feedback}"),
            None => feedback.trim().to_owned(),
        };
        set(self.status, &text);
        // Keep the result viewport stable when an operation reports new feedback.
        show(self.status, !text.is_empty());
    }

    fn update_more_control(&self, view: View) {
        let caption = match view {
            View::Home => "轻坞 ▾",
            View::Pick => "菜单",
            _ => "更多  ⋯",
        };
        if get(self.more) == caption { return; }
        set(self.more, caption);
        if !self.tooltip.is_null() {
            let text = &self.more_tooltip_text[usize::from(view == View::Pick)];
            let tool = hover_tool(self.h, self.more, text.as_ptr().cast_mut());
            send(self.tooltip, TTM_POP, 0, 0);
            send(self.tooltip, TTM_UPDATETIPTEXTW, 0, &tool as *const TTTOOLINFOW as isize);
        }
    }

    fn position_home_help(&self) {
        unsafe {
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(self.home_help, &mut rect) != 0 {
                let x = rect.left + (rect.right - rect.left) / 2;
                let point = x as u16 as u32 | ((rect.bottom as u16 as u32) << 16);
                send(self.home_help_tip, TTM_TRACKPOSITION, 0, point as isize);
            }
        }
    }

    fn show_focused_home_help(&self, requested: bool) {
        let visible = requested && self.view == View::Home && unsafe {
            GetFocus() == self.home_help && GetForegroundWindow() == self.h
                && IsWindowVisible(self.home_help) != 0
        };
        if self.home_help_tip.is_null() || self.home_help_visible.replace(visible) == visible {
            return;
        }
        if visible {
            send(self.tooltip, TTM_ACTIVATE, 0, 0);
            self.position_home_help();
        }
        let tool = home_help_tool(self.h, self.home_help);
        send(self.home_help_tip, TTM_TRACKACTIVATE, usize::from(visible), &tool as *const TTTOOLINFOW as isize);
        if !visible {
            send(self.tooltip, TTM_ACTIVATE, 1, 0);
        }
    }

    fn flush_pending_pick_refresh(&mut self) {
        let Some(session) = self.pick_refresh_pending.get() else {
            return;
        };
        if self.view != View::Pick || self.pick_session != session {
            self.pick_refresh_pending.set(None);
            return;
        }
        if self.pick_click.is_pressed() || self.pick_context_click.is_pressed() {
            return;
        }
        self.pick_refresh_pending.set(None);
        if unsafe { IsWindowVisible(self.h) } != 0 {
            self.refresh_pick();
        }
    }

    fn pick_has_status(&self) -> bool {
        !get(self.status).trim().is_empty()
    }

    fn pick_layout_input(&self, dpi: u32) -> PanelLayoutInput {
        let has_hint = self.items.is_empty()
            || self.pick_grid_fallback()
            || (self.selection_error.is_some()
                && self.selection_object.kind() == InputKind::None
                && self.selection_input.trim().is_empty());
        PanelLayoutInput {
            dpi,
            item_count: self.items.len(),
            has_hint,
            has_copy: self.selection_error.is_none() && !self.selection_input.trim().is_empty(),
            has_status: self.pick_has_status(),
        }
    }

    fn layout_pick(&self) -> bool {
        unsafe {
            let d = GetDpiForWindow(self.h).max(96);
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(self.h, &mut r);
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            let input = self.pick_layout_input(d);
            let layout = selection_panel::compute_pick_layout(input, Some((w, h)), self.pick_grid.as_ref().map(|grid| &grid.plan));
            let place = |hw, rect: LayoutRect| {
                if rect.height > 0 {
                    MoveWindow(hw, rect.x, rect.y, rect.width, rect.height, 1);
                }
            };
            let place_optional = |hw, rect: LayoutRect, wanted: bool| {
                if wanted && rect.height > 0 {
                    show(hw, true);
                    MoveWindow(hw, rect.x, rect.y, rect.width, rect.height, 1);
                } else {
                    show(hw, false);
                }
            };
            place(self.title, layout.title);
            place(self.more, layout.more);
            place_optional(self.hint, layout.hint, input.has_hint);
            if let Some(grid) = &self.pick_grid {
                if MoveWindow(grid.window, layout.list.x, layout.list.y, grid.width, grid.height, 0) == 0 {
                    return false;
                }
                show(grid.window, true);
                show(self.list, false);
            } else {
                place_optional(self.list, layout.list, input.item_count > 0);
            }
            place(self.buttons[1], layout.copy);
            place(self.buttons[5], layout.pin);
            place_optional(self.status, layout.status, input.has_status);
            launcher_theme::search_frame(RECT { left: 0, top: 0, right: 0, bottom: 0 }, self.edit);
            launcher_theme::invalidate(self.h);
        }
        true
    }

    fn resize_pick_popup_inplace(&self) {
        if self.view != View::Pick || self.main_placement.is_none() {
            return;
        }
        unsafe {
            let mut current: RECT = std::mem::zeroed();
            if GetWindowRect(self.h, &mut current) == 0 {
                return;
            }
            let (ax, ay, cursor) = self.panel_anchor.unwrap_or((current.left, current.top, false));
            let mut point = POINT { x: ax, y: ay };
            let work = monitor_work(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST));
            if cursor {
                point.x = point.x.saturating_add(12);
                point.y = point.y.saturating_add(14);
            }
            let dpi = GetDpiForWindow(self.h).max(96);
            let layout = selection_panel::compute_layout(self.pick_layout_input(dpi), None);
            let wanted = RECT {
                left: point.x,
                top: point.y,
                right: point.x.saturating_add(layout.window_width),
                bottom: point.y.saturating_add(layout.window_height),
            };
            let (x, y, w, h) = fit_rect(wanted, work);
            if (x, y, x + w, y + h) != (current.left, current.top, current.right, current.bottom) {
                SetWindowPos(self.h, null_mut(), x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED);
            }
        }
        self.layout_pick();
    }

    fn controls(&self) -> impl Iterator<Item = HWND> {
        [
            self.title,
            self.hint,
            self.status,
            self.search,
            self.edit,
            self.list,
            self.results.hwnd(),
            self.text,
        ]
        .into_iter()
        .chain(self.nav)
        .chain([self.more, self.home_help, self.home_empty, self.home_object_chip,
            self.home_object_clear, self.home_search_clear, self.preview_heading, self.preview_body, self.preview_open,
            self.preview_thumbnail, self.plugin_import_button, self.plugin_settings_button])
        .chain(self.home_layout_buttons)
        .chain(self.plugin_visibility_buttons)
        .chain(self.buttons)
    }
    fn layout(&mut self) {
        unsafe {
            let d = GetDpiForWindow(self.h).max(96);
            let dpi_changed = d != self.dpi;
            if dpi_changed {
                self.clear_pick_grid();
                let font = CreateFontW(
                    -(15 * d as i32 / 96),
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    0,
                    0,
                    5,
                    0,
                    wide("Microsoft YaHei UI").as_ptr(),
                );
                if !font.is_null() {
                    for h in self.controls() {
                        send(h, WM_SETFONT, font as usize, 1);
                    }
                    if !self.font.is_null() {
                        DeleteObject(self.font);
                    }
                    self.font = font;
                }
                let row = (selection_panel::PANEL_ROW_HEIGHT_DIP as u32 * d / 96).max(1);
                send(self.list, LB_SETITEMHEIGHT, 0, row as isize);
                send(self.home_help_tip, TTM_SETMAXTIPWIDTH, 0, (320 * d / 96) as isize);
                self.dpi = d;
            }
            let px = |a: i32| a * d as i32 / 96;
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(self.h, &mut r);
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            let gutter = px(16);
            let width = (w - gutter * 2).max(1);
            let mv = |hw, y, hgt| {
                MoveWindow(hw, gutter, px(y), width, px(hgt), 1);
            };
            if self.view == View::Pick {
                if let Some(grid) = &self.pick_grid {
                    let input = self.pick_layout_input(d);
                    let layout = selection_panel::compute_pick_layout(input, Some((w, h)), Some(&grid.plan));
                    if grid.dpi != d || layout.list.width < grid.width || layout.list.height < grid.height
                        || (input.has_status && layout.status.height == 0)
                        || !self.pick_grid_on_work_area(grid)
                    {
                        self.clear_pick_grid();
                        self.set_pick_hint();
                        self.panel_size();
                    }
                } else if dpi_changed && self.pick_grid_fallback() {
                    self.set_pick_hint();
                    self.panel_size();
                }
                if !self.layout_pick() {
                    self.clear_pick_grid();
                    self.set_pick_hint();
                    self.panel_size();
                    self.layout_pick();
                }
                return;
            }
            if self.view == View::Home {
                let more_width = px(80).min(width / 3);
                let header_width = (width - more_width - px(18)).max(1);
                let layout_strip = launcher_theme::home_layout_strip_width(header_width, d);
                let search_width = header_width - layout_strip;
                if layout_strip != 0 {
                    let left = gutter + width - more_width - layout_strip;
                    for (index, button) in self.home_layout_buttons.into_iter().enumerate() {
                        MoveWindow(button, left + index as i32 * px(32), px(15), px(32), px(41), 1);
                    }
                }
                self.update_home_layout_buttons(layout_strip != 0);
                let object = self.launcher_draft.is_some();
                let start = gutter + px(8);
                let mut summary_width = 0;
                if object {
                    let gap = px(6).min(search_width / 12);
                    let chip = px(160).min(search_width / 3);
                    let clear = px(76).min(search_width / 3);
                    MoveWindow(self.home_object_chip, start, px(23), chip, px(31), 1);
                    MoveWindow(self.home_object_clear, start + chip + gap, px(23), clear, px(31), 1);
                    summary_width = chip + clear + 2 * gap;
                }
                for control in [self.home_object_chip, self.home_object_clear] {
                    if (GetWindowLongW(control, GWL_STYLE) as u32 & WS_VISIBLE != 0) != object {
                        show(control, object);
                    }
                }
                let available = (search_width - summary_width).max(1);
                let (edit_width, clear_width) = launcher_theme::search_clear_widths(available, d);
                MoveWindow(self.search, start + summary_width, px(23), edit_width, px(31), 1);
                MoveWindow(self.home_search_clear, start + search_width - clear_width, px(23),
                    clear_width, px(31), 1);
                windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    self.home_search_clear, i32::from(clear_width > 0));
                self.update_home_search_clear();
                MoveWindow(self.more, gutter + width - more_width, px(15), more_width, px(41), 1);
                let help_width = px(26).min(width);
                MoveWindow(self.home_help, gutter + width - help_width, px(67), help_width, px(25), 1);
                MoveWindow(self.hint, gutter + px(2), px(70),
                    (width - help_width - px(8)).max(1), px(22), 1);
                if self.home_help_visible.get() { self.position_home_help(); }
                let results_hwnd = self.results.hwnd();
                let results_top = px(96);
                let available = (h - px(128)).max(1);
                let with_preview = (available - px(116)).max(1);
                let measurement_height = if object || !self.preview_shown { available } else { with_preview };
                let mut current: RECT = std::mem::zeroed();
                GetWindowRect(results_hwnd, &mut current);
                let width_changed = current.right - current.left != width;
                let mode = self.settings.result_layout;
                let reflow = dpi_changed
                    || self.results.mode() != mode
                    || (mode == ResultLayout::Grouped && width_changed);
                let selected = usize::try_from(self.results.selected()).ok();
                let anchor = reflow
                    .then(|| self.results.first_visible())
                    .and_then(|row| {
                        self.results
                            .visible_bounds(row)
                            .map(|bounds| (row, bounds.top))
                    });
                let keep_selected_visible = reflow
                    && selected.is_some_and(|row| self.results.visible_bounds(row).is_some());
                // Measure a new mode in the available viewport, even if the
                // old mode was already compact at this same width.
                if width_changed || (reflow && self.preview_shown
                    && current.bottom - current.top < measurement_height)
                {
                    MoveWindow(results_hwnd, gutter, results_top, width, measurement_height, 0);
                }
                if self.results.layout(width, self.settings.result_layout) {
                    // The native view can retain old positions when its column
                    // count or mode changes. Reinsert the same ranked candidates,
                    // then restore the viewport after positioning.
                    self.results.reset_with_reveal(
                        self.items.iter().map(|(label, _)| label.as_str()),
                        selected,
                        false,
                    );
                }
                // Reserve two native row heights for a scrollable object list so
                // a partially visible row cannot consume the whole viewport.
                let row_reserve = if object && self.results.count() != 0 {
                    let minimum = px(if mode == ResultLayout::List { 27 } else { 84 });
                    let row_height = self.results.bounds(0)
                        .map_or(minimum, |bounds| (bounds.bottom - bounds.top).max(minimum));
                    let rows = if self.results.count() == 1 { 1 } else { 2 };
                    row_height * rows + px(8)
                } else {
                    0
                };
                let show_preview = self.preview_shown && with_preview >= row_reserve;
                let max_results_height = if show_preview { with_preview } else { available };
                MoveWindow(self.home_empty, gutter, results_top + (max_results_height - px(22)).max(0) / 2,
                    width, px(22), 1);
                let content_bottom = show_preview.then(|| self.results.short_content_bottom()).flatten();
                let results_height = content_bottom
                    .map(|bottom| bottom.saturating_add(px(8)).min(max_results_height))
                    .unwrap_or(max_results_height);
                MoveWindow(results_hwnd, gutter, results_top, width, results_height, 1);
                // A compact view already shows the whole set. The old pixel
                // offset can move the new tiles after measuring the preview.
                if !content_bottom.is_some_and(|bottom| bottom <= results_height) {
                    if let Some((row, top)) = anchor {
                        self.results.restore_viewport(row, top);
                    }
                    if keep_selected_visible {
                        if let Some(row) = selected {
                            self.results.reveal_row(row);
                        }
                    }
                }
                if object && !show_preview && results_height < row_reserve
                    && (reflow || current.bottom - current.top != results_height)
                {
                    // The work area can force us below two rows even with the
                    // preview hidden. Align a visible row without selecting it.
                    let row = selected.filter(|&row| self.results.visible_bounds(row).is_some())
                        .unwrap_or_else(|| self.results.first_visible());
                    self.results.reveal_row(row);
                }
                let has_thumbnail = show_preview && self.launcher_object.as_image().is_some()
                    && INLINE_THUMBNAIL.with(|thumb| thumb.borrow().is_some());
                if show_preview {
                    let top = results_top + results_height + px(7);
                    MoveWindow(self.preview_heading, gutter + px(2), top + px(6), width - px(108), px(23), 1);
                    MoveWindow(self.preview_open, gutter + width - px(98), top, px(98), px(29), 1);
                    let thumbnail = if has_thumbnail { px(132) } else { 0 };
                    MoveWindow(self.preview_body, gutter + px(2), top + px(37), (width - px(4) - thumbnail).max(1), px(72), 1);
                    if has_thumbnail {
                        MoveWindow(self.preview_thumbnail, gutter + width - thumbnail + px(4), top + px(33),
                            thumbnail - px(4), px(77), 1);
                    }
                }
                self.show_inline_preview(show_preview, has_thumbnail);
                if reflow {
                    self.request_visible_icons();
                }
                self.refresh_result_icons(false);
                MoveWindow(self.status, gutter + px(2), h - px(28), width, px(22), 1);
                let frame = RECT {
                    left: gutter,
                    top: px(15),
                    right: gutter + search_width + px(14),
                    bottom: px(56),
                };
                launcher_theme::search_frame(frame, self.search);
                launcher_theme::invalidate(self.h);
                return;
            }
            MoveWindow(self.nav[0], gutter, px(10), px(110), px(31), 1);
            let more_width = px(92).min(width / 3);
            MoveWindow(self.title, gutter + px(126), px(15),
                (width - px(126) - more_width - px(8)).max(1), px(24), 1);
            MoveWindow(self.more, gutter + width - more_width, px(10), more_width, px(31), 1);
            if self.view == View::Settings {
                if let Some(panel) = &mut self.settings_panel {
                    panel.set_bounds(0, px(46), w, (h - px(46)).max(1));
                }
                return;
            }
            mv(self.hint, 54, 27);
            mv(self.search, 111, 32);
            mv(self.edit, 82, 82);
            let top = if matches!(self.view, View::Log | View::Translation | View::Plugins | View::Quick) {
                82
            } else {
                172
            };
            let main = (h - px(top) - px(66)).max(1);
            if self.view == View::Plugins {
                let sidebar = (width / 3).max(px(144)).min(width / 2);
                MoveWindow(self.list, gutter, px(top), sidebar, main, 1);
                let details_x = gutter + sidebar + px(10);
                let details_width = (width - sidebar - px(10)).max(1);
                let button_width = ((details_width - px(8)) / 2).clamp(1, px(140));
                for (i, button) in self.plugin_visibility_buttons.into_iter().enumerate() {
                    MoveWindow(button, details_x + i as i32 * (button_width + px(8)), px(top),
                        button_width, px(28), 1);
                }
                MoveWindow(self.text, details_x, px(top + 36), details_width, (main - px(36)).max(1), 1);
            } else {
                MoveWindow(self.list, gutter, px(top), width, main, 1);
                MoveWindow(self.text, gutter, px(top), width, main, 1);
            }
            let step = (width / self.buttons.len() as i32).min(px(115));
            if self.view == View::Plugins {
                MoveWindow(self.plugin_import_button, gutter + step * 3, h - px(60),
                    (step - px(7)).max(1), px(30), 1);
                MoveWindow(self.plugin_settings_button, gutter + step * 4, h - px(60),
                    (step * 2 - px(7)).max(1), px(30), 1);
            }
            for (i, hw) in self.buttons.iter().enumerate() {
                MoveWindow(
                    *hw,
                    gutter + step * i as i32,
                    h - px(60),
                    (step - px(7)).max(1),
                    px(30),
                    1,
                );
            }
            MoveWindow(self.status, gutter, h - px(26), width, px(22), 1);
        }
    }
    fn reveal(&mut self) {
        self.suppress_context_keyup = None;
        if self.view == View::Pick {
            self.reveal_pick();
            return;
        }
        unsafe {
            if IsIconic(self.h) != 0 {
                ShowWindow(self.h, SW_RESTORE);
            } else {
                ShowWindow(self.h, SW_SHOW);
            }
            if IsZoomed(self.h) == 0 {
                let mut r: RECT = std::mem::zeroed();
                if GetWindowRect(self.h, &mut r) != 0 {
                    let work = monitor_work(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST));
                    let (x, y, width, height) = fit_rect(r, work);
                    if (x, y, width, height) != (r.left, r.top, r.right - r.left, r.bottom - r.top)
                    {
                        SetWindowPos(
                            self.h,
                            null_mut(),
                            x,
                            y,
                            width,
                            height,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            SetForegroundWindow(self.h);
        }
        if self.view == View::Home { self.refresh_inline_preview(); }
        self.request_visible_icons();
        self.focus();
    }
    fn pick_is_passive(&self) -> bool {
        unsafe { GetWindowLongW(self.h, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0 }
    }

    fn set_pick_passive(&self, passive: bool) {
        unsafe {
            let style = GetWindowLongW(self.h, GWL_EXSTYLE) as u32;
            let next = if passive { style | WS_EX_NOACTIVATE } else { style & !WS_EX_NOACTIVATE };
            if style != next {
                SetWindowLongW(self.h, GWL_EXSTYLE, next as i32);
                SetWindowPos(self.h, null_mut(), 0, 0, 0, 0,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED);
            }
        }
    }

    fn pick_retry_source_changed(&self, foreground: HWND) -> bool {
        self.pick_retry_focus.is_some_and(|focused| {
            !self.pick_is_passive() || self.pick_origin.and_then(PickOrigin::target) != Some(foreground)
                || native::focused_window(foreground) as usize != focused
        })
    }

    fn reveal_pick(&mut self) {
        unsafe {
            let source = GetForegroundWindow();
            let passive = self.pick_is_passive();
            if self.pick_retry_source_changed(source)
                || (passive && self.pick_origin.and_then(PickOrigin::target) != Some(source))
            {
                self.dismiss();
                return;
            }
            let shown = SetWindowPos(self.h, HWND_TOPMOST, 0, 0, 0, 0,
                SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            if passive {
                if shown != 0 && GetForegroundWindow() == source
                    && !self.pick_retry_source_changed(source)
                {
                    self.watch_unfocused_pick(source);
                } else {
                    self.dismiss();
                }
                return;
            }
            SetForegroundWindow(self.h);
            if GetForegroundWindow() == self.h {
                self.stop_pick_watch();
                self.focus();
            } else {
                self.watch_unfocused_pick(source);
            }
        }
    }
    fn watch_unfocused_pick(&mut self, source: HWND) {
        self.panel_fallback_source = source as usize;
        self.panel_press_ticket = self.panel_press_ticket.wrapping_add(1).max(1);
        mouse::watch_panel_press(self.panel_press_ticket);
        let timer = unsafe { SetTimer(self.h, PICK_VISIBILITY_TIMER, 100, None) };
        if timer == 0 && self.pick_retry_focus.is_some() {
            self.dismiss();
        }
    }
    fn stop_pick_watch(&mut self) {
        self.panel_fallback_source = 0;
        mouse::watch_panel_press(0);
        // Ignore queued clicks after a dismissal, view switch or new panel.
        self.panel_press_ticket = self.panel_press_ticket.wrapping_add(1);
        unsafe { KillTimer(self.h, PICK_VISIBILITY_TIMER); }
    }
    fn dismiss_on_pick_press(&mut self, ticket: usize, point: Option<(i32, i32)>) {
        let Some((x, y)) = point else { return; };
        if ticket == 0 || ticket != self.panel_press_ticket || self.view != View::Pick {
            return;
        }
        unsafe {
            let foreground = GetForegroundWindow();
            let mut bounds: RECT = std::mem::zeroed();
            if IsWindowVisible(self.h) != 0 && foreground != self.h
                && GetWindowRect(self.h, &mut bounds) != 0
                && (x < bounds.left || x >= bounds.right || y < bounds.top || y >= bounds.bottom)
            {
                // This is an outside click, not Escape: never activate a
                // different window or try to restore the original focus.
                self.dismiss();
            }
        }
    }
    fn clear_pick_window_state(&mut self) {
        self.clear_pick_grid();
        self.pick_retry_focus = None;
        self.stop_pick_watch();
        self.set_pick_passive(false);
        self.panel_anchor = None;
        self.pick_refresh_pending.set(None);
        self.invalidate_pick_click();
        unsafe {
            SetWindowPos(self.h, HWND_NOTOPMOST, 0, 0, 0, 0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
        }
    }
    fn check_pick_visibility(&mut self) {
        if self.view != View::Pick || unsafe { IsWindowVisible(self.h) } == 0 {
            self.clear_pick_window_state();
            return;
        }
        let foreground = unsafe { GetForegroundWindow() };
        if self.pick_retry_source_changed(foreground) {
            self.dismiss();
            return;
        }
        let current = foreground as usize;
        if current == self.h as usize {
            self.stop_pick_watch();
        } else if current != 0 && current != self.panel_fallback_source {
            self.dismiss();
        }
    }
    fn panel_size(&mut self) {
        unsafe {
            let entering = self.main_placement.is_none();
            let reanchor = entering || std::mem::take(&mut self.panel_reanchor);
            let mut current: RECT = std::mem::zeroed();
            if GetWindowRect(self.h, &mut current) == 0 {
                return;
            }
            let mut point = POINT { x: current.left, y: current.top };
            if entering {
                let mut original: WINDOWPLACEMENT = std::mem::zeroed();
                original.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                if GetWindowPlacement(self.h, &mut original) != 0 {
                    self.main_placement = Some(original);
                } else {
                    return;
                }
                if IsZoomed(self.h) != 0 || IsIconic(self.h) != 0 {
                    ShowWindow(self.h, if self.pick_is_passive() { SW_SHOWNOACTIVATE } else { SW_RESTORE });
                }
                let style = GetWindowLongW(self.h, GWL_STYLE) as u32;
                SetWindowLongW(self.h, GWL_STYLE, ((style & !WS_OVERLAPPEDWINDOW) | WS_POPUP | WS_BORDER) as i32);
            }
            let cursor = if reanchor {
                let has_cursor = if let Some((x, y)) = self.panel_trigger_anchor.take() {
                    point = POINT { x, y };
                    true
                } else {
                    GetCursorPos(&mut point) != 0
                };
                self.panel_anchor = Some((point.x, point.y, has_cursor));
                has_cursor
            } else if let Some((x, y, has_cursor)) = self.panel_anchor {
                point = POINT { x, y };
                has_cursor
            } else {
                false
            };
            let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
            let work = monitor_work(monitor);
            if cursor {
                point.x = point.x.saturating_add(12);
                point.y = point.y.saturating_add(14);
            }
            let dpi = GetDpiForWindow(self.h).max(96);
            let layout = selection_panel::compute_pick_layout(self.pick_layout_input(dpi), None, self.pick_grid.as_ref().map(|grid| &grid.plan));
            let wanted = RECT { left: point.x, top: point.y,
                right: point.x.saturating_add(layout.window_width), bottom: point.y.saturating_add(layout.window_height) };
            let (x, y, w, h) = fit_rect(wanted, work);
            if entering || (x, y, x + w, y + h) != (current.left, current.top, current.right, current.bottom) {
                SetWindowPos(self.h, null_mut(), x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED);
            }
        }
    }
    fn restore_main_size(&mut self) {
        if self.main_placement.is_some() || self.panel_fallback_source != 0 || self.pick_is_passive() {
            self.clear_pick_window_state();
        }
        let Some(original) = self.main_placement.take() else { return; };
        unsafe {
            let style = GetWindowLongW(self.h, GWL_STYLE) as u32;
            SetWindowLongW(self.h, GWL_STYLE, ((style & !(WS_POPUP | WS_BORDER)) | WS_OVERLAPPEDWINDOW) as i32);
            SetWindowPlacement(self.h, &original);
            SetWindowPos(self.h, null_mut(), 0, 0, 0, 0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED);
        }
    }
    fn pick_view(&self) -> PanelView {
        selection_panel::build_view(&PanelSnapshot {
            text: &self.selection_input,
            object: &self.selection_object,
            file_kinds: &self.selection_item_kinds,
            error: self.selection_error.as_deref(),
            has_items: !self.items.is_empty(),
        })
    }
    fn pick_summary(&self) -> String {
        self.pick_view().title
    }
    fn focus_for_pick_action(&mut self) -> bool {
        self.focus_pick_if_current(|window| unsafe { SetForegroundWindow(window); })
    }

    fn focus_pick_if_current(&mut self, request: impl FnOnce(HWND)) -> bool {
        if self.view != View::Pick { return true; }
        if self.pick_retry_focus.is_some() || unsafe { IsWindowVisible(self.h) } == 0 { return false; }
        if !self.pick_is_passive() { return true; }

        let Some(source) = self.pick_origin.and_then(PickOrigin::target) else {
            self.dismiss();
            return false;
        };
        let foreground = unsafe { GetForegroundWindow() };
        if foreground != source && foreground != self.h {
            self.dismiss();
            return false;
        }
        self.stop_pick_watch();
        if foreground != self.h { request(self.h); }
        let foreground = unsafe { GetForegroundWindow() };
        if foreground == self.h {
            self.set_pick_passive(false);
            return true;
        }
        if self.pick_origin.and_then(PickOrigin::target) == Some(foreground) {
            self.watch_unfocused_pick(foreground);
            self.status("未能聚焦轻坞。可用划词快捷键打开面板后重试。");
        } else {
            self.dismiss();
        }
        false
    }

    fn with_pick_menu<T>(&mut self, show_menu: impl FnOnce(&Self) -> Option<T>) -> Option<T> {
        if self.view != View::Pick || !self.pick_is_passive() {
            return show_menu(self);
        }
        let origin = self.pick_origin;
        if !self.focus_for_pick_action() { return None; }

        // TrackPopupMenu owns its own pump and can extend beyond the panel.
        // Older outside-press tickets became invalid when we took foreground.
        let choice = show_menu(self);
        if unsafe { GetForegroundWindow() } == self.h {
            if let Some(source) = origin.and_then(PickOrigin::target) {
                self.set_pick_passive(true);
                unsafe { SetForegroundWindow(source); }
            }
        }
        let foreground = unsafe { GetForegroundWindow() };
        if origin.and_then(PickOrigin::target) == Some(foreground) {
            self.set_pick_passive(true);
            self.watch_unfocused_pick(foreground);
            choice
        } else {
            // An unrelated window won foreground, or Windows declined the return.
            self.dismiss();
            None
        }
    }

    fn pick_grid_fallback(&self) -> bool {
        self.settings.panel_grid && self.pick_grid.is_none() && !self.items.is_empty()
            && self.selection_error.is_none()
    }

    fn set_pick_hint(&self) {
        let view = self.pick_view();
        if self.pick_grid_fallback() {
            set(self.hint, "当前无法完整显示四列，已显示列表。");
            show(self.hint, true);
        } else {
            set(self.hint, view.hint_text());
            show(self.hint, view.show_hint);
        }
    }

    fn color_pick_grid(&self, window: HWND) {
        use windows_sys::Win32::{Graphics::Gdi::{GetSysColor, COLOR_WINDOWTEXT}, UI::Controls::{
            LVM_SETBKCOLOR, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR,
        }};
        let (bg, fg) = launcher_theme::palette()
            .map(|p| (p.background, p.text))
            .unwrap_or_else(|| unsafe { (GetSysColor(COLOR_WINDOW), GetSysColor(COLOR_WINDOWTEXT)) });
        send(window, LVM_SETBKCOLOR, 0, bg as isize);
        send(window, LVM_SETTEXTBKCOLOR, 0, bg as isize);
        send(window, LVM_SETTEXTCOLOR, 0, fg as isize);
    }

    fn clear_pick_grid(&mut self) {
        if let Some(grid) = self.pick_grid.take() {
            // Transfer only focus already inside an active panel.
            if unsafe { GetFocus() } == grid.window && self.view == View::Pick && !self.pick_is_passive()
                && unsafe { GetForegroundWindow() } == self.h
            {
                show(self.list, !self.items.is_empty());
                self.focus();
            }
            self.invalidate_pick_click();
        }
    }

    fn pick_grid_on_work_area(&self, grid: &PickGrid) -> bool {
        unsafe {
            let mut frame: RECT = std::mem::zeroed();
            if GetWindowRect(self.h, &mut frame) == 0 {
                return false;
            }
            monitor_work(MonitorFromRect(&frame, MONITOR_DEFAULTTONEAREST)).is_some_and(|work| {
                frame.left >= work.left && frame.right <= work.right && frame.top >= work.top
                    && frame.bottom <= work.bottom && frame.right - frame.left >= grid.plan.window_width.0
            })
        }
    }

    fn prepare_pick_grid(&mut self) {
        if !self.settings.panel_grid {
            self.clear_pick_grid();
            return;
        }
        if self.pick_grid.is_some() || self.items.is_empty() || self.selection_error.is_some() {
            return;
        }
        let Ok(index) = usize::try_from(self.selected_row()) else { return; };
        if index >= self.items.len() { return; }
        let (dpi, font, line) = self.pick_grid_metrics();
        let monitor = unsafe {
            let at = if self.panel_reanchor {
                self.panel_trigger_anchor.or_else(|| {
                    let mut p: POINT = std::mem::zeroed();
                    (GetCursorPos(&mut p) != 0).then_some((p.x, p.y))
                })
            } else {
                self.panel_anchor.map(|(x, y, _)| (x, y))
            };
            at.map_or_else(|| MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST),
                |(x, y)| MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST))
        };
        let Some(work) = (unsafe { monitor_work(monitor) }) else { return; };
        let view = self.pick_view();
        let input = PanelLayoutInput { has_hint: view.show_hint, ..self.pick_layout_input(dpi) };
        let Ok(plan) = selection_panel::plan_grid(
            input, view.state, (work.right - work.left, work.bottom - work.top), line,
        ) else { return; };
        let labels: Vec<_> = self.items.iter().map(|(title, _)| title.as_str()).collect();
        let Ok(grid) = self.create_pick_grid(plan, dpi, font, &labels) else { return; };
        grid.select(index);
        if !grid.selected(index) { return; }
        self.invalidate_pick_click();
        self.pick_grid = Some(grid);
    }

    fn refresh_pick(&mut self) {
        if self.view == View::Pick && (self.pick_click.is_pressed() || self.pick_context_click.is_pressed()) {
            // Keep displayed controls and geometry stable while a row press is held;
            // real candidate changes already invalidated pick_click before reaching here.
            self.pick_refresh_pending.set(Some(self.pick_session));
            return;
        }
        self.pick_refresh_pending.set(None);
        let list_focused = unsafe { GetFocus() } == self.list;
        self.prepare_pick_grid();
        let view = self.pick_view();
        show(self.list, view.show_list && self.pick_grid.is_none());
        self.set_pick_hint();
        show(self.buttons[1], view.show_copy_button);
        show(self.buttons[5], view.show_pin_button);
        self.refresh_pick_pin();
        show(self.status, self.pick_has_status());
        set(self.title, &view.title);
        self.panel_size();
        self.layout();
        if list_focused && self.pick_grid.is_some() {
            self.focus();
        }
    }
    fn focus(&self) {
        if self.pick_grid.is_some() && (self.pick_is_passive() || unsafe { GetForegroundWindow() } != self.h) {
            return;
        }
        if self.view == View::Settings {
            if let Some(panel) = &self.settings_panel { panel.focus(); }
            return;
        }
        unsafe {
            SetFocus(match self.view {
                View::Home => self.search,
                View::Pick if self.items.is_empty() => self.more,
                View::Pick => self.active_results(),
                View::Answer => self.edit,
                View::Log | View::Translation | View::Quick => self.text,
                View::Plugins => self.list,
                View::Settings => return,
            });
        }
    }
    fn remember(&mut self) {
        match self.view {
            View::Answer => self.conv.draft = get(self.edit),
            _ => {}
        }
    }
    fn switch(&mut self, v: View) {
        self.switch_with_log(v, None);
    }

    fn switch_with_log(&mut self, v: View, process: Option<u64>) {
        let previous = self.view;
        self.log_process = process;
        // A different output must not inherit the previous command's Back context.
        self.command_home_return = None;
        if previous == View::Home && v == View::Plugins {
            self.settings_home_layout = self.home_layout_snapshot();
        }
        if self.view == View::Settings && v != View::Settings && self.builtin_settings_area().is_some() {
            self.detach_builtin_settings(true);
        }
        self.discard_selection_read();
        if v != View::Settings { self.finish_side_test(SIDE_TEST_CANCELED); }
        if self.view != v {
            if self.view == View::Translation { set(self.status, ""); }
            INPUT_EPOCH.with(InputEpoch::invalidate);
            self.paste_target = None;
            self.invalidate_pick_click();
            if self.view == View::Pick { self.invalidate_pick_session(); }
            if v == View::Pick {
                        set(self.status, "");
            }
        }
        self.grouped_arrow_navigation = false;
        self.suppress_context_keyup = None;
        self.remember();
        self.view = v;
        self.render();
        self.focus();
        if previous != View::Home && v == View::Home {
            self.restore_settings_home();
        }
    }
    fn back_caption(&self) -> &'static str {
        match self.view {
            View::Settings if self.builtin_settings_area().is_some() => "返回插件",
            View::Plugins if self.plugins_return_to_settings => "返回设置",
            _ => "返回搜索",
        }
    }
    fn sync_host_chrome(&self, view: View) {
        if view == View::Pick { return; }
        unsafe {
            let current = GetWindowLongW(self.h, GWL_STYLE) as u32;
            let flags = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
            let requested = if view == View::Home { current & !flags } else { current | flags };
            if requested != current {
                SetWindowLongW(self.h, GWL_STYLE, requested as i32);
                SetWindowPos(self.h, null_mut(), 0, 0, 0, 0,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED);
            }
        }
    }
    fn render(&mut self) {
        let view = self.view;
        unsafe { DragAcceptFiles(self.h, i32::from(view == View::Home)); }
        if view != View::Pick {
            self.restore_main_size();
        }
        self.sync_host_chrome(view);
        if !matches!(view, View::Home | View::Pick) {
            launcher_theme::search_frame(RECT { left: 0, top: 0, right: 0, bottom: 0 }, self.search);
        }
        launcher_theme::primary_static(if view == View::Pick { self.title } else { null_mut() });
        unsafe {
            for hw in [self.title, self.hint, self.status] {
                let current = GetWindowLongW(hw, GWL_STYLE) as u32;
                let requested = if view == View::Pick {
                    current | SS_CENTERIMAGE_CODE
                } else {
                    current & !SS_CENTERIMAGE_CODE
                };
                if requested != current {
                    SetWindowLongW(hw, GWL_STYLE, requested as i32);
                }
            }
        }
        launcher_theme::enable(self.h, matches!(view, View::Home | View::Pick | View::Settings | View::Plugins), self.settings.ui_theme);
        self.update_more_control(view);
        let builtin = self.builtin_settings_area().filter(|_| view == View::Settings);
        set(self.nav[0], &format!("‹ {}", self.back_caption()));
        self.results.colors();
        set(self.title, match builtin {
            Some(SettingsArea::Anywhere) => "AI Anywhere 设置",
            Some(SettingsArea::Shortcuts) => "快捷指令设置",
            _ => view.title(),
        });
        show(self.title, view != View::Home);
        show(self.more, builtin.is_none() && (view != View::Pick || self.pick_retry_focus.is_none()));
        show(self.plugin_import_button, view == View::Plugins);
        show(self.plugin_settings_button, false);
        for button in self.plugin_visibility_buttons { show(button, false); }
        if view != View::Home {
            self.home_clear_undo = None;
            show(self.home_help, false);
            show(self.home_empty, false);
            show(self.home_object_chip, false);
            show(self.home_object_clear, false);
            for button in self.home_layout_buttons { show(button, false); }
            show(self.home_search_clear, false);
            self.show_focused_home_help(false);
            self.refresh_inline_preview();
        }
        for (i, h) in self.nav.into_iter().enumerate() {
            show(h, i == 0 && !matches!(view, View::Home | View::Pick));
        }
        if let Some(panel) = &self.settings_panel {
            show(panel.hwnd(), view == View::Settings);
        }
        let action_view = !matches!(view, View::Home | View::Settings);
        if view != View::Home {
            show(self.hint, view != View::Settings);
        }
        if view != View::Home {
            show(self.status, view != View::Settings && (view != View::Pick || self.pick_has_status()));
        }
        show(self.buttons[0], action_view);
        show(self.search, view == View::Home);
        show(self.edit, view == View::Answer);
        show(self.list, matches!(view, View::Pick | View::Plugins));
        if view != View::Home {
            show(self.results.hwnd(), false);
        }
        show(
            self.text,
            matches!(view, View::Log | View::Translation | View::Answer | View::Quick | View::Plugins),
        );
        show(self.buttons[1], action_view);
        set(self.buttons[2], "保存");
        show(self.buttons[2], action_view);
        show(self.buttons[3], action_view && !matches!(view, View::Pick | View::Plugins) && self.can_cancel_in_view());
        show(self.buttons[4], matches!(view, View::Answer | View::Quick));
        show(self.buttons[5], view == View::Pick);
        unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                self.buttons[0],
                (!matches!(view, View::Log | View::Translation)) as i32,
            );
            for button in [self.buttons[1], self.buttons[2], self.buttons[4]] {
                windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(button, 1);
            }
        }
        match view {
            View::Home => {
                self.update_home_status();
                set(self.buttons[0], "打开 / 执行");
                self.rebuild();
            }
            View::Pick => {
                set(self.buttons[1], "复制选中文本");
                show(self.buttons[0], false);
                show(self.buttons[2], false);
                self.rebuild();
                self.refresh_pick();
            }
            View::Answer => {
                let title = self
                    .conv
                    .preset
                    .as_ref()
                    .map(|p| p.name.as_str())
                    .unwrap_or("未选择预设");
                set(
                    self.hint,
                    &format!("AI 对话  ·  {title}  ｜  Ctrl+Enter 发送"),
                );
                set(self.edit, &lines(&self.conv.draft));
                set(self.text, &lines(&self.conv.text));
                set(self.buttons[0], "发送 / 追问");
                self.update_answer_copy_action();
                set(self.buttons[4], "会话");
            }
            View::Quick => {
                let name = self
                    .conv
                    .preset
                    .as_ref()
                    .map(|p| p.name.as_str())
                    .unwrap_or("AI");
                set(
                    self.hint,
                    &format!("快速结果  ·  {name}  ｜  Enter 展开；可滚动和选中复制"),
                );
                set(self.text, &lines(&self.conv.quick_display()));
                self.update_quick_action();
            }
            View::Log => {
                set(self.hint, "本地指令输出");
                set(self.text, &lines(self.log_text()));
                set(self.status, self.current_process_output().map_or("", |output| output.status.as_str()));
                set(self.buttons[1], "复制输出");
            }
            View::Translation => {
                set(self.hint, "选区翻译 · 可滚动和复制");
                set(self.text, &lines(&self.translation_output.text));
                set(self.status, &self.translation_output.status);
                set(self.buttons[1], "复制译文");
            }
            View::Plugins => {
                set(
                    self.hint,
                    "只启用信任的插件。可导入本地插件包文件夹，或放入目录后点「刷新插件」。",
                );
                let pending = self.take_matching_pending_plugin_import();
                if matches!(
                    pending.as_ref().map(|p| &p.outcome),
                    Some(PendingPluginImportOutcome::Imported { .. })
                ) {
                    self.refresh_registry();
                }
                self.status(if self.plugin_import_job.is_some() {
                    PLUGIN_IMPORT_BUSY
                } else {
                    "↑↓ 浏览插件   ·   Enter 切换启用状态   ·   Tab 切换控件"
                });
                set(self.buttons[0], "切换状态");
                set(self.buttons[1], "打开插件目录");
                set(self.buttons[2], "刷新插件");
                self.rebuild();
                if let Some(pending) = pending {
                    self.apply_plugin_import_outcome_on_plugins_view(pending.outcome, None);
                } else {
                    self.refresh_plugin_details();
                }
            }
            View::Settings => {}
        }
        if matches!(view, View::Quick | View::Answer) {
            self.update_reply_save_action();
            if !self.assistant_reply_in_flight() {
                set(self.status, self.conv.incomplete_reason().unwrap_or(""));
            }
        }
        self.layout();
    }
    // Coalesce streaming chunks. Replacing the Win32 edit buffer for every token
    // repeatedly copies the entire transcript and causes unnecessary redraws.
    fn schedule_output(&mut self) {
        if self.output_pending {
            return;
        }
        self.output_pending = unsafe { SetTimer(self.h, OUTPUT_TIMER, OUTPUT_FRAME_MS, None) != 0 };
        if !self.output_pending {
            self.update_output();
        }
    }
    fn flush_output(&mut self) {
        if !self.output_pending {
            return;
        }
        self.output_pending = false;
        unsafe {
            KillTimer(self.h, OUTPUT_TIMER);
        }
        if !self.busy.as_ref().is_some_and(Active::is_stale) {
            self.update_output();
        }
    }
    fn output_first_char(&self) -> Option<usize> {
        use windows_sys::Win32::UI::Controls::EM_LINEINDEX;
        let first = send(self.text, EM_GETFIRSTVISIBLELINE, 0, 0);
        usize::try_from(send(self.text, EM_LINEINDEX, first as usize, 0)).ok()
    }

    fn expand_quick_answer(&mut self) {
        use windows_sys::Win32::UI::Controls::EM_LINEFROMCHAR;
        // The rendered quick result is a suffix of the transcript. Offsets
        // from the read-only Edit are UTF-16 after CRLF conversion.
        let quick = self.conv.quick_display();
        let base = self.conv.text.strip_suffix(quick.as_ref())
            .map(|prefix| lines(prefix).encode_utf16().count());
        let (start, end) = edit_selection(self.text);
        let follow = start == end && !self.conv.incomplete() && self.output_at_bottom();
        let first = if follow { None } else { self.output_first_char() };
        let read_selection = start < end && !self.conv.incomplete();
        self.switch(View::Answer);
        let Some(base) = base else { return; };
        let end = base + end as usize;
        if end <= unsafe { GetWindowTextLengthW(self.text) }.max(0) as usize {
            // Keep a live selection immediately copyable. Plain expansion
            // and the explicit edit-and-retry path still focus the question.
            if read_selection && unsafe { GetForegroundWindow() == self.h } {
                unsafe { SetFocus(self.text); }
            }
            send(self.text, EM_SETSEL, base + start as usize, end as isize);
        }
        // Answer has a shorter viewport. Holding Quick's old first line at
        // the tail would leave the new bottom offscreen and stop stream follow.
        // Scroll to the actual native bottom without moving the mapped caret.
        if follow {
            send(self.text, WM_VSCROLL, SB_BOTTOM as usize, 0);
        } else if let Some(first) = first {
            let target = send(self.text, EM_LINEFROMCHAR, base + first, 0);
            let current = send(self.text, EM_GETFIRSTVISIBLELINE, 0, 0);
            if target >= 0 && target != current {
                send(self.text, EM_LINESCROLL, 0, target - current);
            }
        }
    }

    fn assistant_reply_in_flight(&self) -> bool {
        self.busy.as_ref().is_some_and(|job| job.kind == Job::Assistant)
    }

    fn quick_copy_text(&self, dismiss: bool) -> Result<&str, &'static str> {
        if self.busy.is_some() {
            return Err(ANSWER_COPY_PENDING);
        }
        if self.conv.last.trim().is_empty() {
            return Err("没有回答正文可复制。");
        }
        if dismiss && self.conv.incomplete() {
            return Err("回答未完成。可复制已收到的内容，提示会保留。");
        }
        Ok(&self.conv.last)
    }
    fn update_answer_copy_action(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
        let (label, enabled) = if self.assistant_reply_in_flight() {
            ("回答生成中", false)
        } else if !self.conv.incomplete() {
            ("复制最近回答", true)
        } else if self.conv.last.trim().is_empty() {
            ("无正文可复制", false)
        } else {
            ("复制部分", true)
        };
        set(self.buttons[1], label);
        unsafe { EnableWindow(self.buttons[1], i32::from(enabled)); }
    }

    fn update_quick_action(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
        set(self.buttons[0], if self.conv.incomplete() { "编辑后重试" } else { "完整对话" });
        let can_copy = self.quick_copy_text(false).is_ok();
        let can_dismiss = self.quick_copy_text(true).is_ok();
        let copy_label = if self.busy.is_some() { "回答生成中" }
            else if !can_copy { "无正文可复制" }
            else if self.conv.incomplete() { "复制已收到内容" }
            else { "复制全文" };
        set(self.buttons[1], copy_label);
        set(self.buttons[4], "复制并收起");
        show(self.buttons[4], can_dismiss);
        unsafe {
            EnableWindow(self.buttons[1], i32::from(can_copy));
            EnableWindow(self.buttons[4], i32::from(can_dismiss));
        }
    }
    fn output_at_bottom(&self) -> bool {
        let mut info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            ..unsafe { std::mem::zeroed() }
        };
        if unsafe { GetScrollInfo(self.text, SB_VERT, &mut info) } == 0 {
            // No vertical range (for example the first short response).
            return true;
        }
        let last = i64::from(info.nMax) - i64::from(info.nPage.saturating_sub(1));
        i64::from(info.nPos) >= last.max(i64::from(info.nMin))
    }
    fn update_output(&mut self) {
        self.refresh_output(false);
    }
    fn refresh_output(&mut self, follow_new_request: bool) {
        let quick;
        let value: &str = match self.view {
            View::Answer => &self.conv.text,
            View::Quick => {
                quick = self.conv.quick_display();
                &quick
            }
            View::Log => self.log_text(),
            View::Translation => &self.translation_output.text,
            View::Home | View::Pick | View::Plugins | View::Settings => return,
        };
        let mut start = 0u32;
        let mut end = 0u32;
        send(self.text, EM_GETSEL, (&mut start as *mut u32) as usize,
            (&mut end as *mut u32) as isize);
        let first_line = send(self.text, EM_GETFIRSTVISIBLELINE, 0, 0);
        // Scrolling with a wheel or thumb need not move keyboard focus away
        // from the question field. Use the actual viewport and selection.
        let follow = follow_new_request || (start == end && self.output_at_bottom());
        set(self.text, &lines(value));
        if follow {
            let end = unsafe { GetWindowTextLengthW(self.text) }.max(0) as usize;
            send(self.text, EM_SETSEL, end, end as isize);
            send(self.text, EM_SCROLLCARET, 0, 0);
        } else {
            send(self.text, EM_SETSEL, start as usize, end as isize);
            let now = send(self.text, EM_GETFIRSTVISIBLELINE, 0, 0);
            send(self.text, EM_LINESCROLL, 0, first_line - now);
        }
        if self.view == View::Pick {
            self.refresh_pick();
        }
    }
    fn update_home_search_clear(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        unsafe {
            let visible = self.view == View::Home && GetWindowTextLengthW(self.search) > 0
                && IsWindowEnabled(self.home_search_clear) != 0;
            if !visible && GetFocus() == self.home_search_clear && GetForegroundWindow() == self.h {
                self.focus();
            }
            if (GetWindowLongW(self.home_search_clear, GWL_STYLE) as u32 & WS_VISIBLE != 0) != visible {
                show(self.home_search_clear, visible);
            }
        }
    }

    fn clear_home_search(&mut self) {
        if self.view != View::Home || unsafe {
            GetForegroundWindow() != self.h || IsWindowVisible(self.home_search_clear) == 0
        } || self.ime_blocks_focus(self.search) {
            return;
        }
        let mut text = get_units(self.search);
        if text.is_empty() { return; }
        let selection = self.search_selection();
        text.push(0);
        let edit_before = self.test.then(|| self.home_edit_undo_state());
        self.focus();
        send(self.search, EM_SETSEL, 0, -1);
        send(self.search, WM_CLEAR, 0, 0);
        // EN_CHANGE is sent during the native edit call. Bind the exact
        // UTF-16 text and range to the resulting input epoch.
        self.home_clear_undo = (unsafe { GetWindowTextLengthW(self.search) } == 0)
            .then(|| (INPUT_EPOCH.with(InputEpoch::current), LauncherDraft { text, selection }));
        if let Some(before) = edit_before {
            let after = self.home_edit_undo_state();
            Self::record_smoke(format_args!("home search clear synchronous edit: before={before:?} after={after:?} saved={}",
                self.home_clear_undo.is_some()));
        }
    }

    fn home_edit_undo_state(&self) -> (i32, bool, bool) {
        let mut parent = 0;
        unsafe {
            (
                GetWindowLongW(self.search, GWL_STYLE),
                windows_sys::Win32::UI::Shell::GetWindowSubclass(
                    self.search, Some(launcher_edit_proc), 1, &mut parent,
                ) != 0,
                send(self.search, EM_CANUNDO, 0, 0) != 0,
            )
        }
    }

    fn undo_home_search_clear(&mut self) -> bool {
        let Some((epoch, draft)) = self.home_clear_undo.take() else { return false; };
        if INPUT_EPOCH.with(InputEpoch::current) != epoch || self.view != View::Home
            || unsafe { GetForegroundWindow() != self.h || GetWindowTextLengthW(self.search) != 0 }
            || self.ime_blocks_focus(self.search)
        {
            return false;
        }
        if unsafe { SetWindowTextW(self.search, draft.text.as_ptr()) } == 0 {
            return false;
        }
        let (from, to) = draft.selection;
        send(self.search, EM_SETSEL, from as usize, to as isize);
        true
    }

    fn update_home_results(&self, blank: bool, empty: bool, filtered_out: bool) {
        self.update_home_search_clear();
        if empty {
            self.show_focused_home_help(false);
            let focused = unsafe { GetFocus() };
            if (focused == self.home_help || focused == self.results.hwnd())
                && unsafe { GetForegroundWindow() == self.h }
            {
                self.focus();
            }
            let label = if filtered_out {
                "没有符合筛选条件的动作"
            } else if self.launcher_object.kind() != InputKind::None {
                "没有适用于此对象的动作"
            } else if blank {
                "还没有最近使用"
            } else {
                "没有匹配结果"
            };
            set(self.home_empty, label);
        } else {
            let label = match self.launcher_object.kind() {
                InputKind::Image => "图片动作",
                InputKind::FileList => "文件动作",
                _ if blank => "最近使用",
                _ => "匹配结果",
            };
            set(self.hint, label);
        }
        for (control, visible) in [
            (self.home_empty, empty), (self.hint, !empty),
            (self.home_help, !empty), (self.results.hwnd(), !empty),
        ] {
            if (unsafe { GetWindowLongW(control, GWL_STYLE) } as u32 & WS_VISIBLE != 0) != visible {
                show(control, visible);
            }
        }
    }

    fn rebuild(&mut self) {
        self.rebuild_with_selection(RebuildSelection::First);
    }
    fn rebuild_home_edit(&mut self) {
        if self.launcher_object.kind() == InputKind::None {
            self.rebuild();
            return;
        }
        let previous = self.items.get(self.selected_row() as usize).map(|(_, action)| action.clone());
        self.rebuild_with_selection(RebuildSelection::Restore(previous.as_ref()));
    }

    fn rebuild_with_selection(&mut self, selection: RebuildSelection<'_>) {
        let mut rows: Vec<(i32, Item)> = vec![];
        let mut visible_query = String::new();
        let home_object = self.view == View::Home && self.launcher_object.kind() != InputKind::None;
        let mut filtered_out = false;
        let mut rank_by_use = false;
        if self.view == View::Plugins {
            let issues = self.registry.errors.len();
            if issues > 0 {
                rows.push((0, (format!("!  加载问题 ({issues})"), Action::PluginIssues)));
            }
            for p in &self.registry.packages {
                rows.push((
                    0,
                    (
                        format!("{}  {}", if p.problem.is_some() { "!" } else if p.enabled { "●" } else { "○" }, p.name),
                        Action::PluginToggle(p.id.clone()),
                    ),
                ));
            }
        } else if matches!(self.view, View::Home | View::Pick) {
            let launcher = self.view == View::Home;
            let input = if launcher {
                get(self.search)
            } else {
                self.selection_input.clone()
            };
            let (query, only) = if launcher && !home_object {
                plugins::launcher_text_query(&input)
            } else {
                (input.trim(), false)
            };
            if launcher { visible_query.push_str(query); }
            let surface = if launcher {
                Surface::Launcher
            } else {
                Surface::Selection
            };
            let existing_object = if launcher { &self.launcher_object } else { &self.selection_object };
            let payload = if !launcher && self.selection_error.is_some() {
                None
            } else if existing_object.kind() != InputKind::None {
                Some(existing_object.clone())
            } else if query.is_empty() {
                Some(HostInput::None)
            } else {
                HostInput::text(if launcher { query } else { &input }).ok()
            };
            let kind = payload.as_ref().map_or(InputKind::Text, HostInput::kind);
            rank_by_use = launcher && !query.is_empty() && kind == InputKind::Text;
            let object = matches!(kind, InputKind::Image | InputKind::FileList);
            let mut matches = payload.as_ref().map(|data| {
                if launcher && !home_object { self.registry.query_launcher_input(data, only, &input) }
                else if launcher { self.registry.query_input(surface, data, only) }
                else { self.registry.query_pick(data, &self.selection_item_kinds) }
            }).unwrap_or_default();
            if home_object && !query.is_empty() {
                let had_compatible = !matches.is_empty();
                let filter = query.to_lowercase();
                matches.retain(|hit| hit.title.to_lowercase().contains(&filter));
                filtered_out = had_compatible && matches.is_empty();
            }
            for m in matches {
                if launcher && kind == InputKind::None && !only {
                    continue;
                }
                let label = if m.plugin.is_empty() {
                    format!("工具  ·  {}", m.title)
                } else {
                    self.registry
                        .packages
                        .iter()
                        .find(|p| p.id == m.plugin)
                        .map(|p| format!("{}  ·  {}", p.name, m.title))
                        .unwrap_or(m.title.clone())
                };
                let label = if self.pins.pinned(m.surface, &m.id) {
                    format!("★  {label}")
                } else {
                    label
                };
                rows.push((
                    self.pins.adjust(&m),
                    (label, Action::Registered(Box::new(m))),
                ));
            }
            if (!object && launcher && !only) || (!launcher && kind == InputKind::None) {
                let existing = |paths: &[PathBuf], target: &PathBuf| paths.iter().position(|p| p == target);
                let empty_dashboard = launcher && query.is_empty();
                let searched = SearchQuery::new(query);
                for a in &self.apps {
                    let pinned = if launcher { existing(&self.app_history.launcher, &a.path) } else { existing(&self.app_history.panel, &a.path) };
                    let recent = existing(&self.app_history.recent, &a.path);
                    let score = if !launcher {
                        let Some(i) = pinned else { continue };
                        90 - i as i32
                    } else if empty_dashboard {
                        if let Some(i) = recent { 200 - i as i32 } else { continue }
                    } else {
                        let base = a.search.rank_query_with(&searched, self.settings.double_pinyin);
                        if base < 0 { continue }
                        base + if pinned.is_some() { 4 } else { 0 }
                    };
                    let prefix = if pinned.is_some() { "★  " } else { "" };
                    rows.push((score, (format!("{prefix}{}", a.label), Action::App(a.path.clone()))));
                }
            }
        }
        if rank_by_use {
            let order = self.app_history.order();
            let preset_ids = self.settings.eligible_preset_history_ids();
            rows.sort_by_cached_key(|(score, (_, action))| {
                let rank = match action {
                    Action::App(path) => order.app(path),
                    Action::Registered(hit) => launcher_history::registered_key(hit)
                        .filter(|(group, id)| *group != launcher_history::PRESET_HISTORY || preset_ids.contains(id))
                        .and_then(|key| order.action(key)),
                    _ => None,
                };
                launcher_history::sort_key(rank, *score)
            });
        } else {
            rows.sort_by_key(|x| std::cmp::Reverse(x.0));
        }
        if self.view == View::Home { self.launcher_history_dirty = false; }
        let blank_home = self.view == View::Home && !home_object && get(self.search).trim().is_empty();
        let limit = match self.view {
            View::Plugins => 129, // 128 packages and a diagnostic row.
            View::Home if blank_home || home_object => 12,
            _ => 80,
        };
        let next: Vec<Item> = rows.into_iter().take(limit).map(|x| x.1).collect();
        if self.view == View::Home {
            self.update_home_results(blank_home, next.is_empty(), filtered_out);
        }
        let same_pick_items = self.view == View::Pick
            && self.items_view == Some(View::Pick)
            && self.items_pick_session == Some(self.pick_session)
            && self.items.len() == next.len()
            && self.items.iter().zip(&next).all(|(a, b)| a.0 == b.0 && a.1.same_pick_candidate(&b.1));
        if (self.view == View::Pick || self.items_view == Some(View::Pick)) && !same_pick_items {
            self.clear_pick_grid();
            self.invalidate_pick_click();
        }
        let (selected, removed) = match selection {
            RebuildSelection::First => (Some(0), false),
            RebuildSelection::Restore(previous) => {
                let selected = previous.and_then(|old| next.iter().position(|(_, action)| old.same_target(action)));
                (selected, selected.is_none() && previous.is_some())
            }
        };
        // Preserve native scroll and selection when neither the labels nor targets changed.
        let same_labels = self.items_view == Some(self.view)
            && (self.view != View::Pick || self.items_pick_session == Some(self.pick_session))
            && self.items.len() == next.len()
            && self.items.iter().zip(&next).all(|(a, b)| a.0 == b.0 && a.1.same_target(&b.1));
        // The highlighted row and the viewport can diverge after a mouse scroll.
        let anchor = if !same_labels && self.view == View::Home && self.items_view == Some(View::Home)
            && matches!(selection, RebuildSelection::Restore(_))
        {
            let row = self.results.first_visible();
            self.results.visible_bounds(row).filter(|r| row != 0 || r.top < 0).and_then(|r| {
                let (_, old) = self.items.get(row)?;
                let index = next.iter().position(|(_, action)| old.same_target(action))?;
                Some((index, r.top))
            })
        } else {
            None
        };
        if self.view == View::Home && !same_labels {
            // A native notification refers to the row mapping at delivery.
            HOME_RESULT_ROWS.with(|rows| rows.set(rows.get().wrapping_add(1)));
        }
        self.items_view = Some(self.view);
        self.items_pick_session = (self.view == View::Pick).then_some(self.pick_session);
        self.items = next;
        if same_labels {
            if self.view == View::Home {
                self.update_home_title_marks(&visible_query);
                self.refresh_inline_preview();
                self.request_visible_icons();
            }
            return;
        }
        if removed {
            self.status("原选中项已不在结果中，请重新选择。");
        }
        if self.view == View::Home {
            self.results.clear_title_marks();
            self.results.reset_with_reveal(
                self.items.iter().map(|(label, _)| label.as_str()), selected, anchor.is_none(),
            );
            self.update_home_title_marks(&visible_query);
            let had_preview = self.preview_shown;
            self.refresh_inline_preview();
            // Visibility changes already lay out the controls. If the preview
            // stays open, a changed match set can still change its anchor.
            if had_preview && self.preview_shown { self.layout(); }
            if let Some((index, previous_y)) = anchor {
                self.results.restore_viewport(index, previous_y);
            }
            self.request_visible_icons();
            self.refresh_result_icons(true);
            return;
        }
        send(self.list, WM_SETREDRAW, 0, 0);
        send(self.list, LB_RESETCONTENT, 0, 0);
        let bytes: usize = self.items.iter().map(|(s, _)| (s.encode_utf16().count() + 1) * 2).sum();
        send(self.list, LB_INITSTORAGE, self.items.len(), bytes as isize);
        for (s, _) in &self.items {
            send(self.list, LB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        send(self.list, LB_SETCURSEL, selected.filter(|&index| index < self.items.len()).unwrap_or(usize::MAX), 0);
        if self.view == View::Pick { self.refresh_pick_pin(); }
        send(self.list, WM_SETREDRAW, 1, 0);
        unsafe {
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.list, null(), 1);
        }
    }
    fn update_home_title_marks(&self, query: &str) {
        let titles = self.items.iter().map(|(label, action)| {
            let title = match action {
                Action::Registered(hit) => hit.title.as_str(),
                Action::App(path) if self.app_history.launcher.contains(path) =>
                    label.strip_prefix("★  ").unwrap_or(label),
                Action::App(_) => label,
                _ => "",
            };
            (label.as_str(), title)
        });
        self.results.update_title_marks(titles, query);
    }

    fn object_label(input: &HostInput) -> String {
        if let Some(image) = input.as_image() {
            format!("图片 · {} × {}", image.width(), image.height())
        } else if let Some(files) = input.as_files() {
            format!("文件 · {} 项", files.len())
        } else {
            String::new()
        }
    }
    fn object_details(input: &HostInput) -> String {
        if let Some(image) = input.as_image() {
            format!("{}  ·  {:?}
仅在本机预览，不会发送图片像素。", Self::object_label(input), image.format())
        } else if let Some(files) = input.as_files() {
            files.iter().take(32).map(|p| p.display().to_string()).collect::<Vec<_>>().join("
")
        } else { String::new() }
    }
    fn read_system_preview(fixture: &mut Option<SystemPreviewFixture>) -> String {
        let memory = match fixture {
            Some(fixture) => {
                fixture.reads += 1;
                fixture.memory
            }
            None => native::physical_memory(),
        };
        const MIB: u64 = 1_048_576;
        match memory {
            Some((available, total)) if total != 0 && available <= total => {
                format!("物理内存 · 可用 {} MiB / 总量 {} MiB", available / MIB, total / MIB)
            }
            _ => "暂无法读取物理内存".into(),
        }
    }

    fn refresh_inline_preview(&mut self) {
        let selected = if self.view == View::Home {
            usize::try_from(self.results.selected()).ok()
                .and_then(|index| self.items.get(index))
                .map(|(_, action)| action)
        } else { None };
        let system_selected = self.items_view == Some(View::Home)
            && matches!(selected, Some(Action::Registered(m)) if m.id == plugins::SYSTEM_RESOURCE
                && m.plugin.is_empty() && m.surface == Surface::Launcher && matches!(m.run, Run::System))
            && unsafe { IsWindowVisible(self.h) != 0 && IsIconic(self.h) == 0 };
        if !system_selected {
            self.system_preview = None;
        } else if self.system_preview.is_none() {
            self.system_preview = Some(Self::read_system_preview(&mut self.system_preview_fixture));
        }
        let candidate = if let Some(body) = &self.system_preview {
            Some(("系统资源速览".to_owned(), body.clone(), "进入"))
        } else {
            selected.and_then(|action| match action {
                Action::Registered(m) => {
                    if let Some(p) = &m.preview {
                        let button = if matches!(m.run, Run::ExternalWindow { .. }) { "进入应用" } else { "执行操作" };
                        Some((p.heading.clone(), p.lines.join("\r\n"), button))
                    } else if matches!(m.run, Run::ObjectDetails) {
                        let head = Self::object_label(&self.launcher_object);
                        let body = if let Some(paths) = self.launcher_object.as_files() {
                            paths.iter().take(3).map(|p| {
                                p.file_name().unwrap_or(p.as_os_str()).to_string_lossy()
                            }).collect::<Vec<_>>().join("\r\n")
                        } else { Self::object_details(&self.launcher_object) };
                        Some((head, body, "查看详情"))
                    } else { None }
                }
                _ => None,
            })
        };
        let resized = self.preview_shown != candidate.is_some();
        self.preview_shown = candidate.is_some();
        if let Some((head, body, button)) = candidate {
            if get(self.preview_heading) != head { set(self.preview_heading, &head); }
            if get(self.preview_body) != body { set(self.preview_body, &body); }
            if get(self.preview_open) != button { set(self.preview_open, button); }
        }
        if self.view != View::Home { self.show_inline_preview(false, false); }
        else if resized { self.layout(); }
    }

    fn show_inline_preview(&self, visible: bool, thumbnail: bool) {
        if !visible && self.view == View::Home
            && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.preview_open }
        {
            self.focus();
        }
        for (control, shown) in [
            (self.preview_heading, visible), (self.preview_body, visible),
            (self.preview_open, visible), (self.preview_thumbnail, thumbnail),
        ] {
            if (unsafe { GetWindowLongW(control, GWL_STYLE) } as u32 & WS_VISIBLE != 0) != shown {
                show(control, shown);
            }
        }
    }

    fn launch_paste(&mut self, sequence: u32, include_text: bool) {
        self.launch_clipboard_paste(sequence, PasteTarget {
            selection: self.search_selection(),
            editor: include_text.then(|| get(self.search)),
        });
    }

    fn launch_clipboard_paste(&mut self, sequence: u32, target: PasteTarget) {
        if self.paste_busy {
            self.paste_target = None;
            self.status("剪贴板仍在读取；已取消上一次粘贴，请稍后重试。");
            return;
        }
        let include_text = target.editor.is_some();
        self.paste_target = Some(target);
        self.paste_busy = true;
        let bridge = self.bridge.clone();
        if thread::Builder::new().name("qingdock-clipboard-paste".into()).spawn(move || {
            let result = host_clipboard::read_launcher_clipboard(sequence, include_text);
            bridge.send(Worker::ClipboardPaste(result));
        }).is_err() {
            self.paste_busy = false;
            self.paste_target = None;
            self.status("无法开始读取剪贴板。");
        } else {
            self.status(CLIPBOARD_READING);
        }
    }

    fn search_selection(&self) -> (u32, u32) {
        edit_selection(self.search)
    }

    fn finish_clipboard_paste(&mut self, result: Option<LauncherClipboard>) {
        self.paste_busy = false;
        let Some(target) = self.paste_target.take() else { return; };
        let foreground = unsafe { GetForegroundWindow() == self.h && IsWindowVisible(self.h) != 0 };
        if self.view != View::Home || !foreground { return; }
        if let Some(original) = &target.editor {
            if unsafe { GetFocus() } != self.search || get(self.search) != *original
                || self.search_selection() != target.selection {
                self.status("输入位置已改变，没有插入剪贴板内容。");
                return;
            }
        }
        match result {
            Some(LauncherClipboard::Object(input, thumbnail)) => self.apply_launcher_object(input, thumbnail),
            Some(LauncherClipboard::Text(mut units)) if target.editor.is_some() => {
                if units.is_empty() { self.status("剪贴板文本为空。"); return; }
                units.push(0);
                // Native edit semantics apply to both queries and object filters.
                send(self.search, EM_REPLACESEL, 1, units.as_ptr() as isize);
                self.rebuild_home_edit();
                self.status("已粘贴文本。");
            }
            _ => self.status(if target.editor.is_some() {
                "无法读取剪贴板，或内容已更改；请重试。"
            } else {
                "剪贴板没有可用的图片或文件。"
            }),
        }
    }

    fn set_launcher_object(&mut self, input: HostInput) {
        self.apply_launcher_object(input, None);
    }
    fn apply_launcher_object(&mut self, input: HostInput, thumbnail: Option<Thumbnail>) {
        self.paste_target = None;
        if !matches!(input.kind(), InputKind::Image | InputKind::FileList) { return; }
        self.home_clear_undo = None;
        INPUT_EPOCH.with(InputEpoch::invalidate);
        // Replacing an object keeps the original edit rather than the now-empty field.
        if self.launcher_draft.is_none() {
            let mut text = get_units(self.search);
            text.push(0);
            self.launcher_draft = Some(LauncherDraft { text, selection: self.search_selection() });
            send(self.search, 0x1501, 1, wide("筛选针对该对象的动作…").as_ptr() as isize);
            set(self.home_search_clear, "清空筛选");
        }
        set(self.search, "");
        send(self.search, EM_EMPTYUNDOBUFFER, 0, 0);
        let label = match input.as_files() {
            Some(paths) => format!("路径 · {} 项", paths.len()),
            None => Self::object_label(&input),
        };
        set(self.home_object_chip, &label);
        INLINE_THUMBNAIL.with(|stored| *stored.borrow_mut() = thumbnail);
        self.launcher_object = input;
        self.rebuild();
        self.layout();
        self.status(HOME_OBJECT_READY);
    }
    fn clear_launcher_object(&mut self) -> Option<LauncherDraft> {
        let draft = self.launcher_draft.take()?;
        self.home_clear_undo = None;
        INPUT_EPOCH.with(InputEpoch::invalidate);
        self.paste_target = None;
        self.launcher_object = HostInput::None;
        INLINE_THUMBNAIL.with(|stored| *stored.borrow_mut() = None);
        send(self.search, 0x1501, 1, wide(HOME_SEARCH_CUE).as_ptr() as isize);
        set(self.home_search_clear, "清空搜索");
        let owns_feedback = self.home_feedback.borrow().as_str() == HOME_OBJECT_READY;
        if owns_feedback { self.status(""); }
        Some(draft)
    }
    fn restore_launcher_draft(&mut self) {
        let Some(draft) = self.clear_launcher_object() else { return; };
        self.focus();
        unsafe { SetWindowTextW(self.search, draft.text.as_ptr()); }
        let (from, to) = draft.selection;
        send(self.search, EM_SETSEL, from as usize, to as isize);
        self.rebuild();
        self.layout();
    }
    fn refresh_plugin_details(&self) {
        show(self.plugin_settings_button, false);
        let package = self.items.get(self.selected_row() as usize).and_then(|(_, action)| {
            let Action::PluginToggle(id) = action else { return None; };
            self.registry.packages.iter().find(|p| p.id == *id)
        });
        let editable = self.registry.can_edit_visibility()
            && package.is_some_and(|p| p.enabled && p.problem.is_none());
        for (button, surface, name) in [
            (self.plugin_visibility_buttons[0], Surface::Launcher, "主页"),
            (self.plugin_visibility_buttons[1], Surface::Selection, "超级面板"),
        ] {
            if let Some(package) = package.filter(|_| editable) {
                let label = if self.registry.plugin_visible(&package.id, surface) {
                    format!("在{name}隐藏")
                } else {
                    format!("允许在{name}显示")
                };
                if get(button) != label { set(button, &label); }
            }
            show(button, editable);
        }
        let Ok(index) = usize::try_from(self.selected_row()) else {
            set(self.text, "没有本地插件。");
            return;
        };
        let Some((_, action)) = self.items.get(index) else { return; };
        let enable = |on| unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(self.buttons[0], i32::from(on));
        };
        if matches!(action, Action::PluginIssues) {
            enable(false);
            set(self.buttons[0], "启用 / 停用");
            set(self.text, &lines(&self.registry.issue_details()));
            return;
        }
        let Action::PluginToggle(id) = action else { return; };
        enable(true);
        let Some(package) = self.registry.packages.iter().find(|p| p.id == *id) else { return; };
        if package.root.is_none() {
            let caption = match id.as_str() {
                plugins::ANYWHERE => Some("AI Anywhere 设置"),
                plugins::SHORTCUTS => Some("快捷指令设置"),
                _ => None,
            };
            if let Some(caption) = caption {
                set(self.plugin_settings_button, caption);
                show(self.plugin_settings_button, true);
            }
        }
        let state = if package.problem.is_some() { "启用失败" } else if package.enabled { "已启用" } else { "已停用" };
        set(self.buttons[0], if package.enabled { "停用" } else { "启用" });
        let details = if let Some(problem) = &package.problem {
            format!("主页和超级面板均不显示此插件的动作。\n{problem}")
        } else if !package.enabled {
            "主页和超级面板均不显示此插件的动作。".into()
        } else {
            let catalog = self.registry.action_catalog(id);
            if catalog.is_empty() {
                "没有已注册的动作。".into()
            } else {
                format!("触发条件（符合其一才进入候选）\n{}", catalog.join("\n\n"))
            }
        };
        let visibility = if self.registry.can_edit_visibility() {
            let caption = |surface| if self.registry.plugin_visible(id, surface) { "按规则显示" } else { "已隐藏" };
            format!("入口偏好：主页 {}，超级面板 {}", caption(Surface::Launcher), caption(Surface::Selection))
        } else {
            "插件入口配置无法读取，请修正后刷新插件。".into()
        };
        let body = format!("{}  ·  {}  ·  {state}\n{}\n{visibility}\n\n{details}",
            package.name, package.version, package.description);
        set(self.text, &lines(&body));
    }
    fn request_visible_icons(&mut self) {
        if self.test && !self.scroll_fixture_icons || self.view != View::Home || unsafe { IsWindowVisible(self.h) == 0 } {
            return;
        }
        let order = self.results.icon_rows();
        self.icons.request(order.into_iter().filter_map(|index| {
            match self.items.get(index) {
                Some((_, Action::App(path))) => Some(path.as_path()),
                _ => None,
            }
        }));
    }
    fn refresh_result_icons(&self, refresh: bool) {
        if self.view != View::Home || (!refresh && self.dpi == 0) {
            return;
        }
        self.results.update_icons(self.items.iter().enumerate().filter_map(|(row, (_, action))| {
            match action {
                Action::App(path) => self.icons.get(path).map(|icon| (row, icon)),
                _ => None,
            }
        }));
    }
    fn active_results(&self) -> HWND {
        if self.view == View::Home { self.results.hwnd() }
        else { self.pick_grid.as_ref().map_or(self.list, |grid| grid.window) }
    }
    fn selected_row(&self) -> isize {
        if self.view == View::Home { self.results.selected() }
        else { send(self.list, LB_GETCURSEL, 0, 0) }
    }
    fn select_row(&self, index: usize) {
        if self.view == View::Home { self.results.select(index, true); }
        else {
            send(self.list, LB_SETCURSEL, index, 0);
            if let Some(grid) = &self.pick_grid { grid.select(index); }
            if self.view == View::Pick { self.refresh_pick_pin(); }
        }
    }
    fn refresh_pick_pin(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
        let pinned = match self.items.get(self.selected_row() as usize) {
            Some((_, Action::Registered(hit))) if hit.surface == Surface::Selection
                && self.registry.action_supports(&hit.id, Surface::Selection) =>
                Some(self.pins.pinned(Surface::Selection, &hit.id)),
            _ => None,
        };
        let button = self.buttons[5];
        let caption = if pinned == Some(true) { "取消固定" } else { "固定" };
        if get(button) != caption { set(button, caption); }
        unsafe {
            if (IsWindowEnabled(button) != 0) != pinned.is_some() {
                EnableWindow(button, i32::from(pinned.is_some()));
            }
        }
    }
    fn row_bounds(&self, index: usize) -> Option<RECT> {
        if self.view == View::Home { return self.results.bounds(index); }
        if let Some(grid) = &self.pick_grid { return grid.bounds(index); }
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        let hit = send(self.list, LB_GETITEMRECT, index, &mut rect as *mut RECT as isize);
        (hit >= 0).then_some(rect)
    }
    fn persist_app_history(&self, history: &AppHistory) -> Res<()> {
        if !self.test {
            let dir = self.config.parent().ok_or("配置目录不存在。")?;
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            native::save_json(dir, "app-history.json", &history.json()?)?;
        }
        Ok(())
    }
    fn save_app_history(&mut self, history: AppHistory) -> Res<()> {
        self.persist_app_history(&history)?;
        self.app_history = history;
        Ok(())
    }
    fn persist_completed_use(&mut self) -> Res<()> {
        self.launcher_history_dirty = true;
        self.persist_app_history(&self.app_history)
    }
    fn save_completed_use(&mut self) {
        if let Err(error) = self.persist_completed_use() {
            self.status(&format!("操作已完成；最近使用未保存：{error}"));
        }
    }
    fn preset_history_eligible(&self, id: &str) -> bool {
        self.registry.enabled(plugins::ANYWHERE) && self.settings.eligible_preset_history_ids().contains(id)
    }
    fn registered_launcher_use(&self, hit: &plugins::Match) -> Option<RegisteredId> {
        let (plugin, action) = launcher_history::registered_key(hit)?;
        (plugin != plugins::SHORTCUTS
            && (plugin != launcher_history::PRESET_HISTORY
                || (hit.input_kind == InputKind::Text && self.preset_history_eligible(action)))
            && self.registry.supports_launcher_text(hit))
            .then(|| (plugin.into(), action.into()))
    }
    fn record_registered_use(&mut self, id: Option<RegisteredId>, succeeded: bool) -> Res<()> {
        let id = id.filter(|(plugin, action)| match plugin.as_str() {
            plugins::SHORTCUTS => self.registry.shortcut_history_eligible(action),
            launcher_history::PRESET_HISTORY => self.preset_history_eligible(action),
            _ => true,
        });
        if self.app_history.complete_action(id, succeeded) {
            self.persist_completed_use()?;
        }
        Ok(())
    }
    fn complete_registered_use(&mut self, id: Option<RegisteredId>, succeeded: bool) {
        if let Err(error) = self.record_registered_use(id, succeeded) {
            self.status(&format!("操作已完成；最近使用未保存：{error}"));
        }
    }
    fn open_app(&mut self, path: PathBuf, admin: bool) -> Res<()> {
        if self.test {
            if let Some(opens) = &mut self.result_reflow_opens {
                // Capture the exact dispatch before shell, MRU, or window effects.
                opens.push((path, admin));
                return Ok(());
            }
        }
        if admin {
            context::run_admin(&path)?;
        } else {
            native::open(path.as_os_str())?;
        }
        self.app_history.touch(&path);
        self.save_completed_use();
        self.hide_after_open();
        Ok(())
    }
    fn ime_blocks_focus(&self, focus: HWND) -> bool {
        if focus.is_null() || (focus != self.search && focus != self.edit) {
            return false;
        }
        unsafe { probe_ime(focus) }.is_active()
    }
    fn ensure_row_visible_for_menu(&mut self, window: HWND, index: usize) -> Option<(RECT, RECT)> {
        let mut client: RECT = unsafe { std::mem::zeroed() };
        if unsafe { GetClientRect(window, &mut client) } == 0 {
            return None;
        }
        let mut rect = self.row_bounds(index)?;
        if keyboard_menu::needs_reveal(box_rect(rect), box_rect(client)) {
            if self.view == View::Home {
                self.results.reveal_row(index);
                self.request_visible_icons();
            } else if self.pick_grid.is_some() {
                return None;
            } else {
                let top = send(self.list, LB_GETTOPINDEX, 0, 0).max(0) as usize;
                let row_height = send(self.list, LB_GETITEMHEIGHT, 0, 0).max(1) as i32;
                let visible = ((client.bottom - client.top) / row_height).max(1) as usize;
                if let Some(next_top) = keyboard_menu::listbox_reveal_top(top, index, visible) {
                    send(self.list, LB_SETTOPINDEX, next_top, 0);
                }
            }
            rect = self.row_bounds(index)?;
        }
        Some((rect, client))
    }
    fn capture_home_menu_snapshot(&self, selected: usize) -> Option<HomeMenuSnapshot> {
        (self.view == View::Home).then(|| HomeMenuSnapshot {
            epoch: INPUT_EPOCH.with(InputEpoch::current),
            pending_events: EVENTS.with(|v| v.borrow().len()),
            text: get(self.search),
            selection: self.search_selection(),
            selected_row: selected as isize,
        })
    }
    fn restore_home_search_after_menu(
        &self,
        before: Option<HomeMenuSnapshot>,
        preserve_selection: bool,
    ) {
        let Some(before) = before else { return; };
        let ctx = PostMenuContext {
            is_keyboard_trigger: true,
            is_home_view: self.view == View::Home,
            window_visible: unsafe { IsWindowVisible(self.h) != 0 },
            still_foreground: unsafe { GetForegroundWindow() == self.h },
            epoch_unchanged: INPUT_EPOCH.with(InputEpoch::current) == before.epoch,
            has_pending_session_event: has_pending_session_event_since(before.pending_events),
            text_unchanged: get(self.search) == before.text,
        };
        if !keyboard_menu::should_restore_search_focus(ctx) {
            return;
        }
        if preserve_selection
            && self.selected_row() != before.selected_row
            && before.selected_row >= 0
            && (before.selected_row as usize) < self.items.len()
        {
            self.results.select(before.selected_row as usize, false);
        }
        unsafe {
            if GetFocus() != self.search {
                SetFocus(self.search);
            }
            if keyboard_menu::needs_selection_restore(self.search_selection(), before.selection) {
                send(
                    self.search,
                    EM_SETSEL,
                    before.selection.0 as usize,
                    before.selection.1 as isize,
                );
            }
        }
    }
    fn app_context(&mut self, window: HWND, coordinates: isize, home_hit: Option<(usize, POINT)>) -> Res<()> {
        if window != self.active_results() || !matches!(self.view, View::Home | View::Pick) {
            return Ok(());
        }
        let is_keyboard = home_hit.is_none() && coordinates == -1;
        unsafe {
            let mut pos = POINT {
                x: (coordinates as u16 as i16) as i32,
                y: ((coordinates >> 16) as u16 as i16) as i32,
            };
            let selected = if let Some((row, at)) = home_hit {
                if row >= self.items.len() { return Ok(()); }
                pos = at;
                self.select_row(row);
                row
            } else if is_keyboard {
                let idx = self.selected_row();
                if idx < 0 || (idx as usize) >= self.items.len() { return Ok(()) }
                let idx = idx as usize;
                let Some((rect, client)) = self.ensure_row_visible_for_menu(window, idx) else {
                    return Ok(());
                };
                let dpi = GetDpiForWindow(window).max(96) as i32;
                let Some((ax, ay)) = keyboard_menu::keyboard_menu_anchor(
                    box_rect(rect),
                    box_rect(client),
                    16 * dpi / 96,
                ) else {
                    return Ok(());
                };
                pos = POINT { x: ax, y: ay };
                ClientToScreen(window, &mut pos);
                idx
            } else {
                let mut client = pos;
                ScreenToClient(window, &mut client);
                if self.view != View::Pick || self.pick_grid.is_some() { return Ok(()); }
                let point = (client.x as u16 as isize) | ((client.y as u16 as isize) << 16);
                let hit = send(window, LB_ITEMFROMPOINT, 0, point);
                if (hit >> 16) != 0 { return Ok(()) }
                let idx = hit as u16 as usize;
                let Some(rect) = self.row_bounds(idx) else { return Ok(()) };
                if client.y < rect.top || client.y >= rect.bottom { return Ok(()) }
                self.select_row(idx);
                idx
            };
            let Some((_, action)) = self.items.get(selected) else { return Ok(()); };
            let home_before = is_keyboard
                .then(|| self.capture_home_menu_snapshot(selected))
                .flatten();
            let grid_stamp = self.pick_grid.as_ref().map(|_| (self.pick_generation, self.action_stamp()));
            let same_grid = |app: &Self| grid_stamp.is_none_or(|(generation, stamp)| {
                app.pick_generation == generation && app.action_stamp() == stamp && app.pick_pin_is_current()
            });
            if !same_grid(self) || self.pick_grid.as_ref().is_some_and(|grid| !grid.selected(selected)) {
                return Ok(());
            }
            let path = match action {
                Action::Registered(m) => {
                    let id = m.id.clone();
                    let slot = |surface| self.registry.action_supports(&id, surface)
                        .then(|| self.pins.pinned(surface, &id));
                    let targets = context::PinMenu { launcher: slot(Surface::Launcher), panel: slot(Surface::Selection) };
                    if targets.launcher.is_none() && targets.panel.is_none() {
                        return Ok(());
                    }
                    let pick = self.view == View::Pick;
                    if pick && !self.pick_pin_is_current() { return Ok(()); }
                    let stamp = self.action_stamp();
                    let session = self.pick_session;
                    let observe = self.test.then_some(observe_menu_track as fn(Option<i32>));
                    // Recheck before the intentional foreground return to the source.
                    if let Some(surface) = self.with_pick_menu(|app| {
                        context::show_pins(app.h, pos, targets, observe).filter(|_| {
                            same_grid(app) && (!pick || (stamp == app.action_stamp() && session == app.pick_session
                                && app.pick_pin_is_current()))
                        })
                    }) {
                        self.change_action_pin(&id, surface)?;
                        self.restore_home_search_after_menu(home_before, false);
                    } else {
                        self.restore_home_search_after_menu(home_before, true);
                    }
                    return Ok(());
                }
                Action::App(path) => path.clone(),
                _ => return Ok(()),
            };
            let mut next = self.app_history.clone();
            let state = context::MenuState {
                recent: next.recent.contains(&path),
                launcher_pinned: next.launcher.contains(&path),
                panel_pinned: next.panel.contains(&path),
            };
            use context::MenuAction::*;
            let observe = self.test.then_some(observe_menu_track as fn(Option<i32>));
            match self.with_pick_menu(|app| context::show(app.h, pos, state, observe).filter(|_| same_grid(app))) {
                Some(Open) => return self.open_app(path, false),
                Some(OpenLocation) => return context::open_location(&path),
                Some(RunAdmin) => return self.open_app(path, true),
                Some(RemoveRecent) => next.forget_app(&path),
                Some(ToggleLauncherPin) => AppHistory::toggle(&mut next.launcher, path),
                Some(TogglePanelPin) => AppHistory::toggle(&mut next.panel, path),
                None => {
                    self.restore_home_search_after_menu(home_before, true);
                    return Ok(());
                }
            }
            self.save_app_history(next)?;
            self.rebuild();
            if grid_stamp.is_some() && self.view == View::Pick { self.refresh_pick(); }
            self.restore_home_search_after_menu(home_before, false);
        }
        Ok(())
    }
    fn append_home_layout_menu(&self, menu: HMENU) -> bool {
        if self.view != View::Home || unsafe { IsWindowVisible(self.home_layout_buttons[0]) != 0 } {
            return false;
        }
        HOME_LAYOUT_CHOICES.iter().all(|&(id, mode, label, _)| {
            let flags = if mode == self.settings.result_layout { MF_CHECKED } else { MF_UNCHECKED };
            unsafe { AppendMenuW(menu, MF_STRING | flags, id as usize, wide(label).as_ptr()) != 0 }
        })
    }

    fn launcher_menu(&mut self) {
        let stamp = self.action_stamp();
        let session = self.pick_session;
        let command = self.with_pick_menu(|app| unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() { return None; }
            if app.view == View::Pick && app.pick_retry_focus.is_none() {
                let name = if app.settings.panel_grid { "改用列表" } else { "改用四列聚合" };
                AppendMenuW(menu, MF_STRING, NAV_PICK_GRID as usize, wide(name).as_ptr());
            }
            AppendMenuW(menu, MF_STRING, NAV_HOME as usize, wide(app.back_caption()).as_ptr());
            if app.view == View::Home {
                AppendMenuW(menu, MF_STRING, NAV_IMPORT as usize, wide("粘贴图片或文件").as_ptr());
                if app.launcher_object.kind() != InputKind::None {
                    AppendMenuW(menu, MF_STRING, NAV_CLEAR_INPUT as usize, wide("清除输入对象").as_ptr());
                }
                app.append_home_layout_menu(menu);
            }
            if app.view == View::Pick {
                AppendMenuW(menu, MF_STRING, NAV_PLUGINS as usize, wide("本地插件").as_ptr());
            }
            let tools = CreatePopupMenu();
            if !tools.is_null() {
                for (id, name) in [(NAV_ANSWER, "AI 对话"), (NAV_LOG, "快捷指令输出")] {
                    AppendMenuW(tools, MF_STRING, id as usize, wide(name).as_ptr());
                }
                if app.view != View::Pick && !app.translation_output.status.is_empty() {
                    AppendMenuW(tools, MF_STRING, NAV_TRANSLATION as usize, wide("翻译结果").as_ptr());
                }
                if AppendMenuW(menu, MF_POPUP, tools as usize, wide("工具").as_ptr()) == 0 {
                    DestroyMenu(tools);
                }
            }
            let management = CreatePopupMenu();
            if !management.is_null() {
                let side_test = if app.side_test_until.is_some() { "取消侧键测试" } else { "测试侧键长按" };
                AppendMenuW(management, MF_STRING, NAV_SIDE_TEST as usize, wide(side_test).as_ptr());
                for (id, name) in [(NAV_PLUGINS, "插件管理"), (NAV_CONFIG_FILE, "编辑 config.json"), (NAV_RELOAD, "重新读取配置文件")] {
                    if id != NAV_PLUGINS || !matches!(app.view, View::Settings | View::Plugins) {
                        AppendMenuW(management, MF_STRING, id as usize, wide(name).as_ptr());
                    }
                }
                if AppendMenuW(menu, MF_POPUP, management as usize, wide("高级").as_ptr()) == 0 {
                    DestroyMenu(management);
                }
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, NAV_SETTINGS as usize, wide("设置").as_ptr());
            let mut rect: RECT = std::mem::zeroed();
            GetWindowRect(app.more, &mut rect);
            if app.test { observe_menu_track(None); }
            let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_RIGHTALIGN,
                rect.right, rect.bottom, 0, app.h, null());
            if app.test { observe_menu_track(Some(command)); }
            DestroyMenu(menu);
            PostMessageW(app.h, WM_NULL, 0, 0);
            (command != 0 && (command != i32::from(NAV_PICK_GRID)
                || (session == app.pick_session && stamp == app.action_stamp() && app.pick_pin_is_current())))
                .then_some(command as u16)
        });
        match command {
            Some(NAV_PICK_GRID) if self.pick_pin_is_current() => {
                let grouped = !self.settings.panel_grid;
                if let Err(error) = self.apply_panel_grid_preference(grouped) {
                    self.status(&format!("{PANEL_GRID_SAVE_FAILED}{error}"));
                    return;
                }
                if get(self.status).starts_with(PANEL_GRID_SAVE_FAILED) { self.status(""); }
                self.invalidate_pick_click();
                self.refresh_pick();
                if unsafe { GetForegroundWindow() } == self.h { self.focus(); }
            }
            Some(id @ (NAV_HOME_LIST | NAV_HOME_GROUPED)) => self.choose_home_layout(id),
            Some(command) if command != NAV_PICK_GRID => enqueue(Event::Command(command, 0)),
            _ => {}
        }
    }
    fn pick_pin_is_current(&self) -> bool {
        self.pick_action_is_current() && !has_pending_pick_change(&self.hotkeys)
    }

    fn toggle_pin(&mut self) -> Res<()> {
        if self.view == View::Pick && !self.pick_pin_is_current() { return Ok(()); }
        if !matches!(self.view, View::Home | View::Pick) {
            return Ok(());
        }
        let idx = self.selected_row();
        if idx < 0 {
            return Err("请先选一个动作。".into());
        }
        let Some((_, Action::Registered(m))) = self.items.get(idx as usize) else {
            return Err("固定只适用于插件和内置动作。".into());
        };
        let id = m.id.clone();
        self.change_action_pin(&id, m.surface)
    }
    fn change_action_pin(&mut self, id: &str, surface: Surface) -> Res<()> {
        if !self.registry.action_supports(id, surface) {
            return Err("这个动作不支持该入口。".into());
        }
        let mut next = self.pins.clone();
        let pinned = next.toggle(surface, id);
        if !self.test {
            let dir = self.config.parent().ok_or("配置目录不存在。")?;
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let json = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
            native::save_json(dir, "pinned-actions.json", &json)?;
        }
        self.pins = next;
        let grid = self.pick_grid.is_some();
        self.rebuild();
        if let Some(i) = self
            .items
            .iter()
            .position(|(_, a)| matches!(a,Action::Registered(x) if x.id==id))
        {
            self.select_row(i);
        }
        if grid && self.view == View::Pick { self.refresh_pick(); }
        let name = if surface == Surface::Launcher { "搜索框" } else { "超级面板" };
        self.status(&if pinned {
            format!("已固定到{name}；只有条件匹配时才出现。")
        } else {
            format!("已取消固定到{name}。")
        });
        Ok(())
    }
    fn plugin_dir(&self) -> PathBuf {
        self.config.parent().unwrap_or(&self.exe).join("plugins")
    }
    fn invalidate_action_catalog(&mut self) {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        INPUT_EPOCH.with(InputEpoch::invalidate);
        self.invalidate_pick_click();
    }

    fn change_plugin_visibility(&mut self, surface: Surface, button: HWND) -> Res<()> {
        if self.view != View::Plugins || unsafe { IsWindowVisible(button) } == 0 {
            return Ok(());
        }
        let Some((_, Action::PluginToggle(id))) = self.items.get(self.selected_row() as usize) else {
            return Ok(());
        };
        let user = self.config.parent().ok_or("找不到配置目录。")?;
        self.registry.toggle_visibility(user, id, surface)?;
        self.invalidate_action_catalog();
        self.refresh_plugin_details();
        self.status("插件入口偏好已保存。");
        Ok(())
    }

    fn refresh_registry(&mut self) {
        self.invalidate_action_catalog();
        let user = self.config.parent().unwrap_or(&self.exe);
        self.registry = Registry::load(&self.settings, &self.exe, user);
        let invalid_credit = self.busy.as_ref().and_then(|job| job.launcher_use.as_ref())
            .is_some_and(|(plugin, id)| match plugin.as_str() {
                plugins::SHORTCUTS => !self.registry.shortcut_history_eligible(id),
                launcher_history::PRESET_HISTORY => !self.preset_history_eligible(id),
                _ => false,
            });
        if invalid_credit {
            if let Some(job) = &mut self.busy {
                // Later refreshes cannot restore credit for this particular execution.
                job.launcher_use = None;
            }
        }
        if !self.registry.errors.is_empty() {
            self.status(&format!(
                "忽略了 {} 个插件配置问题；第一个：{}",
                self.registry.errors.len(),
                self.registry.errors[0]
            ));
        }
    }
    fn rescan_plugins(&mut self) {
        self.plugin_import_pending = None;
        let selected = self.items.get(self.selected_row().max(0) as usize)
            .and_then(|(_, action)| match action {
                Action::PluginToggle(id) => Some(id.clone()),
                _ => None,
            });
        self.refresh_registry();
        self.rebuild();
        if let Some(index) = self.items.iter().position(|(_, action)| {
            matches!(action, Action::PluginToggle(id) if Some(id) == selected.as_ref())
                || selected.is_none() && matches!(action, Action::PluginIssues)
        }) {
            self.select_row(index);
        }
        self.refresh_plugin_details();
        let count = self.registry.errors.len();
        let busy_note = if self.plugin_import_job.is_some() { "（后台仍在导入插件…）" } else { "" };
        self.status(&if count == 0 {
            format!("插件列表已刷新，未发现加载问题。{busy_note}")
        } else {
            format!("插件列表已刷新。选择「加载问题」查看 {count} 条诊断。{busy_note}")
        });
    }
    fn import_external_plugin(&mut self) -> Res<()> {
        if self.view != View::Plugins || self.plugin_import_open {
            return Ok(());
        }
        if self.plugin_import_job.is_some() {
            self.status(PLUGIN_IMPORT_BUSY);
            return Ok(());
        }
        let picker_focus = unsafe { GetFocus() };
        self.plugin_import_open = true;
        let picked = if self.test {
            if let Some(fixture) = self.plugin_import_fixture.take() {
                Ok(fixture)
            } else {
                plugin_import::pick_plugin_folder(self.h)
            }
        } else {
            plugin_import::pick_plugin_folder(self.h)
        };
        self.plugin_import_open = false;
        let chosen = picked?;
        if self.view != View::Plugins {
            return Ok(());
        }
        let outcome = match chosen {
            None => {
                self.status("已取消导入插件。");
                Ok(())
            }
            Some(source) => self.start_plugin_import(source),
        };
        if self.view == View::Plugins
            && !picker_focus.is_null()
            && unsafe {
                IsWindowVisible(picker_focus) != 0
                    && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(picker_focus) != 0
            }
        {
            unsafe { SetFocus(picker_focus); }
        }
        outcome
    }
    fn start_plugin_import(&mut self, source: PathBuf) -> Res<()> {
        if self.plugin_import_job.is_some() {
            self.status(PLUGIN_IMPORT_BUSY);
            return Ok(());
        }
        let user_dir = self.config.parent().ok_or("找不到配置目录。")?.to_path_buf();
        let app_dir = self.exe.clone();
        let loaded_packages = self.registry.packages.clone();
        self.plugin_import_seq = self.plugin_import_seq.wrapping_add(1).max(1);
        let job_id = self.plugin_import_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        let bridge = self.bridge.clone();
        let gate = if self.test { self.plugin_import_test_gate.take() } else { None };
        let measure = self.test;
        let worker_user_dir = user_dir.clone();
        let worker_app_dir = app_dir.clone();
        let worker_cancel = Arc::clone(&cancel);

        self.plugin_import_pending = None;
        self.plugin_import_last_bench = None;
        self.plugin_import_job = Some(PluginImportJob {
            id: job_id,
            user_dir,
            app_dir,
            cancel,
        });
        self.status(PLUGIN_IMPORT_BUSY);

        if thread::Builder::new()
            .name("qingdock-plugin-import".into())
            .spawn(move || {
                if let Some(gate) = gate {
                    gate.worker_pause();
                }
                let started = measure.then(std::time::Instant::now);
                let result = plugin_import::import_plugin_package_cancellable(
                    &plugin_import::ImportRequest {
                        source: &source,
                        user_dir: &worker_user_dir,
                        app_dir: &worker_app_dir,
                        loaded_packages: &loaded_packages,
                    },
                    Some(&worker_cancel),
                );
                let import_us = started.map_or(0, |t| t.elapsed().as_micros() as u64);
                bridge.send(Worker::PluginImportDone {
                    id: job_id,
                    result,
                    import_us,
                });
            })
            .is_err()
        {
            self.plugin_import_job = None;
            return Err("无法启动后台导入任务。".into());
        }
        Ok(())
    }
    fn take_matching_pending_plugin_import(&mut self) -> Option<PendingPluginImport> {
        let pending = self.plugin_import_pending.take()?;
        if self.config.parent() == Some(pending.user_dir.as_path()) && self.exe == pending.app_dir {
            Some(pending)
        } else {
            None
        }
    }
    fn apply_plugin_import_outcome_on_plugins_view(
        &mut self,
        outcome: PendingPluginImportOutcome,
        preserve_selected: Option<&str>,
    ) {
        match outcome {
            PendingPluginImportOutcome::Imported { id, name, folder_name } => {
                let target_id = preserve_selected.unwrap_or(&id);
                if let Some(index) = self.items.iter().position(|(_, action)| {
                    matches!(action, Action::PluginToggle(k) if k == target_id)
                }) {
                    self.select_row(index);
                }
                self.refresh_plugin_details();
                let suffix = if self.registry.errors.is_empty() {
                    "默认已停用，确认信任后再手动启用。".to_string()
                } else {
                    format!("默认已停用；另有 {} 条加载问题可查看。", self.registry.errors.len())
                };
                self.status(&format!("已导入插件「{name}」（{folder_name}）。{suffix}"));
            }
            PendingPluginImportOutcome::Failed(error) => {
                self.refresh_plugin_details();
                self.status(&error);
            }
        }
    }
    fn finish_plugin_import(
        &mut self,
        id: u64,
        result: Res<plugin_import::ImportedPlugin>,
        import_us: u64,
    ) {
        if !self.plugin_import_job.as_ref().is_some_and(|job| job.id == id) {
            return;
        }
        let Some(job) = self.plugin_import_job.take() else { return; };
        if self.quit
            || self.config.parent() != Some(job.user_dir.as_path())
            || self.exe != job.app_dir
        {
            return;
        }
        let outcome = match result {
            Ok(imported) => PendingPluginImportOutcome::Imported {
                id: imported.id,
                name: imported.name,
                folder_name: imported.folder_name,
            },
            Err(error) => PendingPluginImportOutcome::Failed(error),
        };
        if self.view == View::Plugins {
            let ui_started = self.test.then(std::time::Instant::now);
            match outcome {
                PendingPluginImportOutcome::Imported { .. } => {
                    let focus = unsafe { GetFocus() };
                    let keep_detail_focus = focus == self.plugin_settings_button
                        || self.plugin_visibility_buttons.contains(&focus);
                    let prev_selected = if keep_detail_focus {
                        self.items.get(self.selected_row().max(0) as usize).and_then(|(_, action)| {
                            match action {
                                Action::PluginToggle(k) => Some(k.clone()),
                                _ => None,
                            }
                        })
                    } else {
                        None
                    };
                    self.refresh_registry();
                    self.rebuild();
                    self.apply_plugin_import_outcome_on_plugins_view(outcome, prev_selected.as_deref());
                }
                PendingPluginImportOutcome::Failed(error) => {
                    self.status(&error);
                }
            }
            if self.test {
                let ui_us = ui_started.map_or(0, |t| t.elapsed().as_micros() as u64);
                self.plugin_import_last_bench = Some((import_us, ui_us));
            }
        } else {
            self.plugin_import_pending = Some(PendingPluginImport {
                user_dir: job.user_dir,
                app_dir: job.app_dir,
                outcome,
            });
            if self.test {
                self.plugin_import_last_bench = Some((import_us, 0));
            }
        }
    }
    fn toggle_plugin(&mut self, id: &str) -> Res<()> {
        let old = self
            .registry
            .packages
            .iter()
            .find(|p| p.id == id)
            .ok_or("未找到插件。")?;
        let desc = old.name.clone();
        let next = !old.enabled;
        if next
            && old.root.is_some()
            && dialog(
                self.h,
                &format!(
                    "启用「{}」？

启用后会显示它的动作；只有你执行并确认时才会启动程序。外部插件没有系统沙箱，只启用信任的来源。",
                    desc
                ),
                "启用外部插件",
                MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2,
            ) != IDOK
        {
            return Ok(());
        }
        let parent = self.config.parent().ok_or("找不到配置目录。")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        native::save_plugin_state(parent, &self.registry.toggled_json(id)?)?;
        if !next && id == plugins::ANYWHERE {
            if let Some(j) = &self.busy {
                if matches!(j.kind, Job::Assistant | Job::Translation) {
                    j.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        self.refresh_registry();
        self.render();
        if let Some(n) = self
            .items
            .iter()
            .position(|(_, a)| matches!(a,Action::PluginToggle(k) if k==id))
        {
            send(self.list, LB_SETCURSEL, n, 0);
        }
        self.refresh_plugin_details();
        let problem = self
            .registry
            .packages
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| p.problem.as_deref());
        self.status(&format!(
            "{}：{}",
            desc,
            problem.unwrap_or(if next { "已启用" } else { "已停用" })
        ));
        Ok(())
    }
    fn hotkey_registration_issue(&self) -> Option<&'static str> {
        if self.test { None } else { self.hotkeys.registration_issue(&self.settings) }
    }
    fn explicit_reload_blocker(&self) -> Option<String> {
        if let Some(panel) = &self.settings_panel {
            return Some(match panel.area() {
                SettingsArea::Host => SETTINGS_RELOAD_DRAFT,
                SettingsArea::Anywhere => "AI Anywhere 设置仍打开。若要放弃，请点「取消」后重新读取。磁盘已改变时无法保存。",
                SettingsArea::Shortcuts => "快捷指令设置仍打开。若要放弃，请点「取消」后重新读取。磁盘已改变时无法保存。",
            }.into());
        }
        let names: Vec<_> = self.plugin_settings_drafts.iter().flatten()
            .filter(|panel| !panel.pristine_when_parked())
            .map(|panel| match panel.area() {
                SettingsArea::Anywhere => "AI Anywhere",
                SettingsArea::Shortcuts => "快捷指令",
                SettingsArea::Host => "宿主设置",
            })
            .collect();
        (!names.is_empty()).then(|| format!(
            "以下插件仍有草稿：{}。磁盘已改变时无法保存。若要放弃，请在相应设置点「取消」后重新读取。",
            names.join("、")
        ))
    }

    fn apply_disk_reload(
        &mut self,
        register: impl FnOnce(&mut Hotkeys, HWND, &Settings) -> Res<()>,
    ) -> Res<()> {
        if let Some(message) = self.explicit_reload_blocker() { return Err(message); }
        let revision = ConfigRevision::read(&self.config)?;
        let draft = revision.settings()?;
        register(&mut self.hotkeys, self.h, &draft)?;
        self.settings = draft;
        self.config_revision = Some(revision);
        // Reopen read-only editors from the new file after a successful reload.
        self.plugin_settings_drafts = [None, None];
        Ok(())
    }

    fn reload(&mut self, announce: bool) {
        if let Some(message) = announce.then(|| self.explicit_reload_blocker()).flatten() {
            if let Some(panel) = &self.settings_panel { panel.show_error(&message); }
            self.status(&message);
            return;
        }
        if self.test { return; }
        let mut warning = None;
        if !announce {
            match ConfigRevision::read(&self.config).and_then(|revision|
                revision.settings().map(|settings| (settings, revision))
            ) {
                Ok((draft, revision)) => {
                    self.settings = draft;
                    self.config_revision = Some(revision);
                }
                Err(e) => warning = Some(e),
            }
            match Hotkeys::desired(&self.settings) {
                Ok(keys) if self.hotkeys.initial(self.h, keys) => {}
                _ if warning.is_none() => warning = self.hotkey_registration_issue().map(str::to_owned),
                _ => {},
            }
        } else {
            match self.apply_disk_reload(|hotkeys, window, draft| {
                hotkeys.replace(window, Hotkeys::desired(draft)?, || Ok(()))
            }) {
                Err(e) => warning = Some(e),
                Ok(()) => self.status("配置已重载。"),
            }
        }
        self.refresh_configuration(announce, true);
        if let Some(message) = warning {
            self.status(&message);
        }
    }
    fn request_app_index(&mut self) {
        let idx = self.index_gen.wrapping_add(1);
        let now = std::time::Instant::now();
        let b = self.bridge.clone();
        let local = self.settings.local_launch.clone();
        if thread::Builder::new().name("qingdock-app-index".into()).spawn(move || {
            let mut seen = local.as_slice().iter()
                .map(|e| e.path().to_string_lossy().to_lowercase())
                .collect::<std::collections::HashSet<_>>();
            let mut apps = local.as_slice().iter().map(|e| {
                let label = e.label().to_owned();
                let alias = e.search_alias().filter(|a| !a.eq_ignore_ascii_case(&label));
                let key = alias.map_or_else(|| label.clone(), |a| format!("{label} {a}"));
                IndexedApp { search: SearchKey::new(&key), label, path: e.path().to_path_buf() }
            }).collect::<Vec<_>>();
            apps.extend(native::apps().into_iter()
                .filter(|(_, path)| seen.insert(path.to_string_lossy().to_lowercase()))
                .map(|(label, path)| IndexedApp { search: SearchKey::new(&label), label, path }));
            b.send(Worker::IndexReady(idx, apps));
        }).is_ok() {
            self.index_gen = idx;
            self.index_scan_at = Some(now);
        }
    }

    fn refresh_configuration(&mut self, retry_mouse: bool, refresh_apps: bool) {
        self.finish_side_test(SIDE_TEST_CANCELED);
        self.side_test_notice = None;
        if refresh_apps { self.request_app_index(); }
        self.mouse_registration_issue = mouse::configure(
            self.h,
            &self.settings.mouse_side_button,
            self.settings.mouse_hold_ms,
            retry_mouse,
        ).err();
        if let Some(dir) = self.config.parent() {
            match Pins::load(&dir.join("pinned-actions.json")) {
                Ok(x) => self.pins = x,
                Err(e) => self.status(&format!("固定动作未重载：{e}")),
            }
        }
        self.refresh_registry();
        self.remember();
        self.render();
    }
    fn side_test_report(&mut self, notice: &'static str) {
        self.side_test_notice = Some(notice);
        if let Some(panel) = &self.settings_panel { panel.show_error(notice); }
    }

    fn finish_side_test(&mut self, notice: &'static str) {
        if self.side_test_until.take().is_some() {
            unsafe { KillTimer(self.h, SIDE_TEST_TIMER); }
            self.side_test_report(notice);
        }
    }

    fn toggle_side_test(&mut self) -> Res<()> {
        self.graphical_settings()?;
        if self.side_test_until.is_some() {
            self.finish_side_test(SIDE_TEST_CANCELED);
        } else if self.settings.mouse_side_button.eq_ignore_ascii_case("off") {
            self.side_test_report("当前侧键已关闭。请先保存 Back 或 Forward。");
        } else if self.mouse_registration_issue.is_some() {
            self.side_test_report("侧键监听未生效。请检查设置后重新读取配置。");
        } else if self.selection_read.is_some() {
            self.side_test_report("仍在读取上一处选区，结束后再测试。");
        } else if unsafe { SetTimer(self.h, SIDE_TEST_TIMER, SIDE_TEST_MS, None) } == 0 {
            self.side_test_report("无法启动本次侧键测试。");
        } else {
            self.side_test_until = Some(std::time::Instant::now()
                + std::time::Duration::from_millis(u64::from(SIDE_TEST_MS)));
            self.side_test_report(SIDE_TEST_READY);
        }
        Ok(())
    }

    fn graphical_settings(&mut self) -> Res<()> {
        if self.view == View::Home {
            self.settings_home_layout = self.home_layout_snapshot();
        } else if self.settings_panel.is_none() {
            self.settings_home_layout = None;
        }
        if self.settings_panel.is_none() {
            let panel = settings_ui::Panel::open(
                self.h,
                &self.settings,
                self.config.parent().unwrap_or(&self.exe),
                &self.exe,
            )?;
            let keyboard = self.hotkey_registration_issue();
            match (keyboard, self.mouse_registration_issue) {
                (Some(keys), Some(mouse)) => panel.show_error(&format!("{keys} {mouse}")),
                (Some(issue), None) | (None, Some(issue)) => panel.show_error(issue),
                (None, None) => {}
            }
            self.settings_panel = Some(panel);
        }
        if let (Some(panel), Some(notice)) = (&self.settings_panel, self.side_test_notice) {
            panel.show_error(notice);
        }
        if let Some(panel) = &mut self.settings_panel {
            panel.resume(&self.settings);
        }
        self.switch(View::Settings);
        self.reveal();
        Ok(())
    }

    fn builtin_settings_area(&self) -> Option<SettingsArea> {
        self.settings_panel.as_ref().map(settings_ui::Panel::area)
            .filter(|area| *area != SettingsArea::Host)
    }

    fn builtin_settings_identity(area: SettingsArea) -> (usize, &'static str) {
        match area {
            SettingsArea::Anywhere => (0, plugins::ANYWHERE),
            SettingsArea::Shortcuts => (1, plugins::SHORTCUTS),
            SettingsArea::Host => unreachable!("host settings do not belong to a plugin"),
        }
    }

    fn open_builtin_settings(&mut self) -> Res<()> {
        if self.view != View::Plugins || unsafe { IsWindowVisible(self.plugin_settings_button) } == 0 {
            return Ok(());
        }
        let Some((_, Action::PluginToggle(id))) = self.items.get(self.selected_row() as usize) else {
            return Ok(());
        };
        let area = match id.as_str() {
            plugins::ANYWHERE => SettingsArea::Anywhere,
            plugins::SHORTCUTS => SettingsArea::Shortcuts,
            _ => return Ok(()),
        };
        if !self.registry.packages.iter().any(|package| package.id == *id && package.root.is_none()) {
            return Ok(());
        }
        let (index, _) = Self::builtin_settings_identity(area);
        let mut editor = match self.plugin_settings_drafts[index].take() {
            Some(editor) => editor,
            None => settings_ui::Panel::open_area(self.h, &self.settings,
                self.config.parent().unwrap_or(&self.exe), &self.exe, area)?,
        };
        editor.resume(&self.settings);
        self.parked_host_settings = self.settings_panel.replace(editor);
        self.switch(View::Settings);
        Ok(())
    }

    fn detach_builtin_settings(&mut self, keep_draft: bool) -> Option<SettingsArea> {
        let area = self.builtin_settings_area()?;
        let (index, _) = Self::builtin_settings_identity(area);
        let mut editor = self.settings_panel.take()?;
        editor.park(&self.settings);
        if keep_draft { self.plugin_settings_drafts[index] = Some(editor); }
        self.settings_panel = self.parked_host_settings.take();
        Some(area)
    }

    fn return_to_plugins(&mut self, keep_draft: bool) {
        let Some(area) = self.detach_builtin_settings(keep_draft) else { return; };
        let (_, id) = Self::builtin_settings_identity(area);
        self.switch(View::Plugins);
        if let Some(row) = self.items.iter().position(|(_, action)| {
            matches!(action, Action::PluginToggle(found) if found == id)
        }) {
            self.select_row(row);
            self.refresh_plugin_details();
            if unsafe { IsWindowVisible(self.plugin_settings_button) } != 0 {
                unsafe { SetFocus(self.plugin_settings_button); }
            }
        }
    }

    fn ensure_config_revision(&self) -> Res<()> {
        let disk = ConfigRevision::read(&self.config)?;
        if self.config_revision.as_ref() == Some(&disk) { Ok(()) }
        else { Err(SETTINGS_FILE_CONFLICT.into()) }
    }

    fn home_layout_snapshot(&self) -> Option<HomeLayoutSnapshot> {
        if self.items_view != Some(View::Home) {
            return None;
        }
        let selected = usize::try_from(self.results.selected()).ok();
        let top = self.results.first_visible();
        Some(HomeLayoutSnapshot {
            search_range: self.search_selection(),
            selected: selected
                .and_then(|row| self.items.get(row))
                .map(|(_, action)| action.clone()),
            selected_visible: selected
                .is_some_and(|row| self.results.visible_bounds(row).is_some()),
            viewport: self
                .results
                .visible_bounds(top)
                .zip(self.items.get(top))
                .map(|(rect, (_, action))| (action.clone(), rect.top)),
        })
    }

    fn restore_home_layout(&mut self, snapshot: HomeLayoutSnapshot) -> bool {
        self.restore_home_layout_by(snapshot, Action::same_target)
    }

    fn restore_home_layout_by(
        &mut self, snapshot: HomeLayoutSnapshot, selected_matches: impl Fn(&Action, &Action) -> bool,
    ) -> bool {
        let find = |target: &Action| {
            self.items
                .iter()
                .position(|(_, action)| target.same_target(action))
        };
        if let Some((row, top)) = snapshot
            .viewport
            .as_ref()
            .and_then(|(action, top)| find(action).map(|i| (i, *top)))
        {
            self.results.restore_viewport(row, top);
        }
        let row = snapshot.selected.as_ref().and_then(|target| self.items.iter()
            .position(|(_, action)| selected_matches(target, action)));
        if let Some(row) = row {
            self.results.select(row, snapshot.selected_visible);
        } else {
            self.results.clear_selection();
        }
        send(self.search, EM_SETSEL, snapshot.search_range.0 as usize, snapshot.search_range.1 as isize);
        self.refresh_inline_preview();
        self.request_visible_icons();
        snapshot.selected.is_some() && row.is_none()
    }

    fn restore_settings_home(&mut self) {
        if let Some(snapshot) = self.settings_home_layout.take() {
            if self.restore_home_layout(snapshot) {
                self.status("原选中项已不在结果中，请重新选择。");
            }
        }
    }

    fn apply_graphical_settings(&mut self, edit: settings_ui::SettingsDraft) -> Res<()> {
        self.ensure_config_revision()?;
        let draft = SettingsArea::Host.merge(&self.settings, &edit.settings);
        let parent = self.config.parent().ok_or("找不到配置目录。")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let data = serde_json::to_string_pretty(&draft).map_err(|e| e.to_string())?;
        if data.len() as u64 > ConfigRevision::MAX_BYTES { return Err("配置超过 2 MiB。".into()); }
        let config = &self.config;
        let previous = &self.config_revision;
        self.hotkeys.replace(self.h, Hotkeys::desired(&draft)?, || {
            if previous.as_ref() != Some(&ConfigRevision::read(config)?) {
                return Err(SETTINGS_FILE_CONFLICT.into());
            }
            native::save_json(parent, "config.json", &data)
        })?;
        self.config_revision = Some(ConfigRevision::File(data));
        let refresh_apps = self.settings.local_launch != draft.local_launch;
        let home_snapshot = self.settings_home_layout.take()
            .or_else(|| (self.settings.result_layout != draft.result_layout)
                .then(|| self.home_layout_snapshot()).flatten());
        self.settings = draft;
        self.finish_side_test(SIDE_TEST_CANCELED);
        self.side_test_notice = None;
        self.settings_panel = None;
        self.switch(View::Home);
        self.refresh_configuration(false, refresh_apps);
        let removed = home_snapshot.is_some_and(|snapshot| self.restore_home_layout(snapshot));
        self.status(if removed {
            "配置已保存。原选中项已不在结果中，请重新选择。"
        } else {
            self.mouse_registration_issue.unwrap_or("配置已保存。")
        });
        Ok(())
    }

    fn apply_builtin_settings(&mut self, area: SettingsArea, edit: settings_ui::SettingsDraft) -> Res<()> {
        self.ensure_config_revision()?;
        let mut draft = area.merge(&self.settings, &edit.settings);
        match area {
            SettingsArea::Anywhere => draft.repair_preset_history_ids(native::new_shortcut_history_id)?,
            SettingsArea::Shortcuts => draft.repair_shortcut_history_ids(native::new_shortcut_history_id)?,
            SettingsArea::Host => return Err("请从插件管理打开此设置。".into()),
        }
        let data = serde_json::to_string_pretty(&draft).map_err(|e| e.to_string())?;
        Settings::parse(&data)?;
        if data.len() as u64 > ConfigRevision::MAX_BYTES { return Err("配置超过 2 MiB。".into()); }
        let parent = self.config.parent().ok_or("找不到配置目录。")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let persist = || {
            self.ensure_config_revision()?;
            native::save_json(parent, "config.json", &data)
        };
        if area == SettingsArea::Anywhere {
            edit.credentials.commit_with(persist)?;
        } else {
            persist()?;
        }
        self.config_revision = Some(ConfigRevision::File(data));
        self.settings = draft;
        self.refresh_registry();
        self.return_to_plugins(false);
        Ok(())
    }

    fn apply_appearance(&mut self, change: AppearanceChange) -> Res<()> {
        if !change.changes(&self.settings) { return Ok(()); }
        self.save_config_field(|raw| change.update_json(raw))?;
        change.apply(&mut self.settings);
        Ok(())
    }

    fn update_home_layout_buttons(&self, visible: bool) {
        unsafe {
            if !visible && self.home_layout_buttons.contains(&GetFocus()) && GetForegroundWindow() == self.h {
                SetFocus(self.more);
            }
            for (button, (_, mode, label, active_label)) in
                self.home_layout_buttons.into_iter().zip(HOME_LAYOUT_CHOICES)
            {
                let active = self.settings.result_layout == mode;
                if (GetWindowLongPtrW(button, GWLP_USERDATA) != 0) != active {
                    SetWindowLongPtrW(button, GWLP_USERDATA, isize::from(active));
                    set(button, if active { active_label } else { label });
                }
                if (GetWindowLongW(button, GWL_STYLE) as u32 & WS_VISIBLE != 0) != visible {
                    show(button, visible);
                }
            }
        }
    }

    fn choose_home_layout(&mut self, id: u16) {
        if self.view != View::Home || unsafe { GetForegroundWindow() != self.h || IsWindowVisible(self.h) == 0 } {
            return;
        }
        let Some(&(_, mode, _, _)) = HOME_LAYOUT_CHOICES.iter().find(|choice| choice.0 == id) else { return; };
        if self.settings.result_layout == mode { return; }
        if let Err(error) = self.apply_appearance(AppearanceChange::Layout(mode)) {
            self.status(&format!("{HOME_LAYOUT_SAVE_FAILED}{error}"));
            return;
        }
        // Keep the same edit/object and ranked actions. Only the native result
        // geometry changes, so callbacks from the old layout must go stale.
        HOME_RESULT_ROWS.with(|rows| rows.set(rows.get().wrapping_add(1)));
        self.home_keyboard_choice = None;
        self.grouped_arrow_navigation = false;
        self.layout();
        let old_error = self.home_feedback.borrow().starts_with(HOME_LAYOUT_SAVE_FAILED);
        if old_error { self.status(""); }
    }

    fn apply_panel_grid_preference(&mut self, grouped: bool) -> Res<()> {
        if self.settings.panel_grid == grouped { return Ok(()); }
        self.save_config_field(|raw| core::patch_panel_grid(raw, grouped))?;
        self.settings.panel_grid = grouped;
        Ok(())
    }

    fn save_config_field(&mut self, patch: impl FnOnce(&str) -> Res<String>) -> Res<()> {
        self.ensure_config_revision()?;
        let baseline = self.config_revision.as_ref().ok_or(SETTINGS_FILE_CONFLICT)?;
        let raw = match baseline {
            ConfigRevision::Missing => "{}",
            ConfigRevision::File(raw) => raw,
        };
        let data = patch(raw)?;
        if data.len() as u64 > ConfigRevision::MAX_BYTES { return Err("配置超过 2 MiB。".into()); }
        let parent = self.config.parent().ok_or("找不到配置目录。")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        native::save_json_checked(parent, "config.json", &data, || self.ensure_config_revision())?;
        self.config_revision = Some(ConfigRevision::File(data));
        Ok(())
    }

    fn process_settings_outcome(&mut self) {
        while self.view == View::Settings {
            let area = self.builtin_settings_area();
            let Some(result) = self.settings_panel.as_mut().and_then(|p| p.take_outcome()) else {
                break;
            };
            match result {
                settings_ui::Outcome::Appearance(change) if area.is_none() => {
                    let changed = change.changes(&self.settings);
                    let outcome = self.apply_appearance(change);
                    if let Some(panel) = &mut self.settings_panel {
                        panel.set_appearance(change.current(&self.settings));
                        if let Err(error) = &outcome {
                            panel.show_error(error);
                        }
                    }
                    if changed && outcome.is_ok() && matches!(change, AppearanceChange::Theme(_)) {
                        self.refresh_theme();
                    }
                }
                settings_ui::Outcome::Appearance(_) => {}
                settings_ui::Outcome::Back => self.return_to_plugins(true),
                settings_ui::Outcome::Cancel if area.is_some() => self.return_to_plugins(false),
                settings_ui::Outcome::Cancel => {
                    self.finish_side_test(SIDE_TEST_CANCELED);
                    self.side_test_notice = None;
                    self.settings_panel = None;
                    self.switch(View::Home);
                }
                settings_ui::Outcome::OpenPlugins => {
                    self.plugins_return_to_settings = true;
                    self.switch(View::Plugins);
                }
                settings_ui::Outcome::Save(edit) => {
                    let saved = match area {
                        Some(area) => self.apply_builtin_settings(area, edit),
                        None => self.apply_graphical_settings(edit),
                    };
                    if let Err(error) = saved {
                        if let Some(panel) = &mut self.settings_panel { panel.show_error(&error); }
                    }
                }
            }
        }
    }

    fn invalidate_pick_session(&mut self) {
        INPUT_EPOCH.with(InputEpoch::invalidate);
        self.pick_session = self.pick_session.wrapping_add(1);
        self.clear_pick_grid();
        self.pick_origin = None;
        self.pick_retry_focus = None;
        self.pick_refresh_pending.set(None);
        self.invalidate_pick_click();
    }

    fn dismiss(&mut self) {
        if let Some(panel) = &mut self.settings_panel { panel.abandon_catalog(); }
        self.home_clear_undo = None;
        self.show_focused_home_help(false);
        self.url_consent = None;
        self.url_commit_ready = false;
        self.discard_selection_read();
        self.finish_side_test(SIDE_TEST_CANCELED);
        self.paste_target = None;
        self.invalidate_pick_session();
        self.grouped_arrow_navigation = false;
        self.suppress_context_keyup = None;
        self.remember();
        show(self.h, false);
        if self.system_preview.is_some() { self.refresh_inline_preview(); }
        if self.view == View::Pick { self.clear_pick_window_state(); }
    }

    fn hide_after_open(&mut self) {
        self.home_clear_undo = None;
        if self.view == View::Pick {
            self.dismiss();
        } else {
            show(self.h, false);
            if self.system_preview.is_some() { self.refresh_inline_preview(); }
        }
    }

    fn dismiss_and_return(&mut self) {
        if self.view == View::Pick && unsafe { GetForegroundWindow() == self.h } {
            if let Some(origin) = self.pick_origin.and_then(PickOrigin::target) {
                // Windows may decline activation. Do not attach input queues,
                // simulate keys, or bring back the old window after another app wins.
                unsafe { SetForegroundWindow(origin); }
            }
        }
        self.dismiss();
    }

    fn reveal_launcher(&mut self) {
        self.discard_selection_read();
        // The primary entry opens the launcher, not a previously captured
        // selection. Settings and full conversation still recall their own page.
        if self.view == View::Pick { self.switch(View::Home); }
        if self.view == View::Home && self.launcher_history_dirty {
            // Refresh on the next summon without re-targeting an existing selection.
            let previous = usize::try_from(self.selected_row()).ok()
                .and_then(|row| self.items.get(row)).map(|(_, item)| item.clone());
            self.rebuild_with_selection(RebuildSelection::Restore(previous.as_ref()));
        }
        self.reveal();
        // Recheck installed apps only when a person uses the launcher after
        // the index is old. Keep the prior index visible while the worker runs.
        if !self.test && self.view == View::Home
            && app_index_due(self.index_scan_at, std::time::Instant::now())
        {
            self.request_app_index();
        }
    }

    fn launcher_hotkey(&mut self) {
        if self.view != View::Pick && unsafe { IsWindowVisible(self.h) != 0 && GetForegroundWindow() == self.h } {
            self.dismiss();
        } else {
            self.reveal_launcher();
        }
    }

    fn external_focus_changed(&mut self) {
        if self.home_help_visible.get() && unsafe { GetForegroundWindow() != self.h } {
            self.show_focused_home_help(false);
        }
        self.suppress_context_keyup = None;
        if self.selection_read.as_ref().is_some_and(|read|
            unsafe { GetForegroundWindow() } as usize != read.origin.window)
        {
            self.discard_selection_read();
        }
        if !self.view.dismiss_on_external_focus() {
            return;
        }
        unsafe {
            let foreground = GetForegroundWindow();
            if self.pick_retry_source_changed(foreground) {
                self.dismiss();
                return;
            }
            if foreground.is_null() || foreground == self.h || IsWindowVisible(self.h) == 0 {
                return;
            }
            if self.view == View::Pick {
                if self.panel_fallback_source != 0 && foreground as usize == self.panel_fallback_source {
                    return;
                }
            }
            let mut our_pid = 0;
            let mut other_pid = 0;
            GetWindowThreadProcessId(self.h, &mut our_pid);
            GetWindowThreadProcessId(foreground, &mut other_pid);
            if our_pid != 0 && other_pid != 0 && our_pid != other_pid {
                self.dismiss();
            }
        }
    }
    fn open_config(&mut self) -> Res<()> {
        use std::io::Write;
        let folder = self.config.parent().ok_or("找不到配置目录。")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        if !self.config.exists() {
            let s = serde_json::to_string_pretty(&self.settings).map_err(|e| e.to_string())?;
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&self.config) {
                Ok(mut file) => {
                    file.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                    if self.config_revision == Some(ConfigRevision::Missing) {
                        self.config_revision = Some(ConfigRevision::File(s));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let root = std::env::var_os("SystemRoot").ok_or("无法找到 Windows 路径。")?;
        std::process::Command::new(PathBuf::from(root).join("System32/notepad.exe"))
            .arg(&self.config)
            .spawn()
            .map_err(|e| format!("无法打开记事本：{e}"))?;
        self.status("手动编辑 config.json 后请点「重新读取配置文件」；设置页保存后立即生效。");
        Ok(())
    }
    fn capture(&mut self) {
        let source = unsafe { GetForegroundWindow() } as usize;
        self.capture_from(source, None, false);
    }
    fn discard_selection_read(&mut self) {
        // A UIA/clipboard call already in progress may still need to finish
        // safely. Keep its single-flight slot occupied until its reply arrives.
        if let Some(pending) = &self.selection_read { pending.cancel.store(true, Ordering::Release); }
    }
    fn capture_origin_for_reply(&mut self, request: u64) -> Option<(PickOrigin, bool)> {
        if self.selection_read.as_ref()?.request != request { return None; }
        let pending = self.selection_read.take()?;
        (!pending.cancel.load(Ordering::Acquire)
            && unsafe { GetForegroundWindow() } as usize == pending.origin.window
            && pending.origin.target().is_some()
            && native::focused_window(pending.origin.window as HWND) as usize == pending.focused).then_some((pending.origin, pending.passive))
    }
    fn report_capture_start_failure(&mut self, request: u64, anchor: Option<(i32, i32)>) {
        let Some(source) = self.capture_origin_for_reply(request) else { return; };
        self.invalidate_pick_session();
        self.paste_target = None;
        self.present_pick_capture(
            Err(SELECTION_START_FAILED.into()), HostInput::None, anchor, Vec::new(), Some(source),
        );
    }

    fn capture_from(&mut self, source: usize, mouse_anchor: Option<(i32, i32)>, passive: bool) {
        if source == 0 || source == self.h as usize || unsafe { GetForegroundWindow() } as usize != source {
            return;
        }
        if self.view == View::Pick && unsafe { IsWindowVisible(self.h) } != 0 {
            self.dismiss();
        }
        if let Some(pending) = &self.selection_read {
            let (origin, focused) = (pending.origin, pending.focused);
            // The old request still owns the worker until it has unwound.
            self.discard_selection_read();
            if origin.window == source && origin.target() == Some(source as HWND) && focused != 0
                && native::focused_window(source as HWND) as usize == focused
            {
                self.invalidate_pick_session();
                self.paste_target = None;
                self.pick_retry_focus = Some(focused);
                self.present_pick_capture(
                    Err(SELECTION_RETRY_LATER.into()), HostInput::None, mouse_anchor, Vec::new(), Some((origin, true)),
                );
            }
            return;
        }
        let Some(origin) = PickOrigin::read(source as HWND) else { return; };
        let request = INPUT_EPOCH.with(|epoch| {
            epoch.invalidate();
            epoch.current()
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let focused = native::focused_window(source as HWND) as usize;
        self.selection_read = Some(SelectionRead { request, origin, focused, passive, cancel: cancel.clone() });
        let b = self.bridge.clone();
        let fallback = self.settings.clipboard_fallback;
        if thread::Builder::new().name("qingdock-selection".into()).spawn(move || {
            use crate::explorer_selection::ExplorerFiles;
            if cancel.load(Ordering::Acquire) || native::focused_window(source as HWND) as usize != focused {
                b.send(Worker::Selected(request, mouse_anchor, Err("选区来源已改变。".into())));
                return;
            }
            let selected = match crate::explorer_selection::capture(source as HWND, focused) {
                ExplorerFiles::Files { input, kinds } =>
                    Worker::SelectedObject(request, mouse_anchor, Box::new(input), kinds),
                ExplorerFiles::NoFiles => Worker::Selected(request, mouse_anchor, Ok(None)),
                ExplorerFiles::Unavailable => Worker::Selected(
                    request, mouse_anchor, Err(EXPLORER_SELECTION_UNAVAILABLE.into()),
                ),
                ExplorerFiles::TextFocus(window) => Worker::Selected(
                    request, mouse_anchor, native::selection_at_focus(source, b.hwnd, window, &cancel)
                        .and_then(|text| text.filter(|text| !text.trim().is_empty()).map(Some)
                            .ok_or_else(|| "无法确认选区。".into())),
                ),
                ExplorerFiles::NotExplorer => Worker::Selected(
                    request, mouse_anchor, native::selection(source, b.hwnd, fallback, &cancel),
                ),
            };
            b.send(selected);
        }).is_err() {
            self.report_capture_start_failure(request, mouse_anchor);
        }
    }
    fn capture_done(&mut self, result: Res<String>) {
        self.finish_capture(result.map(|s| (!s.trim().is_empty()).then_some(s)), HostInput::None, None, Vec::new(), None);
    }
    fn finish_capture(
        &mut self, result: Res<Option<String>>, object: HostInput, anchor: Option<(i32, i32)>,
        kinds: Vec<ShellItemKind>, source: Option<(PickOrigin, bool)>,
    ) {
        self.invalidate_pick_session();
        self.paste_target = None;
        self.discard_selection_read();
        if self
            .busy
            .as_ref()
            .is_some_and(|j| j.kind == Job::Translation)
        {
            if let Some(j) = &mut self.busy {
                j.cancel.store(true, Ordering::Relaxed);
                j.stale = true;
            }
            self.translation_output.status = "已取消翻译。".into();
            // Late chunks still belong to the invalidated job.
        }
        self.present_pick_capture(result, object, anchor, kinds, source);
    }

    fn present_pick_capture(
        &mut self, result: Res<Option<String>>, object: HostInput, anchor: Option<(i32, i32)>,
        kinds: Vec<ShellItemKind>, source: Option<(PickOrigin, bool)>,
    ) {
        self.remember();
        self.command_home_return = None;
        self.log_process = None;
        self.view = View::Pick;
        self.pick_origin = source.map(|(origin, _)| origin).filter(|origin| origin.window != self.h as usize);
        let passive = self.pick_origin.is_some() && source.is_some_and(|(_, passive)| passive);
        self.set_pick_passive(passive);
        if self.pick_retry_focus.is_some() && self.pick_retry_source_changed(unsafe { GetForegroundWindow() }) {
            self.dismiss();
            return;
        }
        self.panel_reanchor = true;
        self.panel_trigger_anchor = anchor;
        self.selection_object = object;
        self.selection_item_kinds = kinds;
        let (text, error) = match selection_panel::validate_captured_text(result) {
            Ok(text) => (text.unwrap_or_default(), None),
            Err(error) => (String::new(), Some(error)),
        };
        self.selection_input = text;
        self.selection_error = error;
        set(self.status, "");
        self.render();
        self.reveal();
    }
    // Smoke fixtures without explicit Shell evidence use the generic file rules.
    fn capture_done_object(&mut self, input: HostInput) {
        self.finish_capture(Ok(None), input, None, Vec::new(), None);
    }
    fn current_process_output(&self) -> Option<&ProcessOutput> {
        self.process_output.as_ref().filter(|output| self.log_process == Some(output.id))
    }

    fn log_text(&self) -> &str {
        self.current_process_output().map_or(self.log.as_str(), |output| output.text.as_str())
    }

    fn owns_process_log(&self, id: u64) -> bool {
        self.view == View::Log && self.log_process == Some(id)
    }

    fn can_cancel_in_view(&self) -> bool {
        self.busy.as_ref().is_some_and(|job| {
            !job.is_stale() && if job.kind == Job::Script {
                self.owns_process_log(job.id)
            } else {
                (job.kind == Job::Translation) == (self.view == View::Translation)
            }
        })
    }

    fn user_job_active(&self) -> bool {
        self.busy.as_ref().is_some_and(|job| job.automatic.is_none())
    }
    fn begin(&mut self, kind: Job, input: String, automatic: Option<TranslationPermit>) -> Res<(u64, Arc<AtomicBool>)> {
        if self.user_job_active() || (automatic.is_some() && self.busy.is_some()) {
            return Err("已有操作执行中，可等待或取消。".into());
        }
        if automatic.is_none() {
            if let Some(previous) = self.busy.take() {
                previous.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.next += 1;
        let stop = Arc::new(AtomicBool::new(false));
        self.busy = Some(Active {
            id: self.next,
            kind,
            automatic,
            cancel: stop.clone(),
            input,
            stale: false,
            launcher_use: None,
        });
        if kind == Job::Script {
            self.process_output = Some(ProcessOutput { id: self.next, text: String::new(), status: String::new() });
        }
        if self.view == View::Pick {
            self.refresh_pick();
        } else {
            show(self.buttons[3], self.can_cancel_in_view());
        }
        if self.view == View::Quick { self.update_quick_action(); }
        if kind == Job::Assistant && matches!(self.view, View::Quick | View::Answer) {
            self.update_reply_save_action();
        }
        Ok((self.next, stop))
    }
    fn begin_registered_process(&mut self, input: String, launcher_use: Option<RegisteredId>) -> Res<(u64, Arc<AtomicBool>)> {
        let worker = self.begin(Job::Script, input, None)?;
        if let Some(active) = &mut self.busy {
            active.launcher_use = launcher_use;
        }
        Ok(worker)
    }

    fn open_running_process(&mut self, id: u64, text: String) {
        let Some(output) = self.process_output.as_mut().filter(|output| output.id == id) else { return; };
        output.text = text;
        self.switch_with_log(View::Log, Some(id));
    }

    fn finish_process(&mut self, job: Active, result: Res<String>) {
        if job.is_stale() { return; }
        let succeeded = result.is_ok() && !job.cancel.load(Ordering::Relaxed);
        let (text, mut status) = match result {
            Ok(text) => (text, "完成。".to_owned()),
            Err(reason) => (reason, "指令未成功。详情见「输出」。".to_owned()),
        };
        if let Err(error) = self.record_registered_use(job.launcher_use, succeeded) {
            status = format!("操作已完成；最近使用未保存：{error}");
        }
        let Some(output) = self.process_output.as_mut().filter(|output| output.id == job.id) else { return; };
        output.text = text;
        output.status = status;
        // The same output may be hidden. Update its controls without showing
        // or focusing the window, and never touch a different document.
        if self.owns_process_log(job.id) {
            show(self.buttons[3], false);
            self.update_output();
            if let Some(output) = self.current_process_output() { self.status(&output.status); }
        }
    }

    fn ask(
        &mut self,
        kind: Job,
        p: Provider,
        input: String,
        messages: Vec<Turn>,
        automatic: Option<TranslationPermit>,
    ) -> Res<()> {
        let (id, stop) = self.begin(kind, input, automatic.clone())?;
        let b = self.bridge.clone();
        self.status(&format!("连接 {}……", p.id));
        let credential_scope = self.config.parent().unwrap_or(&self.exe).to_path_buf();
        thread::spawn(move || {
            let mut pending = String::new();
            let mut flush = std::time::Instant::now();
            let result = network::ask_scoped(&p, &credential_scope, &messages, &stop, automatic.as_ref(), |s| {
                if stop.load(Ordering::Relaxed) {
                    return Err("已取消；保留已收到的文本。".into());
                }
                pending.push_str(s);
                if flush.elapsed() >= std::time::Duration::from_millis(65) || pending.len() > 4096 {
                    b.send(Worker::Chunk(id, std::mem::take(&mut pending)));
                    flush = std::time::Instant::now();
                }
                Ok(())
            });
            if !pending.is_empty() {
                b.send(Worker::Chunk(id, pending));
            }
            let mut complete = false;
            let result = if stop.load(Ordering::Relaxed) {
                Err("已取消；保留已收到的文本。".into())
            } else {
                result.map(|reply| {
                    complete = kind == Job::Assistant && reply.complete_for_history;
                    reply.text
                })
            };
            b.send(Worker::Done(id, result, complete));
        });
        Ok(())
    }
    fn translate_home(&mut self, hit: &plugins::Match, pending_paste: bool) -> Res<()> {
        let changed = || "正文或候选项已改变，请重新选择翻译动作。".to_owned();
        let stamp = self.action_stamp();
        let raw = get(self.search);
        let current = |app: &Self| {
            app.action_source_is_current(Surface::Launcher) && app.items_view == Some(View::Home)
                && app.launcher_object.kind() == InputKind::None
                && !pending_paste && !app.paste_busy && !has_pending_session_event_since(0)
                && !app.ime_blocks_focus(app.search) && app.action_stamp() == stamp
                && get(app.search) == raw
        };
        if !current(self) || hit.plugin != plugins::ANYWHERE || hit.surface != Surface::Launcher
            || !matches!(hit.run, Run::Translation) || !self.registry.enabled(plugins::ANYWHERE)
        {
            return Err(changed());
        }
        let (query, only) = plugins::launcher_text_query(&raw);
        let input = HostInput::text(query).map_err(|_| changed())?;
        if !self.registry.query_launcher_input(&input, only, &raw).contains(hit) {
            return Err(changed());
        }
        self.require_plugin_visible(plugins::ANYWHERE, Surface::Launcher)?;
        let user = self.config.parent().ok_or_else(changed)?;
        if !Registry::enabled_on_disk(user, plugins::ANYWHERE, true)? {
            return Err("AI Anywhere 已停用，请刷新插件。".into());
        }
        if !current(self) { return Err(changed()); }
        self.translate_text(hit.input.clone())
    }

    fn translate_text(&mut self, input: String) -> Res<()> {
        if input.trim().is_empty() { return Err("没有选中的文本。".into()); }
        let cfg = self.settings.translation();
        let provider = self.settings.provider(cfg.provider.as_deref().unwrap_or(""))?;
        provider.endpoint()?;
        let turns = vec![
            Turn::new("system", &cfg.system_prompt),
            Turn::new("user", &input),
        ];
        let status = format!("连接 {}……", provider.id);
        self.ask(Job::Translation, provider, String::new(), turns, None)?;
        self.translation_output = TranslationOutput { text: String::new(), status };
        self.switch(View::Translation);
        self.refresh_output(true);
        Ok(())
    }
    fn send_ai(&mut self) -> Res<()> {
        self.send_ai_with_credit(None, false)
    }

    fn send_ai_with_credit(
        &mut self,
        launcher_use: Option<RegisteredId>,
        preserve_whitespace: bool,
    ) -> Res<()> {
        if !self.registry.enabled(plugins::ANYWHERE) {
            return Err("请先启用 AI Anywhere 插件。".into());
        }
        let editor = (self.view == View::Answer).then(|| get(self.edit));
        let preset = self
            .conv
            .preset
            .as_ref()
            .ok_or("先从启动器或选区选一个 AI 预设。")?;
        let input = ai_submission(&mut self.conv.draft, editor, preserve_whitespace)?;
        if self.conv.text.len() >= MAX_TRANSCRIPT_BEFORE_SEND {
            return Err(
                "本会话过长，未发送。请保存全文，再从「会话」新建；原文和草稿仍在。".into(),
            );
        }
        let p = self
            .settings
            .provider(preset.provider.as_deref().unwrap_or(""))?;
        p.endpoint()?;
        let messages = self.conv.request(&input);
        self.ask(Job::Assistant, p, input.clone(), messages, None)?;
        if let Some(active) = &mut self.busy {
            active.launcher_use = launcher_use;
        }
        self.conv.text.push_str(&format!(
            "{}输入：{input}\n\n回答：\n",
            if self.conv.text.is_empty() {
                ""
            } else {
                "\n\n"
            }
        ));
        self.conv.begin_answer();
        if self.view == View::Quick { self.update_quick_action(); }
        if self.view == View::Answer { self.update_answer_copy_action(); }
        self.conv.draft.clear();
        set(self.edit, "");
        self.refresh_output(true);
        Ok(())
    }
    fn action_stamp(&self) -> ActionStamp {
        ActionStamp {
            input: INPUT_EPOCH.with(InputEpoch::current),
            catalog: self.catalog_revision,
        }
    }

    fn action_source_is_current(&self, surface: Surface) -> bool {
        // A relevant worker reply may already be in the channel with its native
        // wake still pending. The read remains registered until the outer pump
        // accepts or discards that reply.
        self.selection_read.is_none() && self.action_window_is_current(surface)
    }

    fn action_window_is_current(&self, surface: Surface) -> bool {
        if self.quit || unsafe { IsWindowVisible(self.h) } == 0 {
            return false;
        }
        let foreground = unsafe { GetForegroundWindow() };
        match (surface, self.view) {
            (Surface::Launcher, View::Home) => foreground == self.h,
            (Surface::Selection, View::Pick) => {
                // A non-activating panel can legitimately return to its original
                // foreground window after the owned confirmation closes.
                let origin = self.pick_origin.and_then(PickOrigin::target);
                if self.pick_origin.is_some() && origin.is_none() {
                    return false;
                }
                foreground == self.h || (!foreground.is_null()
                    && self.panel_fallback_source == foreground as usize && origin == Some(foreground))
            }
            _ => false,
        }
    }

    fn require_plugin_visible(&self, plugin: &str, surface: Surface) -> Res<()> {
        if plugin.is_empty() { return Ok(()); }
        let user = self.config.parent().ok_or("找不到配置目录。")?;
        if self.registry.plugin_visible(plugin, surface)
            && Registry::visibility_on_disk(user, plugin, surface)?
        {
            Ok(())
        } else {
            Err("此插件已在当前入口隐藏，请重新选择。".into())
        }
    }

    fn url_sample_evidence(&self, surface: Surface, root: &Path, input: &str) -> Res<UrlSampleEvidence> {
        self.require_plugin_visible("example.url-inspect", surface)?;
        let sample_path = Path::new("url-inspect.exe");
        let program = native::local_plugin_exe(root, sample_path)?;
        let state_path = self.config.parent().ok_or("找不到配置目录。")?.join("plugins-enabled.json");
        let state = plugins::read(&state_path)?;
        let manifest = plugins::read(&root.join("plugin.json"))?;
        let text = if surface == Surface::Launcher {
            let search = get(self.search);
            search.trim().trim_start_matches('>').trim_start().to_owned()
        } else {
            self.selection_input.clone()
        };
        let text = HostInput::text(text.trim()).map_err(|e| e.to_string())?;
        let current = Registry::check_url_sample(root, &state, &manifest, surface, &text)?;
        let Run::External { path, args, .. } = current.run else {
            return Err("网址拆解必须使用本地样例进程。".into());
        };
        if current.input != input || path != sample_path || !args.is_empty() {
            return Err("网址拆解输入或样例程序已改变，请重新选择。".into());
        }
        let executable = native::sample_executable_identity(&program)?;
        Ok(UrlSampleEvidence { program, state, manifest, executable })
    }

    fn authorize_url(&mut self, matched: &plugins::Match) -> Res<()> {
        if self.url_check.as_ref().is_some_and(|check| check.stamp != self.action_stamp()) {
            self.url_check = None;
        }
        if self.url_consent.is_some() || self.url_check.is_some() || self.user_job_active() {
            return Err("已有操作等待启动或正在运行。".into());
        }
        if !self.action_source_is_current(matched.surface) {
            return Err("网址选择已失效，请从当前入口重新选择。".into());
        }
        let Run::External { root, path, args, .. } = &matched.run else {
            return Err("网址拆解必须使用本地样例进程。".into());
        };
        if path != Path::new("url-inspect.exe") || !args.is_empty() {
            return Err("网址拆解程序与本地样例不符。".into());
        }
        let stamp = self.action_stamp();
        let evidence = self.url_sample_evidence(matched.surface, root, &matched.input)?;
        let launch = UrlLaunch {
            surface: matched.surface,
            input: matched.input.clone(),
            title: matched.title.clone(),
            launcher_use: self.registered_launcher_use(matched),
            root: root.clone(),
            evidence,
        };
        self.check_url_on_worker(stamp, launch, RandomState::new(), None)
    }

    fn check_url_on_worker(
        &mut self, stamp: ActionStamp, launch: UrlLaunch, seed: RandomState,
        expected_digest: Option<u64>,
    ) -> Res<()> {
        self.next += 1;
        let id = self.next;
        let program = launch.evidence.program.clone();
        let identity = launch.evidence.executable;
        let worker_seed = seed.clone();
        let bridge = self.bridge.clone();
        thread::Builder::new().name("qingdock-url-check".into()).spawn(move || {
            let fingerprint = native::sample_fingerprint(&program, identity, &worker_seed);
            bridge.send(Worker::UrlFingerprint(id, fingerprint));
        }).map_err(|e| e.to_string())?;
        self.url_check = Some(UrlCheck { id, stamp, launch, seed, expected_digest });
        self.status("正在校验网址拆解样例…");
        Ok(())
    }

    fn finish_url_check(&mut self, id: u64, result: Res<u64>) -> Res<()> {
        if self.url_check.as_ref().is_none_or(|check| check.id != id) {
            return Ok(());
        }
        let Some(check) = self.url_check.take() else { return Ok(()); };
        if self.user_job_active() || check.stamp != self.action_stamp()
            || !self.action_source_is_current(check.launch.surface)
        {
            return Err("网址确认已失效，请重新选择。".into());
        }
        let digest = result?;
        if let Some(expected) = check.expected_digest {
            if digest != expected {
                return Err("网址拆解样例文件已改变，请重新选择。".into());
            }
            self.launch_verified_url(check.stamp, check.launch)
        } else {
            self.confirm_url(id as usize, check.stamp, CheckedUrl { launch: check.launch, seed: check.seed, digest })
        }
    }

    fn confirm_url(&mut self, request: usize, stamp: ActionStamp, checked: CheckedUrl) -> Res<()> {
        let prompt = format!("执行「{}」？\n{}\n\n当前匹配的网址将传给本地示例程序。",
            checked.launch.title, checked.launch.evidence.program.display());
        let mut consent = Consent::new(stamp, checked);
        let fallback_source = self.panel_fallback_source as HWND;
        if !fallback_source.is_null() {
            // A click inside our owned confirmation is outside the panel's
            // bounds. Suspend its dismissal watcher for the modal handoff.
            self.stop_pick_watch();
            if let Some(origin) = self.pick_origin.filter(|origin| origin.window == fallback_source as usize) {
                URL_MODAL_FOCUS.with(|state| state.set(Some(UrlModalFocus {
                    owner: self.h as usize, source_thread: origin.thread, owner_enabled: false,
                })));
            }
        }
        let confirmed = dialog(self.h, &prompt, "确认网址拆解",
            MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND) == IDOK;
        URL_MODAL_FOCUS.with(|state| state.set(None));
        consent.decide(confirmed);
        self.finish_url_confirmation(request, fallback_source, confirmed.then_some(consent))
    }

    fn finish_url_confirmation(
        &mut self, request: usize, fallback_source: HWND, consent: Option<Consent<CheckedUrl>>,
    ) -> Res<()> {
        let foreground = unsafe { GetForegroundWindow() };
        if !fallback_source.is_null() && foreground != self.h {
            if foreground != fallback_source
                || self.pick_origin.and_then(PickOrigin::target) != Some(foreground)
            {
                self.dismiss();
                return Ok(());
            }
            self.watch_unfocused_pick(foreground);
        }
        if let Some(consent) = consent {
            self.url_consent = Some((request, consent));
            if unsafe { PostMessageW(self.h, URL_COMMIT_MSG, request, 0) } == 0 {
                self.url_consent = None;
                return Err("无法提交网址拆解。".into());
            }
        }
        Ok(())
    }

    fn commit_url(&mut self) -> Res<()> {
        let Some((_, mut consent)) = self.url_consent.take() else { return Ok(()); };
        let stamp = self.action_stamp();
        let checked = consent.take(stamp).ok_or("网址确认已失效，请重新选择。")?;
        if self.user_job_active() || !self.action_source_is_current(checked.launch.surface) {
            return Err("网址确认已失效，请重新选择。".into());
        }
        self.check_url_on_worker(stamp, checked.launch, checked.seed, Some(checked.digest))
    }

    fn launch_verified_url(&mut self, stamp: ActionStamp, launch: UrlLaunch) -> Res<()> {
        // Compare the two worker fingerprints, then re-read the bounded
        // declarations and targeted metadata. This cannot pin a pathname
        // against unrelated processes replacing it before Windows loads it.
        if self.url_sample_evidence(launch.surface, &launch.root, &launch.input)? != launch.evidence {
            return Err("网址输入或插件已改变，请重新选择。".into());
        }
        let payload = serde_json::to_vec(&plugins::Invocation {
            api_version: 1,
            action: "inspect",
            surface: launch.surface,
            text: &launch.input,
        }).map_err(|e| e.to_string())?;
        let secret_vars = self.settings.providers.iter()
            .filter_map(|provider| provider.token_env.clone())
            .collect::<Vec<_>>();

        // The outer pump owns settings publication and launch. No dialog, nested
        // dispatch, or queued worker launch separates this check from spawning.
        if stamp != self.action_stamp() || !self.action_source_is_current(launch.surface) {
            return Err("网址确认已失效，请重新选择。".into());
        }
        if self.test {
            self.url_smoke_launches += 1;
        }
        let mut child = native::spawn_process(&launch.evidence.program, &[], None, true, &secret_vars)?;
        let (id, stop) = match self.begin_registered_process(String::new(), launch.launcher_use) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        self.open_running_process(id, format!("正在运行「{}」……", launch.title));
        let bridge = self.bridge.clone();
        thread::spawn(move || {
            bridge.send(Worker::Done(id, native::collect_process(child, Some(payload), &stop), false));
        });
        Ok(())
    }

    fn pick_input(&self) -> Res<HostInput> {
        if self.selection_error.is_some() {
            return Err("选区不可用，请重新呼出。".into());
        }
        if self.selection_object.kind() != InputKind::None {
            Ok(self.selection_object.clone())
        } else if self.selection_input.trim().is_empty() {
            Ok(HostInput::None)
        } else {
            HostInput::text(&self.selection_input).map_err(|e| e.to_string())
        }
    }

    fn verify_pick_launch(
        &self, stamp: ActionStamp, session: u64, origin: Option<PickOrigin>,
        hit: &plugins::Match, input: &HostInput, kinds: &[ShellItemKind],
    ) -> Res<()> {
        let invalid = || "选区或动作已改变，请重新选择。".to_owned();
        let is_current = || stamp == self.action_stamp() && session == self.pick_session
            && origin == self.pick_origin && self.action_source_is_current(Surface::Selection)
            && unsafe { GetForegroundWindow() == self.h }
            && !has_pending_pick_change(&self.hotkeys);
        if !is_current() || !self.registry.query_pick(input, kinds).contains(hit) {
            return Err(invalid());
        }
        let user = self.config.parent().ok_or_else(invalid)?;
        let valid = match &hit.run {
            Run::Shortcut(_) => self.config_revision.as_ref() == Some(&ConfigRevision::read(&self.config)?)
                && Registry::enabled_on_disk(user, plugins::SHORTCUTS, true)?,
            Run::External { .. } | Run::ExternalWindow { .. } =>
                Registry::external_match_is_current(hit, input, kinds, user)?,
            _ => false,
        };
        if valid && is_current() { Ok(()) } else { Err(invalid()) }
    }

    fn authorize_local_action(
        &self, hit: &plugins::Match, input: &HostInput, kinds: &[ShellItemKind],
        prompt: Option<(&str, &str, u32)>,
    ) -> Res<bool> {
        if hit.surface == Surface::Launcher
            && matches!(hit.input_kind, InputKind::Image | InputKind::FileList)
            && matches!(hit.run, Run::External { .. } | Run::ExternalWindow { .. })
        {
            return self.authorize_launcher_object_action(hit, input, || {
                prompt.is_some_and(|(message, title, flags)| dialog(self.h, message, title, flags) == IDOK)
            });
        }
        if hit.surface == Surface::Selection && has_pending_pick_change(&self.hotkeys) {
            return Err("选区或动作已改变，请重新选择。".into());
        }
        let stamp = self.action_stamp();
        let session = self.pick_session;
        let origin = self.pick_origin;
        if let Some((message, title, flags)) = prompt {
            if dialog(self.h, message, title, flags) != IDOK { return Ok(false); }
        }
        if hit.surface == Surface::Selection {
            self.verify_pick_launch(stamp, session, origin, hit, input, kinds)?;
        }
        self.require_plugin_visible(&hit.plugin, hit.surface)?;
        Ok(true)
    }

    fn authorize_launcher_object_action(
        &self, hit: &plugins::Match, input: &HostInput, confirm: impl FnOnce() -> bool,
    ) -> Res<bool> {
        let invalid = || "输入对象或动作已改变，请重新选择。".to_owned();
        let stamp = self.action_stamp();
        let current = || stamp == self.action_stamp()
            && self.action_source_is_current(Surface::Launcher)
            && self.paste_target.is_none() && !has_pending_session_event_since(0)
            && input == &self.launcher_object && self.items_view == Some(View::Home)
            && self.items.iter().any(|(_, action)| matches!(action,
                Action::Registered(candidate) if candidate.as_ref() == hit));
        if !current() || !self.registry.query_input(Surface::Launcher, input, false).contains(hit) {
            return Err(invalid());
        }
        if !confirm() { return Ok(false); }
        let user = self.config.parent().ok_or_else(invalid)?;
        if !current() || !Registry::external_match_is_current(hit, input, &[], user)? || !current() {
            return Err(invalid());
        }
        Ok(true)
    }

    fn pick_action_is_current(&self) -> bool {
        self.items_pick_session == Some(self.pick_session)
            && self.action_source_is_current(Surface::Selection)
    }

    fn request_object_copy(&mut self, kind: plugins::ObjectCopy, value: String, from_pick: bool) -> Res<()> {
        use plugins::ObjectCopy::{FileStems, SelectedText};

        let foreground = if from_pick {
            let foreground = unsafe { GetForegroundWindow() } as usize;
            if has_pending_pick_change(&self.hotkeys) || !self.pick_action_is_current()
                || (foreground != self.h as usize && foreground != self.panel_fallback_source)
                || foreground == 0
            {
                return Err("选区已改变，没有复制旧内容。".into());
            }
            foreground
        } else {
            if matches!(kind, FileStems | SelectedText) {
                return Err("选区已改变，没有复制旧内容。".into());
            }
            self.h as usize
        };
        if self.object_copy_busy { return Err("上一次复制尚未完成。".into()); }
        let current = INPUT_EPOCH.with(InputEpoch::guard);
        let sequence = host_clipboard::launcher_clipboard_sequence();
        let source_session = (self.view == View::Pick).then_some(self.pick_session);
        // Both ways to copy selected text stay in the panel, like the original footer.
        let return_on_ok = self.view == View::Pick && self.pick_origin.is_some() && kind != SelectedText;
        // Clipboard ownership changes can notify the previous owner. Don't wait
        // for that other application's window on the UI thread.
        let bridge = self.bridge.clone();
        let smoke = if self.test { OBJECT_COPY_SMOKE.with(|slot| slot.borrow_mut().take()) } else { None };
        thread::Builder::new().name("qingdock-copy-object".into()).spawn(move || {
            let first = Cell::new(true);
            let resumed = Cell::new(false);
            let copied = native::copy_if_unchanged(bridge.hwnd as HWND, &value, sequence, || {
                if let Some(gate) = smoke.as_ref().filter(|_| !first.replace(false)) {
                    // At the second guard the native lock and clipboard
                    // sequence are valid, but no formats have been changed.
                    if gate.reached.send(()).is_err()
                        || gate.release.recv_timeout(std::time::Duration::from_secs(2)).is_err()
                    {
                        return false;
                    }
                    resumed.set(true);
                }
                current() && (unsafe { GetForegroundWindow() }) as usize == foreground
            });
            if let Some(gate) = smoke {
                let _ = gate.rejected_as_stale.send(resumed.get()
                    && copied.as_ref().is_err_and(|reason| reason == "选区已改变，没有复制旧内容。"));
            }
            bridge.send(Worker::ObjectCopied(source_session, return_on_ok, copied));
        }).map_err(|_| "无法开始复制对象。")?;
        self.object_copy_busy = true;
        self.status("正在复制…");
        Ok(())
    }

    fn activate(&mut self) -> Res<()> {
        if self.view == View::Home && self.launcher_object.kind() != InputKind::None
            && (self.paste_target.is_some() || has_pending_session_event_since(0))
        {
            return Err("输入对象正在改变，请重新选择。".into());
        }
        // Retain the pending clipboard state for guarded text actions before
        // clearing the generic paste target.
        let home_paste_pending = self.paste_target.is_some() || self.paste_busy;
        self.paste_target = None;
        if self.view == View::Quick {
            self.expand_quick_answer();
            return Ok(());
        }
        if self.view == View::Answer {
            return self.send_ai();
        }
        if !matches!(self.view, View::Home | View::Pick | View::Plugins) {
            return Ok(());
        }
        if self.view == View::Pick && (!self.pick_action_is_current()
            || self.pick_grid.as_ref().is_some_and(|grid| {
                has_pending_pick_change(&self.hotkeys)
                    || usize::try_from(self.selected_row()).ok().is_none_or(|row| !grid.selected(row))
            }))
        {
            return Ok(());
        }
        self.remember();
        let idx = self.selected_row();
        if idx < 0 {
            return Ok(());
        }
        let Some((_, action)) = self.items.get(idx as usize).cloned() else {
            return Ok(());
        };
        let m = match action {
            Action::App(p) => {
                return self.open_app(p, false);
            }
            Action::PluginToggle(id) => return self.toggle_plugin(&id),
            Action::PluginIssues => return Ok(()),
            Action::Registered(m) => m,
        };
        if m.id == plugins::URL_INSPECT {
            return self.authorize_url(m.as_ref());
        }
        if m.id == plugins::HOME_TRANSLATION {
            return self.translate_home(&m, home_paste_pending);
        }
        self.require_plugin_visible(&m.plugin, m.surface)?;
        let opens_ui = match &m.run {
            Run::ObjectDetails | Run::System | Run::OpenSettings | Run::OpenConversation
                | Run::Shortcut(_) | Run::ExternalWindow { .. } | Run::External { .. }
                | Run::Translation => true,
            Run::Preset(cfg) => cfg.web_url.is_none(),
            _ => false,
        };
        if opens_ui && !self.focus_for_pick_action() { return Ok(()); }
        let launcher_use = self.registered_launcher_use(&m);
        // Own the Pick input used by a local action before any consent or dispatch.
        // The matched text and run definition are already owned by this activation.
        let local_action = matches!(m.run,
            Run::Shortcut(_) | Run::External { .. } | Run::ExternalWindow { .. } | Run::CopyObject(_));
        let (frozen, kinds) = if local_action && m.surface == Surface::Selection {
            (self.pick_input()?, self.selection_item_kinds.clone())
        } else if matches!(m.run, Run::External { .. } | Run::ExternalWindow { .. }) {
            (self.launcher_object.clone(), Vec::new())
        } else {
            (HostInput::None, Vec::new())
        };
        let input = m.input.clone();
        match m.run.clone() {
            Run::CopyObject(kind) => {
                let from_pick = m.surface == Surface::Selection;
                let (object, kinds) = if from_pick {
                    (&frozen, kinds.as_slice())
                } else {
                    (&self.launcher_object, &[][..])
                };
                let value = kind.text(object, kinds)?;
                self.request_object_copy(kind, value, from_pick)?;
            }
            Run::RevealLocalFile => {
                let object = if self.view == View::Pick { &self.selection_object } else { &self.launcher_object };
                let path = crate::local_reveal::candidate(object).ok_or("只能定位一个普通的本地文件或文件夹。")?;
                if self.local_reveal_busy { return Err("资源管理器定位仍在进行。".into()); }
                let bridge = self.bridge.clone();
                thread::Builder::new().name("qingdock-local-reveal".into()).spawn(move || {
                    bridge.send(Worker::LocalFileRevealed(crate::local_reveal::reveal(&path)));
                }).map_err(|_| "无法启动资源管理器定位。")?;
                self.local_reveal_busy = true;
                self.status("正在为资源管理器准备位置…");
            }
            Run::ObjectDetails => {
                let object = if self.view == View::Pick { &self.selection_object } else { &self.launcher_object };
                self.log = Self::object_details(object);
                if !self.log.is_empty() { self.switch(View::Log); }
            }
            Run::System => {
                let (report, succeeded) = native::system();
                self.log = report;
                self.switch(View::Log);
                self.complete_registered_use(launcher_use, succeeded);
            }
            Run::OpenSettings => self.graphical_settings()?,
            Run::OpenConversation => self.switch(View::Answer),
            Run::Translation => self.translate_text(input)?,
            Run::Preset(cfg) => {
                if let Some(url) = cfg.web_url.as_ref() {
                    let url = url::Url::parse(url).map_err(|_| "网页地址无效。")?;
                    if url.scheme() != "https"
                        || url.host().is_none()
                        || !url.username().is_empty()
                        || url.password().is_some()
                    {
                        return Err("只接受不含登录信息的 HTTPS 网页。".into());
                    }
                    if !input.trim().is_empty() {
                        let msg = if cfg.system_prompt.is_empty() {
                            input
                        } else {
                            format!("{}\n\n{input}", cfg.system_prompt)
                        };
                        native::copy(self.h, &msg)?;
                    }
                    native::open(OsStr::new(url.as_str()))?;
                    self.hide_after_open();
                } else {
                    if self.user_job_active() {
                        return Err("已有操作在运行，等完成或取消后再开始新对话。".into());
                    }
                    let send_now = !input.trim().is_empty();
                    let quick = send_now && cfg.quick_reply;
                    self.recent.select(&mut self.conv, cfg);
                    if !input.trim().is_empty() {
                        self.conv.draft = input;
                    }
                    self.switch(if quick { View::Quick } else { View::Answer });
                    if send_now {
                        if let Err(e) = self.send_ai_with_credit(launcher_use, m.surface == Surface::Selection) {
                            // If the request never started, don't present a previous answer as the new quick result.
                            if quick {
                                self.switch(View::Answer);
                            }
                            return Err(e);
                        }
                    }
                }
            }
            Run::Shortcut(s) => {
                if self.user_job_active() {
                    return Err("已有操作在运行，请先等待或取消。".into());
                }
                let v = input;
                let p = native::script_path(
                    &s,
                    &self.exe,
                    self.config.parent().ok_or("配置目录不存在。")?,
                )?;
                let input_notice = if !s.use_input {
                    "不会传入搜索或选中文字。"
                } else if v.is_empty() {
                    "本次匹配未提取到文字，QINGDOCK_INPUT 为空。"
                } else {
                    "匹配文字将通过 QINGDOCK_INPUT 传给指令。"
                };
                let message = format!("执行本地指令「{}」？\n{}\n\n{input_notice}", s.name, p.display());
                let prompt = s.confirm.then_some((message.as_str(), "确认执行",
                    MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONQUESTION));
                let home_return = if m.surface == Surface::Launcher
                    && self.action_window_is_current(Surface::Launcher)
                    && self.launcher_object.kind() == InputKind::None
                {
                    self.home_layout_snapshot().map(|layout| CommandHomeReturn {
                        query: get_units(self.search), layout,
                    })
                } else { None };
                if !self.authorize_local_action(&m, &frozen, &kinds, prompt)? { return Ok(()); }
                if m.surface == Surface::Selection
                    && native::script_path(&s, &self.exe, self.config.parent().ok_or("配置目录不存在。")?)? != p
                {
                    return Err("指令程序路径已变化，请重新确认。".into());
                }
                let launcher_use = s.history_id.as_ref()
                    .filter(|id| self.registry.shortcut_history_eligible(id))
                    .map(|id| (plugins::SHORTCUTS.into(), id.clone()));
                let (id, stop) = self.begin_registered_process(v.clone(), launcher_use)?;
                self.open_running_process(id, "正在运行……".into());
                self.command_home_return = home_return;
                if self.test && SHORTCUT_HISTORY_SMOKE.get() {
                    // The hosted fixture supplies the receipt for this real activation.
                    return Ok(());
                }
                let b = self.bridge.clone();
                thread::spawn(move || b.send(Worker::Done(id, native::script(&s, &p, &v, &stop), false)));
            }
            Run::ExternalWindow { plugin, root, path, args } => {
                let program = native::plugin_window_program(&root, &path)?;
                let message = format!("打开插件窗口「{}」？\n{}\n\n程序以当前 Windows 用户权限运行，不会收到搜索或选区文本。",
                    m.title, program.display());
                if !self.authorize_local_action(&m, &frozen, &kinds, Some((&message, &plugin,
                    MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2)))? { return Ok(()); }
                let checked = native::plugin_window_program(&root, &path)?;
                if checked != program {
                    return Err("插件程序路径已变化，请重新确认。".into());
                }
                let secret_vars = self.settings.providers.iter()
                    .filter_map(|provider| provider.token_env.clone())
                    .collect::<Vec<_>>();
                native::launch_plugin_window(&checked, &args, &secret_vars)?;
                self.dismiss();
            }
            Run::External {
                plugin,
                root,
                action,
                path,
                args,
            } => {
                if self.user_job_active() {
                    return Err("已有操作在运行，请先等待或取消。".into());
                }
                let p = native::plugin_program(&root, &path)?;
                let file_paths = if m.input_kind == InputKind::FileList {
                    Some(external_file_paths(&frozen)?)
                } else {
                    None
                };
                let message = if let Some(paths) = &file_paths {
                    format!(
                        "执行插件动作「{}」？\n程序：{}\n\n{}\n程序以当前 Windows 用户权限运行，可自行访问当前用户有权访问的文件。",
                        consent_identity(&m.title, CONSENT_ACTION_UNITS),
                        consent_identity(&p.to_string_lossy(), CONSENT_PROGRAM_UNITS),
                        external_file_scope(paths),
                    )
                } else {
                    let consent = match m.input_kind {
                        InputKind::Image => "它只会收到图片尺寸和格式，不会收到像素或文件。",
                        InputKind::Text => "它会收到匹配到的文本。",
                        _ => "它不会收到选区内容。",
                    };
                    format!("执行插件动作「{}」？\n{}\n\n{consent}\n程序以当前 Windows 用户权限运行。",
                        m.title, p.display())
                };
                if !self.authorize_local_action(&m, &frozen, &kinds, Some((&message, &plugin,
                    MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2)))? { return Ok(()); }
                if native::plugin_program(&root, &path)? != p {
                    return Err("插件程序路径已变化，请重新确认。".into());
                }
                let mut invocation = serde_json::to_value(&plugins::Invocation {
                    api_version: 1,
                    action: &action,
                    surface: m.surface,
                    text: &input,
                }).map_err(|e| e.to_string())?;
                let typed = &frozen;
                if m.input_kind == InputKind::Image {
                    let img = typed.as_image().ok_or("原图片输入已改变。")?;
                    invocation["Input"] = serde_json::json!({
                        "Kind":"Image", "Width": img.width(), "Height": img.height(), "Format": format!("{:?}", img.format())
                    });
                } else if let Some(paths) = file_paths {
                    invocation["Input"] = serde_json::json!({ "Kind":"FileList", "Paths":paths });
                }
                let payload = serde_json::to_vec(&invocation).map_err(|e| e.to_string())?;
                let secret_vars = self
                    .settings
                    .providers
                    .iter()
                    .filter_map(|p| p.token_env.clone())
                    .collect::<Vec<_>>();
                let (id, stop) = self.begin_registered_process(String::new(), launcher_use)?;
                self.open_running_process(id, format!("正在运行「{}」……", m.title));
                let b = self.bridge.clone();
                thread::spawn(move || {
                    b.send(Worker::Done(
                        id,
                        native::execute(&p, &args, None, Some(payload), &secret_vars, &stop),
                        false,
                    ))
                });
            }
        }
        Ok(())
    }
    fn workers(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Worker::UrlFingerprint(id, result) => {
                    if self.url_check.as_ref().is_some_and(|check| check.id == id) {
                        self.url_fingerprint = Some((id, result));
                    }
                }
                Worker::PluginImportDone { id, result, import_us } => {
                    self.finish_plugin_import(id, result, import_us);
                }
                Worker::LocalFileRevealed(result) => {
                    self.local_reveal_busy = false;
                    if matches!(self.view, View::Home | View::Pick) && unsafe { GetForegroundWindow() == self.h } {
                        match result {
                            Ok(()) => self.status("已请求资源管理器定位。"),
                            Err(error) => self.status(&error),
                        }
                    }
                }
                Worker::ObjectCopied(source_session, return_on_ok, result) => {
                    self.object_copy_busy = false;
                    let matches_surface = match source_session {
                        Some(session) => self.view == View::Pick && self.pick_session == session,
                        None => self.view == View::Home,
                    };
                    if matches_surface {
                        match result {
                            Ok(()) if return_on_ok && self.view == View::Pick
                                && !self.pick_click.is_pressed()
                                && self.pick_origin.is_some()
                                && unsafe { GetForegroundWindow() == self.h } =>
                            {
                                self.status("已复制到剪贴板。");
                                self.dismiss_and_return();
                            }
                            Ok(()) => self.status("已复制到剪贴板。"),
                            Err(error) => self.status(&error),
                        }
                    }
                }
                Worker::ClipboardPaste(result) => self.finish_clipboard_paste(result),
                Worker::Selected(request, anchor, result) => {
                    if let Some(source) = self.capture_origin_for_reply(request) {
                        self.finish_capture(result, HostInput::None, anchor, Vec::new(), Some(source));
                    }
                }
                Worker::SelectedObject(request, anchor, input, kinds) => {
                    if let Some(source) = self.capture_origin_for_reply(request) {
                        self.finish_capture(Ok(None), *input, anchor, kinds, Some(source));
                    }
                }
                Worker::IndexReady(i, apps) if i == self.index_gen => {
                    self.apps = apps;
                    if matches!(self.view, View::Home | View::Pick) {
                        let previous = usize::try_from(self.selected_row()).ok()
                            .and_then(|index| self.items.get(index))
                            .map(|(_, action)| action.clone());
                        let selection = if self.items_view == Some(self.view) && !self.items.is_empty() {
                            RebuildSelection::Restore(previous.as_ref())
                        } else {
                            RebuildSelection::First
                        };
                        self.rebuild_with_selection(selection);
                        if self.view == View::Pick {
                            self.refresh_pick();
                        }
                    }
                }
                Worker::IndexReady(..) => {}
                Worker::Chunk(id, s) => {
                    let Some(j) = self.busy.as_ref().filter(|j| j.id == id && !j.is_stale()) else {
                        continue;
                    };
                    match j.kind {
                        Job::Translation => {
                            self.translation_output.text.push_str(&s);
                            if self.view == View::Translation {
                                self.schedule_output();
                            }
                        }
                        Job::Assistant => {
                            self.conv.text.push_str(&s);
                            self.conv.last.push_str(&s);
                            if matches!(self.view, View::Answer | View::Quick) {
                                self.schedule_output();
                            }
                        }
                        _ => {}
                    }
                }
                Worker::Done(id, v, complete_answer) => {
                    if self.busy.as_ref().is_none_or(|j| j.id != id) {
                        continue;
                    }
                    if self.busy.as_ref().is_some_and(|j| j.kind == Job::Script) {
                        let job = self.busy.take().unwrap();
                        self.finish_process(job, v);
                        continue;
                    }
                    self.flush_output();
                    let j = self.busy.take().unwrap();
                    if self.view == View::Pick {
                        self.refresh_pick();
                    } else {
                        show(self.buttons[3], false);
                    }
                    if j.is_stale() { continue; }
                    if j.kind == Job::Translation {
                        self.translation_output.status = match v {
                            Ok(text) => {
                                self.translation_output.text = text;
                                "完成。".into()
                            }
                            Err(error) => format!("翻译未完成：{error}"),
                        };
                        if self.view == View::Translation {
                            self.update_output();
                            self.status(&self.translation_output.status);
                        }
                        continue;
                    }
                    // Cancel can arrive after the worker queued Done but before
                    // this UI dispatch accepts it. Keep only the received chunks.
                    let v = if j.kind == Job::Assistant && j.cancel.load(Ordering::Relaxed) {
                        Err(if self.conv.last.trim().is_empty() {
                            "已取消，未收到回答正文。".into()
                        } else {
                            "已取消，已保留收到的正文。".into()
                        })
                    } else {
                        v
                    };
                    match v {
                        Ok(s) => {
                            self.conv.received(j.input, s);
                            if self.view != View::Translation { self.status("完成。"); }
                            self.complete_registered_use(j.launcher_use,
                                !j.cancel.load(Ordering::Relaxed) && complete_answer);
                        }
                        Err(e) => {
                            self.conv.mark_incomplete(e.clone());
                            // The live editor owns a newer draft. On another
                            // page switching away already saved its text.
                            if self.view == View::Answer { self.remember(); }
                            if self.conv.draft.is_empty() {
                                self.conv.draft = j.input;
                                if self.view == View::Answer {
                                    set(self.edit, &lines(&self.conv.draft));
                                }
                            }
                            if matches!(self.view, View::Answer | View::Quick) { self.update_output(); }
                            if self.view != View::Translation { self.status(&e); }
                        }
                    }
                    if self.view == View::Quick { self.update_quick_action(); }
                    if self.view == View::Answer && j.kind == Job::Assistant {
                        self.update_answer_copy_action();
                    }
                    if j.kind == Job::Assistant && matches!(self.view, View::Quick | View::Answer) {
                        self.update_reply_save_action();
                    }
                }
            }
        }
    }
    fn copy_value(&mut self) -> Res<()> {
        if self.view == View::Pick {
            if !self.pick_action_is_current() { return Ok(()); }
            let kind = plugins::ObjectCopy::SelectedText;
            let value = kind.text(&self.pick_input()?, &[])?;
            return self.request_object_copy(kind, value, true);
        }
        if self.view == View::Answer && self.assistant_reply_in_flight() {
            return Err(ANSWER_COPY_PENDING.into());
        }
        self.remember();
        let text = match self.view {
            View::Pick => unreachable!("selection uses the frozen clipboard action"),
            View::Answer => &self.conv.last,
            View::Quick => self.quick_copy_text(false)?,
            View::Log => self.log_text(),
            View::Translation => &self.translation_output.text,
            View::Home | View::Plugins | View::Settings => "",
        };
        if text.trim().is_empty() {
            return Err("没有内容可复制。".into());
        }
        native::copy(self.h, &lines(text))?;
        let reason = if matches!(self.view, View::Quick | View::Answer) {
            self.conv.incomplete_reason()
        } else {
            None
        };
        if let Some(reason) = reason {
            self.status(&format!("已复制收到的部分。{reason}"));
        } else {
            self.status("已复制。");
        }
        Ok(())
    }
    fn export_text(&self) -> Option<&str> {
        match self.view {
            View::Answer => Some(&self.conv.text),
            View::Quick => Some(&self.conv.last),
            View::Log => Some(self.log_text()),
            View::Translation => Some(&self.translation_output.text),
            View::Home | View::Pick | View::Plugins | View::Settings => None,
        }
    }
    fn reply_export(&self) -> Result<(&str, Option<&str>), &'static str> {
        if self.assistant_reply_in_flight() {
            return Err(REPLY_SAVE_PENDING);
        }
        let incomplete = self.conv.incomplete_reason();
        let text = if incomplete.is_some() { self.conv.last.as_str() }
            else { self.export_text().unwrap_or("") };
        if text.trim().is_empty() {
            return Err("没有结果可保存。");
        }
        Ok((text, incomplete))
    }

    fn update_reply_save_action(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
        let (label, enabled) = match self.reply_export() {
            Ok((_, None)) => ("保存", true),
            Ok((_, Some(_))) => ("保存已收到内容", true),
            Err(REPLY_SAVE_PENDING) => ("回答生成中", false),
            Err(_) => ("无正文可保存", false),
        };
        set(self.buttons[2], label);
        unsafe { EnableWindow(self.buttons[2], i32::from(enabled)); }
    }

    fn save(&self) -> Res<()> {
        let (text, incomplete) = if matches!(self.view, View::Answer | View::Quick) {
            match self.reply_export() {
                Ok(export) => export,
                Err(error) => return Err(if error == REPLY_SAVE_PENDING {
                    error.to_owned()
                } else {
                    format!("{error}{}", self.conv.incomplete_reason().unwrap_or(""))
                }),
            }
        } else {
            let Some(text) = self.export_text() else { return Ok(()); };
            if text.trim().is_empty() { return Err("没有结果可保存。".into()); }
            (text, None)
        };
        if self.save_to_file(text)? {
            if let Some(reason) = incomplete {
                self.status(&format!("已保存收到的部分。{reason}"));
            } else {
                self.status("已保存。");
            }
        }
        Ok(())
    }

    fn save_to_file(&self, text: &str) -> Res<bool> {
        // The owned smoke verifies the native command crosses the picker
        // boundary only for allowed exact bytes, without any dialog or file.
        if self.test && REPLY_SAVE_SMOKE_PICKER.with(|fixture| {
            let mut fixture = fixture.borrow_mut();
            let Some((owner, calls, saved)) = fixture.as_mut() else { return false; };
            if *owner != self.h { return false; }
            *calls += 1;
            saved.clear();
            saved.push_str(text);
            true
        }) {
            return Ok(true);
        }
        let mut path = wide("QingDock-result.txt");
        path.resize(4096, 0);
        let filter = wide("文本文件 (*.txt)\0*.txt\0所有文件\0*.*\0");
        let suffix = wide("txt");
        let picked = unsafe {
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = self.h;
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = path.as_mut_ptr();
            ofn.nMaxFile = path.len() as u32;
            ofn.lpstrDefExt = suffix.as_ptr();
            ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            GetSaveFileNameW(&mut ofn) != 0
        };
        if picked {
            use std::os::windows::ffi::OsStringExt;
            let name = std::ffi::OsString::from_wide(
                &path[..path.iter().position(|x| *x == 0).unwrap_or(path.len())],
            );
            std::fs::write(name, text).map_err(|e| e.to_string())?;
        }
        Ok(picked)
    }
    fn tray(&self, create: bool) {
        unsafe {
            let mut n: NOTIFYICONDATAW = std::mem::zeroed();
            n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            n.hWnd = self.h;
            n.uID = TRAY_ID;
            n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            n.uCallbackMessage = TRAY_MSG;
            n.hIcon = self.icon;
            let name = wide("轻坞 QingDock");
            n.szTip[..name.len()].copy_from_slice(&name);
            Shell_NotifyIconW(if create { NIM_ADD } else { NIM_DELETE }, &n);
        }
    }
    fn sessions_menu(&mut self) -> Res<()> {
        if self.busy.is_some() {
            return Err("会话正在生成结果，请先等完成或取消。".into());
        }
        self.remember();
        let choice = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return Err("无法打开会话菜单。".into());
            }
            AppendMenuW(
                menu,
                MF_STRING
                    | if self.conv.preset.is_some() {
                        0
                    } else {
                        MF_GRAYED
                    },
                SESSION_NEW,
                wide("当前预设 · 新对话").as_ptr(),
            );
            for (i, row) in self.recent.list().enumerate() {
                let label = row
                    .preset
                    .as_ref()
                    .map(|p| p.name.as_str())
                    .unwrap_or("会话");
                let first = row
                    .text
                    .lines()
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&row.draft);
                let snippet = first
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(35)
                    .collect::<String>();
                AppendMenuW(
                    menu,
                    MF_STRING,
                    SESSION_FIRST + i,
                    wide(&format!("{} · {}", label, snippet).replace('&', "&&")).as_ptr(),
                );
            }
            let mut pos: POINT = std::mem::zeroed();
            GetCursorPos(&mut pos);
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pos.x,
                pos.y,
                0,
                self.h,
                null(),
            ) as usize;
            DestroyMenu(menu);
            PostMessageW(self.h, WM_NULL, 0, 0);
            id
        };
        let changed = match choice {
            SESSION_NEW => self.recent.new_session(&mut self.conv),
            n if n >= SESSION_FIRST => self.recent.switch(&mut self.conv, n - SESSION_FIRST),
            _ => false,
        };
        if changed {
            self.command_home_return = None;
            self.log_process = None;
            self.view = View::Answer;
            self.render();
            self.focus();
        }
        Ok(())
    }
    fn tray_menu(&mut self) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let settings = if self.hotkey_registration_issue().is_some() {
                "打开设置（检查快捷键）"
            } else if self.mouse_registration_issue.is_some() {
                "打开设置（检查侧键）"
            } else { "打开设置" };
            for (id, word) in [
                (NAV_OPEN_CURRENT, "打开轻坞"),
                (NAV_SETTINGS, settings),
                (NAV_SIDE_TEST, if self.side_test_until.is_some() { "取消侧键测试" } else { "测试侧键长按" }),
                (NAV_CONFIG_FILE, "编辑 config.json"),
                (NAV_RELOAD, "重新读取配置文件"),
                (EXIT, "退出轻坞"),
            ] {
                AppendMenuW(menu, MF_STRING, id as usize, wide(word).as_ptr());
            }
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            SetForegroundWindow(self.h);
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                p.x,
                p.y,
                0,
                self.h,
                null(),
            );
            DestroyMenu(menu);
            PostMessageW(self.h, WM_NULL, 0, 0);
            if id != 0 {
                enqueue(Event::Command(id as u16, 0));
            }
        }
    }
    fn refresh_theme(&self) {
        launcher_theme::enable(self.h, matches!(self.view, View::Home | View::Pick | View::Settings | View::Plugins), self.settings.ui_theme);
        if let Some(panel) = &self.settings_panel { panel.refresh_theme(); }
        self.results.colors();
        if let Some(grid) = &self.pick_grid { self.color_pick_grid(grid.window); }
        // Even if both palettes remain in system mode, the actual
        // contrast colors can have changed. Repaint the child controls.
        launcher_theme::invalidate(self.h);
    }

    fn event(&mut self, e: Event) -> Res<()> {
        if self.home_clear_undo.as_ref().is_some_and(|(epoch, _)| *epoch != INPUT_EPOCH.with(InputEpoch::current)) {
            self.home_clear_undo = None;
        }
        match e {
            Event::Layout => {
                if self.view == View::Pick { self.invalidate_pick_click(); }
                self.layout();
            },
            Event::HomeHelpMoved => {
                if self.home_help_visible.get() { self.position_home_help(); }
            }
            Event::Theme => self.refresh_theme(),
            Event::ResultsScrolled => self.request_visible_icons(),
            Event::PreviewChange if self.view == View::Home => self.refresh_inline_preview(),
            Event::PreviewChange => {},
            Event::HomeResultInvoke { row, input, rows } => {
                if self.view == View::Home && self.items_view == Some(View::Home)
                    && self.selected_row() == row as isize
                    && INPUT_EPOCH.with(InputEpoch::current) == input
                    && HOME_RESULT_ROWS.with(Cell::get) == rows
                {
                    self.activate()?;
                }
            }
            Event::PickVisibilityTick => self.check_pick_visibility(),
            Event::PickLayoutRefresh if self.view == View::Pick => self.refresh_pick(),
            Event::PickLayoutRefresh => {}
            Event::PickPress(ticket, point) => self.dismiss_on_pick_press(ticket, point),
            Event::SideTestTick => {
                if self.side_test_until.is_some_and(|until| std::time::Instant::now() >= until) {
                    self.finish_side_test(SIDE_TEST_TIMEOUT);
                }
            }
            Event::Dropped(input) if self.view == View::Home => {
                if let Some(input) = input { self.set_launcher_object(input); self.focus(); }
                else { self.status("不支持该拖放，或一次选择的文件过多。"); }
            }
            Event::Dropped(_) => {},
            Event::LauncherPaste(sequence) if self.view == View::Home => self.launch_paste(sequence, true),
            Event::LauncherPaste(_) => {},
            Event::IconsReady => {
                if self.icons.collect() { self.refresh_result_icons(true); }
            }
            Event::AppContext(_, -1) if self.ime_blocks_focus(unsafe { GetFocus() }) => {}
            Event::AppContext(window, _) if window == self.more as usize => self.launcher_menu(),
            Event::AppContext(window, coordinates) => self.app_context(window as HWND, coordinates, None)?,
            Event::HomePointerMenu { window, row, at, input, rows } => {
                // A canceled selection read still owns its worker slot, but
                // its reply cannot present a panel over a fresh Home menu.
                let capturing = self.selection_read.as_ref()
                    .is_some_and(|read| !read.cancel.load(Ordering::Acquire));
                if !capturing && self.action_window_is_current(Surface::Launcher)
                    && INPUT_EPOCH.with(InputEpoch::current) == input
                    && HOME_RESULT_ROWS.with(Cell::get) == rows
                {
                    self.app_context(window as HWND, 0, Some((row, at)))?;
                }
            }
            Event::Dpi(r) => unsafe {
                let work = (IsZoomed(self.h) == 0)
                    .then(|| monitor_work(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST)))
                    .flatten();
                let (x, y, width, height) = fit_rect(r, work);
                SetWindowPos(
                    self.h,
                    null_mut(),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if self.view == View::Pick { self.invalidate_pick_click(); }
                self.layout();
            },
            Event::Work => self.workers(),
            Event::UrlCommit(request) => {
                if self.url_consent.as_ref().is_some_and(|(pending, _)| *pending == request) {
                    self.url_commit_ready = true;
                }
            }
            Event::OutputFrame => self.flush_output(),
            Event::Hide => self.dismiss_and_return(),
            Event::ForegroundLost => self.external_focus_changed(),
            Event::Shutdown => {
                self.quit = true;
                if let Some(job) = &self.plugin_import_job {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            }
            Event::Reopen => self.reveal_launcher(),
            Event::Tray(l) if l as u32 == WM_LBUTTONDBLCLK => self.reveal_launcher(),
            Event::Tray(l) if l as u32 == WM_RBUTTONUP => self.tray_menu(),
            Event::Tray(_) => {}
            Event::TaskbarCreated if !self.test => self.tray(true),
            Event::TaskbarCreated => {}
            Event::Hot(id, combo) if self.hotkeys.action(id, combo) == Some(0) => {
                INPUT_EPOCH.with(InputEpoch::invalidate);
                self.launcher_hotkey()
            }
            Event::Hot(id, combo) if self.hotkeys.action(id, combo) == Some(1) => {
                INPUT_EPOCH.with(InputEpoch::invalidate);
                self.capture()
            }
            Event::MouseCapture(target, anchor) => {
                if let Some(until) = self.side_test_until {
                    if std::time::Instant::now() >= until {
                        self.finish_side_test(SIDE_TEST_TIMEOUT);
                    } else if target != 0 && unsafe { GetForegroundWindow() as usize } == target {
                        self.finish_side_test(SIDE_TEST_RECEIVED);
                    }
                    // Gesture-only test: skip all selection/clipboard/translation paths.
                    return Ok(());
                }
                let anchor = anchor.or_else(|| {
                    let mut point = POINT { x: 0, y: 0 };
                    (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
                });
                self.capture_from(target, anchor, true);
            }
            Event::MouseReplay(button, target) => mouse::replay(button, target),
            Event::Hot(..) => {}
            Event::Command(id, code) => match (id, code) {
                (NAV_HOME_HELP, code) if code as u32 == BN_SETFOCUS || code as u32 == BN_KILLFOCUS => {
                    self.show_focused_home_help(true);
                }
                (NAV_HOME_HELP, 0) if self.view == View::Home => {
                    if self.home_help_tip.is_null() {
                        dialog(self.h, HOME_HELP_TEXT, HOME_HELP_TITLE, MB_OK | MB_ICONINFORMATION);
                    } else {
                        self.show_focused_home_help(true);
                    }
                }
                (SEARCH, EN_CHANGE_CODE) if self.view == View::Home => {
                    if self.paste_target.take().is_some() { self.status("已取消旧粘贴，保留当前输入。"); }
                    self.rebuild_home_edit();
                },
                (LIST, LBN_DBLCLK_CODE) if self.view == View::Pick => {}
                (LIST, LBN_DBLCLK_CODE) | (DO, 0) => self.activate()?,
                (LIST, 1) if self.view == View::Plugins => self.refresh_plugin_details(),
                (LIST, 1) if self.view == View::Pick => self.refresh_pick_pin(),
                (NAV_MORE, 0) if self.view == View::Home => self.graphical_settings()?,
                (NAV_MORE, 0) => self.launcher_menu(),
                (id @ (NAV_HOME_LIST | NAV_HOME_GROUPED), 0) if self.view == View::Home
                    && self.home_layout_buttons.iter().any(|&button| unsafe {
                        GetDlgCtrlID(button) == i32::from(id) && IsWindowVisible(button) != 0
                    }) => self.choose_home_layout(id),
                (NAV_INLINE_OPEN, 0) if self.test && self.view == View::Home => self.activate()?,
                (NAV_IMPORT, 0) if self.view == View::Home => {
                    self.launch_paste(host_clipboard::launcher_clipboard_sequence(), false);
                }
                (NAV_CLEAR_INPUT, 0) if self.view == View::Home => self.restore_launcher_draft(),
                (NAV_CLEAR_SEARCH, 0) => self.clear_home_search(),
                (NAV_OPEN_CURRENT, 0) => self.reveal_launcher(),
                (NAV_PLUGIN_SETTINGS, 0) => self.open_builtin_settings()?,
                (NAV_PLUGIN_IMPORT, 0) if self.view == View::Plugins => self.import_external_plugin()?,
                (NAV_PLUGIN_HOME_VISIBILITY, 0) => {
                    self.change_plugin_visibility(Surface::Launcher, self.plugin_visibility_buttons[0])?;
                }
                (NAV_PLUGIN_PANEL_VISIBILITY, 0) => {
                    self.change_plugin_visibility(Surface::Selection, self.plugin_visibility_buttons[1])?;
                }
                (NAV_HOME, 0) if self.view == View::Settings && self.builtin_settings_area().is_some() => {
                    self.return_to_plugins(true);
                }
                (NAV_HOME, 0) if self.view == View::Plugins && self.plugins_return_to_settings => {
                    self.graphical_settings()?;
                }
                (NAV_HOME, 0) if self.focus_for_pick_action() => {
                    let command = if self.view == View::Log { self.command_home_return.take() } else { None };
                    self.switch(View::Home);
                    self.reveal();
                    if let Some(saved) = command.filter(|saved|
                        self.action_window_is_current(Surface::Launcher) && self.launcher_object.kind() == InputKind::None
                            && get_units(self.search) == saved.query)
                    {
                        // The same alias may now describe a different script.
                        // Restore only the exact formerly selected action.
                        let removed = self.restore_home_layout_by(saved.layout, |original, candidate|
                            matches!((original, candidate), (Action::Registered(a), Action::Registered(b)) if a == b));
                        if removed { self.status("原选中项已不在结果中，请重新选择。"); }
                    }
                }
                (NAV_ANSWER, 0) if self.view == View::Quick => self.expand_quick_answer(),
                (NAV_ANSWER, 0) if self.focus_for_pick_action() => self.switch(View::Answer),
                (NAV_LOG, 0) if self.focus_for_pick_action() => {
                    let process = self.process_output.as_ref().map(|output| output.id);
                    if !process.is_some_and(|id| self.owns_process_log(id)) {
                        self.switch_with_log(View::Log, process);
                    }
                }
                (NAV_TRANSLATION, 0) if self.view != View::Pick
                    && !self.translation_output.status.is_empty() => self.switch(View::Translation),
                (NAV_PLUGINS, 0) if self.view != View::Plugins && self.focus_for_pick_action() => {
                    self.plugins_return_to_settings = false;
                    self.switch(View::Plugins);
                }
                (NAV_SETTINGS, 0) if self.focus_for_pick_action() => self.graphical_settings()?,
                (NAV_SIDE_TEST, 0) if self.focus_for_pick_action() => self.toggle_side_test()?,
                (NAV_CONFIG_FILE, 0) => self.open_config()?,
                (NAV_RELOAD, 0) => self.reload(true),
                (COPY, 0) if self.view == View::Plugins => {
                    let p = self.plugin_dir();
                    std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
                    native::open(p.as_os_str())?;
                }
                (COPY, 0) => self.copy_value()?,
                (SAVE, 0) if self.view == View::Plugins => self.rescan_plugins(),
                (SAVE, 0) => self.save()?,
                (PIN, 0) => self.toggle_pin()?,
                (SESSION, 0) if self.view == View::Quick => {
                    self.quick_copy_text(true)?;
                    self.copy_value()?;
                    show(self.h, false);
                }
                (SESSION, 0) => self.sessions_menu()?,
                (CANCEL, 0) if self.can_cancel_in_view() => {
                    if let Some(j) = &self.busy {
                        j.cancel.store(true, Ordering::Relaxed);
                        const NOTICE: &str = "正在取消；网络阻塞时会等到本次读取超时。";
                        if j.kind == Job::Translation {
                            self.translation_output.status = NOTICE.into();
                        } else if j.kind == Job::Script {
                            if let Some(output) = self.process_output.as_mut().filter(|output| output.id == j.id) {
                                output.status = NOTICE.into();
                            }
                        }
                        self.status(NOTICE);
                    }
                }
                (EXIT, 0) => {
                    self.quit = true;
                    if let Some(job) = &self.plugin_import_job {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                }
                _ => {}
            },
        }
        Ok(())
    }
    fn note_home_keyboard_choice(&mut self, before: isize) {
        let row = self.results.selected();
        if row == before { return; }
        self.home_keyboard_choice = None;
        let Some((_, Action::Registered(hit))) = self.items.get(row as usize) else { return; };
        let Run::Preset(preset) = &hit.run else { return; };
        if let Some(id) = &preset.history_id {
            self.home_keyboard_choice = Some((
                INPUT_EPOCH.with(InputEpoch::current), HOME_RESULT_ROWS.with(Cell::get), row, id.clone(),
            ));
        }
    }

    fn needs_explicit_preset_choice(&self) -> bool {
        let row = self.results.selected();
        let Some((_, Action::Registered(hit))) = self.items.get(row as usize) else { return false; };
        let Run::Preset(preset) = &hit.run else { return false; };
        let Some(id) = preset.history_id.as_deref() else { return false; };
        if preset.web_url.is_some() || hit.input.trim().is_empty() || !self.preset_history_eligible(id)
            || self.app_history.order().action((launcher_history::PRESET_HISTORY, id)).is_none()
        {
            return false;
        }
        let query = get(self.search);
        let (query, _) = plugins::launcher_text_query(&query);
        let (head, _) = core::split_command(query);
        let chosen = self.home_keyboard_choice.as_ref().is_some_and(|(input, rows, chosen, choice_id)| {
            *input == INPUT_EPOCH.with(InputEpoch::current) && *rows == HOME_RESULT_ROWS.with(Cell::get)
                && *chosen == row && choice_id == id
        });
        !head.eq_ignore_ascii_case(&preset.keyword) && !chosen
    }

    fn shortcut(&mut self, m: &MSG) -> bool {
        self.shortcut_after_ime(m, true)
    }
    fn shortcut_after_ime(&mut self, m: &MSG, check_ime: bool) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SPACE;
        if matches!(m.message, WM_KEYUP | WM_SYSKEYUP) {
            if m.message == WM_KEYUP && self.view == View::Home
                && self.home_layout_buttons.contains(&m.hwnd)
                && matches!(m.wParam as u16, VK_RETURN | VK_SPACE)
            {
                return true;
            }
            if self.suppress_context_keyup.is_none() { return false; }
            return SuppressedContextKeyup::consume_if_matching(
                &mut self.suppress_context_keyup,
                m.wParam as u16,
                self.view as u8,
                unsafe { GetForegroundWindow() == self.h && GetAncestor(m.hwnd, GA_ROOT) == self.h },
            );
        }
        if m.message != WM_KEYDOWN && !(m.message == WM_SYSKEYDOWN && m.wParam == VK_F10 as usize) {
            if matches!(
                m.message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_IME_STARTCOMPOSITION
                    | WM_IME_COMPOSITION | WM_CHAR
            ) {
                self.grouped_arrow_navigation = false;
            }
            return false;
        }
        let key = m.wParam as u16;
        unsafe {
            let f = GetFocus();
            let ctrl = GetAsyncKeyState(VK_CONTROL as i32) < 0;
            let shift = GetAsyncKeyState(VK_SHIFT as i32) < 0;
            let alt = GetAsyncKeyState(VK_MENU as i32) < 0;
            if check_ime
                && keyboard_menu::key_needs_ime_check(
                    m.message == WM_SYSKEYDOWN,
                    key,
                    ctrl || GetKeyState(VK_CONTROL as i32) < 0,
                )
                && self.ime_blocks_focus(f)
            {
                self.grouped_arrow_navigation = false;
                return false;
            }
            if m.message == WM_KEYDOWN && m.hwnd == self.search && f == self.search
                && key == b'Z' as u16 && m.lParam & (1 << 30) == 0
                && GetKeyState(VK_CONTROL as i32) < 0 && GetKeyState(VK_SHIFT as i32) >= 0
                && GetKeyState(VK_MENU as i32) >= 0 && self.undo_home_search_clear()
            {
                return true;
            }
            let paste = (ctrl && !shift && key == b'V' as u16)
                || (!ctrl && shift && key == VK_INSERT);
            if self.view == View::Home && f == self.search && paste && !alt {
                self.grouped_arrow_navigation = false;
                if m.lParam & (1 << 30) == 0 {
                    self.launch_paste(host_clipboard::launcher_clipboard_sequence(), true);
                }
                return true;
            }
            let direction = match key {
                VK_LEFT => Some(TileDirection::Left),
                VK_RIGHT => Some(TileDirection::Right),
                VK_UP => Some(TileDirection::Up),
                VK_DOWN => Some(TileDirection::Down),
                _ => None,
            };
            let vertical = matches!(direction, Some(TileDirection::Up | TileDirection::Down));
            let grouped = self.view == View::Home && self.settings.result_layout == ResultLayout::Grouped;
            let page = matches!(key, VK_PRIOR | VK_NEXT);
            let plain = !ctrl && !shift && !alt;
            let plain_arrow = direction.is_some() && plain;
            if let Some(grid) = &self.pick_grid {
                if self.pick_is_passive() || GetForegroundWindow() != self.h {
                    return false;
                }
                if f == grid.window && plain {
                    if let Some(direction) = direction {
                        self.move_pick_grid(direction);
                        return true;
                    }
                }
            }
            if self.view == View::Home && f == m.hwnd && plain
                && self.home_layout_buttons.contains(&f) && matches!(key, VK_RETURN | VK_SPACE)
            {
                if m.lParam & (1 << 30) == 0 { send(f, BM_CLICK, 0, 0); }
                return true;
            }
            if self.view == View::Home && f == self.more && f == m.hwnd
                && IsWindowVisible(self.home_layout_buttons[0]) == 0
                && (key == VK_APPS || key == VK_F10 && (shift || GetKeyState(VK_SHIFT as i32) < 0))
                && !ctrl && !alt
            {
                self.suppress_context_keyup = Some(SuppressedContextKeyup {
                    key, view_tag: self.view as u8,
                });
                if m.lParam & (1 << 30) == 0 { self.launcher_menu(); }
                return true;
            }
            if self.view == View::Home && f == self.home_help {
                if key == VK_ESCAPE && plain {
                    self.show_focused_home_help(false);
                    self.focus();
                    return true;
                }
                if key == VK_RETURN && plain {
                    if m.lParam & (1 << 30) == 0 {
                        send(self.home_help, BM_CLICK, 0, 0);
                    }
                    return true;
                }
                if plain && (direction.is_some() || page) {
                    return true;
                }
            }
            if !grouped || !plain_arrow || f != self.search {
                self.grouped_arrow_navigation = false;
            }
            if (f == self.search || f == self.edit || f == self.text)
                && settings_ui::select_all_edit(m, f)
            {
                return true;
            }
            if self.view == View::Home && key == VK_RETURN && plain
                && (f == self.home_object_clear || f == self.home_search_clear
                    || (f == self.preview_open && self.system_preview.is_some()))
            {
                if m.lParam & (1 << 30) == 0 {
                    send(f, BM_CLICK, 0, 0);
                }
                return true;
            }
            if self.view == View::Plugins && key == VK_TAB && f == m.hwnd && GetParent(f) == self.h
                && GetKeyState(VK_CONTROL as i32) >= 0 && GetKeyState(VK_MENU as i32) >= 0
            {
                // The catalog includes a read-only multiline Edit. Traverse
                // native tab stops without asking each child to consume Tab.
                let previous = i32::from(GetKeyState(VK_SHIFT as i32) < 0);
                let next = GetNextDlgTabItem(self.h, f, previous);
                if !next.is_null() && next != f {
                    send(self.h, WM_CHANGEUISTATE, (UIS_CLEAR | (UISF_HIDEFOCUS << 16)) as usize, 0);
                    SetFocus(next);
                    return true;
                }
            }
            if self.view == View::Plugins && key == VK_RETURN && plain
                && self.plugin_visibility_buttons.contains(&f)
            {
                if m.lParam & (1 << 30) == 0 {
                    send(f, BM_CLICK, 0, 0);
                }
                return true;
            }
            if self.view == View::Plugins && f == self.plugin_import_button && key == VK_RETURN && plain {
                if m.lParam & (1 << 30) == 0 {
                    if let Err(e) = self.import_external_plugin() { self.status(&e); }
                }
                return true;
            }
            if self.view == View::Plugins && f == self.plugin_settings_button && key == VK_RETURN && plain {
                if m.lParam & (1 << 30) == 0 {
                    if let Err(e) = self.open_builtin_settings() { self.status(&e); }
                }
                return true;
            }
            if key == VK_ESCAPE {
                if self.view == View::Plugins {
                    if m.lParam & (1 << 30) == 0 {
                        if let Err(e) = self.event(Event::Command(NAV_HOME, 0)) { self.status(&e); }
                    }
                    return true;
                }
                if self.view == View::Home && self.launcher_draft.is_some() {
                    self.restore_launcher_draft();
                    return true;
                }
                if self.view == View::Settings { self.switch(View::Home); }
                else { self.dismiss_and_return(); }
                return true;
            }
            let menu_ctrl = ctrl || GetKeyState(VK_CONTROL as i32) < 0;
            let menu_shift = shift || GetKeyState(VK_SHIFT as i32) < 0;
            let menu_alt = alt || GetKeyState(VK_MENU as i32) < 0;
            if matches!(self.view, View::Home | View::Pick)
                && (f == self.active_results() || self.view == View::Home && f == self.search)
                && (key == VK_APPS || key == VK_F10 && menu_shift) && !menu_ctrl && !menu_alt
            {
                self.suppress_context_keyup = Some(SuppressedContextKeyup {
                    key,
                    view_tag: self.view as u8,
                });
                if m.lParam & (1 << 30) == 0 {
                    if let Err(e) = self.app_context(self.active_results(), -1, None) {
                        self.status(&e);
                    }
                }
                return true;
            }
            if key == VK_F2
                && matches!(self.view, View::Home | View::Pick)
                && (f == self.active_results() || f == self.search || f == self.edit)
            {
                // Windows sends more keydowns while F2 is held. Consume them
                // here, but only change the selected action on a fresh press.
                if m.lParam & (1 << 30) == 0 {
                    if let Err(e) = self.toggle_pin() { self.status(&e); }
                }
                return true;
            }
            if page && plain && self.view == View::Home && !self.items.is_empty()
                && (f == self.search || f == self.results.hwnd())
            {
                let before = self.results.selected();
                if self.results.move_page(key == VK_NEXT) {
                    self.request_visible_icons();
                    self.note_home_keyboard_choice(before);
                }
                self.grouped_arrow_navigation = grouped && f == self.search;
                return true;
            }
            if grouped && plain_arrow && key == VK_RIGHT && f == self.search
                && !self.grouped_arrow_navigation && !self.items.is_empty()
            {
                let mut start = 0u32;
                let mut end = 0u32;
                send(self.search, EM_GETSEL, (&mut start as *mut u32) as usize,
                    (&mut end as *mut u32) as isize);
                // At a collapsed caret on the right edge, Right can leave the
                // search field logically without taking actual focus away.
                let before = self.results.selected();
                if start == end && end == GetWindowTextLengthW(self.search).max(0) as u32
                    && self.results.move_tile(TileDirection::Right)
                {
                    self.note_home_keyboard_choice(before);
                    self.grouped_arrow_navigation = true;
                    self.request_visible_icons();
                    return true;
                }
            }
            if grouped && plain_arrow && !self.items.is_empty()
                && (f == self.results.hwnd()
                    || (f == self.search && (vertical || self.grouped_arrow_navigation)))
            {
                // Keep actual focus in the edit after Up/Down so normal typing,
                // IME, or text shortcuts work without an extra click or Tab.
                self.grouped_arrow_navigation = f == self.search;
                if let Some(direction) = direction {
                    let before = self.results.selected();
                    if self.results.move_tile(direction) {
                        self.request_visible_icons();
                        self.note_home_keyboard_choice(before);
                    }
                }
                return true;
            }
            if !grouped && self.view == View::Home && f == self.search
                && vertical && !self.items.is_empty()
            {
                let step = if key == VK_DOWN { 1 } else { -1 };
                let before = self.selected_row();
                self.select_row((before + step).clamp(0, self.items.len() as isize - 1) as usize);
                if plain_arrow { self.note_home_keyboard_choice(before); }
                return true;
            }
            if key == VK_RETURN
                && ((self.view == View::Home && f == self.search)
                    || (self.view == View::Quick && f == self.text)
                    || f == self.active_results()
                    || (self.view == View::Answer
                        && f == self.edit
                        && GetAsyncKeyState(VK_CONTROL as i32) < 0))
            {
                // A held key must not reopen a quick result or launch another action.
                if m.lParam & (1 << 30) == 0 {
                    if self.view == View::Home && f == self.search
                        && matches!(self.items.get(self.selected_row() as usize), Some((_, Action::Registered(hit)))
                            if hit.id == plugins::HOME_TRANSLATION)
                    {
                        self.status("按 Tab 移到翻译动作后按 Enter，也可以双击候选项。");
                        return true;
                    }
                    if self.view == View::Home && f == self.search && self.needs_explicit_preset_choice() {
                        self.status("按 Tab 移到结果，再按 Enter。也可点击或输入预设关键字。");
                        return true;
                    }
                    if let Err(e) = self.activate() {
                        self.status(&e);
                    }
                }
                return true;
            }
        }
        false
    }

    fn invalidate_pick_click(&mut self) {
        self.pick_generation = self.pick_generation.wrapping_add(1);
        self.pick_click.cancel();
        self.pick_context_click.cancel();
    }

    fn move_pick_grid(&self, direction: TileDirection) {
        let Ok(row) = usize::try_from(self.selected_row()) else { return; };
        let cols = selection_panel::GRID_COLUMNS;
        let count = self.items.len();
        if row >= count { return; }
        let next = match direction {
            TileDirection::Left if row % cols > 0 => row - 1,
            TileDirection::Right if row % cols + 1 < cols && row + 1 < count => row + 1,
            TileDirection::Up if row >= cols => row - cols,
            TileDirection::Down if (row / cols + 1) * cols < count => (row + cols).min(count - 1),
            _ => return,
        };
        self.select_row(next);
    }

    fn grid_owns_pointer(&self, message: &MSG) -> bool {
        self.pick_grid.as_ref().is_some_and(|grid| grid.window == message.hwnd)
            && pick_grid_control_message(message.message)
    }

    fn pick_hit(&self, message: &MSG) -> Option<RowKey> {
        let window = self.active_results();
        if self.view != View::Pick || message.hwnd != window { return None; }
        let x = message.lParam as u16 as i16 as i32;
        let y = (message.lParam >> 16) as u16 as i16 as i32;
        let contains = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let client = unsafe {
            let mut r: RECT = std::mem::zeroed();
            (GetClientRect(window, &mut r) != 0).then_some(r)
        }?;
        if !contains(client) { return None; }
        let index = if self.pick_grid.is_some() {
            crate::result_layout::hit_item(window, POINT { x, y })?
        } else {
            let raw = send(window, LB_ITEMFROMPOINT, 0, message.lParam) as u32;
            if raw >> 16 != 0 { return None; }
            (raw & 0xffff) as usize
        };
        if index >= self.items.len() || !self.row_bounds(index).is_some_and(contains) { return None; }
        Some(RowKey { session: self.pick_session, generation: self.pick_generation, index })
    }

    fn filter_pick_click(&mut self, message: &MSG) -> Option<RowKey> {
        if self.view != View::Pick { return None; }
        let point = (message.pt.x, message.pt.y);
        if message.hwnd != self.active_results() {
            // Ignore internal events, but never activate after releasing outside
            // the list even if a native control did not capture the pointer.
            if matches!(message.message, WM_LBUTTONUP | WM_LBUTTONDOWN | WM_KEYDOWN | WM_MOUSEWHEEL) {
                self.pick_click.cancel();
            }
            return None;
        }
        match message.message {
            WM_LBUTTONDOWN => {
                let hit = self.pick_hit(message);
                self.pick_click.down(hit, point, message.time);
            }
            WM_LBUTTONDBLCLK => self.pick_click.double_down(),
            WM_MOUSEMOVE => {
                let drag = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
                self.pick_click.moved(point, drag);
            }
            WM_LBUTTONUP => {
                let hit = self.pick_hit(message);
                let (drag, spacing, delay) = unsafe {
                    ((GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)),
                     (GetSystemMetrics(SM_CXDOUBLECLK) / 2, GetSystemMetrics(SM_CYDOUBLECLK) / 2),
                     GetDoubleClickTime())
                };
                return self.pick_click.up(hit, point, message.time, drag, delay, spacing);
            }
            WM_KEYDOWN | WM_MOUSEWHEEL | WM_VSCROLL | WM_CANCELMODE | WM_CAPTURECHANGED | WM_RBUTTONDOWN => {
                self.pick_click.cancel();
            }
            _ => {}
        }
        None
    }

    fn filter_grid_context_click(&mut self, message: &MSG) -> Option<RowKey> {
        if !self.grid_owns_pointer(message) {
            if matches!(message.message, WM_RBUTTONDOWN | WM_RBUTTONUP | WM_CANCELMODE | WM_CAPTURECHANGED | WM_KEYDOWN) {
                self.pick_context_click.cancel();
            }
            return None;
        }
        let at = (message.pt.x, message.pt.y);
        let drag = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
        match message.message {
            WM_RBUTTONDOWN => {
                let hit = self.pick_hit(message);
                self.pick_context_click.down(hit, at, message.time);
            }
            WM_RBUTTONUP => {
                let hit = self.pick_hit(message);
                return self.pick_context_click.up(hit, at, message.time, drag, 0, (0, 0));
            }
            WM_MOUSEMOVE => self.pick_context_click.moved(at, drag),
            _ => self.pick_context_click.cancel(),
        }
        None
    }

    fn dispatch_dialog_navigation(&self, message: &MSG) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, VK_TAB};

        let results = self.results.hwnd();
        let current_home = || self.view == View::Home && self.items_view == Some(View::Home) && unsafe {
            GetForegroundWindow() == self.h && GetParent(self.search) == self.h
                && GetParent(results) == self.h && IsWindowVisible(self.search) != 0
                && IsWindowVisible(results) != 0 && IsWindowEnabled(self.search) != 0
                && IsWindowEnabled(results) != 0
        };
        let returning = message.message == WM_KEYDOWN && message.wParam == VK_TAB as usize
            && message.hwnd == results && current_home() && unsafe {
                GetFocus() == results && GetKeyState(VK_SHIFT as i32) < 0
                    && GetKeyState(VK_CONTROL as i32) >= 0 && GetAsyncKeyState(VK_CONTROL as i32) >= 0
                    && GetKeyState(VK_MENU as i32) >= 0 && GetAsyncKeyState(VK_MENU as i32) >= 0
            }
            && !self.ime_blocks_focus(self.search);
        let before = returning.then(|| {
            (self.action_stamp(), HOME_RESULT_ROWS.with(Cell::get), self.selected_row(),
                get_units(self.search), self.search_selection())
        });

        let handled = unsafe { IsDialogMessageW(self.h, message) != 0 };
        if let Some((stamp, rows, row, input, range)) = before {
            // Let the native dialog manager move focus and update the normal
            // tab ring. Only undo its select-all on this exact return to Search.
            if handled && current_home() && unsafe { GetFocus() == self.search }
                && !self.ime_blocks_focus(self.search) && self.action_stamp() == stamp
                && HOME_RESULT_ROWS.with(Cell::get) == rows && self.selected_row() == row
                && range.0 <= range.1 && range.1 as usize <= input.len()
                && get_units(self.search) == input && self.search_selection() != range
            {
                send(self.search, EM_SETSEL, range.0 as usize, range.1 as isize);
            }
        }
        handled
    }

    // The production and native smoke paths share this exact message routing.
    // Dialog preprocessing is only for UI interaction, not internal wakeups.
    fn dispatch_native_message(&mut self, message: &MSG) {
        if message.hwnd == self.search && matches!(message.message, WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION) {
            self.home_clear_undo = None;
        }
        let click = self.filter_pick_click(message);
        let context_click = self.filter_grid_context_click(message);
        // Window procedures release a drop even when its target is inactive.
        let native_drop = message.message == WM_DROPFILES && (message.hwnd == self.h || message.hwnd == self.edit);
        let private_selection = native_drop || message.hwnd == self.h
            && matches!(message.message, mouse::CAPTURE | mouse::RESTORE | mouse::PANEL_PRESS | WORK_MSG | REOPEN_MSG | URL_COMMIT_MSG);
        let is_key_trigger = message.message == WM_KEYDOWN
            || (message.message == WM_SYSKEYDOWN && message.wParam == VK_F10 as usize);
        let matching_menu_key = self.suppress_context_keyup
            .is_some_and(|saved| saved.key == message.wParam as u16);
        if matching_menu_key && is_key_trigger && message.lParam & (1 << 30) == 0 {
            // The modal loop may have handled the old release itself. A
            // fresh press of the same key starts a different key sequence.
            self.suppress_context_keyup = None;
        }
        let matching_release = matching_menu_key && matches!(message.message, WM_KEYUP | WM_SYSKEYUP);
        let ime_active = if !private_selection && self.view != View::Settings && matching_release {
            self.ime_blocks_focus(unsafe { GetFocus() })
        } else if !private_selection && self.view != View::Settings && is_key_trigger {
            let focus = unsafe { GetFocus() };
            let ctrl = unsafe {
                GetAsyncKeyState(VK_CONTROL as i32) < 0 || GetKeyState(VK_CONTROL as i32) < 0
            };
            keyboard_menu::key_needs_ime_check(
                message.message == WM_SYSKEYDOWN,
                message.wParam as u16,
                ctrl,
            ) && self.ime_blocks_focus(focus)
        } else {
            false
        };
        let consumed = if private_selection {
            false
        } else if self.view == View::Settings && self.builtin_settings_area().is_some()
            && message.hwnd == self.nav[0] && message.message == WM_KEYDOWN
            && matches!(message.wParam as u16, VK_ESCAPE | VK_RETURN)
        {
            if message.lParam & (1 << 30) == 0 { self.return_to_plugins(true); }
            true
        } else if self.grid_owns_pointer(message) {
            true
        } else if let Some(panel) = self.settings_panel.as_mut().filter(|_| self.view == View::Settings) {
            panel.preprocess(message)
        } else if ime_active {
            self.grouped_arrow_navigation = false;
            if matching_release { self.suppress_context_keyup = None; }
            false
        } else {
            self.shortcut_after_ime(message, false) || self.dispatch_dialog_navigation(message)
        };
        if !consumed {
            unsafe {
                TranslateMessage(message);
                DispatchMessageW(message);
            }
        }
        self.process_settings_outcome();
        while let Some(event) = EVENTS.with(|q| q.borrow_mut().pop_front()) {
            if let Err(error) = self.event(event) {
                self.status(&error);
            }
            if self.quit {
                break;
            }
        }
        if std::mem::take(&mut self.url_commit_ready) && !self.quit {
            // A modal loop can deliver the wake during normal event handling.
            // Apply any settings outcome it queued before committing.
            self.process_settings_outcome();
            if let Err(error) = self.commit_url() { self.status(&error); }
        }
        if !self.quit {
            if let Some((id, result)) = self.url_fingerprint.take() {
                if let Err(error) = self.finish_url_check(id, result) {
                    self.status(&error);
                }
            }
        }
        if let Some(row) = click {
            if !self.quit && self.view == View::Pick
                && row.session == self.pick_session && row.generation == self.pick_generation
                && row.index < self.items.len() && unsafe { IsWindowVisible(self.h) != 0 }
            {
                self.select_row(row.index);
                if let Err(error) = self.activate() { self.status(&error); }
            }
        }
        if let Some(row) = context_click {
            if !self.quit && self.pick_grid.is_some() && self.pick_pin_is_current()
                && row.session == self.pick_session && row.generation == self.pick_generation
            {
                if let Err(error) = self.app_context(self.active_results(), 0, Some((row.index, message.pt))) {
                    self.status(&error);
                }
            }
        }
        if !self.quit {
            self.flush_pending_pick_refresh();
        }
    }

    fn pump_test_reply(&mut self) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(6);
        while self.busy.is_some() && std::time::Instant::now() < end {
            self.workers();
            unsafe {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, self.h, 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
            thread::sleep(std::time::Duration::from_millis(8));
        }
        self.busy.is_none()
    }
    fn exercise_key(&mut self, key: u16, target: HWND, repeated: bool) -> bool {
        unsafe {
            SetFocus(target);
            if GetFocus() != target {
                return false;
            }
            let mut msg: MSG = std::mem::zeroed();
            msg.hwnd = target;
            msg.message = WM_KEYDOWN;
            msg.wParam = key as usize;
            msg.lParam = if repeated { 1 << 30 } else { 0 };
            self.shortcut(&msg)
        }
    }

    fn smoke_home_tab(&mut self, reverse: bool) -> Option<HWND> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_LSHIFT, VK_RSHIFT, VK_TAB};

        let focus = unsafe { GetFocus() };
        if self.view != View::Home || focus.is_null() || unsafe {
            GetForegroundWindow() != self.h || GetParent(focus) != self.h
        } {
            return None;
        }
        let mut saved = [0u8; 256];
        if unsafe { GetKeyboardState(saved.as_mut_ptr()) } == 0 { return None; }
        let mut keys = saved;
        for key in [VK_SHIFT, VK_LSHIFT, VK_RSHIFT] { keys[key as usize] &= 0x7f; }
        if reverse {
            keys[VK_SHIFT as usize] |= 0x80;
            keys[VK_LSHIFT as usize] |= 0x80;
        }
        if unsafe { SetKeyboardState(keys.as_ptr()) } == 0 { return None; }
        self.dispatch_native_message(&MSG {
            hwnd: focus, message: WM_KEYDOWN, wParam: VK_TAB as usize, lParam: 1,
            ..unsafe { std::mem::zeroed() }
        });
        let next = unsafe { GetFocus() };
        let after_press = (reverse && next == self.search).then(|| self.search_selection());
        if !next.is_null() && unsafe { GetParent(next) == self.h } {
            self.dispatch_native_message(&MSG {
                hwnd: next, message: WM_KEYUP, wParam: VK_TAB as usize, lParam: 0xc000_0001_u32 as i32 as isize,
                ..unsafe { std::mem::zeroed() }
            });
        }
        let restored = unsafe { SetKeyboardState(saved.as_ptr()) } != 0;
        let stable = after_press.is_none_or(|down| {
            let up = self.search_selection();
            Self::record_smoke(format_args!("home native tab keyup: stable={} down={down:?} up={up:?}", down == up));
            down == up
        });
        (restored && stable && self.view == View::Home && !next.is_null() && unsafe {
            GetForegroundWindow() == self.h && GetParent(next) == self.h && GetFocus() == next
        }).then_some(next)
    }


    fn exercise_reopen_workflow() -> bool {
        // The production process uses isolated portable settings on a hosted
        // runner. Do not start another instance or touch the tray in a local smoke.
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        use std::{process::{Child, Command}, time::{Duration, Instant}};
        struct Process(Child);
        impl Drop for Process {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        fn wait_until(ms: u64, mut check: impl FnMut() -> bool) -> bool {
            let end = Instant::now() + Duration::from_millis(ms);
            loop {
                if check() { return true; }
                if Instant::now() >= end { return false; }
                thread::sleep(Duration::from_millis(25));
            }
        }
        let root = std::env::temp_dir().join(format!("QingDock-reopen-fixture-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let ok = (|| -> Option<bool> {
            let exe = root.join("QingDock.exe");
            std::fs::copy(std::env::current_exe().ok()?, &exe).ok()?;
            std::fs::write(root.join("portable.flag"), b"").ok()?;
            let class = wide(MAIN_WINDOW_CLASS);
            let mut resident = Process(Command::new(&exe).arg("--tray").spawn().ok()?);
            let mut hwnd = null_mut();
            let ready = wait_until(5000, || unsafe {
                hwnd = FindWindowW(class.as_ptr(), null());
                let mut pid = 0;
                !hwnd.is_null() && GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid == resident.0.id()
            });
            let hidden = ready && unsafe { IsWindowVisible(hwnd) == 0 };
            if !hidden {
                Self::record_smoke(format_args!("reopen: ready={ready} tray_hidden={hidden}"));
                return Some(false);
            }
            let mut tray_copy = Process(Command::new(&exe).arg("--tray").spawn().ok()?);
            let tray_quiet = wait_until(3500, || tray_copy.0.try_wait().is_ok_and(|s| s.is_some_and(|s| s.success())))
                && unsafe { IsWindowVisible(hwnd) == 0 };
            let mut again = Process(Command::new(&exe).spawn().ok()?);
            let exits = wait_until(3500, || again.0.try_wait().is_ok_and(|s| s.is_some_and(|s| s.success())));
            let recalled = wait_until(2200, || unsafe { IsWindowVisible(hwnd) != 0 });
            let same = resident.0.try_wait().is_ok_and(|s| s.is_none())
                && unsafe { FindWindowW(class.as_ptr(), null()) == hwnd };
            Self::record_smoke(format_args!(
                "reopen: ready={ready} tray_hidden={hidden} tray_duplicate_quiet={tray_quiet} duplicate_exits={exits} original_visible={recalled} same_window={same}"
            ));
            Some(tray_quiet && exits && recalled && same)
        })().unwrap_or(false);
        let _ = std::fs::remove_dir_all(root);
        ok
    }
    fn exercise_ai_workflow(&mut self) -> bool {
        let root = std::env::temp_dir().join(format!("QingDock-QuickAnswer-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let history = self.app_history.clone();
        let ok = [(Surface::Launcher, false), (Surface::Selection, false), (Surface::Selection, true)]
            .into_iter().all(|(surface, length_limited)| {
                self.app_history = history.clone();
                self.exercise_quick_answer(surface, &root, length_limited)
            });
        self.app_history = history;
        self.launcher_history_dirty = true;
        self.config = config;
        let _ = std::fs::remove_dir_all(root);
        ok
    }

    fn exercise_quick_answer(&mut self, surface: Surface, root: &Path, length_limited: bool) -> bool {
        let selected_source = surface == Surface::Selection;
        let question = if selected_source { "  if ok {\r\n\t示例🦊\n  }\r\n" } else { smoke::QUESTION };
        let mut answer: String = (0..96).map(|i| format!("回复第 {i:02} 行 🦊\n")).collect();
        if selected_source {
            let repeat = if length_limited { 192 } else { 1024 };
            answer.push_str(&"  合成正文 🦊 abcdefghijklmnopqrstuvwxyz 0123456789  \n".repeat(repeat));
        }
        answer.push_str(if length_limited { "只到这一段为止 🦊" } else { "最后一行要能检查。" });
        let fake = if selected_source { smoke::selection_loopback(question, &answer, length_limited) }
            else { smoke::loopback(question, &answer) };
        let Ok((provider, worker)) = fake else {
            Self::record_smoke(format_args!("AI fixture: loopback_bind=false"));
            return false;
        };
        let mut preset = self
            .settings
            .presets
            .iter()
            .find(|p| p.keyword == "rw")
            .cloned()
            .unwrap();
        let history_id = "e".repeat(32);
        preset.history_id = Some(history_id.clone());
        preset.provider = Some(provider.id.clone());
        preset.quick_reply = true;
        if selected_source { preset.system_prompt.clear(); }
        self.settings.providers.retain(|p| p.id != provider.id);
        self.settings.providers.push(provider);
        self.settings.presets.retain(|p| p.keyword != "rw");
        self.settings.presets.push(preset.clone());
        self.registry = Registry::load(&self.settings, root, root);
        self.conv.clear_for(preset);
        self.conv.text = (0..70).map(|i| format!("旧对话第 {i:02} 行 🦊\n")).collect();
        self.recent = Recent::default();
        self.switch(View::Home);
        self.reveal();
        set(self.search, &format!("rw {}", smoke::QUESTION));
        self.rebuild();
        let target = if surface == Surface::Selection {
            self.capture_done(Ok(question.into()));
            self.list
        } else {
            self.search
        };
        let row = self.items.iter().position(|(_, action)| {
            matches!(action, Action::Registered(hit)
                if hit.surface == surface && matches!(&hit.run, Run::Preset(p) if p.keyword == "rw"))
        });
        let Some(row) = row else { return false; };
        self.select_row(row);
        let permit = INPUT_EPOCH.with(|epoch|
            epoch.automatic_translation(true, "A synthetic stale translation.", "zh-CN"));
        let Some(permit) = permit else { return false; };
        let Ok((legacy_id, legacy_stop)) = self.begin(Job::Translation, String::new(), Some(permit)) else {
            Self::record_smoke(format_args!("AI fixture: seed_stale_job=false"));
            return false;
        };
        self.bridge
            .send(Worker::Chunk(legacy_id, "陈旧译文".into()));
        self.bridge
            .send(Worker::Done(legacy_id, Ok("过时工作".into()), false));
        let history_before_request = self.app_history.json();
        let started = self.exercise_key(VK_RETURN, target, false);
        let cancelled = legacy_stop.load(Ordering::Relaxed);
        let quick = self.view == View::Quick;
        let first_done = started && cancelled && quick && self.pump_test_reply();
        let credited = self.app_history.order().action((launcher_history::PRESET_HISTORY, &history_id)) == Some(0);
        let reply = first_done && self.conv.last == answer;
        let display = lines(&answer);
        let answer_units: Vec<_> = display.encode_utf16().collect();
        let quick_units = get_units(self.text);
        // Exercise the real Copy button, but never write to a real user's clipboard.
        let hosted = std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        let click_copy = |app: &mut Self| {
            if !hosted { return None; }
            let before = host_clipboard::launcher_clipboard_sequence();
            send(app.buttons[1], BM_CLICK, 0, 0);
            app.dispatch_native_message(&MSG { hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } });
            let current = host_clipboard::launcher_clipboard_sequence();
            Some(current != before && native::smoke_copied_answer_matches(app.h, current, &display))
        };
        if length_limited {
            const NOTICE: &str = "［回答未完成，已保留收到的正文］";
            let partial = reply && self.conv.incomplete()
                && self.conv.incomplete_reason().is_some_and(|reason| reason.contains("模型输出上限"));
            let partial_display = format!("{display}\r\n\r\n{NOTICE}");
            let quick_partial = partial && get(self.text) == partial_display
                && get(self.status).contains("模型输出上限")
                && get(self.buttons[0]) == "编辑后重试" && get(self.buttons[1]) == "复制已收到内容"
                && self.quick_copy_text(false) == Ok(answer.as_str());
            let blocked = self.quick_copy_text(true).is_err() && unsafe {
                IsWindowVisible(self.h) != 0 && IsWindowVisible(self.buttons[4]) == 0
                    && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[4]) == 0
            };
            let blocked = blocked && (!hosted || {
                let sequence = host_clipboard::launcher_clipboard_sequence();
                self.event(Event::Command(SESSION, 0)).is_err()
                    && host_clipboard::launcher_clipboard_sequence() == sequence
                    && unsafe { IsWindowVisible(self.h) != 0 }
            });
            let quick_copy = if quick_partial { click_copy(self) } else { None };
            let copied_part = |app: &Self| get(app.status).contains("已复制收到的部分")
                && get(app.status).contains("模型输出上限");
            let quick_copy_ok = !hosted || (quick_copy == Some(true) && copied_part(self));
            let expanded = quick_partial && self.exercise_key(VK_RETURN, self.text, false)
                && self.view == View::Answer && get(self.text).ends_with(&partial_display)
                && get(self.status).contains("模型输出上限") && get(self.buttons[1]) == "复制部分"
                && get(self.edit) == lines(question) && unsafe { GetFocus() == self.edit };
            let expanded_copy = if expanded { click_copy(self) } else { None };
            let expanded_copy_ok = !hosted || (expanded_copy == Some(true) && copied_part(self));
            let no_mru = history_before_request.as_ref().is_ok_and(|before|
                self.app_history.json().is_ok_and(|after| &after == before));
            let no_history = self.conv.request("仅检查未发送的测试草稿").len() == 1;
            let no_new_request = self.next == legacy_id + 1 && self.busy.is_none();
            let server = worker.finish(false);
            Self::record_smoke(format_args!(
                "AI selected length: partial={partial} displayed={quick_partial} copy_and_dismiss_blocked={blocked} quick_copy={quick_copy:?} quick_copy_ok={quick_copy_ok} expanded={expanded} expanded_copy={expanded_copy:?} expanded_copy_ok={expanded_copy_ok} no_mru={no_mru} no_history={no_history} no_new_request={no_new_request} server={}/{}/{:?}",
                server.stage, server.state, server.os_error
            ));
            return quick_partial && blocked && quick_copy_ok && expanded && expanded_copy_ok
                && no_mru && no_history && no_new_request && server.state == "served";
        }
        let quick_text = reply && quick_units == answer_units;
        let complete_copy = self.quick_copy_text(true) == Ok(answer.as_str())
            && get(self.buttons[1]) == "复制全文" && get(self.buttons[4]) == "复制并收起"
            && unsafe { IsWindowVisible(self.buttons[4]) != 0 };
        Self::record_smoke(format_args!(
            "AI fixture first: surface={surface:?} key={started} stale_cancelled={cancelled} quick={quick} completed={first_done} reply={reply} displayed={quick_text} preset_mru={credited} quick_units={} expected_units={}",
            quick_units.len(), answer_units.len()
        ));
        if !quick_text || !complete_copy || !credited {
            let client = smoke::client_trace(&get(self.status));
            let server = worker.finish(false);
            Self::record_smoke(format_args!("AI fixture first diagnostics: client={}/{:?} server={}/{}/{:?}",
                client.stage, client.os_error, server.stage, server.state, server.os_error));
            return false;
        }
        let clipboard_copy = click_copy(self);
        let visible_line = |app: &Self| -> Option<String> {
            let units = get_units(app.text);
            let line = units.get(app.output_first_char()?..)?
                .split(|u| *u == 13 || *u == 10).next()?;
            Some(String::from_utf16_lossy(line))
        };
        let end = unsafe { GetWindowTextLengthW(self.text) }.max(0) as usize;
        send(self.text, EM_SETSEL, end, end as isize);
        send(self.text, EM_SCROLLCARET, 0, 0);
        let tail = self.output_at_bottom();
        let first = send(self.text, EM_GETFIRSTVISIBLELINE, 0, 0);
        send(self.text, EM_LINESCROLL, 0, 16 - first);
        let reading = visible_line(self).as_deref() == Some("回复第 16 行 🦊");
        let read_selection = selected_source;
        if read_selection {
            let Some(first) = self.output_first_char() else { return false; };
            let emoji = first + "回复第 16 行 ".encode_utf16().count();
            send(self.text, EM_SETSEL, emoji, (emoji + 2) as isize);
        }
        let (quick_start, quick_end) = edit_selection(self.text);

        let requests = self.next;
        let repeated = self.exercise_key(VK_RETURN, self.text, true) && self.view == View::Quick;
        let opened = repeated && self.exercise_key(VK_RETURN, self.text, false) && self.view == View::Answer;
        let same_position = opened && visible_line(self).as_deref() == Some("回复第 16 行 🦊");
        let output = get_units(self.text);
        let (start, end) = edit_selection(self.text);
        let selection_kept = output.strip_suffix(answer_units.as_slice()).is_some_and(|prefix| {
            let base = prefix.len();
            start as usize == base + quick_start as usize && end as usize == base + quick_end as usize
                && (!read_selection || output.get(start as usize..end as usize) == Some(&[0xd83e, 0xdd8a][..]))
        });
        let focus_kept = unsafe { GetFocus() == if read_selection { self.text } else { self.edit } };
        let full = opened && output.ends_with(&answer_units)
            && self.next == requests && self.busy.is_none() && focus_kept;
        Self::record_smoke(format_args!(
            "AI fixture expanded: surface={surface:?} clipboard={clipboard_copy:?} tail={tail} reading={reading} repeat_ignored={repeated} opened={opened} same_position={same_position} selection_kept={selection_kept} focus_kept={focus_kept} full={full}"
        ));
        if !(clipboard_copy.unwrap_or(true) && tail && reading && same_position && selection_kept && full) {
            return false;
        }
        if selected_source {
            let expanded_copy = click_copy(self);
            let server = worker.finish(true);
            let large = (45_000..=70_000).contains(&answer_units.len());
            let no_new_request = self.next == requests && self.busy.is_none();
            Self::record_smoke(format_args!(
                "AI selected long: units={} quick_copy={clipboard_copy:?} expanded_copy={expanded_copy:?} no_new_request={no_new_request} server={}/{}/{:?}",
                answer_units.len(), server.stage, server.state, server.os_error
            ));
            return large && expanded_copy.unwrap_or(true) && no_new_request && server.state == "served";
        }
        self.app_history.complete_action(Some((String::new(), plugins::SYSTEM_RESOURCE.into())), true);
        let history_before_followup = self.app_history.json();
        set(self.edit, smoke::CONTINUED);
        let sent = self.send_ai();
        let follow_up = sent.is_ok();
        let direct_generating = follow_up && self.assistant_reply_in_flight()
            && get(self.buttons[1]) == "回答生成中"
            && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[1]) == 0 };
        let finished = follow_up && self.pump_test_reply();
        let continued = finished && self.conv.last == smoke::SECOND && self.next == requests + 1;
        let complete_copy_ready = continued && get(self.buttons[1]) == "复制最近回答"
            && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[1]) != 0 };
        let status = sent.err().unwrap_or_else(|| get(self.status));
        let client = smoke::client_trace(&status);
        let server = worker.finish(continued);
        let verified_history = server.state == "served";
        Self::record_smoke(format_args!(
            "AI fixture follow-up: sent={follow_up} completed={finished} reply={continued} fixture_history={verified_history} direct_generating={direct_generating} complete_copy_ready={complete_copy_ready} client={}/{:?} server={}/{}/{:?} visible_bytes={}",
            client.stage, client.os_error, server.stage, server.state, server.os_error, self.conv.last.len()
        ));
        let no_followup_credit = self.app_history.json() == history_before_followup;
        let keyboard_choice = surface != Surface::Launcher
            || (continued && verified_history && self.exercise_preset_history_tab(root, &history_id));
        Self::record_smoke(format_args!("AI preset history: surface={surface:?} first={credited} followup_unchanged={no_followup_credit} keyboard_choice={keyboard_choice}"));
        continued && verified_history && no_followup_credit && keyboard_choice
            && direct_generating && complete_copy_ready
    }
    fn exercise_preset_history_tab(&mut self, root: &Path, history_id: &str) -> bool {
        use windows_sys::Win32::UI::{
            Controls::{LV_VIEW_DETAILS, LV_VIEW_ICON, LV_VIEW_TILE},
            Input::KeyboardAndMouse::VK_TAB,
        };
        const QUERY: &str = "QingDockPresetMruFixture";
        let Some(preset) = self.conv.preset.clone() else { return false; };
        let Ok((blocker, _)) = self.begin(Job::Script, String::new(), None) else { return false; };
        // Keep a worker-less job pending so Enter can reach the actual preset
        // branch without issuing a third request or looking up credentials.
        let presets = std::mem::replace(&mut self.settings.presets, vec![preset]);
        let registry = std::mem::replace(&mut self.registry, Registry::load(&self.settings, root, root));
        let layout = self.settings.result_layout;
        self.switch(View::Home);
        self.reveal();
        let key = |app: &mut Self, key: u16| {
            app.dispatch_native_message(&MSG {
                hwnd: unsafe { GetFocus() }, message: WM_KEYDOWN, wParam: key as usize,
                ..unsafe { std::mem::zeroed() }
            });
        };
        let ok = [ResultLayout::List, ResultLayout::Grouped].map(|layout| {
            self.settings.result_layout = layout;
            set(self.search, QUERY);
            self.render();
            self.focus();
            send(self.search, EM_SETSEL, 2, 6);
            let exact = |app: &Self| app.selected_row() == 0
                && matches!(app.items.as_slice(), [(_, Action::Registered(hit))]
                    if launcher_history::registered_key(hit) == Some((launcher_history::PRESET_HISTORY, history_id)));
            let guarded = |app: &Self| app.next == blocker && app.busy.as_ref().is_some_and(|job| job.id == blocker);
            let native = self.results.native_view();
            let native_ok = match layout {
                ResultLayout::List => native == LV_VIEW_DETAILS as isize,
                ResultLayout::Grouped => native == LV_VIEW_TILE as isize || native == LV_VIEW_ICON as isize,
            };
            if !exact(self) || !guarded(self) || !native_ok || self.results.mode() != layout
                || unsafe { GetFocus() != self.search }
            {
                Self::record_smoke(format_args!("AI preset keyboard: layout={layout:?} setup=false native_view={native} rows={}", self.items.len()));
                return false;
            }
            key(self, VK_RETURN);
            let implicit_blocked = self.view == View::Home && guarded(self)
                && get(self.status).contains("按 Tab");
            for _ in 0..8 {
                if unsafe { GetFocus() } == self.results.hwnd() { break; }
                key(self, VK_TAB);
            }
            let tab_to_result = unsafe { GetFocus() } == self.results.hwnd() && exact(self);
            let draft_kept = get(self.search) == QUERY && self.search_selection() == (2, 6);
            if tab_to_result && guarded(self) { key(self, VK_RETURN); }
            let dispatch_checked = self.view == View::Home && guarded(self)
                && get(self.status).contains("已有操作在运行");
            Self::record_smoke(format_args!("AI preset keyboard: layout={layout:?} implicit_blocked={implicit_blocked} tab_to_result={tab_to_result} draft_kept={draft_kept} dispatch_checked={dispatch_checked}"));
            implicit_blocked && tab_to_result && draft_kept && dispatch_checked
        }).into_iter().all(|passed| passed);
        self.busy = None;
        self.settings.result_layout = layout;
        self.settings.presets = presets;
        self.registry = registry;
        self.switch(View::Answer);
        ok
    }
    fn exercise_failed_ai_navigation(&mut self) -> bool {
        let Some(preset) = self.conv.preset.clone() else { return false; };
        // Leave the preceding fixture's live editor before resetting its conversation.
        if self.view == View::Answer { self.switch(View::Home); }
        self.conv.clear_for(preset);
        let prompt = "合成测试提问";
        let partial = "已收到的部分正文";
        let prior_question = "上一次已完成的提问";
        let prior_answer = "上一次已完成的回答";
        self.conv.received(prior_question.into(), prior_answer.into());
        let transcript_prefix = format!("输入：{prior_question}\n回答：{prior_answer}\n\n输入：{prompt}\n回答：\n");
        let prefix_units = lines(&transcript_prefix).encode_utf16().count() as u32;
        self.conv.text = transcript_prefix;
        self.conv.last = prior_answer.into();
        self.switch(View::Quick);
        let Ok((quick_id, stop)) = self.begin(Job::Assistant, prompt.into(), None) else { return false; };
        let history_before_cancel = self.app_history.json();
        let Some(credit) = self.conv.preset.as_ref().and_then(|p| p.history_id.clone()) else { return false; };
        let credit = (launcher_history::PRESET_HISTORY.into(), credit);
        self.busy.as_mut().unwrap().launcher_use = Some(credit.clone());
        self.conv.begin_answer();
        self.refresh_output(true);
        let hwnd = self.h;
        let hosted = std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        let wake = |message| MSG { hwnd, message, ..unsafe { std::mem::zeroed() } };
        let (first_chunk, queued_chunk) = partial.split_at("已收到的部分".len());
        if self.bridge.tx.send(Worker::Chunk(quick_id, first_chunk.into())).is_err() { return false; }
        self.dispatch_native_message(&wake(WORK_MSG));
        let generating = get(self.buttons[1]) == "回答生成中"
            && self.event(Event::Command(COPY, 0)).is_err()
            && self.event(Event::Command(SESSION, 0)).is_err()
            && unsafe { IsWindowVisible(self.buttons[4]) == 0 };
        self.flush_output();
        send(self.text, EM_SETSEL, 1, 4);
        if self.bridge.tx.send(Worker::Chunk(quick_id, queued_chunk.into())).is_err() { return false; }
        self.dispatch_native_message(&wake(WORK_MSG));
        let pending_frame = self.output_pending && get(self.text) == first_chunk;
        self.dispatch_native_message(&MSG {
            hwnd: self.text, message: WM_KEYDOWN, wParam: VK_RETURN as usize, lParam: 1,
            ..unsafe { std::mem::zeroed() }
        });
        let expanded_stream = self.view == View::Answer;
        self.flush_output();
        let kept_stream = expanded_stream && self.next == quick_id
            && self.busy.as_ref().is_some_and(|job| job.id == quick_id) && !stop.load(Ordering::Relaxed)
            && get(self.text).ends_with(partial)
            && edit_selection(self.text) == (prefix_units + 1, prefix_units + 4)
            && unsafe { GetFocus() == self.text };
        let answer_generating = get(self.buttons[1]) == "回答生成中"
            && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[1]) == 0 };
        let earlier_editor = get(self.edit);
        let earlier_draft = self.conv.draft.clone();
        let draft = "尚未发送的草稿";
        set(self.edit, draft);
        let (click_blocked, command_blocked, native_selection_copy) = if hosted && kept_stream {
            let before = host_clipboard::launcher_clipboard_sequence();
            send(self.buttons[1], BM_CLICK, 0, 0);
            self.dispatch_native_message(&wake(WM_NULL));
            let click = host_clipboard::launcher_clipboard_sequence() == before;
            // Exercise the whole-answer command independently of the disabled button.
            send(self.h, WM_COMMAND, COPY as usize, 0);
            self.dispatch_native_message(&wake(WM_NULL));
            let command = host_clipboard::launcher_clipboard_sequence() == before
                && get(self.status) == ANSWER_COPY_PENDING;
            // This is the ordinary read-only Edit WM_COPY path behind Ctrl+C,
            // not the application's whole-answer command.
            send(self.text, WM_COPY, 0, 0);
            let current = host_clipboard::launcher_clipboard_sequence();
            let selected: Vec<_> = partial.encode_utf16().skip(1).take(3).collect();
            let native = current != before && matches!(host_clipboard::read_launcher_clipboard(current, true),
                Some(LauncherClipboard::Text(units)) if units == selected);
            (Some(click), Some(command), Some(native))
        } else { (None, None, None) };
        let reading_kept = get(self.edit) == draft && self.conv.draft == earlier_draft
            && edit_selection(self.text) == (prefix_units + 1, prefix_units + 4)
            && unsafe { GetFocus() == self.text } && self.next == quick_id;
        // Restore pre-existing fixture state; its cancellation check below
        // expects an empty live draft so it can verify restore-on-cancel.
        set(self.edit, &earlier_editor);
        self.conv.draft = earlier_draft;
        Self::record_smoke(format_args!(
            "AI expansion during stream: pending_frame={pending_frame} opened={expanded_stream} kept_selection_and_job={kept_stream}"
        ));
        // Queue a successful receipt, then deliver the user's cancel command
        // before delivering the worker wake to the actual message dispatcher.
        if self.bridge.tx.send(Worker::Done(quick_id, Ok(partial.into()), true)).is_err() { return false; }
        send(self.buttons[3], BM_CLICK, 0, 0);
        self.dispatch_native_message(&wake(WM_NULL));
        let cancel_seen = stop.load(Ordering::Relaxed) && get(self.status).contains("正在取消");
        let cancel_pending_locked = self.assistant_reply_in_flight() && get(self.buttons[1]) == "回答生成中"
            && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[1]) == 0 };
        self.switch(View::Quick);
        self.dispatch_native_message(&wake(WORK_MSG));
        let cancelled = cancel_seen && self.conv.incomplete() && get(self.status).contains("已取消")
            && self.app_history.json() == history_before_cancel;
        let partial_copy = get(self.buttons[1]) == "复制已收到内容"
            && self.quick_copy_text(false) == Ok(partial)
            && self.event(Event::Command(SESSION, 0)).is_err()
            && unsafe { IsWindowVisible(self.h) != 0 && IsWindowVisible(self.buttons[4]) == 0 };
        let partial_visible = get(self.text).contains(partial) && get(self.text).contains("未完成")
            && get(self.buttons[0]) == "编辑后重试" && self.conv.last == partial;
        let clipboard_copy = if cancelled && partial_copy && hosted {
            let before = host_clipboard::launcher_clipboard_sequence();
            send(self.buttons[1], BM_CLICK, 0, 0);
            self.dispatch_native_message(&wake(WM_NULL));
            let current = host_clipboard::launcher_clipboard_sequence();
            Some(current != before && get(self.status).contains("已复制收到的部分")
                && get(self.status).contains("已取消")
                && matches!(host_clipboard::read_launcher_clipboard(current, true),
                    Some(LauncherClipboard::Text(units)) if units == partial.encode_utf16().collect::<Vec<_>>()))
        } else {
            None
        };
        self.switch(View::Home);
        self.status("另一个页面的提示。");
        self.switch(View::Quick);
        let reopened_reason = get(self.status).contains("已取消") && get(self.text).contains(partial);
        send(self.text, EM_SETSEL, 1, 4);
        let manual = self.exercise_key(VK_RETURN, self.text, false) && self.view == View::Answer
            && get(self.edit) == prompt && self.busy.is_none() && self.next == quick_id
            && edit_selection(self.text) == (prefix_units + 1, prefix_units + 4)
            && unsafe { GetFocus() == self.edit }
            && get(self.text).contains("未完成") && get(self.status).contains("已取消")
            && get(self.buttons[1]) == "复制部分"
            && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[1]) != 0 };
        let answer_partial_copy = if hosted && manual {
            let before = host_clipboard::launcher_clipboard_sequence();
            send(self.buttons[1], BM_CLICK, 0, 0);
            self.dispatch_native_message(&wake(WM_NULL));
            let current = host_clipboard::launcher_clipboard_sequence();
            Some(current != before && native::smoke_copied_answer_matches(self.h, current, partial)
                && get(self.status).contains("已复制收到的部分") && get(self.status).contains("已取消"))
        } else { None };
        let retry = self.conv.request("新问题");
        let history = retry.iter().any(|turn| turn.role == "assistant" && turn.content == prior_answer)
            && retry.last().is_some_and(|turn| turn.role == "user" && turn.content == "新问题")
            && !retry.iter().any(|turn| turn.content == prompt || turn.content == partial);
        let Ok((hidden_id, _)) = self.begin(Job::Assistant, "切页前发送的原文".into(), None) else { return false; };
        self.conv.begin_answer();
        self.conv.draft.clear();
        set(self.edit, "");
        self.switch(View::Home);
        self.busy.as_mut().unwrap().launcher_use = Some(credit.clone());
        self.bridge.send(Worker::Done(quick_id, Ok("旧回执".into()), true));
        self.workers();
        let late_ignored = self.busy.as_ref().is_some_and(|job| job.id == hidden_id)
            && self.app_history.json() == history_before_cancel;
        self.bridge.send(Worker::Done(hidden_id, Err(network::http_failure(429, Some(17))), false));
        self.workers();
        let visible_quota = get(self.status).contains("用量限制") && self.busy.is_none()
            && self.app_history.json() == history_before_cancel;
        self.switch(View::Answer);
        let hidden_restored = visible_quota && get(self.edit) == "切页前发送的原文" && self.conv.last.is_empty()
            && get(self.text).contains("本次未生成正文") && get(self.status).contains("用量限制")
            && get(self.buttons[1]) == "无正文可复制"
            && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[1]) == 0 };
        self.switch(View::Quick);
        let no_copy = get(self.buttons[1]) == "无正文可复制"
            && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[1]) == 0 }
            && self.event(Event::Command(COPY, 0)).is_err()
            && self.event(Event::Command(SESSION, 0)).is_err();
        self.switch(View::Answer);
        let Ok((draft_id, _)) = self.begin(Job::Assistant, "不应覆盖新的输入".into(), None) else { return false; };
        self.conv.begin_answer();
        self.conv.draft.clear();
        set(self.edit, "更新的草稿");
        self.busy.as_mut().unwrap().launcher_use = Some(credit);
        let wire = br#"{"choices":[{"message":{"content":"partial"},"finish_reason":"length"}]}"#;
        let result = core::decode_reply_with_completion(&wire[..], false, |_| Ok(())).map(|reply| reply.text);
        self.bridge.send(Worker::Done(draft_id, result, false));
        self.workers();
        let newer_kept = get(self.edit) == "更新的草稿" && self.conv.draft == "更新的草稿";
        let truncated_uncredited = self.conv.incomplete() && get(self.status).contains("输出上限")
            && self.app_history.json() == history_before_cancel;
        Self::record_smoke(format_args!("AI preset rejected receipts: late_ignored={late_ignored} failed_uncredited={visible_quota} truncated_uncredited={truncated_uncredited}"));
        Self::record_smoke(format_args!("AI recovery: queued_success_cancelled={cancelled} partial_visible={partial_visible} clipboard={clipboard_copy:?} reopened_reason={reopened_reason} manual_retry={manual} history={history} hidden_restored={hidden_restored} newer_draft_kept={newer_kept}"));
        Self::record_smoke(format_args!("quick copy: generating_blocked={generating} partial_safe={partial_copy} empty_blocked={no_copy}"));
        Self::record_smoke(format_args!(
            "answer copy: generating_disabled={answer_generating} click_blocked={click_blocked:?} command_blocked={command_blocked:?} native_selection_copy={native_selection_copy:?} draft_focus_selection_kept={reading_kept} cancel_pending_locked={cancel_pending_locked} canceled_partial_copy={answer_partial_copy:?}"
        ));
        pending_frame && kept_stream && cancelled && partial_visible && reopened_reason && manual && history
            && late_ignored && truncated_uncredited && hidden_restored && newer_kept && generating && partial_copy && no_copy
            && clipboard_copy.unwrap_or(true) && answer_generating && reading_kept && cancel_pending_locked
            && (!hosted || [click_blocked, command_blocked, native_selection_copy, answer_partial_copy]
                .into_iter().all(|result| result == Some(true)))
    }
    fn exercise_config_conflict(&mut self) -> bool {
        let root = std::env::temp_dir().join(format!("QingDock config fixture {}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let old_cfg = std::mem::replace(&mut self.config, root.join("config.json"));
        let old_revision = self.config_revision.take();
        let ok = (|| {
            let baseline = serde_json::to_string(&self.settings).ok()?;
            std::fs::write(&self.config, &baseline).ok()?;
            self.config_revision = Some(ConfigRevision::File(baseline.clone()));
            let unchanged = self.ensure_config_revision().is_ok();
            self.graphical_settings().ok()?;
            let mut external = self.settings.clone();
            external.target_language = "ja-JP".into();
            if external.target_language == self.settings.target_language {
                external.target_language = "en-US".into();
            }
            let external = serde_json::to_string(&external).ok()?;
            std::fs::write(&self.config, &external).ok()?;
            self.settings_panel.as_ref()?.stage_config_save_fixture();
            self.process_settings_outcome();
            let blocked = self.settings_panel.as_ref()?.config_fixture_preserved(SETTINGS_FILE_CONFLICT)
                && std::fs::read_to_string(&self.config).ok()? == external;
            self.reload(true);
            let reload_blocked = self.settings_panel.as_ref()?.config_fixture_preserved(SETTINGS_RELOAD_DRAFT)
                && self.view == View::Settings
                && serde_json::to_string(&self.settings).ok()? == baseline;
            Self::record_smoke(format_args!("external config edit: unchanged_accepted={unchanged} disk_preserved={blocked} open_draft_protected={reload_blocked}"));
            Some(unchanged && blocked && reload_blocked)
        })().unwrap_or(false);
        self.settings_panel = None;
        self.config = old_cfg;
        self.config_revision = old_revision;
        self.switch(View::Home);
        let _ = std::fs::remove_dir_all(root);
        ok
    }
    fn exercise_sys_shortcut_precedence(&mut self) -> bool {
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }

        if !self.test || self.busy.is_some() { return false; }
        let root = std::env::temp_dir().join(format!("QingDock-SysFixture-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let exe = std::mem::replace(&mut self.exe, root.clone());
        let revision = self.config_revision.take();
        let settings = std::mem::take(&mut self.settings);
        let registry = std::mem::take(&mut self.registry);
        let pins = std::mem::take(&mut self.pins);
        let hotkeys = std::mem::take(&mut self.hotkeys);
        let history = std::mem::take(&mut self.app_history);
        let history_dirty = self.launcher_history_dirty;
        let log = std::mem::take(&mut self.log);
        let process = self.process_output.take();

        let result = (|| -> Option<bool> {
            self.settings.launcher_hotkey = "Ctrl+Alt+Shift+F20".into();
            self.settings.selection_hotkey = "Ctrl+Alt+Shift+F21".into();
            self.settings.mouse_side_button = "Off".into();
            self.settings.auto_translate = false;
            let initial = serde_json::to_string(&self.settings).ok()?;
            std::fs::write(&self.config, &initial).ok()?;
            self.config_revision = Some(ConfigRevision::File(initial.clone()));
            // Use an owned script that only reports the process environment value.
            // The matched text is never interpreted as PowerShell source or arguments.
            let command_path = root.join("fixture script.ps1");
            std::fs::write(&command_path, concat!(
                "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\r\n",
                "[Console]::Write('INPUT=[' + [Environment]::GetEnvironmentVariable('QINGDOCK_INPUT') + ']')\r\n",
            )).ok()?;
            self.refresh_registry();

            let jobs = self.next;
            self.open_builtin_settings_fixture(SettingsArea::Shortcuts)?;
            self.settings_panel.as_ref()?.stage_sys_shortcut_create_fixture();
            self.process_settings_outcome();
            let default_consent = self.settings_panel.as_ref()?.sys_shortcut_default_consent_fixture();
            if !default_consent {
                Self::record_smoke(format_args!("shortcut setup: input opt-in or confirmation default is wrong"));
                return Some(false);
            }
            self.settings_panel.as_ref()?.stage_sys_shortcut_fixture("fixture.txt");
            self.settings_panel.as_ref()?.save_sys_shortcut_fixture();
            self.process_settings_outcome();
            let invalid = self.settings_panel.as_ref()?.sys_shortcut_invalid_path_fixture()
                && std::fs::read_to_string(&self.config).ok()? == initial;

            self.settings_panel.as_ref()?.stage_sys_shortcut_fixture(&format!("\"{}\"", command_path.display()));
            self.settings_panel.as_ref()?.enable_sys_shortcut_url_fixture();
            let history_before = self.app_history.json().ok()?;
            let draft_match_preview = self.settings_panel.as_mut()?.exercise_shortcut_match_preview();
            let preview_idle = self.busy.is_none() && self.next == jobs
                && self.app_history.json().ok()? == history_before
                && !root.join("app-history.json").exists()
                && std::fs::read_to_string(&self.config).ok()? == initial;
            Self::record_smoke(format_args!("shortcut draft match preview={draft_match_preview} no_run_history_or_save={preview_idle}"));
            if !draft_match_preview || !preview_idle { return Some(false); }

            self.settings_panel.as_ref()?.save_sys_shortcut_fixture();
            self.process_settings_outcome();
            let saved_revision = ConfigRevision::read(&self.config).ok()?;
            let saved_settings = saved_revision.settings().ok()?;
            let saved_row = saved_settings.shortcuts.iter().position(|s| {
                s.keyword == "SyS" && Path::new(&s.path) == command_path.as_path()
                    && s.use_input && s.confirm
            });
            let saved = self.view == View::Plugins && self.builtin_settings_area().is_none()
                && self.config_revision.as_ref() == Some(&saved_revision) && saved_row.is_some();
            if !saved { return Some(false); }
            let saved_row = saved_row?;

            self.settings = saved_settings;
            self.refresh_registry();
            self.open_builtin_settings_fixture(SettingsArea::Shortcuts)?;
            let requested = self.settings_panel.as_ref()?.select_shortcut_history_row_fixture(saved_row);
            self.process_settings_outcome();
            let binding = self.settings_panel.as_ref()?.reopened_sys_shortcut_fixture(saved_row, &command_path);
            self.return_to_plugins(false);
            let reopened = requested && binding.is_ok();
            Self::record_smoke(format_args!(
                "shortcut setup: reopened_binding={reopened} row_requested={requested} fields={binding:?}"
            ));
            if !reopened { return Some(false); }
            self.switch(View::Home);

            self.pins.toggle(Surface::Launcher, plugins::SYSTEM_RESOURCE);
            self.reveal_launcher();
            let mut wake: MSG = unsafe { std::mem::zeroed() };
            wake.hwnd = self.h;
            wake.message = WM_NULL;
            set(self.search, "");
            self.dispatch_native_message(&wake);
            let empty_home = self.items.iter().all(|(_, a)| matches!(a, Action::App(_)));
            let has_input = |app: &Self, expected| app.items.iter().any(|(_, action)| {
                matches!(action, Action::Registered(hit) if hit.input == expected
                    && matches!(&hit.run, Run::Shortcut(s) if s.keyword == "SyS" && s.use_input))
            });
            let cases = [("票据：中文 样例", "中文 样例"), ("https://example.invalid/fixture", "https://example.invalid/fixture")];
            let home_rules = cases.iter().all(|&(query, expected)| {
                set(self.search, query);
                self.dispatch_native_message(&wake);
                has_input(self, expected)
            });
            set(self.search, "SYS tail");
            self.dispatch_native_message(&wake);
            let overridden = matches!(self.items.get(self.selected_row().max(0) as usize),
                Some((_, Action::Registered(m))) if m.input == "tail"
                    && matches!(&m.run, Run::Shortcut(s) if s.keyword == "SyS" && s.confirm))
                && self.items.iter().all(|(_, a)| !matches!(a, Action::Registered(m) if m.id == plugins::SYSTEM_RESOURCE))
                && self.system_preview.is_none() && !self.preview_shown
                && unsafe { IsWindowVisible(self.preview_open) == 0 };
            if !overridden || unsafe { GetForegroundWindow() != self.h || GetFocus() != self.search } {
                return Some(false);
            }

            let confirm = |app: &mut Self, choice| {
                let target = match app.view {
                    View::Home => app.search,
                    View::Pick => app.active_results(),
                    _ => return false,
                };
                if target.is_null() || unsafe {
                    GetForegroundWindow() != app.h || GetFocus() != target || IsWindowVisible(target) == 0
                } {
                    return false;
                }
                let message = MSG {
                    hwnd: target, message: WM_KEYDOWN, wParam: VK_RETURN as usize,
                    ..unsafe { std::mem::zeroed() }
                };
                OWNED_ACTION_SMOKE.set(Some(OwnedActionSmokeDialog {
                    title: "确认执行", choice, invalidate: false, replied: false,
                }));
                let timer = unsafe { SetTimer(app.h, OWNED_ACTION_SMOKE_TIMER, 25, Some(answer_owned_smoke_dialog)) };
                if timer != 0 {
                    app.dispatch_native_message(&message);
                    unsafe { KillTimer(app.h, OWNED_ACTION_SMOKE_TIMER); }
                }
                OWNED_ACTION_SMOKE.take().is_some_and(|f| f.replied)
            };
            let canceled = confirm(self, IDCANCEL) && self.view == View::Home
                && self.busy.is_none() && self.next == jobs && self.app_history.json().ok()? == history_before;

            self.capture_done(Ok(String::new()));
            let panel_core = self.items.iter().any(|(_, a)|
                matches!(a, Action::Registered(m) if m.id == plugins::SYSTEM_RESOURCE));
            self.capture_done(Ok("synthetic selection".into()));
            let panel_text_filtered = self.items.iter().all(|(_, a)|
                !matches!(a, Action::Registered(m) if m.id == plugins::SYSTEM_RESOURCE
                    || matches!(&m.run, Run::Shortcut(s) if s.keyword == "SyS")));
            let panel_rules = cases.iter().all(|&(query, expected)| {
                self.capture_done(Ok(query.into()));
                has_input(self, expected) && unsafe { IsWindowVisible(self.edit) == 0 }
            });

            let run_confirmed = |app: &mut Self, surface, query: &str, payload: &str| {
                if app.busy.is_some() { return false; }
                match surface {
                    Surface::Launcher => {
                        app.switch(View::Home);
                        app.reveal();
                        set(app.search, query);
                        app.dispatch_native_message(&wake);
                    }
                    Surface::Selection => app.capture_done(Ok(query.to_owned())),
                }
                let row = app.items.iter().position(|(_, action)| {
                    matches!(action, Action::Registered(hit) if hit.surface == surface && hit.input == payload
                        && matches!(&hit.run, Run::Shortcut(s) if s.keyword == "SyS" && s.use_input
                            && s.confirm && Path::new(&s.path) == command_path.as_path()))
                });
                let Some(row) = row else {
                    Self::record_smoke(format_args!("shortcut setup run: surface={surface:?} matched=false"));
                    return false;
                };
                app.select_row(row);
                let before = app.next;
                let accepted = confirm(app, IDOK);
                let started = app.view == View::Log && app.next == before + 1;
                let completed = app.pump_test_reply();
                if !completed {
                    if let Some(job) = &app.busy { job.cancel.store(true, Ordering::Relaxed); }
                    let _ = app.pump_test_reply();
                }
                let expected = format!("退出码：0\n\nINPUT=[{payload}]");
                let exact_output = completed && started && app.view == View::Log
                    && app.current_process_output().is_some_and(|output| output.text == expected)
                    && get(app.text) == lines(&expected);
                Self::record_smoke(format_args!(
                    "shortcut setup run: surface={surface:?} matched=true accepted={accepted} started_once={started} completed={completed} exact_output={exact_output}"
                ));
                accepted && started && completed && exact_output
            };
            let ran_home = run_confirmed(self, Surface::Launcher, "票据：中文 样例", "中文 样例");
            let ran_panel = run_confirmed(self, Surface::Selection, "票据：面板 样例", "面板 样例");

            send(self.h, WM_COMMAND, NAV_PLUGINS as usize, 0);
            self.dispatch_native_message(&wake);
            if self.view != View::Plugins { return Some(false); }
            let row = self.items.iter().position(|(_, a)| matches!(a, Action::PluginToggle(id) if id == plugins::SHORTCUTS))?;
            self.select_row(row);
            send(self.buttons[0], BM_CLICK, 0, 0);
            self.dispatch_native_message(&wake);
            send(self.nav[0], BM_CLICK, 0, 0);
            self.dispatch_native_message(&wake);
            set(self.search, "sys tail");
            self.dispatch_native_message(&wake);
            let restored = self.view == View::Home && !self.registry.enabled(plugins::SHORTCUTS)
                && matches!(self.items.first(), Some((_, Action::Registered(m))) if m.id == plugins::SYSTEM_RESOURCE);

            Self::record_smoke(format_args!(
                "sys precedence: invalid_path_kept_config={invalid} settings_saved={saved} empty_home_recent_only={empty_home} selected_shortcut_even_with_core_pinned={overridden} enter_confirm_canceled_without_job={canceled} empty_panel_core={panel_core} text_panel_filtered={panel_text_filtered} disabled_restored_core={restored}"
            ));
            Self::record_smoke(format_args!(
                "shortcut setup: default_consent={default_consent} quoted_path_saved={saved} home_rules={home_rules} panel_rules={panel_rules}"
            ));
            Some(invalid && saved && empty_home && overridden && canceled && panel_core && panel_text_filtered
                && restored && home_rules && panel_rules && ran_home && ran_panel)
        })().unwrap_or(false);

        self.hotkeys.clear(self.h);
        self.hotkeys = hotkeys;
        self.settings_panel = None;
        self.config = config;
        self.exe = exe;
        self.config_revision = revision;
        self.settings = settings;
        self.registry = registry;
        self.pins = pins;
        self.app_history = history;
        self.log = log;
        self.process_output = process;
        set(self.search, "");
        self.switch(View::Home);
        self.launcher_history_dirty = history_dirty;
        let _ = std::fs::remove_dir_all(root);
        result
    }

    fn exercise_shortcut_history(&mut self) -> bool {
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        if self.busy.is_some() {
            Self::record_smoke(format_args!("shortcut history: fixture entered with an active job"));
            return false;
        }
        let root = std::env::temp_dir().join(format!("QingDock-ShortcutHistory-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() {
            Self::record_smoke(format_args!("shortcut history: fixture directory creation failed"));
            return false;
        }
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let exe = std::mem::replace(&mut self.exe, root.clone());
        let revision = self.config_revision.take();
        let settings = std::mem::take(&mut self.settings);
        let registry = std::mem::take(&mut self.registry);
        let process = self.process_output.take();
        let history = std::mem::take(&mut self.app_history);
        let conversation = std::mem::take(&mut self.conv);
        let apps = std::mem::take(&mut self.apps);
        let hotkeys = std::mem::take(&mut self.hotkeys);
        let fixture_app = root.join("fresh.lnk");
        self.apps.push(IndexedApp {
            label: "fresh".into(), path: fixture_app.clone(), search: SearchKey::new("fresh"),
        });

        let mut stage = "initialize";
        let result = (|| -> Option<bool> {
            const DUP: &str = "11111111111111111111111111111111";
            const KEEP: &str = "22222222222222222222222222222222";
            let initial = r#"{
                "LauncherHotkey":"Ctrl+Alt+Shift+F20","SelectionHotkey":"Ctrl+Alt+Shift+F21",
                "MouseSideButton":"Off","AutoTranslate":false,
                "Providers":[{"Id":"local","Url":"http://127.0.0.1:1/v1/chat/completions","Model":"fixture"}],
                "Presets":[{"Name":"Legacy fixture preset","Keyword":"legacy-ai","Provider":"local"}],
                "Shortcuts":[
                    {"Name":"Synthetic","Keyword":"fresh-old","Path":"fixture.exe"},
                    {"Name":"Duplicate A","Keyword":"dup-a","Path":"fixture.exe","HistoryId":"11111111111111111111111111111111"},
                    {"Name":"Duplicate B","Keyword":"dup-b","Path":"fixture.exe","HistoryId":"11111111111111111111111111111111"},
                    {"Name":"Non-string","Keyword":"opaque","Path":"fixture.exe","HistoryId":false},
                    {"Name":"Unique","Keyword":"unique","Path":"fixture.exe","HistoryId":"22222222222222222222222222222222"}
                ]
            }"#;
            std::fs::write(&self.config, initial).ok()?;
            // These bytes cannot be executed even if the receipt interception regresses.
            std::fs::write(root.join("fixture.exe"), b"not an executable").ok()?;
            let reload = |app: &mut App| -> Option<()> {
                let revision = ConfigRevision::read(&app.config).ok()?;
                app.settings = revision.settings().ok()?;
                app.config_revision = Some(revision);
                app.refresh_registry();
                Some(())
            };
            let dispatch = |app: &mut App, message, w_param, hwnd| {
                app.dispatch_native_message(&MSG { hwnd, message, wParam: w_param, ..unsafe { std::mem::zeroed() } });
            };
            let edit = |app: &mut App, text: &str| {
                app.switch(View::Home);
                app.reveal();
                set(app.search, text);
                dispatch(app, WM_NULL, 0, app.h);
            };
            let save = |app: &mut App, row, keyword: &str| -> Option<()> {
                app.open_builtin_settings_fixture(SettingsArea::Shortcuts)?;
                if !app.settings_panel.as_ref()?.select_shortcut_history_row_fixture(row) {
                    Self::record_smoke(format_args!("shortcut history: settings category was not applied"));
                    return None;
                }
                app.process_settings_outcome();
                if !app.settings_panel.as_ref()?.stage_shortcut_history_save_fixture(row, keyword) {
                    Self::record_smoke(format_args!("shortcut history: settings row was not applied"));
                    return None;
                }
                app.process_settings_outcome();
                let published = app.builtin_settings_area().is_none() && app.view == View::Plugins;
                let edited_row = app.settings.shortcuts.get(row).is_some_and(|shortcut| shortcut.keyword == keyword);
                Self::record_smoke(format_args!("shortcut history: settings save row={row} published={published} edited_row={edited_row}"));
                (published && edited_row).then_some(())
            };
            let save_anywhere = |app: &mut App, bind_connection| -> Option<String> {
                app.open_builtin_settings_fixture(SettingsArea::Anywhere)?;
                let mut endpoint = String::new();
                if bind_connection {
                    let staged = app.settings_panel.as_mut()?.stage_connection_picker_fixture();
                    Self::record_smoke(format_args!("Anywhere provider picker and catalog: staged={:?}",
                        staged.as_ref().map(|_| ())));
                    endpoint = staged.ok()?;
                }
                if !app.settings_panel.as_ref()?.save_preset_history_fixture() {
                    return None;
                }
                app.process_settings_outcome();
                (app.builtin_settings_area().is_none() && app.view == View::Plugins).then_some(endpoint)
            };
            let start = |app: &mut App, keyword: &str, panel: bool, choice| -> Option<Option<u64>> {
                if panel {
                    app.capture_done(Ok("synthetic selection".into()));
                } else {
                    edit(app, keyword);
                }
                let row = app.items.iter().position(|(_, action)| {
                    matches!(action, Action::Registered(hit) if matches!(&hit.run, Run::Shortcut(s) if s.keyword == keyword))
                })?;
                app.select_row(row);
                let before = app.next;
                OWNED_ACTION_SMOKE.set(Some(OwnedActionSmokeDialog { title: "确认执行", choice, invalidate: false, replied: false }));
                let timer = unsafe { SetTimer(app.h, OWNED_ACTION_SMOKE_TIMER, 25, Some(answer_owned_smoke_dialog)) };
                if timer == 0 {
                    OWNED_ACTION_SMOKE.take();
                    return None;
                }
                SHORTCUT_HISTORY_SMOKE.set(true);
                if panel {
                    dispatch(app, WM_COMMAND, DO as usize, app.h);
                } else {
                    dispatch(app, WM_KEYDOWN, VK_RETURN as usize, app.search);
                }
                SHORTCUT_HISTORY_SMOKE.set(false);
                unsafe { KillTimer(app.h, OWNED_ACTION_SMOKE_TIMER); }
                if !OWNED_ACTION_SMOKE.take()?.replied { return None; }
                if choice == IDCANCEL {
                    (before == app.next && app.busy.is_none()).then_some(None)
                } else {
                    app.busy.as_ref().filter(|job| job.id > before).map(|job| Some(job.id))
                }
            };
            let receipt = |app: &mut App, id, result: Res<String>| -> Option<()> {
                app.bridge.tx.send(Worker::Done(id, result, false)).ok()?;
                dispatch(app, WORK_MSG, 0, app.h);
                Some(())
            };
            let preset_receipt = |app: &mut App| -> Option<Option<RegisteredId>> {
                edit(app, "legacy-ai fixture input");
                let row = app.items.iter().position(|(_, action)|
                    matches!(action, Action::Registered(hit)
                        if hit.id == "qingdock.anywhere/legacy-ai" && hit.input == "fixture input"
                            && matches!(&hit.run, Run::Preset(preset) if preset.web_url.is_none())))?;
                let (_, Action::Registered(hit)) = &app.items[row] else { return None; };
                let credit = app.registered_launcher_use(hit);
                let input = hit.input.clone();
                app.select_row(row);
                // Enter reaches the real API preset branch; a worker-less job
                // blocks transport. Deliver a completed reply for that job.
                let (id, _) = app.begin(Job::Assistant, input, None).ok()?;
                dispatch(app, WM_KEYDOWN, VK_RETURN as usize, app.search);
                if app.next != id || app.view != View::Home
                    || !get(app.status).contains("已有操作在运行") { return None; }
                let job = app.busy.as_mut().filter(|job| job.id == id)?;
                job.launcher_use = credit.clone();
                let previous = app.conv.request("fixture follow-up").len();
                let wire = br#"{"choices":[{"message":{"content":"fixture answer"},"finish_reason":"stop"}]}"#;
                let answer = core::decode_reply_with_completion(&wire[..], false, |_| Ok(())).ok()?;
                if !answer.complete_for_history { return None; }
                app.bridge.tx.send(Worker::Done(id, Ok(answer.text), answer.complete_for_history)).ok()?;
                dispatch(app, WORK_MSG, 0, app.h);
                let transcript = app.conv.request("fixture follow-up");
                let completed = transcript.len() == previous + 2
                    && transcript.iter().rev().nth(1).is_some_and(|turn|
                        turn.role == "assistant" && turn.content == "fixture answer");
                (app.busy.is_none() && completed).then_some(credit)
            };
            reload(self)?;
            edit(self, "fresh-old");
            let untouched = std::fs::read_to_string(&self.config).ok()? == initial
                && !self.registry.shortcut_history_eligible(DUP)
                && self.registry.shortcut_history_eligible(KEEP)
                && !root.join("app-history.json").exists();
            stage = "cancel confirmation";
            let canceled = start(self, "fresh-old", false, IDCANCEL)?.is_none();

            stage = "legacy API preset";
            let before_save = self.app_history.json().ok()?;
            let legacy_uncredited = preset_receipt(self)?.is_none()
                && self.settings.presets[0].history_id.is_none()
                && self.app_history.json().ok()? == before_save
                && std::fs::read_to_string(&self.config).ok()? == initial;

            stage = "save and reload first identity";
            save(self, 0, "fresh-command")?;
            reload(self)?;
            let untouched_by_shortcut_save = self.settings.presets[0].history_id.is_none();
            stage = "first scoped Anywhere save";
            let fixture_endpoint = save_anywhere(self, true)?;
            reload(self)?;
            let bound = self.settings.presets[0].provider.as_deref() == Some("picker-fixture")
                && self.settings.provider("picker-fixture").is_ok_and(|provider| {
                    provider.url == fixture_endpoint && provider.model == "fixture/exact-model"
                });
            self.open_builtin_settings_fixture(SettingsArea::Anywhere)?;
            let picker_reopened = self.settings_panel.as_ref()?.provider_picker_fixture_is("picker-fixture");
            self.return_to_plugins(false);
            Self::record_smoke(format_args!("Anywhere provider picker: disk_binding={bound} reopened={picker_reopened}"));
            let first_preset = self.settings.presets[0].history_id.clone()?;
            let preset_key = (launcher_history::PRESET_HISTORY, first_preset.as_str());
            let save_only = bound && picker_reopened && untouched_by_shortcut_save
                && core::valid_shortcut_history_id(&first_preset)
                && self.app_history.json().ok()? == before_save
                && self.app_history.order().action(preset_key).is_none();
            stage = "first completed API preset reply after save";
            let credited_preset = preset_receipt(self)?.as_ref().map(|(plugin, id)| (plugin.as_str(), id.as_str()))
                == Some(preset_key) && self.app_history.order().action(preset_key) == Some(0);
            let first = self.settings.shortcuts[0].history_id.clone()?;
            let counts = self.settings.shortcut_history_id_counts();
            let repaired = counts.len() == 5 && counts.get(KEEP) == Some(&1) && !counts.contains_key(DUP);
            let key = (plugins::SHORTCUTS, first.as_str());
            let before = self.app_history.json().ok()?;
            stage = "launcher failure and wrong receipt";
            let error = start(self, "fresh-command", false, IDOK)??;
            receipt(self, error.wrapping_add(1), Ok("wrong job".into()))?;
            let wrong_id = self.busy.as_ref().is_some_and(|job| job.id == error)
                && self.app_history.json().ok()? == before;
            receipt(self, error, Err("synthetic failure".into()))?;
            let failed = self.app_history.json().ok()? == before;
            stage = "launcher cancellation";
            let stopped = start(self, "fresh-command", false, IDOK)??;
            dispatch(self, WM_COMMAND, CANCEL as usize, self.h);
            receipt(self, stopped, Ok("late after cancel".into()))?;
            let stopped = self.app_history.json().ok()? == before;

            stage = "interrupted output and reopen";
            let mut interrupted_output = true;
            for (cancel, report) in [
                (false, "指令执行超时。\n\n［未完成的输出］\nsynthetic timeout"),
                (true, "指令已取消。\n\n［未完成的输出］\nsynthetic cancellation"),
            ] {
                let id = start(self, "fresh-command", false, IDOK)??;
                if cancel {
                    dispatch(self, WM_COMMAND, CANCEL as usize, self.h);
                    interrupted_output &= self.busy.as_ref().is_some_and(|job| job.cancel.load(Ordering::Relaxed));
                    dispatch(self, WM_CLOSE, 0, self.h);
                    interrupted_output &= unsafe { IsWindowVisible(self.h) == 0 };
                }
                receipt(self, id, Err(report.into()))?;
                edit(self, "fresh-command");
                dispatch(self, WM_COMMAND, NAV_LOG as usize, self.h);
                interrupted_output &= self.view == View::Log
                    && self.export_text() == Some(report)
                    && get(self.text) == lines(report)
                    && self.app_history.json().ok()? == before
                    && !root.join("app-history.json").exists();
            }

            stage = "reopen preset config and history";
            let saved_history = self.app_history.json().ok()?;
            native::save_json(&root, "app-history.json", &saved_history).ok()?;
            self.app_history = AppHistory::read(std::fs::File::open(root.join("app-history.json")).ok()?)?;
            reload(self)?;
            let preset_reopened = self.settings.presets[0].history_id.as_deref() == Some(preset_key.1)
                && self.app_history.order().action(preset_key) == Some(0)
                && self.app_history.json().ok()? == saved_history;

            stage = "disable and re-enable";
            let disabled = start(self, "fresh-command", false, IDOK)??;
            self.toggle_plugin(plugins::SHORTCUTS).ok()?;
            self.toggle_plugin(plugins::SHORTCUTS).ok()?;
            receipt(self, disabled, Ok("late after disable".into()))?;
            let disabled = self.app_history.json().ok()? == before;

            stage = "duplicate and restore";
            let duplicated = start(self, "fresh-command", false, IDOK)??;
            let original = self.settings.shortcuts[1].history_id.replace(first.clone());
            self.refresh_registry();
            self.settings.shortcuts[1].history_id = original;
            self.refresh_registry();
            receipt(self, duplicated, Ok("late after duplicate".into()))?;
            let duplicated = self.app_history.json().ok()? == before;

            stage = "panel activation";
            let used = start(self, "fresh-command", true, IDOK)??;
            stage = "save rename during job";
            save(self, 0, "fresh-renamed")?;
            reload(self)?;
            self.settings.shortcuts.swap(0, 1);
            self.refresh_registry();
            receipt(self, used, Ok("synthetic success".into()))?;
            let renamed = self.settings.shortcuts[1].history_id.as_deref() == Some(first.as_str())
                && self.app_history.order().action(key) == Some(0);
            let layouts = [ResultLayout::List, ResultLayout::Grouped].into_iter().all(|layout| {
                self.settings.result_layout = layout;
                edit(self, "fresh");
                self.items.first().is_some_and(|(_, action)| {
                    matches!(action, Action::Registered(hit) if hit.id == "qingdock.shortcuts/fresh-renamed")
                })
            });

            stage = "activate and delete used shortcut";
            let removed = start(self, "fresh-renamed", false, IDOK)??;
            let mut replacement = self.settings.shortcuts.remove(1);
            self.refresh_registry();
            replacement.history_id = None;
            self.settings.shortcuts.insert(1, replacement);
            self.refresh_registry();
            let mut replacement_preset = self.settings.presets.remove(0);
            replacement_preset.history_id = None; // Same fields, as a newly created row.
            self.settings.presets.push(replacement_preset);
            stage = "save replacement shortcut";
            save(self, 1, "fresh-renamed")?;
            reload(self)?;
            let second = self.settings.shortcuts[1].history_id.clone()?;
            let unassigned_after_shortcut_save = self.settings.presets[0].history_id.is_none();
            stage = "apply late shortcut receipt";
            self.app_history.touch(&fixture_app);
            let before_late = self.app_history.json().ok()?;
            receipt(self, removed, Ok("late after replace".into()))?;
            let no_carry = self.app_history.json().ok()? == before_late && first != second
                && self.app_history.order().action((plugins::SHORTCUTS, &second)).is_none();

            stage = "save replacement preset in Anywhere";
            save_anywhere(self, false)?;
            reload(self)?;
            let second_preset = self.settings.presets[0].history_id.as_deref()?;
            let preset_isolated = unassigned_after_shortcut_save && second_preset != first_preset.as_str()
                && self.settings.shortcuts[1].history_id.as_deref() == Some(second.as_str())
                && self.app_history.json().ok()? == before_late
                && self.app_history.order().action(preset_key).is_some()
                && self.app_history.order().action((launcher_history::PRESET_HISTORY, second_preset)).is_none();

            Self::record_smoke(format_args!(
                "shortcut history: untouched={untouched} consent_canceled={canceled} repaired={repaired} wrong_id={wrong_id} failed={failed} canceled_job={stopped} interrupted_output={interrupted_output} disable_reenable={disabled} duplicate_restore={duplicated} panel_success_rename_reorder={renamed} layouts={layouts} recreated={no_carry}"
            ));
            Self::record_smoke(format_args!(
                "legacy API preset history: legacy_uncredited={legacy_uncredited} save_only={save_only} credited_reply={credited_preset} reopened={preset_reopened} recreated={preset_isolated}"
            ));
            Some(untouched && canceled && repaired && wrong_id && failed && stopped && interrupted_output && disabled
                && duplicated && renamed && layouts && no_carry
                && legacy_uncredited && save_only && credited_preset && preset_reopened && preset_isolated)
        })();
        if result.is_none() {
            Self::record_smoke(format_args!("shortcut history: fixture stopped at {stage}"));
        }

        self.busy = None;
        self.hotkeys.clear(self.h);
        self.hotkeys = hotkeys;
        self.settings_panel = None;
        self.config = config;
        self.exe = exe;
        self.config_revision = revision;
        self.settings = settings;
        self.registry = registry;
        self.app_history = history;
        self.conv = conversation;
        self.process_output = process;
        self.apps = apps;
        set(self.search, "");
        self.switch(View::Home);
        let _ = std::fs::remove_dir_all(root);
        result.unwrap_or(false)
    }

    fn exercise_launcher_recency(&mut self) -> bool {
        let root = std::env::temp_dir().join(format!("QingDock-RecencySmoke-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let old_layout = self.settings.result_layout;
        let old_history = std::mem::take(&mut self.app_history);
        let old_registry = std::mem::replace(&mut self.registry, Registry::load(
            &Settings { presets: vec![], shortcuts: vec![], ..Default::default() }, &root, &root,
        ));
        let old_apps = std::mem::take(&mut self.apps);
        let old_search = get(self.search);
        let old_process = self.process_output.take();
        let weaker = root.join("weaker.lnk");
        let exact = root.join("exact.lnk");
        let unrelated = root.join("unrelated.lnk");
        self.apps = [
            ("sys", &exact), ("Fixture sys utility", &weaker), ("Unrelated fixture", &unrelated),
        ].into_iter().map(|(label, path)| IndexedApp {
            label: label.into(), path: path.clone(), search: SearchKey::new(label),
        }).collect();

        let observed = (|| -> Option<bool> {
            let edit = |app: &mut App, query: &str| {
                set(app.search, query);
                app.dispatch_native_message(&MSG { hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } });
            };
            let enter = |app: &mut App| app.dispatch_native_message(&MSG {
                hwnd: app.search, message: WM_KEYDOWN, wParam: VK_RETURN as usize,
                ..unsafe { std::mem::zeroed() }
            });
            let is_system = |action: &Action| matches!(action, Action::Registered(hit) if matches!(hit.run, Run::System));

            self.switch(View::Home);
            self.reveal();
            self.app_history.touch(&weaker);
            self.app_history.touch(&unrelated);
            edit(self, "");
            let blank = self.items.len() == 2 && self.items.iter().all(|(_, item)| matches!(item, Action::App(_)));
            edit(self, "sys");
            let filtered = self.items.len() == 3
                && matches!(self.items.first(), Some((_, Action::App(path))) if path == &weaker)
                && self.items.get(1).is_some_and(|(_, item)| is_system(item))
                && matches!(self.items.last(), Some((_, Action::App(path))) if path == &exact);
            if filtered {
                self.select_row(1);
                enter(self);
            }
            let builtin = self.view == View::Log
                && self.app_history.order().action(("", plugins::SYSTEM_RESOURCE)) == Some(0);
            let ordered = [ResultLayout::List, ResultLayout::Grouped].into_iter().all(|layout| {
                self.settings.result_layout = layout;
                self.switch(View::Home);
                self.reveal();
                edit(self, "sys");
                let ranked = self.items.first().is_some_and(|(_, item)| is_system(item))
                    && matches!(self.items.get(1), Some((_, Action::App(path))) if path == &weaker);
                if !ranked { return false; }
                self.select_row(0);
                enter(self);
                self.view == View::Log
                    && self.app_history.order().action(("", plugins::SYSTEM_RESOURCE)) == Some(0)
            });

            self.switch(View::Home);
            edit(self, "no matching fixture");
            let before = self.app_history.json().ok()?;
            enter(self);
            let no_match = self.items.is_empty() && self.app_history.json().ok()? == before;

            let completion = |app: &mut App, result: Res<String>, cancel: bool| -> Option<bool> {
                let (id, stop) = app.begin_registered_process(String::new(), Some(("example.mru-fixture".into(), "run".into()))).ok()?;
                if cancel {
                    app.open_running_process(id, "合成运行中".into());
                    app.dispatch_native_message(&MSG {
                        hwnd: app.h, message: WM_COMMAND, wParam: CANCEL as usize,
                        ..unsafe { std::mem::zeroed() }
                    });
                    if !stop.load(Ordering::Relaxed) { return None; }
                    app.switch(View::Home);
                }
                app.bridge.tx.send(Worker::Done(id, result, false)).ok()?;
                app.dispatch_native_message(&MSG {
                    hwnd: app.h, message: WORK_MSG, ..unsafe { std::mem::zeroed() }
                });
                Some(app.busy.is_none() && app.app_history.json().ok()? == before)
            };
            let failure = completion(self, Err("synthetic process failure".into()), false)?;
            let cancellation = completion(self, Ok("synthetic late result".into()), true)?;
            Self::record_smoke(format_args!(
                "launcher recency: blank_apps={blank} filtered={filtered} enter_recorded_system={builtin} both_layouts={ordered} no_match_unchanged={no_match} failed_unchanged={failure} canceled_unchanged={cancellation}"
            ));
            Some(blank && filtered && builtin && ordered && no_match && failure && cancellation)
        })().unwrap_or(false);
        let preview = self.exercise_system_inline_preview();
        let cross_kind = self.exercise_v1_launcher_recency(&root);
        if cross_kind.is_none() { Self::record_smoke(format_args!("launcher recency v1 matrix: setup_or_receipt_failed")); }

        self.apps = old_apps;
        self.registry = old_registry;
        self.app_history = old_history;
        self.process_output = old_process;
        self.settings.result_layout = old_layout;
        set(self.search, &old_search);
        self.switch(View::Home);
        let _ = std::fs::remove_dir_all(root);
        observed && preview && cross_kind == Some(true)
    }

    // Runs with the isolated registry, applications and history of the recency smoke.
    fn exercise_system_inline_preview(&mut self) -> bool {
        const SAMPLE: (u64, u64) = (512 * 1_048_576, 2048 * 1_048_576);
        let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let reads = |app: &Self| app.system_preview_fixture.as_ref().map_or(0, |f| f.reads);
        let shown = |app: &Self| unsafe {
            IsWindowVisible(app.preview_heading) != 0 && IsWindowVisible(app.preview_body) != 0
                && IsWindowVisible(app.preview_open) != 0
        };
        self.system_preview_fixture = Some(SystemPreviewFixture { memory: Some(SAMPLE), reads: 0 });
        let result = [ResultLayout::List, ResultLayout::Grouped].into_iter().all(|layout| {
            (|| -> Option<bool> {
                self.app_history = AppHistory::default();
                self.settings.result_layout = layout;
                self.system_preview_fixture.as_mut()?.memory = Some(SAMPLE);
                set(self.search, "");
                self.switch(View::Home);
                self.reveal();
                wake(self);
                set(self.search, "sys");
                wake(self);
                let sys = self.items.iter().position(|(_, item)| {
                    matches!(item, Action::Registered(m) if m.id == plugins::SYSTEM_RESOURCE
                        && matches!(m.run, Run::System))
                })?;
                let other = self.items.iter().position(|(_, item)| matches!(item, Action::App(_)))?;
                self.select_row(other);
                wake(self);
                let initial_reads = reads(self);
                let initial_history = self.app_history.json().ok()?;
                self.select_row(sys);
                wake(self);
                let sampled = self.results.mode() == layout && shown(self)
                    && reads(self) == initial_reads + 1 && self.selected_row() == sys as isize
                    && get(self.preview_heading) == "系统资源速览" && get(self.preview_open) == "进入"
                    && get(self.preview_body) == "物理内存 · 可用 512 MiB / 总量 2048 MiB";
                self.refresh_inline_preview();
                self.layout();
                wake(self);
                let cached = reads(self) == initial_reads + 1;

                self.focus();
                let first_tab = self.smoke_home_tab(false) == Some(self.results.hwnd());
                let mut tab = unsafe { GetFocus() };
                for _ in 0..8 {
                    if tab == self.preview_open { break; }
                    let Some(next) = self.smoke_home_tab(false) else { break; };
                    tab = next;
                    if tab == self.search { break; }
                }
                let button_focused = first_tab && tab == self.preview_open && unsafe { GetFocus() == self.preview_open };
                Self::record_smoke(format_args!("home native tab preview: layout={layout:?} reachable={button_focused}"));
                self.select_row(other);
                wake(self);
                let left = button_focused && !self.preview_shown && !shown(self)
                    && self.system_preview.is_none() && unsafe { GetFocus() == self.search };
                self.system_preview_fixture.as_mut()?.memory = None;
                self.select_row(sys);
                wake(self);
                let unavailable = shown(self) && reads(self) == initial_reads + 2
                    && get(self.preview_body) == "暂无法读取物理内存";
                self.dismiss();
                self.refresh_inline_preview();
                let hidden = self.system_preview.is_none() && !self.preview_shown
                    && reads(self) == initial_reads + 2;
                self.system_preview_fixture.as_mut()?.memory = Some(SAMPLE);
                self.reveal_launcher();
                wake(self);
                let reopened = shown(self) && self.selected_row() == sys as isize
                    && reads(self) == initial_reads + 3
                    && get(self.preview_body) == "物理内存 · 可用 512 MiB / 总量 2048 MiB";
                let uncredited = self.app_history.json().ok()? == initial_history;
                if !reopened || !uncredited { return Some(false); }
                if layout == ResultLayout::List {
                    send(self.preview_open, BM_CLICK, 0, 0);
                    wake(self);
                } else {
                    unsafe { SetFocus(self.preview_open); }
                    if unsafe { GetFocus() != self.preview_open } { return Some(false); }
                    self.dispatch_native_message(&MSG {
                        hwnd: self.preview_open, message: WM_KEYDOWN, wParam: VK_RETURN as usize,
                        lParam: 1, ..unsafe { std::mem::zeroed() }
                    });
                }
                let entered = self.view == View::Log && !self.log.is_empty()
                    && self.system_preview.is_none()
                    && self.app_history.order().action(("", plugins::SYSTEM_RESOURCE)) == Some(0);
                Self::record_smoke(format_args!(
                    "system inline preview: layout={layout:?} sampled={sampled} cached={cached} left={left} unavailable={unavailable} hidden={hidden} reopened={reopened} uncredited={uncredited} entered={entered}"
                ));
                Some(sampled && cached && left && unavailable && hidden && reopened
                    && uncredited && entered)
            })() == Some(true)
        });
        self.system_preview_fixture = None;
        result
    }

    fn exercise_v1_launcher_recency(&mut self, root: &Path) -> Option<bool> {
        if !self.test || self.busy.is_some() { return None; }
        const QUERY: &str = "mrureceiptcase";
        const OTHER: &str = "otherreceiptcase";
        const PLUGIN: &str = "example.recency-matrix";
        const USED: &str = "example.recency-matrix/used";
        const SIBLING: &str = "example.recency-matrix/sibling";
        const UNUSED: &str = "example.recency-matrix/unused";
        const CONTROL: &str = "example.recency-matrix/control";
        const SHORTCUT: &str = "qingdock.shortcuts/mrushortcut";
        const PRESET: &str = "qingdock.anywhere/mrupreset";
        const APP: &str = "@app";
        let folder = root.join("plugins/recency-matrix");
        std::fs::create_dir_all(&folder).ok()?;
        let action = |id, query| serde_json::json!({
            "Id":id, "Title":"Synthetic v1 candidate", "Surfaces":["Launcher"],
            "Match":[{"Kind":"Regex", "Value":format!("^{query}$")}],
            "Run":{"Kind":"Process", "Path":"not-executed.exe"}
        });
        let manifest = serde_json::json!({
            "ApiVersion":1, "Id":PLUGIN, "Name":"Recency matrix", "Version":"1",
            "Actions":[action("sibling", QUERY), action("used", QUERY),
                       action("unused", QUERY), action("control", OTHER)]
        });
        std::fs::write(folder.join("plugin.json"), manifest.to_string()).ok()?;
        native::save_plugin_state(root, &serde_json::json!({(PLUGIN): true}).to_string()).ok()?;
        let fixture = Settings::parse(r#"{
            "Presets":[{"Name":"Fixture preset","Keyword":"mrupreset","Provider":"local",
                       "HistoryId":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
            "Shortcuts":[{"Name":"Fixture shortcut","Keyword":"mrushortcut","Path":"not-executed.cmd",
                          "HistoryId":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                          "Match":[{"Kind":"Regex","Value":"^mrureceiptcase$"}]}]
        }"#).ok()?;
        // The caller restores the original app index, registry, and history.
        let settings = std::mem::replace(&mut self.settings, fixture);
        let conversation = std::mem::take(&mut self.conv);
        let path = root.join("ranked-app.lnk");
        self.apps = vec![IndexedApp {
            label: QUERY.into(), path: path.clone(), search: SearchKey::new(QUERY),
        }];
        self.app_history = AppHistory::default();
        self.registry = Registry::load(&self.settings, root, root);
        let result = (|| -> Option<bool> {
            let dispatch = |app: &mut App, message| app.dispatch_native_message(&MSG {
                hwnd: app.h, message, ..unsafe { std::mem::zeroed() }
            });
            let rows = |app: &mut App, query| -> Option<Vec<String>> {
                set(app.search, query);
                dispatch(app, WM_NULL);
                app.items.iter().map(|(_, item)| match item {
                    Action::App(item_path) if item_path == &path => Some(APP.into()),
                    Action::Registered(hit) => Some(hit.id.clone()),
                    _ => None,
                }).collect()
            };
            // Bind each synthetic receipt to a real search candidate and use
            // the production worker dispatcher. Do not start any executables.
            let receipt = |app: &mut App, row: &str, success: bool| -> Option<()> {
                let (_, Action::Registered(hit)) = app.items.iter().find(|(_, item)|
                    matches!(item, Action::Registered(hit) if hit.id == row))? else { return None; };
                let assistant = matches!(&hit.run, Run::Preset(_));
                let credit = if matches!(&hit.run, Run::Shortcut(_)) {
                    let (plugin, id) = launcher_history::registered_key(hit)?;
                    app.registry.shortcut_history_eligible(id).then(|| (plugin.into(), id.into()))?
                } else {
                    app.registered_launcher_use(hit)?
                };
                let id = if assistant {
                    let (id, _) = app.begin(Job::Assistant, hit.input.clone(), None).ok()?;
                    app.busy.as_mut()?.launcher_use = Some(credit);
                    id
                } else {
                    app.begin_registered_process(String::new(), Some(credit)).ok()?.0
                };
                let reply = if success { Ok("synthetic receipt".into()) } else { Err("synthetic failure".into()) };
                app.bridge.tx.send(Worker::Done(id, reply, assistant && success)).ok()?;
                dispatch(app, WORK_MSG);
                app.busy.is_none().then_some(())
            };

            self.switch(View::Home);
            let before = self.app_history.json().ok()?;
            let next = self.next;
            let baseline = rows(self, QUERY)?;
            let discovered = baseline.len() == 6
                && [USED, SIBLING, UNUSED, SHORTCUT, PRESET, APP].into_iter()
                    .all(|id| baseline.iter().any(|row| row == id))
                && baseline.iter().position(|row| row == SIBLING) < baseline.iter().position(|row| row == USED);
            let search_only = self.next == next && self.busy.is_none() && self.app_history.json().ok()? == before;
            let untouched = baseline.iter().map(String::as_str)
                .filter(|id| matches!(*id, SIBLING | UNUSED)).collect::<Vec<_>>();

            receipt(self, USED, true)?;
            self.app_history.touch(&path); // Simulated successful OS launch receipt.
            receipt(self, SHORTCUT, true)?;
            receipt(self, PRESET, true)?;
            let before_failure = self.app_history.json().ok()?;
            receipt(self, SIBLING, false)?;
            let failed_unchanged = self.app_history.json().ok()? == before_failure;
            rows(self, OTHER)?;
            receipt(self, CONTROL, true)?;
            let saved = self.app_history.json().ok()?;
            let ranked = rows(self, QUERY)?;
            let expected: Vec<_> = [PRESET, SHORTCUT, APP, USED].into_iter().chain(untouched).collect();
            let actual_order = ranked == expected && self.app_history.order().action((PLUGIN, "control")) == Some(0)
                && self.app_history.order().action((PLUGIN, "used")) == Some(4)
                && self.app_history.order().action((PLUGIN, "sibling")).is_none()
                && self.app_history.order().action((PLUGIN, "unused")).is_none();

            native::save_json(root, "app-history.json", &saved).ok()?;
            self.app_history = AppHistory::read(std::fs::File::open(root.join("app-history.json")).ok()?)?;
            rows(self, OTHER)?;
            let reloaded = rows(self, QUERY)? == expected && self.app_history.json().ok()? == saved;

            native::save_plugin_state(root, "{}").ok()?;
            self.registry = Registry::load(&self.settings, root, root);
            rows(self, OTHER)?;
            let disabled = !self.registry.enabled(PLUGIN) && rows(self, QUERY)? == [PRESET, SHORTCUT, APP]
                && self.app_history.json().ok()? == saved;
            Self::record_smoke(format_args!(
                "launcher recency v1 matrix: synthetic_receipts=true discovered={discovered} search_only={search_only} actual_order={actual_order} failed_unchanged={failed_unchanged} reloaded={reloaded} disabled={disabled}"
            ));
            Some(discovered && search_only && actual_order && failed_unchanged && reloaded && disabled)
        })();
        self.busy = None;
        self.settings = settings;
        self.conv = conversation;
        result
    }

    fn exercise_settings_theme_broadcast(&mut self) -> bool {
        if self.graphical_settings().is_err() { return false; }
        let mut message: MSG = unsafe { std::mem::zeroed() };
        message.hwnd = self.h;
        message.message = WM_NULL;
        self.dispatch_native_message(&message);
        let Some(panel) = self.settings_panel.as_ref() else { return false; };
        let original_panel = panel.hwnd();
        let (staged, field) = panel.stage_theme_fixture();
        message.message = WM_SYSCOLORCHANGE;
        self.dispatch_native_message(&message);
        let reconciled = self.settings_panel.as_ref().is_some_and(|panel|
            panel.hwnd() == original_panel && panel.theme_fixture_reconciled(field));
        let remains_open = self.view == View::Settings;
        self.settings_panel = None;
        self.switch(View::Home);
        Self::record_smoke(format_args!(
            "settings system-theme broadcast: staged_override={staged} refresh_and_draft={reconciled} same_view={remains_open}"
        ));
        reconciled && remains_open
    }
    fn exercise_output_reading_position(&mut self) -> bool {
        self.switch(View::Answer);
        self.conv.text = (0..100).map(|i| format!("本地回归第 {i} 行 🦊\n")).collect();
        self.refresh_output(true);
        let first = |app: &Self| send(app.text, EM_GETFIRSTVISIBLELINE, 0, 0);
        let tail = first(self);
        let at_tail = self.output_at_bottom() && tail > 15;
        let Ok((id, _)) = self.begin(Job::Assistant, String::new(), None) else { return false; };
        let chunk = |app: &mut Self, marker| {
            let body: String = (0..20).map(|_| format!("{marker}\n")).collect();
            app.bridge.send(Worker::Chunk(id, body));
            app.workers();
            app.flush_output();
        };
        // Simulate reading earlier content while keeping the question edit focused.
        unsafe { SetFocus(self.edit); }
        send(self.text, EM_LINESCROLL, 0, -30);
        let reading_at = first(self);
        let focused_editor = unsafe { GetFocus() == self.edit };
        chunk(self, "while reading");
        let held = reading_at < tail && first(self) == reading_at
            && get(self.text).contains("while reading") && focused_editor
            && unsafe { GetFocus() == self.edit };
        let a = send(self.text, windows_sys::Win32::UI::Controls::EM_LINEINDEX, reading_at as usize, 0);
        send(self.text, EM_SETSEL, a as usize, a + 4);
        chunk(self, "while selecting");
        let mut start = 0u32;
        let mut end = 0u32;
        send(self.text, EM_GETSEL, (&mut start as *mut u32) as usize, (&mut end as *mut u32) as isize);
        let selection = a >= 0 && start as isize == a && end as isize == a + 4
            && first(self) == reading_at && get(self.text).contains("while selecting");
        let len = unsafe { GetWindowTextLengthW(self.text) };
        send(self.text, EM_SETSEL, len as usize, len as isize);
        send(self.text, EM_SCROLLCARET, 0, 0);
        let returned = self.output_at_bottom();
        let before_chunk = first(self);
        chunk(self, "now following");
        let follows = first(self) > before_chunk && self.output_at_bottom()
            && get(self.text).ends_with("now following\r\n");
        self.busy = None;
        show(self.buttons[3], false);
        Self::record_smoke(format_args!("stream viewport: at_tail={at_tail} held={held} selection={selection} returned={returned} follows={follows}"));
        at_tail && held && selection && returned && follows
    }
    fn exercise_quick_expand_tail(&mut self) -> bool {
        if !self.test || self.busy.is_some() { return false; }
        const PREFIX: &str = "较早的对话 🦊\r\n提问：\n一段选区\n\n回答：\n\n";
        let previous_view = self.view;
        self.switch(View::Home);
        let previous_conv = std::mem::take(&mut self.conv);
        let previous_history = self.app_history.json();
        self.conv.text = PREFIX.into();
        self.switch(View::Quick);
        self.reveal();
        let verdict = (|| -> Option<bool> {
            let (id, _) = self.begin(Job::Assistant, String::new(), None).ok()?;
            let native = |app: &mut Self, message, w_param| app.dispatch_native_message(&MSG {
                hwnd: app.h, message, wParam: w_param, ..unsafe { std::mem::zeroed() }
            });
            let chunk = |app: &mut Self, marker: &str, count: usize| -> bool {
                let value = (0..count).map(|i| format!("{marker} {i:03} 🦊\n")).collect();
                let accepted = app.bridge.tx.send(Worker::Chunk(id, value)).is_ok();
                if accepted {
                    native(app, WORK_MSG, 0);
                    native(app, WM_TIMER, OUTPUT_TIMER);
                }
                accepted
            };
            let extent = |app: &Self| {
                let mut rect = RECT::default();
                (unsafe { GetClientRect(app.text, &mut rect) } != 0)
                    .then_some((rect.right - rect.left, rect.bottom - rect.top))
            };
            let expand = |app: &mut Self| {
                let owned = unsafe { GetForegroundWindow() == app.h && GetFocus() == app.text };
                if owned { app.exercise_key(VK_RETURN, app.text, false); }
                owned && app.view == View::Answer
            };
            let prefix_units = u32::try_from(lines(PREFIX).encode_utf16().count()).ok()?;
            let seen = chunk(self, "跟读原有行", 140);
            let quick_at_tail = self.output_at_bottom() && self.output_first_char()? > 50;
            // A mouse/scrollbar reader can be at tail with the old caret
            // parked earlier. Expanding retains the collapsed UTF-16 caret.
            send(self.text, EM_SETSEL, 2, 2);
            send(self.text, WM_VSCROLL, SB_BOTTOM as usize, 0);
            let parked = self.output_at_bottom() && edit_selection(self.text) == (2, 2);
            let quick_extent = extent(self)?;
            let expanded = expand(self);
            let answer_extent = extent(self)?;
            let shorter = answer_extent.0 == quick_extent.0 && answer_extent.1 < quick_extent.1;
            let caret = edit_selection(self.text) == (prefix_units + 2, prefix_units + 2);
            let expanded_tail = expanded && self.output_at_bottom() && caret
                && unsafe { GetFocus() == self.edit };
            let before_delta = self.output_first_char()?;
            let delta = chunk(self, "继续收到", 27);
            let later_tail = delta && self.output_at_bottom() && self.output_first_char()? > before_delta
                && get(self.text).ends_with("继续收到 026 🦊\r\n")
                && self.busy.as_ref().is_some_and(|job| job.id == id)
                && unsafe { GetFocus() == self.edit };

            let complete = self.conv.last.clone();
            self.bridge.tx.send(Worker::Done(id, Ok(complete.clone()), true)).ok()?;
            native(self, WORK_MSG, 0);
            let terminal = self.busy.is_none() && self.output_at_bottom() && self.conv.last == complete
                && self.next == id && self.app_history.json() == previous_history;

            // Even at tail, a real selection opts out. Keep its exact
            // surrogate-pair selection, text focus, and first visible line.
            self.switch(View::Quick);
            let quick_utf16 = get_units(self.text);
            let end = u32::try_from(quick_utf16.len()).ok()?;
            let emoji = end.checked_sub(4)?; // 🦊 before the final CRLF.
            send(self.text, EM_SETSEL, emoji as usize, (emoji + 2) as isize);
            send(self.text, WM_VSCROLL, SB_BOTTOM as usize, 0);
            let selected_tail = self.output_at_bottom() && edit_selection(self.text) == (emoji, emoji + 2);
            let first = self.output_first_char()?;
            let opened_selected = expand(self);
            let reading_kept = opened_selected && self.output_first_char() == Some(prefix_units as usize + first)
                && edit_selection(self.text) == (prefix_units + emoji, prefix_units + emoji + 2)
                && unsafe { GetFocus() == self.text };
            let selection_kept = get_units(self.text).get((prefix_units + emoji) as usize..(prefix_units + emoji + 2) as usize)
                == Some(&[0xd83e, 0xdd8a][..]);
            Self::record_smoke(format_args!(
                "quick expand live tail: seen={seen} native_tail={quick_at_tail} parked_caret={parked} expanded={expanded} shorter={shorter} tail={expanded_tail} mapped_caret={caret} subsequent_delta={later_tail} terminal={terminal} selected_tail={selected_tail} reading_kept={reading_kept} selected_emoji={selection_kept}"
            ));
            Some(seen && quick_at_tail && parked && expanded_tail && shorter && later_tail && terminal
                && selected_tail && reading_kept && selection_kept)
        })();
        self.flush_output();
        self.busy = None;
        self.switch(View::Home);
        self.conv = previous_conv;
        self.switch(previous_view);
        verdict == Some(true)
    }

    fn observe_reply_refresh_cost(&mut self) {
        use std::time::{Duration, Instant};
        if !self.test || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        { return; }
        if self.view != View::Home || self.busy.is_some() || self.output_pending {
            Self::record_smoke(format_args!("reply refresh profile: omitted=not_quiescent"));
            return;
        }
        const WARM: usize = 2;
        const SAMPLES: usize = 20;
        const PREFIX: &str = "输入：合成提问\n\n回答：\n";
        const ROW: &str = "A QingDock fixture paragraph with ordinary words, numbers 123 and mixed text 选区 🦊。\n\
            The next line is long enough to wrap naturally and still carries 可见文本 🦊.\r\n";
        const DELTA: &str = "  新一帧 Native Edit 🦊\n";
        let row_units = lines(ROW).encode_utf16().count();
        let restore_visibility = unsafe { IsWindowVisible(self.h) } != 0;
        self.switch(View::Home);
        let old_conv = std::mem::take(&mut self.conv);
        let deadline = Instant::now() + Duration::from_secs(4);
        let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WORK_MSG, ..unsafe { std::mem::zeroed() }
        });
        Self::record_smoke(format_args!(
            "reply refresh profile: span=sync_refresh_output warm_frames={WARM} samples_per_case={SAMPLES} budget_ms=4000"
        ));
        for (name, view, target_units, parked, hidden) in [
            ("quick-small-tail", View::Quick, 5_000, false, false),
            ("quick-medium-tail", View::Quick, 53_000, false, false),
            ("answer-medium-tail", View::Answer, 53_000, false, false),
            ("answer-medium-selection", View::Answer, 53_000, true, false),
            ("answer-medium-hidden-tail", View::Answer, 53_000, false, true),
            ("quick-large-tail", View::Quick, 140_000, false, false),
        ] {
            if Instant::now() >= deadline {
                Self::record_smoke(format_args!("reply refresh case: case={name} omitted=budget"));
                continue;
            }
            self.switch(View::Home);
            self.conv = Conversation::default();
            self.conv.last = ROW.repeat(target_units / row_units);
            self.conv.text = format!("{PREFIX}{}", self.conv.last);
            self.switch(view);
            self.reveal();
            let Ok((id, _)) = self.begin(Job::Assistant, String::new(), None) else { break; };
            self.refresh_output(true);
            let mut rect = RECT::default();
            let measured_geometry = unsafe { GetClientRect(self.text, &mut rect) } != 0;
            let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
            let dpi = unsafe { GetDpiForWindow(self.text) };
            if parked {
                send(self.text, EM_LINESCROLL, 0, -30);
                if let Some(first) = self.output_first_char() {
                    send(self.text, EM_SETSEL, first, (first + 5) as isize);
                }
            }
            if hidden { self.dismiss(); }
            let first = self.output_first_char();
            let selection = edit_selection(self.text);
            let (focus, foreground) = unsafe { (GetFocus(), GetForegroundWindow()) };
            let setup = measured_geometry && width > 0 && height > 0 && dpi > 0
                && first.is_some_and(|offset| offset > 0)
                && if parked { selection.0 < selection.1 && !self.output_at_bottom() }
                    else { selection.0 == selection.1 && self.output_at_bottom() };
            let expected_surface = |app: &Self| unsafe {
                (IsWindowVisible(app.h) != 0) == !hidden
                    && (IsWindowVisible(app.text) != 0) == !hidden
                    && (hidden || GetForegroundWindow() == app.h
                        && GetFocus() == if view == View::Answer { app.edit } else { app.text })
                    && GetFocus() == focus && GetForegroundWindow() == foreground
            };
            let payload_bytes = |app: &Self| if view == View::Quick { app.conv.last.len() } else { app.conv.text.len() };
            let before_bytes = payload_bytes(self);
            let before_units = unsafe { GetWindowTextLengthW(self.text) };
            let mut samples = Vec::with_capacity(SAMPLES);
            let mut frames = 0;
            let mut timer_ok = setup && expected_surface(self);
            let mut viewport_ok = timer_ok;
            while frames < WARM + SAMPLES && timer_ok && viewport_ok && Instant::now() < deadline {
                if self.bridge.tx.send(Worker::Chunk(id, DELTA.into())).is_err() { break; }
                wake(self);
                // Worker armed this ordinary output frame. Disarm its timer
                // outside the stopwatch so unrelated queued events and timer
                // waiting cannot be counted as the native refresh itself.
                timer_ok = self.output_pending && self.view == view
                    && self.busy.as_ref().is_some_and(|job| job.id == id && !job.is_stale());
                if !timer_ok { break; }
                timer_ok = unsafe { KillTimer(self.h, OUTPUT_TIMER) } != 0;
                if !timer_ok { break; }
                self.output_pending = false;
                let start = Instant::now();
                self.refresh_output(false);
                let elapsed = start.elapsed().as_micros();
                if frames >= WARM { samples.push(elapsed); }
                frames += 1;
                viewport_ok = expected_surface(self)
                    && if parked { self.output_first_char() == first && edit_selection(self.text) == selection }
                        else {
                            let (start, end) = edit_selection(self.text);
                            start == end && self.output_at_bottom()
                        };
            }
            let after_units = unsafe { GetWindowTextLengthW(self.text) };
            let after_bytes = payload_bytes(self);
            let expected = if view == View::Quick { &self.conv.last } else { &self.conv.text };
            let exact = after_bytes == before_bytes + frames * DELTA.len() && get(self.text) == lines(expected);
            let n = samples.len();
            samples.sort_unstable();
            let median = (n > 0).then(|| (samples[(n - 1) / 2] + samples[n / 2]) / 2);
            let p95 = (n > 0).then(|| samples[(n * 95).div_ceil(100) - 1]);
            let max = samples.last();
            let valid = n == SAMPLES && exact && timer_ok && viewport_ok;
            Self::record_smoke(format_args!(
                "reply refresh case: case={name} valid={valid} n={n} frames={frames} raw_utf8={before_bytes}..{after_bytes} native_utf16={before_units}..{after_units} width={width} height={height} dpi={dpi} timer={timer_ok} viewport={viewport_ok} exact={exact} p50_us={median:?} p95_us={p95:?} max_us={max:?}"
            ));
            if self.bridge.tx.send(Worker::Done(id, Ok(self.conv.last.clone()), true)).is_ok() { wake(self); }
            // No real worker was ever spawned, including for invalid samples.
            self.flush_output();
            self.busy = None;
        }
        self.switch(View::Home);
        self.conv = old_conv;
        if restore_visibility { self.reveal(); } else { self.dismiss(); }
    }

    fn exercise_reply_save(&mut self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        if !self.test || self.busy.is_some() { return false; }
        const TRANSCRIPT: &str = "较早的回答\n\n输入：合成提问\n\n回答：\n";
        const BODY: &str = "  保存🦊\r\n原样\n  ";
        const LOG: &str = "本地合成输出\r\n  ";
        const TRANSLATION: &str = "本地合成译文\n  ";
        let view = self.view;
        self.switch(View::Home);
        let old_conv = std::mem::take(&mut self.conv);
        let old_log = std::mem::replace(&mut self.log, LOG.into());
        let old_translation = std::mem::replace(&mut self.translation_output,
            TranslationOutput { text: TRANSLATION.into(), status: String::new() });
        REPLY_SAVE_SMOKE_PICKER.with(|fixture| *fixture.borrow_mut() = Some((self.h, 0, String::new())));
        let observed = || REPLY_SAVE_SMOKE_PICKER.with(|fixture| {
            let mut fixture = fixture.borrow_mut();
            let (_, calls, saved) = fixture.as_mut().unwrap();
            (std::mem::take(calls), std::mem::take(saved))
        });
        let wake = |app: &mut Self, msg, w_param| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: msg, wParam: w_param, ..unsafe { std::mem::zeroed() }
        });
        let command = |app: &mut Self, id| {
            send(app.h, WM_COMMAND, usize::from(id), 0);
            wake(app, WM_NULL, 0);
        };
        let button = |app: &Self, expected: &str, enabled: bool| {
            get(app.buttons[2]) == expected && unsafe {
                IsWindowVisible(app.buttons[2]) != 0 && (IsWindowEnabled(app.buttons[2]) != 0) == enabled
            }
        };
        let blocked = |app: &mut Self| {
            let focus = unsafe { GetFocus() };
            let range = edit_selection(app.text);
            let editor = get(app.edit);
            send(app.buttons[2], BM_CLICK, 0, 0);
            wake(app, WM_NULL, 0);
            let disabled_click = observed() == (0, String::new());
            command(app, SAVE);
            let direct = observed() == (0, String::new()) && get(app.status) == REPLY_SAVE_PENDING;
            disabled_click && direct
                && unsafe { GetFocus() == focus } && edit_selection(app.text) == range && get(app.edit) == editor
        };
        let history = self.app_history.json();
        let tested = (|| -> Option<bool> {
            let mut all = true;
            for view in [View::Quick, View::Answer] {
                for receipt in ["complete", "partial", "blank"] {
                    self.switch(View::Home);
                    self.conv = Conversation::default();
                    self.conv.text = TRANSCRIPT.into();
                    self.switch(view);
                    self.reveal();
                    let (id, stop) = self.begin(Job::Assistant, "合成提问".into(), None).ok()?;
                    self.conv.begin_answer();
                    let before_body = button(self, "回答生成中", false);
                    let body = if receipt == "blank" { " \t\n" } else { BODY };
                    self.bridge.tx.send(Worker::Chunk(id, body.into())).ok()?;
                    wake(self, WORK_MSG, 0);
                    wake(self, WM_TIMER, OUTPUT_TIMER);
                    let still_pending = button(self, "回答生成中", false);
                    let before_done = blocked(self);
                    let other_roles = if view == View::Quick && receipt == "complete" {
                        self.switch(View::Log);
                        let log_enabled = button(self, "保存", true);
                        command(self, SAVE);
                        let log = log_enabled && observed() == (1, LOG.to_owned());
                        self.switch(View::Translation);
                        let translation_enabled = button(self, "保存", true);
                        command(self, SAVE);
                        let translation = translation_enabled && observed() == (1, TRANSLATION.to_owned());
                        self.switch(View::Plugins);
                        let plugins = button(self, "刷新插件", true);
                        self.switch(view);
                        log && translation && plugins && button(self, "回答生成中", false)
                    } else { true };
                    let cancel_wait = if receipt == "partial" {
                        command(self, CANCEL);
                        let locked = stop.load(Ordering::Relaxed) && self.assistant_reply_in_flight()
                            && button(self, "回答生成中", false);
                        let refused = blocked(self);
                        locked && refused
                    } else { true };
                    let result = if receipt == "blank" { Err("合成空结果。".into()) } else { Ok(body.into()) };
                    self.bridge.tx.send(Worker::Done(id, result, receipt != "blank")).ok()?;
                    wake(self, WORK_MSG, 0);
                    let terminal = self.busy.is_none() && self.next == id && self.app_history.json() == history;
                    let saved = match receipt {
                        "complete" => {
                            let enabled = button(self, "保存", true);
                            send(self.buttons[2], BM_CLICK, 0, 0);
                            wake(self, WM_NULL, 0);
                            let expected = if view == View::Answer { format!("{TRANSCRIPT}{BODY}") } else { BODY.to_owned() };
                            enabled && observed() == (1, expected) && get(self.status) == "已保存。"
                        }
                        "partial" => {
                            let enabled = button(self, "保存已收到内容", true);
                            let notice = get(self.text).contains("回答未完成");
                            command(self, SAVE);
                            enabled && notice && get(self.text).contains("回答未完成") && observed() == (1, BODY.to_owned())
                                && get(self.status) == "已保存收到的部分。已取消，已保留收到的正文。"
                        }
                        _ => {
                            let disabled = button(self, "无正文可保存", false);
                            let notice = get(self.text).contains("本次未生成正文");
                            command(self, SAVE);
                            disabled && notice && observed() == (0, String::new())
                                && get(self.status) == "没有结果可保存。合成空结果。"
                        }
                    };
                    // Other kinds of worker do not make a finished reply unfinished.
                    let other_job = if view == View::Answer && receipt == "complete" {
                        let (translation_id, _) = self.begin(Job::Translation, String::new(), None).ok()?;
                        let enabled = button(self, "保存", true);
                        command(self, SAVE);
                        let exact = observed() == (1, format!("{TRANSCRIPT}{BODY}"));
                        self.bridge.tx.send(Worker::Done(translation_id, Ok(TRANSLATION.into()), false)).ok()?;
                        wake(self, WORK_MSG, 0);
                        enabled && exact && self.busy.is_none()
                    } else { true };
                    Self::record_smoke(format_args!(
                        "reply save: view={view:?} receipt={receipt} before_body={before_body} still_pending={still_pending} before_done={before_done} cancel_wait={cancel_wait} terminal={terminal} export={saved} other_roles={other_roles} other_job={other_job}"
                    ));
                    all &= before_body && still_pending && before_done && cancel_wait && terminal
                        && saved && other_roles && other_job;
                }
            }
            Some(all)
        })();
        REPLY_SAVE_SMOKE_PICKER.with(|fixture| *fixture.borrow_mut() = None);
        self.flush_output();
        self.busy = None;
        self.switch(View::Home);
        self.conv = old_conv;
        self.log = old_log;
        self.translation_output = old_translation;
        self.switch(view);
        tested == Some(true)
    }

    fn exercise_long_transcript(&mut self) -> bool {
        self.switch(View::Answer);
        self.conv.text = format!("起始锚点{}末尾锚点", "x".repeat(MAX_TRANSCRIPT_BEFORE_SEND));
        let before = self.conv.text.clone();
        let last = self.conv.last.clone();
        set(self.edit, "需要保留的追问草稿");
        let error = self.send_ai().unwrap_err();
        self.busy.is_none()
            && error.contains("未发送")
            && self.conv.text == before
            && self.conv.last == last
            && self.conv.draft == "需要保留的追问草稿"
            && self.export_text() == Some(before.as_str())
    }
    fn exercise_command_workflow(&mut self) -> Res<bool> {
        if !self.test || self.busy.is_some() { return Ok(false); }
        const KEY: &str = "ciqread";
        const FAIL: &str = "ciqfail";
        const ARG: &str = "固定 参数🦊";
        const RAW: &str = "  中文🦊  \r\n\t下一行\n末尾 \r\n  ";
        const BACK_QUERY: &str = "ciqread 中文🦊  正文  ";
        const BACK_RANGE: (u32, u32) = (8, 12);
        let root = std::env::temp_dir().join(format!("QingDock-CommandSmoke-{}", native::new_shortcut_history_id()?));
        std::fs::create_dir(&root).map_err(|e| e.to_string())?;
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let revision = self.config_revision.take();
        let settings = self.settings.clone();
        let registry = std::mem::take(&mut self.registry);
        let history = self.app_history.clone();
        let dirty = self.launcher_history_dirty;
        let log = std::mem::take(&mut self.log);
        let process = self.process_output.take();
        let selection = (std::mem::take(&mut self.selection_input), self.selection_error.take(),
            std::mem::replace(&mut self.selection_object, HostInput::None), std::mem::take(&mut self.selection_item_kinds));
        let search = get(self.search);
        let view = self.view;
        let apps = std::mem::take(&mut self.apps);
        let index_gen = self.index_gen;
        self.index_gen = self.index_gen.wrapping_add(1);
        let old_opens = self.result_reflow_opens.replace(Vec::new());
        let held_fixture = Cell::new(None);
        let outcome = (|| -> Res<bool> {
            // Fixed test program: never parse, interpolate into code, or execute the payload.
            let script = r#"param([string] $Literal, [int] $Code)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
function As-Hex([string] $Value) {
    [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($Value)).Replace('-', '')
}
$value = [Environment]::GetEnvironmentVariable('QINGDOCK_INPUT', [EnvironmentVariableTarget]::Process)
$receipt = if ($null -eq $value) { 'ABSENT' } else { As-Hex $value }
$stdin = [Console]::OpenStandardInput().ReadByte()
$text = [string][char]0x4e2d + [char]::ConvertFromUtf32(0x1f98a)
[Console]::Write(('ARG={0};INPUT={1};STDIN={2};TEXT={3}' -f (As-Hex $Literal), $receipt, $stdin, $text))
if ($Code -ne 0) { [Console]::Error.Write('qc-fixture-stderr') }
exit $Code
"#;
            let file = "read literal context.ps1";
            std::fs::write(root.join(file), script).map_err(|e| e.to_string())?;
            let command = |keyword: &str, code: u8, use_input| -> Res<core::Shortcut> {
                Ok(core::Shortcut {
                    history_id: Some(native::new_shortcut_history_id()?),
                    name: format!("合成快捷指令 {keyword}"),
                    keyword: keyword.into(), path: file.into(),
                    args: vec![ARG.into(), code.to_string()], use_input, confirm: true,
                    matchers: vec![],
                })
            };
            let run = command(KEY, 0, true)?;
            let mut fail = command(FAIL, 7, false)?;
            // A deliberate secondary Launcher result. The existing Pick
            // matcher and the fixed test script's failure remain unchanged.
            fail.matchers.push(serde_json::from_value(serde_json::json!({
                "Kind": "Regex", "Value": "^ciqread\\s+(.+)$", "Capture": 1, "Surfaces": ["Launcher"],
            })).map_err(|e| e.to_string())?);
            self.settings.shortcuts = vec![run.clone(), fail.clone()];
            native::save_json(&root, "config.json", &serde_json::to_string(&self.settings).map_err(|e| e.to_string())?)?;
            self.config_revision = Some(ConfigRevision::read(&self.config)?);
            self.registry = Registry::load(&self.settings, &root, &root);
            let hex = |s: &str| -> String { s.bytes().map(|b| format!("{b:02X}")).collect() };
            let confirm = |app: &mut Self, target, choice| {
                if unsafe { GetForegroundWindow() != app.h || IsWindowVisible(target) == 0 } {
                    return false;
                }
                OWNED_ACTION_SMOKE.set(Some(OwnedActionSmokeDialog {
                    title: "确认执行", choice, invalidate: false, replied: false,
                }));
                let timer = unsafe { SetTimer(app.h, OWNED_ACTION_SMOKE_TIMER, 25, Some(answer_owned_smoke_dialog)) };
                let handled = timer != 0 && app.exercise_key(VK_RETURN, target, false);
                if timer != 0 { unsafe { KillTimer(app.h, OWNED_ACTION_SMOKE_TIMER); } }
                let replied = OWNED_ACTION_SMOKE.take().is_some_and(|f| f.replied);
                handled && replied
            };
            for (surface, query, payload, expected, code, back_layout) in [
                (Surface::Launcher, ">   ciqread   中文🦊  正文  ", "中文🦊  正文", &run, 0, None),
                (Surface::Selection, RAW, RAW, &run, 0, None),
                (Surface::Selection, RAW, RAW, &fail, 7, None),
                (Surface::Launcher, BACK_QUERY, "中文🦊  正文", &fail, 7, Some(ResultLayout::List)),
                (Surface::Launcher, BACK_QUERY, "中文🦊  正文", &fail, 7, Some(ResultLayout::Grouped)),
            ] {
                if let Some(layout) = back_layout {
                    self.settings.result_layout = layout;
                    self.apps.clear();
                }
                let target = match surface {
                    Surface::Launcher => {
                        self.switch(View::Home);
                        self.reveal();
                        set(self.search, query);
                        self.dispatch_native_message(&MSG {
                            hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
                        });
                        self.search
                    }
                    Surface::Selection => {
                        self.capture_done(Ok(query.to_owned()));
                        self.active_results()
                    }
                };
                let row = self.items.iter().position(|(_, action)| {
                    matches!(action, Action::Registered(hit)
                        if hit.surface == surface && hit.input == payload
                            && matches!(&hit.run, Run::Shortcut(s) if s == expected))
                });
                let Some(row) = row else {
                    Self::record_smoke(format_args!("quick command literal: surface={surface:?} code={code} matched=false"));
                    return Ok(false);
                };
                self.select_row(row);
                let before_rows = HOME_RESULT_ROWS.with(Cell::get);
                if back_layout.is_some() {
                    send(self.search, EM_SETSEL, BACK_RANGE.0 as usize, BACK_RANGE.1 as isize);
                    let range_set = self.search_selection() == BACK_RANGE;
                    if row == 0 || !range_set {
                        Self::record_smoke(format_args!(
                            "quick command Back: layout={back_layout:?} nonfirst={} range={range_set}",
                            row != 0,
                        ));
                        return Ok(false);
                    }
                }
                let before = self.next;
                let mru = self.app_history.json()?;
                let refused = surface != Surface::Launcher
                    || (confirm(self, target, IDCANCEL) && self.next == before && self.busy.is_none()
                        && self.view == View::Home && self.command_home_return.is_none()
                        && self.app_history.json()? == mru);
                if !refused {
                    Self::record_smoke(format_args!("quick command literal: surface={surface:?} code={code} refused=false"));
                    return Ok(false);
                }
                let accepted = confirm(self, target, IDOK);
                let started = self.view == View::Log && self.next == before + 1
                    && self.busy.as_ref().is_some_and(|job| job.kind == Job::Script);
                let output_focus = unsafe { GetFocus() } == self.text;
                let reflow_path = root.join("back-reflow-only.lnk");
                if back_layout.is_some() && started {
                    // Same generation, real receipt while Log is showing. On
                    // Back the result set must be rebuilt, not the old row reused.
                    self.bridge.send(Worker::IndexReady(self.index_gen, vec![IndexedApp {
                        label: BACK_QUERY.trim().into(),
                        search: SearchKey::new(BACK_QUERY.trim()),
                        path: reflow_path.clone(),
                    }]));
                }
                let completed = started && self.pump_test_reply() && self.next == before + 1;
                let delivered = if expected.use_input { hex(payload) } else { "ABSENT".into() };
                let stderr = if code == 0 { "" } else { "\n[stderr]\nqc-fixture-stderr" };
                let expected_log = format!("退出码：{code}\n\nARG={};INPUT={delivered};STDIN=-1;TEXT=中🦊{stderr}", hex(ARG));
                let exact_log = completed
                    && self.current_process_output().is_some_and(|output| output.text == expected_log);
                let visible = completed && self.view == View::Log && get(self.text) == lines(&expected_log);
                let focus_kept = output_focus && unsafe { GetFocus() } == self.text;
                let expected_status = if code == 0 { "完成。" } else { "指令未成功。详情见「输出」。" };
                let status = get(self.status) == expected_status;
                let rank = expected.history_id.as_deref()
                    .and_then(|id| self.app_history.order().action((plugins::SHORTCUTS, id)));
                let history_ok = if code == 0 { rank == Some(0) }
                    else { rank.is_none() && self.app_history.json()? == mru };
                Self::record_smoke(format_args!(
                    "quick command literal: surface={surface:?} code={code} use_input={} refused={refused} accepted={accepted} started_once={started} completed={completed} exact_log={exact_log} visible={visible} focus_kept={focus_kept} status={status} history_ok={history_ok}",
                    expected.use_input
                ));
                if !(accepted && exact_log && visible && focus_kept && status && history_ok) { return Ok(false); }

                if let Some(layout) = back_layout {
                    let indexed = self.apps.iter().any(|a| a.path == reflow_path);
                    let owned_back = unsafe { GetForegroundWindow() == self.h && IsWindowVisible(self.nav[0]) != 0 }
                        && get(self.nav[0]) == "‹ 返回搜索";
                    if owned_back {
                        send(self.nav[0], BM_CLICK, 0, 0);
                        self.dispatch_native_message(&MSG {
                            hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
                        });
                    }
                    let rebuilt = indexed && HOME_RESULT_ROWS.with(Cell::get) != before_rows
                        && self.items.iter().any(|(_, a)| matches!(a, Action::App(path) if path == &reflow_path));
                    let draft = get_units(self.search) == query.encode_utf16().collect::<Vec<_>>()
                        && self.search_selection() == BACK_RANGE;
                    let selected = self.selected_row() > 0 && matches!(
                        self.items.get(self.selected_row() as usize),
                        Some((_, Action::Registered(hit))) if hit.surface == Surface::Launcher
                            && hit.input == payload && matches!(&hit.run, Run::Shortcut(s) if s == expected)
                    );
                    let focused = self.view == View::Home && self.results.mode() == layout
                        && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.search };
                    let quiet = self.next == before + 1 && self.busy.is_none()
                        && self.process_output.as_ref().is_some_and(|output| output.text == expected_log)
                        && self.app_history.json()? == mru && self.command_home_return.is_none()
                        && self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty);
                    Self::record_smoke(format_args!(
                        "quick command Back: layout={layout:?} native_back={owned_back} rebuilt={rebuilt} exact_draft={draft} exact_nonfirst={selected} focus={focused} no_rerun={quiet}"
                    ));
                    if !(owned_back && rebuilt && draft && selected && focused && quiet) { return Ok(false); }
                }
            }
            // Real shortcut activation and consent, but no additional child:
            // hold its receipt at the same existing owned smoke boundary.
            let begin_held = |app: &mut Self, shortcut: &core::Shortcut| -> Option<u64> {
                app.switch(View::Home);
                app.reveal();
                set(app.search, &format!("{} receipt fixture", shortcut.keyword));
                app.dispatch_native_message(&MSG {
                    hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
                });
                let row = app.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                    if matches!(&hit.run, Run::Shortcut(s) if s == shortcut)))?;
                app.select_row(row);
                let next = app.next;
                SHORTCUT_HISTORY_SMOKE.set(true);
                let target = app.search;
                let accepted = confirm(app, target, IDOK);
                SHORTCUT_HISTORY_SMOKE.set(false);
                let active = app.busy.as_ref()?;
                if active.id == next + 1 { held_fixture.set(Some(active.id)); }
                (accepted && active.id == next + 1 && app.owns_process_log(active.id)
                    && app.command_home_return.is_some() && app.can_cancel_in_view()).then_some(active.id)
            };
            let command = |app: &mut Self, id| {
                send(app.h, WM_COMMAND, id as usize, 0);
                app.dispatch_native_message(&MSG {
                    hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
                });
            };
            let receipt = |app: &mut Self, id, result| -> Res<()> {
                app.bridge.tx.send(Worker::Done(id, result, false)).map_err(|e| e.to_string())?;
                app.dispatch_native_message(&MSG {
                    hwnd: app.h, message: WORK_MSG, ..unsafe { std::mem::zeroed() }
                });
                if held_fixture.get() == Some(id) && app.busy.is_none() { held_fixture.set(None); }
                Ok(())
            };

            self.app_history = AppHistory::default();
            let Some(success) = begin_held(self, &run) else { return Ok(false); };
            command(self, NAV_HOME);
            let home = "保留查询🦊";
            set(self.search, home);
            self.dispatch_native_message(&MSG {
                hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
            });
            send(self.search, EM_SETSEL, 4, 6);
            self.status("主页面自己的提示");
            let home_rows = HOME_RESULT_ROWS.with(Cell::get);
            let home_history = self.app_history.json()?;
            receipt(self, success + 100, Ok("不匹配的工作回执".into()))?;
            let wrong_id = self.busy.as_ref().is_some_and(|job| job.id == success)
                && self.app_history.json()? == home_history;
            const SUCCESS: &str = "退出码：0\n\n完整输出🦊";
            receipt(self, success, Ok(SUCCESS.into()))?;
            let accepted_history = self.app_history.json()?;
            let success_history = run.history_id.as_deref().is_some_and(|id|
                self.app_history.order().action((plugins::SHORTCUTS, id)) == Some(0))
                && accepted_history != home_history && self.launcher_history_dirty;
            self.launcher_history_dirty = false;
            receipt(self, success, Ok("重复的工作回执".into()))?;
            let duplicate_ignored = !self.launcher_history_dirty && self.app_history.json()? == accepted_history;
            let home_kept = self.view == View::Home && get(self.search) == home
                && self.search_selection() == (4, 6) && get(self.status) == "主页面自己的提示"
                && HOME_RESULT_ROWS.with(Cell::get) == home_rows
                && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.search };
            command(self, NAV_LOG);
            let success_reopened = self.owns_process_log(success) && self.export_text() == Some(SUCCESS)
                && get(self.text) == lines(SUCCESS) && get(self.status) == "完成。"
                && self.next == success && self.busy.is_none() && self.command_home_return.is_none();

            let Some(failure) = begin_held(self, &fail) else { return Ok(false); };
            const FILE: &str = r"C:\QingDock-fixture\own-utility-report.txt";
            self.capture_done_object(HostInput::files(vec![PathBuf::from(FILE)]).map_err(|e| e.to_string())?);
            let Some(row) = self.items.iter().position(|(_, action)| matches!(action,
                Action::Registered(hit) if matches!(hit.run, Run::ObjectDetails))) else { return Ok(false); };
            self.select_row(row);
            let result = self.active_results();
            let opened_utility = self.exercise_key(VK_RETURN, result, false)
                && self.view == View::Log && self.log_process.is_none()
                && self.export_text() == Some(FILE) && self.command_home_return.is_none();
            send(self.text, EM_SETSEL, 3, 12);
            self.status("对象报告自己的提示");
            let before_failure = self.app_history.json()?;
            command(self, CANCEL);
            let unrelated_cannot_cancel = !self.can_cancel_in_view()
                && self.busy.as_ref().is_some_and(|job| job.id == failure && !job.cancel.load(Ordering::Relaxed))
                && unsafe { IsWindowVisible(self.buttons[3]) == 0 };
            const FAILURE: &str = "退出码：7\n\nstdout 合成\n[stderr]\n失败详情🦊";
            receipt(self, failure, Err(FAILURE.into()))?;
            let utility_kept = opened_utility && self.view == View::Log && self.log_process.is_none()
                && self.export_text() == Some(FILE) && get(self.text) == FILE && self.log == FILE
                && edit_selection(self.text) == (3, 12) && get(self.status) == "对象报告自己的提示"
                && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.text };
            command(self, NAV_LOG);
            let failure_reopened = self.owns_process_log(failure) && self.export_text() == Some(FAILURE)
                && get(self.text) == lines(FAILURE) && get(self.status) == "指令未成功。详情见「输出」。"
                && self.next == failure && self.busy.is_none() && self.command_home_return.is_none()
                && self.app_history.json()? == before_failure;

            let Some(hidden) = begin_held(self, &fail) else { return Ok(false); };
            let pending = get_units(self.text);
            send(self.text, EM_SETSEL, 1, 4);
            let from_more = edit_selection(self.text) == (1, 4) && unsafe {
                IsWindowVisible(self.more) != 0 && GetForegroundWindow() == self.h && GetFocus() == self.text
            };
            command(self, NAV_LOG);
            let same_owner = from_more && self.owns_process_log(hidden)
                && self.command_home_return.is_some() && self.can_cancel_in_view()
                && self.next == hidden && get_units(self.text) == pending && edit_selection(self.text) == (1, 4)
                && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.text };
            let escaped = self.exercise_key(VK_ESCAPE, self.text, false)
                && self.owns_process_log(hidden) && unsafe { IsWindowVisible(self.h) == 0 };
            let prior_foreground = unsafe { GetForegroundWindow() };
            receipt(self, hidden, Err(FAILURE.into()))?;
            let hidden_kept = escaped && self.owns_process_log(hidden) && self.command_home_return.is_some()
                && unsafe { IsWindowVisible(self.h) == 0 && GetForegroundWindow() == prior_foreground };
            self.reveal_launcher();
            let hidden_recalled = hidden_kept && self.owns_process_log(hidden) && self.command_home_return.is_some()
                && get(self.text) == lines(FAILURE) && get(self.status) == "指令未成功。详情见「输出」。"
                && unsafe { IsWindowVisible(self.h) != 0 && GetFocus() == self.text }
                && self.next == hidden && self.busy.is_none() && self.app_history.json()? == before_failure;
            command(self, NAV_HOME);
            let hidden_back = self.view == View::Home && self.command_home_return.is_none()
                && get(self.search) == format!("{FAIL} receipt fixture") && self.next == hidden;
            Self::record_smoke(format_args!(
                "process output ownership: wrong_id={wrong_id} duplicate_ignored={duplicate_ignored} home_unchanged={home_kept} success_history={success_history} success_reopened={success_reopened} newer_utility_unchanged={utility_kept} unrelated_cancel_blocked={unrelated_cannot_cancel} failure_reopened={failure_reopened} same_owner_menu={same_owner} hidden_kept={hidden_kept} hidden_recalled={hidden_recalled} back={hidden_back}"
            ));
            Ok(wrong_id && duplicate_ignored && home_kept && success_history && success_reopened && utility_kept
                && unrelated_cannot_cancel && failure_reopened && same_owner && hidden_kept && hidden_recalled && hidden_back)
        })();
        if let Some(job) = &self.busy {
            job.cancel.store(true, Ordering::Relaxed);
            if held_fixture.get() == Some(job.id) {
                self.bridge.send(Worker::Done(job.id, Err("合成工作已取消".into()), false));
                self.workers();
            } else {
                let _ = self.pump_test_reply();
            }
        }
        let idle = self.busy.is_none();
        self.config = config;
        self.config_revision = revision;
        self.settings = settings;
        self.registry = registry;
        self.app_history = history;
        self.log = log;
        self.process_output = process;
        (self.selection_input, self.selection_error, self.selection_object, self.selection_item_kinds) = selection;
        self.apps = apps;
        self.index_gen = index_gen;
        self.result_reflow_opens = old_opens;
        set(self.search, &search);
        self.switch(view);
        self.launcher_history_dirty = dirty;
        if idle { let _ = std::fs::remove_dir_all(root); }
        outcome.map(|ok| ok && idle)
    }
    fn record_smoke(args: std::fmt::Arguments<'_>) {
        use std::io::Write;
        let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") else { return };
        let log = std::path::Path::new(&path).with_file_name("QingDock-smoke.log");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(file, "{args}");
        }
    }

    fn exercise_grouped_arrows(&mut self) -> bool {
        self.select_row(0);
        self.grouped_arrow_navigation = false;
        let Some(first) = self.results.bounds(0) else { return false };
        let Some((_, below)) = (1..self.results.count())
            .filter_map(|i| self.results.bounds(i).map(|r| (i, r)))
            .filter(|(_, r)| r.left == first.left && r.top > first.top)
            .map(|(i, r)| (r.top, i))
            .min()
        else { return false };
        let Some(below_bounds) = self.results.bounds(below) else { return false };
        let Some((_, right)) = (1..self.results.count())
            .filter_map(|i| self.results.bounds(i).map(|r| (i, r)))
            .filter(|(_, r)| r.top == below_bounds.top && r.left > below_bounds.left)
            .map(|(i, r)| (r.left, i))
            .min()
        else { return false };

        self.select_row(below);
        let end = unsafe { GetWindowTextLengthW(self.search) }.max(0) as usize;
        send(self.search, EM_SETSEL, end, end as isize);
        let right_from_end = self.exercise_key(VK_RIGHT, self.search, false)
            && self.selected_row() == right as isize;
        self.select_row(0);
        self.grouped_arrow_navigation = false;
        send(self.search, EM_SETSEL, 0, 0);
        let edit_caret = !self.exercise_key(VK_RIGHT, self.search, false)
            && self.selected_row() == 0;
        let down = self.exercise_key(VK_DOWN, self.search, false)
            && self.selected_row() == below as isize
            && unsafe { GetFocus() == self.search };
        let next = self.exercise_key(VK_RIGHT, self.search, false)
            && self.selected_row() == right as isize;
        let back = self.exercise_key(VK_LEFT, self.search, false)
            && self.selected_row() == below as isize;
        let up = self.exercise_key(VK_UP, self.search, false)
            && self.selected_row() == 0;
        let resumed_text = !self.exercise_key(b'Q' as u16, self.search, false)
            && !self.exercise_key(VK_LEFT, self.search, false);
        self.select_row(below);
        let focused_grid = self.exercise_key(VK_RIGHT, self.results.hwnd(), false)
            && self.selected_row() == right as isize;
        Self::record_smoke(format_args!(
            "grouped arrows: right_at_end={right_from_end}, edit_caret={edit_caret}, down={down}, right={next}, left={back}, up={up}, typing={resumed_text}, grid_focused={focused_grid}"
        ));
        right_from_end && edit_caret && down && next && back && up && resumed_text && focused_grid
    }

    fn exercise_index_selection(&mut self) -> bool {
        self.switch(View::Home);
        let old_mode = self.settings.result_layout;
        let old_apps = std::mem::take(&mut self.apps);
        let make = |path: &str| IndexedApp {
            label: "RefreshFixture".into(), search: SearchKey::new("RefreshFixture"),
            path: PathBuf::from(path),
        };
        let other = "fixture-first.lnk";
        let target = "fixture-chosen.lnk";
        let chosen = |app: &Self, path: &str| matches!(app.items.get(app.selected_row() as usize),
            Some((_, Action::App(found))) if found == std::path::Path::new(path));
        let mut ok = true;
        for mode in [ResultLayout::List, ResultLayout::Grouped] {
            self.settings.result_layout = mode;
            self.render();
            self.apps = vec![make(other), make(target)];
            set(self.search, "RefreshFixture");
            self.rebuild();
            self.select_row(1);
            let was_selected = chosen(self, target);
            self.bridge.send(Worker::IndexReady(self.index_gen, vec![make(target), make(other)]));
            self.workers();
            let reordered = was_selected && chosen(self, target) && self.selected_row() == 0;
            self.bridge.send(Worker::IndexReady(self.index_gen, vec![make(other)]));
            self.workers();
            // Broad AI actions still match this text, so check application identities
            // rather than expecting the native result set to have a single row.
            let apps: Vec<_> = self.items.iter().filter_map(|(_, action)| match action {
                Action::App(path) => Some(path.as_path()),
                _ => None,
            }).collect();
            let only_other = apps == [std::path::Path::new(other)];
            let no_selection = self.selected_row() < 0;
            let hinted = get(self.status).contains("请重新选择");
            let removed = no_selection && only_other && !self.preview_shown && hinted;
            let next = removed && self.exercise_key(VK_DOWN, self.search, false) && chosen(self, other);
            Self::record_smoke(format_args!("background index: layout={mode:?} identity_kept={reordered} cleared_when_removed={removed} no_selection={no_selection} other_app_only={only_other} notice_visible={hinted} explicit_next={next}"));
            ok &= reordered && removed && next;

            let names: Vec<_> = (0..78).map(|i| format!("fixture-refresh-{i:02}.lnk")).collect();
            self.apps = names.iter().map(|p| make(p.as_str())).collect();
            self.rebuild();
            self.select_row(0);
            let selected = self.items[0].1.clone();
            for _ in 0..2 {
                send(self.results.hwnd(), WM_VSCROLL, SB_PAGEDOWN as usize, 0);
            }
            let row = self.results.first_visible();
            let previous = self.results.visible_bounds(row).zip(self.items.get(row));
            let displaced = row > 0 && self.results.visible_bounds(0).is_none()
                && self.selected_row() == 0;
            let kept = if let Some((bounds, (_, action))) = previous {
                let anchor = action.clone();
                let shifted = || std::iter::once(make("fixture-inserted.lnk"))
                    .chain(names.iter().map(|p| make(p.as_str()))).collect();
                self.bridge.send(Worker::IndexReady(self.index_gen, shifted()));
                self.workers();
                let selected_kept = usize::try_from(self.selected_row()).ok()
                    .and_then(|i| self.items.get(i))
                    .is_some_and(|(_, action)| selected.same_target(action));
                let location = self.items.iter().position(|(_, action)| anchor.same_target(action));
                let new_bounds = location.and_then(|i| self.results.visible_bounds(i));
                let anchor_kept = location.is_some_and(|i| i != row)
                    && new_bounds.is_some_and(|r| r.top.abs_diff(bounds.top) <= 1);
                let selected_index = self.selected_row();
                self.bridge.send(Worker::IndexReady(self.index_gen, shifted()));
                self.workers();
                let unchanged = self.selected_row() == selected_index && new_bounds.is_some()
                    && location.and_then(|i| self.results.visible_bounds(i)).map(|r| r.top)
                        == new_bounds.map(|r| r.top);
                Self::record_smoke(format_args!(
                    "background viewport: layout={mode:?} displaced={displaced} row={row} new_row={location:?} old_top={} new_top={:?} anchor_kept={anchor_kept} selection_kept={selected_kept} unchanged={unchanged}",
                    bounds.top, new_bounds.map(|r| r.top),
                ));
                displaced && anchor_kept && selected_kept && unchanged && self.view == View::Home
            } else { false };
            ok &= kept;
        }
        self.apps = old_apps;
        self.settings.result_layout = old_mode;
        set(self.search, "");
        self.render();
        ok
    }
    fn exercise_registered_pins(&mut self) -> bool {
        self.switch(View::Home);
        let original = std::mem::take(&mut self.pins);
        let text = "rw 仅用于测试的选区";
        set(self.search, text);
        self.rebuild();
        let ready = self.items.iter().position(|(_, action)|
            matches!(action, Action::Registered(m) if m.id == "qingdock.anywhere/rw"));
        let passed = if let Some(index) = ready {
            self.select_row(index);
            let id = "qingdock.anywhere/rw";
            let pinned = self.change_action_pin(id, Surface::Selection).is_ok()
                && self.pins.pinned(Surface::Selection, id) && !self.pins.pinned(Surface::Launcher, id);
            let empty = self.registry.query_input(Surface::Selection, &HostInput::None, false);
            let no_forced_match = empty.iter().all(|m| m.id != id)
                && empty.iter().any(|m| m.id == "core/sys")
                && self.change_action_pin("core/panel/settings", Surface::Launcher).is_err();
            let preserved = matches!(self.items.get(self.selected_row() as usize),
                Some((label, Action::Registered(m))) if m.id == id && !label.starts_with('★'));
            let removed = self.change_action_pin(id, Surface::Selection).is_ok()
                && !self.pins.pinned(Surface::Selection, id) && self.busy.is_none();
            Self::record_smoke(format_args!("plugin pin targets: panel_only={pinned} eligibility_kept={no_forced_match} selected={preserved} unpin_no_execute={removed}"));
            pinned && no_forced_match && preserved && removed
        } else { false };
        let held_key = if self.test && std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
        {
            let mode = self.settings.result_layout;
            let feedback = self.home_feedback.borrow().clone();
            // Drain the fixture's queued EN_CHANGE before measuring exact rows.
            self.dispatch_native_message(&MSG {
                hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
            });
            let mut ok = true;
            for layout in [ResultLayout::List, ResultLayout::Grouped] {
                self.settings.result_layout = layout;
                self.layout();
                self.reveal();
                let focus = if layout == ResultLayout::List { self.search } else { self.results.hwnd() };
                ok &= self.exercise_held_pin_key(focus, Surface::Launcher, "qingdock.anywhere/rw", "qingdock.anywhere/ask");
            }
            self.settings.result_layout = mode;
            self.layout();
            self.focus();
            self.status(&feedback);
            ok
        } else { true };
        self.pins = original;
        set(self.search, "");
        self.rebuild();
        passed && held_key
    }

    // Use owned Win32 keyboard messages, not physical keystrokes. App::test
    // keeps pin changes in memory and prevents touching the user's pin file.
    fn exercise_held_pin_key(&mut self, focus: HWND, surface: Surface, a: &str, b: &str) -> bool {
        if !self.test || unsafe {
            GetForegroundWindow() != self.h || GetAncestor(focus, GA_ROOT) != self.h
                || IsWindowVisible(focus) == 0
        } {
            Self::record_smoke(format_args!("held F2 pin: surface={surface:?} owned_focus=false"));
            return false;
        }
        let view = self.view;
        unsafe { SetFocus(focus); }
        let owned_focus = |app: &Self| app.view == view && unsafe {
            GetFocus() == focus && GetForegroundWindow() == app.h
        };
        let choose = |app: &Self, id: &str| {
            let row = app.items.iter().position(|(_, action)|
                matches!(action, Action::Registered(hit) if hit.surface == surface && hit.id == id));
            if let Some(row) = row { app.select_row(row); }
            row.is_some()
        };
        let selected = |app: &Self, id: &str, pinned: bool| {
            matches!(app.items.get(app.selected_row() as usize), Some((label, Action::Registered(hit)))
                if hit.surface == surface && hit.id == id && label.starts_with('★') == pinned)
                && app.pins.pinned(surface, id) == pinned
        };
        if !owned_focus(self) || !choose(self, a) || !selected(self, a, false) || self.pins.pinned(surface, b) {
            Self::record_smoke(format_args!("held F2 pin: surface={surface:?} eligible_start=false"));
            return false;
        }

        if view == View::Home { send(self.search, EM_SETSEL, 3, 8); }
        let query = (get(self.search), self.search_selection());
        let before_pins = serde_json::to_vec(&self.pins).ok();
        let before_history = self.app_history.json().ok();
        let next = self.next;
        let prior_opens = self.result_reflow_opens.replace(Vec::new());
        let receipt = |app: &Self| (
            serde_json::to_vec(&app.pins).ok(),
            app.items.iter().map(|(label, _)| label.clone()).collect::<Vec<_>>(),
            app.selected_row(), get(app.status), app.action_stamp(),
            HOME_RESULT_ROWS.with(Cell::get), app.pick_generation,
        );
        const PREVIOUS: isize = 1 << 30;
        const RELEASE: isize = PREVIOUS | (1 << 31) | 1;
        let key = |app: &mut Self, message: u32, l_param: isize| {
            app.dispatch_native_message(&MSG {
                hwnd: focus, message, wParam: VK_F2 as usize, lParam: l_param,
                ..unsafe { std::mem::zeroed() }
            });
        };
        let ime = if focus == self.search {
            let before = receipt(self);
            send(focus, WM_IME_NOTIFY, IMN_OPENCANDIDATE, 1);
            key(self, WM_KEYDOWN, 1);
            key(self, WM_KEYUP, RELEASE);
            send(focus, WM_IME_NOTIFY, IMN_CLOSECANDIDATE, 1);
            receipt(self) == before
        } else { true };
        key(self, WM_KEYDOWN, 1);
        let first = selected(self, a, true) && !self.pins.pinned(surface, b);
        let after_a = receipt(self);
        let mut repeats = true;
        for count in [1, 4] {
            key(self, WM_KEYDOWN, PREVIOUS | count);
            repeats &= receipt(self) == after_a;
        }
        let moved = choose(self, b) && selected(self, b, false);
        let after_move = receipt(self);
        key(self, WM_KEYDOWN, PREVIOUS | 1);
        let moved_repeat = receipt(self) == after_move && self.pins.pinned(surface, a) && selected(self, b, false);
        key(self, WM_KEYUP, RELEASE);
        let release = receipt(self) == after_move;

        key(self, WM_KEYDOWN, 1);
        let fresh_b = selected(self, b, true) && self.pins.pinned(surface, a);
        key(self, WM_KEYUP, RELEASE);
        let returned = choose(self, a);
        key(self, WM_KEYDOWN, 1);
        let unpinned_a = selected(self, a, false) && self.pins.pinned(surface, b);
        key(self, WM_KEYUP, RELEASE);
        let cleanup_target = choose(self, b);
        key(self, WM_KEYDOWN, 1);
        key(self, WM_KEYUP, RELEASE);
        let restored = cleanup_target && selected(self, b, false)
            && before_pins.is_some() && serde_json::to_vec(&self.pins).ok() == before_pins;
        let kept = owned_focus(self) && (get(self.search), self.search_selection()) == query;
        let quiet = self.next == next && self.busy.is_none() && self.app_history.json().ok() == before_history
            && self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty);
        self.result_reflow_opens = prior_opens;
        Self::record_smoke(format_args!(
            "held F2 pin: surface={surface:?} home_layout={:?} ime={ime} first={first} repeats={repeats} moved={moved} moved_repeat={moved_repeat} release={release} fresh_b={fresh_b} unpinned_a={unpinned_a} restored={restored} kept={kept} no_execution={quiet}",
            self.settings.result_layout,
        ));
        ime && first && repeats && moved && moved_repeat && release && fresh_b && returned
            && unpinned_a && restored && kept && quiet
    }

    fn exercise_v03_result_reflow(&mut self) -> bool {
        // Uses live settings and window geometry on the owned hosted window.
        if !self.test
            || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        let root =
            std::env::temp_dir().join(format!("QingDock-result-reflow-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() {
            return false;
        }
        let previous_config = std::mem::replace(&mut self.config, root.join("config.json"));
        let previous_exe = std::mem::replace(&mut self.exe, root.clone());
        let previous_revision = self.config_revision.replace(ConfigRevision::Missing);
        let previous_settings = std::mem::replace(
            &mut self.settings,
            Settings {
                mouse_side_button: "Off".into(),
                launcher_hotkey: "Ctrl+Alt+F7".into(),
                selection_hotkey: "Ctrl+Alt+F8".into(),
                presets: vec![],
                shortcuts: vec![],
                ..Settings::default()
            },
        );
        let previous_hotkeys = std::mem::take(&mut self.hotkeys);
        let previous_apps = std::mem::take(&mut self.apps);
        // This fixture supplies the app index, including while the clipboard pump runs.
        let previous_index_gen = self.index_gen;
        self.index_gen = self.index_gen.wrapping_add(1);
        let previous_history = std::mem::take(&mut self.app_history);
        // Live appearance commits leave the registry alone. Load the bundled
        // object actions explicitly from the owned fixture's empty directory.
        let previous_registry = std::mem::replace(
            &mut self.registry,
            Registry::load(&self.settings, &root, &root),
        );
        let previous_pins = std::mem::take(&mut self.pins);
        let previous_feedback = self.home_feedback.replace(String::new());
        let previous_mouse = self.mouse_registration_issue.take();
        let previous_search = get(self.search);
        let mut window = RECT::default();
        unsafe {
            GetWindowRect(self.h, &mut window);
        }
        let dpi = unsafe { GetDpiForWindow(self.h) }.max(96) as i32;
        let mut previous_icons = None;
        let previous_fixture_icons = self.scroll_fixture_icons;
        const QUERY: &str = "原🦊始 查询 ";
        const RANGE: (u32, u32) = (1, 3);
        let label = "QingDock 窄窗 Mixed 名称 Visual Studio Code · 开发工具名称".repeat(3);
        let fixture_app = |index| IndexedApp {
            label: label.clone(),
            search: SearchKey::new(QUERY.trim()),
            path: root.join(format!("target-{index:02}.lnk")),
        };
        let target_index = 8;
        let target_path = fixture_app(target_index).path;
        let target = Action::App(target_path.clone());
        self.apps = (0..24).map(fixture_app).collect();
        let replace_index = |app: &mut Self, apps| {
            app.bridge
                .tx
                .send(Worker::IndexReady(app.index_gen, apps))
                .ok()?;
            app.dispatch_native_message(&MSG {
                hwnd: app.h,
                message: WORK_MSG,
                ..unsafe { std::mem::zeroed() }
            });
            Some(())
        };
        let press_enter = |app: &mut Self| {
            app.dispatch_native_message(&MSG {
                hwnd: app.search,
                message: WM_KEYDOWN,
                wParam: VK_RETURN as usize,
                lParam: 1,
                ..unsafe { std::mem::zeroed() }
            });
        };
        let pump = |app: &mut Self| {
            app.dispatch_native_message(&MSG {
                hwnd: app.h,
                message: WM_NULL,
                ..unsafe { std::mem::zeroed() }
            })
        };
        let resize = |app: &mut Self, width| {
            unsafe {
                SetWindowPos(
                    app.h,
                    null_mut(),
                    0,
                    0,
                    width,
                    window.bottom - window.top,
                    SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            pump(app);
        };
        let chosen = |app: &Self| {
            app.items
                .get(app.results.selected() as usize)
                .is_some_and(|(_, action)| action.same_target(&target))
        };
        let report_phase = |app: &Self, layout: ResultLayout, phase: &str| {
            let view_home = app.view == View::Home;
            let view_settings = app.view == View::Settings;
            let settings_layout = app.settings.result_layout;
            let results_layout = app.results.mode();
            let native_view = app.results.native_view();
            let selected_row = app.results.selected();
            let target_preserved = chosen(app);
            let input_preserved = get(app.search) == QUERY;
            let range = app.search_selection();
            let range_preserved = range == RANGE;
            let input_focus = unsafe { GetFocus() == app.search };
            let host_foreground = unsafe { GetForegroundWindow() == app.h };
            Self::record_smoke(format_args!(
                "v03 reflow stage: layout={layout:?} phase={phase} home={view_home} settings={view_settings} saved_layout={settings_layout:?} results_layout={results_layout:?} native_view={native_view} target={target_preserved} row={selected_row} input={input_preserved} range={range:?} range_preserved={range_preserved} input_focus={input_focus} host_foreground={host_foreground}"
            ));
            use windows_sys::Win32::UI::Controls::{LV_VIEW_DETAILS, LV_VIEW_ICON, LV_VIEW_TILE};
            let native_layout = match layout {
                ResultLayout::List => native_view == LV_VIEW_DETAILS as isize,
                ResultLayout::Grouped => native_view == LV_VIEW_TILE as isize
                    || native_view == LV_VIEW_ICON as isize,
            };
            view_home && settings_layout == layout && results_layout == layout && native_layout
                && target_preserved && input_preserved && range_preserved && input_focus
        };
        self.result_reflow_opens = Some(Vec::new());
        let observed = (|| -> Option<bool> {
            self.switch(View::Home);
            self.reveal();
            set(self.search, QUERY);
            pump(self);
            resize(self, 810 * dpi / 96);
            let row = self
                .items
                .iter()
                .position(|(_, action)| action.same_target(&target))?;
            self.select_row(row);
            send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
            let history = self.app_history.json().ok()?;
            use launcher_theme::ThemeChoice;
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F4;
            let initial = "{\"UiTheme\":\"Dark\",\"DoublePinyin\":\"Off\",\"UnrelatedFixture\":{\"Keep\":true}}\n";
            std::fs::write(&self.config, initial).ok()?;
            self.config_revision = Some(ConfigRevision::File(initial.into()));
            self.settings.ui_theme = ThemeChoice::Dark;
            self.settings.double_pinyin = crate::search::ShuangpinScheme::Off;
            self.graphical_settings().ok()?;
            let host_draft = self.settings_panel.as_ref()?.stage_host_language_fixture("ja");
            let category = self.settings_panel.as_ref()?.select_appearance_category_fixture();
            pump(self);
            let panel_hwnd = self.settings_panel.as_ref()?.hwnd();
            let theme_combo = self.settings_panel.as_ref()?.focus_appearance_theme_fixture()?;
            let key = |app: &mut Self, vk: u16| {
                app.dispatch_native_message(&MSG {
                    hwnd: unsafe { GetFocus() },
                    message: WM_KEYDOWN,
                    wParam: vk as usize,
                    lParam: 1,
                    ..unsafe { std::mem::zeroed() }
                });
            };
            let panel_state = |app: &Self, theme, dropped, error: &str| {
                app.view == View::Settings && app.settings_panel.as_ref().is_some_and(|panel| {
                    panel.hwnd() == panel_hwnd && panel.appearance_theme_fixture(theme, dropped, error)
                        && panel.host_language_draft_is("ja")
                })
            };
            let disk_is = |app: &Self, expected: &str| {
                std::fs::read_to_string(&app.config).is_ok_and(|data| data == expected)
            };
            key(self, VK_F4);
            key(self, VK_DOWN);
            let highlighted = host_draft && category && panel_state(self, ThemeChoice::Light, true, "")
                && self.settings.ui_theme == ThemeChoice::Dark && disk_is(self, initial);
            key(self, VK_ESCAPE);
            let canceled = panel_state(self, ThemeChoice::Dark, false, "")
                && self.settings.ui_theme == ThemeChoice::Dark && disk_is(self, initial);

            key(self, VK_F4);
            key(self, VK_DOWN);
            key(self, VK_RETURN);
            let saved_theme = initial.replacen("\"Dark\"", "\"Light\"", 1);
            let theme_committed = panel_state(self, ThemeChoice::Light, false, "")
                && self.settings.ui_theme == ThemeChoice::Light && disk_is(self, &saved_theme)
                && self.settings.double_pinyin == crate::search::ShuangpinScheme::Off;

            // An external edit of the owned fixture invalidates this settings revision.
            let external = format!(" {saved_theme}");
            std::fs::write(&self.config, &external).ok()?;
            if unsafe { GetFocus() } == theme_combo {
                key(self, VK_UP);
            }
            let conflict = panel_state(self, ThemeChoice::Light, false, SETTINGS_FILE_CONFLICT)
                && self.settings.ui_theme == ThemeChoice::Light && disk_is(self, &external);
            std::fs::write(&self.config, &saved_theme).ok()?;
            key(self, VK_ESCAPE);
            let home_restored = report_phase(self, ResultLayout::List, "after_theme_escape");
            Self::record_smoke(format_args!(
                "live appearance: highlighted={highlighted} canceled={canceled} accepted={theme_committed} conflict={conflict} home_restored={home_restored}"
            ));
            let mut passed = highlighted && canceled && theme_committed && conflict && home_restored;
            for (from, layout) in [
                (ResultLayout::List, ResultLayout::Grouped),
                (ResultLayout::Grouped, ResultLayout::List),
            ] {
                let row = self.selected_row() as usize;
                let started = report_phase(self, from, "before_settings");
                self.graphical_settings().ok()?;
                report_phase(self, layout, "settings_open");
                let category_requested = self.settings_panel.as_ref()?.select_appearance_category_fixture();
                pump(self);
                let staged = category_requested
                    && self.settings_panel.as_ref()?.stage_result_layout_fixture(from, layout);
                Self::record_smoke(format_args!(
                    "v03 reflow settings: from={from:?} to={layout:?} category_requested={category_requested} layout_staged={staged}"
                ));
                if !staged {
                    return Some(false);
                }
                pump(self);
                let committed_in_panel = self.view == View::Settings && self.settings.result_layout == layout
                    && ConfigRevision::read(&self.config).and_then(|revision| revision.settings())
                        .is_ok_and(|settings| settings.result_layout == layout);
                let focus = unsafe { GetFocus() };
                self.dispatch_native_message(&MSG {
                    hwnd: focus, message: WM_KEYDOWN, wParam: VK_ESCAPE as usize,
                    ..unsafe { std::mem::zeroed() }
                });
                let saved = report_phase(self, layout, "after_live_commit_and_escape") && committed_in_panel;
                resize(self, 650 * dpi / 96);

                let preserved = report_phase(self, layout, "after_resize") && started && saved;
                let bounds = self.results.visible_bounds(row)?;
                let mut client = RECT::default();
                unsafe {
                    GetClientRect(self.results.hwnd(), &mut client);
                }
                let point = POINT {
                    x: (bounds.left + bounds.right) / 2,
                    y: (bounds.top + bounds.bottom) / 2,
                };
                let within_bounds = bounds.left >= 0
                    && bounds.right <= client.right
                    && self.results.hit(point) == Some(row);
                let full_name = {
                    let mut buffer = [0u16; 512];
                    let info = NMLVGETINFOTIPW {
                        hdr: NMHDR {
                            hwndFrom: self.results.hwnd(),
                            idFrom: RESULTS as usize,
                            code: LVN_GETINFOTIPW,
                        },
                        iItem: row as i32,
                        pszText: buffer.as_mut_ptr(),
                        cchTextMax: buffer.len() as i32,
                        ..unsafe { std::mem::zeroed() }
                    };
                    send(
                        self.h,
                        WM_NOTIFY,
                        RESULTS as usize,
                        &info as *const NMLVGETINFOTIPW as isize,
                    );
                    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
                    String::from_utf16_lossy(&buffer[..len]) == label
                };
                if self.items.len() != 24 || !self.items.iter().all(|(name, action)| {
                    name == &label && matches!(action, Action::App(_))
                }) {
                    return None;
                }
                // Exercise Enter before the arrow helper can refocus the edit
                // or change the selected row.
                if self.view == View::Home && unsafe { GetFocus() == self.search } {
                    press_enter(self);
                }
                let fresh_exact = std::mem::take(self.result_reflow_opens.as_mut()?)
                    == [(target_path.clone(), false)];
                let navigation = self.exercise_key(VK_DOWN, self.search, false)
                    && !chosen(self)
                    && self.exercise_key(VK_UP, self.search, false)
                    && chosen(self);
                let held_enter = self.exercise_key(VK_RETURN, self.search, true);
                let quiet = held_enter
                    && self.result_reflow_opens.as_ref()?.is_empty()
                    && self.busy.is_none()
                    && self.app_history.json().ok()? == history;

                let remaining = (0..24).filter(|&i| i != target_index).map(fixture_app).collect();
                replace_index(self, remaining)?;
                let invalidated = self.view == View::Home
                    && unsafe { GetFocus() == self.search }
                    && self.selected_row() == -1
                    && self.items.len() == 23
                    && get(self.status).contains("原选中项已不在结果中");
                press_enter(self);
                let no_stale_dispatch = self.result_reflow_opens.as_ref()?.is_empty()
                    && self.busy.is_none() && self.app_history.json().ok()? == history;
                // Each leg restores the opposite index order from its own start.
                let restored_index = match layout {
                    ResultLayout::Grouped => (0..24).rev().map(fixture_app).collect(),
                    ResultLayout::List => (0..24).map(fixture_app).collect(),
                };
                replace_index(self, restored_index)?;
                let restored = self.items.iter().position(|(_, action)| action.same_target(&target))?;
                let stayed_unselected = self.selected_row() == -1;
                let reordered = restored != row;
                Self::record_smoke(format_args!("v03 result reflow: layout={layout:?} identity_focus_range={preserved} geometry_hit={within_bounds} full_name={full_name} arrows={navigation} no_launch={quiet} fresh_enter_exact={fresh_exact} invalidated={invalidated} stale_enter_zero={no_stale_dispatch} restored_unselected={stayed_unselected} reordered={reordered} old_row={row} restored_row={restored}"));
                passed &= preserved && within_bounds && full_name && navigation && quiet
                    && fresh_exact && invalidated && no_stale_dispatch && stayed_unselected && reordered;
                self.select_row(restored);
                send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
                resize(self, 810 * dpi / 96);
            }
            // Continue from the live Settings commit with the same draft and native results.
            let combined = passed && report_phase(self, ResultLayout::List, "before_object_paste")
                && self.exercise_native_launcher_object_paste();
            if !combined { return Some(false); }
            use windows_sys::Win32::UI::Controls::{LVITEMW, LVM_GETITEMTEXTW, LV_VIEW_DETAILS, LV_VIEW_TILE};
            const CODE: &str = "Visual Studio Code";
            const RESOURCE: &str = "资源管理器";
            // The existing scroll fixture writes opaque BGRA [60, a0, ff, ff].
            const FIXTURE_COLOR: u32 = 0x0060_a0ff;
            let Some(code_path) = app_icons::create_scroll_fixture(&root, 1).and_then(|mut paths| paths.pop()) else {
                Self::record_smoke(format_args!("result title marks: owned icon fixture unavailable"));
                return Some(false);
            };
            previous_icons = Some(std::mem::replace(&mut self.icons, app_icons::IconCache::for_fixture(self.h, &root)));
            self.scroll_fixture_icons = false;
            let capture_path = std::env::var_os("QINGDOCK_CI_CAPTURE").map(PathBuf::from)?;
            let capture = |app: &Self, name| unsafe { GetForegroundWindow() == app.h }
                && launcher_theme::capture_fixture(app.h, &capture_path.with_file_name(name)).is_ok();
            let app_row = |app: &Self, path: &Path| {
                app.items.iter().position(|(_, action)| matches!(action, Action::App(p) if p == path))
            };
            let native_label = |app: &Self, row: usize, expected: &str| {
                let mut label = [0u16; 64];
                let mut item = LVITEMW { iSubItem: 0, pszText: label.as_mut_ptr(),
                    cchTextMax: label.len() as i32, ..unsafe { std::mem::zeroed() } };
                let len = send(app.results.hwnd(), LVM_GETITEMTEXTW, row, &mut item as *mut LVITEMW as isize);
                label.get(..len.max(0) as usize).is_some_and(|units| units.iter().copied().eq(expected.encode_utf16()))
            };
            let rival_path = root.join("hit-vs.lnk");
            let resource_path = root.join("hit-resource.lnk");
            let mut hit_paint = true;
            self.apps = vec![
                IndexedApp { label: CODE.into(), search: SearchKey::new(CODE), path: code_path.clone() },
                IndexedApp { label: "VS".into(), search: SearchKey::new("VS"), path: rival_path.clone() },
                IndexedApp { label: RESOURCE.into(), search: SearchKey::new(RESOURCE), path: resource_path.clone() },
                IndexedApp { label: "记事本".into(),
                    search: SearchKey::new("HiddenFixtureAlias"), path: root.join("hit-alias.lnk") },
            ];
            for (layout, theme) in [(ResultLayout::List, ThemeChoice::Light),
                                    (ResultLayout::Grouped, ThemeChoice::Dark)] {
                self.settings.result_layout = layout;
                self.settings.ui_theme = theme;
                self.refresh_theme();
                resize(self, 980 * dpi / 96);
                // The second leg uses the same width, so native WM_SIZE may
                // not apply the new result layout. Run the normal layout path.
                self.layout();
                self.focus();
                if layout == ResultLayout::List {
                    set(self.search, "vs");
                    pump(self);
                    let before_row = app_row(self, &code_path);
                    let two_matches = self.items.len() == 2 && before_row == Some(1)
                        && app_row(self, &rival_path) == Some(0) && self.selected_row() == 0
                        && unsafe { GetFocus() == self.search };
                    let painted_icon = |app: &Self, row| app.results.smoke_painted_title(row, Some(FIXTURE_COLOR));
                    let placeholder = before_row.is_some_and(|row| {
                        painted_icon(self, Some(row)) == (2, true, false)
                    });
                    self.scroll_fixture_icons = true;
                    self.request_visible_icons();
                    let loaded = self.pump_paste_test(2000, |app| app.icons.get(&code_path).is_some());
                    let handle = self.icons.get(&code_path);
                    let wide_icon = before_row.is_some_and(|row| {
                        painted_icon(self, Some(row)) == (2, true, true) && native_label(self, row, CODE)
                    });
                    let wide_capture = capture(self, "QingDock-title-vs-list-fixture.bmp");
                    let narrow_query = |app: &mut Self| {
                        send(app.search, EM_SETSEL, 2, 2);
                        app.dispatch_native_message(&MSG { hwnd: app.search, message: WM_CHAR,
                            wParam: b'c' as usize, lParam: 1, ..unsafe { std::mem::zeroed() } });
                        pump(app);
                    };
                    narrow_query(self);
                    let narrowed = get(self.search) == "vsc" && self.items.len() == 1
                        && app_row(self, &code_path) == Some(0) && app_row(self, &rival_path).is_none();
                    let narrow_icon = painted_icon(self, Some(0)) == (3, true, true) && native_label(self, 0, CODE);
                    let cache_retained = handle.is_some() && self.icons.get(&code_path) == handle;
                    let narrow_capture = capture(self, "QingDock-title-vsc-list-fixture.bmp");
                    self.scroll_fixture_icons = false;
                    Self::record_smoke(format_args!(
                        "result icon narrowing: two_matches={two_matches} placeholder={placeholder} loaded={loaded} wide_icon={wide_icon} narrowed={narrowed} narrow_icon={narrow_icon} cache_retained={cache_retained} captures={wide_capture}/{narrow_capture}"
                    ));
                    hit_paint &= two_matches && placeholder && loaded && wide_icon && narrowed && narrow_icon
                        && cache_retained && wide_capture && narrow_capture;

                    // A warm layout switch must paint from the existing cached
                    // HICON immediately, without allowing any new worker request.
                    let paints_code = |app: &Self, row, phase: &str| {
                        let path = app_row(app, &code_path) == Some(row);
                        let cached = handle.is_some() && app.icons.get(&code_path) == handle;
                        let label = native_label(app, row, CODE);
                        let (pixel, diagnostics) = app.results.smoke_icon_diagnostics(row, FIXTURE_COLOR, handle);
                        Self::record_smoke(format_args!(
                            "result icon detail: phase={phase} row={row} path={path} cached={cached} label={label} {diagnostics}"
                        ));
                        path && cached && label && pixel
                    };
                    let switch_layout = |app: &mut Self, mode, phase: &str| {
                        send(app.search, EM_SETSEL, 1, 3);
                        let range = app.search_selection();
                        let first = app.results.first_visible();
                        app.settings.result_layout = mode;
                        app.layout();
                        let native = match mode {
                            ResultLayout::List => LV_VIEW_DETAILS,
                            ResultLayout::Grouped => LV_VIEW_TILE,
                        };
                        let pixels = paints_code(app, 0, phase);
                        let mode_ready = app.results.mode() == mode && app.results.native_view() == native as isize;
                        let candidates = get(app.search) == "vsc" && app.items.len() == 1;
                        let selected = app.selected_row() == 0;
                        let viewport = app.results.first_visible() == first && app.results.visible_bounds(0).is_some();
                        let range_kept = range == (1, 3) && app.search_selection() == range;
                        let focus = unsafe { GetFocus() == app.search };
                        Self::record_smoke(format_args!(
                            "result icon layout: phase={phase} mode_ready={mode_ready} candidates={candidates} selected={selected} viewport={viewport} range_kept={range_kept} focus={focus}"
                        ));
                        mode_ready && candidates && pixels && selected && viewport && range_kept && focus
                    };
                    let grouped_warm = switch_layout(self, ResultLayout::Grouped, "grouped_warm");
                    set(self.search, "vs");
                    pump(self);
                    let wide_pixels = paints_code(self, 1, "grouped_vs");
                    let grouped_wide = self.items.len() == 2 && app_row(self, &rival_path) == Some(0)
                        && wide_pixels;
                    narrow_query(self);
                    let narrow_pixels = paints_code(self, 0, "grouped_vsc");
                    let grouped_narrow = get(self.search) == "vsc" && self.items.len() == 1
                        && narrow_pixels;
                    let list_warm = switch_layout(self, ResultLayout::List, "list_warm");
                    Self::record_smoke(format_args!(
                        "result icon reflow: grouped_warm={grouped_warm} grouped_vs={grouped_wide} grouped_vsc={grouped_narrow} list_warm={list_warm}"
                    ));
                    hit_paint &= grouped_warm && grouped_wide && grouped_narrow && list_warm;
                } else {
                    set(self.search, "vsc");
                    pump(self);
                }
                let full_native_label = native_label(self, 0, CODE);
                let focus_before_paint = unsafe { GetFocus() };
                let row_before_paint = self.selected_row();
                let visible_spans = self.results.smoke_painted_marks();
                let results_layout = self.results.mode();
                let native_view = self.results.native_view();
                let native_layout = results_layout == layout && match layout {
                    ResultLayout::List => native_view == LV_VIEW_DETAILS as isize,
                    ResultLayout::Grouped => native_view == LV_VIEW_TILE as isize,
                };
                let selected_row = self.selected_row();
                let input_focus = unsafe { GetFocus() == self.search };
                let paint_kept_focus_and_row = unsafe { GetFocus() == focus_before_paint }
                    && selected_row == row_before_paint;
                let native_focus = native_layout && selected_row == 0 && input_focus
                    && paint_kept_focus_and_row;
                set(self.search, "studio");
                pump(self);
                let same_row_repaint = self.items.len() == 1 && self.items[0].0 == "Visual Studio Code"
                    && self.results.smoke_painted_marks() == 1;
                set(self.search, "HiddenFixtureAlias");
                pump(self);
                let alias_plain = self.items.len() == 1 && self.items[0].0 == "记事本"
                    && self.results.smoke_painted_marks() == 0;
                Self::record_smoke(format_args!(
                    "result title marks: layout={layout:?} theme={theme:?} results_layout={results_layout:?} native_view={native_view} selected_row={selected_row} input_focus={input_focus} paint_kept_focus_and_row={paint_kept_focus_and_row} visible_spans={visible_spans} native_focus={native_focus} full_native_label={full_native_label} same_row_repaint={same_row_repaint} alias_plain={alias_plain}"
                ));
                hit_paint &= visible_spans == 3 && native_focus && full_native_label
                    && same_row_repaint && alias_plain;
                if layout == ResultLayout::Grouped {
                    set(self.search, "资源");
                    pump(self);
                    // The same query also matches the built-in System Overview title.
                    let fixture_row = app_row(self, &resource_path);
                    let system_match = self.items.iter().any(|(_, action)| {
                        matches!(action, Action::Registered(hit) if hit.id == plugins::SYSTEM_RESOURCE)
                    });
                    let native_tile = self.results.mode() == ResultLayout::Grouped
                        && self.results.native_view() == LV_VIEW_TILE as isize;
                    let label = fixture_row.is_some_and(|row| native_label(self, row, RESOURCE));
                    let focus = unsafe { GetFocus() == self.search };
                    let selection = self.selected_row();
                    let target_selected = fixture_row.is_some_and(|row| selection == row as isize);
                    let (spans, full_title, _) = fixture_row.map_or((0, false, false), |row| {
                        self.results.smoke_painted_title(Some(row), None)
                    });
                    let screenshot = capture(self, "QingDock-title-resource-grouped-fixture.bmp");
                    let stable = focus && unsafe { GetFocus() == self.search }
                        && self.selected_row() == selection && app_row(self, &resource_path) == fixture_row;
                    Self::record_smoke(format_args!(
                        "result CJK marks: matches={} fixture_row={fixture_row:?} selection={selection} system_match={system_match} native_tile={native_tile} target_selected={target_selected} label={label} spans={spans} full_title={full_title} stable={stable} capture={screenshot}",
                        self.items.len()
                    ));
                    hit_paint &= native_tile && target_selected && system_match && label
                        && spans == 1 && full_title && stable && screenshot;
                }
            }
            let inline_layout = self.exercise_inline_home_layout(&root, &code_path)?;
            let double_pinyin = self.exercise_live_double_pinyin(&root)?;
            Some(hit_paint && inline_layout && double_pinyin && self.result_reflow_opens.as_ref()?.is_empty())
        })();
        if let Some(icons) = previous_icons {
            self.icons = icons;
        }
        self.scroll_fixture_icons = previous_fixture_icons;
        self.result_reflow_opens = None;
        self.settings_panel = None;
        self.settings_home_layout = None;
        self.hotkeys.clear(self.h);
        self.hotkeys = previous_hotkeys;
        self.config = previous_config;
        self.exe = previous_exe;
        self.config_revision = previous_revision;
        self.settings = previous_settings;
        self.apps = previous_apps;
        self.index_gen = previous_index_gen;
        self.app_history = previous_history;
        self.registry = previous_registry;
        self.pins = previous_pins;
        self.mouse_registration_issue = previous_mouse;
        set(self.search, &previous_search);
        self.switch(View::Home);
        self.status(&previous_feedback);
        resize(self, window.right - window.left);
        let _ = std::fs::remove_dir_all(root);
        observed.unwrap_or(false)
    }

    fn exercise_inline_home_layout(&mut self, root: &Path, icon_path: &Path) -> Option<bool> {
        use windows_sys::Win32::UI::{
            Controls::{LVIF_IMAGE, LVITEMW, LVM_GETITEMW, LV_VIEW_DETAILS, LV_VIEW_TILE},
            Input::KeyboardAndMouse::VK_SPACE,
        };
        const INITIAL: &str = "{ \"ResultLayout\" : \"List\", \"PanelGrid\":true, \"OtherFixture\":[1,2] }\n";
        let grouped_config = INITIAL.replace("\"List\"", "\"Grouped\"");
        let external = format!(" {grouped_config}");
        let (list, grid) = (self.home_layout_buttons[0], self.home_layout_buttons[1]);
        let foreground = || unsafe { GetForegroundWindow() };
        let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let key = |app: &mut Self, target, message, vk: u16, repeated| app.dispatch_native_message(&MSG {
            hwnd: target, message, wParam: vk as usize, lParam: if repeated { 1 << 30 } else { 1 },
            ..unsafe { std::mem::zeroed() }
        });
        let active = |app: &Self, expected| {
            let native = if expected == ResultLayout::List { LV_VIEW_DETAILS } else { LV_VIEW_TILE };
            app.settings.result_layout == expected && app.results.mode() == expected
                && app.results.native_view() == native as isize
                && HOME_LAYOUT_CHOICES.into_iter().zip(app.home_layout_buttons).all(|((_, mode, off, on), button)| {
                    let selected = mode == expected;
                    let label = if selected { on } else { off };
                    (unsafe { IsWindowVisible(button) != 0
                        && (GetWindowLongPtrW(button, GWLP_USERDATA) != 0) == selected })
                        && get(button) == label
                })
        };
        let stored = |app: &Self, expected: &str| std::fs::read_to_string(&app.config).is_ok_and(|s| s == expected);
        let layout_receipt = || HOME_RESULT_ROWS.with(Cell::get);
        let input_receipt = || INPUT_EPOCH.with(InputEpoch::current);
        let row_for = |app: &Self, path: &Path| app.items.iter().position(|(_, item)|
            matches!(item, Action::App(found) if found == path));
        let native_icon = |app: &Self, row: usize| {
            let mut item = LVITEMW { mask: LVIF_IMAGE, iItem: row as i32, iImage: -1,
                ..unsafe { std::mem::zeroed() } };
            send(app.results.hwnd(), LVM_GETITEMW, 0, &mut item as *mut LVITEMW as isize) != 0
                && item.iImage > 0
        };

        std::fs::write(&self.config, INITIAL).ok()?;
        self.config_revision = Some(ConfigRevision::File(INITIAL.into()));
        self.settings.result_layout = ResultLayout::List;
        self.settings.panel_grid = true;
        self.apps = (0..40).map(|i| {
            let label = format!("InlineVSC {i:02}");
            let path = if i == 10 { icon_path.to_path_buf() } else { root.join(format!("inline-{i:02}.lnk")) };
            IndexedApp { label, path, search: SearchKey::new("InlineVSC") }
        }).collect();
        let icon = self.icons.get(icon_path)?;
        let (index, catalog, sequence) = (self.index_gen, self.catalog_revision, self.next);
        let history = self.app_history.json().ok()?;
        self.switch(View::Home);
        set(self.search, "inlinevsc");
        wake(self);
        let row = row_for(self, icon_path)?;
        self.select_row(row);
        self.results.restore_viewport(row, 0);
        self.focus();
        send(self.search, EM_SETSEL, 1, 5);
        let chosen = |app: &Self| row_for(app, icon_path).is_some_and(|r| app.results.selected() == r as isize);
        let anchor = self.results.first_visible();
        let ready = foreground() == self.h && active(self, ResultLayout::List) && chosen(self)
            && anchor > 0 && self.results.visible_bounds(anchor).is_some()
            && native_icon(self, row) && unsafe { GetFocus() == self.search };
        let accessible = settings_ui::smoke_accessible_name(list, "列表布局（当前）")
            && settings_ui::smoke_accessible_name(grid, "聚合布局");
        let old_geometry = layout_receipt();
        let old_input = input_receipt();
        let stale = home_result_invoke(row);
        send(grid, BM_CLICK, 0, 0);
        // The real native click enqueues first. A late result from the old
        // geometry still carries the previous generation even on the same row.
        enqueue(stale);
        wake(self);
        let pointer = ready && active(self, ResultLayout::Grouped) && chosen(self)
            && self.results.visible_bounds(anchor).is_some() && native_icon(self, row)
            && self.icons.get(icon_path) == Some(icon) && stored(self, &grouped_config)
            && get(self.search) == "inlinevsc" && self.search_selection() == (1, 5)
            && input_receipt() == old_input && layout_receipt() != old_geometry
            && self.result_reflow_opens.as_ref()?.is_empty();
        let switched_accessible = settings_ui::smoke_accessible_name(list, "列表布局")
            && settings_ui::smoke_accessible_name(grid, "聚合布局（当前）");

        let mut tab = self.search;
        let mut reachable = [false; 2];
        for _ in 0..24 {
            tab = unsafe { GetNextDlgTabItem(self.h, tab, 0) };
            if tab.is_null() || tab == self.search { break; }
            reachable[0] |= tab == list;
            reachable[1] |= tab == grid;
        }
        unsafe { SetFocus(list); }
        key(self, list, WM_KEYDOWN, VK_RETURN, false);
        let keyboard = active(self, ResultLayout::List) && chosen(self) && native_icon(self, row)
            && unsafe { GetFocus() == list } && stored(self, INITIAL)
            && self.search_selection() == (1, 5) && reachable == [true; 2];
        let keyboard_geometry = layout_receipt();
        key(self, list, WM_KEYDOWN, VK_RETURN, true);
        key(self, list, WM_KEYUP, VK_RETURN, false);
        let repeated = layout_receipt() == keyboard_geometry && self.result_reflow_opens.as_ref()?.is_empty();

        let object = HostInput::files(vec![root.join("合成对象🦊.txt")]).ok()?;
        self.set_launcher_object(object.clone());
        set(self.search, "文件");
        wake(self);
        let original_draft = self.launcher_draft.as_ref().map(|d| (d.text.clone(), d.selection))?;
        let object_actions = self.items.len() > 1;
        self.results.clear_selection();
        send(self.search, EM_SETSEL, 1, 1);
        unsafe { SetFocus(grid); }
        let object_input = input_receipt();
        key(self, grid, WM_KEYDOWN, VK_SPACE, false);
        key(self, grid, WM_KEYUP, VK_SPACE, false);
        let object_kept = object_actions && active(self, ResultLayout::Grouped) && self.selected_row() == -1
            && self.launcher_object == object && get(self.search) == "文件" && self.search_selection() == (1, 1)
            && self.launcher_draft.as_ref().is_some_and(|d| d.text == original_draft.0 && d.selection == original_draft.1)
            && unsafe { GetFocus() == grid } && input_receipt() == object_input;

        std::fs::write(&self.config, &external).ok()?;
        let failed_geometry = layout_receipt();
        send(grid, BM_CLICK, 0, 0);
        wake(self);
        let same = active(self, ResultLayout::Grouped) && stored(self, &external)
            && layout_receipt() == failed_geometry && !get(self.status).contains(HOME_LAYOUT_SAVE_FAILED);
        send(list, BM_CLICK, 0, 0);
        wake(self);
        let failed = active(self, ResultLayout::Grouped) && stored(self, &external)
            && self.config_revision.as_ref() == Some(&ConfigRevision::File(grouped_config))
            && layout_receipt() == failed_geometry && input_receipt() == object_input
            && get(self.status).contains(SETTINGS_FILE_CONFLICT) && self.selected_row() == -1
            && self.launcher_object == object;
        self.restore_launcher_draft();
        wake(self);
        let quiet = self.view == View::Home && self.settings.panel_grid && self.index_gen == index
            && self.catalog_revision == catalog && self.next == sequence && self.busy.is_none()
            && self.app_history.json().ok()? == history && self.result_reflow_opens.as_ref()?.is_empty();
        Self::record_smoke(format_args!(
            "home inline layout: ready={ready} accessible={accessible} pointer={pointer} switched_accessible={switched_accessible} keyboard={keyboard} repeated={repeated} typed_object={object_kept} no_op={same} config_conflict={failed} quiet={quiet}"
        ));
        Some(ready && accessible && pointer && switched_accessible && keyboard && repeated && object_kept && same && failed && quiet)
    }

    fn exercise_live_double_pinyin(&mut self, root: &Path) -> Option<bool> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F4;
        use ShuangpinScheme::{Off, Xiaohe};

        const QUERY: &str = "bw jk";
        const RANGE: (u32, u32) = (1, 4);
        const HOST_DRAFT: &str = "ja";
        let initial = "{ \"DoublePinyin\" : \"Off\", \"UnrelatedFixture\" : [1, 2] }\n";
        let saved = initial.replace("\"Off\"", "\"Xiaohe\"");
        std::fs::write(&self.config, initial).ok()?;
        self.config_revision = Some(ConfigRevision::File(initial.into()));
        self.settings.double_pinyin = Off;
        self.settings.result_layout = ResultLayout::List;
        let beijing = root.join("double-pinyin-beijing.lnk");
        let fallback = root.join("double-pinyin-literal.lnk");
        self.apps = vec![
            IndexedApp { label: "北京".into(), search: SearchKey::new("北京"), path: beijing.clone() },
            IndexedApp { label: "字面匹配".into(), search: SearchKey::new("fixture bw jk"), path: fallback.clone() },
        ];
        let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let key = |app: &mut Self, vk: u16| app.dispatch_native_message(&MSG {
            hwnd: unsafe { GetFocus() }, message: WM_KEYDOWN, wParam: vk as usize, lParam: 1,
            ..unsafe { std::mem::zeroed() }
        });
        let path_at = |app: &Self, row: usize, path: &Path| {
            matches!(app.items.get(row), Some((_, Action::App(found))) if found == path)
        };
        let selected = |app: &Self, path: &Path| path_at(app, app.selected_row() as usize, path);
        let disk_is = |app: &Self, expected: &str| {
            std::fs::read_to_string(&app.config).is_ok_and(|data| data == expected)
        };
        let home = |app: &Self| app.view == View::Home && get(app.search) == QUERY
            && app.search_selection() == RANGE && unsafe { GetFocus() == app.search };
        let scheme_open = |app: &mut Self| {
            let category = app.settings_panel.as_ref()?.select_appearance_category_fixture();
            wake(app);
            app.settings_panel.as_ref()?.focus_double_pinyin_fixture().filter(|_| category)
        };

        self.render();
        self.focus();
        set(self.search, QUERY);
        wake(self);
        send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
        let initial_home = home(self) && self.items.len() == 1 && selected(self, &fallback);
        let history = self.app_history.json().ok()?;
        let next = self.next;
        self.graphical_settings().ok()?;
        let staged = self.settings_panel.as_ref()?.stage_host_language_fixture(HOST_DRAFT);
        scheme_open(self)?;
        let panel_hwnd = self.settings_panel.as_ref()?.hwnd();
        let panel = |app: &Self, shown, accepted, dropped, error| {
            app.view == View::Settings && app.settings.double_pinyin == accepted
                && app.settings_panel.as_ref().is_some_and(|panel| {
                    panel.hwnd() == panel_hwnd && panel.host_language_draft_is(HOST_DRAFT)
                        && panel.double_pinyin_fixture(shown, accepted, dropped, error)
                })
        };
        let change = |app: &mut Self, arrow| {
            key(app, VK_F4);
            key(app, arrow);
            key(app, VK_RETURN);
        };
        key(self, VK_F4);
        key(self, VK_DOWN);
        let highlighted = staged && panel(self, Xiaohe, Off, true, "") && disk_is(self, initial);
        key(self, VK_ESCAPE);
        let canceled = panel(self, Off, Off, false, "") && disk_is(self, initial);
        change(self, VK_DOWN);
        let accepted = panel(self, Xiaohe, Xiaohe, false, "") && disk_is(self, &saved);

        let external = format!(" {saved}");
        std::fs::write(&self.config, &external).ok()?;
        key(self, VK_F4);
        key(self, VK_RETURN);
        let same = panel(self, Xiaohe, Xiaohe, false, "") && disk_is(self, &external);
        change(self, VK_UP);
        let conflict = panel(self, Xiaohe, Xiaohe, false, SETTINGS_FILE_CONFLICT)
            && disk_is(self, &external);
        std::fs::write(&self.config, &saved).ok()?;
        key(self, VK_ESCAPE);
        // The newly eligible Beijing row ranks above the literal fallback.
        // Closing settings must not move selection from the old exact target.
        let retained = home(self) && self.items.len() == 2 && path_at(self, 0, &beijing)
            && selected(self, &fallback) && disk_is(self, &saved)
            && self.settings.double_pinyin == Xiaohe && self.settings_panel.is_none();
        if !retained {
            Self::record_smoke(format_args!(
                "live double pinyin: initial_home={initial_home} highlighted={highlighted} canceled={canceled} accepted={accepted} same={same} conflict={conflict} retained={retained}"
            ));
            return Some(false);
        }
        key(self, VK_UP);
        let beijing_selected = selected(self, &beijing) && home(self);
        if beijing_selected {
            key(self, VK_RETURN);
        }
        let exact_dispatch = std::mem::take(self.result_reflow_opens.as_mut()?)
            == [(beijing.clone(), false)];
        self.graphical_settings().ok()?;
        scheme_open(self)?;
        change(self, VK_UP);
        let off_accepted = self.view == View::Settings && self.settings.double_pinyin == Off
            && self.settings_panel.as_ref()?.double_pinyin_fixture(Off, Off, false, "")
            && disk_is(self, initial);
        // The header path parks the host draft. It must also re-filter and
        // clear the vanished selection before another Enter can be handled.
        send(self.nav[0], BM_CLICK, 0, 0);
        wake(self);
        let invalidated = home(self) && self.items.len() == 1 && path_at(self, 0, &fallback)
            && self.selected_row() == -1 && get(self.status).contains("原选中项已不在结果中");
        if self.view == View::Home && unsafe { GetFocus() == self.search } {
            key(self, VK_RETURN);
        }
        let quiet = self.result_reflow_opens.as_ref()?.is_empty() && self.busy.is_none()
            && self.next == next && self.app_history.json().ok()? == history;
        Self::record_smoke(format_args!(
            "live double pinyin: initial_home={initial_home} highlighted={highlighted} canceled={canceled} accepted={accepted} same={same} conflict={conflict} retained={retained} beijing_selected={beijing_selected} exact_dispatch={exact_dispatch} off_accepted={off_accepted} invalidated={invalidated} quiet={quiet}"
        ));
        Some(initial_home && highlighted && canceled && accepted && same && conflict && retained
            && beijing_selected && exact_dispatch && off_accepted && invalidated && quiet)
    }

    fn exercise_home_search_clear(&mut self) -> bool {
        use launcher_theme::ThemeChoice;
        let apps = std::mem::take(&mut self.apps);
        let registry = std::mem::take(&mut self.registry);
        let history = std::mem::take(&mut self.app_history);
        let opens = self.result_reflow_opens.replace(Vec::new());
        let (layout, theme) = (self.settings.result_layout, self.settings.ui_theme);
        let query = get(self.search);
        self.switch(View::Home);
        self.reveal();
        let recent = PathBuf::from(r"C:\Fixture\HomeClearRecent.lnk");
        let typed = "HomeClear🦊";
        let selection = (9, 11);
        for (label, path) in [
            ("HomeClear🦊Recent", recent.clone()),
            ("HomeClear🦊NeverOpened", PathBuf::from(r"C:\Fixture\HomeClearNeverOpened.lnk")),
        ] {
            self.apps.push(IndexedApp { label: label.into(), search: SearchKey::new(label), path });
        }
        self.app_history.touch(&recent);
        let rect = |window| unsafe {
            let mut r: RECT = std::mem::zeroed();
            (GetWindowRect(window, &mut r) != 0).then_some((r.left, r.top, r.right, r.bottom))
        };
        let visible = |window| unsafe { IsWindowVisible(window) != 0 };
        let key = |app: &mut Self, key: u16| {
            app.dispatch_native_message(&MSG {
                hwnd: unsafe { GetFocus() }, message: WM_KEYDOWN, wParam: key as usize,
                ..unsafe { std::mem::zeroed() }
            });
        };
        let drain = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let click_clear = |app: &mut Self| {
            send(app.home_search_clear, BM_CLICK, 0, 0);
            drain(app);
        };
        let ctrl_z = |app: &mut Self| unsafe {
            let mut saved = [0; 256];
            if GetFocus() != app.search || GetKeyboardState(saved.as_mut_ptr()) == 0 { return false; }
            let mut state = saved;
            state[VK_CONTROL as usize] = 0x80;
            state[VK_SHIFT as usize] = 0;
            state[VK_MENU as usize] = 0;
            if SetKeyboardState(state.as_ptr()) == 0 { return false; }
            key(app, b'Z' as u16);
            SetKeyboardState(saved.as_ptr()) != 0
        };
        let mut ok = true;
        for (mode, appearance) in [(ResultLayout::List, ThemeChoice::Light), (ResultLayout::Grouped, ThemeChoice::Dark)] {
            self.settings.result_layout = mode;
            self.settings.ui_theme = appearance;
            set(self.search, typed);
            self.render();
            self.focus();
            send(self.search, EM_SETSEL, selection.0 as usize, selection.1 as isize);
            let edit = rect(self.search);
            let geometry = edit.zip(rect(self.home_search_clear)).zip(rect(self.more))
                .is_some_and(|((edit, clear), settings)| {
                    edit.2 < clear.0 && clear.2 <= settings.0 && clear.1 == edit.1
                        && clear.3 == edit.3 && clear.2 > clear.0
                });
            let named = visible(self.home_search_clear)
                && settings_ui::smoke_accessible_name(self.home_search_clear, "清空搜索");
            let native_matches = self.items.len() == 2;
            for _ in 0..8 {
                if unsafe { GetFocus() } == self.home_search_clear { break; }
                key(self, VK_TAB);
            }
            let keyboard = unsafe { GetFocus() } == self.home_search_clear;
            if mode == ResultLayout::List {
                if keyboard { key(self, VK_RETURN); }
            } else {
                click_clear(self);
            }
            let cleared = get(self.search).is_empty() && !visible(self.home_search_clear)
                && rect(self.search) == edit && unsafe { GetFocus() == self.search }
                && matches!(self.items.as_slice(), [(_, Action::App(path))] if *path == recent);
            let native_after_render = self.home_edit_undo_state();
            let undo_key = ctrl_z(self);
            let undo_text = get_units(self.search) == typed.encode_utf16().collect::<Vec<_>>();
            let undo_selection = self.search_selection() == selection;
            let undo_rendered = visible(self.home_search_clear) && self.items.len() == 2
                && rect(self.search) == edit && unsafe { GetFocus() == self.search };
            let one_shot = self.home_clear_undo.is_none();
            Self::record_smoke(format_args!(
                "home search clear: layout={mode:?} theme={appearance:?} geometry={geometry} named={named} matches={native_matches} tab={keyboard} recent_only={cleared} native_after_render={native_after_render:?} undo_key={undo_key} undo_text={undo_text} undo_selection={undo_selection} undo_rendered={undo_rendered} one_shot={one_shot}"
            ));
            ok &= geometry && named && native_matches && keyboard && cleared
                && undo_key && undo_text && undo_selection && undo_rendered && one_shot;
        }
        set(self.search, typed);
        drain(self);
        click_clear(self);
        let input_armed = self.home_clear_undo.is_some();
        set(self.search, "另一项输入");
        set(self.search, "");
        drain(self);
        let input_expired = input_armed && self.home_clear_undo.is_none()
            && ctrl_z(self) && get(self.search).is_empty();

        set(self.search, typed);
        drain(self);
        click_clear(self);
        let view_armed = self.home_clear_undo.is_some();
        self.switch(View::Log);
        self.switch(View::Home);
        // Isolate the host record from any platform-native undo entry.
        send(self.search, EM_EMPTYUNDOBUFFER, 0, 0);
        let view_expired = view_armed && self.home_clear_undo.is_none()
            && ctrl_z(self) && get(self.search).is_empty();

        let a = HostInput::files(vec![PathBuf::from(r"C:\Fixture\ClearFilterA")]).unwrap();
        let b = HostInput::files(vec![PathBuf::from(r"C:\Fixture\ClearFilterB")]).unwrap();
        self.set_launcher_object(a.clone());
        set(self.search, typed);
        drain(self);
        send(self.search, EM_SETSEL, selection.0 as usize, selection.1 as isize);
        click_clear(self);
        let filter_undo = self.launcher_object == a && ctrl_z(self)
            && get_units(self.search) == typed.encode_utf16().collect::<Vec<_>>()
            && self.search_selection() == selection;
        click_clear(self);
        let object_armed = self.home_clear_undo.is_some();
        self.set_launcher_object(b.clone());
        drain(self);
        let object_expired = object_armed && self.home_clear_undo.is_none()
            && ctrl_z(self) && get(self.search).is_empty() && self.launcher_object == b;
        self.restore_launcher_draft();
        Self::record_smoke(format_args!(
            "home clear undo scope: input_expired={input_expired} view_expired={view_expired} filter_undo={filter_undo} object_expired={object_expired}"
        ));
        ok &= input_expired && view_expired && filter_undo && object_expired;

        self.apps = apps;
        self.registry = registry;
        self.app_history = history;
        self.settings.result_layout = layout;
        self.settings.ui_theme = theme;
        let no_launch = self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty);
        self.result_reflow_opens = opens;
        set(self.search, &query);
        self.render();
        self.focus();
        Self::record_smoke(format_args!("home search clear: no_launch={no_launch}"));
        ok && no_launch
    }

    fn exercise_home_help(&mut self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, VK_TAB};
        let fixture = |file: &str| IndexedApp {
            label: "QingDockHelpFixture".into(),
            path: PathBuf::from(file),
            search: SearchKey::new("QingDockHelpFixture"),
        };
        let app_a = fixture(r"C:\Fixture\A\same-name.lnk");
        let app_b = fixture(r"C:\Fixture\B\same-name.lnk");
        let target = Action::App(app_b.path.clone());
        let previous_apps = std::mem::replace(&mut self.apps, vec![app_a, app_b]);
        let previous_registry = std::mem::take(&mut self.registry);
        let previous_layout = self.settings.result_layout;
        let previous_feedback = self.home_feedback.replace(String::new());
        let previous_mouse_issue = self.mouse_registration_issue.take();
        let previous_search = get(self.search);
        let key = |app: &mut App, key: u16| {
            app.dispatch_native_message(&MSG {
                hwnd: unsafe { GetFocus() }, message: WM_KEYDOWN, wParam: key as usize,
                ..unsafe { std::mem::zeroed() }
            });
        };
        let visible = |hwnd| unsafe { IsWindowVisible(hwnd) != 0 };

        self.switch(View::Home);
        self.reveal();
        set(self.search, "");
        self.rebuild();
        let recent_empty = get(self.home_empty) == "还没有最近使用" && visible(self.home_empty)
            && !visible(self.hint) && !visible(self.home_help) && !visible(self.status);
        let empty_tab = recent_empty && unsafe { GetFocus() == self.search }
            && self.smoke_home_tab(false).is_some_and(|control| control != self.search
                && control != self.results.hwnd() && control != self.home_help);
        self.focus();
        set(self.search, "absent-qd-home-help");
        self.rebuild();
        // Exercise the same failed drop feedback without touching the shell or clipboard.
        let drop_failed = self.event(Event::Dropped(None)).is_ok();
        self.render();
        let no_match = get(self.home_empty) == "没有匹配结果" && visible(self.home_empty)
            && !visible(self.hint) && !visible(self.home_help)
            && drop_failed && visible(self.status) && get(self.status).contains("不支持该拖放");
        self.mouse_registration_issue = Some("侧键未启用。");
        self.status("操作反馈");
        let status = get(self.status);
        let registration_visible = visible(self.status) && status.contains("侧键未启用。")
            && status.contains("操作反馈");
        self.mouse_registration_issue = None;
        self.status("");

        let both_layouts = [ResultLayout::List, ResultLayout::Grouped].into_iter().all(|layout| {
            self.settings.result_layout = layout;
            set(self.search, "QingDockHelpFixture");
            self.render();
            self.focus();
            let Some(row) = self.items.iter().position(|(_, action)| target.same_target(action))
                else { return false };
            self.select_row(row);
            send(self.search, EM_SETSEL, 3, 8);
            let named = settings_ui::smoke_accessible_name(self.home_help, &get(self.home_help));
            let Some((help, heading)) = (|| {
                let mut help = RECT::default();
                let mut heading = RECT::default();
                unsafe {
                    (GetWindowRect(self.home_help, &mut help) != 0
                        && GetWindowRect(self.hint, &mut heading) != 0).then_some((help, heading))
                }
            })() else { return false };
            let layout_ok = visible(self.home_help) && !visible(self.home_empty) && visible(self.more)
                && help.left >= heading.right && help.top < heading.bottom && help.bottom > heading.top;
            let initial_focus = unsafe { GetFocus() == self.search };
            let original = get_units(self.search);
            let first_tab = initial_focus
                && unsafe { GetNextDlgTabItem(self.h, self.search, 0) == self.results.hwnd() }
                && self.smoke_home_tab(false) == Some(self.results.hwnd());
            let after_forward = self.search_selection();
            let shift_back = first_tab && self.smoke_home_tab(true) == Some(self.search);
            let after_reverse = self.search_selection();
            let unchanged = shift_back && after_forward == (3, 8) && after_reverse == (3, 8)
                && get_units(self.search) == original && self.selected_row() == row as isize
                && self.items.get(row).is_some_and(|(_, action)| target.same_target(action));

            self.focus();
            let old_ime = ime_state_for(self.search);
            update_ime_state(self.search, ImeUiState::on_start_composition);
            let ime_tab = self.smoke_home_tab(false) == Some(self.search);
            update_ime_state(self.search, |state| *state = old_ime);

            let results = self.results.hwnd();
            let was_enabled = unsafe { IsWindowEnabled(results) } != 0;
            unsafe { EnableWindow(results, 0); }
            let disabled_skipped = was_enabled && unsafe { IsWindowEnabled(results) == 0 }
                && self.smoke_home_tab(false).is_some_and(|control| control != self.search && control != results);
            unsafe { EnableWindow(results, i32::from(was_enabled)); }

            self.focus();
            let eligible = [self.search, results, self.more, self.preview_open, self.home_help,
                self.home_object_clear, self.home_search_clear,
                self.home_layout_buttons[0], self.home_layout_buttons[1]]
                .into_iter().filter(|&control| visible(control) && unsafe { IsWindowEnabled(control) != 0 })
                .collect::<Vec<_>>();
            let mut visited = vec![self.search];
            let mut closed = false;
            for _ in 0..12 {
                let Some(next) = self.smoke_home_tab(false) else { break; };
                if next == self.search { closed = true; break; }
                if visited.contains(&next) { break; }
                visited.push(next);
            }
            let full_cycle = closed && visited.len() == eligible.len()
                && eligible.into_iter().all(|control| visited.contains(&control));
            Self::record_smoke(format_args!(
                "home native tab: layout={layout:?} first={first_tab} shift_back={shift_back} unchanged={unchanged} ranges={after_forward:?}/{after_reverse:?} ime={ime_tab} skips_disabled={disabled_skipped} full_cycle={full_cycle}"
            ));
            if !first_tab || !shift_back || !unchanged || !ime_tab || !disabled_skipped || !full_cycle {
                return false;
            }
            self.focus();
            // The unrelated full forward ring may use native select-all on
            // entry to Search. Start the existing Help→Esc test anew.
            send(self.search, EM_SETSEL, 3, 8);
            for _ in 0..4 {
                if unsafe { GetFocus() } == self.home_help { break; }
                key(self, VK_TAB);
            }
            let entered = unsafe { GetFocus() == self.home_help } && self.home_help_visible.get()
                && visible(self.home_help_tip);
            if !entered {
                Self::record_smoke(format_args!("home help: layout={layout:?} input_focus={initial_focus} tab_popup=false"));
                return false;
            }
            for arrow in [VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN] { key(self, arrow); }
            let stayed = unsafe { GetFocus() == self.home_help } && self.selected_row() == row as isize;
            key(self, VK_ESCAPE);
            let (mut from, mut to) = (0u32, 0u32);
            send(self.search, EM_GETSEL, (&mut from as *mut u32) as usize, (&mut to as *mut u32) as isize);
            let returned = unsafe { GetFocus() == self.search } && visible(self.h) && (from, to) == (3, 8)
                && !visible(self.home_help_tip) && get(self.search) == "QingDockHelpFixture"
                && self.view == View::Home && self.selected_row() == row as isize
                && self.items.get(row).is_some_and(|(_, action)| target.same_target(action));
            Self::record_smoke(format_args!("home help: layout={layout:?} geometry={layout_ok} named={named} input_focus={initial_focus} tab_popup={entered} arrows_stay={stayed} escape_returns={returned}"));
            layout_ok && named && initial_focus && stayed && returned
        });
        self.apps.retain(|app| !target.same_target(&Action::App(app.path.clone())));
        self.rebuild_with_selection(RebuildSelection::Restore(Some(&target)));
        let stale = self.items.len() == 1 && self.selected_row() == -1
            && visible(self.status) && get(self.status).contains("原选中项已不在结果中");

        self.apps = previous_apps;
        self.registry = previous_registry;
        self.settings.result_layout = previous_layout;
        self.mouse_registration_issue = previous_mouse_issue;
        set(self.search, &previous_search);
        self.status(&previous_feedback);
        self.render();
        self.focus();
        Self::record_smoke(format_args!("home help states: recent_empty={recent_empty} no_match_error={no_match} mouse_warning={registration_visible} stale={stale}"));
        Self::record_smoke(format_args!("home native tab empty: skipped_hidden={empty_tab}"));
        recent_empty && empty_tab && no_match && registration_visible && both_layouts && stale
    }

    fn exercise_launcher(&mut self) -> bool {
        let code = PathBuf::from(r"C:\Fixture\Visual Studio Code.lnk");
        self.apps = ["Visual Studio Code".to_string(), "微信".into()]
            .into_iter()
            .chain((0..200).map(|i| format!("Fixture {i:03}")))
            .map(|label| {
                let path = if label == "Visual Studio Code" {
                    code.clone()
                } else {
                    PathBuf::from(format!("{label}.lnk"))
                };
                IndexedApp { search: SearchKey::new(&label), label, path }
            })
            .collect();
        self.switch(View::Home);
        let icon_recopy = self.results.exercise_icon_recopy();
        let icon_redraw_batch = self.results.exercise_icon_redraw_batch();
        self.items_view = None;
        set(self.search, "");
        self.rebuild();
        let no_recent = self.items.is_empty();
        set(self.search, "sample");
        let all_search = settings_ui::exercise_select_all(self.search);
        set(self.search, "");
        let mut original = self.app_history.clone();
        original.touch(&code);
        self.app_history = original;
        self.rebuild();
        let recent_only = self.items.len() == 1 && matches!(self.items[0].1, Action::App(ref p) if *p == code);
        let measured_rows = self.results.bounds(0).is_some_and(|r| r.bottom - r.top >= 22)
            && self.results.count() == 1;
        self.reveal();
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            let _ = launcher_theme::capture_fixture(self.h, std::path::Path::new(&path));
        }
        set(self.search, "VSC");
        self.rebuild();
        let ranked = matches!(self.items.first(), Some((_, Action::App(path))) if *path == code);
        set(self.search, "weixin");
        self.rebuild();
        let pinyin = matches!(self.items.first(), Some((name, Action::App(_))) if name == "微信");
        set(self.search, "Fixture");
        self.rebuild();
        let scrollable = self.items.len() == 80;
        self.results.reveal_row(31);
        let before = self.results.top();
        self.rebuild();
        let stable = before > 0 && self.results.top() == before && self.results.count() == 80;
        send(self.results.hwnd(), WM_VSCROLL, SB_LINEDOWN as usize, 0);
        let advanced = self.results.top() > before;
        send(self.results.hwnd(), WM_VSCROLL, SB_LINEUP as usize, 0);
        let stable = stable && advanced && self.results.top() == before;
        self.select_row(0);
        let list_keys = !self.exercise_key(VK_LEFT, self.search, false)
            && self.exercise_key(VK_DOWN, self.search, false)
            && self.selected_row() == 1
            && self.exercise_key(VK_UP, self.search, false)
            && self.selected_row() == 0;
        self.settings.result_layout = ResultLayout::Grouped;
        self.layout();
        Self::record_smoke(format_args!("native view={}, count={}, bounds0={:?}, bounds1={:?}",
            self.results.native_view(), self.results.count(),
            self.results.bounds(0).map(|r| (r.left,r.top,r.right,r.bottom)),
            self.results.bounds(1).map(|r| (r.left,r.top,r.right,r.bottom))));
        let tiles = self.results.native_view() == 4 && self.results.count() == 80
            && self.results.bounds(0).is_some_and(|a| {
                (1..16).filter_map(|i| self.results.bounds(i))
                    .any(|b| a.left != b.left && a.top == b.top)
            });
        let grid_keys = tiles && self.exercise_grouped_arrows();
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            self.apps = ["Visual Studio Code", "Windows Terminal", "Firefox", "PowerShell 7",
                "OBS Studio", "Notepad", "微信", "画图"].into_iter().map(|label| IndexedApp {
                    search: SearchKey::new(&format!("Demo {label}")),
                    label: label.into(), path: PathBuf::from(format!("{label}.lnk")),
                }).collect();
            set(self.search, "Demo");
            self.rebuild();
            self.results.reveal_row(0);
            self.settings.ui_theme = launcher_theme::ThemeChoice::Light;
            self.render();
            let dest = std::path::Path::new(&path).with_file_name("QingDock-grouped-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
            self.settings.ui_theme = Default::default();
        }
        self.settings.result_layout = Default::default();
        self.apps.push(IndexedApp { label: "Visual Studio Code".into(),
            path: code.clone(), search: SearchKey::new("Visual Studio Code") });
        AppHistory::toggle(&mut self.app_history.panel, code.clone());
        self.switch(View::Pick);
        let pinned = self.items.iter().any(|(_, action)| matches!(action, Action::App(p) if *p == code));
        self.app_history = AppHistory::default();
        self.apps.clear();
        self.switch(View::Home);
        Self::record_smoke(format_args!("launcher: icon_recopy={icon_recopy}, icon_redraw_batch={icon_redraw_batch}, empty={no_recent}, ctrl+a={all_search}, rows={measured_rows}, recent={recent_only}, acronym={ranked}, pinyin={pinyin}, results={scrollable}, scroll_stable={stable}, top_before={before}, advanced={advanced}, tiles={tiles}, list_keys={list_keys}, grid_keys={grid_keys}, pin={pinned}"));
        icon_recopy && icon_redraw_batch && no_recent && all_search && measured_rows && recent_only && ranked && pinyin && scrollable && stable && tiles && list_keys && grid_keys && pinned
    }
    fn exercise_navigation(&mut self) -> bool {
        let warning = "侧键监听测试警告";
        self.mouse_registration_issue = Some(warning);
        self.switch(View::Home);
        self.render();
        let persistent_mouse_notice = get(self.status) == warning;
        self.mouse_registration_issue = None;
        self.render();
        self.reveal();
        if self.event(Event::Command(NAV_SETTINGS, 0)).is_err() {
            return false;
        }
        let Some(panel) = &self.settings_panel else { return false };
        let panel_hwnd = panel.hwnd();
        let embedded = unsafe { GetParent(panel_hwnd) == self.h
            && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.h) != 0 };
        self.dismiss();
        let hidden = unsafe { IsWindowVisible(self.h) == 0 };
        // The global-hotkey handler calls this same path, even while the settings page exists.
        self.launcher_hotkey();
        let recalled = unsafe { IsWindowVisible(self.h) != 0 && IsWindowVisible(panel_hwnd) != 0 }
            && self.view == View::Settings;
        self.dismiss();
        let tray = self.event(Event::Tray(WM_LBUTTONDBLCLK as isize)).is_ok()
            && self.settings_panel.as_ref().is_some_and(|p| p.hwnd() == panel_hwnd)
            && self.view == View::Settings;
        let back = self.event(Event::Command(NAV_HOME, 0)).is_ok()
            && self.view == View::Home
            && unsafe { IsWindowVisible(panel_hwnd) == 0 };
        let resume = self.graphical_settings().is_ok()
            && self.settings_panel.as_ref().is_some_and(|p| p.hwnd() == panel_hwnd);
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            let dest = std::path::Path::new(&path).with_file_name("QingDock-settings-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
        }
        self.settings_panel = None;
        self.switch(View::Home);
        let auto = View::Home.dismiss_on_external_focus()
            && View::Pick.dismiss_on_external_focus()
            && View::Quick.dismiss_on_external_focus()
            && !View::Settings.dismiss_on_external_focus()
            && !View::Answer.dismiss_on_external_focus();
        Self::record_smoke(format_args!("navigation: embedded={embedded}, hidden={hidden}, recalled={recalled}, tray={tray}, back={back}, resume={resume}, auto={auto}, persistent_mouse_notice={persistent_mouse_notice}"));
        embedded && hidden && recalled && tray && back && resume && auto && persistent_mouse_notice
    }
    fn exercise_window_resource_lifetimes(&mut self) -> bool {
        use windows_sys::Win32::{Graphics::Gdi::{GdiFlush, UpdateWindow}, System::Threading::{
            GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
        }};
        if !self.test || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        if self.view != View::Home || self.busy.is_some() || self.selection_read.is_some()
            || self.scroll_fixture_icons
        {
            Self::record_smoke(format_args!("window resources: fixture state not idle"));
            return false;
        }
        struct Source(HWND);
        impl Drop for Source {
            fn drop(&mut self) { unsafe { DestroyWindow(self.0); } }
        }
        let source = unsafe { Self::smoke_dialog_window() };
        if source.is_null() { return false; }
        let owned = Source(source);
        let Some(origin) = PickOrigin::read(source) else { return false; };
        let edit = unsafe { ctl(source, "Edit", "owned lifecycle fixture", WS_VISIBLE | WS_TABSTOP, 0, 1) };
        if edit.is_null() || unsafe { MoveWindow(edit, 8, 8, 260, 36, 1) } == 0 { return false; }
        let Ok(history) = self.app_history.json() else { return false; };
        let old_apps = std::mem::take(&mut self.apps);
        let (old_layout, old_grid, old_auto) =
            (self.settings.result_layout, self.settings.panel_grid, self.settings.auto_translate);
        let (query, range) = (get(self.search), self.search_selection());
        let prior_selection = (
            std::mem::take(&mut self.selection_input),
            self.selection_error.take(),
            std::mem::replace(&mut self.selection_object, HostInput::None),
            std::mem::take(&mut self.selection_item_kinds),
        );
        let (shown, next) = (unsafe { IsWindowVisible(self.h) != 0 }, self.next);
        const NAME: &str = "LifecycleFixture";
        self.apps.push(IndexedApp { label: NAME.into(), search: SearchKey::new(NAME),
            path: PathBuf::from(r"C:\Fixture\LifecycleFixture.lnk") });
        self.settings.auto_translate = false;
        self.dismiss();
        set(self.search, NAME);
        unsafe { ShowWindow(source, SW_SHOW); }
        let started = std::time::Instant::now();

        let count = |app: &mut Self| unsafe {
            // Compare the same hidden phase only, after flushing batched GDI
            // work. Neither a working set nor allocator reserve is a handle count.
            let hidden_home_before = app.view == View::Home && IsWindowVisible(app.h) == 0;
            app.pump_paste_test(0, |_| true);
            let flushed = GdiFlush() != 0;
            let hidden_home_after = app.view == View::Home && IsWindowVisible(app.h) == 0;
            let process = GetCurrentProcess();
            let gdi = GetGuiResources(process, GR_GDIOBJECTS);
            let user = GetGuiResources(process, GR_USEROBJECTS);
            if !flushed || !hidden_home_before || !hidden_home_after || gdi == 0 || user == 0 {
                Self::record_smoke(format_args!(
                    "window resource count unavailable: flushed={flushed} hidden_home_before={hidden_home_before} hidden_home_after={hidden_home_after} user={user} gdi={gdi}"
                ));
                return None;
            }
            Some((user, gdi))
        };
        let cycle = |app: &mut Self, grouped: bool| unsafe {
            app.settings.result_layout = if grouped { ResultLayout::Grouped } else { ResultLayout::List };
            app.settings.panel_grid = grouped;
            app.switch(View::Home);
            // This fixture measures allocation on real show/hide paths,
            // independent of whether Windows grants launcher activation.
            app.reveal_launcher();
            UpdateWindow(app.h);
            UpdateWindow(app.results.hwnd());
            let launcher_visible = IsWindowVisible(app.h) != 0;
            let launcher_focus = GetForegroundWindow() == app.h && GetFocus() == app.search;
            let launcher_input = app.view == View::Home && get(app.search) == NAME;
            let launcher_layout = app.results.mode() == app.settings.result_layout;
            let launcher_selection = app.selected_row() == 0;
            let launcher = launcher_visible && launcher_input && launcher_layout && launcher_selection;
            app.dismiss();
            let launcher_hidden = IsWindowVisible(app.h) == 0;
            SetForegroundWindow(source);
            SetFocus(edit);
            let source_focused = GetForegroundWindow() == source && GetFocus() == edit;
            app.finish_capture(Ok(Some("sample English selection".into())), HostInput::None,
                None, Vec::new(), Some((origin, true)));
            UpdateWindow(app.h);
            let grid = app.pick_grid.as_ref().map(|grid| grid.window);
            UpdateWindow(grid.unwrap_or(app.list));
            let panel = app.view == View::Pick && app.pick_is_passive()
                && IsWindowVisible(app.h) != 0 && app.panel_fallback_source == source as usize
                && if grouped {
                    grid.is_some_and(|window| IsWindowVisible(window) != 0)
                } else { grid.is_none() && IsWindowVisible(app.list) != 0 };
            let focus_kept = source_focused && GetForegroundWindow() == source && GetFocus() == edit;
            app.dismiss();
            let retired = grid.is_none_or(|window| IsWindow(window) == 0) && app.pick_grid.is_none();
            // Probe immediately, before a queued visibility tick could clean up.
            // If the timer wrongly survived, kill only that owned timer and fail.
            let timer_off = KillTimer(app.h, PICK_VISIBILITY_TIMER) == 0;
            let watch_off = !mouse::smoke_panel_press(app.h, (0, 0)) && app.panel_fallback_source == 0;
            let panel_hidden = IsWindowVisible(app.h) == 0 && app.pick_origin.is_none()
                && GetForegroundWindow() == source && GetFocus() == edit;
            app.switch(View::Home);
            // Restoring the saved launcher placement can show the window.
            // Park Home after the panel's own retirement was verified above.
            app.dismiss();
            let passed = launcher && launcher_hidden && panel && focus_kept && retired
                && timer_off && watch_off && panel_hidden;
            if !passed {
                Self::record_smoke(format_args!(
                    "window resource lifecycle: grouped={grouped} launcher={launcher} launcher_visible={launcher_visible} launcher_focus={launcher_focus} launcher_input={launcher_input} launcher_layout={launcher_layout} launcher_selection={launcher_selection} launcher_hidden={launcher_hidden} panel={panel} focus_kept={focus_kept} retired={retired} timer_off={timer_off} watch_off={watch_off} panel_hidden={panel_hidden}"
                ));
            }
            passed
        };
        let mut rounds = 0;
        let mut lifecycle = true;
        let mut counts = [None; 3];
        // Warm both layouts before sampling. Each measured block contains
        // three List and three Grouped cycles, and ends with the same layout.
        for (phase, length) in [4, 6, 6].into_iter().enumerate() {
            for index in 0..length {
                lifecycle = cycle(self, index % 2 == 1);
                if !lifecycle { break; }
                rounds += 1;
            }
            counts[phase] = count(self);
            if !lifecycle { break; }
        }
        let stable = match counts {
            [Some((u, g)), Some((u1, g1)), Some((u2, g2))] => {
                // Permit up to two aggregate warm Windows/UI-cache handles,
                // far less than leaking one object per lifecycle in a block.
                u1.max(u2) <= u.saturating_add(2) && g1.max(g2) <= g.saturating_add(2)
            }
            _ => false,
        };
        let no_actions = self.next == next && self.busy.is_none()
            && self.app_history.json().is_ok_and(|current| current == history);
        Self::record_smoke(format_args!(
            "window resources: rounds={rounds} lifecycle={lifecycle} counts_user_gdi={counts:?} stable={stable} no_actions_or_recency={no_actions} elapsed_ms={}",
            started.elapsed().as_millis()
        ));

        self.dismiss();
        drop(owned);
        // Leaving the panel does not clear its prior payload. Restore it
        // before the next smoke scenario enters Pick without a new capture.
        (self.selection_input, self.selection_error, self.selection_object, self.selection_item_kinds) =
            prior_selection;
        self.apps = old_apps;
        self.settings.result_layout = old_layout;
        self.settings.panel_grid = old_grid;
        self.settings.auto_translate = old_auto;
        set(self.search, &query);
        self.switch(View::Home);
        send(self.search, EM_SETSEL, range.0 as usize, range.1 as isize);
        if shown { self.reveal(); }
        lifecycle && rounds == 16 && stable && no_actions
    }

    fn exercise_short_preview_layout(&mut self) -> bool {
        let compact = |app: &App, layout: ResultLayout| unsafe {
            let mut results: RECT = std::mem::zeroed();
            let mut preview: RECT = std::mem::zeroed();
            let dpi = GetDpiForWindow(app.h).max(96) as i32;
            let px = |n: i32| n * dpi / 96;
            let window_bounds = GetWindowRect(app.results.hwnd(), &mut results) != 0
                && GetWindowRect(app.preview_heading, &mut preview) != 0;
            let height = results.bottom - results.top;
            let bottom = app.results.short_content_bottom();
            let gap = bottom.map(|bottom| preview.top - results.top - bottom);
            let count = app.results.count();
            let first = app.results.first_visible();
            let first_bounds = app.results.bounds(0).map(|r| (r.top, r.bottom));
            let selected = app.results.selected();
            let native_view = app.results.native_view();
            Self::record_smoke(format_args!(
                "short preview geometry: layout={layout:?} bounds={window_bounds} native_view={native_view} count={count} first={first} first_bounds={first_bounds:?} content_bottom={bottom:?} height={height} gap={gap:?} selected={selected}"
            ));
            window_bounds
                && bottom.is_some_and(|bottom| bottom > 0 && height >= bottom)
                && gap.is_some_and(|gap| (0..=px(26)).contains(&gap))
                && selected == 0
        };
        let mode = self.settings.result_layout;
        let get_bounds = |app: &App| unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(app.h, &mut r);
            (r.left, r.top, r.right, r.bottom)
        };
        let before = get_bounds(self);
        self.settings.result_layout = ResultLayout::List;
        self.layout();
        let list = compact(self, ResultLayout::List);
        self.settings.result_layout = ResultLayout::Grouped;
        self.layout();
        let grouped = compact(self, ResultLayout::Grouped);
        self.settings.result_layout = mode;
        self.layout();
        let stable = before == get_bounds(self);
        Self::record_smoke(format_args!("short preview layout: list={list}, grouped={grouped}, stable_window={stable}"));
        list && grouped && stable
    }

    fn exercise_object_preview_room(&mut self) -> bool {
        use windows_sys::Win32::UI::{
            Controls::{LV_VIEW_DETAILS, LV_VIEW_ICON, LV_VIEW_TILE},
            Input::KeyboardAndMouse::IsWindowEnabled,
        };

        let rect = |hwnd| {
            let mut bounds = RECT::default();
            (unsafe { GetWindowRect(hwnd, &mut bounds) } != 0).then_some(bounds)
        };
        let Some(original) = rect(self.h) else { return false; };
        if !self.test { return false; }
        let dpi = unsafe { GetDpiForWindow(self.h) }.max(96) as i32;
        let px = |dip| dip * dpi / 96;
        let mut limits: MINMAXINFO = unsafe { std::mem::zeroed() };
        send(self.h, WM_GETMINMAXINFO, 0, &mut limits as *mut MINMAXINFO as isize);
        let minimum_size = (limits.ptMinTrackSize.x, limits.ptMinTrackSize.y);
        let compact_size = (minimum_size.0, px(260));
        if minimum_size.0 <= 0 || minimum_size.1 <= compact_size.1 {
            Self::record_smoke(format_args!(
                "object preview room: minimum={minimum_size:?} cannot exercise compact={compact_size:?}"
            ));
            return false;
        }
        let resize = |app: &mut Self, (width, height), constrained| {
            // Only the owned smoke window skips track-size negotiation. The
            // production WM_GETMINMAXINFO handler is used for normal resizes.
            let flags = SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER
                | if constrained { SWP_NOSENDCHANGING } else { 0 };
            let moved = unsafe { SetWindowPos(app.h, null_mut(), 0, 0, width, height, flags) != 0 };
            app.dispatch_native_message(&MSG { hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } });
            moved
        };
        let visible = |control| unsafe { IsWindowVisible(control) != 0 };
        let edges = |r: RECT| (r.left, r.top, r.right, r.bottom);
        let inside = |inner: RECT, outer: RECT| {
            inner.left >= outer.left && inner.top >= outer.top
                && inner.right <= outer.right && inner.bottom <= outer.bottom
                && inner.right > inner.left && inner.bottom > inner.top
        };
        let check = |app: &Self, layout, count, phase: &str, requested, moved| {
            let mut window: WINDOWINFO = unsafe { std::mem::zeroed() };
            window.cbSize = std::mem::size_of::<WINDOWINFO>() as u32;
            let measured = unsafe { GetWindowInfo(app.h, &mut window) } != 0;
            let outer = (window.rcWindow.right - window.rcWindow.left,
                window.rcWindow.bottom - window.rcWindow.top);
            let client = (window.rcClient.right - window.rcClient.left,
                window.rcClient.bottom - window.rcClient.top);
            let mut results_client = RECT::default();
            let results_measured = unsafe { GetClientRect(app.results.hwnd(), &mut results_client) } != 0;
            let row = app.results.bounds(0);
            let row_fits = results_measured && row.is_some_and(|r| inside(r, results_client));
            let row_hit = row.and_then(|r| app.results.hit(POINT {
                x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2,
            }));
            let selected = app.results.selected();
            let native_mode = app.results.native_view();
            let native_mode_ok = match layout {
                ResultLayout::List => native_mode == LV_VIEW_DETAILS as isize,
                ResultLayout::Grouped => native_mode == LV_VIEW_TILE as isize
                    || native_mode == LV_VIEW_ICON as isize,
            };
            let mode_ok = app.view == View::Home && app.settings.result_layout == layout
                && app.results.mode() == layout && native_mode_ok;
            let has_actions = count != 0;
            let min_row = px(if layout == ResultLayout::List { 27 } else { 84 });
            let row_height = row.map_or(min_row, |r| (r.bottom - r.top).max(min_row));
            let rows = if count == 1 { 1 } else { 2 };
            let reserved_rows = row_height * rows;
            let preview_expected = has_actions
                && (client.1 - px(128) - px(116)).max(1) >= reserved_rows + px(8);
            let thumbnail_expected = preview_expected && app.launcher_object.as_image().is_some()
                && INLINE_THUMBNAIL.with(|stored| stored.borrow().is_some());
            let thumbnail_visible = visible(app.preview_thumbnail);
            let preview_visible = (visible(app.preview_heading), visible(app.preview_body), visible(app.preview_open));
            let preview_bounds = (rect(app.preview_heading), rect(app.preview_body), rect(app.preview_open));
            let preview_fits = !preview_expected || [preview_bounds.0, preview_bounds.1, preview_bounds.2]
                .into_iter().all(|bounds| bounds.is_some_and(|r| inside(r, window.rcClient)));
            let result_bounds = rect(app.results.hwnd());
            let results_visible = visible(app.results.hwnd());
            let results_fit = result_bounds.is_some_and(|r| inside(r, window.rcClient));
            let empty_visible = visible(app.home_empty);
            let empty_label = get(app.home_empty) == "没有适用于此对象的动作";
            let results_ok = app.results.count() == count && if has_actions {
                results_visible && results_fit && !empty_visible && selected == 0 && row_fits && row_hit == Some(0)
            } else {
                !results_visible && empty_visible && empty_label && selected < 0
            };
            let search = rect(app.search);
            let clear = rect(app.home_object_clear);
            let search_visible = visible(app.search);
            let clear_visible = visible(app.home_object_clear);
            let clear_enabled = unsafe { IsWindowEnabled(app.home_object_clear) } != 0;
            let controls_fit = search.zip(clear).is_some_and(|(edit, button)| {
                inside(edit, window.rcClient) && inside(button, window.rcClient) && button.right <= edit.left
            });
            let input_focus = unsafe { GetFocus() == app.search };
            let foreground = unsafe { GetForegroundWindow() == app.h };
            let typed = app.launcher_object.kind();
            let results = result_bounds.map(edges);
            let recorded_row = row.map(edges);
            let heading = preview_bounds.0.map(edges);
            let body = preview_bounds.1.map(edges);
            let open = preview_bounds.2.map(edges);
            let thumbnail = rect(app.preview_thumbnail).map(edges);
            let search_bounds = search.map(edges);
            let clear_bounds = clear.map(edges);
            let geometry = edges(results_client);
            let native_count = app.results.count();
            let has_preview = app.preview_shown;
            Self::record_smoke(format_args!(
                "object preview room: kind={typed:?} layout={layout:?} phase={phase} count={count} native_count={native_count} moved={moved} measured={measured} requested={requested:?} outer={outer:?} client={client:?} results={results:?} results_client={geometry:?} results_measured={results_measured} results_visible={results_visible} results_fit={results_fit} row={recorded_row:?} row_fits={row_fits} row_hit={row_hit:?} selected={selected} native_mode={native_mode} mode_ok={mode_ok} search={search_bounds:?} search_visible={search_visible} clear={clear_bounds:?} clear_visible={clear_visible} clear_enabled={clear_enabled} controls_fit={controls_fit} input_focus={input_focus} foreground={foreground} empty_visible={empty_visible} empty_label={empty_label} has_preview={has_preview} preview_expected={preview_expected} preview_visible={preview_visible:?} preview_fits={preview_fits} heading={heading:?} body={body:?} open={open:?} thumbnail_expected={thumbnail_expected} thumbnail_visible={thumbnail_visible} thumbnail={thumbnail:?}"
            ));
            let ok = moved && measured && outer == requested && mode_ok && results_ok
                && search_visible && clear_visible && clear_enabled && controls_fit && input_focus && foreground
                && has_preview == has_actions && preview_fits
                && thumbnail_visible == thumbnail_expected
                && preview_visible == (preview_expected, preview_expected, preview_expected);
            (ok, client.1, preview_expected)
        };

        // The initial object/draft setup can leave EN_CHANGE in EVENTS.
        // Apply real rebuilds before the fixture substitutes its own rows.
        let pending_edit = EVENTS.with(|events| events.borrow().iter()
            .any(|event| matches!(event, Event::Command(SEARCH, EN_CHANGE_CODE))));
        self.dispatch_native_message(&MSG {
            hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        Self::record_smoke(format_args!(
            "object preview fixture: pending_edit={pending_edit} ready_rows={}", self.items.len()
        ));
        let original_items = self.items.clone();
        let original_mode = self.settings.result_layout;
        let typed = self.launcher_object.kind();
        let mut passed = original_items.len() > 1 && original_items.iter().all(|(_, action)| {
            matches!(action, Action::Registered(hit) if hit.input_kind == typed)
        });
        for layout in [ResultLayout::List, ResultLayout::Grouped] {
            self.settings.result_layout = layout;
            for count in [0, 1, original_items.len()] {
                self.items = original_items.iter().take(count).cloned().collect();
                self.update_home_results(false, count == 0, false);
                self.results.reset(self.items.iter().map(|(name, _)| name.as_str()),
                    (count != 0).then_some(0));
                self.refresh_inline_preview();
                // Replacing fixture rows can require layout even at the same size.
                enqueue(Event::Layout);
                let moved = resize(self, minimum_size, false);
                let (minimum, full_client, _) = check(self, layout, count, "minimum", minimum_size, moved);
                let moved = resize(self, compact_size, true);
                let (narrowed, compact_client, preview_expected) =
                    check(self, layout, count, "constrained", compact_size, moved);
                let shrank = compact_client > 0 && compact_client < full_client;
                let compact = narrowed && shrank && !preview_expected;
                let moved = resize(self, minimum_size, false);
                let (restored, restored_client, _) = check(self, layout, count, "restored", minimum_size, moved);
                let restored = restored && restored_client == full_client;
                Self::record_smoke(format_args!(
                    "object preview room verdict: kind={typed:?} layout={layout:?} count={count} minimum={minimum} shrank={shrank} compact={compact} restored={restored}"
                ));
                passed &= minimum && compact && restored;
            }
        }
        self.items = original_items;
        self.settings.result_layout = original_mode;
        self.update_home_results(false, self.items.is_empty(), false);
        self.results.reset(self.items.iter().map(|(name, _)| name.as_str()), Some(0));
        self.refresh_inline_preview();
        resize(self, (original.right - original.left, original.bottom - original.top), false) && passed
    }

    fn exercise_typed_input(&mut self) -> bool {
        use crate::host_input::{ImageFormat, ImageMetadata};
        self.switch(View::Home);
        self.reveal();
        let draft = "查询🦊 夹具 ";
        set(self.search, draft);
        send(self.search, EM_SETSEL, 2, 4);
        let Some(metadata) = ImageMetadata::new(320, 180, ImageFormat::Png).ok() else { return false; };
        self.apply_launcher_object(HostInput::image(metadata), Some(Thumbnail {
            width: 32,
            height: 18,
            pixels: (0..32 * 18).flat_map(|i| if i / 32 < 9 { [235, 133, 84, 255] } else { [142, 188, 51, 255] }).collect(),
        }));
        let image_match = get(self.hint) == "图片动作" && self.items.len() == 2 && matches!(&self.items[0].1,
            Action::Registered(m) if matches!(m.run, Run::ObjectDetails));
        let preview = self.preview_shown && get(self.preview_heading).contains("320")
            && get(self.preview_body).contains("像素") && unsafe { IsWindowVisible(self.preview_thumbnail) != 0 };
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            let dest = std::path::Path::new(&path).with_file_name("QingDock-object-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
        }
        let compact = self.exercise_short_preview_layout();
        let room = self.exercise_object_preview_room();
        let image_chip = get(self.home_object_chip) == "图片 · 320 × 180"
            && unsafe { IsWindowVisible(self.home_object_chip) != 0 };
        let opens = self.event(Event::Command(NAV_INLINE_OPEN, 0)).is_ok()
            && self.view == View::Log && get(self.text).contains("320");
        self.switch(View::Home);
        let Ok(replacement) = HostInput::files(vec![PathBuf::from(r"C:\QingDock-fixture\目录")])
            else { return false; };
        self.apply_launcher_object(replacement, None);
        let file_chip = get(self.home_object_chip) == "路径 · 1 项" && get(self.hint) == "文件动作"
            && unsafe { IsWindowVisible(self.home_object_clear) != 0 };
        let eligible = self.items.len();
        set(self.search, "qd-unmatched-filter");
        self.dispatch_native_message(&MSG {
            hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let filter_button = get(self.home_search_clear) == "清空筛选" && self.items.is_empty()
            && unsafe { IsWindowVisible(self.home_search_clear) != 0 };
        send(self.home_search_clear, BM_CLICK, 0, 0);
        self.dispatch_native_message(&MSG {
            hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let filter_reset = filter_button && get(self.search).is_empty()
            && self.launcher_object.kind() == InputKind::FileList
            && self.items.len() == eligible && eligible > 0
            && unsafe { IsWindowVisible(self.home_object_clear) != 0 && IsWindowVisible(self.home_search_clear) == 0 };
        let no_auto_selection = self.selected_row() == -1;
        // The no-match exercise intentionally loses selection. Start the
        // existing draft-restoration exercise from its original details row.
        let details_row = self.items.iter().position(|(_, action)| {
            matches!(action, Action::Registered(hit) if hit.id == "core/object/files")
        });
        if let Some(row) = details_row { self.select_row(row); }
        Self::record_smoke(format_args!(
            "home object filter: clear_only_filter={filter_reset} no_auto_selection={no_auto_selection} details_seeded={}",
            details_row.is_some()
        ));
        set(self.search, "清单");
        let key = |app: &mut Self, code: u16| {
            app.dispatch_native_message(&MSG {
                hwnd: unsafe { GetFocus() }, message: WM_KEYDOWN, wParam: code as usize,
                ..unsafe { std::mem::zeroed() }
            });
        };
        for _ in 0..6 {
            if unsafe { GetFocus() == self.home_object_clear } { break; }
            key(self, windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_TAB);
        }
        let keyboard_clear = unsafe { GetFocus() == self.home_object_clear };
        let filtered_before_clear = get(self.search) == "清单"
            && self.launcher_object.kind() == InputKind::FileList && self.selected_row() == 0
            && matches!(self.items.as_slice(), [(_, Action::Registered(hit))] if hit.id == "core/object/files");
        if keyboard_clear { key(self, VK_RETURN); }
        let object_cleared = self.launcher_object.kind() == InputKind::None;
        let draft_text = get_units(self.search) == draft.encode_utf16().collect::<Vec<_>>();
        let draft_selection = self.search_selection() == (2, 4);
        let controls_restored = unsafe { GetFocus() == self.search && IsWindowVisible(self.home_object_chip) == 0
            && IsWindowVisible(self.home_object_clear) == 0 };
        let preview_cleared = !self.preview_shown && INLINE_THUMBNAIL.with(|stored| stored.borrow().is_none());
        let clears = filter_reset && no_auto_selection && details_row.is_some()
            && keyboard_clear && filtered_before_clear && object_cleared && draft_text
            && draft_selection && controls_restored && preview_cleared;
        Self::record_smoke(format_args!(
            "home object draft: filtered_selection={filtered_before_clear} object_cleared={object_cleared} draft_text={draft_text} draft_selection={draft_selection} controls_restored={controls_restored} preview_cleared={preview_cleared}"
        ));
        self.restore_launcher_draft();
        set(self.search, "");
        self.rebuild();
        let Ok(files) = HostInput::files(vec![PathBuf::from(r"C:\QingDock-fixture\notes.txt")]) else { return false; };
        self.finish_capture(Ok(None), files, None, vec![ShellItemKind::File], None);
        let panel_match = get(self.title) == "已选中文件：notes.txt"
            && !get(self.title).contains("QingDock-fixture")
            && self.view == View::Pick && self.items.len() == 5
            && matches!(&self.items[0].1, Action::Registered(m) if matches!(m.run, Run::ObjectDetails))
            && self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m) if matches!(m.run, Run::RevealLocalFile)));
        let folder = PathBuf::from(r"C:\QingDock-fixture\Folder");
        let second = PathBuf::from(r"C:\QingDock-fixture\other.txt");
        self.finish_capture(Ok(None), HostInput::files(vec![folder.clone()]).unwrap(), None, vec![ShellItemKind::Folder], None);
        let folder_label = get(self.title) == "已选中文件夹：Folder";
        self.finish_capture(Ok(None), HostInput::files(vec![folder, second]).unwrap(), None, vec![ShellItemKind::Folder, ShellItemKind::File], None);
        let group_label = get(self.title) == "已选中 2 项（1 个文件夹）"
            && !get(self.title).contains("other.txt") && get(self.edit).is_empty();
        self.switch(View::Home);
        Self::record_smoke(format_args!("typed input: image={image_match}, inline={preview}, image_chip={image_chip}, opens={opens}, file_chip={file_chip}, keyboard_clear={keyboard_clear}, clears={clears}, files={panel_match}, folder_summary={folder_label}, mixed_summary={group_label}"));
        image_match && preview && compact && room && image_chip && opens && file_chip && clears
            && panel_match && folder_label && group_label
    }
    fn exercise_native_file_drop(&mut self) -> bool {
        use windows_sys::Win32::Foundation::GlobalFree;
        use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        use windows_sys::Win32::UI::Shell::DragFinish;

        // Use the same posted message and ownership transfer as a shell drop.
        // These are Unicode paths only; no real file, clipboard or Explorer is needed.
        fn post_drop(target: HWND, paths: &[&str], malformed: bool) -> Option<usize> {
            let offset = if malformed { 19 } else { 20 };
            let mut blob: Vec<u16> = vec![offset, 0, 0, 0, 0, 0, 0, 0, 1, 0];
            for path in paths { blob.extend(path.encode_utf16().chain([0])); }
            if paths.is_empty() { blob.push(0); }
            blob.push(0);
            unsafe {
                let bytes = std::mem::size_of_val(blob.as_slice());
                let drop = GlobalAlloc(GMEM_MOVEABLE, bytes);
                if drop.is_null() { return None; }
                let data = GlobalLock(drop).cast::<u16>();
                if data.is_null() {
                    GlobalFree(drop);
                    return None;
                }
                std::ptr::copy_nonoverlapping(blob.as_ptr(), data, blob.len());
                GlobalUnlock(drop);
                if PostMessageW(target, WM_DROPFILES, drop as usize, 0) == 0 {
                    DragFinish(drop);
                    return None;
                }
                Some(drop as usize)
            }
        }

        fn drop_message(target: HWND, paths: &[&str], malformed: bool) -> Option<MSG> {
            let handle = post_drop(target, paths, malformed)?;
            let mut message: MSG = unsafe { std::mem::zeroed() };
            (unsafe { PeekMessageW(&mut message, target, WM_DROPFILES, WM_DROPFILES, PM_REMOVE) } != 0
                && message.wParam == handle).then_some(message)
        }

        fn dispatch_drop(app: &mut App, target: HWND, paths: &[&str], malformed: bool) -> bool {
            let Some(message) = drop_message(target, paths, malformed) else { return false; };
            app.dispatch_native_message(&message);
            true
        }

        let owner = self.h;
        let edit = self.edit;

        let one = r"C:\QingDock-fixture\验 收.txt";
        let two = r"C:\QingDock-fixture\第二份.txt";
        let locate = |app: &App| app.items.iter().any(|(_, action)|
            matches!(action, Action::Registered(m) if matches!(m.run, Run::RevealLocalFile)));
        let accepted = |app: &App| unsafe {
            (GetWindowLongW(app.h, GWL_EXSTYLE) as u32 & WS_EX_ACCEPTFILES) != 0
        };
        self.switch(View::Home);
        self.reveal();
        set(self.search, "测试原有输入");
        send(self.search, EM_SETSEL, 2, 4);
        self.rebuild();
        let single = accepted(self) && dispatch_drop(self, owner, &[one], false)
            && self.launcher_object.as_files().is_some_and(|f| f == [PathBuf::from(one)])
            && get(self.search).is_empty() && self.preview_shown
            && get(self.preview_body).contains("验 收.txt") && locate(self);
        let multiple = dispatch_drop(self, owner, &[one, two], false)
            && self.launcher_object.as_files().is_some_and(|f| f == [PathBuf::from(one), PathBuf::from(two)])
            && self.preview_shown && get(self.preview_body).contains("第二份.txt") && !locate(self);
        let room = self.exercise_object_preview_room();
        let details = self.event(Event::Command(NAV_INLINE_OPEN, 0)).is_ok()
            && self.view == View::Log && get(self.text).contains(one) && get(self.text).contains(two);
        // A drop queued as the launcher switches pages must be consumed but ignored.
        let ignored = !accepted(self) && dispatch_drop(self, owner, &[two], false)
            && self.view == View::Log && get(self.text).contains(one)
            && self.launcher_object.as_files().is_some_and(|f| f.len() == 2);
        self.switch(View::Home);
        let clear = self.exercise_key(VK_ESCAPE, self.search, false)
            && self.view == View::Home && self.launcher_object.kind() == InputKind::None
            && get(self.search) == "测试原有输入" && self.search_selection() == (2, 4)
            && !self.preview_shown;
        set(self.search, "");
        self.rebuild();
        Self::record_smoke(format_args!("native file drop: single={single}, multiple={multiple}, details={details}, ignored={ignored}, clear={clear}"));
        let launcher = single && multiple && room && details && ignored && clear;

        self.capture_done(Ok(String::new()));
        let pick_rejects = !accepted(self) && dispatch_drop(self, owner, &[one], false)
            && dispatch_drop(self, edit, &[two], false)
            && self.view == View::Pick && self.selection_object.kind() == InputKind::None;
        self.switch(View::Home);
        Self::record_smoke(format_args!("selection-only native drop: pick_rejects={pick_rejects}"));
        launcher && pick_rejects
    }

    fn send_pick_mouse_fixture(&mut self, message: u32, point: (i32, i32), tick: u32) {
        let mut mouse: MSG = unsafe { std::mem::zeroed() };
        mouse.hwnd = self.pick_grid.as_ref().map_or(self.list, |grid| grid.window);
        mouse.message = message;
        mouse.lParam = (((point.1 as u16 as u32) << 16) | point.0 as u16 as u32) as i32 as isize;
        mouse.time = tick;
        mouse.pt = POINT { x: point.0, y: point.1 };
        unsafe { ClientToScreen(mouse.hwnd, &mut mouse.pt); }
        self.dispatch_native_message(&mouse);
    }

    fn exercise_panel_mouse_actions(&mut self) -> bool {
        let Ok(files) = HostInput::files(vec![PathBuf::from(r"C:\QingDock-fixture\notes.txt")])
            else { return false; };
        let rect_of = |hw| unsafe {
            let mut r: RECT = std::mem::zeroed();
            (GetWindowRect(hw, &mut r) != 0).then_some((r.left, r.top, r.right, r.bottom))
        };
        let mut drain_msg: MSG = unsafe { std::mem::zeroed() };
        drain_msg.hwnd = self.h;
        drain_msg.message = WM_NULL;
        self.switch(View::Home);
        self.reveal();
        self.capture_done_object(files.clone());
        self.pump_paste_test(100, |_| true);
        let Some(first) = self.row_bounds(0) else { return false; };
        let hit = (first.left + 15, (first.top + first.bottom) / 2);
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 1000);
        self.send_pick_mouse_fixture(WM_MOUSEMOVE, (hit.0 + 70, hit.1), 1010);
        self.send_pick_mouse_fixture(WM_LBUTTONUP, hit, 1020);
        let drag_ignored = self.view == View::Pick;
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, (hit.0, -5), 1600);
        self.send_pick_mouse_fixture(WM_LBUTTONUP, (hit.0, -5), 1610);
        let off_row_ignored = self.view == View::Pick;
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 2300);
        self.send_pick_mouse_fixture(WM_LBUTTONUP, hit, 2310);
        let single = self.view == View::Log && get(self.text).contains("notes.txt");

        // Stale ObjectCopied (both Ok and Err) from an earlier Pick session must
        // never pollute status, trigger resize, or disturb a live row press.
        self.capture_done_object(files.clone());
        let stale_session = self.pick_session;
        self.capture_done_object(files.clone());
        self.pump_paste_test(100, |_| true);
        let Some(first) = self.row_bounds(0) else { return false; };
        let hit = (first.left + 15, (first.top + first.bottom) / 2);
        let before_frame = rect_of(self.h);
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 3000);
        self.bridge.send(Worker::ObjectCopied(Some(stale_session), true, Ok(())));
        self.bridge.send(Worker::ObjectCopied(Some(stale_session), false, Err("旧会话复制失败".into())));
        self.workers();
        self.dispatch_native_message(&drain_msg);
        let stale_ignored_while_down = self.view == View::Pick
            && self.pick_session != stale_session
            && get(self.status).is_empty()
            && unsafe { IsWindowVisible(self.status) == 0 }
            && rect_of(self.h) == before_frame
            && self.pick_click.is_pressed();
        self.send_pick_mouse_fixture(WM_LBUTTONUP, hit, 3010);
        let stale_copy_isolated = stale_ignored_while_down
            && self.view == View::Log && get(self.text).contains("notes.txt");

        // Same-session async ObjectCopied followed by real same-candidate IndexReady
        // and output refresh between WM_LBUTTONDOWN and WM_LBUTTONUP must keep
        // displayed state/frame/foreground stable and still activate Row 0 once.
        let saved_apps_all = std::mem::take(&mut self.apps);
        let bg_index = || vec![IndexedApp {
            label: "后台索引应用".into(),
            path: PathBuf::from(r"C:\QingDock-fixture\bg-index.lnk"),
            search: SearchKey::new("后台索引应用"),
        }];
        self.capture_done_object(files.clone());
        self.pump_paste_test(100, |_| true);
        let current_session = self.pick_session;
        let Some(first) = self.row_bounds(0) else { self.apps = saved_apps_all; return false; };
        let hit = (first.left + 15, (first.top + first.bottom) / 2);
        let before_frame = rect_of(self.h);
        let before_fg = unsafe { GetForegroundWindow() };
        let before_gen = self.pick_generation;
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 3800);
        self.bridge.send(Worker::ObjectCopied(Some(current_session), true, Ok(())));
        self.bridge.send(Worker::IndexReady(self.index_gen, bg_index()));
        self.workers();
        self.update_output();
        self.dispatch_native_message(&drain_msg);
        let stable_while_down = self.view == View::Pick
            && rect_of(self.h) == before_frame
            && unsafe { GetForegroundWindow() == before_fg && IsWindowVisible(self.status) == 0 }
            && self.pick_generation == before_gen
            && self.pick_click.is_pressed()
            && self.pick_refresh_pending.get() == Some(current_session);
        self.send_pick_mouse_fixture(WM_LBUTTONUP, hit, 3810);
        let mid_press_activates_once = stable_while_down
            && self.view == View::Log && get(self.text).contains("notes.txt")
            && self.pick_refresh_pending.get().is_none();

        // If a real IndexReady actually changes Pick candidates while a row is held,
        // pick_click must be invalidated so releasing never fires a stale action.
        let saved_history = std::mem::take(&mut self.app_history);
        self.apps.clear();
        let stale_path = PathBuf::from(r"C:\QingDock-fixture\stale-app.lnk");
        self.apps.push(IndexedApp {
            label: "即将移除的面板应用".into(),
            path: stale_path.clone(),
            search: SearchKey::new("即将移除的面板应用"),
        });
        AppHistory::toggle(&mut self.app_history.panel, stale_path.clone());
        self.capture_done(Ok(String::new()));
        self.pump_paste_test(100, |_| true);
        let changed_candidate_cancels_press = if let Some(idx) = self.items.iter().position(|(_, a)| matches!(a, Action::App(p) if *p == stale_path)) {
            if let Some(row) = self.row_bounds(idx) {
                let target_hit = (row.left + 15, (row.top + row.bottom) / 2);
                let down_gen = self.pick_generation;
                self.send_pick_mouse_fixture(WM_LBUTTONDOWN, target_hit, 4200);
                let armed = self.pick_click.is_pressed();
                self.bridge.send(Worker::IndexReady(self.index_gen, vec![]));
                self.workers();
                self.dispatch_native_message(&drain_msg);
                let canceled = armed && !self.pick_click.is_pressed() && self.pick_generation != down_gen;
                self.send_pick_mouse_fixture(WM_LBUTTONUP, target_hit, 4210);
                canceled && self.view == View::Pick
            } else { false }
        } else { false };
        self.app_history = saved_history;

        // If the press is canceled instead of activating, the deferred refresh
        // flushes for the same session once the button is released.
        self.capture_done_object(files);
        self.pump_paste_test(100, |_| true);
        let current_session = self.pick_session;
        let Some(first) = self.row_bounds(0) else { self.apps = saved_apps_all; return false; };
        let hit = (first.left + 15, (first.top + first.bottom) / 2);
        let before_h = rect_of(self.h).map_or(0, |(_, t, _, b)| b - t);
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 4600);
        self.bridge.send(Worker::ObjectCopied(Some(current_session), false, Err("剪贴板被占用".into())));
        self.bridge.send(Worker::IndexReady(self.index_gen, bg_index()));
        self.workers();
        self.dispatch_native_message(&drain_msg);
        let deferred_while_down = rect_of(self.h).map_or(0, |(_, t, _, b)| b - t) == before_h
            && unsafe { IsWindowVisible(self.status) == 0 }
            && self.pick_refresh_pending.get() == Some(current_session);
        self.send_pick_mouse_fixture(WM_MOUSEMOVE, (hit.0 + 70, hit.1), 4610);
        self.send_pick_mouse_fixture(WM_LBUTTONUP, (hit.0 + 70, hit.1), 4620);
        let after_h = rect_of(self.h).map_or(0, |(_, t, _, b)| b - t);
        let canceled_flushes = deferred_while_down
            && self.view == View::Pick
            && get(self.status) == "剪贴板被占用"
            && unsafe { IsWindowVisible(self.status) != 0 }
            && after_h > before_h
            && self.pick_refresh_pending.get().is_none();

        self.apps = saved_apps_all;

        // Replacing Pick session A with distinct synthetic files B that produce
        // identical menu rows/order before mouse-up must cancel the held press:
        // old mouse-up causes zero action/consent/send with foreground & anchor
        // preserved, and a fresh click executes B once and never A.
        let Ok(files_a) = HostInput::files(vec![PathBuf::from(r"C:\QingDock-fixture\session-a.txt")])
            else { return false; };
        let Ok(files_b) = HostInput::files(vec![PathBuf::from(r"C:\QingDock-fixture\session-b.txt")])
            else { return false; };
        let anchor = unsafe { monitor_work(MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST)) }
            .map_or((120, 120), |w| (w.left + 120, w.top + 120));
        self.log.clear();
        let launches_before = self.url_smoke_launches;
        self.finish_capture(Ok(None), files_a, Some(anchor), vec![ShellItemKind::File], None);
        self.pump_paste_test(100, |_| true);
        let items_a = self.items.clone();
        let row0_is_files = items_a.first().is_some_and(|(_, a)| {
            matches!(a, Action::Registered(m) if matches!(m.run, Run::ObjectDetails))
        });
        let Some(first) = self.row_bounds(0) else { return false; };
        let hit = (first.left + 15, (first.top + first.bottom) / 2);
        let session_a = self.pick_session;
        let gen_a = self.pick_generation;
        let frame_a = rect_of(self.h);
        let fg_a = unsafe { GetForegroundWindow() };
        let Some(origin_a) = PickOrigin::read(fg_a) else { return false; };
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 5600);
        let armed_a = self.pick_click.is_pressed();
        let request_b = 9001u64;
        self.selection_read = Some(SelectionRead {
            request: request_b,
            origin: origin_a, focused: native::focused_window(fg_a) as usize,
            passive: false,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        self.bridge.send(Worker::SelectedObject(request_b, Some(anchor), Box::new(files_b), vec![ShellItemKind::File]));
        self.workers();
        self.dispatch_native_message(&drain_msg);
        let same_rows = self.items.len() == items_a.len()
            && self.items.iter().zip(&items_a).all(|(b, a)| b.0 == a.0 && b.1.same_pick_candidate(&a.1));
        let replaced_canceled = row0_is_files
            && armed_a
            && same_rows
            && self.pick_session != session_a
            && self.pick_generation != gen_a
            && !self.pick_click.is_pressed()
            && self.pick_refresh_pending.get().is_none()
            && self.panel_anchor == Some((anchor.0, anchor.1, true))
            && rect_of(self.h) == frame_a
            && unsafe { GetForegroundWindow() == fg_a };
        self.send_pick_mouse_fixture(WM_LBUTTONUP, hit, 5610);
        let stale_up_noop = replaced_canceled
            && self.view == View::Pick
            && self.log.is_empty()
            && self.busy.is_none()
            && self.url_consent.is_none()
            && self.url_check.is_none()
            && self.url_smoke_launches == launches_before
            && !self.object_copy_busy
            && !self.local_reveal_busy
            && self.panel_anchor == Some((anchor.0, anchor.1, true))
            && rect_of(self.h) == frame_a
            && unsafe { GetForegroundWindow() == fg_a };
        self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 5650);
        self.send_pick_mouse_fixture(WM_LBUTTONUP, hit, 5660);
        let log_text = get(self.text);
        let session_replace_blocks_stale_up = stale_up_noop
            && self.view == View::Log
            && self.log == r"C:\QingDock-fixture\session-b.txt"
            && log_text == r"C:\QingDock-fixture\session-b.txt"
            && !log_text.contains("session-a.txt")
            && self.busy.is_none()
            && self.url_consent.is_none()
            && self.url_check.is_none()
            && self.url_smoke_launches == launches_before
            && !self.object_copy_busy
            && !self.local_reveal_busy;

        self.switch(View::Home);
        Self::record_smoke(format_args!(
            "mouse actions: drag_ignored={drag_ignored}, off_row_ignored={off_row_ignored}, single_click={single}, stale_copy_isolated={stale_copy_isolated}, mid_press_activates_once={mid_press_activates_once}, changed_candidate_cancels={changed_candidate_cancels_press}, canceled_flushes={canceled_flushes}, session_replace_blocks_stale_up={session_replace_blocks_stale_up}"
        ));
        drag_ignored && off_row_ignored && single && stale_copy_isolated && mid_press_activates_once && changed_candidate_cancels_press && canceled_flushes && session_replace_blocks_stale_up
    }

    fn open_builtin_settings_fixture(&mut self, area: SettingsArea) -> Option<()> {
        let (_, id) = Self::builtin_settings_identity(area);
        self.switch(View::Plugins);
        self.reveal();
        let row = self.items.iter().position(|(_, action)| {
            matches!(action, Action::PluginToggle(found) if found == id)
        })?;
        self.select_row(row);
        self.refresh_plugin_details();
        if unsafe { IsWindowVisible(self.plugin_settings_button) } == 0 { return None; }
        send(self.plugin_settings_button, BM_CLICK, 0, 0);
        self.dispatch_native_message(&MSG { hwnd: self.h, message: WM_NULL,
            ..unsafe { std::mem::zeroed() } });
        (self.view == View::Settings && self.builtin_settings_area() == Some(area)).then_some(())
    }

    fn plugin_catalog_tab_fixture(&mut self, backwards: bool) -> bool {
        unsafe {
            let focus = GetFocus();
            let mut saved = [0u8; 256];
            if !self.test || self.view != View::Plugins || GetParent(focus) != self.h
                || GetKeyboardState(saved.as_mut_ptr()) == 0
            {
                return false;
            }
            let mut state = saved;
            state[VK_SHIFT as usize] = if backwards { 0x80 } else { 0 };
            state[VK_CONTROL as usize] = 0;
            state[VK_MENU as usize] = 0;
            if SetKeyboardState(state.as_ptr()) == 0 { return false; }
            self.dispatch_native_message(&MSG {
                hwnd: focus, message: WM_KEYDOWN, wParam: VK_TAB as usize, lParam: 1,
                ..std::mem::zeroed()
            });
            SetKeyboardState(saved.as_ptr()) != 0
        }
    }

    fn exercise_builtin_settings_navigation(&mut self) -> Option<bool> {
        use launcher_theme::ThemeChoice;
        if !self.test { return None; }
        let original_theme = self.settings.ui_theme;
        let original_pinyin = self.settings.double_pinyin;
        let (theme, arrow) = match original_theme {
            ThemeChoice::Dark => (ThemeChoice::Light, VK_DOWN),
            ThemeChoice::Light => (ThemeChoice::Dark, VK_UP),
            ThemeChoice::System => (ThemeChoice::Light, VK_UP),
        };
        let pinyin = serde_json::to_string(&original_pinyin).ok()?;
        let config = |theme| {
            let theme = serde_json::to_string(&theme).ok()?;
            Some(format!("{{ \"UiTheme\": {theme}, \"DoublePinyin\": {pinyin}, \"Presets\": [], \"Shortcuts\": [], \"UnknownFixture\": true }}\n"))
        };
        let initial = config(original_theme)?;
        let expected = config(theme)?;
        let root = std::env::temp_dir().join(format!("QingDock-ParkedSettings-{}", std::process::id()));
        std::fs::create_dir(&root).ok()?;
        let previous_config = std::mem::replace(&mut self.config, root.join("config.json"));
        let previous_revision = self.config_revision.replace(ConfigRevision::File(initial.clone()));
        let result = std::fs::write(&self.config, initial).ok()
            .and_then(|()| self.exercise_builtin_settings_navigation_in_fixture(theme, arrow, &expected));

        if self.builtin_settings_area().is_some() { self.return_to_plugins(false); }
        self.plugin_settings_drafts = [None, None];
        self.config = previous_config;
        self.config_revision = previous_revision;
        self.settings.ui_theme = original_theme;
        self.settings.double_pinyin = original_pinyin;
        if let Some(panel) = &mut self.settings_panel {
            panel.set_appearance(AppearanceChange::Theme(original_theme));
            panel.set_appearance(AppearanceChange::DoublePinyin(original_pinyin));
        }
        self.refresh_theme();
        let _ = std::fs::remove_dir_all(root);
        result
    }

    fn exercise_builtin_settings_navigation_in_fixture(
        &mut self, theme: launcher_theme::ThemeChoice, arrow: u16, expected_config: &str,
    ) -> Option<bool> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F4;
        let key = |app: &mut Self, vk: u16| {
            app.dispatch_native_message(&MSG { hwnd: unsafe { GetFocus() },
                message: WM_KEYDOWN, wParam: vk as usize, lParam: 1, ..unsafe { std::mem::zeroed() } });
        };
        let wake = |app: &mut Self| {
            app.dispatch_native_message(&MSG { hwnd: app.h, message: WM_NULL,
                ..unsafe { std::mem::zeroed() } });
        };
        let pick = |app: &mut Self, area: SettingsArea| {
            let (_, id) = Self::builtin_settings_identity(area);
            let Some(row) = app.items.iter().position(|(_, action)| {
                matches!(action, Action::PluginToggle(found) if found == id)
            }) else {
                Self::record_smoke(format_args!("builtin settings: area={area:?} phase=select row=false"));
                return None;
            };
            app.select_row(row);
            app.refresh_plugin_details();
            unsafe { SetFocus(app.list); }
            let list_focus = unsafe { GetFocus() == app.list };
            let button_visible = unsafe { IsWindowVisible(app.plugin_settings_button) != 0 };
            let mut tabs = 0;
            let mut before_button = app.list;
            for _ in 0..10 {
                if unsafe { GetFocus() } == app.plugin_settings_button { break; }
                before_button = unsafe { GetFocus() };
                if !app.plugin_catalog_tab_fixture(false) { break; }
                tabs += 1;
            }
            let button_focus = unsafe { GetFocus() == app.plugin_settings_button };
            let reverse = button_focus && before_button != app.plugin_settings_button
                && app.plugin_catalog_tab_fixture(true) && unsafe { GetFocus() == before_button };
            let forward_again = reverse && app.plugin_catalog_tab_fixture(false)
                && unsafe { GetFocus() == app.plugin_settings_button };
            let row_kept = app.selected_row() == row as isize;
            Self::record_smoke(format_args!(
                "builtin settings: area={area:?} phase=tab list_focus={list_focus} visible={button_visible} button_focus={button_focus} tabs={tabs} reverse={reverse} forward_again={forward_again} row_kept={row_kept}"
            ));
            if !list_focus || !button_visible || !button_focus || !reverse || !forward_again || !row_kept {
                return None;
            }
            key(app, VK_RETURN);
            let opened = app.view == View::Settings && app.builtin_settings_area() == Some(area);
            Self::record_smoke(format_args!("builtin settings: area={area:?} phase=enter opened={opened}"));
            opened.then_some(())
        };
        let returned = |app: &Self, area: SettingsArea, via: &str| {
            let (_, id) = Self::builtin_settings_identity(area);
            let catalog = app.view == View::Plugins;
            let button_focus = unsafe { GetFocus() == app.plugin_settings_button };
            let exact_item = matches!(app.items.get(app.selected_row() as usize),
                Some((_, Action::PluginToggle(found))) if found == id);
            Self::record_smoke(format_args!(
                "builtin settings: area={area:?} phase={via} catalog={catalog} focus={button_focus} exact_item={exact_item}"
            ));
            catalog && button_focus && exact_item
        };
        let before = self.next;
        let mut editors = Vec::new();
        for (area, value) in [(SettingsArea::Anywhere, "预设临时文本"), (SettingsArea::Shortcuts, "指令临时文本")] {
            pick(self, area)?;
            let panel = self.settings_panel.as_ref()?;
            let field = match panel.builtin_fixture_field(area) {
                Ok(field) => field,
                Err(reason) => {
                    Self::record_smoke(format_args!("builtin settings: area={area:?} phase=form reason={reason}"));
                    return None;
                }
            };
            set(field, value);
            unsafe { SetFocus(field); }
            send(field, EM_SETSEL, 1, 3);
            editors.push((area, value, panel.hwnd(), field));
            key(self, VK_ESCAPE);
            if !returned(self, area, "escape") { return Some(false); }
        }
        // Both plugin editors are parked. Use the normal catalog back and
        // host entry controls, then confirm the native appearance controls.
        let parked = self.plugin_settings_drafts.iter().all(Option::is_some);
        let catalog_revision = self.catalog_revision;
        send(self.nav[0], BM_CLICK, 0, 0);
        wake(self);
        let host = self.view == View::Settings && self.builtin_settings_area().is_none();
        if host && self.settings_panel.as_ref()?.focus_appearance_theme_fixture().is_some() {
            key(self, VK_F4);
            key(self, arrow);
            key(self, VK_RETURN);
        }
        let theme_committed = host && self.view == View::Settings && self.settings.ui_theme == theme;
        let appearance_only = std::fs::read_to_string(&self.config).is_ok_and(|raw| raw == expected_config);
        let (pinyin, arrow, presses) = match self.settings.double_pinyin {
            ShuangpinScheme::Off => (ShuangpinScheme::Xiaohe, VK_DOWN, 1),
            ShuangpinScheme::Xiaohe => (ShuangpinScheme::Off, VK_UP, 1),
            ShuangpinScheme::Microsoft => (ShuangpinScheme::Off, VK_UP, 2),
            ShuangpinScheme::Ziranma => (ShuangpinScheme::Off, VK_UP, 3),
        };
        let expected = AppearanceChange::DoublePinyin(pinyin).update_json(expected_config).ok()?;
        let pinyin_control = host && self.settings_panel.as_ref()?.focus_double_pinyin_fixture().is_some();
        if pinyin_control {
            key(self, VK_F4);
            for _ in 0..presses {
                key(self, arrow);
            }
            key(self, VK_RETURN);
        }
        let pinyin_committed = pinyin_control && self.view == View::Settings
            && self.settings.double_pinyin == pinyin
            && self.settings_panel.as_ref()?.double_pinyin_fixture(pinyin, pinyin, false, "")
            && std::fs::read_to_string(&self.config).is_ok_and(|raw| raw == expected);
        let unchanged_catalog = self.catalog_revision == catalog_revision;
        let open_catalog = self.settings_panel.as_ref()?.open_plugins_fixture();
        wake(self);
        let catalog_return = open_catalog && self.view == View::Plugins;
        Self::record_smoke(format_args!(
            "parked plugin appearance: parked={parked} committed={theme_committed} appearance_only={appearance_only} pinyin_committed={pinyin_committed} unchanged_catalog={unchanged_catalog} catalog_return={catalog_return}"
        ));
        if !catalog_return { return Some(false); }
        let mut drafts_kept = true;
        for (area, value, window, field) in editors {
            // Activate the currently visible catalog control on the exact item.
            pick(self, area)?;
            let editor = self.settings_panel.as_ref()?;
            let same_editor = window == editor.hwnd();
            let text_kept = same_editor && get(field) == value;
            let field_focus = same_editor && unsafe { GetFocus() == field };
            let range_kept = same_editor && edit_selection(field) == (1, 3);
            Self::record_smoke(format_args!(
                "builtin settings: area={area:?} phase=resume same_editor={same_editor} text_kept={text_kept} field_focus={field_focus} range_kept={range_kept}"
            ));
            drafts_kept &= text_kept && field_focus && range_kept;
            send(self.nav[0], BM_CLICK, 0, 0);
            self.dispatch_native_message(&MSG { hwnd: self.h, message: WM_NULL,
                ..unsafe { std::mem::zeroed() } });
            if !returned(self, area, "header_back") { return Some(false); }
        }
        pick(self, SettingsArea::Shortcuts)?;
        self.settings_panel.as_ref()?.cancel_builtin_fixture();
        self.process_settings_outcome();
        let canceled = returned(self, SettingsArea::Shortcuts, "cancel") && self.plugin_settings_drafts[1].is_none();
        let no_execution = self.next == before && self.busy.is_none();
        Self::record_smoke(format_args!(
            "builtin settings: scoped=true keyboard=true exact_return=true drafts_kept={drafts_kept} canceled={canceled} no_execution={no_execution}"
        ));
        Some(parked && theme_committed && appearance_only && pinyin_committed && unchanged_catalog
            && drafts_kept && canceled && no_execution)
    }

    fn exercise_plugin_management(&mut self) -> bool {
        self.switch(View::Home);
        self.reveal();
        if self.graphical_settings().is_err() { return false; }
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_TAB;
        let key = |app: &mut Self, target, key: u16| {
            app.dispatch_native_message(&MSG { hwnd: target, message: WM_KEYDOWN,
                wParam: key as usize, ..unsafe { std::mem::zeroed() } });
        };
        let wake = |app: &mut Self| {
            app.dispatch_native_message(&MSG { hwnd: app.h, message: WM_NULL,
                ..unsafe { std::mem::zeroed() } });
        };
        let saved = self.settings.result_layout;
        let draft = if saved == ResultLayout::List { ResultLayout::Grouped } else { ResultLayout::List };
        let prior = self.settings_panel.as_ref().map(|p| p.hwnd());
        let staged = self.settings_panel.as_ref().is_some_and(|p| p.select_appearance_category_fixture());
        wake(self);
        let controls = self.settings_panel.as_ref().filter(|_| staged)
            .and_then(|p| p.stage_plugin_navigation_fixture(draft));
        let mut tab_to_plugins = false;
        if let Some((category, button)) = controls {
            key(self, category, VK_TAB);
            tab_to_plugins = unsafe { GetFocus() == button && IsWindowVisible(button) != 0 }
                && get(button) == "插件管理";
            if tab_to_plugins { key(self, button, VK_RETURN); }
        }
        let opened = self.view == View::Plugins && unsafe { GetFocus() == self.list };
        if opened { key(self, self.list, VK_TAB); }
        let details_focus = opened && unsafe { GetFocus() == self.text }
            && unsafe { GetWindowLongW(self.text, GWL_STYLE) as u32 } & ES_READONLY as u32 != 0;
        let text = get(self.text);
        let lists_actions = self.view == View::Plugins && text.contains("触发条件")
            && text.contains("主页：不提供") && text.contains("超级面板：选中文字")
            && text.contains("主页：关键字 rw");
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE").filter(|_| opened) {
            let dest = std::path::Path::new(&path).with_file_name("QingDock-plugins-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
        }
        let button = get(self.buttons[2]) == "刷新插件" && unsafe { IsWindowVisible(self.buttons[2]) != 0 };
        let rescan = opened && button && self.exercise_plugin_rescan();
        let builtin_navigation = rescan && self.exercise_builtin_settings_navigation() == Some(true);
        if opened {
            send(self.nav[0], BM_CLICK, 0, 0);
            wake(self);
        }
        let returns = self.view == View::Settings && self.settings_panel.as_ref().map(|p| p.hwnd()) == prior;
        let draft_kept = returns && self.settings.result_layout == saved
            && self.settings_panel.as_ref().is_some_and(|p| p.plugin_navigation_draft(draft));
        let focus_restored = returns && controls.is_some_and(|(_, button)| unsafe { GetFocus() == button });
        self.settings_panel = None;
        self.switch(View::Home);
        Self::record_smoke(format_args!(
            "plugin catalog: tab_to_plugins={tab_to_plugins}, opened={opened}, details_focus={details_focus}, triggers={lists_actions}, rescan={rescan}, builtin_navigation={builtin_navigation}, return_settings={returns}, draft_kept={draft_kept}, focus_restored={focus_restored}"
        ));
        tab_to_plugins && opened && details_focus && lists_actions && rescan && builtin_navigation
            && returns && draft_kept && focus_restored
    }

    fn exercise_plugin_return_routes(&mut self) -> bool {
        const QUERY: &str = "返回验收 🦊";
        const RANGE: (u32, u32) = (5, 7);
        if !self.test || self.view != View::Home || self.settings_panel.is_some()
            || self.launcher_object.kind() != InputKind::None || self.busy.is_some()
        {
            return false;
        }
        let dispatch = |app: &mut Self, target, message, key| {
            app.dispatch_native_message(&MSG {
                hwnd: target, message, wParam: key, lParam: 1, ..unsafe { std::mem::zeroed() }
            });
        };
        let wake = |app: &mut Self| {
            let owner = app.h;
            dispatch(app, owner, WM_NULL, 0);
        };
        let paths = ["settings-return-a.lnk", "settings-return-b.lnk"].map(|name| self.exe.join(name));
        let synthetic_apps = paths.iter().map(|path| IndexedApp {
            label: QUERY.into(), search: SearchKey::new(QUERY), path: path.clone(),
        }).collect();
        let old_apps = std::mem::replace(&mut self.apps, synthetic_apps);
        let old_query = get(self.search);
        let old_range = self.search_selection();
        let old_status = get(self.status);
        let old_jobs = self.next;
        let old_opens = self.result_reflow_opens.replace(Vec::new());
        let verdict = (|| -> Option<bool> {
            self.reveal();
            set(self.search, QUERY);
            wake(self);
            let row = self.items.iter().enumerate().rfind(|(row, (_, action))| {
                *row > 0 && matches!(action, Action::App(path) if paths.contains(path))
            })?.0;
            let target = self.items[row].1.clone();
            self.select_row(row);
            send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
            let restored = |app: &Self| {
                app.view == View::Home && get(app.search) == QUERY && app.search_selection() == RANGE
                    && unsafe { GetFocus() == app.search }
                    && app.items.get(app.selected_row() as usize)
                        .is_some_and(|(_, action)| action.same_target(&target))
            };
            let ready = restored(self) && self.selected_row() == row as isize;

            send(self.more, BM_CLICK, 0, 0);
            wake(self);
            if self.view != View::Settings { return None; }
            let host = self.settings_panel.as_ref()?;
            let host_hwnd = host.hwnd();
            if !host.open_plugins_fixture() { return None; }
            wake(self);
            let nested_catalog = self.view == View::Plugins && get(self.nav[0]) == "‹ 返回设置";
            send(self.nav[0], BM_CLICK, 0, 0);
            wake(self);
            let nested_back = self.view == View::Settings
                && self.settings_panel.as_ref().is_some_and(|p| p.hwnd() == host_hwnd);
            send(self.nav[0], BM_CLICK, 0, 0);
            wake(self);
            let nested_home = restored(self);

            // The More menu sends this command. Keep the host editor parked so
            // using its existence as the return destination would fail here.
            send(self.h, WM_COMMAND, NAV_PLUGINS as usize, 0);
            wake(self);
            let direct_catalog = self.view == View::Plugins && get(self.nav[0]) == "‹ 返回搜索"
                && self.settings_panel.as_ref().is_some_and(|p| p.hwnd() == host_hwnd);
            dispatch(self, unsafe { GetFocus() }, WM_KEYDOWN, VK_ESCAPE as usize);
            let direct_home = restored(self)
                && self.settings_panel.as_ref().is_some_and(|p| p.hwnd() == host_hwnd);
            let no_execution = self.next == old_jobs && self.busy.is_none()
                && self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty);
            Self::record_smoke(format_args!(
                "plugin return routes: ready={ready} nested_catalog={nested_catalog} nested_back={nested_back} nested_home={nested_home} direct_catalog={direct_catalog} direct_home={direct_home} no_execution={no_execution}"
            ));
            Some(ready && nested_catalog && nested_back && nested_home && direct_catalog
                && direct_home && no_execution)
        })();
        self.settings_panel = None;
        self.settings_home_layout = None;
        self.result_reflow_opens = old_opens;
        self.apps = old_apps;
        self.switch(View::Home);
        set(self.search, &old_query);
        wake(self);
        send(self.search, EM_SETSEL, old_range.0 as usize, old_range.1 as isize);
        self.status(&old_status);
        verdict == Some(true)
    }

    fn exercise_pristine_plugin_reload(&mut self) -> Option<bool> {
        if !self.test || self.view != View::Home || self.settings_panel.is_some()
            || self.plugin_settings_drafts.iter().any(Option::is_some)
        {
            return None;
        }
        let root = std::env::temp_dir().join(format!("QingDock-ReopenPlugins-{}", std::process::id()));
        std::fs::create_dir(&root).ok()?;
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let revision = self.config_revision.take();
        let old_settings = self.settings.clone();
        let registry = std::mem::replace(&mut self.registry, Registry::load(&self.settings, &self.exe, &root));
        let verdict = (|| -> Option<bool> {
            let mut baseline = Settings::default();
            baseline.providers.clear();
            baseline.presets = vec![core::Preset {
                name: "原预设".into(), keyword: "reload-preset".into(),
                web_url: Some("https://example.invalid/".into()), history_id: None,
                provider: None, system_prompt: String::new(), quick_reply: false,
            }];
            baseline.shortcuts = ["原指令", "第二条指令"].into_iter().enumerate().map(|(i, name)| {
                core::Shortcut {
                    name: name.into(), keyword: format!("reload-shortcut-{i}"),
                    path: "fixture.ps1".into(), args: vec![], use_input: false, confirm: true,
                    matchers: vec![], history_id: None,
                }
            }).collect();
            let write = |app: &Self, settings: &Settings| {
                let raw = serde_json::to_string(settings).ok()?;
                std::fs::write(&app.config, &raw).ok()?;
                Some(raw)
            };
            self.config_revision = Some(ConfigRevision::File(write(self, &baseline)?));
            self.settings = baseline.clone();
            self.refresh_registry();
            let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
                hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
            });
            let back = |app: &mut Self| {
                send(app.nav[0], BM_CLICK, 0, 0);
                wake(app);
                app.view == View::Plugins && app.settings_panel.is_none()
            };
            let field = |app: &Self, area| app.settings_panel.as_ref()?.builtin_fixture_field(area).ok();

            self.open_builtin_settings_fixture(SettingsArea::Anywhere)?;
            let saw_preset = get(field(self, SettingsArea::Anywhere)?) == "原预设";
            if !back(self) { return None; }
            self.open_builtin_settings_fixture(SettingsArea::Shortcuts)?;
            let row_requested = self.settings_panel.as_ref()?.select_shortcut_history_row_fixture(1);
            wake(self);
            let read_second = row_requested && get(field(self, SettingsArea::Shortcuts)?) == "第二条指令";
            if !back(self) { return None; }
            let both_read_only = self.plugin_settings_drafts.iter()
                .all(|p| p.as_ref().is_some_and(settings_ui::Panel::pristine_when_parked));
            let mut external = baseline.clone();
            external.presets[0].name = "新预设".into();
            external.shortcuts[0].name = "磁盘指令".into();
            write(self, &external)?;

            // A rejected activation keeps the current revision and both cached pages.
            let reload_failed = self.apply_disk_reload(|_, _, _| Err("fixture".into())).is_err()
                && self.settings.presets == baseline.presets
                && self.plugin_settings_drafts.iter().all(Option::is_some);
            // Exercise the real disk read, publish, and cache retirement. Omit OS key registration.
            let reloaded = self.apply_disk_reload(|_, _, _| Ok(())).is_ok()
                && self.plugin_settings_drafts.iter().all(Option::is_none);
            self.open_builtin_settings_fixture(SettingsArea::Anywhere)?;
            let fresh_preset = get(field(self, SettingsArea::Anywhere)?) == "新预设";
            if !back(self) { return None; }
            self.open_builtin_settings_fixture(SettingsArea::Shortcuts)?;
            let edit = field(self, SettingsArea::Shortcuts)?;
            let fresh_shortcut = get(edit) == "磁盘指令";
            set(edit, "未保存的指令");
            if !back(self) { return None; }
            external.shortcuts[0].name = "磁盘更新的指令".into();
            let raw = write(self, &external)?;
            send(self.h, WM_COMMAND, NAV_RELOAD as usize, 0);
            wake(self);
            let notice = get(self.status);
            let named_blocker = notice.contains("快捷指令") && !notice.contains("AI Anywhere");
            let protected = self.ensure_config_revision().is_err()
                && self.settings.shortcuts[0].name == "磁盘指令"
                && std::fs::read_to_string(&self.config).ok()? == raw;
            self.open_builtin_settings_fixture(SettingsArea::Shortcuts)?;
            let edit_kept = get(field(self, SettingsArea::Shortcuts)?) == "未保存的指令";
            self.settings_panel.as_ref()?.cancel_builtin_fixture();
            wake(self);
            let cancel_then_reload = self.view == View::Plugins
                && self.apply_disk_reload(|_, _, _| Ok(())).is_ok()
                && self.settings.shortcuts[0].name == "磁盘更新的指令";
            Self::record_smoke(format_args!(
                "plugin config reload: saw_preset={saw_preset} read_second={read_second} both_read_only={both_read_only} reload_failed={reload_failed} reloaded={reloaded} fresh_preset={fresh_preset} fresh_shortcut={fresh_shortcut} named_blocker={named_blocker} protected={protected} edit_kept={edit_kept} cancel_then_reload={cancel_then_reload}"
            ));
            Some(saw_preset && read_second && both_read_only && reload_failed && reloaded
                && fresh_preset && fresh_shortcut && named_blocker && protected && edit_kept
                && cancel_then_reload)
        })();
        if self.builtin_settings_area().is_some() { self.return_to_plugins(false); }
        self.plugin_settings_drafts = [None, None];
        self.settings = old_settings;
        self.registry = registry;
        self.config_revision = revision;
        self.config = config;
        self.switch(View::Home);
        let _ = std::fs::remove_dir_all(root);
        verdict
    }

    fn exercise_plugin_rescan(&mut self) -> bool {
        let root = std::env::temp_dir().join(format!("QingDock-PluginRescan-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let exe = std::mem::replace(&mut self.exe, root.clone());
        let registry = std::mem::take(&mut self.registry);
        let index_gen = self.index_gen;
        let done = (|| -> Option<bool> {
            let folder = root.join("plugins/nested-fixture");
            std::fs::create_dir_all(folder.join("inner")).ok()?;
            // A real global settings read would see a different target language.
            let old_lang = self.settings.target_language.clone();
            std::fs::write(&self.config, r#"{"TargetLanguage":"fixture-only"}"#).ok()?;
            self.registry = Registry::load(&self.settings, &root.join("unused-app"), &root.join("unused-user"));
            self.rebuild();
            self.refresh_plugin_details();
            let refresh = Event::Command(SAVE, 0);
            self.event(refresh).ok()?;
            let found = self.items.iter().position(|(_, a)| matches!(a, Action::PluginIssues))?;
            let stays = matches!(self.items.get(self.selected_row() as usize),
                Some((_, Action::PluginToggle(id))) if id == plugins::ANYWHERE);
            self.select_row(found);
            self.event(Event::Command(LIST, 1)).ok()?;
            let detail = get(self.text).contains("plugins/nested-fixture")
                && get(self.text).contains("缺少 plugin.json")
                && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.buttons[0]) == 0 };
            std::fs::write(folder.join("plugin.json"), include_str!("../assets/sample/url-inspect/plugin.json")).ok()?;
            self.event(Event::Command(SAVE, 0)).ok()?;
            let repaired = self.registry.errors.is_empty()
                && self.registry.packages.iter().any(|p| p.id == "example.url-inspect" && !p.enabled)
                && !self.items.iter().any(|(_, a)| matches!(a, Action::PluginIssues));
            let row = self.items.iter().position(|(_, action)| {
                matches!(action, Action::PluginToggle(id) if id == "example.url-inspect")
            })?;
            let focus = unsafe { GetFocus() };
            self.select_row(row);
            self.event(Event::Command(LIST, 1)).ok()?;
            let text = get(self.text);
            let disabled = text.contains("已停用")
                && text.contains("主页和超级面板均不显示此插件的动作")
                && !text.contains("触发条件")
                && unsafe { GetFocus() } == focus;
            unsafe { SetFocus(self.buttons[2]); }
            let hidden = unsafe { IsWindowVisible(self.plugin_settings_button) == 0
                && IsWindowVisible(self.plugin_import_button) != 0
                && GetFocus() == self.buttons[2] };
            let tab_to_import = hidden && self.plugin_catalog_tab_fixture(false)
                && unsafe { GetFocus() == self.plugin_import_button };
            let forward_skips_hidden = tab_to_import && self.plugin_catalog_tab_fixture(false)
                && unsafe { GetFocus() == self.list };
            let reverse_skips_hidden = forward_skips_hidden && self.plugin_catalog_tab_fixture(true)
                && unsafe { GetFocus() == self.plugin_import_button };
            let hidden_skipped = reverse_skips_hidden && self.selected_row() == row as isize;
            unsafe { SetFocus(focus); }
            let isolated = self.settings.target_language == old_lang && self.index_gen == index_gen
                && !root.join("plugins-enabled.json").exists();
            Self::record_smoke(format_args!("plugin rescan: selected_kept={stays} diagnostic={detail} repaired_and_disabled={repaired} disabled_details={disabled} settings_untouched={isolated} hidden_skipped={hidden_skipped}"));
            let imported = self.exercise_plugin_import(&root)?;
            if self.plugin_import_job.is_some() { return Some(false); }
            let visibility = self.exercise_plugin_visibility(&root)?;
            Some(stays && detail && repaired && disabled && isolated && hidden_skipped && imported && visibility)
        })().unwrap_or(false);
        self.config = config;
        self.exe = exe;
        self.registry = registry;
        self.rebuild();
        self.refresh_plugin_details();
        // Never remove an owned fixture while its worker still has the paths.
        if self.plugin_import_job.is_none() {
            let _ = std::fs::remove_dir_all(root);
        }
        done
    }

    fn wait_plugin_import_done(&mut self, timeout_ms: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while self.plugin_import_job.is_some() && std::time::Instant::now() < deadline {
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            let mut pumped = false;
            while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                pumped = true;
                self.dispatch_native_message(&msg);
            }
            if self.plugin_import_job.is_some() && !pumped {
                thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        self.plugin_import_job.is_none()
    }

    fn exercise_plugin_import(&mut self, root: &Path) -> Option<bool> {
        let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let press_key = |app: &mut Self, hwnd, vk: u16| app.dispatch_native_message(&MSG {
            hwnd, message: WM_KEYDOWN, wParam: vk as usize, lParam: 1,
            ..unsafe { std::mem::zeroed() }
        });

        let button_ready = get(self.plugin_import_button) == "导入插件"
            && unsafe { IsWindowVisible(self.plugin_import_button) != 0 };
        let geometry = unsafe {
            let (mut refresh_rect, mut import_rect) = (RECT::default(), RECT::default());
            GetWindowRect(self.buttons[2], &mut refresh_rect) != 0
                && GetWindowRect(self.plugin_import_button, &mut import_rect) != 0
                && refresh_rect.right <= import_rect.left
        };

        // 1. Cancel picker via keyboard Enter: synchronous cancel, zero worker/filesystem/exec side effects.
        let before_rev = self.catalog_revision;
        let before_jobs = self.next;
        unsafe { SetFocus(self.plugin_import_button); }
        self.plugin_import_fixture = Some(None);
        press_key(self, self.plugin_import_button, VK_RETURN);
        let canceled = get(self.status).contains("已取消")
            && self.plugin_import_job.is_none()
            && self.catalog_revision == before_rev
            && self.next == before_jobs
            && unsafe { GetFocus() == self.plugin_import_button }
            && !root.join(plugin_import::STAGING_DIR_NAME).exists();

        // 2. Gated busy background import on View::Plugins: UI remains responsive, duplicate blocked,
        // concurrent rescan works, unique receipt updates list/focus cleanly with default disabled.
        let incoming = root.join("incoming");
        let valid_src = incoming.join("smoke-imported-pkg");
        std::fs::create_dir_all(valid_src.join("bin")).ok()?;
        let script = "Set-Content 'NEVER_RUN.txt' 'bad'\n";
        let manifest = r#"{
  "ApiVersion": 1,
  "Id": "example.smoke-import",
  "Name": "导入冒烟插件",
  "Version": "1.0.0",
  "Description": "Synthetic smoke package.",
  "Actions": [
    {
      "Id": "check",
      "Title": "冒烟动作",
      "Surfaces": ["Launcher", "Selection"],
      "Match": [{"Kind": "Keyword", "Value": "smokepkg", "Surfaces": ["Launcher"]}, {"Kind": "Url"}],
      "Run": {"Kind": "Process", "Path": "bin/tool.ps1"}
    }
  ]
}"#;
        std::fs::write(valid_src.join("plugin.json"), manifest).ok()?;
        std::fs::write(valid_src.join("bin/tool.ps1"), script).ok()?;

        let gate = PluginImportTestGate::new();
        self.plugin_import_test_gate = Some(Arc::clone(&gate));
        self.plugin_import_fixture = Some(Some(valid_src.clone()));
        press_key(self, self.plugin_import_button, VK_RETURN);
        let busy_started = self.plugin_import_job.is_some()
            && get(self.status) == PLUGIN_IMPORT_BUSY
            && unsafe { GetFocus() == self.plugin_import_button }
            && gate.wait_entered(2000);
        let active_id = self.plugin_import_job.as_ref().map(|j| j.id);
        // Duplicate click while worker is busy must be blocked without consuming picker fixture or spawning a second job.
        self.plugin_import_fixture = Some(Some(valid_src.clone()));
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        wake(self);
        let dup_in_flight_blocked = busy_started
            && self.plugin_import_job.as_ref().map(|j| j.id) == active_id
            && self.plugin_import_fixture.take().is_some()
            && get(self.status) == PLUGIN_IMPORT_BUSY;
        // Concurrent rescan while worker is busy must be handled immediately without losing job state.
        let rescan_during_busy = self.event(Event::Command(SAVE, 0)).is_ok()
            && get(self.status).contains("后台仍在导入插件")
            && self.plugin_import_job.as_ref().map(|j| j.id) == active_id;
        gate.release();
        let completed_on_plugins = self.wait_plugin_import_done(4000);
        let installed_dir = root.join("plugins/smoke-imported-pkg");
        let url = HostInput::text("https://example.invalid/smoke").ok()?;
        let imported_ok = completed_on_plugins
            && dup_in_flight_blocked
            && rescan_during_busy
            && get(self.status).contains("已导入插件")
            && installed_dir.join("plugin.json").is_file()
            && installed_dir.join("bin/tool.ps1").is_file()
            && !root.join(plugin_import::STAGING_DIR_NAME).exists()
            && !root.join("plugins-enabled.json").exists()
            && !installed_dir.join("NEVER_RUN.txt").exists()
            && !valid_src.join("NEVER_RUN.txt").exists()
            && self.next == before_jobs
            && unsafe { GetFocus() == self.plugin_import_button }
            && self.registry.packages.iter().any(|p| p.id == "example.smoke-import" && !p.enabled)
            && matches!(self.items.get(self.selected_row() as usize),
                Some((_, Action::PluginToggle(id))) if id == "example.smoke-import")
            && self.registry.query_input(Surface::Launcher, &url, false)
                .iter().all(|h| h.plugin != "example.smoke-import")
            && self.registry.query_pick(&url, &[])
                .iter().all(|h| h.plugin != "example.smoke-import");

        // Stale/duplicate receipt with the already-consumed job ID must be ignored.
        let status_before_dup = get(self.status);
        let rev_before_dup = self.catalog_revision;
        if let Some(old_id) = active_id {
            self.bridge.send(Worker::PluginImportDone {
                id: old_id,
                result: Err("stale duplicate receipt must be ignored".into()),
                import_us: 0,
            });
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                self.dispatch_native_message(&msg);
            }
        }
        let unique_receipt = get(self.status) == status_before_dup
            && self.catalog_revision == rev_before_dup;

        // 3. Duplicate folder (BM_CLICK -> background worker) rejected without overwriting existing files.
        std::fs::write(installed_dir.join("sentinel.txt"), "keep-me").ok()?;
        self.plugin_import_fixture = Some(Some(valid_src.clone()));
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        wake(self);
        let dup_folder_blocked = self.wait_plugin_import_done(4000)
            && get(self.status).contains("同名")
            && std::fs::read_to_string(installed_dir.join("sentinel.txt")).ok().as_deref() == Some("keep-me");

        // 4. Duplicate plugin ID in a different folder rejected without creating target dir.
        let dup_id_src = incoming.join("smoke-imported-pkg-copy");
        std::fs::create_dir_all(dup_id_src.join("bin")).ok()?;
        std::fs::write(dup_id_src.join("plugin.json"), manifest).ok()?;
        std::fs::write(dup_id_src.join("bin/tool.ps1"), "ok").ok()?;
        self.plugin_import_fixture = Some(Some(dup_id_src));
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        wake(self);
        let dup_id_blocked = self.wait_plugin_import_done(4000)
            && get(self.status).contains("相同插件 ID")
            && !root.join("plugins/smoke-imported-pkg-copy").exists();

        // 5. Missing plugin.json and archive path fail cleanly without leaving staging.
        let empty_src = incoming.join("no-manifest-dir");
        std::fs::create_dir_all(&empty_src).ok()?;
        self.plugin_import_fixture = Some(Some(empty_src.clone()));
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        wake(self);
        let missing_manifest_blocked = self.wait_plugin_import_done(4000)
            && get(self.status).contains("plugin.json")
            && !root.join("plugins/no-manifest-dir").exists();

        let archive_src = incoming.join("not-supported.zip");
        std::fs::write(&archive_src, b"PK\x03\x04").ok()?;
        self.plugin_import_fixture = Some(Some(archive_src));
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        wake(self);
        let archive_blocked = self.wait_plugin_import_done(4000)
            && get(self.status).contains("压缩包")
            && !root.join(plugin_import::STAGING_DIR_NAME).exists();

        // 6. Gated busy worker while user toggles another plugin and leaves View::Plugins via Esc -> Home:
        // must not hijack view, steal focus, overwrite Home status, or lose concurrent toggle;
        // re-entering View::Plugins displays the final result (both success and failure).
        // Save Settings-origin return state from `exercise_plugin_management` and enter via the real
        // direct-from-Home `NAV_PLUGINS` route so `Esc` targets `View::Home` rather than `View::Settings`.
        let saved_return_to_settings = self.plugins_return_to_settings;
        let saved_home_layout = self.settings_home_layout.take();
        let saved_search = get(self.search);
        let saved_launcher_draft = self.launcher_draft.take();
        self.switch(View::Home);
        set(self.search, "");
        wake(self);
        self.status("");
        send(self.h, WM_COMMAND, NAV_PLUGINS as usize, 0);
        wake(self);
        let away_entered_direct = self.view == View::Plugins && get(self.nav[0]) == "‹ 返回搜索";

        let away_src = incoming.join("smoke-away-pkg");
        std::fs::create_dir_all(away_src.join("bin")).ok()?;
        let away_manifest = manifest.replace("example.smoke-import", "example.smoke-away");
        std::fs::write(away_src.join("plugin.json"), &away_manifest).ok()?;
        std::fs::write(away_src.join("bin/tool.ps1"), script).ok()?;
        let gate_away = PluginImportTestGate::new();
        self.plugin_import_test_gate = Some(Arc::clone(&gate_away));
        self.plugin_import_fixture = Some(Some(away_src.clone()));
        unsafe { SetFocus(self.plugin_import_button); }
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        wake(self);
        let away_started = self.plugin_import_job.is_some() && gate_away.wait_entered(2000);
        // Concurrent atomic toggle of another plugin while import worker is in flight.
        let toggle_during_busy = away_started && self.toggle_plugin(plugins::SHORTCUTS).is_ok();
        // Press Esc on the actual focused control while worker is busy to leave View::Plugins to View::Home.
        let esc_target = unsafe { GetFocus() };
        press_key(self, esc_target, VK_ESCAPE);
        let esc_home = self.view == View::Home;
        let esc_focus = unsafe { GetFocus() == self.search };
        // Flush EN_CHANGE query rebuild before setting the Home status sentinel.
        set(self.search, "away-keep");
        wake(self);
        let query_ready = get(self.search) == "away-keep";
        self.status("主页保持状态");
        gate_away.release();
        let away_done = self.wait_plugin_import_done(4000);
        let still_home = self.view == View::Home;
        let focus_kept = unsafe { GetFocus() == self.search };
        let query_kept = get(self.search) == "away-keep";
        let status_kept = get(self.status) == "主页保持状态";
        let pending_set = self.plugin_import_pending.is_some();
        let not_in_launcher = self.registry.query_input(Surface::Launcher, &url, false)
            .iter().all(|h| h.plugin != "example.smoke-away");
        let not_in_panel = self.registry.query_pick(&url, &[])
            .iter().all(|h| h.plugin != "example.smoke-away");
        set(self.search, "");
        wake(self);
        self.status("");
        send(self.h, WM_COMMAND, NAV_PLUGINS as usize, 0);
        wake(self);
        let reentered = self.view == View::Plugins;
        let pending_cleared = self.plugin_import_pending.is_none();
        let status_final = get(self.status).contains("已导入插件")
            && get(self.status).contains("默认已停用");
        let pkg_disabled = self.registry.packages.iter()
            .any(|p| p.id == "example.smoke-away" && !p.enabled);
        let toggle_kept = self.registry.packages.iter()
            .any(|p| p.id == plugins::SHORTCUTS && !p.enabled);
        let selected = matches!(self.items.get(self.selected_row() as usize),
            Some((_, Action::PluginToggle(id))) if id == "example.smoke-away");
        let clean = !root.join(plugin_import::STAGING_DIR_NAME).exists()
            && !root.join("plugins/smoke-away-pkg/NEVER_RUN.txt").exists();
        Self::record_smoke(format_args!(
            "plugin import away ok: direct={away_entered_direct} started={away_started} toggled={toggle_during_busy} esc_home={esc_home} esc_focus={esc_focus} query_ready={query_ready} done={away_done} still_home={still_home} focus_kept={focus_kept} query_kept={query_kept} status_kept={status_kept} pending_set={pending_set} not_in_launcher={not_in_launcher} not_in_panel={not_in_panel} reentered={reentered} pending_cleared={pending_cleared} status_final={status_final} pkg_disabled={pkg_disabled} toggle_kept={toggle_kept} selected={selected} clean={clean}"
        ));
        let away_reenter_ok = away_entered_direct && away_started && toggle_during_busy
            && esc_home && esc_focus && query_ready && away_done && still_home && focus_kept
            && query_kept && status_kept && pending_set && not_in_launcher && not_in_panel
            && reentered && pending_cleared && status_final && pkg_disabled && toggle_kept
            && selected && clean;
        let _ = std::fs::remove_dir_all(root.join("plugins/smoke-away-pkg"));
        let _ = std::fs::remove_file(root.join("plugins-enabled.json"));
        self.rescan_plugins();

        // 6b. Failure while user left View::Plugins: Home stays untouched, error shown on re-enter.
        let fail_entered_direct = self.view == View::Plugins && get(self.nav[0]) == "‹ 返回搜索";
        let gate_fail = PluginImportTestGate::new();
        self.plugin_import_test_gate = Some(Arc::clone(&gate_fail));
        self.plugin_import_fixture = Some(Some(empty_src));
        unsafe { SetFocus(self.plugin_import_button); }
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        wake(self);
        let fail_away_started = self.plugin_import_job.is_some() && gate_fail.wait_entered(2000);
        let fail_esc_target = unsafe { GetFocus() };
        press_key(self, fail_esc_target, VK_ESCAPE);
        let fail_esc_home = self.view == View::Home;
        let fail_esc_focus = unsafe { GetFocus() == self.search };
        wake(self);
        self.status("主页错误隔离");
        gate_fail.release();
        let fail_away_done = self.wait_plugin_import_done(4000);
        let fail_still_home = self.view == View::Home;
        let fail_focus_kept = unsafe { GetFocus() == self.search };
        let fail_status_kept = get(self.status) == "主页错误隔离";
        let fail_pending_set = self.plugin_import_pending.is_some();
        self.status("");
        send(self.h, WM_COMMAND, NAV_PLUGINS as usize, 0);
        wake(self);
        let fail_reentered = self.view == View::Plugins;
        let fail_pending_cleared = self.plugin_import_pending.is_none();
        let fail_err_shown = get(self.status).contains("plugin.json");
        Self::record_smoke(format_args!(
            "plugin import away fail: direct={fail_entered_direct} started={fail_away_started} esc_home={fail_esc_home} esc_focus={fail_esc_focus} done={fail_away_done} still_home={fail_still_home} focus_kept={fail_focus_kept} status_kept={fail_status_kept} pending_set={fail_pending_set} reentered={fail_reentered} pending_cleared={fail_pending_cleared} err_shown={fail_err_shown}"
        ));
        let away_fail_ok = fail_entered_direct && fail_away_started && fail_esc_home
            && fail_esc_focus && fail_away_done && fail_still_home && fail_focus_kept
            && fail_status_kept && fail_pending_set && fail_reentered && fail_pending_cleared
            && fail_err_shown;

        // Restore Settings-origin return context for trailing `exercise_plugin_management` checks.
        self.plugins_return_to_settings = saved_return_to_settings;
        self.settings_home_layout = saved_home_layout;
        self.launcher_draft = saved_launcher_draft;
        set(self.search, &saved_search);
        wake(self);
        self.render();

        // Clean up step 2 install while keeping `incoming` so the comparable timing check reuses `valid_src` and `manifest`.
        let _ = std::fs::remove_dir_all(&installed_dir);
        self.rescan_plugins();

        // 7. Comparable non-gating timing measurement: small (2 files) vs near-limit (256 files, ~32 MiB).
        // Separates synchronous UI thread blocking (`ui_kick_ms` + `ui_finish_ms`) from background worker work (`bg_import_ms`).
        const BENCH_SAMPLES: usize = 3;
        const BENCH_LARGE_FILES: usize = 256;
        const BENCH_LARGE_BYTES: u64 = 32 * 1024 * 1024 - 1024;
        let small_bytes = manifest.len() as u64 + script.len() as u64;
        let large_src = incoming.join("smoke-large-pkg");
        std::fs::create_dir_all(large_src.join("bin")).ok()?;
        std::fs::create_dir_all(large_src.join("assets")).ok()?;
        std::fs::write(large_src.join("plugin.json"), manifest).ok()?;
        std::fs::write(large_src.join("bin/tool.ps1"), script).ok()?;
        let payload_files = BENCH_LARGE_FILES - 2;
        let payload_budget = BENCH_LARGE_BYTES.saturating_sub(small_bytes);
        let per_file = payload_budget / payload_files as u64;
        let extra = payload_budget % payload_files as u64;
        let zeros = [0u8; 64 * 1024];
        for idx in 0..payload_files {
            use std::io::Write;
            let mut rem = per_file + u64::from((idx as u64) < extra);
            let mut file = std::fs::File::create(large_src.join(format!("assets/p{idx:03}.bin"))).ok()?;
            while rem > 0 {
                let n = rem.min(zeros.len() as u64) as usize;
                file.write_all(&zeros[..n]).ok()?;
                rem -= n as u64;
            }
        }
        let fmt_ms = |vals: &[u64]| -> String {
            let parts: Vec<String> = vals.iter().map(|&us| format!("{:.1}", us as f64 / 1000.0)).collect();
            format!("[{}]", parts.join(","))
        };
        let (mut s_kick, mut s_bg, mut s_fin) = (Vec::with_capacity(BENCH_SAMPLES), Vec::with_capacity(BENCH_SAMPLES), Vec::with_capacity(BENCH_SAMPLES));
        let (mut l_kick, mut l_bg, mut l_fin) = (Vec::with_capacity(BENCH_SAMPLES), Vec::with_capacity(BENCH_SAMPLES), Vec::with_capacity(BENCH_SAMPLES));
        let mut bench_ok = true;
        for (kind, folder, src, files, bytes, is_large) in [
            ("small", "smoke-imported-pkg", &valid_src, 2usize, small_bytes, false),
            ("near_limit", "smoke-large-pkg", &large_src, BENCH_LARGE_FILES, BENCH_LARGE_BYTES, true),
        ] {
            let target_dir = root.join("plugins").join(folder);
            for sample in 1..=BENCH_SAMPLES {
                let _ = std::fs::remove_dir_all(&target_dir);
                unsafe { SetFocus(self.plugin_import_button); }
                self.plugin_import_fixture = Some(Some(src.clone()));
                let started = std::time::Instant::now();
                send(self.plugin_import_button, BM_CLICK, 0, 0);
                wake(self);
                let kick_us = started.elapsed().as_micros() as u64;
                let done = self.wait_plugin_import_done(10_000);
                let wall_us = started.elapsed().as_micros() as u64;
                let timings = self.plugin_import_last_bench.take();
                let (bg_us, fin_us) = timings.unwrap_or((0, 0));
                let sample_ok = done
                    && timings.is_some()
                    && target_dir.join("plugin.json").is_file()
                    && target_dir.join("bin/tool.ps1").is_file()
                    && (!is_large || (target_dir.join("assets/p000.bin").is_file() && target_dir.join("assets/p253.bin").is_file()))
                    && !root.join(plugin_import::STAGING_DIR_NAME).exists()
                    && !root.join("plugins-enabled.json").exists()
                    && !target_dir.join("NEVER_RUN.txt").exists()
                    && !src.join("NEVER_RUN.txt").exists()
                    && self.next == before_jobs
                    && self.busy.is_none()
                    && self.registry.packages.iter().any(|p| p.id == "example.smoke-import" && !p.enabled)
                    && unsafe { GetFocus() == self.plugin_import_button }
                    && !self.plugin_import_open;
                bench_ok &= sample_ok;
                if is_large {
                    l_kick.push(kick_us); l_bg.push(bg_us); l_fin.push(fin_us);
                } else {
                    s_kick.push(kick_us); s_bg.push(bg_us); s_fin.push(fin_us);
                }
                Self::record_smoke(format_args!(
                    "plugin import async bench: kind={kind} sample={sample}/{BENCH_SAMPLES} files={files} bytes={bytes} picker_mode=fixture ui_kick_ms={:.1} bg_import_ms={:.1} ui_finish_ms={:.1} total_wall_ms={:.1} ok={sample_ok}",
                    kick_us as f64 / 1000.0, bg_us as f64 / 1000.0, fin_us as f64 / 1000.0, wall_us as f64 / 1000.0
                ));
                let _ = std::fs::remove_dir_all(&target_dir);
                self.rescan_plugins();
            }
        }
        Self::record_smoke(format_args!(
            "plugin import async bench summary: samples={BENCH_SAMPLES} small_ui_kick_ms={} small_bg_import_ms={} small_ui_finish_ms={} near_limit_ui_kick_ms={} near_limit_bg_import_ms={} near_limit_ui_finish_ms={} ok={bench_ok}",
            fmt_ms(&s_kick), fmt_ms(&s_bg), fmt_ms(&s_fin), fmt_ms(&l_kick), fmt_ms(&l_bg), fmt_ms(&l_fin)
        ));

        let normal_external_base = self
            .registry
            .packages
            .iter()
            .filter(|p| p.root.is_some())
            .count();

        // 8. Loaded-registry comparison: 64 pre-installed disabled synthetic v1 packages vs normal load
        // for the same near-limit import, observing `ui_finish_ms` and scanned package count without timing gates.
        const LOAD_INSTALLED: usize = 64;
        const LOAD_SAMPLES: usize = 2;
        let load_script = "Set-Content 'NEVER_RUN_LOAD.txt' 'bad'\n";
        let mut load_dirs = Vec::with_capacity(LOAD_INSTALLED);
        for idx in 0..LOAD_INSTALLED {
            let folder = format!("smoke-load-{idx:02}");
            let dir = root.join("plugins").join(&folder);
            std::fs::create_dir_all(&dir).ok()?;
            let load_manifest = format!(
                r#"{{
  "ApiVersion": 1,
  "Id": "example.smoke-load-{idx:02}",
  "Name": "负载测试包 {idx:02}",
  "Version": "1.0.0",
  "Description": "Synthetic disabled load package.",
  "Actions": [
    {{
      "Id": "noop",
      "Title": "负载动作 {idx:02}",
      "Surfaces": ["Launcher"],
      "Match": [{{"Kind": "Keyword", "Value": "loadpkg{idx:02}"}}],
      "Run": {{"Kind": "Process", "Path": "tool.ps1"}}
    }}
  ]
}}"#
            );
            std::fs::write(dir.join("plugin.json"), load_manifest).ok()?;
            std::fs::write(dir.join("tool.ps1"), load_script).ok()?;
            load_dirs.push(dir);
        }
        self.rescan_plugins();
        let pre_load_external = self
            .registry
            .packages
            .iter()
            .filter(|p| p.root.is_some())
            .count();
        let pre_load_ok = self.registry.errors.is_empty()
            && pre_load_external == normal_external_base + LOAD_INSTALLED
            && self
                .registry
                .packages
                .iter()
                .filter(|p| p.id.starts_with("example.smoke-load-") && !p.enabled)
                .count()
                == LOAD_INSTALLED
            && !root.join("plugins-enabled.json").exists();

        let (mut load_kick, mut load_bg, mut load_fin) = (
            Vec::with_capacity(LOAD_SAMPLES),
            Vec::with_capacity(LOAD_SAMPLES),
            Vec::with_capacity(LOAD_SAMPLES),
        );
        let mut load_samples_ok = pre_load_ok;
        let load_target_dir = root.join("plugins/smoke-large-pkg");
        for sample in 1..=LOAD_SAMPLES {
            let _ = std::fs::remove_dir_all(&load_target_dir);
            unsafe { SetFocus(self.plugin_import_button); }
            self.plugin_import_fixture = Some(Some(large_src.clone()));
            let started = std::time::Instant::now();
            send(self.plugin_import_button, BM_CLICK, 0, 0);
            wake(self);
            let kick_us = started.elapsed().as_micros() as u64;
            let done = self.wait_plugin_import_done(10_000);
            let wall_us = started.elapsed().as_micros() as u64;
            let timings = self.plugin_import_last_bench.take();
            let (bg_us, fin_us) = timings.unwrap_or((0, 0));
            let scanned_total = self.registry.packages.len();
            let scanned_external = self
                .registry
                .packages
                .iter()
                .filter(|p| p.root.is_some())
                .count();
            let all_disabled = self
                .registry
                .packages
                .iter()
                .filter(|p| p.id.starts_with("example.smoke-load-") && !p.enabled)
                .count()
                == LOAD_INSTALLED
                && self
                    .registry
                    .packages
                    .iter()
                    .any(|p| p.id == "example.smoke-import" && !p.enabled)
                && self
                    .registry
                    .query_input(Surface::Launcher, &url, false)
                    .iter()
                    .all(|h| h.plugin != "example.smoke-import" && !h.plugin.starts_with("example.smoke-load-"))
                && self
                    .registry
                    .query_pick(&url, &[])
                    .iter()
                    .all(|h| h.plugin != "example.smoke-import" && !h.plugin.starts_with("example.smoke-load-"));
            let no_load_exec = self.next == before_jobs
                && self.busy.is_none()
                && !load_target_dir.join("NEVER_RUN.txt").exists()
                && !large_src.join("NEVER_RUN.txt").exists()
                && load_dirs.iter().all(|dir| !dir.join("NEVER_RUN_LOAD.txt").exists());
            let sample_ok = done
                && timings.is_some()
                && self.registry.errors.is_empty()
                && scanned_external == pre_load_external + 1
                && load_target_dir.join("plugin.json").is_file()
                && load_target_dir.join("bin/tool.ps1").is_file()
                && load_target_dir.join("assets/p000.bin").is_file()
                && load_target_dir.join("assets/p253.bin").is_file()
                && !root.join(plugin_import::STAGING_DIR_NAME).exists()
                && !root.join("plugins-enabled.json").exists()
                && all_disabled
                && no_load_exec
                && matches!(
                    self.items.get(self.selected_row() as usize),
                    Some((_, Action::PluginToggle(id))) if id == "example.smoke-import"
                )
                && self.view == View::Plugins
                && (!saved_return_to_settings || get(self.nav[0]) == "‹ 返回设置")
                && unsafe { GetFocus() == self.plugin_import_button }
                && !self.plugin_import_open;
            load_samples_ok &= sample_ok;
            load_kick.push(kick_us);
            load_bg.push(bg_us);
            load_fin.push(fin_us);
            Self::record_smoke(format_args!(
                "plugin import load bench: load=64_pkgs sample={sample}/{LOAD_SAMPLES} scanned_total={scanned_total} scanned_external={scanned_external} files={BENCH_LARGE_FILES} bytes={BENCH_LARGE_BYTES} picker_mode=fixture ui_kick_ms={:.1} bg_import_ms={:.1} ui_finish_ms={:.1} total_wall_ms={:.1} ok={sample_ok}",
                kick_us as f64 / 1000.0,
                bg_us as f64 / 1000.0,
                fin_us as f64 / 1000.0,
                wall_us as f64 / 1000.0
            ));
            let _ = std::fs::remove_dir_all(&load_target_dir);
            self.rescan_plugins();
        }
        for dir in &load_dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.plugin_import_pending = None;
        self.rescan_plugins();
        let load_cleanup_ok = self.registry.errors.is_empty()
            && self
                .registry
                .packages
                .iter()
                .filter(|p| p.root.is_some())
                .count()
                == normal_external_base
            && self
                .registry
                .packages
                .iter()
                .all(|p| !p.id.starts_with("example.smoke-load-") && p.id != "example.smoke-import")
            && !root.join(plugin_import::STAGING_DIR_NAME).exists()
            && !root.join("plugins-enabled.json").exists();
        let load_bench_ok = load_samples_ok && load_cleanup_ok;
        Self::record_smoke(format_args!(
            "plugin import load bench summary: normal_ext={} normal_near_limit_ui_finish_ms={} loaded_ext={} loaded_ui_kick_ms={} loaded_bg_import_ms={} loaded_ui_finish_ms={} pre_load={pre_load_ok} cleanup={load_cleanup_ok} ok={load_bench_ok}",
            normal_external_base + 1,
            fmt_ms(&l_fin),
            pre_load_external + 1,
            fmt_ms(&load_kick),
            fmt_ms(&load_bg),
            fmt_ms(&load_fin),
        ));

        let shutdown = self.exercise_plugin_import_shutdown(root, &valid_src, &installed_dir);
        if self.plugin_import_job.is_none() {
            let _ = std::fs::remove_dir_all(&incoming);
        }
        let no_exec = self.next == before_jobs && self.busy.is_none();
        Self::record_smoke(format_args!(
            "plugin import: button={button_ready} geometry={geometry} canceled={canceled} imported_disabled={imported_ok} unique_receipt={unique_receipt} dup_folder={dup_folder_blocked} dup_id={dup_id_blocked} missing_manifest={missing_manifest_blocked} archive={archive_blocked} away_ok={away_reenter_ok} away_fail={away_fail_ok} bench={bench_ok} load_bench={load_bench_ok} shutdown={shutdown} no_exec={no_exec}"
        ));
        Some(button_ready && geometry && canceled && imported_ok && unique_receipt && dup_folder_blocked
            && dup_id_blocked && missing_manifest_blocked && archive_blocked && away_reenter_ok
            && away_fail_ok && bench_ok && load_bench_ok && shutdown && no_exec)
    }

    // This sends the real end-session message only to the isolated smoke
    // window. Escape is a navigation action and is tested independently.
    fn exercise_plugin_import_shutdown(&mut self, root: &Path, source: &Path, target: &Path) -> bool {
        let staging = root.join(plugin_import::STAGING_DIR_NAME);
        let enabled = root.join("plugins-enabled.json");
        if !self.test || self.quit || self.view != View::Plugins || self.plugin_import_job.is_some()
            || self.plugin_import_pending.is_some() || target.exists() || staging.exists() || enabled.exists()
        {
            Self::record_smoke(format_args!("plugin import shutdown: bad_fixture_state"));
            return false;
        }

        let gate = PluginImportTestGate::new();
        self.plugin_import_test_gate = Some(Arc::clone(&gate));
        self.plugin_import_fixture = Some(Some(source.to_path_buf()));
        unsafe { SetFocus(self.plugin_import_button); }
        send(self.plugin_import_button, BM_CLICK, 0, 0);
        let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        wake(self);
        let Some((id, cancel)) = self.plugin_import_job.as_ref()
            .map(|job| (job.id, Arc::clone(&job.cancel))) else
        {
            gate.release();
            self.plugin_import_test_gate = None;
            self.plugin_import_fixture = None;
            Self::record_smoke(format_args!("plugin import shutdown: worker_not_started"));
            return false;
        };
        let entered = gate.wait_entered(2000) && !cancel.load(Ordering::Relaxed);
        let status = get(self.status);
        let revision = self.catalog_revision;
        let next = self.next;
        let focus = unsafe { GetFocus() };
        send(self.h, WM_ENDSESSION, 1, 0);
        wake(self);
        let shutdown = self.quit;
        let signaled = cancel.load(Ordering::Relaxed);
        gate.release();

        // A real shutdown stops the UI pump. Observe the worker's actual
        // receipt without clearing quit or substituting a fabricated result.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        let mut deferred = Vec::new();
        let mut receipt = false;
        let mut canceled = false;
        while deferred.len() < 64 {
            let Some(remaining) = until.checked_duration_since(std::time::Instant::now()) else { break; };
            match self.rx.recv_timeout(remaining) {
                Ok(Worker::PluginImportDone { id: received, result, import_us }) if received == id => {
                    receipt = true;
                    canceled = result.as_ref().err().is_some_and(|reason| reason == "导入已取消。");
                    self.finish_plugin_import(received, result, import_us);
                    break;
                }
                Ok(other) => deferred.push(other),
                Err(_) => break,
            }
        }
        let no_ui = self.quit && self.view == View::Plugins && self.plugin_import_job.is_none()
            && self.plugin_import_pending.is_none() && self.plugin_import_last_bench.is_none()
            && self.catalog_revision == revision && get(self.status) == status
            && focus == self.plugin_import_button && unsafe { GetFocus() } == focus;
        let no_install = !target.exists() && !staging.exists() && !enabled.exists()
            && self.registry.packages.iter().all(|p| p.id != "example.smoke-import");
        let no_exec = self.busy.is_none() && self.next == next && !source.join("NEVER_RUN.txt").exists();
        if receipt { self.quit = false; }
        for event in deferred { self.bridge.send(event); }
        Self::record_smoke(format_args!(
            "plugin import shutdown: entered={entered} quit={shutdown} signaled={signaled} receipt={receipt} canceled={canceled} no_ui={no_ui} no_install={no_install} no_exec={no_exec}"
        ));
        entered && shutdown && signaled && receipt && canceled && no_ui && no_install && no_exec
    }

    fn exercise_plugin_visibility(&mut self, root: &Path) -> Option<bool> {
        const SAMPLE: &str = "example.url-inspect";
        const ENABLED: &str = r#"{"example.url-inspect":true}"#;
        let state = root.join("plugins-enabled.json");
        let visibility = root.join(plugins::VISIBILITY_FILE);
        let url = HostInput::text("https://example.invalid/a").ok()?;
        let find = |app: &Self, plugin: &str| {
            let home = app.registry.query_input(Surface::Launcher, &url, false)
                .iter().any(|hit| hit.plugin == plugin);
            let panel = app.registry.query_pick(&url, &[])
                .iter().any(|hit| hit.plugin == plugin);
            (home, panel)
        };
        let choose = |app: &Self, plugin: &str| {
            let row = app.items.iter().position(|(_, action)| {
                matches!(action, Action::PluginToggle(id) if id == plugin)
            })?;
            app.select_row(row);
            app.refresh_plugin_details();
            Some(row)
        };
        let wake = |app: &mut Self| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let click = |app: &mut Self, button| {
            send(button, BM_CLICK, 0, 0);
            wake(app);
        };
        let [home, panel] = self.plugin_visibility_buttons;
        let history = self.app_history.json().ok()?;
        let next = self.next;
        std::fs::write(&state, ENABLED).ok()?;
        self.rescan_plugins();
        let row = choose(self, SAMPLE)?;
        let geometry = unsafe {
            let (mut first, mut second, mut details) = (RECT::default(), RECT::default(), RECT::default());
            GetWindowRect(home, &mut first) != 0 && GetWindowRect(panel, &mut second) != 0
                && GetWindowRect(self.text, &mut details) != 0
                && details.left <= first.left && first.right <= second.left
                && second.right <= details.right && second.bottom <= details.top
        };
        let default = find(self, SAMPLE) == (true, true)
            && unsafe { IsWindowVisible(home) != 0 && IsWindowVisible(panel) != 0 };
        unsafe { SetFocus(home); }
        if unsafe { GetFocus() } != home || !default || !geometry {
            Self::record_smoke(format_args!("plugin visibility: default={default} geometry={geometry} focus={}",
                unsafe { GetFocus() } == home));
            return Some(false);
        }
        self.dispatch_native_message(&MSG { hwnd: home, message: WM_KEYDOWN,
            wParam: VK_RETURN as usize, lParam: 1, ..unsafe { std::mem::zeroed() } });
        let home_hidden = find(self, SAMPLE) == (false, true)
            && get(home) == "允许在主页显示" && unsafe { GetFocus() } == home
            && self.selected_row() == row as isize;
        let panel_tab = self.plugin_catalog_tab_fixture(false) && unsafe { GetFocus() } == panel;
        click(self, panel);
        let both_hidden = panel_tab && find(self, SAMPLE) == (false, false);
        let saved = std::fs::read_to_string(&visibility).ok()?;

        let external = format!(" {saved}");
        std::fs::write(&visibility, &external).ok()?;
        click(self, home);
        let conflict = find(self, SAMPLE) == (false, false)
            && get(home) == "允许在主页显示" && get(self.status).contains("外部修改")
            && std::fs::read_to_string(&visibility).ok()? == external;
        std::fs::write(&visibility, &saved).ok()?;

        std::fs::write(&state, "{}").ok()?;
        self.rescan_plugins();
        choose(self, SAMPLE)?;
        let disabled = !self.registry.enabled(SAMPLE)
            && find(self, SAMPLE) == (false, false)
            && unsafe { IsWindowVisible(home) == 0 && IsWindowVisible(panel) == 0 }
            && std::fs::read_to_string(&visibility).ok()? == saved;
        std::fs::write(&state, ENABLED).ok()?;
        self.rescan_plugins();
        choose(self, SAMPLE)?;
        let retained = find(self, SAMPLE) == (false, false)
            && get(home) == "允许在主页显示" && get(panel) == "允许在超级面板显示";
        click(self, home);
        click(self, panel);
        let restored = find(self, SAMPLE) == (true, true)
            && std::fs::read_to_string(&state).ok()? == ENABLED;

        choose(self, plugins::ANYWHERE)?;
        let before = find(self, plugins::ANYWHERE);
        click(self, panel);
        let builtin = before == (true, true) && find(self, plugins::ANYWHERE) == (true, false);
        click(self, panel);
        let isolated = find(self, plugins::ANYWHERE) == before
            && self.next == next && self.app_history.json().ok()? == history;
        Self::record_smoke(format_args!(
            "plugin visibility: default={default} geometry={geometry} home_hidden={home_hidden} both_hidden={both_hidden} conflict={conflict} disabled={disabled} retained={retained} restored={restored} builtin={builtin} isolated={isolated}"
        ));
        Some(default && home_hidden && both_hidden && conflict && disabled && retained
            && restored && builtin && isolated)
    }

    fn exercise_selection_translation(&mut self) -> bool {
        fn click(app: &mut App, button: HWND) {
            send(button, BM_CLICK, 0, 0);
            let wake = MSG { hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
            app.dispatch_native_message(&wake);
        }

        fn copies_reply(app: &mut App, expected: &str) -> bool {
            if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
                || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
                || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
            {
                return app.export_text() == Some(expected);
            }
            let old = host_clipboard::launcher_clipboard_sequence();
            click(app, app.buttons[1]);
            let current = host_clipboard::launcher_clipboard_sequence();
            current != old && matches!(
                host_clipboard::read_launcher_clipboard(current, true),
                Some(LauncherClipboard::Text(units)) if units == lines(expected).encode_utf16().collect::<Vec<_>>()
            )
        }

        const SCRIPT: &str = "先前的合成脚本输出";
        const PARTIAL: &str = "已收到的片段";
        let saved_settings = self.settings.clone();
        let saved_registry = std::mem::take(&mut self.registry);
        let (provider, worker) = match smoke::translation_loopback() {
            Ok(fixture) => fixture,
            Err(_) => { self.registry = saved_registry; return false; }
        };
        let saved_process = self.process_output.replace(ProcessOutput { id: 0, text: SCRIPT.into(), status: String::new() });
        let saved_output = std::mem::take(&mut self.translation_output);
        self.settings.translation_provider = provider.id.clone();
        self.settings.providers.push(provider);
        self.settings.auto_translate = true;
        let root = std::env::temp_dir().join("QingDock-CI-Empty");
        self.registry = Registry::load(&self.settings, &root, &root);
        self.capture_done(Ok(smoke::QUESTION.into()));
        let dormant = self.busy.is_none() && worker.awaiting_first_request()
            && unsafe { IsWindowVisible(self.text) == 0 };
        let row = self.items.iter().position(|(_, action)|
            matches!(action, Action::Registered(hit) if matches!(hit.run, Run::Translation)));
        let opened = row.is_some_and(|row| {
            self.select_row(row);
            self.exercise_key(VK_RETURN, self.list, false) && self.view == View::Translation
        });
        let completed = opened && self.pump_test_reply();
        let served = worker.finish(completed).state == "served";
        let script_preserved = completed && self.event(Event::Command(NAV_LOG, 0)).is_ok()
            && get(self.title) == "快捷指令输出" && get(self.text) == SCRIPT;
        let completed_reopened = self.event(Event::Command(NAV_TRANSLATION, 0)).is_ok()
            && self.view == View::Translation && get(self.title) == "翻译结果"
            && get(self.text) == lines(smoke::FIRST) && !self.can_cancel_in_view();
        let completed_copy = completed_reopened && copies_reply(self, smoke::FIRST);

        // Use actual button dispatch for cancellation and a synthetic worker
        // receipt, so timing never determines how much of the answer arrived.
        let mut old_translation = None;
        let cancelled = self.begin(Job::Translation, String::new(), None).ok().is_some_and(|(id, stop)| {
            old_translation = Some(id);
            self.translation_output = TranslationOutput { text: String::new(), status: "处理中".into() };
            self.switch(View::Translation);
            self.bridge.send(Worker::Chunk(id, PARTIAL.into()));
            self.workers();
            click(self, self.buttons[3]);
            self.bridge.send(Worker::Done(id, Err("已取消".into()), false));
            self.workers();
            stop.load(Ordering::Relaxed) && self.busy.is_none()
                && self.event(Event::Command(NAV_LOG, 0)).is_ok()
                && get(self.text) == SCRIPT
                && self.event(Event::Command(NAV_TRANSLATION, 0)).is_ok()
                && get(self.title) == "翻译结果" && get(self.status).contains("已取消")
                && get(self.text) == PARTIAL
        });
        let cancelled_copy = cancelled && copies_reply(self, PARTIAL);

        // Deliver an old translation's late messages while a new script runs.
        // Also complete that script while the retained translation is visible.
        let isolated = old_translation.is_some_and(|old| {
            if self.begin(Job::Script, String::new(), None).ok().is_none() { return false; }
            let script_id = self.next;
            self.bridge.send(Worker::Chunk(old, "过时译文".into()));
            self.bridge.send(Worker::Done(old, Ok("过时译文".into()), false));
            self.bridge.send(Worker::Done(script_id, Ok("新脚本输出".into()), false));
            self.workers();
            let remained = self.view == View::Translation && get(self.title) == "翻译结果"
                && get(self.text) == PARTIAL && self.translation_output.status.contains("已取消");
            remained && self.event(Event::Command(NAV_LOG, 0)).is_ok()
                && get(self.title) == "快捷指令输出" && get(self.text) == "新脚本输出"
        });
        self.switch(View::Home);
        self.process_output = saved_process;
        self.translation_output = saved_output;
        self.settings = saved_settings;
        self.registry = saved_registry;
        Self::record_smoke(format_args!(
            "selection translation: idle={dormant} opened={opened} completed={completed} loopback_served={served} script_preserved={script_preserved} completed_reopened={completed_reopened} completed_copy={completed_copy} cancelled={cancelled} cancelled_copy={cancelled_copy} separate_results={isolated}"
        ));
        dormant && completed && served && script_preserved && completed_copy && cancelled_copy && isolated
    }

    fn exercise_home_translation(&mut self) -> bool {
        let root = std::env::temp_dir().join(format!("QingDock-HomeTranslationSmoke-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let (provider, probe) = match smoke::home_translation_loopback() {
            Ok(fixture) => fixture,
            Err(_) => { let _ = std::fs::remove_dir(&root); return false; }
        };
        let saved_config = std::mem::replace(&mut self.config, root.join("config.json"));
        let saved_registry = std::mem::take(&mut self.registry);
        let saved_settings = self.settings.clone();
        let saved_output = std::mem::take(&mut self.translation_output);
        self.settings.translation_provider = provider.id.clone();
        self.settings.providers = vec![provider];
        self.settings.target_language = "ja-JP".into();
        self.registry = Registry::load(&self.settings, &root, &root);
        self.switch(View::Home);
        self.reveal();
        let saved_query = get(self.search);
        let history = self.app_history.json();
        let next = self.next;
        let saved_conversation = (self.conv.text.clone(), self.conv.last.clone());
        let row = |app: &Self| app.items.iter().position(|(_, action)|
            matches!(action, Action::Registered(hit) if hit.id == plugins::HOME_TRANSLATION));
        let type_query = |app: &mut Self, query: &str| {
            set(app.search, query);
            app.pump_paste_test(100, |_| true);
            row(app)
        };
        let dormant = |app: &Self| app.view == View::Home && app.busy.is_none()
            && app.next == next && probe.awaiting_first_request();
        let result = (|| -> Option<bool> {
            let old = type_query(self, ">fy stale Synthetic input")?;
            self.select_row(old);
            let ticket = home_result_invoke(old);
            let ready = dormant(self);
            let query = format!(">fy {}", smoke::HOME_TRANSLATION_INPUT);
            let current = type_query(self, &query)?;
            let same_row = old == current;
            self.select_row(current);
            let direct_stale = self.event(ticket).is_ok() && dormant(self);
            let current_payload = matches!(self.items.get(current), Some((_, Action::Registered(hit)))
                if hit.id == plugins::HOME_TRANSLATION && hit.input == smoke::HOME_TRANSLATION_INPUT);
            let search_enter = self.exercise_key(VK_RETURN, self.search, false)
                && get(self.status).contains("按 Tab") && dormant(self);

            let old_ime = ime_state_for(self.search);
            update_ime_state(self.search, ImeUiState::on_start_composition);
            let ime = self.activate().is_err() && dormant(self);
            update_ime_state(self.search, |state| *state = old_ime);
            let was_busy = std::mem::replace(&mut self.paste_busy, true);
            let pending = self.activate().is_err() && dormant(self);
            self.paste_busy = was_busy;

            let enabled = root.join("plugins-enabled.json");
            std::fs::write(&enabled, r#"{"qingdock.anywhere":false}"#).ok()?;
            let disabled = self.activate().is_err() && dormant(self);
            std::fs::remove_file(enabled).ok()?;
            let visibility = root.join(plugins::VISIBILITY_FILE);
            std::fs::write(&visibility, r#"{"qingdock.anywhere":{"HideLauncher":true}}"#).ok()?;
            let hidden = self.activate().is_err() && dormant(self);
            std::fs::remove_file(visibility).ok()?;

            let object = HostInput::files(vec![root.join("unused-not-opened.txt")]).ok()?;
            self.apply_launcher_object(object, None);
            let object = type_query(self, &query).is_none() && self.launcher_object.kind() == InputKind::FileList
                && dormant(self);
            self.restore_launcher_draft();
            let current = type_query(self, &query)?;
            self.select_row(current);
            let pre_authorized = ready && same_row && direct_stale && current_payload && search_enter
                && ime && pending && disabled && hidden && object && dormant(self);
            Self::record_smoke(format_args!(
                "home translation admission: ready={ready} same_row={same_row} stale={direct_stale} current_payload={current_payload} search_enter={search_enter} ime={ime} pending={pending} disabled={disabled} hidden={hidden} object={object}"
            ));
            if !pre_authorized { return Some(false); }
            self.focus();
            let one_tab = self.smoke_home_tab(false) == Some(self.results.hwnd())
                && self.selected_row() == current as isize && dormant(self);
            Self::record_smoke(format_args!("home translation keyboard: one_tab={one_tab}"));
            if one_tab {
                self.dispatch_native_message(&MSG {
                    hwnd: self.results.hwnd(), message: WM_KEYDOWN, wParam: VK_RETURN as usize,
                    lParam: 1, ..unsafe { std::mem::zeroed() }
                });
            }
            let opened = one_tab && self.view == View::Translation && self.next == next + 1;
            let completed = opened && self.pump_test_reply() && self.busy.is_none()
                && get(self.title) == "翻译结果" && get(self.text) == lines(smoke::FIRST)
                && self.translation_output.text == smoke::FIRST;
            let isolated = self.conv.text == saved_conversation.0 && self.conv.last == saved_conversation.1
                && matches!((&history, self.app_history.json()), (Ok(before), Ok(after)) if *before == after)
                && self.next == next + 1;
            Self::record_smoke(format_args!(
                "home translation output: opened={opened} completed={completed} isolated={isolated}"
            ));
            Some(completed && isolated)
        })();
        let served = probe.finish(result == Some(true));
        let exact_wire = served.state == "served";
        self.switch(View::Home);
        self.restore_launcher_draft();
        self.settings = saved_settings;
        self.config = saved_config;
        self.registry = saved_registry;
        self.translation_output = saved_output;
        set(self.search, &saved_query);
        self.rebuild();
        let _ = std::fs::remove_dir_all(root);
        Self::record_smoke(format_args!("home translation wire: exact={exact_wire} stage={} state={}", served.stage, served.state));
        result == Some(true) && exact_wire
    }

    fn exercise_url_launch(&mut self, invalidate: bool) -> bool {
        let Some(row) = self.items.iter().position(|(_, action)|
            matches!(action, Action::Registered(hit) if hit.id == plugins::URL_INSPECT))
        else { return false; };
        self.select_row(row);

        let attempts = self.url_smoke_launches;
        let action_key = ("example.url-inspect", "inspect");
        let rank_before = self.app_history.order().action(action_key);
        let started = std::time::Instant::now();
        let initial_foreground = unsafe { GetForegroundWindow() };
        URL_SMOKE_DIALOG.with(|state| state.set(Some(UrlSmokeDialog {
            invalidate, replied: false, foreground: false,
        })));
        let posted = unsafe {
            SetTimer(self.h, URL_SMOKE_TIMER, 25, Some(answer_url_smoke_dialog)) != 0
                && PostMessageW(self.h, WM_COMMAND, DO as usize, 0) != 0
        };
        // The hosted smoke process also has the workflow's outer timeout.
        let exhausted = std::time::Duration::from_secs(3);
        if posted {
            while started.elapsed() < exhausted {
                let mut message: MSG = unsafe { std::mem::zeroed() };
                if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    if message.message == WM_QUIT { break; }
                    self.dispatch_native_message(&message);
                } else {
                    let replied = URL_SMOKE_DIALOG.with(|state| state.get().is_some_and(|fixture| fixture.replied));
                    if replied && self.url_check.is_none() && self.url_consent.is_none() && self.busy.is_none() {
                        break;
                    }
                    thread::sleep(std::time::Duration::from_millis(4));
                }
            }
        }
        unsafe { KillTimer(self.h, URL_SMOKE_TIMER); }
        let fixture = URL_SMOKE_DIALOG.with(|state| state.take());
        let reply = fixture.is_some_and(|fixture| fixture.replied);
        let modal_foreground = fixture.is_some_and(|fixture| fixture.foreground);
        let end_foreground = unsafe { GetForegroundWindow() };
        let output = get(self.text);
        let outcome = if invalidate {
            self.url_smoke_launches == attempts && self.view != View::Log
        } else {
            self.url_smoke_launches == attempts + 1 && self.view == View::Log
                && ["example.invalid", "/a", "x=1"].iter().all(|part| output.contains(part))
        };
        let rank_after = self.app_history.order().action(action_key);
        let history = if invalidate { rank_after == rank_before } else { rank_after == Some(0) };
        Self::record_smoke(format_args!(
            "url modal: invalidate={invalidate} reply={reply} modal_foreground={modal_foreground} source_restored={} host_foreground={} launches={} outcome={outcome} elapsed_ms={} launcher_history={history}",
            initial_foreground != self.h && end_foreground == initial_foreground,
            end_foreground == self.h,
            self.url_smoke_launches - attempts,
            started.elapsed().as_millis(),
        ));
        reply && modal_foreground && outcome && history
    }

    fn exercise_url_focus_loss(&mut self, source: HWND, third: HWND) -> Option<bool> {
        const URL: &str = "https://example.invalid/a?x=1";
        const OLD: usize = usize::MAX - 1;
        const FRESH: usize = usize::MAX;
        let old_launches = self.url_smoke_launches;
        let root = self.config.parent()?.join("plugins/url-inspect");
        let prepare = |app: &mut Self| -> Option<Consent<CheckedUrl>> {
            app.capture_done(Ok(URL.into()));
            unsafe { SetForegroundWindow(source); }
            if unsafe { GetForegroundWindow() } != source { return None; }
            app.pick_origin = PickOrigin::read(source);
            let launch = UrlLaunch {
                surface: Surface::Selection, input: URL.into(), title: "URL fixture".into(),
                evidence: app.url_sample_evidence(Surface::Selection, &root, URL).ok()?,
                root: root.clone(), launcher_use: None,
            };
            let mut consent = Consent::new(app.action_stamp(), CheckedUrl {
                launch, seed: RandomState::new(), digest: 0,
            });
            consent.decide(true);
            Some(consent)
        };
        let mut hidden = true;
        for confirmed in [false, true] {
            let consent = prepare(self)?;
            self.stop_pick_watch();
            unsafe { SetForegroundWindow(third); }
            if unsafe { GetForegroundWindow() } != third { return None; }
            self.finish_url_confirmation(OLD, source, confirmed.then_some(consent)).ok()?;
            hidden &= unsafe { IsWindowVisible(self.h) == 0 && GetForegroundWindow() == third }
                && self.panel_fallback_source == 0 && self.url_consent.is_none() && !self.url_commit_ready;
        }

        // Reopen at the original window and queue a fresh authorization.
        // Deliver the old native wake first. It must not consume the new one.
        let fresh = prepare(self)?;
        self.finish_url_confirmation(FRESH, source, Some(fresh)).ok()?;
        unsafe { SendMessageW(self.h, URL_COMMIT_MSG, OLD, 0); }
        let mut message: MSG = unsafe { std::mem::zeroed() };
        message.hwnd = self.h;
        message.message = WM_NULL;
        self.dispatch_native_message(&message);
        let fresh_preserved = self.url_consent.as_ref().is_some_and(|(id, _)| *id == FRESH)
            && self.url_check.is_none();
        let no_launch = self.url_smoke_launches == old_launches;
        self.dismiss();
        Self::record_smoke(format_args!(
            "url unrelated foreground: dismissed={hidden} fresh_consent_preserved={fresh_preserved} no_launch={no_launch}"
        ));
        Some(hidden && fresh_preserved && no_launch)
    }

    fn exercise_url_selection_launch(&mut self) -> bool {
        unsafe {
            let fixture = |title: &str, x| CreateWindowExW(
                WS_EX_TOOLWINDOW, wide("Static").as_ptr(), wide(title).as_ptr(),
                WS_OVERLAPPEDWINDOW, x, 40, 220, 100, null_mut(), null_mut(),
                GetModuleHandleW(null()), null(),
            );
            let source = fixture("URL selection fixture", 40);
            let third = fixture("Unrelated foreground fixture", 280);
            if source.is_null() || third.is_null() {
                if !source.is_null() { DestroyWindow(source); }
                if !third.is_null() { DestroyWindow(third); }
                return false;
            }
            ShowWindow(source, SW_SHOW);
            ShowWindow(third, SW_SHOW);
            let focus_loss = self.exercise_url_focus_loss(source, third).unwrap_or(false);
            self.capture_done(Ok("https://example.invalid/a?x=1".into()));
            SetForegroundWindow(source);
            let result = if GetForegroundWindow() == source {
                self.pick_origin = PickOrigin::read(source);
                self.watch_unfocused_pick(source);
                self.exercise_url_launch(false)
            } else {
                Self::record_smoke(format_args!("url modal: could not activate original fixture window"));
                false
            };
            DestroyWindow(third);
            DestroyWindow(source);
            focus_loss && result
        }
    }

    fn exercise_url_candidates(&mut self) -> bool {
        const URL: &str = "https://example.invalid/a?x=1";
        let root = std::env::temp_dir().join(format!("QingDock-UrlSmoke-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let exe = std::mem::replace(&mut self.exe, root.clone());
        let registry = std::mem::take(&mut self.registry);
        let old_history = std::mem::take(&mut self.app_history);
        let auto_translate = self.settings.auto_translate;
        self.settings.auto_translate = true;
        // The hosted workflow builds this exact trusted fixture before its
        // smoke step; keep modal automation off user desktops.
        let hosted = std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        let sample = exe.join("examples/url-inspect.exe");
        let check = |app: &Self, surface| app.items.iter().any(|(_, item)| {
            matches!(item, Action::Registered(hit) if hit.id == plugins::URL_INSPECT
                && hit.surface == surface && hit.input == URL)
        });
        let observed = (|| -> Option<bool> {
            let folder = root.join("plugins/url-inspect");
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::write(folder.join("plugin.json"), include_str!("../assets/sample/url-inspect/plugin.json")).ok()?;
            native::save_plugin_state(&root, r#"{"example.url-inspect":true}"#).ok()?;
            if hosted {
                std::fs::copy(&sample, folder.join("url-inspect.exe")).ok()?;
            }
            self.refresh_registry();
            self.switch(View::Home);
            let launcher = [format!("url {URL}"), URL.to_owned()].iter().all(|text| {
                set(self.search, text);
                self.event(Event::Command(SEARCH, EN_CHANGE_CODE)).is_ok()
                    && check(self, Surface::Launcher)
            });
            set(self.search, "url https:///example.invalid");
            self.event(Event::Command(SEARCH, EN_CHANGE_CODE)).ok()?;
            let malformed = !check(self, Surface::Launcher);
            let (launcher_launch, stale, cancelled) = if hosted {
                self.reveal();
                set(self.search, &format!("url {URL}"));
                self.event(Event::Command(SEARCH, EN_CHANGE_CODE)).ok()?;
                let launcher_launch = self.exercise_url_launch(false);
                self.switch(View::Home);
                self.reveal();
                set(self.search, URL);
                self.event(Event::Command(SEARCH, EN_CHANGE_CODE)).ok()?;
                let stale = self.exercise_url_launch(true);

                let child = native::spawn_process(&sample, &[], None, true, &[]).ok()?;
                let stop = AtomicBool::new(true);
                let cancelled = native::collect_process(child, Some(Vec::new()), &stop)
                    .is_err_and(|err| err.contains("已取消"));
                Self::record_smoke(format_args!("url sample: pre-stdin cancellation={cancelled}"));
                (launcher_launch, stale, cancelled)
            } else {
                (true, true, true)
            };
            self.capture_done(Ok(URL.into()));
            let panel = check(self, Surface::Selection) && self.pick_summary().contains("字符")
                && self.busy.is_none();
            self.app_history.touch(Path::new("synthetic-recent-app.lnk"));
            let panel_launch = !hosted || self.exercise_url_selection_launch();

            // Invoke the existing management button with the sample enabled.
            self.graphical_settings().ok()?;
            self.event(Event::Command(NAV_PLUGINS, 0)).ok()?;
            let row = self.items.iter().position(|(_, item)| {
                matches!(item, Action::PluginToggle(id) if id == "example.url-inspect")
            })?;
            self.select_row(row);
            self.event(Event::Command(DO, 0)).ok()?;
            self.settings_panel = None;
            self.switch(View::Home);
            set(self.search, URL);
            self.event(Event::Command(SEARCH, EN_CHANGE_CODE)).ok()?;
            let absent_launcher = !check(self, Surface::Launcher);
            self.capture_done(Ok(URL.into()));
            let absent_panel = !check(self, Surface::Selection);
            Self::record_smoke(format_args!("url candidates: launcher={launcher} panel={panel} malformed={malformed} disabled_launcher={absent_launcher} disabled_panel={absent_panel}"));
            Some(launcher && panel && malformed && absent_launcher && absent_panel
                && launcher_launch && panel_launch && stale && cancelled)
        })().unwrap_or(false);
        self.settings_panel = None;
        self.settings.auto_translate = auto_translate;
        self.config = config;
        self.exe = exe;
        self.registry = registry;
        self.app_history = old_history;
        self.switch(View::Home);
        let _ = std::fs::remove_dir_all(root);
        observed
    }

    fn create_pick_grid(
        &self, plan: selection_panel::GridPlan, dpi: u32, font: usize, labels: &[&str],
    ) -> Res<PickGrid> {
        use windows_sys::Win32::UI::Controls::*;
        let count = labels.len();
        let px = |dip: i32| dip * dpi.max(96) as i32 / 96;
        let columns = selection_panel::GRID_COLUMNS;
        let (step_x, step_y) = plan.slot;
        let width = plan.window_width.1 - 2 * (px(12) + selection_panel::PANEL_BORDER_PX);
        let height = count.div_ceil(columns) as i32 * step_y;
        let icon_side = px(32);
        unsafe {
            let window = ctl(self.h, "SysListView32", "超级面板操作",
                WS_TABSTOP | (LVS_ICON | LVS_SINGLESEL | LVS_NOSCROLL | LVS_SHAREIMAGELISTS | LVS_SHOWSELALWAYS) as u32, 0, 0);
            if window.is_null() { return Err("create".into()); }
            let mut grid = PickGrid { window, images: 0, dpi, plan, width, height };
            if SetWindowSubclass(window, Some(pick_grid_proc), 1, 0) == 0 {
                return Err("subclass".into());
            }
            grid.images = ImageList_Create(icon_side, icon_side, ILC_COLOR32 | ILC_MASK, 1, 1);
            if grid.images == 0 { return Err("image list".into()); }
            let icon = LoadIconW(null_mut(), IDI_APPLICATION);
            if icon.is_null() || ImageList_ReplaceIcon(grid.images, -1, icon) != 0 {
                return Err("fixture icon".into());
            }
            send(window, WM_SETFONT, font, 0);
            send(window, LVM_SETIMAGELIST, LVSIL_NORMAL as usize, grid.images as isize);
            send(window, LVM_SETICONSPACING, 0,
                ((step_y as u16 as isize) << 16) | step_x as u16 as isize);
            if MoveWindow(window, 0, 0, width, height, 0) == 0
                || send(window, LVM_GETVIEW, 0, 0) != LV_VIEW_ICON as isize
            {
                return Err("native view or size".into());
            }
            for (row, label) in labels.iter().enumerate() {
                let mut name = wide(label);
                let item = LVITEMW { mask: LVIF_IMAGE | LVIF_TEXT, iItem: row as i32,
                    iImage: 0, pszText: name.as_mut_ptr(), ..std::mem::zeroed() };
                if send(window, LVM_INSERTITEMW, 0, &item as *const _ as isize) != row as isize {
                    return Err(format!("insert row={row}"));
                }
            }
            let slot = |row: usize| ((row % columns) as i32 * step_x, (row / columns) as i32 * step_y);
            for row in 0..count {
                let (x, y) = slot(row);
                let icon_at = POINT { x: x + (step_x - icon_side) / 2, y: y + px(4) };
                send(window, LVM_SETITEMPOSITION32, row, &icon_at as *const _ as isize);
            }
            let mut client: RECT = std::mem::zeroed();
            if send(window, LVM_GETITEMCOUNT, 0, 0) != count as isize
                || GetClientRect(window, &mut client) == 0
                || client.right - client.left != width || client.bottom - client.top != height
                || GetWindowLongW(window, GWL_STYLE) as u32 & (WS_HSCROLL | WS_VSCROLL) != 0
                || IsWindowVisible(window) != 0
            {
                return Err("native count, client, scrollbars or visibility".into());
            }
            for row in 0..count {
                let (x, y) = slot(row);
                let mut bounds = RECT { left: LVIR_BOUNDS as i32, ..std::mem::zeroed() };
                let mut image_bounds = RECT { left: LVIR_ICON as i32, ..std::mem::zeroed() };
                if send(window, LVM_GETITEMRECT, row, &mut bounds as *mut _ as isize) == 0
                    || send(window, LVM_GETITEMRECT, row, &mut image_bounds as *mut _ as isize) == 0
                {
                    return Err(format!("missing native rectangles row={row}"));
                }
                if bounds.left < x || bounds.top < y || bounds.right > x + step_x
                    || bounds.bottom > y + step_y || bounds.right <= bounds.left
                    || bounds.bottom <= bounds.top
                {
                    return Err(format!("bounds row={row} rect={:?} slot={:?}",
                        (bounds.left, bounds.top, bounds.right, bounds.bottom), (x, y, step_x, step_y)));
                }
                let center = POINT { x: (image_bounds.left + image_bounds.right) / 2,
                    y: (image_bounds.top + image_bounds.bottom) / 2 };
                if center.x < bounds.left || center.x >= bounds.right || center.y < bounds.top
                    || center.y >= bounds.bottom || crate::result_layout::hit_item(window, center) != Some(row)
                {
                    return Err(format!("native hit row={row} at=({}, {})", center.x, center.y));
                }
                let expected = wide(labels[row]);
                let mut name = vec![0u16; expected.len() + 1];
                let needed = expected.len() - 1;
                let item = LVITEMW { pszText: name.as_mut_ptr(), cchTextMax: name.len() as i32,
                    ..std::mem::zeroed() };
                if send(window, LVM_GETITEMTEXTW, row, &item as *const _ as isize) != needed as isize
                    || name[..needed] != expected[..needed]
                {
                    return Err(format!("stored label row={row}"));
                }
            }
            for row in count..count.div_ceil(columns) * columns {
                let (x, y) = slot(row);
                let at = POINT { x: x + step_x / 2, y: y + px(4) + icon_side / 2 };
                if crate::result_layout::hit_item(window, at).is_some() {
                    return Err(format!("blank slot row={row}"));
                }
            }
            self.color_pick_grid(grid.window);
            Ok(grid)
        }
    }

    fn pick_grid_metrics(&self) -> (u32, usize, i32) {
        use windows_sys::Win32::{Foundation::SIZE, Graphics::Gdi::{
            GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject,
        }};
        unsafe {
            let dpi = GetDpiForWindow(self.h).max(96);
            let font = send(self.list, WM_GETFONT, 0, 0) as usize;
            let dc = GetDC(self.list);
            let mut line = 0;
            if !dc.is_null() {
                if font != 0 {
                    let previous = SelectObject(dc, font as _);
                    if !previous.is_null() {
                        let sample = wide("动作名称 QingDock");
                        let mut size: SIZE = std::mem::zeroed();
                        if GetTextExtentPoint32W(dc, sample.as_ptr(), (sample.len() - 1) as i32, &mut size) != 0 {
                            line = size.cy;
                        }
                        SelectObject(dc, previous);
                    }
                }
                ReleaseDC(self.list, dc);
            }
            (dpi, font, line)
        }
    }

    fn exercise_pick_grid_native(&self) -> bool {
        let (dpi, font, font_line) = self.pick_grid_metrics();
        let work = unsafe { monitor_work(MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST)) };
        let Some(work) = work else {
            Self::record_smoke(format_args!("panel grid native: work area unavailable"));
            return false;
        };
        let work_area = (work.right - work.left, work.bottom - work.top);
        let focus_before = unsafe { (GetForegroundWindow(), GetFocus()) };
        let mut ok = true;
        for count in [1, 5, 8] {
            let input = PanelLayoutInput { item_count: count, ..self.pick_layout_input(dpi) };
            let plan = selection_panel::plan_grid(input, self.pick_view().state, work_area, font_line);
            let result = match &plan {
                Ok(plan) => {
                    let names: Vec<_> = (0..count).map(|row| format!("复制选中对象完整名称 {row}")).collect();
                    let labels: Vec<_> = names.iter().map(String::as_str).collect();
                    self.create_pick_grid(*plan, dpi, font, &labels).map(drop)
                },
                Err(reason) => Err(format!("preflight {reason:?}")),
            };
            let focus_kept = unsafe { (GetForegroundWindow(), GetFocus()) } == focus_before;
            Self::record_smoke(format_args!(
                "panel grid native: count={count} dpi={dpi} font_line={font_line} plan={plan:?} result={result:?} focus_kept={focus_kept}"
            ));
            ok &= result.is_ok() && focus_kept;
        }
        ok
    }

    fn exercise_pick(&mut self) -> bool {
        self.settings.auto_translate = false;
        self.switch(View::Home);
        self.reveal();
        let frame = |h| unsafe {
            let mut r: RECT = std::mem::zeroed();
            (GetWindowRect(h, &mut r) != 0).then_some((r.left, r.top, r.right, r.bottom))
        };
        let width = |h| frame(h).map_or(0, |(left, _, right, _)| right - left);
        let height = |h| frame(h).map_or(0, |(_, top, _, bottom)| bottom - top);
        let panel_geometry_ok = |app: &App| unsafe {
            let rect_of = |hw: HWND| {
                let mut r: RECT = std::mem::zeroed();
                (GetWindowRect(hw, &mut r) != 0).then_some(r)
            };
            let inside = |outer: RECT, inner: RECT| {
                inner.right > inner.left
                    && inner.bottom > inner.top
                    && inner.left >= outer.left
                    && inner.right <= outer.right
                    && inner.top >= outer.top
                    && inner.bottom <= outer.bottom
            };
            let Some(window) = rect_of(app.h) else { return false; };
            let (Some(title), Some(more)) = (rect_of(app.title), rect_of(app.more)) else { return false; };
            if IsWindowVisible(app.title) == 0 || IsWindowVisible(app.more) == 0
                || !inside(window, title) || !inside(window, more)
                || title.right > more.left || title.top != more.top || title.bottom != more.bottom
            {
                return false;
            }
            let mut cursor = title.bottom;
            for hw in [app.edit, app.text, app.hint, app.list] {
                if IsWindowVisible(hw) != 0 {
                    let Some(r) = rect_of(hw) else { return false; };
                    if !inside(window, r) || cursor > r.top { return false; }
                    cursor = r.bottom;
                }
            }
            if IsWindowVisible(app.nav[0]) != 0 || IsWindowVisible(app.buttons[3]) != 0 {
                return false;
            }
            let mut footer = None;
            for hwnd in [app.buttons[1], app.buttons[5]] {
                if IsWindowVisible(hwnd) != 0 {
                    let Some(button) = rect_of(hwnd) else { return false; };
                    if !inside(window, button) || cursor > button.top
                        || footer.is_some_and(|other: RECT| other.right > button.left || other.top != button.top)
                    {
                        return false;
                    }
                    footer = Some(button);
                }
            }
            if IsWindowVisible(app.status) != 0 {
                let Some(st) = rect_of(app.status) else { return false; };
                if !inside(window, st) || footer.map_or(cursor, |button| button.bottom) > st.top {
                    return false;
                }
            }
            true
        };
        let original = frame(self.h);
        let original_monitor = unsafe { MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST) };
        let main_width = width(self.h);
        // Drain native resize/layout notifications before capturing the new popup.
        let mut message: MSG = unsafe { std::mem::zeroed() };
        message.hwnd = self.h;
        message.message = WM_NULL;
        // The panel has its own vertical list. Verify its native bounds and
        // first action after entering from either launcher result layout.
        let saved_layout = self.settings.result_layout;
        let mut first_rows: Option<Vec<Item>> = None;
        let mut compact_width = true;
        for layout in [ResultLayout::List, ResultLayout::Grouped] {
            self.settings.result_layout = layout;
            self.switch(View::Home);
            let home_layout = self.results.mode() == layout;
            self.capture_done(Ok("sample English selection".into()));
            self.dispatch_native_message(&message);

            let dpi = unsafe { GetDpiForWindow(self.h).max(96) } as i32;
            let monitor = unsafe { MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST) };
            let compact_frame = unsafe { monitor_work(monitor) }
                .is_some_and(|work| width(self.h) == (304 * dpi / 96).min(work.right - work.left));
            let first_hit = self.row_bounds(0).is_some_and(|row| {
                let x = (row.left + row.right) / 2;
                let y = (row.top + row.bottom) / 2;
                let hit = MSG {
                    hwnd: self.list,
                    message: WM_LBUTTONDOWN,
                    lParam: ((y as u16 as isize) << 16) | x as u16 as isize,
                    ..unsafe { std::mem::zeroed() }
                };
                row.bottom - row.top >= selection_panel::PANEL_ROW_HEIGHT_DIP * dpi / 96
                    && self.pick_hit(&hit).is_some_and(|key| key.index == 0)
            });
            let same_actions = first_rows.as_ref().is_none_or(|rows| {
                self.items.len() == rows.len()
                    && self.items.iter().zip(rows).all(|((title, action), (prior_title, prior_action))| {
                        title == prior_title && action.same_target(prior_action)
                    })
            });
            if first_rows.is_none() {
                first_rows = Some(self.items.clone());
            }
            let geometry = panel_geometry_ok(self);
            Self::record_smoke(format_args!(
                "compact panel width: launcher_layout={layout:?} home_layout={home_layout} compact_frame={compact_frame} first_hit={first_hit} same_actions={same_actions} geometry={geometry}"
            ));
            compact_width &= home_layout && compact_frame && first_hit && same_actions && geometry;
        }
        self.settings.result_layout = saved_layout;
        let grid_probe = self.exercise_pick_grid_native();
        let text_height = height(self.h);
        let selected = get(self.title) == "已选中 24 个字符"
            && get(self.edit).is_empty() && self.selection_input == "sample English selection"
            && get(self.buttons[1]) == "复制选中文本"
            && unsafe { IsWindowVisible(self.buttons[1]) != 0 }
            && self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m) if matches!(m.run, Run::Translation)))
            && self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m)
                if m.id == plugins::COPY_SELECTION_TEXT && m.input.is_empty() && m.preview.is_none()))
            && width(self.h) < main_width
            && unsafe { IsWindowVisible(self.edit) == 0 && IsWindowVisible(self.status) == 0 }
            && panel_geometry_ok(self);
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            let dest = std::path::Path::new(&path).with_file_name("QingDock-selection-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
        }
        self.capture_done(Ok(String::new()));
        self.dispatch_native_message(&message);
        let empty_height = height(self.h);
        let empty_pin_only = unsafe {
            IsWindowVisible(self.nav[0]) == 0 && IsWindowVisible(self.buttons[1]) == 0
                && IsWindowVisible(self.buttons[5]) != 0
        };
        let empty = get(self.title) == "快捷菜单"
            && self.selection_input.is_empty()
            && unsafe { IsWindowVisible(self.edit) == 0 && IsWindowVisible(self.status) == 0 }
            && !self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m)
                if matches!(m.run, Run::Translation) || m.id == plugins::COPY_SELECTION_TEXT))
            && self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m) if matches!(m.run, Run::OpenConversation)))
            && self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m) if matches!(m.run, Run::OpenSettings)))
            && unsafe { IsWindowVisible(self.list) != 0 } && width(self.h) < main_width
            && panel_geometry_ok(self);
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            let dest = std::path::Path::new(&path).with_file_name("QingDock-no-selection-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
        }
        let Ok(cjk_files) = HostInput::files(vec![PathBuf::from(r"C:\QingDock-fixture\长文件名示例-用于布局检查-2026.txt")])
            else { return false; };
        self.finish_capture(Ok(None), cjk_files, None, vec![ShellItemKind::File], None);
        self.dispatch_native_message(&message);
        let object_panel = get(self.title).starts_with("已选中文件：")
            && !get(self.title).contains("QingDock-fixture")
            && !self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m) if m.id == plugins::COPY_SELECTION_TEXT))
            && unsafe { IsWindowVisible(self.list) != 0 && IsWindowVisible(self.status) == 0 }
            && panel_geometry_ok(self);
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            let dest = std::path::Path::new(&path).with_file_name("QingDock-panel-object-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
        }
        let saved_registry = std::mem::take(&mut self.registry);
        self.capture_done(Ok("no matching action sample".into()));
        self.dispatch_native_message(&message);
        let no_match_height = height(self.h);
        let no_match = self.items.is_empty()
            && get(self.title) == "已选中 25 个字符"
            && get(self.hint) == "没有匹配的动作。"
            && unsafe {
                IsWindowVisible(self.list) == 0 && IsWindowVisible(self.hint) != 0
                    && IsWindowVisible(self.status) == 0 && IsWindowVisible(self.buttons[1]) != 0
                    && IsWindowVisible(self.buttons[5]) == 0
            }
            && no_match_height < text_height
            && panel_geometry_ok(self);
        if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
            let dest = std::path::Path::new(&path).with_file_name("QingDock-panel-nomatch-fixture.bmp");
            let _ = launcher_theme::capture_fixture(self.h, &dest);
        }
        self.registry = saved_registry;
        let saved_registry = std::mem::take(&mut self.registry);
        let saved_pins = std::mem::take(&mut self.pins);
        let long_root = std::env::temp_dir().join(format!("QingDock-LongPanel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&long_root);
        let long_plugin_dir = long_root.join("plugins").join("long-panel");
        let long_setup = std::fs::create_dir_all(&long_plugin_dir).is_ok()
            && std::fs::write(long_root.join("plugins-enabled.json"), r#"{"example.long-panel":true}"#).is_ok()
            && {
                let actions: Vec<String> = (1..=7)
                    .map(|idx| format!(
                        r#"{{"Id":"a{idx}","Title":"轻坞长名称列表示例动作 {idx} · 滚动验证","Surfaces":["Selection"],"Match":[{{"Kind":"NoInput"}}],"Run":{{"Kind":"Window","Path":"bin/dummy.exe"}}}}"#
                    ))
                    .collect();
                let manifest = format!(
                    r#"{{"ApiVersion":1,"Id":"example.long-panel","Name":"长列表测试","Version":"1","Actions":[{}]}}"#,
                    actions.join(",")
                );
                std::fs::write(long_plugin_dir.join("plugin.json"), manifest).is_ok()
            };
        let mut long_list = false;
        let mut long_list_last_executes = false;
        let dpi = unsafe { GetDpiForWindow(self.h).max(96) as i32 };
        if long_setup {
            self.registry = Registry::load(&self.settings, &long_root, &long_root);
            for idx in 1..=7 {
                self.pins.toggle(Surface::Selection, &format!("example.long-panel/a{idx}"));
            }
            self.capture_done(Ok(String::new()));
            self.dispatch_native_message(&message);
            let long_height = height(self.h);
            let list_count = send(self.list, LB_GETCOUNT, 0, 0).max(0) as usize;
            let row_px = (selection_panel::PANEL_ROW_HEIGHT_DIP * dpi / 96).max(1);
            let max_list_h = selection_panel::PANEL_MAX_VISIBLE_ROWS as i32 * row_px + 4;
            let last_is_settings = matches!(
                self.items.last(),
                Some((_, Action::Registered(m))) if matches!(m.run, Run::OpenSettings)
            );
            long_list = self.items.len() > selection_panel::PANEL_MAX_VISIBLE_ROWS
                && list_count == self.items.len()
                && long_height > empty_height
                && height(self.list) <= max_list_h
                && last_is_settings
                && unsafe { IsWindowVisible(self.list) != 0 && IsWindowVisible(self.status) == 0 }
                && panel_geometry_ok(self);
            if let Some(path) = std::env::var_os("QINGDOCK_CI_CAPTURE") {
                let dest = std::path::Path::new(&path).with_file_name("QingDock-panel-long-fixture.bmp");
                let _ = launcher_theme::capture_fixture(self.h, &dest);
            }
            if long_list {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_END;
                // Combine constrained client height and long-list final-row activation in
                // one native fixture: populate status, clamp window
                // height so normal 6 rows cannot fit, verify >=1 full row + operable footer,
                // then scroll via VK_END and click the final row inside the constrained list.
                self.status("受限高度状态提示");
                self.update_output();
                self.dispatch_native_message(&message);
                let clamped_long_h = (155 * dpi / 96 + 2)
                    .min(long_height.saturating_sub(40))
                    .max(selection_panel::PANEL_MIN_HEIGHT_DIP * dpi / 96);
                unsafe {
                    SetWindowPos(self.h, null_mut(), 0, 0, width(self.h), clamped_long_h,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE);
                }
                self.dispatch_native_message(&message);
                self.layout();
                let constrained_ok = height(self.h) < long_height
                    && height(self.list) >= row_px
                    && height(self.list) < 3 * row_px
                    && unsafe { IsWindowVisible(self.list) != 0 && IsWindowVisible(self.text) == 0 }
                    && panel_geometry_ok(self);
                let last = self.items.len() - 1;
                unsafe { SetFocus(self.list); }
                let mut end_msg: MSG = unsafe { std::mem::zeroed() };
                end_msg.hwnd = self.list;
                end_msg.message = WM_KEYDOWN;
                end_msg.wParam = VK_END as usize;
                self.dispatch_native_message(&end_msg);
                let scrolled = constrained_ok
                    && self.selected_row() == last as isize
                    && send(self.list, LB_GETTOPINDEX, 0, 0) > 0;
                if scrolled {
                    let mut list_client: RECT = unsafe { std::mem::zeroed() };
                    let has_client = unsafe { GetClientRect(self.list, &mut list_client) != 0 };
                    if let Some(row_rect) = self.row_bounds(last) {
                        let in_client = has_client
                            && row_rect.top >= list_client.top
                            && row_rect.bottom <= list_client.bottom
                            && row_rect.bottom - row_rect.top >= row_px;
                        if in_client {
                            let hit = (row_rect.left + 15, (row_rect.top + row_rect.bottom) / 2);
                            self.send_pick_mouse_fixture(WM_LBUTTONDOWN, hit, 5200);
                            self.send_pick_mouse_fixture(WM_LBUTTONUP, hit, 5210);
                            long_list_last_executes = self.view == View::Settings && self.settings_panel.is_some();
                        }
                    }
                }
                    }
        }
        self.settings_panel = None;
        self.registry = saved_registry;
        self.pins = saved_pins;
        let _ = std::fs::remove_dir_all(&long_root);
        self.switch(View::Home);
        self.capture_done(Ok("汉".repeat(22_000)));
        let oversized_cjk_unavailable = get(self.title) == "未能读取选区"
            && get(self.hint) == "输入文本超出 64 KiB" && self.items.is_empty();
        self.capture_done(Ok("abc\0def".into()));
        let nul_unavailable = get(self.title) == "未能读取选区"
            && get(self.hint) == "输入文本包含无效的空字符" && self.items.is_empty();
        self.capture_done(Err("没有可读选区。".into()));
        self.status("无关状态更新");
        self.refresh_pick();
        let error_survives_refresh = get(self.title) == "未能读取选区"
            && get(self.hint) == "没有可读选区，重选后呼出"
            && self.items.is_empty()
            && unsafe {
                IsWindowVisible(self.list) == 0 && IsWindowVisible(self.buttons[1]) == 0
                    && IsWindowVisible(self.buttons[5]) == 0
            }
            && panel_geometry_ok(self);
        self.capture_done(Err(EXPLORER_SELECTION_UNAVAILABLE.into()));
        let min_size_reason = unsafe {
            use windows_sys::Win32::{Foundation::SIZE, Graphics::Gdi::{
                GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject,
            }};
            let mut limits: MINMAXINFO = std::mem::zeroed();
            send(self.h, WM_GETMINMAXINFO, 0, &mut limits as *mut MINMAXINFO as isize);
            let size = limits.ptMinTrackSize;
            let resized = SetWindowPos(self.h, null_mut(), 0, 0, size.x, size.y,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE) != 0;
            self.dispatch_native_message(&message);
            let hint = get(self.hint);
            let font = send(self.hint, WM_GETFONT, 0, 0);
            let dc = GetDC(self.hint);
            let fits = if !dc.is_null() {
                let old = SelectObject(dc, font as _);
                let mut extent: SIZE = std::mem::zeroed();
                let utf16 = wide(&hint);
                let measured = GetTextExtentPoint32W(dc, utf16.as_ptr(), (utf16.len() - 1) as i32, &mut extent) != 0;
                if !old.is_null() { SelectObject(dc, old); }
                ReleaseDC(self.hint, dc);
                font != 0 && !old.is_null() && measured && extent.cx <= width(self.hint) && extent.cy <= height(self.hint)
            } else { false };
            resized && width(self.h) == size.x && height(self.h) == size.y
                && hint == "文件选区不明，重选后呼出" && get(self.title) == "未能读取选区"
                && IsWindowVisible(self.hint) != 0 && IsWindowVisible(self.list) == 0
                && self.items.is_empty() && fits && panel_geometry_ok(self)
        };
        self.capture_done(Ok(String::new()));
        let retired_input = unsafe {
            let mut saved = [0u8; 256];
            if GetKeyboardState(saved.as_mut_ptr()) == 0 { return false; }
            let mut ctrl = saved;
            ctrl[VK_CONTROL as usize] = 0x80;
            if SetKeyboardState(ctrl.as_ptr()) == 0 { return false; }
            let key = MSG { hwnd: self.list, message: WM_KEYDOWN, wParam: b'I' as usize, ..std::mem::zeroed() };
            self.dispatch_native_message(&key);
            SetKeyboardState(saved.as_ptr());
            // Retired native command IDs must remain inert, including queued messages.
            SendMessageW(self.h, WM_COMMAND, 127, 0);
            SendMessageW(self.h, WM_COMMAND, 133, 0);
            SendMessageW(self.edit, WM_PASTE, 0, 0);
            self.dispatch_native_message(&message);
            IsWindowVisible(self.edit) == 0 && IsWindowVisible(self.text) == 0
                && self.view == View::Pick && self.selection_input.is_empty()
                && self.selection_object.kind() == InputKind::None && !self.paste_busy
                && self.busy.is_none() && !self.items.is_empty()
        };
        self.dismiss();
        let stale_command_ignored = {
            unsafe { SendMessageW(self.h, WM_COMMAND, DO as usize, 0); }
            self.dispatch_native_message(&message);
            self.view == View::Pick && self.busy.is_none()
                && unsafe { IsWindowVisible(self.h) == 0 }
        };
        self.switch(View::Home);
        self.dispatch_native_message(&message);
        let non_pick_style_clean = unsafe {
            GetWindowLongW(self.title, GWL_STYLE) as u32 & SS_CENTERIMAGE_CODE == 0
                && GetWindowLongW(self.hint, GWL_STYLE) as u32 & SS_CENTERIMAGE_CODE == 0
                && GetWindowLongW(self.status, GWL_STYLE) as u32 & SS_CENTERIMAGE_CODE == 0
        };
        let restored = width(self.h) == main_width;
        let original_frame = original.is_some() && frame(self.h) == original;
        let original_display = !original_monitor.is_null()
            && unsafe { MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST) } == original_monitor;
        Self::record_smoke(format_args!("compact panel: selected={selected}, empty={empty}, object={object_panel}, no_match={no_match}, long_list={long_list}, long_list_last_executes={long_list_last_executes}, non_pick_style_clean={non_pick_style_clean}, empty_pin_only={empty_pin_only}, restored={restored}, original_frame={original_frame}, original_display={original_display}"));
        Self::record_smoke(format_args!(
            "selection-only states: oversized={oversized_cjk_unavailable} nul={nul_unavailable} unavailable={error_survives_refresh} min_size_reason={min_size_reason} retired_input={retired_input} stale_command={stale_command_ignored}"
        ));
        grid_probe && compact_width && selected && empty && object_panel && no_match && long_list && long_list_last_executes
            && non_pick_style_clean && empty_pin_only && oversized_cjk_unavailable
            && nul_unavailable && error_survives_refresh && min_size_reason && retired_input
            && stale_command_ignored && restored && original_frame && original_display
    }

    fn pump_mouse_fixture(&mut self, timeout_ms: u32) -> bool {
        self.pump_mouse_fixture_until(timeout_ms, |_, _| true)
    }

    fn pump_mouse_fixture_until(&mut self, timeout_ms: u32, mut ready: impl FnMut(&Self, &MSG) -> bool) -> bool {
        const DEADLINE: usize = 902;
        unsafe {
            let timer = SetTimer(self.h, DEADLINE, timeout_ms, None);
            if timer == 0 {
                return false;
            }
            let shown = loop {
                let mut message: MSG = std::mem::zeroed();
                if GetMessageW(&mut message, null_mut(), 0, 0) <= 0
                    || (message.message == WM_TIMER && message.hwnd == self.h && message.wParam == DEADLINE)
                {
                    break false;
                }
                // No manually calling capture_done and no hotkey to unblock it.
                self.dispatch_native_message(&message);
                if ready(self, &message) && self.view == View::Pick && self.selection_read.is_none()
                    && self.pick_retry_focus.is_none() && IsWindowVisible(self.h) != 0
                {
                    break true;
                }
            };
            KillTimer(self.h, DEADLINE);
            shown
        }
    }

    fn exercise_gesture_test(&mut self, source: HWND, edit: HWND) -> bool {
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        let start = |app: &mut Self| app.event(Event::Command(NAV_SIDE_TEST, 0)).is_ok()
            && app.side_test_notice == Some(SIDE_TEST_READY) && app.side_test_until.is_some();
        let cancel = start(self) && self.event(Event::Command(NAV_SIDE_TEST, 0)).is_ok()
            && self.side_test_notice == Some(SIDE_TEST_CANCELED) && self.side_test_until.is_none();
        let timeout = start(self) && {
            self.side_test_until = Some(std::time::Instant::now());
            self.event(Event::SideTestTick).is_ok()
                && self.side_test_notice == Some(SIDE_TEST_TIMEOUT) && self.side_test_until.is_none()
        };
        let received = start(self) && unsafe {
            ShowWindow(source, SW_SHOW);
            SetForegroundWindow(source);
            SetFocus(edit);
            let before = GetClipboardSequenceNumber();
            let ok = GetForegroundWindow() == source && mouse::smoke_hold(self.h, source).is_ok_and(|_hold| {
                self.pump_paste_test(2500, |app| app.side_test_until.is_none())
                    && self.side_test_notice == Some(SIDE_TEST_RECEIVED)
                    && self.view == View::Settings && self.selection_read.is_none()
            });
            ok && GetForegroundWindow() == source && GetClipboardSequenceNumber() == before
        };
        self.finish_side_test(SIDE_TEST_CANCELED);
        self.side_test_notice = None;
        self.settings_panel = None;
        Self::record_smoke(format_args!("side-button gesture-only test: cancel={cancel} timeout={timeout} received_no_capture={received}"));
        cancel && timeout && received
    }

    fn exercise_unfocused_pick_dismissal(&mut self, source: HWND) -> bool {
        if usize::BITS != 64 { return true; }
        self.dismiss();
        self.switch(View::Pick);
        unsafe {
            // Force precisely the no-activation branch even on CI desktops
            // that normally grant SetForegroundWindow to the launcher.
            SetForegroundWindow(source);
            let visible = SetWindowPos(self.h, HWND_TOPMOST, 0, 0, 0, 0,
                SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE) != 0;
            if !visible || GetForegroundWindow() != source {
                self.dismiss();
                return false;
            }
            let mut bounds: RECT = std::mem::zeroed();
            if GetWindowRect(self.h, &mut bounds) == 0 {
                self.dismiss();
                return false;
            }
            let inside = (bounds.left + 2, bounds.top + 2);
            let outside = (bounds.right + 12, bounds.bottom + 12);
            let remains_open = |app: &Self| IsWindowVisible(app.h) != 0 && GetForegroundWindow() == source;

            self.watch_unfocused_pick(source);
            let posted_inside = mouse::smoke_panel_press(self.h, inside);
            self.pump_paste_test(40, |_| false);
            let kept_inside = posted_inside && remains_open(self);

            let posted_old = mouse::smoke_panel_press(self.h, outside);
            self.watch_unfocused_pick(source);
            self.pump_paste_test(40, |_| false);
            let ignored_old = posted_old && remains_open(self);

            let posted_outside = mouse::smoke_panel_press(self.h, outside);
            let dismissed = posted_outside && self.pump_paste_test(500, |app| IsWindowVisible(app.h) == 0)
                && GetForegroundWindow() == source;
            let disarmed = !mouse::smoke_panel_press(self.h, outside);
            self.dismiss();
            Self::record_smoke(format_args!(
                "unfocused pick outside press: inside_stays={kept_inside} stale_ignored={ignored_old} outside_hides={dismissed} disarmed={disarmed}"
            ));
            kept_inside && ignored_old && dismissed && disarmed
        }
    }

    // A dialog hosts a normal UIA tree. STATIC is a text control, not a
    // reliable container for the focused Edit's raw ancestry.
    unsafe fn smoke_dialog_window() -> HWND {
        #[repr(C, align(4))]
        struct Template {
            header: DLGTEMPLATE,
            menu_class_title: [u16; 3],
        }
        unsafe extern "system" fn dialog_proc(_: HWND, _: u32, _: WPARAM, _: LPARAM) -> isize {
            0
        }
        let template = Template {
            header: DLGTEMPLATE {
                style: WS_POPUP | WS_CAPTION | WS_SYSMENU,
                dwExtendedStyle: WS_EX_TOOLWINDOW,
                cdit: 0,
                x: 64,
                y: 64,
                cx: 240,
                cy: 85,
            },
            menu_class_title: [0; 3],
        };
        CreateDialogIndirectParamW(
            GetModuleHandleW(null()), &template.header, null_mut(), Some(dialog_proc), 0,
        )
    }

    fn exercise_side_button_selection(&mut self) -> bool {
        const TEXT: &str = "QingDock 选中文本 🦊";
        unsafe fn fixture(text: &str) -> Option<(HWND, HWND)> {
            let instance = GetModuleHandleW(null());
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW, wide("Static").as_ptr(), wide("QingDock foreground fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW, 100, 100, 380, 140,
                null_mut(), null_mut(), instance, null(),
            );
            fixture_edit(window, text)
        }
        unsafe fn fixture_edit(window: HWND, text: &str) -> Option<(HWND, HWND)> {
            if window.is_null() {
                return None;
            }
            let edit = CreateWindowExW(
                WS_EX_CLIENTEDGE, wide("Edit").as_ptr(), wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                12, 12, 316, 37, window, 1usize as HMENU, GetModuleHandleW(null()), null(),
            );
            if edit.is_null() {
                DestroyWindow(window);
                return None;
            }
            Some((window, edit))
        }
        unsafe fn focus_dialog(text: &str) -> Option<(HWND, HWND)> {
            // Use the native dialog manager's WM_ACTIVATE handling to save and
            // restore the child focus. The fixture never assigns focus on return.
            fixture_edit(App::smoke_dialog_window(), text)
        }
        unsafe fn foreground(window: HWND, edit: HWND, all: bool) -> bool {
            ShowWindow(window, SW_SHOW);
            SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            SetForegroundWindow(window);
            SetFocus(edit);
            send(edit, EM_SETSEL, 0, if all { -1 } else { 0 });
            GetForegroundWindow() == window && GetFocus() == edit
        }
        unsafe fn settings_handoff(
            app: &mut App, a: (HWND, HWND), busy_safe_fallback: bool,
        ) -> bool {
            use windows_sys::Win32::System::DataExchange::{
                CloseClipboard, CountClipboardFormats, GetClipboardOwner, OpenClipboard,
            };
            const QUERY: &str = "rw 🦊组合";
            const RANGE: (u32, u32) = (3, 5);
            const DRAFT: &str = "插件独立临时草稿 🐾";
            const ACTIVE_TEXT: &str = "QingDock second source 🐾";

            if !app.test || app.settings_panel.is_some() || app.parked_host_settings.is_some()
                || app.plugin_settings_drafts[0].is_some() || app.selection_read.is_some()
                || app.busy.is_some()
            {
                App::record_smoke(format_args!("settings -> selection: idle_fixture=false"));
                return false;
            }
            let dispatch = |app: &mut App, target, message, key| app.dispatch_native_message(&MSG {
                hwnd: target, message, wParam: key, lParam: 1, ..std::mem::zeroed()
            });
            let wake = |app: &mut App| {
                let owner = app.h;
                dispatch(app, owner, WM_NULL, 0);
            };
            let key = |app: &mut App, vk: u16| dispatch(app, GetFocus(), WM_KEYDOWN, vk as usize);
            let a_text = get(a.1);
            if a_text.is_empty() || a_text == ACTIVE_TEXT {
                App::record_smoke(format_args!("settings -> selection: distinct_sources=false"));
                return false;
            }
            let old_query = get(app.search);
            let old_range = app.search_selection();
            let old_jobs = app.next;
            let hosted = std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
                && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
            let mut phase = "home seed";
            let verdict = (|| -> Option<bool> {
                app.reveal_launcher();
                if app.view != View::Home || GetForegroundWindow() != app.h
                    || GetFocus() != app.search || app.launcher_object.kind() != InputKind::None
                {
                    return None;
                }
                set(app.search, QUERY);
                wake(app);
                let row = app.items.iter().position(|(_, action)| matches!(action,
                    Action::Registered(hit) if matches!(hit.run, Run::Preset(_)) && hit.input == "🦊组合"))?;
                app.select_row(row);
                let target = app.items[row].1.clone();
                send(app.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);

                phase = "home settings and catalog";
                send(app.more, BM_CLICK, 0, 0);
                wake(app);
                if app.view != View::Settings || !app.settings_panel.as_ref()?.open_plugins_fixture() {
                    return None;
                }
                wake(app);
                if app.view != View::Plugins { return None; }
                let row = app.items.iter().position(|(_, action)| matches!(action,
                    Action::PluginToggle(id) if id == plugins::ANYWHERE))?;
                app.select_row(row);
                app.refresh_plugin_details();

                phase = "Anywhere editor";
                if IsWindowVisible(app.plugin_settings_button) == 0 { return None; }
                SetFocus(app.plugin_settings_button);
                if GetFocus() != app.plugin_settings_button { return None; }
                key(app, VK_RETURN);
                let panel = app.settings_panel.as_ref()?;
                let field = panel.builtin_fixture_field(SettingsArea::Anywhere).ok()?;
                let editor = panel.hwnd();
                set(field, DRAFT);
                SetFocus(field);
                if GetFocus() != field { return None; }
                send(field, EM_SETSEL, 1, 4);

                phase = "Escape through catalog and host";
                key(app, VK_ESCAPE);
                if app.view != View::Plugins || GetFocus() != app.plugin_settings_button
                    || !matches!(app.items.get(app.selected_row() as usize),
                        Some((_, Action::PluginToggle(id))) if id == plugins::ANYWHERE)
                {
                    return None;
                }
                key(app, VK_ESCAPE);
                if app.view != View::Settings || app.builtin_settings_area().is_some() { return None; }
                key(app, VK_ESCAPE);
                let home_input = |app: &App| get(app.search) == QUERY && app.search_selection() == RANGE;
                let home = app.view == View::Home && GetForegroundWindow() == app.h && GetFocus() == app.search
                    && home_input(app) && app.items.get(app.selected_row() as usize)
                        .is_some_and(|(_, action)| action.same_target(&target));

                let draft_parked = |app: &App| app.plugin_settings_drafts[0].as_ref()
                    .is_some_and(|parked| parked.hwnd() == editor && IsWindowVisible(editor) == 0
                        && get(field) == DRAFT && edit_selection(field) == (1, 4));
                let parked_before_capture = draft_parked(app);
                if !hosted {
                    let no_execution = app.next == old_jobs && app.busy.is_none();
                    App::record_smoke(format_args!(
                        "settings -> selection: hosted capture skipped home={home} parked={parked_before_capture} no_execution={no_execution}"
                    ));
                    return Some(home && parked_before_capture && no_execution);
                }
                // The earlier busy-provider test establishes this empty, owned
                // clipboard. Do not clear, seed or read an unexpected clipboard.
                let clipboard_safe = |owner| {
                    if OpenClipboard(owner) == 0 { return false; }
                    let safe = GetClipboardOwner() == owner && CountClipboardFormats() == 0;
                    CloseClipboard() != 0 && safe
                };
                let fallback = app.settings.clipboard_fallback;
                let initial_clipboard = busy_safe_fallback && clipboard_safe(app.h);
                if !home || !parked_before_capture || !fallback || !initial_clipboard {
                    App::record_smoke(format_args!(
                        "settings -> selection: prerequisites home={home} parked={parked_before_capture} fallback={fallback} clipboard_owned_empty={initial_clipboard}"
                    ));
                    return Some(false);
                }
                let ready = |window, edit| GetParent(edit) == window
                    && GetWindowThreadProcessId(window, null_mut()) == GetCurrentThreadId()
                    && native::is_standard_text_edit(edit) == Some(true)
                    && foreground(window, edit, true);
                let pump = |app: &mut App, source: (HWND, HWND), trigger: (u32, usize, Option<isize>),
                            passive: bool| {
                    let mut gesture = false;
                    let mut read_started = false;
                    let completed = app.pump_mouse_fixture_until(2500, |app, msg| {
                        if msg.hwnd == app.h && msg.message == trigger.0 && msg.wParam == trigger.1
                            && trigger.2.is_none_or(|packed| msg.lParam == packed)
                        {
                            gesture = true;
                            read_started |= app.selection_read.as_ref().is_some_and(|read| {
                                read.origin.window == source.0 as usize && read.focused == source.1 as usize
                                    && read.passive == passive && !read.cancel.load(Ordering::Acquire)
                            });
                        }
                        read_started
                    });
                    (gesture, read_started, completed)
                };
                let capture_result = |app: &App, source: (HWND, HWND), text: &str, previous,
                                      passive: bool, (gesture, read_started, completed)| {
                    let origin = app.pick_session != previous
                        && app.pick_origin.and_then(PickOrigin::target) == Some(source.0)
                        && app.pick_action_is_current();
                    let focus = if passive {
                        GetForegroundWindow() == source.0 && GetFocus() == source.1
                    } else {
                        GetForegroundWindow() == app.h && GetFocus() == app.active_results()
                    };
                    let policy = app.pick_is_passive() == passive && IsWindowVisible(app.search) == 0
                        && IsWindowVisible(app.edit) == 0;
                    let text_ok = app.selection_input == text && app.selection_error.is_none()
                        && get(app.title) == format!("已选中 {} 个字符", text.chars().count())
                        && IsWindowVisible(app.buttons[1]) != 0;
                    let parked = draft_parked(app);
                    let clipboard_restored = completed && clipboard_safe(app.h);
                    let error_kind = match app.selection_error.as_deref() {
                        None => "none",
                        Some("没有可读选区。") => "unreadable",
                        Some("上次选区读取尚未结束。") => "busy",
                        Some("剪贴板含非纯文本，未自动覆盖。") => "clipboard_formats",
                        Some("剪贴板由另一个进程写入，没有读取或恢复。") => "other_writer",
                        Some("没有复制到文本。") => "no_copy",
                        Some(_) => "other",
                    };
                    App::record_smoke(format_args!(
                        "settings -> selection capture: passive={passive} gesture={gesture} read_started={read_started} completed={completed} focus={focus} origin={origin} policy={policy} text={text_ok} parked={parked} clipboard_restored={clipboard_restored} error_kind={error_kind}"
                    ));
                    gesture && read_started && completed && focus && origin && policy && text_ok
                        && parked && clipboard_restored
                };
                let passive_session = app.pick_session;
                let passive_ready = ready(a.0, a.1) && clipboard_safe(app.h);
                let mouse = passive_ready.then(|| mouse::smoke_hold(app.h, a.0).ok()).flatten();
                let mouse_armed = mouse.is_some();
                let passive_receipt = mouse.map_or((false, false, false), |_hold| {
                    pump(app, a, (mouse::CAPTURE, a.0 as usize, None), true)
                });
                let passive = capture_result(app, a, &a_text, passive_session, true, passive_receipt);
                app.dismiss();

                phase = "modeless source creation";
                let b = focus_dialog(ACTIVE_TEXT)?;
                let active_session = app.pick_session;
                let active_ready = app.selection_read.is_none() && clipboard_safe(app.h) && ready(b.0, b.1);
                let mut hotkey_posted = false;
                let mut active_receipt = (false, false, false);
                if active_ready {
                    let temporary = app.hotkeys.empty();
                    if temporary { app.hotkeys.initial(app.h, [(0x4007, 0x86), (0x4007, 0x87)]); }
                    if let Some((id, packed)) = app.hotkeys.fixture_message(1) {
                        hotkey_posted = PostMessageW(app.h, WM_HOTKEY, id, packed) != 0;
                        if hotkey_posted {
                            active_receipt = pump(app, b, (WM_HOTKEY, id, Some(packed)), false);
                        }
                    }
                    if temporary { app.hotkeys.clear(app.h); }
                }
                let active = capture_result(app, b, ACTIVE_TEXT, active_session, false, active_receipt);
                let escape_session = app.pick_session;
                let escape_focus = GetFocus();
                let escape_ready = active && app.view == View::Pick && GetForegroundWindow() == app.h
                    && escape_focus == app.active_results() && IsChild(app.h, escape_focus) != 0
                    && !app.ime_blocks_focus(escape_focus);
                let escape_posted = escape_ready
                    && PostMessageW(escape_focus, WM_KEYDOWN, VK_ESCAPE as usize, 1) != 0;
                let settled = escape_posted && app.pump_paste_test(500, |app| {
                    IsWindowVisible(app.h) == 0 && app.pick_session != escape_session
                        && app.pick_origin.is_none() && GetForegroundWindow() == b.0
                        && native::focused_window(b.0) == b.1
                });
                let hidden = IsWindowVisible(app.h) == 0;
                let panel_clean = app.pick_exit_is_clean();
                let origin_cleared = app.pick_session != escape_session && app.pick_origin.is_none();
                let source_foreground = GetForegroundWindow() == b.0;
                let source_edit_focus = native::focused_window(b.0) == b.1 && GetFocus() == b.1;
                let source_root_focus = GetFocus() == b.0;
                let parked_after_escape = draft_parked(app);
                App::record_smoke(format_args!(
                    "settings -> selection escape: ready={escape_ready} posted={escape_posted} settled={settled} hidden={hidden} panel_clean={panel_clean} origin_cleared={origin_cleared} source_foreground={source_foreground} source_edit_focus={source_edit_focus} source_root_focus={source_root_focus} parked={parked_after_escape}"
                ));
                let returned = settled && hidden && panel_clean && origin_cleared
                    && source_foreground && source_edit_focus && parked_after_escape;
                let no_execution = app.next == old_jobs && app.busy.is_none();
                let query_kept = home_input(app);
                App::record_smoke(format_args!(
                    "settings -> selection: home={home} passive_ready={passive_ready} mouse_armed={mouse_armed} passive={passive} active_ready={active_ready} hotkey_posted={hotkey_posted} active={active} source_restored={returned} query_kept={query_kept} no_execution={no_execution}"
                ));
                // Tear down only after observing the actual Escape result.
                app.dismiss();
                DestroyWindow(b.0);
                Some(home && passive && active && returned && query_kept && no_execution)
            })();
            if verdict.is_none() {
                App::record_smoke(format_args!("settings -> selection: stopped at {phase}"));
            }
            if app.builtin_settings_area().is_some() { app.detach_builtin_settings(false); }
            app.settings_panel = None;
            app.plugin_settings_drafts[0] = None;
            app.settings_home_layout = None;
            app.dismiss();
            app.switch(View::Home);
            set(app.search, &old_query);
            send(app.search, EM_SETSEL, old_range.0 as usize, old_range.1 as isize);
            wake(app);
            verdict == Some(true)
        }
        let saved = self.settings.auto_translate;
        self.settings.auto_translate = false;
        let tooltip_is = |app: &Self, expected: &str| {
            let mut text = [0u16; 80];
            let tool = hover_tool(app.h, app.more, text.as_mut_ptr());
            send(app.tooltip, TTM_GETTEXTW, text.len(), &tool as *const TTTOOLINFOW as isize);
            let end = text.iter().position(|&unit| unit == 0).unwrap_or(text.len());
            text[..end].iter().copied().eq(expected.encode_utf16())
        };
        let result = unsafe {
            if let Some((a, a_edit)) = fixture(TEXT) {
                let result = if let Some((b, b_edit)) = fixture("No selected text in this window") {
                    let gesture_only = self.exercise_gesture_test(a, a_edit);
                    self.dismiss();
                    self.switch(View::Home);
                    let a_focused = foreground(a, a_edit, true);
                    let (busy_safe_fallback, busy_result) = if a_focused {
                        native::smoke_busy_provider(a, a_edit, self.h, TEXT)
                    } else {
                        (false, "fixture focus unavailable".into())
                    };
                    Self::record_smoke(format_args!("busy UIA synthetic fallback: {busy_result}"));
                    let mut edit_rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    let have_geometry = GetWindowRect(a_edit, &mut edit_rect) != 0;
                    // The side-key point is outside the text control. It is
                    // only the display anchor; the focused Edit owns input.
                    let trigger = (edit_rect.left + 31, edit_rect.bottom + 27);
                    let retry_repeat = |app: &mut Self, source: HWND| {
                        PostMessageW(app.h, mouse::CAPTURE, source as usize, 0) != 0
                            && app.pump_paste_test(500, |app| app.selection_read.as_ref()
                                .is_some_and(|read| read.cancel.load(Ordering::Acquire)))
                    };
                    let mut seeded = None;
                    let mut hold = |app: &mut Self| -> Option<u64> {
                        if app.selection_read.is_some() || !foreground(a, a_edit, true) { return None; }
                        let origin = PickOrigin::read(a)?;
                        let request = INPUT_EPOCH.with(|epoch| { epoch.invalidate(); epoch.current() });
                        let cancel = Arc::new(AtomicBool::new(false));
                        app.selection_read = Some(SelectionRead {
                            request, origin, focused: a_edit as usize, passive: true, cancel,
                        });
                        seeded = Some(request);
                        Some(request)
                    };
                    let only_notice = |app: &Self| {
                        app.view == View::Pick && app.pick_is_passive() && GetForegroundWindow() == a
                            && GetFocus() == a_edit && IsWindowVisible(app.h) != 0
                            && IsWindowVisible(app.hint) != 0 && IsWindowVisible(app.more) == 0
                            && get(app.title) == "未能读取选区"
                            && get(app.hint) == "上次读取未完成，稍后重试"
                            && app.selection_input.is_empty() && app.selection_object.kind() == InputKind::None
                            && app.items.is_empty() && [app.list, app.buttons[1], app.buttons[5]]
                                .into_iter().all(|control| IsWindowVisible(control) == 0)
                    };
                    let fallback = std::mem::replace(&mut self.settings.clipboard_fallback, false);
                    let retry_notice = (|| -> Option<bool> {
                        let request = hold(self)?;
                        let held = |app: &Self| app.selection_read.as_ref().is_some_and(|read|
                            read.request == request && read.cancel.load(Ordering::Acquire));
                        let different_source = foreground(b, b_edit, false) && retry_repeat(self, b)
                            && GetForegroundWindow() == b && GetFocus() == b_edit && held(self)
                            && self.pick_exit_is_clean();
                        let repeat = |app: &mut Self| foreground(a, a_edit, true)
                            && retry_repeat(app, a) && held(app) && only_notice(app);
                        let no_activate = repeat(self);
                        SetFocus(a);
                        let child_hides = native::focused_window(a) == a
                            && GetForegroundWindow() == a
                            && self.pump_paste_test(500, App::pick_exit_is_clean) && held(self);
                        let source_hides = repeat(self) && foreground(b, b_edit, false)
                            && self.pump_paste_test(500, App::pick_exit_is_clean) && held(self);
                        let outside_hides = repeat(self) && {
                            let mut rect = RECT::default();
                            GetWindowRect(self.h, &mut rect) != 0
                                && mouse::smoke_panel_press(self.h, (rect.left - 1, rect.top - 1))
                                && self.pump_paste_test(500, App::pick_exit_is_clean) && held(self)
                        };
                        self.bridge.send(Worker::Selected(request, None, Ok(Some(TEXT.into()))));
                        let stale_success = self.pump_paste_test(500, |app| app.selection_read.is_none())
                            && self.pick_exit_is_clean();
                        let request = hold(self)?;
                        let shown_again = retry_repeat(self, a) && only_notice(self);
                        self.bridge.send(Worker::Selected(request, None, Err("合成旧错误".into())));
                        let stale_error = self.pump_paste_test(500, |app| app.selection_read.is_none())
                            && only_notice(self);
                        Self::record_smoke(format_args!(
                            "panel repeat read: different_source={different_source} no_activate={no_activate} child_hides={child_hides} source_hides={source_hides} outside_hides={outside_hides} stale_success={stale_success} stale_error={stale_error}"
                        ));
                        Some(different_source && no_activate && child_hides && source_hides
                            && outside_hides && stale_success && shown_again && stale_error)
                    })().unwrap_or(false);
                    if !retry_notice {
                        self.dismiss();
                        if let Some(request) = seeded.filter(|request| self.selection_read.as_ref()
                            .is_some_and(|read| read.request == *request))
                        {
                            self.bridge.send(Worker::Selected(request, None, Err("清理合成读取".into())));
                            self.workers();
                        }
                    }
                    self.settings.clipboard_fallback = fallback;
                    // The old notice is still visible after drain. A fresh result
                    // must be preceded by the hold timer's capture and a new read.
                    let drained = self.selection_read.is_none();
                    let notice_before = self.pick_retry_focus.is_some() && IsWindowVisible(self.h) != 0;
                    let source_ready = a_focused && foreground(a, a_edit, true);
                    let (mut from, mut to) = (0u32, 0u32);
                    if source_ready {
                        send(a_edit, EM_GETSEL, (&mut from as *mut u32) as usize, (&mut to as *mut u32) as isize);
                    }
                    let range_ok = source_ready && from == 0 && to == TEXT.encode_utf16().count() as u32;
                    let hold = if drained && range_ok {
                        mouse::smoke_hold_at(self.h, a, Some(trigger)).ok()
                    } else { None };
                    let armed = hold.is_some();
                    let mut capture_message = false;
                    let mut read_started = false;
                    let completed = hold.is_some_and(|_hold| {
                        self.pump_mouse_fixture_until(2500, |app, message| {
                            if message.hwnd == app.h && message.message == mouse::CAPTURE
                                && message.wParam == a as usize
                            {
                                capture_message = true;
                                read_started |= app.selection_read.as_ref().is_some_and(|read| {
                                    read.origin.window == a as usize && read.focused == a_edit as usize
                                        && read.passive && !read.cancel.load(Ordering::Acquire)
                                });
                            }
                            read_started
                        })
                    });
                    let result_ok = self.selection_error.is_none() && self.selection_input == TEXT;
                    let source_kept = self.pick_is_passive() && GetForegroundWindow() == a && GetFocus() == a_edit
                        && self.pick_origin.and_then(PickOrigin::target) == Some(a);
                    let selected = drained && range_ok && armed && capture_message && read_started
                        && completed && result_ok && source_kept;
                    Self::record_smoke(format_args!(
                        "panel repeat read fresh capture: notice_before={notice_before} drained={drained} source_ready={source_ready} range_ok={range_ok} armed={armed} capture_message={capture_message} read_started={read_started} completed={completed} result_ok={result_ok} source_kept={source_kept} passed={}",
                        retry_notice && notice_before && selected
                    ));
                    let anchored = usize::BITS != 64 || have_geometry && selected && {
                        let mut frame: RECT = std::mem::zeroed();
                        let anchor = POINT { x: trigger.0, y: trigger.1 };
                        let target = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
                        let source_on_target = MonitorFromWindow(a, MONITOR_DEFAULTTONEAREST) == target;
                        let landed_on_target = MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST) == target;
                        // The source HWND is already on the trigger monitor.
                        // Its DPI is independent of the popup under test.
                        let target_dpi = GetDpiForWindow(a).max(96);
                        let expected = selection_panel::compute_layout(PanelLayoutInput {
                            dpi: target_dpi,
                            item_count: self.items.len(),
                            has_hint: self.items.is_empty(),
                            has_copy: true,
                            has_status: false,
                        }, None);
                        GetWindowRect(self.h, &mut frame) != 0 && source_on_target && landed_on_target
                            && monitor_work(target).is_some_and(|work| {
                                let (x, w) = fit_axis(trigger.0 + 12, expected.window_width, work.left, work.right);
                                let (y, h) = fit_axis(trigger.1 + 14, expected.window_height, work.top, work.bottom);
                                let matches = (frame.left, frame.top, frame.right - frame.left, frame.bottom - frame.top)
                                    == (x, y, w, h);
                                Self::record_smoke(format_args!("panel anchor geometry: target_dpi={target_dpi} expected=({x}, {y}, {w}, {h}) actual=({}, {}, {}, {}) matched={matches}",
                                    frame.left, frame.top, frame.right - frame.left, frame.bottom - frame.top));
                                matches
                            })
                    };
                    let edge_anchored = usize::BITS != 64 || anchored && {
                        let target = MonitorFromWindow(a, MONITOR_DEFAULTTONEAREST);
                        let target_dpi = GetDpiForWindow(a).max(96);
                        monitor_work(target).is_some_and(|work| {
                            let edge_trigger = (work.right - 20, work.bottom - 20);
                            self.dismiss();
                            self.switch(View::Home);
                            let opened = foreground(a, a_edit, true)
                                && mouse::smoke_hold_at(self.h, a, Some(edge_trigger)).is_ok_and(|_hold| {
                                    self.pump_mouse_fixture(2500) && self.selection_input == TEXT
                                        && self.pick_is_passive() && GetForegroundWindow() == a
                                });
                            if !opened {
                                return false;
                            }
                            let expected = selection_panel::compute_layout(PanelLayoutInput {
                                dpi: target_dpi,
                                item_count: self.items.len(),
                                has_hint: self.items.is_empty(),
                                has_copy: true,
                                has_status: false,
                            }, None);
                            let (ex, ew) = fit_axis(edge_trigger.0 + 12, expected.window_width, work.left, work.right);
                            let (ey, eh) = fit_axis(edge_trigger.1 + 14, expected.window_height, work.top, work.bottom);
                            let mut frame: RECT = std::mem::zeroed();
                            let landed_on_target = MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST) == target;
                            let clamped = ex < edge_trigger.0 + 12 && ey < edge_trigger.1 + 14
                                && ex + ew <= work.right && ey + eh <= work.bottom;
                            let base_ok = landed_on_target && clamped && GetWindowRect(self.h, &mut frame) != 0
                                && (frame.left, frame.top, frame.right - frame.left, frame.bottom - frame.top) == (ex, ey, ew, eh);
                            // Growing and collapsing status at the bottom-right edge must re-fit
                            // from the original un-clamped trigger anchor instead of drifting.
                            self.status("临时底部提示");
                            let mut expanded: RECT = std::mem::zeroed();
                            let expanded_ok = base_ok && GetWindowRect(self.h, &mut expanded) != 0
                                && expanded.bottom <= work.bottom
                                && expanded.top < ey
                                && (expanded.bottom - expanded.top) > eh;
                            self.status("");
                            let mut restored_edge: RECT = std::mem::zeroed();
                            let restored_ok = expanded_ok && GetWindowRect(self.h, &mut restored_edge) != 0
                                && (restored_edge.left, restored_edge.top, restored_edge.right - restored_edge.left, restored_edge.bottom - restored_edge.top)
                                    == (ex, ey, ew, eh);
                            Self::record_smoke(format_args!(
                                "panel bottom-right edge geometry: target_dpi={target_dpi} expected=({ex}, {ey}, {ew}, {eh}) base_ok={base_ok} expanded_ok={expanded_ok} restored_ok={restored_ok}"
                            ));
                            restored_ok
                        })
                    };
                    let old_press = self.panel_press_ticket;
                    let outside = (edit_rect.left - 200, edit_rect.top - 200);
                    let pick_menu_tip = selected && get(self.more) == "菜单"
                        && tooltip_is(self, PICK_MORE_TOOLTIP) && GetForegroundWindow() == a;
                    let menu_restores = selected && self.with_pick_menu(|app| {
                        let suspended = app.panel_fallback_source == 0
                            && !mouse::smoke_panel_press(app.h, outside)
                            && GetForegroundWindow() == app.h;
                        suspended.then_some(())
                    }).is_some()
                        && self.pick_is_passive() && self.panel_fallback_source == a as usize
                        && GetForegroundWindow() == a;
                    self.dismiss_on_pick_press(old_press, Some(outside));
                    let denied_keeps_panel = menu_restores && !self.focus_pick_if_current(|_| {})
                        && self.pick_is_passive() && self.panel_fallback_source == a as usize
                        && IsWindowVisible(self.h) != 0 && GetForegroundWindow() == a
                        && get(self.status).contains("未能聚焦轻坞");
                    let dismiss_returns = selected && {
                        self.dismiss_and_return();
                        self.pick_exit_is_clean() && GetForegroundWindow() == a
                    };
                    self.launcher_hotkey();
                    let launcher_home = self.view == View::Home && IsWindowVisible(self.h) != 0;
                    let home_menu_tip = launcher_home && get(self.more) == "轻坞 ▾"
                        && tooltip_is(self, HOME_MORE_TOOLTIP);
                    self.dismiss();
                    self.switch(View::Home);
                    let b_focused = foreground(b, b_edit, false);
                    let empty = b_focused && mouse::smoke_hold(self.h, b).is_ok_and(|_hold| {
                        self.pump_mouse_fixture(2500) && self.selection_input.trim().is_empty()
                    });
                    let menu_drops_stale_action = empty && self.with_pick_menu(|_| {
                        // Simulate another owned window winning while the native menu pumps.
                        foreground(a, a_edit, true);
                        Some(())
                    }).is_none() && GetForegroundWindow() == a && self.pick_exit_is_clean();
                    let hidden_after_launch = foreground(b, b_edit, false)
                        && mouse::smoke_hold(self.h, b).is_ok_and(|_hold| self.pump_mouse_fixture(2500)) && {
                            self.hide_after_open();
                            self.pick_exit_is_clean() && GetForegroundWindow() == b
                        };
                    self.dismiss();
                    self.switch(View::Home);
                    let no_steal = foreground(b, b_edit, false)
                        && mouse::smoke_hold(self.h, b).is_ok_and(|_hold| self.pump_mouse_fixture(2500))
                        && foreground(a, a_edit, true) && {
                            self.dismiss_and_return();
                            GetForegroundWindow() == a && self.pick_exit_is_clean()
                        };
                    self.dismiss();
                    self.switch(View::Home);
                    let keyboard_focus = foreground(a, a_edit, true) && {
                        // Post the registered Win32 binding to the real owner.
                        // No keystrokes leave the owned fixture windows.
                        let temporary = self.hotkeys.empty();
                        if temporary {
                            self.hotkeys.initial(self.h, [(0x4007, 0x86), (0x4007, 0x87)]);
                        }
                        let received = self.hotkeys.fixture_message(1).is_some_and(|(id, packed)|
                            PostMessageW(self.h, WM_HOTKEY, id, packed) != 0
                                && self.pump_mouse_fixture(2500) && !self.pick_is_passive()
                                && self.selection_input == TEXT && GetForegroundWindow() == self.h);
                        if temporary { self.hotkeys.clear(self.h); }
                        received
                    };
                    let keyboard_returns = keyboard_focus && {
                        self.dismiss_and_return();
                        IsWindowVisible(self.h) == 0 && GetForegroundWindow() == a
                    };
                    self.dismiss();
                    self.switch(View::Home);
                    let empty_passive = foreground(b, b_edit, false) && mouse::smoke_hold(self.h, b).is_ok_and(|_hold| {
                        self.pump_mouse_fixture(2500) && self.pick_is_passive()
                            && self.selection_input.is_empty() && IsWindowVisible(self.edit) == 0
                            && GetForegroundWindow() == b
                    });
                    self.dismiss();
                    self.switch(View::Home);
                    let stale = foreground(a, a_edit, true) && mouse::smoke_hold(self.h, a).is_ok_and(|_hold| {
                        foreground(b, b_edit, false) && !self.pump_mouse_fixture(500)
                            && self.view == View::Home && self.selection_read.is_none()
                    });
                    let late = |app: &mut Self, object| {
                        if !foreground(a, a_edit, true) { return false; }
                        let Some(origin) = PickOrigin::read(a) else { return false; };
                        app.selection_read = Some(SelectionRead { request: 1, origin, focused: a_edit as usize, passive: true, cancel: Arc::new(AtomicBool::new(false)) });
                        app.launcher_hotkey();
                        let reopened = app.view == View::Home && IsWindowVisible(app.h) != 0
                            && app.selection_read.as_ref().is_some_and(|pending| pending.cancel.load(Ordering::Acquire));
                        let returned = foreground(a, a_edit, true);
                        let before = app.selection_input.clone();
                        let reply = if object {
                            let Ok(input) = HostInput::files([PathBuf::from(r"C:\fixture\sample.txt")].into()) else { return false; };
                            Worker::SelectedObject(1, None, Box::new(input), vec![ShellItemKind::File])
                        } else {
                            Worker::Selected(1, None, Ok(Some(TEXT.into())))
                        };
                        app.bridge.send(reply);
                        app.workers();
                        let ignored = app.view == View::Home && app.selection_read.is_none()
                            && app.selection_input == before && app.pick_origin.is_none()
                            && GetForegroundWindow() == a;
                        app.dismiss();
                        reopened && returned && ignored
                    };
                    let late_text = late(self, false);
                    let late_files = late(self, true);
                    let start_failure = foreground(a, a_edit, true) && PickOrigin::read(a).is_some_and(|origin| {
                        let request = INPUT_EPOCH.with(InputEpoch::current);
                        self.selection_read = Some(SelectionRead {
                            request, origin, focused: a_edit as usize, passive: true,
                            cancel: Arc::new(AtomicBool::new(false)),
                        });
                        self.report_capture_start_failure(request, Some(trigger));
                        let visible = self.view == View::Pick && self.pick_is_passive()
                            && IsWindowVisible(self.h) != 0 && IsWindowVisible(self.hint) != 0
                            && GetForegroundWindow() == a && GetFocus() == a_edit
                            && get(self.title) == "未能读取选区" && get(self.hint) == "读取未启动，请重试"
                            && self.items.is_empty() && IsWindowVisible(self.list) == 0
                            && self.selection_read.is_none() && self.busy.is_none();
                        self.dismiss();
                        visible && self.pick_exit_is_clean()
                    });
                    Self::record_smoke(format_args!("selection start failure (synthetic): visible_passive_unavailable={start_failure}"));
                    let settings_handoff = settings_handoff(self, (a, a_edit), busy_safe_fallback);
                    let outside_click = foreground(a, a_edit, true) && self.exercise_unfocused_pick_dismissal(a);
                    Self::record_smoke(format_args!(
                        "late selection after returning to search: text={late_text} files={late_files}"
                    ));
                    Self::record_smoke(format_args!(
                        "passive pick handoff: menu_restore_and_old_press_ignored={menu_restores} focus_denied_keeps_visible_status={denied_keeps_panel} menu_unrelated_drops_action={menu_drops_stale_action} open_hides_cleanly={hidden_after_launch}"
                    ));
                    Self::record_smoke(format_args!(
                        "side-button native pump: sourceA={a_focused} sourceB={b_focused} selected={selected} at_trigger={anchored} edge_anchored={edge_anchored} empty={empty} stale_rejected={stale} escape_returns={dismiss_returns} main_reopens_home={launcher_home} no_focus_steal={no_steal} keyboard_focus={keyboard_focus} keyboard_returns={keyboard_returns} empty_passive={empty_passive} busy_safe_fallback={busy_safe_fallback}"
                    ));
                    Self::record_smoke(format_args!("more menu help: passive_pick={pick_menu_tip} home_restored={home_menu_tip}"));
                    DestroyWindow(b);
                    selected && anchored && edge_anchored && empty && stale && dismiss_returns && launcher_home && no_steal
                        && keyboard_returns && empty_passive && busy_safe_fallback && gesture_only
                        && retry_notice && notice_before && late_text && late_files && start_failure && outside_click && denied_keeps_panel
                        && menu_drops_stale_action && hidden_after_launch && pick_menu_tip && home_menu_tip && settings_handoff
                } else {
                    false
                };
                DestroyWindow(a);
                result
            } else {
                false
            }
        };
        self.settings.auto_translate = saved;
        self.reveal();
        result
    }

    fn exercise_selection_whitespace(&mut self) -> bool {
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        const INDENTED: &str = "  if ok {\r\n    run()\r\n";
        const BLANK: &str = "  \r\n\t ";
        let ready_key = wide("QingDockCI.SelectionReady");
        let request_key = wide("QingDockCI.SelectionRequest");
        let reply_key = wide("QingDockCI.SelectionReply");
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            Self::record_smoke(format_args!("selection whitespace: skipped outside hosted CI"));
            return true;
        }
        let identity = std::env::var("QINGDOCK_CI_UIA_WINDOW").ok().and_then(|v| {
            let (pid, hwnd) = v.split_once(':')?;
            Some((pid.parse::<u32>().ok()?, hwnd.parse::<usize>().ok()? as HWND))
        });
        let Some((fixture_pid, source)) = identity else {
            Self::record_smoke(format_args!("selection whitespace: missing WPF fixture"));
            return false;
        };
        let title = format!("QingDock WPF selection fixture {fixture_pid}");
        let owned_source = || unsafe {
            let mut process = 0;
            !source.is_null() && fixture_pid != std::process::id()
                && GetWindowThreadProcessId(source, &mut process) != 0 && process == fixture_pid
                && GetAncestor(source, GA_ROOT) == source && get(source) == title
        };
        if !owned_source() {
            Self::record_smoke(format_args!("selection whitespace: unverified WPF fixture"));
            return false;
        }
        if self.busy.is_some() || self.selection_read.is_some() {
            Self::record_smoke(format_args!("selection whitespace: fixture entered busy"));
            return false;
        }
        unsafe fn multiline_fixture(text: &str) -> Option<(HWND, HWND)> {
            let inst = GetModuleHandleW(null());
            let win = App::smoke_dialog_window();
            if win.is_null() { return None; }
            let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32 | ES_AUTOHSCROLL as u32 | ES_WANTRETURN as u32;
            let edit = CreateWindowExW(
                WS_EX_CLIENTEDGE, wide("Edit").as_ptr(), wide(text).as_ptr(),
                style, 12, 12, 340, 96, win, 1usize as HMENU, inst, null(),
            );
            if edit.is_null() { DestroyWindow(win); return None; }
            Some((win, edit))
        }
        unsafe fn focus_edit(win: HWND, edit: HWND, all: bool) -> bool {
            ShowWindow(win, SW_SHOW);
            SetWindowPos(win, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            SetForegroundWindow(win);
            SetFocus(edit);
            send(edit, EM_SETSEL, 0, if all { -1 } else { 0 });
            GetForegroundWindow() == win && GetFocus() == edit
        }
        let is_empty_panel = |app: &Self| {
            app.view == View::Pick && app.selection_error.is_none() && app.selection_input.is_empty()
                && get(app.title) == "快捷菜单"
                && !app.items.iter().any(|(_, a)| matches!(a, Action::Registered(h)
                    if matches!(h.run, Run::Translation | Run::Preset(_) | Run::Shortcut(_))))
        };
        let verify_dispatch = |app: &mut Self, expected: &str| -> (bool, bool, bool, bool) {
            let summary = get(app.title) == format!("已选中 {} 个字符", expected.chars().count())
                && !get(app.title).contains("if ok") && !get(app.title).contains("run()");
            let frozen = app.view == View::Pick && app.selection_error.is_none()
                && app.selection_input == expected
                && app.pick_input().ok() == HostInput::text(expected).ok();
            let has = |pred: fn(&Run) -> bool| app.items.iter().any(|(_, a)| {
                matches!(a, Action::Registered(h) if pred(&h.run) && h.input == expected)
            });
            let row = app.items.iter().position(|(_, a)| matches!(a, Action::Registered(h)
                if matches!(&h.run, Run::Shortcut(s) if s.keyword == "wsfix") && h.input == expected));
            let actions = has(|r| matches!(r, Run::Translation)) && has(|r| matches!(r, Run::Preset(_))) && row.is_some();
            let mut dispatched = false;
            if let Some(row) = row {
                app.select_row(row);
                let before = app.next;
                SHORTCUT_HISTORY_SMOKE.set(true);
                let ok = app.activate().is_ok();
                SHORTCUT_HISTORY_SMOKE.set(false);
                dispatched = ok && app.next > before
                    && app.busy.as_ref().is_some_and(|job| job.input == expected);
                app.busy = None;
            }
            app.dismiss();
            app.switch(View::Home);
            (summary, frozen, actions, dispatched)
        };

        let root = std::env::temp_dir().join(format!("QingDock-SelectionWs-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let old_config = std::mem::replace(&mut self.config, root.join("config.json"));
        let old_exe = std::mem::replace(&mut self.exe, root.clone());
        let old_revision = self.config_revision.take();
        let old_settings = std::mem::take(&mut self.settings);
        let old_registry = std::mem::take(&mut self.registry);
        let old_log = std::mem::take(&mut self.log);
        let old_process = self.process_output.take();

        let result = unsafe {
            let mut win_handle = null_mut();
            let verdict = (|| -> Option<bool> {
                std::fs::write(&self.config, r#"{
                    "LauncherHotkey":"Ctrl+Alt+Shift+F20","SelectionHotkey":"Ctrl+Alt+Shift+F21",
                    "MouseSideButton":"Off","AutoTranslate":false,"ClipboardFallback":false,"PanelGrid":false,
                    "Providers":[{"Id":"local","Url":"http://127.0.0.1:1/v1/chat/completions","Model":"fixture"}],
                    "Presets":[{"Name":"Whitespace Preset","Keyword":"wsp","Provider":"local"}],
                    "Shortcuts":[{"Name":"Whitespace Fixture","Keyword":"wsfix","Path":"fixture.exe","UseInput":true,"Confirm":false}]
                }"#).ok()?;
                std::fs::write(root.join("fixture.exe"), b"not an executable").ok()?;
                let revision = ConfigRevision::read(&self.config).ok()?;
                self.settings = revision.settings().ok()?;
                self.config_revision = Some(revision);
                self.refresh_registry();

                // Path 1: the owned companion exposes WPF TextBox's real TextPattern.
                self.settings.clipboard_fallback = false;
                self.switch(View::Home);
                self.reveal();
                let foreground_before = GetForegroundWindow() == self.h;
                let grant_before = AllowSetForegroundWindow(fixture_pid) != 0;
                // The companion sets Ready on its own DispatcherTimer tick, not
                // merely on creating the HWND. Never send a command to a dead UI.
                let ready = self.pump_paste_test(800, |_| {
                    owned_source() && GetPropW(source, ready_key.as_ptr()) as usize == 1
                });
                Self::record_smoke(format_args!(
                    "selection fixture: transport=properties ready={ready} foreground_before={foreground_before} grant_before={grant_before}"
                ));
                let request = |app: &mut App, command: usize| {
                    let submitted = ready && owned_source()
                        && SetPropW(source, request_key.as_ptr(), command as *mut std::ffi::c_void) != 0;
                    let mut stage = 0;
                    // Ready only proves the dispatcher is pumping. The first
                    // command also initializes the WPF window, focus and edit.
                    let ack_budget_ms = if command == 1 { 3000 } else { 1200 };
                    let ack_started = std::time::Instant::now();
                    let acknowledged = submitted && app.pump_paste_test(ack_budget_ms, |_| {
                        if !owned_source() { return false; }
                        let reply = GetPropW(source, reply_key.as_ptr()) as usize;
                        if reply / 16 != command { return false; }
                        stage = reply % 16;
                        true
                    });
                    Self::record_smoke(format_args!(
                        "selection fixture ACK: command={command} submitted={submitted} ack={acknowledged} stage={stage} elapsed_ms={} budget_ms={ack_budget_ms}",
                        ack_started.elapsed().as_millis()
                    ));
                    (submitted, acknowledged, stage)
                };
                let direct = |app: &mut App, case: &str, command: usize, range: (usize, usize)| {
                    let grant = ready && owned_source() && AllowSetForegroundWindow(fixture_pid) != 0;
                    let (submitted, acknowledged, stage) = request(app, command);
                    let selected = acknowledged && stage == 1;
                    let launcher = app.h;
                    let sample_focus = || {
                        let owned = owned_source();
                        let foreground = GetForegroundWindow();
                        let foreground_kind = if foreground == source { "source" }
                            else if foreground == launcher { "launcher" }
                            else if foreground.is_null() { "none" }
                            else { "other" };
                        let mut info: GUITHREADINFO = std::mem::zeroed();
                        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                        let source_thread = if owned { GetWindowThreadProcessId(source, null_mut()) } else { 0 };
                        let hwnd = if source_thread != 0 && GetGUIThreadInfo(source_thread, &mut info) != 0 {
                            info.hwndFocus
                        } else { null_mut() };
                        let mut process = 0;
                        let focus_kind = if hwnd.is_null() { "none" }
                            else if hwnd == source { "root" }
                            else if GetWindowThreadProcessId(hwnd, &mut process) != 0
                                && process == fixture_pid && GetAncestor(hwnd, GA_ROOT) == source
                                && IsChild(source, hwnd) != 0
                            { "owned_child" } else { "other" };
                        let verified = owned && foreground == source
                            && matches!(focus_kind, "root" | "owned_child")
                            && native::focused_window(source) == hwnd;
                        (foreground_kind, focus_kind, if verified { hwnd as usize } else { 0 })
                    };
                    // Acknowledge the TextBox's logical selection separately
                    // from the actual foreground. Only the current foreground
                    // launcher may offer a one-time handoff to its visible fixture.
                    let handoff = selected && owned_source() && GetForegroundWindow() == launcher
                        && IsWindowVisible(source) != 0 && SetForegroundWindow(source) != 0;
                    let mut expected_focus = 0;
                    let focused = selected && app.pump_paste_test(500, |_| {
                        expected_focus = sample_focus().2;
                        expected_focus != 0
                    });
                    let (foreground_before, focus_before, _) = sample_focus();
                    let mut started = false;
                    let settled = focused && !app.settings.clipboard_fallback
                        && mouse::smoke_hold(app.h, source).is_ok_and(|_hold| {
                            app.pump_mouse_fixture_until(2500, |app, msg| {
                                if msg.hwnd == app.h && msg.message == mouse::CAPTURE
                                    && msg.wParam == source as usize
                                {
                                    started = app.selection_read.as_ref().is_some_and(|r|
                                        r.origin.window == source as usize && r.origin.process == fixture_pid
                                        && r.focused == expected_focus
                                        && r.passive && !r.cancel.load(Ordering::Acquire));
                                }
                                started
                            })
                        });
                    let (foreground_after, focus_after, actual_focus) = sample_focus();
                    let bound = settled && app.pick_is_passive()
                        && app.pick_origin.and_then(PickOrigin::target) == Some(source)
                        && expected_focus != 0 && actual_focus == expected_focus;
                    let outcome = match app.selection_error.as_deref() {
                        _ if !settled => "not_captured",
                        None if app.selection_input.is_empty() => "empty",
                        None => "text",
                        Some("没有可读选区。") => "unreadable",
                        Some("上次选区读取尚未结束。") => "busy",
                        Some(_) => "error",
                    };
                    App::record_smoke(format_args!(
                        "selection direct: case={case} focused={focused} range={range:?} started={started} settled={settled} bound={bound} outcome={outcome} provider=wpf selected={selected} stage={stage} submitted={submitted} ack={acknowledged} grant={grant} handoff={handoff} foreground_before={foreground_before} native_focus_before={focus_before} foreground_after={foreground_after} native_focus_after={focus_after}"
                    ));
                    (bound && app.selection_error.is_none(), expected_focus)
                };
                let code_len = INDENTED.encode_utf16().count();
                let blank_len = BLANK.encode_utf16().count();
                let seq = GetClipboardSequenceNumber();
                let (uia_cap, code_focus) = direct(self, "code", 1, (0, code_len));
                let uia_no_clip = GetClipboardSequenceNumber() == seq;
                let uia_len = if uia_cap { self.selection_input.len() } else { 0 };
                if code_focus != 0 && (!uia_cap || self.selection_input != INDENTED) {
                    // Inspect only capabilities on the same owned control, never text.
                    // A successful diagnostic is not a substitute for capture.
                    let source_id = source as usize;
                    let (tx, rx) = mpsc::channel();
                    let _ = thread::Builder::new().name("smoke-uia-probe".into()).spawn(move || {
                        let _ = tx.send(native::smoke_edit_capabilities(source_id, fixture_pid, code_focus));
                    });
                    let mut stage = None;
                    self.pump_paste_test(900, |_| {
                        stage = rx.try_recv().ok();
                        stage.is_some()
                    });
                    Self::record_smoke(format_args!("selection direct probe: {stage:?}"));
                }
                let (uia_sum, uia_frz, uia_act, uia_dsp) = if uia_cap {
                    verify_dispatch(self, INDENTED)
                } else {
                    self.dismiss();
                    self.switch(View::Home);
                    (false, false, false, false)
                };

                // UIA caret (empty) and pure whitespace stay on quick menu with zero clipboard use.
                let seq = GetClipboardSequenceNumber();
                let uia_caret = direct(self, "caret", 2, (0, 0)).0
                    && is_empty_panel(self) && GetClipboardSequenceNumber() == seq;
                self.dismiss();
                self.switch(View::Home);

                let seq = GetClipboardSequenceNumber();
                let uia_blank = direct(self, "blank", 3, (code_len, code_len + blank_len)).0
                    && is_empty_panel(self) && GetClipboardSequenceNumber() == seq;
                self.dismiss();
                self.switch(View::Home);
                let (hide_submitted, hide_ack, hide_stage) = request(self, 4);
                let hidden = hide_ack && hide_stage == 1 && owned_source() && IsWindowVisible(source) == 0;
                Self::record_smoke(format_args!(
                    "selection fixture: hide_submitted={hide_submitted} hide_ack={hide_ack} hide_stage={hide_stage} hidden={hidden}"
                ));

                // Path 2: Genuine WM_COPY fallback with UIA stalled (hosted CI, non-destructive).
                let (win, edit) = multiline_fixture(INDENTED)?;
                win_handle = win;
                let seeded = get(edit) == INDENTED;
                let fallback = if seeded && focus_edit(win, edit, true) {
                    if let Some((cap_res, cap_seq, cap_restored)) = native::smoke_stalled_fallback_capture(win, self.h) {
                        let cap_exact = cap_res.as_ref().is_ok_and(|v| v.as_deref() == Some(INDENTED));
                        let (mut fb_sum, mut fb_frz, mut fb_act, mut fb_dsp) = (false, false, false, false);
                        if let Ok(Some(captured)) = cap_res {
                            if focus_edit(win, edit, true) {
                                self.pump_paste_test(10, |_| false);
                                if let Some(origin) = PickOrigin::read(win) {
                                    self.finish_capture(Ok(Some(captured)), HostInput::None, None, Vec::new(), Some((origin, true)));
                                    (fb_sum, fb_frz, fb_act, fb_dsp) = verify_dispatch(self, INDENTED);
                                }
                            }
                        }
                        set(edit, BLANK);
                        let (blank_ok, blank_seq, blank_restored) = if focus_edit(win, edit, true) {
                            native::smoke_stalled_fallback_capture(win, self.h).map_or((false, false, false), |(res, seq_chg, rest)| {
                                let ui = res.as_ref().is_ok_and(Option::is_none) && {
                                    self.pump_paste_test(10, |_| false);
                                    PickOrigin::read(win).is_some_and(|origin| {
                                        self.finish_capture(res, HostInput::None, None, Vec::new(), Some((origin, true)));
                                        let empty = is_empty_panel(self);
                                        self.dismiss();
                                        self.switch(View::Home);
                                        empty
                                    })
                                };
                                (ui, seq_chg, rest)
                            })
                        } else { (false, false, false) };
                        Self::record_smoke(format_args!(
                            "selection whitespace fallback: exact={cap_exact} seq={cap_seq} restored={cap_restored} sum={fb_sum} frz={fb_frz} act={fb_act} dsp={fb_dsp} blank={blank_ok} blank_seq={blank_seq} blank_restored={blank_restored}"
                        ));
                        cap_exact && cap_seq && cap_restored && fb_sum && fb_frz && fb_act && fb_dsp
                            && blank_ok && blank_seq && blank_restored
                    } else {
                        Self::record_smoke(format_args!("selection whitespace fallback: skipped hosted=true"));
                        false
                    }
                } else { false };

                Self::record_smoke(format_args!(
                    "selection whitespace UIA: seeded={seeded} cap={uia_cap} no_clip={uia_no_clip} len={uia_len} sum={uia_sum} frz={uia_frz} act={uia_act} dsp={uia_dsp} caret={uia_caret} blank={uia_blank} fallback={fallback}"
                ));
                Some(seeded && uia_cap && uia_no_clip && uia_sum && uia_frz && uia_act && uia_dsp
                    && uia_caret && uia_blank && hidden && fallback)
            })();
            if !win_handle.is_null() { DestroyWindow(win_handle); }
            verdict == Some(true)
        };

        SHORTCUT_HISTORY_SMOKE.set(false);
        self.busy = None;
        self.dismiss();
        self.config = old_config;
        self.exe = old_exe;
        self.config_revision = old_revision;
        self.settings = old_settings;
        self.registry = old_registry;
        self.log = old_log;
        self.process_output = old_process;
        let _ = std::fs::remove_dir_all(&root);
        self.switch(View::Home);
        self.reveal();
        result
    }

    fn pick_exit_is_clean(&self) -> bool {
        (unsafe {
            IsWindowVisible(self.h) == 0
                && GetWindowLongW(self.h, GWL_EXSTYLE) as u32 & (WS_EX_TOPMOST | WS_EX_NOACTIVATE) == 0
        }) && self.panel_fallback_source == 0 && !mouse::smoke_panel_press(self.h, (0, 0))
    }

    fn exercise_cross_process_outside_click(&mut self) -> bool {
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        use std::{process::Command, time::Instant};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
            MOUSEINPUT, VK_LBUTTON, VK_RBUTTON,
        };

        fn request(source: HWND, message: u32, value: usize) -> Option<usize> {
            let mut result = 0;
            let sent = unsafe { SendMessageTimeoutW(source, message, value, 0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 250, &mut result) };
            (sent != 0).then_some(result)
        }

        fn mouse_input(flags: u32) -> INPUT {
            INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT {
                dwFlags: flags, ..MOUSEINPUT::default()
            } } }
        }

        let Ok(exe) = std::env::current_exe().map(|exe| exe.with_file_name("examples/panel-source.exe"))
            else { return false; };
        let host_pid = std::process::id();
        let title = format!("QingDock outside-click fixture {host_pid}");
        self.switch(View::Home);
        self.reveal();
        let mut child = match Command::new(exe).arg(&title).spawn() {
            Ok(child) => child,
            Err(error) => {
                Self::record_smoke(format_args!("mouse outside-click: fixture launch failed: {error}"));
                return false;
            }
        };
        let class = wide("QingDockOutsideClickFixture");
        let title = wide(&title);
        let saved_translation = self.settings.auto_translate;
        self.settings.auto_translate = false;
        let mut original_cursor = POINT::default();
        if unsafe { GetCursorPos(&mut original_cursor) } == 0 {
            let _ = child.kill();
            let _ = child.wait();
            self.settings.auto_translate = saved_translation;
            return false;
        }
        let mut moved_cursor = false;
        let mut click_owned_button = |source: HWND, button: HWND, click: POINT| {
            let over_fixture = || unsafe {
                GetForegroundWindow() == source && WindowFromPoint(click) == button
            };
            if !over_fixture() || unsafe {
                GetSystemMetrics(SM_SWAPBUTTON) != 0 || GetAsyncKeyState(VK_LBUTTON as i32) < 0
                    || GetAsyncKeyState(VK_RBUTTON as i32) < 0
            } {
                return Err("unsafe fixture click geometry or input state");
            }
            moved_cursor |= unsafe { SetCursorPos(click.x, click.y) } != 0;
            let mut current = POINT::default();
            if unsafe { GetCursorPos(&mut current) } == 0
                || (current.x, current.y) != (click.x, click.y) || !over_fixture()
            {
                return Err("cursor did not reach the owned fixture button");
            }
            let input = [mouse_input(MOUSEEVENTF_LEFTDOWN), mouse_input(MOUSEEVENTF_LEFTUP)];
            let started = Instant::now();
            let count = unsafe { SendInput(2, input.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
            if count == 1 {
                unsafe { SendInput(1, &input[1], std::mem::size_of::<INPUT>() as i32); }
            }
            if count != 2 { return Err("fixture SendInput rejected"); }
            Ok(started)
        };
        let mut hook_installed = false;
        let result = (|| -> Result<(), &'static str> {
            let mut source = null_mut();
            let belongs_to_fixture = |window: HWND| unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid) != 0 && pid == child.id()
            };
            if !self.pump_paste_test(2200, |_| unsafe {
                source = FindWindowW(class.as_ptr(), title.as_ptr());
                belongs_to_fixture(source) && IsWindowVisible(source) != 0
            }) {
                return Err("fixture window unavailable");
            }
            // Explicitly grant foreground rights in both directions so the smoke
            // does not depend on Windows declining the old attempt to activate.
            unsafe { AllowSetForegroundWindow(child.id()); }
            let focus_source = |app: &mut Self, select_all: bool| {
                let expected = if select_all { 2 } else { 1 };
                (unsafe { PostMessageW(source, WM_APP + 1, host_pid as usize, isize::from(select_all)) != 0 })
                    && app.pump_paste_test(650, |_| unsafe { GetForegroundWindow() == source }
                        && request(source, WM_APP + 3, 0) == Some(expected))
            };
            if !focus_source(self, true) {
                return Err("fixture did not obtain foreground and grant activation rights");
            }
            let before = request(source, WM_APP + 2, 0).ok_or("counter unavailable")?;
            let button = unsafe { GetDlgItem(source, 2) };
            let mut bounds = RECT::default();
            if !belongs_to_fixture(button) || unsafe { GetWindowRect(button, &mut bounds) } == 0 {
                return Err("fixture button unavailable");
            }
            let click = POINT { x: (bounds.left + bounds.right) / 2, y: (bounds.top + bounds.bottom) / 2 };
            // Real hold timer and capture dispatch, without a physical XButton.
            // The single production hook sees the subsequent primary click.
            mouse::configure(self.h, "Back", 230, false)?;
            hook_installed = true;
            let hold = mouse::smoke_hold_at(self.h, source, Some((bounds.right + 26, bounds.top)))?;
            let visible = self.pump_mouse_fixture(2200);
            drop(hold);
            if !visible || !self.pick_is_passive()
                || self.selection_input != "QingDock fixture selection 42"
                || unsafe { GetForegroundWindow() } != source || request(source, WM_APP + 2, 0) != Some(before)
            {
                return Err("mouse capture was unavailable or changed source focus");
            }

            if !belongs_to_fixture(button) {
                return Err("original button no longer belongs to fixture");
            }
            let started = click_owned_button(source, button, click)?;
            let hidden = self.pump_paste_test(700, |app| unsafe { IsWindowVisible(app.h) == 0 });
            let elapsed = started.elapsed().as_millis();
            // Drain a brief dwell to detect a duplicate real button notification.
            self.pump_paste_test(100, |_| false);
            let after = request(source, WM_APP + 2, 0);
            let kept_focus = unsafe { GetForegroundWindow() } == source;
            let once = before as u16 == 0 && after == Some(before + 1);
            Self::record_smoke(format_args!(
                "mouse outside-click: cross_process=true hidden={hidden} source_foreground={kept_focus} exactly_one_and_no_deactivation={once} dismiss_ms={elapsed} before={before} after={after:?}"
            ));
            let clean = self.pick_exit_is_clean();
            if !hidden || !kept_focus || !once || !clean {
                return Err("original click or dismissal missing");
            }

            Ok(())
        })();
        if let Err(reason) = result {
            Self::record_smoke(format_args!("mouse outside-click: {reason}"));
        }
        self.dismiss();
        if hook_installed { mouse::uninstall(); }
        if moved_cursor { unsafe { SetCursorPos(original_cursor.x, original_cursor.y); } }
        self.settings.auto_translate = saved_translation;
        let _ = child.kill();
        let _ = child.wait();
        self.switch(View::Home);
        self.reveal();
        result.is_ok()
    }

    fn pump_paste_test(&mut self, max_ms: u64, mut done: impl FnMut(&Self) -> bool) -> bool {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(max_ms);
        loop {
            unsafe {
                let mut message: MSG = std::mem::zeroed();
                while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    self.dispatch_native_message(&message);
                }
            }
            if done(self) { return true; }
            if std::time::Instant::now() >= until { return false; }
            thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn wait_paste_owner(&mut self, fixture: &mut crate::slow_clipboard_fixture::Fixture) -> bool {
        let mut error = None;
        let ready = self.pump_paste_test(2000, |_| match fixture.ready() {
            Ok(ready) => ready,
            Err(reason) => { error = Some(reason); true }
        });
        if let Some(reason) = error { Self::record_smoke(format_args!("async paste fixture owner: {reason}")); }
        if !ready { Self::record_smoke(format_args!("async paste fixture owner did not become ready")); }
        ready && error.is_none()
    }

    fn exercise_delayed_launcher_paste(&mut self) -> bool {
        use crate::slow_clipboard_fixture;
        let mut first = match slow_clipboard_fixture::start("旧内容 🦊") {
            Ok(Some(fixture)) => fixture,
            Ok(None) => {
                Self::record_smoke(format_args!("async paste: clipboard fixture disabled outside hosted CI"));
                return true;
            }
            Err(error) => {
                Self::record_smoke(format_args!("async paste fixture startup: {error}"));
                return false;
            }
        };
        self.switch(View::Home);
        self.reveal();
        set(self.search, "等待");
        if !self.wait_paste_owner(&mut first) { return false; }
        unsafe { PostMessageW(self.search, WM_PASTE, 0, 0); }
        let responsive = self.pump_paste_test(800, |s| s.paste_busy);
        let wait = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        let asked_owner = loop {
            self.pump_paste_test(50, |_| true);
            if first.requested() { break true; }
            if std::time::Instant::now() >= wait { break false; }
            thread::sleep(std::time::Duration::from_millis(10));
        };
        unsafe { PostMessageW(self.search, WM_KEYDOWN, VK_ESCAPE as usize, 0); }
        let escaped = asked_owner && self.pump_paste_test(800, |s| unsafe { IsWindowVisible(s.h) } == 0)
            && self.paste_busy;
        self.reveal();
        set(self.search, "保留新输入");
        first.release();
        let rejected = self.pump_paste_test(2200, |s| !s.paste_busy) && get(self.search) == "保留新输入";
        let first_clean = first.finish();

        let mut next = match slow_clipboard_fixture::start("Fox 🦊") {
            Ok(Some(fixture)) => fixture,
            Err(error) => {
                Self::record_smoke(format_args!("async paste second fixture startup: {error}"));
                return false;
            }
            _ => return false,
        };
        set(self.search, "a旧b");
        send(self.search, EM_SETSEL, 1, 2);
        if !self.wait_paste_owner(&mut next) { return false; }
        unsafe { PostMessageW(self.search, WM_PASTE, 0, 0); }
        let started = self.pump_paste_test(800, |s| s.paste_busy);
        next.release();
        let completed = self.pump_paste_test(2200, |s| !s.paste_busy);
        let replaced = get(self.search) == "aFox 🦊b";
        send(self.search, WM_UNDO, 0, 0);
        let undo = get(self.search) == "a旧b";
        let next_clean = next.finish();
        Self::record_smoke(format_args!(
            "async paste: busy={responsive} owner={asked_owner} esc={escaped} stale_rejected={rejected} started={started} completed={completed} replaced={replaced} undo={undo} cleanup={}",
            first_clean && next_clean
        ));
        responsive && asked_owner && escaped && rejected && first_clean && started && completed
            && replaced && undo && next_clean
    }

    fn exercise_native_launcher_object_paste(&mut self) -> bool {
        use crate::{host_input::ImageFormat, slow_clipboard_fixture};
        const CF_DIB: u32 = 8;
        const CF_UNICODETEXT: u32 = 13;
        const CF_HDROP: u32 = 15;

        if !self.test || self.view != View::Home || self.busy.is_some()
            || self.launcher_object.kind() != InputKind::None
        {
            return false;
        }
        let paste = |app: &mut Self, format, bytes| {
            // start_data gates clipboard writes and keeps the existing delayed
            // rendering protocol and owner-only cleanup.
            let mut fixture = match slow_clipboard_fixture::start_data(format, bytes) {
                Ok(Some(fixture)) => fixture,
                result => {
                    Self::record_smoke(format_args!(
                        "object paste fixture: format={format} owner_start_error={}",
                        result.err().unwrap_or("not on hosted CI")
                    ));
                    return false;
                }
            };
            let posted = app.wait_paste_owner(&mut fixture) && fixture.owns_clipboard()
                && unsafe { PostMessageW(app.search, WM_PASTE, 0, 0) != 0 };
            let started = posted && app.pump_paste_test(800, |app| app.paste_busy);
            fixture.release();
            let completed = started && app.pump_paste_test(2200, |app| !app.paste_busy);
            let rendered = fixture.requested();
            let still_owned = fixture.owns_clipboard();
            let cleaned = fixture.finish();
            Self::record_smoke(format_args!(
                "object paste receipt: format={format} posted={posted} started={started} completed={completed} rendered={rendered} owned={still_owned} cleanup={cleaned}"
            ));
            posted && started && completed && rendered && still_owned && cleaned
        };
        let actions = |app: &Self, kind: InputKind, ids: &[&str]| {
            app.items.len() == ids.len() && ids.iter().all(|id| {
                app.items.iter().any(|(_, action)| matches!(action, Action::Registered(hit)
                    if hit.id.as_str() == *id && hit.input_kind == kind
                        && hit.surface == Surface::Launcher && hit.input.is_empty()))
            })
        };

        // Packed 3×2 BI_RGB, one plane, 24-bit pixels padded to 12 bytes per row.
        let mut dib = vec![0; 64];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&3i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib[20..24].copy_from_slice(&24u32.to_le_bytes());
        dib[40..].fill(0x55);

        let paths = [r"C:\QingDock-fixture\资料 一.txt", r"C:\QingDock-fixture\带点目录.png"];
        let expected_paths = paths.map(PathBuf::from);
        let mut dropfiles = vec![0; 20];
        dropfiles[..4].copy_from_slice(&20u32.to_le_bytes()); // pFiles
        dropfiles[16..20].copy_from_slice(&1u32.to_le_bytes()); // fWide
        for path in paths {
            dropfiles.extend(path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        dropfiles.extend([0, 0]);

        let draft = get_units(self.search);
        let draft_range = self.search_selection();
        let search_rows = self.items.clone();
        let search_layout = self.results.mode();
        let previous_job = self.next;
        let previous_log = self.log.clone();
        let search_ready = unsafe { GetFocus() == self.search && GetForegroundWindow() == self.h }
            && !draft.is_empty() && draft_range.0 < draft_range.1 && !search_rows.is_empty()
            && search_rows.iter().all(|(_, action)| matches!(action, Action::App(_)))
            && self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty);
        let image_received = search_ready && paste(self, CF_DIB, dib);
        let image_metadata = self.launcher_object.as_image().is_some_and(|image| {
            (image.width(), image.height(), image.format()) == (3, 2, ImageFormat::Dib)
        });
        let image_thumbnail = INLINE_THUMBNAIL.with(|stored| {
            stored.borrow().as_ref().is_some_and(|thumb| (thumb.width, thumb.height) == (3, 2))
        });
        let image_actions = actions(self, InputKind::Image, &["core/object/image", "core/object/copy-size"]);
        let image = image_received && image_metadata && image_thumbnail && image_actions;
        let image_rows = self.items.len();
        Self::record_smoke(format_args!(
            "combined home image: received={image_received} metadata={image_metadata} thumbnail={image_thumbnail} actions={image_actions} rows={image_rows}"
        ));
        let filtered = image && paste(self, CF_UNICODETEXT,
            wide("复制").into_iter().flat_map(u16::to_le_bytes).collect())
            && self.launcher_object.kind() == InputKind::Image && get(self.search) == "复制"
            && self.selected_row() == -1 && actions(self, InputKind::Image, &["core/object/copy-size"]);
        if filtered { send(self.search, WM_UNDO, 0, 0); }
        let undo_filter = filtered && self.pump_paste_test(800, |app| app.items.len() == 2)
            && get(self.search).is_empty() && self.launcher_object.kind() == InputKind::Image;
        if undo_filter { set(self.search, "不会命中的夹具"); }
        let no_filter_match = undo_filter && self.pump_paste_test(800, |app| app.items.is_empty())
            && get(self.home_empty) == "没有符合筛选条件的动作"
            && self.launcher_object.kind() == InputKind::Image;
        Self::record_smoke(format_args!(
            "object action filter: pasted={filtered} undo={undo_filter} no_match={no_filter_match}"
        ));
        let files = no_filter_match && paste(self, CF_HDROP, dropfiles)
            && get(self.search).is_empty() && send(self.search, EM_CANUNDO, 0, 0) == 0
            && self.launcher_object.as_files() == Some(expected_paths.as_slice())
            && INLINE_THUMBNAIL.with(|stored| stored.borrow().is_none())
            && actions(self, InputKind::FileList, &[
                "core/object/files", "core/object/copy-paths", "core/object/copy-names",
            ]);
        // Enter is allowed only for this built-in, which displays paths without opening them.
        let details_selected = files && self.items.get(self.selected_row() as usize)
            .is_some_and(|(_, action)| matches!(action, Action::Registered(hit)
                if hit.id == "core/object/files" && matches!(hit.run, Run::ObjectDetails)));
        let details = details_selected && unsafe {
            GetFocus() == self.search && PostMessageW(self.search, WM_KEYDOWN, VK_RETURN as usize, 1) != 0
        } && self.pump_paste_test(800, |app| app.view == View::Log)
            && get(self.text).lines().eq(paths);
        let returned = details && unsafe { PostMessageW(self.nav[0], BM_CLICK, 0, 0) != 0 }
            && self.pump_paste_test(800, |app| app.view == View::Home)
            && self.launcher_object.as_files() == Some(expected_paths.as_slice())
            && self.results.mode() == search_layout && unsafe { GetFocus() == self.search };
        let escape = returned && unsafe { PostMessageW(self.search, WM_KEYDOWN, VK_ESCAPE as usize, 0) != 0 };
        let restored = escape && self.pump_paste_test(800, |app| app.launcher_object.kind() == InputKind::None)
            && self.view == View::Home && unsafe { IsWindowVisible(self.h) != 0 && GetFocus() == self.search }
            && get_units(self.search) == draft && self.search_selection() == draft_range;
        let search_resumed = restored && self.results.mode() == search_layout
            && self.settings.result_layout == search_layout && self.items.len() == search_rows.len()
            && self.items.iter().zip(&search_rows).all(|((name, action), (old_name, old_action))| {
                name == old_name && action.same_target(old_action)
            });
        let no_launch = self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty)
            && self.next == previous_job && self.busy.is_none()
            && !self.object_copy_busy && !self.local_reveal_busy;
        if self.view != View::Home { self.switch(View::Home); }
        self.restore_launcher_draft();
        self.log = previous_log;
        Self::record_smoke(format_args!(
            "combined home: query={search_ready} image={image} filter={filtered} filter_undo={undo_filter} filter_no_match={no_filter_match} files={files} details_selected={details_selected} details={details} returned={returned} escaped={escape} restored={restored} search_resumed={search_resumed} no_launch={no_launch}"
        ));
        search_ready && image && files && details && returned && restored && search_resumed && no_launch
    }

    fn exercise_panel_execution(&mut self) -> bool {
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none() { return true; }
        use serde_json::json;
        fn reply(app: &mut App, choice: i32, invalidate: bool, tick: u32) -> Option<bool> {
            OWNED_ACTION_SMOKE.set(Some(OwnedActionSmokeDialog { title: "example.panel-paste", choice, invalidate, replied: false }));
            let timer = unsafe { SetTimer(app.h, OWNED_ACTION_SMOKE_TIMER, 20, Some(answer_owned_smoke_dialog)) };
            if timer != 0 {
                if let Some(row) = app.row_bounds(app.selected_row() as usize) {
                    let point = (row.left + 15, (row.top + row.bottom) / 2);
                    app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, tick);
                    app.send_pick_mouse_fixture(WM_LBUTTONUP, point, tick.wrapping_add(10));
                }
                unsafe { KillTimer(app.h, OWNED_ACTION_SMOKE_TIMER); }
            }
            let answered = OWNED_ACTION_SMOKE.take().is_some_and(|fixture| fixture.replied);
            answered.then_some(app.busy.is_some())
        }

        let root = std::env::temp_dir().join(format!("QingDock-SelectionSmoke-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let exe = std::mem::replace(&mut self.exe, root.clone());
        let registry = std::mem::take(&mut self.registry);
        let result = (|| -> Option<bool> {
            let folder = root.join("plugins/panel-paste");
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::copy(exe.join("examples/panel-input-probe.exe"), folder.join("probe.exe")).ok()?;
            let manifest = r#"{
                "ApiVersion":1,"Id":"example.panel-paste","Name":"Selection fixture","Version":"1",
                "Actions":[{"Id":"probe","Title":"Object probe","Surfaces":["Launcher","Selection"],
                    "Match":[{"Kind":"Files"}],"Run":{"Kind":"Process","Path":"probe.exe"}}]
            }"#;
            let manifest_path = folder.join("plugin.json");
            std::fs::write(&manifest_path, manifest).ok()?;
            native::save_plugin_state(&root, r#"{"example.panel-paste":true}"#).ok()?;
            self.refresh_registry();
            let report = folder.join("received.json");
            let oversized = format!(r"C:\QingDock-fixture\{}.txt", "x".repeat(120));
            let paths = [
                r"C:\QingDock-fixture\资料 一🦊.txt",
                oversized.as_str(),
                r"C:\QingDock-fixture\带点目录.png",
                "C:\\QingDock-fixture\\mix\u{202e}&case.txt",
                r"C:\QingDock-fixture\another.txt",
                r"C:\QingDock-fixture\hidden.txt",
            ];
            let files = HostInput::files(paths.map(PathBuf::from).into()).ok()?;
            let summon = |app: &mut Self| -> Option<()> {
                app.finish_capture(Ok(None), files.clone(), None,
                    vec![ShellItemKind::File, ShellItemKind::File, ShellItemKind::Folder,
                        ShellItemKind::File, ShellItemKind::File, ShellItemKind::File], None);
                let row = app.items.iter().position(|(_, action)|
                    matches!(action, Action::Registered(hit) if hit.id == "example.panel-paste/probe"))?;
                app.select_row(row);
                let message = MSG { hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
                app.dispatch_native_message(&message);
                Some(())
            };
            // Independent scenarios reuse a row coordinate. Space the fixture
            // message timestamps beyond the desktop double-click interval.
            let interval = unsafe { GetDoubleClickTime() }.saturating_add(20);
            let mut tick: u32 = 9400;
            let mut click = |app: &mut Self, choice, invalidate| {
                tick = tick.wrapping_add(interval);
                reply(app, choice, invalidate, tick)
            };
            summon(self)?;
            FILE_SCOPE_SMOKE.set(Some((false, false)));
            let cancelled = click(self, IDCANCEL, false) == Some(false) && self.busy.is_none() && !report.exists();
            let (scope_exact, default_cancel) = FILE_SCOPE_SMOKE.take()?;
            summon(self)?;
            let stale = click(self, IDOK, true) == Some(false) && self.busy.is_none() && !report.exists();
            summon(self)?;
            native::save_plugin_state(&root, "{}").ok()?;
            let revoked = click(self, IDOK, false) == Some(false) && self.busy.is_none() && !report.exists();
            native::save_plugin_state(&root, r#"{"example.panel-paste":true}"#).ok()?;
            summon(self)?;
            // Leave the cached candidate in place and revoke only its on-disk rule.
            std::fs::write(&manifest_path, manifest.replace(r#""Kind":"Files""#, r#""Kind":"Image""#)).ok()?;
            let rule_changed = click(self, IDOK, false) == Some(false) && self.busy.is_none() && !report.exists();
            std::fs::write(&manifest_path, manifest).ok()?;
            summon(self)?;
            let launched = click(self, IDOK, false) == Some(true)
                && self.pump_paste_test(2200, |app| app.busy.is_none());
            let received = std::fs::read(report).ok()
                .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok());
            let payload = received == Some(json!({"ApiVersion":1,"Action":"probe","Surface":"Selection",
                "Text":"","Input":{"Kind":"FileList","Paths":paths}}));
            Self::record_smoke(format_args!("selection process consent: cancel={cancelled} stale={stale} revoked={revoked} rule_changed={rule_changed} launched={launched} payload={payload}"));
            Self::record_smoke(format_args!("selection process disclosure: scope_exact={scope_exact} default_cancel={default_cancel}"));
            let home = self.exercise_launcher_object_consent(&root, &files).unwrap_or(false);
            Some(scope_exact && default_cancel && cancelled && stale && revoked && rule_changed && launched && payload && home)
        })();
        self.config = config;
        self.exe = exe;
        self.registry = registry;
        self.switch(View::Home);
        let _ = std::fs::remove_dir_all(root);
        result.unwrap_or(false)
    }

    // The Home checks use the real authorization boundary and a fake modal result.
    // The only action dispatched below is the built-in read-only details view.
    fn exercise_launcher_object_consent(&mut self, root: &Path, input: &HostInput) -> Option<bool> {
        let replacement = HostInput::files(vec![root.join("另一项.txt")]).ok()?;
        let hit = self.registry.query_input(Surface::Launcher, input, false).into_iter()
            .find(|hit| hit.id == "example.panel-paste/probe")?;
        self.switch(View::Home);
        self.reveal();
        let pump = |app: &mut Self| {
            app.dispatch_native_message(&MSG { hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } });
        };
        let restore_fixture = |app: &mut Self| {
            app.apply_launcher_object(input.clone(), None);
            pump(app);
        };
        restore_fixture(self);
        let eligible = matches!(self.authorize_launcher_object_action(&hit, input, || true), Ok(true));
        let cancelled = matches!(self.authorize_launcher_object_action(&hit, input, || false), Ok(false));
        let narrowed = self.authorize_launcher_object_action(&hit, input, || {
            set(self.search, "不会命中的夹具");
            true
        }).is_err();
        pump(self);
        let asked_hidden = Cell::new(false);
        let missing_target = self.items.is_empty() && &self.launcher_object == input
            && self.authorize_launcher_object_action(&hit, input, || {
                asked_hidden.set(true);
                false
            }).is_err() && !asked_hidden.get();
        restore_fixture(self);
        let replaced = self.authorize_launcher_object_action(&hit, input, || {
            enqueue(Event::Dropped(Some(replacement.clone())));
            true
        }).is_err();
        pump(self);
        let replaced = replaced && self.launcher_object == replacement;
        restore_fixture(self);
        let cleared = self.authorize_launcher_object_action(&hit, input, || {
            enqueue(Event::Command(NAV_CLEAR_INPUT, 0));
            true
        }).is_err();
        pump(self);
        let cleared = cleared && self.launcher_object.kind() == InputKind::None;
        restore_fixture(self);
        let wrote_state = Cell::new(false);
        let disabled = self.authorize_launcher_object_action(&hit, input, || {
            wrote_state.set(native::save_plugin_state(root, "{}").is_ok());
            wrote_state.get()
        }).is_err() && wrote_state.get();

        let click_details = |app: &mut Self| {
            let Some(row) = app.items.iter().position(|(_, action)|
                matches!(action, Action::Registered(hit) if matches!(hit.run, Run::ObjectDetails))
            ) else { return false; };
            app.select_row(row);
            let notice = NMITEMACTIVATE {
                hdr: NMHDR { hwndFrom: app.results.hwnd(), idFrom: RESULTS as usize, code: NM_DBLCLK },
                iItem: row as i32,
                ..unsafe { std::mem::zeroed() }
            };
            send(app.h, WM_NOTIFY, RESULTS as usize, &notice as *const NMITEMACTIVATE as isize);
            true
        };
        let clicked = click_details(self);
        set(self.search, "不会命中的夹具");
        pump(self);
        let filtered_click = clicked && self.view == View::Home && self.items.is_empty()
            && &self.launcher_object == input;
        restore_fixture(self);
        let clicked = click_details(self);
        self.apply_launcher_object(replacement.clone(), None);
        pump(self);
        let stale_click = clicked && self.view == View::Home && self.launcher_object == replacement;
        let clicked = stale_click && click_details(self);
        pump(self);
        let fresh_click = clicked && self.view == View::Log && self.log.contains("另一项.txt");
        self.switch(View::Home);
        self.restore_launcher_draft();
        pump(self);
        Self::record_smoke(format_args!(
            "home object authorization: eligible={eligible} cancel={cancelled} narrowed={narrowed} hidden_rejected={missing_target} filtered_click={filtered_click} replaced={replaced} cleared={cleared} disabled={disabled} stale_click={stale_click} fresh_click={fresh_click}"
        ));
        Some(eligible && cancelled && narrowed && missing_target && filtered_click
            && replaced && cleared && disabled && stale_click && fresh_click && self.busy.is_none())
    }

    fn exercise_native_object_copy(&mut self) -> bool {
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        let value = r"C:\QingDock-fixture\临时文件.txt";
        let Ok(files) = HostInput::files(vec![PathBuf::from(value)]) else { return false; };
        self.capture_done_object(files);
        let Some(row) = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(m)
            if matches!(m.run, Run::CopyObject(plugins::ObjectCopy::FilePaths)))) else { return false; };
        self.select_row(row);
        let starts = self.activate().is_ok();
        let completes = self.pump_paste_test(1500, |s| !s.object_copy_busy);
        let pasted = match host_clipboard::read_launcher_clipboard(host_clipboard::launcher_clipboard_sequence(), true) {
            Some(LauncherClipboard::Text(units)) => units == value.encode_utf16().collect::<Vec<_>>(),
            _ => false,
        };
        Self::record_smoke(format_args!("object copy: starts={starts}, completes={completes}, exact_path={pasted}"));
        self.switch(View::Home);
        let mixed = self.exercise_native_mixed_object_copy();
        let stems = !self.object_copy_busy && self.exercise_native_file_stems();
        let text = !self.object_copy_busy && self.exercise_native_selection_text_copy();
        starts && completes && pasted && mixed && stems && text
    }

    // Called from the isolated hosted clipboard fixture; no user clipboard or
    // other-app controls are inspected. The input below is an owned frozen value.
    fn exercise_native_selection_text_copy(&mut self) -> bool {
        use windows_sys::Win32::{
            System::DataExchange::GetClipboardOwner, UI::Controls::{LVIR_ICON, LVM_GETITEMRECT},
        };
        struct FixtureWindow(HWND);
        impl Drop for FixtureWindow {
            fn drop(&mut self) { unsafe { DestroyWindow(self.0); } }
        }
        const ORIGINAL: &str = "  原始选区🦊\r\n    第二行\n\t尾行  \r\n";
        const FRESH: &str = "\t新选区🦊 \n  结束\r\n";
        const LEGACY: &str = "  原工具栏🦊\n\t原始末行  \r\n";
        const KEYBOARD: &str = "  键盘进入🦊\r\n  LF\n";

        let source = unsafe { Self::smoke_dialog_window() };
        if source.is_null() { return false; }
        let owned = FixtureWindow(source);
        let Some(origin) = PickOrigin::read(source) else { return false; };
        let edit = unsafe { ctl(source, "Edit", "Owned text fixture", WS_VISIBLE | WS_TABSTOP, 0, 1) };
        if edit.is_null() || unsafe { MoveWindow(edit, 8, 8, 260, 30, 1) } == 0 { return false; }
        let Ok(history) = self.app_history.json() else { return false; };
        let next = self.next;
        let old_grid = std::mem::replace(&mut self.settings.panel_grid, true);
        let old_auto = std::mem::replace(&mut self.settings.auto_translate, false);
        let prior = (std::mem::take(&mut self.selection_input), self.selection_error.take(),
            std::mem::replace(&mut self.selection_object, HostInput::None), std::mem::take(&mut self.selection_item_kinds));
        unsafe {
            ShowWindow(source, SW_SHOW);
            SetForegroundWindow(source);
            SetFocus(edit);
        }
        let owns_focus = || unsafe { GetForegroundWindow() == source && GetFocus() == edit };
        let capture = |app: &mut Self, text: &str| {
            app.finish_capture(Ok(Some(text.to_owned())), HostInput::None, None, Vec::new(), Some((origin, true)));
        };
        let copy_row = |app: &Self| app.items.iter().position(|(_, action)| {
            matches!(action, Action::Registered(hit) if hit.id == plugins::COPY_SELECTION_TEXT
                && hit.surface == Surface::Selection && hit.input.is_empty() && hit.preview.is_none()
                && matches!(hit.run, Run::CopyObject(plugins::ObjectCopy::SelectedText)))
        });
        let clipboard_is = |app: &Self, sequence, expected: &str| {
            sequence != 0 && unsafe { GetClipboardOwner() == app.h }
                && matches!(host_clipboard::read_launcher_clipboard(sequence, true),
                    Some(LauncherClipboard::Text(units)) if units.iter().copied().eq(expected.encode_utf16()))
        };
        let remains_open = |app: &Self| app.view == View::Pick && unsafe { IsWindowVisible(app.h) != 0 };
        let mut tick = 24_000_u32;
        let gap = unsafe { GetDoubleClickTime() }.saturating_add(20);
        let mut click = |app: &mut Self| -> Option<bool> {
            app.pump_paste_test(100, |_| true);
            if !owns_focus() || app.pick_origin != Some(origin) || !app.pick_action_is_current() { return None; }
            let index = copy_row(app)?;
            let window = app.pick_grid.as_ref()?.window;
            let bounds = app.row_bounds(index)?;
            let mut client = RECT::default();
            let mut icon = RECT { left: LVIR_ICON as i32, ..RECT::default() };
            if unsafe { IsWindowVisible(window) == 0 || GetClientRect(window, &mut client) == 0 }
                || send(window, LVM_GETITEMRECT, index, &mut icon as *mut RECT as isize) == 0
            {
                return None;
            }
            let (left, top) = (icon.left.max(bounds.left).max(client.left), icon.top.max(bounds.top).max(client.top));
            let (right, bottom) = (icon.right.min(bounds.right).min(client.right), icon.bottom.min(bounds.bottom).min(client.bottom));
            if left >= right || top >= bottom { return None; }
            let point = (left + (right - left) / 2, top + (bottom - top) / 2);
            let lparam = ((point.1 as u16 as u32) << 16 | point.0 as u16 as u32) as i32 as isize;
            let hit = MSG { hwnd: window, message: WM_LBUTTONDOWN, lParam: lparam, ..unsafe { std::mem::zeroed() } };
            let key = RowKey { session: app.pick_session, generation: app.pick_generation, index };
            if !app.grid_owns_pointer(&hit) || app.pick_hit(&hit) != Some(key) { return None; }
            tick = tick.wrapping_add(gap);
            app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, tick);
            let armed = app.pick_click.is_pressed() && app.pick_hit(&hit) == Some(key) && owns_focus();
            app.send_pick_mouse_fixture(WM_LBUTTONUP, point, tick.wrapping_add(5));
            Some(armed && app.object_copy_busy && owns_focus())
        };
        let result = (|| -> Option<bool> {
            let before = host_clipboard::launcher_clipboard_sequence();
            capture(self, ORIGINAL);
            self.pump_paste_test(100, |_| true);
            let row = copy_row(self);
            let private = row.is_some() && self.items.iter().all(|(name, _)| !name.contains("原始选区"))
                && get(self.title) == format!("已选中 {} 个字符", ORIGINAL.chars().count())
                && unsafe { IsWindowVisible(self.edit) == 0 && IsWindowVisible(self.text) == 0 };
            let no_prewrite = host_clipboard::launcher_clipboard_sequence() == before;
            let copied = click(self) == Some(true) && self.pump_paste_test(1500, |app| !app.object_copy_busy);
            let sequence = host_clipboard::launcher_clipboard_sequence();
            let exact = copied && sequence != before && clipboard_is(self, sequence, ORIGINAL)
                && owns_focus() && remains_open(self);
            if !exact {
                Self::record_smoke(format_args!("panel text copy: private={private} no_prewrite={no_prewrite} exact={exact}"));
                return Some(false);
            }

            let (reached, arrival) = mpsc::channel();
            let (release, unblock) = mpsc::channel();
            let (rejected_as_stale, rejected) = mpsc::channel();
            OBJECT_COPY_SMOKE.with(|slot| *slot.borrow_mut() =
                Some(ObjectCopySmokeGate { reached, release: unblock, rejected_as_stale }));
            let start = click(self) == Some(true);
            let consumed = OBJECT_COPY_SMOKE.with(|slot| slot.borrow_mut().take().is_none());
            let at_commit = start && self.pump_paste_test(1500, |_| arrival.try_recv().is_ok());
            let session = self.pick_session;
            // Only replace the frozen selection; keep the same source and leave
            // the clipboard alone while the native commit lock is held.
            if at_commit { capture(self, FRESH); }
            let replaced = at_commit && self.pick_session != session && self.pick_origin == Some(origin) && owns_focus();
            let replacement_status = get(self.status);
            let released = release.send(()).is_ok();
            let settled = self.pump_paste_test(1500, |app| !app.object_copy_busy);
            let stale = consumed && replaced && released && settled && rejected.try_recv() == Ok(true)
                && host_clipboard::launcher_clipboard_sequence() == sequence
                && clipboard_is(self, sequence, ORIGINAL) && get(self.status) == replacement_status;
            let fresh = click(self) == Some(true) && self.pump_paste_test(1500, |app| !app.object_copy_busy)
                && clipboard_is(self, host_clipboard::launcher_clipboard_sequence(), FRESH) && owns_focus() && remains_open(self);

            self.settings.panel_grid = false;
            self.capture_done(Ok(KEYBOARD.into()));
            self.pump_paste_test(100, |_| true);
            let keyboard = if let Some(row) = copy_row(self).filter(|_| self.pick_grid.is_none()
                && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.list })
            {
                self.select_row(row);
                self.dispatch_native_message(&MSG {
                    hwnd: self.list, message: WM_KEYDOWN, wParam: VK_RETURN as usize, lParam: 1,
                    ..unsafe { std::mem::zeroed() }
                });
                self.object_copy_busy && self.pump_paste_test(1500, |app| !app.object_copy_busy)
                    && clipboard_is(self, host_clipboard::launcher_clipboard_sequence(), KEYBOARD) && remains_open(self)
            } else { false };

            self.capture_done(Ok(LEGACY.into()));
            let legacy = get(self.buttons[1]) == "复制选中文本" && unsafe {
                GetForegroundWindow() == self.h && IsWindowVisible(self.buttons[1]) != 0
                    && PostMessageW(self.buttons[1], BM_CLICK, 0, 0) != 0
            }
                && self.pump_paste_test(800, |app| app.object_copy_busy
                    || get(app.status) == "已复制到剪贴板。")
                && self.pump_paste_test(1500, |app| !app.object_copy_busy)
                && clipboard_is(self, host_clipboard::launcher_clipboard_sequence(), LEGACY) && remains_open(self);
            let no_recency_or_job = self.next == next && self.busy.is_none()
                && self.app_history.json().is_ok_and(|current| current == history);
            Self::record_smoke(format_args!(
                "panel text copy: private={private} no_prewrite={no_prewrite} exact={exact} reached={at_commit} stale={stale} fresh={fresh} keyboard={keyboard} footer={legacy} no_recency_or_job={no_recency_or_job}"
            ));
            Some(private && no_prewrite && exact && stale && fresh && keyboard && legacy && no_recency_or_job)
        })();
        self.dismiss();
        let drained = self.pump_paste_test(2200, |app| !app.object_copy_busy);
        self.switch(View::Home);
        drop(owned);
        (self.selection_input, self.selection_error, self.selection_object, self.selection_item_kinds) = prior;
        self.settings.auto_translate = old_auto;
        self.settings.panel_grid = old_grid;
        result == Some(true) && drained
    }

    // Called only by the hosted clipboard fixture above. No real files,
    // applications or external clipboard owners are inspected by this case.
    fn exercise_native_mixed_object_copy(&mut self) -> bool {
        use plugins::ObjectCopy::{FileNames, FilePaths, FileStems};
        use windows_sys::Win32::{
            System::DataExchange::GetClipboardOwner, UI::Controls::{LVIR_ICON, LVM_GETITEMRECT},
        };
        struct FixtureWindow(HWND);
        impl Drop for FixtureWindow {
            fn drop(&mut self) { unsafe { DestroyWindow(self.0); } }
        }
        let source = unsafe { Self::smoke_dialog_window() };
        if source.is_null() { return false; }
        let owned = FixtureWindow(source);
        let Some(origin) = PickOrigin::read(source) else { return false; };
        let edit = unsafe { ctl(source, "Edit", "Owned mixed selection", WS_VISIBLE | WS_TABSTOP, 0, 1) };
        if edit.is_null() || unsafe { MoveWindow(edit, 8, 8, 260, 30, 1) } == 0 { return false; }
        let Ok(history) = self.app_history.json() else { return false; };
        let next = self.next;
        let old_auto = std::mem::replace(&mut self.settings.auto_translate, false);
        // The real passive grid route consumes pointer messages without
        // forwarding them to the same-thread native child for activation.
        let old_grid = std::mem::replace(&mut self.settings.panel_grid, true);
        let prior = (std::mem::take(&mut self.selection_input), self.selection_error.take(),
            std::mem::replace(&mut self.selection_object, HostInput::None), std::mem::take(&mut self.selection_item_kinds));
        unsafe {
            ShowWindow(source, SW_SHOW);
            SetForegroundWindow(source);
            SetFocus(edit);
        }
        let source_kept = || unsafe { GetForegroundWindow() == source && GetFocus() == edit };
        let result = (|| -> Option<bool> {
            const ORIGINAL: [&str; 2] = [r"C:\QingDock-fixture\图 🦊.TXT", r"C:\QingDock-fixture\归档.png"];
            const REPLACEMENT: [&str; 2] = [r"C:\QingDock-fixture\替代 🦊.TXT", r"C:\QingDock-fixture\另一个.png"];
            let capture = |app: &mut Self, paths: [&str; 2]| -> Option<()> {
                let input = HostInput::files(paths.map(PathBuf::from).into()).ok()?;
                app.finish_capture(Ok(None), input, None, vec![ShellItemKind::File, ShellItemKind::Folder],
                    Some((origin, true)));
                Some(())
            };
            let row = |app: &Self, kind| app.items.iter().position(|(_, action)| {
                matches!(action, Action::Registered(hit) if hit.run == Run::CopyObject(kind))
            });
            let gap = unsafe { GetDoubleClickTime() }.saturating_add(20);
            let mut tick = 12_000_u32;
            let visible_point = |app: &Self, index| unsafe {
                let window = app.pick_grid.as_ref()?.window;
                let bounds = app.row_bounds(index)?;
                let mut client = RECT::default();
                let mut icon = RECT { left: LVIR_ICON as i32, ..RECT::default() };
                if GetParent(window) != app.h || IsWindowVisible(window) == 0
                    || GetClientRect(window, &mut client) == 0
                    || send(window, LVM_GETITEMRECT, index, &mut icon as *mut RECT as isize) == 0
                {
                    return None;
                }
                let (left, top) = (icon.left.max(bounds.left).max(client.left), icon.top.max(bounds.top).max(client.top));
                let (right, bottom) = (icon.right.min(bounds.right).min(client.right), icon.bottom.min(bounds.bottom).min(client.bottom));
                (left < right && top < bottom).then(|| (left + (right - left) / 2, top + (bottom - top) / 2))
            };
            let native_hit = |app: &Self, index, point: (i32, i32)| {
                let lparam = ((point.1 as u16 as u32) << 16 | point.0 as u16 as u32) as i32 as isize;
                let mouse = MSG { hwnd: app.active_results(), message: WM_LBUTTONDOWN,
                    lParam: lparam, ..unsafe { std::mem::zeroed() } };
                app.grid_owns_pointer(&mouse) && app.pick_hit(&mouse)
                    == Some(RowKey { session: app.pick_session, generation: app.pick_generation, index })
            };
            let mut click = |app: &mut Self, kind, phase: &str| {
                app.pump_paste_test(100, |_| true);
                let Some(index) = row(app, kind) else {
                    Self::record_smoke(format_args!("mixed object click: phase={phase} row_missing=true"));
                    return false;
                };
                let point = visible_point(app, index).filter(|&p| native_hit(app, index, p));
                let grouped = app.pick_grid.is_some();
                let before_source = source_kept();
                let current = app.pick_action_is_current() && app.pick_origin == Some(origin);
                let Some(point) = point.filter(|_| current && before_source && row(app, kind) == Some(index)) else {
                    Self::record_smoke(format_args!(
                        "mixed object click: phase={phase} row={index} grouped={grouped} hittable={} current={current} source={before_source}",
                        point.is_some()
                    ));
                    return false;
                };
                let (session, generation) = (app.pick_session, app.pick_generation);
                tick = tick.wrapping_add(gap);
                app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, tick);
                let armed = app.pick_click.is_pressed();
                let up_hit = native_hit(app, index, point);
                let same = app.pick_session == session && app.pick_generation == generation;
                let down_source = source_kept();
                app.send_pick_mouse_fixture(WM_LBUTTONUP, point, tick.wrapping_add(5));
                let started = app.object_copy_busy;
                if !started || !armed || !up_hit || !same || !down_source {
                    Self::record_smoke(format_args!(
                        "mixed object click: phase={phase} row={index} grouped={grouped} armed={armed} up_hit={up_hit} same={same} down_source={down_source} up_source={} current={} selected={} started={started} stale_status={}",
                        source_kept(), app.pick_action_is_current(), app.selected_row(),
                        get(app.status).contains("选区已改变")
                    ));
                }
                started && armed && up_hit && same && down_source
            };
            let clipboard_is = |app: &Self, sequence, expected: &str| {
                sequence != 0 && unsafe { GetClipboardOwner() == app.h }
                    && matches!(host_clipboard::read_launcher_clipboard(sequence, true),
                        Some(LauncherClipboard::Text(units)) if units.iter().copied().eq(expected.encode_utf16()))
            };

            capture(self, ORIGINAL)?;
            self.pump_paste_test(100, |_| true);
            let grouped = self.pick_grid.as_ref().is_some_and(|grid| unsafe { IsWindowVisible(grid.window) != 0 });
            let menu = grouped && source_kept() && self.pick_is_passive() && self.pick_origin == Some(origin)
                && self.pick_summary() == "已选中 2 项（1 个文件夹）"
                && row(self, FilePaths).is_some() && row(self, FileNames).is_some() && row(self, FileStems).is_none();
            let original = ORIGINAL.join("\r\n");
            let copied = click(self, FilePaths, "paths") && self.pump_paste_test(1500, |app| !app.object_copy_busy);
            let sequence = host_clipboard::launcher_clipboard_sequence();
            let paths_exact = copied && clipboard_is(self, sequence, &original) && source_kept();
            if !paths_exact {
                Self::record_smoke(format_args!("mixed object copy: grouped={grouped} menu={menu} paths_exact={paths_exact}"));
                return Some(false);
            }

            let (reached, arrival) = mpsc::channel();
            let (release, unblock) = mpsc::channel();
            let (rejected_as_stale, rejected) = mpsc::channel();
            OBJECT_COPY_SMOKE.with(|slot| *slot.borrow_mut() =
                Some(ObjectCopySmokeGate { reached, release: unblock, rejected_as_stale }));
            let start = click(self, FileNames, "revoked_names");
            let consumed = OBJECT_COPY_SMOKE.with(|slot| slot.borrow_mut().take().is_none());
            let at_commit = start && self.pump_paste_test(1500, |_| arrival.try_recv().is_ok());
            let session = self.pick_session;
            // Replace only the captured payload. While native clipboard is
            // locked do not access it or move focus; release even on failure.
            let replaced = at_commit && capture(self, REPLACEMENT).is_some()
                && self.pick_session != session && self.pick_origin == Some(origin) && source_kept();
            let replacement_status = get(self.status);
            let released = release.send(()).is_ok();
            let settled = self.pump_paste_test(1500, |app| !app.object_copy_busy);
            let stale_rejected = rejected.try_recv() == Ok(true);
            let unchanged = host_clipboard::launcher_clipboard_sequence() == sequence
                && clipboard_is(self, sequence, &original) && source_kept()
                && get(self.status) == replacement_status;
            let fresh = click(self, FileNames, "fresh_names") && self.pump_paste_test(1500, |app| !app.object_copy_busy);
            let names_exact = fresh && clipboard_is(self, host_clipboard::launcher_clipboard_sequence(),
                "替代 🦊.TXT\r\n另一个.png") && source_kept();
            let no_action = self.next == next && self.busy.is_none()
                && self.app_history.json().is_ok_and(|current| current == history);
            Self::record_smoke(format_args!(
                "mixed object copy: grouped={grouped} menu={menu} paths_exact={paths_exact} gate_consumed={consumed} at_commit={at_commit} replaced={replaced} released={released} settled={settled} stale_rejected={stale_rejected} unchanged={unchanged} names_exact={names_exact} no_action_or_recency={no_action}"
            ));
            Some(menu && paths_exact && consumed && at_commit && replaced && released && settled
                && stale_rejected && unchanged && names_exact && no_action)
        })();
        self.dismiss();
        // A real copy can have started even if a pointer assertion failed.
        // Retire this panel before draining its worker; never clear busy by hand.
        let drained = self.pump_paste_test(2200, |app| !app.object_copy_busy);
        if !drained { Self::record_smoke(format_args!("mixed object copy cleanup: receipt not drained")); }
        self.switch(View::Home);
        drop(owned);
        (self.selection_input, self.selection_error, self.selection_object, self.selection_item_kinds) = prior;
        self.settings.auto_translate = old_auto;
        self.settings.panel_grid = old_grid;
        result == Some(true) && drained
    }

    // Hosted smoke only. Keep the real Win32 row hit and clipboard path while
    // supplying deterministic Shell records associated with owned temp paths.
    fn exercise_native_file_stems(&mut self) -> bool {
        use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FLAGS, SFGAO_FOLDER, SFGAO_STREAM};
        let root = std::env::temp_dir().join(format!("QingDock-StemSmoke-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let outcome = (|| {
            let photo = root.join("photo.PNG");
            let album = root.join("album.png");
            let archive = root.join("archive.zip");
            let second = root.join("第二张.PNG");
            std::fs::create_dir(&album).ok()?;
            for path in [&photo, &second] {
                std::fs::write(path, []).ok()?;
            }
            let mut empty_zip = [0; 22];
            empty_zip[..4].copy_from_slice(b"PK\x05\x06");
            std::fs::write(&archive, empty_zip).ok()?;

            let stem_row = |s: &Self| s.items.iter().position(|(_, action)|
                matches!(action, Action::Registered(m) if m.id == plugins::COPY_FILE_STEMS));
            let capture = |s: &mut Self, entries: &[(&Path, SFGAO_FLAGS)]| -> Option<()> {
                let (input, kinds) = crate::host_input::shell_selection(entries.len(), |index| {
                    let (path, flags) = entries[index];
                    Some((path.to_path_buf(), crate::explorer_selection::filesystem_kind(flags)?))
                }).ok()??;
                s.finish_capture(Ok(None), input, None, kinds, None);
                s.pump_paste_test(100, |_| true);
                Some(())
            };

            let file = SFGAO_FILESYSTEM | SFGAO_STREAM;
            let folder = SFGAO_FILESYSTEM | SFGAO_FOLDER;
            let ambiguous = SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_STREAM;
            let before = host_clipboard::launcher_clipboard_sequence();
            capture(self, &[(&photo, file)])?;
            let single = stem_row(self).is_some();
            capture(self, &[(&album, folder)])?;
            let folder_rejected = stem_row(self).is_none() && self.pick_summary().starts_with("已选中文件夹");
            capture(self, &[(&archive, ambiguous)])?;
            let zip_generic = stem_row(self).is_none() && self.pick_summary().starts_with("已选中项目")
                && self.items.iter().any(|(_, action)| matches!(action, Action::Registered(m)
                    if matches!(m.run, Run::CopyObject(plugins::ObjectCopy::FilePaths))))
                && self.selection_object.as_files() == Some(std::slice::from_ref(&archive));
            capture(self, &[(&photo, file), (&album, folder)])?;
            let mixed_rejected = stem_row(self).is_none() && self.pick_summary().contains("1 个文件夹");

            let batch = [(&second as &Path, file), (&photo as &Path, file)];
            capture(self, &batch)?;
            let row = self.row_bounds(stem_row(self)?)?;
            let point = (row.left + 15, (row.top + row.bottom) / 2);
            let candidate_pure = host_clipboard::launcher_clipboard_sequence() == before;
            self.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, 8000);
            let pressed = self.pick_click.is_pressed();
            capture(self, &[(&archive, ambiguous)])?;
            self.send_pick_mouse_fixture(WM_LBUTTONUP, point, 8010);
            let stale_click = pressed && !self.object_copy_busy
                && host_clipboard::launcher_clipboard_sequence() == before;

            // Revoke after the first authorization check and before the native
            // clipboard commit. The former owner's value must survive.
            let epoch = InputEpoch::default();
            let is_current = epoch.guard();
            let checks = Cell::new(0);
            let denied = native::copy_if_unchanged(self.h, "stale fixture", before, || {
                let was_current = is_current();
                checks.set(checks.get() + 1);
                epoch.invalidate();
                was_current
            }).is_err();
            let stale_write = denied && checks.get() == 2 && host_clipboard::launcher_clipboard_sequence() == before;

            capture(self, &batch)?;
            let row = self.row_bounds(stem_row(self)?)?;
            let point = (row.left + 15, (row.top + row.bottom) / 2);
            self.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, 9000);
            self.send_pick_mouse_fixture(WM_LBUTTONUP, point, 9010);
            let starts = self.object_copy_busy;
            let completes = self.pump_paste_test(1500, |s| !s.object_copy_busy);
            let exact_order = match host_clipboard::read_launcher_clipboard(host_clipboard::launcher_clipboard_sequence(), true) {
                Some(LauncherClipboard::Text(units)) => units == "第二张\r\nphoto".encode_utf16().collect::<Vec<_>>(),
                _ => false,
            };
            Self::record_smoke(format_args!("panel file stems: single={single}, folder_rejected={folder_rejected}, zip_generic={zip_generic}, mixed_rejected={mixed_rejected}, candidate_pure={candidate_pure}, stale_click={stale_click}, stale_write={stale_write}, starts={starts}, completes={completes}, exact_order={exact_order}"));
            Some(single && folder_rejected && zip_generic && mixed_rejected && candidate_pure
                && stale_click && stale_write && starts && completes && exact_order)
        })();
        self.switch(View::Home);
        let _ = std::fs::remove_dir_all(root);
        outcome.unwrap_or(false)
    }

    // Uses mouse input only on the isolated GitHub-hosted desktop (the caller
    // enforces that guard). Observe the content position inside the native
    // modal thumb loop, not only after it returns or via fake scroll messages.
    fn exercise_scrollbar_drag(&mut self, layout: ResultLayout) -> bool {
        use windows_sys::Win32::UI::{
            Controls::{LVM_GETITEMRECT, LVIR_BOUNDS, STATE_SYSTEM_INVISIBLE, STATE_SYSTEM_UNAVAILABLE},
            Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEINPUT,
                MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, VK_LBUTTON},
            Shell::RemoveWindowSubclass,
        };
        thread_local! {
            static DRAG_TOPS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
        }
        fn content_top(h: HWND) -> Option<i32> {
            let mut r = RECT { left: LVIR_BOUNDS as i32, top: 0, right: 0, bottom: 0 };
            (send(h, LVM_GETITEMRECT, 0, &mut r as *mut RECT as isize) != 0).then_some(r.top)
        }
        unsafe extern "system" fn observe(
            h: HWND, msg: u32, w: WPARAM, l: LPARAM, _id: usize, _data: usize,
        ) -> LRESULT {
            let result = DefSubclassProc(h, msg, w, l);
            if msg == WM_VSCROLL && w as u16 as i32 == SB_THUMBTRACK {
                if let Some(y) = content_top(h) {
                    DRAG_TOPS.with(|slot| {
                        let mut samples = slot.borrow_mut();
                        if samples.len() < 32 && samples.last().copied() != Some(y) {
                            samples.push(y);
                        }
                    });
                }
            }
            result
        }
        fn mouse_button(flags: u32) -> bool {
            let input = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dwFlags: flags, ..unsafe { std::mem::zeroed() } },
            } };
            unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) == 1 }
        }
        let h = self.results.hwnd();
        let mut cursor = POINT { x: 0, y: 0 };
        let mut search: RECT = unsafe { std::mem::zeroed() };
        if unsafe {
            GetForegroundWindow() != self.h || GetAsyncKeyState(VK_LBUTTON as i32) < 0
                || GetCursorPos(&mut cursor) == 0 || GetWindowRect(self.search, &mut search) == 0
        } { return false; }
        // Park away from the result hover tips between the two layouts.
        if unsafe { SetCursorPos((search.left + search.right) / 2, (search.top + search.bottom) / 2) } == 0 {
            return false;
        }
        self.pump_paste_test(150, |_| false);
        let mut bar = SCROLLBARINFO { cbSize: std::mem::size_of::<SCROLLBARINFO>() as u32,
            ..unsafe { std::mem::zeroed() } };
        let available = unsafe {
            GetForegroundWindow() == self.h && GetAsyncKeyState(VK_LBUTTON as i32) >= 0
                && GetScrollBarInfo(h, OBJID_VSCROLL, &mut bar) != 0
        } && (bar.rgstate[0] | bar.rgstate[3]) & (STATE_SYSTEM_INVISIBLE | STATE_SYSTEM_UNAVAILABLE) == 0;
        let travel = bar.rcScrollBar.bottom - bar.rcScrollBar.top - bar.dxyLineButton - bar.xyThumbBottom;
        if !available || travel < 18 {
            Self::record_smoke(format_args!("native thumb drag: layout={layout:?} available={available} travel={travel}"));
            return false;
        }
        let width = bar.rcScrollBar.right - bar.rcScrollBar.left;
        let height = bar.xyThumbBottom - bar.xyThumbTop;
        let candidates = [2, 1, 3].into_iter().flat_map(|h|
            [2, 1, 3].into_iter().map(move |v| POINT {
                x: bar.rcScrollBar.left + width * h / 4,
                y: bar.rcScrollBar.top + bar.xyThumbTop + height * v / 4,
            }));
        let mut hit_codes = Vec::new();
        let mut correct_window = 0;
        let hit = candidates.into_iter().find(|&p| {
            let xy = ((p.y as u16 as u32 as usize) << 16) | p.x as u16 as usize;
            let code = send(h, WM_NCHITTEST, 0, xy as isize);
            let same = unsafe { WindowFromPoint(p) == h };
            correct_window += usize::from(same);
            hit_codes.push(code);
            same && code == HTVSCROLL as isize
        });
        let Some(POINT { x, y }) = hit else {
            Self::record_smoke(format_args!(
                "native thumb drag: layout={layout:?} hit=false thumb_size={width}x{height} correct_window={correct_window} hit_codes={hit_codes:?}"
            ));
            return false;
        };
        let Some(origin) = content_top(h) else { return false; };
        if unsafe { SetWindowSubclass(h, Some(observe), 9, 0) } == 0 {
            return false;
        }
        DRAG_TOPS.with(|slot| slot.borrow_mut().clear());
        let parent = self.h as usize;
        let worker = thread::spawn(move || {
            let pause = || thread::sleep(std::time::Duration::from_millis(100));
            let own_foreground = || unsafe { GetForegroundWindow() == parent as HWND };
            if !own_foreground() || unsafe { SetCursorPos(x, y) == 0 } || !mouse_button(MOUSEEVENTF_LEFTDOWN) {
                return false;
            }
            pause();
            let mut moved = true;
            for offset in [travel / 4, travel * 3 / 4, travel / 2] {
                if !own_foreground() || unsafe { SetCursorPos(x, y + offset) == 0 } {
                    moved = false;
                    break;
                }
                pause();
            }
            mouse_button(MOUSEEVENTF_LEFTUP) && moved
        });
        self.pump_paste_test(2000, |_| worker.is_finished());
        let sent = worker.join().unwrap_or(false);
        self.pump_paste_test(80, |_| false);
        unsafe {
            RemoveWindowSubclass(h, Some(observe), 9);
            SetCursorPos(cursor.x, cursor.y);
        }
        let samples = DRAG_TOPS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
        // Only THUMBTRACK notices are recorded. A move away from the origin
        // and a reversal prove live tracking even if Windows coalesces an
        // intermediate pointer move on a hosted runner.
        let followed = samples.windows(2).any(|p| p[0] < origin && p[1] > p[0]);
        let final_top = content_top(h);
        let no_release_jump = final_top.is_some() && final_top == samples.last().copied();
        let selection_stable = self.results.selected() == 0;
        Self::record_smoke(format_args!(
            "native thumb drag: layout={layout:?} sent={sent} origin={origin} before_release={samples:?} after={final_top:?} followed={followed} no_release_jump={no_release_jump} selection_stable={selection_stable}"
        ));
        sent && followed && no_release_jump && selection_stable
    }

    // Called only by the hosted scroll fixture after revealing Home normally.
    fn exercise_edit_focused_wheel(&mut self, layout: ResultLayout) -> bool {
        use windows_sys::Win32::UI::{
            Controls::{EM_CANUNDO, EM_EMPTYUNDOBUFFER, EM_UNDO, LVM_GETITEMRECT, LVIR_BOUNDS},
            Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
                KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_PACKET,
            },
        };

        fn point(hwnd: HWND) -> Option<POINT> {
            let mut rect: RECT = unsafe { std::mem::zeroed() };
            if unsafe { GetClientRect(hwnd, &mut rect) } == 0 { return None; }
            let mut point = POINT { x: rect.right / 2, y: rect.bottom / 2 };
            (unsafe { ClientToScreen(hwnd, &mut point) } != 0).then_some(point)
        }
        fn offset(hwnd: HWND) -> Option<i32> {
            let mut rect = RECT { left: LVIR_BOUNDS as i32, top: 0, right: 0, bottom: 0 };
            (send(hwnd, LVM_GETITEMRECT, 0, &mut rect as *mut RECT as isize) != 0).then_some(rect.top)
        }

        let results = self.results.hwnd();
        let edit = self.search;
        let owner = self.h;
        let owns_focus = || unsafe { GetForegroundWindow() == owner && GetFocus() == edit };
        let mut cursor = POINT { x: 0, y: 0 };
        let mut routing = 0u32;
        let routing = (unsafe { SystemParametersInfoW(SPI_GETMOUSEWHEELROUTING, 0,
            (&mut routing as *mut u32).cast(), 0) } != 0).then_some(routing);
        match routing {
            Some(MOUSEWHEEL_ROUTING_MOUSE_POS) => {}
            Some(mode) => {
                Self::record_smoke(format_args!(
                    "edit-focused wheel: layout={layout:?} skipped: routing={mode} is not pointer-position routing"
                ));
                return true;
            }
            None => {
                Self::record_smoke(format_args!(
                    "edit-focused wheel: layout={layout:?} skipped: SPI_GETMOUSEWHEELROUTING failed"
                ));
                return true;
            }
        }
        if !owns_focus() || unsafe { GetCursorPos(&mut cursor) } == 0 {
            Self::record_smoke(format_args!("edit-focused wheel: layout={layout:?} initial_focus=false routing={routing:?}"));
            return false;
        }

        // Observe the original queued target and screen position before normal
        // dispatch. Parent forwarding can otherwise obscure the OS target.
        let tag = 0x5144_7010usize;
        let inject = |app: &mut Self, inputs: &[INPUT], kind: u32| {
            if !owns_focus() || unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32) } != inputs.len() as u32 { return None; }
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(700);
            loop {
                let mut receipt = None;
                let mut message: MSG = unsafe { std::mem::zeroed() };
                while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    if message.message == kind && unsafe { GetMessageExtraInfo() } as usize == tag
                        && (kind != WM_KEYDOWN || message.wParam == VK_PACKET as usize)
                    {
                        receipt = Some((message.hwnd, message.pt));
                    }
                    app.dispatch_native_message(&message);
                }
                if receipt.is_some() { return receipt; }
                if !owns_focus() || std::time::Instant::now() >= deadline { return None; }
                thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let wheel = |app: &mut Self, target, delta: i32| {
            let expected = point(target)?;
            if !owns_focus() || unsafe { SetCursorPos(expected.x, expected.y) } == 0
                || unsafe { WindowFromPoint(expected) } != target { return None; }
            let input = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT {
                mouseData: delta as u32, dwFlags: MOUSEEVENTF_WHEEL, dwExtraInfo: tag,
                ..unsafe { std::mem::zeroed() }
            } } };
            inject(app, &[input], WM_MOUSEWHEEL).filter(|(_, actual)|
                actual.x == expected.x && actual.y == expected.y).map(|(hwnd, _)| hwnd)
        };
        self.select_row(0);
        let selection = self.results.selected();
        let origin = offset(results);
        let outside = wheel(self, edit, -120);
        let outside_unchanged = origin.is_some() && offset(results) == origin && owns_focus();
        let over = wheel(self, results, -120);
        let moved = matches!(origin.zip(offset(results)), Some((start, after)) if after < start) && owns_focus();
        let reverse = wheel(self, results, 120);
        let reversed = origin.is_some() && offset(results) == origin && owns_focus();
        let selection_kept = self.results.selected() == selection;

        let original = get(edit);
        let end = original.encode_utf16().count();
        send(edit, EM_SETSEL, end, end as isize);
        // List and Grouped reuse the same native edit. Give each synthetic
        // draft its own undo history without touching keyboard focus.
        send(edit, EM_EMPTYUNDOBUFFER, 0, 0);
        let keys = [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP].map(|flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wScan: 'Z' as u16, dwFlags: flags, dwExtraInfo: tag, ..unsafe { std::mem::zeroed() }
            } },
        });
        let typed = inject(self, &keys, WM_KEYDOWN).is_some_and(|(target, _)| target == edit)
            && get(edit) == format!("{original}Z") && owns_focus();
        let can_undo = typed && send(edit, EM_CANUNDO, 0, 0) != 0;
        let undo_text = can_undo && send(edit, EM_UNDO, 0, 0) != 0 && get(edit) == original;
        let undo_focus = owns_focus();
        let undone = undo_text && undo_focus && self.pump_paste_test(100, |app| app.items.len() == 80);
        if !undone && get(edit) != original {
            // Clean up the fixture even on failure so the existing scrollbar
            // acceptance still runs against its independent 80-item setup.
            set(edit, &original);
            self.pump_paste_test(100, |app| app.items.len() == 80);
        }
        if unsafe { GetForegroundWindow() } == owner {
            unsafe { SetCursorPos(cursor.x, cursor.y); }
        }

        let target = |hwnd: Option<HWND>| match hwnd {
            Some(h) if h == results => "results",
            Some(h) if h == edit => "edit",
            Some(h) if h == owner => "home",
            Some(_) => "other",
            None => "unobserved",
        };
        Self::record_smoke(format_args!(
            "edit-focused wheel: layout={layout:?} routing={routing:?} outside={} outside_unchanged={outside_unchanged} over={} moved={moved} reverse={} reversed={reversed} selection_kept={selection_kept} typed={typed} can_undo={can_undo} undo_text={undo_text} undo_focus={undo_focus} undone={undone}",
            target(outside), target(over), target(reverse)
        ));
        outside == Some(edit) && outside_unchanged && over == Some(results) && moved
            && reverse == Some(results) && reversed && selection_kept && typed && undone
    }

    fn exercise_scroll_response(&mut self) -> bool {
        use windows_sys::Win32::{
            Graphics::Gdi::{GetUpdateRect, UpdateWindow},
            UI::{Controls::LVM_REDRAWITEMS, Shell::RemoveWindowSubclass},
        };
        thread_local! {
            static PAINT_SAMPLES: RefCell<Option<Vec<u128>>> = const { RefCell::new(None) };
            static ICON_REDRAWS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
        }
        // Observe the native list view itself, including paints inside scroll
        // dispatch and the subsequent icon-worker message pump.
        unsafe extern "system" fn measure_paint(
            hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, _id: usize, _data: usize,
        ) -> LRESULT {
            if message == LVM_REDRAWITEMS && l >= 0 && l as usize >= w {
                ICON_REDRAWS.with(|counts| {
                    let (calls, rows) = counts.get();
                    counts.set((calls + 1, rows + (l as usize - w + 1)));
                });
            }
            if message != WM_PAINT || GetUpdateRect(hwnd, null_mut(), 0) == 0 {
                return DefSubclassProc(hwnd, message, w, l);
            }
            let at = std::time::Instant::now();
            let result = DefSubclassProc(hwnd, message, w, l);
            let elapsed = at.elapsed().as_micros();
            PAINT_SAMPLES.with(|slot| {
                if let Some(samples) = slot.borrow_mut().as_mut() {
                    samples.push(elapsed);
                }
            });
            result
        }
        if !self.test || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        fn summary_us(values: &mut [u128]) -> (u128, u128, u128) {
            if values.is_empty() { return (0, 0, 0); }
            values.sort_unstable();
            let last = values.len() - 1;
            (values[last / 2], values[(values.len() * 95).div_ceil(100) - 1], values[last])
        }
        let root = std::env::temp_dir().join(format!("QingDock-scroll-fixtures-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let old_mode = self.settings.result_layout;
        let checked = (|| {
            let paths = app_icons::create_scroll_fixture(&root, 80)?;
            let known_icons = |app: &Self| paths.iter().filter(|p| app.icons.get(p).is_some()).count();
            self.apps = paths.iter().enumerate().map(|(i, path)| {
                let label = format!("ScrollFixture {i:02}");
                IndexedApp { search: SearchKey::new(&label), label, path: path.clone() }
            }).collect();
            self.switch(View::Home);
            self.reveal();
            set(self.search, "ScrollFixture");
            self.rebuild();
            if self.items.len() != 80 || self.results.count() != 80 { return Some(false); }
            let mut all = true;
            for layout in [ResultLayout::List, ResultLayout::Grouped] {
                self.settings.result_layout = layout;
                self.layout();
                all &= self.exercise_edit_focused_wheel(layout);
                let mut client: RECT = unsafe { std::mem::zeroed() };
                unsafe { GetWindowRect(self.results.hwnd(), &mut client); }
                let x = (client.left + client.right) / 2;
                let y = (client.top + client.bottom) / 2;
                let point = (((y as u16 as u32) << 16) | (x as u16 as u32)) as isize;
                let mut moved = true;
                self.icons = app_icons::IconCache::for_fixture(self.h, &root);
                for phase in ["placeholder", "worker_cold", "worker_settled_start"] {
                    self.select_row(0);
                    let selected = self.results.selected();
                    let mut last = self.results.first_visible();
                    let origin = last;
                    self.scroll_fixture_icons = phase != "placeholder";
                    if self.scroll_fixture_icons { self.request_visible_icons(); }
                    if phase == "worker_settled_start" {
                        let settled = self.pump_paste_test(3000, |app| {
                            paths.iter().take(8).all(|p| app.icons.get(p).is_some())
                        });
                        moved &= settled;
                    }
                    let cached_start = known_icons(self);
                    unsafe { UpdateWindow(self.results.hwnd()); }
                    let mut dispatch = Vec::new();
                    let track_paint = unsafe {
                        SetWindowSubclass(self.results.hwnd(), Some(measure_paint), 8, 0) != 0
                    };
                    if track_paint {
                        PAINT_SAMPLES.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
                        ICON_REDRAWS.with(|counts| counts.set((0, 0)));
                    }
                    let mut down = 0;
                    let mut up = 0;
                    for &wheel in &[-120i16, 120] {
                        for _ in 0..10 {
                            let message = MSG {
                                hwnd: self.results.hwnd(), message: WM_MOUSEWHEEL,
                                wParam: ((wheel as u16 as u32) << 16) as usize, lParam: point,
                                ..unsafe { std::mem::zeroed() }
                            };
                            let at = std::time::Instant::now();
                            self.dispatch_native_message(&message);
                            let row = self.results.first_visible();
                            dispatch.push(at.elapsed().as_micros());
                            if wheel < 0 { moved &= row >= last; down += usize::from(row > last); }
                            else { moved &= row <= last; up += usize::from(row < last); }
                            last = row;
                            if unsafe { GetUpdateRect(self.results.hwnd(), null_mut(), 0) } != 0 {
                                unsafe { UpdateWindow(self.results.hwnd()); }
                            }
                            if self.scroll_fixture_icons { self.pump_paste_test(5, |_| false); }
                        }
                    }
                    let stable = self.results.selected() == selected;
                    moved &= down > 0 && up > 0 && last == origin && stable;
                    let (d50, d95, dmax) = summary_us(&mut dispatch);
                    if track_paint {
                        unsafe { RemoveWindowSubclass(self.results.hwnd(), Some(measure_paint), 8); }
                    }
                    let mut paint = PAINT_SAMPLES.with(|slot| slot.borrow_mut().take().unwrap_or_default());
                    let paint_us = if paint.is_empty() {
                        "not-sampled".into()
                    } else {
                        let (p50, p95, pmax) = summary_us(&mut paint);
                        format!("{p50}/{p95}/{pmax}")
                    };
                    let cached_end = known_icons(self);
                    let icon_redraw = track_paint.then(|| ICON_REDRAWS.with(Cell::get));
                    Self::record_smoke(format_args!(
                        "native scroll: layout={layout:?} phase={phase} results=80 down={down} up={up} top_returned={} selection_stable={stable} cached_start={cached_start} cached_end={cached_end} dispatch_us={d50}/{d95}/{dmax} native_wm_paint_us={paint_us} paint_samples={} icon_redraw_calls_rows={icon_redraw:?}",
                        last == origin, paint.len()
                    ));
                }
                self.scroll_fixture_icons = false;
                self.select_row(0);
                let origin = self.results.first_visible();
                let scroll_page = |app: &mut Self, code| {
                    let message = MSG {
                        hwnd: app.results.hwnd(), message: WM_VSCROLL, wParam: code,
                        ..unsafe { std::mem::zeroed() }
                    };
                    app.dispatch_native_message(&message);
                    app.results.first_visible()
                };
                let page_down = scroll_page(self, SB_PAGEDOWN as usize) > origin;
                let page_up = scroll_page(self, SB_PAGEUP as usize) == origin;
                let scroll_selection = self.results.selected() == 0;
                Self::record_smoke(format_args!(
                    "native scrollbar page: layout={layout:?} down={page_down} up={page_up} selection_stable={scroll_selection}"
                ));
                self.select_row(0);
                let thumb = self.exercise_scrollbar_drag(layout);
                // Keyboard paging starts in the search Edit and retains its
                // caret and focus. Page movement cannot launch any result.
                send(self.search, EM_SETSEL, 4, 4);
                self.select_row(0);
                let down_key = self.exercise_key(VK_NEXT, self.search, false);
                let jumped = self.results.selected();
                let up_key = self.exercise_key(VK_PRIOR, self.search, false);
                let mut start = 0u32;
                let mut end = 0u32;
                send(self.search, EM_GETSEL, (&mut start as *mut u32) as usize, (&mut end as *mut u32) as isize);
                let unchanged = unsafe { GetFocus() == self.search }
                    && get(self.search) == "ScrollFixture" && start == 4 && end == 4;
                let round_trip = self.results.selected() == 0;
                Self::record_smoke(format_args!(
                    "native keyboard page: layout={layout:?} down={down_key} jumped={jumped} up={up_key} returned={round_trip} caret_unchanged={unchanged}"
                ));
                all &= moved && page_down && page_up && scroll_selection && thumb
                    && down_key && jumped > 1 && up_key && round_trip && unchanged;
            }
            // Same installed path, distinct queries: a real row must retain
            // the settled icon rather than momentarily reverting to default.
            self.icons = app_icons::IconCache::for_fixture(self.h, &root);
            self.scroll_fixture_icons = true;
            self.apps = ["Visual Studio", "Visual Studio Code"].iter().zip(&paths)
                .map(|(label, path)| IndexedApp {
                    search: SearchKey::new(label), label: (*label).to_string(), path: path.clone(),
                }).collect();
            let alias_path = &paths[1];
            let displayed = |app: &Self| {
                use windows_sys::Win32::UI::Controls::{LVIF_IMAGE, LVITEMW, LVM_GETITEMW};
                let Some(index) = app.items.iter().position(|(_, action)|
                    matches!(action, Action::App(path) if path == alias_path)
                ) else { return false; };
                let mut row = LVITEMW { mask: LVIF_IMAGE, iItem: index as i32,
                    ..unsafe { std::mem::zeroed() } };
                send(app.results.hwnd(), LVM_GETITEMW, 0, &mut row as *mut _ as isize) != 0
                    && row.iImage > 0
            };
            for layout in [ResultLayout::List, ResultLayout::Grouped] {
                self.settings.result_layout = layout;
                self.layout();
                set(self.search, "vs");
                self.rebuild();
                let broad = self.items.len() >= 2 && self.pump_paste_test(3000, |app|
                    app.icons.get(alias_path).is_some() && displayed(app));
                let icon = self.icons.get(alias_path);
                set(self.search, "vsc");
                self.rebuild();
                let narrow = icon.is_some() && self.icons.get(alias_path) == icon && displayed(self);
                Self::record_smoke(format_args!(
                    "native icon alias: layout={layout:?} vs={broad} vsc={narrow}"
                ));
                all &= broad && narrow;
            }
            Some(all)
        })().unwrap_or(false);
        self.scroll_fixture_icons = false;
        self.icons = app_icons::IconCache::new(self.h);
        self.apps.clear();
        self.settings.result_layout = old_mode;
        set(self.search, "");
        self.rebuild();
        self.layout();
        let _ = std::fs::remove_dir_all(root);
        checked
    }

    fn exercise_keyboard_app_menu(&mut self) -> bool {
        fn run_with_menu_smoke(
            app: &mut App,
            case: &str,
            mode: MenuSmokeMode,
            action: impl FnOnce(&mut App),
        ) -> MenuSmoke {
            let ticket = MENU_SMOKE_TICKET.with(|slot| {
                let ticket = slot.get() + 1;
                slot.set(ticket);
                ticket
            });
            let started = std::time::Instant::now();
            let initial = MenuSmoke {
                mode,
                ticket,
                started,
                menu_seen: false,
                menu_rect: [0; 4],
                stage: 0,
                acted: false,
                watchdog: false,
                trace: MenuSmokeTrace::default(),
            };
            MENU_SMOKE.set(Some(initial));
            let armed = unsafe {
                SetTimer(app.h, MENU_SMOKE_TIMER, 25, Some(answer_menu_smoke)) != 0
            };
            if armed {
                action(app);
                unsafe { KillTimer(app.h, MENU_SMOKE_TIMER); }
            }
            let mut fixture = MENU_SMOKE.take().unwrap_or(initial);
            fixture.watchdog |= !armed;
            if !fixture.watchdog {
                if mode == MenuSmokeMode::WatchdogOnly && fixture.trace.track_entered.is_some() {
                    fixture.trace.timeout = Some(MenuWatchdogTimeout::UnexpectedPopup);
                } else if let Some((returned, _)) = fixture.trace.track_returned {
                    // TrackPopupMenu can return before the next timer tick.
                    if let MenuWatchdogStep::Timeout(reason) = keyboard_menu::menu_watchdog_step(
                        returned, fixture.trace.popup.map(|(ms, _)| ms), false, fixture.acted,
                        false, mode.budget(),
                    ) {
                        fixture.trace.timeout = Some(reason);
                    }
                }
                fixture.watchdog |= fixture.trace.timeout.is_some();
            }
            // The exact private message and owner identify smoke work. Leave
            // ordinary Win32 cancellations and unrelated input in the queue.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, app.h, MENU_SMOKE_CANCEL, MENU_SMOKE_CANCEL, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        PostQuitMessage(msg.wParam as i32);
                        break;
                    }
                    fixture.trace.cancel_drained |= msg.wParam == ticket;
                }
            }
            App::record_smoke(format_args!(
                "keyboard menu trace: case={case} ticket={ticket} mode={mode:?} budget={:?} elapsed_ms={} {:?}",
                mode.budget(), started.elapsed().as_millis(),
                fixture.trace,
            ));
            fixture
        }

        // Only called inside the hosted branch below with its menu watchdog armed.
        fn right_click(app: &mut App, point: POINT) -> (u32, usize, usize, bool) {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_RIGHTDOWN,
                MOUSEEVENTF_RIGHTUP, MOUSEINPUT, VK_LBUTTON, VK_RBUTTON,
            };
            let target = app.results.hwnd();
            let mut previous = POINT::default();
            let mut screen = point;
            let owns_point = |point| unsafe {
                GetForegroundWindow() == app.h && WindowFromPoint(point) == target
            };
            if unsafe {
                GetSystemMetrics(SM_SWAPBUTTON) != 0 || GetAsyncKeyState(VK_LBUTTON as i32) < 0
                    || GetAsyncKeyState(VK_RBUTTON as i32) < 0 || count_thread_popup_menus().0 != 0
                    || GetCursorPos(&mut previous) == 0
                    || ClientToScreen(target, &mut screen) == 0
            } || !owns_point(screen) {
                return (0, 0, 0, false);
            }
            let hook = unsafe {
                SetWindowsHookExW(WH_MOUSE, Some(observe_menu_right_click), null_mut(), GetCurrentThreadId())
            };
            if hook.is_null() {
                App::record_smoke(format_args!("home native right-click: thread mouse observer install failed"));
                return (0, 0, 0, false);
            }
            let tag = 0x5144_7200usize ^ MENU_SMOKE_TICKET.with(Cell::get);
            MENU_SMOKE_RIGHT.set(Some(RightClickReceipt {
                tag, target, point: screen, downs: 0, ups: 0, matched: true,
            }));
            let packets = [MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP].map(|flags| INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, dwExtraInfo: tag, ..MOUSEINPUT::default() } },
            });
            let mut current = POINT::default();
            let moved = unsafe { SetCursorPos(screen.x, screen.y) != 0 };
            let read = moved && unsafe { GetCursorPos(&mut current) != 0 };
            let reached = read && (current.x, current.y) == (screen.x, screen.y);
            let owned = reached && owns_point(screen);
            let (sent, error) = if owned {
                unsafe {
                    let sent = SendInput(2, packets.as_ptr(), std::mem::size_of::<INPUT>() as i32);
                    (sent, if sent == 0 { Some(GetLastError()) } else { None })
                }
            } else { (0, None) };
            if sent == 0 {
                let mut clip = RECT::default();
                let in_clip = (unsafe { GetClipCursor(&mut clip) } != 0).then(|| {
                    screen.x >= clip.left && screen.x < clip.right && screen.y >= clip.top && screen.y < clip.bottom
                });
                App::record_smoke(format_args!(
                    "home native right-click delivery: cursor_moved={moved} cursor_read={read} reached={reached} owned={owned} in_clip={in_clip:?} send_error={error:?}"
                ));
            }
            if sent == 1 {
                unsafe { SendInput(1, &packets[1], std::mem::size_of::<INPUT>() as i32); }
            }
            let mut quit = false;
            let until = std::time::Instant::now() + std::time::Duration::from_millis(1000);
            while sent != 0 && !quit {
                let mut msg: MSG = unsafe { std::mem::zeroed() };
                while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    if msg.message == WM_QUIT {
                        unsafe { PostQuitMessage(msg.wParam as i32); }
                        quit = true;
                        break;
                    }
                    app.dispatch_native_message(&msg);
                }
                // Finish draining retained messages, including a second
                // context request, before ending popup observation.
                let finished = MENU_SMOKE_RIGHT.with(|slot| slot.get().is_some_and(|r| r.ups != 0));
                if finished || quit || std::time::Instant::now() >= until { break; }
                thread::sleep(std::time::Duration::from_millis(5));
            }
            let removed = unsafe { UnhookWindowsHookEx(hook) } != 0;
            let receipt = MENU_SMOKE_RIGHT.take();
            let released = unsafe { GetAsyncKeyState(VK_RBUTTON as i32) >= 0 };
            unsafe {
                if sent != 0 && !released {
                    SendInput(1, &packets[1], std::mem::size_of::<INPUT>() as i32);
                }
                if GetForegroundWindow() == app.h { SetCursorPos(previous.x, previous.y); }
            }
            receipt.map_or((sent, 0, 0, false), |r| {
                (sent, r.downs, r.ups, r.matched && released && removed && !quit)
            })
        }

        fn dispatch_key(app: &mut App, hwnd: HWND, message: u32, key: u16) {
            MENU_SMOKE.with(|slot| {
                if let Some(mut fixture) = slot.get() {
                    fixture.trace.key = Some(unsafe {
                        (fixture.started.elapsed().as_millis(), message, key as usize, hwnd as usize,
                            app.h as usize, GetForegroundWindow() as usize, GetFocus() as usize)
                    });
                    slot.set(Some(fixture));
                }
            });
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            msg.hwnd = hwnd;
            msg.message = message;
            msg.wParam = key as usize;
            app.dispatch_native_message(&msg);
        }

        fn drain_pending_events(app: &mut App) {
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            msg.hwnd = app.h;
            msg.message = WM_NULL;
            app.dispatch_native_message(&msg);
        }

        fn dispatch_shift_f10(app: &mut App, hwnd: HWND, message: u32) -> bool {
            unsafe {
                let mut saved = [0u8; 256];
                if GetKeyboardState(saved.as_mut_ptr()) == 0 {
                    return false;
                }
                let mut shifted = saved;
                shifted[VK_SHIFT as usize] = 0x80;
                shifted[VK_CONTROL as usize] = 0;
                shifted[VK_MENU as usize] = 0;
                let ok = SetKeyboardState(shifted.as_ptr()) != 0;
                if ok {
                    dispatch_key(app, hwnd, message, VK_F10);
                }
                SetKeyboardState(saved.as_ptr());
                ok
            }
        }

        if unsafe { SetWindowSubclass(self.h, Some(menu_smoke_owner_proc), MENU_SMOKE_SUBCLASS, 0) } == 0 {
            Self::record_smoke(format_args!("keyboard menu trace: cannot install fixture observer"));
            return false;
        }
        let old_mode = self.settings.result_layout;
        let old_apps = std::mem::take(&mut self.apps);
        let old_history = std::mem::take(&mut self.app_history);
        self.apps = (0..80)
            .map(|i| {
                let label = format!("MenuFixture {i:02}");
                IndexedApp {
                    search: SearchKey::new(&label),
                    path: PathBuf::from(format!(r"C:\Fixture\MenuFixture {i:02}.lnk")),
                    label,
                }
            })
            .collect();
        self.switch(View::Home);
        set(self.search, "MenuFixture");
        // SetWindowTextW queues EN_CHANGE synchronously; drain it before menu tests start.
        drain_pending_events(self);
        let mut layouts_ok = self.items.len() == 80;

        for (case, layout, target_idx, scroll_away, force_timeout) in [
            ("list", ResultLayout::List, 28usize, 79usize, false),
            ("grouped", ResultLayout::Grouped, 50, 0, false),
            ("list-warm", ResultLayout::List, 28, 79, false),
            ("list-timeout", ResultLayout::List, 28, 79, true),
            ("grouped-after-timeout", ResultLayout::Grouped, 50, 0, false),
        ] {
            self.settings.result_layout = layout;
            self.reveal();
            self.layout();
            self.select_row(target_idx);
            // Scroll away so the selected item sits off-screen (above in List, below in Grouped).
            self.results.reveal_row(scroll_away);
            let mut client: RECT = unsafe { std::mem::zeroed() };
            let has_client = unsafe { GetClientRect(self.results.hwnd(), &mut client) != 0 };
            let offscreen_before = has_client
                && self
                    .row_bounds(target_idx)
                    .is_some_and(|r| keyboard_menu::needs_reveal(box_rect(r), box_rect(client)));
            send(self.search, EM_SETSEL, 4, 8);

            let trigger_focus = if layout == ResultLayout::List {
                self.results.hwnd()
            } else {
                self.search
            };
            unsafe { SetFocus(trigger_focus); }
            let mut shifted_ok = true;
            let mode = if force_timeout { MenuSmokeMode::FailAction } else { MenuSmokeMode::Escape };
            let opened = run_with_menu_smoke(self, case, mode, |app| {
                if layout == ResultLayout::List {
                    dispatch_key(app, trigger_focus, WM_KEYDOWN, VK_APPS);
                } else {
                    shifted_ok = dispatch_shift_f10(app, trigger_focus, WM_SYSKEYDOWN);
                }
            });
            let keyup = run_with_menu_smoke(self, case, MenuSmokeMode::WatchdogOnly, |app| {
                if layout == ResultLayout::List {
                    dispatch_key(app, trigger_focus, WM_KEYUP, VK_APPS);
                } else {
                    let _ = dispatch_shift_f10(app, trigger_focus, WM_SYSKEYUP);
                }
            });
            let visible_after = has_client
                && self
                    .row_bounds(target_idx)
                    .is_some_and(|r| !keyboard_menu::needs_reveal(box_rect(r), box_rect(client)));
            let no_jump_top = self.results.first_visible() > 0;
            let mut res_screen: RECT = unsafe { std::mem::zeroed() };
            let anchor_near_viewport = unsafe { GetWindowRect(self.results.hwnd(), &mut res_screen) != 0 }
                && opened.menu_rect[2] > opened.menu_rect[0]
                && opened.menu_rect[3] > opened.menu_rect[1]
                && opened.menu_rect[1] <= res_screen.bottom + 16
                && opened.menu_rect[3] >= res_screen.top - 16;
            let trace = opened.trace;
            let native_dismissed = matches!(
                (trace.track_entered, trace.popup, trace.track_returned),
                (Some(entered), Some((seen, _)), Some((returned, 0))) if entered <= seen && seen <= returned
            );
            let triggered_with_focus = opened.trace.key.is_some_and(|(_, _, _, target, owner, foreground, focus)| {
                foreground == owner && focus == target
            });
            let budget = mode.budget();
            let popup_in_budget = trace.popup.is_some_and(|(ms, _)| ms < budget.popup_ms);
            let escape_sent = matches!((trace.popup, trace.escape, trace.track_returned),
                (Some((seen, _)), Some((escape, _, true)), Some((returned, _)))
                if seen <= escape && escape <= returned);
            let completed_in_time = trace.track_returned.is_some_and(|(ms, _)| ms < budget.total_ms);
            let closed_as_expected = if force_timeout {
                opened.watchdog && trace.timeout == Some(MenuWatchdogTimeout::Action) && !opened.acted
                    && trace.escape.is_none() && completed_in_time
                    && trace.cancel_posted && (trace.cancel_drained || trace.cancel_received)
            } else {
                !opened.watchdog && !trace.cancel_posted && !trace.cancel_received
                    && escape_sent && completed_in_time
            };
            let menu_ok = shifted_ok && triggered_with_focus && opened.menu_seen
                && popup_in_budget && native_dismissed && anchor_near_viewport && closed_as_expected;
            let no_dup_keyup = !keyup.menu_seen && !keyup.watchdog;
            let stays_open = unsafe { IsWindowVisible(self.h) != 0 && GetForegroundWindow() == self.h }
                && self.view == View::Home;
            let focus_restored = unsafe { GetFocus() == self.search };
            let text_and_caret = get(self.search) == "MenuFixture" && self.search_selection() == (4, 8);
            let expected_name = format!("MenuFixture {target_idx:02}.lnk");
            let selection_kept = self.selected_row() == target_idx as isize
                && matches!(
                    self.items.get(target_idx),
                    Some((_, Action::App(path))) if path.ends_with(&expected_name)
                );
            dispatch_key(self, self.search, WM_KEYDOWN, VK_ESCAPE);
            let second_esc_hides = unsafe { IsWindowVisible(self.h) == 0 };
            Self::record_smoke(format_args!(
                "keyboard app menu ({layout:?}, real_win32_menu+synthetic_keys): case={case} menu_result={menu_ok} offscreen_before={offscreen_before} visible_after={visible_after} no_jump_top={no_jump_top} menu_seen={} popup_in_budget={popup_in_budget} escape_sent={escape_sent} menu_closed={native_dismissed} watchdog={} anchor_near_viewport={anchor_near_viewport} no_dup_keyup={no_dup_keyup} stays_open={stays_open} focus_restored={focus_restored} text_and_caret={text_and_caret} selection_kept={selection_kept} second_esc_hides={second_esc_hides} menu_rect={:?}",
                opened.menu_seen, opened.watchdog, opened.menu_rect
            ));
            layouts_ok &= offscreen_before
                && visible_after
                && no_jump_top
                && menu_ok
                && no_dup_keyup
                && stays_open
                && focus_restored
                && text_and_caret
                && selection_kept
                && second_esc_hides;
        }

        // Type between a native menu's Escape and the original menu-key
        // release. This includes the Edit's EN_CHANGE and actual text rebuild.
        self.reveal();
        set(self.search, "MenuFixtur");
        self.rebuild();
        self.select_row(3);
        send(self.search, EM_SETSEL, 10, 10);
        let interleaved = run_with_menu_smoke(self, "interleaved", MenuSmokeMode::Escape, |app| {
            dispatch_key(app, app.search, WM_KEYDOWN, VK_APPS);
        });
        dispatch_key(self, self.search, WM_KEYDOWN, b'E' as u16);
        let typed = self.pump_paste_test(250, |app| get(app.search).eq_ignore_ascii_case("MenuFixture"));
        dispatch_key(self, self.search, WM_KEYUP, b'E' as u16);
        let still_armed = self.suppress_context_keyup.is_some_and(|saved| saved.key == VK_APPS);
        let release = run_with_menu_smoke(self, "release", MenuSmokeMode::WatchdogOnly, |app| {
            dispatch_key(app, app.search, WM_KEYUP, VK_APPS);
        });
        let released_once = self.suppress_context_keyup.is_none() && !release.menu_seen && !release.watchdog;
        let next = run_with_menu_smoke(self, "next", MenuSmokeMode::Escape, |app| {
            dispatch_key(app, app.search, WM_KEYDOWN, VK_APPS);
        });
        let next_opens = next.menu_seen && next.acted && !next.watchdog;
        let next_release = run_with_menu_smoke(self, "next_release", MenuSmokeMode::WatchdogOnly, |app| {
            dispatch_key(app, app.search, WM_KEYUP, VK_APPS);
        });
        let first_escape_only_menu = unsafe { IsWindowVisible(self.h) != 0 };
        dispatch_key(self, self.search, WM_KEYDOWN, VK_ESCAPE);
        let second_escape_hides = unsafe { IsWindowVisible(self.h) == 0 };
        Self::record_smoke(format_args!(
            "keyboard app menu interleaved typing: typed={typed} original_release_still_armed={still_armed} original_release_once={released_once} next_menu_opens={next_opens} first_escape_only_menu={first_escape_only_menu} second_escape_hides={second_escape_hides}"
        ));
        layouts_ok &= interleaved.menu_seen && interleaved.acted && !interleaved.watchdog
            && typed && still_armed && released_once && next_opens
            && !next_release.menu_seen && !next_release.watchdog
            && first_escape_only_menu && second_escape_hides;

        // Use the native notification payload for the click and the real popup
        // loop for Escape. Hit row 1 while row 0 is selected in both layouts.
        let mut mouse_ok = true;
        for layout in [ResultLayout::List, ResultLayout::Grouped] {
            self.settings.result_layout = layout;
            self.reveal();
            self.layout();
            self.select_row(0);
            send(self.search, EM_SETSEL, 2, 6);
            let results = self.results.hwnd();
            unsafe { SetFocus(results); }
            let target = self.items.get(1).and_then(|(_, action)| match action {
                Action::App(path) => Some(path.clone()), _ => None,
            });
            let pt = self.results.visible_bounds(1).map(|rect| POINT {
                x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2,
            });
            let (Some(expected), Some(point)) = (target, pt) else { mouse_ok = false; break; };
            if self.results.hit(point) != Some(1) { mouse_ok = false; break; }
            let notify = |app: &App| {
                let mut note = NMITEMACTIVATE {
                    hdr: NMHDR { hwndFrom: results, idFrom: RESULTS as usize, code: NM_RCLICK },
                    iItem: -1, ptAction: point, ..unsafe { std::mem::zeroed() }
                };
                send(app.h, WM_NOTIFY, RESULTS as usize, &mut note as *mut _ as isize);
            };
            let mouse = run_with_menu_smoke(self, "mouse_hit", MenuSmokeMode::Escape, |app| {
                notify(app);
                drain_pending_events(app);
            });
            let selected = |app: &Self, path: &Path| {
                matches!(app.items.get(app.selected_row() as usize), Some((_, Action::App(p))) if p == path)
            };
            let target_kept = selected(self, &expected);
            let focus_kept = unsafe { GetFocus() == results };
            let sel_kept = self.search_selection() == (2, 6);
            let open_fg = unsafe { IsWindowVisible(self.h) != 0 && GetForegroundWindow() == self.h };
            Self::record_smoke(format_args!(
                "keyboard app menu mouse non-regression (real_win32_menu): layout={layout:?} menu_seen={} watchdog={} target_kept={target_kept} focus_kept={focus_kept} sel_kept={sel_kept} open_fg={open_fg}",
                mouse.menu_seen, mouse.watchdog
            ));
            mouse_ok &= mouse.menu_seen && mouse.acted && !mouse.watchdog && target_kept
                && focus_kept && sel_kept && open_fg;

            if layout == ResultLayout::Grouped {
                // Queue the fallback native context message at the original
                // coordinates, then replace its row with a same-label app
                // before the host drains the request.
                let Some(slot) = self.apps.iter().position(|app| app.path == expected) else {
                    mouse_ok = false;
                    break;
                };
                let mut screen = point;
                if unsafe { ClientToScreen(results, &mut screen) } == 0 { mouse_ok = false; break; }
                let coords = (((screen.y as u16 as u32) << 16) | screen.x as u16 as u32) as i32 as isize;
                send(self.h, WM_CONTEXTMENU, results as usize, coords);
                let replacement = PathBuf::from(r"C:\Fixture\menu-replacement.lnk");
                self.apps[slot].path = replacement.clone();
                self.rebuild();
                let replaced_at_hit = self.results.hit(point) == Some(1)
                    && matches!(self.items.get(1), Some((_, Action::App(p))) if p == &replacement);
                self.select_row(0);
                let stale = run_with_menu_smoke(self, "mouse_stale", MenuSmokeMode::WatchdogOnly, |app| {
                    drain_pending_events(app);
                });
                let stale_ignored = !stale.menu_seen && !stale.watchdog && self.selected_row() == 0;
                let reopened = run_with_menu_smoke(self, "mouse_fresh", MenuSmokeMode::Escape, |app| {
                    send(app.h, WM_CONTEXTMENU, results as usize, coords);
                    drain_pending_events(app);
                });
                let fresh_target = reopened.menu_seen && reopened.acted && !reopened.watchdog
                    && selected(self, &replacement);
                Self::record_smoke(format_args!(
                    "home mouse context replacement: replaced_at_hit={replaced_at_hit} stale_ignored={stale_ignored} fresh_target={fresh_target}"
                ));
                mouse_ok &= replaced_at_hit && stale_ignored && fresh_target;
                self.apps[slot].path = expected;
                self.rebuild();
            }
        }
        self.settings.result_layout = ResultLayout::List;
        self.layout();

        // Real native menu pin action toggles ONLY the selected target path when two
        // synthetic apps start with different launcher pin states.
        let app_a = PathBuf::from(r"C:\Fixture\MenuFixture 00.lnk");
        let app_b = PathBuf::from(r"C:\Fixture\MenuFixture 01.lnk");
        AppHistory::toggle(&mut self.app_history.launcher, app_a.clone());
        self.rebuild();
        let pin_ok = if let Some(idx_b) = self
            .items
            .iter()
            .position(|(_, action)| matches!(action, Action::App(path) if path == &app_b))
        {
            self.select_row(idx_b);
            unsafe { SetFocus(self.search); }
            let pin_res = run_with_menu_smoke(self, "pin_res", MenuSmokeMode::SelectLauncherPin, |app| {
                dispatch_key(app, app.search, WM_KEYDOWN, VK_APPS);
            });
            let target_pinned = self.app_history.launcher.contains(&app_b);
            let other_untouched = self.app_history.launcher.contains(&app_a)
                && self.app_history.launcher.len() == 2
                && self.app_history.panel.is_empty();
            let focus_back = unsafe { GetFocus() == self.search };
            let ok = pin_res.menu_seen && !pin_res.watchdog && target_pinned && other_untouched && focus_back;
            Self::record_smoke(format_args!(
                "keyboard app menu pin action (real_win32_menu): menu_seen={} watchdog={} target_pinned={target_pinned} other_untouched={other_untouched} focus_back={focus_back}",
                pin_res.menu_seen, pin_res.watchdog
            ));
            ok
        } else {
            false
        };
        self.app_history = AppHistory::default();
        self.rebuild();

        let hosted = self.test && std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");

        // Foreground loss while a real Win32 menu is open must never steal foreground back.
        let mut draining_click_at = None;
        self.select_row(0);
        let other = unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                wide("Static").as_ptr(),
                wide("QingDock menu foreground fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                80,
                80,
                320,
                140,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            hwnd
        };
        let fg_loss_ok = if other.is_null() {
            false
        } else {
            let fg_loss = run_with_menu_smoke(
                self,
                "foreground-loss",
                MenuSmokeMode::SwitchForeground(other as usize),
                |app| {
                    dispatch_key(app, app.search, WM_KEYDOWN, VK_APPS);
                },
            );
            let ok = fg_loss.menu_seen
                && !fg_loss.watchdog
                && unsafe { GetForegroundWindow() == other && GetFocus() != self.search };
            Self::record_smoke(format_args!(
                "keyboard app menu foreground loss (real_win32_menu): menu_seen={} watchdog={} no_steal_fg={ok}",
                fg_loss.menu_seen, fg_loss.watchdog
            ));
            let draining_read_ok = !hosted || (ok && (|| -> Option<bool> {
                if self.selection_read.is_some() || self.view != View::Home { return None; }
                unsafe { SetFocus(other); }
                let origin = PickOrigin::read(other)?;
                let focused = native::focused_window(other);
                if focused.is_null() || unsafe { GetForegroundWindow() } != other { return None; }
                // Hold a synthetic capture at its real worker boundary. The
                // reply is sent explicitly after the menu, with no UIA or clipboard work.
                let request = INPUT_EPOCH.with(|epoch| {
                    epoch.invalidate();
                    epoch.current()
                });
                let cancel = Arc::new(AtomicBool::new(false));
                self.selection_read = Some(SelectionRead {
                    request, origin, focused: focused as usize, passive: true, cancel,
                });
                let held = |app: &Self| app.selection_read.as_ref().is_some_and(|read|
                    read.request == request && read.cancel.load(Ordering::Acquire));
                send(self.h, REOPEN_MSG, 0, 0);
                drain_pending_events(self);
                let recalled = held(self) && self.action_window_is_current(Surface::Launcher)
                    && !self.action_source_is_current(Surface::Launcher)
                    && unsafe { GetFocus() == self.search };
                let prior_opens = self.result_reflow_opens.replace(Vec::new());
                let mut receipt = (0, 0, 0, false);
                let menu_target = recalled && (|| -> Option<bool> {
                    self.select_row(0);
                    // Keep this real gesture away from the later List row-1 test.
                    let row = 3;
                    let (_, Action::App(expected)) = self.items.get(row)? else { return None; };
                    let expected = expected.clone();
                    let rect = self.results.visible_bounds(row)?;
                    let point = POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 };
                    let mut screen = point;
                    if self.results.hit(point) != Some(row)
                        || unsafe { ClientToScreen(self.results.hwnd(), &mut screen) } == 0
                    {
                        return None;
                    }
                    let menu = run_with_menu_smoke(self, "mouse_while_read_drains", MenuSmokeMode::Escape,
                        |app| { receipt = right_click(app, point); });
                    if receipt.0 != 0 { draining_click_at = Some(screen); }
                    Some(receipt == (2, 1, 1, true) && menu.menu_seen && menu.acted && !menu.watchdog
                        && menu.trace.track_calls == 1
                        && menu.trace.track_returned.is_some_and(|(_, command)| command == 0)
                        && self.selected_row() == row as isize
                        && matches!(self.items.get(row), Some((_, Action::App(path))) if path == &expected))
                })().unwrap_or(false);
                let held_after_menu = held(self);
                let menu_focus = unsafe { GetFocus() };
                let session = self.pick_session;
                let reply = self.bridge.tx.send(Worker::Selected(request, None,
                    Ok(Some("synthetic late selection".into())))).is_ok();
                if reply {
                    send(self.h, WORK_MSG, 0, 0);
                    drain_pending_events(self);
                }
                let drained = self.selection_read.is_none();
                let home_kept = self.action_window_is_current(Surface::Launcher)
                    && self.pick_session == session && !menu_focus.is_null()
                    && unsafe {
                        GetAncestor(menu_focus, GA_ROOT) == self.h && GetFocus() == menu_focus
                            && count_thread_popup_menus().0 == 0
                    };
                let no_open = self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty);
                self.result_reflow_opens = prior_opens;
                // Only the held fixture slot can be left over on error.
                if self.selection_read.as_ref().is_some_and(|read| read.request == request) {
                    self.selection_read = None;
                }
                Self::record_smoke(format_args!(
                    "home right-click while selection drains: recalled={recalled} receipt={receipt:?} menu_target={menu_target} held_after_menu={held_after_menu} late_reply={reply} drained={drained} home_kept={home_kept} no_open={no_open}"
                ));
                Some(recalled && menu_target && held_after_menu && reply && drained && home_kept && no_open)
            })().unwrap_or(false));
            unsafe { DestroyWindow(other); }
            ok && draining_read_ok
        };

        // Synthetic WM_IME_NOTIFY candidate window with empty composition string
        // (not a substitute for real Microsoft Pinyin / third-party IME hardware tests).
        self.reveal();
        self.select_row(0);
        unsafe { SetFocus(self.search); }
        send(self.search, WM_IME_NOTIFY, IMN_OPENCANDIDATE, 1);
        dispatch_key(self, self.search, WM_KEYDOWN, VK_ESCAPE);
        let ime_esc_stays = unsafe { IsWindowVisible(self.h) != 0 } && self.view == View::Home;
        let ime_shift_f10 = run_with_menu_smoke(self, "ime_shift_f10", MenuSmokeMode::WatchdogOnly, |app| {
            let _ = dispatch_shift_f10(app, app.search, WM_SYSKEYDOWN);
        });
        let ime_apps = run_with_menu_smoke(self, "ime_apps", MenuSmokeMode::WatchdogOnly, |app| {
            dispatch_key(app, app.search, WM_KEYDOWN, VK_APPS);
        });
        let ime_ctx_results = run_with_menu_smoke(self, "ime_ctx_results", MenuSmokeMode::WatchdogOnly, |app| {
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            msg.hwnd = app.h;
            msg.message = WM_CONTEXTMENU;
            msg.wParam = app.results.hwnd() as usize;
            msg.lParam = -1;
            app.dispatch_native_message(&msg);
        });
        let ime_ctx_search = run_with_menu_smoke(self, "ime_ctx_search", MenuSmokeMode::WatchdogOnly, |app| {
            send(app.search, WM_CONTEXTMENU, app.search as usize, -1);
        });
        send(self.search, WM_IME_NOTIFY, IMN_CLOSECANDIDATE, 1);
        dispatch_key(self, self.search, WM_KEYDOWN, VK_ESCAPE);
        let ime_close_restores_esc = unsafe { IsWindowVisible(self.h) == 0 };
        let ime_ok = ime_esc_stays
            && !ime_shift_f10.menu_seen
            && !ime_shift_f10.watchdog
            && !ime_apps.menu_seen
            && !ime_apps.watchdog
            && !ime_ctx_results.menu_seen
            && !ime_ctx_results.watchdog
            && !ime_ctx_search.menu_seen
            && !ime_ctx_search.watchdog
            && ime_close_restores_esc;
        Self::record_smoke(format_args!(
            "keyboard app menu synthetic_ime_notify (not real IME): esc_stays={ime_esc_stays} shift_f10_blocked={} apps_blocked={} ctx_results_blocked={} ctx_search_blocked={} close_restores_esc={ime_close_restores_esc}",
            !ime_shift_f10.menu_seen && !ime_shift_f10.watchdog,
            !ime_apps.menu_seen && !ime_apps.watchdog,
            !ime_ctx_results.menu_seen && !ime_ctx_results.watchdog,
            !ime_ctx_search.menu_seen && !ime_ctx_search.watchdog,
        ));

        let saved_pins = std::mem::take(&mut self.pins);
        let panel_pin_ok = (|| -> Option<bool> {
            self.capture_done(Ok(String::new()));
            drain_pending_events(self);
            let id = plugins::SYSTEM_RESOURCE;
            let row_of = |app: &Self, id: &str| app.items.iter().position(|(_, action)|
                matches!(action, Action::Registered(hit) if hit.id == id));
            let right_click = |app: &mut Self| {
                if let Some(row) = row_of(app, id).and_then(|i| app.row_bounds(i)) {
                    let point = (row.left + 12, (row.top + row.bottom) / 2);
                    app.send_pick_mouse_fixture(WM_RBUTTONDOWN, point, 9600);
                    app.send_pick_mouse_fixture(WM_RBUTTONUP, point, 9610);
                }
            };
            let other_id = "core/panel/settings";
            self.select_row(row_of(self, other_id)?);
            let cancelled = run_with_menu_smoke(self, "panel-pin-cancel", MenuSmokeMode::Escape, right_click);
            let cancel_ok = cancelled.menu_seen && !cancelled.watchdog
                && !self.pins.pinned(Surface::Selection, id)
                && get(self.buttons[5]) == "固定";
            self.select_row(row_of(self, other_id)?);
            let chosen = run_with_menu_smoke(self, "panel-pin",
                MenuSmokeMode::SelectPanelPin { invalidate: false }, right_click);
            let pinned = chosen.menu_seen && !chosen.watchdog
                && chosen.trace.track_returned.is_some_and(|(_, command)| command == 2)
                && self.pins.pinned(Surface::Selection, id)
                && !self.pins.pinned(Surface::Launcher, id)
                && !self.pins.pinned(Surface::Selection, other_id)
                && get(self.buttons[5]) == "取消固定";
            let list = self.list;
            dispatch_key(self, list, WM_KEYDOWN, VK_F2);
            let keyboard = !self.pins.pinned(Surface::Selection, id)
                && get(self.buttons[5]) == "固定";
            let held_key = !hosted || self.exercise_held_pin_key(list, Surface::Selection, id, other_id);
            let no_run = self.view == View::Pick && self.busy.is_none();
            let stale = run_with_menu_smoke(self, "panel-pin-stale",
                MenuSmokeMode::SelectPanelPin { invalidate: true }, right_click);
            let stale_rejected = stale.menu_seen && !stale.watchdog
                && stale.trace.track_returned.is_some_and(|(_, command)| command == 2)
                && !self.pins.pinned(Surface::Selection, id) && self.busy.is_none();
            Self::record_smoke(format_args!(
                "panel action pin: cancel={cancel_ok} right_click_only_target={pinned} f2_unpins={keyboard} stale_rejected={stale_rejected} no_execution={no_run}"
            ));
            Some(cancel_ok && pinned && keyboard && held_key && stale_rejected && no_run)
        })().unwrap_or(false);
        self.pins = saved_pins;

        let grid_inputs_ok = (|| -> Option<bool> {
            let home_layout = self.settings.result_layout;
            let home_json = serde_json::to_string(&home_layout).ok()?;
            let legacy = format!("{{\"ResultLayout\":{home_json},\"UnrelatedFixture\":true}}\n");
            let root = std::env::temp_dir().join(format!("QingDock-PanelLayout-{}", std::process::id()));
            std::fs::create_dir(&root).ok()?;
            let path = root.join("config.json");
            if std::fs::write(&path, &legacy).is_err() {
                let _ = std::fs::remove_dir_all(&root);
                Self::record_smoke(format_args!("pick grid persistence: fixture_config=false"));
                return None;
            }
            let previous_config = std::mem::replace(&mut self.config, path);
            let previous_revision = self.config_revision.replace(ConfigRevision::File(legacy));
            let registry = std::mem::take(&mut self.registry);
            let apps = std::mem::take(&mut self.apps);
            let history = std::mem::take(&mut self.app_history);
            let prior_opens = self.result_reflow_opens.replace(Vec::new());
            let preference = self.settings.panel_grid;
            self.settings.panel_grid = false;
            let checked = (|| -> Option<bool> {
                use windows_sys::Win32::UI::Controls::{LVIR_ICON, LVM_GETITEMRECT};
                for row in 0..9 {
                    let path = PathBuf::from(format!(r"C:\QingDock-fixture\grid-{row}.lnk"));
                    self.apps.push(IndexedApp { label: "同名动作".into(), search: SearchKey::new("同名动作"), path });
                }
                self.app_history.panel = self.apps.iter().take(5).map(|app| app.path.clone()).collect();
                self.capture_done(Ok(String::new()));
                drain_pending_events(self);
                let stored = |app: &Self, grouped| ConfigRevision::read(&app.config)
                    .and_then(|revision| revision.settings())
                    .is_ok_and(|saved| saved.panel_grid == grouped && saved.result_layout == home_layout);
                let list_default = stored(self, false) && self.pick_grid.is_none()
                    && unsafe { IsWindowVisible(self.list) != 0 };
                let choose_layout = |app: &mut Self, case: &str| {
                    let menu = run_with_menu_smoke(app, case, MenuSmokeMode::SelectPickGrid, |app| {
                        let button = app.more;
                        unsafe { SetFocus(button); }
                        let msg = MSG { hwnd: app.h, message: WM_CONTEXTMENU, wParam: button as usize,
                            lParam: -1, ..unsafe { std::mem::zeroed() } };
                        app.dispatch_native_message(&msg);
                    });
                    menu.menu_seen && !menu.watchdog
                        && menu.trace.track_returned.is_some_and(|(_, id)| id == i32::from(NAV_PICK_GRID))
                };
                let opted = choose_layout(self, "pick-grid-more") && stored(self, true)
                    && self.settings.panel_grid && self.pick_grid.is_some()
                    && unsafe { IsWindowVisible(self.list) == 0 && GetFocus() == self.active_results() };
                let point = |app: &Self, row| {
                    let grid = app.pick_grid.as_ref()?;
                    let mut r = RECT { left: LVIR_ICON as i32, ..unsafe { std::mem::zeroed() } };
                    (send(grid.window, LVM_GETITEMRECT, row, &mut r as *mut RECT as isize) != 0)
                        .then_some(((r.left + r.right) / 2, (r.top + r.bottom) / 2))
                };
                if !list_default || !opted {
                    Self::record_smoke(format_args!(
                        "pick grid inputs: default={list_default} opted={opted} stored_grid={}",
                        stored(self, true)
                    ));
                    return Some(false);
                }
                let first = point(self, 0)?;
                let last = point(self, 4)?;
                let second = point(self, 1)?;
                let step = self.pick_grid.as_ref()?.plan.slot.0;
                let blank = (last.0 + step, last.1);
                let before = self.selected_row();
                self.send_pick_mouse_fixture(WM_LBUTTONDOWN, blank, 100);
                self.send_pick_mouse_fixture(WM_LBUTTONUP, blank, 110);
                self.send_pick_mouse_fixture(WM_LBUTTONDOWN, first, 1000);
                self.send_pick_mouse_fixture(WM_LBUTTONUP, second, 1010);
                let untouched = self.selected_row() == before && self.result_reflow_opens.as_ref()?.is_empty();
                self.send_pick_mouse_fixture(WM_LBUTTONDOWN, last, 2000);
                self.send_pick_mouse_fixture(WM_LBUTTONUP, last, 2010);
                let click_target = std::mem::take(self.result_reflow_opens.as_mut()?)
                    == [(self.app_history.panel[4].clone(), false)];
                let menu = run_with_menu_smoke(self, "pick-grid-row-menu", MenuSmokeMode::Escape, |app| {
                    app.send_pick_mouse_fixture(WM_RBUTTONDOWN, second, 2500);
                    app.send_pick_mouse_fixture(WM_RBUTTONUP, second, 2510);
                });
                let menu_target = menu.menu_seen && !menu.watchdog && menu.trace.track_calls == 1
                    && self.selected_row() == 1 && self.result_reflow_opens.as_ref()?.is_empty();

                self.send_pick_mouse_fixture(WM_LBUTTONDOWN, last, 3000);
                let generation = self.pick_generation;
                self.app_history.panel.reverse();
                self.rebuild();
                self.refresh_pick();
                drain_pending_events(self);
                self.send_pick_mouse_fixture(WM_LBUTTONUP, point(self, 4)?, 3010);
                let stale = self.pick_generation != generation && self.result_reflow_opens.as_ref()?.is_empty();

                let grid = self.active_results();
                self.select_row(0);
                dispatch_key(self, grid, WM_KEYDOWN, VK_RIGHT);
                let right = self.selected_row() == 1;
                dispatch_key(self, grid, WM_KEYDOWN, VK_DOWN);
                let arrows = right && self.selected_row() == 4;
                dispatch_key(self, grid, WM_KEYDOWN, VK_RETURN);
                let enter_target = std::mem::take(self.result_reflow_opens.as_mut()?)
                    == [(self.app_history.panel[4].clone(), false)];

                self.app_history.panel = self.apps.iter().map(|app| app.path.clone()).collect();
                self.rebuild();
                self.refresh_pick();
                drain_pending_events(self);
                let fallback = self.settings.panel_grid && self.pick_grid.is_none() && self.items.len() == 9
                    && unsafe { IsWindowVisible(self.list) != 0 } && stored(self, true);
                self.app_history.panel.truncate(5);
                self.rebuild();
                self.refresh_pick();
                drain_pending_events(self);
                let recovered = self.pick_grid.is_some() && self.items.len() == 5;
                let grid = self.active_results();
                dispatch_key(self, grid, WM_KEYDOWN, VK_ESCAPE);
                let escape = unsafe { IsWindowVisible(self.h) == 0 } && self.settings.panel_grid;
                Self::record_smoke(format_args!(
                    "pick grid inputs: default={list_default} opted={opted} blank_mismatch={untouched} click={click_target} menu_target={menu_target} stale={stale} arrows={arrows} enter={enter_target} fallback={fallback} recovered={recovered} escape={escape}"
                ));
                let saved_grid = std::fs::read_to_string(&self.config).ok()?;
                self.capture_done(Ok(String::new()));
                drain_pending_events(self);
                let reopened = self.pick_grid.is_some() && stored(self, true);
                let external = format!("{saved_grid}\n");
                std::fs::write(&self.config, &external).ok()?;
                let conflict = choose_layout(self, "pick-grid-save-conflict")
                    && get(self.status).starts_with(PANEL_GRID_SAVE_FAILED)
                    && self.settings.panel_grid && self.pick_grid.is_some()
                    && std::fs::read_to_string(&self.config).is_ok_and(|raw| raw == external);
                std::fs::write(&self.config, saved_grid).ok()?;
                let stored_list = choose_layout(self, "pick-grid-save-list")
                    && !self.settings.panel_grid && self.pick_grid.is_none() && stored(self, false)
                    && !get(self.status).starts_with(PANEL_GRID_SAVE_FAILED);
                let home_kept = self.settings.result_layout == home_layout;
                Self::record_smoke(format_args!(
                    "pick grid persistence: grid_reopened={reopened} fallback_kept_grid={fallback} conflict_kept_grid={conflict} stored_list={stored_list} home_kept={home_kept}"
                ));
                Some(list_default && opted && untouched && click_target && menu_target && stale && arrows && enter_target
                    && fallback && recovered && escape && reopened && conflict && stored_list && home_kept)
            })().unwrap_or(false);
            self.settings.panel_grid = preference;
            self.config = previous_config;
            self.config_revision = previous_revision;
            let _ = std::fs::remove_dir_all(&root);
            self.switch(View::Home);
            self.registry = registry;
            self.apps = apps;
            self.app_history = history;
            self.result_reflow_opens = prior_opens;
            self.rebuild();
            Some(checked)
        })().unwrap_or(false);

        let native_mouse_ok = if hosted {
            let registry = std::mem::take(&mut self.registry);
            let prior_opens = self.result_reflow_opens.replace(Vec::new());
            self.apps.truncate(2);
            self.switch(View::Home);
            self.reveal();
            set(self.search, "MenuFixture");
            drain_pending_events(self);
            let checked = (|| -> Option<bool> {
                let mut ok = true;
                for layout in [ResultLayout::List, ResultLayout::Grouped] {
                    self.settings.result_layout = layout;
                    self.layout();
                    if self.results.count() != 2 || self.items.len() != 2 { return None; }
                    let Action::App(target) = &self.items[1].1 else { return None; };
                    let target = target.clone();
                    let first = self.results.visible_bounds(0)?;
                    let second = self.results.visible_bounds(1)?;
                    let row = POINT { x: (second.left + second.right) / 2, y: (second.top + second.bottom) / 2 };
                    let mut client = RECT::default();
                    if unsafe { GetClientRect(self.results.hwnd(), &mut client) } == 0 { return None; }
                    let content_end = first.bottom.max(second.bottom);
                    let blank = POINT { x: client.right / 2, y: (content_end + client.bottom) / 2 };
                    if blank.y <= content_end || blank.y >= client.bottom
                        || self.results.hit(row) != Some(1) || self.results.hit(blank).is_some()
                    {
                        Self::record_smoke(format_args!("home native right-click: layout={layout:?} missing row or blank geometry"));
                        return None;
                    }
                    if let Some(previous) = draining_click_at.filter(|_| layout == ResultLayout::List) {
                        use windows_sys::Win32::UI::HiDpi::GetSystemMetricsForDpi;
                        let hwnd = self.results.hwnd();
                        let mut screen = row;
                        if unsafe { ClientToScreen(hwnd, &mut screen) } == 0 { return None; }
                        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                        let (width, height) = unsafe {
                            (GetSystemMetricsForDpi(SM_CXDOUBLECLK, dpi),
                             GetSystemMetricsForDpi(SM_CYDOUBLECLK, dpi))
                        };
                        let dx = screen.x.abs_diff(previous.x);
                        let dy = screen.y.abs_diff(previous.y);
                        // Require more than the whole rectangle along either axis.
                        let isolated = width > 0 && height > 0
                            && (dx > width as u32 || dy > height as u32);
                        Self::record_smoke(format_args!(
                            "home native right-click isolation: dx={dx} dy={dy} double_click_size=({width},{height}) isolated={isolated}"
                        ));
                        if !isolated { return Some(false); }
                    }
                    for (name, point, on_row) in [("row", row, true), ("blank", blank, false)] {
                        self.select_row(0);
                        unsafe { SetFocus(self.search); }
                        send(self.search, EM_SETSEL, 2, 6);
                        let before = (get(self.search), self.search_selection());
                        if self.selected_row() != 0 || before.0 != "MenuFixture" || before.1 != (2, 6)
                            || unsafe { GetFocus() != self.search }
                        {
                            return None;
                        }
                        let mut receipt = (0, 0, 0, false);
                        let mode = if on_row { MenuSmokeMode::Escape } else { MenuSmokeMode::WatchdogOnly };
                        let menu = run_with_menu_smoke(self, name, mode, |app| {
                            receipt = right_click(app, point);
                        });
                        let trace = menu.trace;
                        let observed = (trace.track_calls, trace.track_returns, trace.peak_popups, trace.escape_posts);
                        let closed = unsafe {
                            count_thread_popup_menus().0 == 0 && GetForegroundWindow() == self.h
                                && IsWindowVisible(self.h) != 0
                        } && self.view == View::Home;
                        let popup_ok = if on_row {
                            menu.menu_seen && observed == (1, 1, 1, 1)
                                && trace.track_returned.is_some_and(|(_, command)| command == 0)
                        } else { !menu.menu_seen && observed == (0, 0, 0, 0) };
                        let target_ok = !on_row || (self.selected_row() == 1
                            && matches!(self.items.get(1), Some((_, Action::App(path))) if path == &target));
                        let draft_kept = (get(self.search), self.search_selection()) == before;
                        Self::record_smoke(format_args!(
                            "home native right-click: layout={layout:?} point={name} sent_down_up_owned={receipt:?} calls_returns_peak_escapes={observed:?} closed={closed} target_ok={target_ok} draft_kept={draft_kept} watchdog={}",
                            menu.watchdog,
                        ));
                        // Never count silence as success when delivery was not observed.
                        if receipt != (2, 1, 1, true) { return Some(false); }
                        ok &= popup_ok && !menu.watchdog && closed && target_ok && draft_kept;
                    }
                }

                // Same display label and query, different paths. A synthetic
                // successful app receipt makes the old row 1 the new row 0.
                for app in &mut self.apps {
                    app.label = "MenuFixture".into();
                    app.search = SearchKey::new(&app.label);
                }
                let first = self.apps.first()?.path.clone();
                let recent = self.apps.get(1)?.path.clone();
                let ordered = |app: &Self, left: &Path, right: &Path| {
                    matches!(app.items.as_slice(), [(a, Action::App(p)), (b, Action::App(q))]
                        if a == b && p.as_path() == left && q.as_path() == right)
                };
                for layout in [ResultLayout::List, ResultLayout::Grouped] {
                    self.app_history = AppHistory::default();
                    self.settings.result_layout = layout;
                    self.rebuild();
                    self.layout();
                    self.focus();
                    self.select_row(1);
                    send(self.search, EM_SETSEL, 2, 6);
                    drain_pending_events(self);
                    let results = self.results.hwnd();
                    let rect = self.results.visible_bounds(1)?;
                    let point = POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 };
                    if !ordered(self, &first, &recent) || self.selected_row() != 1
                        || self.results.hit(point) != Some(1)
                        || unsafe { GetForegroundWindow() != self.h || GetFocus() != self.search }
                    {
                        Self::record_smoke(format_args!("home right-click recency: layout={layout:?} setup=false"));
                        return Some(false);
                    }
                    let notify = |app: &Self| {
                        let mut note = NMITEMACTIVATE {
                            hdr: NMHDR { hwndFrom: results, idFrom: RESULTS as usize, code: NM_RCLICK },
                            iItem: -1, ptAction: point, ..unsafe { std::mem::zeroed() }
                        };
                        send(app.h, WM_NOTIFY, RESULTS as usize, &mut note as *mut _ as isize);
                    };
                    self.app_history.touch(&recent);
                    self.save_completed_use();
                    // Both native callbacks enqueue only. The ordinary App
                    // dispatcher runs the recall and MRU rebuild before the click.
                    send(self.h, REOPEN_MSG, 0, 0);
                    let input = INPUT_EPOCH.with(InputEpoch::current);
                    let rows = HOME_RESULT_ROWS.with(Cell::get);
                    notify(self);
                    let queued = EVENTS.with(|queue| {
                        let queue = queue.borrow();
                        let recall = queue.iter().position(|event| matches!(event, Event::Reopen));
                        let pointer = queue.iter().position(|event| matches!(event,
                            Event::HomePointerMenu { window, row: 1, input: i, rows: r, .. }
                                if *window == results as usize && *i == input && *r == rows));
                        recall.zip(pointer).is_some_and(|(recall, pointer)| recall < pointer)
                    });
                    let stale = run_with_menu_smoke(self, "mouse_mru_stale", MenuSmokeMode::WatchdogOnly,
                        drain_pending_events);
                    let reranked = ordered(self, &recent, &first) && self.results.hit(point) == Some(1)
                        && self.selected_row() == 0 && HOME_RESULT_ROWS.with(Cell::get) != rows
                        && self.action_source_is_current(Surface::Launcher)
                        && INPUT_EPOCH.with(InputEpoch::current) == input;
                    let stale_blocked = !stale.menu_seen && !stale.watchdog && stale.trace.track_calls == 0;
                    let fresh_target = queued && reranked && stale_blocked && {
                        let fresh = run_with_menu_smoke(self, "mouse_mru_fresh",
                            MenuSmokeMode::SelectLauncherPin, |app| {
                                notify(app);
                                drain_pending_events(app);
                            });
                        fresh.menu_seen && fresh.acted && !fresh.watchdog && fresh.trace.track_calls == 1
                            && fresh.trace.track_returned.is_some_and(|(_, command)| command == 3)
                            && self.app_history.launcher.as_slice() == std::slice::from_ref(&first)
                    };
                    let draft_kept = get(self.search) == "MenuFixture" && self.search_selection() == (2, 6);
                    Self::record_smoke(format_args!(
                        "home right-click recency: layout={layout:?} queued={queued} reranked={reranked} stale_blocked={stale_blocked} fresh_pin_target={fresh_target} draft_kept={draft_kept}"
                    ));
                    ok &= queued && reranked && stale_blocked && fresh_target && draft_kept;
                }
                Some(ok)
            })().unwrap_or(false);
            let no_open = self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty);
            Self::record_smoke(format_args!("home native right-click: verified={checked} no_open={no_open}"));
            self.result_reflow_opens = prior_opens;
            self.registry = registry;
            checked && no_open
        } else { true };

        let narrow_layout_menu = if std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
        {
            self.reveal();
            let (saved, shrunk, focused_segment) = unsafe {
                let segment = self.home_layout_buttons[0];
                SetFocus(segment);
                let focused_segment = IsWindowVisible(segment) != 0 && GetFocus() == segment;
                let mut rect = RECT::default();
                let read = GetWindowRect(self.h, &mut rect) != 0;
                let dpi = GetDpiForWindow(self.h).max(96) as i32;
                let moved = read && SetWindowPos(self.h, null_mut(), 0, 0, 470 * dpi / 96,
                    rect.bottom - rect.top,
                    SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSENDCHANGING) != 0;
                (rect, moved, focused_segment)
            };
            drain_pending_events(self);
            let hidden = self.home_layout_buttons.iter().all(|&b| unsafe { IsWindowVisible(b) == 0 });
            let actual_choices = unsafe {
                let menu = CreatePopupMenu();
                if menu.is_null() { false } else {
                    let listed = self.append_home_layout_menu(menu) && HOME_LAYOUT_CHOICES.iter()
                        .all(|&(id, mode, _, _)| {
                            let flags = GetMenuState(menu, id as u32, MF_BYCOMMAND);
                            flags != u32::MAX && (flags & MF_CHECKED != 0) == (mode == self.settings.result_layout)
                        });
                    DestroyMenu(menu);
                    listed
                }
            };
            let target = self.more;
            let focused = focused_segment && unsafe { GetFocus() == target && GetForegroundWindow() == self.h };
            let mut tab = self.search;
            let mut hidden_not_tabbed = true;
            for _ in 0..24 {
                tab = unsafe { GetNextDlgTabItem(self.h, tab, 0) };
                if tab.is_null() || tab == self.search { break; }
                hidden_not_tabbed &= !self.home_layout_buttons.contains(&tab);
            }
            let opened = shrunk && hidden && actual_choices && focused && hidden_not_tabbed && {
                let outcome = run_with_menu_smoke(self, "home-layout-narrow", MenuSmokeMode::Escape, |app| {
                    dispatch_key(app, target, WM_KEYDOWN, VK_APPS);
                });
                dispatch_key(self, target, WM_KEYUP, VK_APPS);
                outcome.menu_seen && outcome.acted && !outcome.watchdog && outcome.trace.track_calls == 1
            };
            let before_mode = self.settings.result_layout;
            let (mode, command) = if before_mode == ResultLayout::List {
                (ResultLayout::Grouped, NAV_HOME_GROUPED)
            } else {
                (ResultLayout::List, NAV_HOME_LIST)
            };
            let panel_grid = self.settings.panel_grid;
            let root = std::env::temp_dir().join(format!("QingDock-HomeLayoutMenu-{}", std::process::id()));
            let selected = opened && self.launcher_object.kind() == InputKind::None
                && std::fs::create_dir(&root).is_ok() && {
                let config = root.join("config.json");
                let initial = format!(
                    "{{ \"ResultLayout\" : \"{before_mode:?}\", \"PanelGrid\":{panel_grid}, \"OtherFixture\":[1,2] }}\n"
                );
                let expected = initial.replace(&format!("\"{before_mode:?}\""), &format!("\"{mode:?}\""));
                let seeded = std::fs::write(&config, &initial).is_ok();
                let accepted = seeded && {
                    let old_config = std::mem::replace(&mut self.config, config.clone());
                    let old_revision = self.config_revision.replace(ConfigRevision::File(initial));
                    let old_opens = self.result_reflow_opens.replace(Vec::new());
                    send(self.search, EM_SETSEL, 2, 6);
                    unsafe { SetFocus(target); }
                    let range = self.search_selection();
                    let query = get_units(self.search);
                    let row = self.selected_row();
                    let selected_action = self.items.get(row as usize).map(|(_, action)| action.clone());
                    let input = INPUT_EPOCH.with(InputEpoch::current);
                    let geometry = HOME_RESULT_ROWS.with(Cell::get);
                    let (index, catalog, next) = (self.index_gen, self.catalog_revision, self.next);
                    let history = self.app_history.json().ok();
                    let outcome = run_with_menu_smoke(
                        self, "home-layout-narrow-select", MenuSmokeMode::SelectHomeLayout(command), |app| {
                            dispatch_key(app, target, WM_KEYDOWN, VK_APPS);
                        });
                    dispatch_key(self, target, WM_KEYUP, VK_APPS);
                    let command_exact = outcome.menu_seen && outcome.acted && !outcome.watchdog
                        && outcome.trace.track_calls == 1 && outcome.trace.layout_enter == Some(command)
                        && outcome.trace.track_returned.is_some_and(|(_, id)| id == i32::from(command));
                    let exact_save = std::fs::read_to_string(&config).is_ok_and(|s| s == expected)
                        && self.config_revision.as_ref() == Some(&ConfigRevision::File(expected));
                    let selection_kept = match (selected_action.as_ref(), self.items.get(self.selected_row() as usize)) {
                        (Some(old), Some((_, current))) => old.same_target(current),
                        (None, None) => true,
                        _ => false,
                    };
                    let retained = range == (2, 6) && self.search_selection() == range
                        && get_units(self.search) == query && self.selected_row() == row && selection_kept
                        && unsafe { GetFocus() == target && GetForegroundWindow() == self.h }
                        && INPUT_EPOCH.with(InputEpoch::current) == input;
                    let applied = self.view == View::Home && self.settings.result_layout == mode
                        && self.results.mode() == mode && self.settings.panel_grid == panel_grid
                        && HOME_RESULT_ROWS.with(Cell::get) != geometry;
                    let quiet = self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty)
                        && self.busy.is_none() && self.next == next && self.index_gen == index
                        && self.catalog_revision == catalog && history.is_some() && self.app_history.json().ok() == history;
                    Self::record_smoke(format_args!(
                        "home inline narrow choice: command_exact={command_exact} saved={exact_save} retained={retained} applied={applied} quiet={quiet}"
                    ));
                    self.result_reflow_opens = old_opens;
                    self.config = old_config;
                    self.config_revision = old_revision;
                    command_exact && exact_save && retained && applied && quiet
                };
                let _ = std::fs::remove_dir_all(root);
                accepted
            };
            let narrow_tab = shrunk && hidden && selected && {
                self.focus();
                let draft = (get_units(self.search), self.search_selection(), self.selected_row());
                let forward = self.smoke_home_tab(false) == Some(self.results.hwnd());
                let after_forward = self.search_selection();
                let reverse = forward && self.smoke_home_tab(true) == Some(self.search);
                let after_reverse = self.search_selection();
                let unchanged = (get_units(self.search), after_reverse, self.selected_row()) == draft;
                Self::record_smoke(format_args!(
                    "home native tab narrow ranges: forward={forward} reverse={reverse} preserved={unchanged} before={:?} in_results={after_forward:?} returned={after_reverse:?}",
                    draft.1
                ));
                forward && reverse && after_forward == draft.1 && unchanged
            };
            Self::record_smoke(format_args!("home native tab narrow: round_trip={narrow_tab}"));
            let restored = !shrunk || unsafe { SetWindowPos(self.h, null_mut(), 0, 0, saved.right - saved.left,
                saved.bottom - saved.top, SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER) != 0 };
            drain_pending_events(self);
            let restored_buttons = selected && HOME_LAYOUT_CHOICES.into_iter().zip(self.home_layout_buttons)
                .all(|((_, choice, off, on), button)| {
                    let current = choice == mode;
                    let label = if current { on } else { off };
                    get(button) == label && unsafe { IsWindowVisible(button) != 0
                        && (GetWindowLongPtrW(button, GWLP_USERDATA) != 0) == current }
                });
            Self::record_smoke(format_args!(
                "home inline layout narrow: shrunk={shrunk} hidden={hidden} checked_choices={actual_choices} rehomed_focus={focused} hidden_not_tabbed={hidden_not_tabbed} keyboard_popup={opened} keyboard_selection={selected} restored={restored} restored_buttons={restored_buttons}"
            ));
            shrunk && hidden && actual_choices && focused && hidden_not_tabbed
                && opened && selected && narrow_tab && restored && restored_buttons
        } else { true };

        self.settings.result_layout = old_mode;
        self.app_history = old_history;
        self.apps = old_apps;
        set(self.search, "");
        drain_pending_events(self);
        self.switch(View::Home);
        self.rebuild();
        self.layout();
        self.reveal();
        let observer_removed = unsafe {
            RemoveWindowSubclass(self.h, Some(menu_smoke_owner_proc), MENU_SMOKE_SUBCLASS) != 0
        };
        layouts_ok && mouse_ok && native_mouse_ok && pin_ok && panel_pin_ok && grid_inputs_ok && fg_loss_ok && ime_ok && narrow_layout_menu && observer_removed
    }

    fn smoke(&mut self) -> bool {
        let navigation = self.exercise_navigation();
        let resources = self.exercise_window_resource_lifetimes();
        let launcher = self.exercise_launcher();
        let home_help = self.exercise_home_help();
        let result_reflow = self.exercise_v03_result_reflow();
        let keyboard_app_menu = self.exercise_keyboard_app_menu();
        let action_pins = self.exercise_registered_pins();
        let index_selection = self.exercise_index_selection();
        let scroll = self.exercise_scroll_response();
        let panel = self.exercise_pick();
        let typed_input = self.exercise_typed_input();
        let file_drop = self.exercise_native_file_drop();
        let panel_click = self.exercise_panel_mouse_actions();
        let plugin_management = self.exercise_plugin_management() && self.exercise_plugin_return_routes()
            && self.exercise_pristine_plugin_reload() == Some(true);
        let url_candidates = self.exercise_url_candidates();
        let translation_completion = self.exercise_selection_translation();
        let home_translation = self.exercise_home_translation();
        let side_button = self.exercise_side_button_selection();
        let selection_whitespace = self.exercise_selection_whitespace();
        let first_outside_click = self.exercise_cross_process_outside_click();
        let async_paste = self.exercise_delayed_launcher_paste();
        let panel_execution = self.exercise_panel_execution();
        let object_copy = self.exercise_native_object_copy();
        set(self.search, "rw 测试");
        self.rebuild();
        let first = matches!(self.items.first(),Some((_,Action::Registered(m))) if matches!(m.run,Run::Preset(_)) && m.input=="测试");
        let search_name = settings_ui::smoke_accessible_name(self.search, "搜索应用和操作");
        Self::record_smoke(format_args!("launcher search accessible name={search_name}"));
        let old = self.settings.presets[1].clone();
        self.conv.clear_for(old);
        self.conv.text = "先前回答".into();
        self.conv.last = "原答".into();
        self.settings.auto_translate = false;
        self.capture_done(Ok("sample English sentence".into()));
        let preserved =
            self.conv.text == "先前回答" && self.conv.last == "原答" && self.view == View::Pick;
        self.switch(View::Answer);
        let round_trip = get(self.text) == "先前回答";
        self.switch(View::Quick);
        let compact = get(self.text) == "原答";
        self.conv.last.push_str("；第二段");
        self.schedule_output();
        self.conv.last.push_str("；第三段");
        self.schedule_output();
        let coalesced = self.output_pending && get(self.text) == "原答";
        let frame = self.event(Event::OutputFrame).is_ok()
            && !self.output_pending
            && get(self.text) == "原答；第二段；第三段";
        let restored =
            self.activate().is_ok() && self.view == View::Answer && get(self.text) == "先前回答";
        let basics = first && preserved && round_trip && compact && coalesced && frame && restored;
        Self::record_smoke(format_args!("base: first={first} preserved={preserved} round_trip={round_trip} compact={compact} coalesced={coalesced} frame={frame} restored={restored}"));
        self.reveal();
        let categories = settings_ui::smoke_compact_categories(self.h, &self.settings);
        Self::record_smoke(format_args!("settings compact category notifications: {categories:?}"));
        let footer = settings_ui::smoke_focused_footer_resize(self.h, &self.settings);
        Self::record_smoke(format_args!("settings focused footer resize: {footer:?}"));
        let settings = settings_ui::smoke(self.h, &self.settings) && categories.is_ok() && footer.is_ok();
        Self::record_smoke(format_args!("settings={settings}"));
        let settings_theme = self.exercise_settings_theme_broadcast();
        let config_conflict = self.exercise_config_conflict();
        let sys_precedence = self.exercise_sys_shortcut_precedence();
        let shortcut_history = self.exercise_shortcut_history();
        let launcher_recency = self.exercise_launcher_recency();
        let ai = self.exercise_ai_workflow();
        let recovery = ai && self.exercise_failed_ai_navigation();
        let reading_position = self.exercise_output_reading_position() && self.exercise_quick_expand_tail();
        let transcript = self.exercise_long_transcript();
        let reply_save = self.exercise_reply_save();
        let command = self.exercise_command_workflow().unwrap_or(false);
        Self::record_smoke(format_args!("legacy: ai={ai}, recovery={recovery}, transcript={transcript}, command={command}"));
        // Keep the search clear fixture's own theme, rows and input changes
        // separate from the preceding native pointer scenarios.
        let home_clear = self.exercise_home_search_clear();
        self.observe_reply_refresh_cost();
        let reopen = Self::exercise_reopen_workflow();
        navigation && resources && launcher && home_help && home_clear && result_reflow && keyboard_app_menu && action_pins && index_selection && scroll && panel && typed_input && file_drop && panel_click && plugin_management && url_candidates && translation_completion && home_translation && side_button && selection_whitespace && first_outside_click && async_paste && panel_execution && object_copy && basics && search_name && settings && settings_theme && config_conflict && sys_precedence && shortcut_history && launcher_recency && ai && recovery && reading_position && transcript && reply_save && command && reopen
    }
}
impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            if !self.test {
                mouse::uninstall();
                self.tray(false);
                self.hotkeys.clear(self.h);
            }
            if let Some(j) = &self.busy {
                j.cancel.store(true, Ordering::Relaxed);
            }
            if let Some(job) = &self.plugin_import_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            if !self.home_help_tip.is_null() { DestroyWindow(self.home_help_tip); }
            if !self.tooltip.is_null() { DestroyWindow(self.tooltip); }
            self.settings_panel = None;
            self.pick_grid = None;
            self.icons.shutdown();
            DestroyWindow(self.h);
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
    }
}

fn app_index_due(last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    const REFRESH_AFTER: std::time::Duration = std::time::Duration::from_secs(120);
    last.is_none_or(|when| now.saturating_duration_since(when) >= REFRESH_AFTER)
}

// Compare the running executable, not its name: starting a preview copied
// to a new folder must not silently open the previous build.
unsafe fn is_same_executable(pid: u32, executable: &[u16]) -> bool {
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() { return false; }
    let mut path = vec![0u16; 32_768];
    let mut len = path.len() as u32;
    let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
    CloseHandle(process);
    ok != 0 && len != 0 && CompareStringOrdinal(path.as_ptr(), len as i32,
        executable.as_ptr(), executable.len() as i32, 1) == CSTR_EQUAL
}

unsafe fn reopen_existing() -> bool {
    let Some(exe) = std::env::current_exe().ok().and_then(|path| native::wide_os(path.as_os_str()).ok()) else {
        return false;
    };
    let Some(exe) = exe.strip_suffix(&[0]) else { return false; };
    let class = wide(MAIN_WINDOW_CLASS);
    // When both invocations start together the resident application might
    // own the mutex but not yet have registered its window.
    let end = std::time::Instant::now() + std::time::Duration::from_millis(800);
    loop {
        let hwnd = FindWindowW(class.as_ptr(), null());
        if !hwnd.is_null() {
            let mut pid = 0;
            if GetWindowThreadProcessId(hwnd, &mut pid) == 0
                || pid == 0 || !is_same_executable(pid, exe)
            {
                return false;
            }
            // Windows enforces the current foreground policy. No simulated
            // input, elevated access or clipboard is needed.
            AllowSetForegroundWindow(pid);
            return PostMessageW(hwnd, REOPEN_MSG, 0, 0) != 0;
        }
        if std::time::Instant::now() >= end { return false; }
        thread::sleep(std::time::Duration::from_millis(25));
    }
}

pub fn run(test: bool, tray_start: bool) -> bool {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        TASKBAR_CREATED.with(|m| m.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr())));
        let m = if test {
            null_mut()
        } else {
            CreateMutexW(null(), 1, wide("Local\\QingDock.Rust").as_ptr())
        };
        if !test && m.is_null() {
            return false;
        }
        if !m.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(m);
            if tray_start || reopen_existing() { return true; }
            dialog(null_mut(), "轻坞已在运行，但未能唤回。如果要试用另一个目录中的版本，请先从托盘退出当前版本。", "轻坞", MB_OK);
            return false;
        }
        let instance: HINSTANCE = GetModuleHandleW(null());
        let icon_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.join("qingdock.ico")))
            .and_then(|p| native::wide_os(p.as_os_str()).ok());
        let owned = icon_path
            .map(|p| LoadImageW(null_mut(), p.as_ptr(), IMAGE_ICON, 32, 32, LR_LOADFROMFILE))
            .unwrap_or(null_mut());
        let icon = if owned.is_null() {
            LoadIconW(null_mut(), IDI_APPLICATION)
        } else {
            owned
        };
        let class = wide(if test { "QingDockRustSmoke" } else { MAIN_WINDOW_CLASS });
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        let h = if RegisterClassW(&wc) == 0 {
            null_mut()
        } else {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                wide("轻坞").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                680,
                480,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            )
        };
        let ok = if h.is_null() {
            false
        } else if let Some(mut app) = App::new(h, test, icon) {
            if test {
                app.smoke()
            } else {
                if !tray_start {
                    app.reveal();
                }
                let mut msg: MSG = std::mem::zeroed();
                loop {
                    if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                        break;
                    }
                    app.dispatch_native_message(&msg);
                    if app.quit {
                        break;
                    }
                }
                true
            }
        } else {
            DestroyWindow(h);
            false
        };
        if !owned.is_null() {
            DestroyIcon(owned);
        }
        if !m.is_null() {
            CloseHandle(m);
        }
        ok
    }
}

#[cfg(test)]
mod tray_callback_tests {
    use super::*;

    #[test]
    fn external_file_scope_escapes_meta_text_and_discloses_all_omissions() {
        let (literal, incomplete) = consent_display("报告⟦U+202E⟧🦊\u{202e}\u{061c}\n\r\t\u{0085}\u{2028}\u{2029}& ", 112);
        assert!(!incomplete);
        assert_eq!(literal, concat!(
            "报告⟦U+27E6⟧U+202E⟦U+27E7⟧🦊⟦U+202E⟧⟦U+061C⟧",
            "⟦U+000A⟧⟦U+000D⟧⟦U+0009⟧⟦U+0085⟧⟦U+2028⟧⟦U+2029⟧⟦U+0026⟧⟦U+0020⟧",
        ));
        let escaped_oversized = format!(r"C:\fixture\{}.txt", "\u{202e}".repeat(14));
        let raw_oversized = format!(r"C:\fixture\{}.txt", "🦊".repeat(60));
        let short = [r"C:\fixture\带空格 名称.txt", r"C:\fixture\b.txt", r"C:\fixture\c.txt",
            r"C:\fixture\d.txt", r"C:\fixture\shown-no.txt"];
        let scope = external_file_scope(&[
            short[0], &escaped_oversized, &raw_oversized, short[1], short[2], short[3], short[4],
        ]);
        assert_eq!(scope.lines().collect::<Vec<_>>(), [
            "将把选中的全部 7 项路径传给插件（文件或文件夹）：",
            r"1. C:\fixture\带空格 名称.txt", r"4. C:\fixture\b.txt", r"5. C:\fixture\c.txt",
            r"6. C:\fixture\d.txt", "另有 3 项路径未显示，确认后也会传入。",
        ]);
        let all_hidden = external_file_scope(&[&raw_oversized]);
        assert_eq!(all_hidden.lines().count(), 2);
        assert!(all_hidden.ends_with("另有 1 项路径未显示，确认后也会传入。"));
    }

    #[test]
    fn external_file_identity_marks_incomplete_titles_and_program_paths() {
        for (width, prefix, char_at_limit) in [
            (CONSENT_ACTION_UNITS, "动作 ".to_owned(), '\u{202e}'),
            (CONSENT_PROGRAM_UNITS, r"C:\fixture\".to_owned(), '🦊'),
        ] {
            let margin = CONSENT_IDENTITY_MORE.encode_utf16().count() + prefix.encode_utf16().count() + 1;
            let prefix = prefix + &"x".repeat(width - margin);
            let original = format!("{prefix}{char_at_limit}{}.exe", "tail".repeat(5));
            let expected = format!("{prefix}{CONSENT_IDENTITY_MORE}");
            let shown = consent_identity(&original, width);
            assert_eq!(shown, expected);
            assert!(shown.encode_utf16().count() <= width);
        }
        assert_eq!(consent_identity("动作 🦊", CONSENT_ACTION_UNITS), "动作 🦊");
    }

    #[test]
    fn external_file_scope_rejects_a_path_the_wire_cannot_preserve() {
        use std::os::windows::ffi::OsStringExt;

        let mut units = r"C:\fixture\".encode_utf16().collect::<Vec<_>>();
        units.push(0xd800);
        let path = PathBuf::from(std::ffi::OsString::from_wide(&units));
        let frozen = HostInput::files(vec![path]).unwrap();
        assert!(external_file_paths(&frozen).is_err());
    }

    #[test]
    fn first_selection_keeps_exact_lines_without_overwriting_an_edit() {
        for original in ["  if ok {\n    run()\n", "  if ok {\r\n    run()\r\n"] {
            for editor in [None, Some(lines(original))] {
                let mut draft = original.to_owned();
                assert_eq!(ai_submission(&mut draft, editor, true).unwrap(), original);
                assert_eq!(draft, original);
            }
        }
        let mut draft = "  selected\n".to_owned();
        let edit = "   my own edit\r\n".to_owned();
        assert!(ai_submission(&mut draft, Some(edit.clone()), true).is_err());
        assert_eq!(draft, edit);
        assert_eq!(ai_submission(&mut draft, Some("  typed\r\n".into()), false).unwrap(), "typed");
        assert!(ai_submission(&mut draft, Some(" \t ".into()), false).is_err());
    }

    const WATCHDOG_MSG: u32 = TRAY_WAKE_MSG + 1;

    // Cross-thread SendMessage is processed inside GetMessageW waiting for a
    // posted message. The fallback arrives later so old code fails instead of
    // waiting for an unrelated keypress forever.
    unsafe fn receive_callback(h: HWND, icon: WPARAM, code: u32) -> u32 {
        let target = h as usize;
        let sender = thread::spawn(move || {
            let h = target as HWND;
            let mut response = 0;
            let delivered = SendMessageTimeoutW(
                h,
                TRAY_MSG,
                icon,
                code as LPARAM,
                SMTO_ABORTIFHUNG,
                4000,
                &mut response,
            );
            let posted = PostMessageW(h, WATCHDOG_MSG, 0, 0);
            (delivered, posted)
        });
        let mut message: MSG = std::mem::zeroed();
        let received = GetMessageW(&mut message, h, TRAY_WAKE_MSG, WATCHDOG_MSG);
        let (sent, posted) = sender.join().unwrap();
        assert!(received > 0 && sent != 0 && posted != 0);
        let first = message.message;
        PeekMessageW(&mut message, h, WATCHDOG_MSG, WATCHDOG_MSG, PM_REMOVE);
        first
    }

    #[test]
    fn refreshing_search_on_reopen_is_rate_limited() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        assert!(app_index_due(None, now));
        assert!(!app_index_due(Some(now), now));
        assert!(!app_index_due(Some(now), now + Duration::from_secs(119)));
        assert!(app_index_due(Some(now), now + Duration::from_secs(120)));
    }

    #[test]
    fn reopen_only_targets_the_same_executable_path() {
        let path = std::env::current_exe().unwrap();
        let exact = native::wide_os(path.as_os_str()).unwrap();
        let other = native::wide_os(path.with_file_name("QingDock-other-copy.exe").as_os_str()).unwrap();
        unsafe {
            let pid = windows_sys::Win32::System::Threading::GetCurrentProcessId();
            assert!(is_same_executable(pid, exact.strip_suffix(&[0]).unwrap()));
            assert!(!is_same_executable(pid, other.strip_suffix(&[0]).unwrap()));
        }
    }

    #[test]
    fn scroll_notices_coalesce_without_dropping_other_events() {
        EVENTS.with(|q| q.borrow_mut().clear());
        for _ in 0..80 {
            enqueue(Event::ResultsScrolled);
        }
        enqueue(Event::PreviewChange);
        enqueue(Event::ResultsScrolled);
        EVENTS.with(|q| {
            let mut pending = q.borrow_mut();
            assert!(matches!(pending.pop_front(), Some(Event::ResultsScrolled)));
            assert!(matches!(pending.pop_front(), Some(Event::PreviewChange)));
            assert!(pending.is_empty());
        });
        enqueue(Event::ResultsScrolled);
        assert!(EVENTS.with(|q| matches!(q.borrow_mut().pop_front(), Some(Event::ResultsScrolled))));
    }

    #[test]
    fn external_deactivation_queues_a_dismiss_check_and_wakes_the_ui_loop() {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = wide("QingDockActivationCallbackTest");
            let wc = WNDCLASSW { lpfnWndProc: Some(wnd), hInstance: instance,
                lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
            assert_ne!(RegisterClassW(&wc), 0);
            let hwnd = CreateWindowExW(0, class.as_ptr(), null(), 0, 0, 0, 0, 0,
                HWND_MESSAGE, null_mut(), instance, null());
            assert!(!hwnd.is_null());
            EVENTS.with(|q| q.borrow_mut().clear());
            let stamp = || ActionStamp { input: INPUT_EPOCH.with(InputEpoch::current), catalog: 0 };
            let mut consent = Consent::new(stamp(), "https://example.invalid/a?x=1");
            // Deliver a real window callback before any App event is applied,
            // just as the MessageBox modal pump can do during confirmation.
            SendMessageW(hwnd, WM_ACTIVATEAPP, 0, 0);
            assert!(EVENTS.with(|q| matches!(q.borrow().front(), Some(Event::ForegroundLost))));
            consent.decide(true);
            assert!(consent.take(stamp()).is_none());
            assert!(EVENTS.with(|q| matches!(q.borrow_mut().pop_front(), Some(Event::ForegroundLost))));
            let mut wake: MSG = std::mem::zeroed();
            assert_ne!(PeekMessageW(&mut wake, hwnd, WM_NULL, WM_NULL, PM_REMOVE), 0);
            assert_eq!(wake.message, WM_NULL);

            URL_MODAL_FOCUS.with(|state| state.set(Some(UrlModalFocus {
                owner: hwnd as usize, source_thread: 42, owner_enabled: false,
            })));
            let before = stamp();
            SendMessageW(hwnd, WM_ENABLE, 1, 0);
            SendMessageW(hwnd, WM_ACTIVATEAPP, 0, 42);
            assert!(before == stamp());
            assert!(EVENTS.with(|q| q.borrow().is_empty()));
            // The exception is one-use and tied to this original source.
            SendMessageW(hwnd, WM_ACTIVATEAPP, 0, 42);
            assert!(before != stamp());
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), instance);
        }
    }

    #[test]
    fn sent_tray_click_wakes_waiting_gui_without_a_hotkey() {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = wide("QingDockTrayCallbackTest");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            let h = CreateWindowExW(
                0, class.as_ptr(), null(), 0, 0, 0, 0, 0,
                HWND_MESSAGE, null_mut(), instance, null(),
            );
            assert!(!h.is_null());
            EVENTS.with(|q| q.borrow_mut().clear());

            for code in [WM_RBUTTONUP, WM_LBUTTONDBLCLK] {
                assert_eq!(receive_callback(h, TRAY_ID as WPARAM, code), TRAY_WAKE_MSG);
                assert!(EVENTS.with(|q| {
                    matches!(q.borrow_mut().pop_front(), Some(Event::Tray(event)) if event == code as LPARAM)
                }));
            }
            assert_eq!(
                receive_callback(h, TRAY_ID as WPARAM, WM_MOUSEMOVE),
                WATCHDOG_MSG
            );
            assert_eq!(
                receive_callback(h, TRAY_ID as WPARAM + 1, WM_RBUTTONUP),
                WATCHDOG_MSG
            );
            assert!(EVENTS.with(|q| q.borrow().is_empty()));
            DestroyWindow(h);
            UnregisterClassW(class.as_ptr(), instance);
        }
    }
}
