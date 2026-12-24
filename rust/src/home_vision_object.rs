//! Native consent for offline image actions on Home. Neither clipboard
//! descriptors nor a reported drop path grant access by themselves.

use super::*;
use crate::{
    anywhere_wic::{self, LocalCopyFormat, LocalImageCopy},
    host_input::ImageFormat,
    offline_image::{self, ImageSummary},
};

pub(super) const OFFLINE_READING: &str = "正在离线读取图片；不会发送。";
const OFFLINE_CHANGED: &str = "主页图片、输入或所选动作已改变；没有采用旧结果。";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum HomePngMode {
    CompressPng,
    ConvertBitmap,
}

impl HomePngMode {
    pub(in crate::app) fn label(self) -> &'static str {
        match self {
            Self::CompressPng => "压缩 PNG 并准备另存…",
            Self::ConvertBitmap => "位图转为 PNG 并准备另存…",
        }
    }

    fn for_format(format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Png => Some(Self::CompressPng),
            ImageFormat::Dib => Some(Self::ConvertBitmap),
            _ => None,
        }
    }
}

pub(in crate::app) enum PreparedHomePng {
    Compressed(LocalImageCopy),
    Converted { size: (u32, u32), bytes: Vec<u8> },
}

fn prepare_png(
    mode: HomePngMode,
    expected: (u32, u32),
    raw: host_clipboard::HomeVisionClipboard,
) -> Option<PreparedHomePng> {
    use host_clipboard::HomeVisionClipboard::{PlainDib, Png};
    match (mode, raw) {
        (HomePngMode::CompressPng, Png(bytes)) => {
            let copy = anywhere_wic::compress_local_png(bytes).ok()?;
            (copy.size == expected).then_some(PreparedHomePng::Compressed(copy))
        }
        (HomePngMode::ConvertBitmap, PlainDib(bytes)) => {
            let png = anywhere_wic::normalize_plain_dib(bytes).ok()?;
            let metadata = png.metadata();
            let size = (metadata.width(), metadata.height());
            (size == expected).then(|| PreparedHomePng::Converted {
                size,
                bytes: png.encoded().to_vec(),
            })
        }
        _ => None, // No substitute image format or late Clipboard read.
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OfflineImageMode {
    Inspect,
    PreparePng(HomePngMode),
    CopyDrop(LocalCopyFormat),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OfflineImageCompletion {
    Inspect,
    PreparePng,
    CopyDrop(LocalCopyFormat),
}

impl OfflineImageMode {
    fn completion(self) -> OfflineImageCompletion {
        match self {
            Self::Inspect => OfflineImageCompletion::Inspect,
            Self::PreparePng(_) => OfflineImageCompletion::PreparePng,
            Self::CopyDrop(format) => OfflineImageCompletion::CopyDrop(format),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OfflineImageSource {
    Clipboard(
        host_clipboard::PastedRaster,
        crate::host_input::ImageMetadata,
    ),
    Drop {
        id: u64,
        result_input: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct OfflineImageKey {
    pub(super) mode: OfflineImageMode,
    pub(super) result_focus: Option<u64>,
    source: OfflineImageSource,
    pub(super) field: usize,
    rows: u64,
    row: usize,
}

impl OfflineImageKey {
    pub(super) fn matches_decoded_size(self, size: crate::host_input::ImageMetadata) -> bool {
        matches!(self.source, OfflineImageSource::Clipboard(_, metadata)
            if (size.width(), size.height()) == (metadata.width(), metadata.height()))
    }

    pub(super) fn prepare_png(
        self,
        raw: host_clipboard::HomeVisionClipboard,
    ) -> Option<PreparedHomePng> {
        let OfflineImageMode::PreparePng(mode) = self.mode else {
            return None;
        };
        let OfflineImageSource::Clipboard(_, metadata) = self.source else {
            return None;
        };
        prepare_png(mode, (metadata.width(), metadata.height()), raw)
    }

    pub(super) fn raster(self) -> Option<host_clipboard::PastedRaster> {
        match self.source {
            OfflineImageSource::Clipboard(raster, _) => Some(raster),
            OfflineImageSource::Drop { .. } => None,
        }
    }

    pub(super) fn dropped_read_kind(self) -> Option<explorer_selection::FileReadKind> {
        if !matches!(self.source, OfflineImageSource::Drop { .. }) {
            return None;
        }
        match self.mode {
            OfflineImageMode::Inspect => Some(explorer_selection::DROPPED_JPEG_KIND),
            OfflineImageMode::CopyDrop(format) => {
                Some(explorer_selection::FileReadKind::local_image_copy(format))
            }
            OfflineImageMode::PreparePng(_) => None,
        }
    }

    pub(super) fn receipt_is_current(self) -> bool {
        self.raster().is_none_or(|raster| raster.is_current())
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
        // Both branches use in-memory receipts only. The native drop is
        // still a FileList, not an Image descriptor or a decoded raster.
        self.home_offline_image_source(OfflineImageMode::Inspect)?;
        let label = offline_image::ACTION_LABEL;
        if !filter.is_empty() && !label.to_lowercase().contains(&filter.to_lowercase()) {
            return None;
        }
        Some((
            offline_image::ACTION_RANK,
            (label.into(), Action::OfflineHomeImage),
        ))
    }

    pub(in crate::app) fn home_prepare_png_row(&self, filter: &str) -> Option<(i32, Item)> {
        self.pasted_raster()?;
        let mode = HomePngMode::for_format(self.launcher_object.as_image()?.format())?;
        let label = mode.label();
        if !filter.is_empty() && !label.to_lowercase().contains(&filter.to_lowercase()) {
            return None;
        }
        Some((100, (label.into(), Action::PrepareHomePng(mode))))
    }

    pub(in crate::app) fn home_dropped_image_copy_row(&self, filter: &str) -> Option<(i32, Item)> {
        self.launcher_draft.as_ref()?.native_drop?;
        let format = explorer_selection::dropped_image_copy_format(&self.launcher_object)?;
        let label = format.action_label();
        if !filter.is_empty() && !label.to_lowercase().contains(&filter.to_lowercase()) {
            return None;
        }
        Some((90, (label.into(), Action::PrepareDroppedImageCopy(format))))
    }

    fn offline_image_row_mode(&self, row: usize) -> Option<OfflineImageMode> {
        match self.items.get(row).map(|(_, action)| action)? {
            Action::OfflineHomeImage => Some(OfflineImageMode::Inspect),
            Action::PrepareHomePng(mode) => {
                (HomePngMode::for_format(self.launcher_object.as_image()?.format())? == *mode)
                    .then_some(OfflineImageMode::PreparePng(*mode))
            }
            Action::PrepareDroppedImageCopy(format) => Some(OfflineImageMode::CopyDrop(*format)),
            _ => None,
        }
    }

    fn home_offline_image_source(&self, mode: OfflineImageMode) -> Option<OfflineImageSource> {
        if !matches!(mode, OfflineImageMode::CopyDrop(_)) {
            if let (Some(raster), Some(&metadata)) =
                (self.pasted_raster(), self.launcher_object.as_image())
            {
                return Some(OfflineImageSource::Clipboard(raster, metadata));
            }
        }
        let id = self.launcher_draft.as_ref()?.native_drop?;
        match mode {
            OfflineImageMode::Inspect => {
                explorer_selection::dropped_jpeg_path(&self.launcher_object)?;
            }
            OfflineImageMode::CopyDrop(format)
                if explorer_selection::dropped_image_copy_format(&self.launcher_object)
                    == Some(format) => {}
            _ => return None,
        }
        Some(OfflineImageSource::Drop {
            id,
            result_input: home_text_preview::result_input_generation(),
        })
    }

    pub(super) fn owns_home_offline_image(&self, key: OfflineImageKey) -> bool {
        // Selection/focus generation gates publication. Status belongs to
        // this same drop, even if its row moves or no longer has focus.
        match (self.home_offline_image_source(key.mode), key.source) {
            (
                Some(OfflineImageSource::Drop { id: live, .. }),
                OfflineImageSource::Drop { id, .. },
            ) => live == id,
            (source, saved) => source == Some(saved),
        }
    }

    fn home_offline_image_key(&self, field: HWND) -> Option<OfflineImageKey> {
        if !self.home_vision_foreground()
            || self.items_view != Some(View::Home)
            || self.paste_busy
            || self.paste_target.is_some()
            || self.object_copy_busy
            || self.question_paste.is_some()
            || self.anywhere_paste_worker.is_some()
            || self.selection_read.is_some()
            || self.user_job_active()
            || field != self.results.hwnd()
            || unsafe { GetFocus() != field || IsWindowVisible(field) == 0 }
        {
            return None;
        }
        let row = usize::try_from(self.selected_row()).ok()?;
        let mode = self.offline_image_row_mode(row)?;
        // Capture the actual Results child's native loss generation with
        // the gesture. A later away/back to the same HWND is not the same
        // authorization (even without any Search focus or input change).
        let source = self.home_offline_image_source(mode)?;
        let result_focus = (matches!(mode, OfflineImageMode::PreparePng(_))
            || matches!(source, OfflineImageSource::Drop { .. }))
        .then(|| RESULT_FOCUS.load(Ordering::Acquire));
        Some(OfflineImageKey {
            mode,
            result_focus,
            source,
            field: field as usize,
            rows: HOME_RESULT_ROWS.with(Cell::get),
            row,
        })
    }

    fn capture_home_offline_image(&self, field: HWND) -> Option<OfflineImageActivation> {
        let key = self.home_offline_image_key(field)?;
        let units = self.home_vision_edit_units()?;
        let range = self.search_selection();
        if range.0 > range.1 || range.1 as usize > units.len() {
            return None;
        }
        Some(OfflineImageActivation {
            key,
            stamp: self.action_stamp(),
            units,
            range,
        })
    }

    pub(super) fn offline_read_is_current(&self, read: &Read, key: OfflineImageKey) -> bool {
        self.home_offline_image_key(key.field as HWND) == Some(key)
            && self.action_stamp() == read.stamp
            && SEARCH_FOCUS.with(Cell::get) == read.focus
            && self.home_vision_edit_units().as_ref() == Some(&read.question)
            && self.search_selection() == read.range
            && key.receipt_is_current()
    }

    pub(in crate::app) fn start_home_offline_image(
        &mut self,
        claim: OfflineImageActivation,
    ) -> Res<()> {
        if self
            .capture_home_offline_image(claim.key.field as HWND)
            .as_ref()
            != Some(&claim)
        {
            return Err(OFFLINE_CHANGED.into());
        }
        if !claim.key.receipt_is_current() {
            return Err(PASTED_CHANGED.into());
        }
        if self.home_vision.read.is_some() {
            return Err("仍有图片读取进行中，请稍后再试。".into());
        }
        // No Anywhere provider, settings, credentials or upload decision here.
        self.queue_home_vision_read(ReadTarget::Offline(claim.key))
    }

    pub(in crate::app) fn home_offline_image_enter_message(&mut self, message: &MSG) -> bool {
        if self.view != View::Home
            || message.wParam != VK_RETURN as usize
            || !matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            || (message.hwnd != self.search && message.hwnd != self.results.hwnd())
            || self
                .offline_image_row_mode(self.selected_row() as usize)
                .is_none()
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
                } else {
                    None
                };
                if message.hwnd == self.search {
                    self.status("按 Tab 移到图片动作，再按 Enter。");
                }
            }
        } else if let Some(claim) = self.home_vision.offline.enter.take() {
            if message.lParam & (3 << 30) == 3 << 30
                && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
                && Self::text_preset_plain_modifiers()
                && self.capture_home_offline_image(message.hwnd).as_ref() == Some(&claim)
            {
                if let Err(error) = self.start_home_offline_image(claim) {
                    self.status(&error);
                }
            }
        }
        true
    }

    pub(in crate::app) fn home_offline_image_pointer_release(
        &mut self,
        message: &MSG,
    ) -> Option<OfflineImageActivation> {
        let at = |app: &Self| {
            let claim = app.capture_home_offline_image(message.hwnd)?;
            let point = POINT {
                x: message.lParam as u16 as i16 as i32,
                y: (message.lParam >> 16) as u16 as i16 as i32,
            };
            let rect = app.results.visible_bounds(claim.key.row)?;
            (crate::result_layout::hit_item(message.hwnd, point) == Some(claim.key.row)
                && point.x >= rect.left
                && point.x < rect.right
                && point.y >= rect.top
                && point.y < rect.bottom)
                .then_some(claim)
        };
        // Invalidate an in-flight local result on fresh input/focus changes
        // even if the user returns to the same native child before delivery.
        if matches!(
            message.message,
            WM_LBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
                | WM_KILLFOCUS
                | WM_CANCELMODE
                | WM_KEYDOWN
                | WM_SYSKEYDOWN
                | WM_IME_STARTCOMPOSITION
                | WM_IME_COMPOSITION
        ) {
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
            | WM_IME_COMPOSITION => {
                self.home_vision.offline.clear();
                None
            }
            WM_KEYDOWN => {
                self.home_vision.offline.pointer = None;
                if message.wParam != VK_RETURN as usize {
                    self.home_vision.offline.enter = None;
                }
                None
            }
            _ => None,
        }
    }

    fn revoke_offline_home_image_read(&self) {
        if self
            .home_vision
            .read
            .as_ref()
            .is_some_and(|r| matches!(r.target, ReadTarget::Offline(_)))
        {
            self.revoke_home_vision_read();
            if self.home_feedback.borrow().as_str() == OFFLINE_READING {
                self.status(HOME_OBJECT_READY);
            }
        }
    }

    pub(in crate::app) fn finish_home_offline_image(
        &mut self,
        request: u64,
        outcome: Option<ImageSummary>,
    ) -> Option<(ImageSummary, HomeImageReturn)> {
        let key = self.finish_home_offline_read(request, OfflineImageCompletion::Inspect)?;
        if outcome.is_none() {
            self.status(if key.raster().is_none() {
                "无法离线检查：请选择可读取且格式受支持的本地 JPG/JPEG。"
            } else {
                "无法离线检查该图片。请重新粘贴 PNG 或普通位图。"
            });
        }
        let source = match key.source {
            OfflineImageSource::Clipboard(raster, _) => HomeImageSource::Clipboard(raster),
            OfflineImageSource::Drop { id, .. } => HomeImageSource::Drop(id),
        };
        Some((outcome?, self.home_image_return(source)?))
    }

    pub(in crate::app) fn finish_home_png_preparation(
        &mut self,
        request: u64,
        outcome: Option<PreparedHomePng>,
    ) -> Option<(host_clipboard::PastedRaster, PreparedHomePng)> {
        let key = self.finish_home_offline_read(request, OfflineImageCompletion::PreparePng)?;
        let matched = matches!(
            (&outcome, key.mode),
            (
                Some(PreparedHomePng::Compressed(_)),
                OfflineImageMode::PreparePng(HomePngMode::CompressPng)
            ) | (
                Some(PreparedHomePng::Converted { .. }),
                OfflineImageMode::PreparePng(HomePngMode::ConvertBitmap)
            )
        );
        if !matched {
            self.status(
                "无法处理此图片：只支持有界的普通 PNG 或无掩码的普通位图，不会改读其他格式。",
            );
            return None;
        }
        Some((key.raster()?, outcome?))
    }

    pub(in crate::app) fn finish_home_dropped_image_copy(
        &mut self,
        request: u64,
        format: LocalCopyFormat,
        outcome: Res<LocalImageCopy>,
    ) -> Option<(u64, LocalImageCopy)> {
        let key =
            self.finish_home_offline_read(request, OfflineImageCompletion::CopyDrop(format))?;
        let OfflineImageSource::Drop { id, .. } = key.source else {
            return None;
        };
        match outcome {
            Ok(copy) if copy.format == format => Some((id, copy)),
            Ok(_) => None,
            Err(error) => {
                self.status(&error);
                None
            }
        }
    }

    fn finish_home_offline_read(
        &mut self,
        request: u64,
        completion: OfflineImageCompletion,
    ) -> Option<OfflineImageKey> {
        let read = self
            .home_vision
            .read
            .as_ref()
            .filter(|read| read.request == request)?;
        let ReadTarget::Offline(key) = read.target else {
            return None;
        };
        if completion != key.mode.completion() {
            return None;
        }
        let current = !read.revoked.load(Ordering::Acquire)
            && std::time::Instant::now() < read.until
            && self.offline_read_is_current(read, key);
        let revoked = read.revoked.load(Ordering::Acquire);
        let read_until = read.until;
        self.home_vision.read = None;
        unsafe {
            KillTimer(self.h, TIMER);
        }
        if !current || !self.owns_home_offline_image(key) {
            if !revoked
                && self.owns_home_offline_image(key)
                && self.home_feedback.borrow().as_str() == OFFLINE_READING
            {
                self.status(if std::time::Instant::now() >= read_until {
                    "离线图片读取超时；已保留原图。"
                } else if !key.receipt_is_current() {
                    PASTED_CHANGED
                } else {
                    OFFLINE_CHANGED
                });
            }
            return None;
        }
        Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use host_clipboard::HomeVisionClipboard::{PlainDib, Png};

    #[test]
    fn home_png_preparation_is_format_exact_and_does_not_require_a_smaller_conversion() {
        let original = anywhere_wic::PNG_FIXTURE;
        let compressed =
            prepare_png(HomePngMode::CompressPng, (2, 1), Png(original.to_vec())).unwrap();
        let PreparedHomePng::Compressed(copy) = compressed else {
            panic!("expected compression result");
        };
        assert_eq!(copy.size, (2, 1));
        assert!(copy
            .smaller
            .as_ref()
            .is_none_or(|bytes| bytes.len() < original.len()));
        assert!(prepare_png(HomePngMode::CompressPng, (1, 2), Png(original.to_vec())).is_none());
        assert!(prepare_png(HomePngMode::ConvertBitmap, (2, 1), Png(original.to_vec())).is_none());
        assert!(prepare_png(HomePngMode::CompressPng, (2, 1), Png(vec![0; 32])).is_none());

        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&[2, 3, 4, 0]);
        assert!(prepare_png(HomePngMode::CompressPng, (1, 1), PlainDib(dib.clone())).is_none());
        let result =
            prepare_png(HomePngMode::ConvertBitmap, (1, 1), PlainDib(dib.clone())).unwrap();
        let PreparedHomePng::Converted { size, bytes } = result else {
            panic!("expected conversion result");
        };
        assert_eq!(size, (1, 1));
        assert!(bytes.len() > dib.len()); // Conversion is still exportable.
        let normalized = anywhere_wic::normalize_png(bytes).unwrap();
        let (_, samples) = anywhere_wic::sample_normalized_bgra(&normalized).unwrap();
        assert_eq!(samples.as_slice(), &[[2, 3, 4, 255]]);
    }
}
