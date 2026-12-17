//! Exact native Home draft and acquisition only. Direct/Compose authorization
//! remains separate; a current attachment never grants permission to send.
use super::*;
use crate::anywhere_wic::{self, NormalizedPng};

pub(super) const OPEN: u16 = 147;
pub(super) const PASTE: u16 = 148;
pub(super) const EXIT_MODE: u16 = 149;
pub(super) const OPEN_WITH_TEXT: u16 = 150;
pub(super) const TIMER: usize = 31;
const NOT_READY: &str = "用 Ctrl+V 粘贴剪贴板 PNG 或普通位图；不会发送。";
const READING: &str = "正在读取图片，不会发送。";
const EXPIRED: &str = "读取图片超时，已保留原背景。可重新复制图片。";
const BAD_IMAGE: &str = "无法接收图片。请复制 PNG 或普通位图；过大的图片可先裁剪。";

thread_local! {
    pub(super) static SEARCH_FOCUS: Cell<u64> = const { Cell::new(0) };
    pub(super) static VISION_EDIT: Cell<usize> = const { Cell::new(0) };
}

#[derive(Default)]
pub(super) struct State {
    next: u64,
    draft: Option<Draft>,
    // Outstanding OS Clipboard or WIC work remains single-flight even after
    // its authorization is revoked or the owned Home draft has been closed.
    read: Option<Read>,
    enter: Option<Activation>,
    pointer: Option<Activation>,
}
impl State {
    fn allocate(&mut self) -> Res<u64> {
        self.next = self.next.checked_add(1).ok_or("本次启动的图片提问编号已用尽。")?;
        Ok(self.next)
    }
}

struct Draft {
    id: u64,
    prior: LauncherObjectReturn,
    old_feedback: String,
    image: Option<(u64, Arc<NormalizedPng>)>,
}

struct Read {
    request: u64,
    session: u64,
    stamp: ActionStamp,
    focus: u64,
    question: Vec<u16>,
    range: (u32, u32),
    until: std::time::Instant,
    revoked: Arc<AtomicBool>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct VisionCandidate {
    pub(super) preset: core::Preset,
    pub(super) target: core::VisionTarget,
}

#[derive(Clone, PartialEq, Eq)]
struct DraftWitness {
    session: u64,
    image: u64,
    stamp: ActionStamp,
    question: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Activation {
    rows: u64,
    row: usize,
    witness: DraftWitness,
    pub(super) candidate: VisionCandidate,
}

fn checked_question(units: &[u16]) -> Option<String> {
    let question = String::from_utf16(units).ok()?;
    if question.trim().is_empty() || question.contains('\0') || question.len() > crate::host_input::MAX_TEXT_BYTES {
        return None;
    }
    Some(question)
}

impl App {
    pub(super) fn home_vision_active(&self) -> bool {
        self.view == View::Home && self.home_vision.draft.is_some()
    }

    pub(super) fn show_home_vision_menu(&self) -> bool {
        self.view == View::Home && self.launcher_object.kind() == InputKind::None
            && self.registry.plugin_visible(plugins::ANYWHERE, Surface::Launcher)
            && self.settings.presets.iter().any(|p| self.settings.question_image_target(p).is_some())
    }

    fn home_vision_foreground(&self) -> bool {
        self.view == View::Home && !self.quit && !self.ime_blocks_focus(self.search)
            && unsafe { IsWindowVisible(self.h) != 0 && GetForegroundWindow() == self.h }
            && !has_pending_session_event_since(0)
            && !EVENTS.with(|events| events.borrow().iter().any(|e| matches!(e, Event::Tray(_))))
    }

    fn home_vision_edit_units(&self) -> Option<Vec<u16>> {
        let length = usize::try_from(unsafe { GetWindowTextLengthW(self.search) }).ok()?;
        if length > core::MAX_TEXT { return None; }
        let units = get_units(self.search);
        (units.len() == length).then_some(units)
    }

    fn require_home_vision(&self) -> Res<()> {
        if !self.show_home_vision_menu() { return Err("没有可用于图片提问的 API 连接。".into()); }
        let user = self.config.parent().ok_or("找不到配置目录。")?;
        self.require_plugin_visible(plugins::ANYWHERE, Surface::Launcher)?;
        if !Registry::enabled_on_disk(user, plugins::ANYWHERE, true)? { return Err("AI Anywhere 已停用。".into()); }
        self.ensure_config_revision()
    }

