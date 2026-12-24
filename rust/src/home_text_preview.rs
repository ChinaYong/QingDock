//! Ordinary Home text preview, never a producer of a plugin or AI request.
use super::*;
use crate::anywhere_file_text::{
    preview_candidate, OfflineTextPreview, OFFLINE_PREVIEW_ACTION_ID, OFFLINE_PREVIEW_ACTION_LABEL,
    OFFLINE_PREVIEW_ACTION_RANK,
};
use std::time::Instant;

pub(super) const TIMER: usize = 33;
const READING: &str = "正在本地读取文本…";
const TOO_LATE: &str = "读取已超时，未显示文件内容。";
const UNAVAILABLE: &str = "无法预览。请选择可读取的本地 UTF-8 TXT/MD（最多 48 KiB）。";

thread_local! {
    // Native list notifications, including synchronous changes, revoke the
    // actual input receipt even if focus/selection later returns to this row.
    static RESULT_INPUT: InputEpoch = InputEpoch::default();
}

pub(super) fn result_input_generation() -> u64 {
    RESULT_INPUT.with(InputEpoch::current)
}
pub(super) fn result_input_guard() -> impl Fn() -> bool + Send + 'static {
    RESULT_INPUT.with(InputEpoch::guard)
}

pub(super) fn note_result_change() {
    RESULT_INPUT.with(InputEpoch::invalidate);
}

#[derive(Clone)]
pub(super) struct Source {
    action_id: &'static str,
    input: Arc<HostInput>,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        self.action_id == other.action_id && Arc::ptr_eq(&self.input, &other.input)
    }
}
impl Eq for Source {}

impl Source {
    fn matches_object(&self, input: &HostInput) -> bool {
        self.action_id == OFFLINE_PREVIEW_ACTION_ID
            && matches!((self.input.as_files(), input.as_files()), (Some([a]), Some([b]))
            if a.as_os_str() == b.as_os_str())
    }
}

pub(super) struct Report {
    body: String,
    home: Option<HomeReturn>,
}

struct HomeReturn {
    source: Source,
    query: Vec<u16>,
    layout: HomeLayoutSnapshot,
}

impl Report {
    pub(super) fn from_pick(preview: OfflineTextPreview) -> Self {
        Self {
            body: preview.into_body(),
            home: None,
        }
    }

