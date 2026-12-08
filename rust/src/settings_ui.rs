use crate::{
    core::{self, Preset, Provider, Res, Settings, Shortcut},
    credentials::{self, Changes},
    launcher_theme::ThemeChoice,
    native::wide,
    result_layout::ResultLayout,
    search::ShuangpinScheme,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        CreateFontW, DeleteObject, GetSysColorBrush, COLOR_WINDOW, DEFAULT_CHARSET,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{
            Dialogs::{
                GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
                OFN_PATHMUSTEXIST, OPENFILENAMEW,
            },
            BST_CHECKED, EM_EMPTYUNDOBUFFER, EM_GETPASSWORDCHAR, EM_GETSEL, EM_LIMITTEXT,
            EM_SETSEL,
        },
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetFocus, VK_CONTROL, VK_ESCAPE, VK_LWIN,
            VK_MENU, VK_RWIN, VK_SHIFT,
        },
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
const PASSWORD_FIELD: usize = 3;
const ENV_FIELD: usize = 4;
const REMOVE_PASSWORD_FIELD: usize = 5;
const FIELD_COUNT: usize = 9;
const ON_SEL: u16 = 1;
const THEME_CHOICES: [(ThemeChoice, &str); 3] = [
    (ThemeChoice::Dark, "深色"),
    (ThemeChoice::Light, "浅色"),
    (ThemeChoice::System, "跟随 Windows"),
];
const LAYOUT_CHOICES: [(ResultLayout, &str); 2] = [
    (ResultLayout::List, "单列列表"),
    (ResultLayout::Grouped, "聚合卡片"),
];
const SHUANGPIN_CHOICES: [(ShuangpinScheme, &str); 4] = [
    (ShuangpinScheme::Off, "不启用双拼（保留全拼和首字母）"),
    (ShuangpinScheme::Xiaohe, "小鹤双拼"),
    (ShuangpinScheme::Microsoft, "微软双拼"),
    (ShuangpinScheme::Ziranma, "自然码双拼"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    General,
    Agents,
    Commands,
    Providers,
    Appearance,
}
impl Mode {
    const ALL: [Mode; 5] = [
        Self::General,
        Self::Agents,
        Self::Commands,
        Self::Providers,
        Self::Appearance,
    ];
    fn has_items(self) -> bool {
        matches!(self, Self::Agents | Self::Commands | Self::Providers)
    }
    fn label(self) -> &'static str {
        match self {
            Self::General => "快捷键与翻译",
            Self::Agents => "AI Anywhere · 预设",
            Self::Commands => "快捷指令",
            Self::Providers => "模型连接",
            Self::Appearance => "外观与搜索",
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Self::General => "改动在点「保存」后生效。侧键可选 Back、Forward 或 Off。",
            Self::Agents => {
                "「关键字 + 文字」会运行该预设。网页地址有值时，打开官网并复制文字，不直接发送。"
            }
            Self::Commands => {
                "现有文件，不提权。参数一行一个；匹配项可识别纯网址或正则，不把文本拼进代码。"
            }
            Self::Providers => "密钥保存在当前 Windows 用户的凭据管理器。接口地址变更后请重新填写密钥。",
            Self::Appearance => "保存后立即生效，无须手动重载。全拼和首字母搜索始终可用。",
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
                    field("翻译连接 ID"),
                    field("翻译目标语言"),
                    check("划词失败时允许临时复制"),
                    check("自动翻译（远程权限保持原设置）"),
                ]
            }
        }
        Mode::Agents => {
            const {
                &[
                    field("名称"),
                    field("关键字"),
                    field("模型连接 ID"),
                    field("官方网页 HTTPS 地址"),
                    large("系统提示词", 103),
                    check("优先显示快速结果（完整可滚动）"),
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
                    check("把匹配文字交给脚本"),
                    check("执行前弹确认"),
                ]
            }
        }
        Mode::Appearance => {
            const {
                &[
                    field("启动器主题"),
                    field("搜索结果布局"),
                    field("双拼方案"),
                ]
            }
        }
        Mode::Providers => {
            const {
                &[
                    field("模型连接 ID"),
                    field("接口 URL"),
                    field("模型名"),
                    field("API 密钥"),
                    field("密钥环境变量（可选）"),
                    check("移除已保存密钥（保存后生效）"),
                ]
            }
        }
    }
}

