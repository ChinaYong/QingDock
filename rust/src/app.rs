use crate::{
    conversation::{Conversation, Recent},
    core::{self, Provider, Res, Settings, Turn},
    geometry::fit_axis,
    hotkeys::Hotkeys,
    mouse,
    native::{self, wide},
    network,
    plugins::{self, Pins, Registry, Run, Surface},
    context, settings_ui, smoke,
    search::{SearchKey, SearchQuery},
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::OsStr,
    path::PathBuf,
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
    Graphics::Gdi::{
        ClientToScreen, CreateFontW, DeleteObject, DrawFocusRect, DrawTextW, FillRect,
        GetMonitorInfoW, GetSysColor, GetSysColorBrush, MonitorFromPoint, MonitorFromRect,
        MonitorFromWindow, ScreenToClient, SelectObject, SetBkMode, SetTextColor,
        COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, DEFAULT_CHARSET,
        DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, TRANSPARENT,
    },
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Controls::{
            Dialogs::{
                GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
                OPENFILENAMEW,
            },
            DRAWITEMSTRUCT, EM_GETFIRSTVISIBLELINE, EM_GETSEL, EM_LIMITTEXT, EM_LINESCROLL,
            EM_SCROLLCARET, EM_SETSEL, INITCOMMONCONTROLSEX, ICC_WIN95_CLASSES, InitCommonControlsEx,
            TTTOOLINFOW, TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW, TTS_ALWAYSTIP, ODS_FOCUS,
            ODS_SELECTED,
        },
        HiDpi::{
            GetDpiForWindow, SetProcessDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
        Input::{
            Ime::{ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR},
            KeyboardAndMouse::{
                GetAsyncKeyState, GetFocus, SetFocus, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F2,
                VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
            },
        },
        Shell::{
            Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
        },
        WindowsAndMessaging::*,
    },
};

const TRAY_MSG: u32 = WM_APP + 10;
const WORK_MSG: u32 = WM_APP + 11;
const NORMAL_Z_MSG: u32 = WM_APP + 14;
const OUTPUT_TIMER: usize = 27;
const OUTPUT_FRAME_MS: u32 = 33;
// Bound in-memory conversation growth without silently discarding a transcript.
const MAX_TRANSCRIPT_BEFORE_SEND: usize = 500_000;
const SEARCH: u16 = 100;
const LIST: u16 = 101;
const EDIT: u16 = 102;
const NAV_HOME: u16 = 110;
const NAV_SELECTION: u16 = 111;
const NAV_ANSWER: u16 = 112;
const NAV_LOG: u16 = 113;
const NAV_SETTINGS: u16 = 114;
const NAV_RELOAD: u16 = 115;
const NAV_PLUGINS: u16 = 116;
const NAV_CONFIG_FILE: u16 = 117;
const NAV_MORE: u16 = 118;
const NAV_ALL_APPS: u16 = 119;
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

enum Event {
    Layout,
    AppContext(usize, isize),
    RestoreZ,
    Tray(isize),
    Hot(usize, isize),
    TaskbarCreated,
    MouseCapture(usize),
    MouseReplay(u32, usize),
    Command(u16, u16),
    Hide,
    Work,
    OutputFrame,
    Shutdown,
    Dpi(RECT),
}
thread_local! {static TASKBAR_CREATED:Cell<u32>=const{Cell::new(0)};}
thread_local! {static SETTINGS_ACTIVE:Cell<bool>=const{Cell::new(false)};}
thread_local! {static EVENTS:RefCell<VecDeque<Event>>=const{RefCell::new(VecDeque::new())};}
fn enqueue(e: Event) {
    EVENTS.with(|v| v.borrow_mut().push_back(e));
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
        WM_SIZE => Event::Layout,
        WM_DPICHANGED if l != 0 => Event::Dpi(*(l as *const RECT)),
        WM_GETMINMAXINFO if l != 0 => {
            let v = &mut *(l as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            v.ptMinTrackSize.x = 650 * dpi / 96;
            v.ptMinTrackSize.y = 460 * dpi / 96;
            if let Some(w) = monitor_work(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) {
                v.ptMinTrackSize.x = v.ptMinTrackSize.x.min((w.right - w.left).max(1));
                v.ptMinTrackSize.y = v.ptMinTrackSize.y.min((w.bottom - w.top).max(1));
            }
            return 0;
        }
        WM_DRAWITEM if w == LIST as usize && l != 0 => {
            draw_launcher_row(hwnd, &*(l as *const DRAWITEMSTRUCT));
            return 1;
        }
        WM_CONTEXTMENU => Event::AppContext(w, l),
        WM_COMMAND => Event::Command(w as u16, (w >> 16) as u16),
        WM_HOTKEY if SETTINGS_ACTIVE.with(|x| x.get()) => return 0,
        WM_HOTKEY => Event::Hot(w, l),
        registered if registered >= 0xc000 && TASKBAR_CREATED.with(|m| m.get() == registered) => {
            Event::TaskbarCreated
        }
        TRAY_MSG => Event::Tray(l),
        WORK_MSG => Event::Work,
        NORMAL_Z_MSG => Event::RestoreZ,
        WM_TIMER if w == mouse::TIMER => {
            mouse::on_timer(hwnd);
            return 0;
        }
        WM_TIMER if w == OUTPUT_TIMER => Event::OutputFrame,
        mouse::CAPTURE => Event::MouseCapture(w),
        mouse::RESTORE => Event::MouseReplay(w as u32, l as usize),
        WM_CLOSE => Event::Hide,
        WM_DESTROY => {
            PostQuitMessage(0);
            return 0;
        }
        WM_ENDSESSION if w != 0 => Event::Shutdown,
        _ => return DefWindowProcW(hwnd, msg, w, l),
    };
    enqueue(e);
    0
}