    pub(super) fn home_vision_menu_seed(&self) -> Option<LauncherDraft> {
        if self.home_vision_active() || !self.home_vision_foreground() || !self.show_home_vision_menu()
            || !self.registry.enabled(plugins::ANYWHERE)
        {
            return None;
        }
        let text = self.home_vision_edit_units()?;
        checked_question(&text)?;
        let selection = self.search_selection();
        (selection.0 <= selection.1 && selection.1 as usize <= text.len())
            .then_some(LauncherDraft { text, selection })
    }

    pub(super) fn home_vision_menu_choice(&mut self, id: u16, stamp: ActionStamp, seed: Option<LauncherDraft>) -> Res<()> {
        if stamp != self.action_stamp() || !self.home_vision_foreground() { return Ok(()); }
        if id == EXIT_MODE { self.retire_home_vision(true); return Ok(()); }
        // These IDs are only handled from a matching owned TrackPopupMenu
        // result, never through the generic WM_COMMAND dispatcher.
        if id == OPEN { return self.enter_home_vision(None); }
        if id == OPEN_WITH_TEXT {
            if let Some(seed) = seed { return self.enter_home_vision(Some(seed)); }
            return Ok(());
        }
        if id == PASTE && self.home_vision_active() {
            let prior = self.search_selection();
            unsafe { SetFocus(self.search); }
            if unsafe { GetFocus() } == self.search {
                send(self.search, EM_SETSEL, prior.0 as usize, prior.1 as isize);
                return self.start_home_vision_paste();
            }
        }
        Ok(())
    }

    fn enter_home_vision(&mut self, seed: Option<LauncherDraft>) -> Res<()> {
        if !self.home_vision_foreground() || self.home_vision_active() { return Ok(()); }
        if self.paste_busy || self.question_paste.is_some() || self.anywhere_paste_worker.is_some() {
            return Err("请等当前粘贴结束后再打开图片提问。".into());
        }
        self.require_home_vision()?;
        let mut text = self.home_vision_edit_units().ok_or("无法完整保留原搜索文字。")?;
        let selection = self.search_selection();
        if selection.0 > selection.1 || selection.1 as usize > text.len() {
            return Err("无法确认原搜索文字的选择范围。".into());
        }
        // Caret movement alone need not advance the shared input epoch.
        // Use only the exact text/range from when this menu was opened.
        let keep_text = seed.is_some();
        if seed.is_some_and(|before| before.text != text || before.selection != selection
            || !self.registry.enabled(plugins::ANYWHERE) || checked_question(&text).is_none())
        {
            return Ok(());
        }
        let id = self.home_vision.allocate()?;
        text.push(0);
        let prior = LauncherObjectReturn { edit: LauncherDraft { text, selection }, layout: self.home_layout_snapshot() };
        self.home_vision.draft = Some(Draft { id, prior, old_feedback: self.home_feedback.borrow().clone(), image: None });
        VISION_EDIT.with(|owner| owner.set(self.search as usize));
        self.home_clear_undo = None;
        self.home_keyboard_choice = None;
        self.grouped_arrow_navigation = false;
        self.home_text_preset_press = None;
        self.direct_preset_enter = None;
        self.paste_target = None;
        INPUT_EPOCH.with(InputEpoch::invalidate);
        self.show_focused_home_help(false);
        if !keep_text && unsafe { SetWindowTextW(self.search, wide("").as_ptr()) } == 0 {
            self.retire_home_vision(false);
            return Err("无法打开图片提问。".into());
        }
        send(self.search, EM_EMPTYUNDOBUFFER, 0, 0);
        send(self.search, 0x1501, 1, wide("输入提问正文，不是搜索关键词").as_ptr() as isize);
        set(self.home_object_chip, "问题＋图片");
        set(self.home_object_clear, "退出");
        set(self.home_search_clear, "清空问题");
        self.rebuild_with_selection(RebuildSelection::Restore(None));
        self.layout();
        self.focus();
        if keep_text { send(self.search, EM_SETSEL, selection.0 as usize, selection.1 as isize); }
        self.status(NOT_READY);
        Ok(())
    }

