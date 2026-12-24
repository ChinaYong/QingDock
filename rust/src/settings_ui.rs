#[path = "hotkey_recorder.rs"]
mod hotkey_recorder;
#[path = "local_drop_target.rs"]
mod local_drop_target;
#[path = "shortcut_transfer.rs"]
mod shortcut_transfer;

use crate::{
    core::{
        self, AppearanceChange, HostProvider, Preset, Provider, Res, Settings, SettingsArea,
        Shortcut, TextDispatch, TextDispatchMode, VisionConnection,
    },
    credentials::{self, Changes},
    launcher_theme::{self, InterfaceFont, Palette, ThemeChoice},
    local_launch::{LocalLaunchEntries, LocalLaunchEntry, MAX_LOCAL_ENTRIES},
    native::wide,
    plugins::{CheckedShortcutSample, Surface},
    result_layout::ResultLayout,
    search::ShuangpinScheme,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::Write,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};
use windows_sys::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, SetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, GetStockObject,
        GetSysColorBrush, InflateRect, InvalidateRect, LineTo, MapWindowPoints, MoveToEx,
        RestoreDC, SaveDC, SelectObject, SetBkColor, SetBkMode, SetDCPenColor, SetTextColor,
        COLOR_WINDOW, DC_PEN, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC,
        PAINTSTRUCT, TRANSPARENT,
    },
    System::{
        LibraryLoader::GetModuleHandleW,
        SystemServices::{SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_NOPREFIX, SS_OWNERDRAW},
    },
    UI::{
        Controls::{
            Dialogs::{
                GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
                OFN_PATHMUSTEXIST, OPENFILENAMEW,
            },
            SetScrollInfo, ShowScrollBar, BST_CHECKED, DRAWITEMSTRUCT, EM_EMPTYUNDOBUFFER,
            EM_GETPASSWORDCHAR, EM_GETSEL, EM_LIMITTEXT, EM_SCROLLCARET, EM_SETSEL,
            MEASUREITEMSTRUCT, TBM_SETPOS, TBM_SETRANGEMAX, TBM_SETRANGEMIN, TBM_SETTIC,
            TB_THUMBTRACK,
        },
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            EnableWindow, GetAsyncKeyState, GetFocus, GetKeyState, IsWindowEnabled, SetFocus,
            VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE,
        },
        Shell::{DefSubclassProc, DragAcceptFiles, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const CAT: u16 = 100;
const LIST: u16 = 101;
const ADD: u16 = 102;
const REMOVE: u16 = 103;
const SAVE: u16 = 104;
const CANCEL: u16 = 105;
const BROWSE: u16 = 106;
const SCRIPT_EDITOR: u16 = 107;
const PASSWORD: u16 = 108;
const CAT_RAIL: u16 = 109;
const MATCH_TOGGLE: u16 = 110;
const MATCH_CHECK: u16 = 111;
const MATCH_SAMPLE: u16 = 112;
const OPEN_PLUGINS: u16 = 113;
const PRESET_PROVIDER: u16 = 114;
const FETCH_MODELS: u16 = 115;
const MODEL_CATALOG: u16 = 116;
const TEMPLATE_SHORTCUT: u16 = 117;
const FIND_SHORTCUT: u16 = 118;
const PRESET_TEXT_DISPATCH: u16 = 119;
const RESTORE_SHORTCUT: u16 = 120;
const IMPORT_SHORTCUTS: u16 = 121;
const TRANSLATION_PROVIDER: u16 = 122;
const TRIAL_HOME: u16 = 123;
const TRIAL_PICK: u16 = 124;
const PICK_LOCAL_FILE: u16 = 125;
const PICK_LOCAL_FOLDER: u16 = 126;
const LOCAL_PATH_FIELD: usize = 1;
const RECORD_HOME: u16 = 130;
const RECORD_PANEL: u16 = 131;
const RECORD_STATUS: u16 = 132;
const HOME_HOTKEY_PRESETS: u16 = 133;
const PANEL_HOTKEY_PRESETS: u16 = 134;
const HOLD_SLIDER: u16 = 135;
const TBM_GETPOS: u32 = WM_USER;
const RESTORE_WAKE_DEFAULTS: u16 = 136;
const SIDE_TRIGGER: u16 = 137;
const TEST_SIDE_TRIGGER: u16 = 138;
const HOLD_PRESETS: [u32; 5] = [250, 300, 350, 420, 600];
const SIDE_TRIGGERS: [(&str, &str); 3] = [
    ("Back", "长按鼠标后退键"),
    ("Forward", "长按鼠标前进键"),
    ("Off", "关闭鼠标侧键"),
];
const TRANSLATION_PROVIDER_FIELD: usize = 4;
const TRANSLATOR_REGION_FIELD: usize = 9;
const TRANSLATOR_REGION_EDIT: u16 = 200 + TRANSLATOR_REGION_FIELD as u16;
const TRANSLATOR_KEY_FIELD: usize = 10;
const TRANSLATOR_REMOVE_KEY_FIELD: usize = 11;
const MODEL_FIELD: usize = 2;
const EDIT_CHANGED: u16 = 0x0300;
const EDIT_LOST_FOCUS: u16 = 0x0200;
const PRESET_PROVIDER_FIELD: usize = 2;
const LIVE_THEME: u16 = 240;
const LIVE_LAYOUT: u16 = 241;
const LIVE_PANEL_LAYOUT: u16 = 242;
const LIVE_DOUBLE_PINYIN: u16 = 243;
const FONT_FAMILY: u16 = 244;
const FONT_SIZE: u16 = 245;
const APPLY_FONT: u16 = 246;
const RESET_FONT: u16 = 247;
const SYSTEM_FONT: &str = "跟随系统";
const FONT_SIZES: [(i32, &str); 5] = [
    (13, "13 px"),
    (14, "14 px"),
    (15, "15 px"),
    (16, "16 px"),
    (17, "17 px"),
];
const APPEARANCE_FIELDS: usize = 6;
const fn appearance_slot(id: u16) -> usize {
    (id - LIVE_THEME) as usize
}
const EDIT_READ_LIMIT: usize = 25_000;
const PARAGRAPH_EDIT: u16 = 260;
const SHORTCUT_FIND_LIMIT: usize = 128;
const MATCH_SAMPLE_LIMIT: usize = 512;
const MATCH_EXTRA_HEIGHT: i32 = 168;
const DISPATCH_EXTRA_HEIGHT: i32 = 136;
const FILE_BODY_EXTRA_HEIGHT: i32 = 28;
// This test draft exposes the controls, not the per-preset permissions.
const SUPER_PANEL_FILE_BODY_ROUTE_READY: bool = true;
const PANEL_PNG_EXTRA_HEIGHT: i32 = 28;
const SUPER_PANEL_PNG_ROUTE_READY: bool = true;
const VISION_EXTRA_HEIGHT: i32 = 32;
const CHECK_SUBCLASS: usize = 1;
const RAIL_AT: i32 = 640;
const EMBEDDED_RAIL_AT: i32 = 600;
const EDGE: i32 = 16;
const RAIL_WIDTH: i32 = 148;
const NAV_ROW_HEIGHT: i32 = 36;
const MIN_FORM_HEIGHT: i32 = 361;
const PASSWORD_FIELD: usize = 3;
const AGENT_PROMPT_FIELD: usize = 4;
const COMMAND_ARGUMENTS_FIELD: usize = 3;
const ENV_FIELD: usize = 4;
const REMOVE_PASSWORD_FIELD: usize = 5;
const FILE_EXTENSIONS_FIELD: usize = 9;
const DISPATCH_MODE_FIELD: usize = 6;
const DISPATCH_HOME_FIELD: usize = 7;
const DISPATCH_PICK_FIELD: usize = 8;
const DISPATCH_IMAGE_FIELD: usize = 9;
const PROVIDER_VISION_FIELD: usize = 6;
const HOST_PROVIDER_ENABLED_FIELD: usize = 6;
const PRESET_IMAGE_CHECK: u16 = 220 + DISPATCH_IMAGE_FIELD as u16;
const PROVIDER_VISION_CHECK: u16 = 220 + PROVIDER_VISION_FIELD as u16;
const DISPATCH_FILE_BODY_FIELD: usize = 10;
const PRESET_FILE_BODY_CHECK: u16 = 220 + DISPATCH_FILE_BODY_FIELD as u16;
const DISPATCH_PANEL_PNG_FIELD: usize = 11;
const PRESET_PANEL_PNG_CHECK: u16 = 220 + DISPATCH_PANEL_PNG_FIELD as u16;
const DISPATCH_PANEL_JPEG_FIELD: usize = 12;
const PRESET_PANEL_JPEG_CHECK: u16 = 220 + DISPATCH_PANEL_JPEG_FIELD as u16;
const DISPATCH_PANEL_LARGE_JPEG_FIELD: usize = 13;
const PRESET_PANEL_LARGE_JPEG_CHECK: u16 = 220 + DISPATCH_PANEL_LARGE_JPEG_FIELD as u16;
const FIELD_COUNT: usize = 14;
const ON_SEL: u16 = 1;
const DISPATCH_CHOICES: [(Option<TextDispatchMode>, &str); 3] = [
    (None, "保持原行为"),
    (Some(TextDispatchMode::Compose), "打开草稿"),
    (Some(TextDispatchMode::Direct), "直接发送"),
];
const THEME_CHOICES: [(ThemeChoice, &str); 3] = [
    (ThemeChoice::Dark, "深色"),
    (ThemeChoice::Light, "浅色"),
    (ThemeChoice::System, "跟随 Windows"),
];
const LAYOUT_CHOICES: [(ResultLayout, &str); 2] = [
    (ResultLayout::List, "单列列表"),
    (ResultLayout::Grouped, "聚合卡片"),
];
const PANEL_LAYOUT_CHOICES: [(bool, &str); 2] = [(false, "单列列表"), (true, "四列聚合")];
const SHUANGPIN_CHOICES: [(ShuangpinScheme, &str); 4] = [
    (ShuangpinScheme::Off, "不启用双拼（保留全拼和首字母）"),
    (ShuangpinScheme::Xiaohe, "小鹤双拼"),
    (ShuangpinScheme::Microsoft, "微软双拼"),
    (ShuangpinScheme::Ziranma, "自然码双拼"),
];

pub(crate) const HOST_SETTINGS_SECTIONS: [&str; 6] = [
    "外观与搜索",
    "快捷键与翻译",
    "本地启动",
    "插件功能管理",
    "AI 提供商",
    "关于",
];
pub(crate) const PLUGIN_SETTINGS_SECTION: usize = 3;

pub(crate) fn is_plugin_settings_query(query: &str) -> bool {
    [
        "插件",
        "插件管理",
        HOST_SETTINGS_SECTIONS[PLUGIN_SETTINGS_SECTION],
        "plugin",
        "plugins",
    ]
    .iter()
    .any(|label| query.trim().eq_ignore_ascii_case(label))
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    General,
    Agents,
    Commands,
    Providers,
    HostProviders,
    Appearance,
    LocalLaunch,
    About,
}

pub(crate) struct HostSettingLocation {
    mode: Mode,
    field: Option<usize>,
    row: Option<usize>,
}
impl Mode {
    fn for_area(area: SettingsArea) -> &'static [Mode] {
        match area {
            SettingsArea::Host => &[
                Self::General,
                Self::Appearance,
                Self::LocalLaunch,
                Self::HostProviders,
                Self::About,
            ],
            SettingsArea::Anywhere => &[Self::Agents, Self::Providers],
            SettingsArea::Shortcuts => &[Self::Commands],
        }
    }
    fn has_items(self) -> bool {
        self.is_provider() || matches!(self, Self::Agents | Self::Commands | Self::LocalLaunch)
    }
    fn is_provider(self) -> bool {
        matches!(self, Self::Providers | Self::HostProviders)
    }
    fn label(self) -> &'static str {
        match self {
            Self::General => "快捷键与翻译",
            Self::Agents => "预设",
            Self::Commands => "快捷指令",
            Self::Providers => "模型连接",
            Self::HostProviders => "AI 提供商",
            Self::Appearance => "外观与搜索",
            Self::LocalLaunch => "本地启动",
            Self::About => "关于",
        }
    }
    fn empty(self) -> &'static str {
        match self {
            Self::Agents => "还没有预设。点「添加」创建一个。",
            Self::Commands => "还没有快捷指令。点「添加」配置一个。",
            Self::Providers => "还没有模型连接。点「添加」配置一个。",
            Self::HostProviders => {
                "还没有主程序连接。添加并保存后，在「快捷键与翻译」选择翻译连接。"
            }
            Self::LocalLaunch => "暂无自定义入口。点「添加」，再选择文件或文件夹，也可以粘贴路径。",
            _ => "",
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Self::General => "临时复制可能被剪贴板历史或同步工具记录。",
            Self::Agents => {
                "从「模型连接」选择已配置的连接。填写 HTTPS 网页时只打开网页并复制文字。"
            }
            Self::Commands => "主页：关键字 + 文字",
            Self::Providers => "填完整推理 URL，含 /chat/completions。更换地址后请重填 API 密钥。",
            Self::HostProviders => {
                "供内置翻译使用。填写 OpenAI 兼容推理地址，密钥保存在 Windows 凭据管理器。"
            }
            Self::Appearance => "布局和双拼确认后生效。应用字体时，缺少的字体会回退到系统字体。",
            Self::LocalLaunch => "可批量拖入文件或文件夹，也可选择或粘贴路径。保存后可在主页搜索。",
            Self::About => "轻坞 QingDock · Windows 快捷启动与选区工具",
        }
    }
}

#[derive(Clone, Copy)]
struct Field {
    name: &'static str,
    tall: i32,
    check: bool,
}
const fn field(n: &'static str) -> Field {
    Field {
        name: n,
        tall: 28,
        check: false,
    }
}
const fn large(n: &'static str, h: i32) -> Field {
    Field {
        name: n,
        tall: h,
        check: false,
    }
}
const fn check(n: &'static str) -> Field {
    Field {
        name: n,
        tall: 24,
        check: true,
    }
}
fn fields(m: Mode) -> &'static [Field] {
    match m {
        Mode::General => {
            const {
                &[
                    field("启动器快捷键"),
                    field("划词快捷键"),
                    field("鼠标侧键"),
                    field("长按毫秒"),
                    field("翻译引擎"),
                    field("翻译目标语言"),
                    check("划词失败时允许临时复制"),
                    check("超级面板自动翻译"),
                    check("允许向所选在线翻译服务自动发送选区"),
                    field("微软机翻区域"),
                    field("微软机翻密钥"),
                    check("移除已保存的微软机翻密钥"),
                ]
            }
        }
        Mode::Agents => {
            const {
                &[
                    field("名称"),
                    field("关键字"),
                    field("模型连接"),
                    field("官方网页 HTTPS 地址"),
                    large("系统提示词", 103),
                    check("旧版预设：优先显示快速结果"),
                    field("预设使用方式"),
                    check("主页纯文字"),
                    check("超级面板选中文字"),
                    check("主页问题＋图片"),
                    check("超级面板文件正文（TXT/MD）"),
                    check("超级面板 PNG 图片"),
                    check("超级面板 JPG/JPEG 图片（打开草稿）"),
                    check("允许大尺寸 JPEG（发送缩小版）"),
                ]
            }
        }
        Mode::Commands => {
            const {
                &[
                    field("名称"),
                    field("关键字"),
                    field("脚本或程序路径"),
                    large("静态参数，每行一个", 55),
                    field("附加正则（选填）"),
                    field("传入捕获组编号（选填）"),
                    check("匹配纯网址"),
                    check("传入 QINGDOCK_INPUT"),
                    check("执行前弹确认"),
                    field("面板文件后缀"),
                ]
            }
        }
        Mode::About => &[],
        Mode::Appearance => {
            const {
                &[
                    field("启动器主题"),
                    field("快捷主页布局"),
                    field("超级面板布局"),
                    field("双拼方案"),
                    field("界面字体"),
                    field("界面字号"),
                ]
            }
        }
        Mode::LocalLaunch => const { &[field("显示名称（选填）"), field("本地绝对路径")] },
        Mode::Providers => {
            const {
                &[
                    field("连接 ID（自定义）"),
                    field("完整推理 URL"),
                    field("模型名（服务商）"),
                    field("API 密钥"),
                    field("密钥环境变量（可选）"),
                    check("移除已保存密钥（保存后生效）"),
                    check("此地址和模型支持图片输入（OpenAI 兼容）"),
                ]
            }
        }
        Mode::HostProviders => {
            const {
                &[
                    field("连接 ID（自定义）"),
                    field("完整推理 URL"),
                    field("模型名（服务商）"),
                    field("API 密钥"),
                    field("密钥环境变量（可选）"),
                    check("移除已保存密钥（保存后生效）"),
                    check("启用此提供商"),
                ]
            }
        }
    }
}

enum Event {
    Command(u16, u16),
    HostTextChanged,
    CommitHostEdit,
    HoldSlider { milliseconds: u32, commit: bool },
    LocalDrop(Option<crate::host_input::HostInput>),
    RestoreShortcut(ShortcutRestoreReceipt),
    ImportShortcuts(shortcut_transfer::Activation),
    Close,
    Resize,
}
thread_local! {
    static PUTTING_TEXT: Cell<bool> = const { Cell::new(false) };
}
struct Chrome {
    hint: HWND,
    empty: HWND,
    error: HWND,
    palette: Palette,
    background: HBRUSH,
    inset: HBRUSH,
}
impl Drop for Chrome {
    fn drop(&mut self) {
        unsafe {
            if !self.background.is_null() {
                DeleteObject(self.background);
            }
            if !self.inset.is_null() {
                DeleteObject(self.inset);
            }
        }
    }
}
struct DetachedEditorFocus {
    child: HWND,
    parking: bool,
    // Only the detached Quick Commands editor admits Restore requests.
    restore_generation: Option<u64>,
    import_stop: Option<Arc<AtomicBool>>,
    import_focus_generation: Option<u64>,
    import_enter: Option<shortcut_transfer::Activation>,
}

thread_local! {
    static EVENTS: RefCell<BTreeMap<usize, VecDeque<Event>>> = const { RefCell::new(BTreeMap::new()) };
    static CHROME: RefCell<BTreeMap<usize, Chrome>> = const { RefCell::new(BTreeMap::new()) };
    static DETACHED_EDITOR_FOCUS: RefCell<BTreeMap<usize, DetachedEditorFocus>> = const { RefCell::new(BTreeMap::new()) };
    static RESTORE_SENDER: Cell<usize> = const { Cell::new(0) };
}

const DETACHED_EDITOR_FOCUS_SUBCLASS: usize = 1;
const SHORTCUT_RESTORE_SUBCLASS: usize = 2;

fn restore_generation(owner: HWND) -> Option<u64> {
    DETACHED_EDITOR_FOCUS.with(|states| states.borrow().get(&(owner as usize))?.restore_generation)
}

fn invalidate_restore(owner: HWND) {
    DETACHED_EDITOR_FOCUS.with(|states| {
        if let Some(state) = states.borrow_mut().get_mut(&(owner as usize)) {
            state.restore_generation = state
                .restore_generation
                .and_then(|value| value.checked_add(1));
            if let Some(stop) = &state.import_stop {
                stop.store(true, Ordering::Release);
            }
        }
    });
}

fn shortcut_field_id(i: usize, field: &Field) -> u16 {
    if field.check {
        220 + i as u16
    } else if i == COMMAND_ARGUMENTS_FIELD {
        PARAGRAPH_EDIT + 1
    } else {
        200 + i as u16
    }
}

unsafe extern "system" fn shortcut_restore_button_proc(
    child: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    editor: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        RemoveWindowSubclass(child, Some(shortcut_restore_button_proc), id);
    }
    if message == WM_KILLFOCUS {
        if GetDlgCtrlID(child) == i32::from(IMPORT_SHORTCUTS) {
            // Picker and review own focus temporarily; no read is armed in
            // either modal. An in-flight read cannot survive leaving its button.
            shortcut_transfer::stop_pending(editor as HWND);
        } else {
            invalidate_restore(editor as HWND);
        }
    }
    if matches!(message, WM_LBUTTONUP | BM_CLICK) || (message == WM_KEYUP && w == VK_SPACE as usize)
    {
        // A raw parent WM_COMMAND is not an invocation of the native Button.
        // BM_CLICK remains an available native Button/accessibility action.
        let previous = RESTORE_SENDER.with(|sender| sender.replace(child as usize));
        let result = DefSubclassProc(child, message, w, l);
        RESTORE_SENDER.with(|sender| sender.set(previous));
        return result;
    }
    DefSubclassProc(child, message, w, l)
}

unsafe extern "system" fn detached_editor_focus_proc(
    child: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    editor: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        RemoveWindowSubclass(child, Some(detached_editor_focus_proc), id);
        DETACHED_EDITOR_FOCUS.with(|states| {
            if let Some(state) = states
                .borrow_mut()
                .get_mut(&editor)
                .filter(|state| state.child == child)
            {
                state.child = null_mut();
            }
        });
    }
    // Native programmatic changes to a multiline Edit or checkbox may have
    // no EN_CHANGE/BN_CLICKED. A real subsequent value/row change still
    // invalidates a previously queued Restore.
    if matches!(message, WM_SETTEXT | BM_SETCHECK | LB_SETCURSEL) {
        let control = GetDlgCtrlID(child) as u16;
        if (message == LB_SETCURSEL && control == LIST)
            || fields(Mode::Commands).iter().enumerate().any(|(i, field)| {
                control == shortcut_field_id(i, field)
                    && message == (if field.check { BM_SETCHECK } else { WM_SETTEXT })
            })
        {
            invalidate_restore(editor as HWND);
        }
    }
    let result = DefSubclassProc(child, message, w, l);
    if message == WM_SETFOCUS
        && GetFocus() == child
        && GetParent(child) == editor as HWND
        && IsWindowVisible(child) != 0
        && IsWindowEnabled(child) != 0
        && crate::plugin_frame::identity(GetAncestor(child, GA_ROOT))
            .is_some_and(crate::plugin_frame::Identity::accepts_ui)
    {
        // WM_SETFOCUS is synchronous even when clicking a child, tabbing, or
        // external activation later removes native focus before the app pump.
        DETACHED_EDITOR_FOCUS.with(|states| {
            if let Some(state) = states
                .borrow_mut()
                .get_mut(&editor)
                .filter(|state| !state.parking)
            {
                state.child = child;
            }
        });
    }
    result
}
fn chrome_palette(h: HWND) -> Option<Palette> {
    CHROME.with(|state| state.borrow().get(&(h as usize)).map(|c| c.palette))
}
// Keep the system checkbox's input, name, selection state and accessibility
// provider; only replace its painting when our Settings palette is active.
unsafe extern "system" fn check_subclass(
    h: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        RemoveWindowSubclass(h, Some(check_subclass), id);
        return DefSubclassProc(h, message, w, l);
    }
    if let Some(p) = chrome_palette(GetParent(h)) {
        match message {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut paint: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(h, &mut paint);
                if !dc.is_null() {
                    draw_checkbox(h, dc, p);
                }
                EndPaint(h, &paint);
                return 0;
            }
            WM_PRINTCLIENT | WM_PRINT if w != 0 => {
                draw_checkbox(h, w as HDC, p);
                return 0;
            }
            _ => {}
        }
        let result = DefSubclassProc(h, message, w, l);
        // Native state changes still have their normal side effects; make
        // sure our focus ring and selected glyph follow immediately.
        if matches!(
            message,
            WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE | BM_SETCHECK | BM_SETSTATE | BM_CLICK
        ) {
            InvalidateRect(h, null(), 0);
        }
        return result;
    }
    DefSubclassProc(h, message, w, l)
}

unsafe fn draw_checkbox(h: HWND, dc: HDC, p: Palette) {
    let saved = SaveDC(dc);
    if saved == 0 {
        return;
    }
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(h, &mut r);
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let px = |n: i32| n * dpi / 96;
    let focused = GetFocus() == h;
    let disabled = IsWindowEnabled(h) == 0;
    let held = msg(h, BM_GETSTATE, 0, 0) & BST_PUSHED as isize != 0;
    let checked = msg(h, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    let fg = if disabled { p.muted } else { p.text };
    launcher_theme::fill(dc, &r, p.background);
    let size = px(13);
    let top = (r.bottom - size) / 2;
    let mut mark = RECT {
        left: px(2),
        top,
        right: px(2) + size,
        bottom: top + size,
    };
    launcher_theme::fill(
        dc,
        &mark,
        if focused || checked {
            p.accent
        } else {
            p.outline
        },
    );
    InflateRect(&mut mark, -1, -1);
    launcher_theme::fill(
        dc,
        &mark,
        if held || checked {
            p.selection
        } else {
            p.surface
        },
    );
    if checked {
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, if disabled { p.muted } else { p.accent });
        let x = px(2);
        MoveToEx(dc, x + px(3), top + px(6), null_mut());
        LineTo(dc, x + px(6), top + px(9));
        LineTo(dc, x + px(10), top + px(4));
    }
    let font = msg(h, WM_GETFONT, 0, 0);
    if font != 0 {
        SelectObject(dc, font as _);
    }
    let mut text = [0u16; 256];
    let count = GetWindowTextW(h, text.as_mut_ptr(), text.len() as i32);
    let mut label = RECT {
        left: px(22),
        right: r.right - px(4),
        ..r
    };
    SetTextColor(dc, fg);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        text.as_ptr(),
        count,
        &mut label,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if focused && !disabled {
        let y = r.bottom - 1;
        let line = RECT {
            left: px(1),
            top: y,
            right: r.right - px(1),
            bottom: y + 1,
        };
        launcher_theme::fill(dc, &line, p.accent);
    }
    RestoreDC(dc, saved);
}

unsafe fn paint(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    if w == 0 {
        return None;
    }
    let dc = w as HDC;
    CHROME.with(|state| {
        let state = state.borrow();
        let theme = state.get(&(h as usize))?;
        if m == WM_ERASEBKGND {
            let mut rect: RECT = std::mem::zeroed();
            GetClientRect(h, &mut rect);
            FillRect(dc, &rect, theme.background);
            return Some(1);
        }
        let field = l as HWND;
        let inset = matches!(m, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX);
        let p = theme.palette;
        let foreground = if field == theme.error {
            p.accent
        } else if field == theme.hint || field == theme.empty {
            p.muted
        } else {
            p.text
        };
        SetTextColor(dc, foreground);
        SetBkColor(dc, if inset { p.surface } else { p.background });
        Some((if inset { theme.inset } else { theme.background }) as LRESULT)
    })
}
unsafe fn scroll_info(h: HWND, mask: u32) -> SCROLLINFO {
    let mut info = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: mask,
        ..std::mem::zeroed()
    };
    GetScrollInfo(h, SB_VERT, &mut info);
    info
}

fn scroll_limit(info: &SCROLLINFO) -> i32 {
    info.nMax
        .saturating_sub(info.nPage.saturating_sub(1) as i32)
        .max(0)
}

unsafe fn settings_child_rect(h: HWND, child: HWND) -> Option<RECT> {
    let mut rect: RECT = std::mem::zeroed();
    if GetWindowRect(child, &mut rect) == 0 {
        return None;
    }
    MapWindowPoints(null_mut(), h, (&mut rect as *mut RECT).cast::<POINT>(), 2);
    Some(rect)
}

unsafe fn scroll_form(h: HWND, info: &SCROLLINFO, requested: i32) {
    let next = requested.clamp(0, scroll_limit(info));
    let delta = info.nPos - next;
    if delta == 0 {
        return;
    }
    // Run inside the native scrollbar's modal message loop. Posting this to
    // the outer app would let the thumb move without moving the fields.
    // Move the controls in a batch, without touching focus, Z-order or values.
    let mut children = Vec::new();
    let mut child = GetWindow(h, GW_CHILD);
    while !child.is_null() {
        if let Some(r) = settings_child_rect(h, child) {
            children.push((child, r.left, r.top + delta));
        }
        child = GetWindow(child, GW_HWNDNEXT);
    }
    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE;
    let mut batch = BeginDeferWindowPos(children.len() as i32);
    for &(child, x, y) in &children {
        if batch.is_null() {
            break;
        }
        batch = DeferWindowPos(batch, child, null_mut(), x, y, 0, 0, flags);
    }
    if batch.is_null() || EndDeferWindowPos(batch) == 0 {
        for (child, x, y) in children {
            SetWindowPos(child, null_mut(), x, y, 0, 0, flags);
        }
    }
    let pos = SCROLLINFO {
        fMask: SIF_POS,
        nPos: next,
        ..*info
    };
    SetScrollInfo(h, SB_VERT, &pos, 1);
    InvalidateRect(h, null(), 1);
}

unsafe fn make_field_visible(h: HWND, field: HWND) {
    let info = scroll_info(h, SIF_RANGE | SIF_PAGE | SIF_POS);
    if scroll_limit(&info) == 0 || GetParent(field) != h {
        return;
    }
    if let Some(r) = settings_child_rect(h, field) {
        let next = crate::geometry::reveal_scroll_y(
            info.nPos,
            info.nPage as i32,
            r.top,
            r.bottom,
            scroll_limit(&info),
        );
        scroll_form(h, &info, next);
    }
}

unsafe extern "system" fn wnd(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_HSCROLL if l != 0 && l as HWND == GetDlgItem(h, i32::from(HOLD_SLIDER)) => {
            let milliseconds = msg(l as HWND, TBM_GETPOS, 0, 0) as u32;
            EVENTS.with(|events| {
                events
                    .borrow_mut()
                    .entry(h as usize)
                    .or_default()
                    .push_back(Event::HoldSlider {
                        milliseconds,
                        commit: u32::from(w as u16) != TB_THUMBTRACK,
                    })
            });
            return 0;
        }
        WM_VSCROLL if l == 0 => {
            let info = scroll_info(h, SIF_RANGE | SIF_PAGE | SIF_POS | SIF_TRACKPOS);
            let step = (24 * GetDpiForWindow(h).max(96) / 96) as i32;
            let page = (info.nPage as i32 - step).max(step);
            let pos = match w as u16 as i32 {
                SB_LINEUP => info.nPos - step,
                SB_LINEDOWN => info.nPos + step,
                SB_PAGEUP => info.nPos - page,
                SB_PAGEDOWN => info.nPos + page,
                SB_TOP => 0,
                SB_BOTTOM => scroll_limit(&info),
                SB_THUMBTRACK => info.nTrackPos,
                SB_THUMBPOSITION => (w >> 16) as u16 as i32,
                _ => return 0,
            };
            scroll_form(h, &info, pos);
            return 0;
        }
        WM_MOUSEWHEEL => {
            let info = scroll_info(h, SIF_RANGE | SIF_PAGE | SIF_POS);
            if scroll_limit(&info) != 0 {
                let delta = (w >> 16) as u16 as i16 as i32;
                let stride = (54 * GetDpiForWindow(h).max(96) / 96) as i32;
                scroll_form(h, &info, info.nPos - delta * stride / 120);
                return 0;
            }
        }
        WM_MEASUREITEM if w == CAT_RAIL as usize && l != 0 => {
            let item = &mut *(l as *mut MEASUREITEMSTRUCT);
            item.itemHeight = NAV_ROW_HEIGHT as u32 * GetDpiForWindow(h).max(96) / 96;
            return 1;
        }
        WM_DRAWITEM if w == CAT_RAIL as usize && l != 0 => {
            launcher_theme::draw_palette(
                h,
                &*(l as *const DRAWITEMSTRUCT),
                false,
                chrome_palette(h),
            );
            return 1;
        }
        WM_DRAWITEM if l != 0 && w == local_drop_target::DROP_HINT as usize => {
            local_drop_target::draw(h, &*(l as *const DRAWITEMSTRUCT));
            return 1;
        }
        WM_DRAWITEM
            if l != 0
                && matches!(
                    w as u16,
                    ADD | REMOVE
                        | TEMPLATE_SHORTCUT
                        | RESTORE_SHORTCUT
                        | IMPORT_SHORTCUTS
                        | FIND_SHORTCUT
                        | SAVE
                        | CANCEL
                        | BROWSE
                        | SCRIPT_EDITOR
                        | MATCH_TOGGLE
                        | MATCH_CHECK
                        | TRIAL_HOME
                        | TRIAL_PICK
                        | OPEN_PLUGINS
                        | FETCH_MODELS
                        | PICK_LOCAL_FILE
                        | PICK_LOCAL_FOLDER
                        | RECORD_HOME
                        | RECORD_PANEL
                        | APPLY_FONT
                        | RESET_FONT
                        | HOME_HOTKEY_PRESETS
                        | PANEL_HOTKEY_PRESETS
                        | RESTORE_WAKE_DEFAULTS
                        | TEST_SIDE_TRIGGER
                ) =>
        {
            launcher_theme::draw_settings_button(
                h,
                &*(l as *const DRAWITEMSTRUCT),
                chrome_palette(h),
                w == SAVE as usize,
            );
            return 1;
        }
        WM_ERASEBKGND | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX
        | WM_CTLCOLORBTN => {
            if let Some(result) = paint(h, m, w, l) {
                return result;
            }
        }
        _ => {}
    }
    if m == WM_COMMAND {
        let command = w as u16;
        let notice = (w >> 16) as u16;
        if command == FONT_FAMILY
            && u32::from(notice) == CBN_EDITCHANGE
            && PUTTING_TEXT.with(Cell::get)
        {
            return 0;
        }
        if GetWindowLongPtrW(h, GWLP_USERDATA) == 1
            && l != 0
            && GetDlgItem(h, i32::from(command)) == l as HWND
            && ((200..200 + FIELD_COUNT as u16).contains(&command) || command == PASSWORD)
        {
            let change = match notice {
                EDIT_CHANGED if !PUTTING_TEXT.with(Cell::get) => Some(Event::HostTextChanged),
                EDIT_LOST_FOCUS => Some(Event::CommitHostEdit),
                _ => None,
            };
            if let Some(change) = change {
                EVENTS.with(|events| {
                    events
                        .borrow_mut()
                        .entry(h as usize)
                        .or_default()
                        .push_back(change)
                });
            }
        }
        if matches!(command, RECORD_HOME | RECORD_PANEL) {
            if notice == 0 && l != 0 && GetDlgItem(h, i32::from(command)) == l as HWND {
                hotkey_recorder::clicked(h, l as HWND);
            }
            return 0;
        }
        if matches!(command, PICK_LOCAL_FILE | PICK_LOCAL_FOLDER) {
            let child = GetDlgItem(h, i32::from(command));
            if notice == 0
                && !child.is_null()
                && l as HWND == child
                && GetFocus() == child
                && IsWindowEnabled(child) != 0
                && IsWindowVisible(child) != 0
            {
                EVENTS.with(|events| {
                    events
                        .borrow_mut()
                        .entry(h as usize)
                        .or_default()
                        .push_back(Event::Command(command, notice))
                });
            }
            return 0;
        }
        if matches!(command, RESTORE_SHORTCUT | IMPORT_SHORTCUTS) {
            let child = GetDlgItem(h, i32::from(command));
            if !child.is_null()
                && l as HWND == child
                && notice == 0
                && RESTORE_SENDER.with(Cell::get) == child as usize
            {
                let event = if command == RESTORE_SHORTCUT {
                    shortcut_restore_receipt(h, child).map(Event::RestoreShortcut)
                } else {
                    shortcut_transfer::activation(h, child).map(Event::ImportShortcuts)
                };
                if let Some(event) = event {
                    EVENTS.with(|events| {
                        events
                            .borrow_mut()
                            .entry(h as usize)
                            .or_default()
                            .push_back(event)
                    });
                }
            }
            return 0;
        }
        // Observe only real mutations of the Quick form and its selected row.
        if restore_generation(h).is_some()
            && l != 0
            && GetDlgItem(h, i32::from(command)) == l as HWND
            && ((command == LIST && notice == ON_SEL)
                || fields(Mode::Commands).iter().enumerate().any(|(i, field)| {
                    command == shortcut_field_id(i, field)
                        && notice == (if field.check { 0 } else { EDIT_CHANGED })
                }))
        {
            invalidate_restore(h);
        }
    }
    let event = match m {
        WM_DROPFILES => {
            let input = crate::host_clipboard::take_shell_drop(w);
            if IsWindowVisible(h) == 0
                || IsWindowEnabled(h) == 0
                || GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_ACCEPTFILES == 0
            {
                return 0;
            }
            Event::LocalDrop(input)
        }
        WM_COMMAND
            if (matches!(
                w as u16,
                CAT | TRANSLATION_PROVIDER
                    | PRESET_PROVIDER
                    | PRESET_TEXT_DISPATCH
                    | FETCH_MODELS
                    | MODEL_CATALOG
                    | TEMPLATE_SHORTCUT
                    | FIND_SHORTCUT
                    | LIVE_THEME
                    | LIVE_LAYOUT
                    | LIVE_PANEL_LAYOUT
                    | LIVE_DOUBLE_PINYIN
                    | FONT_FAMILY
                    | FONT_SIZE
                    | APPLY_FONT
                    | RESET_FONT
                    | TRIAL_HOME
                    | TRIAL_PICK
                    | HOME_HOTKEY_PRESETS
                    | PANEL_HOTKEY_PRESETS
                    | RESTORE_WAKE_DEFAULTS
                    | SIDE_TRIGGER
                    | TEST_SIDE_TRIGGER
            ) || (matches!(
                w as u16,
                LIST | ADD
                    | REMOVE
                    | SAVE
                    | CANCEL
                    | BROWSE
                    | SCRIPT_EDITOR
                    | MATCH_TOGGLE
                    | MATCH_CHECK
            ) && crate::plugin_frame::is_plugin_frame(GetAncestor(h, GA_ROOT)))
                || (matches!(
                    w as u16,
                    PROVIDER_VISION_CHECK
                        | PRESET_IMAGE_CHECK
                        | PRESET_FILE_BODY_CHECK
                        | PRESET_PANEL_PNG_CHECK
                        | PRESET_PANEL_JPEG_CHECK
                        | PRESET_PANEL_LARGE_JPEG_CHECK
                ) && crate::plugin_frame::identity(GetAncestor(h, GA_ROOT))
                    .is_some_and(|frame| frame.is_kind(crate::plugin_frame::Kind::Anywhere))))
                && (l == 0 || GetDlgItem(h, i32::from(w as u16)) != l as HWND) =>
        {
            return 0
        }
        WM_COMMAND => Event::Command(w as u16, (w >> 16) as u16),
        WM_CLOSE => Event::Close,
        WM_SIZE => Event::Resize,
        _ => return DefWindowProcW(h, m, w, l),
    };
    EVENTS.with(|e| {
        e.borrow_mut()
            .entry(h as usize)
            .or_default()
            .push_back(event)
    });
    0
}
fn win(h: HWND, tag: &str, title: &str, style: u32, ex: u32, id: u16) -> HWND {
    unsafe {
        let child = CreateWindowExW(
            ex,
            wide(tag).as_ptr(),
            wide(title).as_ptr(),
            WS_CHILD | style,
            0,
            0,
            0,
            0,
            h,
            id as usize as HMENU,
            GetModuleHandleW(null()),
            null_mut(),
        );
        if !child.is_null()
            && style & WS_TABSTOP != 0
            && DETACHED_EDITOR_FOCUS.with(|states| states.borrow().contains_key(&(h as usize)))
            && SetWindowSubclass(
                child,
                Some(detached_editor_focus_proc),
                DETACHED_EDITOR_FOCUS_SUBCLASS,
                h as usize,
            ) == 0
        {
            // A required child without its focus receipt is an incomplete
            // detached editor. Let the existing initialization check roll back.
            DestroyWindow(child);
            return null_mut();
        }
        child
    }
}
fn msg(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, m, w, l) }
}
fn put(h: HWND, v: &str) {
    PUTTING_TEXT.with(|writing| {
        let previous = writing.replace(true);
        unsafe {
            SetWindowTextW(h, wide(v).as_ptr());
        }
        writing.set(previous);
    });
}
fn get(h: HWND) -> String {
    unsafe {
        let l = GetWindowTextLengthW(h).clamp(0, EDIT_READ_LIMIT as i32);
        let mut b = vec![0u16; l as usize + 1];
        let n = GetWindowTextW(h, b.as_mut_ptr(), l + 1).max(0);
        String::from_utf16_lossy(&b[..n as usize]).replace("\r\n", "\n")
    }
}

fn read_shortcut_text(h: HWND) -> Res<String> {
    let unreadable = || "无法完整读取指令路径或参数。".to_owned();
    let length = edit_length(h).ok_or_else(unreadable)?;
    let capacity = i32::try_from(length + 1).map_err(|_| unreadable())?;
    let mut units = vec![0; capacity as usize];
    let read = unsafe { GetWindowTextW(h, units.as_mut_ptr(), capacity) };
    if read as usize != length {
        return Err(unreadable());
    }
    String::from_utf16(&units[..length])
        .map(|text| text.replace("\r\n", "\n"))
        .map_err(|_| unreadable())
}
fn show(h: HWND, v: bool) {
    unsafe {
        ShowWindow(h, if v { SW_SHOW } else { SW_HIDE });
    }
}
fn norm(v: String) -> Option<String> {
    let v = v.trim();
    (!v.is_empty()).then(|| v.to_owned())
}
fn picked_hotkey(button: HWND, options: &[&'static str]) -> Option<&'static str> {
    unsafe {
        let owner = GetAncestor(button, GA_ROOT);
        if GetForegroundWindow() != owner || GetFocus() != button || IsWindowVisible(button) == 0 {
            return None;
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for (index, label) in options.iter().enumerate() {
            AppendMenuW(menu, MF_STRING, index + 1, wide(label).as_ptr());
        }
        let mut bounds = std::mem::zeroed();
        GetWindowRect(button, &mut bounds);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTALIGN,
            bounds.right,
            bounds.bottom,
            0,
            owner,
            null(),
        );
        DestroyMenu(menu);
        if selected <= 0
            || GetForegroundWindow() != owner
            || GetFocus() != button
            || IsWindowVisible(button) == 0
        {
            return None;
        }
        options.get(selected as usize - 1).copied()
    }
}
fn confirm(h: HWND, txt: &str) -> bool {
    unsafe {
        MessageBoxW(
            h,
            wide(txt).as_ptr(),
            wide("轻坞设置").as_ptr(),
            MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDOK
    }
}
fn extension_ok(s: &str) -> bool {
    crate::native::supported_shortcut(Path::new(s))
}

pub struct SettingsDraft {
    pub settings: Settings,
    pub credentials: Changes,
}

// An abandoned synchronous WinHTTP call is allowed to return on its worker.
// Keep one transport slot process-wide even if the editor is closed meanwhile.
static CATALOG_BUSY: AtomicBool = AtomicBool::new(false);

pub(crate) struct CatalogSlot;
impl CatalogSlot {
    pub(crate) fn acquire() -> Res<Self> {
        if CATALOG_BUSY.swap(true, Ordering::AcqRel) {
            Err("上一次读取尚未结束。请重试，或手动填写模型名。".into())
        } else {
            Ok(Self)
        }
    }
}
impl Drop for CatalogSlot {
    fn drop(&mut self) {
        CATALOG_BUSY.store(false, Ordering::Release);
    }
}

struct CatalogRead {
    stop: Arc<AtomicBool>,
    answer: mpsc::Receiver<Res<core::ModelCatalog>>,
}

impl Drop for CatalogRead {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, PartialEq, Eq)]
enum PluginFieldValue {
    Text(Vec<u16>),
    Choice(isize),
}

fn plugin_edit_units(control: HWND) -> Option<Vec<u16>> {
    let len = edit_length(control)?;
    if len > EDIT_READ_LIMIT || composing(control) {
        return None;
    }
    let mut raw = vec![0; len + 1];
    if len != 0
        && unsafe { GetWindowTextW(control, raw.as_mut_ptr(), raw.len() as i32) } != len as i32
    {
        return None;
    }
    raw.truncate(len);
    Some(raw)
}

#[derive(PartialEq, Eq)]
struct ShortcutRestoreReceipt {
    field_generation: u64,
    row: usize,
    values: Vec<PluginFieldValue>,
}

fn shortcut_restore_receipt(owner: HWND, button: HWND) -> Option<ShortcutRestoreReceipt> {
    let frame = crate::plugin_frame::identity(unsafe { GetAncestor(owner, GA_ROOT) })?;
    if !frame.is_kind(crate::plugin_frame::Kind::Shortcuts)
        || !frame.accepts_ui()
        || unsafe {
            GetFocus() != button || IsWindowVisible(button) == 0 || IsWindowEnabled(button) == 0
        }
    {
        return None;
    }
    let field_generation = restore_generation(owner)?;
    let list = unsafe { GetDlgItem(owner, i32::from(LIST)) };
    if list.is_null() {
        return None;
    }
    let row = usize::try_from(msg(list, LB_GETCURSEL, 0, 0)).ok()?;
    let mut values = Vec::new();
    for (i, field) in fields(Mode::Commands).iter().enumerate() {
        let control = unsafe { GetDlgItem(owner, i32::from(shortcut_field_id(i, field))) };
        if control.is_null() {
            return None;
        }
        values.push(if field.check {
            let choice = msg(control, BM_GETCHECK, 0, 0);
            if choice != 0 && choice != BST_CHECKED as isize {
                return None;
            }
            PluginFieldValue::Choice(choice)
        } else {
            PluginFieldValue::Text(plugin_edit_units(control)?)
        });
    }
    Some(ShortcutRestoreReceipt {
        field_generation,
        row,
        values,
    })
}

struct ShortcutRestoreBaseline {
    row: usize,
    record: Shortcut,
    values: Vec<PluginFieldValue>,
}

struct ShortcutTemplate {
    row: usize,
    original_keyword: String,
}

struct Editor {
    h: HWND,
    local_drop: Option<local_drop_target::LocalDropTarget>,
    detached: Option<crate::plugin_frame::Identity>,
    font: *mut std::ffi::c_void,
    title_font: *mut std::ffi::c_void,
    font_height: i32,
    font_fallback: bool,
    viewport_height: i32,
    applied_theme: ThemeChoice,
    custom_checks: bool,
    cat: HWND,
    rail: HWND,
    rail_mode: bool,
    category_drop: Option<bool>,
    plugins: HWND,
    heading: HWND,
    empty: HWND,
    list: HWND,
    shortcut_find_label: HWND,
    shortcut_find_edit: HWND,
    shortcut_find_next: HWND,
    hint: HWND,
    build_label: HWND,
    err: HWND,
    add: HWND,
    remove: HWND,
    template_shortcut: HWND,
    restore_shortcut: HWND,
    restore_shortcut_hint: HWND,
    import_shortcut: HWND,
    shortcut_import: Option<shortcut_transfer::Read>,
    save: HWND,
    cancel: HWND,
    browse: HWND,
    local_path_buttons: [HWND; 2],
    record_keys: [HWND; 2],
    hotkey_presets: [HWND; 2],
    hold_slider: HWND,
    restore_wake: HWND,
    side_trigger: HWND,
    test_side: HWND,
    script_editor: HWND,
    match_toggle: HWND,
    match_label: HWND,
    match_sample: HWND,
    match_check: HWND,
    match_result: HWND,
    match_open: bool,
    trial_buttons: [HWND; 2],
    checked_sample: Option<CheckedShortcutSample>,
    password: HWND,
    credentials: Changes,
    original_targets: BTreeSet<String>,
    vision_draft: Option<(VisionConnection, Option<String>)>,
    config_dir: PathBuf,
    exe_dir: PathBuf,
    labels: [HWND; FIELD_COUNT],
    texts: [HWND; FIELD_COUNT],
    paragraphs: [HWND; 2],
    paragraph_labels: [HWND; 2],
    password_label: HWND,
    translation_picker: HWND,
    translation_choices: Vec<TranslationBinding>,
    legacy_translation_draft: Option<(String, TranslationBinding)>,
    translation_binding: TranslationBinding,
    translation_index: usize,
    translation_drop: Option<bool>,
    provider_picker: HWND,
    provider_label: HWND,
    provider_choices: Vec<Option<String>>,
    provider_index: usize,
    provider_drop: Option<bool>,
    dispatch_picker: HWND,
    dispatch_label: HWND,
    dispatch_help: HWND,
    dispatch_index: usize,
    offer_file_body: bool,
    offer_panel_png: bool,
    dispatch_drop: Option<bool>,
    fetch_models: HWND,
    model_catalog: HWND,
    catalog_label: HWND,
    catalog_status: HWND,
    catalog_read: Option<CatalogRead>,
    catalog_models: Vec<String>,
    catalog_drop: Option<bool>,
    catalog_password_target: Option<String>,
    checks: [HWND; FIELD_COUNT],
    appearance: [HWND; APPEARANCE_FIELDS],
    appearance_labels: [HWND; APPEARANCE_FIELDS],
    font_actions: [HWND; 2],
    general: Settings,
    area: SettingsArea,
    mode: Mode,
    index: Option<usize>,
    loaded_plugin_fields: Option<Vec<PluginFieldValue>>,
    shortcut_restore_baseline: Option<ShortcutRestoreBaseline>,
    local_new: bool,
    shortcut_template: Option<ShortcutTemplate>,
    accept: bool,
    done: bool,
}
impl Drop for Editor {
    fn drop(&mut self) {
        self.local_drop.take();
        unsafe {
            DETACHED_EDITOR_FOCUS.with(|states| states.borrow_mut().remove(&(self.h as usize)));
            // Keep paint brushes alive until Win32 destroys all child HWNDs.
            DestroyWindow(self.h);
            CHROME.with(|c| c.borrow_mut().remove(&(self.h as usize)));
            EVENTS.with(|e| e.borrow_mut().remove(&(self.h as usize)));
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
            if !self.title_font.is_null() {
                DeleteObject(self.title_font);
            }
        }
    }
}
impl Editor {
    unsafe fn create(
        parent: HWND,
        current: &Settings,
        config_dir: &Path,
        exe_dir: &Path,
        area: SettingsArea,
    ) -> Res<Self> {
        let class = wide("QingDockPreferences");
        let instance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        // Re-registering the same class on a second open is harmless.
        RegisterClassW(&wc);
        if parent.is_null() {
            return Err("找不到轻坞窗口。".into());
        }
        let h = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            wide("设置").as_ptr(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            parent,
            null_mut(),
            instance,
            null_mut(),
        );
        if h.is_null() {
            return Err("无法打开设置。".into());
        }
        let detached = crate::plugin_frame::identity(parent).filter(|frame| match area {
            SettingsArea::Shortcuts => frame.is_kind(crate::plugin_frame::Kind::Shortcuts),
            SettingsArea::Anywhere => frame.is_kind(crate::plugin_frame::Kind::Anywhere),
            SettingsArea::Host => false,
        });
        if detached.is_some() {
            DETACHED_EDITOR_FOCUS.with(|states| {
                states.borrow_mut().insert(
                    h as usize,
                    DetachedEditorFocus {
                        child: null_mut(),
                        parking: true,
                        restore_generation: (area == SettingsArea::Shortcuts).then_some(0),
                        import_stop: None,
                        import_focus_generation: (area == SettingsArea::Shortcuts).then_some(0),
                        import_enter: None,
                    },
                )
            });
        }
        let cat = win(
            h,
            "ComboBox",
            "",
            WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
            0,
            CAT,
        );
        let rail = win(
            h,
            "ListBox",
            "设置类别",
            WS_TABSTOP
                | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32,
            0,
            CAT_RAIL,
        );
        let plugins = win(
            h,
            "Button",
            "插件管理",
            WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            OPEN_PLUGINS,
        );
        let heading = win(h, "Static", "", 0, 0, 0);
        let empty = win(h, "Static", "", 0, 0, 0);
        let [shortcut_find_label, shortcut_find_edit, shortcut_find_next] =
            if area == SettingsArea::Shortcuts {
                let label = win(h, "Static", "查找指令", SS_CENTERIMAGE | SS_NOPREFIX, 0, 0);
                let edit = win(
                    h,
                    "Edit",
                    "",
                    WS_TABSTOP | ES_AUTOHSCROLL as u32,
                    WS_EX_CLIENTEDGE,
                    0,
                );
                msg(edit, EM_LIMITTEXT, SHORTCUT_FIND_LIMIT, 0);
                msg(edit, 0x1501, 0, wide("名称或关键字").as_ptr() as isize);
                let next = win(
                    h,
                    "Button",
                    "下一个",
                    WS_TABSTOP | BS_OWNERDRAW as u32,
                    0,
                    FIND_SHORTCUT,
                );
                [label, edit, next]
            } else {
                [null_mut(); 3]
            };
        let list = win(
            h,
            "ListBox",
            "",
            WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
            WS_EX_CLIENTEDGE,
            LIST,
        );
        let hint = win(h, "Static", "", WS_VISIBLE, 0, 0);
        let build_label = win(
            h,
            "Static",
            &crate::build_info::label(),
            WS_VISIBLE | SS_CENTERIMAGE | SS_ENDELLIPSIS | SS_NOPREFIX,
            0,
            0,
        );
        let add = win(
            h,
            "Button",
            "添加",
            WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            ADD,
        );
        let remove = win(
            h,
            "Button",
            "移除",
            WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            REMOVE,
        );
        let has_restore = area == SettingsArea::Shortcuts && detached.is_some();
        let (restore_shortcut, restore_shortcut_hint) = if has_restore {
            let hint = win(
                h,
                "Static",
                "回到本条载入时",
                SS_CENTERIMAGE | SS_NOPREFIX,
                0,
                0,
            );
            let button = win(
                h,
                "Button",
                "恢复本次编辑",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                RESTORE_SHORTCUT,
            );
            (button, hint)
        } else {
            (null_mut(), null_mut())
        };
        let import_shortcut = if has_restore {
            win(
                h,
                "Button",
                "从另一份轻坞配置导入指令…",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                IMPORT_SHORTCUTS,
            )
        } else {
            null_mut()
        };
        let template_shortcut = if area == SettingsArea::Shortcuts {
            win(
                h,
                "Button",
                "用此指令新建",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                TEMPLATE_SHORTCUT,
            )
        } else {
            null_mut()
        };
        let mut paragraphs = [null_mut(); 2];
        let mut paragraph_labels = [null_mut(); 2];
        let mut password = null_mut();
        let mut password_label = null_mut();
        let mut browse = null_mut();
        let mut local_path_buttons = [null_mut(); 2];
        let mut record_keys = [null_mut(); 2];
        let mut script_editor = null_mut();
        // Keep each native label just before its edit control so its accessible
        // Name describes the field, not another row's label or its value.
        let mut translation_picker = null_mut();
        let mut provider_picker = null_mut();
        let mut provider_label = null_mut();
        let mut dispatch_picker = null_mut();
        let mut dispatch_label = null_mut();
        let mut fetch_models = null_mut();
        let mut model_catalog = null_mut();
        let mut catalog_label = null_mut();
        let rows: [(HWND, HWND, HWND); FIELD_COUNT] = std::array::from_fn(|i| {
            let label = win(h, "Static", "", 0, 0, 0);
            let secret = area == SettingsArea::Host && i == TRANSLATOR_KEY_FIELD;
            let edit = win(
                h,
                "Edit",
                "",
                WS_TABSTOP | ES_AUTOHSCROLL as u32 | if secret { ES_PASSWORD as u32 } else { 0 },
                WS_EX_CLIENTEDGE,
                200 + i as u16,
            );
            if secret {
                msg(edit, EM_LIMITTEXT, credentials::MAX_KEY_LEN + 1, 0);
            }
            if area == SettingsArea::Host && i < 2 {
                record_keys[i] = win(
                    h,
                    "Button",
                    hotkey_recorder::label(i),
                    WS_TABSTOP | BS_OWNERDRAW as u32,
                    0,
                    [RECORD_HOME, RECORD_PANEL][i],
                );
            }
            if area == SettingsArea::Host && i == LOCAL_PATH_FIELD {
                local_path_buttons = [
                    win(
                        h,
                        "Button",
                        "选择文件…",
                        WS_TABSTOP | BS_OWNERDRAW as u32,
                        0,
                        PICK_LOCAL_FILE,
                    ),
                    win(
                        h,
                        "Button",
                        "选择文件夹…",
                        WS_TABSTOP | BS_OWNERDRAW as u32,
                        0,
                        PICK_LOCAL_FOLDER,
                    ),
                ];
            }
            if i == PASSWORD_FIELD {
                password_label = win(h, "Static", "", 0, 0, 0);
                password = win(
                    h,
                    "Edit",
                    "",
                    WS_TABSTOP | (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
                    WS_EX_CLIENTEDGE,
                    PASSWORD,
                );
                msg(password, EM_LIMITTEXT, credentials::MAX_KEY_LEN + 1, 0);
            }
            let paragraph = match i {
                AGENT_PROMPT_FIELD => Some(0),
                COMMAND_ARGUMENTS_FIELD => Some(1),
                _ => None,
            };
            if let Some(j) = paragraph {
                paragraph_labels[j] = win(h, "Static", "", 0, 0, 0);
                paragraphs[j] = win(
                    h,
                    "Edit",
                    "",
                    WS_TABSTOP
                        | WS_VSCROLL
                        | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                    WS_EX_CLIENTEDGE,
                    PARAGRAPH_EDIT + j as u16,
                );
            }
            if area == SettingsArea::Host && i == TRANSLATION_PROVIDER_FIELD {
                translation_picker = win(
                    h,
                    "ComboBox",
                    "",
                    WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                    0,
                    TRANSLATION_PROVIDER,
                );
            }
            if i == PRESET_PROVIDER_FIELD {
                provider_label = win(h, "Static", "", 0, 0, 0);
                provider_picker = win(
                    h,
                    "ComboBox",
                    "",
                    WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                    0,
                    PRESET_PROVIDER,
                );
            }
            if i == MODEL_FIELD {
                fetch_models = win(
                    h,
                    "Button",
                    "获取模型列表",
                    WS_TABSTOP | BS_OWNERDRAW as u32,
                    0,
                    FETCH_MODELS,
                );
                catalog_label = win(h, "Static", "可选模型", SS_NOPREFIX, 0, 0);
                model_catalog = win(
                    h,
                    "ComboBox",
                    "",
                    WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                    0,
                    MODEL_CATALOG,
                );
                browse = win(
                    h,
                    "Button",
                    "浏览…",
                    WS_TABSTOP | BS_OWNERDRAW as u32,
                    0,
                    BROWSE,
                );
                script_editor = win(
                    h,
                    "Button",
                    "写脚本…",
                    WS_TABSTOP | BS_OWNERDRAW as u32,
                    0,
                    SCRIPT_EDITOR,
                );
            }
            if area == SettingsArea::Anywhere && i == DISPATCH_MODE_FIELD {
                dispatch_label = win(h, "Static", "", SS_NOPREFIX, 0, 0);
                dispatch_picker = win(
                    h,
                    "ComboBox",
                    "",
                    WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                    0,
                    PRESET_TEXT_DISPATCH,
                );
            }
            let check = win(
                h,
                "Button",
                "",
                WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                0,
                220 + i as u16,
            );
            (label, edit, check)
        });
        let labels = rows.map(|(label, _, _)| label);
        let texts = rows.map(|(_, edit, _)| edit);
        let checks = rows.map(|(_, _, check)| check);
        // A Static immediately precedes each ComboBox in native tab order, so
        // Windows accessibility can associate the visible label with its field.
        let appearance_fields: [(HWND, HWND); APPEARANCE_FIELDS] = std::array::from_fn(|i| {
            let label = win(h, "Static", fields(Mode::Appearance)[i].name, 0, 0, 0);
            let id = LIVE_THEME + i as u16;
            let style = if id == FONT_FAMILY {
                CBS_DROPDOWN
            } else {
                CBS_DROPDOWNLIST
            };
            let combo = win(
                h,
                "ComboBox",
                "",
                WS_TABSTOP | WS_VSCROLL | style as u32,
                0,
                id,
            );
            (label, combo)
        });
        let appearance_labels = appearance_fields.map(|(label, _)| label);
        let appearance = appearance_fields.map(|(_, combo)| combo);
        let font_actions = [
            win(
                h,
                "Button",
                "应用字体",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                APPLY_FONT,
            ),
            win(
                h,
                "Button",
                "恢复默认",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                RESET_FONT,
            ),
        ];
        let match_toggle = win(
            h,
            "Button",
            "测试匹配…",
            WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            MATCH_TOGGLE,
        );
        let match_label = win(
            h,
            "Static",
            "样本文字（仅本地；Ctrl+Enter 检查）",
            SS_NOPREFIX,
            0,
            0,
        );
        let match_sample = win(
            h,
            "Edit",
            "",
            WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
            WS_EX_CLIENTEDGE,
            MATCH_SAMPLE,
        );
        msg(match_sample, EM_LIMITTEXT, MATCH_SAMPLE_LIMIT, 0);
        let match_check = win(
            h,
            "Button",
            "检查",
            WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            MATCH_CHECK,
        );
        let match_result = win(
            h,
            "Edit",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | ES_WANTRETURN) as u32,
            WS_EX_CLIENTEDGE,
            0,
        );
        let trial_buttons = [
            (TRIAL_HOME, "试运行（首页）"),
            (TRIAL_PICK, "试运行（面板）"),
        ]
        .map(|(id, label)| win(h, "Button", label, WS_TABSTOP | BS_OWNERDRAW as u32, 0, id));
        let catalog_status = win(h, "Static", "", SS_NOPREFIX, 0, 0);
        let dispatch_help = if area == SettingsArea::Anywhere {
            win(h, "Static", "", SS_NOPREFIX, 0, 0)
        } else {
            null_mut()
        };
        let err = win(h, "Static", "", WS_VISIBLE, 0, RECORD_STATUS);
        let wake_button = |id, label| {
            if area == SettingsArea::Host {
                win(h, "Button", label, WS_TABSTOP | BS_OWNERDRAW as u32, 0, id)
            } else {
                null_mut()
            }
        };
        let hotkey_presets =
            [HOME_HOTKEY_PRESETS, PANEL_HOTKEY_PRESETS].map(|id| wake_button(id, "推荐…"));
        let restore_wake = wake_button(RESTORE_WAKE_DEFAULTS, "恢复唤出默认");
        let test_side = wake_button(TEST_SIDE_TRIGGER, "测试");
        let side_trigger = if area == SettingsArea::Host {
            win(
                h,
                "ComboBox",
                "",
                WS_TABSTOP | CBS_DROPDOWNLIST as u32,
                0,
                SIDE_TRIGGER,
            )
        } else {
            null_mut()
        };
        if !side_trigger.is_null() {
            for (_, label) in SIDE_TRIGGERS {
                msg(side_trigger, CB_ADDSTRING, 0, wide(label).as_ptr() as isize);
            }
        }
        let hold_slider = if area == SettingsArea::Host {
            win(
                h,
                "msctls_trackbar32",
                "侧键长按时长",
                WS_TABSTOP,
                0,
                HOLD_SLIDER,
            )
        } else {
            null_mut()
        };
        if !hold_slider.is_null() {
            msg(hold_slider, TBM_SETRANGEMIN, 0, HOLD_PRESETS[0] as isize);
            msg(hold_slider, TBM_SETRANGEMAX, 1, HOLD_PRESETS[4] as isize);
            for tick in HOLD_PRESETS[1..4].iter().copied() {
                msg(hold_slider, TBM_SETTIC, 0, tick as isize);
            }
        }
        let save = win(
            h,
            "Button",
            "保存",
            WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            SAVE,
        );
        let cancel = win(
            h,
            "Button",
            "取消",
            WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            CANCEL,
        );
        if [
            cat,
            rail,
            plugins,
            heading,
            empty,
            list,
            hint,
            err,
            add,
            remove,
            save,
            cancel,
            browse,
            script_editor,
            password,
            password_label,
            provider_picker,
            provider_label,
            fetch_models,
            model_catalog,
            catalog_label,
            catalog_status,
        ]
        .into_iter()
        .chain(labels)
        .chain(texts)
        .chain(paragraphs)
        .chain(paragraph_labels)
        .chain(checks)
        .chain(appearance)
        .chain(appearance_labels)
        .chain(font_actions)
        .chain([
            match_toggle,
            match_label,
            match_sample,
            match_check,
            match_result,
        ])
        .chain(trial_buttons)
        .any(|v| v.is_null())
            || (area == SettingsArea::Shortcuts
                && [
                    template_shortcut,
                    shortcut_find_label,
                    shortcut_find_edit,
                    shortcut_find_next,
                ]
                .iter()
                .any(|field| field.is_null()))
            || (has_restore
                && (restore_shortcut_hint.is_null()
                    || [restore_shortcut, import_shortcut]
                        .into_iter()
                        .any(|button| {
                            button.is_null()
                                || SetWindowSubclass(
                                    button,
                                    Some(shortcut_restore_button_proc),
                                    SHORTCUT_RESTORE_SUBCLASS,
                                    h as usize,
                                ) == 0
                        })))
            || (area == SettingsArea::Host
                && (translation_picker.is_null()
                    || local_path_buttons.iter().any(|button| button.is_null())
                    || hotkey_presets.iter().any(|button| button.is_null())
                    || restore_wake.is_null()
                    || side_trigger.is_null()
                    || test_side.is_null()
                    || record_keys
                        .into_iter()
                        .any(|button| !hotkey_recorder::attach(button))))
            || (area == SettingsArea::Anywhere
                && [dispatch_picker, dispatch_label, dispatch_help]
                    .iter()
                    .any(|field| field.is_null()))
        {
            DETACHED_EDITOR_FOCUS.with(|states| states.borrow_mut().remove(&(h as usize)));
            DestroyWindow(h);
            return Err("无法初始化全部设置控件。".into());
        }
        let custom_checks = checks
            .iter()
            .all(|&h| SetWindowSubclass(h, Some(check_subclass), CHECK_SUBCLASS, 0) != 0);
        let mut editor = Self {
            h,
            local_drop: None,
            detached,
            font: null_mut(),
            title_font: null_mut(),
            font_height: 0,
            font_fallback: false,
            viewport_height: 0,
            applied_theme: current.ui_theme,
            custom_checks,
            cat,
            rail,
            rail_mode: false,
            category_drop: None,
            plugins,
            heading,
            empty,
            list,
            shortcut_find_label,
            shortcut_find_edit,
            shortcut_find_next,
            hint,
            build_label,
            err,
            add,
            remove,
            template_shortcut,
            restore_shortcut,
            restore_shortcut_hint,
            import_shortcut,
            shortcut_import: None,
            save,
            cancel,
            browse,
            local_path_buttons,
            record_keys,
            hotkey_presets,
            hold_slider,
            restore_wake,
            side_trigger,
            test_side,
            script_editor,
            match_toggle,
            match_label,
            match_sample,
            match_check,
            match_result,
            match_open: false,
            trial_buttons,
            checked_sample: None,
            password,
            credentials: Changes::default(),
            original_targets: match area {
                SettingsArea::Anywhere => current
                    .providers
                    .iter()
                    .filter_map(|p| credentials::target(config_dir, p).ok())
                    .collect(),
                SettingsArea::Host => host_credential_targets(config_dir, current),
                SettingsArea::Shortcuts => BTreeSet::new(),
            },
            vision_draft: None,
            config_dir: config_dir.into(),
            exe_dir: exe_dir.into(),
            labels,
            texts,
            paragraphs,
            paragraph_labels,
            password_label,
            translation_picker,
            translation_choices: vec![],
            legacy_translation_draft: None,
            translation_binding: TranslationBinding::from_settings(current),
            translation_index: 0,
            translation_drop: None,
            provider_picker,
            provider_label,
            provider_choices: Vec::new(),
            provider_index: 0,
            provider_drop: None,
            dispatch_picker,
            dispatch_label,
            dispatch_help,
            dispatch_index: 0,
            offer_file_body: SUPER_PANEL_FILE_BODY_ROUTE_READY,
            offer_panel_png: SUPER_PANEL_PNG_ROUTE_READY,
            dispatch_drop: None,
            fetch_models,
            model_catalog,
            catalog_label,
            catalog_status,
            catalog_read: None,
            catalog_models: Vec::new(),
            catalog_drop: None,
            catalog_password_target: None,
            checks,
            appearance,
            appearance_labels,
            font_actions,
            general: current.clone(),
            area,
            mode: Mode::for_area(area)[0],
            index: None,
            loaded_plugin_fields: None,
            shortcut_restore_baseline: None,
            local_new: false,
            shortcut_template: None,
            accept: false,
            done: false,
        };
        for m in Mode::for_area(area) {
            let label = wide(m.label());
            msg(cat, CB_ADDSTRING, 0, label.as_ptr() as isize);
            msg(rail, LB_ADDSTRING, 0, label.as_ptr() as isize);
        }
        editor.select_category(0);
        show(editor.plugins, area == SettingsArea::Host);
        fn add_choices<T>(h: HWND, choices: &[(T, &str)]) {
            for &(_, label) in choices {
                msg(h, CB_ADDSTRING, 0, wide(label).as_ptr() as isize);
            }
        }
        add_choices(appearance[0], &THEME_CHOICES);
        add_choices(appearance[1], &LAYOUT_CHOICES);
        add_choices(
            appearance[appearance_slot(LIVE_PANEL_LAYOUT)],
            &PANEL_LAYOUT_CHOICES,
        );
        add_choices(
            appearance[appearance_slot(LIVE_DOUBLE_PINYIN)],
            &SHUANGPIN_CHOICES,
        );
        let family = appearance[appearance_slot(FONT_FAMILY)];
        for name in [
            SYSTEM_FONT,
            "Microsoft YaHei UI",
            "DengXian",
            "Source Han Sans SC",
            "SimSun",
        ] {
            msg(family, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
        }
        add_choices(appearance[appearance_slot(FONT_SIZE)], &FONT_SIZES);
        if area == SettingsArea::Anywhere {
            add_choices(dispatch_picker, &DISPATCH_CHOICES);
            if msg(dispatch_picker, CB_GETCOUNT, 0, 0) != DISPATCH_CHOICES.len() as isize {
                return Err("无法初始化预设的文字使用方式。".into());
            }
        }
        editor.layout();
        editor.fill();
        Ok(editor)
    }
    fn select_category(&self, index: usize) {
        msg(self.cat, CB_SETCURSEL, index, 0);
        msg(self.rail, LB_SETCURSEL, index, 0);
    }
    fn category(&self) -> HWND {
        if self.rail_mode {
            self.rail
        } else {
            self.cat
        }
    }
    fn paragraph(&self, i: usize) -> Option<usize> {
        match (self.mode, i) {
            (Mode::Agents, AGENT_PROMPT_FIELD) => Some(0),
            (Mode::Commands, COMMAND_ARGUMENTS_FIELD) => Some(1),
            _ => None,
        }
    }
    fn text_at(&self, i: usize) -> HWND {
        self.paragraph(i)
            .map(|j| self.paragraphs[j])
            .unwrap_or(self.texts[i])
    }
    fn update_chrome(&self) {
        // A subclass install failure must never leave black native labels
        // on a custom dark background.
        let next = if self.custom_checks {
            launcher_theme::controls_palette(self.applied_theme)
        } else {
            None
        };
        self.use_chrome(next);
    }
    fn use_chrome(&self, next: Option<Palette>) {
        let changed = CHROME.with(|state| {
            let mut state = state.borrow_mut();
            if state.get(&(self.h as usize)).map(|p| p.palette) == next {
                return false;
            }
            let chrome = next.and_then(|palette| {
                let c = unsafe {
                    Chrome {
                        hint: self.hint,
                        empty: self.empty,
                        error: self.err,
                        palette,
                        background: CreateSolidBrush(palette.background),
                        inset: CreateSolidBrush(palette.surface),
                    }
                };
                (!c.background.is_null() && !c.inset.is_null()).then_some(c)
            });
            state.remove(&(self.h as usize));
            if let Some(chrome) = chrome {
                state.insert(self.h as usize, chrome);
            }
            true
        });
        if changed {
            launcher_theme::invalidate(self.h);
        }
    }
    fn layout(&mut self) {
        self.update_chrome();
        unsafe {
            let dpi = GetDpiForWindow(self.h).max(96) as i32;
            let px = |x: i32| x * dpi / 96;
            let mut client: RECT = std::mem::zeroed();
            GetClientRect(self.h, &mut client);
            let previous_height = std::mem::replace(&mut self.viewport_height, client.bottom);
            // Keep the same keyboard target visible through a real vertical
            // shrink, but respect deliberate scrolling away from that target.
            let keep_visible = if client.bottom < previous_height {
                let field = GetFocus();
                (GetParent(field) == self.h
                    && IsWindowVisible(field) != 0
                    && IsWindowEnabled(field) != 0
                    && settings_child_rect(self.h, field)
                        .is_some_and(|r| r.top >= 0 && r.bottom <= previous_height))
                .then_some(field)
            } else {
                None
            };
            let match_available =
                matches!(self.mode, Mode::Commands | Mode::Agents) && self.index.is_some();
            let match_open = match_available && self.match_open;
            let trial_visible =
                match_open && self.mode == Mode::Commands && self.detached.is_some();
            let dispatch_visible = self.mode == Mode::Agents && self.index.is_some();
            let dispatch_extra = if dispatch_visible {
                DISPATCH_EXTRA_HEIGHT
                    + if self.offer_file_body {
                        FILE_BODY_EXTRA_HEIGHT
                    } else {
                        0
                    }
                    + if self.offer_panel_png {
                        PANEL_PNG_EXTRA_HEIGHT
                    } else {
                        0
                    }
                    + if core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY
                        || core::EXPLORER_DIRECT_JPEG_PREVIEW_READY
                    {
                        28
                    } else {
                        0
                    }
                    + if core::EXPLORER_LARGE_JPEG_PREVIEW_READY {
                        28
                    } else {
                        0
                    }
            } else {
                0
            };
            let vision_extra = if self.mode == Mode::Providers && self.index.is_some() {
                VISION_EXTRA_HEIGHT
            } else {
                0
            };
            let extra = dispatch_extra
                + vision_extra
                + if match_open { MATCH_EXTRA_HEIGHT } else { 0 }
                + if trial_visible { 28 } else { 0 }
                + if self.mode == Mode::Appearance { 44 } else { 0 }
                + if self.mode == Mode::General { 105 } else { 0 };
            let height = px(MIN_FORM_HEIGHT + extra).max(client.bottom);
            let previous = scroll_info(self.h, SIF_POS).nPos;
            let scroll = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: height - 1,
                nPage: client.bottom.max(0) as u32,
                nPos: previous,
                nTrackPos: 0,
            };
            let needs_bar = height > client.bottom;
            let shows_bar = GetWindowLongW(self.h, GWL_STYLE) as u32 & WS_VSCROLL != 0;
            if needs_bar != shows_bar {
                ShowScrollBar(self.h, SB_VERT, needs_bar as i32);
            }
            SetScrollInfo(self.h, SB_VERT, &scroll, 1);
            let offset = previous.clamp(0, (height - client.bottom).max(0));
            // Adding the vertical bar can change the available client width.
            GetClientRect(self.h, &mut client);
            let w = client.right * 96 / dpi;
            let h = (client.bottom * 96 / dpi - extra).max(MIN_FORM_HEIGHT);
            let autosave = GetWindowLongPtrW(self.h, GWLP_USERDATA) == 1;
            let rail_mode = w >= if autosave { EMBEDDED_RAIL_AT } else { RAIL_AT };
            let old_navigation = self.category();
            let nav_focused = GetFocus() == old_navigation;
            if rail_mode != self.rail_mode {
                self.category_drop = None;
                if rail_mode && msg(self.cat, CB_GETDROPPEDSTATE, 0, 0) != 0 {
                    msg(self.cat, CB_SHOWDROPDOWN, 0, 0);
                }
                self.select_category(self.committed_category());
            }
            self.rail_mode = rail_mode;
            let compact = w < 620 || h < 510;
            let short = h < 388;
            let preference = &self.general.interface_font;
            let font_height = px((preference.size() - if compact { 2 } else { 0 }).max(13));
            if self.font.is_null() || self.font_height != font_height {
                let prior = self.font;
                let (font, fallback) =
                    launcher_theme::create_interface_font(preference, font_height, 400);
                if !font.is_null() {
                    self.font = font;
                    self.font_fallback = fallback;
                    self.font_height = font_height;
                }
                for h in [
                    self.cat,
                    self.rail,
                    self.plugins,
                    self.empty,
                    self.list,
                    self.hint,
                    self.build_label,
                    self.err,
                    self.add,
                    self.remove,
                    self.save,
                    self.cancel,
                    self.browse,
                    self.script_editor,
                    self.match_toggle,
                    self.match_label,
                    self.match_sample,
                    self.match_check,
                    self.match_result,
                    self.password,
                    self.password_label,
                    self.provider_picker,
                    self.provider_label,
                    self.fetch_models,
                    self.model_catalog,
                    self.catalog_label,
                    self.catalog_status,
                ]
                .into_iter()
                .chain(self.labels)
                .chain(self.texts)
                .chain(self.paragraphs)
                .chain(self.paragraph_labels)
                .chain(self.checks)
                .chain(self.trial_buttons)
                .chain(self.appearance)
                .chain(self.appearance_labels)
                .chain(self.font_actions)
                {
                    msg(h, WM_SETFONT, self.font as usize, 1);
                }
                for field in [
                    self.template_shortcut,
                    self.restore_shortcut,
                    self.restore_shortcut_hint,
                    self.import_shortcut,
                    self.shortcut_find_label,
                    self.shortcut_find_edit,
                    self.shortcut_find_next,
                    self.translation_picker,
                    self.dispatch_picker,
                    self.dispatch_label,
                    self.dispatch_help,
                ]
                .into_iter()
                .chain(self.local_path_buttons)
                .chain(self.record_keys)
                .chain(self.hotkey_presets)
                .chain([
                    self.restore_wake,
                    self.hold_slider,
                    self.side_trigger,
                    self.test_side,
                ])
                .filter(|field| !field.is_null())
                {
                    msg(field, WM_SETFONT, self.font as usize, 1);
                }
                let (title_font, _) = launcher_theme::create_interface_font(
                    preference,
                    px(20 + preference.size() - 15),
                    600,
                );
                if !title_font.is_null() {
                    msg(self.heading, WM_SETFONT, title_font as usize, 1);
                    if !self.title_font.is_null() {
                        DeleteObject(self.title_font);
                    }
                    self.title_font = title_font;
                } else {
                    msg(self.heading, WM_SETFONT, self.font as usize, 1);
                }
                if !prior.is_null() && prior != self.font {
                    DeleteObject(prior);
                }
            }
            let m = self.mode;
            if m == Mode::Appearance {
                let hint = if self.font_fallback {
                    "系统中找不到所选字体，当前使用系统字体。"
                } else {
                    m.hint()
                };
                if get(self.hint) != hint {
                    put(self.hint, hint);
                }
            }
            let content = if rail_mode {
                EDGE + RAIL_WIDTH + EDGE
            } else {
                EDGE
            };
            let collection = if !m.has_items() {
                0
            } else if rail_mode {
                128
            } else if compact {
                104
            } else {
                144
            };
            let left = content + collection + if collection == 0 { 0 } else { 8 };
            let tag = if compact { 124 } else { 144 };
            let form_top = if short {
                66
            } else if compact {
                76
            } else {
                88
            };
            let action_y = if compact { h - 92 } else { h - 112 };
            let err_y = if autosave {
                h + extra - 36
            } else {
                (if compact { h - 64 } else { h - 76 }) + dispatch_extra + vision_extra
            };
            let inline_script = w - left - tag >= 328;
            let rect = |hw: HWND, x: i32, y: i32, ww: i32, hh: i32| {
                MoveWindow(hw, px(x), px(y) - offset, px(ww.max(1)), px(hh.max(1)), 1)
            };
            let plugins_x = w
                - EDGE
                - if self.area == SettingsArea::Host {
                    96
                } else {
                    0
                };
            rect(self.cat, EDGE, 12, plugins_x - EDGE - 8, 200);
            rect(
                self.rail,
                EDGE,
                12,
                RAIL_WIDTH,
                NAV_ROW_HEIGHT * Mode::for_area(self.area).len() as i32 + 2,
            );
            msg(self.rail, LB_SETITEMHEIGHT, 0, px(NAV_ROW_HEIGHT) as isize);
            let heading_end = if !self.import_shortcut.is_null() {
                let full = w - content >= 360;
                let button_width = if full { 204 } else { 104 };
                let button_x = w - EDGE - button_width;
                let caption = if full {
                    "从另一份轻坞配置导入指令…"
                } else {
                    "导入指令…"
                };
                if get(self.import_shortcut) != caption {
                    put(self.import_shortcut, caption);
                }
                rect(self.import_shortcut, button_x, 12, button_width, 26);
                show(self.import_shortcut, true);
                button_x
            } else {
                plugins_x
            };
            rect(self.heading, content, 12, heading_end - content - 8, 26);
            if rail_mode && self.area == SettingsArea::Host {
                let after_sections =
                    12 + NAV_ROW_HEIGHT * Mode::for_area(self.area).len() as i32 + 8;
                rect(self.plugins, EDGE, after_sections, RAIL_WIDTH, 30);
            } else {
                rect(self.plugins, plugins_x, 12, 96, 26);
            }
            if m == Mode::General {
                rect(
                    self.restore_wake,
                    (w - EDGE - 128).max(content),
                    40,
                    128,
                    24,
                );
            }
            show(self.restore_wake, m == Mode::General);
            if m == Mode::Commands {
                let edit_width = (w - content - 182).clamp(64, 160);
                let hint_x = content + edit_width + 150;
                rect(self.shortcut_find_label, content, 42, 64, 22);
                rect(self.shortcut_find_edit, content + 68, 42, edit_width, 22);
                rect(
                    self.shortcut_find_next,
                    content + 74 + edit_width,
                    42,
                    64,
                    22,
                );
                rect(self.hint, hint_x, 42, w - hint_x - EDGE, 22);
                show(self.hint, w - hint_x - EDGE >= 142);
                for field in [
                    self.shortcut_find_label,
                    self.shortcut_find_edit,
                    self.shortcut_find_next,
                ] {
                    show(field, true);
                }
            } else {
                let reserved = if m == Mode::General { 136 } else { 0 };
                rect(
                    self.hint,
                    content,
                    42,
                    w - content - EDGE - reserved,
                    if short { 22 } else { 32 },
                );
            }
            if !self.translation_picker.is_null() {
                show(self.translation_picker, m == Mode::General);
                msg(
                    self.translation_picker,
                    CB_SETDROPPEDWIDTH,
                    px((w - left - EDGE).max(180)) as usize,
                    0,
                );
            }
            if !self.dispatch_picker.is_null() {
                for field in [
                    self.dispatch_picker,
                    self.dispatch_label,
                    self.dispatch_help,
                ] {
                    show(field, dispatch_visible);
                }
            }
            let list_bottom = if m == Mode::Commands {
                action_y - 83
            } else {
                action_y
            };
            rect(
                self.list,
                content,
                form_top,
                collection,
                list_bottom - form_top - 8,
            );
            if m == Mode::Commands {
                rect(
                    self.template_shortcut,
                    content,
                    action_y - 34,
                    collection,
                    28,
                );
                show(self.template_shortcut, true);
                if !self.restore_shortcut.is_null() {
                    rect(
                        self.restore_shortcut_hint,
                        content,
                        action_y - 89,
                        collection,
                        18,
                    );
                    rect(
                        self.restore_shortcut,
                        content,
                        action_y - 68,
                        collection,
                        28,
                    );
                    show(self.restore_shortcut_hint, self.index.is_some());
                    show(self.restore_shortcut, true);
                }
            }
            let add_width = ((collection - 6) / 2).max(28);
            rect(self.add, content, action_y, add_width, 28);
            rect(
                self.remove,
                content + add_width + 6,
                action_y,
                add_width,
                28,
            );
            rect(self.empty, left, form_top + 4, w - left - EDGE, 46);
            rect(
                self.err,
                content,
                err_y,
                w - content - EDGE,
                if compact { 24 } else { 36 },
            );
            let footer = h + extra - 40;
            let build_right = if match_available && !match_open {
                w - 292
            } else {
                w - 184
            };
            rect(self.build_label, EDGE, footer, build_right - EDGE, 28);
            rect(self.save, w - 176, footer, 76, 28);
            rect(self.cancel, w - 92, footer, 76, 28);
            show(self.match_toggle, match_available);
            for field in [
                self.match_label,
                self.match_sample,
                self.match_check,
                self.match_result,
            ] {
                show(field, match_open);
            }
            for button in self.trial_buttons {
                show(button, trial_visible);
            }
            if match_open {
                let top = h + dispatch_extra - 36;
                rect(self.match_toggle, w - 112, top, 96, 23);
                rect(self.match_label, EDGE, top + 3, w - 136, 20);
                rect(self.match_sample, EDGE, top + 27, w - 108, 52);
                rect(self.match_check, w - 84, top + 27, 68, 24);
                rect(self.match_result, EDGE, top + 85, w - EDGE * 2, 72);
                if trial_visible {
                    for (i, button) in self.trial_buttons.into_iter().enumerate() {
                        rect(button, EDGE + i as i32 * 128, top + 160, 120, 26);
                    }
                }
            } else if match_available {
                rect(self.match_toggle, w - 282, footer, 98, 28);
            }
            show(self.cat, !rail_mode);
            show(self.rail, rail_mode);
            show(self.heading, rail_mode);
            if nav_focused && old_navigation != self.category() {
                SetFocus(self.category());
            }
            let mut y = form_top;
            let gap = if compact {
                2
            } else if h < 530 {
                3
            } else if h < 570 {
                6
            } else {
                9
            };
            let password_visible = m.is_provider() && self.index.is_some();
            show(self.password, password_visible);
            show(self.password_label, password_visible);
            show(self.fetch_models, password_visible);
            show(self.catalog_status, password_visible);
            self.show_catalog();
            show(
                self.empty,
                m == Mode::About || (m.has_items() && self.index.is_none()),
            );
            for (j, paragraph) in self.paragraphs.into_iter().enumerate() {
                let visible = self.index.is_some()
                    && matches!((m, j), (Mode::Agents, 0) | (Mode::Commands, 1));
                show(paragraph, visible);
                show(self.paragraph_labels[j], visible);
            }
            for h in self.appearance.into_iter().chain(self.appearance_labels) {
                show(h, m == Mode::Appearance);
            }
            for (index, control) in self.font_actions.into_iter().enumerate() {
                show(
                    control,
                    m == Mode::Appearance
                        && (index != 0 || GetWindowLongPtrW(self.h, GWLP_USERDATA) != 1),
                );
            }
            for i in 0..FIELD_COUNT {
                let is_password = m.is_provider() && i == PASSWORD_FIELD;
                let is_provider = m == Mode::Agents && i == PRESET_PROVIDER_FIELD;
                let is_dispatch = m == Mode::Agents && i == DISPATCH_MODE_FIELD;
                let is_translation = m == Mode::General
                    && i == TRANSLATION_PROVIDER_FIELD
                    && !self.translation_picker.is_null();
                let is_side_trigger = m == Mode::General && i == 2;
                let f = fields(m)
                    .get(i)
                    .filter(|_| !m.has_items() || self.index.is_some())
                    .filter(|_| m != Mode::Agents || self.offer_dispatch_field(i));
                let paragraph = self.paragraph(i);
                let active_label = if m == Mode::Appearance && i < self.appearance_labels.len() {
                    self.appearance_labels[i]
                } else if is_provider {
                    self.provider_label
                } else if is_dispatch {
                    self.dispatch_label
                } else if is_password {
                    self.password_label
                } else if let Some(j) = paragraph {
                    self.paragraph_labels[j]
                } else {
                    self.labels[i]
                };
                if i == PRESET_PROVIDER_FIELD {
                    show(self.provider_label, is_provider && f.is_some());
                    show(self.provider_picker, is_provider && f.is_some());
                }
                let standard_edit = m != Mode::Appearance
                    && !is_password
                    && !is_provider
                    && !is_dispatch
                    && paragraph.is_none()
                    && f.is_some_and(|f| !f.check);
                show(self.labels[i], standard_edit);
                show(self.texts[i], standard_edit && !is_translation);
                show(self.checks[i], f.is_some_and(|f| f.check));
                if let Some(f) = f {
                    if m == Mode::Commands && i == FILE_EXTENSIONS_FIELD {
                        put(active_label, f.name);
                        rect(active_label, content, list_bottom, collection, 18);
                        rect(self.texts[i], content, list_bottom + 20, collection, 22);
                        continue;
                    }
                    let label = if compact && m == Mode::Commands && i == 5 {
                        "捕获组（选填）"
                    } else {
                        f.name
                    };
                    put(active_label, label);
                    put(self.checks[i], label);
                    let row_height = if short {
                        match f.tall {
                            103 => 58,
                            55 => 30,
                            24 => 18,
                            _ => 20,
                        }
                    } else if compact {
                        match f.tall {
                            103 => 68,
                            55 => 38,
                            24 => 20,
                            _ => 22,
                        }
                    } else {
                        f.tall
                    };
                    let script = i == 2 && m == Mode::Commands;
                    if f.check {
                        rect(self.checks[i], left, y, w - left - 16, row_height);
                    } else {
                        rect(active_label, left, y + 3, tag - 5, row_height);
                        let recorder = m == Mode::General && i < self.record_keys.len();
                        let record_width = ((w - EDGE - left - tag) / 2).clamp(60, 104);
                        let use_preset = recorder && w - EDGE - left - tag >= 222;
                        if recorder {
                            rect(
                                self.record_keys[i],
                                w - EDGE - record_width,
                                y,
                                record_width,
                                row_height,
                            );
                            if use_preset {
                                rect(
                                    self.hotkey_presets[i],
                                    w - EDGE - record_width - 68,
                                    y,
                                    62,
                                    row_height,
                                );
                            }
                            show(self.hotkey_presets[i], use_preset);
                        }
                        let hold = m == Mode::General && i == 3 && w - EDGE - left - tag >= 176;
                        if is_side_trigger {
                            rect(self.test_side, w - EDGE - 54, y, 54, row_height);
                        }
                        if m == Mode::General && i == 3 {
                            if hold {
                                rect(
                                    self.hold_slider,
                                    left + tag + 65,
                                    y,
                                    w - EDGE - left - tag - 65,
                                    row_height,
                                );
                            }
                            show(self.hold_slider, hold);
                        }
                        let font_action = (m == Mode::Appearance)
                            .then(|| i.checked_sub(appearance_slot(FONT_FAMILY)))
                            .flatten()
                            .and_then(|index| self.font_actions.get(index))
                            .copied()
                            .filter(|&button| {
                                button != self.font_actions[0]
                                    || GetWindowLongPtrW(self.h, GWLP_USERDATA) != 1
                            });
                        if let Some(button) = font_action {
                            rect(button, w - EDGE - 76, y, 76, row_height);
                        }
                        let reserved = if recorder {
                            EDGE + record_width + 6 + if use_preset { 68 } else { 0 }
                        } else if is_side_trigger {
                            EDGE + 60
                        } else if font_action.is_some() {
                            EDGE + 82
                        } else if script && inline_script {
                            174
                        } else {
                            18
                        };
                        rect(
                            if m == Mode::Appearance {
                                self.appearance[i]
                            } else if is_provider {
                                self.provider_picker
                            } else if is_translation {
                                self.translation_picker
                            } else if is_side_trigger {
                                self.side_trigger
                            } else if is_dispatch {
                                self.dispatch_picker
                            } else if is_password {
                                self.password
                            } else {
                                self.text_at(i)
                            },
                            left + tag,
                            y,
                            if hold { 59 } else { w - left - tag - reserved },
                            if m == Mode::Appearance
                                || is_provider
                                || is_dispatch
                                || is_translation
                                || is_side_trigger
                            {
                                176
                            } else {
                                row_height
                            },
                        );
                        if is_side_trigger {
                            show(self.text_at(i), false);
                        }
                        if script {
                            if !inline_script {
                                y += row_height + gap;
                            }
                            rect(self.browse, w - 163, y, 68, row_height);
                            rect(self.script_editor, w - 88, y, 68, row_height);
                        }
                    }
                    y += row_height + gap;
                    if m == Mode::LocalLaunch && i == LOCAL_PATH_FIELD {
                        let start = if w - EDGE - left - tag >= 208 {
                            left + tag
                        } else {
                            left
                        };
                        let width = ((w - EDGE - start - 8) / 2).min(100);
                        let height = row_height.max(22);
                        rect(self.local_path_buttons[0], start, y, width, height);
                        rect(
                            self.local_path_buttons[1],
                            start + width + 8,
                            y,
                            width,
                            height,
                        );
                        y += height + gap;
                    }
                    if password_visible && i == MODEL_FIELD {
                        let button_width = tag - 7;
                        rect(self.fetch_models, left, y, button_width, row_height.max(22));
                        rect(self.catalog_label, left + tag, y + 3, 62, row_height);
                        rect(
                            self.model_catalog,
                            left + tag + 65,
                            y,
                            w - left - tag - 83,
                            220,
                        );
                        msg(
                            self.model_catalog,
                            CB_SETDROPPEDWIDTH,
                            px((w - left - tag).max(1)) as usize,
                            0,
                        );
                        y += row_height.max(22) + gap;
                    }
                }
            }
            if password_visible {
                rect(self.catalog_status, left, y + 3, w - left - EDGE, 42);
            }
            if dispatch_visible {
                rect(self.dispatch_help, left, y + 3, w - left - EDGE, 46);
                self.refresh_dispatch_controls();
            }
            show(self.browse, m == Mode::Commands && self.index.is_some());
            show(self.side_trigger, m == Mode::General);
            show(self.test_side, m == Mode::General);
            if m != Mode::General {
                show(self.hold_slider, false);
                for button in self.hotkey_presets {
                    show(button, false);
                }
            }
            for button in self.record_keys.into_iter().filter(|b| !b.is_null()) {
                show(button, m == Mode::General);
            }
            for button in self
                .local_path_buttons
                .into_iter()
                .filter(|button| !button.is_null())
            {
                show(button, m == Mode::LocalLaunch && self.index.is_some());
            }
            if m == Mode::LocalLaunch {
                if self.local_drop.is_none() {
                    self.local_drop = local_drop_target::LocalDropTarget::register(self.h);
                }
                if let Some(drop) = &self.local_drop {
                    let left = px(content);
                    let top = px(42).min(client.bottom);
                    drop.position(
                        left,
                        top,
                        client.right - left - px(EDGE),
                        client.bottom - top - px(48),
                        self.font,
                    );
                }
                DragAcceptFiles(self.h, i32::from(self.local_drop.is_none()));
            } else {
                self.local_drop.take();
                DragAcceptFiles(self.h, 0);
            }
            show(
                self.script_editor,
                m == Mode::Commands && self.index.is_some(),
            );
            show(self.list, m.has_items());
            show(self.add, m.has_items());
            show(self.remove, m.has_items());
            if let Some(field) = keep_visible.filter(|&field| {
                GetFocus() == field && IsWindowVisible(field) != 0 && IsWindowEnabled(field) != 0
            }) {
                make_field_visible(self.h, field);
            }
        }
    }
    fn fill(&mut self) {
        self.cancel_shortcut_import();
        shortcut_transfer::record_enter(self.h, None);
        if !self.restore_shortcut.is_null() {
            invalidate_restore(self.h);
        }
        self.clear_match_preview();
        self.clear_catalog();
        self.catalog_password_target = None;
        put(self.password, "");
        msg(self.password, EM_EMPTYUNDOBUFFER, 0, 0);
        if self.area == SettingsArea::Host {
            put(self.texts[TRANSLATOR_KEY_FIELD], "");
            msg(self.texts[TRANSLATOR_KEY_FIELD], EM_EMPTYUNDOBUFFER, 0, 0);
            self.flag(TRANSLATOR_REMOVE_KEY_FIELD, false);
        }
        self.flag(REMOVE_PASSWORD_FIELD, false);
        self.vision_draft = None;
        self.flag(PROVIDER_VISION_FIELD, false);
        put(self.heading, self.mode.label());
        put(self.hint, self.mode.hint());
        if self.mode == Mode::About {
            put(
                self.empty,
                &format!("{}\r\nRust + Win32", crate::build_info::label()),
            );
        } else {
            put(self.empty, self.mode.empty());
        }
        msg(self.list, LB_RESETCONTENT, 0, 0);
        let options: Vec<String> = match self.mode {
            Mode::General | Mode::Appearance | Mode::About => vec![],
            Mode::Agents => self
                .general
                .presets
                .iter()
                .map(|v| format!("{}   [{}]", v.name, v.keyword))
                .collect(),
            Mode::Commands => self
                .general
                .shortcuts
                .iter()
                .map(|v| {
                    if v.keyword.is_empty() {
                        "新指令（未保存）".into()
                    } else {
                        format!("{}   [{}]", v.name, v.keyword)
                    }
                })
                .collect(),
            Mode::Providers => self
                .general
                .providers
                .iter()
                .map(|v| v.id.clone())
                .collect(),
            Mode::HostProviders => self
                .general
                .host_providers
                .iter()
                .flatten()
                .map(|entry| {
                    if entry.enabled {
                        entry.provider.id.clone()
                    } else {
                        format!("{}（已停用）", entry.provider.id)
                    }
                })
                .collect(),
            Mode::LocalLaunch => {
                let mut labels: Vec<_> = self
                    .general
                    .local_launch
                    .as_slice()
                    .iter()
                    .map(|entry| entry.label().to_owned())
                    .collect();
                if self.local_new {
                    labels.push("新入口（未保存）".into());
                }
                labels
            }
        };
        for x in &options {
            msg(self.list, LB_ADDSTRING, 0, wide(x).as_ptr() as isize);
        }
        self.index = if options.is_empty() {
            None
        } else {
            Some(self.index.unwrap_or(0).min(options.len() - 1))
        };
        if let Some(i) = self.index {
            msg(self.list, LB_SETCURSEL, i, 0);
        }
        // Win32 edit handles are shared by all modes. Clear unrelated cues
        // on mode switches so a local path example never appears in an AI form.
        let cues = if self.mode == Mode::LocalLaunch {
            ["留空时使用文件或文件夹名称", r"例如：D:\Apps\Editor.exe"]
        } else {
            ["", ""]
        };
        let cues = if self.mode.is_provider() {
            [
                "例如：my-connection",
                "例如：https://example.com/v1/chat/completions",
                "例如：qwen2.5:3b",
            ]
        } else {
            [cues[0], cues[1], ""]
        };
        for (i, cue) in cues.into_iter().enumerate() {
            msg(
                self.texts[i],
                0x1501,
                usize::from(self.mode.is_provider()),
                wide(cue).as_ptr() as isize,
            );
        }
        match (self.mode, self.index) {
            (Mode::LocalLaunch, Some(i)) => {
                if let Some(entry) = self.general.local_launch.as_slice().get(i) {
                    self.values(&[
                        entry.label().into(),
                        entry.path().to_string_lossy().into_owned(),
                    ]);
                } else {
                    self.values(&[String::new(), String::new()]);
                }
            }
            (Mode::Appearance, _) => {
                select_choice(self.appearance[0], &THEME_CHOICES, &self.general.ui_theme);
                select_choice(
                    self.appearance[1],
                    &LAYOUT_CHOICES,
                    &self.general.result_layout,
                );
                select_choice(
                    self.appearance[appearance_slot(LIVE_PANEL_LAYOUT)],
                    &PANEL_LAYOUT_CHOICES,
                    &self.general.panel_grid,
                );
                select_choice(
                    self.appearance[appearance_slot(LIVE_DOUBLE_PINYIN)],
                    &SHUANGPIN_CHOICES,
                    &self.general.double_pinyin,
                );
                self.show_font_preferences();
            }
            (Mode::General, _) => {
                self.values(&[
                    self.general.launcher_hotkey.clone(),
                    self.general.selection_hotkey.clone(),
                    self.general.mouse_side_button.clone(),
                    self.general.mouse_hold_ms.to_string(),
                    String::new(),
                    self.general.target_language.clone(),
                ]);
                msg(
                    self.hold_slider,
                    TBM_SETPOS,
                    1,
                    self.general.mouse_hold_ms as isize,
                );
                self.show_side_trigger();
                self.fill_translation_picker();
                self.flag(6, self.general.clipboard_fallback);
                self.flag(7, self.general.auto_translate);
                self.flag(
                    8,
                    match self.translation_binding.engine() {
                        crate::core::PickTranslationEngine::OnlineMachine => {
                            self.general.azure_auto_translation_allowed()
                        }
                        crate::core::PickTranslationEngine::Ai => {
                            self.general.bound_remote_translation_is_approved()
                        }
                        crate::core::PickTranslationEngine::OfflineMachine => false,
                    },
                );
                self.update_translation_permission_control();
                put(
                    self.texts[TRANSLATOR_REGION_FIELD],
                    &self.general.azure_translator_region,
                );
                msg(
                    self.texts[TRANSLATOR_REGION_FIELD],
                    0x1501,
                    1,
                    wide("全局资源留空，区域资源如 eastasia").as_ptr() as isize,
                );
                let stored = crate::online_translation::credential_target(&self.config_dir)
                    .is_ok_and(|target| {
                        self.credentials
                            .lookup(&target)
                            .map_or_else(|| credentials::exists(&target), |staged| staged.is_some())
                    });
                msg(
                    self.texts[TRANSLATOR_KEY_FIELD],
                    0x1501,
                    1,
                    wide(if stored {
                        "已设置，留空保留"
                    } else {
                        "填写微软 Translator API 密钥"
                    })
                    .as_ptr() as isize,
                );
            }
            (Mode::Agents, Some(i)) => {
                let v = &self.general.presets[i];
                self.values(&[
                    v.name.clone(),
                    v.keyword.clone(),
                    String::new(),
                    v.web_url.clone().unwrap_or_default(),
                    v.system_prompt.clone(),
                ]);
                self.flag(5, v.quick_reply);
                let policy = v.text_dispatch;
                self.fill_provider_picker(v.provider.clone());
                self.fill_dispatch_picker(policy);
            }
            (Mode::Commands, Some(i)) => {
                let v = &self.general.shortcuts[i];
                let (regex, capture, url) = simple(&v.matchers);
                self.values(&[
                    v.name.clone(),
                    v.keyword.clone(),
                    v.path.clone(),
                    shortcut_args_text(&v.args),
                    regex,
                    capture,
                ]);
                self.flag(6, url);
                self.flag(7, v.use_input);
                self.flag(8, v.confirm);
                put(
                    self.texts[FILE_EXTENSIONS_FIELD],
                    &v.file_extensions.join(","),
                );
                msg(
                    self.texts[FILE_EXTENSIONS_FIELD],
                    0x1501,
                    0,
                    wide("例如 png,jpg").as_ptr() as isize,
                );
            }
            (Mode::Providers, Some(i)) => {
                let v = &self.general.providers[i];
                self.values(&[v.id.clone(), v.url.clone(), v.model.clone()]);
                put(
                    self.texts[ENV_FIELD],
                    v.token_env.as_deref().unwrap_or_default(),
                );
                self.vision_draft = self
                    .general
                    .vision_target(&v.id)
                    .map(|target| (target.declaration().clone(), v.token_env.clone()));
                self.flag(PROVIDER_VISION_FIELD, self.vision_draft.is_some());
                let cue = credentials::target(&self.config_dir, v)
                    .ok()
                    .map(|target| match self.credentials.lookup(&target) {
                        Some(Some(_)) => "新密钥待保存",
                        Some(None) => "密钥将在保存时移除",
                        None if credentials::exists(&target) => "已保存，留空不变",
                        None => "可直接粘贴 API 密钥",
                    })
                    .unwrap_or("可直接粘贴 API 密钥");
                msg(self.password, 0x1501, 1, wide(cue).as_ptr() as isize); // EM_SETCUEBANNER
            }
            (Mode::HostProviders, Some(i)) => {
                let entry = &self.general.host_providers.as_deref().unwrap_or_default()[i];
                let provider = &entry.provider;
                self.values(&[
                    provider.id.clone(),
                    provider.url.clone(),
                    provider.model.clone(),
                ]);
                put(
                    self.texts[ENV_FIELD],
                    provider.token_env.as_deref().unwrap_or_default(),
                );
                self.flag(HOST_PROVIDER_ENABLED_FIELD, entry.enabled);
                let cue = credentials::target_in(
                    &self.config_dir,
                    provider,
                    credentials::Namespace::Host,
                )
                .ok()
                .map(|target| match self.credentials.lookup(&target) {
                    Some(Some(_)) => "新密钥待保存",
                    Some(None) => "密钥将在保存时移除",
                    None if credentials::exists(&target) => "已保存，留空不变",
                    None => "可直接粘贴 API 密钥",
                })
                .unwrap_or("可直接粘贴 API 密钥");
                msg(self.password, 0x1501, 1, wide(cue).as_ptr() as isize);
            }
            _ => {}
        }
        unsafe {
            EnableWindow(self.remove, self.index.is_some() as i32);
            if !self.template_shortcut.is_null() {
                let has_items = self.index.is_some();
                EnableWindow(
                    self.template_shortcut,
                    (has_items && self.shortcut_template.is_none()) as i32,
                );
                EnableWindow(self.shortcut_find_edit, has_items as i32);
                EnableWindow(self.shortcut_find_next, has_items as i32);
            }
        }
        self.layout();
        self.loaded_plugin_fields = self.plugin_field_values();
        self.shortcut_restore_baseline = (|| {
            if self.restore_shortcut.is_null() {
                return None;
            }
            let row = self.index?;
            Some(ShortcutRestoreBaseline {
                row,
                record: self.general.shortcuts.get(row)?.clone(),
                values: self.loaded_plugin_fields.as_ref()?.clone(),
            })
        })();
        if !self.restore_shortcut.is_null() {
            unsafe {
                EnableWindow(
                    self.restore_shortcut,
                    self.shortcut_restore_baseline.is_some() as i32,
                );
            }
        }
    }

    fn plugin_field_values(&self) -> Option<Vec<PluginFieldValue>> {
        self.plugin_field_values_at(self.index)
    }

    fn plugin_field_values_at(
        &self,
        selected_list_row: Option<usize>,
    ) -> Option<Vec<PluginFieldValue>> {
        if self.area == SettingsArea::Host || self.category_drop.is_some()
            || self.provider_drop.is_some() || self.catalog_drop.is_some() || self.dispatch_drop.is_some()
            || [self.cat, self.provider_picker, self.model_catalog, self.dispatch_picker].into_iter()
                .filter(|control| !control.is_null())
                .any(|control| msg(control, CB_GETDROPPEDSTATE, 0, 0) != 0)
            || unsafe { IsWindow(self.list) } == 0
            || msg(self.list, LB_GETCURSEL, 0, 0) != selected_list_row.map_or(-1, |row| row as isize)
            // A pending key is always a draft. Never copy its value.
            || edit_length(self.password)? != 0 || composing(self.password)
        {
            return None;
        }
        if self.index.is_none() {
            return (msg(self.list, LB_GETCOUNT, 0, 0) == 0).then(Vec::new);
        }
        let mut values = Vec::new();
        for (i, field) in fields(self.mode).iter().enumerate() {
            if self.mode == Mode::Agents && !self.offer_dispatch_field(i) {
                continue;
            }
            let value = if self.mode == Mode::Agents
                && self.dispatch_index == 0
                && matches!(
                    i,
                    DISPATCH_HOME_FIELD
                        | DISPATCH_PICK_FIELD
                        | DISPATCH_IMAGE_FIELD
                        | DISPATCH_FILE_BODY_FIELD
                        | DISPATCH_PANEL_PNG_FIELD
                        | DISPATCH_PANEL_JPEG_FIELD
                        | DISPATCH_PANEL_LARGE_JPEG_FIELD
                ) {
                PluginFieldValue::Choice(0)
            } else if field.check {
                let control = self.checks[i];
                if unsafe { IsWindow(control) } == 0 {
                    return None;
                }
                let check = msg(control, BM_GETCHECK, 0, 0);
                if check != 0 && check != BST_CHECKED as isize {
                    return None;
                }
                PluginFieldValue::Choice(check)
            } else if self.mode.is_provider() && i == PASSWORD_FIELD {
                continue;
            } else if self.mode == Mode::Agents && i == PRESET_PROVIDER_FIELD {
                if unsafe { IsWindow(self.provider_picker) } == 0 {
                    return None;
                }
                let row = msg(self.provider_picker, CB_GETCURSEL, 0, 0);
                if row != self.provider_index as isize
                    || self.provider_index >= self.provider_choices.len()
                {
                    return None;
                }
                PluginFieldValue::Choice(row)
            } else if self.mode == Mode::Agents && i == DISPATCH_MODE_FIELD {
                self.dispatch_choice()?;
                PluginFieldValue::Choice(self.dispatch_index as isize)
            } else {
                PluginFieldValue::Text(plugin_edit_units(self.text_at(i))?)
            };
            values.push(value);
        }
        Some(values)
    }

    fn plugin_fields_unchanged(&self) -> bool {
        self.plugin_fields_unchanged_at(self.index)
    }

    fn plugin_fields_unchanged_at(&self, selected_list_row: Option<usize>) -> bool {
        self.loaded_plugin_fields.as_ref().is_some_and(|loaded| {
            self.plugin_field_values_at(selected_list_row).as_ref() == Some(loaded)
        })
    }

    fn pristine_plugin(&self, current: &Settings) -> bool {
        let staged_matches = match self.area {
            SettingsArea::Anywhere => {
                self.general.presets == current.presets
                    && self.general.providers == current.providers
                    && self.general.vision_connections == current.vision_connections
            }
            SettingsArea::Shortcuts => self.general.shortcuts == current.shortcuts,
            SettingsArea::Host => return false,
        };
        staged_matches
            && self.credentials.is_empty()
            && self
                .loaded_plugin_fields
                .as_ref()
                .is_some_and(|fields| self.plugin_field_values().as_ref() == Some(fields))
    }

    fn fill_translation_picker(&mut self) {
        if self.translation_picker.is_null() {
            return;
        }
        let combo = self.translation_picker;
        self.translation_drop = None;
        if msg(combo, CB_GETDROPPEDSTATE, 0, 0) != 0 {
            msg(combo, CB_SHOWDROPDOWN, 0, 0);
        }
        self.translation_choices.clear();
        msg(combo, CB_RESETCONTENT, 0, 0);
        let providers: Vec<_> = self.general.translation_providers().cloned().collect();
        let (options, selected) = translation_choices(&providers, &self.translation_binding);
        let offline_available =
            crate::offline_translation::Pack::installed(&self.exe_dir).is_some();
        for (choice, mut label) in options {
            if matches!(choice, TranslationBinding::Unbound) && !offline_available {
                label.push_str(" · 未安装语言包");
            }
            if msg(combo, CB_ADDSTRING, 0, wide(&label).as_ptr() as isize)
                != self.translation_choices.len() as isize
            {
                self.translation_choices.clear();
                msg(combo, CB_RESETCONTENT, 0, 0);
                put(self.err, "翻译连接列表无法加载；请重新打开设置。");
                return;
            }
            self.translation_choices.push(choice);
        }
        self.translation_index = selected;
        msg(combo, CB_SETCURSEL, selected, 0);
    }

    fn translation_notification(&mut self, code: u16) {
        let combo = self.translation_picker;
        let apply = match u32::from(code) {
            CBN_DROPDOWN => {
                self.translation_drop = Some(false);
                false
            }
            CBN_SELENDOK if self.translation_drop.is_some() => {
                self.translation_drop = Some(true);
                false
            }
            CBN_SELENDCANCEL if self.translation_drop.is_some() => {
                self.translation_drop = Some(false);
                false
            }
            CBN_CLOSEUP => match self.translation_drop.take() {
                Some(true) => true,
                Some(false) => {
                    msg(combo, CB_SETCURSEL, self.translation_index, 0);
                    false
                }
                None => false,
            },
            CBN_SELCHANGE => {
                self.translation_drop.is_none() && msg(combo, CB_GETDROPPEDSTATE, 0, 0) == 0
            }
            _ => false,
        };
        if apply {
            let index = msg(combo, CB_GETCURSEL, 0, 0) as usize;
            if let Some(choice) = self
                .translation_choices
                .get(index)
                .filter(|_| index != self.translation_index)
            {
                self.translation_index = index;
                self.translation_binding = choice.clone();
                self.flag(8, false);
                self.update_translation_permission_control();
            }
        }
    }

    fn update_translation_permission_control(&self) {
        let external =
            self.translation_binding.engine() != crate::core::PickTranslationEngine::OfflineMachine;
        unsafe {
            EnableWindow(self.checks[8], i32::from(external));
        }
    }

    fn capture_translation_binding(&self) -> Res<String> {
        let combo = self.translation_picker;
        if self.translation_drop.is_some()
            || msg(combo, CB_GETDROPPEDSTATE, 0, 0) != 0
            || self
                .translation_choices
                .get(self.translation_index)
                .is_none()
            || msg(combo, CB_GETCOUNT, 0, 0) != self.translation_choices.len() as isize
            || msg(combo, CB_GETCURSEL, 0, 0) != self.translation_index as isize
        {
            return Err("请选择在线机翻、离线机翻或可用的 AI 连接。".into());
        }
        let providers: Vec<_> = self.general.translation_providers().cloned().collect();
        translation_value(&self.translation_binding, &providers)
    }

    fn verify_translation_binding_on_save(&self) -> Res<()> {
        use std::io::Read;
        let TranslationBinding::Model(model) = &self.translation_binding else {
            return Ok(());
        };
        let providers: Vec<_> = self.general.translation_providers().cloned().collect();
        translation_value(&self.translation_binding, &providers)?;
        if self.mode == Mode::General {
            self.capture_translation_binding()?;
        }
        if self.general.host_providers.is_some() {
            return Ok(());
        }
        // A separate Anywhere settings window can publish while this Host
        // form is parked. Only newly chosen destinations need this check.
        // The ordinary Host publication still owns the config revision CAS.
        const MAX: u64 = 2 * 1024 * 1024;
        let disk = match std::fs::File::open(self.config_dir.join("config.json")) {
            Ok(file) => {
                let mut raw = String::new();
                file.take(MAX + 1)
                    .read_to_string(&mut raw)
                    .map_err(|_| TRANSLATION_RESELECT)?;
                if raw.len() as u64 > MAX {
                    return Err(TRANSLATION_RESELECT.into());
                }
                Settings::parse(&raw).map_err(|_| TRANSLATION_RESELECT)?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(_) => return Err(TRANSLATION_RESELECT.into()),
        };
        if eligible_translation_provider(&disk.providers, &model.id) != Some(model) {
            return Err(TRANSLATION_RESELECT.into());
        }
        Ok(())
    }

    fn fill_provider_picker(&mut self, previous: Option<String>) {
        self.provider_drop = None;
        self.provider_index = 0;
        self.provider_choices.clear();
        msg(self.provider_picker, CB_RESETCONTENT, 0, 0);
        msg(
            self.provider_picker,
            CB_ADDSTRING,
            0,
            wide("不使用模型连接").as_ptr() as isize,
        );
        self.provider_choices.push(None);
        for provider in &self.general.providers {
            let matches = previous
                .as_ref()
                .is_some_and(|id| provider.id.eq_ignore_ascii_case(id));
            if matches {
                self.provider_index = self.provider_choices.len();
            }
            msg(
                self.provider_picker,
                CB_ADDSTRING,
                0,
                wide(&provider.id).as_ptr() as isize,
            );
            self.provider_choices.push(if matches {
                previous.clone()
            } else {
                Some(provider.id.clone())
            });
        }
        if let Some(id) = previous.filter(|_| self.provider_index == 0) {
            let label = format!("找不到连接：{}", compact_match_text(&id, 80));
            self.provider_index = self.provider_choices.len();
            msg(
                self.provider_picker,
                CB_ADDSTRING,
                0,
                wide(&label).as_ptr() as isize,
            );
            self.provider_choices.push(Some(id));
        }
        if msg(self.provider_picker, CB_GETCOUNT, 0, 0) != self.provider_choices.len() as isize {
            // An incomplete native list cannot be paired safely with the draft IDs.
            msg(self.provider_picker, CB_RESETCONTENT, 0, 0);
            self.provider_choices.clear();
            put(self.err, "模型连接列表无法加载，请重新打开预设。");
            return;
        }
        msg(self.provider_picker, CB_SETCURSEL, self.provider_index, 0);
    }

    fn provider_notification(&mut self, code: u16) {
        let apply = match u32::from(code) {
            CBN_DROPDOWN => {
                self.provider_drop = Some(false);
                false
            }
            CBN_SELENDOK if self.provider_drop.is_some() => {
                self.provider_drop = Some(true);
                false
            }
            CBN_SELENDCANCEL if self.provider_drop.is_some() => {
                self.provider_drop = Some(false);
                false
            }
            CBN_CLOSEUP => match self.provider_drop.take() {
                Some(true) => true,
                Some(false) => {
                    msg(self.provider_picker, CB_SETCURSEL, self.provider_index, 0);
                    false
                }
                None => false,
            },
            CBN_SELCHANGE => {
                self.provider_drop.is_none()
                    && msg(self.provider_picker, CB_GETDROPPEDSTATE, 0, 0) == 0
            }
            _ => false,
        };
        if apply {
            let index = msg(self.provider_picker, CB_GETCURSEL, 0, 0) as usize;
            if index < self.provider_choices.len() && index != self.provider_index {
                self.provider_index = index;
                // A new destination must not inherit the explicit Explorer opt-ins.
                if self.offer_file_body {
                    self.flag(DISPATCH_FILE_BODY_FIELD, false);
                }
                if self.offer_panel_png {
                    self.flag(DISPATCH_PANEL_PNG_FIELD, false);
                }
            }
        }
    }

    fn invalidate_provider_vision_if_changed(&mut self) {
        let draft = self.provider_draft();
        if self.vision_draft.as_ref().is_some_and(|(mark, token_env)| {
            !mark.matches_provider(&draft) || token_env.as_deref() != draft.token_env.as_deref()
        }) {
            self.vision_draft = None;
            self.flag(PROVIDER_VISION_FIELD, false);
            put(
                self.catalog_status,
                "连接或模型已改变。新目标确认兼容后请重新勾选图片输入。",
            );
        }
    }

    fn check_provider_vision(&mut self) -> Res<()> {
        let button = self.checks[PROVIDER_VISION_FIELD];
        if unsafe {
            GetFocus() != button || IsWindowVisible(button) == 0 || IsWindowEnabled(button) == 0
        } {
            self.flag(PROVIDER_VISION_FIELD, self.vision_draft.is_some());
            return Ok(());
        }
        if !self.checked(PROVIDER_VISION_FIELD) {
            self.vision_draft = None;
            put(
                self.catalog_status,
                "保存后停用图片输入，相关预设需重新勾选。",
            );
            return Ok(());
        }
        let draft = self.provider_draft();
        match VisionConnection::for_provider(&draft) {
            Ok(mark) => {
                self.vision_draft = Some((mark, draft.token_env));
                put(
                    self.catalog_status,
                    "保存后允许此地址和模型接收 PNG；请选择需要的预设。",
                );
                Ok(())
            }
            Err(error) => {
                self.vision_draft = None;
                self.flag(PROVIDER_VISION_FIELD, false);
                Err(error)
            }
        }
    }

    fn fill_dispatch_picker(&mut self, policy: Option<TextDispatch>) {
        self.dispatch_drop = None;
        let mode = policy.map(|p| p.mode);
        self.dispatch_index = DISPATCH_CHOICES
            .iter()
            .position(|(choice, _)| *choice == mode)
            .unwrap_or(0);
        msg(self.dispatch_picker, CB_SETCURSEL, self.dispatch_index, 0);
        self.flag(DISPATCH_HOME_FIELD, policy.is_some_and(|p| p.home));
        self.flag(DISPATCH_PICK_FIELD, policy.is_some_and(|p| p.super_panel));
        self.flag(
            DISPATCH_IMAGE_FIELD,
            policy.is_some_and(|p| p.question_image),
        );
        self.flag(
            DISPATCH_FILE_BODY_FIELD,
            policy.is_some_and(|p| match p.mode {
                TextDispatchMode::Compose => p.super_panel_file_body,
                TextDispatchMode::Direct => {
                    core::EXPLORER_DIRECT_FILE_PREVIEW_READY && p.super_panel_file_direct
                }
            }),
        );
        self.flag(
            DISPATCH_PANEL_PNG_FIELD,
            policy.is_some_and(|p| match p.mode {
                TextDispatchMode::Compose => p.super_panel_png,
                TextDispatchMode::Direct => {
                    core::EXPLORER_DIRECT_PNG_PREVIEW_READY && p.super_panel_png_direct
                }
            }),
        );
        self.flag(
            DISPATCH_PANEL_JPEG_FIELD,
            policy.is_some_and(|p| match p.mode {
                TextDispatchMode::Compose => p.super_panel_jpeg,
                TextDispatchMode::Direct => {
                    core::EXPLORER_DIRECT_JPEG_PREVIEW_READY && p.super_panel_jpeg_direct
                }
            }),
        );
        self.flag(
            DISPATCH_PANEL_LARGE_JPEG_FIELD,
            core::EXPLORER_LARGE_JPEG_PREVIEW_READY
                && policy.is_some_and(|p| p.super_panel_jpeg_downsample),
        );
    }

    fn dispatch_choice(&self) -> Option<Option<TextDispatchMode>> {
        if self.dispatch_drop.is_some()
            || self.dispatch_picker.is_null()
            || msg(self.dispatch_picker, CB_GETDROPPEDSTATE, 0, 0) != 0
            || msg(self.dispatch_picker, CB_GETCURSEL, 0, 0) != self.dispatch_index as isize
        {
            return None;
        }
        DISPATCH_CHOICES
            .get(self.dispatch_index)
            .map(|(mode, _)| *mode)
    }

    fn dispatch_provider_ready(&self, provider: Option<&str>) -> bool {
        provider
            .and_then(|id| self.general.provider(id).ok())
            .is_some_and(|p| p.endpoint().is_ok())
    }

    fn file_dispatch_provider_ready(&self, provider: Option<&str>) -> bool {
        provider
            .and_then(|id| self.general.provider(id).ok())
            .is_some_and(|p| p.accepts_file_body_dispatch())
    }

    fn direct_file_dispatch_provider(&self, provider: Option<&str>) -> Option<&Provider> {
        let id = provider?;
        let mut matches = self
            .general
            .providers
            .iter()
            .filter(|candidate| candidate.id.eq_ignore_ascii_case(id));
        let candidate = matches.next()?;
        (matches.next().is_none() && candidate.accepts_file_body_dispatch()).then_some(candidate)
    }

    fn offer_dispatch_field(&self, index: usize) -> bool {
        match index {
            DISPATCH_FILE_BODY_FIELD => self.offer_file_body,
            DISPATCH_PANEL_PNG_FIELD => self.offer_panel_png,
            DISPATCH_PANEL_JPEG_FIELD => {
                core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY
                    || core::EXPLORER_DIRECT_JPEG_PREVIEW_READY
            }
            DISPATCH_PANEL_LARGE_JPEG_FIELD => core::EXPLORER_LARGE_JPEG_PREVIEW_READY,
            _ => true,
        }
    }

    fn refresh_dispatch_controls(&self) {
        let provider = self
            .provider_choices
            .get(self.provider_index)
            .and_then(Option::as_deref);
        let api = self.one(3).is_empty() && self.dispatch_provider_ready(provider);
        let enabled = self.dispatch_index != 0;
        let available = enabled
            && api
            && provider
                .and_then(|id| self.general.vision_target(id))
                .is_some();
        if !available {
            self.flag(DISPATCH_IMAGE_FIELD, false);
        }
        let direct_file = self.offer_file_body
            && core::EXPLORER_DIRECT_FILE_PREVIEW_READY
            && self.dispatch_index == 2;
        let direct_connection =
            direct_file && api && self.direct_file_dispatch_provider(provider).is_some();
        let direct_prompt = direct_connection && !self.one(AGENT_PROMPT_FIELD).is_empty();
        let file_available = if direct_file {
            direct_prompt
        } else {
            self.offer_file_body
                && self.dispatch_index == 1
                && api
                && self.file_dispatch_provider_ready(provider)
        };
        if self.offer_file_body {
            put(
                self.checks[DISPATCH_FILE_BODY_FIELD],
                if direct_file {
                    "超级面板 TXT/MD（直发前确认）"
                } else {
                    "超级面板文件正文（TXT/MD）"
                },
            );
            if !file_available {
                self.flag(DISPATCH_FILE_BODY_FIELD, false);
            }
        }
        let direct_png = self.offer_panel_png
            && core::EXPLORER_DIRECT_PNG_PREVIEW_READY
            && self.dispatch_index == 2;
        let direct_png_prompt = direct_png && available && !self.one(AGENT_PROMPT_FIELD).is_empty();
        let panel_png_available = if direct_png {
            direct_png_prompt
        } else {
            self.offer_panel_png && self.dispatch_index == 1 && available
        };
        if self.offer_panel_png {
            put(
                self.checks[DISPATCH_PANEL_PNG_FIELD],
                if direct_png {
                    "超级面板 PNG（直发前确认）"
                } else {
                    "超级面板 PNG 图片"
                },
            );
            if !panel_png_available {
                self.flag(DISPATCH_PANEL_PNG_FIELD, false);
            }
        }
        let direct_jpeg = core::EXPLORER_DIRECT_JPEG_PREVIEW_READY && self.dispatch_index == 2;
        let panel_jpeg_available = if direct_jpeg {
            available && !self.one(AGENT_PROMPT_FIELD).is_empty()
        } else {
            core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY && self.dispatch_index == 1 && available
        };
        if core::EXPLORER_DIRECT_JPEG_PREVIEW_READY {
            put(
                self.checks[DISPATCH_PANEL_JPEG_FIELD],
                if direct_jpeg {
                    "超级面板 JPG/JPEG（直发前确认）"
                } else {
                    "超级面板 JPG/JPEG 图片（打开草稿）"
                },
            );
        }
        if !panel_jpeg_available {
            self.flag(DISPATCH_PANEL_JPEG_FIELD, false);
        }
        let large_jpeg = core::EXPLORER_LARGE_JPEG_PREVIEW_READY
            && panel_jpeg_available
            && self.checked(DISPATCH_PANEL_JPEG_FIELD);
        if !large_jpeg {
            self.flag(DISPATCH_PANEL_LARGE_JPEG_FIELD, false);
        }
        unsafe {
            // An incompatible draft remains editable so the user can explicitly
            // return it to Legacy, rather than silently losing a staged policy.
            EnableWindow(self.dispatch_picker, (api || enabled) as i32);
            EnableWindow(self.checks[DISPATCH_HOME_FIELD], enabled as i32);
            EnableWindow(self.checks[DISPATCH_PICK_FIELD], enabled as i32);
            EnableWindow(self.checks[DISPATCH_IMAGE_FIELD], available as i32);
            EnableWindow(self.checks[DISPATCH_FILE_BODY_FIELD], file_available as i32);
            EnableWindow(
                self.checks[DISPATCH_PANEL_PNG_FIELD],
                panel_png_available as i32,
            );
            EnableWindow(
                self.checks[DISPATCH_PANEL_JPEG_FIELD],
                panel_jpeg_available as i32,
            );
            EnableWindow(
                self.checks[DISPATCH_PANEL_LARGE_JPEG_FIELD],
                large_jpeg as i32,
            );
        }
        let help = if !api {
            "仅用于配置有效的 API 预设。网页预设请选择「保持原行为」。"
        } else if !enabled {
            "沿用原来的预设行为。另选一种方式后，可以指定显示入口。"
        } else if large_jpeg && self.checked(DISPATCH_PANEL_LARGE_JPEG_FIELD) {
            "大尺寸 JPEG 仅发送缩小后的 PNG。确认页会同时显示原图和实际发送尺寸。"
        } else if direct_jpeg && self.checked(DISPATCH_PANEL_JPEG_FIELD) {
            "本地转换 JPEG 后另行确认发送；不会附原始元数据、文件名或路径。"
        } else if direct_png {
            if !available {
                "PNG 直发需要先为当前模型连接启用图片输入。"
            } else if !direct_png_prompt {
                "填写系统提示词后可勾选 PNG 直发。"
            } else {
                "点击文件动作只在本地读取；另行确认才发送。"
            }
        } else if direct_jpeg {
            if !available {
                "JPEG 直发需要先为当前模型连接启用图片输入。"
            } else if !panel_jpeg_available {
                "填写系统提示词后可勾选 JPEG 直发。"
            } else {
                "JPEG 直发需要独立勾选。点击文件动作后只在本地处理，另行确认才发送。"
            }
        } else if direct_file {
            if !direct_connection {
                "TXT/MD 直发需要唯一、有效且地址不带查询参数的 API 连接。"
            } else if !direct_prompt {
                "填写系统提示词后可勾选 TXT/MD 直发。PNG 仍只支持草稿。"
            } else {
                "点击 TXT/MD 动作只在本地读取；另行确认才发送。PNG 仍只支持草稿。"
            }
        } else if self.dispatch_index == 2 && self.offer_panel_png {
            if self.offer_file_body {
                "超级面板的 TXT/MD 和 PNG 只支持「打开草稿」，不会直接发送。"
            } else {
                "超级面板 PNG 只支持「打开草稿」，不会直接发送。"
            }
        } else if self.offer_file_body && self.dispatch_index == 2 {
            "文件正文暂只支持「打开草稿」，不直接发送。"
        } else if panel_jpeg_available && self.checked(DISPATCH_PANEL_JPEG_FIELD) {
            "支持的 JPEG 会按照片方向校正。仅打开本地草稿；确认发送才上传转换后的 PNG。"
        } else if panel_png_available && self.checked(DISPATCH_PANEL_PNG_FIELD) {
            "一次只处理一个本地文件。打开草稿不联网，确认发送才会上传。"
        } else if file_available && self.checked(DISPATCH_FILE_BODY_FIELD) {
            "只处理一个本地 UTF-8 .txt / .md（48 KiB 内）。先开草稿，再确认发送。"
        } else if self.offer_panel_png && !available {
            "超级面板 PNG 需要先在当前模型连接中启用图片输入。"
        } else if !available {
            "图片需先在当前模型连接里勾选支持。无需图片也能设置其他输入。"
        } else if !self.checked(DISPATCH_HOME_FIELD)
            && !self.checked(DISPATCH_PICK_FIELD)
            && !self.checked(DISPATCH_IMAGE_FIELD)
        {
            "未勾选可用输入时，这条预设不会显示。"
        } else if self.dispatch_index == 1 {
            "明确选择预设后打开草稿，点「发送」才连接模型。"
        } else {
            "明确选择预设后立即连接模型；仅在搜索框输入不会发送。"
        };
        put(self.dispatch_help, help);
    }

    fn dispatch_notification(&mut self, code: u16) {
        let apply = match u32::from(code) {
            CBN_DROPDOWN => {
                self.dispatch_drop = Some(false);
                false
            }
            CBN_SELENDOK if self.dispatch_drop.is_some() => {
                self.dispatch_drop = Some(true);
                false
            }
            CBN_SELENDCANCEL if self.dispatch_drop.is_some() => {
                self.dispatch_drop = Some(false);
                false
            }
            CBN_CLOSEUP => match self.dispatch_drop.take() {
                Some(true) => true,
                Some(false) => {
                    msg(self.dispatch_picker, CB_SETCURSEL, self.dispatch_index, 0);
                    false
                }
                None => false,
            },
            CBN_SELCHANGE => {
                self.dispatch_drop.is_none()
                    && msg(self.dispatch_picker, CB_GETDROPPEDSTATE, 0, 0) == 0
            }
            _ => false,
        };
        if apply {
            let row = msg(self.dispatch_picker, CB_GETCURSEL, 0, 0) as usize;
            if row < DISPATCH_CHOICES.len() && row != self.dispatch_index {
                if core::EXPLORER_DIRECT_FILE_PREVIEW_READY {
                    // The same control represents a different grant in each mode.
                    self.flag(DISPATCH_FILE_BODY_FIELD, false);
                }
                if core::EXPLORER_DIRECT_PNG_PREVIEW_READY {
                    self.flag(DISPATCH_PANEL_PNG_FIELD, false);
                }
                self.flag(DISPATCH_PANEL_JPEG_FIELD, false);
                self.flag(DISPATCH_PANEL_LARGE_JPEG_FIELD, false);
                self.dispatch_index = row;
            }
        }
        self.refresh_dispatch_controls();
    }

    fn values(&self, v: &[String]) {
        for (i, s) in v.iter().enumerate() {
            put(self.text_at(i), &s.replace('\n', "\r\n"));
        }
    }
    fn checked(&self, i: usize) -> bool {
        msg(self.checks[i], BM_GETCHECK, 0, 0) == BST_CHECKED as isize
    }
    fn flag(&self, i: usize, v: bool) {
        msg(
            self.checks[i],
            BM_SETCHECK,
            if v { BST_CHECKED as usize } else { 0 },
            0,
        );
    }
    fn val(&self, i: usize) -> String {
        get(self.text_at(i))
    }
    fn one(&self, i: usize) -> String {
        self.val(i).trim().to_owned()
    }
    fn read_shortcut(&self, index: usize, require_path: bool) -> Res<Shortcut> {
        let name = self.one(0);
        let keyword = self.one(1);
        valid_keyword(&name, &keyword)?;
        let template = self
            .shortcut_template
            .as_ref()
            .is_some_and(|draft| draft.row == index);
        if template
            && [self.text_at(2), self.text_at(3)]
                .into_iter()
                .any(|field| edit_length(field).is_none_or(|len| len > EDIT_READ_LIMIT))
        {
            return Err("新指令的路径或参数超过设置框支持的长度。".into());
        }
        let raw_path = read_shortcut_text(self.text_at(2))?;
        let path = unquote_windows_path(raw_path.trim());
        if require_path && (path.is_empty() || !extension_ok(path)) {
            return Err("请选择 .ps1、.exe、.cmd 或 .bat 文件。".into());
        }
        let raw_extensions = self.val(FILE_EXTENSIONS_FIELD);
        if raw_extensions.len() > 192 {
            return Err("面板文件后缀输入过长。".into());
        }
        let file_extensions = core::shortcut_file_extensions(
            raw_extensions
                .split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '，' | '、'))
                .filter(|part| !part.is_empty()),
        )?;
        if !file_extensions.is_empty() && !core::supported_file_shortcut(Path::new(path)) {
            return Err("处理面板选中文件的快捷指令只支持 .ps1 或 .exe。".into());
        }
        let current = &self.general.shortcuts[index];
        let preserve_literal = self.shortcut_template.is_some();
        let args = read_shortcut_text(self.text_at(3))?;
        Ok(Shortcut {
            history_id: current.history_id.clone(),
            name,
            keyword,
            path: if preserve_literal && raw_path == current.path {
                current.path.clone()
            } else {
                path.to_owned()
            },
            // Preserve stored argument boundaries when only other fields were edited.
            args: if args == shortcut_args_text(&current.args) {
                current.args.clone()
            } else {
                args.lines().map(str::to_owned).collect()
            },
            use_input: self.checked(7),
            confirm: self.checked(8),
            matchers: merge_simple(
                &current.matchers,
                &self.one(4),
                &self.one(5),
                self.checked(6),
            )?,
            file_extensions,
        })
    }

    // Parse the controls without applying them: Save and the sample inspect the same draft.
    fn read_preset(&self, i: usize) -> Res<Preset> {
        let name = self.one(0);
        let keyword = self.one(1);
        valid_keyword(&name, &keyword)?;
        let web = norm(self.one(3));
        let provider = self
            .provider_choices
            .get(self.provider_index)
            .cloned()
            .ok_or("请重新选择模型连接。")?;
        if let Some(w) = &web {
            let u = url::Url::parse(w).map_err(|_| "网页地址无效。")?;
            if u.scheme() != "https"
                || u.host().is_none()
                || !u.username().is_empty()
                || u.password().is_some()
            {
                return Err("只接受不带账号密码的 HTTPS 地址。".into());
            }
        }
        let mode = self
            .dispatch_choice()
            .ok_or("请确认预设使用方式后再继续。")?;
        if mode.is_some() {
            if web.is_some() {
                return Err("网页预设不使用 API。请移除网页地址或选择「保持原行为」。".into());
            }
            crate::plugins::text_preset_provider(&self.general, provider.as_deref())?;
        }
        let question_image = mode.is_some() && self.checked(DISPATCH_IMAGE_FIELD);
        if question_image
            && provider
                .as_deref()
                .and_then(|id| self.general.vision_target(id))
                .is_none()
        {
            return Err("请先在此预设的模型连接里明确启用图片输入。".into());
        }
        let previous = &self.general.presets[i];
        let super_panel_file_body = if self.offer_file_body {
            mode == Some(TextDispatchMode::Compose) && self.checked(DISPATCH_FILE_BODY_FIELD)
        } else {
            previous.provider == provider
                && previous
                    .text_dispatch
                    .is_some_and(|prior| Some(prior.mode) == mode && prior.super_panel_file_body)
        };
        if self.offer_file_body
            && super_panel_file_body
            && !self.file_dispatch_provider_ready(provider.as_deref())
        {
            return Err("文件正文需要明确的 API 连接，地址不能带查询参数。".into());
        }
        // Keep legacy/imported dormant settings on the same eligible
        // connection. Once visible, the new checkbox is the sole input.
        let png_eligible = mode == Some(TextDispatchMode::Compose)
            && provider
                .as_deref()
                .and_then(|id| self.general.vision_target(id))
                .is_some();
        let super_panel_png = png_eligible
            && if self.offer_panel_png {
                self.checked(DISPATCH_PANEL_PNG_FIELD)
            } else {
                previous.provider == provider
                    && previous.text_dispatch.is_some_and(|prior| {
                        prior.mode == TextDispatchMode::Compose && prior.super_panel_png
                    })
            };
        let super_panel_jpeg = png_eligible
            && if core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY {
                self.checked(DISPATCH_PANEL_JPEG_FIELD)
            } else {
                previous.provider == provider
                    && previous.text_dispatch.is_some_and(|prior| {
                        prior.mode == TextDispatchMode::Compose && prior.super_panel_jpeg
                    })
            };
        let raw_prompt = plugin_edit_units(self.text_at(AGENT_PROMPT_FIELD))
            .ok_or("请先完成系统提示词输入；过长的提示词不能在此编辑。")?;
        let system_prompt = if self
            .loaded_plugin_fields
            .as_ref()
            .and_then(|fields| fields.get(AGENT_PROMPT_FIELD))
            .is_some_and(|prior| matches!(prior, PluginFieldValue::Text(raw) if raw == &raw_prompt))
        {
            // A dispatch-only edit must not rewrite untouched newlines.
            self.general.presets[i].system_prompt.clone()
        } else {
            String::from_utf16(&raw_prompt).map_err(|_| "系统提示词包含无法识别的字符。")?
        };
        let direct_control = self.offer_file_body && core::EXPLORER_DIRECT_FILE_PREVIEW_READY;
        let super_panel_file_direct = mode == Some(TextDispatchMode::Direct)
            && if direct_control {
                self.checked(DISPATCH_FILE_BODY_FIELD)
            } else {
                previous.provider == provider
                    && previous.text_dispatch.is_some_and(|prior| {
                        prior.mode == TextDispatchMode::Direct && prior.super_panel_file_direct
                    })
            };
        let direct_png_control = self.offer_panel_png && core::EXPLORER_DIRECT_PNG_PREVIEW_READY;
        let super_panel_png_direct = mode == Some(TextDispatchMode::Direct)
            && if direct_png_control {
                self.checked(DISPATCH_PANEL_PNG_FIELD)
            } else {
                previous.provider == provider
                    && previous.text_dispatch.is_some_and(|prior| {
                        prior.mode == TextDispatchMode::Direct && prior.super_panel_png_direct
                    })
            };
        let super_panel_jpeg_direct = mode == Some(TextDispatchMode::Direct)
            && if core::EXPLORER_DIRECT_JPEG_PREVIEW_READY {
                self.checked(DISPATCH_PANEL_JPEG_FIELD)
            } else {
                previous.provider == provider
                    && previous.text_dispatch.is_some_and(|prior| {
                        prior.mode == TextDispatchMode::Direct && prior.super_panel_jpeg_direct
                    })
            };
        let super_panel_jpeg_downsample = (super_panel_jpeg || super_panel_jpeg_direct)
            && if core::EXPLORER_LARGE_JPEG_PREVIEW_READY {
                self.checked(DISPATCH_PANEL_LARGE_JPEG_FIELD)
            } else {
                previous.provider == provider
                    && previous.text_dispatch.is_some_and(|prior| {
                        Some(prior.mode) == mode && prior.super_panel_jpeg_downsample
                    })
            };
        let text_dispatch = mode.map(|mode| TextDispatch {
            mode,
            home: self.checked(DISPATCH_HOME_FIELD),
            super_panel: self.checked(DISPATCH_PICK_FIELD),
            question_image,
            super_panel_file_body,
            super_panel_file_direct,
            super_panel_png,
            super_panel_png_direct,
            super_panel_jpeg,
            super_panel_jpeg_direct,
            super_panel_jpeg_downsample,
        });
        let draft = Preset {
            history_id: previous
                .history_id
                .clone()
                .filter(|_| previous.web_url.is_none()),
            name,
            keyword,
            provider,
            text_dispatch,
            web_url: web,
            system_prompt,
            quick_reply: self.checked(5),
        };
        if direct_control && super_panel_file_direct {
            use crate::anywhere_file_text::{FileContentRule, Profile};
            let profile = self
                .direct_file_dispatch_provider(draft.provider.as_deref())
                .and_then(|p| Profile::checked(FileContentRule::SingleUtf8Text, &draft, p))
                .ok_or(
                    "TXT/MD 直发需要合规的非空系统提示词及唯一、有效、不带查询参数的 API 连接。",
                )?;
            crate::app::validate_direct_file_identity(&draft, profile.provider())?;
        }
        if direct_png_control && super_panel_png_direct {
            let target = self
                .general
                .super_panel_direct_png_draft_target(&draft)
                .ok_or("PNG 直发需要合规的非空系统提示词和已启用图片输入的有效连接。")?;
            crate::app::validate_direct_file_identity(&draft, target.provider())?;
        }
        if core::EXPLORER_DIRECT_JPEG_PREVIEW_READY && super_panel_jpeg_direct {
            let target = self
                .general
                .super_panel_direct_jpeg_draft_target(&draft)
                .ok_or("JPEG 直发需要合规的非空系统提示词和已启用图片输入的有效连接。")?;
            crate::app::validate_direct_file_identity(&draft, target.provider())?;
        }
        Ok(draft)
    }

    fn clear_match_preview(&mut self) {
        self.match_open = false;
        self.set_checked_sample(None);
        put(
            self.match_toggle,
            if self.mode == Mode::Agents {
                "试配文字…"
            } else {
                "测试匹配…"
            },
        );
        put(self.match_sample, "");
        msg(self.match_sample, EM_EMPTYUNDOBUFFER, 0, 0);
        put(self.match_result, "");
    }

    fn toggle_match_preview(&mut self) {
        if !matches!(self.mode, Mode::Commands | Mode::Agents) || self.index.is_none() {
            return;
        }
        if self.match_open {
            self.clear_match_preview();
        } else {
            self.match_open = true;
            put(self.match_toggle, "收起测试");
            if self.mode == Mode::Agents {
                put(
                    self.match_label,
                    "输入样本文字（无需关键字；Ctrl+Enter 检查）",
                );
                put(self.match_result, "按此预设试配两种入口，不保存、不发送。");
            } else {
                put(self.match_label, "样本文字（仅本地；Ctrl+Enter 检查）");
                put(
                    self.match_result,
                    "输入样本后点「检查」。结果用 JSON 转义显示。",
                );
            }
        }
        self.layout();
        if self.match_open {
            unsafe {
                SetFocus(self.match_sample);
            }
        }
    }

    fn set_checked_sample(&mut self, checked: Option<CheckedShortcutSample>) {
        for (surface, button) in [Surface::Launcher, Surface::Selection]
            .into_iter()
            .zip(self.trial_buttons)
        {
            let matched = checked
                .as_ref()
                .and_then(|value| value.matched_input(surface))
                .is_some();
            unsafe {
                EnableWindow(button, matched as i32);
            }
        }
        self.checked_sample = checked;
    }

    fn check_match_preview(&mut self) {
        let Some(index) = self
            .index
            .filter(|_| matches!(self.mode, Mode::Commands | Mode::Agents) && self.match_open)
        else {
            return;
        };
        self.set_checked_sample(None);
        let preview = (|| -> Res<String> {
            let (sample, at_limit) = match_sample_text(self.match_sample)?;
            if self.mode == Mode::Agents {
                return self.check_preset_sample(index, &sample, at_limit);
            }
            let shortcut = self.read_shortcut(index, false)?;
            let checked = CheckedShortcutSample::check(&shortcut, &sample)?;
            let preview = format_shortcut_preview(
                checked.matched_input(Surface::Launcher),
                checked.matched_input(Surface::Selection),
                shortcut.use_input,
                sample.contains(['\r', '\n']),
                at_limit,
            );
            self.set_checked_sample(Some(checked));
            Ok(preview)
        })();
        let shown = preview.unwrap_or_else(|error| compact_match_text(&error, 72));
        put(self.match_result, &shown);
        msg(self.match_result, EM_SETSEL, 0, 0);
        msg(self.match_result, EM_SCROLLCARET, 0, 0);
        unsafe {
            make_field_visible(self.h, self.match_result);
        }
    }

    fn shortcut_trial(&self, surface: Surface) -> Res<ShortcutTrial> {
        let stale = || "样本或规则已变更，请重新检查。".to_owned();
        let row = self
            .index
            .filter(|&row| {
                self.area == SettingsArea::Shortcuts
                    && self.match_open
                    && self.mode == Mode::Commands
                    && self.detached.is_some()
                    && msg(self.list, LB_GETCURSEL, 0, 0) == row as isize
            })
            .ok_or_else(stale)?;
        if composing(self.match_sample) {
            return Err("请完成输入法组字后再试运行。".into());
        }
        let (sample, _) = match_sample_text(self.match_sample)?;
        let draft = self.read_shortcut(row, true)?;
        let input = self
            .checked_sample
            .as_ref()
            .and_then(|checked| checked.input(&draft, &sample, surface))
            .ok_or_else(stale)?
            .to_owned();
        Ok(ShortcutTrial {
            editor: self.h,
            row,
            draft,
            surface,
            sample,
            input,
        })
    }

    fn check_preset_sample(&self, index: usize, sample: &str, at_limit: bool) -> Res<String> {
        if at_limit {
            return Err("样本已到输入上限，请缩短后重试，以免把截断的文字当作全文。".into());
        }
        if self.provider_drop.is_some()
            || msg(self.provider_picker, CB_GETDROPPEDSTATE, 0, 0) != 0
            || msg(self.provider_picker, CB_GETCURSEL, 0, 0) != self.provider_index as isize
        {
            return Err("请先确认模型连接，再检查样本。".into());
        }
        let p = self.read_preset(index)?;
        if p.web_url.is_some() {
            return Ok(
                "网页预设：打开网页后需手动提交，不使用 API 文字分发。本次未复制、未打开网页。"
                    .into(),
            );
        }
        let Some(policy) = p.text_dispatch else {
            let hint =
                match crate::plugins::text_preset_provider(&self.general, p.provider.as_deref()) {
                    Ok(_) => "选择「打开草稿」或「直接发送」，再勾选入口即可试配。".to_owned(),
                    Err(reason) => format!("{reason}请先配置有效的连接。"),
                };
            return Ok(format!("保持原行为：不试配旧版入口。{hint}"));
        };
        let folded = p.keyword.to_lowercase();
        if self
            .general
            .presets
            .iter()
            .enumerate()
            .any(|(i, other)| i != index && other.keyword.to_lowercase() == folded)
            || self
                .general
                .shortcuts
                .iter()
                .any(|other| other.keyword.to_lowercase() == folded)
        {
            return Err("关键字与其他预设或快捷指令重复，请修改后再试。".into());
        }
        let (provider, [home, pick]) =
            crate::plugins::Registry::preview_text_preset(&self.general, &p, sample)?;
        let identity = |s: &str| crate::app::consent_identity(s, 64);
        let home = match home {
            Some(n) => format!(
                ">{} 样本文字 → 正文 {n} 字符（不含关键字）",
                identity(&p.keyword)
            ),
            None if !policy.home => "未勾选此入口".into(),
            None if sample.contains(['\r', '\n']) => "搜索框为单行，请换单行样本".into(),
            None => "该输入未匹配".into(),
        };
        let pick = match pick {
            Some(n) => format!("整段选区 → 上下文 {n} 字符"),
            None if !policy.super_panel => "未勾选此入口".into(),
            None => "该选区未匹配".into(),
        };
        let summary = match policy.mode {
            TextDispatchMode::Compose => format!(
                "打开草稿，手动发送 · {} / {}",
                identity(&provider.id),
                identity(&provider.model)
            ),
            TextDispatchMode::Direct => match crate::app::text_preset_direct_labels(provider) {
                Ok((alias, model)) => format!("直接发送（需要时先确认） · {alias} / {model}"),
                Err(reason) => format!("直接发送不可用：{reason}"),
            },
        };
        Ok(format!(
            "按此预设试配：{summary}\r\n主页：{home}\r\n超级面板：{pick}"
        ))
    }

    fn provider_draft(&self) -> Provider {
        Provider {
            id: self.one(0),
            url: self.one(1),
            model: self.one(MODEL_FIELD),
            token_env: norm(self.one(ENV_FIELD)),
        }
    }

    fn show_catalog(&self) {
        let visible =
            self.mode.is_provider() && self.index.is_some() && !self.catalog_models.is_empty();
        show(self.catalog_label, visible);
        show(self.model_catalog, visible);
    }

    fn clear_catalog(&mut self) {
        self.catalog_read = None;
        self.catalog_models.clear();
        self.catalog_drop = None;
        msg(self.model_catalog, CB_RESETCONTENT, 0, 0);
        self.show_catalog();
        put(self.catalog_status, "");
    }

    fn catalog_target(&self) -> Res<(Provider, url::Url, String)> {
        let provider = self.provider_draft();
        let row = self.index.ok_or("请先选择模型连接。")?;
        let host = self.mode == Mode::HostProviders;
        let peers = self.general.providers.iter().filter(|_| !host).chain(
            self.general
                .host_providers
                .iter()
                .flatten()
                .filter(|_| host)
                .map(|entry| &entry.provider),
        );
        if provider.id.is_empty()
            || peers
                .enumerate()
                .any(|(i, other)| i != row && other.id.to_lowercase() == provider.id.to_lowercase())
        {
            return Err("请填写唯一的连接 ID，或手动填写模型名。".into());
        }
        let (endpoint, models) = core::catalog_urls(&provider)?;
        let target = if host {
            credentials::target_for_endpoint_in(
                &self.config_dir,
                &provider.id,
                &endpoint,
                credentials::Namespace::Host,
            )?
        } else {
            credentials::target_for_endpoint(&self.config_dir, &provider.id, &endpoint)?
        };
        Ok((provider, models, target))
    }

    fn start_catalog(&mut self) -> Res<()> {
        self.clear_catalog();
        let (provider, url, target) = self.catalog_target()?;
        let password = get(self.password).trim().to_owned();
        let remove = self.checked(REMOVE_PASSWORD_FIELD);
        if remove && !password.is_empty() {
            return Err("请只选择填写新密钥或移除密钥，或手动填写模型名。".into());
        }
        let token = if !password.is_empty() {
            if self.catalog_password_target.as_deref() != Some(target.as_str()) {
                return Err("连接已变更。请重新输入此连接的 API 密钥，或手动填写模型名。".into());
            }
            credentials::validate(&password)?;
            Some(password)
        } else if remove {
            None
        } else if let Some(pending) = self.credentials.lookup(&target) {
            pending.map(str::to_owned)
        } else if self.original_targets.contains(&target) {
            credentials::read(&target)?
        } else {
            None
        };
        if token.is_none() && provider.token_env.is_some() {
            return Err("模型列表只使用此连接的 API 密钥。使用环境变量时请手动填写模型名。".into());
        }
        let slot = CatalogSlot::acquire()?;
        let (tx, answer) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let owner = self.h as usize;
        std::thread::Builder::new()
            .name("qingdock-model-catalog".into())
            .spawn(move || {
                let result = crate::network::fetch_model_catalog(&url, token.as_deref(), &stopped);
                drop(slot);
                if tx.send(result).is_ok() {
                    // No response data or pointer passes through the HWND. Only the
                    // editor's current receiver can accept a result.
                    unsafe {
                        PostMessageW(owner as HWND, WM_NULL, 0, 0);
                    }
                }
            })
            .map_err(|_| "无法开始读取模型列表。请手动填写模型名。")?;
        self.catalog_read = Some(CatalogRead { stop, answer });
        put(self.catalog_status, "正在获取模型列表…");
        // Keep the button focusable while the worker runs. A second click is
        // ignored until the current request finishes or an edit invalidates it.
        Ok(())
    }

    fn poll_catalog(&mut self) {
        let Some(read) = &self.catalog_read else {
            return;
        };
        let result = match read.answer.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("无法读取模型列表。请手动填写模型名。".into())
            }
        };
        self.clear_catalog();
        if !self.mode.is_provider() || unsafe { IsWindowVisible(self.h) } == 0 {
            return;
        }
        match result {
            Ok(catalog) => {
                for id in catalog.models {
                    let row = msg(
                        self.model_catalog,
                        CB_ADDSTRING,
                        0,
                        wide(&id).as_ptr() as isize,
                    );
                    if row != self.catalog_models.len() as isize {
                        self.clear_catalog();
                        put(self.catalog_status, "无法显示模型列表。请手动填写模型名。");
                        return;
                    }
                    self.catalog_models.push(id);
                }
                self.show_catalog();
                put(
                    self.catalog_status,
                    if catalog.clipped {
                        "仅显示前 128 项，其余可手动填写。"
                    } else {
                        "展开列表并确认模型，保存后生效。"
                    },
                );
            }
            Err(error) => put(self.catalog_status, &error),
        }
    }

    fn catalog_notification(&mut self, code: u16) {
        match u32::from(code) {
            CBN_DROPDOWN => self.catalog_drop = Some(false),
            CBN_SELENDOK if self.catalog_drop.is_some() => self.catalog_drop = Some(true),
            CBN_SELENDCANCEL if self.catalog_drop.is_some() => self.catalog_drop = Some(false),
            CBN_SELCHANGE
                if self.catalog_drop.is_none()
                    && msg(self.model_catalog, CB_GETDROPPEDSTATE, 0, 0) == 0 =>
            {
                msg(self.model_catalog, CB_SETCURSEL, usize::MAX, 0);
            }
            CBN_CLOSEUP => {
                let row = msg(self.model_catalog, CB_GETCURSEL, 0, 0);
                if self.catalog_drop.take() == Some(true) {
                    if let Some(id) = self.catalog_models.get(row as usize) {
                        put(self.texts[MODEL_FIELD], id);
                        unsafe {
                            SetFocus(self.texts[MODEL_FIELD]);
                        }
                        self.clear_catalog();
                        return;
                    }
                }
                msg(self.model_catalog, CB_SETCURSEL, usize::MAX, 0);
            }
            _ => {}
        }
    }

    fn capture(&mut self) -> Res<()> {
        self.capture_at(self.index)
    }

    fn capture_at(&mut self, selected_list_row: Option<usize>) -> Res<()> {
        match (self.mode, self.index) {
            (Mode::General, _) => {
                let launcher = self.one(0);
                let selection = self.one(1);
                if core::hotkey(&launcher).is_none() || core::hotkey(&selection).is_none() {
                    return Err("快捷键示例：Ctrl+Shift+Space 或 Ctrl+Alt+Q。".into());
                }
                if core::hotkey(&launcher) == core::hotkey(&selection) {
                    return Err("两个快捷键不能相同。".into());
                }
                let side = self.one(2);
                if !["back", "forward", "off"].contains(&side.to_ascii_lowercase().as_str()) {
                    return Err("鼠标侧键只接受 Back、Forward 或 Off。".into());
                }
                let hold = self
                    .one(3)
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (230..=1600).contains(n))
                    .ok_or("长按时间必须在 230–1600 毫秒之间。")?;
                let provider = self.capture_translation_binding()?;
                let lang = self.one(5);
                if lang.is_empty() {
                    return Err("请输入翻译目标语言，例如 zh-CN。".into());
                }
                self.general.launcher_hotkey = launcher;
                self.general.selection_hotkey = selection;
                self.general.mouse_side_button = side;
                self.general.mouse_hold_ms = hold;
                use crate::core::PickTranslationEngine;
                let engine = self.translation_binding.engine();
                let allow_remote = self.checked(8);
                let region = crate::online_translation::region(&self.one(TRANSLATOR_REGION_FIELD))?;
                let key = self.one(TRANSLATOR_KEY_FIELD);
                let remove = self.checked(TRANSLATOR_REMOVE_KEY_FIELD);
                let machine_target =
                    crate::online_translation::credential_target(&self.config_dir)?;
                if remove && !key.is_empty() {
                    return Err("请只选择填写新机翻密钥或移除已保存密钥。".into());
                }
                if !key.is_empty() {
                    credentials::validate(&key)?;
                }
                let authorizes_machine =
                    allow_remote && engine == PickTranslationEngine::OnlineMachine && !remove;
                if authorizes_machine
                    && key.is_empty()
                    && !self.credentials.lookup(&machine_target).map_or_else(
                        || credentials::exists(&machine_target),
                        |staged| staged.is_some(),
                    )
                {
                    return Err("启用在线机翻前，请先填写微软 Translator 的 API 密钥。".into());
                }
                self.general.pick_translation_engine = Some(engine);
                if engine == PickTranslationEngine::Ai {
                    self.general.select_translation_provider(provider);
                }
                self.general.set_remote_auto_translation(
                    allow_remote && engine == PickTranslationEngine::Ai,
                )?;
                self.general.approved_azure_auto_translation_region =
                    authorizes_machine.then(|| region.clone());
                self.general.azure_translator_region = region;
                if remove {
                    self.credentials.remove(machine_target);
                    if engine == PickTranslationEngine::OnlineMachine {
                        self.flag(8, false);
                    }
                } else if !key.is_empty() {
                    self.credentials.set(machine_target, key);
                }
                put(self.texts[TRANSLATOR_KEY_FIELD], "");
                msg(self.texts[TRANSLATOR_KEY_FIELD], EM_EMPTYUNDOBUFFER, 0, 0);
                self.flag(TRANSLATOR_REMOVE_KEY_FIELD, false);
                self.general.target_language = lang;
                self.general.clipboard_fallback = self.checked(6);
                self.general.auto_translate = self.checked(7);
            }
            (Mode::Agents, Some(i)) => {
                self.general.presets[i] = self.read_preset(i)?;
            }
            (Mode::Commands, Some(i)) => {
                // Leave a pristine neighbouring record exactly as loaded. The
                // simple editor can normalize whitespace or rewrite its rules.
                let pristine = self
                    .shortcut_template
                    .as_ref()
                    .is_some_and(|draft| draft.row != i)
                    && selected_list_row.is_some_and(|row| row < self.general.shortcuts.len())
                    && self.plugin_fields_unchanged_at(selected_list_row);
                if !pristine {
                    self.general.shortcuts[i] = self.read_shortcut(i, true)?;
                    if self.shortcut_template.is_some() {
                        // A failed Save can leave a newly staged row visible.
                        self.loaded_plugin_fields = self.plugin_field_values_at(selected_list_row);
                    }
                }
            }
            (Mode::LocalLaunch, Some(i)) => {
                self.general.local_launch = self.local_launch_with_current_edit(i)?;
                self.local_new = false;
            }
            (Mode::Providers, Some(i)) => {
                let v = self.provider_draft();
                if v.id.is_empty() {
                    return Err("连接 ID 不能为空。".into());
                }
                if self
                    .general
                    .providers
                    .iter()
                    .enumerate()
                    .any(|(row, p)| row != i && p.id.to_lowercase() == v.id.to_lowercase())
                {
                    return Err("模型连接 ID 已被使用，请换一个。".into());
                }
                let previous = &self.general.providers[i].id;
                if !previous.eq_ignore_ascii_case(&v.id)
                    && self.general.presets.iter().any(|preset| {
                        preset
                            .provider
                            .as_ref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(&v.id))
                    })
                {
                    return Err("这个 ID 仍被预设引用。请使用其他 ID，再在预设中选择连接。".into());
                }
                v.endpoint()?;
                if v.token_env
                    .as_ref()
                    .is_some_and(|x| !x.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                {
                    return Err("这里应填环境变量名，例如 QINGDOCK_API_KEY，不是密钥。".into());
                }
                let password = get(self.password).trim().to_owned();
                let remove = self.checked(REMOVE_PASSWORD_FIELD);
                if remove && !password.is_empty() {
                    return Err("请只选择填写新密钥或移除已保存密钥。".into());
                }
                if remove || !password.is_empty() {
                    let target = credentials::target(&self.config_dir, &v)?;
                    if remove {
                        self.credentials.remove(target);
                    } else {
                        credentials::validate(&password)?;
                        self.credentials.set(target, password);
                    }
                }
                let prior = self.general.providers[i].clone();
                let mark = self
                    .vision_draft
                    .as_ref()
                    .filter(|(decl, token_env)| {
                        self.checked(PROVIDER_VISION_FIELD)
                            && decl.matches_provider(&v)
                            && token_env.as_deref() == v.token_env.as_deref()
                    })
                    .map(|(decl, _)| decl.clone());
                self.general.stage_vision_connection(&prior, &v, mark)?;
                if prior != v {
                    self.general.revoke_file_body_presets(&prior.id);
                    if !prior.id.eq_ignore_ascii_case(&v.id) {
                        self.general.revoke_file_body_presets(&v.id);
                    }
                }
                self.general.providers[i] = v;
            }
            (Mode::HostProviders, Some(i)) => self.capture_host_provider(i)?,
            _ => {}
        }
        Ok(())
    }

    fn clear_host_translation(&mut self) {
        let engine = self.general.pick_translation_engine();
        self.general.translation_provider.clear();
        self.general.host_translation_provider.clear();
        let _ = self.general.set_remote_auto_translation(false);
        self.general.pick_translation_engine = Some(engine);
        self.translation_binding = TranslationBinding::from_settings(&self.general);
    }

    fn capture_host_provider(&mut self, row: usize) -> Res<()> {
        let entry = HostProvider {
            provider: self.provider_draft(),
            enabled: self.checked(HOST_PROVIDER_ENABLED_FIELD),
        };
        entry.validate()?;
        let entries = self
            .general
            .host_providers
            .as_deref()
            .ok_or("主程序连接已失效。")?;
        let prior = entries.get(row).ok_or("主程序连接已失效。")?;
        if entries.iter().enumerate().any(|(index, old)| {
            index != row && old.provider.id.to_lowercase() == entry.provider.id.to_lowercase()
        }) {
            return Err("主程序连接 ID 已被使用，请换一个。".into());
        }
        let unbind = prior != &entry
            && prior
                .provider
                .id
                .eq_ignore_ascii_case(self.general.translation_provider_id());
        let password = get(self.password).trim().to_owned();
        let remove = self.checked(REMOVE_PASSWORD_FIELD);
        if remove && !password.is_empty() {
            return Err("请只选择填写新密钥或移除已保存密钥。".into());
        }
        if remove || !password.is_empty() {
            let target = credentials::target_in(
                &self.config_dir,
                &entry.provider,
                credentials::Namespace::Host,
            )?;
            if remove {
                self.credentials.remove(target);
            } else {
                if self.catalog_password_target.as_deref() != Some(target.as_str()) {
                    return Err("连接地址或 ID 已改变。请为这个连接重新输入密钥。".into());
                }
                credentials::validate(&password)?;
                self.credentials.set(target, password);
            }
        }
        self.general
            .host_providers
            .as_mut()
            .ok_or("主程序连接已失效。")?[row] = entry;
        if unbind {
            self.clear_host_translation();
        }
        Ok(())
    }

    fn add_item(&mut self) -> Res<()> {
        self.capture()?;
        let leaves_legacy_translation = self.mode == Mode::HostProviders
            && self.general.host_providers.is_none()
            && !self.general.translation_provider.is_empty();
        let n = match self.mode {
            Mode::General | Mode::Appearance | Mode::About => return Ok(()),
            Mode::Agents => {
                let key = unique(
                    "agent",
                    self.general
                        .presets
                        .iter()
                        .map(|x| x.keyword.as_str())
                        .chain(self.general.shortcuts.iter().map(|x| x.keyword.as_str())),
                );
                self.general.presets.push(Preset {
                    history_id: None,
                    name: "新预设".into(),
                    keyword: key,
                    system_prompt: String::new(),
                    provider: None,
                    web_url: None,
                    quick_reply: false,
                    text_dispatch: None,
                });
                self.general.presets.len()
            }
            Mode::Commands => {
                let key = unique(
                    "cmd",
                    self.general
                        .presets
                        .iter()
                        .map(|x| x.keyword.as_str())
                        .chain(self.general.shortcuts.iter().map(|x| x.keyword.as_str())),
                );
                self.general.shortcuts.push(Shortcut {
                    history_id: None,
                    name: "新指令".into(),
                    keyword: key,
                    path: String::new(),
                    args: vec![],
                    use_input: false,
                    confirm: true,
                    matchers: vec![],
                    file_extensions: vec![],
                });
                self.general.shortcuts.len()
            }
            Mode::LocalLaunch => {
                if self.general.local_launch.len() >= MAX_LOCAL_ENTRIES {
                    return Err(format!("最多可添加 {MAX_LOCAL_ENTRIES} 个自定义入口。"));
                }
                // A pending empty editor is purely a UI row. No placeholder
                // name/path is inserted into the valid settings model.
                self.local_new = true;
                self.general.local_launch.len() + 1
            }
            Mode::Providers => {
                let key = unique(
                    "model",
                    self.general.providers.iter().map(|v| v.id.as_str()).chain(
                        self.general
                            .presets
                            .iter()
                            .filter_map(|p| p.provider.as_deref()),
                    ),
                );
                self.general.providers.push(Provider {
                    id: key,
                    url: "http://127.0.0.1:11434/v1/chat/completions".into(),
                    model: "qwen2.5:3b".into(),
                    token_env: None,
                });
                self.general.providers.len()
            }
            Mode::HostProviders => {
                if self.general.host_providers.is_none() {
                    self.legacy_translation_draft = Some((
                        self.general.translation_provider.clone(),
                        self.translation_binding.clone(),
                    ));
                    self.clear_host_translation();
                }
                let entries = self.general.host_providers.get_or_insert_with(Vec::new);
                if entries.len() >= 64 {
                    return Err("主程序最多可保存 64 个 AI 提供商。".into());
                }
                let id = unique(
                    "model",
                    entries.iter().map(|entry| entry.provider.id.as_str()),
                );
                entries.push(HostProvider {
                    provider: Provider {
                        id,
                        url: "http://127.0.0.1:11434/v1/chat/completions".into(),
                        model: "qwen2.5:3b".into(),
                        token_env: None,
                    },
                    enabled: true,
                });
                entries.len()
            }
        };
        self.index = Some(n - 1);
        self.fill();
        if leaves_legacy_translation {
            put(
                self.err,
                "保存主程序连接后，请在「快捷键与翻译」重新选择翻译连接。",
            );
        }
        unsafe {
            SetFocus(self.texts[0]);
        }
        Ok(())
    }
    fn restore_shortcut_fields(&mut self, receipt: ShortcutRestoreReceipt) -> Res<()> {
        if self.area != SettingsArea::Shortcuts
            || self.mode != Mode::Commands
            || !self
                .detached
                .is_some_and(crate::plugin_frame::Identity::accepts_ui)
            || self.index != Some(receipt.row)
            || msg(self.list, LB_GETCOUNT, 0, 0) != self.general.shortcuts.len() as isize
            || composing(self.shortcut_find_edit)
            || composing(self.match_sample)
            || shortcut_restore_receipt(self.h, self.restore_shortcut).as_ref() != Some(&receipt)
        {
            return Ok(());
        }
        let row = receipt.row;
        let Some(baseline) = self
            .shortcut_restore_baseline
            .as_ref()
            .filter(|base| base.row == row)
        else {
            return Ok(());
        };
        let Some(current_record) = self.general.shortcuts.get(row) else {
            return Ok(());
        };
        if baseline.values.len() != receipt.values.len()
            || baseline.values.len() != fields(self.mode).len()
        {
            return Ok(());
        }
        let change = |field: HWND, value: &PluginFieldValue| match value {
            PluginFieldValue::Text(units) => {
                let mut terminated = units.clone();
                terminated.push(0);
                unsafe { SetWindowTextW(field, terminated.as_ptr()) != 0 }
            }
            PluginFieldValue::Choice(choice) => {
                msg(field, BM_SETCHECK, *choice as usize, 0);
                msg(field, BM_GETCHECK, 0, 0) == *choice
            }
        };
        let mut changed = Vec::new();
        for (i, (before, after)) in receipt.values.iter().zip(&baseline.values).enumerate() {
            if before == after {
                continue;
            }
            let field = if fields(self.mode)[i].check {
                self.checks[i]
            } else {
                self.text_at(i)
            };
            changed.push((field, before));
            if !change(field, after) {
                break;
            }
        }
        if self.plugin_field_values().as_ref() != Some(&baseline.values)
            || !self
                .detached
                .is_some_and(crate::plugin_frame::Identity::accepts_ui)
        {
            for (field, before) in changed {
                change(field, before);
            }
            return Err("没有恢复这条指令；请重新选中后再试。".into());
        }

        if changed.is_empty() && current_record == &baseline.record {
            put(self.err, "当前字段与进入本条指令时一致；没有重新读取磁盘。");
            return Ok(());
        }
        // Capture before a failed Save can stage the current row. The
        // original loaded baseline is deliberately separate from that capture.
        self.general.shortcuts[row] = baseline.record.clone();
        self.loaded_plugin_fields = Some(baseline.values.clone());
        if self.match_open {
            self.set_checked_sample(None);
            put(self.match_result, "字段已恢复，点「检查」重新预览。");
        }
        put(self.err, "已恢复进入本条指令时的字段，其他草稿不变。");
        if let Some((field, _)) = changed.first() {
            unsafe {
                SetFocus(*field);
            }
        }
        Ok(())
    }

    fn find_next_shortcut(&mut self) -> Res<()> {
        if self.mode != Mode::Commands
            || unsafe {
                IsWindowVisible(self.shortcut_find_next) == 0
                    || IsWindowEnabled(self.shortcut_find_next) == 0
            }
        {
            return Ok(());
        }
        let Some(current) = self.index.filter(|&row| row < self.general.shortcuts.len()) else {
            return Ok(());
        };
        if composing(self.shortcut_find_edit)
            || edit_length(self.shortcut_find_edit)
                .is_none_or(|length| length > SHORTCUT_FIND_LIMIT)
        {
            return Ok(());
        }
        let needle = get(self.shortcut_find_edit).trim().to_lowercase();
        if needle.is_empty() {
            put(self.err, "请输入名称或关键字。");
            return Ok(());
        }
        let count = self.general.shortcuts.len();
        // Walk the staged records in native list order, wrapping once. The
        // list is never filtered or remapped, even for an unsaved template.
        let target = (current + 1..count).chain(0..=current).find(|&row| {
            let record = &self.general.shortcuts[row];
            record.name.to_lowercase().contains(&needle)
                || record.keyword.to_lowercase().contains(&needle)
        });
        let Some(target) = target else {
            put(self.err, "没有匹配的快捷指令。");
            return Ok(());
        };
        if target != current {
            if !self.plugin_fields_unchanged() {
                return Err("请先保存或恢复当前指令的修改，再查找其他指令。".into());
            }
            if self
                .shortcut_template
                .as_ref()
                .is_some_and(|draft| draft.row == current)
                && self.general.shortcuts[current].keyword.is_empty()
            {
                return Err("先填写新指令的关键字，或取消草稿。".into());
            }
            // Leave every pristine record byte-for-byte intact. Running the
            // normal capture here would normalize an untouched regex or path.
            self.index = Some(target);
            self.fill();
            if msg(self.list, LB_GETCURSEL, 0, 0) != target as isize
                || msg(self.list, LB_GETCOUNT, 0, 0) != count as isize
            {
                self.index = Some(current);
                self.fill();
                return Err("无法定位这条指令，请重试。".into());
            }
        }
        put(
            self.err,
            &format!("已定位列表中的第 {} 条指令。", target + 1),
        );
        Ok(())
    }

    fn add_shortcut_from_template(&mut self) -> Res<()> {
        if self.mode != Mode::Commands
            || self.shortcut_template.is_some()
            || unsafe {
                IsWindowVisible(self.template_shortcut) == 0
                    || IsWindowEnabled(self.template_shortcut) == 0
            }
        {
            return Ok(());
        }
        let Some(source_row) = self.index else {
            return Ok(());
        };
        let Some(source) = self.general.shortcuts.get(source_row) else {
            return Ok(());
        };
        if !self.plugin_fields_unchanged() {
            return Err("请先保存或恢复这条指令的修改，再新建。".into());
        }
        // One native line per argument cannot honestly display a stored embedded newline.
        let projected_args = shortcut_args_text(&source.args);
        let native_units = projected_args.encode_utf16().count()
            + projected_args.bytes().filter(|&b| b == b'\n').count();
        if native_units > EDIT_READ_LIMIT
            || source.path.contains(['\r', '\n', '\0'])
            || !extension_ok(&source.path)
            || source
                .args
                .iter()
                .any(|argument| argument.contains(['\r', '\n', '\0']))
            || self.val(2) != source.path
            || self.val(3) != projected_args
        {
            return Err("无法原样显示这条指令的路径或参数。请用「添加」新建。".into());
        }
        let row = self.general.shortcuts.len();
        let draft = Shortcut {
            history_id: None,
            name: "新指令".into(),
            keyword: String::new(),
            path: source.path.clone(),
            args: source.args.clone(),
            use_input: false,
            confirm: true,
            matchers: vec![],
            file_extensions: vec![],
        };
        let original_keyword = source.keyword.to_lowercase();
        self.general.shortcuts.push(draft);
        self.shortcut_template = Some(ShortcutTemplate {
            row,
            original_keyword,
        });
        self.index = Some(row);
        self.fill();
        if self.val(2) != self.general.shortcuts[row].path || self.val(3) != projected_args {
            self.general.shortcuts.pop();
            self.shortcut_template = None;
            self.index = Some(source_row);
            self.fill();
            return Err("无法原样显示这条指令的路径或参数。请用「添加」新建。".into());
        }
        put(self.err, "已新建草稿。请填写新的关键字，再保存。");
        unsafe {
            SetFocus(self.texts[1]);
        }
        Ok(())
    }

    fn local_launch_with_current_edit(&self, row: usize) -> Res<LocalLaunchEntries> {
        let name = self.one(0);
        let path = self.one(LOCAL_PATH_FIELD);
        let entry = LocalLaunchEntry::from_editor(
            &name,
            Path::new(unquote_windows_path(&path)),
            local_plain_file,
        )
        .map_err(|error| error.to_string())?;
        let mut next = self.general.local_launch.as_slice().to_vec();
        if let Some(old) = next.get_mut(row) {
            *old = entry;
        } else if row == next.len() && self.local_new {
            next.push(entry);
        } else {
            return Err("本地启动入口已失效，请重新选择。".into());
        }
        // Replacing a row must not overwrite another entry with the same path.
        LocalLaunchEntries::new(next).map_err(|error| error.to_string())
    }

    fn remove_local_item(&mut self, i: usize) -> Res<()> {
        if self.local_new && i == self.general.local_launch.len() {
            self.local_new = false;
        } else if let Some(entry) = self.general.local_launch.as_slice().get(i) {
            self.general.local_launch = self
                .general
                .local_launch
                .without(entry.path())
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn modal_owner(&self) -> HWND {
        self.detached.map_or(self.h, |frame| frame.hwnd)
    }

    fn modal_return_is_current(&self) -> bool {
        self.detached
            .is_none_or(crate::plugin_frame::Identity::accepts_ui)
    }

    fn remove_item(&mut self) -> Res<()> {
        let Some(i) = self.index else {
            return Ok(());
        };
        let autosave = self.area == SettingsArea::Host
            && unsafe { GetWindowLongPtrW(self.h, GWLP_USERDATA) == 1 };
        let generation = crate::app::settings_action_generation();
        let prompt = if self.mode == Mode::HostProviders {
            "移除此提供商？生效时会移除它的主程序密钥，并解除使用它的翻译绑定。"
        } else {
            "移除这一项？不会删除本地文件。"
        };
        if !(self.mode == Mode::LocalLaunch && self.local_new)
            && !confirm(self.modal_owner(), prompt)
        {
            return Ok(());
        }
        if !self.modal_return_is_current() {
            return Ok(());
        }
        if autosave
            && (generation != crate::app::settings_action_generation()
                || msg(self.list, LB_GETCURSEL, 0, 0) != i as isize
                || unsafe {
                    IsWindowVisible(self.h) == 0
                        || GetForegroundWindow() != GetAncestor(self.h, GA_ROOT)
                })
        {
            return Err("设置窗口或选中项已改变，未移除。".into());
        }
        match self.mode {
            Mode::General | Mode::Appearance | Mode::About => return Ok(()),
            Mode::LocalLaunch => self.remove_local_item(i)?,
            Mode::Agents => {
                self.general.presets.remove(i);
            }
            Mode::Commands => {
                self.general.shortcuts.remove(i);
                if self
                    .shortcut_template
                    .as_ref()
                    .is_some_and(|draft| draft.row == i)
                {
                    self.shortcut_template = None;
                    put(self.err, "");
                } else if let Some(draft) = &mut self.shortcut_template {
                    draft.row -= usize::from(i < draft.row);
                }
            }
            Mode::Providers => {
                let provider = self.general.providers.remove(i);
                self.general.revoke_vision_connection(&provider.id);
                self.general.revoke_file_body_presets(&provider.id);
                if let Ok(target) = credentials::target(&self.config_dir, &provider) {
                    self.credentials.discard(&target);
                    if self.original_targets.contains(&target) {
                        self.credentials.remove(target);
                    }
                }
            }
            Mode::HostProviders => {
                let entries = self
                    .general
                    .host_providers
                    .as_mut()
                    .ok_or("主程序连接已失效。")?;
                if i >= entries.len() {
                    return Err("主程序连接已失效。".into());
                }
                let entry = entries.remove(i);
                let empty = entries.is_empty();
                if entry
                    .provider
                    .id
                    .eq_ignore_ascii_case(self.general.translation_provider_id())
                {
                    self.clear_host_translation();
                }
                if empty {
                    if let Some((id, binding)) = self.legacy_translation_draft.take() {
                        self.general.host_providers = None;
                        self.general.translation_provider = id;
                        self.translation_binding = binding;
                    }
                }
                if let Ok(target) = credentials::target_in(
                    &self.config_dir,
                    &entry.provider,
                    credentials::Namespace::Host,
                ) {
                    self.credentials.discard(&target);
                }
            }
        }
        self.fill();
        Ok(())
    }

    fn local_picker_context(&self, button: HWND) -> Option<(HWND, usize, String, String)> {
        let row = self.index?;
        if self.area != SettingsArea::Host
            || self.mode != Mode::LocalLaunch
            || self.done
            || button.is_null()
            || msg(self.list, LB_GETCURSEL, 0, 0) != row as isize
        {
            return None;
        }
        let owner = unsafe { GetAncestor(self.h, GA_ROOT) };
        let current = unsafe {
            !owner.is_null()
                && GetForegroundWindow() == owner
                && IsWindowVisible(button) != 0
                && IsWindowEnabled(button) != 0
        };
        current.then(|| (owner, row, self.val(0), self.val(LOCAL_PATH_FIELD)))
    }

    fn choose_local_path(&self, folder: bool) -> Res<()> {
        let button = self.local_path_buttons[usize::from(folder)];
        let Some(context) = self
            .local_picker_context(button)
            .filter(|_| unsafe { GetFocus() == button })
        else {
            return Ok(());
        };
        let picked = pick_local_launch_path(context.0, folder);
        // The native dialog pumps messages. Don't write to a closed editor
        // or an edit/list row that is no longer current when it returns.
        if self.local_picker_context(button).as_ref() != Some(&context)
            || EVENTS.with(|events| {
                events
                    .borrow()
                    .get(&(self.h as usize))
                    .is_some_and(|pending| {
                        pending.iter().any(|event| {
                            matches!(
                                event,
                                Event::Close
                                    | Event::Command(
                                        CAT | CAT_RAIL | LIST | ADD | REMOVE | SAVE | CANCEL,
                                        _
                                    )
                            )
                        })
                    })
            })
        {
            return Ok(());
        }
        self.stage_local_choice(picked?)
    }

    fn stage_local_choice(&self, path: Option<PathBuf>) -> Res<()> {
        let Some(path) = path else {
            return Ok(());
        };
        let selected =
            LocalLaunchEntry::new("本地启动", path).map_err(|error| error.to_string())?;
        if !crate::native::shortcut_files_on_local_drives(&[selected.path().to_path_buf()]) {
            return Err("请选择本地磁盘上的文件或文件夹。".into());
        }
        put(
            self.texts[LOCAL_PATH_FIELD],
            selected.path().to_str().ok_or("无法读取所选本地路径。")?,
        );
        put(self.err, "");
        Ok(())
    }

    fn show_font_preferences(&self) {
        let current = &self.general.interface_font;
        let family = current.family();
        put(
            self.appearance[appearance_slot(FONT_FAMILY)],
            if family.is_empty() {
                SYSTEM_FONT
            } else {
                family
            },
        );
        select_choice(
            self.appearance[appearance_slot(FONT_SIZE)],
            &FONT_SIZES,
            &current.size(),
        );
    }

    fn show_side_trigger(&self) {
        if let Some(index) = SIDE_TRIGGERS
            .iter()
            .position(|(value, _)| self.one(2).eq_ignore_ascii_case(value))
        {
            msg(self.side_trigger, CB_SETCURSEL, index, 0);
        }
    }

    fn font_preference(&self) -> Res<InterfaceFont> {
        let input = get(self.appearance[appearance_slot(FONT_FAMILY)]);
        let family = input.trim();
        let size = current_choice(self.appearance[appearance_slot(FONT_SIZE)], &FONT_SIZES)?;
        let preference = InterfaceFont {
            family: if family == SYSTEM_FONT {
                String::new()
            } else {
                family.to_owned()
            },
            size,
        };
        if preference.family() != preference.family {
            return Err("字体名称最多 31 个 UTF-16 字符，且不能包含控制字符。".into());
        }
        Ok(preference)
    }

    fn stage_local_batch(&mut self, input: Option<crate::host_input::HostInput>) -> Res<()> {
        let paths = input
            .as_ref()
            .and_then(|input| input.as_files())
            .ok_or("无法完整读取拖入的项目。每次最多拖入 32 项。")?;
        if !crate::native::shortcut_files_on_local_drives(paths) {
            return Err("请拖入本地磁盘上的文件或文件夹。".into());
        }
        let entries = paths
            .iter()
            .map(|path| LocalLaunchEntry::from_editor("", path, local_plain_file))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;

        let blank_new = self.local_new
            && self.one(0).trim().is_empty()
            && self.one(LOCAL_PATH_FIELD).trim().is_empty();
        let current = match self.index {
            Some(row) if !blank_new => self.local_launch_with_current_edit(row)?,
            _ => self.general.local_launch.clone(),
        };
        let old_len = current.len();
        let (next, duplicates) = current
            .with_added(entries)
            .map_err(|error| error.to_string())?;
        let added = next.len() - old_len;
        if added != 0 {
            self.general.local_launch = next;
            self.local_new = false;
            self.index = Some(old_len);
            self.fill();
        }
        let status = if added == 0 {
            "这些路径已在本地启动列表中。".to_owned()
        } else if duplicates == 0 {
            format!("已添加 {added} 项到草稿。点「保存」使入口生效。")
        } else {
            format!("已添加 {added} 项到草稿，跳过 {duplicates} 项重复路径。点「保存」使入口生效。")
        };
        put(self.err, &status);
        Ok(())
    }

    fn browse(&self) {
        unsafe {
            let mut b = vec![0u16; 4096];
            let filter = wide("本地程序或脚本 (*.exe;*.ps1;*.cmd;*.bat)\0*.exe;*.ps1;*.cmd;*.bat\0所有文件\0*.*\0");
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = self.modal_owner();
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = b.as_mut_ptr();
            ofn.nMaxFile = b.len() as u32;
            ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            if GetOpenFileNameW(&mut ofn) != 0 && self.modal_return_is_current() {
                put(
                    self.texts[2],
                    &String::from_utf16_lossy(
                        &b[..b.iter().position(|&u| u == 0).unwrap_or(b.len())],
                    ),
                );
            }
        }
    }
    fn author_script(&self) -> Res<()> {
        if self.mode != Mode::Commands || self.index.is_none() {
            return Ok(());
        }
        let path_text = self.one(2);
        let path_text = unquote_windows_path(&path_text);
        let initial_path = Path::new(path_text);
        let is_text_script = initial_path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ps1" | "cmd" | "bat"));
        if is_text_script {
            let draft = Shortcut {
                history_id: None,
                name: String::new(),
                keyword: String::new(),
                path: path_text.to_owned(),
                args: vec![],
                use_input: true,
                confirm: true,
                matchers: vec![],
                file_extensions: vec![],
            };
            if let Ok(found) = crate::native::script_path(&draft, &self.exe_dir, &self.config_dir) {
                return self.open_as_text(&found);
            }
        }
        let Some(path) = self.choose_new_script()? else {
            return Ok(());
        };
        if !path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("ps1"))
        {
            return Err("新脚本请选择 .ps1，程序不会自动执行脚本。".into());
        }
        create_script_template(&path)?;
        put(
            self.texts[2],
            &relative_if_in_config(&path, &self.config_dir).to_string_lossy(),
        );
        put(self.err, "已新建脚本。请编辑后保存；传入文字需勾选。");
        self.open_as_text(&path)
    }
    fn choose_new_script(&self) -> Res<Option<PathBuf>> {
        use std::os::windows::ffi::OsStringExt;
        unsafe {
            let mut name = wide("new-command.ps1");
            name.resize(4096, 0);
            let filter = wide("PowerShell 脚本 (*.ps1)\0*.ps1\0");
            let dir = crate::native::wide_os(self.config_dir.as_os_str())?;
            let ext = wide("ps1");
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = self.modal_owner();
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = name.as_mut_ptr();
            ofn.nMaxFile = name.len() as u32;
            ofn.lpstrInitialDir = dir.as_ptr();
            ofn.lpstrDefExt = ext.as_ptr();
            ofn.Flags = OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            if GetSaveFileNameW(&mut ofn) == 0 || !self.modal_return_is_current() {
                return Ok(None);
            }
            let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
                &name[..n],
            ))))
        }
    }
    fn open_as_text(&self, path: &Path) -> Res<()> {
        let root = std::env::var_os("SystemRoot").ok_or("找不到 Windows 目录。")?;
        // Opening the file in Notepad, never ShellExecute on a script.
        std::process::Command::new(PathBuf::from(root).join("System32/notepad.exe"))
            .arg(path)
            .spawn()
            .map_err(|e| format!("无法打开记事本：{e}"))?;
        Ok(())
    }
    fn committed_category(&self) -> usize {
        Mode::for_area(self.area)
            .iter()
            .position(|mode| *mode == self.mode)
            .unwrap()
    }

    fn change_category(&mut self, index: usize) -> Res<()> {
        let Some(new) = Mode::for_area(self.area).get(index).copied() else {
            return Ok(());
        };
        if new != self.mode {
            if let Err(error) = self.capture() {
                self.select_category(self.committed_category());
                return Err(error);
            }
            self.select_category(index);
            self.mode = new;
            self.index = None;
            put(self.err, "");
            self.fill();
        }
        Ok(())
    }

    fn category_notification(&mut self, code: u16) -> Res<()> {
        let apply = match u32::from(code) {
            CBN_DROPDOWN => {
                self.category_drop = Some(false);
                false
            }
            CBN_SELENDOK if self.category_drop.is_some() => {
                self.category_drop = Some(true);
                false
            }
            CBN_SELENDCANCEL if self.category_drop.is_some() => {
                self.category_drop = Some(false);
                false
            }
            CBN_CLOSEUP => match self.category_drop.take() {
                Some(true) => true,
                Some(false) => {
                    self.select_category(self.committed_category());
                    false
                }
                None => false,
            },
            CBN_SELCHANGE => {
                self.category_drop.is_none() && msg(self.cat, CB_GETDROPPEDSTATE, 0, 0) == 0
            }
            _ => false,
        };
        if apply {
            self.change_category(msg(self.cat, CB_GETCURSEL, 0, 0) as usize)?;
        }
        Ok(())
    }

    fn event(&mut self, e: Event) -> Res<()> {
        if self.match_open
            && self.mode == Mode::Agents
            && match &e {
                Event::Command(MATCH_SAMPLE | 200 | 201 | 203 | PARAGRAPH_EDIT, EDIT_CHANGED)
                | Event::Command(
                    225
                    | 227
                    | 228
                    | PRESET_IMAGE_CHECK
                    | PRESET_FILE_BODY_CHECK
                    | PRESET_PANEL_PNG_CHECK
                    | PRESET_PANEL_JPEG_CHECK
                    | PRESET_PANEL_LARGE_JPEG_CHECK,
                    0,
                ) => true,
                Event::Command(PRESET_PROVIDER | PRESET_TEXT_DISPATCH, n) => {
                    matches!(u32::from(*n), CBN_SELCHANGE | CBN_CLOSEUP)
                }
                _ => false,
            }
        {
            put(self.match_result, "样本或预设已变更，点「检查」。");
        }
        match e {
            Event::Close => self.done = true,
            Event::Resize => self.layout(),
            Event::Command(CAT, code) if !self.rail_mode => self.category_notification(code)?,
            Event::Command(CAT_RAIL, ON_SEL) if self.rail_mode => {
                self.change_category(msg(self.rail, LB_GETCURSEL, 0, 0) as usize)?;
            }
            Event::Command(LIST, ON_SEL) => {
                let n = msg(self.list, LB_GETCURSEL, 0, 0);
                if n >= 0 && self.index != Some(n as usize) {
                    // The native selection has moved, but these controls still display
                    // the old row until capture succeeds and fill loads the new one.
                    if let Err(e) = self.capture_at(Some(n as usize)) {
                        if let Some(i) = self.index {
                            msg(self.list, LB_SETCURSEL, i, 0);
                        }
                        return Err(e);
                    }
                    self.index = Some(n as usize);
                    self.fill();
                }
            }
            Event::Command(TRANSLATION_PROVIDER, code) if self.mode == Mode::General => {
                self.translation_notification(code);
            }
            Event::Command(TRANSLATOR_REGION_EDIT, EDIT_CHANGED) if self.mode == Mode::General => {
                let region = crate::online_translation::region(&self.one(TRANSLATOR_REGION_FIELD));
                if region.as_deref().ok() != Some(self.general.azure_translator_region.as_str())
                    && self.translation_binding.engine()
                        == crate::core::PickTranslationEngine::OnlineMachine
                {
                    self.flag(8, false);
                }
            }
            Event::Command(PRESET_PROVIDER, code) if self.mode == Mode::Agents => {
                let before = self.provider_choices.get(self.provider_index).cloned();
                self.provider_notification(code);
                if before.as_ref() != self.provider_choices.get(self.provider_index) {
                    // Remapping doesn't copy opted-in attachments to a new connection.
                    self.flag(DISPATCH_IMAGE_FIELD, false);
                    self.flag(DISPATCH_FILE_BODY_FIELD, false);
                    self.flag(DISPATCH_PANEL_PNG_FIELD, false);
                    self.flag(DISPATCH_PANEL_JPEG_FIELD, false);
                    self.flag(DISPATCH_PANEL_LARGE_JPEG_FIELD, false);
                }
                if self.index.is_some() {
                    self.refresh_dispatch_controls();
                }
            }
            Event::Command(PRESET_TEXT_DISPATCH, code)
                if self.mode == Mode::Agents && self.index.is_some() =>
            {
                self.dispatch_notification(code);
            }
            Event::Command(PARAGRAPH_EDIT, EDIT_CHANGED)
                if self.mode == Mode::Agents
                    && self.index.is_some()
                    && (core::EXPLORER_DIRECT_FILE_PREVIEW_READY
                        || core::EXPLORER_DIRECT_PNG_PREVIEW_READY
                        || core::EXPLORER_DIRECT_JPEG_PREVIEW_READY)
                    && self.dispatch_index == 2 =>
            {
                self.refresh_dispatch_controls()
            }
            Event::Command(203, EDIT_CHANGED)
            | Event::Command(
                227
                | 228
                | PRESET_IMAGE_CHECK
                | PRESET_FILE_BODY_CHECK
                | PRESET_PANEL_PNG_CHECK
                | PRESET_PANEL_JPEG_CHECK
                | PRESET_PANEL_LARGE_JPEG_CHECK,
                0,
            ) if self.mode == Mode::Agents && self.index.is_some() => {
                self.refresh_dispatch_controls()
            }
            Event::Command(PROVIDER_VISION_CHECK, 0)
                if self.mode == Mode::Providers && self.index.is_some() =>
            {
                self.check_provider_vision()?
            }
            Event::Command(FETCH_MODELS, 0)
                if self.mode.is_provider()
                    && self.catalog_read.is_none()
                    && unsafe { IsWindowVisible(self.fetch_models) } != 0 =>
            {
                if let Err(error) = self.start_catalog() {
                    put(self.catalog_status, &error);
                }
            }
            Event::Command(MODEL_CATALOG, code) if self.mode.is_provider() => {
                self.catalog_notification(code)
            }
            Event::Command(PASSWORD, EDIT_CHANGED) if self.mode.is_provider() => {
                self.clear_catalog();
                self.catalog_password_target = if get(self.password).trim().is_empty() {
                    None
                } else if self.mode == Mode::HostProviders {
                    credentials::target_in(
                        &self.config_dir,
                        &self.provider_draft(),
                        credentials::Namespace::Host,
                    )
                    .ok()
                } else {
                    self.catalog_target().ok().map(|(_, _, target)| target)
                };
            }
            Event::Command(200 | 201, EDIT_CHANGED) if self.mode.is_provider() => {
                self.clear_catalog();
                self.catalog_password_target = None;
                if self.mode == Mode::Providers {
                    self.invalidate_provider_vision_if_changed();
                }
            }
            Event::Command(202 | 204, EDIT_CHANGED) if self.mode.is_provider() => {
                self.clear_catalog();
                if self.mode == Mode::Providers {
                    self.invalidate_provider_vision_if_changed();
                }
            }
            Event::Command(225, 0) if self.mode.is_provider() => self.clear_catalog(),
            Event::Command(ADD, 0) => self.add_item()?,
            Event::Command(RESTORE_WAKE_DEFAULTS, 0) if self.mode == Mode::General => {
                let defaults = Settings::default();
                for (i, value) in [
                    defaults.launcher_hotkey,
                    defaults.selection_hotkey,
                    defaults.mouse_side_button,
                    defaults.mouse_hold_ms.to_string(),
                ]
                .iter()
                .enumerate()
                {
                    put(self.text_at(i), value);
                }
                // Restoring wake controls is not consent to use the clipboard.
                self.flag(6, false);
                self.show_side_trigger();
                msg(
                    self.hold_slider,
                    TBM_SETPOS,
                    1,
                    defaults.mouse_hold_ms as isize,
                );
            }
            Event::HoldSlider { milliseconds, .. } if self.mode == Mode::General => {
                put(self.text_at(3), &milliseconds.to_string());
            }
            Event::Command(TEMPLATE_SHORTCUT, 0) => self.add_shortcut_from_template()?,
            Event::RestoreShortcut(receipt) => self.restore_shortcut_fields(receipt)?,
            Event::ImportShortcuts(seed) => self.start_shortcut_import(seed)?,
            Event::Command(FIND_SHORTCUT, 0) => self.find_next_shortcut()?,
            Event::Command(REMOVE, 0) => self.remove_item()?,
            Event::LocalDrop(input)
                if self.area == SettingsArea::Host
                    && self.mode == Mode::LocalLaunch
                    && !self.done
                    && unsafe { IsWindowVisible(self.h) } != 0 =>
            {
                self.stage_local_batch(input)?
            }
            Event::Command(command @ (PICK_LOCAL_FILE | PICK_LOCAL_FOLDER), 0) => {
                self.choose_local_path(command == PICK_LOCAL_FOLDER)?
            }
            Event::Command(BROWSE, 0) => self.browse(),
            Event::Command(SCRIPT_EDITOR, 0) => self.author_script()?,
            Event::Command(MATCH_TOGGLE, 0) => self.toggle_match_preview(),
            Event::Command(MATCH_CHECK, 0) => self.check_match_preview(),
            Event::Command(MATCH_SAMPLE | 200 | 201 | 204 | 205 | 209, EDIT_CHANGED)
            | Event::Command(226 | 227, 0)
                if self.match_open && self.mode == Mode::Commands =>
            {
                self.set_checked_sample(None);
                put(self.match_result, "样本或规则已变更，点「检查」。");
            }
            Event::Command(SAVE, 0) => {
                if self.mode.is_provider() {
                    self.clear_catalog();
                }
                self.capture()?;
                if self.area == SettingsArea::Host {
                    self.verify_translation_binding_on_save()?;
                }
                if let Some(template) = &self.shortcut_template {
                    let draft = self
                        .general
                        .shortcuts
                        .get(template.row)
                        .ok_or("新指令草稿已失效，请重新新建。")?;
                    valid_keyword(&draft.name, &draft.keyword)?;
                    if draft.keyword.to_lowercase() == template.original_keyword
                        || crate::plugins::shortcut_template_keyword_conflicts(
                            &self.general,
                            template.row,
                        )
                    {
                        return Err("新指令的关键字已被使用，请换一个。".into());
                    }
                }
                let json = serde_json::to_string(&self.general).map_err(|e| e.to_string())?;
                self.general = Settings::parse(&json)?;
                if self.area == SettingsArea::Anywhere {
                    for a in &self.general.presets {
                        if a.web_url.is_none() {
                            let Some(id) = a.provider.as_deref() else {
                                return Err(format!(
                                    "请为预设「{}」选择模型连接，或填写 HTTPS 网页地址。",
                                    a.name
                                ));
                            };
                            let provider = self.general.provider(id).map_err(|_| {
                                format!("预设「{}」的模型连接「{id}」不存在，请重新选择。", a.name)
                            })?;
                            if a.text_dispatch.is_some() && provider.endpoint().is_err() {
                                return Err(format!(
                                    "预设「{}」的使用方式需要有效的 API 连接。",
                                    a.name
                                ));
                            }
                        }
                    }
                    let current_targets = self
                        .general
                        .providers
                        .iter()
                        .filter_map(|p| credentials::target(&self.config_dir, p).ok())
                        .collect();
                    self.credentials
                        .reconcile(&self.original_targets, &current_targets);
                }
                if self.area == SettingsArea::Host {
                    let current_targets = host_credential_targets(&self.config_dir, &self.general);
                    self.credentials
                        .reconcile(&self.original_targets, &current_targets);
                }
                self.done = true;
                self.accept = true;
            }
            Event::Command(CANCEL, 0) => self.done = true,
            _ => {}
        }
        Ok(())
    }
}

fn create_script_template(path: &Path) -> Res<()> {
    use std::path::{Component, Prefix};
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || !path.is_absolute()
    {
        return Err("请选择本地磁盘上的脚本路径。".into());
    }
    let parent = path.parent().ok_or("找不到脚本目录。")?;
    let parent_path = parent.canonicalize().map_err(|e| e.to_string())?;
    if !matches!(parent_path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err("不支持将脚本写到网络共享或设备路径。".into());
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("无法新建脚本（不会覆盖文件）：{e}"))?;
    let template=b"# Text selected or typed in QingDock, passed as data only.\r\n[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\r\n$selection = [Environment]::GetEnvironmentVariable('QINGDOCK_INPUT')\r\nWrite-Output $selection\r\n";
    if let Err(e) = file.write_all(template).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(e.to_string());
    }
    drop(file);
    Ok(())
}
fn relative_if_in_config(path: &Path, dir: &Path) -> PathBuf {
    if let (Ok(p), Ok(d)) = (path.canonicalize(), dir.canonicalize()) {
        if let Ok(rel) = p.strip_prefix(d) {
            return rel.to_owned();
        }
    }
    path.to_owned()
}
// Explorer's "Copy as path" can add one pair of double quotes.
pub(crate) fn local_plain_file(path: &Path) -> bool {
    use std::{fs, os::windows::fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    // Called only for validated drive-absolute paths ending in .exe/.lnk.
    // No contents read, no metadata for mapped network drives, and no
    // deliberate traversal of links, mounted folders or online-only files.
    let Some((drive, rest)) = path.to_str().and_then(|text| text.split_at_checked(3)) else {
        return false;
    };
    if !matches!(unsafe { GetDriveTypeW(wide(drive).as_ptr()) }, 2 | 3) {
        return false;
    }
    let mut current = PathBuf::from(drive);
    let mut parts = rest.split('\\').peekable();
    for _ in 0..96 {
        let Some(part) = parts.next() else {
            return false;
        };
        current.push(part);
        let Ok(metadata) = fs::symlink_metadata(&current) else {
            return false;
        };
        if metadata.file_attributes() & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return false;
        }
        if parts.peek().is_none() {
            return metadata.is_file();
        }
        if !metadata.is_dir() {
            return false;
        }
    }
    false
}

fn local_picker_root() -> Res<[u16; 4]> {
    use windows_sys::Win32::{
        Storage::FileSystem::GetDriveTypeW, System::SystemInformation::GetSystemWindowsDirectoryW,
    };
    let mut system_path = [0; 260];
    let len =
        unsafe { GetSystemWindowsDirectoryW(system_path.as_mut_ptr(), system_path.len() as u32) }
            as usize;
    let root = [system_path[0], system_path[1], system_path[2], 0];
    if !(3..system_path.len()).contains(&len)
        || !u8::try_from(root[0]).is_ok_and(|c| c.is_ascii_alphabetic())
        || root[1..3] != [b':' as u16, b'\\' as u16]
        || unsafe { GetDriveTypeW(root.as_ptr()) } != 3
    {
        return Err("无法确定本地磁盘的起始位置，可以直接粘贴本地路径。".into());
    }
    Ok(root)
}

pub(crate) fn pick_local_launch_path(owner: HWND, folder: bool) -> Res<Option<PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        core::{HRESULT, PCWSTR},
        Win32::{
            Foundation::HWND as ComHwnd,
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
            },
            UI::Shell::{
                FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
                FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_HIDEMRUPLACES,
                FOS_HIDEPINNEDPLACES, FOS_NOCHANGEDIR, FOS_NODEREFERENCELINKS, FOS_PATHMUSTEXIST,
                FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
            },
        },
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }

    let root = local_picker_root()?;
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return Err("无法初始化系统选择器，可以直接粘贴本地路径。".into());
        }
        let _apartment = Apartment;
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| "无法打开系统选择器，可以直接粘贴本地路径。".to_owned())?;
        let mode = if folder {
            FOS_PICKFOLDERS
        } else {
            FOS_FILEMUSTEXIST
        };
        dialog
            .SetOptions(
                mode | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR
                    | FOS_DONTADDTORECENT
                    | FOS_HIDEMRUPLACES
                    | FOS_HIDEPINNEDPLACES
                    | FOS_NODEREFERENCELINKS,
            )
            .map_err(|_| "无法配置系统选择器。".to_owned())?;
        // Do not initialize the dialog from the edit box, the working
        // directory, or the most recently used location (which may be UNC).
        let start: IShellItem = SHCreateItemFromParsingName(PCWSTR(root.as_ptr()), None)
            .map_err(|_| "无法读取本地磁盘的起始位置。".to_owned())?;
        dialog
            .SetFolder(&start)
            .map_err(|_| "无法设置本地磁盘的起始位置。".to_owned())?;
        let title = wide(if folder {
            "选择本地文件夹"
        } else {
            "选择本地程序或文件"
        });
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        match dialog.Show(Some(ComHwnd(owner))) {
            Ok(()) => {}
            Err(error) if error.code() == HRESULT::from_win32(1223) => return Ok(None),
            Err(_) => return Err("系统选择器未能正常完成。".into()),
        }
        let display = dialog
            .GetResult()
            .and_then(|item| item.GetDisplayName(SIGDN_FILESYSPATH))
            .map_err(|_| "无法读取所选路径，请选择本地文件或文件夹。".to_owned())?;
        if display.is_null() {
            return Err("无法读取所选路径。".into());
        }
        let path = OsString::from_wide(PCWSTR(display.0).as_wide());
        CoTaskMemFree(Some(display.0.cast()));
        Ok(Some(PathBuf::from(path)))
    }
}

pub(crate) fn unquote_windows_path(path: &str) -> &str {
    path.strip_prefix('"')
        .and_then(|p| p.strip_suffix('"'))
        .unwrap_or(path)
}

fn compact_match_text(text: &str, limit: usize) -> String {
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut shown: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

fn match_sample_text(sample: HWND) -> Res<(String, bool)> {
    // Unlike other Settings fields, the sample must not turn CRLF into LF.
    let n = unsafe { GetWindowTextLengthW(sample) }.max(0) as usize;
    if n > MATCH_SAMPLE_LIMIT {
        return Err("样本文字超过 512 个 UTF-16 码元。".into());
    }
    let mut units = [0u16; MATCH_SAMPLE_LIMIT + 1];
    let got =
        unsafe { GetWindowTextW(sample, units.as_mut_ptr(), units.len() as i32) }.max(0) as usize;
    if got != n {
        return Err("样本文字已改变，请重新检查。".into());
    }
    let text = String::from_utf16(&units[..got]).map_err(|_| "样本文字含无效的 Unicode。")?;
    Ok((text, got == MATCH_SAMPLE_LIMIT))
}

pub(crate) fn shortcut_payload_json(input: &str) -> String {
    use std::fmt::Write as _;
    let first = input.len() - input.trim_start_matches(' ').len();
    let end = input.trim_end_matches(' ').len();
    let mut encoded = String::with_capacity(input.len() + 2);
    encoded.push('"');
    for (i, c) in input.char_indices() {
        match c {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\r' => encoded.push_str("\\r"),
            '\n' => encoded.push_str("\\n"),
            '\t' => encoded.push_str("\\t"),
            ' ' if i < first || i >= end => encoded.push_str("\\u0020"),
            c if c.is_control()
                || (c != ' ' && c.is_whitespace())
                || matches!(c, '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}') =>
            {
                let mut units = [0; 2];
                for unit in c.encode_utf16(&mut units).iter().copied() {
                    let _ = write!(encoded, "\\u{unit:04x}");
                }
            }
            c => encoded.push(c),
        }
    }
    encoded.push('"');
    encoded
}

fn describe_shortcut_match(input: Option<&str>, opt_in: bool) -> String {
    match input {
        None => "未匹配".into(),
        Some(_) if !opt_in => "匹配，未勾选传入".into(),
        Some("") => "匹配，传入空值（0 字节）".into(),
        Some(input) => format!("匹配，传入 {} 个 UTF-8 字节", input.len()),
    }
}

fn format_shortcut_preview(
    home: Option<&str>,
    panel: Option<&str>,
    opt_in: bool,
    multiline: bool,
    at_limit: bool,
) -> String {
    let home = home.filter(|_| !multiline);
    let home_status = if multiline {
        "多行样本未检查（主页搜索框为单行）".into()
    } else {
        describe_shortcut_match(home, opt_in)
    };
    let mut result = format!(
        "主页：{home_status}\r\n面板：{}",
        describe_shortcut_match(panel, opt_in)
    );
    if at_limit {
        result.push_str("\r\n已到 512 个 UTF-16 码元上限；只检查框内文字。");
    }
    if opt_in {
        let fields = [("主页传入", home), ("面板传入", panel)];
        if fields
            .iter()
            .any(|(_, input)| input.is_some_and(|s| !s.is_empty()))
        {
            result.push_str("\r\n以下为 JSON 转义显示，不会改变实际传入内容。");
            for (name, input) in fields {
                if let Some(text) = input.filter(|s| !s.is_empty()) {
                    result.push_str(&format!("\r\n{name}：\r\n{}", shortcut_payload_json(text)));
                }
            }
        }
    }
    result
}

fn shortcut_args_text(args: &[String]) -> String {
    let mut text = args.join("\n");
    // The terminating empty line makes a last empty argument (including a
    // single empty argument) visible and distinct from no arguments in the draft.
    if args.last().is_some_and(String::is_empty) {
        text.push('\n');
    }
    text
}

fn valid_keyword(name: &str, key: &str) -> Res<()> {
    if name.is_empty() || key.is_empty() || key.chars().any(|c| c.is_whitespace() || c == '>') {
        Err("请填写名称和不含空格的关键字。".into())
    } else {
        Ok(())
    }
}
fn unique<'a>(base: &str, existing: impl Iterator<Item = &'a str>) -> String {
    let occupied = existing
        .map(str::to_ascii_lowercase)
        .collect::<std::collections::HashSet<_>>();
    (1..)
        .map(|i| format!("{base}{i}"))
        .find(|s| !occupied.contains(s))
        .unwrap()
}
fn rule_json(v: &crate::plugins::RuleDef) -> serde_json::Value {
    serde_json::to_value(v).unwrap_or_default()
}
fn has_scope(v: &serde_json::Value) -> bool {
    v.get("Surfaces").is_some_and(|v| !v.is_null())
}
fn basic_regex(v: &serde_json::Value) -> bool {
    v["Kind"] == "Regex" && !has_scope(v)
}
fn basic_url(v: &serde_json::Value) -> bool {
    v["Kind"] == "Url" && !has_scope(v)
}
fn simple(v: &[crate::plugins::RuleDef]) -> (String, String, bool) {
    let values = v.iter().map(rule_json).collect::<Vec<_>>();
    let regex = values.iter().find(|v| basic_regex(v));
    (
        regex.and_then(|v| v["Value"].as_str()).unwrap_or("").into(),
        regex
            .and_then(|v| v["Capture"].as_u64())
            .map(|n| n.to_string())
            .unwrap_or_default(),
        values.iter().any(basic_url),
    )
}
fn merge_simple(
    existing: &[crate::plugins::RuleDef],
    re: &str,
    number: &str,
    url: bool,
) -> Res<Vec<crate::plugins::RuleDef>> {
    use serde_json::json;
    let encode =
        |v| serde_json::from_value::<crate::plugins::RuleDef>(v).map_err(|e| e.to_string());
    let capture = if number.is_empty() {
        None
    } else {
        Some(
            number
                .parse::<usize>()
                .map_err(|_| "捕获组必须是 0 或正整数。")?,
        )
    };
    if !re.is_empty() {
        if re.len() > 1024 {
            return Err("正则最多 1024 字节。".into());
        }
        let r = regex::RegexBuilder::new(re)
            .size_limit(256 * 1024)
            .dfa_size_limit(128 * 1024)
            .build()
            .map_err(|e| format!("正则无效：{e}"))?;
        if r.is_match("") {
            return Err("正则不能匹配空字符串。".into());
        }
        if capture.is_some_and(|i| i >= r.captures_len()) {
            return Err("指定的捕获组不存在。".into());
        }
    } else if capture.is_some() {
        return Err("先填写要提取捕获组的正则。".into());
    }
    let new_regex = || encode(json!({"Kind":"Regex","Value":re,"Capture":capture}));
    let mut output = vec![];
    let mut replaced = false;
    let mut had_url = false;
    for rule in existing {
        let j = rule_json(rule);
        if basic_regex(&j) && !replaced {
            replaced = true;
            if !re.is_empty() {
                output.push(new_regex()?);
            }
        } else if basic_url(&j) {
            if !had_url && url {
                output.push(rule.clone());
            }
            had_url = true;
        } else {
            output.push(rule.clone());
        }
    }
    if !replaced && !re.is_empty() {
        output.push(new_regex()?);
    }
    if !had_url && url {
        output.push(encode(json!({"Kind":"Url"}))?);
    }
    if output.len() > 12 {
        return Err("每条快捷指令最多 12 个匹配规则。".into());
    }
    Ok(output)
}

// Keep an untouched legacy value exact. A new selection, unlike an original
// ID, is bound to the actual model and endpoint the user saw while choosing.
#[derive(Clone, PartialEq, Eq)]
enum TranslationBinding {
    Original(String),
    Online,
    Unbound,
    Model(Provider),
}

impl TranslationBinding {
    fn from_settings(settings: &Settings) -> Self {
        use crate::core::PickTranslationEngine::*;
        match settings.pick_translation_engine() {
            OnlineMachine => Self::Online,
            OfflineMachine => Self::Unbound,
            Ai => Self::Original(settings.translation_provider_id().to_owned()),
        }
    }

    fn engine(&self) -> crate::core::PickTranslationEngine {
        use crate::core::PickTranslationEngine::*;
        match self {
            Self::Online => OnlineMachine,
            Self::Unbound => OfflineMachine,
            Self::Original(_) | Self::Model(_) => Ai,
        }
    }
}

const TRANSLATION_RESELECT: &str = "翻译连接已改变或不再可用。草稿未保存，请刷新并重新选择连接。";

pub(crate) fn host_credential_targets(scope: &Path, settings: &Settings) -> BTreeSet<String> {
    settings
        .host_providers
        .iter()
        .flatten()
        .filter_map(|entry| {
            credentials::target_in(scope, &entry.provider, credentials::Namespace::Host).ok()
        })
        .chain(crate::online_translation::credential_target(scope).ok())
        .collect()
}

pub(crate) fn eligible_translation_provider<'a>(
    providers: &'a [Provider],
    id: &str,
) -> Option<&'a Provider> {
    if id.trim().is_empty() {
        return None;
    }
    let mut found = providers
        .iter()
        .filter(|provider| provider.id.eq_ignore_ascii_case(id));
    let provider = found.next()?;
    (found.next().is_none() && provider.endpoint().is_ok()).then_some(provider)
}

fn translation_display_name(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let might_be_secret = ["sk-", "aiza", "ghp_", "github_pat_", "xox", "bearer "]
        .iter()
        .any(|prefix| lower.starts_with(*prefix));
    (trimmed == value
        && !trimmed.is_empty()
        && trimmed.encode_utf16().count() <= 48
        && !might_be_secret
        && !trimmed.contains("://")
        && !lower.starts_with("www.")
        && trimmed.chars().all(|ch| {
            ch.is_alphanumeric()
                || matches!(ch, ' ' | '.' | '-' | '_' | '/' | ':' | '(' | ')' | '+')
        }))
    .then_some(trimmed)
}

fn translation_choices(
    providers: &[Provider],
    staged: &TranslationBinding,
) -> (Vec<(TranslationBinding, String)>, usize) {
    let mut counts = BTreeMap::<String, usize>::new();
    for provider in providers {
        *counts.entry(provider.id.to_ascii_lowercase()).or_default() += 1;
    }
    let eligible = providers
        .iter()
        .filter(|provider| {
            !provider.id.trim().is_empty()
                && counts.get(&provider.id.to_ascii_lowercase()) == Some(&1)
                && provider.endpoint().is_ok()
        })
        .collect::<Vec<_>>();
    let mut rows = vec![
        (
            TranslationBinding::Online,
            "在线机翻 · Microsoft Translator".into(),
        ),
        (TranslationBinding::Unbound, "离线机翻（英译简中）".into()),
    ];
    let mut selected = match staged {
        TranslationBinding::Online => Some(0),
        TranslationBinding::Unbound => Some(1),
        _ => None,
    };
    for (ordinal, provider) in eligible.iter().copied().enumerate() {
        let selected_model = match staged {
            TranslationBinding::Original(raw) => provider.id.eq_ignore_ascii_case(raw),
            TranslationBinding::Model(model) => model == provider,
            TranslationBinding::Online | TranslationBinding::Unbound => false,
        };
        if selected_model {
            selected = Some(rows.len());
        }
        let locality = if provider.is_local() {
            "本机"
        } else {
            "已配置"
        };
        let model = translation_display_name(&provider.model).unwrap_or("模型");
        let alias = translation_display_name(&provider.id)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("连接 {}", ordinal + 1));
        rows.push((
            TranslationBinding::Model(provider.clone()),
            format!("AI · {locality} · {model}（{alias}）"),
        ));
    }
    // No usable row is silently selected if the old ID is missing, an
    // endpoint is invalid, or a newly chosen same-ID destination has changed.
    let selected = selected.unwrap_or_else(|| {
        let label = match staged {
            TranslationBinding::Original(raw) if raw.is_empty() => "AI 翻译（未绑定模型）",
            TranslationBinding::Original(_) if eligible.is_empty() => {
                "原连接不可用（可到「AI 提供商」配置）"
            }
            TranslationBinding::Original(_) => "原连接不可用（保留原设置）",
            TranslationBinding::Model(_) => "所选连接已改变，请重新选择",
            TranslationBinding::Online | TranslationBinding::Unbound => unreachable!(),
        };
        rows.push((staged.clone(), label.into()));
        rows.len() - 1
    });
    (rows, selected)
}

fn translation_value(staged: &TranslationBinding, providers: &[Provider]) -> Res<String> {
    match staged {
        TranslationBinding::Original(raw) => Ok(raw.clone()),
        TranslationBinding::Online | TranslationBinding::Unbound => Ok(String::new()),
        TranslationBinding::Model(model)
            if eligible_translation_provider(providers, &model.id) == Some(model) =>
        {
            Ok(model.id.clone())
        }
        TranslationBinding::Model(_) => Err(TRANSLATION_RESELECT.into()),
    }
}

#[test]
fn translation_picker_preserves_legacy_and_requires_the_exact_new_destination() {
    let mut settings = Settings::default();
    let local = settings.providers[0].clone();
    let cloud = Provider {
        id: "fixture".into(),
        url: "https://fixture.invalid/private-route".into(),
        model: "daily-model".into(),
        token_env: Some("DO_NOT_DISPLAY_TOKEN_ENV".into()),
    };
    let unusable = Provider {
        id: "invalid".into(),
        url: "http://fixture.invalid/".into(),
        ..cloud.clone()
    };
    settings.providers.extend([cloud.clone(), unusable]);
    let original = TranslationBinding::Original("LoCaL".into());
    let (rows, selected) = translation_choices(&settings.providers, &original);
    assert!(matches!(&rows[selected].0, TranslationBinding::Model(model) if model == &local));
    assert_eq!(
        translation_value(&original, &settings.providers).unwrap(),
        "LoCaL"
    );
    assert_eq!(rows.len(), 4); // Two machine engines and two eligible models.
    let (_, cloud_title) = rows
        .iter()
        .find(|(choice, _)| *choice == TranslationBinding::Model(cloud.clone()))
        .unwrap();
    assert!(cloud_title.contains("daily-model") && cloud_title.contains("fixture"));
    assert!(
        !cloud_title.contains("https:")
            && !cloud_title.contains("private-route")
            && !cloud_title.contains("DO_NOT_DISPLAY_TOKEN_ENV")
    );
    assert!(translation_display_name("https://example.invalid").is_none());
    assert!(translation_display_name("sk-fixture").is_none());

    let missing = TranslationBinding::Original("missing-legacy-id".into());
    let (rows, selected) = translation_choices(&settings.providers, &missing);
    assert!(rows[selected].0 == missing && rows[selected].1.contains("原连接不可用"));
    assert_eq!(
        translation_value(&missing, &settings.providers).unwrap(),
        "missing-legacy-id"
    );
    let (rows, selected) = translation_choices(&settings.providers, &TranslationBinding::Unbound);
    assert!(selected == 1 && rows[selected].0 == TranslationBinding::Unbound);
    assert_eq!(
        translation_value(&rows[selected].0, &settings.providers).unwrap(),
        ""
    );
    let (rows, selected) = translation_choices(
        &settings.providers,
        &TranslationBinding::from_settings(&settings),
    );
    assert!(selected == 0 && rows[selected].0 == TranslationBinding::Online);

    let chosen = TranslationBinding::Model(cloud.clone());
    assert_eq!(
        translation_value(&chosen, &settings.providers).unwrap(),
        "fixture"
    );
    settings.providers[1].url = "https://fixture.invalid/different".into();
    let (rows, selected) = translation_choices(&settings.providers, &chosen);
    assert!(rows[selected].0 == chosen && rows[selected].1.contains("所选连接已改变"));
    assert!(translation_value(&chosen, &settings.providers).is_err());

    settings.providers.push(Provider {
        id: "LOCAL".into(),
        ..local.clone()
    });
    assert!(eligible_translation_provider(&settings.providers, "local").is_none());
}

fn select_choice<T: PartialEq>(h: HWND, options: &[(T, &str)], value: &T) {
    let index = options
        .iter()
        .position(|(choice, _)| choice == value)
        .unwrap_or(0);
    msg(h, CB_SETCURSEL, index, 0);
}

fn current_choice<T: Clone>(h: HWND, options: &[(T, &str)]) -> Res<T> {
    let index = msg(h, CB_GETCURSEL, 0, 0);
    options
        .get(index as usize)
        .map(|(value, _)| value.clone())
        .ok_or_else(|| "请选择有效的外观与搜索选项。".into())
}

// This is also used for the password Edit, without retrieving its text.
fn edit_length(h: HWND) -> Option<usize> {
    unsafe {
        if IsWindow(h) == 0 {
            return None;
        }
        SetLastError(0);
        let len = GetWindowTextLengthW(h);
        if len == 0 && GetLastError() != 0 {
            return None;
        }
        usize::try_from(len).ok()
    }
}

fn composing(h: HWND) -> bool {
    unsafe {
        let ctx = ImmGetContext(h);
        if ctx.is_null() {
            return false;
        }
        let yes = ImmGetCompositionStringW(ctx, GCS_COMPSTR, null_mut(), 0) > 0;
        ImmReleaseContext(h, ctx);
        yes
    }
}
// Standard Win32 Edit controls don't consistently implement Select All. Keep
// this shared by the launcher and settings rather than registering a hotkey.
pub(crate) fn select_all_edit(m: &MSG, field: HWND) -> bool {
    if !is_select_all_message(m, field) || unsafe { GetFocus() } != field {
        return false;
    }
    let down = |vk| unsafe { GetKeyState(vk as i32) < 0 };
    let ctrl_only =
        down(VK_CONTROL) && ![VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(down);
    select_all_if_ready(m, field, ctrl_only, composing)
}

fn is_select_all_message(m: &MSG, field: HWND) -> bool {
    !field.is_null() && m.hwnd == field && m.message == WM_KEYDOWN && m.wParam == b'A' as usize
}

fn select_all_if_ready(
    m: &MSG,
    field: HWND,
    ctrl_only: bool,
    is_composing: impl FnOnce(HWND) -> bool,
) -> bool {
    if !ctrl_only || !is_select_all_message(m, field) || is_composing(field) {
        return false;
    }
    msg(field, EM_SETSEL, 0, -1);
    true
}

// Smoke uses an actual Edit buffer, but supplies modifier and IME state to
// avoid sending input to the desktop or depending on the runner's active IME.
pub(crate) fn exercise_select_all(field: HWND) -> bool {
    let length = unsafe { GetWindowTextLengthW(field) };
    if length <= 1 {
        return false;
    }
    let selected = || {
        let mut start = 0u32;
        let mut end = 0u32;
        msg(
            field,
            EM_GETSEL,
            (&mut start as *mut u32) as usize,
            (&mut end as *mut u32) as isize,
        );
        (start, end)
    };
    msg(field, EM_SETSEL, 1, 1);
    let event = MSG {
        hwnd: field,
        message: WM_KEYDOWN,
        wParam: b'A' as usize,
        ..unsafe { std::mem::zeroed() }
    };
    !select_all_if_ready(&event, field, false, |_| false)
        && !select_all_if_ready(&event, field, true, |_| true)
        && selected() == (1, 1)
        && select_all_if_ready(&event, field, true, |_| false)
        && selected() == (0, length as u32)
}

/// Settings is a child surface of the launcher. The launcher remains enabled
/// and its one message pump keeps processing tray and registered hotkeys.
pub struct Panel {
    editor: Editor,
    last_focus: Cell<HWND>,
    revealed_focus: HWND,
    appearance_drop: [Option<bool>; APPEARANCE_FIELDS],
    pristine_when_parked: bool,
    host_dirty: bool,
    font_dirty: bool,
}

pub(crate) use hotkey_recorder::{
    expired_hotkey, leave_host as leave_hotkey_recorder, recorder_drain, suppress_unrouted_hotkey,
    RECORDER_DRAIN,
};

pub enum Outcome {
    Appearance(AppearanceChange),
    Cancel,
    OpenPlugins,
    Back,
    Save(SettingsDraft),
    Autosave(SettingsDraft),
    TestSideTrigger,
    Trial(ShortcutTrial),
}

#[derive(PartialEq, Eq)]
pub(crate) struct ShortcutTrial {
    editor: HWND,
    row: usize,
    sample: String,
    pub(crate) draft: Shortcut,
    pub(crate) surface: Surface,
    pub(crate) input: String,
}

impl Panel {
    pub fn open(parent: HWND, current: &Settings, config_dir: &Path, exe_dir: &Path) -> Res<Self> {
        Self::open_area(parent, current, config_dir, exe_dir, SettingsArea::Host)
    }

    pub(crate) fn open_area(
        parent: HWND,
        current: &Settings,
        config_dir: &Path,
        exe_dir: &Path,
        area: SettingsArea,
    ) -> Res<Self> {
        Self::open_area_at(parent, current, config_dir, exe_dir, area, true)
    }

    pub(crate) fn open_area_hidden(
        parent: HWND,
        current: &Settings,
        config_dir: &Path,
        exe_dir: &Path,
        area: SettingsArea,
    ) -> Res<Self> {
        Self::open_area_at(parent, current, config_dir, exe_dir, area, false)
    }

    fn open_area_at(
        parent: HWND,
        current: &Settings,
        config_dir: &Path,
        exe_dir: &Path,
        area: SettingsArea,
        visible: bool,
    ) -> Res<Self> {
        let editor = unsafe { Editor::create(parent, current, config_dir, exe_dir, area) }?;
        let mut panel = Self {
            last_focus: Cell::new(editor.category()),
            revealed_focus: null_mut(),
            appearance_drop: [None; APPEARANCE_FIELDS],
            pristine_when_parked: false,
            host_dirty: false,
            font_dirty: false,
            editor,
        };
        let mut bounds: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            GetClientRect(parent, &mut bounds);
        }
        panel.position(0, 0, bounds.right, bounds.bottom, visible);
        Ok(panel)
    }

    pub fn hwnd(&self) -> HWND {
        self.editor.h
    }

    pub(crate) fn enable_host_autosave(&self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd(), GWLP_USERDATA, 1);
        }
        show(self.editor.save, false);
        show(self.editor.cancel, false);
        put(self.editor.err, "自动保存");
    }

    fn host_autosaves(&self) -> bool {
        unsafe { GetWindowLongPtrW(self.hwnd(), GWLP_USERDATA) == 1 }
    }

    pub(crate) fn has_pending_host_changes(&self) -> bool {
        self.host_dirty || self.font_dirty
    }

    pub(crate) fn pending_font_edit(&self) -> Res<Option<AppearanceChange>> {
        if self.font_dirty {
            self.editor
                .font_preference()
                .map(AppearanceChange::Font)
                .map(Some)
        } else {
            Ok(None)
        }
    }

    pub(crate) fn pending_host_autosave(&mut self) -> Res<Option<SettingsDraft>> {
        if !self.host_dirty {
            return Ok(None);
        }
        let e = &mut self.editor;
        e.capture()?;
        e.verify_translation_binding_on_save()?;
        let targets = host_credential_targets(&e.config_dir, &e.general);
        e.credentials.reconcile(&e.original_targets, &targets);
        Ok(Some(SettingsDraft {
            settings: e.general.clone(),
            credentials: e.credentials.clone(),
        }))
    }

    pub(crate) fn host_saved(&mut self, current: &Settings) {
        self.host_dirty = false;
        let e = &mut self.editor;
        e.general.clone_from(current);
        e.original_targets = host_credential_targets(&e.config_dir, current);
        e.credentials = Changes::default();
        e.legacy_translation_draft = None;
        if e.mode == Mode::General {
            msg(e.hold_slider, TBM_SETPOS, 1, current.mouse_hold_ms as isize);
            put(e.hint, e.mode.hint());
        }
        if matches!(e.mode, Mode::HostProviders | Mode::LocalLaunch) {
            let top = msg(e.list, LB_GETTOPINDEX, 0, 0).max(0) as usize;
            let pending_selection = msg(e.list, LB_GETCURSEL, 0, 0);
            e.fill();
            if (0..msg(e.list, LB_GETCOUNT, 0, 0)).contains(&pending_selection) {
                msg(e.list, LB_SETCURSEL, pending_selection as usize, 0);
            }
            msg(e.list, LB_SETTOPINDEX, top, 0);
        }
        put(e.err, "已自动保存");
    }

    pub(crate) fn area(&self) -> SettingsArea {
        self.editor.area
    }

    pub(crate) fn select_initial_shortcut(&mut self, row: usize, shortcut: &Shortcut) -> bool {
        if self.area() != SettingsArea::Shortcuts
            || self.editor.mode != Mode::Commands
            || self.editor.general.shortcuts.get(row) != Some(shortcut)
        {
            return false;
        }
        // Only called on a fresh editor, never on an existing draft.
        self.editor.index = Some(row);
        self.editor.fill();
        self.last_focus.set(self.editor.text_at(0));
        self.shortcut_selected(row, shortcut)
    }

    pub(crate) fn shortcut_selected(&self, row: usize, shortcut: &Shortcut) -> bool {
        self.editor.index == Some(row)
            && msg(self.editor.list, LB_GETCOUNT, 0, 0)
                == self.editor.general.shortcuts.len() as isize
            && msg(self.editor.list, LB_GETCURSEL, 0, 0) == row as isize
            && self.editor.general.shortcuts.get(row) == Some(shortcut)
    }

    pub(crate) fn resume(&mut self, current: &Settings) {
        let refresh_translation = self.area() == SettingsArea::Host
            && self.editor.mode == Mode::General
            && self.editor.general.providers != current.providers;
        let refresh_panel_layout = self.area() == SettingsArea::Host
            && self.editor.general.panel_grid != current.panel_grid;
        let refresh_font = self.editor.general.interface_font != current.interface_font;
        self.editor.general = self.area().merge(current, &self.editor.general);
        self.editor.applied_theme = current.ui_theme;
        if refresh_translation {
            self.editor.fill_translation_picker();
        }
        if refresh_panel_layout {
            // Pick can save its own layout while this editor is parked.
            self.appearance_drop[appearance_slot(LIVE_PANEL_LAYOUT)] = None;
            self.set_appearance(AppearanceChange::PanelGrid(current.panel_grid));
        }
        if refresh_font {
            self.editor.font_height = 0;
            self.set_appearance(AppearanceChange::Font(current.interface_font.clone()));
            self.editor.layout();
        }
    }

    pub(crate) fn abandon_catalog(&mut self) {
        if self.editor.catalog_read.is_some() || !self.editor.catalog_models.is_empty() {
            self.editor.clear_catalog();
        }
    }

    pub(crate) fn shortcut_draft_unchanged(&self, baseline: &[Shortcut]) -> bool {
        self.area() == SettingsArea::Shortcuts
            && self.editor.general.shortcuts == baseline
            && self.editor.plugin_fields_unchanged()
    }

    pub(crate) fn shortcut_trial_is_current(&self, trial: &ShortcutTrial) -> bool {
        let pending = EVENTS.with(|events| {
            events
                .borrow()
                .get(&(self.hwnd() as usize))
                .is_some_and(|events| {
                    events.iter().any(|event| match event {
                        Event::Resize => false,
                        Event::Command(id, code) => {
                            *code == EDIT_CHANGED || *code == 0 || (*id == LIST && *code == ON_SEL)
                        }
                        _ => true,
                    })
                })
        });
        !pending
            && self.editor.modal_return_is_current()
            && self
                .editor
                .shortcut_trial(trial.surface)
                .is_ok_and(|current| &current == trial)
    }

    pub(crate) fn anywhere_draft_unchanged(
        &self,
        providers: &[Provider],
        presets: &[Preset],
        vision_connections: &[VisionConnection],
    ) -> bool {
        self.area() == SettingsArea::Anywhere
            && self.editor.general.providers == providers
            && self.editor.general.presets == presets
            && self.editor.general.vision_connections == vision_connections
            && self.editor.credentials.is_empty()
            && self.editor.plugin_fields_unchanged()
    }

    pub(crate) fn commit_anywhere(&mut self, current: &Settings) {
        // After a durable Save, use repaired preset IDs and the new target
        // set. A reused editor must not replay a previous secret mutation.
        self.editor.general = current.clone();
        self.editor.credentials = Changes::default();
        self.editor.original_targets = current
            .providers
            .iter()
            .filter_map(|provider| credentials::target(&self.editor.config_dir, provider).ok())
            .collect();
        put(self.editor.password, "");
        self.editor.fill();
        self.show_error("已保存 AI Anywhere 设置。");
    }

    pub(crate) fn commit_shortcuts(&mut self, current: &Settings) {
        // Publish the repaired identities from disk, not the pre-Save draft.
        self.editor.general = current.clone();
        self.editor.shortcut_template = None;
        self.editor.fill();
        self.show_error("已保存快捷指令。");
    }

    pub(crate) fn discard_detached_events(&self) {
        shortcut_transfer::stop_pending(self.hwnd());
        EVENTS.with(|events| events.borrow_mut().remove(&(self.hwnd() as usize)));
        let row = self.editor.index.map_or(usize::MAX, |row| row);
        let current = msg(self.editor.list, LB_GETCURSEL, 0, 0);
        if current != row as isize {
            msg(self.editor.list, LB_SETCURSEL, row, 0);
        }
    }

    fn detached_focus_bookmark(&self) -> HWND {
        DETACHED_EDITOR_FOCUS.with(|states| {
            states
                .borrow()
                .get(&(self.hwnd() as usize))
                .map_or(null_mut(), |state| state.child)
        })
    }

    pub(crate) fn hold_detached_focus(&self) {
        DETACHED_EDITOR_FOCUS.with(|states| {
            if let Some(state) = states.borrow_mut().get_mut(&(self.hwnd() as usize)) {
                state.parking = true;
            }
        });
    }

    pub(crate) fn restore_detached_focus(&self) -> bool {
        let mut restored = null_mut();
        if self
            .editor
            .detached
            .is_some_and(crate::plugin_frame::Identity::accepts_ui)
        {
            let saved = self.detached_focus_bookmark();
            let field = if self.owns(saved)
                && unsafe { IsWindowVisible(saved) != 0 && IsWindowEnabled(saved) != 0 }
            {
                saved
            } else {
                self.remembered_focus()
            };
            if unsafe { IsWindowVisible(field) != 0 && IsWindowEnabled(field) != 0 } {
                if unsafe { GetFocus() } != field {
                    unsafe {
                        SetFocus(field);
                    }
                }
                if unsafe { GetFocus() } == field {
                    restored = field;
                }
            }
        }
        DETACHED_EDITOR_FOCUS.with(|states| {
            if let Some(state) = states.borrow_mut().get_mut(&(self.hwnd() as usize)) {
                state.parking = false;
                if !restored.is_null() {
                    state.child = restored;
                }
            }
        });
        !restored.is_null()
    }

    pub(crate) fn detached_focus_fixture(&self, field: HWND) -> (bool, &'static str) {
        let focus = unsafe { GetFocus() };
        let role = if focus == field {
            "field"
        } else if focus == self.editor.category() {
            "category"
        } else if focus == self.editor.list {
            "list"
        } else if self.owns(focus) {
            "editor_other"
        } else if self
            .editor
            .detached
            .is_some_and(|frame| frame.hwnd == focus)
        {
            "frame"
        } else {
            "outside"
        };
        (self.detached_focus_bookmark() == field, role)
    }

    pub(crate) fn pristine_when_parked(&self) -> bool {
        self.pristine_when_parked
    }

    pub(crate) fn park(&mut self, current: &Settings) {
        hotkey_recorder::leave_panel(self.hwnd());
        let editor = &mut self.editor;
        editor.local_drop.take();
        if !editor.dispatch_picker.is_null()
            && (editor.dispatch_drop.take().is_some()
                || msg(editor.dispatch_picker, CB_GETDROPPEDSTATE, 0, 0) != 0)
        {
            // A half-open native popup has not committed a new option.
            msg(editor.dispatch_picker, CB_SHOWDROPDOWN, 0, 0);
            msg(
                editor.dispatch_picker,
                CB_SETCURSEL,
                editor.dispatch_index,
                0,
            );
        }
        self.pristine_when_parked = self.editor.pristine_plugin(current);
        shortcut_transfer::record_enter(self.hwnd(), None);
        self.editor.cancel_shortcut_import();
        self.abandon_catalog();
        show(self.hwnd(), false);
        EVENTS.with(|events| events.borrow_mut().remove(&(self.hwnd() as usize)));
    }

    /// Coordinates and sizes are parent-client pixels (already DPI scaled).
    pub fn set_bounds(&mut self, x: i32, y: i32, width: i32, height: i32) {
        self.position(x, y, width, height, true);
    }

    fn position(&mut self, x: i32, y: i32, width: i32, height: i32, visible: bool) {
        unsafe {
            SetWindowPos(
                self.hwnd(),
                HWND_TOP,
                x,
                y,
                width.max(1),
                height.max(1),
                SWP_NOACTIVATE | if visible { SWP_SHOWWINDOW } else { 0 },
            );
        }
        self.editor.layout();
    }

    fn owns(&self, h: HWND) -> bool {
        !h.is_null() && (h == self.hwnd() || unsafe { IsChild(self.hwnd(), h) } != 0)
    }

    pub fn owns_message(&self, message: &MSG) -> bool {
        self.owns(message.hwnd)
    }

    fn remembered_focus(&self) -> HWND {
        let previous = self.last_focus.get();
        if self.owns(previous)
            && unsafe { IsWindowVisible(previous) != 0 && IsWindowEnabled(previous) != 0 }
        {
            previous
        } else {
            self.editor.category()
        }
    }

    pub fn focus(&self) {
        unsafe {
            let active = GetFocus();
            if active != self.hwnd() && self.owns(active) {
                self.last_focus.set(active);
                return;
            }
            SetFocus(self.remembered_focus());
        }
    }

    pub(crate) fn section_name(&self) -> &'static str {
        self.editor.mode.label()
    }

    /// Locate a host setting using the same labels as the visible form.
    pub(crate) fn find_host_setting(&self, query: &str) -> Res<HostSettingLocation> {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Err("请输入设置项名称。".into());
        }
        let static_target = match query.as_str() {
            "唤出与快捷键" | "唤出" | "hotkeys" => Some((Mode::General, None)),
            "侧键" => Some((Mode::General, Some(2))),
            "字体" => Some((Mode::Appearance, Some(appearance_slot(FONT_FAMILY)))),
            "关于轻坞" | "about" => Some((Mode::About, None)),
            _ => {
                let modes = Mode::for_area(SettingsArea::Host);
                modes
                    .iter()
                    .find(|&&mode| mode.label().to_ascii_lowercase() == query)
                    .map(|&mode| (mode, None))
                    .or_else(|| {
                        modes.iter().find_map(|&mode| {
                            fields(mode)
                                .iter()
                                .position(|field| field.name.to_ascii_lowercase().contains(&query))
                                .map(|index| (mode, Some(index)))
                        })
                    })
                    .or_else(|| {
                        modes
                            .iter()
                            .find(|&&mode| mode.label().to_ascii_lowercase().contains(&query))
                            .map(|&mode| (mode, None))
                    })
            }
        };
        if let Some((mode, field)) = static_target {
            return Ok(HostSettingLocation {
                mode,
                field,
                row: None,
            });
        }
        let provider = self
            .editor
            .general
            .host_providers
            .iter()
            .flatten()
            .enumerate()
            .filter_map(|(row, item)| {
                let id = item.provider.id.to_ascii_lowercase();
                let model = item.provider.model.to_ascii_lowercase();
                (id.contains(&query) || model.contains(&query))
                    .then_some((id != query && model != query, row))
            })
            .min();
        provider
            .map(|(_, row)| HostSettingLocation {
                mode: Mode::HostProviders,
                field: Some(0),
                row: Some(row),
            })
            .ok_or_else(|| "没有找到此设置项。".into())
    }

    pub(crate) fn locate_host_setting(&mut self, location: HostSettingLocation) -> Res<()> {
        let HostSettingLocation { mode, field, row } = location;
        let e = &mut self.editor;
        let index = Mode::for_area(SettingsArea::Host)
            .iter()
            .position(|&item| item == mode)
            .ok_or("这一页不属于主程序设置。")?;
        e.change_category(index)?;
        if let Some(row) = row.filter(|&row| e.index != Some(row)) {
            e.capture_at(Some(row))?;
            e.index = Some(row);
            e.fill();
        }
        let target = field.map(|i| match mode {
            Mode::Appearance => e.appearance[i],
            Mode::General if i == TRANSLATION_PROVIDER_FIELD => e.translation_picker,
            Mode::General if i == 2 => e.side_trigger,
            Mode::HostProviders if i == PASSWORD_FIELD => e.password,
            _ if fields(mode)[i].check => e.checks[i],
            _ => e.text_at(i),
        });
        let focus = target
            .filter(|&control| unsafe {
                !control.is_null() && IsWindowVisible(control) != 0 && IsWindowEnabled(control) != 0
            })
            .unwrap_or_else(|| e.category());
        put(e.err, "");
        unsafe {
            SetFocus(focus);
            make_field_visible(e.h, focus);
        }
        self.last_focus.set(focus);
        Ok(())
    }

    pub(crate) fn recorder_fixture_controls(&self) -> Option<[(HWND, HWND); 2]> {
        (self.editor.area == SettingsArea::Host && self.editor.mode == Mode::General)
            .then(|| std::array::from_fn(|i| (self.editor.record_keys[i], self.editor.texts[i])))
    }

    pub(crate) fn restore_recorder_field_fixture(&mut self, slot: usize, value: &str) {
        put(self.editor.texts[slot], value);
        self.host_dirty = false;
    }

    pub(crate) fn recording_hotkey(&self, host: HWND) -> bool {
        self.editor.area == SettingsArea::Host
            && self.editor.mode == Mode::General
            && hotkey_recorder::armed_in(&self.editor, host)
    }

    pub(crate) fn record_hotkey(
        &self,
        host: HWND,
        message: &MSG,
        bindings: &crate::hotkeys::Hotkeys,
    ) -> bool {
        self.editor.area == SettingsArea::Host
            && self.editor.mode == Mode::General
            && hotkey_recorder::input(&self.editor, host, message, bindings)
    }

    pub fn preprocess(&self, message: &MSG) -> bool {
        let focus = unsafe { GetFocus() };
        if focus != self.hwnd() && self.owns(focus) {
            self.last_focus.set(focus);
        }
        if !self.owns_message(message) {
            return false;
        }
        let e = &self.editor;
        if !e.import_shortcut.is_null()
            && message.hwnd == e.import_shortcut
            && focus == message.hwnd
            && matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            && message.wParam == VK_RETURN as usize
        {
            let plain = unsafe {
                [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
                    .into_iter()
                    .all(|key| GetKeyState(key as i32) >= 0)
            };
            if message.message == WM_KEYDOWN {
                if message.lParam & (1 << 30) == 0 {
                    shortcut_transfer::record_enter(
                        e.h,
                        if plain {
                            shortcut_transfer::activation(e.h, e.import_shortcut)
                        } else {
                            None
                        },
                    );
                }
            } else if let Some(pressed) = shortcut_transfer::take_enter(e.h) {
                if plain
                    && message.lParam & (3 << 30) == 3 << 30
                    && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
                    && shortcut_transfer::activation(e.h, e.import_shortcut) == Some(pressed)
                {
                    msg(focus, BM_CLICK, 0, 0);
                }
            }
            return true;
        }
        if e.mode == Mode::Commands
            && focus == message.hwnd
            && [e.shortcut_find_edit, e.shortcut_find_next].contains(&focus)
            && message.message == WM_KEYDOWN
            && message.wParam == VK_RETURN as usize
            && unsafe {
                GetKeyState(VK_CONTROL as i32) >= 0
                    && GetKeyState(VK_SHIFT as i32) >= 0
                    && GetKeyState(VK_MENU as i32) >= 0
                    && GetKeyState(VK_LWIN as i32) >= 0
                    && GetKeyState(VK_RWIN as i32) >= 0
            }
        {
            if composing(e.shortcut_find_edit) {
                return false;
            }
            if message.lParam & (1 << 30) == 0 {
                let owner = self.hwnd() as usize;
                EVENTS.with(|queue| {
                    queue
                        .borrow_mut()
                        .entry(owner)
                        .or_default()
                        .push_back(Event::Command(FIND_SHORTCUT, 0))
                });
            }
            return true;
        }
        if !e.restore_shortcut.is_null()
            && focus == e.restore_shortcut
            && focus == message.hwnd
            && message.message == WM_KEYDOWN
            && message.wParam == VK_RETURN as usize
        {
            if message.lParam & (1 << 30) == 0
                && unsafe {
                    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
                        .into_iter()
                        .all(|key| GetKeyState(key as i32) >= 0)
                }
            {
                msg(focus, BM_CLICK, 0, 0);
            }
            return true;
        }
        if !focus.is_null()
            && focus == message.hwnd
            && ([e.plugins, e.fetch_models]
                .into_iter()
                .chain(e.trial_buttons)
                .any(|h| h == focus)
                || (e.mode == Mode::General
                    && (focus == e.restore_wake
                        || focus == e.test_side
                        || e.hotkey_presets.contains(&focus)))
                || (e.mode == Mode::LocalLaunch && e.local_path_buttons.contains(&focus))
                || (e.mode == Mode::Appearance && e.font_actions.contains(&focus)))
            && message.message == WM_KEYDOWN
            && message.wParam == VK_RETURN as usize
        {
            if message.lParam & (1 << 30) == 0 {
                msg(focus, BM_CLICK, 0, 0);
            }
            return true;
        }
        if e.match_open
            && focus == e.match_sample
            && message.hwnd == e.match_sample
            && message.message == WM_KEYDOWN
            && message.wParam == VK_RETURN as usize
            && unsafe {
                GetKeyState(VK_CONTROL as i32) < 0
                    && GetKeyState(VK_SHIFT as i32) >= 0
                    && GetKeyState(VK_MENU as i32) >= 0
                    && GetKeyState(VK_LWIN as i32) >= 0
                    && GetKeyState(VK_RWIN as i32) >= 0
            }
        {
            if composing(e.match_sample) {
                return false;
            }
            if message.lParam & (1 << 30) == 0 {
                msg(e.match_check, BM_CLICK, 0, 0);
            }
            return true;
        }
        if message.message == WM_KEYDOWN
            && matches!(message.wParam as u16, VK_ESCAPE | VK_RETURN)
            && [
                e.cat,
                e.translation_picker,
                e.provider_picker,
                e.model_catalog,
                e.dispatch_picker,
                e.side_trigger,
            ]
            .into_iter()
            .chain(e.appearance)
            .filter(|h| !h.is_null())
            .any(|h| msg(h, CB_GETDROPPEDSTATE, 0, 0) != 0)
        {
            // Let the native drop-down accept or cancel the selection.
            return false;
        }
        if message.message == WM_KEYDOWN && message.wParam == VK_ESCAPE as usize {
            if composing(message.hwnd) {
                return false;
            }
            if message.lParam & (1 << 30) == 0 {
                EVENTS.with(|v| {
                    v.borrow_mut()
                        .entry(self.hwnd() as usize)
                        .or_default()
                        .push_back(Event::Close)
                });
            }
            return true;
        }
        let is_editor = e.texts.contains(&message.hwnd)
            || e.paragraphs.contains(&message.hwnd)
            || [
                e.password,
                e.match_sample,
                e.match_result,
                e.shortcut_find_edit,
            ]
            .contains(&message.hwnd);
        if self.host_autosaves()
            && is_editor
            && focus == message.hwnd
            && message.message == WM_KEYDOWN
            && message.wParam == VK_RETURN as usize
            && !composing(message.hwnd)
        {
            if message.lParam & (1 << 30) == 0 {
                EVENTS.with(|events| {
                    events
                        .borrow_mut()
                        .entry(e.h as usize)
                        .or_default()
                        .push_back(Event::CommitHostEdit)
                });
            }
            return true;
        }
        if is_editor && select_all_edit(message, message.hwnd) {
            return true;
        }
        unsafe { IsDialogMessageW(self.hwnd(), message) != 0 }
    }

    /// System broadcasts update brushes only. Rebuilding the settings editor
    /// here would discard pending inputs or move focus while someone types.
    pub fn refresh_theme(&self) {
        self.editor.update_chrome();
    }

    pub(crate) fn stage_theme_fixture(&self) -> (bool, HWND) {
        let field = self.editor.texts[0];
        put(field, "CI 未保存的设置");
        unsafe {
            SetFocus(field);
        }
        msg(field, EM_SETSEL, 3, 3);
        let expected = launcher_theme::controls_palette(self.editor.applied_theme);
        // Use an explicitly stale brush and the real system-color broadcast.
        // A system fallback already has no app-owned brush to clear.
        if expected.is_some() {
            self.editor.use_chrome(None);
        }
        (expected.is_some(), field)
    }

    pub(crate) fn theme_fixture_reconciled(&self, field: HWND) -> bool {
        let expected = launcher_theme::controls_palette(self.editor.applied_theme);
        chrome_palette(self.hwnd()) == expected
            && get(field) == "CI 未保存的设置"
            && unsafe { GetFocus() == field }
            && msg(field, EM_GETSEL, 0, 0) == ((3 << 16) | 3)
    }

    pub(crate) fn stage_sys_shortcut_create_fixture(&self) {
        let editor = &self.editor;
        if editor.mode == Mode::Commands {
            msg(editor.add, BM_CLICK, 0, 0);
        }
    }

    pub(crate) fn stage_connection_picker_fixture(&mut self) -> Result<String, &'static str> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_F4};

        let category = |panel: &mut Self, mode: Mode| {
            let editor = &panel.editor;
            let Some(row) = Mode::for_area(editor.area).iter().position(|m| *m == mode) else {
                return false;
            };
            let (id, select) = if editor.rail_mode {
                (CAT_RAIL, LB_SETCURSEL)
            } else {
                (CAT, CB_SETCURSEL)
            };
            let control = editor.category();
            msg(control, select, row, 0);
            msg(
                editor.h,
                WM_COMMAND,
                id as usize | (ON_SEL as usize) << 16,
                control as isize,
            );
            panel.take_outcome().is_none()
        };
        if self.editor.area != SettingsArea::Anywhere || self.editor.mode != Mode::Agents {
            return Err("preset form");
        }
        let combo = self.editor.provider_picker;
        if !smoke_accessible_name(combo, "模型连接")
            || unsafe {
                GetNextDlgTabItem(self.hwnd(), self.editor.texts[1], 0) != combo
                    || GetNextDlgTabItem(self.hwnd(), combo, 0) != self.editor.texts[3]
            }
        {
            return Err("connection label or tab order");
        }
        if !category(self, Mode::Providers) || self.editor.mode != Mode::Providers {
            return Err("open model connections");
        }
        msg(self.editor.add, BM_CLICK, 0, 0);
        if self.take_outcome().is_some() || self.editor.general.providers.len() != 2 {
            return Err("add connection");
        }
        put(self.editor.texts[0], "LOCAL");
        if !category(self, Mode::Agents)
            || self.editor.mode != Mode::Providers
            || !get(self.editor.err).contains("模型连接 ID 已被使用")
        {
            return Err("duplicate ID");
        }
        put(self.editor.texts[0], "picker-fixture");
        let endpoint = self.exercise_catalog_fixture()?;
        if !category(self, Mode::Agents)
            || self.editor.mode != Mode::Agents
            || msg(combo, CB_GETCOUNT, 0, 0) != 3
            || self.editor.provider_index != 1
        {
            return Err("show staged connection");
        }
        let key = |panel: &mut Self, vk| {
            let message = MSG {
                hwnd: combo,
                message: WM_KEYDOWN,
                wParam: vk as usize,
                lParam: 1,
                ..unsafe { std::mem::zeroed() }
            };
            if !panel.preprocess(&message) {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            panel.take_outcome().is_none()
        };
        unsafe {
            SetFocus(combo);
        }
        if unsafe { GetFocus() } != combo
            || !key(self, VK_F4)
            || msg(combo, CB_GETDROPPEDSTATE, 0, 0) == 0
            || !key(self, VK_DOWN)
            || self.editor.provider_index != 1
            || !key(self, VK_ESCAPE)
            || msg(combo, CB_GETDROPPEDSTATE, 0, 0) != 0
            || msg(combo, CB_GETCURSEL, 0, 0) != 1
        {
            return Err("cancel temporary connection choice");
        }
        if !key(self, VK_DOWN)
            || !self.provider_picker_fixture_is("picker-fixture")
            || unsafe { GetFocus() } != combo
        {
            return Err("select staged connection");
        }
        Ok(endpoint)
    }

    fn exercise_catalog_fixture(&mut self) -> Result<String, &'static str> {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            thread,
            time::{Duration, Instant},
        };
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_F4, VK_HOME};
        let button = self.editor.fetch_models;
        let combo = self.editor.model_catalog;
        let url_field = self.editor.texts[1];
        let model_field = self.editor.texts[MODEL_FIELD];
        put(model_field, "fixture/manual-model");
        put(
            url_field,
            "http://127.0.0.1:1/v1/chat/completions?version=1",
        );
        msg(button, BM_CLICK, 0, 0);
        if self.take_outcome().is_some()
            || self.editor.catalog_read.is_some()
            || !get(self.editor.catalog_status).contains("手动填写")
        {
            return Err("catalog manual fallback");
        }

        // Deliver a queued synthetic answer but edit the model before the UI
        // drains the receipt. No transport is involved in this invalidation case.
        for (field, value) in [
            (model_field, "fixture/current-manual-model"),
            (url_field, "http://127.0.0.1:1/v1/chat/completions"),
            (self.editor.texts[ENV_FIELD], "FIXTURE_CATALOG_ENV"),
        ] {
            let (tx, answer) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            self.editor.catalog_read = Some(CatalogRead {
                stop: Arc::clone(&stop),
                answer,
            });
            tx.send(Ok(core::ModelCatalog {
                models: vec!["fixture/stale".into()],
                clipped: false,
            }))
            .map_err(|_| "queue stale catalog")?;
            put(field, value);
            if self.take_outcome().is_some()
                || !stop.load(Ordering::Relaxed)
                || !self.editor.catalog_models.is_empty()
                || msg(combo, CB_GETCOUNT, 0, 0) != 0
            {
                return Err("catalog stale after edit");
            }
        }
        put(self.editor.texts[ENV_FIELD], "");

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| "bind catalog loopback")?;
        let addr = listener
            .local_addr()
            .map_err(|_| "catalog loopback address")?;
        let endpoint = format!("http://{addr}/custom/v1/chat/completions");
        listener
            .set_nonblocking(true)
            .map_err(|_| "configure catalog loopback")?;
        let server = thread::spawn(move || -> std::io::Result<bool> {
            let until = Instant::now() + Duration::from_secs(5);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < until =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error),
                }
            };
            socket.set_read_timeout(Some(Duration::from_secs(2)))?;
            socket.set_write_timeout(Some(Duration::from_secs(2)))?;
            let mut request = BufReader::new(socket);
            let mut line = String::new();
            request.read_line(&mut line)?;
            let mut safe_get = line.starts_with("GET /custom/v1/models ");
            loop {
                line.clear();
                if request.read_line(&mut line)? == 0 {
                    return Ok(false);
                }
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    safe_get &= !name.eq_ignore_ascii_case("authorization")
                        && !name.eq_ignore_ascii_case("transfer-encoding")
                        && (!name.eq_ignore_ascii_case("content-length") || value.trim() == "0");
                }
            }
            let body = r#"{"data":[{"id":"fixture/exact-model"},{"id":"fixture/other"}]}"#;
            write!(
                request.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
            Ok(safe_get)
        });
        put(url_field, &endpoint);
        msg(button, BM_CLICK, 0, 0);
        let mut outcome = self.take_outcome().is_none();
        let until = Instant::now() + Duration::from_secs(6);
        while self.editor.catalog_read.is_some() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
            outcome &= self.take_outcome().is_none();
        }
        if !server.join().ok().and_then(Result::ok).unwrap_or(false)
            || !outcome
            || self.editor.catalog_models.len() != 2
            || get(model_field) != "fixture/current-manual-model"
            || self
                .editor
                .general
                .providers
                .get(1)
                .is_none_or(|provider| provider.model == "fixture/exact-model")
            || !smoke_accessible_name(combo, "可选模型")
        {
            return Err("catalog GET or draft unchanged");
        }
        let password = self.editor.password;
        if unsafe {
            GetNextDlgTabItem(self.hwnd(), button, 0) != combo
                || GetNextDlgTabItem(self.hwnd(), combo, 0) != password
                || GetNextDlgTabItem(self.hwnd(), password, 1) != combo
        } {
            return Err("catalog populated tab order");
        }
        let key = |panel: &mut Self, vk| {
            let event = MSG {
                hwnd: combo,
                message: WM_KEYDOWN,
                wParam: vk as usize,
                lParam: 1,
                ..unsafe { std::mem::zeroed() }
            };
            if !panel.preprocess(&event) {
                unsafe {
                    TranslateMessage(&event);
                    DispatchMessageW(&event);
                }
            }
            panel.take_outcome().is_none()
        };
        unsafe {
            SetFocus(combo);
        }
        if unsafe { GetFocus() } != combo
            || !key(self, VK_F4)
            || msg(combo, CB_GETDROPPEDSTATE, 0, 0) == 0
            || !key(self, VK_HOME)
            || !key(self, VK_ESCAPE)
            || msg(combo, CB_GETDROPPEDSTATE, 0, 0) != 0
            || get(model_field) != "fixture/current-manual-model"
        {
            return Err("catalog cancel");
        }
        if !key(self, VK_F4)
            || msg(combo, CB_GETDROPPEDSTATE, 0, 0) == 0
            || !key(self, VK_HOME)
            || !key(self, VK_RETURN)
            || get(model_field) != "fixture/exact-model"
        {
            return Err("catalog choose");
        }
        Ok(endpoint)
    }

    pub(crate) fn provider_picker_fixture_is(&self, expected: &str) -> bool {
        let editor = &self.editor;
        editor.mode == Mode::Agents
            && msg(editor.provider_picker, CB_GETCURSEL, 0, 0) == editor.provider_index as isize
            && editor
                .provider_choices
                .get(editor.provider_index)
                .and_then(Option::as_deref)
                == Some(expected)
    }

    pub(crate) fn stage_anywhere_save_fixture(&self) -> bool {
        if self.editor.area != SettingsArea::Anywhere {
            return false;
        }
        unsafe {
            SetFocus(self.editor.save);
        }
        if unsafe { GetFocus() } != self.editor.save {
            return false;
        }
        msg(self.editor.save, BM_CLICK, 0, 0);
        true
    }

    pub(crate) fn save_preset_history_fixture(&self) -> bool {
        let editor = &self.editor;
        if editor.area != SettingsArea::Anywhere
            || editor.mode != Mode::Agents
            || editor.index.is_none()
        {
            return false;
        }
        msg(editor.save, BM_CLICK, 0, 0);
        true
    }

    pub(crate) fn select_shortcut_history_row_fixture(&self, row: usize) -> bool {
        let editor = &self.editor;
        if editor.mode != Mode::Commands {
            return false;
        }
        msg(editor.list, LB_SETCURSEL, row, 0);
        msg(
            editor.h,
            WM_COMMAND,
            LIST as usize | (ON_SEL as usize) << 16,
            editor.list as isize,
        );
        true
    }

    pub(crate) fn stage_shortcut_history_save_fixture(&self, row: usize, keyword: &str) -> bool {
        let editor = &self.editor;
        if editor.mode != Mode::Commands || editor.index != Some(row) {
            return false;
        }
        put(editor.texts[1], keyword);
        msg(editor.save, BM_CLICK, 0, 0);
        true
    }

    pub(crate) fn exercise_shortcut_match_preview(&mut self) -> bool {
        use windows_sys::Win32::UI::{
            Controls::EM_REPLACESEL,
            Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState},
        };
        let editor = &self.editor;
        let before = (
            get(editor.texts[2]),
            editor.checked(8),
            editor.general.shortcuts.clone(),
        );
        let path = editor.texts[2];
        let regex = editor.texts[4];
        let capture = editor.texts[5];
        let keyword = get(editor.texts[1]);
        let toggle = editor.match_toggle;
        let sample = editor.match_sample;
        let check = editor.match_check;
        let output = editor.match_result;
        let opt_in = editor.checks[7];
        msg(toggle, BM_CLICK, 0, 0);
        let opened = self.take_outcome().is_none()
            && self.editor.match_open
            && unsafe { GetFocus() == sample && IsWindowVisible(sample) != 0 };
        let run = |panel: &mut Self, value: &str, rules: &str, group: &str, via_enter| {
            put(regex, rules);
            put(capture, group);
            put(sample, value);
            if via_enter {
                unsafe {
                    SetFocus(sample);
                }
                let enter = MSG {
                    hwnd: sample,
                    message: WM_KEYDOWN,
                    wParam: VK_RETURN as usize,
                    ..unsafe { std::mem::zeroed() }
                };
                let mut saved = [0u8; 256];
                if unsafe { GetKeyboardState(saved.as_mut_ptr()) } == 0 {
                    return None;
                }
                let mut keys = saved;
                for key in [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN] {
                    keys[key as usize] &= 0x7f;
                }
                keys[VK_CONTROL as usize] |= 0x80;
                if unsafe { SetKeyboardState(keys.as_ptr()) } == 0 {
                    return None;
                }
                let consumed = panel.preprocess(&enter);
                if unsafe { SetKeyboardState(saved.as_ptr()) } == 0 || !consumed {
                    return None;
                }
            } else {
                msg(check, BM_CLICK, 0, 0);
            }
            panel.take_outcome().is_none().then(|| get(output))
        };
        let off = run(self, "票据：中文 样例", "^票据：(.+)$", "1", false).as_deref()
            == Some("主页：匹配，未勾选传入\n面板：匹配，未勾选传入");
        msg(opt_in, BM_CLICK, 0, 0);
        let on = run(self, "票据：中文 样例", "^票据：(.+)$", "1", true).as_deref()
            == Some("主页：匹配，传入 13 个 UTF-8 字节\n面板：匹配，传入 13 个 UTF-8 字节\n以下为 JSON 转义显示，不会改变实际传入内容。\n主页传入：\n\"中文 样例\"\n面板传入：\n\"中文 样例\"");
        let distinct = run(self, &format!("> {keyword} 示例"), "^票据：(.+)$", "1", false).as_deref()
            == Some("主页：匹配，传入 6 个 UTF-8 字节\n面板：未匹配\n以下为 JSON 转义显示，不会改变实际传入内容。\n主页传入：\n\"示例\"");
        let no_value = run(self, &format!("> {keyword}"), "^票据：(.+)$", "1", false).as_deref()
            == Some("主页：匹配，传入空值（0 字节）\n面板：未匹配");
        let body = " 0123456789abcdefghijklmnopqrstuv中文🦊\t\r\n第二行  ";
        let sample_text = format!(" 票据：{body}");
        // A no-group rule forwards the raw Panel sample. With a capture
        // group the production regex still sees its usual trimmed match input.
        let exact = run(self, &sample_text, "(?s)^票据：(.+)$", "", false).is_some_and(|text| {
            text.starts_with(&format!(
                "主页：多行样本未检查（主页搜索框为单行）\n面板：匹配，传入 {} 个 UTF-8 字节\n",
                sample_text.len()
            )) && text
                .lines()
                .last()
                .and_then(|line| serde_json::from_str::<String>(line).ok())
                .as_deref()
                == Some(sample_text.as_str())
                && text.contains(
                    r"\u0020票据： 0123456789abcdefghijklmnopqrstuv中文🦊\t\r\n第二行\u0020\u0020",
                )
                && unsafe { GetWindowLongW(output, GWL_STYLE) as u32 & ES_READONLY as u32 != 0 }
        });
        msg(sample, EM_SETSEL, 0, 0);
        let insert = wide("新");
        msg(sample, EM_REPLACESEL, 1, insert.as_ptr() as isize);
        let stale =
            self.take_outcome().is_none() && get(output) == "样本或规则已变更，点「检查」。";
        let invalid =
            run(self, "样本", "[", "1", false).is_some_and(|text| text.contains("正则无效"));
        let empty =
            run(self, "", "^票据：(.+)$", "1", false).as_deref() == Some("请填写样本文字。");
        msg(toggle, BM_CLICK, 0, 0);
        let closed =
            self.take_outcome().is_none() && get(sample).is_empty() && !self.editor.match_open;
        // Keep the tested regex, capture group and input opt-in for the real Save.
        opened
            && off
            && on
            && distinct
            && no_value
            && exact
            && stale
            && invalid
            && empty
            && closed
            && get(regex) == "^票据：(.+)$"
            && get(capture) == "1"
            && self.editor.checked(7)
            && (
                get(path),
                self.editor.checked(8),
                self.editor.general.shortcuts.clone(),
            ) == before
    }

    pub(crate) fn quick_workbench_preview_fixture(&mut self) -> bool {
        if self.area() != SettingsArea::Shortcuts || self.editor.index.is_none() {
            return false;
        }
        let (toggle, sample, check, output) = (
            self.editor.match_toggle,
            self.editor.match_sample,
            self.editor.match_check,
            self.editor.match_result,
        );
        let keyword = get(self.editor.texts[1]);
        msg(toggle, BM_CLICK, 0, 0);
        let opened = self.take_outcome().is_none() && self.editor.match_open;
        put(sample, &format!("{keyword} 合成文字"));
        msg(check, BM_CLICK, 0, 0);
        let checked = self.take_outcome().is_none() && get(output).starts_with("主页：匹配");
        msg(toggle, BM_CLICK, 0, 0);
        opened && checked && self.take_outcome().is_none() && !self.editor.match_open
    }

    pub(crate) fn shortcut_trial_fixture_controls(&self) -> ([HWND; 6], [HWND; 2]) {
        let editor = &self.editor;
        (
            [
                editor.match_toggle,
                editor.match_sample,
                editor.match_check,
                editor.text_at(3),
                editor.text_at(0),
                editor.checks[8],
            ],
            editor.trial_buttons,
        )
    }

    pub(crate) fn sys_shortcut_default_consent_fixture(&self) -> bool {
        let editor = &self.editor;
        editor.mode == Mode::Commands
            && editor.index.is_some()
            && !editor.checked(7)
            && editor.checked(8)
    }

    pub(crate) fn stage_sys_shortcut_fixture(&self, path: &str) {
        put(self.editor.texts[0], "CI 自定义系统速览");
        put(self.editor.texts[1], "SyS");
        put(self.editor.texts[2], path);
    }

    pub(crate) fn save_sys_shortcut_fixture(&self) {
        msg(self.editor.save, BM_CLICK, 0, 0);
    }

    pub(crate) fn enable_sys_shortcut_url_fixture(&self) {
        msg(self.editor.checks[6], BM_CLICK, 0, 0);
    }

    pub(crate) fn reopened_sys_shortcut_fixture(
        &self,
        row: usize,
        path: &Path,
    ) -> Result<(), &'static str> {
        let ui = &self.editor;
        if ui.mode != Mode::Commands
            || ui.index != Some(row)
            || msg(ui.list, LB_GETCURSEL, 0, 0) != row as isize
        {
            return Err("selected command row");
        }
        for (field, valid) in [
            (
                "name or keyword",
                ui.one(0) == "CI 自定义系统速览" && ui.one(1) == "SyS",
            ),
            ("path", Path::new(&ui.one(2)) == path),
            (
                "regex or capture",
                ui.one(4) == "^票据：(.+)$" && ui.one(5) == "1",
            ),
            ("URL rule", ui.checked(6)),
            ("input opt-in", ui.checked(7)),
            ("confirmation", ui.checked(8)),
        ] {
            if !valid {
                return Err(field);
            }
        }
        Ok(())
    }

    pub(crate) fn sys_shortcut_invalid_path_fixture(&self) -> bool {
        self.editor.mode == Mode::Commands
            && get(self.editor.err) == "请选择 .ps1、.exe、.cmd 或 .bat 文件。"
    }

    pub(crate) fn select_appearance_category_fixture(&self) -> bool {
        self.select_category_fixture(Mode::Appearance)
    }

    pub(crate) fn select_model_connections_fixture(&self) -> bool {
        self.editor.area == SettingsArea::Anywhere && self.select_category_fixture(Mode::Providers)
    }

    pub(crate) fn model_draft_field_fixture(&self) -> Option<HWND> {
        let editor = &self.editor;
        let field = editor.texts[2];
        (editor.area == SettingsArea::Anywhere
            && editor.mode == Mode::Providers
            && editor.index.is_some()
            && unsafe { IsWindowVisible(field) != 0 })
        .then_some(field)
    }

    fn select_category_fixture(&self, mode: Mode) -> bool {
        let editor = &self.editor;
        let category = editor.category();
        let Some(row) = Mode::for_area(editor.area).iter().position(|m| *m == mode) else {
            return false;
        };
        let (id, select, selected) = if editor.rail_mode {
            (CAT_RAIL, LB_SETCURSEL, LB_GETCURSEL)
        } else {
            (CAT, CB_SETCURSEL, CB_GETCURSEL)
        };
        if unsafe { IsWindowVisible(category) } == 0 {
            return false;
        }
        msg(category, select, row, 0);
        if msg(category, selected, 0, 0) != row as isize {
            return false;
        }
        msg(
            editor.h,
            WM_COMMAND,
            id as usize | (ON_SEL as usize) << 16,
            category as isize,
        );
        true
    }

    pub(crate) fn stage_plugin_navigation_fixture(
        &self,
        draft: ResultLayout,
    ) -> Option<(HWND, HWND)> {
        let editor = &self.editor;
        if editor.mode != Mode::Appearance {
            return None;
        }
        select_choice(editor.appearance[1], &LAYOUT_CHOICES, &draft);
        let category = editor.category();
        unsafe {
            SetFocus(category);
        }
        (self.plugin_navigation_draft(draft) && unsafe { GetFocus() == category })
            .then_some((category, editor.plugins))
    }

    pub(crate) fn open_plugins_fixture(&self) -> bool {
        let button = self.editor.plugins;
        if self.editor.area != SettingsArea::Host || unsafe { IsWindowVisible(button) } == 0 {
            return false;
        }
        msg(button, BM_CLICK, 0, 0);
        true
    }

    pub(crate) fn plugin_navigation_draft(&self, draft: ResultLayout) -> bool {
        self.editor.mode == Mode::Appearance
            && current_choice(self.editor.appearance[1], &LAYOUT_CHOICES).ok() == Some(draft)
    }

    pub(crate) fn builtin_fixture_field(&self, area: SettingsArea) -> Result<HWND, &'static str> {
        let e = &self.editor;
        let categories: &[&str] = match area {
            SettingsArea::Anywhere => &["预设", "模型连接"],
            SettingsArea::Shortcuts => &["快捷指令"],
            SettingsArea::Host => return Err("host_area"),
        };
        let category = e.category();
        let (count, get_text) = if e.rail_mode {
            (LB_GETCOUNT, LB_GETTEXT)
        } else {
            (CB_GETCOUNT, CB_GETLBTEXT)
        };
        let labels_match = msg(category, count, 0, 0) == categories.len() as isize
            && categories.iter().enumerate().all(|(i, expected)| {
                let mut label = [0u16; 64];
                let n = msg(category, get_text, i, label.as_mut_ptr() as isize);
                usize::try_from(n)
                    .ok()
                    .and_then(|len| label.get(..len))
                    .is_some_and(|text| String::from_utf16_lossy(text) == *expected)
            });
        if e.area != area {
            return Err("wrong_area");
        }
        if !labels_match {
            return Err("category_labels");
        }
        if unsafe { IsWindowVisible(category) == 0 } {
            return Err("category_hidden");
        }
        if unsafe { IsWindowVisible(e.plugins) != 0 } {
            return Err("host_control_visible");
        }
        if unsafe { IsWindowVisible(e.texts[0]) == 0 } {
            return Err("draft_field_hidden");
        }
        Ok(e.texts[0])
    }

    pub(crate) fn cancel_builtin_fixture(&self) {
        msg(self.editor.cancel, BM_CLICK, 0, 0);
    }

    pub(crate) fn stage_result_layout_fixture(&self, from: ResultLayout, to: ResultLayout) -> bool {
        let editor = &self.editor;
        let control = editor.appearance[1];
        if from == to
            || editor.mode != Mode::Appearance
            || unsafe { IsWindowVisible(control) } == 0
            || current_choice(control, &LAYOUT_CHOICES).ok() != Some(from)
        {
            return false;
        }
        select_choice(control, &LAYOUT_CHOICES, &to);
        if current_choice(control, &LAYOUT_CHOICES).ok() != Some(to) {
            return false;
        }
        msg(
            editor.h,
            WM_COMMAND,
            LIVE_LAYOUT as usize | ((CBN_SELCHANGE as usize) << 16),
            control as isize,
        );
        true
    }

    pub(crate) fn layout_controls_fixture(&self) -> Option<(HWND, HWND)> {
        let editor = &self.editor;
        let home_slot = appearance_slot(LIVE_LAYOUT);
        let panel_slot = appearance_slot(LIVE_PANEL_LAYOUT);
        let (home, panel) = (editor.appearance[home_slot], editor.appearance[panel_slot]);
        // Win32 associates each control with the immediately preceding Static.
        (editor.mode == Mode::Appearance
            && unsafe {
                IsWindowVisible(home) != 0
                    && IsWindowVisible(panel) != 0
                    && GetWindow(home, GW_HWNDPREV) == editor.appearance_labels[home_slot]
                    && GetWindow(panel, GW_HWNDPREV) == editor.appearance_labels[panel_slot]
                    && GetNextDlgTabItem(editor.h, home, 0) == panel
            }
            && get(editor.appearance_labels[home_slot]) == "快捷主页布局"
            && get(editor.appearance_labels[panel_slot]) == "超级面板布局")
            .then_some((home, panel))
    }

    pub(crate) fn layouts_fixture(&self, home: ResultLayout, panel: bool, error: &str) -> bool {
        self.editor.mode == Mode::Appearance
            && self.editor.general.result_layout == home
            && self.editor.general.panel_grid == panel
            && current_choice(
                self.editor.appearance[appearance_slot(LIVE_LAYOUT)],
                &LAYOUT_CHOICES,
            )
            .ok()
                == Some(home)
            && current_choice(
                self.editor.appearance[appearance_slot(LIVE_PANEL_LAYOUT)],
                &PANEL_LAYOUT_CHOICES,
            )
            .ok()
                == Some(panel)
            && get(self.editor.err) == error
    }

    pub(crate) fn focus_appearance_theme_fixture(&self) -> Option<HWND> {
        let editor = &self.editor;
        let theme = editor.appearance[0];
        if editor.mode != Mode::Appearance || unsafe { IsWindowVisible(theme) } == 0 {
            return None;
        }
        unsafe {
            SetFocus(theme);
        }
        (unsafe { GetFocus() } == theme).then_some(theme)
    }

    pub(crate) fn appearance_theme_fixture(
        &self,
        theme: ThemeChoice,
        dropped: bool,
        error: &str,
    ) -> bool {
        let editor = &self.editor;
        let control = editor.appearance[0];
        editor.mode == Mode::Appearance
            && current_choice(control, &THEME_CHOICES).ok() == Some(theme)
            && (msg(control, CB_GETDROPPEDSTATE, 0, 0) != 0) == dropped
            && current_choice(
                editor.appearance[appearance_slot(LIVE_DOUBLE_PINYIN)],
                &SHUANGPIN_CHOICES,
            )
            .ok()
                == Some(editor.general.double_pinyin)
            && (dropped || unsafe { GetFocus() } == control)
            && get(editor.err) == error
    }

    pub(crate) fn focus_double_pinyin_fixture(&self) -> Option<HWND> {
        let control = self.editor.appearance[appearance_slot(LIVE_DOUBLE_PINYIN)];
        if self.editor.mode != Mode::Appearance || unsafe { IsWindowVisible(control) } == 0 {
            return None;
        }
        unsafe {
            SetFocus(control);
        }
        (unsafe { GetFocus() } == control).then_some(control)
    }

    pub(crate) fn double_pinyin_fixture(
        &self,
        shown: ShuangpinScheme,
        accepted: ShuangpinScheme,
        dropped: bool,
        error: &str,
    ) -> bool {
        let editor = &self.editor;
        let control = editor.appearance[appearance_slot(LIVE_DOUBLE_PINYIN)];
        editor.mode == Mode::Appearance
            && current_choice(control, &SHUANGPIN_CHOICES).ok() == Some(shown)
            && editor.general.double_pinyin == accepted
            && (msg(control, CB_GETDROPPEDSTATE, 0, 0) != 0) == dropped
            && (dropped || unsafe { GetFocus() } == control)
            && get(editor.err) == error
    }

    pub(crate) fn stage_host_language_fixture(&self, value: &str) -> bool {
        let editor = &self.editor;
        if editor.area != SettingsArea::Host
            || editor.mode != Mode::General
            || unsafe { IsWindowVisible(editor.texts[5]) } == 0
        {
            return false;
        }
        put(editor.texts[5], value);
        get(editor.texts[5]) == value
    }

    pub(crate) fn host_language_draft_is(&self, value: &str) -> bool {
        self.editor.general.target_language == value
    }

    pub(crate) fn stage_config_save_fixture(&self) {
        let field = self.editor.texts[5];
        unsafe {
            SetWindowTextW(field, wide("zh-TW").as_ptr());
        }
        msg(
            self.hwnd(),
            WM_COMMAND,
            205 | (EDIT_LOST_FOCUS as usize) << 16,
            field as isize,
        );
    }

    pub(crate) fn config_fixture_preserved(&self, message: &str) -> bool {
        get(self.editor.texts[5]) == "zh-TW" && get(self.editor.err) == message
    }

    pub fn show_error(&self, error: &str) {
        put(self.editor.err, error);
        if self.host_autosaves()
            && unsafe {
                settings_child_rect(self.hwnd(), self.editor.err)
                    .is_some_and(|rect| rect.top < 0 || rect.bottom > self.editor.viewport_height)
            }
        {
            put(self.editor.hint, error);
        }
    }

    pub(crate) fn set_appearance(&mut self, value: AppearanceChange) {
        let changed = value.changes(&self.editor.general);
        value.apply(&mut self.editor.general);
        match value {
            AppearanceChange::Theme(theme) => {
                self.editor.applied_theme = theme;
                select_choice(self.editor.appearance[0], &THEME_CHOICES, &theme);
            }
            AppearanceChange::Font(_) => {
                self.font_dirty = false;
                self.editor.show_font_preferences();
                put(self.editor.err, "");
                if changed {
                    self.editor.font_height = 0;
                    self.editor.layout();
                }
            }
            AppearanceChange::Layout(layout) => {
                select_choice(self.editor.appearance[1], &LAYOUT_CHOICES, &layout);
            }
            AppearanceChange::PanelGrid(grouped) => {
                select_choice(
                    self.editor.appearance[appearance_slot(LIVE_PANEL_LAYOUT)],
                    &PANEL_LAYOUT_CHOICES,
                    &grouped,
                );
            }
            AppearanceChange::DoublePinyin(scheme) => {
                select_choice(
                    self.editor.appearance[appearance_slot(LIVE_DOUBLE_PINYIN)],
                    &SHUANGPIN_CHOICES,
                    &scheme,
                );
            }
        }
    }

    fn appearance_notification(&mut self, id: u16, code: u16) -> Option<AppearanceChange> {
        if self.editor.mode != Mode::Appearance {
            return None;
        }
        if id == FONT_FAMILY && u32::from(code) == CBN_EDITCHANGE && self.host_autosaves() {
            self.font_dirty = true;
        }
        let slot = appearance_slot(id);
        let control = self.editor.appearance[slot];
        let state = &mut self.appearance_drop[slot];
        let apply = match u32::from(code) {
            CBN_DROPDOWN => {
                *state = Some(false);
                false
            }
            CBN_SELENDOK if state.is_some() => {
                *state = Some(true);
                false
            }
            CBN_SELENDCANCEL if state.is_some() => {
                *state = Some(false);
                false
            }
            CBN_CLOSEUP => match state.take() {
                Some(true) => true,
                Some(false) => {
                    match id {
                        LIVE_THEME => {
                            select_choice(control, &THEME_CHOICES, &self.editor.general.ui_theme)
                        }
                        LIVE_LAYOUT => select_choice(
                            control,
                            &LAYOUT_CHOICES,
                            &self.editor.general.result_layout,
                        ),
                        LIVE_PANEL_LAYOUT => select_choice(
                            control,
                            &PANEL_LAYOUT_CHOICES,
                            &self.editor.general.panel_grid,
                        ),
                        LIVE_DOUBLE_PINYIN => select_choice(
                            control,
                            &SHUANGPIN_CHOICES,
                            &self.editor.general.double_pinyin,
                        ),
                        FONT_FAMILY | FONT_SIZE => self.editor.show_font_preferences(),
                        _ => unreachable!(),
                    }
                    false
                }
                None => false,
            },
            CBN_SELCHANGE => state.is_none() && msg(control, CB_GETDROPPEDSTATE, 0, 0) == 0,
            CBN_KILLFOCUS if id == FONT_FAMILY => state.is_none(),
            _ => false,
        };
        if !apply {
            return None;
        }
        match id {
            LIVE_THEME => current_choice(control, &THEME_CHOICES)
                .ok()
                .map(AppearanceChange::Theme),
            LIVE_LAYOUT => current_choice(control, &LAYOUT_CHOICES)
                .ok()
                .map(AppearanceChange::Layout),
            LIVE_PANEL_LAYOUT => current_choice(control, &PANEL_LAYOUT_CHOICES)
                .ok()
                .map(AppearanceChange::PanelGrid),
            LIVE_DOUBLE_PINYIN => current_choice(control, &SHUANGPIN_CHOICES)
                .ok()
                .map(AppearanceChange::DoublePinyin),
            FONT_FAMILY | FONT_SIZE if self.host_autosaves() => {
                self.font_dirty = true;
                match self.editor.font_preference() {
                    Ok(preference) => Some(AppearanceChange::Font(preference)),
                    Err(error) => {
                        self.show_error(&error);
                        None
                    }
                }
            }
            _ => None,
        }
    }

    pub fn take_outcome(&mut self) -> Option<Outcome> {
        let owner = self.hwnd() as usize;
        while !self.editor.done {
            let event =
                EVENTS.with(|v| v.borrow_mut().get_mut(&owner).and_then(VecDeque::pop_front));
            let Some(event) = event else {
                break;
            };
            if self.host_autosaves() && matches!(event, Event::HostTextChanged) {
                self.host_dirty = true;
                continue;
            }
            if self.host_autosaves() && matches!(event, Event::Close) {
                return Some(Outcome::Back);
            }
            if !self.editor.modal_return_is_current() {
                // An earlier modal may have lost foreground or queued a close.
                // Do not dispatch a second editor command on that old receipt.
                self.discard_detached_events();
                return None;
            }
            if let Event::Command(
                id @ (LIVE_THEME | LIVE_LAYOUT | LIVE_PANEL_LAYOUT | LIVE_DOUBLE_PINYIN
                | FONT_FAMILY | FONT_SIZE),
                code,
            ) = event
            {
                if self.editor.area == SettingsArea::Host {
                    if let Some(change) = self.appearance_notification(id, code) {
                        return Some(Outcome::Appearance(change));
                    }
                }
                continue;
            }
            if let Event::Command(id @ (APPLY_FONT | RESET_FONT), 0) = event {
                if self.editor.area == SettingsArea::Host && self.editor.mode == Mode::Appearance {
                    let preference = if id == RESET_FONT {
                        Ok(InterfaceFont::default())
                    } else {
                        self.editor.font_preference()
                    };
                    match preference {
                        Ok(value) => {
                            self.font_dirty = self.host_autosaves();
                            return Some(Outcome::Appearance(AppearanceChange::Font(value)));
                        }
                        Err(error) => self.show_error(&error),
                    }
                }
                continue;
            }
            if self.editor.area != SettingsArea::Host && matches!(event, Event::Close) {
                return Some(Outcome::Back);
            }
            if self.editor.area == SettingsArea::Host
                && matches!(event, Event::Command(OPEN_PLUGINS, 0))
                && unsafe { IsWindowVisible(self.editor.plugins) } != 0
            {
                // Keep the live editor intact, including fields not captured yet.
                self.last_focus.set(self.editor.plugins);
                EVENTS.with(|v| v.borrow_mut().remove(&owner));
                return Some(Outcome::OpenPlugins);
            }
            if let Event::Command(id @ (TRIAL_HOME | TRIAL_PICK), 0) = event {
                let button = unsafe { GetDlgItem(self.hwnd(), i32::from(id)) };
                if unsafe { IsWindowVisible(button) != 0 && IsWindowEnabled(button) != 0 } {
                    let surface = if id == TRIAL_PICK {
                        Surface::Selection
                    } else {
                        Surface::Launcher
                    };
                    match self.editor.shortcut_trial(surface) {
                        Ok(trial) => return Some(Outcome::Trial(trial)),
                        Err(error) => self.show_error(&error),
                    }
                }
                continue;
            }
            let auto = self.host_autosaves();
            let mut used_preset = false;
            if self.editor.mode == Mode::General {
                if let Event::Command(TEST_SIDE_TRIGGER, 0) = event {
                    return Some(Outcome::TestSideTrigger);
                }
                if let Event::Command(SIDE_TRIGGER, code) = event {
                    let control = self.editor.side_trigger;
                    if u32::from(code) == CBN_SELENDCANCEL {
                        self.editor.show_side_trigger();
                    } else if u32::from(code) == CBN_SELENDOK
                        || u32::from(code) == CBN_SELCHANGE
                            && msg(control, CB_GETDROPPEDSTATE, 0, 0) == 0
                    {
                        if let Some(value) = current_choice(control, &SIDE_TRIGGERS)
                            .ok()
                            .filter(|&value| self.editor.one(2) != value)
                        {
                            put(self.editor.text_at(2), value);
                            used_preset = true;
                        }
                    }
                }
            }
            if auto && self.editor.mode == Mode::General {
                if let Event::Command(id @ (HOME_HOTKEY_PRESETS | PANEL_HOTKEY_PRESETS), 0) = event
                {
                    let slot = usize::from(id == PANEL_HOTKEY_PRESETS);
                    let options = if slot == 0 {
                        ["Ctrl+Shift+Space", "Alt+Space", "Ctrl+Space"]
                    } else {
                        ["Ctrl+Alt+Q", "Alt+Q", "Ctrl+Shift+Q"]
                    };
                    if let Some(choice) = picked_hotkey(self.editor.hotkey_presets[slot], &options)
                    {
                        put(self.editor.text_at(slot), choice);
                        used_preset = true;
                    }
                }
            }
            let old_binding = (auto && matches!(event, Event::Command(TRANSLATION_PROVIDER, _)))
                .then(|| self.editor.translation_binding.clone());
            let old_model = (auto && matches!(event, Event::Command(MODEL_CATALOG, _)))
                .then(|| self.editor.one(MODEL_FIELD));
            let clicked_checkbox = match event {
                Event::Command(id, 0) => id
                    .checked_sub(220)
                    .and_then(|i| fields(self.editor.mode).get(usize::from(i)))
                    .is_some_and(|field| field.check),
                _ => false,
            };
            let edited = auto
                && (used_preset
                    || matches!(
                        event,
                        Event::Command(ADD, 0)
                            | Event::LocalDrop(_)
                            | Event::Command(
                                REMOVE
                                    | PICK_LOCAL_FILE
                                    | PICK_LOCAL_FOLDER
                                    | RESTORE_WAKE_DEFAULTS,
                                0
                            )
                            | Event::HoldSlider { .. }
                    )
                    || clicked_checkbox);
            let commit = auto
                && (matches!(event, Event::CommitHostEdit)
                    || edited
                        && !matches!(
                            event,
                            Event::Command(ADD, 0) | Event::HoldSlider { commit: false, .. }
                        ));
            if let Err(error) = self.editor.event(event) {
                self.show_error(&error);
                continue;
            }
            let selected = old_binding
                .is_some_and(|prior| prior != self.editor.translation_binding)
                || old_model.is_some_and(|prior| prior != self.editor.one(MODEL_FIELD));
            self.host_dirty |= edited || selected;
            if commit || selected {
                match self.pending_host_autosave() {
                    Ok(Some(draft)) => return Some(Outcome::Autosave(draft)),
                    Ok(None) => {}
                    Err(error) => self.show_error(&error),
                }
            }
        }
        let editor = &mut self.editor;
        if !editor.done {
            editor.poll_catalog();
            if let Err(error) = editor.poll_shortcut_import() {
                put(editor.err, &error);
            }
        }
        let focus = unsafe { GetFocus() };
        if focus != self.revealed_focus {
            self.revealed_focus = focus;
            unsafe {
                make_field_visible(editor.h, focus);
            }
        }
        if !std::mem::take(&mut editor.done) {
            None
        } else if std::mem::take(&mut editor.accept) {
            Some(Outcome::Save(SettingsDraft {
                settings: editor.general.clone(),
                credentials: editor.credentials.clone(),
            }))
        } else {
            Some(Outcome::Cancel)
        }
    }
}

// Query the native label, never the Value of the form or a password.
pub fn smoke_accessible_name(hwnd: HWND, expected: &str) -> bool {
    use windows::{
        core::Interface,
        Win32::{
            Foundation::HWND as ComWindow,
            System::{
                Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
                Variant::VARIANT,
            },
            UI::Accessibility::{AccessibleObjectFromWindow, IAccessible},
        },
    };
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // A pre-existing MTA is also initialized; do not uninitialize it.
        if init.is_err() && init != windows::core::HRESULT(0x80010106u32 as i32) {
            return false;
        }
        let ok = (|| {
            let mut raw = null_mut();
            AccessibleObjectFromWindow(
                ComWindow(hwnd),
                OBJID_CLIENT as u32,
                &IAccessible::IID,
                &mut raw,
            )
            .ok()?;
            if raw.is_null() {
                return None;
            }
            let element = IAccessible::from_raw(raw);
            let name = element
                .get_accName(&VARIANT::from(CHILDID_SELF as i32))
                .ok()?;
            Some(name.to_string().trim_end_matches([':', '：']).trim_end() == expected)
        })()
        .unwrap_or(false);
        if init.is_ok() {
            CoUninitialize();
        }
        ok
    }
}

pub(crate) fn smoke_compact_categories(parent: HWND, current: &Settings) -> Result<(), String> {
    use windows_sys::Win32::UI::{
        Controls::{GetComboBoxInfo, COMBOBOXINFO},
        Input::KeyboardAndMouse::{VK_DOWN, VK_F4, VK_UP},
    };

    let mut panel =
        Panel::open(parent, current, Path::new("."), Path::new(".")).map_err(|_| "open")?;
    let dpi = unsafe { GetDpiForWindow(panel.hwnd()) }.max(96) as i32;
    let resize =
        |panel: &mut Panel, width| panel.set_bounds(0, 0, width * dpi / 96, 420 * dpi / 96);
    let cat = panel.editor.cat;
    let rail = panel.editor.rail;
    let field = panel.editor.texts[5];
    let draft = if current.target_language == "ja" {
        "zh-TW"
    } else {
        "ja"
    };
    let key = |panel: &mut Panel, vk: u16| {
        let message = MSG {
            hwnd: cat,
            message: WM_KEYDOWN,
            wParam: vk as usize,
            lParam: 1,
            ..unsafe { std::mem::zeroed() }
        };
        let preprocessed = panel.preprocess(&message);
        if !preprocessed {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        (panel.take_outcome(), preprocessed)
    };
    let dropped = || msg(cat, CB_GETDROPPEDSTATE, 0, 0) != 0;
    let cat_row = || msg(cat, CB_GETCURSEL, 0, 0);
    let rail_row = || msg(rail, LB_GETCURSEL, 0, 0);
    let popup_rows = || {
        let mut info = COMBOBOXINFO {
            cbSize: std::mem::size_of::<COMBOBOXINFO>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        if unsafe { GetComboBoxInfo(cat, &mut info) } == 0
            || info.hwndCombo != cat
            || info.hwndList.is_null()
            || unsafe { IsWindowVisible(info.hwndList) } == 0
        {
            return None;
        }
        Some((
            msg(info.hwndList, LB_GETCARETINDEX, 0, 0),
            msg(info.hwndList, LB_GETCURSEL, 0, 0),
        ))
    };
    let browse = |panel: &mut Panel, phase: &str| -> Result<(), String> {
        let (outcome, preprocessed) = key(panel, VK_F4);
        if outcome.is_some() || !dropped() || panel.editor.category_drop != Some(false) {
            return Err(format!("{phase}: F4 preprocessed={preprocessed} outcome={} dropped={} tracked={:?} focus_on_combo={}",
                outcome.is_some(), dropped(), panel.editor.category_drop, unsafe { GetFocus() } == cat));
        }
        let before = popup_rows();
        if !before.is_some_and(|(caret, selected)| {
            (caret == 0 || selected == 0) && caret != 1 && selected != 1
        }) {
            return Err(format!("{phase}: popup initial rows={before:?}"));
        }
        let (outcome, preprocessed) = key(panel, VK_DOWN);
        let after = popup_rows();
        if outcome.is_some()
            || !dropped()
            || !after.is_some_and(|(caret, selected)| caret == 1 || selected == 1)
        {
            return Err(format!("{phase}: Down preprocessed={preprocessed} outcome={} dropped={} before={before:?} after={after:?} combo_row={}",
                outcome.is_some(), dropped(), cat_row()));
        }
        Ok(())
    };
    let untouched = |panel: &Panel| {
        panel.editor.mode == Mode::General
            && panel.editor.general.target_language == current.target_language
            && get(field) == draft
    };

    resize(&mut panel, 520);
    // Drain the initial resize notifications before opening the native list.
    if panel.take_outcome().is_some() || panel.editor.rail_mode {
        return Err("initial compact layout".into());
    }
    put(field, draft);
    unsafe {
        SetFocus(cat);
    }
    let foreground = unsafe { GetForegroundWindow() } == parent;
    let focus = unsafe { GetFocus() } == cat;
    let visible = unsafe { IsWindowVisible(cat) } != 0;
    if !(foreground && focus && visible) {
        return Err(format!(
            "initial combo foreground={foreground} focus={focus} visible={visible}"
        ));
    }
    browse(&mut panel, "cancel case")?;
    if rail_row() != 0 || !untouched(&panel) {
        return Err("highlight changed page or draft".into());
    }
    if key(&mut panel, VK_ESCAPE).0.is_some()
        || dropped()
        || cat_row() != 0
        || rail_row() != 0
        || !untouched(&panel)
        || unsafe { GetFocus() } != cat
    {
        return Err("cancel".into());
    }
    browse(&mut panel, "resize case")?;
    if rail_row() != 0 || !untouched(&panel) {
        return Err("highlight before resize changed page or draft".into());
    }
    resize(&mut panel, 760);
    if panel.take_outcome().is_some()
        || dropped()
        || !panel.editor.rail_mode
        || panel.editor.category_drop.is_some()
        || cat_row() != 0
        || rail_row() != 0
        || !untouched(&panel)
        || unsafe { GetFocus() } != rail
    {
        return Err("resize_wide".into());
    }
    resize(&mut panel, 520);
    if panel.take_outcome().is_some()
        || panel.editor.rail_mode
        || unsafe { GetFocus() } != cat
        || cat_row() != 0
        || rail_row() != 0
        || !untouched(&panel)
    {
        return Err("resize_narrow".into());
    }
    browse(&mut panel, "accept case")?;
    if rail_row() != 0
        || !untouched(&panel)
        || key(&mut panel, VK_RETURN).0.is_some()
        || dropped()
        || panel.editor.mode != Mode::Appearance
        || panel.editor.general.target_language != draft
        || cat_row() != 1
        || rail_row() != 1
        || unsafe { GetFocus() } != cat
    {
        return Err("accept".into());
    }
    if key(&mut panel, VK_UP).0.is_some()
        || panel.editor.mode != Mode::General
        || get(field) != draft
        || cat_row() != 0
        || rail_row() != 0
    {
        return Err("closed_arrow".into());
    }
    put(field, "");
    browse(&mut panel, "invalid form case")?;
    if !get(panel.editor.err).is_empty()
        || panel.editor.mode != Mode::General
        || rail_row() != 0
        || !get(field).is_empty()
        || key(&mut panel, VK_RETURN).0.is_some()
        || dropped()
        || panel.editor.mode != Mode::General
        || cat_row() != 0
        || rail_row() != 0
        || !get(field).is_empty()
        || panel.editor.general.target_language != draft
        || !get(panel.editor.err).contains("请输入翻译目标语言")
    {
        return Err("invalid_form".into());
    }
    if !matches!(key(&mut panel, VK_ESCAPE).0, Some(Outcome::Cancel)) {
        return Err("escape_back".into());
    }
    Ok(())
}

pub(crate) fn smoke_focused_footer_resize(
    parent: HWND,
    current: &Settings,
) -> Result<(), &'static str> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyboardState, SetKeyboardState, VK_TAB,
    };

    let mut panel = Panel::open_area(
        parent,
        current,
        Path::new("."),
        Path::new("."),
        SettingsArea::Shortcuts,
    )
    .map_err(|_| "open")?;
    let h = panel.hwnd();
    let dpi = unsafe { GetDpiForWindow(h) }.max(96) as i32;
    let resize =
        |panel: &mut Panel, height| panel.set_bounds(0, 0, 490 * dpi / 96, height * dpi / 96);
    let full = |field| unsafe {
        let mut client = RECT::default();
        GetClientRect(h, &mut client) != 0
            && IsWindowVisible(field) != 0
            && settings_child_rect(h, field)
                .is_some_and(|r| r.top >= 0 && r.bottom <= client.bottom)
    };
    let key = |panel: &mut Panel, vk: u16, reverse| unsafe {
        let mut saved = [0; 256];
        if GetKeyboardState(saved.as_mut_ptr()) == 0 {
            return Err("keyboard state");
        }
        let mut keys = saved;
        keys[VK_SHIFT as usize] = if reverse { 0x80 } else { 0 };
        keys[VK_CONTROL as usize] = 0;
        keys[VK_MENU as usize] = 0;
        if SetKeyboardState(keys.as_ptr()) == 0 {
            return Err("keyboard fixture");
        }
        let message = MSG {
            hwnd: GetFocus(),
            message: WM_KEYDOWN,
            wParam: vk as usize,
            lParam: 1,
            ..std::mem::zeroed()
        };
        if !panel.preprocess(&message) {
            DispatchMessageW(&message);
        }
        if SetKeyboardState(saved.as_ptr()) == 0 {
            return Err("keyboard restore");
        }
        Ok(panel.take_outcome())
    };
    resize(&mut panel, 420);
    let draft_field = panel.editor.texts[0];
    let save = panel.editor.save;
    let field = panel.editor.checks[8];
    if panel.take_outcome().is_some()
        || panel.editor.index.is_none()
        || !full(field)
        || !full(save)
        || get(save) != "保存"
    {
        return Err("initial footer");
    }
    let commands_before = panel.editor.general.shortcuts.clone();
    let draft = "CI 只读快捷指令草稿 🦊";
    put(draft_field, draft);
    unsafe {
        SetFocus(field);
    }
    if unsafe { GetFocus() } != field {
        return Err("initial focus");
    }
    let mut preceding = field;
    for _ in 0..8 {
        preceding = unsafe { GetFocus() };
        if key(&mut panel, VK_TAB, false)?.is_some() {
            return Err("Tab action");
        }
        if unsafe { GetFocus() } == save {
            break;
        }
    }
    if unsafe { GetFocus() } != save || !full(save) {
        return Err("Tab to Save");
    }

    // Resize while the same native HWND owns focus. Before the fix the
    // 361-DIP minimum form clips this button at 260 DIP with no focus event.
    resize(&mut panel, 260);
    if panel.take_outcome().is_some()
        || unsafe { GetFocus() } != save
        || !full(save)
        || get(draft_field) != draft
    {
        return Err("same focused Save clipped on shrink");
    }
    unsafe {
        msg(h, WM_VSCROLL, SB_TOP as usize, 0);
    }
    resize(&mut panel, 260);
    if panel.take_outcome().is_some()
        || unsafe { GetFocus() } != save
        || unsafe { scroll_info(h, SIF_POS).nPos } != 0
        || full(save)
    {
        return Err("same-size layout changed manual scroll");
    }
    resize(&mut panel, 230);
    if panel.take_outcome().is_some()
        || unsafe { GetFocus() } != save
        || unsafe { scroll_info(h, SIF_POS).nPos } != 0
        || full(save)
    {
        return Err("shrink changed an already manually scrolled position");
    }
    if key(&mut panel, VK_TAB, true)?.is_some()
        || unsafe { GetFocus() } != preceding
        || !full(preceding)
        || key(&mut panel, VK_TAB, false)?.is_some()
        || unsafe { GetFocus() } != save
        || !full(save)
    {
        return Err("reverse and forward Tab");
    }
    if !matches!(key(&mut panel, VK_ESCAPE, false)?, Some(Outcome::Back))
        || get(draft_field) != draft
        || panel.editor.general.shortcuts != commands_before
    {
        return Err("Escape or uncommitted draft");
    }
    Ok(())
}

fn exercise_shortcut_template(
    parent: HWND,
    dpi: i32,
    report: impl FnOnce(std::fmt::Arguments<'_>),
) -> bool {
    let mut seed = Settings::default();
    seed.shortcuts = vec![Shortcut {
        history_id: Some("3".repeat(32)),
        name: "CI 模板原件".into(),
        keyword: "qdoc-original".into(),
        path: r"C:\QingDock-CI\静态 参数.ps1".into(),
        args: vec![" 中文 🦊 ".into(), String::new(), String::new()],
        use_input: true,
        confirm: false,
        matchers: serde_json::from_str(
            r#"[
            {"Kind":"Regex","Value":" ^literal note$ "},
            {"Kind":"Regex","Value":"^note","Surfaces":["Selection"]},
            {"Kind":"Keyword","Value":"QdocAlias","Surfaces":["Launcher"]},
            {"Kind":"Url","Surfaces":["Selection"]}
        ]"#,
        )
        .expect("owned fixture rules"),
        file_extensions: vec!["png".into()],
    }];
    let another = Shortcut {
        history_id: Some("4".repeat(32)),
        name: "CI 第二份模板".into(),
        keyword: "qdoc-next".into(),
        ..seed.shortcuts[0].clone()
    };
    seed.shortcuts.push(another);
    let source = &seed.shortcuts[0];
    let template_row = seed.shortcuts.len();
    let Ok(mut panel) = Panel::open_area(
        parent,
        &seed,
        Path::new("."),
        Path::new("."),
        SettingsArea::Shortcuts,
    ) else {
        report(format_args!("settings shortcut template: opened=false"));
        return false;
    };
    panel.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let button = panel.editor.template_shortcut;
    let (name, key, save) = (
        panel.editor.texts[0],
        panel.editor.texts[1],
        panel.editor.save,
    );
    let native_button = unsafe {
        IsWindowVisible(button) != 0
            && IsWindowEnabled(button) != 0
            && GetWindowLongW(button, GWL_STYLE) as u32 & WS_TABSTOP != 0
    };
    let foreground = unsafe { GetForegroundWindow() == parent };
    let find = panel.editor.shortcut_find_edit;
    let next = panel.editor.shortcut_find_next;
    let search_visible = unsafe {
        IsWindowVisible(find) != 0
            && IsWindowVisible(next) != 0
            && settings_child_rect(panel.hwnd(), find)
                .zip(settings_child_rect(panel.hwnd(), next))
                .is_some_and(|(edit, button)| edit.right <= button.left && edit.top == button.top)
    };
    put(find, "QDOC-NEXT");
    let typing_kept = panel.take_outcome().is_none() && panel.shortcut_selected(0, source);
    put(name, "未保存原件");
    msg(next, BM_CLICK, 0, 0);
    let find_dirty = panel.take_outcome().is_none()
        && panel.shortcut_selected(0, source)
        && get(name) == "未保存原件"
        && get(panel.editor.err).contains("再查找其他指令");
    put(name, &source.name);
    msg(next, BM_CLICK, 0, 0);
    let find_trigger =
        panel.take_outcome().is_none() && panel.shortcut_selected(1, &seed.shortcuts[1]);
    put(find, "模板");
    unsafe {
        SetFocus(find);
    }
    let enter = MSG {
        hwnd: find,
        message: WM_KEYDOWN,
        wParam: VK_RETURN as usize,
        lParam: 1,
        ..unsafe { std::mem::zeroed() }
    };
    let find_wrap = panel.preprocess(&enter)
        && panel.take_outcome().is_none()
        && panel.shortcut_selected(0, source)
        && unsafe { GetFocus() == find };
    let held = MSG {
        lParam: 1 | (1 << 30),
        ..enter
    };
    let find_repeat = panel.preprocess(&held)
        && panel.take_outcome().is_none()
        && panel.shortcut_selected(0, source);
    put(find, "qdoc-no-result");
    msg(next, BM_CLICK, 0, 0);
    let find_missing = panel.take_outcome().is_none()
        && panel.shortcut_selected(0, source)
        && get(panel.editor.err) == "没有匹配的快捷指令。";
    put(name, "未保存原件");
    msg(button, BM_CLICK, 0, 0);
    let dirty_untouched = panel.take_outcome().is_none()
        && panel.editor.general.shortcuts == seed.shortcuts
        && get(name) == "未保存原件"
        && get(panel.editor.err) == "请先保存或恢复这条指令的修改，再新建。";
    put(name, &source.name);
    msg(button, BM_CLICK, 0, 0);
    let staged_row = panel.take_outcome().is_none()
        && panel
            .editor
            .shortcut_template
            .as_ref()
            .is_some_and(|draft| draft.row == template_row)
        && panel.editor.index == Some(template_row)
        && get(key).is_empty();
    let stage_focus = unsafe { GetFocus() == key && IsWindowEnabled(button) == 0 };
    let staged_literal = panel
        .editor
        .general
        .shortcuts
        .get(template_row)
        .is_some_and(|draft| {
            draft.history_id.is_none()
                && draft.matchers.is_empty()
                && draft.confirm
                && !draft.use_input
                && draft.path == source.path
                && draft.args == source.args
                && draft.file_extensions.is_empty()
        })
        && get(panel.editor.texts[FILE_EXTENSIONS_FIELD]).is_empty()
        && !panel.editor.checked(7)
        && panel.editor.checked(8);
    put(find, "qdoc-original");
    msg(next, BM_CLICK, 0, 0);
    let find_template = panel.take_outcome().is_none()
        && panel.editor.index == Some(template_row)
        && get(key).is_empty()
        && get(panel.editor.err) == "先填写新指令的关键字，或取消草稿。";
    msg(save, BM_CLICK, 0, 0);
    let blank_refused = panel.take_outcome().is_none() && get(panel.editor.err).contains("关键字");
    put(key, "qDOCalIAS");
    panel.select_shortcut_history_row_fixture(0);
    let moved = panel.take_outcome().is_none() && panel.editor.index == Some(0);
    msg(save, BM_CLICK, 0, 0);
    let duplicate_refused = panel.take_outcome().is_none()
        && get(panel.editor.err) == "新指令的关键字已被使用，请换一个。"
        && panel.editor.general.shortcuts.first() == Some(source);
    panel.select_shortcut_history_row_fixture(template_row);
    let restored = panel.take_outcome().is_none() && get(key) == "qDOCalIAS";
    let original_exact = panel.editor.general.shortcuts.first() == Some(source);
    put(key, "qdoc-copy");
    msg(save, BM_CLICK, 0, 0);
    let saved = matches!(panel.take_outcome(), Some(Outcome::Save(draft))
        if draft.settings.shortcuts.get(..template_row) == Some(seed.shortcuts.as_slice())
            && draft.settings.shortcuts.get(template_row).is_some_and(|item|
                item.keyword == "qdoc-copy" && item.path == source.path && item.args == source.args
                    && item.confirm && !item.use_input && item.history_id.is_none()
                    && item.matchers.is_empty() && item.file_extensions.is_empty()));
    report(format_args!(
        "settings shortcut find: visible={search_visible} typing_kept={typing_kept} dirty_refused={find_dirty} trigger={find_trigger} wraps={find_wrap} repeat_ignored={find_repeat} missing={find_missing} template_kept={find_template}\nsettings shortcut template: foreground={foreground} button={native_button} dirty_refused={dirty_untouched} staged_row={staged_row} stage_focus={stage_focus} staged_literal={staged_literal} blank_refused={blank_refused} moved={moved} duplicate_refused={duplicate_refused} restored={restored} original_exact={original_exact} saved={saved}"
    ));
    search_visible
        && typing_kept
        && find_dirty
        && find_trigger
        && find_wrap
        && find_repeat
        && find_missing
        && find_template
        && native_button
        && dirty_untouched
        && staged_row
        && stage_focus
        && staged_literal
        && blank_refused
        && moved
        && duplicate_refused
        && restored
        && original_exact
        && saved
}

fn exercise_vision_policy(
    parent: HWND,
    dpi: i32,
    report: &impl Fn(std::fmt::Arguments<'_>),
) -> bool {
    let initial = Settings::default();
    let Ok(mut panel) = Panel::open_area(
        parent,
        &initial,
        Path::new("."),
        Path::new("."),
        SettingsArea::Anywhere,
    ) else {
        return false;
    };
    panel.set_bounds(0, 0, 560 * dpi / 96, 520 * dpi / 96);
    let provider_mode = panel.select_category_fixture(Mode::Providers)
        && panel.take_outcome().is_none()
        && panel.editor.mode == Mode::Providers
        && panel.editor.index == Some(0);
    let checkbox = panel.editor.checks[PROVIDER_VISION_FIELD];
    unsafe {
        SetFocus(checkbox);
    }
    let provider_focus = unsafe { GetFocus() == checkbox && IsWindowVisible(checkbox) != 0 };
    msg(checkbox, BM_CLICK, 0, 0);
    let marked = panel.take_outcome().is_none()
        && provider_focus
        && panel.editor.vision_draft.is_some()
        && panel.editor.general.vision_connections.is_empty();
    let preset_mode = panel.select_category_fixture(Mode::Agents)
        && panel.take_outcome().is_none()
        && panel.editor.mode == Mode::Agents
        && panel.editor.index == Some(0);
    let preset = panel.editor.dispatch_picker;
    msg(preset, CB_SETCURSEL, 1, 0); // Compose, not a request
    msg(
        panel.hwnd(),
        WM_COMMAND,
        PRESET_TEXT_DISPATCH as usize | (CBN_SELCHANGE as usize) << 16,
        preset as isize,
    );
    let image = panel.editor.checks[DISPATCH_IMAGE_FIELD];
    let offered = panel.take_outcome().is_none()
        && panel.editor.dispatch_choice() == Some(Some(TextDispatchMode::Compose))
        && unsafe { IsWindowVisible(image) != 0 && IsWindowEnabled(image) != 0 }
        && !panel.editor.checked(DISPATCH_HOME_FIELD)
        && !panel.editor.checked(DISPATCH_PICK_FIELD);
    unsafe {
        SetFocus(image);
    }
    msg(image, BM_CLICK, 0, 0);
    let image_checked =
        panel.take_outcome().is_none() && panel.editor.checked(DISPATCH_IMAGE_FIELD);
    msg(panel.editor.save, BM_CLICK, 0, 0);
    let staged = matches!(panel.take_outcome(), Some(Outcome::Save(draft))
        if draft.settings.presets[0].text_dispatch == Some(TextDispatch {
            mode: TextDispatchMode::Compose, home: false, super_panel: false, question_image: true,
            super_panel_file_body: false,
            super_panel_file_direct: false,
            super_panel_png: false,
            super_panel_png_direct: false,
            super_panel_jpeg: false,
            super_panel_jpeg_direct: false,
            super_panel_jpeg_downsample: false,
        }) && draft.settings.question_image_target(&draft.settings.presets[0]).is_some()
        && draft.settings.presets[1..] == initial.presets[1..] && draft.settings.providers == initial.providers);
    report(format_args!("preset image settings: provider={provider_mode} focus={provider_focus} marked={marked} preset={preset_mode} offered={offered} checked={image_checked} staged={staged}"));
    provider_mode && marked && preset_mode && offered && image_checked && staged
}

fn exercise_file_body_policy(
    parent: HWND,
    dpi: i32,
    report: &impl Fn(std::fmt::Arguments<'_>),
) -> bool {
    let initial = Settings::default();
    let Ok(mut panel) = Panel::open_area(
        parent,
        &initial,
        Path::new("."),
        Path::new("."),
        SettingsArea::Anywhere,
    ) else {
        return false;
    };
    let file = panel.editor.checks[DISPATCH_FILE_BODY_FIELD];
    panel.set_bounds(0, 0, 560 * dpi / 96, 540 * dpi / 96);
    let default_off = unsafe { IsWindowVisible(file) != 0 && IsWindowEnabled(file) == 0 }
        && !panel.editor.checked(DISPATCH_FILE_BODY_FIELD);
    let clean = panel.anywhere_draft_unchanged(
        &initial.providers,
        &initial.presets,
        &initial.vision_connections,
    );
    let choice = panel.editor.dispatch_picker;
    let choose = |panel: &mut Panel, row, mode| {
        msg(choice, CB_SETCURSEL, row, 0);
        msg(
            panel.hwnd(),
            WM_COMMAND,
            PRESET_TEXT_DISPATCH as usize | (CBN_SELCHANGE as usize) << 16,
            choice as isize,
        );
        panel.take_outcome().is_none() && panel.editor.dispatch_choice() == Some(Some(mode))
    };
    let offered = choose(&mut panel, 1, TextDispatchMode::Compose)
        && unsafe { IsWindowVisible(file) != 0 && IsWindowEnabled(file) != 0 };
    unsafe {
        SetFocus(file);
    }
    msg(file, BM_CLICK, 0, 0);
    let checked = panel.take_outcome().is_none()
        && panel.editor.checked(DISPATCH_FILE_BODY_FIELD)
        && panel.editor.general.presets[0].text_dispatch.is_none();
    let prompt = panel.editor.text_at(AGENT_PROMPT_FIELD);
    if core::EXPLORER_DIRECT_FILE_PREVIEW_READY {
        put(prompt, "");
    }
    let direct_disabled = choose(&mut panel, 2, TextDispatchMode::Direct)
        && unsafe { IsWindowEnabled(file) == 0 }
        && !panel.editor.checked(DISPATCH_FILE_BODY_FIELD);
    let direct_staged = if core::EXPLORER_DIRECT_FILE_PREVIEW_READY {
        put(prompt, "简述文件内容。");
        msg(
            panel.hwnd(),
            WM_COMMAND,
            PARAGRAPH_EDIT as usize | (EDIT_CHANGED as usize) << 16,
            prompt as isize,
        );
        let offered = panel.take_outcome().is_none()
            && unsafe { IsWindowEnabled(file) != 0 }
            && get(file) == "超级面板 TXT/MD（直发前确认）"
            && !panel.editor.checked(DISPATCH_FILE_BODY_FIELD);
        unsafe {
            SetFocus(file);
        }
        msg(file, BM_CLICK, 0, 0);
        let captured = panel.take_outcome().is_none()
            && panel.editor.capture().is_ok()
            && panel.editor.general.presets[0]
                .text_dispatch
                .is_some_and(|policy| {
                    policy.super_panel_file_direct
                        && !policy.super_panel_file_body
                        && !policy.super_panel_png
                })
            && panel
                .editor
                .general
                .super_panel_direct_file_provider(&panel.editor.general.presets[0])
                .is_some();
        panel.editor.general.presets[0] = initial.presets[0].clone();
        put(
            prompt,
            &initial.presets[0].system_prompt.replace('\n', "\r\n"),
        );
        offered && captured
    } else {
        true
    };
    let recheck = choose(&mut panel, 1, TextDispatchMode::Compose)
        && !panel.editor.checked(DISPATCH_FILE_BODY_FIELD);
    unsafe {
        SetFocus(file);
    }
    msg(file, BM_CLICK, 0, 0);
    msg(panel.editor.save, BM_CLICK, 0, 0);
    let staged = matches!(panel.take_outcome(), Some(Outcome::Save(draft))
        if draft.settings.presets[0].text_dispatch == Some(TextDispatch {
            mode: TextDispatchMode::Compose, home: false, super_panel: false, question_image: false,
            super_panel_file_body: true,
            super_panel_file_direct: false,
            super_panel_png: false,
            super_panel_png_direct: false,
            super_panel_jpeg: false,
            super_panel_jpeg_direct: false,
            super_panel_jpeg_downsample: false,
        }) && draft.settings.super_panel_file_body_provider(&draft.settings.presets[0]).is_some()
        && draft.settings.presets[1..] == initial.presets[1..] && draft.settings.providers == initial.providers);
    report(format_args!("preset file settings: default_off={default_off} clean={clean} compose={offered} checked={checked} direct_disabled={direct_disabled} direct_staged={direct_staged} requires_recheck={recheck} staged={staged}"));
    default_off
        && clean
        && offered
        && checked
        && direct_disabled
        && direct_staged
        && recheck
        && staged
}

fn exercise_panel_png_policy(
    parent: HWND,
    dpi: i32,
    report: &impl Fn(std::fmt::Arguments<'_>),
) -> bool {
    let initial = Settings::default();
    let Ok(mut panel) = Panel::open_area(
        parent,
        &initial,
        Path::new("."),
        Path::new("."),
        SettingsArea::Anywhere,
    ) else {
        return false;
    };
    let png = panel.editor.checks[DISPATCH_PANEL_PNG_FIELD];
    let jpeg = panel.editor.checks[DISPATCH_PANEL_JPEG_FIELD];
    let large_jpeg = panel.editor.checks[DISPATCH_PANEL_LARGE_JPEG_FIELD];
    panel.set_bounds(0, 0, 560 * dpi / 96, 570 * dpi / 96);
    let default_off = unsafe { IsWindowVisible(png) != 0 && IsWindowEnabled(png) == 0 }
        && !panel.editor.checked(DISPATCH_PANEL_PNG_FIELD);
    let jpeg_defaults_off = unsafe {
        IsWindowVisible(jpeg) != 0
            && IsWindowEnabled(jpeg) == 0
            && IsWindowVisible(large_jpeg) != 0
            && IsWindowEnabled(large_jpeg) == 0
    } && !panel.editor.checked(DISPATCH_PANEL_JPEG_FIELD)
        && !panel.editor.checked(DISPATCH_PANEL_LARGE_JPEG_FIELD);
    let choice = panel.editor.dispatch_picker;
    let choose = |panel: &mut Panel, row, mode| {
        msg(choice, CB_SETCURSEL, row, 0);
        msg(
            panel.hwnd(),
            WM_COMMAND,
            PRESET_TEXT_DISPATCH as usize | (CBN_SELCHANGE as usize) << 16,
            choice as isize,
        );
        panel.take_outcome().is_none() && panel.editor.dispatch_choice() == Some(Some(mode))
    };
    let no_vision = choose(&mut panel, 1, TextDispatchMode::Compose)
        && unsafe {
            IsWindowVisible(png) != 0
                && IsWindowEnabled(png) == 0
                && IsWindowEnabled(jpeg) == 0
                && IsWindowEnabled(panel.editor.checks[DISPATCH_FILE_BODY_FIELD]) != 0
        };
    let Ok(mark) = VisionConnection::for_provider(&initial.providers[0]) else {
        return false;
    };
    panel.editor.general.vision_connections.push(mark); // owned config fixture; no file or network
    panel.editor.refresh_dispatch_controls();
    let vision =
        unsafe { IsWindowEnabled(png) != 0 } && !panel.editor.checked(DISPATCH_PANEL_PNG_FIELD);
    let jpeg_compose = unsafe { IsWindowVisible(jpeg) != 0 && IsWindowEnabled(jpeg) != 0 }
        && !panel.editor.checked(DISPATCH_PANEL_JPEG_FIELD);
    unsafe {
        SetFocus(jpeg);
    }
    msg(jpeg, BM_CLICK, 0, 0);
    let jpeg_staged = panel.take_outcome().is_none()
        && panel.editor.checked(DISPATCH_PANEL_JPEG_FIELD)
        && !panel.editor.checked(DISPATCH_PANEL_PNG_FIELD)
        && panel.editor.capture().is_ok()
        && panel.editor.general.presets[0]
            .text_dispatch
            .is_some_and(|policy| {
                policy.super_panel_jpeg
                    && !policy.super_panel_jpeg_direct
                    && !policy.super_panel_jpeg_downsample
                    && !policy.super_panel_png
                    && !policy.super_panel_png_direct
            })
        && panel
            .editor
            .general
            .super_panel_jpeg_target(&panel.editor.general.presets[0])
            .is_some();
    let large_off = unsafe { IsWindowEnabled(large_jpeg) != 0 }
        && !panel.editor.checked(DISPATCH_PANEL_LARGE_JPEG_FIELD);
    unsafe {
        SetFocus(large_jpeg);
    }
    msg(large_jpeg, BM_CLICK, 0, 0);
    let large_staged = panel.take_outcome().is_none()
        && panel.editor.checked(DISPATCH_PANEL_LARGE_JPEG_FIELD)
        && panel.editor.capture().is_ok()
        && panel.editor.general.presets[0]
            .text_dispatch
            .is_some_and(|policy| {
                policy.super_panel_jpeg
                    && policy.super_panel_jpeg_downsample
                    && !policy.super_panel_png
                    && !policy.super_panel_jpeg_direct
            });
    unsafe {
        SetFocus(jpeg);
    }
    msg(jpeg, BM_CLICK, 0, 0);
    let large_cleared = panel.take_outcome().is_none()
        && !panel.editor.checked(DISPATCH_PANEL_LARGE_JPEG_FIELD)
        && unsafe { IsWindowEnabled(large_jpeg) == 0 };
    // The fixture only staged a draft. Keep exercising the original PNG
    // controls with the same baseline and no Settings/config write.
    panel.editor.general.presets[0] = initial.presets[0].clone();
    unsafe {
        SetFocus(png);
    }
    msg(png, BM_CLICK, 0, 0);
    let checked = panel.take_outcome().is_none() && panel.editor.checked(DISPATCH_PANEL_PNG_FIELD);
    let prompt = panel.editor.text_at(AGENT_PROMPT_FIELD);
    if core::EXPLORER_DIRECT_PNG_PREVIEW_READY {
        put(prompt, "");
    }
    let direct_disabled = choose(&mut panel, 2, TextDispatchMode::Direct)
        && unsafe { IsWindowEnabled(png) == 0 && IsWindowEnabled(jpeg) == 0 }
        && !panel.editor.checked(DISPATCH_PANEL_PNG_FIELD)
        && !panel.editor.checked(DISPATCH_PANEL_JPEG_FIELD)
        && !panel.editor.checked(DISPATCH_PANEL_LARGE_JPEG_FIELD)
        && unsafe {
            IsWindowEnabled(panel.editor.checks[DISPATCH_IMAGE_FIELD]) != 0
                && IsWindowEnabled(large_jpeg) == 0
        };
    let direct_staged = if core::EXPLORER_DIRECT_PNG_PREVIEW_READY {
        put(prompt, "描述这张图片。");
        msg(
            panel.hwnd(),
            WM_COMMAND,
            PARAGRAPH_EDIT as usize | (EDIT_CHANGED as usize) << 16,
            prompt as isize,
        );
        let offered = panel.take_outcome().is_none()
            && unsafe { IsWindowEnabled(png) != 0 }
            && get(png) == "超级面板 PNG（直发前确认）"
            && !panel.editor.checked(DISPATCH_PANEL_PNG_FIELD);
        unsafe {
            SetFocus(png);
        }
        msg(png, BM_CLICK, 0, 0);
        let checked =
            panel.take_outcome().is_none() && panel.editor.checked(DISPATCH_PANEL_PNG_FIELD);
        let name = panel.editor.texts[0];
        put(name, "普通\u{202e}预设");
        let ambiguous_refused = panel
            .editor
            .capture()
            .is_err_and(|error| error.contains("文件直发的预设名称"));
        put(name, &initial.presets[0].name);
        let staged = panel.editor.capture().is_ok()
            && panel.editor.general.presets[0]
                .text_dispatch
                .is_some_and(|policy| {
                    policy.super_panel_png_direct
                        && !policy.super_panel_png
                        && !policy.super_panel_file_direct
                })
            && panel
                .editor
                .general
                .super_panel_direct_png_target(&panel.editor.general.presets[0])
                .is_some();
        panel.editor.general.presets[0] = initial.presets[0].clone();
        put(
            prompt,
            &initial.presets[0].system_prompt.replace('\n', "\r\n"),
        );
        Some(offered && checked && ambiguous_refused && staged)
    } else {
        None
    };
    put(prompt, "描述这张图片。");
    msg(
        panel.hwnd(),
        WM_COMMAND,
        PARAGRAPH_EDIT as usize | (EDIT_CHANGED as usize) << 16,
        prompt as isize,
    );
    let jpeg_direct_offered = panel.take_outcome().is_none()
        && unsafe { IsWindowVisible(jpeg) != 0 && IsWindowEnabled(jpeg) != 0 }
        && get(jpeg) == "超级面板 JPG/JPEG（直发前确认）"
        && !panel.editor.checked(DISPATCH_PANEL_JPEG_FIELD);
    if panel.editor.checked(DISPATCH_PANEL_PNG_FIELD) {
        unsafe {
            SetFocus(png);
        }
        msg(png, BM_CLICK, 0, 0);
    }
    let png_off = panel.take_outcome().is_none() && !panel.editor.checked(DISPATCH_PANEL_PNG_FIELD);
    unsafe {
        SetFocus(jpeg);
    }
    msg(jpeg, BM_CLICK, 0, 0);
    let jpeg_direct_staged = panel.take_outcome().is_none()
        && panel.editor.checked(DISPATCH_PANEL_JPEG_FIELD)
        && panel.editor.capture().is_ok()
        && panel.editor.general.presets[0]
            .text_dispatch
            .is_some_and(|policy| {
                policy.super_panel_jpeg_direct
                    && !policy.super_panel_jpeg
                    && !policy.super_panel_png
                    && !policy.super_panel_png_direct
            })
        && panel
            .editor
            .general
            .super_panel_direct_jpeg_target(&panel.editor.general.presets[0])
            .is_some();
    panel.editor.general.presets[0] = initial.presets[0].clone();
    // The same visual checkbox becomes a different grant on mode change.
    let compose = choose(&mut panel, 1, TextDispatchMode::Compose)
        && !panel.editor.checked(DISPATCH_PANEL_PNG_FIELD)
        && !panel.editor.checked(DISPATCH_PANEL_JPEG_FIELD);
    put(
        prompt,
        &initial.presets[0].system_prompt.replace('\n', "\r\n"),
    );
    unsafe {
        SetFocus(png);
    }
    msg(png, BM_CLICK, 0, 0);
    msg(panel.editor.save, BM_CLICK, 0, 0);
    let staged = matches!(panel.take_outcome(), Some(Outcome::Save(draft))
        if draft.settings.presets[0].text_dispatch == Some(TextDispatch {
            mode: TextDispatchMode::Compose, home: false, super_panel: false, question_image: false,
            super_panel_file_body: false, super_panel_file_direct: false, super_panel_png: true, super_panel_png_direct: false,
            super_panel_jpeg: false,
            super_panel_jpeg_direct: false,
            super_panel_jpeg_downsample: false,
        }) && draft.settings.super_panel_png_target(&draft.settings.presets[0]).is_some()
        && draft.settings.presets[1..] == initial.presets[1..] && draft.settings.providers == initial.providers);
    report(format_args!("preset panel PNG settings: default_off={default_off} missing_vision={no_vision} vision={vision} checked={checked} direct_disabled={direct_disabled} direct_staged={direct_staged:?} compose={compose} staged={staged} jpeg_defaults_off={jpeg_defaults_off} jpeg_compose={jpeg_compose} jpeg_staged={jpeg_staged} jpeg_direct_offered={jpeg_direct_offered} jpeg_direct_staged={jpeg_direct_staged} png_off={png_off} large_off={large_off} large_staged={large_staged} large_cleared={large_cleared}"));
    default_off
        && no_vision
        && vision
        && checked
        && jpeg_defaults_off
        && jpeg_compose
        && jpeg_staged
        && direct_disabled
        && direct_staged != Some(false)
        && jpeg_direct_offered
        && png_off
        && jpeg_direct_staged
        && compose
        && staged
        && large_off
        && large_staged
        && large_cleared
}

pub fn smoke(parent: HWND, current: &Settings, report: impl Fn(std::fmt::Arguments<'_>)) -> bool {
    let Ok(mut panel) = Panel::open(parent, current, Path::new("."), Path::new(".")) else {
        return false;
    };
    let global = MSG {
        hwnd: parent,
        message: WM_HOTKEY,
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { GetParent(panel.hwnd()) != parent || IsWindowEnabled(parent) == 0 }
        || panel.owns_message(&global)
        || panel.preprocess(&global)
    {
        return false;
    }
    let dpi = unsafe { GetDpiForWindow(panel.hwnd()).max(96) as i32 };
    // Keep the earlier standalone 510x400 window's compact client footprint.
    panel.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let ui = &mut panel.editor;
    let compact_plugins = unsafe {
        let mut client = RECT::default();
        GetClientRect(ui.h, &mut client) != 0
            && GetWindowLongW(ui.plugins, GWL_STYLE) as u32 & (WS_VISIBLE | WS_TABSTOP)
                == (WS_VISIBLE | WS_TABSTOP)
            && get(ui.plugins) == "插件管理"
            && settings_child_rect(ui.h, ui.cat)
                .zip(settings_child_rect(ui.h, ui.plugins))
                .is_some_and(|(cat, button)| {
                    cat.right < button.left
                        && button.right <= client.right
                        && button.top >= 0
                        && button.bottom <= client.bottom
                        && button.right - button.left >= 80 * dpi / 96
                })
    };
    let old_clipboard = ui.checked(6);
    let old_translation = ui.checked(7);
    ui.flag(6, false);
    ui.flag(7, true);
    if !compact_plugins
        || !ui.custom_checks
        || ui.checked(6)
        || !ui.checked(7)
        || !smoke_accessible_name(ui.texts[0], "启动器快捷键")
        || !smoke_accessible_name(ui.texts[1], "划词快捷键")
    {
        return false;
    }
    ui.flag(6, old_clipboard);
    ui.flag(7, old_translation);
    panel.park(current);
    let Ok(mut commands) = Panel::open_area(
        parent,
        current,
        Path::new("."),
        Path::new("."),
        SettingsArea::Shortcuts,
    ) else {
        return false;
    };
    commands.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let ui = &commands.editor;
    if ui.mode != Mode::Commands || ui.index.is_none() {
        return false;
    }
    unsafe {
        let mut script: RECT = std::mem::zeroed();
        let mut save: RECT = std::mem::zeroed();
        let mut error_row: RECT = std::mem::zeroed();
        let mut last: RECT = std::mem::zeroed();
        let mut path: RECT = std::mem::zeroed();
        if GetWindowRect(ui.script_editor, &mut script) == 0
            || GetWindowRect(ui.save, &mut save) == 0
            || GetWindowRect(ui.err, &mut error_row) == 0
            || GetWindowRect(ui.checks[8], &mut last) == 0
            || GetWindowRect(ui.texts[2], &mut path) == 0
            || path.right - path.left < 150 * dpi / 96
            || script.top < path.bottom
            || last.bottom > error_row.top
            || error_row.bottom > save.top
        {
            return false;
        }
    }
    // Emulate a short work area without altering the runner's monitor settings.
    // This tests real positioning/focus. It does not set a different monitor DPI.
    commands.set_bounds(0, 0, 490 * dpi / 96, 260 * dpi / 96);
    let h = commands.hwnd();
    let field = commands.editor.checks[8];
    let save = commands.editor.save;
    let top = commands.editor.cat;
    let short_layout = unsafe {
        let info = scroll_info(h, SIF_ALL);
        let view = info.nPage as i32;
        let init = scroll_limit(&info) > 0
            && info.nPos == 0
            && GetWindowLongW(h, GWL_STYLE) as u32 & WS_VSCROLL != 0
            && settings_child_rect(h, save).is_some_and(|r| r.top >= view);
        let wheel_down = ((-120i16 as u16 as u32) << 16) as usize;
        msg(h, WM_MOUSEWHEEL, wheel_down, 0);
        let wheel = scroll_info(h, SIF_ALL).nPos > 0;
        msg(h, WM_VSCROLL, SB_BOTTOM as usize, 0);
        let bottom = settings_child_rect(h, save).is_some_and(|r| r.top >= 0 && r.bottom <= view);
        msg(h, WM_VSCROLL, SB_TOP as usize, 0);
        let returns = scroll_info(h, SIF_ALL).nPos == 0
            && settings_child_rect(h, top).is_some_and(|r| r.top >= 0 && r.bottom <= view);
        SetFocus(field);
        let focused = GetFocus() == field;
        let _ = commands.take_outcome();
        let revealed =
            settings_child_rect(h, field).is_some_and(|r| r.top >= 0 && r.bottom <= view);
        SetFocus(top);
        let _ = commands.take_outcome();
        init && wheel && bottom && returns && focused && revealed
    };
    commands.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let normal_layout = unsafe {
        GetWindowLongW(h, GWL_STYLE) as u32 & WS_VSCROLL == 0 && scroll_info(h, SIF_ALL).nPos == 0
    };
    if !short_layout || !normal_layout {
        return false;
    }
    commands.set_bounds(0, 0, 760 * dpi / 96, 420 * dpi / 96);
    let ui = &commands.editor;
    let wide_form = ui.mode == Mode::Commands
        && ui.category() == ui.rail
        && msg(ui.cat, CB_GETCURSEL, 0, 0) == 0
        && unsafe {
            GetWindowLongW(ui.texts[2], GWL_STYLE) & ES_MULTILINE as i32 == 0
                && GetWindowLongW(ui.text_at(3), GWL_STYLE) & ES_MULTILINE as i32 != 0
        };
    drop(commands);
    if !exercise_shortcut_template(parent, dpi, &report) {
        return false;
    }

    let mut anywhere_seed = Settings::default();
    let literal_prompt = "CI 第一行\r\n原换行与尾空格  🦊";
    anywhere_seed.presets[1].system_prompt = literal_prompt.into();
    let Ok(mut anywhere) = Panel::open_area(
        parent,
        &anywhere_seed,
        Path::new("."),
        Path::new("."),
        SettingsArea::Anywhere,
    ) else {
        return false;
    };
    anywhere.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let ui = &mut anywhere.editor;
    if ui.mode != Mode::Agents || ui.index != Some(0) {
        return false;
    }
    let mode = ui.dispatch_picker;
    let legacy_dispatch = ui.dispatch_choice() == Some(None)
        && unsafe {
            IsWindowVisible(mode) != 0 && IsWindowEnabled(ui.checks[DISPATCH_HOME_FIELD]) == 0
        }
        && get(ui.dispatch_label) == "预设使用方式"
        && ui.pristine_plugin(&anywhere_seed);
    msg(mode, CB_SETCURSEL, 1, 0); // Compose
    msg(
        ui.h,
        WM_COMMAND,
        PRESET_TEXT_DISPATCH as usize | (CBN_SELCHANGE as usize) << 16,
        mode as isize,
    );
    let no_commit = anywhere.take_outcome().is_none();
    let ui = &mut anywhere.editor;
    let composing_dispatch = ui.dispatch_choice() == Some(Some(TextDispatchMode::Compose))
        && !ui.checked(DISPATCH_HOME_FIELD)
        && !ui.checked(DISPATCH_PICK_FIELD)
        && unsafe {
            IsWindowEnabled(ui.checks[DISPATCH_HOME_FIELD]) != 0
                && GetNextDlgTabItem(ui.h, mode, 0) == ui.checks[DISPATCH_HOME_FIELD]
                && GetNextDlgTabItem(ui.h, ui.checks[DISPATCH_HOME_FIELD], 0)
                    == ui.checks[DISPATCH_PICK_FIELD]
        }
        && !ui.pristine_plugin(&anywhere_seed)
        && ui.general.presets == anywhere_seed.presets;
    let toggle = ui.match_toggle;
    let sample = ui.match_sample;
    let check = ui.match_check;
    let output = ui.match_result;
    ui.flag(DISPATCH_HOME_FIELD, true);
    ui.flag(DISPATCH_PICK_FIELD, true);
    msg(toggle, BM_CLICK, 0, 0);
    let opened = anywhere.take_outcome().is_none() && anywhere.editor.match_open;
    put(sample, "今天开会");
    msg(check, BM_CLICK, 0, 0);
    let checked = anywhere.take_outcome().is_none();
    let shown = get(output);
    let provider = &anywhere_seed.providers[0];
    let staged_trial = opened
        && checked
        && shown.contains("打开草稿")
        && shown.contains(&provider.id)
        && shown.contains(&provider.model)
        && shown.contains("正文 4 字符")
        && shown.contains("上下文 4 字符")
        && !shown.contains("今天开会")
        && !shown.contains(&provider.url)
        && !shown.contains(&anywhere_seed.presets[0].system_prompt)
        && anywhere.editor.general.presets == anywhere_seed.presets;
    let editor_hwnd = anywhere.hwnd();
    let stage_mode = |value| {
        msg(mode, CB_SETCURSEL, value, 0);
        msg(
            editor_hwnd,
            WM_COMMAND,
            PRESET_TEXT_DISPATCH as usize | (CBN_SELCHANGE as usize) << 16,
            mode as isize,
        );
    };
    stage_mode(2); // Direct
    msg(check, BM_CLICK, 0, 0);
    let direct_trial =
        anywhere.take_outcome().is_none() && get(output).contains("直接发送（需要时先确认）");
    // Valid connection, but its configured model cannot be fully disclosed for Direct.
    let long_model = "n".repeat(97);
    anywhere.editor.general.providers[0]
        .model
        .clone_from(&long_model);
    msg(check, BM_CLICK, 0, 0);
    let blocked = anywhere.take_outcome().is_none();
    let shown = get(output);
    let long_target_blocked = blocked
        && shown.contains("直接发送不可用")
        && shown.contains("无法明确显示发送目标")
        && shown.contains("正文 4 字符")
        && shown.contains("上下文 4 字符")
        && !shown.contains(&long_model)
        && anywhere.editor.general.providers[0].model == long_model
        && anywhere.editor.general.presets == anywhere_seed.presets;
    anywhere.editor.general.providers[0]
        .model
        .clone_from(&provider.model);
    stage_mode(1); // Compose for the rest of the settings smoke.
    let compose_restored = anywhere.take_outcome().is_none()
        && anywhere.editor.dispatch_choice() == Some(Some(TextDispatchMode::Compose));
    msg(sample, EM_SETSEL, 0, 0);
    let edit = wide("新");
    msg(
        sample,
        windows_sys::Win32::UI::Controls::EM_REPLACESEL,
        1,
        edit.as_ptr() as isize,
    );
    let fresh_required = anywhere.take_outcome().is_none() && get(output).contains("已变更");
    msg(toggle, BM_CLICK, 0, 0);
    let trial_ok = anywhere.take_outcome().is_none()
        && !anywhere.editor.match_open
        && get(sample).is_empty()
        && staged_trial
        && direct_trial
        && long_target_blocked
        && compose_restored
        && fresh_required;
    report(format_args!("preset staged local text trial: {trial_ok}; opened={opened} checked={checked} dual_entry={staged_trial} direct={direct_trial} long_target_blocked={long_target_blocked} compose_restored={compose_restored} invalidated={fresh_required}"));
    let ui = &mut anywhere.editor;
    ui.flag(DISPATCH_HOME_FIELD, false);
    ui.flag(DISPATCH_PICK_FIELD, true);
    let choose_row = |ui: &mut Editor, row| {
        msg(ui.list, LB_SETCURSEL, row, 0);
        ui.event(Event::Command(LIST, ON_SEL)).is_ok() && ui.index == Some(row)
    };
    let compose_policy = Some(TextDispatch {
        mode: TextDispatchMode::Compose,
        home: false,
        super_panel: true,
        question_image: false,
        super_panel_file_body: false,
        super_panel_file_direct: false,
        super_panel_png: false,
        super_panel_png_direct: false,
        super_panel_jpeg: false,
        super_panel_jpeg_direct: false,
        super_panel_jpeg_downsample: false,
    });
    let direct_policy = Some(TextDispatch {
        mode: TextDispatchMode::Direct,
        home: true,
        super_panel: false,
        question_image: false,
        super_panel_file_body: false,
        super_panel_file_direct: false,
        super_panel_png: false,
        super_panel_png_direct: false,
        super_panel_jpeg: false,
        super_panel_jpeg_direct: false,
        super_panel_jpeg_downsample: false,
    });
    let separate_dispatch = choose_row(ui, 1)
        && ui.general.presets[0].text_dispatch == compose_policy
        && ui.dispatch_choice() == Some(None);
    msg(mode, CB_SETCURSEL, 2, 0); // Direct
    let direct_edit = ui
        .event(Event::Command(PRESET_TEXT_DISPATCH, CBN_SELCHANGE as u16))
        .is_ok();
    ui.flag(DISPATCH_HOME_FIELD, true);
    put(ui.texts[3], "https://example.invalid/");
    let incompatible_kept = ui.capture().is_err()
        && ui.dispatch_choice() == Some(Some(TextDispatchMode::Direct))
        && ui.checked(DISPATCH_HOME_FIELD)
        && ui.general.presets[1] == anywhere_seed.presets[1];
    put(ui.texts[3], "");
    let back_to_compose = choose_row(ui, 0)
        && ui.dispatch_choice() == Some(Some(TextDispatchMode::Compose))
        && !ui.checked(DISPATCH_HOME_FIELD)
        && ui.checked(DISPATCH_PICK_FIELD)
        && ui.general.presets[1].text_dispatch == direct_policy
        && ui.general.presets[1].system_prompt == literal_prompt;
    anywhere.park(&anywhere_seed);
    let draft_parked = !anywhere.pristine_when_parked();
    anywhere.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let ui = &mut anywhere.editor;
    let dispatch_retained = ui.dispatch_choice() == Some(Some(TextDispatchMode::Compose))
        && !ui.checked(DISPATCH_HOME_FIELD)
        && ui.checked(DISPATCH_PICK_FIELD);
    let dispatch_ok = trial_ok
        && legacy_dispatch
        && no_commit
        && composing_dispatch
        && separate_dispatch
        && direct_edit
        && incompatible_kept
        && back_to_compose
        && draft_parked
        && dispatch_retained;
    report(format_args!("preset text settings: legacy={legacy_dispatch} no_commit={no_commit} compose={composing_dispatch} separate={separate_dispatch} direct={direct_edit} incompatible_kept={incompatible_kept} row_return={back_to_compose} parked={draft_parked} retained={dispatch_retained}"));
    put(ui.texts[0], "CI 预设");
    put(ui.text_at(4), "CI 只读测试提示词");
    if !exercise_select_all(ui.texts[0])
        || !exercise_select_all(ui.text_at(4))
        || !smoke_accessible_name(ui.texts[0], "名称")
        || !smoke_accessible_name(ui.text_at(4), "系统提示词")
    {
        return false;
    }
    msg(ui.cat, CB_SETCURSEL, 1, 0);
    if ui.event(Event::Command(CAT, ON_SEL)).is_err()
        || ui.mode != Mode::Providers
        || ui.index != Some(0)
        || msg(ui.password, EM_GETPASSWORDCHAR, 0, 0) == 0
    {
        return false;
    }
    put(ui.password, "ci-test-key-not-a-real-secret");
    if !exercise_select_all(ui.password)
        || !smoke_accessible_name(ui.password, "API 密钥")
        || !smoke_accessible_name(ui.texts[4], "密钥环境变量（可选）")
        || unsafe {
            GetNextDlgTabItem(ui.h, ui.texts[MODEL_FIELD], 0) != ui.fetch_models
                || GetNextDlgTabItem(ui.h, ui.fetch_models, 0) != ui.password
                || GetNextDlgTabItem(ui.h, ui.password, 1) != ui.fetch_models
                || GetNextDlgTabItem(ui.h, ui.password, 0) != ui.texts[4]
                || GetNextDlgTabItem(ui.h, ui.checks[REMOVE_PASSWORD_FIELD], 0)
                    != ui.checks[PROVIDER_VISION_FIELD]
                || GetNextDlgTabItem(ui.h, ui.checks[PROVIDER_VISION_FIELD], 0) != ui.save
        }
    {
        return false;
    }
    if ui.event(Event::Command(SAVE, 0)).is_err() {
        return false;
    }
    let Ok(target) = credentials::target(&ui.config_dir, &ui.general.providers[0]) else {
        return false;
    };
    let form_ok = ui.accept
        && ui.general.presets[0].name == "CI 预设"
        && ui.general.presets[0].system_prompt == "CI 只读测试提示词"
        && ui.general.presets[0].text_dispatch == compose_policy
        && ui.general.presets[1].text_dispatch == direct_policy
        && ui.general.presets[1].system_prompt == literal_prompt
        && ui.general.presets[2..] == anywhere_seed.presets[2..]
        && unsafe { IsWindowVisible(ui.dispatch_picker) == 0 }
        && ui.credentials.lookup(&target) == Some(Some("ci-test-key-not-a-real-secret"))
        && serde_json::to_string(&ui.general)
            .is_ok_and(|json| !json.contains("ci-test-key-not-a-real-secret"));
    let anywhere_saved = matches!(anywhere.take_outcome(), Some(Outcome::Save(_)));
    report(format_args!(
        "preset text settings save: exact_form={form_ok} staged_save={anywhere_saved}"
    ));
    drop(anywhere);
    let vision_controls = exercise_vision_policy(parent, dpi, &report);
    let file_body_controls = exercise_file_body_policy(parent, dpi, &report);
    let panel_png_controls = exercise_panel_png_policy(parent, dpi, &report);
    let mut legacy = Settings::default();
    legacy.providers.clear();
    legacy.presets.truncate(1);
    legacy.presets[0].provider = Some("old-missing-id".into());
    let Ok(mut offline) = Panel::open_area(
        parent,
        &legacy,
        Path::new("."),
        Path::new("."),
        SettingsArea::Anywhere,
    ) else {
        return false;
    };
    let missing_kept = offline.provider_picker_fixture_is("old-missing-id")
        && offline.editor.event(Event::Command(SAVE, 0)).is_err()
        && offline.editor.general.presets[0].provider.as_deref() == Some("old-missing-id");
    put(offline.editor.texts[3], "https://example.invalid/");
    let combo = offline.editor.provider_picker;
    msg(combo, CB_SETCURSEL, 0, 0);
    msg(
        offline.hwnd(),
        WM_COMMAND,
        PRESET_PROVIDER as usize | (CBN_SELCHANGE as usize) << 16,
        combo as isize,
    );
    msg(offline.editor.save, BM_CLICK, 0, 0);
    let web_only = matches!(offline.take_outcome(), Some(Outcome::Save(draft))
        if draft.settings.providers.is_empty() && draft.settings.presets[0].provider.is_none()
            && draft.settings.presets[0].web_url.as_deref() == Some("https://example.invalid/")
            && draft.settings.presets[0].text_dispatch.is_none());
    drop(offline);
    panel.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let ui = &mut panel.editor;
    msg(ui.cat, CB_SETCURSEL, 1, 0);
    if ui.event(Event::Command(CAT, ON_SEL)).is_err() || ui.mode != Mode::Appearance {
        return false;
    }
    let expected_font = InterfaceFont {
        family: "QingDock Missing Fixture Font".into(),
        size: 17,
    };
    put(
        ui.appearance[appearance_slot(FONT_FAMILY)],
        &expected_font.family,
    );
    select_choice(
        ui.appearance[appearance_slot(FONT_SIZE)],
        &FONT_SIZES,
        &expected_font.size,
    );
    msg(ui.font_actions[0], BM_CLICK, 0, 0);
    let Some(Outcome::Appearance(AppearanceChange::Font(requested_font))) = panel.take_outcome()
    else {
        return false;
    };
    if requested_font != expected_font {
        return false;
    }
    panel.set_appearance(AppearanceChange::Font(requested_font));
    if !panel.editor.font_fallback || panel.editor.general.interface_font != expected_font {
        return false;
    }
    msg(panel.editor.font_actions[1], BM_CLICK, 0, 0);
    if !matches!(panel.take_outcome(), Some(Outcome::Appearance(AppearanceChange::Font(value)))
        if value == InterfaceFont::default())
    {
        return false;
    }
    panel.set_appearance(AppearanceChange::Font(current.interface_font.clone()));
    let ui = &mut panel.editor;
    let panel_slot = appearance_slot(LIVE_PANEL_LAYOUT);
    let panel_layout = ui.appearance[panel_slot];
    // A parked editor must pick up the preference saved from Pick's menu,
    // without touching the Home layout or committing a draft.
    let mut after_pick = current.clone();
    after_pick.panel_grid = !current.panel_grid;
    panel.resume(&after_pick);
    let resumed_layout = current_choice(panel_layout, &PANEL_LAYOUT_CHOICES).ok()
        == Some(after_pick.panel_grid)
        && current_choice(panel.editor.appearance[1], &LAYOUT_CHOICES).ok()
            == Some(current.result_layout);
    panel.resume(current);
    if !resumed_layout
        || current_choice(panel_layout, &PANEL_LAYOUT_CHOICES).ok() != Some(current.panel_grid)
    {
        return false;
    }
    let ui = &mut panel.editor;
    if msg(ui.appearance[0], CB_GETCOUNT, 0, 0) != 3
        || msg(ui.appearance[1], CB_GETCOUNT, 0, 0) != 2
        || msg(panel_layout, CB_GETCOUNT, 0, 0) != 2
        || msg(
            ui.appearance[appearance_slot(LIVE_DOUBLE_PINYIN)],
            CB_GETCOUNT,
            0,
            0,
        ) != 4
    {
        return false;
    }
    msg(ui.appearance[0], CB_SETCURSEL, 1, 0);
    msg(ui.appearance[1], CB_SETCURSEL, 0, 0);
    let unsaved_scheme = if current.double_pinyin == ShuangpinScheme::Microsoft {
        ShuangpinScheme::Off
    } else {
        ShuangpinScheme::Microsoft
    };
    select_choice(panel_layout, &PANEL_LAYOUT_CHOICES, &!current.panel_grid);
    select_choice(
        ui.appearance[appearance_slot(LIVE_DOUBLE_PINYIN)],
        &SHUANGPIN_CHOICES,
        &unsaved_scheme,
    );
    if ui.event(Event::Command(SAVE, 0)).is_err() {
        return false;
    }
    let saved_appearance = serde_json::to_string(&ui.general)
        .ok()
        .and_then(|json| Settings::parse(&json).ok())
        .is_some_and(|settings| {
            settings.ui_theme == current.ui_theme
                && settings.result_layout == current.result_layout
                && settings.panel_grid == current.panel_grid
                && settings.double_pinyin == current.double_pinyin
        });
    let saved = matches!(panel.take_outcome(), Some(Outcome::Save(_)));
    panel.set_bounds(0, 0, 760 * dpi / 96, 420 * dpi / 96);
    let ui = &mut panel.editor;
    let wide_navigation = ui.rail_mode
        && ui.category() == ui.rail
        && msg(ui.rail, LB_GETCOUNT, 0, 0) == Mode::for_area(SettingsArea::Host).len() as isize
        && msg(ui.rail, LB_GETCURSEL, 0, 0) == 1
        && get(ui.heading) == "外观与搜索";
    let original_local = ui.general.local_launch.clone();
    let n = original_local.len();
    let visible_style =
        |window| unsafe { GetWindowLongW(window, GWL_STYLE) as u32 & WS_VISIBLE != 0 };
    if ui.local_path_buttons.into_iter().any(visible_style) {
        return false;
    }
    msg(ui.rail, LB_SETCURSEL, 2, 0);
    if ui.event(Event::Command(CAT_RAIL, ON_SEL)).is_err()
        || ui.mode != Mode::LocalLaunch
        || ui.event(Event::Command(ADD, 0)).is_err()
        || ui.index != Some(n)
        || ui.general.local_launch != original_local
        || ui.capture().is_ok()
        || !ui.local_path_buttons.into_iter().all(visible_style)
    {
        return false;
    }
    // Add, replace by selected row, reject a duplicate/invalid path without
    // changing the draft, and remove without opening or deleting a fixture.
    put(ui.texts[0], "CI 自定义入口");
    put(ui.texts[1], r#""C:\QingDock-CI\Local Launch Fixture.txt""#);
    if ui.capture().is_err() || ui.general.local_launch.len() != n + 1 {
        return false;
    }
    put(ui.texts[0], "CI 修改后的入口");
    put(ui.texts[1], r"C:/QingDock-CI/Local Launch Edited.txt");
    if ui.capture().is_err()
        || !ui
            .general
            .local_launch
            .as_slice()
            .get(n)
            .is_some_and(|entry| {
                entry.label() == "CI 修改后的入口"
                    && entry.path() == Path::new(r"C:\QingDock-CI\Local Launch Edited.txt")
            })
    {
        return false;
    }
    let edited = ui.general.local_launch.clone();
    put(ui.texts[1], r"\\test.invalid\path\do-not-read");
    if ui.capture().is_ok() || ui.general.local_launch != edited {
        return false;
    }
    ui.fill();
    if ui.event(Event::Command(ADD, 0)).is_err() {
        return false;
    }
    put(ui.texts[0], "重复路径");
    put(ui.texts[1], r"c:/qingdock-ci/local launch edited.txt");
    if ui.capture().is_ok()
        || ui.general.local_launch != edited
        || ui.event(Event::Command(REMOVE, 0)).is_err()
        || ui.local_new
        || ui.general.local_launch != edited
        || ui.remove_local_item(n).is_err()
        || ui.general.local_launch != original_local
    {
        return false;
    }
    ui.fill();
    if ui.event(Event::Command(ADD, 0)).is_err() {
        return false;
    }
    let Ok(root) = local_picker_root() else {
        return false;
    };
    let Ok(root) = String::from_utf16(&root[..3]) else {
        return false;
    };
    let picked = PathBuf::from(root)
        .join("QingDock-CI")
        .join("Local Launch Saved.txt");
    let batch_path = picked.with_file_name("拖入文件夹");
    let batch =
        crate::host_input::HostInput::files(vec![batch_path.clone(), batch_path.clone()]).ok();
    if ui.stage_local_batch(batch).is_err()
        || ui.local_new
        || ui.done
        || ui.accept
        || !ui
            .general
            .local_launch
            .as_slice()
            .get(n)
            .is_some_and(|entry| entry.path() == batch_path)
        || ui.general.local_launch.len() != n + 1
        || ui.remove_local_item(n).is_err()
        || ui.general.local_launch != original_local
    {
        return false;
    }
    ui.fill();
    if ui.event(Event::Command(ADD, 0)).is_err() {
        return false;
    }
    put(ui.texts[0], "保留自定义名称");
    if ui.stage_local_choice(Some(picked.clone())).is_err()
        || ui.stage_local_choice(None).is_err()
        || ui
            .stage_local_choice(Some(PathBuf::from(r"\\test.invalid\share\do-not-read.txt")))
            .is_ok()
        || ui.val(0) != "保留自定义名称"
        || Path::new(&ui.val(LOCAL_PATH_FIELD)) != picked
        || ui.general.local_launch != original_local
        || ui.done
        || ui.accept
    {
        return false;
    }
    put(ui.texts[0], "");
    if ui.event(Event::Command(SAVE, 0)).is_err() {
        return false;
    }
    let local_saved = matches!(panel.take_outcome(), Some(Outcome::Save(draft))
        if draft.settings.local_launch.as_slice().get(n).is_some_and(|entry|
            entry.label() == "Local Launch Saved.txt" && entry.path() == picked));
    drop(panel);
    let Ok(mut canceled) = Panel::open(parent, current, Path::new("."), Path::new(".")) else {
        return false;
    };
    let escape = MSG {
        hwnd: canceled.hwnd(),
        message: WM_KEYDOWN,
        wParam: VK_ESCAPE as usize,
        ..unsafe { std::mem::zeroed() }
    };
    dispatch_ok
        && form_ok
        && anywhere_saved
        && vision_controls
        && file_body_controls
        && panel_png_controls
        && missing_kept
        && web_only
        && saved_appearance
        && saved
        && wide_navigation
        && wide_form
        && local_saved
        && canceled.preprocess(&escape)
        && matches!(canceled.take_outcome(), Some(Outcome::Cancel))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestWindow(HWND);
    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
    impl TestWindow {
        fn new() -> Self {
            let window = unsafe {
                CreateWindowExW(
                    0,
                    wide("Static").as_ptr(),
                    null(),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    760,
                    480,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            };
            assert!(!window.is_null());
            Self(window)
        }
    }

    #[test]
    fn host_form_autosaves_completed_native_edits_and_keeps_invalid_input() {
        let owner = TestWindow::new();
        let current = Settings::default();
        let profile = Path::new("synthetic-host-autosave");
        let mut panel = Panel::open(owner.0, &current, profile, profile).unwrap();
        panel.enable_host_autosave();
        let field = panel.editor.text_at(3);
        let owner = panel.hwnd();
        let complete = || {
            msg(
                owner,
                WM_COMMAND,
                203 | (EDIT_LOST_FOCUS as usize) << 16,
                field as isize,
            )
        };
        unsafe {
            SetWindowTextW(field, wide("510").as_ptr());
        }
        assert!(
            panel.take_outcome().is_none(),
            "typing in a field does not commit a partial value"
        );
        complete();
        let Some(Outcome::Autosave(draft)) = panel.take_outcome() else {
            panic!("a valid completed edit should produce an automatic save");
        };
        assert_eq!(draft.settings.mouse_hold_ms, 510);
        assert!(draft.credentials.is_empty());
        panel.host_saved(&draft.settings);
        assert!(!panel.has_pending_host_changes());
        unsafe {
            SetWindowTextW(field, wide("abc").as_ptr());
        }
        complete();
        assert!(panel.take_outcome().is_none());
        assert_eq!(get(field), "abc");
        assert!(panel.has_pending_host_changes());
    }

    #[test]
    fn host_provider_autosaves_a_separate_connection_and_credential() {
        let owner = TestWindow::new();
        let mut current = Settings::default();
        current.translation_provider = current.providers[0].id.clone();
        let profile = Path::new("qingdock-host-provider-native-fixture");
        let mut panel = Panel::open(owner.0, &current, profile, profile).unwrap();
        panel.set_bounds(0, 0, 760, 480);
        panel.enable_host_autosave();
        let category = Mode::for_area(SettingsArea::Host)
            .iter()
            .position(|mode| *mode == Mode::HostProviders)
            .unwrap();
        panel.editor.change_category(category).unwrap();
        assert_eq!(get(panel.editor.heading), "AI 提供商");
        msg(panel.editor.add, BM_CLICK, 0, 0);
        assert!(panel.take_outcome().is_none(), "adding a draft must not publish the default endpoint or clear the live translation binding");
        let provider = &current.providers[0];
        put(panel.editor.texts[0], &provider.id);
        put(panel.editor.texts[1], &provider.url);
        put(panel.editor.texts[MODEL_FIELD], "host-native-fixture");
        put(panel.editor.password, "synthetic-fixture-key");
        assert!(panel.take_outcome().is_none());
        msg(
            panel.hwnd(),
            WM_COMMAND,
            usize::from(PASSWORD) | (EDIT_LOST_FOCUS as usize) << 16,
            panel.editor.password as isize,
        );
        let Some(Outcome::Autosave(draft)) = panel.take_outcome() else {
            panic!(
                "host provider draft did not save: {}",
                get(panel.editor.err)
            );
        };
        assert_eq!(draft.settings.providers, current.providers);
        let entries = draft.settings.host_providers.as_ref().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].enabled);
        assert_eq!(entries[0].provider.model, "host-native-fixture");
        let host =
            credentials::target_in(profile, &entries[0].provider, credentials::Namespace::Host)
                .unwrap();
        assert!(draft
            .credentials
            .lookup(&host)
            .is_some_and(|key| key.is_some()));
        let legacy = credentials::target(profile, provider).unwrap();
        assert!(draft.credentials.lookup(&legacy).is_none());
        panel.host_saved(&draft.settings);
        assert!(get(panel.editor.password).is_empty());
        assert!(!panel.has_pending_host_changes());
    }

    #[test]
    fn changing_online_translation_region_does_not_autosave_old_consent() {
        let owner = TestWindow::new();
        let current = Settings {
            azure_translator_region: "eastasia".into(),
            approved_azure_auto_translation_region: Some("eastasia".into()),
            ..Settings::default()
        };
        let profile = Path::new("synthetic-translation-autosave");
        let mut panel = Panel::open(owner.0, &current, profile, profile).unwrap();
        panel.enable_host_autosave();
        assert!(panel.editor.checked(8));
        let field = panel.editor.text_at(TRANSLATOR_REGION_FIELD);
        unsafe {
            SetWindowTextW(field, wide("westus").as_ptr());
        }
        msg(
            panel.hwnd(),
            WM_COMMAND,
            usize::from(TRANSLATOR_REGION_EDIT) | (EDIT_LOST_FOCUS as usize) << 16,
            field as isize,
        );
        let Some(Outcome::Autosave(draft)) = panel.take_outcome() else {
            panic!("changing only the region should produce a valid draft without consent");
        };
        assert_eq!(draft.settings.azure_translator_region, "westus");
        assert!(draft
            .settings
            .approved_azure_auto_translation_region
            .is_none());
        assert!(!panel.editor.checked(8));
        assert!(draft.credentials.is_empty());
    }

    #[test]
    fn font_autosave_keeps_its_draft_until_the_host_persists_it() {
        let owner = TestWindow::new();
        let current = Settings::default();
        let profile = Path::new("synthetic-font-autosave");
        let mut panel = Panel::open(owner.0, &current, profile, profile).unwrap();
        panel.enable_host_autosave();
        let location = panel.find_host_setting("字体").unwrap();
        panel.locate_host_setting(location).unwrap();
        let field = panel.editor.appearance[appearance_slot(FONT_FAMILY)];
        unsafe {
            SetWindowTextW(field, wide("QingDock Fixture Font").as_ptr());
        }
        msg(
            panel.hwnd(),
            WM_COMMAND,
            usize::from(FONT_FAMILY) | (CBN_KILLFOCUS as usize) << 16,
            field as isize,
        );
        let Some(Outcome::Appearance(change @ AppearanceChange::Font(_))) = panel.take_outcome()
        else {
            panic!("font edit should request an appearance save on completion");
        };
        assert!(panel.has_pending_host_changes());
        assert!(panel.pending_font_edit().unwrap().is_some());
        panel.set_appearance(change);
        assert!(!panel.has_pending_host_changes());
    }

    #[test]
    fn shortcut_trial_details_make_invisible_input_and_empty_arguments_visible() {
        let values = vec!["value".into(), String::new()];
        assert_eq!(
            shortcut_args_text(&values).lines().collect::<Vec<_>>(),
            ["value", ""]
        );
        let text = "a\u{200b}b\u{2060}c\u{00ad}d";
        let preview = shortcut_payload_json(text);
        assert_eq!(preview, r#""a\u200bb\u2060c\u00add""#);
        assert_eq!(serde_json::from_str::<String>(&preview).unwrap(), text);
    }

    #[test]
    fn copied_shortcut_path_preserves_spaces_and_unicode() {
        let quoted = r#""C:\示例 目录\本地 指令.ps1""#;
        let plain = r"C:\示例 目录\本地 指令.ps1";
        assert_eq!(unquote_windows_path(quoted), plain);
        assert_eq!(unquote_windows_path(plain), plain);
        assert!(extension_ok(unquote_windows_path(quoted)));
        assert_eq!(unquote_windows_path(r#""C:\one.ps1"#), r#""C:\one.ps1"#);
    }

    #[test]
    fn local_name_inference_distinguishes_an_executable_path_from_a_dotted_folder() {
        let dir = std::env::temp_dir().join(format!("qingdock-local-name-{}", std::process::id()));
        let file = dir.join("编辑器.EXE");
        let folder = dir.join("工作区.exe");
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&file, "fixture, never launched").unwrap();
        let entry = LocalLaunchEntry::from_editor("", &file, local_plain_file).unwrap();
        let inferred = LocalLaunchEntry::from_editor("", &folder, local_plain_file).unwrap();
        let indexed = LocalLaunchEntries::new(vec![entry.clone(), inferred.clone()]).unwrap();
        let removed = indexed.without(entry.path()).unwrap();
        assert_eq!(entry.label(), "编辑器");
        assert_eq!(inferred.label(), "工作区.exe");
        assert_eq!(removed.as_slice(), &[inferred]);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "fixture, never launched"
        );
        assert!(folder.is_dir());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn template_is_created_as_text_without_overwriting_existing_files() {
        let dir =
            std::env::temp_dir().join(format!("qingdock-script-template-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hello world.ps1");
        create_script_template(&path).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.contains("GetEnvironmentVariable('QINGDOCK_INPUT')"));
        assert!(create_script_template(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        assert_eq!(
            relative_if_in_config(&path, &dir),
            Path::new("hello world.ps1")
        );
        assert!(create_script_template(Path::new(r"\\server\share\none.ps1")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn editor_preserves_advanced_rules() {
        let advanced = serde_json::from_str(
            r#"{"Kind":"Regex","Value":"^(.*)$","Capture":1,"Surfaces":["Selection"]}"#,
        )
        .unwrap();
        let result = merge_simple(&[advanced], r"^hello (.+)$", "1", true).unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(rule_json(&result[0])["Capture"], 1);
        assert_eq!(simple(&result), (r"^hello (.+)$".into(), "1".into(), true));
        assert!(merge_simple(&result, r".*", "", true).is_err());
        assert!(merge_simple(&result, "^hello (.+)$", "4", true).is_err());
    }
}
