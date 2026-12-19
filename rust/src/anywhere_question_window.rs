//! Native temporary question surface. The App owns the existing job and
//! clipboard brokers; this window only issues narrowly scoped receipts.
use crate::{
    app::{append_native_reply_tail, consent_identity, native_reply_write, paint_owned_thumbnail,
        reply_output_at_bottom, NativeReplyAppend, REPLY_APPEND_UNITS},
    app::anywhere_ordinary::{OrdinaryPaint, ReplyTarget, WorkspaceBookmark},
    anywhere_wic::NormalizedPng,
    anywhere_question::{Document, DraftStamp, PresetTextSource, ReplyOwner, VisionSource},
    core::{self, AppearanceChange, Preset, Provider, QuestionContext, Res, Settings, SettingsArea, VisionConnection},
    settings_ui::{self, Panel},
    host_clipboard, image_thumbnail::Thumbnail, keyboard_menu::{ImeProbe, ImeUiState},
    native::{self, wide},
    plugin_frame::{Frame, FrameEvent, Kind},
};
use std::{cell::RefCell, path::Path, ptr::{null, null_mut}, sync::Arc};
use crate::anywhere_attachment_modal as attachment_modal;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{CreateFontW, DeleteObject, RedrawWindow, DEFAULT_CHARSET, HFONT,
        RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW},
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount},
    UI::{
        Controls::{DRAWITEMSTRUCT, EM_GETFIRSTVISIBLELINE, EM_GETLIMITTEXT, EM_GETSEL, EM_LIMITTEXT, EM_LINESCROLL,
            EM_SCROLLCARET, EM_SETSEL},
        HiDpi::GetDpiForWindow,
        Input::{
            Ime::{ImmGetCandidateListCountW, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR},
            KeyboardAndMouse::{EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetFocus,
                VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE},
        },
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const EDIT: u16 = 3010;
const PNG_PREVIEW: u16 = 3011;
pub(crate) const DIRECT_PROMPT: u16 = 3012;
pub(crate) const DIRECT_RECIPIENT: u16 = 3013;
const EDIT_CHANGE: u16 = 0x0300;
const SS_NOPREFIX: u32 = 0x0080;
const SS_OWNERDRAW: u32 = 0x000d;
const CONTENT_SUBCLASS: usize = 11;
const EDIT_SUBCLASS: usize = 12;
const BUTTON_SUBCLASS: usize = 13;
const OUTPUT_SUBCLASS: usize = 14;

#[repr(u16)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Send = 3020,
    CopyContext,
    Preview,
    Replace,
    Model,
    CopyReply,
    SaveReply,
    Cancel,
    Back,
    Settings,
    Use,
    PasteNew,
}