    pub(super) fn retire_home_vision(&mut self, focus: bool) {
        let Some(draft) = self.home_vision.draft.take() else { return; };
        VISION_EDIT.with(|owner| {
            if owner.get() == self.search as usize { owner.set(0); }
        });
        self.revoke_home_vision_read();
        self.home_clear_undo = None;
        self.home_keyboard_choice = None;
        self.home_vision.enter = None;
        self.home_vision.pointer = None;
        INPUT_EPOCH.with(InputEpoch::invalidate);
        send(self.search, 0x1501, 1, wide(HOME_SEARCH_CUE).as_ptr() as isize);
        set(self.home_object_clear, "清除对象");
        set(self.home_search_clear, "清空搜索");
        let LauncherObjectReturn { edit, layout } = draft.prior;
        let restored = unsafe { SetWindowTextW(self.search, edit.text.as_ptr()) } != 0
            && get_units(self.search).as_slice() == &edit.text[..edit.text.len() - 1];
        if focus && self.view == View::Home && unsafe { GetForegroundWindow() } == self.h { self.focus(); }
        send(self.search, EM_EMPTYUNDOBUFFER, 0, 0);
        if restored { send(self.search, EM_SETSEL, edit.selection.0 as usize, edit.selection.1 as isize); }
        self.status(&draft.old_feedback);
        if self.view == View::Home {
            self.rebuild_with_selection(RebuildSelection::Restore(None));
            self.layout();
            if let Some(layout) = layout.filter(|_| restored) {
                if self.restore_home_layout_with(layout, Action::same_launcher_bookmark, Action::same_launcher_bookmark, true) {
                    self.status("原选中项已不在结果中，请重新选择。");
                }
            }
        }
    }

    pub(super) fn home_vision_empty_message(&self) -> Option<&'static str> {
        let draft = self.home_vision.draft.as_ref().filter(|_| self.view == View::Home)?;
        Some(if draft.image.is_some() {
            "输入问题后，选择可使用图片的预设。"
        } else {
            "在框中输入要问的正文，Ctrl+V 粘贴一张图片。"
        })
    }

    pub(super) fn start_home_vision_paste(&mut self) -> Res<()> {
        if !self.home_vision_active() || !self.home_vision_foreground()
            || unsafe { GetFocus() } != self.search
        {
            return Ok(());
        }
        if self.home_vision.read.is_some() || self.paste_busy || self.object_copy_busy
            || self.question_paste.is_some() || self.anywhere_paste_worker.is_some()
        {
            return Err("仍有剪贴板工作进行中，请稍后再试。".into());
        }
        self.require_home_vision()?;
        let sequence = host_clipboard::launcher_clipboard_sequence();
        if sequence == 0 { return Err("无法确认当前剪贴板。".into()); }
        let session = self.home_vision.draft.as_ref().ok_or("图片提问已关闭。")?.id;
        let request = self.home_vision.allocate()?;
        let revoked = Arc::new(AtomicBool::new(false));
        let read = Read {
            request, session, stamp: self.action_stamp(), focus: SEARCH_FOCUS.with(Cell::get),
            question: self.home_vision_edit_units().ok_or("问题超过可接收的范围。")?,
            range: self.search_selection(), revoked: revoked.clone(),
            until: std::time::Instant::now() + std::time::Duration::from_secs(8),
        };
        if unsafe { SetTimer(self.h, TIMER, 150, None) } == 0 { return Err("无法开始读取图片。".into()); }
        self.home_vision.read = Some(read);
        self.home_vision.enter = None;
        self.home_vision.pointer = None;
        self.rebuild_with_selection(RebuildSelection::Restore(None));
        let bridge = self.bridge.clone();
        if thread::Builder::new().name("qingdock-home-image".into()).spawn(move || {
            let value = if revoked.load(Ordering::Acquire) { None } else {
                let from = host_clipboard::read_home_vision_clipboard(sequence,
                    || !revoked.load(Ordering::Acquire));
                // Close the Clipboard before a decoder/encoder can run.
                match from.filter(|_| !revoked.load(Ordering::Acquire)) {
                    Some(host_clipboard::HomeVisionClipboard::Png(bytes)) => anywhere_wic::normalize_png(bytes).ok(),
                    Some(host_clipboard::HomeVisionClipboard::PlainDib(bytes)) => anywhere_wic::normalize_plain_dib(bytes).ok(),
                    None => None,
                }
            };
            bridge.send(Worker::HomeVisionPasted(request, value.filter(|_| !revoked.load(Ordering::Acquire))));
        }).is_err() {
            self.home_vision.read = None;
            unsafe { KillTimer(self.h, TIMER); }
            self.rebuild_with_selection(RebuildSelection::Restore(None));
            return Err("无法开始读取图片。".into());
        }
        self.status(READING);
        Ok(())
    }