    pub(super) fn body(&self) -> &str {
        &self.body
    }
    pub(super) fn is_home(&self) -> bool {
        self.home.is_some()
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Gesture {
    source: Source,
    stamp: ActionStamp,
    rows: u64,
    result_input: u64,
    row: usize,
    field: usize,
    query: Vec<u16>,
    range: (u32, u32),
}

struct Read {
    id: u64,
    gesture: Gesture,
    authorized_at: Instant,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    published: Option<Source>,
    entered: Option<Gesture>,
    pressed: Option<Gesture>,
    // Revocation cannot free an outstanding native worker slot.
    read: Option<Read>,
}

impl State {
    pub(super) fn publish(&mut self, input: &HostInput, explicit_native: bool) {
        self.published = (explicit_native && preview_candidate(input).is_some()).then(|| Source {
            action_id: OFFLINE_PREVIEW_ACTION_ID,
            input: Arc::new(input.clone()),
        });
    }

    pub(super) fn clear(&mut self) {
        self.published = None;
    }

    fn cancel(&mut self) -> bool {
        self.entered = None;
        self.pressed = None;
        self.read
            .as_ref()
            .is_some_and(|read| !read.stop.swap(true, Ordering::AcqRel))
    }
}

impl App {
    pub(super) fn home_offline_text_row(&self, filter: &str) -> Option<(i32, Item)> {
        let source = self
            .home_text_preview
            .published
            .as_ref()
            .filter(|source| source.matches_object(&self.launcher_object))?;
        let label = OFFLINE_PREVIEW_ACTION_LABEL;
        if !filter.is_empty() && !label.to_lowercase().contains(&filter.to_lowercase()) {
            return None;
        }
        Some((
            OFFLINE_PREVIEW_ACTION_RANK,
            (label.into(), Action::OfflineHomeText(source.clone())),
        ))
    }

    fn home_text_preview_gesture(&self, field: HWND) -> Option<Gesture> {
        if !self.action_source_is_current(Surface::Launcher)
            || self.items_view != Some(View::Home)
            || self.home_vision_active()
            || self.launcher_draft.is_none()
            || self.paste_busy
            || self.paste_target.is_some()
            || self.object_copy_busy
            || self.question_paste.is_some()
            || self.user_job_active()
            || has_pending_session_event_since(0)
            || EVENTS.with(|events| {
                events
                    .borrow()
                    .iter()
                    .any(|event| matches!(event, Event::Tray(_)))
            })
            || field != self.results.hwnd()
            || unsafe {
                GetFocus() != field || IsIconic(self.h) != 0 || IsWindowVisible(field) == 0
            }
            || self.ime_blocks_focus(field)
            || self.ime_blocks_focus(self.search)
        {
            return None;
        }
        let row = usize::try_from(self.selected_row()).ok()?;
        let (_, Action::OfflineHomeText(source)) = self.items.get(row)? else {
            return None;
        };
        if self.home_text_preview.published.as_ref() != Some(source)
            || !source.matches_object(&self.launcher_object)
        {
            return None;
        }
        let len = usize::try_from(unsafe { GetWindowTextLengthW(self.search) }).ok()?;
        if len > core::MAX_TEXT {
            return None;
        }
        let query = get_units(self.search);
        let range = self.search_selection();
        if query.len() != len || range.0 > range.1 || range.1 as usize > len {
            return None;
        }
        Some(Gesture {
            source: source.clone(),
            stamp: self.action_stamp(),
            rows: HOME_RESULT_ROWS.with(Cell::get),
            result_input: RESULT_INPUT.with(InputEpoch::current),
            row,
            field: field as usize,
            query,
            range,
        })
    }

    pub(super) fn home_offline_text_enter(&mut self, message: &MSG) -> bool {
        if self.view != View::Home
            || message.wParam != VK_RETURN as usize
            || !matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            || ![self.search, self.results.hwnd()].contains(&message.hwnd)
            || !matches!(
                self.items.get(self.selected_row() as usize),
                Some((_, Action::OfflineHomeText(_)))
            )
        {
            return false;
        }
        if self.ime_blocks_focus(unsafe { GetFocus() }) {
            self.home_text_preview.entered = None;
            return false;
        }
        if message.message == WM_KEYDOWN {
            if message.lParam & (1 << 30) == 0 {
                self.home_text_preview.entered = if Self::text_preset_plain_modifiers() {
                    self.home_text_preview_gesture(message.hwnd)
                } else {
                    None
                };
                if message.hwnd == self.search {
                    self.status("按 Tab 移到文本预览动作，再按 Enter。");
                }
            }
        } else if let Some(pressed) = self.home_text_preview.entered.take() {
            if message.lParam & (3 << 30) == 3 << 30
                && Self::text_preset_plain_modifiers()
                && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
                && self.home_text_preview_gesture(message.hwnd).as_ref() == Some(&pressed)
            {
                if let Err(error) = self.start_home_offline_text(pressed) {
                    self.status(&error);
                }
            }
        }
        true
    }

    pub(super) fn home_offline_text_pointer_release(&mut self, message: &MSG) -> Option<Gesture> {
        let at = |app: &Self| {
            let claim = app.home_text_preview_gesture(message.hwnd)?;
            let point = POINT {
                x: message.lParam as u16 as i16 as i32,
                y: (message.lParam >> 16) as u16 as i16 as i32,
            };
            let rect = app.results.visible_bounds(claim.row)?;
            (crate::result_layout::hit_item(message.hwnd, point) == Some(claim.row)
                && point.x >= rect.left
                && point.x < rect.right
                && point.y >= rect.top
                && point.y < rect.bottom)
                .then_some(claim)
        };
        match message.message {
            WM_LBUTTONDBLCLK => {
                self.cancel_home_text_preview();
                self.home_text_preview.pressed = at(self);
                None
            }
            WM_LBUTTONUP => {
                let held = self.home_text_preview.pressed.take()?;
                (Self::text_preset_plain_modifiers() && at(self).as_ref() == Some(&held))
                    .then_some(held)
            }
            WM_MOUSEMOVE if self.home_text_preview.pressed.is_some() => {
                if at(self).as_ref() != self.home_text_preview.pressed.as_ref() {
                    self.home_text_preview.pressed = None;
                }
                None
            }
            WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_KILLFOCUS
            | WM_CAPTURECHANGED
            | WM_CANCELMODE
            | WM_SYSKEYDOWN
            | WM_IME_STARTCOMPOSITION
            | WM_IME_COMPOSITION
            | WM_CHAR => {
                self.cancel_home_text_preview();
                None
            }
            WM_KEYDOWN => {
                // The upstroke of the same fresh Enter still needs its ticket.
                if message.wParam != VK_RETURN as usize || message.lParam & (1 << 30) == 0 {
                    self.cancel_home_text_preview();
                }
                None
            }
            _ => None,
        }
    }

    pub(super) fn cancel_home_text_preview(&mut self) {
        if self.home_text_preview.cancel() {
            unsafe {
                KillTimer(self.h, TIMER);
            }
            if self.view == View::Home && self.home_feedback.borrow().as_str() == READING {
                self.status(HOME_OBJECT_READY);
            }
        }
    }

    pub(super) fn start_home_offline_text(&mut self, gesture: Gesture) -> Res<()> {
        if self
            .home_text_preview_gesture(gesture.field as HWND)
            .as_ref()
            != Some(&gesture)
        {
            return Ok(());
        }
        if self.home_text_preview.read.is_some() {
            return Err("上次文本读取尚未结束，请稍后再试。".into());
        }
        let id = self
            .home_text_preview
            .serial
            .checked_add(1)
            .ok_or("文本预览编号已用尽。")?;
        self.home_text_preview.serial = id;
        let authorized_at = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        let abort = stop.clone();
        let input = gesture.source.input.clone();
        let (owner, field) = (self.h as usize, gesture.field);
        let epoch = INPUT_EPOCH.with(InputEpoch::guard);
        let result_epoch = RESULT_INPUT.with(InputEpoch::guard);
        let bridge = self.bridge.clone();
        if unsafe { SetTimer(self.h, TIMER, 80, None) } == 0 {
            return Err("无法开始读取文本。".into());
        }
        if thread::Builder::new()
            .name("qingdock-local-text-preview".into())
            .spawn(move || {
                let result = crate::explorer_selection::read_local_text_preview(
                    &input,
                    authorized_at,
                    &abort,
                    || {
                        epoch()
                            && result_epoch()
                            && unsafe { GetForegroundWindow() == owner as HWND }
                            && native::focused_window(owner as HWND) == field as HWND
                    },
                );
                bridge.send(Worker::HomeOfflineTextPreview(id, result));
            })
            .is_err()
        {
            unsafe {
                KillTimer(self.h, TIMER);
            }
            return Err("无法开始读取文本。".into());
        }
        self.home_text_preview.read = Some(Read {
            id,
            gesture,
            authorized_at,
            stop,
        });
        self.status(READING);
        Ok(())
    }

    pub(super) fn home_offline_text_tick(&mut self) {
        use crate::explorer_selection::FileReadKind;
        let Some(read) = self.home_text_preview.read.as_ref() else {
            return;
        };
        if read.stop.load(Ordering::Acquire) {
            return;
        }
        let expired = read.authorized_at.elapsed() >= FileReadKind::OfflineUtf8Text.window();
        if expired
            || self
                .home_text_preview_gesture(read.gesture.field as HWND)
                .as_ref()
                != Some(&read.gesture)
        {
            let owns_status =
                self.view == View::Home && self.home_feedback.borrow().as_str() == READING;
            self.cancel_home_text_preview();
            if expired && owns_status {
                self.status(TOO_LATE);
            }
        }
    }

    pub(super) fn finish_home_offline_text(&mut self, id: u64, result: Res<OfflineTextPreview>) {
        if !self
            .home_text_preview
            .read
            .as_ref()
            .is_some_and(|read| read.id == id)
        {
            return;
        }
        self.home_offline_text_tick();
        let Some(read) = self.home_text_preview.read.take() else {
            return;
        };
        unsafe {
            KillTimer(self.h, TIMER);
        }
        if read.stop.load(Ordering::Acquire) {
            return;
        }
        match result {
            Ok(preview) => {
                if self.home_feedback.borrow().as_str() == READING {
                    self.status(HOME_OBJECT_READY);
                }
                let Some(layout) = self.home_layout_snapshot() else {
                    return;
                };
                self.show_offline_text_preview(Report {
                    body: preview.into_body(),
                    home: Some(HomeReturn {
                        source: read.gesture.source,
                        query: read.gesture.query,
                        layout,
                    }),
                });
            }
            Err(_) if self.home_feedback.borrow().as_str() == READING => self.status(UNAVAILABLE),
            Err(_) => {}
        }
    }

    pub(super) fn copy_offline_text(&self, token: isize, sequence: u32) -> Res<()> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        let Some(report) = self.offline_text_report.as_ref() else {
            return Ok(());
        };
        let current = || {
            // Token belongs to this displayed report, not another Log or an
            // old clipboard action. The native writer checks again before EmptyClipboard.
            token != 0
                && token == guarded_clipboard_button_token()
                && self.view == View::Log
                && !self.quit
                && self.selection_read.is_none()
                && !self.paste_busy
                && !self.object_copy_busy
                && self.question_paste.is_none()
                && !has_pending_session_event_since(0)
                && !EVENTS.with(|events| {
                    events
                        .borrow()
                        .iter()
                        .any(|event| matches!(event, Event::Tray(_) | Event::RecheckPluginFocus(_)))
                })
                && unsafe {
                    GetForegroundWindow() == self.h
                        && GetFocus() == self.offline_text_copy
                        && IsIconic(self.h) == 0
                        && IsWindowVisible(self.text) != 0
                        && IsWindowVisible(self.offline_text_copy) != 0
                        && IsWindowEnabled(self.h) != 0
                        && IsWindowEnabled(self.offline_text_copy) != 0
                }
        };
        if !current() {
            return Ok(());
        }
        // Use the frozen UTF-8 body decoded at open time, not the visible Edit's
        // display CRLF conversion, path, heading or another disk read.
        native::copy_if_unchanged(self.h, report.body(), sequence, current)?;
        self.status("已复制正文。");
        Ok(())
    }

    pub(super) fn return_from_offline_text_preview(&mut self) -> bool {
        if self.view != View::Log || self.offline_text_report.is_none() {
            return false;
        }
        if self.quit
            || has_pending_session_event_since(0)
            || unsafe {
                GetForegroundWindow() != self.h
                    || IsWindowVisible(self.h) == 0
                    || IsIconic(self.h) != 0
            }
        {
            return true;
        }
        let home = self
            .offline_text_report
            .as_mut()
            .and_then(|report| report.home.take());
        let Some(home) = home else {
            // A new Pick gesture must capture anew; never rebuild its cached rows.
            self.dismiss();
            return true;
        };
        self.switch(View::Home);
        // Same path alone is not enough: a replacement has a different receipt.
        // Changing the clipboard through Copy does not invalidate a frozen FileList.
        if self.action_window_is_current(Surface::Launcher)
            && self.home_text_preview.published.as_ref() == Some(&home.source)
            && home.source.matches_object(&self.launcher_object)
            && get_units(self.search) == home.query
        {
            let removed = self.restore_home_layout(home.layout);
            if removed {
                self.status("原预览动作已不可用，请重新选择。");
            } else if unsafe { IsWindowVisible(self.results.hwnd()) != 0 } {
                unsafe {
                    SetFocus(self.results.hwnd());
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_publication_requires_native_single_input_and_is_not_reused() {
        let mut state = State::default();
        let one = HostInput::files(vec![PathBuf::from(r"C:\Fixture\one.txt")]).unwrap();
        let two = HostInput::files(vec![
            PathBuf::from(r"C:\Fixture\one.txt"),
            PathBuf::from(r"C:\Fixture\two.md"),
        ])
        .unwrap();
        state.publish(&one, false);
        assert!(state.published.is_none());
        state.publish(&two, true);
        assert!(state.published.is_none());
        state.publish(&one, true);
        let old = state.published.clone().unwrap();
        assert!(old.matches_object(&one) && !old.matches_object(&two));
        state.publish(&one, true);
        assert!(state
            .published
            .as_ref()
            .is_some_and(|new| new != &old && new.matches_object(&one)));
        state.clear();
        assert!(state.published.is_none());
    }
}

// Hosted Windows acceptance through the existing registered clipboard owner
// and the real Search/Results message path. No Explorer/physical input claim.
impl App {
    pub(super) fn exercise_owned_home_offline_text_preview(
        &mut self,
        paste: impl Fn(&mut Self, u32, Vec<u8>) -> bool,
    ) -> bool {
        use std::{
            fs,
            os::windows::ffi::OsStrExt,
            path::{Component, Prefix},
        };
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        if !self.test
            || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        const BODY: &str = "\u{feff}  # 本地草稿 🦊\r\n\t末尾  \n";
        const FILTER: &str = "文本";
        const UPDATED_FILE: &str = "预览打开后由测试改写的文件";
        const CF_HDROP: u32 = 15;
        let root =
            std::env::temp_dir().join(format!("QingDock-OfflineText-{}", std::process::id()));
        if fs::create_dir(&root).is_err() {
            return false;
        }
        let draft = (get_units(self.search), self.search_selection());
        let result = (|| -> Option<bool> {
            let canonical = fs::canonicalize(&root).ok()?;
            if !matches!(canonical.components().next(),
                Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)))
            {
                return None;
            }
            let file =
                std::path::Path::new(canonical.to_str()?.strip_prefix(r"\\?\")?).join("owned.MD");
            fs::write(&file, BODY.as_bytes()).ok()?;
            let mut dropfiles = vec![0; 20];
            dropfiles[..4].copy_from_slice(&20u32.to_le_bytes());
            dropfiles[16..20].copy_from_slice(&1u32.to_le_bytes());
            dropfiles.extend(
                file.as_os_str()
                    .encode_wide()
                    .chain([0, 0])
                    .flat_map(u16::to_le_bytes),
            );
            let jobs = self.next;
            let history = self.app_history.json().ok()?;
            let history_dirty = self.launcher_history_dirty;
            let disk = ConfigRevision::read(&self.config).ok()?;
            let prior_log = self.log.clone();
            let serial = self.home_text_preview.serial;
            let (search, output) = (self.search, self.text);
            let wake = MSG {
                hwnd: self.h,
                message: WM_NULL,
                ..unsafe { std::mem::zeroed() }
            };
            let host = self.h;
            let key = |app: &mut Self, target: HWND, message, vk| {
                if unsafe { GetForegroundWindow() != host || GetFocus() != target } {
                    return false;
                }
                let flags = if message == WM_KEYUP {
                    1 | (3isize << 30)
                } else {
                    1
                };
                let mut m: MSG = unsafe { std::mem::zeroed() };
                if unsafe { PostMessageW(target, message, usize::from(vk), flags) } == 0
                    || unsafe { PeekMessageW(&mut m, target, message, message, PM_REMOVE) } == 0
                    || m.hwnd != target
                    || m.wParam != usize::from(vk)
                    || m.lParam != flags
                {
                    return false;
                }
                app.dispatch_native_message(&m);
                true
            };
            let idle = |app: &Self| {
                app.home_text_preview.serial == serial
                    && app.home_text_preview.read.is_none()
                    && app.offline_text_report.is_none()
                    && app.next == jobs
                    && app.busy.is_none()
            };
            if self.view != View::Home
                || self.launcher_object.kind() != InputKind::None
                || unsafe { GetForegroundWindow() != host || GetFocus() != search }
            {
                return None;
            }
            let pasted = paste(self, CF_HDROP, dropfiles)
                && self.launcher_object.as_files().is_some_and(|paths| {
                    matches!(paths, [p]
                    if p.as_os_str() == file.as_os_str())
                })
                && idle(self);
            let clipboard = unsafe { GetClipboardSequenceNumber() };
            set(search, FILTER);
            send(search, EM_SETSEL, 0, 1);
            self.dispatch_native_message(&wake);
            let row = self
                .items
                .iter()
                .position(|(_, item)| matches!(item, Action::OfflineHomeText(_)))?;
            self.select_row(row);
            let search_only = pasted
                && key(self, search, WM_KEYDOWN, VK_RETURN)
                && key(self, search, WM_KEYUP, VK_RETURN)
                && idle(self);
            let result_hwnd = self.results.hwnd();
            let focus = |field| unsafe {
                SetFocus(field);
                GetFocus() == field && GetForegroundWindow() == host
            };
            let started_down = focus(result_hwnd)
                && key(self, result_hwnd, WM_KEYDOWN, VK_RETURN)
                && self.home_text_preview.entered.is_some()
                && idle(self);
            let stale = started_down
                && focus(search)
                && focus(result_hwnd)
                && key(self, result_hwnd, WM_KEYUP, VK_RETURN)
                && idle(self);
            let fresh_down = key(self, result_hwnd, WM_KEYDOWN, VK_RETURN)
                && self.home_text_preview.entered.is_some()
                && idle(self);
            let committed = fresh_down
                && key(self, result_hwnd, WM_KEYUP, VK_RETURN)
                && Some(self.home_text_preview.serial) == serial.checked_add(1);
            let ready =
                committed && self.pump_paste_test(1200, |app| app.home_text_preview.read.is_none());
            let exact = ready
                && self.view == View::Log
                && self
                    .offline_text_report
                    .as_ref()
                    .is_some_and(|report| report.is_home() && report.body() == BODY)
                && get(self.text) == lines(BODY)
                && self.export_text().is_none()
                && unsafe {
                    GetFocus() == self.text
                        && GetWindowLongW(self.text, GWL_STYLE) as u32 & ES_READONLY as u32 != 0
                        && IsWindowVisible(self.offline_text_copy) != 0
                }
                && self.buttons[..4]
                    .iter()
                    .all(|&button| unsafe { IsWindowVisible(button) == 0 });
            let button = self.offline_text_copy;
            let token = guarded_clipboard_button_token();
            // Even a raw notification with the right focused HWND isn't a complete gesture.
            let inert = exact && focus(button) && {
                send(
                    host,
                    WM_COMMAND,
                    COPY_OFFLINE_TEXT as usize,
                    button as isize,
                );
                self.dispatch_native_message(&wake);
                unsafe { GetClipboardSequenceNumber() == clipboard }
            };
            let changed_on_disk = inert
                && fs::read(&file).is_ok_and(|raw| raw.as_slice() == BODY.as_bytes())
                && fs::write(&file, UPDATED_FILE).is_ok();
            let requested = changed_on_disk && key(self, button, WM_KEYDOWN, VK_RETURN);
            let written = unsafe { GetClipboardSequenceNumber() };
            let copied = requested
                && written != clipboard
                && host_clipboard::read_question_clipboard_text(written).as_deref() == Some(BODY)
                && get(self.status) == "已复制正文。";
            let back = copied
                && focus(output)
                && key(self, output, WM_KEYDOWN, VK_ESCAPE)
                && self.view == View::Home
                && self.offline_text_report.is_none()
                && !get(self.text).contains("本地草稿")
                && get(search) == FILTER
                && self.search_selection() == (0, 1)
                && unsafe { GetFocus() == result_hwnd }
                && self.home_feedback.borrow().as_str() != READING
                && matches!(self.items.get(self.selected_row() as usize), Some((_, Action::OfflineHomeText(source)))
                    if self.home_text_preview.published.as_ref() == Some(source))
                && self.launcher_object.as_files().is_some_and(|paths| {
                    matches!(paths, [p]
                    if p.as_os_str() == file.as_os_str())
                });
            let late_refused = back
                && self
                    .event(Event::CopyOfflineText {
                        token,
                        sequence: written,
                    })
                    .is_ok()
                && unsafe { GetClipboardSequenceNumber() == written };
            let no_effects = self.next == jobs
                && self.busy.is_none()
                && self.log == prior_log
                && self.app_history.json().ok().as_deref() == Some(history.as_str())
                && self.launcher_history_dirty == history_dirty
                && ConfigRevision::read(&self.config).ok().as_ref() == Some(&disk)
                && fs::read(&file).is_ok_and(|raw| raw.as_slice() == UPDATED_FILE.as_bytes());
            Self::record_smoke(format_args!(
                "offline text Home: pasted={pasted} search_only={search_only} stale_refused={stale} down_is_quiet={fresh_down} committed={committed} exact_readonly={exact} no_implicit_copy={inert} copied_exact_snapshot={copied} back={back} late_refused={late_refused} no_effects={no_effects}"
            ));
            Some(
                pasted
                    && search_only
                    && stale
                    && fresh_down
                    && committed
                    && exact
                    && inert
                    && copied
                    && back
                    && late_refused
                    && no_effects,
            )
        })();
        self.cancel_home_text_preview();
        if self.view != View::Home {
            self.switch(View::Home);
        }
        self.restore_launcher_draft();
        let discarded = self.home_text_preview.read.is_none();
        let cleaned = discarded && fs::remove_dir_all(&root).is_ok();
        let restored = get_units(self.search) == draft.0 && self.search_selection() == draft.1;
        Self::record_smoke(format_args!(
            "offline text Home: original_input={restored} reader_idle={discarded} temp_cleaned={cleaned}"
        ));
        result == Some(true) && restored && cleaned
    }
}
