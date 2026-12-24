//! Deliberate one-file actions from an attested Explorer Super Panel.
//! Typed keyboard file actions use a one-shot native return to the passive reader.
//! UTF-8, PNG and JPEG grants are independent; other input paths never read a file.

use super::*;
use crate::{
    anywhere_file_text::{self, FileContentRule, Format, Profile},
    anywhere_question::{Document, DocumentId, VisionSource},
    anywhere_wic::LocalCopyFormat,
    explorer_selection::{self, ExplorerReadSource, FileAttachment, FileReadKind},
};
use std::time::Instant;
use windows_sys::Win32::System::SystemInformation::GetTickCount;

pub(super) const TIMER: usize = 32;
const STALE: &str = "原文件选区、动作或窗口已改变，未打开草稿。";
const KEYBOARD_RETURN_FAILED: &str =
    "无法返回原资源管理器选区。未读取文件；请用快捷键重新打开面板。";
const KEYBOARD_RETURN_WINDOW: std::time::Duration = std::time::Duration::from_millis(350);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct KeyboardSource {
    origin: PickOrigin,
    focus: usize,
    view: usize,
}

impl KeyboardSource {
    pub(super) fn from_capture(
        origin: PickOrigin,
        focus: usize,
        view: usize,
        input: &HostInput,
        kinds: &[ShellItemKind],
    ) -> Option<Self> {
        if !Self::accepts_capture(input, kinds) {
            return None;
        }
        let source = Self {
            origin,
            focus,
            view,
        };
        let root = origin.target()?;
        (unsafe { GetForegroundWindow() } == root
            && capture_focus_matches(root, focus)
            && source.native_view_is_current(root))
        .then_some(source)
    }

    fn accepts_capture(input: &HostInput, kinds: &[ShellItemKind]) -> bool {
        // Both discovery paths are lexical; the read worker is the only
        // code allowed to validate/open the original file after a gesture.
        anywhere_file_text::candidate(input, kinds).is_some()
            || panel_image_kind(input, kinds, true).is_some()
            || App::offline_image_choice(input, kinds).is_some()
    }

    fn native_view_is_current(self, root: HWND) -> bool {
        let (view, focus) = (self.view as HWND, self.focus as HWND);
        if view.is_null()
            || focus.is_null()
            || view == root
            || !explorer_selection::is_file_explorer(root)
        {
            return false;
        }
        unsafe {
            let mut process = 0;
            GetWindowThreadProcessId(view, &mut process) != 0
                && process == self.origin.process
                && IsWindowVisible(view) != 0
                && GetAncestor(view, GA_ROOT) == root
                && (focus == view || IsChild(view, focus) != 0)
        }
    }
}

#[derive(PartialEq, Eq)]
struct KeyboardPress {
    source: KeyboardSource,
    row: RowKey,
    field: usize,
    stamp: ActionStamp,
    candidate: Candidate,
    path: PathBuf,
}

struct KeyboardReturn {
    press: KeyboardPress,
    authorized_at: Instant,
    loss_seen: bool,
}

fn keyboard_return_has_single_loss(before: ActionStamp, now: ActionStamp) -> bool {
    now.catalog == before.catalog && now.input == before.input.wrapping_add(1)
}

fn keyboard_return_accepts_loss(
    source_thread: u32,
    lost_to: u32,
    seen: bool,
    before: ActionStamp,
    now: ActionStamp,
) -> bool {
    source_thread == lost_to && !seen && keyboard_return_has_single_loss(before, now)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ImageFile {
    Png,
    Jpeg,
}

impl ImageFile {
    fn source(self, direct: bool) -> VisionSource {
        match (self, direct) {
            (Self::Png, false) => VisionSource::SuperPanelPng,
            (Self::Png, true) => VisionSource::SuperPanelPngDirect,
            (Self::Jpeg, false) => VisionSource::SuperPanelJpeg,
            (Self::Jpeg, true) => VisionSource::SuperPanelJpegDirect,
        }
    }

    fn label(self, direct: bool) -> &'static str {
        match (self, direct) {
            (Self::Png, false) => "PNG 图片草稿",
            (Self::Png, true) => "直发 PNG 图片 · 先确认",
            (Self::Jpeg, false) => "JPEG 图片草稿",
            (Self::Jpeg, true) => "直发 JPEG 图片 · 先确认",
        }
    }
}