enum Event {
    Command(u16, u16),
    Close,
    Resize,
}
thread_local! {static EVENTS:RefCell<Vec<Event>>=const{RefCell::new(Vec::new())};}
unsafe extern "system" fn wnd(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let event = match m {
        WM_COMMAND => Event::Command(w as u16, (w >> 16) as u16),
        WM_CLOSE => Event::Close,
        WM_SIZE => Event::Resize,
        _ => return DefWindowProcW(h, m, w, l),
    };
    EVENTS.with(|e| e.borrow_mut().push(event));
    0
}
fn win(h: HWND, tag: &str, title: &str, style: u32, ex: u32, id: u16) -> HWND {
    unsafe {
        CreateWindowExW(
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
        )
    }
}
fn msg(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, m, w, l) }
}
fn put(h: HWND, v: &str) {
    unsafe {
        SetWindowTextW(h, wide(v).as_ptr());
    }
}
fn get(h: HWND) -> String {
    unsafe {
        let l = GetWindowTextLengthW(h).clamp(0, 25000);
        let mut b = vec![0u16; l as usize + 1];
        let n = GetWindowTextW(h, b.as_mut_ptr(), l + 1).max(0);
        String::from_utf16_lossy(&b[..n as usize]).replace("\r\n", "\n")
    }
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

struct Editor {
    h: HWND,
    font: *mut std::ffi::c_void,
    font_height: i32,
    cat: HWND,
    list: HWND,
    hint: HWND,
    err: HWND,
    add: HWND,
    remove: HWND,
    save: HWND,
    cancel: HWND,
    browse: HWND,
    script_editor: HWND,
    password: HWND,
    credentials: Changes,
    original_targets: BTreeSet<String>,
    config_dir: PathBuf,
    exe_dir: PathBuf,
    labels: [HWND; FIELD_COUNT],
    texts: [HWND; FIELD_COUNT],
    checks: [HWND; FIELD_COUNT],
    appearance: [HWND; 3],
    appearance_labels: [HWND; 3],
    general: Settings,
    mode: Mode,
    index: Option<usize>,
    accept: bool,
    done: bool,
}
impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.h);
            if !self.font.is_null() {
                DeleteObject(self.font);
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
        let cat = win(
            h,
            "ComboBox",
            "",
            WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
            0,
            CAT,
        );
        let list = win(
            h,
            "ListBox",
            "",
            WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
            WS_EX_CLIENTEDGE,
            LIST,
        );
        let hint = win(h, "Static", "", WS_VISIBLE, 0, 0);
        let err = win(h, "Static", "", WS_VISIBLE, 0, 0);
        let add = win(h, "Button", "添加", WS_VISIBLE | WS_TABSTOP, 0, ADD);
        let remove = win(h, "Button", "移除", WS_VISIBLE | WS_TABSTOP, 0, REMOVE);
        let save = win(h, "Button", "保存", WS_VISIBLE | WS_TABSTOP, 0, SAVE);
        let cancel = win(h, "Button", "取消", WS_VISIBLE | WS_TABSTOP, 0, CANCEL);
        let browse = win(h, "Button", "浏览…", WS_TABSTOP, 0, BROWSE);
        let script_editor = win(h, "Button", "写脚本…", WS_TABSTOP, 0, SCRIPT_EDITOR);
        let labels = std::array::from_fn(|_| win(h, "Static", "", 0, 0, 0));
        // Each editor is multiline to support font-sized paragraphs; dimensions control how much is shown.
        let texts = std::array::from_fn(|i| {
            win(
                h,
                "Edit",
                "",
                WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                WS_EX_CLIENTEDGE,
                200 + i as u16,
            )
        });
        // ES_PASSWORD is only supported by single-line Edit controls.
        let password = win(
            h,
            "Edit",
            "",
            WS_TABSTOP | (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
            WS_EX_CLIENTEDGE,
            PASSWORD,
        );
        msg(password, EM_LIMITTEXT, credentials::MAX_KEY_LEN + 1, 0);
        let checks = std::array::from_fn(|i| {
            win(
                h,
                "Button",
                "",
                WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                0,
                220 + i as u16,
            )
        });
        // A Static immediately precedes each ComboBox in native tab order, so
        // Windows accessibility can associate the visible label with its field.
        let appearance_fields: [(HWND, HWND); 3] = std::array::from_fn(|i| {
            let label = win(h, "Static", fields(Mode::Appearance)[i].name, 0, 0, 0);
            let combo = win(
                h,
                "ComboBox",
                "",
                WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                0,
                240 + i as u16,
            );
            (label, combo)
        });
        let appearance_labels = appearance_fields.map(|(label, _)| label);
        let appearance = appearance_fields.map(|(_, combo)| combo);
        if [cat, list, hint, err, add, remove, save, cancel, browse, password]
            .into_iter()
            .chain(labels)
            .chain(texts)
            .chain(checks)
            .chain(appearance)
            .chain(appearance_labels)
            .any(|v| v.is_null())
        {
            DestroyWindow(h);
            return Err("无法初始化全部设置控件。".into());
        }
        let mut editor = Self {
            h,
            font: null_mut(),
            font_height: 0,
            cat,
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
            credentials: Changes::default(),
            original_targets: current
                .providers
                .iter()
                .filter_map(|p| credentials::target(config_dir, p).ok())
                .collect(),
            config_dir: config_dir.into(),
            exe_dir: exe_dir.into(),
            labels,
            texts,
            checks,
            appearance,
            appearance_labels,
            general: current.clone(),
            mode: Mode::General,
            index: None,
            accept: false,
            done: false,
        };
        for m in Mode::ALL {
            msg(cat, CB_ADDSTRING, 0, wide(m.label()).as_ptr() as isize);
        }
        msg(cat, CB_SETCURSEL, 0, 0);
        fn add_choices<T>(h: HWND, choices: &[(T, &str)]) {
            for &(_, label) in choices {
                msg(h, CB_ADDSTRING, 0, wide(label).as_ptr() as isize);
            }
        }
        add_choices(appearance[0], &THEME_CHOICES);
        add_choices(appearance[1], &LAYOUT_CHOICES);
        add_choices(appearance[2], &SHUANGPIN_CHOICES);
        editor.layout();
        editor.fill();
        Ok(editor)
    }
    fn layout(&mut self) {
        unsafe {
            let dpi = GetDpiForWindow(self.h).max(96) as i32;
            let px = |x: i32| x * dpi / 96;
            let mut client: RECT = std::mem::zeroed();
            GetClientRect(self.h, &mut client);
            let w = client.right * 96 / dpi;
            let h = client.bottom * 96 / dpi;
            let compact = w < 630 || h < 510;
            let short = h < 388;
            let font_height = px(if compact { 13 } else { 15 });
            if self.font.is_null() || self.font_height != font_height {
                let prior = self.font;
                let font = CreateFontW(
                    -font_height,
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
                    self.font = font;
                    self.font_height = font_height;
                }
                for h in [
                    self.cat,
                    self.list,
                    self.hint,
                    self.err,
                    self.add,
                    self.remove,
                    self.save,
                    self.cancel,
                    self.browse,
                    self.script_editor,
                    self.password,
                ]
                .into_iter()
                .chain(self.labels)
                .chain(self.texts)
                .chain(self.checks)
                .chain(self.appearance)
                .chain(self.appearance_labels)
                {
                    msg(h, WM_SETFONT, self.font as usize, 1);
                }
                if !prior.is_null() && prior != self.font {
                    DeleteObject(prior);
                }
            }
            let m = self.mode;
            let left = if !m.has_items() {
                14
            } else if compact {
                122
            } else {
                180
            };
            let tag = if compact { 124 } else { 155 };
            let form_top = if short {
                66
            } else if compact {
                73
            } else {
                100
            };
            let action_y = if compact { h - 91 } else { h - 119 };
            let err_y = if compact { h - 61 } else { h - 82 };
            let inline_script = w - left - tag >= 300;
            let rect = |hw: HWND, x: i32, y: i32, ww: i32, hh: i32| {
                MoveWindow(hw, px(x), px(y), px(ww.max(1)), px(hh.max(1)), 1)
            };
            rect(self.cat, 14, 12, w - 28, 200);
            rect(
                self.hint,
                14,
                if compact { 43 } else { 52 },
                w - 28,
                if short {
                    22
                } else if compact {
                    29
                } else {
                    48
                },
            );
            rect(
                self.list,
                14,
                form_top + 1,
                left - 20,
                action_y - form_top - 6,
            );
            let add_width = ((left - 28) / 2).max(28);
            rect(self.add, 14, action_y, add_width, 27);
            rect(self.remove, 20 + add_width, action_y, add_width, 27);
            rect(self.err, 14, err_y, w - 28, if compact { 23 } else { 44 });
            rect(self.save, w - 172, h - 38, 72, 28);
            rect(self.cancel, w - 92, h - 38, 72, 28);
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
            show(self.password, m == Mode::Providers && self.index.is_some());
            for h in self.appearance.into_iter().chain(self.appearance_labels) {
                show(h, m == Mode::Appearance);
            }
            for i in 0..FIELD_COUNT {
                let is_password = m == Mode::Providers && i == PASSWORD_FIELD;
                let f = fields(m)
                    .get(i)
                    .filter(|_| !m.has_items() || self.index.is_some());
                show(
                    self.labels[i],
                    m != Mode::Appearance && f.is_some_and(|f| !f.check),
                );
                show(
                    self.texts[i],
                    m != Mode::Appearance && !is_password && f.is_some_and(|f| !f.check),
                );
                show(self.checks[i], f.is_some_and(|f| f.check));
                if let Some(f) = f {
                    let label = if compact && m == Mode::Commands && i == 5 {
                        "捕获组（选填）"
                    } else {
                        f.name
                    };
                    put(self.labels[i], label);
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
                        rect(
                            if m == Mode::Appearance { self.appearance_labels[i] } else { self.labels[i] },
                            left, y + 3, tag - 5, row_height,
                        );
                        let reserved = if script && inline_script { 174 } else { 18 };
                        rect(
                            if m == Mode::Appearance {
                                self.appearance[i]
                            } else if is_password {
                                self.password
                            } else {
                                self.texts[i]
                            },
                            left + tag,
                            y,
                            w - left - tag - reserved,
                            if m == Mode::Appearance { 176 } else { row_height },
                        );
                        if script {
                            if !inline_script {
                                y += row_height + gap;
                            }
                            rect(self.browse, w - 163, y, 68, row_height);
                            rect(self.script_editor, w - 88, y, 68, row_height);
                        }
                    }
                    y += row_height + gap;
                }
            }
            show(self.browse, m == Mode::Commands && self.index.is_some());
            show(
                self.script_editor,
                m == Mode::Commands && self.index.is_some(),
            );
            show(self.list, m.has_items());
            show(self.add, m.has_items());
            show(self.remove, m.has_items());
        }
    }
    fn fill(&mut self) {
        put(self.password, "");
        msg(self.password, EM_EMPTYUNDOBUFFER, 0, 0);
        self.flag(REMOVE_PASSWORD_FIELD, false);
        put(self.hint, self.mode.hint());
        msg(self.list, LB_RESETCONTENT, 0, 0);
        let options: Vec<String> = match self.mode {
            Mode::General | Mode::Appearance => vec![],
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
                .map(|v| format!("{}   [{}]", v.name, v.keyword))
                .collect(),
            Mode::Providers => self
                .general
                .providers
                .iter()
                .map(|v| v.id.clone())
                .collect(),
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
        match (self.mode, self.index) {
            (Mode::Appearance, _) => {
                select_choice(self.appearance[0], &THEME_CHOICES, &self.general.ui_theme);
                select_choice(self.appearance[1], &LAYOUT_CHOICES, &self.general.result_layout);
                select_choice(self.appearance[2], &SHUANGPIN_CHOICES, &self.general.double_pinyin);
            }
            (Mode::General, _) => {
                self.values(&[
                    self.general.launcher_hotkey.clone(),
                    self.general.selection_hotkey.clone(),
                    self.general.mouse_side_button.clone(),
                    self.general.mouse_hold_ms.to_string(),
                    self.general.translation_provider.clone(),
                    self.general.target_language.clone(),
                ]);
                self.flag(6, self.general.clipboard_fallback);
                self.flag(7, self.general.auto_translate);
            }
            (Mode::Agents, Some(i)) => {
                let v = &self.general.presets[i];
                self.values(&[
                    v.name.clone(),
                    v.keyword.clone(),
                    v.provider.clone().unwrap_or_default(),
                    v.web_url.clone().unwrap_or_default(),
                    v.system_prompt.clone(),
                ]);
                self.flag(5, v.quick_reply);
            }
            (Mode::Commands, Some(i)) => {
                let v = &self.general.shortcuts[i];
                let (regex, capture, url) = simple(&v.matchers);
                self.values(&[
                    v.name.clone(),
                    v.keyword.clone(),
                    v.path.clone(),
                    v.args.join("\n"),
                    regex,
                    capture,
                ]);
                self.flag(6, url);
                self.flag(7, v.use_input);
                self.flag(8, v.confirm);
            }
            (Mode::Providers, Some(i)) => {
                let v = &self.general.providers[i];
                self.values(&[
                    v.id.clone(),
                    v.url.clone(),
                    v.model.clone(),
                ]);
                put(self.texts[ENV_FIELD], v.token_env.as_deref().unwrap_or_default());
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
            _ => {}
        }
        unsafe {
            EnableWindow(self.remove, self.index.is_some() as i32);
        }
        self.layout();
    }
    fn values(&self, v: &[String]) {
        for (i, s) in v.iter().enumerate() {
            put(self.texts[i], &s.replace('\n', "\r\n"));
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
        get(self.texts[i])
    }
    fn one(&self, i: usize) -> String {
        get(self.texts[i]).trim().to_owned()
    }
    fn capture(&mut self) -> Res<()> {
        match (self.mode, self.index) {
            (Mode::Appearance, _) => {
                self.general.ui_theme = current_choice(self.appearance[0], &THEME_CHOICES)?;
                self.general.result_layout = current_choice(self.appearance[1], &LAYOUT_CHOICES)?;
                self.general.double_pinyin = current_choice(self.appearance[2], &SHUANGPIN_CHOICES)?;
            }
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
                let provider = self.one(4);
                let lang = self.one(5);
                if lang.is_empty() {
                    return Err("请输入翻译目标语言，例如 zh-CN。".into());
                }
                self.general.launcher_hotkey = launcher;
                self.general.selection_hotkey = selection;
                self.general.mouse_side_button = side;
                self.general.mouse_hold_ms = hold;
                self.general.translation_provider = provider;
                self.general.target_language = lang;
                self.general.clipboard_fallback = self.checked(6);
                self.general.auto_translate = self.checked(7);
            }
            (Mode::Agents, Some(i)) => {
                let name = self.one(0);
                let keyword = self.one(1);
                valid_keyword(&name, &keyword)?;
                let web = norm(self.one(3));
                let provider = norm(self.one(2));
                if let Some(w) = &web {
                    let u = url::Url::parse(w).map_err(|_| "网页地址无效。")?;
                    if u.scheme() != "https"
                        || u.host().is_none()
                        || !u.username().is_empty()
                        || u.password().is_some()
                    {
                        return Err("只接受不带账号密码的 HTTPS 地址。".into());
                    }
                } else if provider.is_none() {
                    return Err("请填写模型连接 ID，或填写 HTTPS 网页地址。".into());
                }
                self.general.presets[i] = Preset {
                    name,
                    keyword,
                    provider,
                    web_url: web,
                    system_prompt: self.val(4),
                    quick_reply: self.checked(5),
                };
            }
            (Mode::Commands, Some(i)) => {
                let name = self.one(0);
                let keyword = self.one(1);
                valid_keyword(&name, &keyword)?;
                let path = self.one(2);
                if path.is_empty() || !extension_ok(&path) {
                    return Err("请选择 .ps1、.exe、.cmd 或 .bat 文件。".into());
                }
                let used = self.checked(7);
                let must_confirm = self.checked(8);
                let url = self.checked(6);
                let regex = self.one(4);
                let args = self.val(3).lines().map(str::to_owned).collect::<Vec<_>>();
                let rules = merge_simple(
                    &self.general.shortcuts[i].matchers,
                    &regex,
                    &self.one(5),
                    url,
                )?;
                self.general.shortcuts[i] = Shortcut {
                    name,
                    keyword,
                    path,
                    args,
                    use_input: used,
                    confirm: must_confirm,
                    matchers: rules,
                };
            }
            (Mode::Providers, Some(i)) => {
                let v = Provider {
                    id: self.one(0),
                    url: self.one(1),
                    model: self.one(2),
                    token_env: norm(self.one(ENV_FIELD)),
                };
                if v.id.is_empty() {
                    return Err("连接 ID 不能为空。".into());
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
                self.general.providers[i] = v;
            }
            _ => {}
        }
        Ok(())
    }
    fn add_item(&mut self) -> Res<()> {
        self.capture()?;
        let n = match self.mode {
            Mode::General | Mode::Appearance => return Ok(()),
            Mode::Agents => {
                let key = unique(
                    "agent",
                    self.general
                        .presets
                        .iter()
                        .map(|x| x.keyword.as_str())
                        .chain(self.general.shortcuts.iter().map(|x| x.keyword.as_str())),
                );
                let provider = self.general.providers.first().map(|p| p.id.clone());
                self.general.presets.push(Preset {
                    name: "新预设".into(),
                    keyword: key,
                    system_prompt: String::new(),
                    provider,
                    web_url: None,
                    quick_reply: false,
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
                    name: "新指令".into(),
                    keyword: key,
                    path: String::new(),
                    args: vec![],
                    use_input: true,
                    confirm: true,
                    matchers: vec![],
                });
                self.general.shortcuts.len()
            }
            Mode::Providers => {
                let key = unique(
                    "model",
                    self.general.providers.iter().map(|v| v.id.as_str()),
                );
                self.general.providers.push(Provider {
                    id: key,
                    url: "http://127.0.0.1:11434/v1/chat/completions".into(),
                    model: "qwen2.5:3b".into(),
                    token_env: None,
                });
                self.general.providers.len()
            }
        };
        self.index = Some(n - 1);
        self.fill();
        unsafe {
            SetFocus(self.texts[0]);
        }
        Ok(())
    }
    fn remove_item(&mut self) {
        let Some(i) = self.index else {
            return;
        };
        if !confirm(self.h, "从本次配置草稿移除这一项？不会删除本地文件。") {
            return;
        }
        match self.mode {
            Mode::General | Mode::Appearance => return,
            Mode::Agents => {
                self.general.presets.remove(i);
            }
            Mode::Commands => {
                self.general.shortcuts.remove(i);
            }
            Mode::Providers => {
                let provider = self.general.providers.remove(i);
                if let Ok(target) = credentials::target(&self.config_dir, &provider) {
                    self.credentials.discard(&target);
                    if self.original_targets.contains(&target) {
                        self.credentials.remove(target);
                    }
                }
            }
        }
        self.fill();
    }
    fn browse(&self) {
        unsafe {
            let mut b = vec![0u16; 4096];
            let filter = wide("本地程序或脚本 (*.exe;*.ps1;*.cmd;*.bat)\0*.exe;*.ps1;*.cmd;*.bat\0所有文件\0*.*\0");
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = self.h;
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = b.as_mut_ptr();
            ofn.nMaxFile = b.len() as u32;
            ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            if GetOpenFileNameW(&mut ofn) != 0 {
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
        let initial_path = Path::new(&path_text);
        let is_text_script = initial_path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ps1" | "cmd" | "bat"));
        if is_text_script {
            let draft = Shortcut {
                name: String::new(),
                keyword: String::new(),
                path: path_text,
                args: vec![],
                use_input: true,
                confirm: true,
                matchers: vec![],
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
        self.flag(7, true);
        put(
            self.err,
            "已创建本地脚本。编辑并保存内容，再在这里点「保存」；不会自动执行。",
        );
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
            ofn.hwndOwner = self.h;
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = name.as_mut_ptr();
            ofn.nMaxFile = name.len() as u32;
            ofn.lpstrInitialDir = dir.as_ptr();
            ofn.lpstrDefExt = ext.as_ptr();
            ofn.Flags = OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            if GetSaveFileNameW(&mut ofn) == 0 {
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
    fn event(&mut self, e: Event) -> Res<()> {
        match e {
            Event::Close => self.done = true,
            Event::Resize => self.layout(),
            Event::Command(CAT, ON_SEL) => {
                let n = msg(self.cat, CB_GETCURSEL, 0, 0);
                let new = Mode::ALL
                    .get(n.max(0) as usize)
                    .copied()
                    .unwrap_or(Mode::General);
                if new == self.mode {
                    return Ok(());
                }
                if let Err(e) = self.capture() {
                    msg(
                        self.cat,
                        CB_SETCURSEL,
                        Mode::ALL.iter().position(|&m| m == self.mode).unwrap(),
                        0,
                    );
                    return Err(e);
                }
                self.mode = new;
                self.index = None;
                self.fill();
            }
            Event::Command(LIST, ON_SEL) => {
                let n = msg(self.list, LB_GETCURSEL, 0, 0);
                if n >= 0 && self.index != Some(n as usize) {
                    if let Err(e) = self.capture() {
                        if let Some(i) = self.index {
                            msg(self.list, LB_SETCURSEL, i, 0);
                        }
                        return Err(e);
                    }
                    self.index = Some(n as usize);
                    self.fill();
                }
            }
            Event::Command(ADD, 0) => self.add_item()?,
            Event::Command(REMOVE, 0) => self.remove_item(),
            Event::Command(BROWSE, 0) => self.browse(),
            Event::Command(SCRIPT_EDITOR, 0) => self.author_script()?,
            Event::Command(SAVE, 0) => {
                self.capture()?;
                let json = serde_json::to_string(&self.general).map_err(|e| e.to_string())?;
                self.general = Settings::parse(&json)?;
                for a in &self.general.presets {
                    if a.web_url.is_none() {
                        let id = a.provider.as_deref().unwrap_or("");
                        if self.general.provider(id).is_err() {
                            return Err(format!("预设「{}」的模型连接不存在：{}", a.name, id));
                        }
                    }
                }
                let current_targets = self
                    .general
                    .providers
                    .iter()
                    .filter_map(|p| credentials::target(&self.config_dir, p).ok())
                    .collect();
                self.credentials.reconcile(&self.original_targets, &current_targets);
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

fn select_choice<T: PartialEq>(h: HWND, options: &[(T, &str)], value: &T) {
    let index = options.iter().position(|(choice, _)| choice == value).unwrap_or(0);
    msg(h, CB_SETCURSEL, index, 0);
}

fn current_choice<T: Clone>(h: HWND, options: &[(T, &str)]) -> Res<T> {
    let index = msg(h, CB_GETCURSEL, 0, 0);
    options
        .get(index as usize)
        .map(|(value, _)| value.clone())
        .ok_or_else(|| "请选择有效的外观与搜索选项。".into())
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
    let ctrl_only = down(VK_CONTROL) && ![VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(down);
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
}

pub enum Outcome {
    Cancel,
    Save(SettingsDraft),
}

impl Panel {
    pub fn open(parent: HWND, current: &Settings, config_dir: &Path, exe_dir: &Path) -> Res<Self> {
        EVENTS.with(|v| v.borrow_mut().clear());
        let editor = unsafe { Editor::create(parent, current, config_dir, exe_dir) }?;
        let mut panel = Self {
            last_focus: Cell::new(editor.cat),
            editor,
        };
        let mut bounds: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(parent, &mut bounds); }
        panel.set_bounds(0, 0, bounds.right, bounds.bottom);
        Ok(panel)
    }

    pub fn hwnd(&self) -> HWND {
        self.editor.h
    }

    /// Coordinates and sizes are parent-client pixels (already DPI scaled).
    pub fn set_bounds(&mut self, x: i32, y: i32, width: i32, height: i32) {
        unsafe {
            SetWindowPos(
                self.hwnd(), HWND_TOP, x, y, width.max(1), height.max(1),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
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

    pub fn focus(&self) {
        unsafe {
            let active = GetFocus();
            if active != self.hwnd() && self.owns(active) {
                self.last_focus.set(active);
                return;
            }
            let previous = self.last_focus.get();
            let field = if self.owns(previous)
                && IsWindowVisible(previous) != 0
                && IsWindowEnabled(previous) != 0
            {
                previous
            } else {
                self.editor.cat
            };
            SetFocus(field);
        }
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
        if message.message == WM_KEYDOWN
            && message.wParam == VK_ESCAPE as usize
            && ![e.cat].into_iter().chain(e.appearance)
                .any(|h| msg(h, CB_GETDROPPEDSTATE, 0, 0) != 0)
            && !composing(message.hwnd)
        {
            EVENTS.with(|v| v.borrow_mut().push(Event::Close));
            return true;
        }
        let is_editor = e.texts.contains(&message.hwnd) || message.hwnd == e.password;
        if is_editor && select_all_edit(message, message.hwnd) {
            return true;
        }
        unsafe { IsDialogMessageW(self.hwnd(), message) != 0 }
    }

    pub fn show_error(&self, error: &str) {
        put(self.editor.err, error);
    }

    pub fn take_outcome(&mut self) -> Option<Outcome> {
        let editor = &mut self.editor;
        let events = EVENTS.with(|v| std::mem::take(&mut *v.borrow_mut()));
        for event in events {
            if editor.done {
                break;
            }
            if let Err(error) = editor.event(event) {
                put(editor.err, &error);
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

pub fn smoke(parent: HWND, current: &Settings) -> bool {
    let Ok(mut panel) = Panel::open(parent, current, Path::new("."), Path::new(".")) else {
        return false;
    };
    let global = MSG { hwnd: parent, message: WM_HOTKEY, ..unsafe { std::mem::zeroed() } };
    if unsafe { GetParent(panel.hwnd()) != parent || IsWindowEnabled(parent) == 0 }
        || panel.owns_message(&global) || panel.preprocess(&global)
    {
        return false;
    }
    let dpi = unsafe { GetDpiForWindow(panel.hwnd()).max(96) as i32 };
    // Keep the earlier standalone 510x400 window's compact client footprint.
    panel.set_bounds(0, 0, 490 * dpi / 96, 361 * dpi / 96);
    let ui = &mut panel.editor;
    unsafe {
        msg(ui.cat, CB_SETCURSEL, 2, 0);
        if ui.event(Event::Command(CAT, ON_SEL)).is_err() || ui.index.is_none() {
            return false;
        }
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
    msg(ui.cat, CB_SETCURSEL, 1, 0);
    if ui.event(Event::Command(CAT, ON_SEL)).is_err() {
        return false;
    }
    if ui.mode != Mode::Agents || ui.index != Some(0) {
        return false;
    }
    put(ui.texts[0], "CI 预设");
    put(ui.texts[4], "CI 只读测试提示词");
    if !exercise_select_all(ui.texts[0]) || !exercise_select_all(ui.texts[4]) {
        return false;
    }
    msg(ui.cat, CB_SETCURSEL, 3, 0);
    if ui.event(Event::Command(CAT, ON_SEL)).is_err()
        || ui.mode != Mode::Providers
        || ui.index != Some(0)
        || msg(ui.password, EM_GETPASSWORDCHAR, 0, 0) == 0
    {
        return false;
    }
    put(ui.password, "ci-test-key-not-a-real-secret");
    if !exercise_select_all(ui.password) {
        return false;
    }
    msg(ui.cat, CB_SETCURSEL, 4, 0);
    if ui.event(Event::Command(CAT, ON_SEL)).is_err() || ui.mode != Mode::Appearance {
        return false;
    }
    if msg(ui.appearance[0], CB_GETCOUNT, 0, 0) != 3
        || msg(ui.appearance[1], CB_GETCOUNT, 0, 0) != 2
        || msg(ui.appearance[2], CB_GETCOUNT, 0, 0) != 4
    {
        return false;
    }
    msg(ui.appearance[0], CB_SETCURSEL, 1, 0);
    msg(ui.appearance[1], CB_SETCURSEL, 0, 0);
    msg(ui.appearance[2], CB_SETCURSEL, 2, 0);
    if ui.event(Event::Command(SAVE, 0)).is_err() {
        return false;
    }
    let saved_appearance = serde_json::to_string(&ui.general)
        .ok()
        .and_then(|json| Settings::parse(&json).ok())
        .is_some_and(|settings| {
            settings.ui_theme == ThemeChoice::Light
                && settings.result_layout == ResultLayout::List
                && settings.double_pinyin == ShuangpinScheme::Microsoft
        });
    let Ok(target) = credentials::target(&ui.config_dir, &ui.general.providers[0]) else {
        return false;
    };
    let form_ok = ui.accept
        && saved_appearance
        && ui.general.presets[0].name == "CI 预设"
        && ui.general.presets[0].system_prompt == "CI 只读测试提示词"
        && ui.credentials.lookup(&target) == Some(Some("ci-test-key-not-a-real-secret"))
        && serde_json::to_string(&ui.general)
            .is_ok_and(|json| !json.contains("ci-test-key-not-a-real-secret"));
    let saved = matches!(panel.take_outcome(), Some(Outcome::Save(_)));
    drop(panel);
    let Ok(mut canceled) = Panel::open(parent, current, Path::new("."), Path::new(".")) else {
        return false;
    };
    let escape = MSG {
        hwnd: canceled.hwnd(), message: WM_KEYDOWN, wParam: VK_ESCAPE as usize,
        ..unsafe { std::mem::zeroed() }
    };
    form_ok && saved
        && canceled.preprocess(&escape)
        && matches!(canceled.take_outcome(), Some(Outcome::Cancel))
}

#[cfg(test)]
mod tests {
    use super::*;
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
