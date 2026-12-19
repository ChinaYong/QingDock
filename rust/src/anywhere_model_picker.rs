//! Search only the destinations supplied by the current editor or conversation.
//! Labels are presentation; a choice returns its original snapshot index.
pub(crate) struct Choice {
    pub(crate) alias: String,
    pub(crate) model: String,
    pub(crate) origin: String,
    search: String,
}

impl Choice {
    pub(crate) fn new(alias: &str, model: &str, origin: String) -> Self {
        let search = fold(&format!("{alias} {model} {origin}"));
        Self { alias: alias.into(), model: model.into(), origin, search }
    }
}

fn fold(text: &str) -> String {
    text.chars().flat_map(|ch| {
        let narrow = match ch {
            '\u{3000}' => ' ',
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(ch as u32 - 0xfee0).unwrap_or(ch),
            _ => ch,
        };
        narrow.to_lowercase()
    }).collect()
}

fn matching(choices: &[Choice], query: &str) -> Vec<usize> {
    let query = fold(query);
    let terms: Vec<_> = query.split_whitespace().collect();
    choices.iter().enumerate().filter_map(|(i, choice)|
        terms.iter().all(|term| choice.search.contains(term)).then_some(i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_models_match_provider_model_and_host_without_reordering() {
        let choices = [
            Choice::new("OpenRouter", "claude-sonnet", "https://api.example.invalid".into()),
            Choice::new("OpenRouter Lab", "gpt-4o", "https://gateway.example.invalid".into()),
            Choice::new("另一处", "gpt-4o", "https://private.example.invalid".into()),
        ];
        assert_eq!(matching(&choices, " \u{3000}"), [0, 1, 2]);
        assert_eq!(matching(&choices, "open gpt"), [1]);
        assert_eq!(matching(&choices, "ＧＰＴ　ＯＰＥＮ"), [1]);
        assert_eq!(matching(&choices, "gpt"), [1, 2]);
        assert_eq!(matching(&choices, "另一处 PRIVATE ＧＰＴ－４"), [2]);
        assert!(matching(&choices, "private claude").is_empty());
        assert_eq!(choices[1].alias, "OpenRouter Lab");
        assert_eq!(choices[1].model, "gpt-4o");
        assert_eq!(choices[1].origin, "https://gateway.example.invalid");
    }
}

#[cfg(windows)]
mod win {
    use super::{matching, Choice};
    use crate::{core::Res, keyboard_menu::{ImeProbe, ImeUiState}, native::wide};
    use std::{cell::{Cell, RefCell}, ptr::{null, null_mut}};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::EM_LIMITTEXT,
            HiDpi::GetDpiForWindow,
            Input::{
                Ime::{ImmGetCandidateListCountW, ImmGetCompositionStringW, ImmGetContext,
                    ImmReleaseContext, GCS_COMPSTR, IMN_CHANGECANDIDATE, IMN_CLOSECANDIDATE, IMN_OPENCANDIDATE},
                KeyboardAndMouse::{EnableWindow, GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_DOWN,
                    VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_UP},
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    };

    const SEARCH: i32 = 4001;
    const RESULTS: i32 = 4002;
    const APPLY: i32 = 4003;
    const SEARCH_UNITS: usize = 256;
    const SUBCLASS: usize = 1;
    const FIXTURE_TIMER: usize = 1;

    #[derive(Clone, Copy)]
    pub(crate) enum Fixture { Cancel, Select, SelectPreset(&'static str) }

    #[derive(Clone, Copy, Default)]
    struct Controls {
        query: HWND,
        results: HWND,
        detail: HWND,
        status: HWND,
        apply: HWND,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum EnterTarget { Choose(usize), Cancel }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct EnterPress { focus: HWND, target: EnterTarget }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Use { Conversation, PresetDraft }

    struct Picker<'a> {
        usage: Use,
        choices: &'a [Choice],
        current: Option<usize>,
        fixture: Option<Fixture>,
        fixture_verified: Cell<bool>,
        controls: Cell<Controls>,
        rows: RefCell<Vec<usize>>,
        ime: Cell<ImeUiState>,
        enter: Cell<Option<EnterPress>>,
        active: Cell<bool>,
        ending: Cell<bool>,
    }

    pub(crate) fn choose(
        owner: HWND, choices: &[Choice], current: Option<usize>, fixture: Option<Fixture>,
    ) -> Res<Option<usize>> {
        choose_with(Use::Conversation, owner, choices, current, fixture)
    }

    pub(crate) fn choose_for_preset(
        owner: HWND, choices: &[Choice], current: Option<usize>, fixture: Option<Fixture>,
    ) -> Res<Option<usize>> {
        choose_with(Use::PresetDraft, owner, choices, current, fixture)
    }

    fn choose_with(
        usage: Use, owner: HWND, choices: &[Choice], current: Option<usize>, fixture: Option<Fixture>,
    ) -> Res<Option<usize>> {
        if unsafe { GetForegroundWindow() } != owner { return Ok(None); }
        #[repr(C, align(4))]
        struct Template { header: DLGTEMPLATE, menu_class_title: [u16; 3] }
        let template = Template {
            header: DLGTEMPLATE {
                style: WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_CENTER as u32 | DS_MODALFRAME as u32,
                dwExtendedStyle: 0, cdit: 0, x: 0, y: 0, cx: 318, cy: 210,
            },
            menu_class_title: [0; 3],
        };
        // The dialog is modal on this UI thread, and the pointer's lifetime is
        // entirely within this call. Callbacks only take shared references;
        // no pending RefCell borrow crosses a reentrant Win32 message.
        let picker = Picker {
            usage, choices, current, fixture, fixture_verified: Cell::default(),
            controls: Cell::default(), rows: RefCell::default(), ime: Cell::default(),
            enter: Cell::default(), active: Cell::default(), ending: Cell::default(),
        };
        let result = unsafe {
            DialogBoxIndirectParamW(GetModuleHandleW(null()), &template.header, owner,
                Some(dialog), &picker as *const Picker<'_> as LPARAM)
        };
        match result {
            -1 | -2 => Err("无法打开模型搜索。".into()),
            -3 => Err("模型选择器验收没有完成。".into()),
            _ if fixture.is_some() && !picker.fixture_verified.get() => {
                Err("模型选择器验收没有完成。".into())
            }
            id if id >= 1 && (id as usize) <= choices.len() => Ok(Some(id as usize - 1)),
            _ => Ok(None),
        }
    }

    fn send(h: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { SendMessageW(h, message, w, l) }
    }

    fn set(h: HWND, value: &str) {
        unsafe { SetWindowTextW(h, wide(value).as_ptr()); }
    }

    unsafe fn init(h: HWND, picker: &Picker<'_>) -> bool {
        let (title, label, action) = match picker.usage {
            Use::Conversation => ("选择本次对话的模型", "搜索提供商和模型（仅本次对话）", "使用所选模型"),
            Use::PresetDraft => ("选择预设模型", "搜索已配置的连接和模型（保存后生效）", "选入预设草稿"),
        };
        set(h, title);
        let mut client = RECT::default();
        if GetClientRect(h, &mut client) == 0 { return false; }
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let px = |value| value * dpi / 96;
        let margin = px(12);
        let width = (client.right - 2 * margin).max(1);
        let bottom = client.bottom - margin;
        let font = GetStockObject(DEFAULT_GUI_FONT) as usize;
        let control = |class: &str, label: &str, id, style, ex, x, y, width, height| {
            let child = CreateWindowExW(ex, wide(class).as_ptr(), wide(label).as_ptr(),
                WS_VISIBLE | WS_CHILD | style, x, y, width, height, h, id as usize as HMENU,
                GetModuleHandleW(null()), null());
            if !child.is_null() { send(child, WM_SETFONT, font, 0); }
            child
        };
        let search_label = control("Static", label, 0, 0, 0,
            margin, margin, width, px(17));
        let query = control("Edit", "", SEARCH, WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE,
            margin, margin + px(20), width, px(25));
        let list_y = margin + px(49);
        let detail_y = bottom - px(119);
        let results = control("ListBox", "", RESULTS,
            WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32, WS_EX_CLIENTEDGE,
            margin, list_y, width, (detail_y - list_y - px(6)).max(px(24)));
        let detail = control("Edit", "", 0, WS_VSCROLL | WS_TABSTOP
            | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32, WS_EX_CLIENTEDGE,
            margin, detail_y, width, px(64));
        let status = control("Static", "", 0, SS_NOPREFIX, 0, margin, bottom - px(51), width, px(19));
        let apply = control("Button", action, APPLY, WS_TABSTOP | BS_PUSHBUTTON as u32, 0,
            margin + width - px(210), bottom - px(26), px(125), px(26));
        let cancel = control("Button", "取消", IDCANCEL, WS_TABSTOP | BS_PUSHBUTTON as u32, 0,
            margin + width - px(75), bottom - px(26), px(75), px(26));
        if [search_label, query, results, detail, status, apply, cancel].iter().any(|w| w.is_null()) {
            return false;
        }
        picker.controls.set(Controls { query, results, detail, status, apply });
        send(query, EM_LIMITTEXT, SEARCH_UNITS, 0);
        if ![query, results, apply, cancel].into_iter().all(|child|
            SetWindowSubclass(child, Some(keyboard), SUBCLASS, h as usize) != 0)
        { return false; }
        if !picker.rebuild(true) { return false; }
        SetFocus(query);
        picker.fixture.is_none() || SetTimer(h, FIXTURE_TIMER, 30, None) != 0
    }

    const SS_NOPREFIX: u32 = 0x0080;

    impl Picker<'_> {
        fn selected(&self) -> Option<usize> {
            let index = send(self.controls.get().results, LB_GETCURSEL, 0, 0);
            self.rows.borrow().get(usize::try_from(index).ok()?).copied()
        }

        fn paint_selection(&self) {
            let controls = self.controls.get();
            let selected = self.selected().and_then(|index| self.choices.get(index));
            let count = self.rows.borrow().len();
            if let Some(choice) = selected {
                set(controls.detail, &format!("连接：{}\r\n模型：{}\r\n接收方：{}",
                    choice.alias, choice.model, choice.origin));
                let action = match self.usage {
                    Use::Conversation => "Enter 切换 · 不会发送",
                    Use::PresetDraft => "Enter 选入草稿 · 保存后生效",
                };
                set(controls.status, &format!("{count} 个结果 · ↑↓ 选择 · {action}"));
            } else {
                set(controls.detail, match self.usage {
                    Use::Conversation => "当前模型未改变。",
                    Use::PresetDraft => "预设草稿未改变。",
                });
                set(controls.status, "没有匹配的模型。改一下搜索词，或按 Esc 返回。");
            }
            unsafe { EnableWindow(controls.apply, i32::from(selected.is_some())); }
        }

        fn rebuild(&self, initial: bool) -> bool {
            let controls = self.controls.get();
            let preferred = if initial { self.current } else { self.selected() };
            let mut query = [0u16; SEARCH_UNITS + 1];
            let units = unsafe { GetWindowTextW(controls.query, query.as_mut_ptr(), query.len() as i32) }.max(0);
            let query = String::from_utf16_lossy(&query[..units as usize]);
            let rows = matching(self.choices, &query);
            let preferred = preferred.and_then(|index| rows.iter().position(|&i| i == index)).unwrap_or(0);
            send(controls.results, WM_SETREDRAW, 0, 0);
            send(controls.results, LB_RESETCONTENT, 0, 0);
            for (position, &index) in rows.iter().enumerate() {
                let choice = &self.choices[index];
                let marker = if Some(index) == self.current { "（当前）" } else { "" };
                let label = wide(&format!("{} · {}{marker}", choice.alias, choice.model));
                if send(controls.results, LB_ADDSTRING, 0, label.as_ptr() as LPARAM) != position as isize {
                    return false; // Dialog closes instead of retaining an ambiguous index.
                }
            }
            let found = !rows.is_empty();
            *self.rows.borrow_mut() = rows;
            if found {
                send(controls.results, LB_SETCURSEL, preferred, 0);
                send(controls.results, LB_SETTOPINDEX, preferred, 0);
            }
            send(controls.results, WM_SETREDRAW, 1, 0);
            unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(controls.results, null(), 1); }
            self.paint_selection();
            true
        }

        fn move_selection(&self, down: bool) {
            let list = self.controls.get().results;
            let count = self.rows.borrow().len();
            if count == 0 { return; }
            let old = usize::try_from(send(list, LB_GETCURSEL, 0, 0)).unwrap_or(0).min(count - 1);
            let next = if down { (old + 1).min(count - 1) } else { old.saturating_sub(1) };
            send(list, LB_SETCURSEL, next, 0);
            let top = send(list, LB_GETTOPINDEX, 0, 0).max(0) as usize;
            let row_height = send(list, LB_GETITEMHEIGHT, 0, 0).max(1) as i32;
            let mut rect = RECT::default();
            if unsafe { GetClientRect(list, &mut rect) } != 0 {
                if let Some(top) = crate::keyboard_menu::listbox_reveal_top(
                    top, next, (rect.bottom / row_height) as usize,
                ) {
                    send(list, LB_SETTOPINDEX, top, 0);
                }
            }
            self.paint_selection();
        }

        fn ime_active(&self) -> bool {
            let tracked = self.ime.get();
            let query = self.controls.get().query;
            unsafe {
                let context = ImmGetContext(query);
                if context.is_null() { return ImeProbe { tracked, ..ImeProbe::default() }.is_active(); }
                let comp_str_bytes = ImmGetCompositionStringW(context, GCS_COMPSTR, null_mut(), 0);
                let mut candidate_list_count = 0;
                let candidate_list_bytes = ImmGetCandidateListCountW(context, &mut candidate_list_count);
                ImmReleaseContext(query, context);
                ImeProbe { tracked, comp_str_bytes, candidate_list_bytes, candidate_list_count }.is_active()
            }
        }
    }

    unsafe fn finish(h: HWND, picker: &Picker<'_>, result: isize) {
        if !picker.ending.replace(true) {
            KillTimer(h, FIXTURE_TIMER);
            EndDialog(h, result);
        }
    }

    unsafe fn select(h: HWND, picker: &Picker<'_>, index: usize) {
        if GetForegroundWindow() == h && picker.active.get()
            && !picker.ime_active() && picker.selected() == Some(index)
        {
            finish(h, picker, index as isize + 1);
        }
    }

    unsafe extern "system" fn dialog(h: HWND, message: u32, w: WPARAM, l: LPARAM) -> isize {
        if message == WM_INITDIALOG {
            let picker = &*(l as *const Picker<'_>);
            SetWindowLongPtrW(h, GWLP_USERDATA, l);
            if !init(h, picker) { finish(h, picker, -2); }
            return 0; // init explicitly focused the query.
        }
        let Some(picker) = (GetWindowLongPtrW(h, GWLP_USERDATA) as *const Picker<'_>).as_ref()
        else { return 0; };
        let controls = picker.controls.get();
        match message {
            WM_ACTIVATE if w as u16 == WA_INACTIVE as u16 => {
                // Loss of this owned interaction never carries a choice back.
                if picker.active.get() { finish(h, picker, 0); }
                1
            }
            WM_ACTIVATE => { picker.active.set(true); 0 }
            WM_CLOSE => { finish(h, picker, 0); 1 }
            WM_COMMAND => {
                let (id, note, child) = (i32::from(w as u16), (w >> 16) as u32, l as HWND);
                match id {
                    SEARCH if child == controls.query && note == EN_CHANGE => {
                        picker.enter.set(None);
                        if !picker.rebuild(false) { finish(h, picker, -2); }
                    }
                    RESULTS if child == controls.results && note == LBN_SELCHANGE => {
                        picker.enter.set(None);
                        picker.paint_selection();
                    }
                    APPLY if child == controls.apply && note == BN_CLICKED && GetFocus() == child => {
                        if let Some(index) = picker.selected() { select(h, picker, index); }
                    }
                    IDCANCEL if note == BN_CLICKED && !picker.ime_active() => finish(h, picker, 0),
                    _ => return 0,
                }
                1
            }
            WM_TIMER if w == FIXTURE_TIMER && picker.fixture.is_some() => {
                KillTimer(h, FIXTURE_TIMER);
                // The existing ordinary-conversation smoke fixture controls
                // only this dialog, not the shared desktop or keyboard.
                if GetForegroundWindow() != h || GetFocus() != controls.query {
                    finish(h, picker, -3);
                } else {
                    let before = picker.selected();
                    set(controls.query, "不存在的 模型");
                    let empty = picker.selected().is_none();
                    send(controls.query, WM_KEYDOWN, usize::from(VK_RETURN), 1);
                    send(controls.query, WM_KEYUP, usize::from(VK_RETURN), (3 << 30) | 1);
                    if !empty || picker.ending.get() {
                        finish(h, picker, -3);
                    } else {
                        match picker.fixture {
                            Some(Fixture::Cancel) => {
                                send(controls.query, WM_KEYDOWN, usize::from(VK_ESCAPE), 1);
                                picker.fixture_verified.set(picker.ending.get());
                            }
                            Some(Fixture::SelectPreset(query)) => {
                                set(controls.query, query);
                                let index = picker.selected();
                                if picker.usage == Use::PresetDraft && picker.rows.borrow().len() == 1
                                    && index.is_some()
                                {
                                    send(controls.query, WM_KEYDOWN, usize::from(VK_RETURN), 1);
                                    send(controls.query, WM_KEYUP, usize::from(VK_RETURN), (3 << 30) | 1);
                                    picker.fixture_verified.set(picker.ending.get());
                                }
                            }
                            Some(Fixture::Select) => {
                                set(controls.query, "ＦＩＸＴＵＲＥ　ＱＩＮＧＤＯＣＫ");
                                let first = picker.selected();
                                send(controls.query, WM_KEYDOWN, usize::from(VK_RETURN), 1);
                                let armed_first = first.is_some_and(|index| picker.enter.get()
                                    == Some(EnterPress { focus: controls.query, target: EnterTarget::Choose(index) }));
                                send(controls.query, WM_KEYDOWN, usize::from(VK_DOWN), 1);
                                let moved = picker.selected().filter(|&index| Some(index) != first);
                                send(controls.query, WM_KEYUP, usize::from(VK_RETURN), (3 << 30) | 1);
                                // A release for A must not choose B. The modal
                                // must still be open before a distinct Enter.
                                if before.is_some() && armed_first && !picker.ending.get() {
                                    if let Some(index) = moved {
                                        send(controls.query, WM_KEYDOWN, usize::from(VK_RETURN), 1);
                                        let armed_fresh = picker.enter.get() == Some(EnterPress {
                                            focus: controls.query, target: EnterTarget::Choose(index),
                                        });
                                        send(controls.query, WM_KEYUP, usize::from(VK_RETURN), (3 << 30) | 1);
                                        picker.fixture_verified.set(armed_fresh && picker.ending.get());
                                    }
                                }
                            }
                            None => {}
                        }
                        if !picker.ending.get() { finish(h, picker, -3); }
                    }
                }
                1
            }
            WM_NCDESTROY => { SetWindowLongPtrW(h, GWLP_USERDATA, 0); 0 }
            _ => 0,
        }
    }

    unsafe fn plain() -> bool {
        [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().all(|k| GetKeyState(i32::from(k)) >= 0)
    }

    unsafe extern "system" fn keyboard(
        hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, id: usize, owner: usize,
    ) -> LRESULT {
        let h = owner as HWND;
        let Some(picker) = (GetWindowLongPtrW(h, GWLP_USERDATA) as *const Picker<'_>).as_ref()
        else { return DefSubclassProc(hwnd, message, w, l); };
        let controls = picker.controls.get();
        let mut ime = picker.ime.get();
        match message {
            WM_GETDLGCODE if l != 0 => {
                let key = (*(l as *const MSG)).wParam as u16;
                let base = DefSubclassProc(hwnd, message, w, l);
                // Prevent the dialog manager from ever turning Enter in the
                // search box (including via an IME) into a default action.
                return base | if matches!(key, VK_RETURN | VK_ESCAPE) {
                    DLGC_WANTMESSAGE as isize
                } else if hwnd == controls.query && matches!(key, VK_UP | VK_DOWN) {
                    DLGC_WANTARROWS as isize
                } else { 0 };
            }
            WM_IME_STARTCOMPOSITION if hwnd == controls.query => {
                ime.on_start_composition();
                picker.ime.set(ime);
                picker.enter.set(None);
            }
            WM_IME_ENDCOMPOSITION if hwnd == controls.query => {
                ime.on_end_composition();
                picker.ime.set(ime);
                picker.enter.set(None);
            }
            WM_IME_NOTIFY if hwnd == controls.query => {
                match w as u32 {
                    IMN_OPENCANDIDATE | IMN_CHANGECANDIDATE => {
                        ime.on_open_candidate(l as u32);
                        picker.enter.set(None);
                    }
                    IMN_CLOSECANDIDATE => { ime.on_close_candidate(l as u32); }
                    _ => {}
                }
                picker.ime.set(ime);
            }
            WM_KILLFOCUS => {
                picker.enter.set(None);
                if hwnd == controls.query { picker.ime.set(ImeUiState::default()); }
            }
            LB_SETCURSEL if hwnd == controls.results => {
                // Unlike a mouse or native list-key navigation, a
                // programmatic highlight change emits no LBN_SELCHANGE.
                let before = picker.selected();
                let result = DefSubclassProc(hwnd, message, w, l);
                if picker.selected() != before { picker.enter.set(None); }
                return result;
            }
            WM_KEYDOWN if GetFocus() == hwnd => {
                let key = w as u16;
                if plain() && !picker.ime_active() {
                    if key == VK_ESCAPE {
                        finish(h, picker, 0);
                        return 0;
                    }
                    if key == VK_RETURN {
                        if l & (1 << 30) == 0 {
                            let target = if GetDlgCtrlID(hwnd) == IDCANCEL { Some(EnterTarget::Cancel) }
                                else { picker.selected().map(EnterTarget::Choose) };
                            picker.enter.set(target.map(|target| EnterPress { focus: hwnd, target }));
                        }
                        return 0;
                    }
                    if hwnd == controls.query && matches!(key, VK_UP | VK_DOWN) {
                        picker.move_selection(key == VK_DOWN);
                        return 0;
                    }
                }
            }
            WM_KEYUP if w == usize::from(VK_RETURN) => {
                if let Some(press) = picker.enter.take() {
                    if press.focus == hwnd && GetFocus() == hwnd && plain()
                        && l & (3 << 30) == (3 << 30) && !picker.ime_active()
                    {
                        match press.target {
                            EnterTarget::Choose(index) => select(h, picker, index),
                            EnterTarget::Cancel => finish(h, picker, 0),
                        }
                    }
                    return 0;
                }
            }
            WM_CHAR if w == usize::from(VK_RETURN) && !picker.ime_active() => return 0,
            WM_NCDESTROY => { RemoveWindowSubclass(hwnd, Some(keyboard), id); }
            _ => {}
        }
        DefSubclassProc(hwnd, message, w, l)
    }
}

#[cfg(windows)]
pub(crate) use win::{choose, choose_for_preset, Fixture};