fn panel_image_kind(
    input: &HostInput,
    kinds: &[ShellItemKind],
    keyboard: bool,
) -> Option<ImageFile> {
    if explorer_selection::png_file_candidate(input, kinds).is_some() {
        Some(ImageFile::Png)
    } else if (core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY
        || !keyboard && core::EXPLORER_DIRECT_JPEG_PREVIEW_READY)
        && explorer_selection::jpeg_file_candidate(input, kinds).is_some()
    {
        Some(ImageFile::Jpeg)
    } else {
        None
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Candidate {
    LocalImageCopy(LocalCopyFormat),
    OfflineImageInspect {
        action_id: &'static str,
        kind: ImageFile,
    },
    Text {
        profile: Profile,
        format: Format,
    },
    OfflineTextPreview {
        action_id: &'static str,
    },
    Vision {
        kind: ImageFile,
        preset: core::Preset,
        target: core::VisionTarget,
        direct: bool,
        allow_downsample: bool,
    },
}

impl Candidate {
    fn read_kind(&self) -> FileReadKind {
        match self {
            Self::LocalImageCopy(format) => FileReadKind::local_image_copy(*format),
            Self::OfflineImageInspect {
                kind: ImageFile::Png,
                ..
            } => FileReadKind::Png,
            Self::OfflineImageInspect {
                kind: ImageFile::Jpeg,
                ..
            } => FileReadKind::Jpeg {
                allow_downsample: false,
                allow_progressive: false,
            },
            Self::Text { .. } => FileReadKind::Utf8Text,
            Self::OfflineTextPreview { .. } => FileReadKind::OfflineUtf8Text,
            Self::Vision {
                kind: ImageFile::Png,
                ..
            } => FileReadKind::Png,
            Self::Vision {
                kind: ImageFile::Jpeg,
                preset,
                direct,
                allow_downsample,
                ..
            } => FileReadKind::Jpeg {
                allow_downsample: *allow_downsample,
                allow_progressive: ImageFile::Jpeg
                    .source(*direct)
                    .permits_progressive_jpeg(preset),
            },
        }
    }

    fn is_direct(&self) -> bool {
        match self {
            Self::LocalImageCopy(_)
            | Self::OfflineImageInspect { .. }
            | Self::OfflineTextPreview { .. } => false,
            Self::Text { profile, .. } => !profile.is_compose(),
            Self::Vision { direct, .. } => *direct,
        }
    }

    /// Existing Anywhere file rows retain their Compose-only admission.
    fn is_keyboard_compose(&self) -> bool {
        match self {
            Self::Text { profile, .. } => profile.is_compose(),
            Self::Vision {
                kind,
                direct: false,
                ..
            } => kind.source(false).enabled_in_preview(),
            Self::Vision { direct: true, .. }
            | Self::LocalImageCopy(_)
            | Self::OfflineImageInspect { .. }
            | Self::OfflineTextPreview { .. } => false,
        }
    }

    /// Explicit keyboard allow-list; a new non-Direct action is not
    /// automatically safe to run under an Explorer return receipt.
    fn accepts_keyboard_file(&self) -> bool {
        match self {
            Self::OfflineTextPreview { action_id } => {
                *action_id == anywhere_file_text::OFFLINE_PREVIEW_ACTION_ID
            }
            Self::OfflineImageInspect { action_id, .. } => {
                *action_id == crate::offline_image::ACTION_ID
            }
            Self::Text { .. } | Self::Vision { .. } => self.is_keyboard_compose(),
            Self::LocalImageCopy(_) => false,
        }
    }

    fn opens_anywhere_question(&self) -> bool {
        matches!(self, Self::Text { .. } | Self::Vision { .. })
    }

    fn checked(&self, app: &App) -> Res<()> {
        match self {
            Self::LocalImageCopy(_) => Ok(()),
            Self::OfflineImageInspect { action_id, .. } => (*action_id
                == crate::offline_image::ACTION_ID)
                .then_some(())
                .ok_or_else(|| STALE.into()),
            Self::OfflineTextPreview { action_id } => (*action_id
                == anywhere_file_text::OFFLINE_PREVIEW_ACTION_ID)
                .then_some(())
                .ok_or_else(|| STALE.into()),
            Self::Text { profile, .. } => {
                if !profile.is_compose() && !core::EXPLORER_DIRECT_FILE_PREVIEW_READY {
                    return Err("当前版本未启用 TXT/MD 直发。".into());
                }
                app.checked_file_body_profile(profile).map(|_| ())
            }
            Self::Vision {
                kind,
                preset,
                target,
                direct,
                allow_downsample,
            } => {
                let source = kind.source(*direct);
                anywhere_integration::attachment_destination(target.provider())?;
                // checked_vision_configuration binds the complete preset in
                // memory and on disk. It includes this separately saved grant.
                app.checked_vision_configuration(preset, target, source)?;
                if *allow_downsample
                    != (core::EXPLORER_LARGE_JPEG_PREVIEW_READY
                        && source.permits_jpeg_downsample(preset))
                {
                    return Err(STALE.into());
                }
                Ok(())
            }
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    // A canceled binding cannot release the OS worker's single-flight lease.
    worker: Option<u64>,
    pending: Option<Claim>,
    keyboard: Option<KeyboardSource>,
    keyboard_press: Option<KeyboardPress>,
    keyboard_return: Option<KeyboardReturn>,
}

struct Claim {
    row: RowKey,
    stamp: ActionStamp,
    candidate: Candidate,
    original: HostInput,
    origin: PickOrigin,
    focus: usize,
    authorized_at: Instant,
    independent_press_from: u32,
    cancel: Arc<AtomicBool>,
}

impl App {
    pub(super) fn set_keyboard_file_source(&mut self, source: Option<KeyboardSource>) {
        self.pick_file_body.keyboard = source;
    }

    pub(super) fn clear_keyboard_file_source(&mut self) {
        self.pick_file_body.keyboard = None;
        self.clear_keyboard_file_press();
        if self.pick_file_body.keyboard_return.take().is_some() {
            unsafe {
                KillTimer(self.h, TIMER);
            }
        }
    }

    pub(super) fn clear_keyboard_file_press(&mut self) {
        self.pick_file_body.keyboard_press = None;
    }

    fn keyboard_file_path(&self) -> Option<&Path> {
        if self.pick_selection_item_kinds() != [ShellItemKind::File] {
            return None;
        }
        let [path] = self.pick_selection_object().as_files()? else {
            return None;
        };
        Some(path.as_path())
    }

    fn keyboard_file_row_is_current(&self, press: &KeyboardPress) -> bool {
        !self.quit
            && self.view == View::Pick
            && self.items_view == Some(View::Pick)
            && press.candidate.accepts_keyboard_file()
            && self.pick_file_body.keyboard == Some(press.source)
            && self.pick_origin == Some(press.source.origin)
            && self.pick_session() == press.row.session
            && self.items_pick_session == Some(press.row.session)
            && self.pick_generation == press.row.generation
            && self.pick_retry_focus.is_none()
            && self.selection_read.is_none()
            && self.pick_selection_error().is_none()
            && self.pick_selection_text().is_empty()
            && self.selected_row() == press.row.index as isize
            && self
                .pick_grid
                .as_ref()
                .is_none_or(|grid| grid.selected(press.row.index))
            && self
                .keyboard_file_path()
                .is_some_and(|path| path.as_os_str() == press.path.as_os_str())
            && unsafe { IsWindowVisible(self.h) != 0 }
            && !self.user_job_active()
            && self.anywhere_paste.is_none()
            && self.pick_file_body.worker.is_none()
            && (!press.candidate.opens_anywhere_question()
                || self
                    .anywhere_question
                    .as_ref()
                    .is_none_or(|w| w.document().is_none()))
            && !has_pending_pick_change(&self.hotkeys)
            && !has_pending_session_event_since(0)
            && matches!(self.items.get(press.row.index), Some((_, Action::FileBody(now))) if now.as_ref() == &press.candidate)
            && press
                .source
                .origin
                .target()
                .is_some_and(|root| press.source.native_view_is_current(root))
    }

    fn keyboard_file_press(&self, hwnd: HWND) -> Option<KeyboardPress> {
        let source = self.pick_file_body.keyboard?;
        if self.pick_is_passive()
            || self.pick_file_body.keyboard_return.is_some()
            || hwnd != self.active_results()
            || unsafe {
                GetForegroundWindow() != self.h || GetFocus() != hwnd || IsWindowVisible(hwnd) == 0
            }
            || self.ime_blocks_focus(hwnd)
            || !Self::text_preset_plain_modifiers()
        {
            return None;
        }
        let index = usize::try_from(self.selected_row()).ok()?;
        let (_, Action::FileBody(action)) = self.items.get(index)? else {
            return None;
        };
        if !action.accepts_keyboard_file() {
            return None;
        }
        let mut client = RECT::default();
        let rect = self.row_bounds(index)?;
        if unsafe { GetClientRect(hwnd, &mut client) } == 0
            || rect.bottom <= client.top
            || rect.top >= client.bottom
            || rect.right <= client.left
            || rect.left >= client.right
        {
            return None;
        }
        let press = KeyboardPress {
            source,
            row: RowKey {
                session: self.pick_session(),
                generation: self.pick_generation,
                index,
            },
            field: hwnd as usize,
            stamp: self.action_stamp(),
            candidate: action.as_ref().clone(),
            path: self.keyboard_file_path()?.to_owned(),
        };
        self.keyboard_file_row_is_current(&press).then_some(press)
    }

    pub(super) fn keyboard_file_enter(&mut self, message: &MSG) -> bool {
        if message.wParam != usize::from(VK_RETURN) {
            return false;
        }
        if message.message == WM_KEYDOWN {
            if self.view != View::Pick
                || self.pick_file_body.keyboard.is_none()
                || self.pick_is_passive()
                || message.hwnd != self.active_results()
                || !matches!(
                    self.items.get(self.selected_row() as usize),
                    Some((_, Action::FileBody(_)))
                )
                || self.ime_blocks_focus(message.hwnd)
            {
                return false;
            }
            if message.lParam & (1 << 30) == 0 {
                self.pick_file_body.keyboard_press = self.keyboard_file_press(message.hwnd);
            }
            return true; // A repeat never arms or launches the reader.
        }
        if !matches!(message.message, WM_KEYUP | WM_SYSKEYUP) {
            return false;
        }
        let Some(press) = self.pick_file_body.keyboard_press.take() else {
            return false;
        };
        if message.message == WM_KEYUP
            && message.lParam & (3 << 30) == (3 << 30)
            && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
            && self.keyboard_file_press(message.hwnd).as_ref() == Some(&press)
        {
            if let Err(error) = self.begin_keyboard_file_return(press) {
                self.status(&error);
            }
        }
        true
    }

    pub(super) fn observe_keyboard_file_input(&mut self, message: &MSG) {
        let pointer_or_focus = matches!(
            message.message,
            WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
                | WM_KILLFOCUS
                | WM_CANCELMODE
                | WM_IME_STARTCOMPOSITION
                | WM_IME_COMPOSITION
        );
        let other_key = matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN)
            && message.wParam != usize::from(VK_RETURN);
        if pointer_or_focus || other_key {
            self.clear_keyboard_file_press();
        }
        if self.pick_file_body.keyboard_return.is_some()
            && (pointer_or_focus
                || other_key
                || matches!(
                    message.message,
                    WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
                ))
        {
            self.fail_keyboard_file_return();
        }
    }

    fn begin_keyboard_file_return(&mut self, press: KeyboardPress) -> Res<()> {
        press.candidate.checked(self)?;
        if self.keyboard_file_press(press.field as HWND).as_ref() != Some(&press) {
            return Err(STALE.into());
        }
        let root = press.source.origin.target().ok_or(STALE)?;
        let when = Instant::now();
        if unsafe { SetTimer(self.h, TIMER, 30, None) } == 0 {
            return Err(KEYBOARD_RETURN_FAILED.into());
        }
        // As with the passive menu, request normal Windows activation once.
        // Never set Explorer's child focus, reopen it, retry, or suppress its events.
        self.set_pick_passive(true);
        self.pick_source_focus = Some(press.source.focus);
        self.watch_unfocused_pick(root);
        self.pick_file_body.keyboard_return = Some(KeyboardReturn {
            press,
            authorized_at: when,
            loss_seen: false,
        });
        if unsafe { GetForegroundWindow() != self.h || SetForegroundWindow(root) == 0 } {
            self.fail_keyboard_file_return();
        }
        Ok(())
    }

    pub(super) fn note_keyboard_file_foreground(&mut self, thread: u32) {
        let now = self.action_stamp();
        let Some(returning) = &mut self.pick_file_body.keyboard_return else {
            return;
        };
        let origin = returning.press.source.origin;
        if !keyboard_return_accepts_loss(
            origin.thread,
            thread,
            returning.loss_seen,
            returning.press.stamp,
            now,
        ) {
            self.fail_keyboard_file_return();
            return;
        }
        returning.loss_seen = true;
        if let Some(root) = origin
            .target()
            .filter(|&root| unsafe { GetForegroundWindow() } == root)
        {
            if self.panel_fallback_source != origin.window {
                self.watch_unfocused_pick(root);
            }
        }
    }

    fn fail_keyboard_file_return(&mut self) {
        let Some(returning) = self.pick_file_body.keyboard_return.take() else {
            return;
        };
        unsafe {
            KillTimer(self.h, TIMER);
        }
        if self.view == View::Pick && self.pick_session() == returning.press.row.session {
            if unsafe { GetForegroundWindow() } == self.h {
                self.stop_pick_watch();
                self.set_pick_passive(false);
                self.pick_source_focus = None;
            }
            self.status(KEYBOARD_RETURN_FAILED);
        }
    }

    pub(super) fn finish_keyboard_file_return(&mut self) {
        let Some(returning) = &self.pick_file_body.keyboard_return else {
            return;
        };
        let press = &returning.press;
        let now = self.action_stamp();
        if returning.authorized_at.elapsed() >= KEYBOARD_RETURN_WINDOW
            || !self.keyboard_file_row_is_current(press)
            || (now != press.stamp && !keyboard_return_has_single_loss(press.stamp, now))
        {
            self.fail_keyboard_file_return();
            return;
        }
        if !returning.loss_seen
            || !keyboard_return_has_single_loss(press.stamp, now)
            || self.passive_explorer_file_source()
                != Some((press.source.origin, press.source.focus))
        {
            // Focus may not be restored before the activation call returns.
            // The bounded timer drives only attestation, never a second activation.
            return;
        }
        // Layout can invalidate the displayed row without changing ActionStamp.
        // A new row generation must never inherit the original Enter receipt.
        let row = press.row;
        let source = press.source;
        let authorized_at = returning.authorized_at;
        self.pick_file_body.keyboard_return = None;
        unsafe {
            KillTimer(self.h, TIMER);
        }
        if let Some(root) = source.origin.target() {
            if self.panel_fallback_source != source.origin.window {
                self.watch_unfocused_pick(root);
            }
            if let Err(error) = self.start_pick_file_body_inner(row, Some((source, authorized_at)))
            {
                self.status(&error);
            }
        }
    }

    fn passive_explorer_file_source(&self) -> Option<(PickOrigin, usize)> {
        let origin = self.pick_origin?;
        let focus = self.pick_source_focus.filter(|&focus| focus != 0)?;
        let root = origin.target()?;
        (self.view == View::Pick
            && self.pick_is_passive()
            && self.pick_retry_focus.is_none()
            && self.pick_selection_error().is_none()
            && self.selection_read.is_none()
            && self.pick_selection_text().is_empty()
            && unsafe { GetForegroundWindow() == root }
            && explorer_selection::is_file_explorer(root)
            && capture_focus_matches(root, focus))
        .then_some((origin, focus))
    }

    pub(super) fn pick_local_image_row(&self, input: &HostInput) -> Option<(i32, Item)> {
        if self.pick_file_body.keyboard.is_some() || self.passive_explorer_file_source().is_none() {
            return None;
        }
        let (label, format) =
            Self::local_image_copy_choice(input, self.pick_selection_item_kinds())?;
        Some((
            90,
            (
                label.into(),
                Action::FileBody(Box::new(Candidate::LocalImageCopy(format))),
            ),
        ))
    }

    fn local_image_copy_choice(
        input: &HostInput,
        kinds: &[ShellItemKind],
    ) -> Option<(&'static str, LocalCopyFormat)> {
        let format = if explorer_selection::png_file_candidate(input, kinds).is_some() {
            LocalCopyFormat::Png
        } else if explorer_selection::jpeg_file_candidate(input, kinds).is_some() {
            LocalCopyFormat::Jpeg
        } else {
            return None;
        };
        Some((format.action_label(), format))
    }

    fn offline_file_surface(&self) -> Option<bool> {
        if let Some(source) = self.pick_file_body.keyboard {
            let root = source.origin.target()?;
            // The launcher is foreground while choosing an active Pick row;
            // do not take focus or resolve the file again just to show it.
            (self.pick_origin == Some(source.origin) && source.native_view_is_current(root))
                .then_some(true)
        } else {
            self.passive_explorer_file_source().map(|_| false)
        }
    }

    fn offline_file_row(
        rank: i32,
        label: &str,
        candidate: Candidate,
        keyboard: bool,
    ) -> Option<(i32, Item)> {
        if keyboard && !candidate.accepts_keyboard_file() {
            return None;
        }
        let title = if keyboard {
            format!("{label} · Enter")
        } else {
            label.into()
        };
        Some((rank, (title, Action::FileBody(Box::new(candidate)))))
    }

    pub(super) fn pick_offline_image_row(&self, input: &HostInput) -> Option<(i32, Item)> {
        let candidate = Self::offline_image_choice(input, self.pick_selection_item_kinds())?;
        let keyboard = self.offline_file_surface()?;
        Self::offline_file_row(
            crate::offline_image::ACTION_RANK,
            crate::offline_image::ACTION_LABEL,
            candidate,
            keyboard,
        )
    }

    fn offline_image_choice(input: &HostInput, kinds: &[ShellItemKind]) -> Option<Candidate> {
        // A captured Shell File and a literal local-looking suffix only
        // decide whether to offer the explicit action. No path is opened here.
        if explorer_selection::png_file_candidate(input, kinds).is_some() {
            Some(Candidate::OfflineImageInspect {
                action_id: crate::offline_image::ACTION_ID,
                kind: ImageFile::Png,
            })
        } else if explorer_selection::jpeg_file_candidate(input, kinds).is_some() {
            Some(Candidate::OfflineImageInspect {
                action_id: crate::offline_image::ACTION_ID,
                kind: ImageFile::Jpeg,
            })
        } else {
            None
        }
    }

    pub(super) fn pick_offline_text_row(&self, input: &HostInput) -> Option<(i32, Item)> {
        let candidate = Self::offline_text_choice(input, self.pick_selection_item_kinds())?;
        let keyboard = self.offline_file_surface()?;
        Self::offline_file_row(
            anywhere_file_text::OFFLINE_PREVIEW_ACTION_RANK,
            anywhere_file_text::OFFLINE_PREVIEW_ACTION_LABEL,
            candidate,
            keyboard,
        )
    }

    fn offline_text_choice(input: &HostInput, kinds: &[ShellItemKind]) -> Option<Candidate> {
        anywhere_file_text::candidate(input, kinds)?;
        Some(Candidate::OfflineTextPreview {
            action_id: anywhere_file_text::OFFLINE_PREVIEW_ACTION_ID,
        })
    }

    pub(super) fn pick_file_body_rows(&self, input: &HostInput) -> Vec<(i32, Item)> {
        // Rules use only the already captured Shell kind and lexical suffix.
        // No model config on disk, stat, open, thumbnail, or clipboard here.
        let keyboard = self.pick_file_body.keyboard.is_some();
        let valid_source = if let Some(source) = self.pick_file_body.keyboard {
            self.pick_origin == Some(source.origin) && self.registry.enabled(plugins::ANYWHERE)
        } else {
            self.passive_explorer_file_source().is_some()
        };
        if !valid_source
            || !self
                .registry
                .plugin_visible(plugins::ANYWHERE, Surface::Selection)
        {
            return Vec::new();
        }
        Self::file_body_rows_for_source(
            &self.settings,
            input,
            self.pick_selection_item_kinds(),
            keyboard,
        )
    }

    fn file_body_rows_for_source(
        settings: &Settings,
        input: &HostInput,
        kinds: &[ShellItemKind],
        keyboard: bool,
    ) -> Vec<(i32, Item)> {
        let file = anywhere_file_text::candidate(input, kinds);
        let image = panel_image_kind(input, kinds, keyboard);
        if file.is_none() && image.is_none() {
            return Vec::new();
        }
        let mut rows: Vec<_> = settings
            .presets
            .iter()
            .filter_map(|preset| {
                let (scope, candidate) = if let Some(file) = &file {
                    let provider =
                        settings
                            .super_panel_file_body_provider(preset)
                            .or_else(|| {
                                (!keyboard && core::EXPLORER_DIRECT_FILE_PREVIEW_READY)
                                    .then(|| settings.super_panel_direct_file_provider(preset))
                                    .flatten()
                            })?;
                    let profile =
                        Profile::checked(FileContentRule::SingleUtf8Text, preset, &provider)?;
                    let scope = if profile.is_compose() {
                        anywhere_integration::attachment_destination(profile.provider()).ok()?;
                        "文件正文草稿"
                    } else {
                        anywhere_integration::validate_direct_file_identity(
                            preset,
                            profile.provider(),
                        )
                        .ok()?;
                        "直发文件正文 · 先确认"
                    };
                    (
                        scope,
                        Candidate::Text {
                            profile,
                            format: file.format(),
                        },
                    )
                } else {
                    let kind = image?;
                    let (target, direct) = [false, true].into_iter().find_map(|direct| {
                        let source = kind.source(direct);
                        if (keyboard && direct) || !source.enabled_in_preview() {
                            return None;
                        }
                        Some((source.configured_target(settings, preset)?, direct))
                    })?;
                    if direct {
                        anywhere_integration::validate_direct_file_identity(
                            preset,
                            target.provider(),
                        )
                        .ok()?;
                    } else {
                        anywhere_integration::attachment_destination(target.provider()).ok()?;
                    }
                    let allow_downsample = core::EXPLORER_LARGE_JPEG_PREVIEW_READY
                        && kind.source(direct).permits_jpeg_downsample(preset);
                    (
                        kind.label(direct),
                        Candidate::Vision {
                            kind,
                            preset: preset.clone(),
                            target,
                            direct,
                            allow_downsample,
                        },
                    )
                };
                if keyboard && !candidate.is_keyboard_compose() {
                    return None;
                }
                let enter = if keyboard { " · Enter" } else { "" };
                let title = format!(
                    "{scope}{enter} · {} [{}]",
                    consent_identity(&preset.name, 80),
                    consent_identity(&preset.keyword, 36)
                );
                Some((title, candidate))
            })
            .collect();
        let mut counts = std::collections::BTreeMap::new();
        for (label, _) in &rows {
            *counts.entry(label.to_lowercase()).or_insert(0usize) += 1;
        }
        rows.retain(|(label, _)| counts.get(&label.to_lowercase()) == Some(&1));
        rows.into_iter()
            .map(|(title, candidate)| (85, (title, Action::FileBody(Box::new(candidate)))))
            .collect()
    }

    fn file_body_claim_is_current(&self, claim: &Claim, stay_in_explorer: bool) -> bool {
        self.file_body_snapshot_is_current(claim)
            && self.pick_is_passive()
            && (!stay_in_explorer
                || (self.panel_fallback_source == claim.origin.window
                    && self.passive_explorer_file_source() == Some((claim.origin, claim.focus))))
    }

    fn file_body_snapshot_is_current(&self, claim: &Claim) -> bool {
        let raw_selected = self.pick_selection_object().as_files().and_then(|paths| {
            let [path] = paths else {
                return None;
            };
            Some(path.as_os_str())
        });
        let raw_original = claim.original.as_files().and_then(|paths| {
            let [path] = paths else {
                return None;
            };
            Some(path.as_os_str())
        });
        !self.quit
            && self.view == View::Pick
            && self.items_view == Some(View::Pick)
            && self.items_pick_session == Some(claim.row.session)
            && self.pick_session() == claim.row.session
            && self.pick_generation == claim.row.generation
            && self.action_stamp() == claim.stamp
            && self.selected_row() == claim.row.index as isize
            && self
                .pick_grid
                .as_ref()
                .is_none_or(|grid| grid.selected(claim.row.index))
            && unsafe { IsWindowVisible(self.h) != 0 }
            && self.pick_origin == Some(claim.origin)
            && claim.origin.target().is_some()
            && self.pick_source_focus == Some(claim.focus)
            && self.pick_retry_focus.is_none()
            && self.pick_selection_error().is_none()
            && self.selection_read.is_none()
            && self.pick_selection_text().is_empty()
            && self.pick_selection_item_kinds() == [ShellItemKind::File]
            && raw_original.is_some()
            && raw_selected == raw_original
            && !self.user_job_active()
            && self.anywhere_paste.is_none()
            && !has_pending_pick_change(&self.hotkeys)
            && !has_pending_session_event_since(0)
            && matches!(self.items.get(claim.row.index), Some((_, Action::FileBody(active))) if active.as_ref() == &claim.candidate)
            && !claim.cancel.load(Ordering::Acquire)
            && claim.authorized_at.elapsed() < claim.candidate.read_kind().window()
    }

    /// Native same-row mouse release only, never generic DO. A keyboard
    /// capture gets its own Enter/release and real Explorer return receipt.
    pub(super) fn start_pick_file_body(&mut self, row: RowKey) -> Res<bool> {
        self.start_pick_file_body_inner(row, None)
    }

    fn start_pick_file_body_inner(
        &mut self,
        row: RowKey,
        keyboard: Option<(KeyboardSource, Instant)>,
    ) -> Res<bool> {
        let Some((_, Action::FileBody(candidate))) = self.items.get(row.index) else {
            return Ok(false);
        };
        let source = keyboard.map(|(source, _)| source);
        if self.pick_file_body.keyboard != source {
            return Err("请选中文件操作后按 Enter。".into());
        }
        let (origin, focus) = self.passive_explorer_file_source().ok_or(STALE)?;
        if let Some(source) = source {
            if (origin, focus) != (source.origin, source.focus)
                || !candidate.accepts_keyboard_file()
            {
                return Err(STALE.into());
            }
        }
        if self.pick_file_body.worker.is_some() {
            if self
                .pick_file_body
                .pending
                .as_ref()
                .is_some_and(|claim| claim.row == row)
            {
                return Ok(true);
            }
            return Err("上次文件读取尚未结束，请稍后再试。".into());
        }
        if candidate.opens_anywhere_question()
            && self
                .anywhere_question
                .as_ref()
                .is_some_and(|w| w.document().is_some())
        {
            return Err("AI Anywhere 已有提问；没有读取文件或替换原草稿。".into());
        }
        let claim = Claim {
            row,
            stamp: self.action_stamp(),
            candidate: candidate.as_ref().clone(),
            original: self.pick_selection_object().clone(),
            origin,
            focus,
            authorized_at: keyboard.map_or_else(Instant::now, |(_, when)| when),
            independent_press_from: unsafe {
                GetTickCount().wrapping_add(GetDoubleClickTime().saturating_add(64))
            },
            cancel: Arc::new(AtomicBool::new(false)),
        };
        if claim.candidate.is_direct() && !Self::text_preset_plain_modifiers() {
            return Err(STALE.into());
        }
        if !self.file_body_claim_is_current(&claim, true) {
            return Err(STALE.into());
        }
        claim.candidate.checked(self)?;
        if !self.file_body_claim_is_current(&claim, true) {
            return Err(STALE.into());
        }

        let id = self
            .pick_file_body
            .serial
            .checked_add(1)
            .ok_or("文件读取编号已用尽。")?;
        self.pick_file_body.serial = id;
        let abort = claim.cancel.clone();
        let original = claim.original.clone();
        let root = ExplorerReadSource {
            root: origin.window,
            focus,
            process: origin.process,
            thread: origin.thread,
            original_view: source.map(|source| source.view),
        };
        let authorized_at = claim.authorized_at;
        let read_kind = claim.candidate.read_kind();
        let offline_image = matches!(&claim.candidate, Candidate::OfflineImageInspect { .. });
        let current = INPUT_EPOCH.with(InputEpoch::guard);
        let bridge = self.bridge.clone();
        if unsafe { SetTimer(self.h, TIMER, 80, None) } == 0 {
            return Err("无法开始读取文件。".into());
        }
        if thread::Builder::new()
            .name("qingdock-one-file-body".into())
            .spawn(move || {
                let result = if offline_image {
                    explorer_selection::read_explicit_image_summary(
                        root,
                        &original,
                        &[ShellItemKind::File],
                        read_kind,
                        authorized_at,
                        &abort,
                        current,
                    )
                } else {
                    explorer_selection::read_explicit_file_attachment(
                        root,
                        &original,
                        &[ShellItemKind::File],
                        read_kind,
                        authorized_at,
                        &abort,
                        current,
                    )
                };
                bridge.send(Worker::AnywhereFileBody(id, result));
            })
            .is_err()
        {
            unsafe {
                KillTimer(self.h, TIMER);
            }
            return Err("无法开始读取文件。".into());
        }
        self.pick_file_body.worker = Some(id);
        self.pick_file_body.pending = Some(claim);
        // A new status line can resize the passive Pick and invalidate its
        // just-stamped row. Keep geometry stable during this bounded read.
        Ok(true)
    }

    pub(super) fn revoke_pick_file_body(&mut self) {
        if let Some(claim) = self.pick_file_body.pending.take() {
            claim.cancel.store(true, Ordering::Release);
            unsafe {
                KillTimer(self.h, TIMER);
            }
        }
    }

    pub(super) fn pick_file_body_tick(&mut self) {
        if let Some(claim) = &self.pick_file_body.pending {
            if !self.file_body_claim_is_current(claim, true) {
                let expired = claim.authorized_at.elapsed() >= claim.candidate.read_kind().window()
                    && self.pick_session() == claim.row.session
                    && self.action_stamp() == claim.stamp
                    && self.passive_explorer_file_source() == Some((claim.origin, claim.focus));
                let opens_draft = claim.candidate.opens_anywhere_question();
                self.revoke_pick_file_body();
                if expired {
                    self.status(if opens_draft {
                        "文件读取超时，没有打开草稿。"
                    } else {
                        "文件读取超时，未使用文件内容。"
                    });
                }
            }
        }
    }

    pub(super) fn finish_pick_file_body(
        &mut self,
        id: u64,
        result: Res<FileAttachment>,
    ) -> Res<()> {
        if self.pick_file_body.worker != Some(id) {
            return Ok(());
        }
        self.pick_file_body.worker = None;
        let Some(claim) = self.pick_file_body.pending.take() else {
            return Ok(());
        };
        unsafe {
            KillTimer(self.h, TIMER);
        }
        if !self.file_body_claim_is_current(&claim, true) {
            return Ok(());
        }

        let body = result?;
        let body = match body {
            FileAttachment::LocalImageCopy(copy)
                if claim.candidate == Candidate::LocalImageCopy(copy.format) =>
            {
                if self.file_body_claim_is_current(&claim, true)
                    && self.focus_for_pick_action()
                    && unsafe { GetForegroundWindow() } == self.h
                    && self.file_body_snapshot_is_current(&claim)
                {
                    self.switch_with_image_copy(id, copy);
                }
                return Ok(());
            }
            FileAttachment::LocalImageCopy(_) => return Err(STALE.into()),
            FileAttachment::OfflineImageSummary(summary)
                if matches!(&claim.candidate, Candidate::OfflineImageInspect { .. }) =>
            {
                // Checked while Explorer was foreground above; handing focus
                // to our result is intentional, then recheck the frozen row.
                if self.file_body_claim_is_current(&claim, true)
                    && self.focus_for_pick_action()
                    && unsafe { GetForegroundWindow() } == self.h
                    && self.file_body_snapshot_is_current(&claim)
                {
                    self.log = summary.report();
                    self.switch(View::Log);
                }
                return Ok(());
            }
            FileAttachment::OfflineImageSummary(_) => return Err(STALE.into()),
            FileAttachment::OfflineTextPreview(preview)
                if matches!(&claim.candidate, Candidate::OfflineTextPreview {
                action_id, .. } if *action_id == anywhere_file_text::OFFLINE_PREVIEW_ACTION_ID) =>
            {
                if self.file_body_claim_is_current(&claim, true)
                    && self.focus_for_pick_action()
                    && unsafe { GetForegroundWindow() } == self.h
                    && self.file_body_snapshot_is_current(&claim)
                {
                    self.show_offline_text_preview(home_text_preview::Report::from_pick(preview));
                }
                return Ok(());
            }
            FileAttachment::OfflineTextPreview(_) => return Err(STALE.into()),
            other if claim.candidate.opens_anywhere_question() => other,
            _ => return Err(STALE.into()),
        };
        claim.candidate.checked(self)?;
        if !self.file_body_claim_is_current(&claim, true)
            || self
                .anywhere_question
                .as_ref()
                .is_some_and(|w| w.document().is_some())
        {
            return Err(STALE.into());
        }
        let draft = DocumentId::allocate(&mut self.next_anywhere_document)?;
        // The literal path was reattested on both sides of the same open
        // handle. Its basename (when fully displayable) is a local label,
        // not an assertion of a historical file ID or part of any request.
        let local_basename = if claim.candidate.is_direct() {
            None
        } else {
            claim
                .original
                .as_files()
                .and_then(|files| files.first())
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .and_then(|name| anywhere_integration::exact_attachment_identity(name, 56).ok())
                .map(str::to_owned)
        };
        let document = match (&claim.candidate, body) {
            (Candidate::Text { profile, format }, FileAttachment::Text(body))
                if profile.is_compose() =>
            {
                Document::from_panel_file(draft, profile.clone(), *format, local_basename, body)?
            }
            (Candidate::Text { profile, format }, FileAttachment::Text(body)) => {
                Document::from_direct_panel_file(draft, profile.clone(), *format, body)?
            }
            (
                Candidate::Vision {
                    kind: kind @ ImageFile::Png,
                    preset,
                    target,
                    direct,
                    allow_downsample,
                },
                FileAttachment::Png(png),
            )
            | (
                Candidate::Vision {
                    kind: kind @ ImageFile::Jpeg,
                    preset,
                    target,
                    direct,
                    allow_downsample,
                },
                FileAttachment::Jpeg(png),
            ) => {
                if png.scaled_jpeg_original().is_some() && !*allow_downsample {
                    return Err(STALE.into());
                }
                Document::from_panel_image(
                    draft,
                    preset.clone(),
                    target.clone(),
                    local_basename,
                    Arc::new(png),
                    kind.source(*direct),
                )?
            }
            _ => return Err(STALE.into()),
        };
        let direct = document.is_direct_file();
        let disclosure = direct
            .then(|| self.direct_file_disclosure(&document))
            .transpose()?;
        self.ensure_anywhere_frame()?;
        if !self.file_body_claim_is_current(&claim, true) {
            return Err(STALE.into());
        }
        let window = self.anywhere_question.as_ref().ok_or(STALE)?;
        window.reveal();
        // This is the first deliberate foreground handoff, after the worker
        // has exited and the verified handle/body have been frozen.
        if !window.foreground()
            || !self.file_body_claim_is_current(&claim, false)
            || claim.candidate.checked(self).is_err()
        {
            window.abandon_unopened();
            return Err(STALE.into());
        }
        self.park_ordinary_composer()?;
        {
            let window = self.anywhere_question.as_mut().ok_or(STALE)?;
            window.park_settings(&self.settings);
            let shown = if let Some(scope) = disclosure {
                window.show_direct_file_confirmation(document, scope, claim.independent_press_from)
            } else {
                window.show_document(document)
            };
            if let Err(error) = shown {
                let inserted = window
                    .document()
                    .is_some_and(|doc| doc.stamp().document_id() == draft);
                if inserted {
                    self.retire_detached_question();
                } else {
                    window.abandon_unopened();
                }
                return Err(error);
            }
        }
        let owns = self.anywhere_question.as_ref().is_some_and(|window| {
            window.foreground()
                && unsafe {
                    GetFocus()
                        == if direct {
                            window.action_control(crate::anywhere_question_window::Action::Back)
                        } else {
                            window.editor()
                        }
                }
                && window
                    .document()
                    .is_some_and(|doc| doc.stamp().document_id() == draft)
        });
        if !owns || !self.file_body_claim_is_current(&claim, false) {
            self.retire_detached_question();
            return Err(STALE.into());
        }
        self.hide_after_open();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_text_candidate_needs_a_whole_single_shell_file_and_is_local_only() {
        let md = PathBuf::from(r"C:\fixture\owned.MD");
        let txt = PathBuf::from(r"C:\fixture\other.txt");
        let single = HostInput::files(vec![md.clone()]).unwrap();
        let selected = App::offline_text_choice(&single, &[ShellItemKind::File]).unwrap();
        assert!(
            matches!(selected, Candidate::OfflineTextPreview { action_id }
            if action_id == anywhere_file_text::OFFLINE_PREVIEW_ACTION_ID)
        );
        assert!(
            !selected.is_direct()
                && !selected.is_keyboard_compose()
                && !selected.opens_anywhere_question()
        );
        assert!(selected.read_kind() == FileReadKind::OfflineUtf8Text);
        assert!(App::offline_text_choice(&single, &[ShellItemKind::Folder]).is_none());
        assert!(App::offline_text_choice(&single, &[ShellItemKind::Unknown]).is_none());
        assert!(App::offline_text_choice(&single, &[]).is_none());
        let mixed = HostInput::files(vec![md, txt]).unwrap();
        assert!(
            App::offline_text_choice(&mixed, &[ShellItemKind::File, ShellItemKind::Folder])
                .is_none()
        );
        assert!(
            App::offline_text_choice(&mixed, &[ShellItemKind::File, ShellItemKind::File]).is_none()
        );
    }

    #[test]
    fn offline_image_candidate_is_only_a_whole_single_shell_file_hint() {
        let jpg = PathBuf::from(r"C:\fixture\owned.JPG");
        let png = PathBuf::from(r"C:\fixture\owned.png");
        let folder = PathBuf::from(r"C:\fixture\folder.jpg");
        let files = |paths| HostInput::files(paths).unwrap();
        let one_file = [ShellItemKind::File];
        for (path, expected) in [(jpg.clone(), ImageFile::Jpeg), (png, ImageFile::Png)] {
            // No such file is needed: the label offers to try reading it,
            // and does not claim to have proved its content or readability.
            let action = App::offline_image_choice(&files(vec![path]), &one_file).unwrap();
            assert!(
                matches!(action, Candidate::OfflineImageInspect { action_id, kind }
                if action_id == crate::offline_image::ACTION_ID && kind == expected)
            );
            assert!(
                !action.opens_anywhere_question()
                    && !action.is_direct()
                    && !action.is_keyboard_compose()
            );
        }
        assert!(
            App::offline_image_choice(&files(vec![folder.clone()]), &[ShellItemKind::Folder])
                .is_none()
        );
        assert!(
            App::offline_image_choice(&files(vec![jpg.clone()]), &[ShellItemKind::Unknown])
                .is_none()
        );
        assert!(App::offline_image_choice(&files(vec![jpg.clone()]), &[]).is_none());
        assert!(App::offline_image_choice(
            &files(vec![jpg.clone(), folder]),
            &[ShellItemKind::File, ShellItemKind::Folder]
        )
        .is_none());
        assert!(App::offline_image_choice(
            &files(vec![jpg, PathBuf::from(r"C:\fixture\two.jpg")]),
            &[ShellItemKind::File, ShellItemKind::File]
        )
        .is_none());
    }

    #[test]
    fn keyboard_local_rows_require_the_same_exact_single_file_and_explicit_action() {
        for name in [
            r"C:\fixture\owned.txt",
            r"C:\fixture\owned.md",
            r"C:\fixture\owned.PNG",
            r"C:\fixture\owned.JpEg",
        ] {
            let input = HostInput::files(vec![PathBuf::from(name)]).unwrap();
            let file = [ShellItemKind::File];
            assert!(KeyboardSource::accepts_capture(&input, &file));
            for wrong in [&[ShellItemKind::Folder][..], &[ShellItemKind::Unknown], &[]] {
                assert!(!KeyboardSource::accepts_capture(&input, wrong));
            }
            let candidate = App::offline_text_choice(&input, &file)
                .or_else(|| App::offline_image_choice(&input, &file))
                .unwrap();
            assert!(candidate.accepts_keyboard_file() && !candidate.opens_anywhere_question());
            let (_, (title, Action::FileBody(found))) =
                App::offline_file_row(104, "Offline", candidate.clone(), true).unwrap()
            else {
                panic!()
            };
            assert!(title == "Offline · Enter" && *found == candidate);
            let (_, (title, _)) = App::offline_file_row(104, "Offline", candidate, false).unwrap();
            assert_eq!(title, "Offline");
        }
        let mixed = HostInput::files(vec![
            PathBuf::from(r"C:\fixture\owned.md"),
            PathBuf::from(r"C:\fixture\folder"),
        ])
        .unwrap();
        assert!(!KeyboardSource::accepts_capture(
            &mixed,
            &[ShellItemKind::File, ShellItemKind::Folder]
        ));
        for denied in [
            Candidate::LocalImageCopy(LocalCopyFormat::Png),
            Candidate::LocalImageCopy(LocalCopyFormat::Jpeg),
            Candidate::OfflineTextPreview { action_id: "wrong" },
            Candidate::OfflineImageInspect {
                action_id: "wrong",
                kind: ImageFile::Png,
            },
        ] {
            assert!(!denied.accepts_keyboard_file());
            assert!(App::offline_file_row(104, "Offline", denied, true).is_none());
        }
    }

    #[test]
    fn keyboard_file_picker_admits_only_exact_typed_compose_rows() {
        use crate::{anywhere_vision::fixture_profile, anywhere_wic};

        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        let template = settings.presets[0].clone();
        settings.presets = ["png-compose", "jpeg-compose", "direct-images", "txt-compose"]
            .into_iter().enumerate().map(|(index, key)| {
                let mut preset = template.clone();
                preset.name = key.into();
                preset.keyword = key.into();
                preset.system_prompt = "仅用于本地合成测试。".into();
                preset.text_dispatch = serde_json::from_value(serde_json::json!({
                    "Mode": if index == 2 {"Direct"} else {"Compose"}, "Home": false, "SuperPanel": false,
                    "SuperPanelPng": index == 0, "SuperPanelJpeg": index == 1,
                    "SuperPanelPngDirect": index == 2, "SuperPanelJpegDirect": index == 2,
                    "SuperPanelFileBody": index == 3,
                })).unwrap();
                preset
            }).collect();
        let mut next = 0;
        for (name, expected_kind, expected_key) in [
            (
                r"C:\QingDockFixture\owned.png",
                ImageFile::Png,
                "png-compose",
            ),
            (
                r"C:\QingDockFixture\owned.JpEg",
                ImageFile::Jpeg,
                "jpeg-compose",
            ),
        ] {
            let input = HostInput::files(vec![PathBuf::from(name)]).unwrap();
            let kinds = [ShellItemKind::File];
            assert!(panel_image_kind(&input, &kinds, true) == Some(expected_kind));
            assert!(App::local_image_copy_choice(&input, &[ShellItemKind::Folder]).is_none());
            let local = App::local_image_copy_choice(&input, &kinds);
            assert!(
                local
                    == Some(match expected_kind {
                        ImageFile::Png => ("压缩并另存副本…", LocalCopyFormat::Png),
                        ImageFile::Jpeg => ("有损压缩 JPEG 并另存…", LocalCopyFormat::Jpeg),
                    })
            );
            assert!(App::file_body_rows_for_source(
                &settings,
                &input,
                &[ShellItemKind::Folder],
                true
            )
            .is_empty());
            let rows = App::file_body_rows_for_source(&settings, &input, &kinds, true);
            let [(_, (label, Action::FileBody(candidate)))] = rows.as_slice() else {
                panic!("expected exactly one keyboard Compose image row")
            };
            assert!(label.contains(" · Enter · ") && candidate.is_keyboard_compose());
            let Candidate::Vision {
                kind,
                preset,
                target,
                direct: false,
                allow_downsample: false,
            } = candidate.as_ref()
            else {
                panic!("keyboard row must be the typed Compose grant")
            };
            assert!(*kind == expected_kind && preset.keyword == expected_key);
            let png = match kind {
                ImageFile::Png => anywhere_wic::normalize_png(anywhere_wic::PNG_FIXTURE.to_vec()),
                ImageFile::Jpeg => {
                    anywhere_wic::normalize_jpeg(anywhere_wic::JPEG_FIXTURE.to_vec())
                }
            }
            .unwrap();
            let source = kind.source(false);
            let doc = Document::from_panel_image(
                DocumentId::allocate(&mut next).unwrap(),
                preset.clone(),
                target.clone(),
                None,
                Arc::new(png),
                source,
            )
            .unwrap();
            assert!(doc.vision_source() == Some(source) && !doc.is_direct_file());
            assert!(doc.pending().is_none() && doc.initial_question().is_empty());
            assert!(doc
                .prepare_vision_send(doc.stamp(), "", &settings, &settings, false)
                .is_err());

            let mouse = App::file_body_rows_for_source(&settings, &input, &kinds, false);
            assert!(mouse
                .iter()
                .any(|(_, (_, action))| matches!(action, Action::FileBody(c)
                if c.is_direct() && !c.is_keyboard_compose() && !c.accepts_keyboard_file())));
            let mut without_exact_grant = settings.clone();
            without_exact_grant
                .presets
                .retain(|preset| preset.keyword != expected_key);
            assert!(
                App::file_body_rows_for_source(&without_exact_grant, &input, &kinds, true)
                    .is_empty()
            );
        }
        let text = HostInput::files(vec![PathBuf::from(r"C:\QingDockFixture\owned.md")]).unwrap();
        let rows = App::file_body_rows_for_source(&settings, &text, &[ShellItemKind::File], true);
        assert!(
            matches!(rows.as_slice(), [(_, (_, Action::FileBody(candidate)))]
            if candidate.is_keyboard_compose() && matches!(candidate.as_ref(), Candidate::Text { .. }))
        );
        assert!(!Candidate::LocalImageCopy(LocalCopyFormat::Png).is_keyboard_compose());
        assert!(!Candidate::LocalImageCopy(LocalCopyFormat::Jpeg).is_keyboard_compose());
    }

    #[test]
    fn keyboard_file_return_counts_only_the_original_thread_loss() {
        let before = ActionStamp {
            input: 40,
            catalog: 2,
        };
        let one = ActionStamp {
            input: 41,
            catalog: 2,
        };
        assert!(keyboard_return_accepts_loss(17, 17, false, before, one));
        assert!(!keyboard_return_accepts_loss(17, 18, false, before, one));
        assert!(!keyboard_return_accepts_loss(17, 17, true, before, one));
        assert!(!keyboard_return_accepts_loss(17, 17, false, before, before));
        assert!(!keyboard_return_accepts_loss(
            17,
            17,
            false,
            before,
            ActionStamp { input: 42, ..one }
        ));
        assert!(!keyboard_return_accepts_loss(
            17,
            17,
            false,
            before,
            ActionStamp { catalog: 3, ..one }
        ));
    }
}