// Native selection, scroll, keyboard and accessibility stay with the list box;
// only the visible items are painted here, without icon/file lookups.
unsafe fn draw_launcher_row(owner: HWND, item: &DRAWITEMSTRUCT) {
    let selected = item.itemState & ODS_SELECTED != 0;
    let bg = if selected { COLOR_HIGHLIGHT } else { COLOR_WINDOW };
    let fg = if selected { COLOR_HIGHLIGHTTEXT } else { COLOR_WINDOWTEXT };
    FillRect(item.hDC, &item.rcItem, GetSysColorBrush(bg));
    if item.itemID == u32::MAX {
        return;
    }
    let len = SendMessageW(item.hwndItem, LB_GETTEXTLEN, item.itemID as usize, 0);
    if len <= 0 {
        return;
    }
    let mut label = vec![0u16; len as usize + 1];
    let len = SendMessageW(item.hwndItem, LB_GETTEXT, item.itemID as usize, label.as_mut_ptr() as isize);
    if len <= 0 {
        return;
    }
    let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0);
    let old_font = if font == 0 { null_mut() } else { SelectObject(item.hDC, font as _) };
    let old_fg = SetTextColor(item.hDC, GetSysColor(fg));
    let old_mode = SetBkMode(item.hDC, TRANSPARENT as i32);
    let mut padding = item.rcItem;
    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let tiles = GetWindowLongW(item.hwndItem, GWL_STYLE) & LBS_MULTICOLUMN as i32 != 0;
    let inset = (if tiles { 6 } else { 12 }) * dpi / 96;
    padding.left += inset;
    padding.right -= inset;
    let mut align = 0;
    if tiles {
        align = DT_CENTER;
        let size = (30 * dpi / 96).min((padding.right - padding.left).max(1));
        let left = padding.left + ((padding.right - padding.left) - size) / 2;
        let top = item.rcItem.top + (9 * dpi / 96);
        let mut badge = RECT { left, top, right: left + size, bottom: top + size };
        let badge_brush = if selected { COLOR_WINDOW } else { COLOR_HIGHLIGHT };
        let badge_color = if selected { COLOR_WINDOWTEXT } else { COLOR_HIGHLIGHTTEXT };
        FillRect(item.hDC, &badge, GetSysColorBrush(badge_brush));
        SetTextColor(item.hDC, GetSysColor(badge_color));
        let monogram = String::from_utf16_lossy(&label[..len as usize])
            .chars().find(|c| c.is_alphanumeric()).unwrap_or('·');
        let mut glyph = [0u16; 2];
        let glyph = monogram.encode_utf16(&mut glyph);
        DrawTextW(item.hDC, glyph.as_ptr(), glyph.len() as i32, &mut badge,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SetTextColor(item.hDC, GetSysColor(fg));
        padding.top = badge.bottom + (5 * dpi / 96);
    }
    DrawTextW(item.hDC, label.as_ptr(), len as i32, &mut padding,
        align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
    SetTextColor(item.hDC, old_fg);
    SetBkMode(item.hDC, old_mode);
    if !old_font.is_null() { SelectObject(item.hDC, old_font); }
    if item.itemState & ODS_FOCUS != 0 { DrawFocusRect(item.hDC, &item.rcItem); }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Home,
    Pick,
    Answer,
    Quick,
    Log,
    Plugins,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Job {
    Translation,
    Assistant,
    Script,
}
#[derive(Clone)]
enum Action {
    App(PathBuf),
    Registered(Box<plugins::Match>),
    PluginToggle(String),
}
type Item = (String, Action);
struct IndexedApp {
    label: String,
    path: PathBuf,
    search: SearchKey,
}
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct AppHistory {
    recent: Vec<PathBuf>,
    launcher: Vec<PathBuf>,
    panel: Vec<PathBuf>,
}
impl AppHistory {
    fn touch(&mut self, p: &PathBuf) {
        self.recent.retain(|x| x != p);
        self.recent.insert(0, p.clone());
        self.recent.truncate(24);
    }
    fn toggle(list: &mut Vec<PathBuf>, p: PathBuf) {
        if let Some(i) = list.iter().position(|x| x == &p) {
            list.remove(i);
        } else {
            list.insert(0, p);
            list.truncate(24);
        }
    }
}
enum Worker {
    Selected(Res<String>),
    IndexReady(u64, Vec<IndexedApp>),
    Chunk(u64, String),
    Done(u64, Res<String>),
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
    automatic: bool,
    cancel: Arc<AtomicBool>,
    input: String,
    stale: bool,
}
struct App {
    h: HWND,
    font: *mut std::ffi::c_void,
    icon: *mut std::ffi::c_void,
    dpi: u32,
    title: HWND,
    hint: HWND,
    status: HWND,
    search: HWND,
    edit: HWND,
    list: HWND,
    rows_list: HWND,
    tile_list: HWND,
    text: HWND,
    nav: [HWND; 7],
    more: HWND,
    expand: HWND,
    tooltip: HWND,
    _tooltip_text: Vec<Vec<u16>>,
    all_apps: bool,
    app_history: AppHistory,
    buttons: [HWND; 6],
    view: View,
    selection_input: String,
    translation: String,
    log: String,
    conv: Conversation,
    recent: Recent,
    items: Vec<Item>,
    settings: Settings,
    hotkeys: Hotkeys,
    registry: Registry,
    pins: Pins,
    config: PathBuf,
    exe: PathBuf,
    apps: Vec<IndexedApp>,
    index_gen: u64,
    rx: Receiver<Worker>,
    bridge: Bridge,
    busy: Option<Active>,
    next: u64,
    capturing: bool,
    from_mouse: bool,
    queued_translation: bool,
    output_pending: bool,
    quit: bool,
    test: bool,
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
fn set(h: HWND, s: &str) {
    unsafe {
        SetWindowTextW(h, wide(s).as_ptr());
    }
}
fn get(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h).clamp(0, 350_000);
        let mut b = vec![0u16; n as usize + 1];
        let read = GetWindowTextW(h, b.as_mut_ptr(), n + 1);
        String::from_utf16_lossy(&b[..read.max(0) as usize])
    }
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
fn dialog(h: HWND, msg: &str, title: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(h, wide(msg).as_ptr(), wide(title).as_ptr(), flags) }
}

impl App {
    unsafe fn new(h: HWND, test: bool, icon: *mut std::ffi::c_void) -> Option<Self> {
        let init = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_WIN95_CLASSES,
        };
        InitCommonControlsEx(&init);
        let title = ctl(h, "Static", "轻坞  /  QingDock", WS_VISIBLE, 0, 0);
        let hint = ctl(h, "Static", "", WS_VISIBLE | 0x4000, 0, 0);
        let status = ctl(h, "Static", "", WS_VISIBLE | 0x4000, 0, 0);
        let search = ctl(
            h,
            "Edit",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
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
        let tile_list = ctl(
            h,
            "ListBox",
            "",
            WS_TABSTOP | WS_HSCROLL | (LBS_NOTIFY | LBS_MULTICOLUMN | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32,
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
            0,
            wide("搜索应用、拼音或输入快捷指令").as_ptr() as isize,
        );
        send(search, EM_LIMITTEXT, core::MAX_TEXT, 0);
        send(edit, EM_LIMITTEXT, core::MAX_TEXT, 0);
        let nav = [
            (NAV_HOME, "启动器"),
            (NAV_SELECTION, "超级面板"),
            (NAV_ANSWER, "AI 对话"),
            (NAV_LOG, "指令输出"),
            (NAV_SETTINGS, "设置"),
            (NAV_RELOAD, "重载"),
            (NAV_PLUGINS, "插件"),
        ]
        .map(|(id, name)| ctl(h, "Button", name, WS_VISIBLE | WS_TABSTOP, 0, id));
        let more = ctl(h, "Button", "更多  ▾", WS_TABSTOP, 0, NAV_MORE);
        let expand = ctl(h, "Button", "查看全部应用", WS_TABSTOP, 0, NAV_ALL_APPS);
        let buttons = [
            (DO, "执行"),
            (COPY, "复制"),
            (SAVE, "保存"),
            (CANCEL, "取消"),
            (SESSION, "会话"),
            (PIN, "固定 / 取消"),
        ]
        .map(|(id, name)| ctl(h, "Button", name, WS_VISIBLE | WS_TABSTOP, 0, id));
        if [title, hint, status, search, edit, list, tile_list, text]
            .into_iter()
            .chain(nav)
            .chain([more, expand])
            .chain(buttons)
            .any(|x| x.is_null())
        {
            return None;
        }
        let tooltip = CreateWindowExW(
            WS_EX_TOPMOST, wide("tooltips_class32").as_ptr(), null(),
            WS_POPUP | TTS_ALWAYSTIP as u32, CW_USEDEFAULT, CW_USEDEFAULT,
            CW_USEDEFAULT, CW_USEDEFAULT, h, null_mut(), GetModuleHandleW(null()), null(),
        );
        let mut tooltip_text = Vec::new();
        if !tooltip.is_null() {
            for (control, label) in [
                (search, "搜索应用名称、缩写、全拼或小鹤双拼；按 Enter 打开"),
                (more, "打开超级面板、AI 对话、插件管理和设置"),
                (expand, "在全部应用和最近使用之间切换"),
                (list, "Enter 打开；右键查看应用操作"),
                (tile_list, "Enter 打开；右键固定、定位或查看其他操作"),
                (buttons[5], "固定或取消固定当前动作"),
            ] {
                let mut text = wide(label);
                let tool = TTTOOLINFOW {
                    cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                    uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                    hwnd: h,
                    uId: control as usize,
                    lpszText: text.as_mut_ptr(),
                    ..std::mem::zeroed()
                };
                send(tooltip, TTM_ADDTOOLW, 0, &tool as *const TTTOOLINFOW as isize);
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
            std::fs::read(dir.join("app-history.json"))
                .ok()
                .filter(|raw| raw.len() < 1024 * 1024)
                .and_then(|raw| serde_json::from_slice(&raw).ok())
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
            search,
            edit,
            list,
            rows_list: list,
            tile_list,
            text,
            nav,
            more,
            expand,
            tooltip,
            _tooltip_text: tooltip_text,
            all_apps: false,
            app_history,
            buttons,
            view: View::Home,
            selection_input: String::new(),
            translation: String::new(),
            log: String::new(),
            conv: Conversation::default(),
            recent: Recent::default(),
            items: vec![],
            settings: Settings::default(),
            hotkeys: Hotkeys::default(),
            registry: Registry::default(),
            pins: Pins::default(),
            config: dir.join("config.json"),
            exe,
            apps: vec![],
            index_gen: 0,
            rx,
            bridge: Bridge {
                tx,
                hwnd: h as usize,
            },
            busy: None,
            next: 0,
            capturing: false,
            from_mouse: false,
            queued_translation: false,
            output_pending: false,
            quit: false,
            test,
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
        set(self.status, s);
    }
    fn controls(&self) -> impl Iterator<Item = HWND> {
        [
            self.title,
            self.hint,
            self.status,
            self.search,
            self.edit,
            self.rows_list,
            self.tile_list,
            self.text,
        ]
        .into_iter()
        .chain(self.nav)
        .chain([self.more, self.expand])
        .chain(self.buttons)
    }
    fn layout(&mut self) {
        unsafe {
            let d = GetDpiForWindow(self.h).max(96);
            if d != self.dpi {
                let font = CreateFontW(
                    -(16 * d as i32 / 96),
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
                let row = (34 * d / 96).max(1);
                send(self.rows_list, LB_SETITEMHEIGHT, 0, row as isize);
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
            if self.view == View::Home {
                let more_width = px(90).min(width / 3);
                let browse = px(135).min(width / 2);
                MoveWindow(self.search, gutter, px(14), (width - more_width - px(8)).max(1), px(38), 1);
                MoveWindow(self.more, gutter + width - more_width, px(14), more_width, px(38), 1);
                MoveWindow(self.hint, gutter, px(67), (width - browse - px(8)).max(1), px(24), 1);
                MoveWindow(self.expand, gutter + width - browse, px(63), browse, px(28), 1);
                let available = (h - px(138)).max(1);
                if self.list == self.tile_list {
                    let row = ((available - px(18)) / 2).clamp(px(42), px(148));
                    send(self.tile_list, LB_SETITEMHEIGHT, 0, row as isize);
                    let columns = (width / px(108)).clamp(2, 8);
                    send(self.tile_list, LB_SETCOLUMNWIDTH, (width / columns) as usize, 0);
                    MoveWindow(self.tile_list, gutter, px(99), width, (2 * row + px(18)).min(available), 1);
                } else {
                    MoveWindow(self.rows_list, gutter, px(99), width, available, 1);
                }
                MoveWindow(self.status, gutter, h - px(28), width, px(22), 1);
                return;
            }
            mv(self.title, 12, 24);
            for (i, hw) in self.nav.iter().enumerate() {
                let cell = width / self.nav.len() as i32;
                MoveWindow(
                    *hw,
                    gutter + cell * i as i32,
                    px(42),
                    (cell - px(6)).max(1),
                    px(30),
                    1,
                );
            }
            mv(self.hint, 81, 27);
            mv(self.search, 111, 32);
            mv(self.edit, 111, 82);
            let top = if self.view == View::Home {
                149
            } else if matches!(self.view, View::Log | View::Plugins | View::Quick) {
                110
            } else {
                199
            };
            let main = (h - px(top) - px(66)).max(1);
            let split = self.view == View::Pick && !self.translation.is_empty();
            if split {
                let up = (main * 45 / 100).max(1);
                MoveWindow(self.list, gutter, px(top), width, up, 1);
                MoveWindow(
                    self.text,
                    gutter,
                    px(top) + up + px(6),
                    width,
                    (main - up - px(6)).max(1),
                    1,
                );
            } else {
                MoveWindow(self.list, gutter, px(top), width, main, 1);
                MoveWindow(self.text, gutter, px(top), width, main, 1);
            }
            let step = (width / self.buttons.len() as i32).min(px(115));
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
        self.focus();
    }
    fn near_cursor(&mut self) {
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) == 0 {
                return;
            }
            if IsZoomed(self.h) != 0 {
                ShowWindow(self.h, SW_RESTORE);
            }
            let work = monitor_work(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST));
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(self.h, &mut r) == 0 {
                return;
            }
            let left = pt.x + 14;
            let top = pt.y + 18;
            let wanted = RECT {
                left,
                top,
                right: left + r.right - r.left,
                bottom: top + r.bottom - r.top,
            };
            let (x, y, width, height) = fit_rect(wanted, work);
            SetWindowPos(
                self.h,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            PostMessageW(self.h, NORMAL_Z_MSG, 0, 0);
        }
    }
    fn focus(&self) {
        unsafe {
            SetFocus(match self.view {
                View::Home => self.search,
                View::Pick if !self.selection_input.is_empty() => self.list,
                View::Pick | View::Answer => self.edit,
                View::Log | View::Quick => self.text,
                View::Plugins => self.list,
            });
        }
    }
    fn remember(&mut self) {
        match self.view {
            View::Pick => self.selection_input = get(self.edit).replace("\r\n", "\n"),
            View::Answer => self.conv.draft = get(self.edit),
            _ => {}
        }
    }
    fn switch(&mut self, v: View) {
        self.remember();
        self.view = v;
        self.render();
        self.focus();
    }
    fn render(&mut self) {
        let view = self.view;
        show(self.title, view != View::Home);
        show(self.more, view == View::Home);
        for h in self.nav {
            show(h, view != View::Home);
        }
        show(self.expand, view == View::Home && get(self.search).trim().is_empty());
        show(self.buttons[0], view != View::Home);
        show(self.search, view == View::Home);
        show(self.edit, matches!(view, View::Pick | View::Answer));
        if !matches!(view, View::Home | View::Pick | View::Plugins) {
            show(self.rows_list, false);
            show(self.tile_list, false);
        }
        show(
            self.text,
            matches!(view, View::Log | View::Answer | View::Quick)
                || view == View::Pick && !self.translation.is_empty(),
        );
        show(self.buttons[1], view != View::Home);
        show(self.buttons[2], !matches!(view, View::Home | View::Plugins));
        show(self.buttons[3], view != View::Home && self.busy.is_some());
        show(self.buttons[4], matches!(view, View::Answer | View::Quick));
        show(self.buttons[5], view == View::Pick);
        unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                self.buttons[0],
                (view != View::Log) as i32,
            );
        }
        match view {
            View::Home => {
                self.status("Enter 打开  ·  ↑↓ 选择  ·  右键查看更多操作");
                set(self.buttons[0], "打开 / 执行");
                self.rebuild();
            }
            View::Pick => {
                set(
                    self.hint,
                    "选区可编辑 · F2 固定当前插件动作 · 译文不覆盖 AI 对话",
                );
                set(self.edit, &lines(&self.selection_input));
                set(self.text, &lines(&self.translation));
                set(self.buttons[0], "执行所选");
                set(self.buttons[1], "复制译文 / 输入");
                self.rebuild();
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
                set(self.buttons[1], "复制最近回答");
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
                set(self.text, &lines(&self.conv.last));
                set(self.buttons[0], "完整对话");
                set(self.buttons[1], "复制全文");
                set(self.buttons[4], "复制并收起");
            }
            View::Log => {
                set(self.hint, "本地指令输出");
                set(self.text, &lines(&self.log));
                set(self.buttons[1], "复制输出");
            }
            View::Plugins => {
                set(
                    self.hint,
                    "只启用信任的插件。打开目录可安装自己的插件包，保存后点重载。",
                );
                set(self.buttons[0], "启用 / 停用");
                set(self.buttons[1], "打开插件目录");
                self.rebuild();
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
        self.update_output();
    }
    fn update_output(&mut self) {
        let value = match self.view {
            View::Pick => &self.translation,
            View::Answer => &self.conv.text,
            View::Quick => &self.conv.last,
            View::Log => &self.log,
            View::Home | View::Plugins => return,
        };
        let active = unsafe { GetFocus() == self.text };
        let mut start = 0u32;
        let mut end = 0u32;
        let first_line = send(self.text, EM_GETFIRSTVISIBLELINE, 0, 0);
        if active {
            send(
                self.text,
                EM_GETSEL,
                (&mut start as *mut u32) as usize,
                (&mut end as *mut u32) as isize,
            );
        }
        // Preserve a user's selection and scroll position while tokens arrive.
        set(self.text, &lines(value));
        if active {
            send(self.text, EM_SETSEL, start as usize, end as isize);
            let now = send(self.text, EM_GETFIRSTVISIBLELINE, 0, 0);
            send(self.text, EM_LINESCROLL, 0, first_line - now);
        } else {
            let end = unsafe { GetWindowTextLengthW(self.text) }.max(0) as usize;
            send(self.text, EM_SETSEL, end, end as isize);
            send(self.text, EM_SCROLLCARET, 0, 0);
        }
        if self.view == View::Pick {
            show(self.text, !self.translation.is_empty());
            self.layout();
        }
    }
    fn rebuild(&mut self) {
        let dashboard = self.view == View::Home
            && !self.all_apps
            && get(self.search).trim().is_empty();
        let surface_list = if dashboard { self.tile_list } else { self.rows_list };
        let switched = surface_list != self.list;
        if switched {
            show(self.list, false);
            self.list = surface_list;
        }
        if matches!(self.view, View::Home | View::Pick | View::Plugins) {
            show(self.list, true);
        }
        let mut rows: Vec<(i32, Item)> = vec![];
        if self.view == View::Plugins {
            for p in &self.registry.packages {
                rows.push((
                    0,
                    (
                        format!(
                            "{}  ·  {}  v{}  |  {}",
                            if p.problem.is_some() {
                                "启用失败"
                            } else if p.enabled {
                                "已启用"
                            } else {
                                "已停用"
                            },
                            p.name,
                            p.version,
                            p.problem.as_deref().unwrap_or(&p.description)
                        ),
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
            let mut query = input.trim();
            let only = launcher && query.starts_with('>');
            if only {
                query = query.trim_start_matches('>').trim_start();
            }
            let surface = if launcher {
                Surface::Launcher
            } else {
                Surface::Selection
            };
            for m in self.registry.query(surface, query, only) {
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
            if launcher {
                let blank = input.trim().is_empty();
                set(self.hint, if !blank { "搜索结果" } else if self.all_apps { "全部应用" }
                    else if self.app_history.launcher.is_empty() && self.app_history.recent.is_empty() {
                        "常用入口"
                    } else { "固定 / 最近使用" });
                set(self.expand, if self.all_apps { "返回最近使用" } else { "查看全部应用" });
                show(self.expand, blank);
            }
            if launcher && !only || !launcher {
                let existing = |paths: &[PathBuf], target: &PathBuf| paths.iter().position(|p| p == target);
                let empty_dashboard = launcher && query.is_empty() && !self.all_apps;
                let backfill = empty_dashboard && self.app_history.launcher.is_empty() && self.app_history.recent.is_empty();
                let mut suggested = 0;
                let searched = SearchQuery::new(query);
                for a in &self.apps {
                    let pinned = if launcher { existing(&self.app_history.launcher, &a.path) } else { existing(&self.app_history.panel, &a.path) };
                    let recent = existing(&self.app_history.recent, &a.path);
                    let score = if !launcher {
                        let Some(i) = pinned else { continue };
                        90 - i as i32
                    } else if empty_dashboard {
                        if let Some(i) = pinned { 260 - i as i32 }
                        else if let Some(i) = recent { 200 - i as i32 }
                        else if backfill && suggested < 12 { suggested += 1; 70 }
                        else { continue }
                    } else if query.is_empty() {
                        if let Some(i) = pinned { 120 - i as i32 } else { 80 }
                    } else {
                        let base = a.search.rank_query(&searched);
                        if base < 0 { continue }
                        base + if pinned.is_some() { 4 } else { 0 }
                    };
                    let prefix = if pinned.is_some() { "★  " } else { "" };
                    rows.push((score, (format!("{prefix}{}", a.label), Action::App(a.path.clone()))));
                }
            }
        }
        rows.sort_by_key(|x| std::cmp::Reverse(x.0));
        let limit = if self.view == View::Home && self.all_apps && get(self.search).trim().is_empty() {
            3_600
        } else {
            160
        };
        let next: Vec<Item> = rows.into_iter().take(limit).map(|x| x.1).collect();
        // Preserve native scroll and selection when the visible rows did not change.
        let same_labels = self.items.len() == next.len()
            && self.items.iter().zip(&next).all(|(a, b)| a.0 == b.0);
        self.items = next;
        if same_labels && !switched {
            return;
        }
        send(self.list, WM_SETREDRAW, 0, 0);
        send(self.list, LB_RESETCONTENT, 0, 0);
        let bytes: usize = self.items.iter().map(|(s, _)| (s.encode_utf16().count() + 1) * 2).sum();
        send(self.list, LB_INITSTORAGE, self.items.len(), bytes as isize);
        for (s, _) in &self.items {
            send(self.list, LB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        if !self.items.is_empty() {
            send(self.list, LB_SETCURSEL, 0, 0);
        }
        send(self.list, WM_SETREDRAW, 1, 0);
        unsafe {
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.list, null(), 1);
        }
        if switched {
            self.layout();
        }
    }
    fn save_app_history(&mut self, history: AppHistory) -> Res<()> {
        if !self.test {
            let dir = self.config.parent().ok_or("配置目录不存在。")?;
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let json = serde_json::to_string(&history).map_err(|e| e.to_string())?;
            native::save_json(dir, "app-history.json", &json)?;
        }
        self.app_history = history;
        Ok(())
    }
    fn open_app(&mut self, path: PathBuf, admin: bool) -> Res<()> {
        if admin {
            context::run_admin(&path)?;
        } else {
            native::open(path.as_os_str())?;
        }
        let mut next = self.app_history.clone();
        next.touch(&path);
        if let Err(e) = self.save_app_history(next) {
            self.status(&format!("应用已打开；最近使用未保存：{e}"));
        }
        show(self.h, false);
        Ok(())
    }
    fn app_context(&mut self, window: HWND, coordinates: isize) -> Res<()> {
        if window != self.list || !matches!(self.view, View::Home | View::Pick) {
            return Ok(());
        }
        unsafe {
            let mut pos = POINT {
                x: (coordinates as u16 as i16) as i32,
                y: ((coordinates >> 16) as u16 as i16) as i32,
            };
            let selected = if coordinates == -1 {
                let idx = send(self.list, LB_GETCURSEL, 0, 0);
                if idx < 0 { return Ok(()) }
                let mut rect: RECT = std::mem::zeroed();
                if send(self.list, LB_GETITEMRECT, idx as usize, &mut rect as *mut RECT as isize) < 0 {
                    return Ok(());
                }
                pos = POINT { x: rect.left + 16, y: rect.bottom };
                ClientToScreen(self.list, &mut pos);
                idx as usize
            } else {
                let mut client = pos;
                ScreenToClient(self.list, &mut client);
                let point = (client.x as u16 as isize) | ((client.y as u16 as isize) << 16);
                let hit = send(self.list, LB_ITEMFROMPOINT, 0, point);
                if (hit >> 16) != 0 { return Ok(()) }
                let idx = hit as u16 as usize;
                let mut rect: RECT = std::mem::zeroed();
                if send(self.list, LB_GETITEMRECT, idx, &mut rect as *mut RECT as isize) < 0
                    || client.y < rect.top || client.y >= rect.bottom
                {
                    return Ok(());
                }
                send(self.list, LB_SETCURSEL, idx, 0);
                idx
            };
            let Some((_, Action::App(path))) = self.items.get(selected) else {
                return Ok(());
            };
            let path = path.clone();
            let mut next = self.app_history.clone();
            let state = context::MenuState {
                recent: next.recent.contains(&path),
                launcher_pinned: next.launcher.contains(&path),
                panel_pinned: next.panel.contains(&path),
            };
            use context::MenuAction::*;
            match context::show(self.h, pos, state) {
                Some(Open) => return self.open_app(path, false),
                Some(OpenLocation) => return context::open_location(&path),
                Some(RunAdmin) => return self.open_app(path, true),
                Some(RemoveRecent) => next.recent.retain(|p| p != &path),
                Some(ToggleLauncherPin) => AppHistory::toggle(&mut next.launcher, path),
                Some(TogglePanelPin) => AppHistory::toggle(&mut next.panel, path),
                None => return Ok(()),
            }
            self.save_app_history(next)?;
            self.rebuild();
        }
        Ok(())
    }
    fn launcher_menu(&self) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() { return; }
            for (id, name) in [(NAV_SELECTION, "超级面板"), (NAV_ANSWER, "AI 对话"), (NAV_LOG, "指令输出")] {
                AppendMenuW(menu, MF_STRING, id as usize, wide(name).as_ptr());
            }
            let management = CreatePopupMenu();
            if !management.is_null() {
                for (id, name) in [(NAV_PLUGINS, "插件管理"), (NAV_RELOAD, "重载配置")] {
                    AppendMenuW(management, MF_STRING, id as usize, wide(name).as_ptr());
                }
                if AppendMenuW(menu, MF_POPUP, management as usize, wide("管理").as_ptr()) == 0 {
                    DestroyMenu(management);
                }
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, NAV_SETTINGS as usize, wide("设置").as_ptr());
            let mut rect: RECT = std::mem::zeroed();
            GetWindowRect(self.more, &mut rect);
            let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_RIGHTALIGN,
                rect.right, rect.bottom, 0, self.h, null());
            DestroyMenu(menu);
            PostMessageW(self.h, WM_NULL, 0, 0);
            if command != 0 { enqueue(Event::Command(command as u16, 0)); }
        }
    }
    fn toggle_pin(&mut self) -> Res<()> {
        if !matches!(self.view, View::Home | View::Pick) {
            return Ok(());
        }
        let idx = send(self.list, LB_GETCURSEL, 0, 0);
        if idx < 0 {
            return Err("请先选一个动作。".into());
        }
        let Some((_, Action::Registered(m))) = self.items.get(idx as usize) else {
            return Err("固定只适用于插件和内置动作。".into());
        };
        let id = m.id.clone();
        let surface = m.surface;
        let dir = self.config.parent().ok_or("配置目录不存在。")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut next = self.pins.clone();
        let pinned = next.toggle(surface, &id);
        let json = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        native::save_json(dir, "pinned-actions.json", &json)?;
        self.pins = next;
        self.rebuild();
        if let Some(i) = self
            .items
            .iter()
            .position(|(_, a)| matches!(a,Action::Registered(x) if x.id==id))
        {
            send(self.list, LB_SETCURSEL, i, 0);
        }
        self.status(if pinned {
            "已在当前入口固定；只有条件匹配时才出现。"
        } else {
            "已取消固定。"
        });
        Ok(())
    }
    fn plugin_dir(&self) -> PathBuf {
        self.config.parent().unwrap_or(&self.exe).join("plugins")
    }
    fn refresh_registry(&mut self) {
        let user = self.config.parent().unwrap_or(&self.exe);
        self.registry = Registry::load(&self.settings, &self.exe, user);
        if !self.registry.errors.is_empty() {
            self.status(&format!(
                "忽略了 {} 个插件配置问题；第一个：{}",
                self.registry.errors.len(),
                self.registry.errors[0]
            ));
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
            self.queued_translation = false;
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
    fn reload(&mut self, announce: bool) {
        if self.test {
            return;
        }
        let draft = match std::fs::read_to_string(&self.config) {
            Ok(input) => Settings::parse(&input),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(format!("无法读取配置：{e}")),
        };
        let mut warning = None;
        if !announce {
            match draft {
                Ok(draft) => self.settings = draft,
                Err(e) => warning = Some(e),
            }
            match Hotkeys::desired(&self.settings) {
                Ok(keys) if self.hotkeys.initial(self.h, keys) => {}
                _ => warning = Some("部分热键无效或被占用，可用托盘打开并修改。".into()),
            }
        } else {
            match draft.and_then(|draft| {
                self.hotkeys
                    .replace(self.h, Hotkeys::desired(&draft)?, || Ok(()))?;
                self.settings = draft;
                Ok(())
            }) {
                Err(e) => warning = Some(e),
                Ok(()) => self.status("配置已重载。"),
            }
        }
        self.refresh_configuration();
        if let Some(message) = warning {
            self.status(&message);
        }
    }
    fn refresh_configuration(&mut self) {
        self.index_gen += 1;
        let idx = self.index_gen;
        let b = self.bridge.clone();
        thread::spawn(move || {
            let apps = native::apps()
                .into_iter()
                .map(|(label, path)| IndexedApp { search: SearchKey::new(&label), label, path })
                .collect();
            b.send(Worker::IndexReady(idx, apps));
        });
        if let Err(e) = mouse::configure(
            self.h,
            &self.settings.mouse_side_button,
            self.settings.mouse_hold_ms,
        ) {
            self.status(e);
        }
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
    fn graphical_settings(&mut self) -> Res<()> {
        SETTINGS_ACTIVE.with(|x| x.set(true));
        mouse::uninstall();
        let result = settings_ui::edit(
            self.h,
            &self.settings,
            self.config.parent().unwrap_or(&self.exe),
            &self.exe,
        );
        SETTINGS_ACTIVE.with(|x| x.set(false));
        let _ = mouse::configure(
            self.h,
            &self.settings.mouse_side_button,
            self.settings.mouse_hold_ms,
        );
        if let Some(edit) = result? {
            let draft = edit.settings;
            let changes = edit.credentials;
            let parent = self.config.parent().ok_or("找不到配置目录。")?;
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let data = serde_json::to_string_pretty(&draft).map_err(|e| e.to_string())?;
            self.hotkeys
                .replace(self.h, Hotkeys::desired(&draft)?, || {
                    changes.commit_with(|| native::save_json(parent, "config.json", &data))
                })?;
            self.settings = draft;
            self.refresh_configuration();
            self.status("配置已保存。");
        }
        Ok(())
    }
    fn open_config(&self) -> Res<()> {
        let folder = self.config.parent().ok_or("找不到配置目录。")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        if !self.config.exists() {
            let s = serde_json::to_string_pretty(&self.settings).map_err(|e| e.to_string())?;
            std::fs::write(&self.config, s).map_err(|e| e.to_string())?;
        }
        let root = std::env::var_os("SystemRoot").ok_or("无法找到 Windows 路径。")?;
        std::process::Command::new(PathBuf::from(root).join("System32/notepad.exe"))
            .arg(&self.config)
            .spawn()
            .map_err(|e| format!("无法打开记事本：{e}"))?;
        self.status("配置保存在 config.json，保存后点「重载」。");
        Ok(())
    }
    fn capture(&mut self, from_mouse: bool) {
        if self.capturing {
            return;
        }
        self.capturing = true;
        self.from_mouse = from_mouse;
        let source = unsafe { GetForegroundWindow() } as usize;
        let b = self.bridge.clone();
        let fallback = self.settings.clipboard_fallback;
        thread::spawn(move || {
            b.send(Worker::Selected(native::selection(
                source, b.hwnd, fallback,
            )));
        });
    }
    fn capture_done(&mut self, result: Res<String>) {
        self.capturing = false;
        if self
            .busy
            .as_ref()
            .is_some_and(|j| j.kind == Job::Translation)
        {
            if let Some(j) = &mut self.busy {
                j.cancel.store(true, Ordering::Relaxed);
                j.stale = true;
            }
            // Keep one worker at a time; old chunks do not belong in the new panel.
        }
        self.remember();
        self.view = View::Pick;
        self.translation.clear();
        let note = match result {
            Ok(s) => {
                self.selection_input = s;
                "已读取选区。".into()
            }
            Err(e) => {
                self.selection_input.clear();
                e
            }
        };
        self.render();
        self.reveal();
        self.status(&note);
        if self.from_mouse {
            self.near_cursor();
        }
        self.from_mouse = false;
        self.queued_translation = self.registry.enabled(plugins::ANYWHERE)
            && self.settings.auto_translate
            && core::translate_text(&self.selection_input, &self.settings.target_language);
        self.run_queued_translation();
    }
    fn edited_selection(&mut self) {
        let v = get(self.edit).replace("\r\n", "\n");
        if v == self.selection_input {
            return;
        }
        self.selection_input = v;
        self.queued_translation = false;
        if let Some(j) = &mut self.busy {
            if j.kind == Job::Translation {
                j.stale = true;
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.translation.clear();
        self.update_output();
        self.rebuild();
    }
    fn run_queued_translation(&mut self) {
        if !self.queued_translation || self.busy.is_some() {
            return;
        }
        self.queued_translation = false;
        if self.view == View::Pick {
            self.remember();
            if core::translate_text(&self.selection_input, &self.settings.target_language) {
                if let Err(e) = self.translate(true) {
                    self.status(&e);
                }
            }
        }
    }
    fn user_job_active(&self) -> bool {
        self.busy.as_ref().is_some_and(|job| !job.automatic)
    }
    fn begin(&mut self, kind: Job, input: String, automatic: bool) -> Res<(u64, Arc<AtomicBool>)> {
        if self.user_job_active() || (automatic && self.busy.is_some()) {
            return Err("已有操作执行中，可等待或取消。".into());
        }
        if !automatic {
            self.queued_translation = false;
            if let Some(previous) = self.busy.take() {
                // A deliberate action wins over automatic translation, which may still be
                // blocked on its pending read. Its completion carries an obsolete job ID.
                previous.cancel.store(true, Ordering::Relaxed);
                if self.translation == "译文：\n" {
                    self.translation.clear();
                } else if !self.translation.is_empty() {
                    self.translation.push_str("\n\n［自动翻译已中断］");
                }
                self.flush_output();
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
        });
        show(self.buttons[3], true);
        Ok((self.next, stop))
    }
    fn ask(
        &mut self,
        kind: Job,
        p: Provider,
        input: String,
        messages: Vec<Turn>,
        automatic: bool,
    ) -> Res<()> {
        let (id, stop) = self.begin(kind, input, automatic)?;
        let b = self.bridge.clone();
        self.status(&format!("连接 {}……", p.id));
        let credential_scope = self.config.parent().unwrap_or(&self.exe).to_path_buf();
        thread::spawn(move || {
            let mut pending = String::new();
            let mut flush = std::time::Instant::now();
            let result = network::ask_scoped(&p, &credential_scope, &messages, &stop, |s| {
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
            let result = if stop.load(Ordering::Relaxed) {
                Err("已取消；保留已收到的文本。".into())
            } else {
                result
            };
            b.send(Worker::Done(id, result));
        });
        Ok(())
    }
    fn translate(&mut self, auto: bool) -> Res<()> {
        self.remember();
        let input = self.selection_input.trim().to_string();
        if input.is_empty() {
            return Err("没有选中的文本。".into());
        }
        let cfg = self.settings.translation();
        let p = self
            .settings
            .provider(cfg.provider.as_deref().unwrap_or(""))?;
        p.endpoint()?;
        if auto && !p.is_local() && !self.settings.allow_remote_auto_translate {
            return Err("可能需要翻译；远程自动发送未开启，可手动点翻译。".into());
        }
        let turns = vec![
            Turn::new("system", &cfg.system_prompt),
            Turn::new("user", &input),
        ];
        self.ask(Job::Translation, p, input, turns, auto)?;
        self.translation = "译文：\n".into();
        if self.view == View::Pick {
            self.update_output();
        }
        Ok(())
    }
    fn send_ai(&mut self) -> Res<()> {
        if !self.registry.enabled(plugins::ANYWHERE) {
            return Err("请先启用 AI Anywhere 插件。".into());
        }
        self.remember();
        let preset = self
            .conv
            .preset
            .as_ref()
            .ok_or("先从启动器或选区选一个 AI 预设。")?;
        let input = self.conv.draft.trim().to_string();
        if input.is_empty() {
            return Err("请输入内容后再发送。".into());
        }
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
        self.ask(Job::Assistant, p, input.clone(), messages, false)?;
        self.conv.text.push_str(&format!(
            "{}输入：{input}\n\n回答：\n",
            if self.conv.text.is_empty() {
                ""
            } else {
                "\n\n"
            }
        ));
        self.conv.last.clear();
        self.conv.draft.clear();
        set(self.edit, "");
        self.update_output();
        Ok(())
    }
    fn activate(&mut self) -> Res<()> {
        if self.view == View::Quick {
            self.switch(View::Answer);
            return Ok(());
        }
        if self.view == View::Answer {
            return self.send_ai();
        }
        if !matches!(self.view, View::Home | View::Pick | View::Plugins) {
            return Ok(());
        }
        self.remember();
        let idx = send(self.list, LB_GETCURSEL, 0, 0);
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
            Action::Registered(m) => m,
        };
        let input = m.input;
        match m.run {
            Run::System => {
                self.log = native::system();
                self.switch(View::Log);
            }
            Run::Translation => self.translate(false)?,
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
                    show(self.h, false);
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
                    self.view = if quick { View::Quick } else { View::Answer };
                    self.render();
                    self.focus();
                    if send_now {
                        if let Err(e) = self.send_ai() {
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
                if s.confirm
                    && dialog(
                        self.h,
                        &format!(
                            "执行本地指令「{}」？\n{}{}",
                            s.name,
                            p.display(),
                            if s.use_input {
                                "\n当前文本会作为输入传给该指令。"
                            } else {
                                ""
                            }
                        ),
                        "确认执行",
                        MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONQUESTION,
                    ) != IDOK
                {
                    return Ok(());
                }
                let (id, stop) = self.begin(Job::Script, v.clone(), false)?;
                self.log = "正在运行……".into();
                self.switch(View::Log);
                let b = self.bridge.clone();
                thread::spawn(move || b.send(Worker::Done(id, native::script(&s, &p, &v, &stop))));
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
                if dialog(self.h,&format!("执行插件动作「{}」？\n{}\n\n它会收到匹配到的文本，并以当前 Windows 用户权限运行。",m.title,p.display()),
                    &plugin,MB_OKCANCEL|MB_ICONWARNING|MB_DEFBUTTON2)!=IDOK{return Ok(());}
                let payload = serde_json::to_vec(&plugins::Invocation {
                    api_version: 1,
                    action: &action,
                    surface: m.surface,
                    text: &input,
                })
                .map_err(|e| e.to_string())?;
                let secret_vars = self
                    .settings
                    .providers
                    .iter()
                    .filter_map(|p| p.token_env.clone())
                    .collect::<Vec<_>>();
                let (id, stop) = self.begin(Job::Script, String::new(), false)?;
                self.log = format!("正在运行「{}」……", m.title);
                self.switch(View::Log);
                let b = self.bridge.clone();
                thread::spawn(move || {
                    b.send(Worker::Done(
                        id,
                        native::execute(&p, &args, None, Some(payload), &secret_vars, &stop),
                    ))
                });
            }
        }
        Ok(())
    }
    fn workers(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Worker::Selected(v) => self.capture_done(v),
                Worker::IndexReady(i, apps) if i == self.index_gen => {
                    self.apps = apps;
                    if self.view == View::Home {
                        self.rebuild();
                    }
                }
                Worker::IndexReady(..) => {}
                Worker::Chunk(id, s) => {
                    let Some(j) = self.busy.as_ref().filter(|j| j.id == id && !j.stale) else {
                        continue;
                    };
                    match j.kind {
                        Job::Translation => {
                            self.translation.push_str(&s);
                            if self.view == View::Pick {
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
                Worker::Done(id, v) => {
                    if self.busy.as_ref().is_none_or(|j| j.id != id) {
                        continue;
                    }
                    self.flush_output();
                    let j = self.busy.take().unwrap();
                    show(self.buttons[3], false);
                    if j.stale {
                        self.run_queued_translation();
                        continue;
                    }
                    match v {
                        Ok(s) => {
                            match j.kind {
                                Job::Assistant => self.conv.received(j.input, s),
                                Job::Script => {
                                    self.log = s;
                                    if self.view == View::Log {
                                        self.update_output();
                                    }
                                }
                                Job::Translation => {}
                            }
                            self.status("完成。");
                        }
                        Err(e) => {
                            match j.kind {
                                Job::Assistant
                                    if self.conv.draft.is_empty()
                                        && self.view == View::Answer
                                        && get(self.edit).is_empty() =>
                                {
                                    self.conv.draft = j.input;
                                    set(self.edit, &lines(&self.conv.draft));
                                }
                                Job::Assistant
                                    if self.view == View::Quick && self.conv.draft.is_empty() =>
                                {
                                    self.conv.draft = j.input;
                                }
                                Job::Translation if self.translation == "译文：\n" => {
                                    self.translation = format!("翻译未完成：{e}");
                                    if self.view == View::Pick {
                                        self.update_output();
                                    }
                                }
                                Job::Script => {
                                    self.log = e.clone();
                                    if self.view == View::Log {
                                        self.update_output();
                                    }
                                }
                                _ => {}
                            }
                            if j.kind == Job::Script {
                                self.status("指令未成功。详情见「输出」。");
                            } else {
                                self.status(&e);
                            }
                        }
                    }
                    self.run_queued_translation();
                }
            }
        }
    }
    fn copy_value(&mut self) -> Res<()> {
        self.remember();
        let text = match self.view {
            View::Pick => {
                if self.translation.starts_with("译文：\n")
                    && self.translation.len() > "译文：\n".len()
                {
                    &self.translation["译文：\n".len()..]
                } else {
                    &self.selection_input
                }
            }
            View::Answer | View::Quick => &self.conv.last,
            View::Log => &self.log,
            View::Home | View::Plugins => "",
        };
        if text.trim().is_empty() {
            return Err("没有内容可复制。".into());
        }
        native::copy(self.h, &lines(text))?;
        self.status("已复制。");
        Ok(())
    }
    fn export_text(&self) -> Option<&str> {
        match self.view {
            View::Pick => Some(&self.translation),
            View::Answer => Some(&self.conv.text),
            View::Quick => Some(&self.conv.last),
            View::Log => Some(&self.log),
            View::Home | View::Plugins => None,
        }
    }
    fn save(&self) -> Res<()> {
        let Some(s) = self.export_text() else {
            return Ok(());
        };
        if s.trim().is_empty() {
            return Err("没有结果可保存。".into());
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
            std::fs::write(name, s).map_err(|e| e.to_string())?;
            self.status("已保存。");
        }
        Ok(())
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
            for (id, word) in [
                (NAV_HOME, "打开启动器"),
                (NAV_SETTINGS, "打开设置"),
                (NAV_CONFIG_FILE, "编辑 config.json"),
                (NAV_RELOAD, "重载配置"),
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
    fn event(&mut self, e: Event) -> Res<()> {
        match e {
            Event::Layout => self.layout(),
            Event::AppContext(window, coordinates) => self.app_context(window as HWND, coordinates)?,
            Event::RestoreZ => unsafe {
                SetWindowPos(
                    self.h,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            },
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
                self.layout();
            },
            Event::Work => self.workers(),
            Event::OutputFrame => self.flush_output(),
            Event::Hide => show(self.h, false),
            Event::Shutdown => self.quit = true,
            Event::Tray(l) if l as u32 == WM_LBUTTONDBLCLK => {
                self.switch(View::Home);
                self.reveal();
            }
            Event::Tray(l) if l as u32 == WM_RBUTTONUP => self.tray_menu(),
            Event::Tray(_) => {}
            Event::TaskbarCreated if !self.test => self.tray(true),
            Event::TaskbarCreated => {}
            Event::Hot(id, combo) if self.hotkeys.action(id, combo) == Some(0) => {
                if unsafe { IsWindowVisible(self.h) != 0 && GetForegroundWindow() == self.h }
                    && self.view == View::Home
                {
                    show(self.h, false);
                } else {
                    self.switch(View::Home);
                    self.reveal();
                }
            }
            Event::Hot(id, combo) if self.hotkeys.action(id, combo) == Some(1) => {
                self.capture(false)
            }
            Event::MouseCapture(target) => {
                if unsafe { GetForegroundWindow() } as usize == target {
                    self.capture(true);
                }
            }
            Event::MouseReplay(button, target) => mouse::replay(button, target),
            Event::Hot(..) => {}
            Event::Command(id, code) => match (id, code) {
                (SEARCH, EN_CHANGE_CODE) if self.view == View::Home => self.rebuild(),
                (EDIT, EN_CHANGE_CODE) if self.view == View::Pick => self.edited_selection(),
                (LIST, LBN_DBLCLK_CODE) | (DO, 0) => self.activate()?,
                (NAV_MORE, 0) => self.launcher_menu(),
                (NAV_ALL_APPS, 0) if self.view == View::Home => {
                    self.all_apps = !self.all_apps;
                    self.rebuild();
                    self.focus();
                }
                (NAV_HOME, 0) => {
                    self.switch(View::Home);
                    self.reveal();
                }
                (NAV_SELECTION, 0) => self.switch(View::Pick),
                (NAV_ANSWER, 0) => self.switch(View::Answer),
                (NAV_LOG, 0) => self.switch(View::Log),
                (NAV_PLUGINS, 0) => self.switch(View::Plugins),
                (NAV_SETTINGS, 0) => self.graphical_settings()?,
                (NAV_CONFIG_FILE, 0) => self.open_config()?,
                (NAV_RELOAD, 0) => self.reload(true),
                (COPY, 0) if self.view == View::Plugins => {
                    let p = self.plugin_dir();
                    std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
                    native::open(p.as_os_str())?;
                }
                (COPY, 0) => self.copy_value()?,
                (SAVE, 0) => self.save()?,
                (PIN, 0) => self.toggle_pin()?,
                (SESSION, 0) if self.view == View::Quick => {
                    if self.busy.is_some() {
                        return Err("回答还在生成，可先查看或取消。".into());
                    }
                    self.copy_value()?;
                    show(self.h, false);
                }
                (SESSION, 0) => self.sessions_menu()?,
                (CANCEL, 0) => {
                    self.queued_translation = false;
                    if let Some(j) = &self.busy {
                        j.cancel.store(true, Ordering::Relaxed);
                        self.status("正在取消；网络阻塞时会等到本次读取超时。");
                    }
                }
                (EXIT, 0) => self.quit = true,
                _ => {}
            },
        }
        Ok(())
    }
    fn shortcut(&mut self, m: &MSG) -> bool {
        if m.message != WM_KEYDOWN {
            return false;
        }
        let key = m.wParam as u16;
        unsafe {
            let f = GetFocus();
            if (f == self.search || f == self.edit) && !f.is_null() {
                let ctx = ImmGetContext(f);
                if !ctx.is_null() {
                    let composing = ImmGetCompositionStringW(ctx, GCS_COMPSTR, null_mut(), 0) > 0;
                    ImmReleaseContext(f, ctx);
                    if composing {
                        return false;
                    }
                }
            }
            // Escape belongs to the input method while a candidate is active.
            if key == VK_ESCAPE {
                show(self.h, false);
                return true;
            }
            if self.view == View::Home && f == self.search
                && (key == 0x5d || key == 0x79 && GetAsyncKeyState(0x10) < 0)
            {
                if let Err(e) = self.app_context(self.list, -1) {
                    self.status(&e);
                }
                return true;
            }
            if key == VK_F2
                && matches!(self.view, View::Home | View::Pick)
                && (f == self.list || f == self.search || f == self.edit)
            {
                if let Err(e) = self.toggle_pin() {
                    self.status(&e);
                }
                return true;
            }
            let tile_mode = self.list == self.tile_list;
            if self.view == View::Home
                && (f == self.search || (tile_mode && f == self.list))
                && (matches!(key, VK_DOWN | VK_UP)
                    || (tile_mode && f == self.list && matches!(key, VK_LEFT | VK_RIGHT)))
                && !self.items.is_empty()
            {
                let step = match key {
                    VK_DOWN => 1,
                    VK_UP => -1,
                    VK_RIGHT => 2,
                    _ => -2,
                };
                let i = send(self.list, LB_GETCURSEL, 0, 0) + step;
                send(
                    self.list,
                    LB_SETCURSEL,
                    i.clamp(0, self.items.len() as isize - 1) as usize,
                    0,
                );
                return true;
            }
            if key == VK_RETURN
                && ((self.view == View::Home && f == self.search)
                    || (self.view == View::Quick && f == self.text)
                    || f == self.list
                    || (matches!(self.view, View::Pick | View::Answer)
                        && f == self.edit
                        && GetAsyncKeyState(VK_CONTROL as i32) < 0))
            {
                // A held key must not reopen a quick result or launch another action.
                if m.lParam & (1 << 30) == 0 {
                    if let Err(e) = self.activate() {
                        self.status(&e);
                    }
                }
                return true;
            }
        }
        false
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
    fn exercise_ai_workflow(&mut self) -> bool {
        let Ok((provider, worker)) = smoke::loopback() else {
            return false;
        };
        let mut preset = self
            .settings
            .presets
            .iter()
            .find(|p| p.keyword == "rw")
            .cloned()
            .unwrap();
        preset.provider = Some(provider.id.clone());
        preset.quick_reply = true;
        self.settings.providers.push(provider);
        self.settings.presets.retain(|p| p.keyword != "rw");
        self.settings.presets.push(preset);
        let root = std::env::temp_dir().join("QingDock-CI-Empty");
        self.registry = Registry::load(&self.settings, &root, &root);
        self.conv = Conversation::default();
        self.recent = Recent::default();
        self.switch(View::Home);
        self.reveal();
        set(self.search, &format!("rw {}", smoke::QUESTION));
        self.rebuild();
        let Ok((legacy_id, legacy_stop)) = self.begin(Job::Translation, String::new(), true) else {
            return false;
        };
        self.bridge
            .send(Worker::Chunk(legacy_id, "陈旧译文".into()));
        self.bridge
            .send(Worker::Done(legacy_id, Ok("过时工作".into())));
        if !self.exercise_key(VK_RETURN, self.search, false)
            || !legacy_stop.load(Ordering::Relaxed)
            || self.view != View::Quick
            || !self.pump_test_reply()
        {
            return false;
        }
        if self.conv.last != smoke::FIRST || get(self.text).replace("\r\n", "\n") != smoke::FIRST {
            return false;
        }
        // Opening the full conversation is local; the fixture expects a new request only when we deliberately send the follow-up.
        if !self.exercise_key(VK_RETURN, self.text, true)
            || self.view != View::Quick
            || !self.exercise_key(VK_RETURN, self.text, false)
            || self.view != View::Answer
            || !get(self.text).contains("最后一行要能检查。")
        {
            return false;
        }
        set(self.edit, smoke::CONTINUED);
        if self.send_ai().is_err() || !self.pump_test_reply() {
            return false;
        }
        self.conv.last == smoke::SECOND && worker.join().is_ok_and(|r| r.is_ok())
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
        let root = std::env::temp_dir().join(format!("QingDock app smoke {}", std::process::id()));
        std::fs::create_dir(&root).map_err(|e| e.to_string())?;
        let outcome = (|| {
            std::fs::write(
                root.join("read context.cmd"),
                b"@echo off\r\necho INPUT=[%QINGDOCK_INPUT%]\r\n",
            )
            .map_err(|e| e.to_string())?;
            let command: core::Shortcut = serde_json::from_str(
                r#"{"Name":"CI capture","Keyword":"ciread","Path":"read context.cmd","UseInput":true,"Confirm":false,"Match":[{"Kind":"Regex","Value":"^ticket: ([a-z ]+)$","Capture":1}]}"#,
            )
            .map_err(|e| e.to_string())?;
            self.config = root.join("config.json");
            self.settings.shortcuts.push(command);
            self.registry = Registry::load(&self.settings, &root, &root);
            for (surface, selection, expected) in [
                (
                    Surface::Launcher,
                    "ticket: launcher context",
                    "INPUT=[launcher context]",
                ),
                (
                    Surface::Selection,
                    "ticket: selected context",
                    "INPUT=[selected context]",
                ),
            ] {
                match surface {
                    Surface::Launcher => {
                        self.switch(View::Home);
                        set(self.search, selection);
                        self.rebuild();
                    }
                    Surface::Selection => self.capture_done(Ok(selection.to_string())),
                }
                let Some(position) = self.items.iter().position(
                    |(_, a)| matches!(a, Action::Registered(m) if m.surface == surface && matches!(&m.run, Run::Shortcut(s) if s.keyword == "ciread")),
                ) else {
                    return Err("command not found on expected surface".into());
                };
                send(self.list, LB_SETCURSEL, position, 0);
                self.activate()?;
                if self.view != View::Log
                    || !self.pump_test_reply()
                    || !get(self.text).contains(expected)
                {
                    return Err(format!("unexpected display: {}", get(self.text)));
                }
            }
            Ok(true)
        })();
        let _ = std::fs::remove_dir_all(root);
        outcome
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
        set(self.search, "");
        self.rebuild();
        let grid = self.list == self.tile_list;
        set(self.search, "VSC");
        self.rebuild();
        let ranked = self.list == self.rows_list
            && matches!(self.items.first(), Some((_, Action::App(path))) if *path == code);
        set(self.search, "weixin");
        self.rebuild();
        let pinyin = matches!(self.items.first(), Some((name, Action::App(_))) if name == "微信");
        set(self.search, "");
        self.all_apps = true;
        self.rebuild();
        let scrollable = self.list == self.rows_list && self.items.len() >= 202;
        send(self.list, LB_SETTOPINDEX, 31, 0);
        self.rebuild();
        let stable = send(self.list, LB_GETTOPINDEX, 0, 0) == 31;
        self.all_apps = false;
        AppHistory::toggle(&mut self.app_history.panel, code.clone());
        self.switch(View::Pick);
        let pinned = self.items.iter().any(|(_, action)| matches!(action, Action::App(p) if *p == code));
        self.app_history = AppHistory::default();
        self.apps.clear();
        self.switch(View::Home);
        grid && ranked && pinyin && scrollable && stable && pinned
    }
    fn smoke(&mut self) -> bool {
        let launcher = self.exercise_launcher();
        set(self.search, "rw 测试");
        self.rebuild();
        let first = matches!(self.items.first(),Some((_,Action::Registered(m))) if matches!(m.run,Run::Preset(_)) && m.input=="测试");
        let old = self.settings.presets[1].clone();
        self.conv.clear_for(old);
        self.conv.text = "先前回答".into();
        self.conv.last = "原答".into();
        self.settings.auto_translate = false;
        self.capture_done(Ok("sample English sentence".into()));
        self.translation = "译文：\n之前的话".into();
        self.update_output();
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
        launcher
            && first
            && preserved
            && round_trip
            && compact
            && coalesced
            && frame
            && restored
            && settings_ui::smoke(self.h, &self.settings)
            && self.exercise_ai_workflow()
            && self.exercise_long_transcript()
            && self.exercise_command_workflow().unwrap_or(false)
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
            if !self.tooltip.is_null() { DestroyWindow(self.tooltip); }
            DestroyWindow(self.h);
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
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
            dialog(null_mut(), "轻坞已打开。可从系统托盘找回。", "轻坞", MB_OK);
            CloseHandle(m);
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
        let class = wide("QingDockRustMain");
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
                750,
                560,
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
                    if !app.shortcut(&msg) && IsDialogMessageW(h, &msg) == 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    while let Some(event) = EVENTS.with(|q| q.borrow_mut().pop_front()) {
                        if let Err(s) = app.event(event) {
                            app.status(&s);
                        }
                        if app.quit {
                            break;
                        }
                    }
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