    pub(super) fn revoke_home_vision_read(&self) {
        if let Some(read) = &self.home_vision.read { read.revoked.store(true, Ordering::Release); }
        unsafe { KillTimer(self.h, TIMER); }
    }

    pub(super) fn home_vision_question_changed(&mut self) {
        let owns = self.home_vision.read.as_ref().zip(self.home_vision.draft.as_ref())
            .is_some_and(|(read, draft)| read.session == draft.id && !read.revoked.load(Ordering::Acquire)
                && (read.stamp != self.action_stamp() || self.home_vision_edit_units().as_ref() != Some(&read.question)));
        if owns {
            self.revoke_home_vision_read();
            if self.home_feedback.borrow().as_str() == READING {
                self.status("问题已改变；已停止本次读取，保留原背景。");
            }
        }
    }

    pub(super) fn home_vision_paste_tick(&mut self) {
        let Some(read) = self.home_vision.read.as_ref() else { return; };
        if std::time::Instant::now() >= read.until {
            let owns = self.home_vision.draft.as_ref().is_some_and(|d| d.id == read.session);
            self.revoke_home_vision_read();
            if owns && self.home_feedback.borrow().as_str() == READING { self.status(EXPIRED); }
        }
    }

    pub(super) fn finish_home_vision_paste(&mut self, request: u64, outcome: Option<NormalizedPng>) {
        if self.home_vision.read.as_ref().map(|r| r.request) != Some(request) { return; }
        self.home_vision_paste_tick();
        let Some(read) = self.home_vision.read.take() else { return; };
        unsafe { KillTimer(self.h, TIMER); }
        let owns = self.home_vision.draft.as_ref().is_some_and(|d| d.id == read.session);
        if !owns { return; }
        self.rebuild_with_selection(RebuildSelection::Restore(None));
        if read.revoked.load(Ordering::Acquire) { return; }
        if !self.home_vision_foreground() || unsafe { GetFocus() } != self.search
            || self.action_stamp() != read.stamp || SEARCH_FOCUS.with(Cell::get) != read.focus
            || self.search_selection() != read.range || self.home_vision_edit_units().as_ref() != Some(&read.question)
            || self.require_home_vision().is_err()
        {
            if self.home_feedback.borrow().as_str() == READING { self.status("图片或提问状态已改变；保留原背景。"); }
            return;
        }
        let Some(image) = outcome else { self.status(BAD_IMAGE); return; };
        let size = image.metadata();
        self.home_vision.draft.as_mut().unwrap().image = Some((request, Arc::new(image)));
        INPUT_EPOCH.with(InputEpoch::invalidate);
        set(self.home_object_chip, &format!("图片 {}×{}", size.width(), size.height()));
        self.rebuild_with_selection(RebuildSelection::Restore(None));
        self.status("图片已保留在当前提问，没有发送。");
    }

    fn home_vision_body(&self) -> Option<String> {
        checked_question(&self.home_vision_edit_units()?)
    }

    pub(super) fn home_vision_rows(&self) -> Vec<(i32, Item)> {
        // Only bounded in-memory state. No clipboard, disk, credential or
        // network reads while typing/filtering, and no background selection.
        if !self.show_home_vision_menu() || self.home_vision.read.is_some()
            || !self.home_vision.draft.as_ref().is_some_and(|draft| draft.image.is_some())
            || self.home_vision_body().is_none()
        {
            return Vec::new();
        }
        self.settings.presets.iter().filter_map(|preset| {
            let target = self.settings.question_image_target(preset)?;
            let mode = preset.text_dispatch?.mode;
            let verb = if mode == core::TextDispatchMode::Direct { "直接发送图片" } else { "打开图片草稿" };
            let label = format!("{} [{}] · {verb}", consent_identity(&preset.name, 60), consent_identity(&preset.keyword, 26));
            Some((0, (label, Action::Vision(Box::new(VisionCandidate { preset: preset.clone(), target })))))
        }).take(40).collect()
    }

