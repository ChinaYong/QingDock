//! Native consent for the local image candidate on an ordinary pasted Home
//! object. The descriptor and clipboard receipt grant no access by themselves.

use super::*;
use crate::offline_image::{self, ImageSummary};

pub(super) const OFFLINE_READING: &str = "正在离线读取图片；不会发送。";
const OFFLINE_CHANGED: &str = "主页图片、输入或所选动作已改变；没有采用旧结果。";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct OfflineImageKey {
    pub(super) raster: host_clipboard::PastedRaster,
    pub(super) field: usize,
    rows: u64,
    row: usize,
    metadata: crate::host_input::ImageMetadata,
}

impl OfflineImageKey {
    pub(super) fn matches_decoded_size(self, size: crate::host_input::ImageMetadata) -> bool {
        (size.width(), size.height()) == (self.metadata.width(), self.metadata.height())
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct OfflineImageActivation {
    key: OfflineImageKey,
    stamp: ActionStamp,
    units: Vec<u16>,
    range: (u32, u32),
}

#[derive(Default)]
pub(super) struct OfflineImageGesture {
    enter: Option<OfflineImageActivation>,
    pointer: Option<OfflineImageActivation>,
}

impl OfflineImageGesture {
    pub(super) fn clear(&mut self) {
        self.enter = None;
        self.pointer = None;
    }
}

impl App {
    pub(in crate::app) fn home_offline_image_row(&self, filter: &str) -> Option<(i32, Item)> {
        // Read only the in-memory native paste receipt during matching. An
        // unrelated copy later is detected only at explicit activation.
        self.pasted_raster()?;
        let label = offline_image::ACTION_LABEL;
        if !filter.is_empty() && !label.to_lowercase().contains(&filter.to_lowercase()) {
            return None;
        }
        Some((offline_image::ACTION_RANK, (label.into(), Action::OfflineHomeImage)))
    }

    pub(super) fn owns_home_offline_image(&self, key: OfflineImageKey) -> bool {
        self.pasted_raster() == Some(key.raster)
            && self.launcher_object.as_image() == Some(&key.metadata)
    }

    fn home_offline_image_key(&self, field: HWND) -> Option<OfflineImageKey> {
        if !self.home_vision_foreground() || self.items_view != Some(View::Home)
            || self.paste_busy || self.paste_target.is_some() || self.object_copy_busy
            || self.question_paste.is_some() || self.anywhere_paste_worker.is_some()
            || self.selection_read.is_some() || self.user_job_active()
            || field != self.results.hwnd() || unsafe { GetFocus() != field || IsWindowVisible(field) == 0 }
        {
            return None;
        }
        let row = usize::try_from(self.selected_row()).ok()?;
        if !matches!(self.items.get(row), Some((_, Action::OfflineHomeImage))) { return None; }
        Some(OfflineImageKey { raster: self.pasted_raster()?, field: field as usize,
            rows: HOME_RESULT_ROWS.with(Cell::get), row, metadata: *self.launcher_object.as_image()? })
    }

    fn capture_home_offline_image(&self, field: HWND) -> Option<OfflineImageActivation> {
        let key = self.home_offline_image_key(field)?;
        let units = self.home_vision_edit_units()?;
        let range = self.search_selection();
        if range.0 > range.1 || range.1 as usize > units.len() { return None; }
        Some(OfflineImageActivation { key, stamp: self.action_stamp(), units, range })
    }

    pub(super) fn offline_read_is_current(&self, read: &Read, key: OfflineImageKey) -> bool {
        self.home_offline_image_key(key.field as HWND) == Some(key)
            && self.action_stamp() == read.stamp && SEARCH_FOCUS.with(Cell::get) == read.focus
            && self.home_vision_edit_units().as_ref() == Some(&read.question)
            && self.search_selection() == read.range && key.raster.is_current()
    }

    pub(in crate::app) fn start_home_offline_image(&mut self, claim: OfflineImageActivation) -> Res<()> {
        if self.capture_home_offline_image(claim.key.field as HWND).as_ref() != Some(&claim) {
            return Err(OFFLINE_CHANGED.into());
        }
        if !claim.key.raster.is_current() { return Err(PASTED_CHANGED.into()); }
        if self.home_vision.read.is_some() {
            return Err("仍有图片读取进行中，请稍后再试。".into());
        }
        // No Anywhere provider, settings, credentials or upload decision here.
        self.queue_home_vision_read(ReadTarget::Offline(claim.key))
    }

    pub(in crate::app) fn home_offline_image_enter_message(&mut self, message: &MSG) -> bool {
        if self.view != View::Home || message.wParam != VK_RETURN as usize
            || !matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            || (message.hwnd != self.search && message.hwnd != self.results.hwnd())
            || !matches!(self.items.get(self.selected_row() as usize), Some((_, Action::OfflineHomeImage)))
        {
            return false;
        }
        if self.ime_blocks_focus(unsafe { GetFocus() }) {
            self.home_vision.offline.enter = None;
            return false;
        }
        if message.message == WM_KEYDOWN {
            if message.lParam & (1 << 30) == 0 {
                self.home_vision.offline.enter = if Self::text_preset_plain_modifiers() {
                    self.capture_home_offline_image(message.hwnd)
                } else { None };
                if message.hwnd == self.search { self.status("按 Tab 移到图片动作，再按 Enter。"); }
            }
        } else if let Some(claim) = self.home_vision.offline.enter.take() {
            if message.lParam & (3 << 30) == 3 << 30
                && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
                && Self::text_preset_plain_modifiers()
                && self.capture_home_offline_image(message.hwnd).as_ref() == Some(&claim)
            {
                if let Err(error) = self.start_home_offline_image(claim) { self.status(&error); }
            }
        }
        true
    }

    pub(in crate::app) fn home_offline_image_pointer_release(&mut self, message: &MSG) -> Option<OfflineImageActivation> {
        let at = |app: &Self| {
            let claim = app.capture_home_offline_image(message.hwnd)?;
            let point = POINT { x: message.lParam as u16 as i16 as i32,
                y: (message.lParam >> 16) as u16 as i16 as i32 };
            let rect = app.results.visible_bounds(claim.key.row)?;
            (crate::result_layout::hit_item(message.hwnd, point) == Some(claim.key.row)
                && point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom)
                .then_some(claim)
        };
        // Invalidate an in-flight local result on fresh input/focus changes
        // even if the user returns to the same native child before delivery.
        if matches!(message.message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_MBUTTONDOWN
            | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_KILLFOCUS | WM_CANCELMODE | WM_KEYDOWN | WM_SYSKEYDOWN
            | WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION)
        {
            self.revoke_offline_home_image_read();
        }
        match message.message {
            WM_LBUTTONDBLCLK => {
                self.home_vision.offline.enter = None;
                self.home_vision.offline.pointer = at(self);
                None
            }
            WM_LBUTTONUP => {
                let held = self.home_vision.offline.pointer.take()?;
                let now = at(self)?;
                (held == now && Self::text_preset_plain_modifiers()).then_some(held)
            }
            WM_MOUSEMOVE if self.home_vision.offline.pointer.is_some() => {
                if at(self).as_ref() != self.home_vision.offline.pointer.as_ref() {
                    self.home_vision.offline.pointer = None;
                }
                None
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL
            | WM_KILLFOCUS | WM_CAPTURECHANGED | WM_CANCELMODE | WM_SYSKEYDOWN
            | WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION => {
                self.home_vision.offline.clear();
                None
            }
            WM_KEYDOWN => {
                self.home_vision.offline.pointer = None;
                if message.wParam != VK_RETURN as usize { self.home_vision.offline.enter = None; }
                None
            }
            _ => None,
        }
    }

    fn revoke_offline_home_image_read(&self) {
        if self.home_vision.read.as_ref().is_some_and(|r| matches!(r.target, ReadTarget::Offline(_))) {
            self.revoke_home_vision_read();
            if self.home_feedback.borrow().as_str() == OFFLINE_READING { self.status(HOME_OBJECT_READY); }
        }
    }

    pub(in crate::app) fn finish_home_offline_image(&mut self, request: u64, outcome: Option<ImageSummary>)
        -> Option<ImageSummary>
    {
        let read = self.home_vision.read.as_ref().filter(|read| read.request == request)?;
        let ReadTarget::Offline(key) = read.target else { return None; };
        let current = !read.revoked.load(Ordering::Acquire)
            && std::time::Instant::now() < read.until && self.offline_read_is_current(read, key);
        let revoked = read.revoked.load(Ordering::Acquire);
        let read_until = read.until;
        self.home_vision.read = None;
        unsafe { KillTimer(self.h, TIMER); }
        if !current || !self.owns_home_offline_image(key) {
            if !revoked && self.owns_home_offline_image(key)
                && self.home_feedback.borrow().as_str() == OFFLINE_READING
            {
                self.status(if std::time::Instant::now() >= read_until { "离线图片读取超时；已保留原图。" }
                    else if !key.raster.is_current() { PASTED_CHANGED } else { OFFLINE_CHANGED });
            }
            return None;
        }
        if outcome.is_none() { self.status("无法离线检查该图片。请重新粘贴 PNG 或普通位图。"); }
        outcome
    }
}