impl Action {
    const ROWS: [(Self, &'static str); 12] = [
        (Self::Send, "发送（含背景）"),
        (Self::CopyContext, "复制问题和背景"),
        (Self::Preview, "看原文"),
        (Self::Replace, "贴新背景"),
        (Self::Model, "模型 ▾"),
        (Self::CopyReply, "复制回答"),
        (Self::SaveReply, "保存回答"),
        (Self::Cancel, "取消生成"),
        (Self::Back, "返回"),
        (Self::Settings, "设置"),
        (Self::Use, "提问"),
        (Self::PasteNew, "粘贴背景…"),
    ];
    fn from_id(id: u16) -> Option<Self> {
        Self::ROWS.iter().find_map(|&(action, _)| (action as u16 == id).then_some(action))
    }
    fn index(self) -> usize { self as usize - Self::Send as usize }
    fn allowed(self, page: Page, document: bool) -> bool {
        match (page, self) {
            (Page::DirectDetails, Self::Preview | Self::Back) => true,
            (Page::DirectDetails, _) => false,
            (Page::Settings, Self::Use) => true,
            (Page::Settings, _) => false,
            (Page::Use, Self::Settings | Self::Back) => true,
            (Page::Use, Self::PasteNew) => !document,
            (Page::Use, Self::Use) => false,
            (Page::Use, _) => document,
            (Page::Ordinary, Self::Settings | Self::Back | Self::Send | Self::Preview | Self::Model
                | Self::CopyReply | Self::SaveReply | Self::Cancel) => true,
            (Page::Ordinary, _) => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page { Use, Settings, Ordinary, DirectDetails }

#[derive(Clone, Copy)]
pub(crate) struct Receipt {
    pub(crate) action: Action,
    pub(crate) draft: Option<DraftStamp>,
    pub(crate) ordinary: Option<u64>,
    page_epoch: u64,
    editor_revision: u64,
    focus: HWND,
    hwnd: HWND,
    pub(crate) clipboard_sequence: Option<u32>,
    direct_press: Option<DirectPress>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Press { Pointer, Space }

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirectPaint { at: u32, output_revision: u64 }

#[derive(Clone, Copy)]
struct DirectPress { down: u32, paint: DirectPaint }

#[derive(Clone, Copy)]
struct DirectInput { message: u32, w: WPARAM, l: LPARAM, time: u32 }

struct UiSlot {
    hwnd: HWND,
    edit: HWND,
    wake: HWND,
    doc: Option<DraftStamp>,
    ordinary: Option<u64>,
    page: Page,
    page_epoch: u64,
    revision: u64,
    ime: ImeUiState,
    output_revision: u64,
    png_preview: Option<Thumbnail>,
    direct_thumbnail: Option<Thumbnail>,
    png_focus_epoch: u64,
    press: Option<(Press, Receipt)>,
    attachment_enter: Option<Receipt>,
    release: Option<Receipt>,
    queued: Option<Receipt>,
    direct_after: Option<u32>,
    direct_lost: bool,
    direct_input: Option<DirectInput>,
    direct_paints: u64,
    direct_paint: Option<DirectPaint>,
}

thread_local! { static UI: RefCell<Vec<UiSlot>> = const { RefCell::new(Vec::new()) }; }

fn with_slot<T>(owner: HWND, f: impl FnOnce(&mut UiSlot) -> T) -> Option<T> {
    UI.with(|slots| slots.borrow_mut().iter_mut().find(|s| s.hwnd == owner).map(f))
}

fn ime_probe(owner: HWND) -> Option<ImeProbe> {
    let (tracked, edit) = with_slot(owner, |s| (s.ime, s.edit))?;
    unsafe {
        let context = ImmGetContext(edit);
        if context.is_null() { return Some(ImeProbe { tracked, ..ImeProbe::default() }); }
        let comp_str_bytes = ImmGetCompositionStringW(context, GCS_COMPSTR, null_mut(), 0);
        let mut candidate_list_count = 0;
        let candidate_list_bytes = ImmGetCandidateListCountW(context, &mut candidate_list_count);
        ImmReleaseContext(edit, context);
        Some(ImeProbe { tracked, comp_str_bytes, candidate_list_bytes, candidate_list_count })
    }
}

fn ime_active(owner: HWND) -> bool {
    // Share the launcher rule: an allocated candidate buffer is not proof
    // of an active candidate list when the reported list count is zero.
    ime_probe(owner).is_none_or(ImeProbe::is_active)
}

fn capture(owner: HWND, focus: HWND, action: Action, native_down: Option<u32>) -> Option<Receipt> {
    if !crate::plugin_frame::identity(owner).is_some_and(|window| window.accepts_ui())
        || ime_active(owner)
        || unsafe { IsWindowVisible(focus) == 0 || IsWindowEnabled(focus) == 0 }
    { return None; }
    let (draft, ordinary, page_epoch, editor_revision, direct_press) = with_slot(owner, |s| {
        if !action.allowed(s.page, s.doc.is_some()) || s.direct_lost { return None; }
        let direct_press = match (action, s.direct_after) {
            (Action::Send, Some(after)) => {
                let paint = s.direct_paint.filter(|paint| paint.output_revision == s.output_revision)?;
                let down = native_down.filter(|&time| direct_down_is_new(time, after, paint.at))?;
                if !unsafe { plain() } { return None; }
                Some(DirectPress { down, paint })
            }
            _ => None,
        };
        Some((s.doc, s.ordinary, s.page_epoch, s.revision, direct_press))
    })??;
    let clipboard_sequence = matches!(action, Action::CopyContext | Action::CopyReply | Action::Replace | Action::PasteNew)
        .then(host_clipboard::launcher_clipboard_sequence);
    Some(Receipt { action, draft, ordinary, page_epoch, editor_revision, focus, hwnd: owner, clipboard_sequence, direct_press })
}

fn direct_release(stamp: Receipt, native_up: Option<u32>) -> bool {
    stamp.direct_press.is_none_or(|press|
        native_up.is_some_and(|time| fresh_message_time(time, press.down)) && unsafe { plain() })
}

fn direct_paint_is_current(s: &UiSlot, stamp: Receipt) -> bool {
    if stamp.action != Action::Send { return true; }
    match (s.direct_after, stamp.direct_press) {
        (Some(_), Some(press)) => s.direct_paint == Some(press.paint)
            && press.paint.output_revision == s.output_revision,
        (None, None) => true,
        _ => false,
    }
}

fn queue(stamp: Receipt) {
    if let Some(wake) = with_slot(stamp.hwnd, |s| {
        if s.doc != stamp.draft || s.ordinary != stamp.ordinary || s.page_epoch != stamp.page_epoch || s.revision != stamp.editor_revision
            || s.direct_lost || !direct_paint_is_current(s, stamp)
            || !stamp.action.allowed(s.page, s.doc.is_some()) { return None; }
        // Do not overwrite a prior pending command. Each consumed action
        // needs its own fresh native press or a nonrepeated key down.
        if s.queued.is_some() { return None; }
        s.queued = Some(stamp);
        Some(s.wake)
    }).flatten() {
        unsafe { PostMessageW(wake, WM_NULL, 0, 0); }
    }
}

unsafe extern "system" fn frame_controls(
    hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, _: usize,
) -> LRESULT {
    if msg == WM_ACTIVATE && w as u16 == WA_INACTIVE as u16 {
        let wake = with_slot(hwnd, |s| {
            s.png_focus_epoch = s.png_focus_epoch.wrapping_add(1);
            if s.direct_after.is_none() { return None; }
            s.direct_lost = true;
            s.direct_thumbnail = None;
            s.direct_paint = None;
            s.direct_input = None;
            s.press = None;
            s.attachment_enter = None;
            s.queued = None;
            Some(s.wake)
        }).flatten();
        if let Some(wake) = wake { PostMessageW(wake, WM_NULL, 0, 0); }
    }
    if matches!(msg, WM_SIZE | WM_DPICHANGED) {
        with_slot(hwnd, |s| {
            if s.direct_after.is_some() {
                s.page_epoch = s.page_epoch.wrapping_add(1);
                s.direct_paint = None;
                s.direct_input = None;
                s.press = None;
                s.attachment_enter = None;
                s.release = None;
                s.queued = None;
            }
        });
    }
    if msg == WM_DRAWITEM && w == usize::from(PNG_PREVIEW) && l != 0 {
        let item = &*(l as *const DRAWITEMSTRUCT);
        if item.hwndItem == GetDlgItem(hwnd, i32::from(PNG_PREVIEW)) && !item.hwndItem.is_null() {
            with_slot(hwnd, |s| {
                let thumb = if s.page == Page::DirectDetails {
                    (!s.direct_lost).then_some(s.direct_thumbnail.as_ref()).flatten()
                } else { s.png_preview.as_ref() };
                paint_owned_thumbnail(item, thumb);
            });
            return 1;
        }
    }
    if msg == WM_COMMAND && w >> 16 == usize::from(EDIT_CHANGE)
        && w as u16 == EDIT && l as HWND == GetDlgItem(hwnd, i32::from(EDIT))
    {
        with_slot(hwnd, |s| s.revision = s.revision.wrapping_add(1));
        return 0;
    }
    if msg == WM_COMMAND && w >> 16 == 0 && Action::from_id(w as u16).is_some() {
        let control = l as HWND;
        if !control.is_null() && GetDlgItem(hwnd, i32::from(w as u16)) == control && GetFocus() == control {
            let release = with_slot(hwnd, |s| s.release).flatten();
            if let Some(receipt) = release.filter(|r| r.focus == control && r.action as u16 == w as u16) {
                queue(receipt);
            }
        }
        return 0;
    }
    if msg == WM_NCDESTROY { RemoveWindowSubclass(hwnd, Some(frame_controls), id); }
    DefSubclassProc(hwnd, msg, w, l)
}

unsafe extern "system" fn edit_events(
    hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, owner: usize,
) -> LRESULT {
    let owner = owner as HWND;
    // A multiline Edit may not send EN_CHANGE for WM_SETTEXT.
    match msg {
        WM_SETTEXT => { with_slot(owner, |s| s.revision = s.revision.wrapping_add(1)); }
        WM_IME_STARTCOMPOSITION => { with_slot(owner, |s| {
            s.ime.on_start_composition();
            s.revision = s.revision.wrapping_add(1);
            s.attachment_enter = None;
        }); }
        WM_IME_ENDCOMPOSITION => { with_slot(owner, |s| s.ime.on_end_composition()); }
        WM_IME_NOTIFY if w == 0x0005 => { with_slot(owner, |s| {
            s.ime.on_open_candidate(l as u32);
            s.attachment_enter = None;
        }); }
        WM_IME_NOTIFY if w == 0x0004 => { with_slot(owner, |s| s.ime.on_close_candidate(l as u32)); }
        WM_KILLFOCUS | WM_IME_SETCONTEXT if msg == WM_KILLFOCUS || w == 0 => {
            with_slot(owner, |s| {
                s.ime.reset();
                if s.attachment_enter.is_some_and(|r| r.focus == hwnd) { s.attachment_enter = None; }
            });
        }
        WM_NCDESTROY => { RemoveWindowSubclass(hwnd, Some(edit_events), id); }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, w, l)
}

fn fresh_message_time(message: u32, not_before: u32) -> bool {
    // Win32 message and tick clocks wrap; the delay here is at most seconds.
    message.wrapping_sub(not_before) < (1u32 << 31)
}

fn direct_down_is_new(down: u32, original_floor: u32, painted: u32) -> bool {
    down != painted && fresh_message_time(down, painted) && fresh_message_time(down, original_floor)
}

#[test]
fn direct_confirmation_requires_a_press_after_both_floors() {
    assert!(!direct_down_is_new(100, 600, 90));
    assert!(direct_down_is_new(600, 600, 450));
    assert!(!direct_down_is_new(600, 450, 710));
    assert!(!direct_down_is_new(710, 450, 710));
    assert!(direct_down_is_new(711, 450, 710));
    assert!(!direct_down_is_new(u32::MAX, u32::MAX - 3, 10));
    assert!(direct_down_is_new(11, u32::MAX - 3, 10));
    assert!(!fresh_message_time(10, 11));
    assert!(fresh_message_time(11, 11)); // Native messages can share one coarse clock tick.
}

unsafe fn plain() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().all(|k| GetKeyState(i32::from(k)) >= 0)
}

unsafe extern "system" fn button_events(
    hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, owner: usize,
) -> LRESULT {
    let owner = owner as HWND;
    let Some(action) = Action::from_id(GetDlgCtrlID(hwnd) as u16) else {
        return DefSubclassProc(hwnd, msg, w, l);
    };
    let already = with_slot(owner, |s| s.release.is_some()).unwrap_or(false);
    let direct = action == Action::Send && with_slot(owner, |s| s.direct_after.is_some()) == Some(true);
    let native_time = if direct && matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_KEYDOWN | WM_KEYUP) {
        with_slot(owner, |s| s.direct_input.take()).flatten()
            .filter(|input| input.message == msg && input.w == w && input.l == l).map(|input| input.time)
    } else { None };
    let keep = |kind| {
        let at = capture(owner, hwnd, action, native_time);
        with_slot(owner, |s| s.press = at.map(|r| (kind, r)));
    };
    let take = |kind| with_slot(owner, |s| s.press.take()).flatten()
        .filter(|(source, stamp)| *source == kind && stamp.focus == hwnd && direct_release(*stamp, native_time))
        .map(|(_, stamp)| stamp);
    let release = match msg {
        WM_LBUTTONDBLCLK if direct => {
            with_slot(owner, |s| s.press = None);
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if !already => { keep(Press::Pointer); None }
        WM_LBUTTONUP if !already => take(Press::Pointer),
        WM_KEYDOWN if w == usize::from(VK_SPACE) && !already => {
            if l & (1 << 30) != 0 { return 0; }
            if plain() { keep(Press::Space); }
            else if direct { with_slot(owner, |s| s.press = None); }
            None
        }
        WM_KEYUP if w == usize::from(VK_SPACE) && !already => {
            let press = take(Press::Space);
            if plain() { press } else { None }
        }
        WM_KILLFOCUS | WM_CAPTURECHANGED | WM_CANCELMODE => {
            with_slot(owner, |s| {
                if s.press.is_some_and(|(_, r)| r.focus == hwnd) { s.press = None; }
                if matches!(msg, WM_KILLFOCUS | WM_CANCELMODE)
                    && s.attachment_enter.is_some_and(|r| r.focus == hwnd) { s.attachment_enter = None; }
            });
            None
        }
        WM_NCDESTROY => { RemoveWindowSubclass(hwnd, Some(button_events), id); None }
        _ => None,
    };
    if let Some(receipt) = release {
        with_slot(owner, |s| s.release = Some(receipt));
        let result = DefSubclassProc(hwnd, msg, w, l);
        with_slot(owner, |s| s.release = None);
        result
    } else {
        DefSubclassProc(hwnd, msg, w, l)
    }
}

// This view is for reading and scrolling, not a clipboard/export action.
unsafe fn detail_clipboard_input(msg: u32, w: WPARAM) -> bool {
    matches!(msg, WM_COPY | WM_CUT | WM_PASTE | WM_CONTEXTMENU)
        || (msg == WM_CHAR && matches!(w, 3 | 22 | 24))
        || (msg == WM_KEYDOWN && ((GetKeyState(i32::from(VK_CONTROL)) < 0
            && matches!(w, 0x43 | 0x56 | 0x58 | 0x2d)) // C, V, X, Insert
            || (GetKeyState(i32::from(VK_SHIFT)) < 0 && matches!(w, 0x2d | 0x2e))))
}
unsafe extern "system" fn detail_readonly_events(
    hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, _: usize,
) -> LRESULT {
    if detail_clipboard_input(msg, w) { return 0; }
    if msg == WM_NCDESTROY { RemoveWindowSubclass(hwnd, Some(detail_readonly_events), id); }
    DefSubclassProc(hwnd, msg, w, l)
}

unsafe extern "system" fn observe_output(
    hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, owner: usize,
) -> LRESULT {
    if detail_clipboard_input(msg, w)
        && with_slot(owner as HWND, |s| s.page == Page::DirectDetails).unwrap_or(false)
    { return 0; }
    if native_reply_write(msg) {
        with_slot(owner as HWND, |s| s.output_revision = s.output_revision.wrapping_add(1));
    }
    if msg == WM_NCDESTROY { RemoveWindowSubclass(hwnd, Some(observe_output), id); }
    let result = DefSubclassProc(hwnd, msg, w, l);
    if msg == WM_PAINT {
        with_slot(owner as HWND, |s| {
            if s.direct_after.is_some() { s.direct_paints = s.direct_paints.wrapping_add(1); }
        });
    }
    result
}

struct OutputProjection {
    owner: ReplyTarget,
    shown_bytes: usize,
    units: usize,
    revision: u64,
}

struct PreviewRestore {
    output_range: (u32, u32),
    first_line: isize,
}

struct AnywhereEditor {
    panel: Panel,
    providers: Vec<Provider>,
    presets: Vec<Preset>,
    vision_connections: Vec<VisionConnection>,
}

impl AnywhereEditor {
    fn clean(&self) -> bool {
        self.panel.anywhere_draft_unchanged(&self.providers, &self.presets, &self.vision_connections)
    }
    fn current(&self, settings: &Settings) -> bool {
        self.providers == settings.providers && self.presets == settings.presets
            && self.vision_connections == settings.vision_connections
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SettingsReceipt {
    frame: crate::plugin_frame::Identity,
    panel: HWND,
    mode_epoch: u64,
}

struct DirectDetails { recipient: HWND, prompt: HWND, image: Option<DirectImage> }

struct DirectImage {
    png: Arc<NormalizedPng>,
    stamp: DraftStamp,
    page_epoch: u64,
    focus_epoch: u64,
    pending: bool,
    request: String,
    summary: String,
}

pub(crate) struct QuestionWindow {
    // The child editor and its uncloned secret drafts drop before its root.
    settings: Option<AnywhereEditor>,
    page: Page,
    frame: Frame,
    title: HWND,
    hint: HWND,
    question_label: HWND,
    edit: HWND,
    output: HWND,
    png_preview_child: HWND,
    png_preview_pending: Option<(Receipt, u64)>,
    status: HWND,
    buttons: [HWND; 12],
    font: HFONT,
    dpi: u32,
    document: Option<Document>,
    ordinary: Option<OrdinaryPaint>,
    direct_notice: Option<String>,
    // Created only while this one frozen TXT/MD confirmation is expanded.
    direct_details: Option<DirectDetails>,
    output_before_preview: Option<PreviewRestore>,
    output_projection: Option<OutputProjection>,
    append_refused: Option<ReplyTarget>,
    appended_last_frame: bool,
}

impl QuestionWindow {
    pub(crate) fn create(wake: HWND, icon: HICON) -> Res<Self> {
        let frame = Frame::create(Kind::Anywhere, wake, icon)?;
        let h = frame.hwnd();
        let (title, hint, question_label, edit, output, png_preview_child, status, buttons) = unsafe {
            let static_text = |text| control(h, "Static", text, 0, SS_NOPREFIX, 0);
            (
                static_text("临时提问"),
                static_text(""),
                static_text("问题（Ctrl+Enter 发送）"),
                control(h, "Edit", "", EDIT, WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                    WS_EX_CLIENTEDGE),
                control(h, "Edit", "", 0, WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32,
                    WS_EX_CLIENTEDGE),
                control(h, "Static", "图片预览（透明区域显示为浅灰）", PNG_PREVIEW, SS_OWNERDRAW, 0),
                static_text(""),
                Action::ROWS.map(|(action, text)| control(h, "Button", text, action as u16, WS_TABSTOP, 0)),
            )
        };
        if [title, hint, question_label, edit, output, png_preview_child, status].into_iter().chain(buttons).any(|w| w.is_null()) {
            return Err("无法创建 AI Anywhere 提问控件。".into());
        }
        UI.with(|slots| slots.borrow_mut().push(UiSlot { hwnd: h, wake, edit, doc: None, ordinary: None, page: Page::Use, page_epoch: 0,
            revision: 0, ime: ImeUiState::default(), output_revision: 0,
            png_preview: None, direct_thumbnail: None, png_focus_epoch: 0, press: None, attachment_enter: None,
            release: None, queued: None, direct_after: None, direct_lost: false,
            direct_input: None, direct_paints: 0, direct_paint: None }));
        let mut s = Self { settings: None, page: Page::Use, frame, title, hint, question_label, edit, output,
            png_preview_child, png_preview_pending: None, status, buttons,
            font: null_mut(), dpi: 0, document: None, ordinary: None, direct_notice: None, direct_details: None, output_before_preview: None,
            output_projection: None, append_refused: None, appended_last_frame: false };
        let subclasses = unsafe { SetWindowSubclass(h, Some(frame_controls), CONTENT_SUBCLASS, 0) != 0
            && SetWindowSubclass(edit, Some(edit_events), EDIT_SUBCLASS, h as usize) != 0
            && SetWindowSubclass(output, Some(observe_output), OUTPUT_SUBCLASS, h as usize) != 0
            && buttons.into_iter().all(|b| SetWindowSubclass(b, Some(button_events), BUTTON_SUBCLASS, h as usize) != 0) };
        if !subclasses { return Err("无法保护 AI Anywhere 控件。".into()); }
        send(edit, EM_LIMITTEXT, core::MAX_TEXT, 0);
        send(output, EM_LIMITTEXT, REPLY_APPEND_UNITS, 0);
        s.layout();
        s.changed();
        Ok(s)
    }

    pub(crate) fn owns(&self, h: HWND) -> bool { self.frame.owns(h) }
    pub(crate) fn hwnd(&self) -> HWND { self.frame.hwnd() }
    pub(crate) fn document(&self) -> Option<&Document> { self.document.as_ref() }
    pub(crate) fn document_mut(&mut self) -> Option<&mut Document> { self.document.as_mut() }
    pub(crate) fn take_frame_event(&self) -> Option<FrameEvent> { self.frame.take_event() }
    pub(crate) fn reveal(&self) { self.frame.reveal(); }
    pub(crate) fn foreground(&self) -> bool { self.frame.is_foreground() }
    pub(crate) fn frame_visible(&self) -> bool { self.frame.is_visible() }
    pub(crate) fn fixture_anywhere_panel(&self) -> Option<&Panel> { self.settings.as_ref().map(|editor| &editor.panel) }

    fn set_page(&mut self, page: Page) {
        self.clear_png_preview();
        self.page = page;
        with_slot(self.hwnd(), |slot| {
            slot.page = page;
            slot.ordinary = if page == Page::Ordinary { self.ordinary_session() } else { None };
            slot.page_epoch = slot.page_epoch.wrapping_add(1);
            slot.press = None;
            slot.attachment_enter = None;
            slot.queued = None;
            slot.release = None;
        });
        self.changed();
        self.layout();
    }

    pub(crate) fn settings_open(&self) -> bool { self.page == Page::Settings }

    pub(crate) fn prepare_settings(&mut self, current: &Settings, config: &Path, exe: &Path) -> Res<()> {
        let rebuild = self.settings.as_ref().is_none_or(|state| state.clean() && !state.current(current));
        if rebuild {
            let panel = Panel::open_area_hidden(self.hwnd(), current, config, exe, SettingsArea::Anywhere)?;
            self.settings = Some(AnywhereEditor {
                panel, providers: current.providers.clone(), presets: current.presets.clone(),
                vision_connections: current.vision_connections.clone(),
            });
        } else if let Some(editor) = &mut self.settings {
            editor.panel.resume(current);
        }
        Ok(())
    }

    pub(crate) fn settings_notice(&self, notice: &str) {
        if self.settings_open() {
            if let Some(editor) = &self.settings { editor.panel.show_error(notice); }
        }
    }
    pub(crate) fn select_repair_target(&mut self, live: &Settings) -> Res<()> {
        let expected = self.document.as_ref().and_then(Document::repair_target)
            .ok_or("原预设无法唯一识别。可从「插件管理 → AI Anywhere → 设置」手动核对。未选择替代项。")?;
        let editor = self.settings.as_mut().ok_or("未打开预设管理。")?;
        if !editor.clean() || !editor.current(live) {
            return Err("设置中有未保存或过期的草稿。请先处理原草稿；没有切换预设。".into());
        }
        editor.panel.select_repair_preset(expected)
    }

    pub(crate) fn enter_settings(&mut self) -> bool {
        let Some(editor) = &self.settings else { return false; };
        // Restoring the frame can focus a default child before returning.
        // Retain the last actual Settings field until the explicit restore.
        editor.panel.hold_detached_focus();
        if !self.foreground() { self.frame.reveal(); }
        if !self.foreground() {
            editor.panel.restore_detached_focus(); // Releases the bookmark without moving focus.
            return false;
        }
        if !self.settings_open() {
            // A hidden panel's old events cannot become a new gesture.
            editor.panel.discard_detached_events();
            self.set_page(Page::Settings);
        }
        self.settings.as_ref().is_some_and(|edit| edit.panel.restore_detached_focus())
    }

    pub(crate) fn park_settings(&mut self, current: &Settings) {
        if !self.settings_open() { return; }
        if let Some(editor) = &mut self.settings {
            editor.panel.hold_detached_focus();
            editor.panel.park(current);
        }
        self.set_page(if self.ordinary.is_some() { Page::Ordinary } else { Page::Use });
    }

    pub(crate) fn return_to_use(&mut self, current: &Settings, discard: bool) {
        self.park_settings(current);
        if discard { self.settings = None; }
        if self.document.is_some() {
            self.focus_editor_on_recall();
            if self.document.as_ref().is_some_and(Document::rejected_text_binding) {
                self.status("原草稿已保留，不会重发。关闭后请从原入口重新选择预设。");
            }
        }
        else if self.page == Page::Ordinary {
            self.focus_ordinary_after_recall();
        } else if self.foreground() {
            let paste = self.action_control(Action::PasteNew);
            unsafe {
                SetFocus(if IsWindowEnabled(paste) != 0 { paste } else { self.action_control(Action::Settings) });
            }
        }
    }

    pub(crate) fn dirty_settings(&self) -> bool { self.settings.as_ref().is_some_and(|editor| !editor.clean()) }

    pub(crate) fn abandon_clean_settings(&mut self) {
        if self.settings.as_ref().is_some_and(AnywhereEditor::clean) {
            if self.settings_open() {
                // Reload must not capture focus. Hide the old Pane before
                // invalidating its queued callbacks; call the entry to reopen.
                self.frame.hide();
                self.set_page(if self.ordinary.is_some() { Page::Ordinary } else { Page::Use });
            }
            self.settings = None;
        }
    }

    pub(crate) fn refresh_settings_theme(&mut self, current: &Settings) {
        if let Some(editor) = &mut self.settings {
            editor.panel.set_appearance(AppearanceChange::Theme(current.ui_theme));
            editor.panel.refresh_theme();
        }
    }

    fn settings_receipt(&self) -> Option<SettingsReceipt> {
        let editor = self.settings.as_ref()?;
        let frame = crate::plugin_frame::identity(self.hwnd())?;
        let mode_epoch = with_slot(self.hwnd(), |slot| slot.page_epoch)?;
        let claim = SettingsReceipt { frame, panel: editor.panel.hwnd(), mode_epoch };
        self.settings_current(claim).then_some(claim)
    }

    pub(crate) fn settings_current(&self, claim: SettingsReceipt) -> bool {
        self.settings_open() && claim.frame.hwnd == self.hwnd() && claim.frame.accepts_ui()
            && with_slot(self.hwnd(), |slot| slot.page_epoch == claim.mode_epoch && slot.queued.is_none()).unwrap_or(false)
            && self.settings.as_ref().is_some_and(|editor| editor.panel.hwnd() == claim.panel)
            && unsafe { IsWindowVisible(claim.panel) != 0 && IsWindowEnabled(claim.panel) != 0
                && (IsChild(claim.panel, GetFocus()) != 0 || GetFocus() == claim.panel) }
    }

    pub(crate) fn settings_save_current(&self, claim: SettingsReceipt, current: &Settings) -> bool {
        self.settings_current(claim) && self.settings.as_ref().is_some_and(|editor| editor.current(current))
    }

    pub(crate) fn take_settings_outcome(&mut self) -> Option<(SettingsReceipt, settings_ui::Outcome)> {
        let Some(claim) = self.settings_receipt() else {
            if self.settings_open() {
                if let Some(editor) = &self.settings { editor.panel.discard_detached_events(); }
            }
            return None;
        };
        let update = self.settings.as_mut()?.panel.take_outcome();
        self.settings_current(claim).then_some(update).flatten().map(|outcome| (claim, outcome))
    }

    pub(crate) fn settings_result(&mut self, claim: SettingsReceipt, current: &Settings, result: Res<()>) {
        if !self.settings_current(claim) { return; }
        if let Some(editor) = &mut self.settings {
            match result {
                Ok(()) => {
                    editor.providers = current.providers.clone();
                    editor.presets = current.presets.clone();
                    editor.vision_connections = current.vision_connections.clone();
                    editor.panel.commit_anywhere(current);
                    if self.document.as_ref().is_some_and(Document::rejected_text_binding) {
                        editor.panel.show_error("已保存。原草稿不会重发；回到提问并关闭旧草稿后，从原入口重新选择预设。");
                    }
                }
                Err(error) => editor.panel.show_error(&error),
            }
        }
    }

    pub(crate) fn allow_empty_paste_control(&self, enabled: bool) {
        unsafe { EnableWindow(self.action_control(Action::PasteNew), i32::from(enabled)); }
    }
    pub(crate) fn alive_document(&self) -> bool { self.document.is_some() && !self.frame.has_close_pending() }
    pub(crate) fn abandon_unopened(&self) { if self.document.is_none() { self.frame.hide(); } }
    pub(crate) fn action_control(&self, action: Action) -> HWND { self.buttons[action.index()] }
    pub(crate) fn editor(&self) -> HWND { self.edit }
    pub(crate) fn output(&self) -> HWND { self.output }
    pub(crate) fn ime_fixture(&self) -> Option<ImeProbe> { ime_probe(self.hwnd()) }
    pub(crate) fn appended_last_frame(&self) -> bool { self.appended_last_frame }
    pub(crate) fn ordinary_session(&self) -> Option<u64> { self.ordinary.as_ref().map(|s| s.session) }
    pub(crate) fn hide_ordinary_for_recall(&self) { self.frame.hide(); }
    pub(crate) fn ordinary_is_showing(&self, session: u64) -> bool {
        self.page == Page::Ordinary && self.ordinary_session() == Some(session)
    }

    pub(crate) fn focus_ordinary_after_recall(&self) {
        if !self.foreground() || self.page != Page::Ordinary { return; }
        if self.ordinary.as_ref().is_some_and(|s| s.quick) {
            if unsafe { IsWindowVisible(self.output) != 0 && IsWindowEnabled(self.output) != 0 } {
                let range = selection(self.output);
                unsafe { SetFocus(self.output); }
                if self.foreground() && unsafe { GetFocus() == self.output } {
                    send(self.output, EM_SETSEL, range.0 as usize, range.1 as isize);
                }
            }
        } else {
            self.focus_edit_preserving_range();
        }
    }

    pub(crate) fn show_ordinary(&mut self, paint: OrdinaryPaint, draft: &str, answer: &str,
                                 bookmark: Option<WorkspaceBookmark>) -> Res<()> {
        if !self.foreground() || self.document.is_some() || self.settings_open() {
            return Err("请先完成当前临时提问或离开设置。".into());
        }
        let session = paint.session;
        if self.ordinary_is_showing(session) {
            self.focus_ordinary_after_recall();
            return Ok(());
        }
        if self.ordinary.is_some() { return Err("请先停放当前草稿。".into()); }
        self.output_projection = None;
        self.append_refused = None;
        self.ordinary = Some(paint);
        set(self.edit, &display_lines(draft));
        set(self.output, &display_lines(answer));
        self.set_page(Page::Ordinary);
        if let Some(bookmark) = bookmark {
            for (control, range) in [(self.edit, bookmark.question), (self.output, bookmark.answer)] {
                send(control, EM_SETSEL, range.0 as usize, range.1 as isize);
            }
            let first = send(self.output, EM_GETFIRSTVISIBLELINE, 0, 0);
            if first >= 0 && bookmark.first_line >= 0 {
                send(self.output, EM_LINESCROLL, 0, bookmark.first_line - first);
            }
        }
        self.focus_ordinary_after_recall();
        Ok(())
    }

    pub(crate) fn park_ordinary(&mut self, current: &Settings) -> Res<Option<(u64, String, WorkspaceBookmark)>> {
        let Some(session) = self.ordinary_session() else { return Ok(None); };
        if !self.frame.owns(self.edit) { return Err("提问控件已经关闭。".into()); }
        let draft = self.raw_question()?;
        let bookmark = WorkspaceBookmark {
            question: selection(self.edit), answer: selection(self.output),
            first_line: send(self.output, EM_GETFIRSTVISIBLELINE, 0, 0),
        };
        // Hide/park the actual Settings child before changing the use lane.
        // Merely setting Page::Use would leave the old child visible.
        self.park_settings(current);
        self.ordinary = None;
        self.output_projection = None;
        self.append_refused = None;
        self.set_page(Page::Use);
        set(self.edit, "");
        set(self.output, "");
        Ok(Some((session, draft, bookmark)))
    }

    pub(crate) fn install_ordinary_status(&mut self, paint: OrdinaryPaint) {
        if self.ordinary_session() == Some(paint.session) {
            let layout_changed = self.ordinary.as_ref().is_some_and(|old| old.quick != paint.quick);
            self.ordinary = Some(paint);
            if self.page == Page::Ordinary {
                self.paint_ordinary();
                if layout_changed { self.layout(); }
            }
        }
    }

    fn paint_ordinary(&self) {
        let Some(state) = &self.ordinary else { return; };
        set(self.action_control(Action::Settings), "设置");
        for control in [self.title, self.hint, self.status, self.output] { show(control, true); }
        show(self.png_preview_child, false);
        for control in [self.question_label, self.edit] { show(control, !state.quick); }
        for (action, _) in Action::ROWS {
            let (visible, enabled) = match action {
                Action::Use => (true, false),
                Action::Settings | Action::Back => (true, true),
                Action::Send => (!state.quick, state.can_send && state.pending.is_none()),
                Action::Model => (!state.quick, state.can_choose_model),
                Action::Preview => (state.quick, true),
                Action::CopyReply | Action::SaveReply => (true, state.exportable),
                Action::Cancel => (state.pending.is_some(), state.pending.is_some() && !state.canceling),
                _ => (false, false),
            };
            let control = self.action_control(action);
            show(control, visible);
            unsafe { EnableWindow(control, i32::from(enabled)); }
        }
        set(self.title, &state.title);
        set(self.hint, &state.destination);
        set(self.status, &state.status);
        set(self.action_control(Action::Send), "发送");
        set(self.action_control(Action::Preview), "继续提问");
        set(self.action_control(Action::CopyReply), if state.partial { "复制已收到的部分" } else { "复制回答" });
        set(self.action_control(Action::SaveReply), if state.partial { "保存已收到的部分" } else { "保存回答" });
    }

    pub(crate) fn invalidate_ordinary_actions(&self, session: u64) {
        if !self.ordinary_is_showing(session) { return; }
        with_slot(self.hwnd(), |slot| {
            slot.page_epoch = slot.page_epoch.wrapping_add(1);
            slot.press = None;
            slot.attachment_enter = None;
            slot.release = None;
            slot.queued = None;
        });
    }

    pub(crate) fn choose_ordinary_model(
        &self, receipt: Receipt, choices: &[crate::anywhere_model_picker::Choice],
        selected: Option<usize>, fixture: Option<crate::anywhere_model_picker::Fixture>,
    ) -> Res<Option<usize>> {
        if self.page != Page::Ordinary || receipt.action != Action::Model
            || receipt.focus != self.action_control(Action::Model) || !self.current(receipt)
        { return Ok(None); }
        let result = crate::anywhere_model_picker::choose(self.hwnd(), choices, selected, fixture);
        // As with existing owned dialogs, a native return may focus the
        // frame instead of its child. Restore only the exact same in-frame
        // model button, never another page, child, or foreground window.
        let returned = unsafe { GetFocus() };
        if (returned == self.hwnd() || returned.is_null()) && self.bound_control(receipt) {
            unsafe { SetFocus(receipt.focus); }
        }
        if !self.current(receipt) { return Ok(None); }
        result
    }

    pub(crate) fn ordinary_model_smoke_receipt(&self) -> Option<Receipt> {
        let model = self.action_control(Action::Model);
        if self.page != Page::Ordinary || unsafe { GetFocus() } != model { return None; }
        capture(self.hwnd(), model, Action::Model, None)
    }

    pub(crate) fn render_ordinary_answer(&mut self, session: u64, value: &str, follow_new: bool) {
        if !self.ordinary_is_showing(session) { return; }
        let owner = self.ordinary.as_ref().and_then(|state|
            state.pending.filter(|_| !state.canceling)).map(ReplyTarget::Ordinary);
        Self::refresh_reply_control(self.hwnd(), self.output, self.foreground(), value,
            follow_new, false, owner, &mut self.output_projection,
            &mut self.append_refused, &mut self.appended_last_frame);
    }

    pub(crate) fn focus_editor_on_recall(&self) {
        if !self.settings_open() && self.document().is_some_and(|doc| !doc.preview_open() && doc.pending().is_none()) {
            self.focus_edit_preserving_range();
        }
    }

    fn focus_edit_preserving_range(&self) {
        let can_focus = || self.foreground() && self.frame.owns(self.edit)
            && unsafe { IsWindowVisible(self.edit) != 0 && IsWindowEnabled(self.edit) != 0 }
            && !ime_active(self.hwnd());
        if !can_focus() || unsafe { GetFocus() == self.edit } { return; }
        let range = selection(self.edit);
        unsafe { SetFocus(self.edit); }
        // Native focus can select all. Reapply the current UTF-16 range only
        // on this exact foreground editor, not a sibling or the host.
        if can_focus() && unsafe { GetFocus() == self.edit } {
            send(self.edit, EM_SETSEL, range.0 as usize, range.1 as isize);
        }
    }
    pub(crate) fn show_document(&mut self, doc: Document) -> Res<()> {
        if !self.foreground() || self.document.is_some() || self.settings_open() || self.ordinary.is_some() {
            return Err("AI Anywhere 已有提问或普通草稿，或未获得前台。未导入新背景。".into());
        }
        let preset_text = doc.text_preset().is_some();
        let vision = doc.is_vision();
        let attached = doc.vision_source();
        let file = doc.file_profile().is_some();
        let direct = doc.is_direct_file();
        set(self.edit, &display_lines(doc.initial_question()));
        self.document = Some(doc);
        self.output_before_preview = None;
        self.output_projection = None;
        self.append_refused = None;
        set(self.output, "");
        self.changed();
        self.status(if attached == Some(VisionSource::SuperPanelPng) { "已保留本次读取的一张 PNG。填写问题并确认发送才会联网。" }
            else if attached == Some(VisionSource::SuperPanelJpeg) { "已将本次读取的 JPEG 转为 PNG。可先预览，确认发送才会联网。" }
            else if vision { "发送包含问题、一张图片和预设指令。打开草稿不会发送。" }
            else if file { "已保留本次操作读取的正文。可先预览；填写问题并确认发送才会联网。" }
            else if preset_text { "可继续修改问题；打开草稿不会请求模型。" }
            else { "填写问题再选择操作；「复制问题和背景」会替换系统剪贴板，不会发送。" });
        if !direct { unsafe { SetFocus(self.edit); } }
        Ok(())
    }

    pub(crate) fn show_direct_file_confirmation(&mut self, doc: Document, scope: String, after: u32) -> Res<()> {
        if !doc.direct_file_waiting() { return Err("不是可确认的文件直发。".into()); }
        self.show_document(doc)?;
        self.direct_notice = Some(display_lines(&scope));
        with_slot(self.hwnd(), |s| { s.direct_after = Some(after); s.direct_lost = false; });
        self.changed();
        self.layout();
        if !self.foreground() || unsafe { GetFocus() != self.action_control(Action::Back) } {
            return Err("无法打开文件发送确认。".into());
        }
        Ok(())
    }

    // A page change invalidates even a button press/queued Enter on the same
    // document. Do not clear direct_lost or change the original intent floor.
    fn set_direct_face(&mut self, page: Page) {
        self.page = page;
        with_slot(self.hwnd(), |s| {
            s.page = page;
            s.page_epoch = s.page_epoch.wrapping_add(1);
            s.direct_thumbnail = None;
            s.direct_paint = None;
            s.direct_input = None;
            s.press = None;
            s.release = None;
            s.attachment_enter = None;
            s.queued = None;
        });
    }

    pub(crate) fn toggle_direct_text_details(&mut self, receipt: Receipt, recipient: String) -> Res<()> {
        if self.document.as_ref().and_then(Document::direct_text_details).is_none() { return Ok(()); }
        self.toggle_direct_details(receipt, recipient, None)
    }

    pub(crate) fn direct_image_details_open(&self) -> bool {
        self.direct_details.as_ref().is_some_and(|detail| detail.image.is_some())
    }

    pub(crate) fn toggle_direct_image_details(&mut self, receipt: Receipt, recipient: String, request: String,
        summary: String, png: &Arc<NormalizedPng>) -> Res<bool>
    {
        let Some(stamp) = receipt.draft else { return Ok(false); };
        if self.document.as_ref().and_then(Document::direct_image_snapshot).is_none_or(|frozen| !Arc::ptr_eq(frozen, png)) {
            return Ok(false);
        }
        let Some((page_epoch, focus_epoch)) = with_slot(self.hwnd(), |s|
            (s.page_epoch.wrapping_add(1), s.png_focus_epoch)) else { return Ok(false); };
        self.toggle_direct_details(receipt, recipient, Some(DirectImage {
            png: png.clone(), stamp, page_epoch, focus_epoch, pending: true, request, summary,
        }))?;
        Ok(self.direct_image_preview_current(stamp))
    }

    fn toggle_direct_details(&mut self, receipt: Receipt, recipient: String, image: Option<DirectImage>) -> Res<()> {
        if receipt.action != Action::Preview || self.direct_notice.is_none()
            || self.direct_confirmation_lost() || !self.current(receipt)
        { return Ok(()); }
        if self.direct_details.is_some() {
            self.remove_direct_details();
        } else {
            // Each label precedes its true read-only Edit in the native tab/accessibility
            // order. All three regions wrap and scroll independently; none is a draft.
            let read_control = |id, label| -> Res<HWND> {
                let h = unsafe { control(self.hwnd(), "Edit", "", id, WS_TABSTOP | WS_VSCROLL
                    | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32, WS_EX_CLIENTEDGE) };
                if h.is_null() { return Err("未能打开只读内容；尚未发送。".into()); }
                if unsafe { SetWindowSubclass(h, Some(detail_readonly_events), CONTENT_SUBCLASS, 0) == 0
                    || SetWindowPos(h, label, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE) == 0 }
                {
                    unsafe { DestroyWindow(h); }
                    return Err("未能打开只读内容；尚未发送。".into());
                }
                send(h, WM_SETFONT, self.font as usize, 1);
                send(h, EM_LIMITTEXT, REPLY_APPEND_UNITS, 0);
                Ok(h)
            };
            let target = read_control(DIRECT_RECIPIENT, self.title)?;
            let prompt = match read_control(DIRECT_PROMPT, self.question_label) {
                Ok(prompt) => prompt,
                Err(err) => { unsafe { DestroyWindow(target); } return Err(err); }
            };
            set(target, &recipient);
            self.direct_details = Some(DirectDetails { recipient: target, prompt, image });
            self.set_direct_face(Page::DirectDetails);
        }
        self.changed();
        self.layout();
        if self.foreground() { unsafe { SetFocus(self.action_control(Action::Back)); } }
        Ok(())
    }

    pub(crate) fn direct_image_preview_current(&self, stamp: DraftStamp) -> bool {
        let Some(image) = self.direct_details.as_ref().and_then(|detail| detail.image.as_ref()) else { return false; };
        self.page == Page::DirectDetails && self.direct_notice.is_some()
            && !self.direct_confirmation_lost() && image.pending && image.stamp == stamp
            && self.document.as_ref().is_some_and(|doc| doc.stamp() == stamp
                && doc.direct_image_snapshot().is_some_and(|png| Arc::ptr_eq(png, &image.png)))
            && with_slot(self.hwnd(), |s| s.page == Page::DirectDetails && s.page_epoch == image.page_epoch
                && s.png_focus_epoch == image.focus_epoch && !s.direct_lost).unwrap_or(false)
    }

    pub(crate) fn finish_direct_image_preview(&mut self, stamp: DraftStamp, result: Option<Thumbnail>, allowed: bool) {
        let current = allowed && self.direct_image_preview_current(stamp);
        let hwnd = self.hwnd();
        let Some(image) = self.direct_details.as_mut().and_then(|detail| detail.image.as_mut())
            .filter(|image| image.pending && image.stamp == stamp) else { return; };
        image.pending = false;
        if current && result.is_some() {
            with_slot(hwnd, |s| s.direct_thumbnail = result);
            set(self.status, &image.summary);
            // Reschedule the existing bounded GDI renderer for the drawable child.
            unsafe { RedrawWindow(self.png_preview_child, null(), null_mut(), RDW_INVALIDATE | RDW_UPDATENOW); }
        } else if !self.direct_confirmation_lost() {
            self.status("未能显示图片。可返回确认后重新打开；未发送。");
        }
    }

    pub(crate) fn direct_thumbnail_fixture(&self) -> Option<(u32, u32)> {
        with_slot(self.hwnd(), |s| s.direct_thumbnail.as_ref().map(|thumb| (thumb.width, thumb.height))).flatten()
    }

    fn remove_direct_details(&mut self) {
        if let Some(detail) = self.direct_details.take() {
            self.set_direct_face(Page::Use);
            for h in [detail.recipient, detail.prompt] {
                if self.frame.owns(h) { unsafe { DestroyWindow(h); } }
            }
            if self.frame.owns(self.question_label) { set(self.question_label, "问题（Ctrl+Enter 发送）"); }
        }
    }

    fn arm_direct_confirmation(&self) {
        if self.direct_details.is_some() || !self.foreground()
            || !with_slot(self.hwnd(), |s| !s.direct_lost && s.direct_after.is_some()
                && s.direct_paint.is_none()).unwrap_or(false)
        { return; }
        let cancel = self.action_control(Action::Back);
        let send = self.action_control(Action::Send);
        unsafe { EnableWindow(send, 0); SetFocus(cancel); }
        if !self.foreground() || unsafe { GetFocus() != cancel } { return; }
        if !self.direct_scope_is_visible() {
            self.status("请放大窗口，直到完整显示接收方和发送范围。");
            return;
        }
        self.status("请重新点击确认。按 Esc 或「取消」关闭，不会发送。");
        let Some(before) = with_slot(self.hwnd(), |s|
            s.direct_after.map(|after| (after, s.page_epoch, s.output_revision, s.direct_paints))).flatten()
        else { return; };
        // Do not arm from invalidation alone. Require this exact read-only
        // Edit to finish its native WM_PAINT before recording the new floor.
        if unsafe { RedrawWindow(self.hwnd(), null(), null_mut(), RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN) } == 0
            || !self.foreground() || unsafe { GetFocus() != cancel } || !self.direct_scope_is_visible()
        { return; }
        let at = unsafe { GetTickCount() };
        let armed = with_slot(self.hwnd(), |s| {
            if s.direct_lost || s.direct_after != Some(before.0) || s.page_epoch != before.1
                || s.output_revision != before.2 || s.direct_paints == before.3
                || s.direct_paint.is_some()
            { return false; }
            s.direct_paint = Some(DirectPaint { at, output_revision: before.2 });
            true
        }).unwrap_or(false);
        if armed { unsafe { EnableWindow(send, 1); } }
    }

    pub(crate) fn direct_confirmation_lost(&self) -> bool {
        self.direct_notice.is_some() && (!self.foreground()
            || with_slot(self.hwnd(), |s| s.direct_lost).unwrap_or(true))
    }

    pub(crate) fn direct_scope_is_visible(&self) -> bool {
        // Read-only native Edit: verify the full exact text and require its
        // last line inside the initial viewport before accepting the receipt.
        if self.direct_details.is_some() { return false; }
        let Some(notice) = self.direct_notice.as_deref() else { return false; };
        let mut client = RECT::default();
        let px = |n| n * self.dpi.max(96) as i32 / 96;
        if unsafe { GetClientRect(self.hwnd(), &mut client) == 0 || IsWindowVisible(self.output) == 0 }
            || client.right < px(256) || client.bottom < px(282)
            || send(self.output, EM_GETFIRSTVISIBLELINE, 0, 0) != 0
        { return false; }
        let expected: Vec<u16> = notice.encode_utf16().collect();
        let Some(last) = expected.len().checked_sub(1) else { return false; };
        let mut actual = vec![0; expected.len() + 1];
        let count = unsafe { GetWindowTextW(self.output, actual.as_mut_ptr(), actual.len() as i32) };
        if count as usize != expected.len() || actual[..expected.len()] != expected[..] { return false; }
        let mut rect = RECT::default();
        send(self.output, 0x00b2 /* EM_GETRECT */, 0, &mut rect as *mut _ as isize);
        let position = send(self.output, 0x00d6 /* EM_POSFROMCHAR */, last, 0);
        let y = (position >> 16) as i16 as i32;
        position != -1 && y >= rect.top && y + 24 * self.dpi.max(96) as i32 / 96 <= rect.bottom
    }

    pub(crate) fn clear_direct_confirmation(&mut self) {
        if self.direct_notice.take().is_some() {
            self.remove_direct_details();
            with_slot(self.hwnd(), |s| {
                s.direct_after = None;
                s.direct_lost = false;
                s.direct_input = None;
                s.direct_paint = None;
                s.press = None;
                s.attachment_enter = None;
                s.queued = None;
            });
        }
    }

    pub(crate) fn retire_document(&mut self) -> Option<ReplyOwner> {
        if self.ordinary.is_some() { return None; }
        self.clear_png_preview();
        self.clear_direct_confirmation();
        let job = self.document.take().and_then(|d| d.pending());
        self.output_before_preview = None;
        self.output_projection = None;
        self.append_refused = None;
        self.changed();
        if self.frame.owns(self.edit) {
            set(self.edit, "");
            set(self.output, "");
        }
        job
    }
    pub(crate) fn close(&mut self) -> Option<ReplyOwner> {
        let job = self.retire_document();
        self.frame.hide();
        job
    }
    pub(crate) fn status(&self, value: &str) { set(self.status, value); }
    // Hosted native smoke reads the same label as the user.
    pub(crate) fn status_control_for_fixture(&self) -> HWND { self.status }

    pub(crate) fn changed(&self) {
        if self.page == Page::Ordinary {
            self.paint_ordinary();
            return;
        }
        let using = !self.settings_open();
        let repair = using && self.document.as_ref().is_some_and(Document::rejected_text_binding);
        set(self.action_control(Action::Settings), if repair { "检查此预设" } else { "设置" });
        let stamp = self.document.as_ref().filter(|_| using).map(Document::stamp);
        with_slot(self.hwnd(), |s| {
            if s.doc != stamp {
                s.doc = stamp;
                s.press = None;
                s.attachment_enter = None;
                s.queued = None;
            }
        });
        let composing = using && self.document.is_some();
        let direct = self.document.as_ref().is_some_and(Document::is_direct_file);
        let can_preview_png = self.document.as_ref().and_then(Document::vision_preview_image).is_some();
        let showing_png = composing && can_preview_png
            && with_slot(self.hwnd(), |s| s.png_preview.is_some()).unwrap_or(false);
        for control in [self.title, self.hint, self.status] { show(control, using); }
        for control in [self.question_label, self.edit] { show(control, composing && !direct); }
        show(self.output, composing && !showing_png);
        show(self.png_preview_child, showing_png);
        if let Some(notice) = &self.direct_notice {
            let title = match self.document.as_ref().and_then(Document::vision_source) {
                Some(VisionSource::SuperPanelPngDirect) => "确认发送 PNG 图片",
                Some(VisionSource::SuperPanelJpegDirect) => "确认发送 JPEG 图片",
                _ => "确认发送文件正文",
            };
            let text_file = self.document.as_ref().and_then(Document::direct_text_details);
            let details = self.direct_details.as_ref();
            let available = self.document.as_ref().and_then(Document::direct_image_snapshot).is_some() || text_file.is_some();
            let preview = self.action_control(Action::Preview);
            if let Some((detail, image)) = details.and_then(|detail| detail.image.as_ref().map(|image| (detail, image))) {
                set(self.title, "核对本次发送 · 接收方（只读）");
                show(self.hint, false);
                show(self.question_label, true);
                set(self.question_label, "固定问题与预设指令");
                set(detail.prompt, &image.request);
                self.status(&image.summary);
                show(self.output, false);
                show(self.png_preview_child, true);
                set(preview, "返回确认");
            } else if let (Some(detail), Some((profile, body))) = (details, text_file) {
                set(self.title, "核对本次发送 · 接收方（只读）");
                show(self.hint, false);
                show(self.question_label, true);
                set(self.question_label, "保存的预设指令");
                // Separate read-only fields: content cannot forge a heading or alter
                // the recipient chrome. Only presentation uses Windows line endings.
                set(detail.prompt, &display_lines(&profile.preset().system_prompt));
                self.status("选中文件的完整正文");
                set(self.output, &display_lines(body));
                set(preview, "返回确认");
            } else {
                set(self.title, title);
                set(self.hint, "尚未发送。确认后才会连接所示模型。");
                set(self.output, notice);
                // An expanded body may have been scrolled to its end.
                send(self.output, EM_SETSEL, 0, 0);
                send(self.output, EM_LINESCROLL, 0, -send(self.output, EM_GETFIRSTVISIBLELINE, 0, 0));
                set(preview, "查看实际内容");
            }
            for (action, _) in Action::ROWS {
                show(self.action_control(action), action == Action::Back || (action == Action::Send && details.is_none())
                    || (action == Action::Preview && available));
            }
            if available {
                unsafe { EnableWindow(preview, 1); }
            }
            set(self.action_control(Action::Send), "确认发送");
            set(self.action_control(Action::Back), "取消");
            unsafe {
                EnableWindow(self.action_control(Action::Send), 0);
                EnableWindow(self.action_control(Action::Back), 1);
            }
            return;
        }
        set(self.action_control(Action::Back), "返回");
        for (action, _) in Action::ROWS {
            let visible = match action {
                Action::Use | Action::Settings => true,
                Action::PasteNew => using && !composing,
                Action::CopyContext | Action::Replace | Action::Model => composing
                    && self.document.as_ref().is_some_and(|doc| !doc.has_fixed_preset()),
                Action::Send => composing && !direct,
                Action::Preview => composing && !direct
                    && (can_preview_png || self.document.as_ref().is_some_and(|doc| !doc.is_vision())),
                _ => composing,
            };
            show(self.action_control(action), visible);
        }
        unsafe {
            EnableWindow(self.action_control(Action::Settings), i32::from(using));
            EnableWindow(self.action_control(Action::Use), i32::from(!using));
        }
        if !using { return; }
        let Some(doc) = &self.document else {
            set(self.title, "临时提问");
            set(self.hint, "先复制需要的文字，再点击「粘贴背景…」，不会发送。");
            return;
        };
        let source = match doc.text_preset().map(|(from, _)| from) {
            Some(PresetTextSource::Home) => "主页输入",
            Some(PresetTextSource::SuperPanel) => "所选文字",
            None => match doc.source() { QuestionContext::Selection => "选区", QuestionContext::Clipboard => "剪贴板背景" },
        };
        let title = if let Some((preset, _)) = doc.vision_preset() {
            let kind = match doc.vision_source() {
                Some(VisionSource::SuperPanelPng) => "PNG 图片草稿",
                Some(VisionSource::SuperPanelJpeg) => "JPEG 图片草稿",
                Some(VisionSource::SuperPanelPngDirect) => "PNG 直发回答",
                Some(VisionSource::SuperPanelJpegDirect) => "JPEG 直发回答",
                _ => "图片提问",
            };
            format!("{kind}　·　{}", consent_identity(&preset.name, 36))
        } else if let Some(profile) = doc.file_profile() {
            format!("文件正文草稿　·　{}", consent_identity(&profile.preset().name, 36))
        } else if let Some((_, preset)) = doc.text_preset() {
            format!("AI Anywhere　·　{}", consent_identity(&preset.name, 36))
        } else {
            doc.provider().map_or_else(|| "临时提问".to_owned(), |p|
                format!("临时提问　·　{}", consent_identity(&p.id, 28)))
        };
        set(self.title, &title);
        if let Some((width, height)) = doc.vision_size() {
            if let Some(source) = doc.vision_source().filter(|source|
                matches!(source, VisionSource::SuperPanelPng | VisionSource::SuperPanelJpeg))
            {
                if let Some((ow, oh)) = doc.scaled_jpeg_original() {
                    set(self.hint, &format!("原图 {ow}×{oh} → 缩小 PNG {width}×{height}"));
                } else {
                    let scope = if source == VisionSource::SuperPanelJpeg {
                        format!("本次读取的 1 张 JPEG（{width}×{height}，已转 PNG）")
                    } else { format!("本次读取的 1 张 PNG（{width}×{height}）") };
                    let notice = doc.vision_local_basename().map_or_else(|| scope.clone(), |name| format!("{scope} · {name}"));
                    set(self.hint, &notice);
                }
            } else {
                set(self.hint, &format!("1 张 PNG（{width}×{height}）＋问题、预设指令。发送前确认模型和地址。"));
            }
        } else if let Some((format, bytes)) = doc.file_summary() {
            let scope = format!("本次读取的 {} 正文（{bytes} 字节）", format.label());
            let notice = doc.file_local_basename().map_or_else(|| scope.clone(), |name| format!("{scope} · {name}"));
            set(self.hint, &notice);
        } else {
            let target = doc.provider().and_then(|p| {
                let endpoint = p.endpoint().ok()?;
                let host = endpoint.host_str()?;
                let port = endpoint.port().map_or_else(String::new, |number| format!(":{number}"));
                let target = format!("{} @ {}", consent_identity(&p.model, 28),
                    consent_identity(&format!("{host}{port}"), 38));
                Some(if doc.has_fixed_preset() { format!("{} · {target}", consent_identity(&p.id, 24)) } else { target })
            }).unwrap_or_else(|| "本地模式 · 可以复制到网页".into());
            set(self.hint, &format!("{source} · {} 个字符　｜　{target}", doc.context().chars().count()));
        }
        set(self.buttons[Action::Send.index()], if doc.is_vision() { "发送（含图片）" }
            else if doc.file_profile().is_some() { "发送（含正文）" }
            else if let Some((from, _)) = doc.text_preset() {
            match from { PresetTextSource::Home => "发送", PresetTextSource::SuperPanel => "发送（含选中文字）" }
        } else if doc.provider().is_some() {
            if doc.source() == QuestionContext::Selection { "发送（含选区）" } else { "发送（含背景）" }
        } else { "未连接模型" });
        set(self.buttons[Action::Preview.index()], if can_preview_png {
            if showing_png { "收起图片" } else if self.png_preview_pending.is_some() { "取消预览" } else { "预览图片" }
        } else if doc.file_profile().is_some() {
            if doc.preview_open() { "收起文件正文" } else { "预览文件正文" }
        } else if doc.preview_open() { "收起原文" } else { "看原文" });
        set(self.buttons[Action::CopyReply.index()], if doc.terminal_is_partial() { "复制已收到的部分" } else { "复制回答" });
        set(self.buttons[Action::SaveReply.index()], if doc.terminal_is_partial() { "保存已收到的部分" } else { "保存回答" });
        for (action, enabled) in [
            (Action::Send, doc.can_send() && !(doc.file_profile().is_some() && doc.preview_open())),
            (Action::CopyContext, doc.can_copy_context()),
            (Action::Preview, can_preview_png || (!doc.is_vision() && doc.pending().is_none())),
            (Action::Replace, doc.can_replace()),
            (Action::Model, !doc.has_fixed_preset() && doc.can_send()), (Action::CopyReply, doc.exportable_answer().is_some()),
            (Action::SaveReply, doc.exportable_answer().is_some()), (Action::Cancel, doc.can_cancel()),
            (Action::Back, true),
        ] {
            unsafe { EnableWindow(self.buttons[action.index()], i32::from(enabled)); }
        }
    }

    pub(crate) fn clear_png_preview(&mut self) -> bool {
        let pending = self.png_preview_pending.take().is_some();
        let visible = with_slot(self.hwnd(), |s| s.png_preview.take().is_some()).unwrap_or(false);
        pending || visible
    }

    pub(crate) fn hide_png_preview(&mut self) -> bool {
        if !self.clear_png_preview() { return false; }
        self.changed();
        true
    }

    pub(crate) fn begin_png_preview(&mut self, receipt: Receipt) {
        self.png_preview_pending = with_slot(self.hwnd(), |s| (receipt, s.png_focus_epoch));
        self.changed();
    }

    pub(crate) fn png_preview_current(&self, stamp: DraftStamp) -> bool {
        self.png_preview_pending.is_some_and(|(receipt, epoch)| receipt.draft == Some(stamp)
            && self.current(receipt) && with_slot(self.hwnd(), |s| s.png_focus_epoch == epoch).unwrap_or(false)
            && self.document.as_ref().and_then(Document::vision_preview_image).is_some())
    }

    pub(crate) fn finish_png_preview(&mut self, stamp: DraftStamp, result: Option<Thumbnail>, show_result: bool) {
        if !self.png_preview_pending.is_some_and(|(receipt, _)| receipt.draft == Some(stamp)) { return; }
        let current = show_result && self.png_preview_current(stamp);
        self.png_preview_pending = None;
        if current {
            if let Some(image) = result {
                with_slot(self.hwnd(), |s| s.png_preview = Some(image));
                self.layout();
            } else {
                self.status("未能生成图片预览。原图未改变，未发送。");
            }
        }
        self.changed();
    }

    pub(crate) fn preview(&mut self) -> bool {
        let Some(doc) = self.document.as_mut() else { return false; };
        let open = !doc.preview_open();
        if !doc.change_preview(open) { return false; }
        self.output_projection = None;
        if open {
            self.output_before_preview = Some(PreviewRestore {
                output_range: selection(self.output),
                first_line: send(self.output, EM_GETFIRSTVISIBLELINE, 0, 0),
            });
        }
        self.render_output();
        if open {
            send(self.output, EM_SETSEL, 0, 0);
            send(self.output, EM_SCROLLCARET, 0, 0);
        } else if let Some(saved) = self.output_before_preview.take() {
            send(self.output, EM_SETSEL, saved.output_range.0 as usize, saved.output_range.1 as isize);
            let actual = send(self.output, EM_GETFIRSTVISIBLELINE, 0, 0);
            if actual >= 0 && saved.first_line >= 0 { send(self.output, EM_LINESCROLL, 0, saved.first_line - actual); }
            self.focus_edit_preserving_range();
        }
        self.changed();
        true
    }

    pub(crate) fn render_output(&mut self) { self.refresh_output(false); }
    pub(crate) fn render_new_output(&mut self) { self.refresh_output(true); }

    fn refresh_output(&mut self, follow_new_request: bool) {
        let Some(doc) = &self.document else {
            self.appended_last_frame = false;
            self.output_projection = None;
            return;
        };
        let owner = doc.pending().filter(|_| doc.can_cancel()).map(ReplyTarget::Temporary);
        Self::refresh_reply_control(self.hwnd(), self.output, self.foreground(), doc.display(),
            follow_new_request, doc.preview_open(), owner, &mut self.output_projection,
            &mut self.append_refused, &mut self.appended_last_frame);
    }

    fn refresh_reply_control(hwnd: HWND, output: HWND, foreground: bool, value: &str,
                             follow_new_request: bool, preview: bool, owner: Option<ReplyTarget>,
                             projection: &mut Option<OutputProjection>, refused: &mut Option<ReplyTarget>,
                             appended: &mut bool) {
        *appended = false;
        let saved = projection.take();
        let range = selection(output);
        let first = send(output, EM_GETFIRSTVISIBLELINE, 0, 0);
        let follows = !preview
            && (follow_new_request || (range.0 == range.1 && reply_output_at_bottom(output)));
        let revision = || with_slot(hwnd, |s| s.output_revision).unwrap_or_default();
        let old = revision();
        let owner = owner.filter(|&job| {
            *refused != Some(job) && foreground
                && unsafe { IsWindowVisible(output) != 0 && GetWindowLongW(output, GWL_STYLE) as u32
                    & ES_READONLY as u32 != 0 }
                && send(output, EM_GETLIMITTEXT, 0, 0) == REPLY_APPEND_UNITS as isize
        });

        if let Some(saved) = saved.filter(|s| {
            !follow_new_request && follows && owner == Some(s.owner)
                && range == (s.units as u32, s.units as u32) && s.revision == old
                && unsafe { GetWindowTextLengthW(output) } == s.units as i32
        }) {
            match append_native_reply_tail(output, value, saved.shown_bytes, saved.units, old, revision) {
                NativeReplyAppend::Appended { units, revision } => {
                    *projection = Some(OutputProjection {
                        owner: saved.owner, shown_bytes: value.len(), units, revision,
                    });
                    *appended = true;
                    return;
                }
                NativeReplyAppend::Refused => *refused = Some(saved.owner),
                NativeReplyAppend::Unavailable => {}
            }
        }

        let encoded = wide(&display_lines(value));
        let units = encoded.len() - 1;
        let previous = revision();
        let wrote = unsafe { SetWindowTextW(output, encoded.as_ptr()) } != 0;
        if follows {
            let end = unsafe { GetWindowTextLengthW(output) }.max(0) as usize;
            send(output, EM_SETSEL, end, end as isize);
            send(output, EM_SCROLLCARET, 0, 0);
            let current = revision();
            if let Some(owner) = owner.filter(|&id| *refused != Some(id) && wrote
                && units <= REPLY_APPEND_UNITS && end == units && current == previous.wrapping_add(1)
                && !encoded[..units].contains(&0))
            {
                *projection = Some(OutputProjection { owner, shown_bytes: value.len(), units, revision: current });
            }
        } else {
            send(output, EM_SETSEL, range.0 as usize, range.1 as isize);
            let now = send(output, EM_GETFIRSTVISIBLELINE, 0, 0);
            if now >= 0 && first >= 0 { send(output, EM_LINESCROLL, 0, first - now); }
        }
    }

    pub(crate) fn preprocess(&self, event: &MSG) -> bool {
        if !self.owns(event.hwnd) || !self.foreground() { return false; }
        if self.settings_open() {
            if let Some(editor) = &self.settings {
                if editor.panel.owns_message(event) {
                    return editor.panel.preprocess(event);
                }
            }
        }
        if self.direct_notice.is_some() && event.hwnd == self.action_control(Action::Send)
            && (matches!(event.message, WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK)
                || (matches!(event.message, WM_KEYDOWN | WM_KEYUP) && event.wParam == usize::from(VK_SPACE)))
        {
            // Only the exact dequeued message can witness this button. A
            // synchronous BM_CLICK/BN_CLICKED carries no independent press.
            with_slot(self.hwnd(), |s| s.direct_input = Some(DirectInput {
                message: event.message, w: event.wParam, l: event.lParam, time: event.time,
            }));
            unsafe { TranslateMessage(event); DispatchMessageW(event); }
            with_slot(self.hwnd(), |s| s.direct_input = None);
            return true;
        }
        let attachment_enter = event.wParam == usize::from(VK_RETURN) && (
            (self.document.as_ref().is_some_and(Document::confirm_attachment_send) && !self.settings_open()
                && [self.edit, self.action_control(Action::Send)].contains(&event.hwnd))
            || (self.page == Page::Ordinary && event.hwnd == self.action_control(Action::Model)));
        if attachment_enter && event.message == WM_KEYUP {
            let held = with_slot(self.hwnd(), |slot| slot.attachment_enter.take()).flatten();
            if let Some(receipt) = held {
                let modifiers = unsafe {
                    if event.hwnd == self.edit {
                        // Ctrl began the gesture; either Ctrl or Enter may be released first.
                        [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().all(|k| GetKeyState(i32::from(k)) >= 0)
                    } else { plain() }
                };
                if event.lParam & (3 << 30) == (3 << 30) && unsafe { GetKeyState(i32::from(VK_RETURN)) } >= 0
                    && modifiers && receipt.focus == event.hwnd && self.current(receipt)
                    && direct_release(receipt, Some(event.time))
                {
                    queue(receipt);
                }
                return true;
            }
        }
        if event.message == WM_KEYDOWN && event.hwnd == unsafe { GetFocus() } && !ime_active(self.hwnd()) {
            let repeated = event.lParam & (1 << 30) != 0;
            let key = event.wParam as u16;
            if key == VK_ESCAPE && unsafe { plain() } {
                if !repeated {
                    if let Some(receipt) = capture(self.hwnd(), event.hwnd, Action::Back, None) { queue(receipt); }
                }
                return true;
            }
            if key == VK_RETURN {
                if event.hwnd == self.edit {
                    let ctrl_only = unsafe { GetKeyState(i32::from(VK_CONTROL)) < 0 &&
                        [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().all(|k| GetKeyState(i32::from(k)) >= 0) };
                    if ctrl_only {
                        if !repeated {
                            let receipt = capture(self.hwnd(), self.edit, Action::Send, Some(event.time));
                            if attachment_enter { with_slot(self.hwnd(), |slot| slot.attachment_enter = receipt); }
                            else if let Some(receipt) = receipt { queue(receipt); }
                        }
                        return true;
                    }
                    return false; // plain Enter stays a native multiline newline
                }
                if let Some(i) = self.buttons.iter().position(|&button| button == event.hwnd).filter(|_| unsafe { plain() }) {
                    if !repeated {
                        let receipt = capture(self.hwnd(), event.hwnd, Action::ROWS[i].0, Some(event.time));
                        if attachment_enter { with_slot(self.hwnd(), |slot| slot.attachment_enter = receipt); }
                        else if let Some(receipt) = receipt { queue(receipt); }
                    }
                    return true;
                }
                if event.hwnd == self.output { return true; }
            }
        }
        // Keep normal native edit and IME behavior; only Tab needs the
        // dialog manager (native Button Space stays in its subclass).
        event.message == WM_KEYDOWN && event.wParam == usize::from(
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_TAB)
            && !ime_active(self.hwnd()) && unsafe { IsDialogMessageW(self.hwnd(), event) != 0 }
    }
    pub(crate) fn take_action(&self) -> Option<Receipt> {
        with_slot(self.hwnd(), |s| s.queued.take()).flatten().filter(|r| self.current(*r))
    }
    pub(crate) fn current(&self, receipt: Receipt) -> bool {
        self.bound_control(receipt) && unsafe { GetFocus() } == receipt.focus
    }
    fn bound_control(&self, receipt: Receipt) -> bool {
        receipt.hwnd == self.hwnd() && self.frame.is_foreground() && !ime_active(self.hwnd())
            && with_slot(self.hwnd(), |s| s.revision == receipt.editor_revision && s.doc == receipt.draft
                && s.ordinary == receipt.ordinary && s.page_epoch == receipt.page_epoch && !s.direct_lost
                && direct_paint_is_current(s, receipt)
                && receipt.action.allowed(s.page, s.doc.is_some())).unwrap_or(false)
            && self.frame.owns(receipt.focus)
            && unsafe { IsWindowVisible(receipt.focus) != 0 && IsWindowEnabled(receipt.focus) != 0 }
    }

    pub(crate) fn approve_compose_image_send(
        &self, receipt: Receipt, caption: &'static str, modal: impl FnOnce() -> bool,
        revalidate: impl Fn() -> Res<()>, trace: impl Fn(&str, &str),
    ) -> Res<bool> {
        let changed = "窗口或问题已改变，未发送。";
        let focused_child = receipt.focus;
        let owner = self.hwnd();
        let source_id = if focused_child == self.edit { EDIT } else { Action::Send as u16 };
        if receipt.action != Action::Send || receipt.draft.is_none() || self.page != Page::Use
            || ![self.edit, self.action_control(Action::Send)].contains(&focused_child)
            || unsafe { GetDlgItem(owner, i32::from(source_id)) } != focused_child
            || !self.document().and_then(Document::vision_preset).is_some_and(|(preset, _)|
                preset.text_dispatch.is_some_and(|policy| policy.mode == core::TextDispatchMode::Compose))
            || !self.current(receipt)
        { return Err(changed.into()); }
        let (approved, genuine, modal_stage) = attachment_modal::observe(owner, focused_child, caption, modal);
        let returned = unsafe { GetFocus() };
        let role = if returned == focused_child { "exact_child" } else if returned == owner { "owner" }
            else if returned.is_null() { "none" } else { "other" };
        trace(if approved { modal_stage } else { "not_approved" }, role);
        if !approved { return Ok(false); }
        // Preserve the original exact-child Send path. The observer grants
        // no additional authority when the full native receipt already holds.
        if returned == focused_child {
            if !self.current(receipt) { trace("receipt_rejected", role); return Err(changed.into()); }
            revalidate()?;
            if !self.current(receipt) { trace("receipt_rejected", role); return Err(changed.into()); }
            trace("receipt_current", role);
            return Ok(true);
        }
        // At this point the native instance was enabled again by this exact
        // modal. Never follow a different control or reactivate a foreign root.
        let same_return = || self.bound_control(receipt)
            && unsafe { GetDlgItem(owner, i32::from(source_id)) == focused_child && GetFocus() == returned };
        if !genuine || role == "other" || !same_return() {
            trace("return_rejected", role);
            return Err(changed.into());
        }
        revalidate()?;
        if !same_return() { trace("return_changed", role); return Err(changed.into()); }
        unsafe { SetFocus(focused_child); }
        if !self.current(receipt) { trace("child_not_restored", role); return Err(changed.into()); }
        revalidate()?;
        if !self.current(receipt) { trace("receipt_rejected", role); return Err(changed.into()); }
        trace("receipt_current", role);
        Ok(true)
    }
    pub(crate) fn editor_revision(&self) -> Option<u64> {
        with_slot(self.hwnd(), |slot| slot.revision)
    }

    pub(crate) fn raw_question(&self) -> Res<String> {
        let n = unsafe { GetWindowTextLengthW(self.edit) };
        if n < 0 || n as usize > core::MAX_TEXT { return Err("问题过长。".into()); }
        let mut text = vec![0; n as usize + 1];
        let read = unsafe { GetWindowTextW(self.edit, text.as_mut_ptr(), n + 1) };
        if read != n { return Err("问题已改变。".into()); }
        String::from_utf16(&text[..read as usize]).map_err(|_| "问题包含无效字符。".into())
    }
    pub(crate) fn copy_context(&self, receipt: Receipt, allow_source: impl FnOnce(QuestionContext) -> Res<()>,
                               no_other_clipboard_work: impl Fn() -> bool) -> Res<()> {
        if receipt.action != Action::CopyContext || !self.current(receipt) || !no_other_clipboard_work() { return Ok(()); }
        let Some(doc) = self.document() else { return Ok(()); };
        let question = self.raw_question()?;
        let text = doc.for_clipboard(receipt.draft.ok_or("提问已关闭。")?, &question)?;
        allow_source(doc.source())?;
        let sequence = receipt.clipboard_sequence.ok_or("剪贴板状态已改变，未复制。")?;
        native::copy_if_unchanged(self.hwnd(), &text, sequence, || {
            self.current(receipt) && no_other_clipboard_work() && self.raw_question().as_ref() == Ok(&question)
        })?;
        self.status("已复制问题和背景。可手动粘贴到网页，未发送。");
        Ok(())
    }
    pub(crate) fn layout(&mut self) {
        let h = self.hwnd();
        let mut bounds = RECT::default();
        if unsafe { GetClientRect(h, &mut bounds) } == 0 { return; }
        let dpi = unsafe { GetDpiForWindow(h) }.max(96);
        let px = |n: i32| n * dpi as i32 / 96;
        if dpi != self.dpi {
            let font = unsafe { CreateFontW(-px(15), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32,
                0, 0, 5, 0, wide("Microsoft YaHei UI").as_ptr()) };
            if !font.is_null() {
                for window in [self.title, self.hint, self.question_label, self.edit, self.output, self.status]
                    .into_iter().chain(self.buttons)
                {
                    send(window, WM_SETFONT, font as usize, 1);
                }
                if let Some(detail) = &self.direct_details {
                    for h in [detail.recipient, detail.prompt] { send(h, WM_SETFONT, font as usize, 1); }
                }
                if !self.font.is_null() { unsafe { DeleteObject(self.font); } }
                self.font = font;
                self.dpi = dpi;
            }
        }
        let gutter = px(20);
        let width = (bounds.right - 2 * gutter).max(1);
        let tabs = px(if self.document.as_ref().is_some_and(Document::rejected_text_binding) { 98 } else { 78 });
        let right = (gutter + width - tabs * 2 - px(8)).max(gutter);
        let bottom = bounds.bottom.max(px(282));
        let move_to = |c, x, y, w, height| unsafe { MoveWindow(c, x, y, w, height, 1); };
        move_to(self.title, gutter, px(16), (width - 2 * tabs - px(12)).max(1), px(24));
        move_to(self.action_control(Action::Use), right, px(12), tabs, px(28));
        move_to(self.action_control(Action::Settings), right + tabs + px(8), px(12), tabs, px(28));
        if self.settings_open() {
            if let Some(editor) = &mut self.settings {
                editor.panel.set_bounds(0, px(48), bounds.right, (bounds.bottom - px(48)).max(1));
            }
            return;
        }
        if let Some(detail) = &self.direct_details {
            // Budget from the actual client height (not the short consent's minimum).
            // Keep the footer on screen after a shrink. Overflow in any reading field
            // is native wrapping/scrolling, never a shortened label or new action.
            let controls = (bounds.bottom - px(38)).max(0);
            let label = if controls >= px(120) { px(20) } else { 0 };
            let gap = if controls >= px(90) { px(3) } else { 0 };
            let available = (controls - 3 * label - 6 * gap).max(0);
            let target_h = (available / 3).min(px(78));
            let prompt_h = (available / 4).min(px(108));
            let body_h = available - target_h - prompt_h;
            let mut y = gap;
            for (child, height) in [(self.title, label), (detail.recipient, target_h),
                (self.question_label, label), (detail.prompt, prompt_h), (self.status, label),
                (if detail.image.is_some() { self.png_preview_child } else { self.output }, body_h)]
            {
                move_to(child, gutter, y, width, height);
                y += height + gap;
            }
            let action_w = ((width - gap) / 2).clamp(1, px(112));
            move_to(self.action_control(Action::Preview), gutter, controls, action_w, px(30));
            move_to(self.action_control(Action::Back), gutter + action_w + gap, controls, action_w, px(30));
            return;
        }
        if self.direct_notice.is_some() {
            move_to(self.hint, gutter, px(48), width, px(24));
            move_to(self.output, gutter, px(78), width, (bottom - px(172)).max(px(24)));
            move_to(self.action_control(Action::Send), gutter, bottom - px(74), px(108), px(30));
            move_to(self.action_control(Action::Back), gutter + px(120), bottom - px(74), px(96), px(30));
            if self.document.as_ref().is_some_and(|d| d.direct_text_details().is_some() || d.direct_image_snapshot().is_some()) {
                if width >= px(340) {
                    move_to(self.action_control(Action::Preview), gutter + px(228), bottom - px(74), px(112), px(30));
                } else {
                    // A second row instead of clipping a six-character action or narrowing consent.
                    move_to(self.action_control(Action::Preview), gutter, bottom - px(40), px(112), px(30));
                    move_to(self.status, gutter + px(119), bottom - px(40), (width - px(119)).max(1), px(36));
                    self.arm_direct_confirmation();
                    return;
                }
            }
            move_to(self.status, gutter, bottom - px(30), width, px(24));
            self.arm_direct_confirmation();
            return;
        }
        move_to(self.action_control(Action::PasteNew), gutter, px(104), px(210).min(width), px(38));
        move_to(self.hint, gutter, px(48), width, px(24));
        move_to(self.question_label, gutter, px(76), width, px(22));
        move_to(self.edit, gutter, px(102), width, px(72));
        let output_height = (bottom - px(298)).max(px(24));
        if self.page == Page::Ordinary && self.ordinary.as_ref().is_some_and(|state| state.quick) {
            move_to(self.output, gutter, px(80), width, (bottom - px(192)).max(px(24)));
        } else { move_to(self.output, gutter, px(186), width, output_height); }
        move_to(self.png_preview_child, gutter, px(186), width, output_height);
        let step = (width / 5).max(1);
        for (index, child) in self.buttons.into_iter().take(9).enumerate() {
            let y = bottom - if index < 5 { px(107) } else { px(70) };
            move_to(child, gutter + step * (index % 5) as i32, y, (step - px(6)).max(1), px(30));
        }
        move_to(self.status, gutter, bottom - px(30), width, px(24));
    }
}
impl Drop for QuestionWindow {
    fn drop(&mut self) {
        self.settings = None;
        self.remove_direct_details();
        UI.with(|slots| slots.borrow_mut().retain(|s| s.hwnd != self.hwnd()));
        if !self.font.is_null() {
            if self.frame.is_visible() || self.frame.owns(self.edit) {
                for window in [self.title, self.hint, self.question_label, self.edit, self.output, self.status]
                    .into_iter().chain(self.buttons)
                {
                    send(window, WM_SETFONT, 0, 0);
                }
            }
            unsafe { DeleteObject(self.font); }
        }
    }
}

unsafe fn control(owner: HWND, class: &str, text: &str, id: u16, style: u32, ex: u32) -> HWND {
    CreateWindowExW(ex, wide(class).as_ptr(), wide(text).as_ptr(), WS_CHILD | WS_VISIBLE | style,
        0, 0, 0, 0, owner, id as usize as HMENU, GetModuleHandleW(null()), null())
}
fn show(h: HWND, visible: bool) {
    unsafe {
        if (GetWindowLongW(h, GWL_STYLE) as u32 & WS_VISIBLE != 0) != visible {
            ShowWindow(h, if visible { SW_SHOWNA } else { SW_HIDE });
        }
    }
}
fn send(h: HWND, op: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { SendMessageW(h, op, w, l) } }
fn set(h: HWND, text: &str) { unsafe { SetWindowTextW(h, wide(text).as_ptr()); } }
fn selection(h: HWND) -> (u32, u32) {
    let mut first = 0;
    let mut last = 0;
    send(h, EM_GETSEL, (&mut first as *mut u32) as usize, (&mut last as *mut u32) as isize);
    (first, last)
}
// Only presentation uses Windows line endings. Outbound content never does.
fn display_lines(s: &str) -> String { s.replace("\r\n", "\n").replace('\n', "\r\n") }