    fn capture_home_vision(&self, owner: HWND) -> Option<Activation> {
        if !self.home_vision_foreground() || self.items_view != Some(View::Home)
            || unsafe { GetFocus() != owner || owner != self.results.hwnd() || IsWindowVisible(owner) == 0 }
            || self.home_vision.read.is_some()
        {
            return None;
        }
        let row = usize::try_from(self.selected_row()).ok()?;
        let (_, Action::Vision(candidate)) = self.items.get(row)? else { return None; };
        let draft = self.home_vision.draft.as_ref()?;
        let (image, _) = draft.image.as_ref()?;
        Some(Activation {
            rows: HOME_RESULT_ROWS.with(Cell::get), row, candidate: candidate.as_ref().clone(),
            witness: DraftWitness { session: draft.id, image: *image, stamp: self.action_stamp(), question: self.home_vision_body()? },
        })
    }

    pub(super) fn home_vision_source(&self, claim: &Activation) -> Option<(String, Arc<NormalizedPng>)> {
        // The caller checks the foreground explicitly on both sides of an
        // intentional activation of the Anywhere frame. Here keep the exact
        // original Home data/rows/generation unchanged across that transfer.
        if self.quit || self.view != View::Home || self.items_view != Some(View::Home)
            || self.home_vision.read.is_some() || self.selection_read.is_some()
            || self.action_stamp() != claim.witness.stamp || HOME_RESULT_ROWS.with(Cell::get) != claim.rows
            || self.selected_row() != claim.row as isize || self.ime_blocks_focus(self.search)
            || has_pending_session_event_since(0)
            || EVENTS.with(|events| events.borrow().iter().any(|e| matches!(e, Event::Tray(_))))
            || !matches!(self.items.get(claim.row), Some((_, Action::Vision(now))) if now.as_ref() == &claim.candidate)
        {
            return None;
        }
        let draft = self.home_vision.draft.as_ref().filter(|d| d.id == claim.witness.session)?;
        let (id, png) = draft.image.as_ref()?;
        let question = self.home_vision_body()?;
        (*id == claim.witness.image && question == claim.witness.question).then(|| (question, png.clone()))
    }

    pub(super) fn home_vision_enter_message(&mut self, message: &MSG) -> bool {
        if !self.home_vision_active() || message.wParam != VK_RETURN as usize
            || !matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            || (message.hwnd != self.search && message.hwnd != self.results.hwnd())
        {
            return false;
        }
        if message.message == WM_KEYDOWN {
            if self.ime_blocks_focus(unsafe { GetFocus() }) { return false; }
            if message.lParam & (1 << 30) == 0 {
                self.home_vision.enter = if Self::text_preset_plain_modifiers() {
                    self.capture_home_vision(message.hwnd)
                } else { None };
                if message.hwnd == self.search { self.status("按 Tab 进入预设，明确选择后再按 Enter。"); }
            }
        } else if let Some(claim) = self.home_vision.enter.take() {
            if message.lParam & (3 << 30) == 3 << 30
                && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
                && Self::text_preset_plain_modifiers()
                && self.capture_home_vision(message.hwnd).as_ref() == Some(&claim)
            {
                if let Err(error) = self.open_home_vision_preset(claim) { self.status(&error); }
            }
        }
        true
    }

    pub(super) fn home_vision_pointer_release(&mut self, message: &MSG) -> Option<Activation> {
        let at = |app: &Self| {
            let claim = app.capture_home_vision(message.hwnd)?;
            let point = POINT { x: message.lParam as u16 as i16 as i32,
                y: (message.lParam >> 16) as u16 as i16 as i32 };
            let rect = app.results.visible_bounds(claim.row)?;
            (crate::result_layout::hit_item(message.hwnd, point) == Some(claim.row)
                && point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom)
                .then_some(claim)
        };
        match message.message {
            WM_LBUTTONDBLCLK => {
                self.home_vision.enter = None;
                self.home_vision.pointer = at(self);
                None
            }
            WM_LBUTTONUP => {
                let held = self.home_vision.pointer.take()?;
                let now = at(self)?;
                (held == now && Self::text_preset_plain_modifiers()).then_some(held)
            }
            WM_MOUSEMOVE if self.home_vision.pointer.is_some() => {
                if at(self).as_ref() != self.home_vision.pointer.as_ref() { self.home_vision.pointer = None; }
                None
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_KILLFOCUS
            | WM_CAPTURECHANGED | WM_CANCELMODE | WM_KEYDOWN | WM_SYSKEYDOWN => {
                self.home_vision.pointer = None;
                if message.message != WM_KEYDOWN || message.wParam != VK_RETURN as usize {
                    self.home_vision.enter = None;
                }
                None
            }
            _ => None,
        }
    }
}

impl App {
    pub(super) fn exercise_home_vision_carry(&mut self) -> bool {
        // Run inside the existing owned preset/profile smoke. The menu
        // observer selects a genuine native item without global input.
        const ORIGINAL: &str = "  >关键词 🦊 尾字  ";
        const RANGE: (u32, u32) = (2, 9);
        let jobs = self.next;
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        set(self.search, ORIGINAL);
        self.focus();
        send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
        self.dispatch_native_message(&wake);
        let mut rect = RECT::default();
        let ready = unsafe { GetFocus() == self.search && IsWindowVisible(self.more) != 0
            && GetWindowRect(self.more, &mut rect) != 0 }
            && self.home_vision_menu_seed().is_some() && self.search_selection() == RANGE;
        if !ready || unsafe { SetWindowSubclass(self.h, Some(menu_smoke_owner_proc), MENU_SMOKE_SUBCLASS, 0) } == 0 {
            Self::record_smoke(format_args!("home image carry: ready={ready} observer=false"));
            return false;
        }
        let x = (rect.left + rect.right) / 2;
        let y = (rect.top + rect.bottom) / 2;
        let point = (x as u16 as u32 | (y as u16 as u32) << 16) as isize;
        let menu = run_with_menu_smoke(self, "home-image-carry", MenuSmokeMode::SelectHomeLayout(OPEN_WITH_TEXT), |app| {
            send(app.h, WM_CONTEXTMENU, app.more as usize, point);
            app.dispatch_native_message(&wake);
        });
        let removed = unsafe { RemoveWindowSubclass(self.h, Some(menu_smoke_owner_proc), MENU_SMOKE_SUBCLASS) != 0 };
        let chosen = menu.menu_seen && menu.acted && !menu.watchdog && menu.trace.track_calls == 1
            && menu.trace.layout_enter == Some(OPEN_WITH_TEXT)
            && menu.trace.track_returned.is_some_and(|(_, id)| id == i32::from(OPEN_WITH_TEXT));
        let exact = self.home_vision_active() && self.home_vision_body().as_deref() == Some(ORIGINAL)
            && self.search_selection() == RANGE && unsafe { GetFocus() == self.search };
        let no_read = self.home_vision.draft.as_ref().is_some_and(|draft| draft.image.is_none())
            && self.home_vision.read.is_none() && !self.paste_busy;
        let mut restored = false;
        if self.home_vision_active() {
            set(self.search, "修改后的临时问题");
            self.dispatch_native_message(&wake);
            let edited = self.home_vision_body().as_deref() == Some("修改后的临时问题");
            self.dispatch_native_message(&MSG { hwnd: self.search, message: WM_KEYDOWN,
                wParam: usize::from(VK_ESCAPE), lParam: 1, ..wake });
            restored = edited && !self.home_vision_active() && self.view == View::Home
                && get_units(self.search) == ORIGINAL.encode_utf16().collect::<Vec<_>>()
                && self.search_selection() == RANGE && unsafe { GetFocus() == self.search };
        }
        let quiet = self.next == jobs && self.busy.is_none() && self.anywhere_question.is_none();
        Self::record_smoke(format_args!(
            "home image carry: chosen={chosen} exact_text_range={exact} no_read={no_read} restored={restored} no_request={quiet} observer_removed={removed}"
        ));
        chosen && exact && no_read && restored && quiet && removed
    }
}
